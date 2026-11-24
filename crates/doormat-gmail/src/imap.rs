//! The little of IMAP (RFC 3501, RFC 9051) that holding a mailbox in IDLE
//! (RFC 2177) needs: reading the server's responses safely, writing
//! commands, and the XOAUTH2 sign-in Google documents
//! (<https://developers.google.com/workspace/gmail/imap/xoauth2-protocol>).
//!
//! Nothing here reads mail. The only commands ever written are
//! `CAPABILITY`, `AUTHENTICATE XOAUTH2`, `EXAMINE INBOX`, `IDLE` and its
//! `DONE` (see [`crate::push`]), so the connection can never change the
//! mailbox.
//!
//! # Reading responses
//!
//! What the server sends is untrusted: an untagged `FETCH` may carry a
//! sender's bytes. The [`Parser`] is therefore strict about framing and
//! careless about content:
//!
//! - A response is one line, unless that line ends with a literal's
//!   announcement (`{N}`, or `~{N}`, RFC 9051 section 4.3) in a response
//!   whose grammar has a place for one, in which case exactly `N` bytes
//!   follow and the response goes on with the next line. Only untagged
//!   data responses carry literals (`* n FETCH`, `LIST`, `LSUB`, `STATUS`,
//!   `NAMESPACE`, `ID`); a `{0}` at the end of a status line's free text
//!   (`* OK some text {0}`), a tagged line or a continuation is text.
//!   Literal bytes are counted and skipped, never stored and never looked
//!   at, so nothing inside one (a line that reads `d3 OK`, say) can be
//!   taken for a tagged completion.
//! - A response is classified by its first bytes only: `* ` untagged, `+`
//!   continuation, else `tag SP (OK|NO|BAD)`. Anything else ends the
//!   connection as a protocol error.
//! - Bounded: a line (literals excluded) at most [`MAX_LINE`] bytes, a
//!   literal at most [`MAX_LITERAL`], one response at most
//!   [`MAX_RESPONSE`] in all, counted before another byte of an unfinished
//!   one is buffered; input is read in [`READ_CHUNK`] pieces and parsed at
//!   once, so at most one response's lines are ever buffered. A 10 MB line
//!   costs [`MAX_LINE`] bytes of memory and then the connection.
//! - Cancel-safe: bytes move from the socket into the parser in one
//!   synchronous step, so a read dropped at its await loses nothing.

use std::collections::VecDeque;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// The longest line accepted, its literals excluded. Gmail's lines in IDLE
/// are a few dozen bytes; its capability line is under 300.
pub(crate) const MAX_LINE: usize = 16 * 1024;

/// The longest literal accepted. Nothing this connection asks for comes as
/// a literal; one this large is not a wake-up signal.
pub(crate) const MAX_LITERAL: usize = 1 << 20;

/// The most bytes one response may span, its lines and literals together.
pub(crate) const MAX_RESPONSE: usize = 2 << 20;

/// Bytes read from the socket at a time.
pub(crate) const READ_CHUNK: usize = 8 * 1024;

/// A byte stream an IMAP session runs over: TLS to Gmail, or plain TCP to
/// a loopback fake in a debug build's tests.
pub(crate) trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

/// How a tagged command ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Ok,
    No,
    Bad,
}

/// One server response, reduced to what this client acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Response {
    /// `tag OK|NO|BAD text`.
    Tagged { tag: String, status: Status, text: String },
    /// `* ...`: the text after `* `, each literal written as `{}`.
    Untagged(String),
    /// `+ ...`: the text after `+` and one space.
    Continuation(String),
}

/// What an untagged response means to a client idling on a mailbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Untagged {
    /// `* n EXISTS`, `* n EXPUNGE`, `* n FETCH ...`: the mailbox changed.
    Changed,
    /// `* BYE text`: the server is closing the connection.
    Bye(String),
    /// Anything else (`* OK Still here`, `* n RECENT`, `* FLAGS`, ...).
    Other,
}

impl Untagged {
    /// Classifies the text of an untagged response.
    pub(crate) fn of(text: &str) -> Untagged {
        let mut words = text.split_ascii_whitespace();
        let first = words.next().unwrap_or_default();
        if first.eq_ignore_ascii_case("BYE") {
            return Untagged::Bye(text[3.min(text.len())..].trim().to_owned());
        }
        if first.bytes().all(|b| b.is_ascii_digit()) && !first.is_empty() {
            let what = words.next().unwrap_or_default();
            if ["EXISTS", "EXPUNGE", "FETCH"].iter().any(|w| what.eq_ignore_ascii_case(w)) {
                return Untagged::Changed;
            }
        }
        Untagged::Other
    }
}

/// The framing rules of the module docs, as an incremental parser.
#[derive(Debug, Default)]
pub(crate) struct Parser {
    /// The line being read, without its end.
    line: Vec<u8>,
    /// The response so far: its earlier lines, each literal as `{}`.
    head: Vec<u8>,
    /// Literal bytes still to skip.
    skip: usize,
    /// Bytes the current response has spanned so far.
    spanned: usize,
    ready: VecDeque<Response>,
}

impl Parser {
    /// Takes bytes from the socket; complete responses become available
    /// from [`pop`](Self::pop). An error means the stream is not IMAP (or
    /// is hostile) and the connection must be dropped.
    pub(crate) fn feed(&mut self, mut input: &[u8]) -> Result<(), String> {
        while !input.is_empty() {
            if self.skip > 0 {
                let n = self.skip.min(input.len());
                self.skip -= n;
                input = &input[n..];
                continue;
            }
            let (part, rest, ended) = match input.iter().position(|&b| b == b'\n') {
                Some(i) => (&input[..i], &input[i + 1..], true),
                None => (input, &input[input.len()..], false),
            };
            if self.line.len() + part.len() > MAX_LINE {
                return Err(format!("a response line longer than {MAX_LINE} bytes"));
            }
            if self.spanned + self.line.len() + part.len() > MAX_RESPONSE {
                return Err(format!("a response longer than {MAX_RESPONSE} bytes"));
            }
            self.line.extend_from_slice(part);
            input = rest;
            if ended {
                self.line_done()?;
            }
        }
        Ok(())
    }

    fn line_done(&mut self) -> Result<(), String> {
        let mut line = std::mem::take(&mut self.line);
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        self.spanned += line.len() + 2;
        if self.spanned > MAX_RESPONSE {
            return Err(format!("a response longer than {MAX_RESPONSE} bytes"));
        }
        let first = if self.head.is_empty() { &line[..] } else { &self.head[..] };
        let announced = if literal_allowed(first) { literal(&line)? } else { None };
        if let Some((at, n)) = announced {
            if n > MAX_LITERAL {
                return Err(format!("a literal of {n} bytes (at most {MAX_LITERAL} accepted)"));
            }
            self.spanned += n;
            if self.spanned > MAX_RESPONSE {
                return Err(format!("a response longer than {MAX_RESPONSE} bytes"));
            }
            self.head.extend_from_slice(&line[..at]);
            self.head.extend_from_slice(b"{}");
            self.skip = n;
            return Ok(());
        }
        self.head.extend_from_slice(&line);
        let head = std::mem::take(&mut self.head);
        self.spanned = 0;
        self.ready.push_back(response(&head)?);
        Ok(())
    }

    /// The next complete response, if one has been read.
    pub(crate) fn pop(&mut self) -> Option<Response> {
        self.ready.pop_front()
    }
}

/// True when the response that starts with `first` (its first line) may
/// carry literals: an untagged data response whose grammar has strings in
/// it. Status responses (`OK`, `NO`, `BAD`, `BYE`, `PREAUTH`), whose text
/// is free-form, `CAPABILITY`, `FLAGS`, the message counts, tagged lines
/// and continuations have none.
fn literal_allowed(first: &[u8]) -> bool {
    let Some(rest) = first.strip_prefix(b"* ") else {
        return false;
    };
    let mut words = rest.split(|&b| b == b' ').filter(|w| !w.is_empty());
    let Some(word) = words.next() else { return false };
    if word.iter().all(u8::is_ascii_digit) {
        return words.next().is_some_and(|w| w.eq_ignore_ascii_case(b"FETCH"));
    }
    [&b"LIST"[..], b"LSUB", b"STATUS", b"NAMESPACE", b"ID"].iter().any(|w| word.eq_ignore_ascii_case(w))
}

/// Where a line's closing literal announcement starts and the literal's
/// length: `{N}`, `{N+}` or `~{N}` at the very end of the line. A line
/// can only end in one if a literal follows (a quoted string cannot cross
/// a line), so nothing else is taken for one.
fn literal(line: &[u8]) -> Result<Option<(usize, usize)>, String> {
    let Some(body) = line.strip_suffix(b"}") else {
        return Ok(None);
    };
    let Some(open) = body.iter().rposition(|&b| b == b'{') else {
        return Ok(None);
    };
    let digits = &body[open + 1..];
    let digits = digits.strip_suffix(b"+").unwrap_or(digits);
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return Ok(None);
    }
    if digits.len() > 10 {
        return Err("a literal length that does not fit".into());
    }
    let n: usize = std::str::from_utf8(digits)
        .ok()
        .and_then(|d| d.parse().ok())
        .ok_or("a literal length that does not fit")?;
    let at = if open > 0 && body[open - 1] == b'~' { open - 1 } else { open };
    Ok(Some((at, n)))
}

/// Classifies one complete response by its first bytes.
fn response(head: &[u8]) -> Result<Response, String> {
    let text = String::from_utf8_lossy(head);
    if let Some(rest) = text.strip_prefix("* ") {
        return Ok(Response::Untagged(rest.to_owned()));
    }
    if let Some(rest) = text.strip_prefix('+') {
        return Ok(Response::Continuation(rest.strip_prefix(' ').unwrap_or(rest).to_owned()));
    }
    let shown = |t: &str| t.chars().take(80).collect::<String>();
    let (tag, rest) = text
        .split_once(' ')
        .ok_or_else(|| format!("a response the client cannot read: {:?}", shown(&text)))?;
    let tag_ok = !tag.is_empty() && tag.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'*' | b'+' | b'(' | b')' | b'{' | b'%' | b'"' | b'\\'));
    if !tag_ok {
        return Err(format!("a response the client cannot read: {:?}", shown(&text)));
    }
    let (word, rest) = rest.split_once(' ').unwrap_or((rest, ""));
    let status = match word.to_ascii_uppercase().as_str() {
        "OK" => Status::Ok,
        "NO" => Status::No,
        "BAD" => Status::Bad,
        _ => return Err(format!("a tagged response that is not OK, NO or BAD: {:?}", shown(&text))),
    };
    Ok(Response::Tagged {
        tag: tag.to_owned(),
        status,
        text: rest.to_owned(),
    })
}

/// The SASL XOAUTH2 initial client response, base64-encoded:
/// `user=<address>^Aauth=Bearer <token>^A^A`.
pub(crate) fn xoauth2(address: &str, access_token: &str) -> String {
    STANDARD.encode(format!("user={address}\x01auth=Bearer {access_token}\x01\x01"))
}

/// The JSON Google puts, base64-encoded, in the challenge that answers a
/// refused XOAUTH2 response (`{"status":"401","schemes":"bearer",...}`),
/// decoded for the log; `None` when it is not that.
pub(crate) fn xoauth2_error(challenge: &str) -> Option<String> {
    let bytes = STANDARD.decode(challenge.trim()).ok()?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let status = v.get("status")?.as_str().map(str::to_owned).or_else(|| Some(v["status"].to_string()))?;
    Some(format!("status {status}"))
}

/// One connection's reading and writing: the stream, the parser, and the
/// command tags.
pub(crate) struct Wire {
    io: Box<dyn Io>,
    parser: Parser,
    next_tag: u32,
    buf: Vec<u8>,
}

impl Wire {
    pub(crate) fn new(io: Box<dyn Io>) -> Self {
        Wire {
            io,
            parser: Parser::default(),
            next_tag: 0,
            buf: vec![0; READ_CHUNK],
        }
    }

    /// A tag never used before on this connection: `d1`, `d2`, ...
    pub(crate) fn tag(&mut self) -> String {
        self.next_tag += 1;
        format!("d{}", self.next_tag)
    }

    /// Writes one line (CRLF added) and flushes it.
    pub(crate) async fn send(&mut self, line: &str) -> std::io::Result<()> {
        let mut bytes = Vec::with_capacity(line.len() + 2);
        bytes.extend_from_slice(line.as_bytes());
        bytes.extend_from_slice(b"\r\n");
        self.io.write_all(&bytes).await?;
        self.io.flush().await
    }

    /// A response already read, without waiting.
    pub(crate) fn ready(&mut self) -> Option<Response> {
        self.parser.pop()
    }

    /// The next response, reading as needed. Cancel-safe.
    pub(crate) async fn read(&mut self) -> Result<Response, WireError> {
        loop {
            if let Some(r) = self.parser.pop() {
                return Ok(r);
            }
            let n = self.io.read(&mut self.buf).await.map_err(|e| WireError::Io(e.to_string()))?;
            if n == 0 {
                return Err(WireError::Closed);
            }
            self.parser.feed(&self.buf[..n]).map_err(WireError::Protocol)?;
        }
    }
}

/// Why reading failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WireError {
    /// The server closed the connection.
    Closed,
    Io(String),
    /// The server sent something that is not IMAP, or breaks the bounds.
    Protocol(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(chunks: &[&[u8]]) -> Result<Vec<Response>, String> {
        let mut p = Parser::default();
        for c in chunks {
            p.feed(c)?;
        }
        Ok(std::iter::from_fn(|| p.pop()).collect())
    }

    fn untagged(s: &str) -> Response {
        Response::Untagged(s.into())
    }

    #[test]
    fn gmail_lines_parse_whole_and_split_anywhere() {
        let wire: &[u8] = b"* OK Gimap ready for requests from 192.0.2.1 x1mb\r\n\
            * CAPABILITY IMAP4rev1 UNSELECT IDLE NAMESPACE QUOTA ID XLIST CHILDREN X-GM-EXT-1 XYZZY SASL-IR AUTH=XOAUTH2\r\n\
            d1 OK Thats all she wrote! x1mb\r\n+ idling\r\n* 4 EXISTS\r\n";
        let want = vec![
            untagged("OK Gimap ready for requests from 192.0.2.1 x1mb"),
            untagged("CAPABILITY IMAP4rev1 UNSELECT IDLE NAMESPACE QUOTA ID XLIST CHILDREN X-GM-EXT-1 XYZZY SASL-IR AUTH=XOAUTH2"),
            Response::Tagged {
                tag: "d1".into(),
                status: Status::Ok,
                text: "Thats all she wrote! x1mb".into(),
            },
            Response::Continuation("idling".into()),
            untagged("4 EXISTS"),
        ];
        assert_eq!(parse(&[wire]).unwrap(), want);
        for cut in 1..wire.len() {
            assert_eq!(parse(&[&wire[..cut], &wire[cut..]]).unwrap(), want, "split at {cut}");
        }
    }

    #[test]
    fn a_tagged_line_inside_a_literal_is_skipped_unread() {
        let body = b"hello\r\nd3 OK IDLE terminated\r\n* BYE fake\r\n";
        let mut wire = format!("* 1 FETCH (BODY[] {{{}}}\r\n", body.len()).into_bytes();
        wire.extend_from_slice(body);
        wire.extend_from_slice(b" FLAGS (\\Seen))\r\nd3 OK real\r\n");
        let want = vec![
            untagged("1 FETCH (BODY[] {} FLAGS (\\Seen))"),
            Response::Tagged {
                tag: "d3".into(),
                status: Status::Ok,
                text: "real".into(),
            },
        ];
        assert_eq!(parse(&[&wire]).unwrap(), want);
        for cut in 1..wire.len() {
            assert_eq!(parse(&[&wire[..cut], &wire[cut..]]).unwrap(), want, "split at {cut}");
        }
        // A brace at the end of free text, a tagged line or a continuation
        // is text, not a literal: the next line is a response of its own.
        assert_eq!(
            parse(&[b"* OK status {0}\r\n* 6 EXISTS\r\n"]).unwrap(),
            vec![untagged("OK status {0}"), untagged("6 EXISTS")]
        );
        assert_eq!(
            parse(&[b"d1 OK done {5}\r\n* BYE x {2}\r\n+ go {3}\r\n* 7 EXISTS\r\n"]).unwrap(),
            vec![
                Response::Tagged {
                    tag: "d1".into(),
                    status: Status::Ok,
                    text: "done {5}".into()
                },
                untagged("BYE x {2}"),
                Response::Continuation("go {3}".into()),
                untagged("7 EXISTS"),
            ]
        );
        // Binary literals and LITERAL+ forms, and a brace that is not one.
        assert_eq!(
            parse(&[b"* 2 FETCH (BINARY[1] ~{3}\r\n\x00\r\n)\r\n* 3 FETCH (X {4+}\r\nabcd)\r\n* OK {x}\r\n"]).unwrap(),
            vec![untagged("2 FETCH (BINARY[1] {})"), untagged("3 FETCH (X {})"), untagged("OK {x}")]
        );
    }

    #[test]
    fn bounds_end_the_connection_instead_of_growing() {
        let mut p = Parser::default();
        let chunk = vec![b'x'; READ_CHUNK];
        let mut fed = 0;
        let err = loop {
            match p.feed(&chunk) {
                Ok(()) => fed += chunk.len(),
                Err(e) => break e,
            }
            assert!(fed < 10 << 20, "a 10 MB line was accepted");
        };
        assert!(err.contains("line longer"), "{err}");
        assert!(p.line.capacity() <= 2 * MAX_LINE, "buffered {}", p.line.capacity());
        assert!(parse(&[b"* 1 FETCH (BODY[] {99999999}\r\n"]).unwrap_err().contains("literal"));
        assert!(parse(&[b"* 1 FETCH (BODY[] {99999999999999999999}\r\n"]).is_err());
        // Literal after literal, past the response bound.
        let mut many = Vec::new();
        for _ in 0..3 {
            many.extend_from_slice(format!("* 1 FETCH (A {{{MAX_LITERAL}}}\r\n").as_bytes());
            many.extend(std::iter::repeat_n(b'z', MAX_LITERAL));
        }
        assert!(parse(&[&many]).unwrap_err().contains("response longer"));
        // An unfinished response is held to the bound too, before its next
        // line is complete: two literals just under it, then a partial line.
        let mut near = Vec::new();
        for _ in 0..2 {
            near.extend_from_slice(format!("* 1 FETCH (A {{{}}}\r\n", MAX_LITERAL - 64).as_bytes());
            near.extend(std::iter::repeat_n(b'z', MAX_LITERAL - 64));
        }
        let mut p = Parser::default();
        p.feed(&near).unwrap();
        assert!(p.feed(&[b'y'; 200]).unwrap_err().contains("response longer"), "checked before the line ends");
    }

    #[test]
    fn what_is_not_imap_is_refused() {
        for bad in [&b"HTTP/1.1 200 OK\r\n"[..], b"d1 MAYBE fine\r\n", b"(oops\r\n", b"\r\n"] {
            assert!(parse(&[bad]).is_err(), "{:?}", String::from_utf8_lossy(bad));
        }
        assert_eq!(
            parse(&[b"d9 no [ALERT] nope\n"]).unwrap(),
            vec![Response::Tagged {
                tag: "d9".into(),
                status: Status::No,
                text: "[ALERT] nope".into()
            }]
        );
    }

    #[test]
    fn untagged_responses_that_mean_a_change() {
        for (text, want) in [
            ("12 EXISTS", Untagged::Changed),
            ("3 EXPUNGE", Untagged::Changed),
            ("3 FETCH (FLAGS (\\Seen))", Untagged::Changed),
            ("3 fetch (UID 7)", Untagged::Changed),
            ("1 RECENT", Untagged::Other),
            ("OK Still here", Untagged::Other),
            ("FLAGS (\\Seen)", Untagged::Other),
            ("BYE System error", Untagged::Bye("System error".into())),
            ("EXISTS 3", Untagged::Other),
        ] {
            assert_eq!(Untagged::of(text), want, "{text}");
        }
    }

    #[test]
    fn the_xoauth2_response_is_googles_format() {
        // Google's example, from its XOAUTH2 page.
        let r = xoauth2("someuser@example.com", "ya29.vF9dft4qmTc2Nvb3RlckBhdHRhdmlzdGEuY29tCg");
        assert_eq!(
            r,
            "dXNlcj1zb21ldXNlckBleGFtcGxlLmNvbQFhdXRoPUJlYXJlciB5YTI5LnZGOWRmdDRxbVRjMk52YjNSbGNrQmhkSFJoZG1semRHRXVZMjl0Q2cBAQ=="
        );
        assert_eq!(
            xoauth2_error("eyJzdGF0dXMiOiI0MDEiLCJzY2hlbWVzIjoiYmVhcmVyIG1hYyIsInNjb3BlIjoiaHR0cHM6Ly9tYWlsLmdvb2dsZS5jb20vIn0K").as_deref(),
            Some("status 401")
        );
        assert_eq!(xoauth2_error("not base64!"), None);
    }
}
