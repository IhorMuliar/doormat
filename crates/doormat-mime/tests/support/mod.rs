//! Shared by the tests: drafts, and a small independent reader of what the
//! builder writes (headers unfolded, encoded words, quoted-printable,
//! base64, multipart and RFC 2231 decoded). It is written from the RFCs,
//! not from the builder, so a round trip through it checks both agree.

#![allow(dead_code)]

use doormat_mime::{MimeAttachment, MimeDraft};
use doormat_model::Address;

pub fn addr(name: Option<&str>, email: &str) -> Address {
    Address {
        name: name.map(String::from),
        email: email.into(),
    }
}

/// 2026-11-24 12:05:00 UTC.
pub const NOW: i64 = 1_795_521_900;

pub fn draft() -> MimeDraft {
    MimeDraft {
        from: addr(Some("Ihor Muliar"), "ihor@muliar.dev"),
        to: vec![addr(None, "anna@example.com")],
        subject: "Lunch".into(),
        text: "See you at one.\n".into(),
        in_reply_to: None,
        references: vec![],
        attachments: vec![],
        date: NOW,
        utc_offset_minutes: 120,
        message_id_domain: "muliar.dev".into(),
        unique: "0f1e2d3c4b5a69788796a5b4c3d2e1f0".into(),
    }
}

pub fn file(name: &str, bytes: &[u8]) -> MimeAttachment {
    MimeAttachment {
        name: name.into(),
        bytes: bytes.to_vec(),
        content_type: None,
    }
}

/// Every line ends in CRLF, is ASCII and at most 998 octets.
pub fn assert_wire_safe(raw: &[u8]) {
    assert!(raw.ends_with(b"\r\n"), "no final CRLF");
    for (i, &b) in raw.iter().enumerate() {
        assert!(b.is_ascii(), "8-bit byte at {i}");
        if b == b'\r' {
            assert_eq!(raw.get(i + 1), Some(&b'\n'), "bare CR at {i}");
        }
        if b == b'\n' {
            assert!(i > 0 && raw[i - 1] == b'\r', "bare LF at {i}");
        }
    }
    for line in raw.split(|&b| b == b'\n') {
        assert!(line.len() <= 999, "a line of {} octets", line.len());
    }
}

/// A parsed message or part.
#[derive(Debug)]
pub struct Part {
    /// Unfolded, names lowercased, values raw.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Part {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn count(&self, name: &str) -> usize {
        self.headers.iter().filter(|(n, _)| n == name).count()
    }
}

pub fn parse(raw: &[u8]) -> Part {
    let text = std::str::from_utf8(raw).expect("ASCII message");
    let (head, body) = text
        .split_once("\r\n\r\n")
        .expect("a blank line after the headers");
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in head.split("\r\n") {
        if line.starts_with([' ', '\t']) {
            // Unfolding removes the CRLF only (RFC 5322 2.2.3).
            headers
                .last_mut()
                .expect("a continuation after a header")
                .1
                .push_str(line);
        } else {
            let (name, value) = line.split_once(':').expect("name: value");
            assert!(
                !name.is_empty() && name.bytes().all(|b| b.is_ascii_graphic()),
                "header name {name:?}"
            );
            headers.push((name.to_ascii_lowercase(), value.to_owned()));
        }
    }
    for (_, v) in &mut headers {
        *v = v.trim_matches([' ', '\t']).to_owned();
    }
    Part {
        headers,
        body: body.as_bytes().to_vec(),
    }
}

/// The parts of a `multipart/*` body.
pub fn parts(message: &Part) -> Vec<Part> {
    let ct = message.header("content-type").unwrap();
    let boundary = param(ct, "boundary").expect("a boundary");
    let body = std::str::from_utf8(&message.body).unwrap();
    let body = format!("\r\n{body}");
    let delimiter = format!("\r\n--{boundary}");
    let mut sections: Vec<&str> = body.split(&delimiter).collect();
    let last = sections.pop().unwrap();
    assert_eq!(last, "--\r\n", "the close delimiter ends the message");
    sections
        .into_iter()
        .skip(1)
        .map(|s| {
            let s = s.strip_prefix("\r\n").expect("CRLF after a delimiter");
            // A part's body ends at the CRLF that belongs to the next delimiter.
            let mut p = parse(format!("{s}\r\n").as_bytes());
            p.body.truncate(p.body.len() - 2);
            p
        })
        .collect()
}

/// A parameter of a MIME header, quoted or not (RFC 2045). Not RFC 2231.
pub fn param(value: &str, name: &str) -> Option<String> {
    for p in value.split(';').skip(1) {
        let (n, v) = p.trim().split_once('=')?;
        if n.eq_ignore_ascii_case(name) {
            let v = v.trim();
            return Some(
                match v.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
                    Some(q) => q.replace("\\\"", "\"").replace("\\\\", "\\"),
                    None => v.to_owned(),
                },
            );
        }
    }
    None
}

/// The file name in `Content-Disposition`: `filename*` (RFC 2231, with
/// numbered sections) or plain `filename`.
pub fn disposition_name(value: &str) -> Option<String> {
    let mut sections: Vec<(usize, String)> = Vec::new();
    for p in value.split(';').skip(1) {
        let (n, v) = p.trim().split_once('=')?;
        let n = n.to_ascii_lowercase();
        if n == "filename*" {
            sections.push((0, v.to_owned()));
        } else if let Some(i) = n
            .strip_prefix("filename*")
            .and_then(|r| r.strip_suffix('*'))
        {
            sections.push((i.parse().unwrap(), v.to_owned()));
        }
    }
    if sections.is_empty() {
        return param(value, "filename");
    }
    sections.sort();
    let mut bytes = Vec::new();
    for (i, (n, v)) in sections.iter().enumerate() {
        assert_eq!(i, *n, "sections in order");
        let v = if i == 0 {
            let (charset, rest) = v.split_once("''").expect("charset''value");
            assert_eq!(charset.to_ascii_lowercase(), "utf-8");
            rest
        } else {
            v
        };
        bytes.extend(percent(v));
    }
    Some(String::from_utf8(bytes).unwrap())
}

fn percent(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

/// Decodes RFC 2047 encoded words; whitespace between two encoded words
/// is dropped, all other text is kept.
pub fn words(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    let mut after_word = false;
    while !rest.is_empty() {
        if let Some(word) = rest.strip_prefix("=?") {
            let mut it = word.splitn(3, '?');
            let (charset, enc, tail) = (it.next().unwrap(), it.next().unwrap(), it.next().unwrap());
            let (payload, tail) = tail.split_once("?=").expect("closed encoded word");
            assert_eq!(charset.to_ascii_lowercase(), "utf-8");
            assert!(
                4 + charset.len() + enc.len() + payload.len() + 3 <= 75,
                "word over 75"
            );
            let bytes = match enc {
                "B" | "b" => unbase64(payload),
                "Q" | "q" => unq(payload),
                e => panic!("encoding {e}"),
            };
            // Each word holds whole characters (RFC 2047 5).
            out.push_str(&String::from_utf8(bytes).expect("whole characters in a word"));
            rest = tail;
            after_word = true;
            continue;
        }
        let space = rest.len() - rest.trim_start_matches([' ', '\t']).len();
        if space > 0 {
            if !(after_word && rest[space..].starts_with("=?")) {
                out.push_str(&rest[..space]);
            }
            rest = &rest[space..];
            continue;
        }
        let end = rest.find([' ', '\t']).unwrap_or(rest.len());
        out.push_str(&rest[..end]);
        rest = &rest[end..];
        after_word = false;
    }
    out
}

fn unq(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'_' => out.push(b' '),
            b'=' => {
                out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
                i += 2;
            }
            c => out.push(c),
        }
        i += 1;
    }
    out
}

pub fn unbase64(s: &str) -> Vec<u8> {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let data: Vec<u32> = s
        .bytes()
        .filter(|b| !b" \r\n=".contains(b))
        .map(|c| A.iter().position(|&a| a == c).expect("base64 alphabet") as u32)
        .collect();
    let mut out = Vec::new();
    for chunk in data.chunks(4) {
        let mut n = 0;
        for (i, v) in chunk.iter().enumerate() {
            n |= v << (18 - 6 * i);
        }
        for i in 0..chunk.len() - 1 {
            out.push((n >> (16 - 8 * i)) as u8);
        }
    }
    out
}

/// Decodes quoted-printable (RFC 2045 6.7). Lines must be at most 76.
pub fn unqp(body: &[u8]) -> Vec<u8> {
    let s = std::str::from_utf8(body).unwrap();
    let mut out = Vec::new();
    let lines: Vec<&str> = s.split("\r\n").collect();
    for (k, line) in lines.iter().enumerate() {
        assert!(line.len() <= 76, "quoted-printable line of {}", line.len());
        assert!(!line.ends_with([' ', '\t']), "trailing whitespace {line:?}");
        let (line, soft) = match line.strip_suffix('=') {
            Some(l) => (l, true),
            None => (*line, false),
        };
        let b = line.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'=' {
                let hex = &line[i + 1..i + 3];
                assert!(
                    hex.bytes()
                        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase())
                );
                out.push(u8::from_str_radix(hex, 16).unwrap());
                i += 3;
            } else {
                assert!(
                    b[i] == b' ' || b[i] == b'\t' || (b[i].is_ascii_graphic()),
                    "byte {}",
                    b[i]
                );
                out.push(b[i]);
                i += 1;
            }
        }
        if !soft && k + 1 < lines.len() {
            out.extend_from_slice(b"\r\n");
        }
    }
    out
}

/// `Name <a@b>` / `a@b` mailboxes of an address header, names decoded.
pub fn mailboxes(value: &str) -> Vec<(Option<String>, String)> {
    let mut list = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut escaped = false;
    let mut items = Vec::new();
    for c in value.chars() {
        if escaped {
            escaped = false;
        } else if quoted && c == '\\' {
            escaped = true;
        } else if c == '"' {
            quoted = !quoted;
        } else if c == ',' && !quoted {
            items.push(std::mem::take(&mut current));
            continue;
        }
        current.push(c);
    }
    items.push(current);
    for item in items {
        let item = item.trim();
        match item.rfind('<') {
            Some(at) => {
                let email = item[at + 1..].strip_suffix('>').unwrap().to_owned();
                let phrase = item[..at].trim();
                let name = match phrase.strip_prefix('"').and_then(|p| p.strip_suffix('"')) {
                    Some(q) => {
                        let mut s = String::new();
                        let mut esc = false;
                        for c in q.chars() {
                            if esc || c != '\\' {
                                s.push(c);
                                esc = false;
                            } else {
                                esc = true;
                            }
                        }
                        s
                    }
                    None => words(phrase),
                };
                list.push((Some(name), email));
            }
            None => list.push((None, item.to_owned())),
        }
    }
    list
}
