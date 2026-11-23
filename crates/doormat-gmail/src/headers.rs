//! Reading mail headers as Gmail hands them over: raw values, as written in
//! the message (encoded words, address lists, RFC 5322 dates), which JMAP
//! servers would have parsed already.

use doormat_model::{Address, Timestamp};
use doormat_net::civil::days_from_civil;

use crate::charset;

/// Decodes RFC 2047 encoded words (`=?utf-8?B?...?=`, `=?iso-8859-1?Q?...?=`)
/// anywhere in a header value. Whitespace between two adjacent encoded words
/// is dropped, as RFC 2047 section 6.2 asks; everything else is kept. A word
/// that does not decode is left as written. Text without `=?` comes back
/// unchanged, so decoding an already decoded value is harmless.
pub(crate) fn decode_words(value: &str) -> String {
    if !value.contains("=?") {
        return value.to_owned();
    }
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    // Whitespace seen since the last encoded word, held back until we know
    // whether another encoded word follows it.
    let mut pending_space: Option<&str> = None;
    let mut after_word = false;
    while !rest.is_empty() {
        if let Some((decoded, used)) = encoded_word(rest) {
            if let Some(s) = pending_space.take().filter(|_| !after_word) {
                out.push_str(s);
            }
            out.push_str(&decoded);
            rest = &rest[used..];
            after_word = true;
            continue;
        }
        let ws = rest.len() - rest.trim_start().len();
        if ws > 0 {
            let (space, tail) = rest.split_at(ws);
            if after_word {
                pending_space = Some(space);
            } else {
                out.push_str(space);
            }
            rest = tail;
            continue;
        }
        if let Some(s) = pending_space.take() {
            out.push_str(s);
        }
        after_word = false;
        let ch = rest.chars().next().unwrap_or(' ');
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    if let Some(s) = pending_space {
        out.push_str(s);
    }
    out
}

/// One encoded word at the start of `s`: its text and how many bytes it used.
fn encoded_word(s: &str) -> Option<(String, usize)> {
    let body = s.strip_prefix("=?")?;
    let q1 = body.find('?')?;
    let charset_label = &body[..q1];
    let after_charset = &body[q1 + 1..];
    let q2 = after_charset.find('?')?;
    let encoding = &after_charset[..q2];
    let text_start = &after_charset[q2 + 1..];
    let end = text_start.find("?=")?;
    let text = &text_start[..end];
    if text.contains(char::is_whitespace) || charset_label.is_empty() {
        return None;
    }
    // RFC 2231 adds a language: `utf-8*en`.
    let label = charset_label.split('*').next().unwrap_or(charset_label);
    let bytes = match encoding {
        "B" | "b" => crate::mime::decode_base64(text)?,
        "Q" | "q" => decode_q(text),
        _ => return None,
    };
    let used = 2 + q1 + 1 + q2 + 1 + end + 2;
    Some((charset::decode(&bytes, Some(label)), used))
}

/// The "Q" encoding of RFC 2047 section 4.2: `_` is a space, `=XX` a byte.
fn decode_q(text: &str) -> Vec<u8> {
    let b = text.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'_' => out.push(b' '),
            b'=' => {
                let hex = b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok());
                match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(v) => {
                        out.push(v);
                        i += 2;
                    }
                    None => out.push(b'='),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    out
}

/// Parses an address list (`To`, `Cc`, `From`, `Reply-To`): display names
/// quoted or not, encoded words in names, comments, angle addresses, bare
/// addresses and groups (`Friends: a@x, b@y;`). Entries without an address
/// (an empty group) are left out.
pub(crate) fn addresses(value: &str) -> Vec<Address> {
    let mut out = Vec::new();
    for item in split_top_level(value) {
        if let Some(a) = address(&item) {
            out.push(a);
        }
    }
    out
}

/// Splits at commas and group punctuation outside quotes, comments and
/// angle brackets, dropping group names.
fn split_top_level(value: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut current = String::new();
    let (mut quoted, mut escaped, mut angle) = (false, false, false);
    let mut comment = 0usize;
    for c in value.chars() {
        if escaped {
            current.push(c);
            escaped = false;
            continue;
        }
        match c {
            '\\' if quoted || comment > 0 => {
                current.push(c);
                escaped = true;
            }
            '"' if comment == 0 => {
                quoted = !quoted;
                current.push(c);
            }
            '(' if !quoted => {
                comment += 1;
                current.push(c);
            }
            ')' if !quoted && comment > 0 => {
                comment -= 1;
                current.push(c);
            }
            '<' if !quoted && comment == 0 => {
                angle = true;
                current.push(c);
            }
            '>' if !quoted && comment == 0 => {
                angle = false;
                current.push(c);
            }
            ',' | ';' if !quoted && comment == 0 && !angle => {
                items.push(std::mem::take(&mut current));
            }
            // `display-name ":" [group-list] ";"`: what came before is the
            // group's name, not an address.
            ':' if !quoted && comment == 0 && !angle && !current.contains('@') => {
                current.clear();
            }
            _ => current.push(c),
        }
    }
    items.push(current);
    items.into_iter().filter(|s| !s.trim().is_empty()).collect()
}

fn address(item: &str) -> Option<Address> {
    let (without_comments, comment) = strip_comments(item);
    let text = without_comments.trim();
    let (name, email) = match (text.rfind('<'), text.rfind('>')) {
        (Some(open), Some(close)) if open < close => {
            let email = text[open + 1..close].trim();
            // An obsolete route (`<@relay:me@x>`) is dropped.
            let email = email.rsplit_once(':').map_or(email, |(_, e)| e);
            (Some(text[..open].trim().to_owned()), email.to_owned())
        }
        _ => (None, text.to_owned()),
    };
    let email = email.trim().trim_matches('"').trim().to_owned();
    if email.is_empty() {
        return None;
    }
    let name = name
        .filter(|n| !n.is_empty())
        .or_else(|| comment.filter(|c| !c.trim().is_empty()))
        .map(|n| decode_words(&unquote(n.trim())))
        .map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case(&email));
    Some(Address { name, email })
}

/// The item with its comments removed, and the text of the first comment.
fn strip_comments(s: &str) -> (String, Option<String>) {
    let mut out = String::with_capacity(s.len());
    let mut first: Option<String> = None;
    let mut current = String::new();
    let (mut depth, mut quoted, mut escaped) = (0usize, false, false);
    for c in s.chars() {
        if escaped {
            if depth > 0 {
                current.push(c);
            } else {
                out.push(c);
            }
            escaped = false;
            continue;
        }
        match c {
            '\\' => {
                escaped = true;
                if depth == 0 {
                    out.push(c);
                }
            }
            '"' if depth == 0 => {
                quoted = !quoted;
                out.push(c);
            }
            '(' if !quoted => {
                if depth > 0 {
                    current.push(c);
                }
                depth += 1;
            }
            ')' if !quoted && depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    if first.is_none() {
                        first = Some(std::mem::take(&mut current));
                    }
                    current.clear();
                } else {
                    current.push(c);
                }
            }
            _ if depth > 0 => current.push(c),
            _ => out.push(c),
        }
    }
    (out, first)
}

/// A display name without its surrounding quotes and with `\x` escapes
/// resolved.
fn unquote(s: &str) -> String {
    let inner = s
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(s);
    let mut out = String::with_capacity(inner.len());
    let mut escaped = false;
    for c in inner.chars() {
        if escaped {
            out.push(c);
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c != '"' {
            out.push(c);
        }
    }
    out
}

/// Message ids (`Message-ID`, `In-Reply-To`, `References`) without their
/// angle brackets, in order. A value with no brackets at all is split on
/// whitespace, as some old mailers write them bare.
pub(crate) fn message_ids(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = value;
    while let Some(open) = rest.find('<') {
        let Some(close) = rest[open..].find('>') else {
            break;
        };
        let id = rest[open + 1..open + close].trim();
        if !id.is_empty() {
            out.push(id.to_owned());
        }
        rest = &rest[open + close + 1..];
    }
    if out.is_empty() && !value.contains('<') {
        out.extend(value.split_whitespace().map(str::to_owned));
    }
    out
}

/// Parses an RFC 5322 date (`Tue, 1 Jul 2003 10:52:37 +0200`), with the
/// obsolete forms still seen in mail: no weekday, two- or three-digit
/// years, no seconds, named zones (`GMT`, `EST`), comments, dots for
/// colons. `None` when no date can be read.
pub(crate) fn parse_date(value: &str) -> Option<Timestamp> {
    let (text, _) = strip_comments(value);
    let tokens: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|t| !t.is_empty())
        .collect();
    let mut i = 0;
    // An optional weekday.
    if tokens.first().is_some_and(|t| t.chars().all(|c| c.is_ascii_alphabetic()) && month(t).is_none()) {
        i += 1;
    }
    let (day, mon) = {
        let a = *tokens.get(i)?;
        let b = *tokens.get(i + 1)?;
        // `1 Jul` as the standard says, or `Jul 1` as some mailers write.
        match (a.parse::<i64>().ok(), month(b), month(a), b.parse::<i64>().ok()) {
            (Some(d), Some(m), _, _) => (d, m),
            (_, _, Some(m), Some(d)) => (d, m),
            _ => return None,
        }
    };
    i += 2;
    let mut year: i64 = tokens.get(i)?.parse().ok()?;
    i += 1;
    // RFC 5322 section 4.3: two digits are 1950-2049, three add 1900.
    year = match year {
        0..=49 => year + 2000,
        50..=999 => year + 1900,
        _ => year,
    };
    // A sender controls this header: an absurd year is no date, never an
    // overflow in the arithmetic below.
    if !(1000..=9999).contains(&year) {
        return None;
    }
    let clock = tokens.get(i).copied().unwrap_or("00:00:00");
    i += 1;
    let mut parts = clock.split([':', '.']);
    let hour: i64 = parts.next()?.parse().ok()?;
    let minute: i64 = parts.next().unwrap_or("0").parse().ok()?;
    let second: i64 = parts.next().unwrap_or("0").parse().ok()?;
    if !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let offset = tokens.get(i).map_or(0, |z| zone(z));
    let days = days_from_civil(year, mon, day);
    days.checked_mul(86_400)?
        .checked_add(hour * 3600 + minute * 60 + second)?
        .checked_sub(offset)
}

fn month(t: &str) -> Option<i64> {
    let m = t.get(..3)?.to_ascii_lowercase();
    let i = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"]
        .iter()
        .position(|n| *n == m)?;
    Some(i as i64 + 1)
}

/// A zone as seconds east of UTC. Unknown names (military letters
/// included, as RFC 5322 section 4.3 advises) count as UTC.
fn zone(z: &str) -> i64 {
    let b = z.as_bytes();
    if b.len() == 5 && matches!(b[0], b'+' | b'-') && b[1..].iter().all(u8::is_ascii_digit) {
        let h = i64::from(b[1] - b'0') * 10 + i64::from(b[2] - b'0');
        let m = i64::from(b[3] - b'0') * 10 + i64::from(b[4] - b'0');
        let off = h * 3600 + m * 60;
        return if b[0] == b'-' { -off } else { off };
    }
    let hours = match z.to_ascii_uppercase().as_str() {
        "EDT" => -4,
        "EST" | "CDT" => -5,
        "CST" | "MDT" => -6,
        "MST" | "PDT" => -7,
        "PST" => -8,
        _ => 0,
    };
    hours * 3600
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(name: Option<&str>, email: &str) -> Address {
        Address {
            name: name.map(str::to_owned),
            email: email.into(),
        }
    }

    #[test]
    fn encoded_words_in_any_charset() {
        assert_eq!(decode_words("=?UTF-8?B?0J/RgNC40LLRltGC?="), "Привіт");
        assert_eq!(decode_words("=?iso-8859-1?Q?Caf=E9_cr=E8me?="), "Café crème");
        assert_eq!(decode_words("=?windows-1251?B?z/Do4uXy?="), "Привет");
        // Adjacent words join without the space between them; ordinary
        // text keeps its spaces.
        assert_eq!(decode_words("=?utf-8?Q?a?= =?utf-8?Q?b?= c =?utf-8?Q?d?="), "ab c d");
        assert_eq!(decode_words("Order =?UTF-8?Q?=E2=9C=93?= shipped"), "Order ✓ shipped");
        // Already decoded, or not a word at all: unchanged.
        assert_eq!(decode_words("Plain ✓ text"), "Plain ✓ text");
        assert_eq!(decode_words("=?broken"), "=?broken");
        assert_eq!(decode_words("=?utf-8?X?abc?="), "=?utf-8?X?abc?=");
        // RFC 2231 language suffix.
        assert_eq!(decode_words("=?utf-8*en?Q?hi?="), "hi");
    }

    #[test]
    fn address_lists() {
        assert_eq!(
            addresses(r#""Shop, Inc." <orders@shop.example>, bob@x.example"#),
            vec![a(Some("Shop, Inc."), "orders@shop.example"), a(None, "bob@x.example")]
        );
        assert_eq!(
            addresses("=?UTF-8?B?0J/RgNC40LLRltGC?= <p@x.example>"),
            vec![a(Some("Привіт"), "p@x.example")]
        );
        assert_eq!(addresses("carol@x.example (Carol C)"), vec![a(Some("Carol C"), "carol@x.example")]);
        assert_eq!(
            addresses("Friends: a@x.example, \"B\" <b@x.example>;, c@x.example"),
            vec![a(None, "a@x.example"), a(Some("B"), "b@x.example"), a(None, "c@x.example")]
        );
        assert_eq!(addresses("undisclosed-recipients:;"), vec![]);
        assert_eq!(addresses(r#""quote \" inside" <q@x.example>"#), vec![a(Some("quote \" inside"), "q@x.example")]);
        assert_eq!(addresses("<only@x.example>"), vec![a(None, "only@x.example")]);
        assert_eq!(addresses(""), vec![]);
    }

    #[test]
    fn message_id_lists() {
        assert_eq!(message_ids("<a@x> <b@y>\r\n <c@z>"), vec!["a@x", "b@y", "c@z"]);
        assert_eq!(message_ids("bare@id"), vec!["bare@id"]);
        assert_eq!(message_ids("<>"), Vec::<String>::new());
    }

    #[test]
    fn dates_in_every_form_mail_uses() {
        let utc = parse_date("Sun, 22 Nov 2026 23:30:00 +0000").unwrap();
        assert_eq!(parse_date("Mon, 23 Nov 2026 01:30:00 +0200"), Some(utc));
        assert_eq!(parse_date("22 Nov 2026 18:30:00 -0500"), Some(utc));
        assert_eq!(parse_date("Sun, 22 Nov 26 23:30 GMT"), Some(utc));
        assert_eq!(parse_date("Sun, 22 Nov 2026 15:30:00 PST (Pacific)"), Some(utc));
        assert_eq!(parse_date("Sun Nov 22 2026 23:30:00"), Some(utc));
        assert_eq!(parse_date("Sun, 22 Nov 2026 23.30.00 +0000"), Some(utc));
        assert_eq!(parse_date("1 Jan 1970 00:00:00 +0000"), Some(0));
        assert_eq!(parse_date("garbage"), None);
        // Years a sender made up: no date, and no overflow.
        assert_eq!(parse_date("1 Jan 9223372036854775807 00:00:00 +0000"), None);
        assert_eq!(parse_date("1 Jan 99999999999 00:00:00 +0000"), None);
        assert_eq!(parse_date("1 Jan -5 00:00:00 +0000"), None);
        assert!(parse_date("31 Dec 9999 23:59:59 -2359").is_some());
        assert_eq!(parse_date("32 Jan 2026 00:00:00 +0000"), None);
    }
}
