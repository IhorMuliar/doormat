//! Bodies: quoted-printable text, base64 files, and the headers of a file
//! part (its type and its name).

use crate::MimeError;
use crate::header::{clean, encoded_words, fold};

/// The longest a quoted-printable line may be, soft-break `=` included
/// (RFC 2045 6.7).
const QP_LINE: usize = 76;

/// `text` as quoted-printable lines (without line ends). Each of the
/// owner's lines is kept; a line over 76 characters is continued with soft
/// breaks, never inside a character. `\r\n` and a lone `\r` count as line
/// ends.
pub(crate) fn quoted_printable(text: &str) -> Vec<String> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines = Vec::new();
    for line in text.split('\n') {
        qp_line(line, &mut lines);
    }
    lines
}

fn qp_line(line: &str, out: &mut Vec<String>) {
    let mut current = String::new();
    let mut unit = String::new();
    let mut chars = line.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let last = chars.peek().is_none();
        qp_char(c, &line[at..], current.is_empty(), last, &mut unit);
        // A line that continues needs room for its soft break.
        let room = if last { QP_LINE } else { QP_LINE - 1 };
        if current.len() + unit.len() > room {
            current.push('=');
            out.push(std::mem::take(&mut current));
            qp_char(c, &line[at..], true, last, &mut unit);
        }
        current.push_str(&unit);
    }
    out.push(current);
}

/// One character, encoded. At the start of a physical line a `.` and the
/// `F` of `From ` are encoded too, so no relay stuffs or mangles them.
fn qp_char(c: char, rest: &str, line_start: bool, last: bool, unit: &mut String) {
    unit.clear();
    let literal = match c {
        ' ' | '\t' => !last,
        '=' => false,
        '.' => !line_start,
        'F' => !(line_start && rest.starts_with("From ")),
        c => c.is_ascii_graphic(),
    };
    if literal {
        unit.push(c);
    } else {
        let mut buf = [0; 4];
        for b in c.encode_utf8(&mut buf).bytes() {
            unit.push_str(&format!("={b:02X}"));
        }
    }
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding, on one line.
pub(crate) fn base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = match *chunk {
            [a] => u32::from(a) << 16,
            [a, b] => u32::from(a) << 16 | u32::from(b) << 8,
            [a, b, c, ..] => u32::from(a) << 16 | u32::from(b) << 8 | u32::from(c),
            [] => unreachable!("chunks are never empty"),
        };
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// `bytes` as base64 lines of 76 characters (without line ends).
pub(crate) fn base64_lines(bytes: &[u8]) -> Vec<String> {
    bytes.chunks(57).map(base64).collect()
}

/// The type of a file: the one given (checked to be `type/subtype` and
/// lowercased), else guessed from the name's extension. `multipart/*` and
/// `message/*` cannot be sent as base64 and become
/// `application/octet-stream`.
pub(crate) fn content_type(given: Option<&str>, name: &str) -> Result<String, MimeError> {
    let Some(given) = given else {
        return Ok(guess(name).to_owned());
    };
    clean("file type", given)?;
    let given = given.trim_matches([' ', '\t']).to_ascii_lowercase();
    let token = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&b))
    };
    let usable = given.len() <= 127
        && given
            .split_once('/')
            .is_some_and(|(t, s)| token(t) && token(s));
    if !usable {
        return Err(MimeError::Invalid(format!(
            "the file type {given:?} is not type/subtype"
        )));
    }
    if given.starts_with("multipart/") || given.starts_with("message/") {
        return Ok("application/octet-stream".into());
    }
    Ok(given)
}

fn guess(name: &str) -> &'static str {
    let Some((_, ext)) = name.rsplit_once('.') else {
        return "application/octet-stream";
    };
    match ext.to_ascii_lowercase().as_str() {
        "pdf" => "application/pdf",
        "txt" | "text" | "log" | "md" => "text/plain",
        "csv" => "text/csv",
        "htm" | "html" => "text/html",
        "ics" => "text/calendar",
        "vcf" => "text/vcard",
        "json" => "application/json",
        "xml" => "application/xml",
        "rtf" => "application/rtf",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "7z" => "application/x-7z-compressed",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "odt" => "application/vnd.oasis.opendocument.text",
        "ods" => "application/vnd.oasis.opendocument.spreadsheet",
        "odp" => "application/vnd.oasis.opendocument.presentation",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "svg" => "image/svg+xml",
        "tif" | "tiff" => "image/tiff",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        _ => "application/octet-stream",
    }
}

/// A name short and plain enough to be a quoted parameter as it is.
fn plain_name(name: &str) -> bool {
    name.len() <= 60
        && name
            .bytes()
            .all(|b| b == b' ' || (b.is_ascii_graphic() && b != b'"' && b != b'\\'))
        && !name.contains("=?")
}

/// RFC 2231 `attribute-char`: everything else is percent-encoded.
fn attribute_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b)
}

/// The headers of one file part, each folded and ending in CRLF.
///
/// The name goes in twice, as mail clients look in either place:
/// `Content-Type: ...; name="..."` with RFC 2047 encoded words (what Gmail
/// and Outlook write and read), and `Content-Disposition: attachment;
/// filename*=utf-8''...` per RFC 2231 (what Apple Mail and Thunderbird
/// prefer), split into numbered sections between whole characters when
/// long.
pub(crate) fn file_headers(name: &str, kind: &str) -> String {
    let mut out = String::new();
    if plain_name(name) {
        out += &fold(
            "Content-Type",
            &[format!("{kind};"), format!("name=\"{name}\"")],
        );
        out += &fold(
            "Content-Disposition",
            &["attachment;".into(), format!("filename=\"{name}\"")],
        );
    } else {
        let mut pieces = vec![format!("{kind};")];
        let words = encoded_words(name);
        let n = words.len();
        for (i, w) in words.into_iter().enumerate() {
            let open = if i == 0 { "name=\"" } else { "" };
            let close = if i + 1 == n { "\"" } else { "" };
            pieces.push(format!("{open}{w}{close}"));
        }
        out += &fold("Content-Type", &pieces);
        out += &fold("Content-Disposition", &disposition_2231(name));
    }
    out += "Content-Transfer-Encoding: base64\r\n";
    out
}

/// `attachment; filename*=utf-8''...`, or numbered sections
/// (`filename*0*=utf-8''...; filename*1*=...`) when one would not fit a line.
fn disposition_2231(name: &str) -> Vec<String> {
    // Each character's percent-encoding, so sections end between characters.
    let units: Vec<String> = name
        .chars()
        .map(|c| {
            let mut buf = [0; 4];
            c.encode_utf8(&mut buf)
                .bytes()
                .map(|b| {
                    if attribute_char(b) {
                        (b as char).to_string()
                    } else {
                        format!("%{b:02X}")
                    }
                })
                .collect()
        })
        .collect();
    let whole: String = units.concat();
    let single = format!("filename*=utf-8''{whole}");
    if single.len() <= 66 {
        return vec!["attachment;".into(), single];
    }
    let mut sections: Vec<String> = Vec::new();
    let mut current = String::new();
    for unit in &units {
        // `filename*NN*=` plus `utf-8''` on the first, `;` after each.
        let overhead = 16 + if sections.is_empty() { 7 } else { 0 };
        if !current.is_empty() && current.len() + unit.len() + overhead > 72 {
            sections.push(std::mem::take(&mut current));
        }
        current.push_str(unit);
    }
    sections.push(current);
    let n = sections.len();
    let mut pieces = vec!["attachment;".to_owned()];
    for (i, s) in sections.into_iter().enumerate() {
        let charset = if i == 0 { "utf-8''" } else { "" };
        let sep = if i + 1 == n { "" } else { ";" };
        pieces.push(format!("filename*{i}*={charset}{s}{sep}"));
    }
    pieces
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn unbase64(s: &str) -> Vec<u8> {
        let value = |c: u8| ALPHABET.iter().position(|&a| a == c).unwrap() as u32;
        let mut out = Vec::new();
        for chunk in s.as_bytes().chunks(4) {
            let data: Vec<u8> = chunk.iter().copied().filter(|&c| c != b'=').collect();
            let mut n = 0;
            for (i, &c) in data.iter().enumerate() {
                n |= value(c) << (18 - 6 * i);
            }
            for i in 0..data.len().saturating_sub(1) {
                out.push((n >> (16 - 8 * i)) as u8);
            }
        }
        out
    }

    #[test]
    fn base64_known() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(&[0xff, 0xfe, 0x00]), "//4A");
        let bytes: Vec<u8> = (0..=255).cycle().take(1000).collect();
        assert_eq!(unbase64(&base64(&bytes)), bytes);
        let lines = base64_lines(&bytes);
        assert!(lines.iter().all(|l| l.len() <= 76));
        assert_eq!(lines[0].len(), 76);
        assert_eq!(unbase64(&lines.concat()), bytes);
    }

    #[test]
    fn qp_known() {
        assert_eq!(quoted_printable(""), [""]);
        assert_eq!(quoted_printable("a\n"), ["a", ""]);
        assert_eq!(quoted_printable("a = b "), ["a =3D b=20"]);
        assert_eq!(quoted_printable("tab\t"), ["tab=09"]);
        assert_eq!(
            quoted_printable("Привіт"),
            ["=D0=9F=D1=80=D0=B8=D0=B2=D1=96=D1=82"]
        );
        assert_eq!(
            quoted_printable(".\nFrom here\nFrom"),
            ["=2E", "=46rom here", "From"]
        );
        assert_eq!(quoted_printable("a\r\nb\rc"), ["a", "b", "c"]);
        assert_eq!(quoted_printable("x".repeat(76).as_str()), ["x".repeat(76)]);
        assert_eq!(
            quoted_printable("x".repeat(77).as_str()),
            [format!("{}=", "x".repeat(75)), "xx".into()]
        );
    }

    #[test]
    fn qp_breaks_between_characters() {
        let lines = quoted_printable(&"ї".repeat(100));
        for l in &lines {
            assert!(l.len() <= QP_LINE);
            // Every soft line holds whole two-byte characters.
            assert_eq!(l.trim_end_matches('=').len() % 6, 0, "{l}");
        }
    }

    #[test]
    fn types() {
        assert_eq!(content_type(None, "Звіт.PDF").unwrap(), "application/pdf");
        assert_eq!(
            content_type(None, "noext").unwrap(),
            "application/octet-stream"
        );
        assert_eq!(content_type(Some(" Image/PNG "), "x").unwrap(), "image/png");
        assert_eq!(
            content_type(Some("message/rfc822"), "x.eml").unwrap(),
            "application/octet-stream"
        );
        assert!(content_type(Some("text/plain\r\nBcc: x@y"), "x").is_err());
        assert!(content_type(Some("text/plain; charset=utf-8"), "x").is_err());
        assert!(content_type(Some("plain"), "x").is_err());
    }

    #[test]
    fn long_names_split_between_characters() {
        let name = format!("{}.pdf", "Звіт про витрати за листопад ".repeat(4));
        let pieces = disposition_2231(&name);
        assert!(pieces.len() > 3);
        let mut joined = String::new();
        for (i, p) in pieces.iter().enumerate().skip(1) {
            assert!(p.len() <= 74, "{p}");
            let value = p.split_once("*=").unwrap().1.trim_end_matches(';');
            let value = if i == 1 {
                value.strip_prefix("utf-8''").unwrap()
            } else {
                value
            };
            // Each section decodes to whole characters on its own.
            let bytes = percent_decode(value);
            assert!(String::from_utf8(bytes.clone()).is_ok(), "{p}");
            joined.push_str(&String::from_utf8(bytes).unwrap());
        }
        assert_eq!(joined, name);
    }

    fn percent_decode(s: &str) -> Vec<u8> {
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
}
