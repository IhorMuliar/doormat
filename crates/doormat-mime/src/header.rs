//! Header values: validation, RFC 2047 encoded words, folding, addresses
//! and the date.
//!
//! Every header this module writes is 7-bit ASCII. A value is split into
//! pieces that may be separated by a fold; [`fold`] joins them with single
//! spaces and breaks lines before a piece that would pass 78 columns.

use doormat_model::{Address, Timestamp};

use crate::MimeError;
use crate::body::base64;

/// The soft limit for a header line, in characters (RFC 5322 2.1.1).
pub(crate) const LINE: usize = 78;

/// The most an encoded word's payload takes: 52 characters keeps the whole
/// word (`=?utf-8?B?` and `?=` around it) at 64, so it fits after any
/// header name this crate writes, still inside [`LINE`].
const WORD_PAYLOAD: usize = 52;

/// The longest message id accepted in `In-Reply-To` or `References`. Real
/// ones are under a hundred characters; this keeps every line far under
/// the 998-octet hard limit.
const MAX_ID: usize = 500;

/// How many ids `References` keeps: the thread's first and the newest ones.
pub(crate) const MAX_REFERENCES: usize = 20;

/// Joins `pieces` after `name:` with single spaces, folding before a piece
/// that would make the line pass [`LINE`]. Never folds before an empty
/// piece, so no line is only whitespace. Ends with CRLF.
pub(crate) fn fold(name: &str, pieces: &[String]) -> String {
    let mut out = format!("{name}:");
    let mut column = out.len();
    for (i, piece) in pieces.iter().enumerate() {
        if i > 0 && !piece.is_empty() && column + 1 + piece.len() > LINE {
            out.push_str("\r\n ");
            column = 1;
        } else {
            out.push(' ');
            column += 1;
        }
        out.push_str(piece);
        column += piece.len();
    }
    out.push_str("\r\n");
    out
}

/// Refuses a line break or another control character in `value`. A tab is
/// allowed; callers turn it into a space.
pub(crate) fn clean(field: &str, value: &str) -> Result<(), MimeError> {
    if value.contains(['\r', '\n']) {
        return Err(MimeError::Invalid(format!("a line break in the {field}")));
    }
    if value.chars().any(|c| c.is_control() && c != '\t') {
        return Err(MimeError::Invalid(format!(
            "a control character in the {field}"
        )));
    }
    Ok(())
}

/// `atext` of RFC 5322 3.2.3.
fn atext(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-/=?^_`{|}~".contains(c)
}

/// `dot-atom-text`: atoms joined by single dots.
fn dot_atom(s: &str) -> bool {
    !s.is_empty()
        && s.split('.')
            .all(|atom| !atom.is_empty() && atom.chars().all(atext))
}

/// A host name: labels of letters, digits, `-` and `_`, not starting or
/// ending with `-`. ASCII only (an international name comes as `xn--`).
fn domain(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 253
        && s.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        })
}

/// Checks `email` is `local@domain` (a dot-atom local part, a host name)
/// and returns it without surrounding spaces.
pub(crate) fn addr_spec<'a>(field: &str, email: &'a str) -> Result<&'a str, MimeError> {
    clean(&format!("{field} address"), email)?;
    let email = email.trim_matches([' ', '\t']);
    let usable = email.len() <= 254
        && email
            .rsplit_once('@')
            .is_some_and(|(local, host)| local.len() <= 64 && dot_atom(local) && domain(host));
    if usable {
        Ok(email)
    } else {
        Err(MimeError::Invalid(format!(
            "the {field} address {email:?} is not local@domain"
        )))
    }
}

/// Checks the two halves of the `Message-ID` the caller chose.
pub(crate) fn id_halves<'a>(
    unique: &'a str,
    host: &'a str,
) -> Result<(&'a str, &'a str), MimeError> {
    clean("message id", unique)?;
    clean("message id domain", host)?;
    if unique.len() > 128 || !dot_atom(unique) {
        return Err(MimeError::Invalid(format!(
            "the message id {unique:?} is not usable"
        )));
    }
    if !domain(host) {
        return Err(MimeError::Invalid(format!(
            "the message id domain {host:?} is not a domain"
        )));
    }
    Ok((unique, host))
}

/// A message id from another message, without angle brackets (brackets
/// given anyway are taken off). `Ok(None)`: present but malformed (spaces,
/// brackets, non-ASCII, too long). A line break is always an error.
pub(crate) fn foreign_id<'a>(field: &str, id: &'a str) -> Result<Option<&'a str>, MimeError> {
    if id.contains(['\r', '\n']) {
        return Err(MimeError::Invalid(format!("a line break in the {field}")));
    }
    let id = id.trim_matches([' ', '\t']);
    let id = id
        .strip_prefix('<')
        .and_then(|i| i.strip_suffix('>'))
        .unwrap_or(id);
    let usable = !id.is_empty()
        && id.len() <= MAX_ID
        && id
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b'<' && b != b'>');
    Ok(usable.then_some(id))
}

/// The `References` ids: the usable given ones, then `in_reply_to` when it
/// is not last already, capped at [`MAX_REFERENCES`] by keeping the first
/// (the thread's start) and the newest.
pub(crate) fn references<'a>(
    given: &'a [String],
    in_reply_to: Option<&'a str>,
) -> Result<Vec<&'a str>, MimeError> {
    let mut ids = Vec::new();
    for id in given {
        if let Some(id) = foreign_id("references", id)? {
            ids.push(id);
        }
    }
    if let Some(parent) = in_reply_to
        && ids.last() != Some(&parent)
    {
        ids.push(parent);
    }
    if ids.len() > MAX_REFERENCES {
        let newest = ids.len() - (MAX_REFERENCES - 1);
        ids.drain(1..newest);
    }
    Ok(ids)
}

/// Q encoding is plain for these (RFC 2047 5(3), the strictest set, valid
/// in a phrase as well as in unstructured text).
fn q_plain(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!*+-/".contains(&b)
}

fn q_char(c: char, out: &mut String) {
    let mut buf = [0; 4];
    for &b in c.encode_utf8(&mut buf).as_bytes() {
        if b == b' ' {
            out.push('_');
        } else if q_plain(b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("={b:02X}"));
        }
    }
}

/// `s` as RFC 2047 encoded words (UTF-8), each at most 64 characters and
/// each holding whole characters only. Q when it is no longer than B.
pub(crate) fn encoded_words(s: &str) -> Vec<String> {
    let q_len: usize = s
        .bytes()
        .map(|b| if q_plain(b) || b == b' ' { 1 } else { 3 })
        .sum();
    let b_len = s.len().div_ceil(3) * 4;
    let mut words = Vec::new();
    if q_len <= b_len {
        let mut payload = String::new();
        let mut unit = String::new();
        for c in s.chars() {
            unit.clear();
            q_char(c, &mut unit);
            if payload.len() + unit.len() > WORD_PAYLOAD {
                words.push(format!("=?utf-8?Q?{payload}?="));
                payload.clear();
            }
            payload.push_str(&unit);
        }
        if !payload.is_empty() {
            words.push(format!("=?utf-8?Q?{payload}?="));
        }
    } else {
        // 39 bytes are 52 base64 characters.
        let most = WORD_PAYLOAD / 4 * 3;
        let mut bytes = Vec::new();
        for c in s.chars() {
            if bytes.len() + c.len_utf8() > most {
                words.push(format!("=?utf-8?B?{}?=", base64(&bytes)));
                bytes.clear();
            }
            let mut buf = [0; 4];
            bytes.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        }
        if !bytes.is_empty() {
            words.push(format!("=?utf-8?B?{}?=", base64(&bytes)));
        }
    }
    words
}

/// The `Subject` pieces. Plain words when the subject is printable ASCII,
/// every word short enough to fold,
/// with nothing a reader would take for an encoded word; otherwise the
/// whole subject as encoded words, so no space between words is lost.
pub(crate) fn subject(s: &str) -> Result<Vec<String>, MimeError> {
    clean("subject", s)?;
    // Spaces around the subject are dropped, encoded or not.
    let s = s.replace('\t', " ");
    let s = s.trim_matches(' ');
    let plain = s.bytes().all(|b| b == b' ' || b.is_ascii_graphic())
        && !s.contains("=?")
        && s.split(' ').all(|w| w.len() <= 66);
    if plain {
        Ok(s.split(' ').map(String::from).collect())
    } else {
        Ok(encoded_words(s))
    }
}

/// One mailbox as pieces: the display name (atoms, a quoted string or
/// encoded words) and `<local@domain>`, or the bare address without a name.
pub(crate) fn mailbox(field: &str, a: &Address) -> Result<Vec<String>, MimeError> {
    let email = addr_spec(field, &a.email)?;
    let name = match &a.name {
        Some(name) => {
            clean(&format!("{field} name"), name)?;
            name.replace('\t', " ").trim_matches(' ').to_owned()
        }
        None => String::new(),
    };
    if name.is_empty() {
        return Ok(vec![email.to_owned()]);
    }
    let mut pieces: Vec<String>;
    let atoms = name
        .split(' ')
        .all(|w| !w.is_empty() && w.chars().all(atext));
    if atoms && !name.contains("=?") && name.split(' ').all(|w| w.len() <= 60) {
        pieces = name.split(' ').map(String::from).collect();
    } else {
        let quoted = format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""));
        let ascii = name.bytes().all(|b| b == b' ' || b.is_ascii_graphic());
        pieces = if ascii && !name.contains("=?") && quoted.len() <= 64 {
            vec![quoted]
        } else {
            encoded_words(&name)
        };
    }
    pieces.push(format!("<{email}>"));
    Ok(pieces)
}

/// Several mailboxes as one list of pieces, separated by commas.
pub(crate) fn mailboxes(field: &str, list: &[Address]) -> Result<Vec<String>, MimeError> {
    let mut pieces = Vec::new();
    for (i, a) in list.iter().enumerate() {
        if i > 0
            && let Some(last) = pieces.last_mut()
        {
            let last: &mut String = last;
            last.push(',');
        }
        pieces.extend(mailbox(field, a)?);
    }
    Ok(pieces)
}

const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// The `Date` value: `Tue, 24 Nov 2026 14:05:00 +0200`, local time at the
/// given offset. Years 1900 to 9999 and offsets within a day.
pub(crate) fn date(at: Timestamp, offset_minutes: i32) -> Result<String, MimeError> {
    if offset_minutes.unsigned_abs() >= 24 * 60 {
        return Err(MimeError::Invalid(format!(
            "the UTC offset {offset_minutes} is not within a day"
        )));
    }
    let local = i128::from(at) + i128::from(offset_minutes) * 60;
    let days = local.div_euclid(86_400);
    let secs = local.rem_euclid(86_400);
    let (year, month, day) = civil(days);
    if !(1900..=9999).contains(&year) {
        return Err(MimeError::Invalid(format!("the date {at} is out of range")));
    }
    let weekday = DAYS[(days + 4).rem_euclid(7) as usize];
    let sign = if offset_minutes < 0 { '-' } else { '+' };
    let off = offset_minutes.unsigned_abs();
    Ok(format!(
        "{weekday}, {day:02} {} {year} {:02}:{:02}:{:02} {sign}{:02}{:02}",
        MONTHS[(month - 1) as usize],
        secs / 3600,
        secs % 3600 / 60,
        secs % 60,
        off / 60,
        off % 60,
    ))
}

/// Year, month (1-12) and day for days since 1970-01-01 (H. Hinnant's
/// `civil_from_days`).
fn civil(days: i128) -> (i128, i128, i128) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i128::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(name: Option<&str>, email: &str) -> Address {
        Address {
            name: name.map(String::from),
            email: email.into(),
        }
    }

    #[test]
    fn dates() {
        assert_eq!(date(0, 0).unwrap(), "Thu, 01 Jan 1970 00:00:00 +0000");
        // 2026-11-24 12:05:00 UTC, two hours east.
        assert_eq!(
            date(1_795_521_900, 120).unwrap(),
            "Tue, 24 Nov 2026 14:05:00 +0200"
        );
        assert_eq!(
            date(1_795_521_900, -330).unwrap(),
            "Tue, 24 Nov 2026 06:35:00 -0530"
        );
        // A leap day, and the offset moving the date back over midnight.
        assert_eq!(
            date(951_782_400, -60).unwrap(),
            "Mon, 28 Feb 2000 23:00:00 -0100"
        );
        assert_eq!(
            date(951_782_400, 0).unwrap(),
            "Tue, 29 Feb 2000 00:00:00 +0000"
        );
        assert!(date(-2_300_000_000, 0).is_err());
        assert!(date(i64::MAX, 0).is_err());
        assert!(date(i64::MIN, 0).is_err());
        assert!(date(0, 1440).is_err());
        assert!(date(0, i32::MIN).is_err());
    }

    #[test]
    fn addresses() {
        assert_eq!(
            addr_spec("to", " a.b+c@ex-ample.com ").unwrap(),
            "a.b+c@ex-ample.com"
        );
        for bad in [
            "",
            "a",
            "@b",
            "a@",
            "a@@b",
            "a b@c",
            "a..b@c",
            ".a@c",
            "a@-c",
            "a@c.",
            "a@c..d",
            "<a@c>",
            "a@c>",
            "\"a\"@c",
            "а@c",
            "a@пример.укр",
            "a@c\r\nBcc: x@y",
            "a@c\n",
        ] {
            assert!(addr_spec("to", bad).is_err(), "{bad:?}");
        }
        assert!(addr_spec("to", &format!("{}@c", "a".repeat(65))).is_err());
    }

    #[test]
    fn display_names() {
        let p = |n: Option<&str>| mailbox("to", &addr(n, "x@y.z")).unwrap();
        assert_eq!(p(None), ["x@y.z"]);
        assert_eq!(p(Some("  ")), ["x@y.z"]);
        assert_eq!(p(Some("Ihor Muliar")), ["Ihor", "Muliar", "<x@y.z>"]);
        assert_eq!(p(Some("Muliar, Ihor")), ["\"Muliar, Ihor\"", "<x@y.z>"]);
        assert_eq!(
            p(Some(r#"say "hi" \o/"#)),
            [r#""say \"hi\" \\o/""#, "<x@y.z>"]
        );
        assert_eq!(p(Some("a  b")), ["\"a  b\"", "<x@y.z>"]);
        assert_eq!(p(Some("=?utf-8?Q?x?=")).len(), 2);
        // A name that looks like an encoded word is encoded, not trusted.
        assert_eq!(
            p(Some("=?utf-8?Q?x?="))[0],
            "=?utf-8?B?PT91dGYtOD9RP3g/PQ==?="
        );
        assert_eq!(p(Some("Іван")), ["=?utf-8?B?0IbQstCw0L0=?=", "<x@y.z>"]);
        assert_eq!(p(Some("José")), ["=?utf-8?B?Sm9zw6k=?=", "<x@y.z>"]);
        assert_eq!(
            p(Some("Café au lait")),
            ["=?utf-8?Q?Caf=C3=A9_au_lait?=", "<x@y.z>"]
        );
        assert!(mailbox("to", &addr(Some("a\rb"), "x@y.z")).is_err());
        assert!(mailbox("to", &addr(Some("a\u{85}b"), "x@y.z")).is_err());
    }

    #[test]
    fn encoded_words_keep_characters_whole() {
        let s = "Привіт 👋🏽 світе, ".repeat(10);
        let words = encoded_words(&s);
        assert!(words.len() > 3);
        for w in &words {
            assert!(w.len() <= 64, "{w}");
            let payload = w
                .strip_prefix("=?utf-8?B?")
                .unwrap()
                .strip_suffix("?=")
                .unwrap();
            let bytes = crate::body::tests::unbase64(payload);
            assert!(
                String::from_utf8(bytes).is_ok(),
                "split inside a character: {w}"
            );
        }
    }

    #[test]
    fn folding() {
        let pieces: Vec<String> = "word ".repeat(30).split(' ').map(String::from).collect();
        let h = fold("Subject", &pieces);
        for line in h.trim_end_matches("\r\n").split("\r\n") {
            assert!(line.len() <= LINE, "{line:?}");
            assert!(!line.trim().is_empty());
        }
        assert_eq!(
            h.replace("\r\n ", " "),
            format!("Subject: {}\r\n", "word ".repeat(30))
        );
    }

    #[test]
    fn reference_cap() {
        let given: Vec<String> = (0..30).map(|i| format!("{i}@x")).collect();
        let ids = references(&given, Some("new@x")).unwrap();
        assert_eq!(ids.len(), MAX_REFERENCES);
        assert_eq!(ids[0], "0@x");
        assert_eq!(ids[1], "12@x");
        assert_eq!(ids.last(), Some(&"new@x"));
        let given = ["a@x".into(), "bad id".into(), "<b@x>".into()];
        let ids = references(&given, Some("b@x")).unwrap();
        assert_eq!(ids, ["a@x", "b@x"]);
        assert!(references(&["a@x\r\nBcc: e@vil".into()], None).is_err());
    }
}
