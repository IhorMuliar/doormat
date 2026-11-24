//! A fake Gmail API and Google token endpoint, in process, for tests: an
//! HTTP/1.1 server on a loopback port with scripted state. It answers the
//! endpoints the backend uses the way the reference documents them, with
//! the least convenient choices where the documentation leaves room:
//! listing page tokens are plain offsets (so a deletion shifts later
//! pages), and history ids have gaps. Where the live run recorded what
//! Gmail does, it does the same: `messages.trash` leaves `TRASH` as the
//! only place label (it removes `INBOX` and `SPAM`, keeps user labels),
//! and a page token that is malformed or another listing's is refused
//! with 400. Every fake issues its own tokens and accepts only those.
//!
//! Sending goes through the upload address only, as Google serves it:
//! `uploadType=media` with a `message/*` body, or `uploadType=multipart`
//! with `multipart/related` (the JSON resource, then the message); the
//! sent message is stored under `SENT` with the raw message's headers, and
//! the history records it. `messages.list` understands `labelIds` and the
//! one search the backend makes, `rfc822msgid:`; any other `q` is refused
//! rather than ignored. [`Lose`] makes the fake carry a request out and
//! then lose its answer (Google sent the mail, the client never heard).
//!
//! Starting one lets the Gmail crate accept loopback addresses in place of
//! Google's (`endpoints::allow_loopback_for_tests`, debug builds only).
//!
//! Shared by path with doormat-core's tests. [`imap`] is the IMAP server
//! that goes with it, for the instant-mail connection.

#![allow(dead_code)]

pub mod imap;

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// Numbers the fakes of a test process, so no two issue the same token.
static INSTANCES: AtomicU64 = AtomicU64::new(0);

/// Code run on the fake's state just before it answers a request whose
/// path ends with the given text.
pub type Before = Box<dyn FnOnce(&mut State) + Send>;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// One message in the fake mailbox.
#[derive(Debug, Clone)]
pub struct Msg {
    pub id: String,
    pub thread_id: String,
    pub labels: BTreeSet<String>,
    /// Epoch milliseconds.
    pub internal_date: i64,
    pub payload: Value,
    pub size: u64,
    /// Attachment id to its bytes.
    pub attachments: HashMap<String, Vec<u8>>,
}

/// One history record.
#[derive(Debug, Clone)]
pub enum Record {
    Added(String),
    Deleted(String),
    LabelsAdded(String, Vec<String>),
    LabelsRemoved(String, Vec<String>),
}

/// An answer to give once, instead of the real one, to the next request
/// whose path contains `path`.
#[derive(Debug, Clone)]
pub struct Scripted {
    pub path: String,
    pub status: u16,
    pub retry_after: Option<u64>,
    pub body: Value,
}

/// What happens to the answer of a request after it was carried out.
#[derive(Debug, Clone, Copy)]
pub enum Lose {
    /// The connection is closed without an answer.
    Drop,
    /// The answer is held this long, then the connection closed.
    Stall(std::time::Duration),
}

/// One message as `messages.send` received it.
#[derive(Debug, Clone)]
pub struct Upload {
    /// `media` or `multipart`.
    pub upload_type: String,
    /// The JSON resource of a multipart upload.
    pub metadata: Option<Value>,
    pub raw: Vec<u8>,
    /// The id the sent message got.
    pub id: String,
}

/// Everything the fake knows; tests read and change it between calls.
pub struct State {
    pub email: String,
    pub messages: Vec<Msg>,
    pub labels: Vec<(String, String, String)>,
    pub history: Vec<(u64, Record)>,
    pub next_history: u64,
    /// `startHistoryId` below this is answered with 404.
    pub oldest_history: u64,
    pub client_id: String,
    pub client_secret: String,
    pub access_tokens: HashSet<String>,
    pub refresh_tokens: HashSet<String>,
    /// Issued codes: code -> (challenge, redirect_uri).
    pub codes: HashMap<String, (String, String)>,
    pub token_lifetime: u64,
    /// Every request, as `METHOD path?query`.
    pub calls: Vec<String>,
    pub scripted: VecDeque<Scripted>,
    /// Scope the token endpoint reports as granted.
    pub granted_scope: String,
    /// Accept any bearer token: for a second mailbox whose tokens another
    /// fake's token endpoint issues.
    pub open: bool,
    /// More OAuth clients besides `client_id`: id -> (secret, the refresh
    /// tokens it issued). A refresh token works only with its own client.
    pub other_clients: HashMap<String, (String, HashSet<String>)>,
    /// Issue a new refresh token on every refresh (and retire the old),
    /// as Google may.
    pub rotate_refresh_tokens: bool,
    /// Run just before answering the next request whose path ends with the
    /// text, once: a change that lands while that request is served.
    pub before: VecDeque<(String, Before)>,
    /// Carry out the next request whose path ends with the text, then lose
    /// its answer as given; once each.
    pub lose: VecDeque<(String, Lose)>,
    /// Every message `messages.send` took, in order.
    pub uploads: Vec<Upload>,
    /// `settings.sendAs` entries (JSON as Gmail returns them). Starts with
    /// the primary address, which has no verification status.
    pub send_as: Vec<Value>,
    /// This fake's number among the process's, part of its tokens.
    instance: u64,
    counter: u64,
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("State").field("email", &self.email).finish_non_exhaustive()
    }
}

impl State {
    fn fresh(&mut self, prefix: &str) -> String {
        self.counter += 1;
        format!("{prefix}{}.{}", self.instance, self.counter)
    }

    /// A listing page token for `offset`, valid on this fake only.
    fn list_token(&self, offset: usize) -> String {
        format!("{:020}", self.instance * 1_000_000_000 + offset as u64)
    }

    /// The offset a listing page token names, or `None` for a token this
    /// fake did not issue.
    fn list_offset(&self, token: &str) -> Option<usize> {
        if token.len() != 20 || !token.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let n: u64 = token.parse().ok()?;
        (n / 1_000_000_000 == self.instance).then_some((n % 1_000_000_000) as usize)
    }

    fn record(&mut self, r: Record) {
        // Gaps between history ids, as Gmail has.
        self.next_history += 3;
        let id = self.next_history;
        self.history.push((id, r));
    }

    pub fn current_history(&self) -> u64 {
        self.next_history
    }

    pub fn message(&self, id: &str) -> Option<&Msg> {
        self.messages.iter().find(|m| m.id == id)
    }

    pub fn labels_of(&self, id: &str) -> Vec<String> {
        self.message(id).map(|m| m.labels.iter().cloned().collect()).unwrap_or_default()
    }

    /// Adds a message as delivery would, recording it in the history.
    pub fn add(&mut self, m: Msg) {
        let id = m.id.clone();
        self.messages.push(m);
        self.record(Record::Added(id));
    }

    /// Deletes a message for good (not to Trash), recording it.
    pub fn delete(&mut self, id: &str) {
        self.messages.retain(|m| m.id != id);
        self.record(Record::Deleted(id.to_owned()));
    }

    /// Adds and removes labels as `messages.modify` does, recording what
    /// actually changed. False when there is no such message.
    pub fn modify(&mut self, id: &str, add: &[&str], remove: &[&str]) -> bool {
        let Some(m) = self.messages.iter_mut().find(|m| m.id == id) else {
            return false;
        };
        let added: Vec<String> = add.iter().filter(|l| m.labels.insert(l.to_string())).map(|l| l.to_string()).collect();
        let removed: Vec<String> = remove.iter().filter(|l| m.labels.remove(**l)).map(|l| l.to_string()).collect();
        if !added.is_empty() {
            self.record(Record::LabelsAdded(id.to_owned(), added));
        }
        if !removed.is_empty() {
            self.record(Record::LabelsRemoved(id.to_owned(), removed));
        }
        true
    }

    /// An access token the API accepts, as if just issued.
    pub fn issue_access(&mut self) -> String {
        let t = self.fresh("at-");
        self.access_tokens.insert(t.clone());
        t
    }

    /// Makes every access token issued so far invalid (they expired).
    pub fn expire_access_tokens(&mut self) {
        self.access_tokens.clear();
    }

    /// The listing order: newest first, by internal date, then id.
    fn listed(&self, include_spam_trash: bool) -> Vec<&Msg> {
        let mut v: Vec<&Msg> = self
            .messages
            .iter()
            .filter(|m| include_spam_trash || !(m.labels.contains("SPAM") || m.labels.contains("TRASH")))
            .collect();
        v.sort_by(|a, b| b.internal_date.cmp(&a.internal_date).then(b.id.cmp(&a.id)));
        v
    }

    /// Gives a file of message `id` a new attachment id, as Gmail hands out
    /// a different one on every read: the old one is refused from now on.
    pub fn rotate_attachment_id(&mut self, id: &str, old: &str, new: &str) {
        let m = self.messages.iter_mut().find(|m| m.id == id).expect("message");
        let bytes = m.attachments.remove(old).expect("attachment");
        m.attachments.insert(new.to_owned(), bytes);
        fn walk(p: &mut Value, old: &str, new: &str) {
            if let Some(aid) = p.get_mut("body").and_then(|b| b.get_mut("attachmentId")).filter(|a| *a == old) {
                *aid = json!(new);
            }
            if let Some(parts) = p.get_mut("parts").and_then(Value::as_array_mut) {
                parts.iter_mut().for_each(|c| walk(c, old, new));
            }
        }
        walk(&mut m.payload, old, new);
    }

    /// The `Message-ID` of a stored message, without angle brackets.
    fn message_id_of(m: &Msg) -> Option<String> {
        m.payload["headers"].as_array()?.iter().find_map(|h| {
            h["name"].as_str()?.eq_ignore_ascii_case("Message-ID").then(|| {
                h["value"].as_str().unwrap_or_default().trim().trim_start_matches('<').trim_end_matches('>').to_owned()
            })
        })
    }

    /// What Google's authorization page would do once the owner allows
    /// access: checks the request and returns the address the browser is
    /// sent to (the loopback redirect with a fresh code).
    pub fn authorize(&mut self, auth_url: &str) -> String {
        let url = url::Url::parse(auth_url).expect("authorization URL");
        let q: HashMap<String, String> = url.query_pairs().into_owned().collect();
        assert_eq!(q["client_id"], self.client_id);
        assert_eq!(q["response_type"], "code");
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q["access_type"], "offline");
        assert_eq!(q["prompt"], "consent");
        assert_eq!(q["scope"], "https://mail.google.com/");
        let redirect = q["redirect_uri"].clone();
        assert!(redirect.starts_with("http://127.0.0.1:"), "{redirect}");
        let code = self.fresh("4/code-");
        self.codes.insert(code.clone(), (q["code_challenge"].clone(), redirect.clone()));
        format!("{redirect}/?state={}&code={}&scope={}", q["state"], code, q["scope"])
    }
}

/// A running fake. The server lives as long as the test process.
#[derive(Clone)]
pub struct Fake {
    /// `http://127.0.0.1:<port>/`: the API base and the token endpoint's host.
    pub url: String,
    state: Arc<Mutex<State>>,
}

impl Fake {
    /// A fake mailbox for `email`, with Gmail's system labels and one user
    /// label (`Label_1`, "Receipts"), a client `test-client`/`test-secret`
    /// and one valid refresh token, `rt-initial`.
    pub fn start(email: &str) -> Fake {
        doormat_gmail::endpoints::allow_loopback_for_tests();
        let instance = INSTANCES.fetch_add(1, Ordering::SeqCst) + 1;
        let state = Arc::new(Mutex::new(State {
            email: email.to_owned(),
            messages: Vec::new(),
            labels: [
                "INBOX", "SPAM", "TRASH", "SENT", "DRAFT", "UNREAD", "STARRED", "IMPORTANT", "CHAT",
                "CATEGORY_UPDATES",
            ]
            .iter()
            .map(|l| (l.to_string(), l.to_string(), "system".to_string()))
            .chain([("Label_1".to_string(), "Receipts".to_string(), "user".to_string())])
            .collect(),
            history: Vec::new(),
            next_history: 1000,
            oldest_history: 0,
            client_id: "test-client".into(),
            client_secret: "test-secret".into(),
            access_tokens: HashSet::new(),
            refresh_tokens: ["rt-initial".to_string()].into_iter().collect(),
            codes: HashMap::new(),
            token_lifetime: 3600,
            calls: Vec::new(),
            scripted: VecDeque::new(),
            granted_scope: "https://mail.google.com/".into(),
            open: false,
            other_clients: HashMap::new(),
            rotate_refresh_tokens: false,
            before: VecDeque::new(),
            lose: VecDeque::new(),
            uploads: Vec::new(),
            send_as: vec![json!({"sendAsEmail": email, "displayName": "", "replyToAddress": "", "signature": "",
                                 "isPrimary": true, "isDefault": true})],
            instance,
            counter: 0,
        }));
        let std_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std_listener.set_nonblocking(true).unwrap();
        let port = std_listener.local_addr().unwrap().port();
        let shared = state.clone();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(async move {
                let listener = TcpListener::from_std(std_listener).unwrap();
                loop {
                    let Ok((sock, _)) = listener.accept().await else { continue };
                    let state = shared.clone();
                    tokio::spawn(async move { serve(sock, state).await });
                }
            });
        });
        Fake {
            url: format!("http://127.0.0.1:{port}/"),
            state,
        }
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Another client on this fake's token endpoint, with one valid
    /// refresh token; returns its file as the console downloads it.
    pub fn add_client(&self, id: &str, project: &str, refresh_token: &str) -> String {
        let secret = format!("{id}-secret");
        self.state()
            .other_clients
            .insert(id.to_owned(), (secret.clone(), [refresh_token.to_owned()].into_iter().collect()));
        json!({"installed": {
            "client_id": id, "project_id": project,
            "auth_uri": format!("{}o/oauth2/auth", self.url),
            "token_uri": format!("{}token", self.url),
            "client_secret": secret,
            "redirect_uris": ["http://localhost"],
        }})
        .to_string()
    }

    /// The client JSON as Google's console downloads it, pointing at this fake.
    pub fn client_json(&self) -> String {
        let s = self.state();
        json!({"installed": {
            "client_id": s.client_id, "project_id": "doormat-test",
            "auth_uri": format!("{}o/oauth2/auth", self.url),
            "token_uri": format!("{}token", self.url),
            "client_secret": s.client_secret,
            "redirect_uris": ["http://localhost"],
        }})
        .to_string()
    }

    /// Requests made so far whose description contains `needle`.
    pub fn count(&self, needle: &str) -> usize {
        self.state().calls.iter().filter(|c| c.contains(needle)).count()
    }
}

/// A plain message: a `text/plain` body, in the given labels.
pub fn simple(id: &str, date_ms: i64, labels: &[&str], subject: &str) -> Msg {
    let body = URL_SAFE_NO_PAD.encode(format!("Body of {subject}"));
    Msg {
        id: id.to_owned(),
        thread_id: format!("t{id}"),
        labels: labels.iter().map(|l| l.to_string()).collect(),
        internal_date: date_ms,
        payload: json!({
            "partId": "", "mimeType": "text/plain", "filename": "",
            "headers": [
                {"name": "From", "value": "Shop <shop@example.com>"},
                {"name": "To", "value": "me@example.com"},
                {"name": "Subject", "value": subject},
                {"name": "Message-ID", "value": format!("<{id}@example.com>")},
                {"name": "Content-Type", "value": "text/plain; charset=UTF-8"}
            ],
            "body": {"size": 10, "data": body}
        }),
        size: 1200,
        attachments: HashMap::new(),
    }
}

async fn serve(mut sock: tokio::net::TcpStream, state: Arc<Mutex<State>>) {
    let mut buf: Vec<u8> = Vec::new();
    loop {
        // Headers.
        let head_end = loop {
            if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break p + 4;
            }
            let mut chunk = [0u8; 8192];
            match sock.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
        let mut lines = head.split("\r\n");
        let request_line = lines.next().unwrap_or_default().to_owned();
        let mut headers = HashMap::new();
        for l in lines {
            if let Some((k, v)) = l.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
            }
        }
        let len: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
        while buf.len() < head_end + len {
            let mut chunk = [0u8; 8192];
            match sock.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
        let body = buf[head_end..head_end + len].to_vec();
        buf.drain(..head_end + len);
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or_default().to_owned();
        let target = parts.next().unwrap_or_default().to_owned();
        let (status, extra, payload, lose) = {
            let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
            let (status, extra, payload) = handle(&mut s, &method, &target, &headers, &body);
            let path = target.split('?').next().unwrap_or_default().to_owned();
            let lose = s.lose.iter().position(|(p, _)| path.ends_with(p.as_str())).map(|i| s.lose.remove(i).unwrap().1);
            (status, extra, payload, lose)
        };
        match lose {
            Some(Lose::Drop) => return,
            Some(Lose::Stall(t)) => {
                tokio::time::sleep(t).await;
                return;
            }
            None => {}
        }
        let text = payload.to_string();
        let reason = match status {
            200 => "OK",
            400 => "Bad Request",
            401 => "Unauthorized",
            500 => "Internal Server Error",
            503 => "Service Unavailable",
            403 => "Forbidden",
            404 => "Not Found",
            429 => "Too Many Requests",
            _ => "Error",
        };
        let mut out = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=UTF-8\r\nContent-Length: {}\r\n",
            text.len()
        );
        for (k, v) in extra {
            out.push_str(&format!("{k}: {v}\r\n"));
        }
        out.push_str("\r\n");
        out.push_str(&text);
        if sock.write_all(out.as_bytes()).await.is_err() {
            return;
        }
    }
}

fn error(status: u16, reason: &str, message: &str) -> (u16, Vec<(String, String)>, Value) {
    (
        status,
        Vec::new(),
        json!({"error": {"code": status, "message": message, "errors": [{"reason": reason, "message": message}]}}),
    )
}

fn handle(
    s: &mut State,
    method: &str,
    target: &str,
    headers: &HashMap<String, String>,
    body: &[u8],
) -> (u16, Vec<(String, String)>, Value) {
    let url = url::Url::parse(&format!("http://fake{target}")).unwrap();
    let path = url.path().to_owned();
    let q: HashMap<String, String> = url.query_pairs().into_owned().collect();
    s.calls.push(format!("{method} {path}{}", url.query().map(|q| format!("?{q}")).unwrap_or_default()));
    if let Some(i) = s.before.iter().position(|(p, _)| path.ends_with(p.as_str())) {
        let (_, run) = s.before.remove(i).unwrap();
        run(s);
    }
    if let Some(i) = s.scripted.iter().position(|f| path.contains(&f.path)) {
        let f = s.scripted.remove(i).unwrap();
        let extra = f.retry_after.map(|r| vec![("Retry-After".to_string(), r.to_string())]).unwrap_or_default();
        return (f.status, extra, f.body);
    }
    if path == "/token" {
        return token(s, body);
    }
    if path.starts_with("/upload/") {
        let bearer = headers.get("authorization").and_then(|a| a.strip_prefix("Bearer ")).unwrap_or_default();
        if !s.open && !s.access_tokens.contains(bearer) {
            return error(401, "authError", "Invalid Credentials");
        }
        if method != "POST" || path != "/upload/gmail/v1/users/me/messages/send" {
            return error(404, "notFound", "no such upload endpoint");
        }
        return upload_send(s, &q, headers, body);
    }
    let Some(rest) = path.strip_prefix("/gmail/v1/users/me/") else {
        return error(404, "notFound", "no such endpoint");
    };
    let bearer = headers.get("authorization").and_then(|a| a.strip_prefix("Bearer ")).unwrap_or_default();
    if !s.open && !s.access_tokens.contains(bearer) {
        return error(401, "authError", "Invalid Credentials");
    }
    let segments: Vec<&str> = rest.split('/').collect();
    match (method, segments.as_slice()) {
        ("GET", ["profile"]) => (
            200,
            vec![],
            json!({"emailAddress": s.email, "messagesTotal": s.messages.len(), "threadsTotal": s.messages.len(),
                   "historyId": s.current_history().to_string()}),
        ),
        ("GET", ["labels"]) => (
            200,
            vec![],
            json!({"labels": s.labels.iter().map(|(id, name, kind)| json!({"id": id, "name": name, "type": kind})).collect::<Vec<_>>()}),
        ),
        ("GET", ["settings", "sendAs"]) => (200, vec![], json!({"sendAs": s.send_as})),
        ("POST", ["messages", "send"]) => error(400, "badRequest", "this fake takes messages.send only through the upload address"),
        ("GET", ["messages"]) => {
            let max: usize = q.get("maxResults").and_then(|m| m.parse().ok()).unwrap_or(100);
            let label_ids: Vec<String> =
                url.query_pairs().filter(|(k, _)| k == "labelIds").map(|(_, v)| v.into_owned()).collect();
            let wanted_id = match q.get("q") {
                None => None,
                Some(query) => match query.strip_prefix("rfc822msgid:") {
                    Some(id) if !id.is_empty() && !id.contains(char::is_whitespace) => Some(id.to_owned()),
                    _ => return error(400, "invalidArgument", "this fake understands only q=rfc822msgid:<id>"),
                },
            };
            let offset = match q.get("pageToken") {
                None => 0,
                Some(t) => match s.list_offset(t) {
                    Some(o) => o,
                    None => return error(400, "invalidArgument", "Invalid pageToken"),
                },
            };
            let next_token = s.list_token(offset + max);
            let listed: Vec<&Msg> = s
                .listed(q.get("includeSpamTrash").is_some_and(|v| v == "true"))
                .into_iter()
                .filter(|m| label_ids.iter().all(|l| m.labels.contains(l)))
                .filter(|m| wanted_id.is_none() || State::message_id_of(m) == wanted_id)
                .collect();
            let page: Vec<Value> = listed
                .iter()
                .skip(offset)
                .take(max)
                .map(|m| json!({"id": m.id, "threadId": m.thread_id}))
                .collect();
            let mut out = json!({"messages": page, "resultSizeEstimate": listed.len()});
            if offset + max < listed.len() {
                out["nextPageToken"] = json!(next_token);
            }
            if page.is_empty() {
                out.as_object_mut().unwrap().remove("messages");
            }
            (200, vec![], out)
        }
        ("GET", ["messages", id]) => match s.message(id) {
            None => error(404, "notFound", "Requested entity was not found."),
            Some(m) => (
                200,
                vec![],
                json!({"id": m.id, "threadId": m.thread_id, "labelIds": m.labels.iter().collect::<Vec<_>>(),
                       "snippet": "", "historyId": "1", "internalDate": m.internal_date.to_string(),
                       "sizeEstimate": m.size, "payload": m.payload}),
            ),
        },
        ("GET", ["messages", id, "attachments", aid]) => match s.message(id).and_then(|m| m.attachments.get(*aid)) {
            None => error(404, "notFound", "Requested entity was not found."),
            Some(bytes) => (200, vec![], json!({"size": bytes.len(), "data": URL_SAFE_NO_PAD.encode(bytes)})),
        },
        ("POST", ["messages", id, verb]) => {
            let id = id.to_string();
            if s.message(&id).is_none() {
                return error(404, "notFound", "Requested entity was not found.");
            }
            match *verb {
                "modify" => {
                    let v: Value = serde_json::from_slice(body).unwrap_or_default();
                    let list = |k: &str| -> Vec<String> {
                        v[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()).unwrap_or_default()
                    };
                    let (add, remove) = (list("addLabelIds"), list("removeLabelIds"));
                    if s.labels_of(&id).iter().any(|l| l == "DRAFT") {
                        return error(400, "failedPrecondition", "You can't apply labels to draft messages.");
                    }
                    let add: Vec<&str> = add.iter().map(String::as_str).collect();
                    let remove: Vec<&str> = remove.iter().map(String::as_str).collect();
                    s.modify(&id, &add, &remove);
                }
                // As seen live: Trash becomes the only place label; user
                // labels and markers stay.
                "trash" => {
                    s.modify(&id, &["TRASH"], &["INBOX", "SPAM"]);
                }
                "untrash" => {
                    s.modify(&id, &[], &["TRASH"]);
                }
                _ => return error(404, "notFound", "no such method"),
            }
            let m = s.message(&id).unwrap();
            (200, vec![], json!({"id": m.id, "threadId": m.thread_id, "labelIds": m.labels.iter().collect::<Vec<_>>()}))
        }
        ("GET", ["history"]) => {
            let Some(start) = q.get("startHistoryId").and_then(|h| h.parse::<u64>().ok()) else {
                return error(400, "invalidArgument", "Invalid startHistoryId");
            };
            if start < s.oldest_history {
                return error(404, "notFound", "Requested entity was not found.");
            }
            let max: usize = q.get("maxResults").and_then(|m| m.parse().ok()).unwrap_or(100);
            // A history page token names this fake, the start it pages
            // through and an offset; any other is refused.
            let prefix = format!("h{}.{start}.", s.instance);
            let offset = match q.get("pageToken") {
                None => 0,
                Some(t) => match t.strip_prefix(&prefix).and_then(|o| o.parse::<usize>().ok()) {
                    Some(o) => o,
                    None => return error(400, "invalidArgument", "Invalid pageToken"),
                },
            };
            let after: Vec<&(u64, Record)> = s.history.iter().filter(|(id, _)| *id > start).collect();
            let page: Vec<Value> = after
                .iter()
                .skip(offset)
                .take(max)
                .map(|(id, r)| {
                    let m = |x: &str| json!({"id": x, "threadId": format!("t{x}")});
                    let mut rec = json!({"id": id.to_string()});
                    match r {
                        Record::Added(x) => {
                            rec["messages"] = json!([m(x)]);
                            rec["messagesAdded"] = json!([{"message": m(x)}]);
                        }
                        Record::Deleted(x) => {
                            rec["messages"] = json!([m(x)]);
                            rec["messagesDeleted"] = json!([{"message": m(x)}]);
                        }
                        Record::LabelsAdded(x, l) => {
                            rec["messages"] = json!([m(x)]);
                            rec["labelsAdded"] = json!([{"message": m(x), "labelIds": l}]);
                        }
                        Record::LabelsRemoved(x, l) => {
                            rec["messages"] = json!([m(x)]);
                            rec["labelsRemoved"] = json!([{"message": m(x), "labelIds": l}]);
                        }
                    }
                    rec
                })
                .collect();
            let mut out = json!({"historyId": s.current_history().to_string()});
            if !page.is_empty() {
                out["history"] = json!(page);
            }
            if offset + max < after.len() {
                out["nextPageToken"] = json!(format!("{prefix}{}", offset + max));
            }
            (200, vec![], out)
        }
        _ => error(404, "notFound", "no such endpoint"),
    }
}

/// `messages.send` through the upload address.
fn upload_send(
    s: &mut State,
    q: &HashMap<String, String>,
    headers: &HashMap<String, String>,
    body: &[u8],
) -> (u16, Vec<(String, String)>, Value) {
    let content_type = headers.get("content-type").cloned().unwrap_or_default();
    let upload_type = q.get("uploadType").cloned().unwrap_or_default();
    let (metadata, raw) = match upload_type.as_str() {
        "media" => {
            if !content_type.to_ascii_lowercase().starts_with("message/") {
                return error(400, "badContent", &format!("Media type '{content_type}' is not supported."));
            }
            (None, body.to_vec())
        }
        "multipart" => {
            let Some(boundary) = content_type
                .strip_prefix("multipart/related; boundary=")
                .map(|b| b.trim_matches('"').to_owned())
            else {
                return error(400, "badContent", "a multipart upload must be multipart/related");
            };
            match split_related(body, &boundary) {
                Some((meta, raw)) => (Some(meta), raw),
                None => return error(400, "badContent", "malformed multipart/related body"),
            }
        }
        _ => return error(400, "invalidArgument", "uploadType must be media or multipart here"),
    };
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let unfolded = head.replace("\r\n ", " ").replace("\r\n\t", "\t");
    let fields: Vec<(String, String)> = unfolded
        .split("\r\n")
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect();
    if !fields.iter().any(|(k, _)| ["to", "cc", "bcc"].contains(&k.to_ascii_lowercase().as_str())) {
        return error(400, "invalidArgument", "Recipient address required");
    }
    let thread = metadata
        .as_ref()
        .and_then(|m| m["threadId"].as_str().map(str::to_owned))
        .filter(|t| !t.is_empty());
    let id = format!("{:016x}", 0x5e00_0000_0000u64 + s.uploads.len() as u64 + 1);
    let m = Msg {
        id: id.clone(),
        thread_id: thread.unwrap_or_else(|| format!("t{id}")),
        labels: ["SENT".to_string()].into_iter().collect(),
        internal_date: 1_800_000_000_000 + s.uploads.len() as i64,
        payload: json!({
            "partId": "", "mimeType": "text/plain", "filename": "",
            "headers": fields.iter().map(|(k, v)| json!({"name": k, "value": v})).collect::<Vec<_>>(),
            "body": {"size": rest.len(), "data": URL_SAFE_NO_PAD.encode(rest)}
        }),
        size: raw.len() as u64,
        attachments: HashMap::new(),
    };
    let answer = json!({"id": m.id, "threadId": m.thread_id, "labelIds": ["SENT"]});
    s.uploads.push(Upload { upload_type, metadata, raw, id });
    s.add(m);
    (200, vec![], answer)
}

/// The two parts of a `multipart/related` upload: the JSON resource and
/// the `message/*` media, each with its own `Content-Type`.
fn split_related(body: &[u8], boundary: &str) -> Option<(Value, Vec<u8>)> {
    let delimiter = format!("--{boundary}");
    let text = body;
    let find = |from: usize, needle: &[u8]| text[from..].windows(needle.len()).position(|w| w == needle).map(|p| p + from);
    let first = find(0, delimiter.as_bytes())?;
    let mut parts = Vec::new();
    let mut at = first + delimiter.len();
    loop {
        if text[at..].starts_with(b"--") {
            break;
        }
        let start = at + 2; // CRLF after the delimiter
        let next = find(start, format!("\r\n{delimiter}").as_bytes())?;
        parts.push(&text[start..next]);
        at = next + 2 + delimiter.len();
    }
    let [meta, media] = parts.as_slice() else { return None };
    let split = |p: &[u8]| -> Option<(String, Vec<u8>)> {
        let end = p.windows(4).position(|w| w == b"\r\n\r\n")?;
        Some((String::from_utf8_lossy(&p[..end]).to_ascii_lowercase(), p[end + 4..].to_vec()))
    };
    let (meta_head, meta_body) = split(meta)?;
    let (media_head, media_body) = split(media)?;
    if !meta_head.contains("content-type: application/json") || !media_head.contains("content-type: message/") {
        return None;
    }
    Some((serde_json::from_slice(&meta_body).ok()?, media_body))
}

fn token(s: &mut State, body: &[u8]) -> (u16, Vec<(String, String)>, Value) {
    let form: HashMap<String, String> = url::form_urlencoded::parse(body).into_owned().collect();
    let bad = |e: &str| (400, Vec::new(), json!({"error": e, "error_description": "fake"}));
    let id = form.get("client_id").cloned().unwrap_or_default();
    let primary = id == s.client_id && form.get("client_secret") == Some(&s.client_secret);
    let other = s
        .other_clients
        .get(&id)
        .is_some_and(|(secret, _)| form.get("client_secret") == Some(secret));
    if !primary && !other {
        return (401, Vec::new(), json!({"error": "invalid_client", "error_description": "The OAuth client was not found."}));
    }
    match form.get("grant_type").map(String::as_str) {
        Some("refresh_token") => {
            let rt = form.get("refresh_token").cloned().unwrap_or_default();
            let valid = if primary {
                s.refresh_tokens.contains(&rt)
            } else {
                s.other_clients.get(&id).is_some_and(|(_, tokens)| tokens.contains(&rt))
            };
            if !valid {
                return bad("invalid_grant");
            }
            let at = s.issue_access();
            let mut out =
                json!({"access_token": at, "expires_in": s.token_lifetime, "token_type": "Bearer", "scope": s.granted_scope});
            if s.rotate_refresh_tokens {
                let new = s.fresh("rt-rotated-");
                if primary {
                    s.refresh_tokens.remove(&rt);
                    s.refresh_tokens.insert(new.clone());
                } else if let Some((_, tokens)) = s.other_clients.get_mut(&id) {
                    tokens.remove(&rt);
                    tokens.insert(new.clone());
                }
                out["refresh_token"] = json!(new);
            }
            (200, Vec::new(), out)
        }
        Some("authorization_code") => {
            let code = form.get("code").cloned().unwrap_or_default();
            let Some((challenge, redirect)) = s.codes.remove(&code) else {
                return bad("invalid_grant");
            };
            let verifier = form.get("code_verifier").cloned().unwrap_or_default();
            let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, verifier.as_bytes());
            if URL_SAFE_NO_PAD.encode(digest.as_ref()) != challenge {
                return bad("invalid_grant");
            }
            if form.get("redirect_uri") != Some(&redirect) {
                return bad("redirect_uri_mismatch");
            }
            let rt = s.fresh("rt-");
            s.refresh_tokens.insert(rt.clone());
            let at = s.issue_access();
            (
                200,
                Vec::new(),
                json!({"access_token": at, "expires_in": s.token_lifetime, "refresh_token": rt,
                       "token_type": "Bearer", "scope": s.granted_scope}),
            )
        }
        _ => bad("unsupported_grant_type"),
    }
}
