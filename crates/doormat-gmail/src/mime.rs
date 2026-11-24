//! Walking the MIME tree `messages.get` returns in `full` format: which
//! parts are the readable body, which are files, and how their bytes are
//! decoded.
//!
//! The rules:
//! - A `text/plain` or `text/html` leaf is body when it is not marked as an
//!   attachment and has no file name; every such part counts, in document
//!   order, so a `multipart/alternative` fills both the plain and the HTML
//!   body, and a `multipart/mixed` with two text parts keeps both.
//! - Every other leaf with content is a file, described but never
//!   downloaded. A `message/rfc822` part is one file (the attached mail);
//!   its insides are not this message's body. So is any part whose
//!   disposition is `attachment`, a `multipart/*` one included: its text
//!   parts are never read into the letter.
//! - A body part's bytes come inline (`body.data`) or, for a large part,
//!   as an attachment id that the backend fetches like a file: it is still
//!   read as the body. Gmail has already converted them to UTF-8 whatever
//!   charset the part declares (see `convert::body`).

use base64::Engine as _;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use base64::engine::DecodePaddingMode;

use crate::wire::{Header, Part};

/// Base64url as Gmail writes it, padded or not.
const URL_SAFE_LENIENT: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::URL_SAFE,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// Decodes base64 in either alphabet (`-_` or `+/`), with or without
/// padding, ignoring whitespace. `None` for anything else.
pub(crate) fn decode_base64(s: &str) -> Option<Vec<u8>> {
    let cleaned: String = s
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| match c {
            '+' => '-',
            '/' => '_',
            c => c,
        })
        .collect();
    URL_SAFE_LENIENT.decode(cleaned.as_bytes()).ok()
}

/// The first header called `name`, compared without case.
pub(crate) fn header<'a>(headers: &'a [Header], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case(name))
        .map(|h| h.value.as_str())
}

/// Every header called `name`, topmost first.
pub(crate) fn headers_named<'a>(headers: &'a [Header], name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
    headers
        .iter()
        .filter(move |h| h.name.eq_ignore_ascii_case(name))
        .map(|h| h.value.as_str())
}

/// A parameter of a `Content-Type` or `Content-Disposition` value
/// (`charset`, `name`, `filename`), quoted or not, including the RFC 2231
/// forms `name*=utf-8''caf%C3%A9` and `name*0=...; name*1=...`.
pub(crate) fn param(value: &str, name: &str) -> Option<String> {
    let mut plain: Option<String> = None;
    let mut extended: Option<String> = None;
    let mut pieces: Vec<(u32, bool, String)> = Vec::new();
    for raw in split_params(value).into_iter().skip(1) {
        let Some((key, val)) = raw.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let val = val.trim();
        let val = val
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .map(|v| v.replace("\\\"", "\"").replace("\\\\", "\\"))
            .unwrap_or_else(|| val.to_owned());
        if key == name {
            plain = Some(val);
        } else if key == format!("{name}*") {
            extended = Some(decode_2231(&val, true));
        } else if let Some(rest) = key.strip_prefix(&format!("{name}*")) {
            let (n, ext) = match rest.strip_suffix('*') {
                Some(n) => (n, true),
                None => (rest, false),
            };
            if let Ok(n) = n.parse::<u32>() {
                pieces.push((n, ext, val));
            }
        }
    }
    if !pieces.is_empty() {
        pieces.sort_by_key(|p| p.0);
        let mut bytes = Vec::new();
        let mut charset: Option<String> = None;
        for (i, (_, ext, v)) in pieces.iter().enumerate() {
            if *ext {
                let v = if i == 0 {
                    let mut it = v.splitn(3, '\'');
                    match (it.next(), it.next(), it.next()) {
                        (Some(cs), Some(_lang), Some(rest)) => {
                            charset = Some(cs.to_owned());
                            rest
                        }
                        _ => v.as_str(),
                    }
                } else {
                    v.as_str()
                };
                bytes.extend(percent_decode(v));
            } else {
                bytes.extend(v.as_bytes());
            }
        }
        return Some(crate::charset::decode(&bytes, charset.as_deref()));
    }
    extended.or(plain)
}

/// `charset'language'percent-encoded` (RFC 2231 section 4).
fn decode_2231(v: &str, with_charset: bool) -> String {
    if with_charset {
        let mut it = v.splitn(3, '\'');
        if let (Some(cs), Some(_), Some(rest)) = (it.next(), it.next(), it.next()) {
            return crate::charset::decode(&percent_decode(rest), Some(cs));
        }
    }
    crate::charset::decode(&percent_decode(v), None)
}

pub(crate) fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let escaped = (b[i] == b'%')
            .then(|| b.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        if let Some(v) = escaped {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// Splits a header value at `;` outside quotes. The first item is the
/// value itself (`text/plain`, `attachment`).
fn split_params(value: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut start, mut quoted, mut escaped) = (0, false, false);
    for (i, c) in value.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ';' if !quoted => {
                out.push(&value[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&value[start..]);
    out
}

/// Where a part's bytes are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Content {
    /// In the message response, base64url.
    Inline(String),
    /// Too large to be inline: fetched by this attachment id.
    Fetch(String),
    /// No bytes at all.
    Empty,
}

/// A body part: its bytes and its charset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BodyPart {
    pub content: Content,
    pub charset: Option<String>,
}

/// A file part, described for the attachment list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FilePart {
    pub part_id: String,
    pub attachment_id: Option<String>,
    pub name: Option<String>,
    pub mime_type: String,
    pub size: u64,
    /// `Content-ID` without its angle brackets.
    pub content_id: Option<String>,
}

/// What a message's MIME tree holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Layout {
    pub text: Vec<BodyPart>,
    pub html: Vec<BodyPart>,
    pub files: Vec<FilePart>,
}

/// Walks `root` (the message payload) into its body parts and files.
pub(crate) fn layout(root: &Part) -> Layout {
    let mut out = Layout::default();
    walk(root, &mut out, 0);
    out
}

/// Deeper than any real message nests; a guard against a hostile tree.
const MAX_DEPTH: usize = 64;

fn walk(part: &Part, out: &mut Layout, depth: usize) {
    let mime = part.mime_type.to_ascii_lowercase();
    let disposition = header(&part.headers, "Content-Disposition").unwrap_or_default();
    let attached = split_params(disposition)
        .first()
        .is_some_and(|d| d.trim().eq_ignore_ascii_case("attachment"));
    // A multipart marked as an attachment (a forwarded message's parts,
    // say) is one file: its text is not this letter's.
    if mime.starts_with("multipart/") && depth < MAX_DEPTH && !attached {
        for child in &part.parts {
            walk(child, out, depth + 1);
        }
        return;
    }
    let body = part.body.clone().unwrap_or_default();
    let content = match (&body.data, &body.attachment_id) {
        (Some(d), _) if !d.is_empty() => Content::Inline(d.clone()),
        (_, Some(id)) => Content::Fetch(id.clone()),
        _ => Content::Empty,
    };
    let filename = part
        .filename
        .clone()
        .filter(|f| !f.is_empty())
        .or_else(|| param(disposition, "filename"))
        .or_else(|| header(&part.headers, "Content-Type").and_then(|ct| param(ct, "name")))
        .map(|n| crate::headers::decode_words(&n));
    let is_text_body = (mime == "text/plain" || mime == "text/html") && !attached && filename.is_none();
    if is_text_body {
        let charset = header(&part.headers, "Content-Type").and_then(|ct| param(ct, "charset"));
        let piece = BodyPart { content, charset };
        if mime == "text/plain" {
            out.text.push(piece);
        } else {
            out.html.push(piece);
        }
        return;
    }
    if content == Content::Empty && part.parts.is_empty() {
        return;
    }
    out.files.push(FilePart {
        part_id: part.part_id.clone().unwrap_or_default(),
        attachment_id: body.attachment_id.clone(),
        name: filename,
        mime_type: if mime.is_empty() { "application/octet-stream".into() } else { mime },
        size: body.size,
        content_id: header(&part.headers, "Content-ID")
            .map(|c| c.trim().trim_start_matches('<').trim_end_matches('>').trim().to_owned())
            .filter(|c| !c.is_empty()),
    });
}

/// The part whose `partId` is `id` (`""` is the root, a message that is
/// one file), searched depth first. Gmail documents the part id as
/// immutable, unlike the attachment id.
pub(crate) fn find_part<'a>(root: &'a Part, id: &str) -> Option<&'a Part> {
    fn go<'a>(p: &'a Part, id: &str, depth: usize) -> Option<&'a Part> {
        if p.part_id.as_deref().unwrap_or_default() == id {
            return Some(p);
        }
        if depth >= MAX_DEPTH {
            return None;
        }
        p.parts.iter().find_map(|c| go(c, id, depth + 1))
    }
    go(root, id, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_in_both_alphabets_and_paddings() {
        assert_eq!(decode_base64("aGk_").unwrap(), b"hi?");
        assert_eq!(decode_base64("aGk/").unwrap(), b"hi?");
        assert_eq!(decode_base64("aGk").unwrap(), b"hi");
        assert_eq!(decode_base64("aGk=").unwrap(), b"hi");
        assert_eq!(decode_base64("aG\r\nk=").unwrap(), b"hi");
        assert_eq!(decode_base64("!!"), None);
    }

    #[test]
    fn an_attached_multipart_is_one_file_and_its_text_stays_out_of_the_letter() {
        let root: Part = serde_json::from_value(serde_json::json!({
            "partId": "", "mimeType": "multipart/mixed", "headers": [],
            "parts": [
                {"partId": "0", "mimeType": "text/plain", "headers": [], "body": {"size": 2, "data": "aGk"}},
                {"partId": "1", "mimeType": "multipart/alternative",
                 "headers": [{"name": "Content-Disposition", "value": "attachment; filename=\"fwd.eml\""}],
                 "body": {"size": 0},
                 "parts": [
                    {"partId": "1.0", "mimeType": "text/plain", "headers": [], "body": {"size": 6, "data": "c2VjcmV0"}},
                    {"partId": "1.1", "mimeType": "text/html", "headers": [], "body": {"size": 6, "data": "c2VjcmV0"}}
                 ]},
                {"partId": "2", "mimeType": "message/rfc822",
                 "headers": [{"name": "Content-Disposition", "value": "attachment"}],
                 "body": {"size": 900, "attachmentId": "eml"},
                 "parts": [{"partId": "2.0", "mimeType": "text/plain", "headers": [], "body": {"size": 6, "data": "c2VjcmV0"}}]}
            ]
        }))
        .unwrap();
        let l = layout(&root);
        assert_eq!(l.text, vec![BodyPart { content: Content::Inline("aGk".into()), charset: None }]);
        assert!(l.html.is_empty(), "{:?}", l.html);
        let files: Vec<(&str, &str, Option<&str>)> =
            l.files.iter().map(|f| (f.part_id.as_str(), f.mime_type.as_str(), f.name.as_deref())).collect();
        assert_eq!(files, [("1", "multipart/alternative", Some("fwd.eml")), ("2", "message/rfc822", None)]);
    }

    #[test]
    fn parameters_plain_quoted_and_rfc2231() {
        assert_eq!(param("text/plain; charset=UTF-8", "charset").as_deref(), Some("UTF-8"));
        assert_eq!(param(r#"text/plain; format=flowed; charset="koi8-r""#, "charset").as_deref(), Some("koi8-r"));
        assert_eq!(
            param("attachment; filename*=utf-8''caf%C3%A9.pdf", "filename").as_deref(),
            Some("café.pdf")
        );
        assert_eq!(
            param("attachment; filename*0=\"long \"; filename*1=\"name.txt\"", "filename").as_deref(),
            Some("long name.txt")
        );
        assert_eq!(
            param(r#"attachment; filename="a;b.txt"; size=3"#, "filename").as_deref(),
            Some("a;b.txt")
        );
        assert_eq!(param("text/plain", "charset"), None);
    }
}
