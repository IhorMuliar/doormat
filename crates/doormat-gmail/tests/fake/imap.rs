//! A fake of Gmail's IMAP server for the instant-mail connection, in
//! process on a loopback port: plain TCP (the client allows that only for
//! a routed loopback fake in a debug build), scripted by the test.
//!
//! It answers the five commands the client may send the way Gmail's own
//! transcripts show them (greeting, `CAPABILITY`, `AUTHENTICATE XOAUTH2`
//! with SASL-IR and the error challenge `+ eyJzdGF0dXMiOiI0MDAi...`,
//! `EXAMINE INBOX`, `IDLE`/`DONE`) and records every line the client sends,
//! so a test can check it sent nothing else. A sign-in is accepted when its
//! `user=` is one of the served mailboxes and its bearer token is one their
//! token endpoint issued and has not expired.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use super::Fake;

/// Google's error challenge for a refused XOAUTH2 response, as recorded in
/// the field (`{"status":"400","schemes":"Bearer","scope":"https://mail.google.com/"}`).
pub const ERROR_CHALLENGE: &str =
    "eyJzdGF0dXMiOiI0MDAiLCJzY2hlbWVzIjoiQmVhcmVyIiwic2NvcGUiOiJodHRwczovL21haWwuZ29vZ2xlLmNvbS8ifQ==";

/// Gmail's answer to a token it does not accept.
pub const INVALID_CREDENTIALS: &str = "[AUTHENTICATIONFAILED] Invalid credentials (Failure)";

/// Gmail's answer when a Workspace admin turned IMAP off.
pub const IMAP_DISABLED: &str =
    "[ALERT] IMAP access is disabled for your domain. Please contact your domain administrator for questions about this feature. (Failure)";

/// Gmail's answer over its connection limit.
pub const TOO_MANY: &str = "[ALERT] Too many simultaneous connections. (Failure)";

/// What one connection is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Command,
    /// Sent the error challenge for this tag; refuse with this text once
    /// the empty response comes.
    Challenged(String, String),
    /// Waiting for the initial response a client without SASL-IR sends.
    Initial(String),
    Idle(String),
}

struct Conn {
    id: u64,
    user: Option<String>,
    idling: bool,
    tx: UnboundedSender<Vec<u8>>,
}

/// Everything the fake knows; tests read and change it.
#[derive(Default)]
pub struct ImapState {
    /// The mailboxes served: their address and the API fake whose token
    /// endpoint issues their tokens.
    accounts: Vec<(String, Fake)>,
    /// Refuse every sign-in with this text (after the error challenge).
    pub refuse: Option<String>,
    /// Never answer `DONE`.
    pub silent_done: bool,
    /// Say nothing after accepting a connection.
    pub silent_greeting: bool,
    /// Offer SASL-IR (Gmail does).
    pub no_sasl_ir: bool,
    /// Answer the empty response to the error challenge with another
    /// challenge, for ever.
    pub endless_challenge: bool,
    /// Bytes sent right after the next `+ idling`, once.
    pub after_idle: Option<Vec<u8>>,
    /// Answer a sign-in with `* BYE` and close, instead of anything else.
    pub bye_on_login: Option<String>,
    /// Send an untagged `* OK` before every `+` it sends.
    pub chatty: bool,
    /// Answer `EXAMINE` with an untagged line every 50 ms and never the
    /// tagged completion.
    pub trickle_examine: bool,
    /// Report `* 7 EXISTS` between `DONE` and its `OK`.
    pub exists_after_done: bool,
    /// Refuse every `IDLE` from now on with `NO`.
    pub refuse_idle: bool,
    /// Answer `DONE` this much later.
    pub slow_done: Option<Duration>,
    /// Every line clients sent, prefixed with their connection number.
    pub log: Vec<(u64, String)>,
    pub connections: u64,
    pub logins: u32,
    pub idles: u32,
    pub dones: u32,
    conns: Vec<Conn>,
}

/// A running fake. The server lives as long as the test process.
#[derive(Clone)]
pub struct ImapFake {
    pub addr: SocketAddr,
    state: Arc<Mutex<ImapState>>,
}

impl ImapFake {
    /// A fake serving no mailbox yet.
    pub fn start() -> ImapFake {
        let std_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std_listener.set_nonblocking(true).unwrap();
        let addr = std_listener.local_addr().unwrap();
        let state = Arc::new(Mutex::new(ImapState::default()));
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
        ImapFake { addr, state }
    }

    /// Serves `api`'s mailbox, and routes the Gmail crate's push for that
    /// API address here, with `timing` if given.
    pub fn serve(&self, api: &Fake, timing: Option<doormat_gmail::ImapTiming>) {
        let email = api.state().email.clone();
        self.state().accounts.push((email, api.clone()));
        doormat_gmail::push::route_for_tests(&api.url, self.addr, timing);
    }

    pub fn state(&self) -> MutexGuard<'_, ImapState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Sends raw bytes on every connection of `user` that is idling;
    /// returns how many got them.
    pub fn send(&self, user: &str, bytes: &[u8]) -> usize {
        let s = self.state();
        s.conns
            .iter()
            .filter(|c| c.idling && c.user.as_deref() == Some(user))
            .filter(|c| c.tx.send(bytes.to_vec()).is_ok())
            .count()
    }

    /// `* BYE text` on `user`'s connections, which then close.
    pub fn bye(&self, user: &str, text: &str) -> usize {
        let n = self.send(user, format!("* BYE {text}\r\n").as_bytes());
        self.hang_up(user);
        n
    }

    /// Closes `user`'s connections without a word.
    pub fn hang_up(&self, user: &str) {
        let s = self.state();
        for c in s.conns.iter().filter(|c| c.user.as_deref() == Some(user)) {
            let _ = c.tx.send(Vec::new());
        }
    }

    /// How many of `user`'s connections are in IDLE now.
    pub fn idling(&self, user: &str) -> usize {
        self.state().conns.iter().filter(|c| c.idling && c.user.as_deref() == Some(user)).count()
    }

    /// The command words clients sent (`CAPABILITY`, `AUTHENTICATE`, ...,
    /// `DONE`, and `""` for an empty line), in order.
    pub fn commands(&self) -> Vec<String> {
        self.state()
            .log
            .iter()
            .map(|(_, l)| {
                if l == "DONE" || l.is_empty() {
                    return l.clone();
                }
                l.split_whitespace().nth(1).unwrap_or("?").to_ascii_uppercase()
            })
            .collect()
    }

    /// Waits until `what` holds, for up to `within`.
    pub fn wait_for(&self, within: Duration, what: impl Fn(&ImapState) -> bool) -> bool {
        let end = std::time::Instant::now() + within;
        while std::time::Instant::now() < end {
            if what(&self.state()) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        what(&self.state())
    }
}

fn token_valid(s: &ImapState, user: &str, token: &str) -> bool {
    s.accounts.iter().any(|(email, _)| email == user)
        && s.accounts.iter().any(|(_, api)| api.state().access_tokens.contains(token))
}

/// The user and token of an XOAUTH2 initial response, if it is one.
fn xoauth2(b64: &str) -> Option<(String, String)> {
    let raw = String::from_utf8(STANDARD.decode(b64.trim()).ok()?).ok()?;
    let rest = raw.strip_prefix("user=")?;
    let (user, rest) = rest.split_once('\x01')?;
    let token = rest.strip_prefix("auth=Bearer ")?.strip_suffix("\x01\x01")?;
    Some((user.to_owned(), token.to_owned()))
}

async fn serve(sock: tokio::net::TcpStream, state: Arc<Mutex<ImapState>>) {
    let lock = || state.lock().unwrap_or_else(|e| e.into_inner());
    let (read, mut write) = sock.into_split();
    let mut lines = BufReader::new(read).lines();
    let (tx, mut rx) = unbounded_channel::<Vec<u8>>();
    let later_tx = tx.clone();
    let (id, silent) = {
        let mut s = lock();
        s.connections += 1;
        let id = s.connections;
        s.conns.push(Conn { id, user: None, idling: false, tx });
        (id, s.silent_greeting)
    };
    let forget = |state: &Arc<Mutex<ImapState>>| {
        state.lock().unwrap_or_else(|e| e.into_inner()).conns.retain(|c| c.id != id);
    };
    if silent {
        // Holds the connection open and says nothing.
        let _ = lines.next_line().await;
        forget(&state);
        return;
    }
    if write.write_all(b"* OK Gimap ready for requests from 127.0.0.1 fake\r\n").await.is_err() {
        forget(&state);
        return;
    }
    let mut mode = Mode::Command;
    loop {
        let line = tokio::select! {
            l = lines.next_line() => match l {
                Ok(Some(l)) => l,
                _ => break,
            },
            Some(bytes) = rx.recv() => {
                if bytes.is_empty() || write.write_all(&bytes).await.is_err() {
                    break;
                }
                continue;
            }
        };
        let reply = {
            let mut s = lock();
            s.log.push((id, line.clone()));
            respond(&mut s, id, &mut mode, &line)
        };
        if let Some((after, bytes)) = reply.later {
            let tx = later_tx.clone();
            tokio::spawn(async move {
                tokio::time::sleep(after).await;
                let _ = tx.send(bytes);
            });
        }
        if reply.trickle {
            let tx = later_tx.clone();
            tokio::spawn(async move {
                while tx.send(b"* OK [UNSEEN 1] still opening\r\n".to_vec()).is_ok() {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            });
        }
        if write.write_all(&reply.now).await.is_err() {
            break;
        }
        if reply.close {
            break;
        }
    }
    forget(&state);
}

/// What to send for one client line: now, later, as a trickle; and
/// whether to close after.
#[derive(Default)]
struct Reply {
    now: Vec<u8>,
    later: Option<(Duration, Vec<u8>)>,
    trickle: bool,
    close: bool,
}

impl From<Vec<u8>> for Reply {
    fn from(now: Vec<u8>) -> Self {
        Reply { now, ..Reply::default() }
    }
}

/// `+ text`, after an untagged line when the fake is chatty.
fn plus(s: &ImapState, text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    if s.chatty {
        out.extend_from_slice(b"* OK [ALERT] chatty fake\r\n");
    }
    out.extend_from_slice(format!("+ {text}\r\n").as_bytes());
    out
}

fn respond(s: &mut ImapState, id: u64, mode: &mut Mode, line: &str) -> Reply {
    let set_idling = |s: &mut ImapState, on: bool| {
        if let Some(c) = s.conns.iter_mut().find(|c| c.id == id) {
            c.idling = on;
        }
    };
    match mode.clone() {
        Mode::Idle(tag) => {
            if line != "DONE" {
                return b"* BAD expected DONE\r\n".to_vec().into();
            }
            s.dones += 1;
            set_idling(s, false);
            *mode = Mode::Command;
            if s.silent_done {
                return Reply::default();
            }
            let mut out = Vec::new();
            if s.exists_after_done {
                out.extend_from_slice(b"* 7 EXISTS\r\n");
            }
            out.extend_from_slice(format!("{tag} OK IDLE terminated (Success)\r\n").as_bytes());
            if let Some(after) = s.slow_done {
                return Reply {
                    later: Some((after, out)),
                    ..Reply::default()
                };
            }
            return out.into();
        }
        Mode::Challenged(tag, text) => {
            if s.endless_challenge {
                return plus(s, ERROR_CHALLENGE).into();
            }
            *mode = Mode::Command;
            if !line.is_empty() {
                return format!("{tag} BAD expected an empty response\r\n").into_bytes().into();
            }
            return format!("{tag} NO {text}\r\n").into_bytes().into();
        }
        Mode::Initial(tag) => {
            *mode = Mode::Command;
            return sign_in(s, id, mode, &tag, line);
        }
        Mode::Command => {}
    }
    let mut words = line.splitn(3, ' ');
    let tag = words.next().unwrap_or_default().to_owned();
    let command = words.next().unwrap_or_default().to_ascii_uppercase();
    let rest = words.next().unwrap_or_default();
    let signed_in = s.conns.iter().any(|c| c.id == id && c.user.is_some());
    match command.as_str() {
        "CAPABILITY" => {
            let ir = if s.no_sasl_ir { "" } else { " SASL-IR" };
            format!(
                "* CAPABILITY IMAP4rev1 UNSELECT IDLE NAMESPACE QUOTA ID XLIST CHILDREN X-GM-EXT-1 XYZZY{ir} AUTH=XOAUTH2 AUTH=PLAIN AUTH=PLAIN-CLIENTTOKEN AUTH=OAUTHBEARER AUTH=XOAUTH\r\n{tag} OK Thats all she wrote! fake\r\n"
            )
            .into_bytes()
            .into()
        }
        "AUTHENTICATE" => {
            let mut args = rest.split_whitespace();
            if !args.next().is_some_and(|m| m.eq_ignore_ascii_case("XOAUTH2")) {
                return format!("{tag} NO unsupported mechanism\r\n").into_bytes().into();
            }
            match args.next() {
                Some(ir) => sign_in(s, id, mode, &tag, ir),
                None => {
                    *mode = Mode::Initial(tag);
                    plus(s, "").into()
                }
            }
        }
        "EXAMINE" if signed_in && s.trickle_examine => Reply {
            trickle: true,
            ..Reply::default()
        },
        "EXAMINE" if signed_in => format!(
            "* FLAGS (\\Answered \\Flagged \\Draft \\Deleted \\Seen $NotPhishing $Phishing)\r\n\
             * OK [PERMANENTFLAGS ()] Flags permitted.\r\n* OK [UIDVALIDITY 1] UIDs valid.\r\n* 5 EXISTS\r\n\
             * 0 RECENT\r\n* OK [UIDNEXT 6] Predicted next UID.\r\n* OK [HIGHESTMODSEQ 100]\r\n\
             {tag} OK [READ-ONLY] {rest} selected. (Success)\r\n"
        )
        .into_bytes()
        .into(),
        "IDLE" if signed_in && s.refuse_idle => format!("{tag} NO no IDLE now (Failure)\r\n").into_bytes().into(),
        "IDLE" if signed_in => {
            s.idles += 1;
            set_idling(s, true);
            *mode = Mode::Idle(tag);
            let mut out = plus(s, "idling");
            if let Some(extra) = s.after_idle.take() {
                out.extend_from_slice(&extra);
            }
            out.into()
        }
        _ => format!("{tag} BAD Unknown command fake\r\n").into_bytes().into(),
    }
}

fn sign_in(s: &mut ImapState, id: u64, mode: &mut Mode, tag: &str, ir: &str) -> Reply {
    s.logins += 1;
    if let Some(text) = &s.bye_on_login {
        return Reply {
            now: format!("* BYE {text}\r\n").into_bytes(),
            close: true,
            ..Reply::default()
        };
    }
    let who = xoauth2(ir);
    let refusal = match (&s.refuse, &who) {
        (Some(text), _) => Some(text.clone()),
        (None, Some((user, token))) if token_valid(s, user, token) => None,
        _ => Some(INVALID_CREDENTIALS.to_owned()),
    };
    match refusal {
        None => {
            let user = who.map(|(u, _)| u).unwrap_or_default();
            if let Some(c) = s.conns.iter_mut().find(|c| c.id == id) {
                c.user = Some(user.clone());
            }
            format!("{tag} OK {user} authenticated (Success)\r\n").into_bytes().into()
        }
        Some(text) => {
            *mode = Mode::Challenged(tag.to_owned(), text);
            plus(s, ERROR_CHALLENGE).into()
        }
    }
}
