//! Instant mail for Gmail: one IMAP connection per account, held in IDLE
//! (RFC 2177) on the INBOX and used only as a wake-up signal. Everything
//! the sync reads and writes stays on the Gmail API.
//!
//! Gmail's own push (`users.watch` publishing to a Cloud Pub/Sub topic) was
//! not used: Pub/Sub needs billing enabled, with a payment card, on the
//! project, and the topic must belong to the same project as the OAuth
//! client, so every per-account "Personal" project would need one. IMAP
//! IDLE needs nothing but the `https://mail.google.com/` scope.
//!
//! # The connection
//!
//! [`GmailPush`] connects to [`IMAP_HOST`] on [`IMAP_PORT`] over TLS, with
//! the system's certificate verification for that name (the only target;
//! see [`crate::endpoints`]), and then writes exactly these, nothing else:
//!
//! 1. `CAPABILITY` (after the greeting): `IDLE` and `AUTH=XOAUTH2` must be
//!    offered.
//! 2. `AUTHENTICATE XOAUTH2 <initial response>` with the account's current
//!    access token (SASL-IR, RFC 4959; without it the response follows the
//!    server's `+`). A refusal comes as a `+` challenge carrying Google's
//!    error JSON, answered with an empty line as Google's page says, then
//!    the tagged `NO`. The first refusal on a connect is retried once on a
//!    new connection with a freshly refreshed token (the cached one may
//!    have been revoked); a second refusal is final for this stream.
//! 3. `EXAMINE INBOX`: read-only, so the connection cannot change anything.
//! 4. `IDLE`, and after [`ImapTiming::reidle`] (8 minutes) `DONE` and
//!    `IDLE` again. RFC 2177 allows 29 minutes, but Gmail is commonly
//!    observed to stop reporting, or drop the connection, after about 10
//!    minutes of IDLE (MailKit's IDLE example re-enters every 9 minutes for
//!    that reason); 8 leaves two minutes of margin.
//!
//! An untagged `EXISTS`, `EXPUNGE` or `FETCH` while idling is
//! [`PushEvent::Changed`]: responses that came in one read count once.
//! A change is followed by one more `Changed` [`ImapTiming::echo`] later
//! (no network involved), in case the API's history lags the IMAP view of
//! the same mailbox; a later change pushes it back.
//!
//! # Ending and dead connections
//!
//! - Every command's answer, the `+` that starts an IDLE and the tagged
//!   `OK` that answers `DONE` must come within [`ImapTiming::command`]
//!   (20 s); otherwise the connection is dead ([`BackendError::Network`]).
//!   The IDLE renewal is that probe, every 8 minutes; the socket's TCP
//!   keep-alive (probes after 60 s of silence, every 15 s) notices a
//!   connection a sleep or a NAT broke within about three minutes, in the
//!   kernel, without waking the process.
//! - Gmail ends a session signed in with OAuth when its access token
//!   expires (about an hour). So each connection takes a token valid for at
//!   least [`ImapTiming::min_session`] and is replaced, with a fresh token,
//!   a minute before that token's expiry, reporting
//!   [`PushEvent::Connected`] again (one catch-up pass).
//! - `* BYE` (the server closing) is a network error, retried.
//!
//! # Refusals
//!
//! Each ends this stream with [`BackendError::Refused`], so the caller
//! keeps polling and tries again much later, never in a loop and never as
//! the account's sync failing (the API sign-in is fine):
//!
//! | Gmail's answer to the sign-in (as observed in the field) | Meaning |
//! |---|---|
//! | `NO [ALERT] IMAP access is disabled for your domain. ... (Failure)` | a Workspace admin turned IMAP off |
//! | `NO [ALERT] Too many simultaneous connections. (Failure)` | over Gmail's 15 IMAP connections per account |
//! | `NO [AUTHENTICATIONFAILED] Invalid credentials (Failure)`, or any other `NO` | the login refused although the API works |
//!
//! A certificate that does not verify (a proxy that intercepts TLS) is a
//! refusal too. An unreachable host (a network that blocks port 993) is a
//! network error, retried with the caller's backoff.
//!
//! # Hostile input
//!
//! What Gmail relays in an untagged `FETCH` may be a sender's bytes; see
//! [`crate::imap`] for the framing rules that keep it from being taken for
//! a completion, and the bounds on lines, literals and responses. More
//! than [`MAX_STRAY_CONTINUATIONS`] unasked-for `+` lines, or a second
//! challenge during the sign-in, end the connection.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use doormat_model::{BackendError, BackendResult, PushEvent, PushFuture, PushStream};
use reqwest::Url;
use rustls_platform_verifier::BuilderVerifierExt;
use tokio::net::TcpStream;

use crate::auth::Tokens;
use crate::endpoints::{Endpoint, IMAP_HOST, IMAP_PORT, google_endpoint, loopback_allowed, loopback_host};
use crate::imap::{Response, Status, Untagged, Wire, WireError, xoauth2, xoauth2_error};

/// The most `+` lines accepted on one connection besides the one that
/// starts each IDLE.
pub const MAX_STRAY_CONTINUATIONS: u32 = 8;

/// The connection's timings (see the module docs). Tests shorten them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImapTiming {
    /// How long one IDLE lasts before `DONE` and a new `IDLE`.
    pub reidle: Duration,
    /// How long any answer may take: the greeting, each command's
    /// completion, the `+` of an IDLE, the `OK` after `DONE`.
    pub command: Duration,
    /// How long after a change the follow-up `Changed` comes.
    pub echo: Duration,
    /// The least validity an access token must have left to open a
    /// connection with; one closer to expiry is refreshed first.
    pub min_session: Duration,
}

impl Default for ImapTiming {
    fn default() -> Self {
        ImapTiming {
            reidle: Duration::from_secs(8 * 60),
            command: Duration::from_secs(20),
            echo: Duration::from_secs(4),
            min_session: Duration::from_secs(10 * 60),
        }
    }
}

/// How long opening the TCP connection, and the TLS handshake, may take.
const CONNECT: Duration = doormat_net::CONNECT_TIMEOUT;

/// A session is replaced this long before its access token expires.
const BEFORE_EXPIRY: Duration = Duration::from_secs(60);

/// Where an account's IMAP connection goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    /// [`IMAP_HOST`]:[`IMAP_PORT`] over TLS.
    Gmail,
    /// A fake on the loopback address, in plain TCP: debug-build tests only.
    Loopback(SocketAddr),
}

/// What an account's push stream is made from.
#[derive(Debug, Clone)]
pub(crate) struct ImapSettings {
    /// The address XOAUTH2 names (`user=`).
    pub address: String,
    pub target: Target,
    pub timing: ImapTiming,
}

type Route = (String, SocketAddr, Option<ImapTiming>);

/// Loopback API addresses and the fake IMAP server that goes with each.
static ROUTES: Mutex<Vec<Route>> = Mutex::new(Vec::new());

fn api_key(url: &Url) -> String {
    let mut s = url.as_str().to_owned();
    if !s.ends_with('/') {
        s.push('/');
    }
    s
}

/// Pairs a fake Gmail API on the loopback address with a fake IMAP server
/// on the loopback address (and, optionally, shortened timings), for the
/// rest of the process. Effective only in a debug build after
/// [`crate::endpoints::allow_loopback_for_tests`]; an account whose API
/// address is a loopback one without a route has no push at all, so a
/// test can never reach Gmail's IMAP.
#[doc(hidden)]
pub fn route_for_tests(api_base: &str, imap: SocketAddr, timing: Option<ImapTiming>) {
    if !cfg!(debug_assertions) || !imap.ip().is_loopback() {
        return;
    }
    let Ok(url) = Url::parse(api_base.trim()) else { return };
    let key = api_key(&url);
    let mut routes = ROUTES.lock().unwrap_or_else(|e| e.into_inner());
    routes.retain(|(k, _, _)| *k != key);
    routes.push((key, imap, timing));
}

/// The IMAP target for an account whose Gmail API address is `api`: Gmail
/// for Google's own API, a routed fake for a loopback one in a debug
/// build's tests, else none.
pub(crate) fn target_for(api: &Url) -> Option<(Target, Option<ImapTiming>)> {
    if google_endpoint(api, Endpoint::Api) {
        return Some((Target::Gmail, None));
    }
    if !(loopback_allowed() && loopback_host(api)) {
        return None;
    }
    let key = api_key(api);
    ROUTES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(k, _, _)| *k == key)
        .map(|(_, addr, timing)| (Target::Loopback(*addr), *timing))
}

/// One Gmail account's instant-mail connection (see the module docs). Made
/// without network traffic; connects on the first [`next`](PushStream::next).
pub(crate) struct GmailPush {
    tokens: Tokens,
    settings: ImapSettings,
    tls: Option<Arc<rustls::ClientConfig>>,
    conn: Option<Session>,
    /// When the follow-up of the last change is due.
    echo_at: Option<Instant>,
}

impl GmailPush {
    pub(crate) fn new(tokens: Tokens, settings: ImapSettings) -> Self {
        GmailPush {
            tokens,
            settings,
            tls: None,
            conn: None,
            echo_at: None,
        }
    }

    async fn next_event(&mut self) -> BackendResult<PushEvent> {
        let timing = self.settings.timing;
        loop {
            let Some(session) = self.conn.as_mut() else {
                let session = self.connect().await?;
                self.conn = Some(session);
                self.echo_at = None;
                return Ok(PushEvent::Connected);
            };
            match session.wait(&timing, self.echo_at).await {
                Ok(Woke::Changed) => {
                    self.echo_at = Some(Instant::now() + timing.echo);
                    return Ok(PushEvent::Changed);
                }
                Ok(Woke::Echo) => {
                    self.echo_at = None;
                    return Ok(PushEvent::Changed);
                }
                // Its token is about to lapse: a new session now.
                Ok(Woke::Renew) => self.conn = None,
                Err(e) => {
                    self.conn = None;
                    return Err(e);
                }
            }
        }
    }

    async fn connect(&mut self) -> BackendResult<Session> {
        let timing = self.settings.timing;
        let mut retried = false;
        loop {
            let (token, expires) = self.tokens.access_lasting(timing.min_session).await?;
            let mut wire = self.open().await?;
            let sasl_ir = hello(&mut wire, timing.command).await?;
            match authenticate(&mut wire, &self.settings.address, &token, sasl_ir, timing.command).await? {
                None => {}
                Some((Refusal::Credentials, _)) if !retried => {
                    // Perhaps revoked or expired early: once more with a
                    // token fresh from Google, on a new connection.
                    self.tokens.invalidate(&token).await;
                    retried = true;
                    continue;
                }
                Some((kind, text)) => return Err(kind.error(&text)),
            }
            examine(&mut wire, timing.command).await?;
            let now = Instant::now();
            let mut session = Session {
                wire,
                idle: String::new(),
                since: now,
                ends: expires.checked_sub(BEFORE_EXPIRY).filter(|t| *t > now).unwrap_or(expires),
                unsure: false,
                pending: false,
                stray: 0,
            };
            session.start_idle(&timing).await?;
            return Ok(session);
        }
    }

    /// The transport, TLS handshake included, before anything is written.
    async fn open(&mut self) -> BackendResult<Wire> {
        match self.settings.target {
            Target::Gmail => {
                let tcp = within(CONNECT, async {
                    TcpStream::connect((IMAP_HOST, IMAP_PORT))
                        .await
                        .map_err(|e| BackendError::Network(format!("cannot reach {IMAP_HOST}:{IMAP_PORT}: {e}")))
                })
                .await?;
                keep_alive(&tcp);
                let config = self.tls()?;
                let name = rustls::pki_types::ServerName::try_from(IMAP_HOST)
                    .map_err(|e| BackendError::Config(format!("{IMAP_HOST}: {e}")))?;
                let tls = within(CONNECT, async {
                    tokio_rustls::TlsConnector::from(config).connect(name, tcp).await.map_err(tls_error)
                })
                .await?;
                Ok(Wire::new(Box::new(tls)))
            }
            Target::Loopback(addr) => {
                if !(loopback_allowed() && addr.ip().is_loopback()) {
                    return Err(BackendError::Config("a test IMAP address outside a debug build's tests".into()));
                }
                let tcp = within(CONNECT, async {
                    TcpStream::connect(addr)
                        .await
                        .map_err(|e| BackendError::Network(format!("cannot reach {addr}: {e}")))
                })
                .await?;
                Ok(Wire::new(Box::new(tcp)))
            }
        }
    }

    /// TLS 1.2 or 1.3 with the system's certificate verification, made once
    /// per stream.
    fn tls(&mut self) -> BackendResult<Arc<rustls::ClientConfig>> {
        if let Some(c) = &self.tls {
            return Ok(c.clone());
        }
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .and_then(|b| b.with_platform_verifier())
            .map_err(|e| BackendError::Config(format!("cannot set up TLS: {e}")))?
            .with_no_client_auth();
        let config = Arc::new(config);
        self.tls = Some(config.clone());
        Ok(config)
    }
}

impl PushStream for GmailPush {
    fn next(&mut self) -> PushFuture<'_> {
        Box::pin(self.next_event())
    }

    fn reset(&mut self) {
        self.conn = None;
    }
}

/// TCP keep-alive on the socket: probes after 60 s of silence, every 15 s.
fn keep_alive(tcp: &TcpStream) {
    let ka = socket2::TcpKeepalive::new()
        .with_time(Duration::from_secs(60))
        .with_interval(Duration::from_secs(15));
    let _ = socket2::SockRef::from(tcp).set_tcp_keepalive(&ka);
}

/// A TLS failure: a certificate that does not verify will not verify on
/// the next try either, so it is a refusal; the rest is the network.
fn tls_error(e: std::io::Error) -> BackendError {
    match e.get_ref().and_then(|inner| inner.downcast_ref::<rustls::Error>()) {
        Some(rustls::Error::InvalidCertificate(c)) => BackendError::Refused(format!(
            "{IMAP_HOST}'s certificate did not verify ({c:?}); something on this network intercepts TLS, so new mail is polled"
        )),
        _ => BackendError::Network(format!("TLS with {IMAP_HOST} failed: {e}")),
    }
}

/// `f`, or a network error after `limit`.
async fn within<T>(limit: Duration, f: impl Future<Output = BackendResult<T>>) -> BackendResult<T> {
    tokio::time::timeout(limit, f)
        .await
        .unwrap_or_else(|_| Err(BackendError::Network(format!("no answer within {} s", limit.as_secs_f64()))))
}

/// The next response within `limit`, naming what was awaited if none came.
async fn answer(wire: &mut Wire, limit: Duration, awaited: &str) -> BackendResult<Response> {
    match tokio::time::timeout(limit, wire.read()).await {
        Ok(r) => r.map_err(wire_error),
        Err(_) => Err(BackendError::Network(format!(
            "no answer to {awaited} within {} s: the connection is dead",
            limit.as_secs_f64()
        ))),
    }
}

fn wire_error(e: WireError) -> BackendError {
    match e {
        WireError::Closed => BackendError::Network("Gmail closed the IMAP connection".into()),
        WireError::Io(e) => BackendError::Network(format!("IMAP connection: {e}")),
        WireError::Protocol(e) => BackendError::Protocol(format!("IMAP: {e}")),
    }
}

/// Server text for a message: one line, printable, at most 200 characters.
fn shown(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(200).collect()
}

/// Why Gmail refused the sign-in (see the module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    Disabled,
    TooMany,
    Credentials,
}

impl Refusal {
    fn of(text: &str) -> Refusal {
        let t = text.to_ascii_lowercase();
        if t.contains("imap access is disabled") || t.contains("not enabled for imap") {
            Refusal::Disabled
        } else if t.contains("too many simultaneous connections") {
            Refusal::TooMany
        } else {
            Refusal::Credentials
        }
    }

    fn error(self, text: &str) -> BackendError {
        let said = shown(text);
        BackendError::Refused(match self {
            Refusal::Disabled => format!("IMAP is turned off for this Google account (Gmail: {said}); new mail is polled"),
            Refusal::TooMany => format!(
                "Gmail refused the IMAP sign-in: too many simultaneous connections (Gmail: {said}); new mail is polled"
            ),
            Refusal::Credentials => format!(
                "Gmail refused the IMAP sign-in although its API accepts this sign-in (Gmail: {said}); new mail is polled"
            ),
        })
    }
}

/// A `* BYE`: a refusal when it says the account has too many connections,
/// else the server going away.
fn bye(text: &str) -> BackendError {
    match Refusal::of(text) {
        Refusal::TooMany | Refusal::Disabled => Refusal::of(text).error(text),
        Refusal::Credentials => BackendError::Network(format!("Gmail closed the IMAP connection: {}", shown(text))),
    }
}

/// Reads the greeting and the capabilities; true when SASL-IR is offered.
async fn hello(wire: &mut Wire, limit: Duration) -> BackendResult<bool> {
    match answer(wire, limit, "the connection (no greeting)").await? {
        Response::Untagged(text) => match Untagged::of(&text) {
            Untagged::Bye(t) => return Err(bye(&t)),
            _ if text.to_ascii_uppercase().starts_with("OK") => {}
            _ => return Err(BackendError::Protocol(format!("an unexpected IMAP greeting: {}", shown(&text)))),
        },
        other => return Err(BackendError::Protocol(format!("an unexpected IMAP greeting: {other:?}"))),
    }
    let tag = wire.tag();
    wire.send(&format!("{tag} CAPABILITY")).await.map_err(io)?;
    let mut caps: Vec<String> = Vec::new();
    loop {
        match answer(wire, limit, "CAPABILITY").await? {
            Response::Untagged(text) => {
                if let Untagged::Bye(t) = Untagged::of(&text) {
                    return Err(bye(&t));
                }
                let mut words = text.split_ascii_whitespace();
                if words.next().is_some_and(|w| w.eq_ignore_ascii_case("CAPABILITY")) {
                    caps.extend(words.map(str::to_ascii_uppercase));
                }
            }
            Response::Tagged { tag: t, status: Status::Ok, .. } if t == tag => break,
            Response::Tagged { tag: t, text, .. } if t == tag => {
                return Err(BackendError::Protocol(format!("CAPABILITY was refused: {}", shown(&text))));
            }
            other => return Err(unexpected(&other)),
        }
    }
    for needed in ["IDLE", "AUTH=XOAUTH2"] {
        if !caps.iter().any(|c| c == needed) {
            return Err(BackendError::Refused(format!("the IMAP server does not offer {needed}; new mail is polled")));
        }
    }
    Ok(caps.iter().any(|c| c == "SASL-IR"))
}

fn io(e: std::io::Error) -> BackendError {
    BackendError::Network(format!("IMAP connection: {e}"))
}

fn unexpected(r: &Response) -> BackendError {
    BackendError::Protocol(match r {
        Response::Tagged { tag, .. } => format!("IMAP: an answer to no command sent (tag {:?})", shown(tag)),
        Response::Continuation(_) => "IMAP: a continuation nothing asked for".into(),
        Response::Untagged(t) => format!("IMAP: unexpected {}", shown(t)),
    })
}

/// `AUTHENTICATE XOAUTH2`; `None` when signed in, else why not and what
/// Gmail said.
async fn authenticate(
    wire: &mut Wire,
    address: &str,
    token: &str,
    sasl_ir: bool,
    limit: Duration,
) -> BackendResult<Option<(Refusal, String)>> {
    let tag = wire.tag();
    let initial = xoauth2(address, token);
    if sasl_ir {
        wire.send(&format!("{tag} AUTHENTICATE XOAUTH2 {initial}")).await.map_err(io)?;
    } else {
        wire.send(&format!("{tag} AUTHENTICATE XOAUTH2")).await.map_err(io)?;
        match answer(wire, limit, "AUTHENTICATE").await? {
            Response::Continuation(_) => wire.send(&initial).await.map_err(io)?,
            Response::Tagged { tag: t, text, .. } if t == tag => return Ok(Some((Refusal::of(&text), text))),
            other => return Err(unexpected(&other)),
        }
    }
    drop(initial);
    let mut challenged: Option<String> = None;
    loop {
        match answer(wire, limit, "AUTHENTICATE").await? {
            // Google's error challenge: answered with an empty response,
            // after which the tagged NO comes. Only one is answered.
            Response::Continuation(c) => {
                if challenged.is_some() {
                    return Err(BackendError::Protocol("IMAP: the server kept asking during the sign-in".into()));
                }
                challenged = Some(xoauth2_error(&c).unwrap_or_else(|| "an unreadable challenge".into()));
                wire.send("").await.map_err(io)?;
            }
            Response::Tagged { tag: t, status: Status::Ok, .. } if t == tag => {
                if challenged.is_some() {
                    return Err(BackendError::Protocol("IMAP: a sign-in accepted after its error challenge".into()));
                }
                return Ok(None);
            }
            Response::Tagged { tag: t, text, .. } if t == tag => {
                let text = match &challenged {
                    Some(detail) => format!("{text} [{detail}]"),
                    None => text,
                };
                return Ok(Some((Refusal::of(&text), text)));
            }
            Response::Untagged(text) => {
                if let Untagged::Bye(t) = Untagged::of(&text) {
                    return Ok(Some((Refusal::of(&t), t)));
                }
            }
            other => return Err(unexpected(&other)),
        }
    }
}

/// `EXAMINE INBOX`: the inbox, read-only.
async fn examine(wire: &mut Wire, limit: Duration) -> BackendResult<()> {
    let tag = wire.tag();
    wire.send(&format!("{tag} EXAMINE INBOX")).await.map_err(io)?;
    loop {
        match answer(wire, limit, "EXAMINE").await? {
            Response::Untagged(text) => {
                if let Untagged::Bye(t) = Untagged::of(&text) {
                    return Err(bye(&t));
                }
            }
            Response::Tagged { tag: t, status: Status::Ok, .. } if t == tag => return Ok(()),
            Response::Tagged { tag: t, text, .. } if t == tag => {
                return Err(BackendError::Refused(format!(
                    "Gmail would not open the inbox read-only ({}); new mail is polled",
                    shown(&text)
                )));
            }
            other => return Err(unexpected(&other)),
        }
    }
}

/// What ended a wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Woke {
    Changed,
    /// The follow-up of the last change is due.
    Echo,
    /// The session's token is about to lapse.
    Renew,
}

/// An open connection in IDLE on the inbox.
struct Session {
    wire: Wire,
    /// The tag of the IDLE in progress.
    idle: String,
    /// When that IDLE began.
    since: Instant,
    /// When to replace the session (its token's expiry, less a minute).
    ends: Instant,
    /// An exchange (`DONE`, then `IDLE`) was interrupted: where the
    /// conversation stands is unknown, so the connection is not reused.
    unsure: bool,
    /// A change was reported while no wait was running (during a renewal).
    pending: bool,
    /// Unasked-for `+` lines so far.
    stray: u32,
}

/// What one response means to an idling session.
enum Seen {
    Nothing,
    Change,
    /// The server ended the IDLE itself, with `OK`.
    IdleEnded,
}

impl Session {
    fn consider(&mut self, r: Response) -> BackendResult<Seen> {
        match r {
            Response::Untagged(text) => match Untagged::of(&text) {
                Untagged::Changed => Ok(Seen::Change),
                Untagged::Bye(t) => Err(bye(&t)),
                Untagged::Other => Ok(Seen::Nothing),
            },
            Response::Continuation(_) => {
                self.stray += 1;
                if self.stray > MAX_STRAY_CONTINUATIONS {
                    return Err(BackendError::Protocol("IMAP: the server keeps sending continuations".into()));
                }
                Ok(Seen::Nothing)
            }
            Response::Tagged { tag, status: Status::Ok, .. } if tag == self.idle => Ok(Seen::IdleEnded),
            Response::Tagged { tag, text, .. } if tag == self.idle => Err(BackendError::Protocol(format!(
                "IMAP: Gmail ended the IDLE with a refusal: {}",
                shown(&text)
            ))),
            other => Err(unexpected(&other)),
        }
    }

    /// Waits for a change, the echo, or the session's end, renewing the
    /// IDLE on schedule. Cancel-safe: dropped in the middle of a renewal,
    /// the session marks itself unusable.
    async fn wait(&mut self, t: &ImapTiming, echo_at: Option<Instant>) -> BackendResult<Woke> {
        if self.unsure {
            return Err(BackendError::Network("an IDLE renewal was interrupted".into()));
        }
        let mut changed = false;
        loop {
            changed |= std::mem::take(&mut self.pending);
            while let Some(r) = self.wire.ready() {
                match self.consider(r)? {
                    Seen::Change => changed = true,
                    Seen::IdleEnded => self.start_idle(t).await?,
                    Seen::Nothing => {}
                }
            }
            changed |= std::mem::take(&mut self.pending);
            if changed {
                return Ok(Woke::Changed);
            }
            let now = Instant::now();
            if now >= self.ends {
                return Ok(Woke::Renew);
            }
            if echo_at.is_some_and(|e| now >= e) {
                return Ok(Woke::Echo);
            }
            let renew_at = self.since + t.reidle;
            if now >= renew_at {
                self.renew(t).await?;
                continue;
            }
            let until = [renew_at, self.ends].into_iter().chain(echo_at).min().unwrap_or(renew_at);
            match tokio::time::timeout(until.saturating_duration_since(now), self.wire.read()).await {
                Err(_) => {}
                Ok(Ok(r)) => match self.consider(r)? {
                    Seen::Change => changed = true,
                    Seen::IdleEnded => self.start_idle(t).await?,
                    Seen::Nothing => {}
                },
                Ok(Err(e)) => return Err(wire_error(e)),
            }
        }
    }

    /// `DONE`, its `OK`, and a new `IDLE`.
    async fn renew(&mut self, t: &ImapTiming) -> BackendResult<()> {
        self.unsure = true;
        self.wire.send("DONE").await.map_err(io)?;
        let deadline = Instant::now() + t.command;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match answer(&mut self.wire, left, "DONE").await? {
                Response::Tagged { tag, status: Status::Ok, .. } if tag == self.idle => break,
                r => {
                    if let Seen::Change = self.consider(r)? {
                        self.pending = true;
                    }
                }
            }
        }
        self.start_idle(t).await?;
        self.unsure = false;
        Ok(())
    }

    /// `IDLE`, up to its `+`.
    async fn start_idle(&mut self, t: &ImapTiming) -> BackendResult<()> {
        let was = self.unsure;
        self.unsure = true;
        let tag = self.wire.tag();
        self.wire.send(&format!("{tag} IDLE")).await.map_err(io)?;
        self.idle = tag.clone();
        let deadline = Instant::now() + t.command;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match answer(&mut self.wire, left, "IDLE").await? {
                Response::Continuation(_) => break,
                Response::Tagged { tag: tg, text, .. } if tg == tag => {
                    return Err(BackendError::Refused(format!(
                        "Gmail would not IDLE ({}); new mail is polled",
                        shown(&text)
                    )));
                }
                Response::Untagged(text) => match Untagged::of(&text) {
                    Untagged::Changed => self.pending = true,
                    Untagged::Bye(b) => return Err(bye(&b)),
                    Untagged::Other => {}
                },
                other => return Err(unexpected(&other)),
            }
        }
        self.since = Instant::now();
        self.unsure = was;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusals_are_told_apart_by_gmails_text() {
        assert_eq!(
            Refusal::of("[ALERT] IMAP access is disabled for your domain. Please contact your domain administrator for questions about this feature. (Failure)"),
            Refusal::Disabled
        );
        assert_eq!(Refusal::of("[ALERT] Too many simultaneous connections. (Failure)"), Refusal::TooMany);
        assert_eq!(Refusal::of("[AUTHENTICATIONFAILED] Invalid credentials (Failure)"), Refusal::Credentials);
        assert!(matches!(bye("[ALERT] Too many simultaneous connections. (Failure)"), BackendError::Refused(_)));
        assert!(matches!(bye("Session expired, please login again."), BackendError::Network(_)));
        assert_eq!(shown("a\r\nb\x07c"), "abc");
    }

    #[test]
    fn only_googles_api_or_a_routed_loopback_fake_gets_a_target() {
        let google = Url::parse("https://gmail.googleapis.com/").unwrap();
        assert_eq!(target_for(&google), Some((Target::Gmail, None)));
        assert_eq!(target_for(&Url::parse("https://www.googleapis.com/").unwrap()), None);
        crate::endpoints::allow_loopback_for_tests();
        let fake = Url::parse("http://127.0.0.1:9/").unwrap();
        assert_eq!(target_for(&fake), None, "a loopback API without a route never reaches Gmail");
        let imap: SocketAddr = "127.0.0.1:10".parse().unwrap();
        route_for_tests("http://127.0.0.1:9", imap, None);
        assert_eq!(target_for(&fake), Some((Target::Loopback(imap), None)));
        route_for_tests("http://127.0.0.1:11/", "192.0.2.1:993".parse().unwrap(), None);
        assert_eq!(target_for(&Url::parse("http://127.0.0.1:11/").unwrap()), None, "only loopback fakes");
    }
}
