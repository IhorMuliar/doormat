//! Push over JMAP EventSource (RFC 8620 section 7.3).
//!
//! [`JmapPush`] holds one `text/event-stream` response open at the
//! session's `eventSourceUrl` and turns its `state` events into
//! [`PushEvent::Changed`]. What it asks for:
//!
//! - `types=Email,Mailbox`: the only data the sync reads. (Stalwart 0.16
//!   still names every type that changed in an event it sends.)
//! - `closeafter=no`: one response for as long as it lives.
//! - `ping=60`: a keep-alive event every minute. Stalwart sends none more
//!   often than every 30 s and none at all unless asked. Hearing nothing
//!   for one and a half intervals (plus a few seconds) means the connection
//!   is dead, which a half-open TCP connection (a laptop that slept, a NAT
//!   that forgot it) would otherwise never say.
//!
//! The URL goes through the same origin rule as `apiUrl`, so behind a
//! reverse proxy the stream reaches the configured origin and the
//! credentials go nowhere else. The stream has its own HTTP client: no
//! overall request timeout, HTTP/1.1 only (dropping a dead stream then
//! closes its connection rather than leaving a shared HTTP/2 connection
//! for method calls to hang on), TCP keep-alive on. It is built without
//! network traffic and used only by whoever polls it, so it can live on a
//! thread and runtime of its own.

use std::collections::VecDeque;
use std::future::Future;
use std::time::Duration;

use doormat_model::{BackendError, BackendResult, PushEvent, PushFuture, PushStream};
use reqwest::Url;
use serde_json::Value;

use crate::client::{Client, Credentials, Use};

/// The keep-alive interval asked for by default.
pub(crate) const PING: Duration = Duration::from_secs(60);

/// The data types whose changes wake the sync.
const TYPES: &str = "Email,Mailbox";

/// Type names in a state event that mean mail changed. Stalwart lists
/// every type of the change; any of these is enough.
const MAIL_TYPES: &[&str] = &["Email", "Mailbox", "EmailDelivery", "Thread"];

/// How long the session lookup and the response headers may take.
const CONNECT: Duration = Duration::from_secs(30);

/// The longest line or event accepted. Real events are a few hundred
/// bytes; anything this large is not an event stream.
const MAX_EVENT: usize = 1 << 20;

/// An EventSource push stream for one JMAP account (see the module docs).
pub struct JmapPush {
    client: Client,
    ping: Duration,
    conn: Option<Open>,
}

/// One open event-stream response.
struct Open {
    response: reqwest::Response,
    parser: Sse,
    /// The account whose changes count; other accounts the credentials
    /// can see (shared mailboxes) are ignored.
    account: String,
    /// Silence longer than this means the connection is dead.
    silence: Duration,
}

impl JmapPush {
    pub(crate) fn new(base: Url, credentials: Credentials, trust_session_urls: bool, ping: Duration) -> BackendResult<Self> {
        Ok(JmapPush {
            client: Client::new(base, credentials, Use::Stream, trust_session_urls)?,
            ping,
            conn: None,
        })
    }

    async fn next_event(&mut self) -> BackendResult<PushEvent> {
        let result = match self.conn.as_mut() {
            Some(open) => read(open).await,
            None => match self.connect().await {
                Ok(open) => {
                    self.conn = Some(open);
                    return Ok(PushEvent::Connected);
                }
                Err(e) => Err(e),
            },
        };
        if result.is_err() {
            self.conn = None;
            // The next connection looks the session up again, in case
            // the server moved its URLs.
            self.client.forget_session().await;
        }
        result
    }

    async fn connect(&self) -> BackendResult<Open> {
        let session = within(CONNECT, self.client.session()).await?;
        let template = session
            .event_source_url
            .as_deref()
            .ok_or_else(|| BackendError::Refused("the server offers no push (no eventSourceUrl)".into()))?;
        let ping = self.ping.as_secs().max(1).to_string();
        let raw = expand(template, &[("types", TYPES), ("closeafter", "no"), ("ping", &ping)]);
        let url = self.client.session_url(&raw)?;
        let response = within(CONNECT, self.client.open_event_stream(url)).await?;
        Ok(Open {
            response,
            parser: Sse::default(),
            account: session.account_id.clone(),
            silence: silence(self.ping),
        })
    }
}

impl PushStream for JmapPush {
    fn next(&mut self) -> PushFuture<'_> {
        Box::pin(self.next_event())
    }

    fn reset(&mut self) {
        self.conn = None;
    }
}

/// `f`, or a network error after `limit`.
async fn within<T>(limit: Duration, f: impl Future<Output = BackendResult<T>>) -> BackendResult<T> {
    tokio::time::timeout(limit, f)
        .await
        .unwrap_or_else(|_| Err(BackendError::Network(format!("no answer within {} s", limit.as_secs()))))
}

/// How long a connection may stay silent: one and a half keep-alive
/// intervals and five seconds more.
fn silence(interval: Duration) -> Duration {
    interval + interval / 2 + Duration::from_secs(5)
}

/// Reads until an event the sync cares about, or the connection fails.
/// Cancel-safe: bytes are taken from the response only when a chunk is
/// complete, and fed to the parser at once.
async fn read(open: &mut Open) -> BackendResult<PushEvent> {
    loop {
        while let Some(event) = open.parser.pop() {
            match event.kind.as_str() {
                "state" if mentions_mail(&event.data, &open.account)? => return Ok(PushEvent::Changed),
                "ping" => {
                    if let Some(every) = ping_interval(&event.data) {
                        open.silence = silence(every).max(open.silence);
                    }
                }
                // Other accounts' changes, types not asked for, and
                // anything a later server adds.
                _ => {}
            }
        }
        match tokio::time::timeout(open.silence, open.response.chunk()).await {
            Ok(Ok(Some(bytes))) => open.parser.feed(&bytes)?,
            Ok(Ok(None)) => return Err(BackendError::Network("the server closed the push connection".into())),
            Ok(Err(e)) => return Err(BackendError::Network(format!("push connection: {e}"))),
            Err(_) => {
                return Err(BackendError::Network(format!(
                    "no keep-alive from the server for {} s",
                    open.silence.as_secs()
                )));
            }
        }
    }
}

/// True when a `state` event's StateChange names a mail type for
/// `account`.
fn mentions_mail(data: &str, account: &str) -> BackendResult<bool> {
    let v: Value = serde_json::from_str(data)
        .map_err(|e| BackendError::Protocol(format!("malformed push event {data:?}: {e}")))?;
    if v["@type"] != "StateChange" {
        return Ok(false);
    }
    Ok(v["changed"][account]
        .as_object()
        .is_some_and(|types| MAIL_TYPES.iter().any(|t| types.contains_key(*t))))
}

/// The interval a `ping` event reports. Stalwart 0.16.0 to 0.16.20 wrote
/// it in milliseconds, later versions in seconds (as RFC 8620 says); a
/// value no server would mean in seconds (an hour or more) is read as
/// milliseconds.
fn ping_interval(data: &str) -> Option<Duration> {
    let n = serde_json::from_str::<Value>(data).ok()?["interval"].as_u64()?;
    Some(if n >= 3600 { Duration::from_millis(n) } else { Duration::from_secs(n) })
}

/// Expands a level-1 URI template (RFC 6570 simple string expansion): each
/// `{name}` with a value becomes the value with everything but unreserved
/// characters percent-encoded. Unknown names expand to nothing.
fn expand(template: &str, vars: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len() + 32);
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let Some(close) = rest[open..].find('}') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let name = &rest[open + 1..open + close];
        if let Some((_, value)) = vars.iter().find(|(n, _)| *n == name) {
            for b in value.bytes() {
                if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
                    out.push(b as char);
                } else {
                    out.push_str(&format!("%{b:02X}"));
                }
            }
        }
        rest = &rest[open + close + 1..];
    }
    out.push_str(rest);
    out
}

/// One dispatched server-sent event.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Event {
    /// The `event:` field; `message` when there was none.
    kind: String,
    data: String,
}

/// An incremental parser for `text/event-stream` (the HTML Living
/// Standard's rules): lines end in CR, LF or CRLF, a blank line dispatches,
/// `:` lines are comments, `id` and `retry` are read and ignored (Stalwart
/// sends neither).
#[derive(Debug, Default)]
struct Sse {
    /// Bytes of the line not yet ended.
    line: Vec<u8>,
    /// The last byte fed was a CR: a LF right after it ends no new line.
    after_cr: bool,
    /// At the very start of the stream, where a byte-order mark is dropped.
    started: bool,
    kind: String,
    data: String,
    has_data: bool,
    ready: VecDeque<Event>,
}

impl Sse {
    fn feed(&mut self, bytes: &[u8]) -> BackendResult<()> {
        let mut bytes = bytes;
        if !self.started && !bytes.is_empty() {
            self.started = true;
            bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        }
        for &b in bytes {
            match b {
                b'\n' if self.after_cr => self.after_cr = false,
                b'\n' | b'\r' => {
                    self.after_cr = b == b'\r';
                    let line = std::mem::take(&mut self.line);
                    self.line_done(&line)?;
                }
                _ => {
                    self.after_cr = false;
                    if self.line.len() >= MAX_EVENT {
                        return Err(BackendError::Protocol("a push event line is too long".into()));
                    }
                    self.line.push(b);
                }
            }
        }
        Ok(())
    }

    fn line_done(&mut self, line: &[u8]) -> BackendResult<()> {
        if line.is_empty() {
            if self.has_data {
                let kind = std::mem::take(&mut self.kind);
                let mut data = std::mem::take(&mut self.data);
                if data.ends_with('\n') {
                    data.pop();
                }
                self.ready.push_back(Event {
                    kind: if kind.is_empty() { "message".into() } else { kind },
                    data,
                });
            } else {
                self.kind.clear();
            }
            self.has_data = false;
            return Ok(());
        }
        if line[0] == b':' {
            return Ok(());
        }
        let line = String::from_utf8_lossy(line);
        let (field, value) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line.as_ref(), ""),
        };
        match field {
            "event" => self.kind = value.to_owned(),
            "data" => {
                if self.data.len() + value.len() >= MAX_EVENT {
                    return Err(BackendError::Protocol("a push event is too long".into()));
                }
                self.data.push_str(value);
                self.data.push('\n');
                self.has_data = true;
            }
            _ => {}
        }
        Ok(())
    }

    fn pop(&mut self) -> Option<Event> {
        self.ready.pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(chunks: &[&[u8]]) -> Vec<Event> {
        let mut p = Sse::default();
        for c in chunks {
            p.feed(c).unwrap();
        }
        std::iter::from_fn(|| p.pop()).collect()
    }

    fn ev(kind: &str, data: &str) -> Event {
        Event {
            kind: kind.into(),
            data: data.into(),
        }
    }

    #[test]
    fn stalwart_frames_parse_whole_and_split_anywhere() {
        // As recorded from Stalwart 0.16.27.
        let wire = b"event: state\ndata: {\"@type\":\"StateChange\",\"changed\":{\"b\":{\"Email\":\"sjy\"}}}\n\nevent: ping\ndata: {\"interval\": 30}\n\n";
        let want = vec![
            ev("state", r#"{"@type":"StateChange","changed":{"b":{"Email":"sjy"}}}"#),
            ev("ping", r#"{"interval": 30}"#),
        ];
        assert_eq!(events(&[wire]), want);
        for cut in 1..wire.len() {
            assert_eq!(events(&[&wire[..cut], &wire[cut..]]), want, "split at {cut}");
        }
    }

    #[test]
    fn line_ends_comments_and_multi_line_data_follow_the_standard() {
        let got = events(&[
            b"\xEF\xBB\xBF: comment\r\ndata: a\r\ndata:b\r\rdata\r",
            b"\nevent\n\nid: 7\nretry: 10\nevent: x\n\n",
        ]);
        assert_eq!(got, vec![ev("message", "a\nb"), ev("message", "")]);
        // A blank line with no data dispatches nothing and forgets the type.
        assert_eq!(events(&[b"event: x\n\ndata: y\n\n"]), vec![ev("message", "y")]);
        // An unfinished event is not dispatched.
        assert!(events(&[b"event: state\ndata: {}\n"]).is_empty());
    }

    #[test]
    fn oversized_input_is_refused() {
        let mut p = Sse::default();
        assert!(p.feed(&vec![b'x'; MAX_EVENT + 1]).is_err());
    }

    #[test]
    fn only_mail_changes_of_the_account_count() {
        let change = |json: &str| mentions_mail(json, "b").unwrap();
        assert!(change(r#"{"@type":"StateChange","changed":{"b":{"Email":"s1","Thread":"s1"}}}"#));
        assert!(change(r#"{"@type":"StateChange","changed":{"b":{"Mailbox":"s1"}}}"#));
        assert!(!change(r#"{"@type":"StateChange","changed":{"c":{"Email":"s1"}}}"#));
        assert!(!change(r#"{"@type":"StateChange","changed":{"b":{"CalendarEvent":"s1"}}}"#));
        assert!(!change(r#"{"@type":"Other"}"#));
        assert!(mentions_mail("not json", "b").is_err());
    }

    #[test]
    fn ping_intervals_in_seconds_or_old_milliseconds() {
        assert_eq!(ping_interval(r#"{"interval": 30}"#), Some(Duration::from_secs(30)));
        assert_eq!(ping_interval(r#"{"interval": 60000}"#), Some(Duration::from_secs(60)));
        assert_eq!(ping_interval("{}"), None);
        assert_eq!(silence(Duration::from_secs(60)), Duration::from_secs(95));
    }

    #[test]
    fn templates_expand_with_percent_encoding() {
        let t = "https://mail.doormat.test/jmap/eventsource/?types={types}&closeafter={closeafter}&ping={ping}";
        assert_eq!(
            expand(t, &[("types", "Email,Mailbox"), ("closeafter", "no"), ("ping", "60")]),
            "https://mail.doormat.test/jmap/eventsource/?types=Email%2CMailbox&closeafter=no&ping=60"
        );
        assert_eq!(expand("/es/{x}?a={y", &[("y", "1")]), "/es/?a={y");
    }
}
