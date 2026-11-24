//! A fake mail server for the outbox and file tests: it files what is sent
//! in its Sent mailbox (unless told the message never reached it), answers
//! `find_sent` from there, serves downloads, and counts every call, so a
//! test can check that no message is ever delivered twice.

#![allow(dead_code)]

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use doormat_model::{
    Action, Backend, BackendError, BackendResult, Changes, Cursor, FetchedMessage, Identity, Mailbox, Outgoing,
    RemoteId, Role,
};

pub const INBOX: &str = "mb-inbox";
pub const SENT: &str = "mb-sent";
pub const ARCHIVE: &str = "mb-archive";
pub const JUNK: &str = "mb-junk";
pub const TRASH: &str = "mb-trash";

pub fn mailboxes() -> Vec<Mailbox> {
    [(INBOX, Role::Inbox), (SENT, Role::Sent), (ARCHIVE, Role::Archive), (JUNK, Role::Junk), (TRASH, Role::Trash)]
        .into_iter()
        .map(|(id, role)| Mailbox { remote_id: id.into(), name: id.into(), role })
        .collect()
}

/// What one `send` call does.
#[derive(Debug)]
pub enum SendDoes {
    /// Files it and answers with its id.
    Accept,
    /// Files it, then the answer is lost with this error (a timeout, a
    /// connection cut after the request, a 5xx, garbage).
    AcceptThenFail(BackendError),
    /// Fails with this error and keeps nothing (it never got there, or the
    /// server refused it).
    Fail(BackendError),
}

/// What one `find_sent` call does.
#[derive(Debug)]
pub enum FindDoes {
    Answer,
    /// Answers that it has no such message, even when it does (Gmail's
    /// sent copy not visible yet, or beyond JMAP's scan).
    NotYet,
    Fail(BackendError),
}

#[derive(Default)]
pub struct Fake {
    /// Message-ID -> (remote id, raw bytes) of what reached Sent.
    pub sent: Mutex<HashMap<String, (RemoteId, Vec<u8>)>>,
    /// How many times each Message-ID reached Sent.
    pub deliveries: Mutex<HashMap<String, u32>>,
    pub send_calls: AtomicU32,
    pub find_calls: AtomicU32,
    pub download_calls: AtomicU32,
    pub applied: Mutex<Vec<(RemoteId, Action)>>,
    pub send_script: Mutex<VecDeque<SendDoes>>,
    pub find_script: Mutex<VecDeque<FindDoes>>,
    /// Downloads: remote_ref -> bytes.
    pub files: Mutex<HashMap<String, Vec<u8>>>,
    /// Other messages the server holds (fetched by id).
    pub messages: Mutex<HashMap<RemoteId, FetchedMessage>>,
    /// When set, `changes` reports more pages forever, each after this
    /// long: a first sync that does not end.
    pub endless_pages: Mutex<Option<Duration>>,
    pub pages: AtomicU32,
    pub identities: Mutex<Vec<Identity>>,
    next: AtomicU32,
}

impl Fake {
    pub fn new() -> Arc<Fake> {
        Arc::new(Fake::default())
    }

    pub fn script_send(&self, does: impl IntoIterator<Item = SendDoes>) {
        self.send_script.lock().unwrap().extend(does);
    }

    pub fn script_find(&self, does: impl IntoIterator<Item = FindDoes>) {
        self.find_script.lock().unwrap().extend(does);
    }

    pub fn sends(&self) -> u32 {
        self.send_calls.load(Ordering::SeqCst)
    }

    pub fn finds(&self) -> u32 {
        self.find_calls.load(Ordering::SeqCst)
    }

    pub fn delivered(&self, message_id: &str) -> u32 {
        self.deliveries.lock().unwrap().get(message_id).copied().unwrap_or(0)
    }

    pub fn raw(&self, message_id: &str) -> Option<Vec<u8>> {
        self.sent.lock().unwrap().get(message_id).map(|(_, raw)| raw.clone())
    }

    /// Puts a message in Sent as if an earlier attempt had reached it.
    pub fn file_in_sent(&self, message_id: &str) -> RemoteId {
        let id = format!("s{}", self.next.fetch_add(1, Ordering::SeqCst));
        self.sent.lock().unwrap().insert(message_id.to_owned(), (id.clone(), Vec::new()));
        *self.deliveries.lock().unwrap().entry(message_id.to_owned()).or_default() += 1;
        id
    }

    fn keep(&self, m: &Outgoing) -> RemoteId {
        let id = format!("s{}", self.next.fetch_add(1, Ordering::SeqCst));
        self.sent.lock().unwrap().insert(m.message_id.clone(), (id.clone(), m.raw.clone()));
        *self.deliveries.lock().unwrap().entry(m.message_id.clone()).or_default() += 1;
        id
    }
}

/// The fake behind an `Arc`, as a backend.
#[derive(Clone)]
pub struct FakeBackend(pub Arc<Fake>);

impl Backend for FakeBackend {
    async fn mailboxes(&self) -> BackendResult<Vec<Mailbox>> {
        Ok(mailboxes())
    }

    async fn changes(&self, since: Option<&Cursor>) -> BackendResult<Changes> {
        let wait = *self.0.endless_pages.lock().unwrap();
        if let Some(wait) = wait {
            tokio::time::sleep(wait).await;
            let n = self.0.pages.fetch_add(1, Ordering::SeqCst);
            return Ok(Changes {
                upserted: Vec::new(),
                listed: Vec::new(),
                removed: Vec::new(),
                cursor: Cursor(format!("page-{n}")),
                has_more: true,
            });
        }
        Ok(Changes {
            upserted: Vec::new(),
            listed: Vec::new(),
            removed: Vec::new(),
            cursor: since.cloned().unwrap_or_else(|| Cursor("c0".into())),
            has_more: false,
        })
    }

    async fn fetch(&self, ids: &[RemoteId]) -> BackendResult<Vec<FetchedMessage>> {
        let sent = self.0.sent.lock().unwrap();
        let messages = self.0.messages.lock().unwrap();
        Ok(ids
            .iter()
            .filter_map(|id| {
                if let Some(m) = messages.get(id) {
                    return Some(m.clone());
                }
                let (mid, _) = sent.iter().find(|(_, (r, _))| r == id)?;
                Some(FetchedMessage {
                    remote_id: id.clone(),
                    mailbox_ids: vec![SENT.into()],
                    seen: true,
                    received_at: 1_800_000_000,
                    message_id: Some(mid.clone()),
                    subject: "sent".into(),
                    text_plain: Some("sent".into()),
                    ..Default::default()
                })
            })
            .collect())
    }

    async fn apply(&self, id: &RemoteId, action: &Action) -> BackendResult<()> {
        self.0.applied.lock().unwrap().push((id.clone(), action.clone()));
        Ok(())
    }

    async fn send(&self, m: &Outgoing) -> BackendResult<RemoteId> {
        self.0.send_calls.fetch_add(1, Ordering::SeqCst);
        let does = self.0.send_script.lock().unwrap().pop_front().unwrap_or(SendDoes::Accept);
        match does {
            SendDoes::Accept => Ok(self.0.keep(m)),
            SendDoes::AcceptThenFail(e) => {
                self.0.keep(m);
                Err(e)
            }
            SendDoes::Fail(e) => Err(e),
        }
    }

    async fn find_sent(&self, message_id: &str) -> BackendResult<Option<RemoteId>> {
        self.0.find_calls.fetch_add(1, Ordering::SeqCst);
        match self.0.find_script.lock().unwrap().pop_front().unwrap_or(FindDoes::Answer) {
            FindDoes::Answer => Ok(self.0.sent.lock().unwrap().get(message_id).map(|(id, _)| id.clone())),
            FindDoes::NotYet => Ok(None),
            FindDoes::Fail(e) => Err(e),
        }
    }

    async fn download(&self, _message: &RemoteId, remote_ref: &str) -> BackendResult<Vec<u8>> {
        self.0.download_calls.fetch_add(1, Ordering::SeqCst);
        self.0
            .files
            .lock()
            .unwrap()
            .get(remote_ref)
            .cloned()
            .ok_or_else(|| BackendError::NotFound(remote_ref.into()))
    }

    async fn identities(&self) -> BackendResult<Vec<Identity>> {
        Ok(self.0.identities.lock().unwrap().clone())
    }
}

/// A connector handing out the one fake, for the sync loop.
pub struct FakeConnector(pub Arc<Fake>);

impl doormat_core::Connector for FakeConnector {
    type Backend = FakeBackend;

    fn connect(&self, _url: &str, _address: &str, _secret: &doormat_core::Secret) -> Result<FakeBackend, BackendError> {
        Ok(FakeBackend(self.0.clone()))
    }
}

/// A tiny HTTP sink on the loopback address for unsubscribes: answers
/// every request with `status`, and records each request's first line and
/// body.
/// A request's first line and body.
pub type Request = (String, Vec<u8>);

pub struct Sink {
    pub port: u16,
    pub seen: Arc<Mutex<Vec<Request>>>,
}

pub fn sink(status: u16) -> Sink {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let theirs = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { return };
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let (head, body) = loop {
                let Ok(n) = s.read(&mut chunk) else { break (String::new(), Vec::new()) };
                if n == 0 {
                    break (String::new(), Vec::new());
                }
                buf.extend_from_slice(&chunk[..n]);
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..i]).into_owned();
                    let len: usize = head
                        .lines()
                        .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0)))
                        .unwrap_or(0);
                    while buf.len() < i + 4 + len {
                        match s.read(&mut chunk) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    break (head, buf[i + 4..].to_vec());
                }
            };
            let first = head.lines().next().unwrap_or_default().to_owned();
            theirs.lock().unwrap().push((first, body));
            let _ = s.write_all(format!("HTTP/1.1 {status} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes());
        }
    });
    Sink { port, seen }
}

impl Sink {
    pub fn url(&self) -> String {
        format!("http://sink.test:{}/unsubscribe?u=1", self.port)
    }

    pub fn policy() -> doormat_net::UnsubscribePolicy {
        doormat_net::UnsubscribePolicy::loopback_for_tests().with_host("sink.test", "127.0.0.1".parse().unwrap())
    }

    pub fn requests(&self) -> Vec<Request> {
        self.seen.lock().unwrap().clone()
    }
}
