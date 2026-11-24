//! Builds the message Doormat sends: a draft in, RFC 5322 bytes out.
//!
//! What it writes (see `docs/contract-prototype-rest.md` for the full
//! rules this crate must meet):
//!
//! - Headers: `Date`, `From`, `To`, `Subject`, `Message-ID`, and for a
//!   reply `In-Reply-To` and `References`; `MIME-Version: 1.0`. Non-ASCII
//!   display names and subjects as RFC 2047 encoded words (UTF-8, `B` or
//!   `Q`, whichever is shorter; each word whole characters), folded under
//!   78 characters; addresses never encoded (ASCII only: an international
//!   domain comes as `xn--`). `References` keeps the thread's first id and
//!   the newest, 20 in all; a malformed old id in it is left out.
//! - Body: `text/plain; charset=utf-8`, quoted-printable, no hard wrap of
//!   the owner's lines (soft line breaks only), CRLF line ends.
//! - Files: `multipart/mixed`, the text first, each file base64 in lines
//!   of 76, with `Content-Disposition: attachment`; a name that is not
//!   short plain ASCII goes as RFC 2047 words in `Content-Type`'s `name`
//!   and as RFC 2231 `filename*` (numbered sections when long).
//! - No Cc, no Bcc header, no quoting of the message replied to.
//! - The whole message is 7-bit ASCII, every line ends in CRLF and stays
//!   under 998 octets.
//!
//! Everything is plain data with no I/O and no randomness: the caller gives
//! the date and the unique part of the `Message-ID`, so the same draft
//! always builds the same bytes.

mod body;
mod header;

use doormat_model::{Address, Timestamp};

/// The most the attached files may add up to, in bytes. The window refuses
/// a file that would pass it when it is attached; [`build`] refuses a draft
/// over it.
pub const MAX_ATTACHMENTS: u64 = 25 * 1024 * 1024;

/// One file to attach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MimeAttachment {
    /// The file name as the recipient sees it (no directory).
    pub name: String,
    pub bytes: Vec<u8>,
    /// The MIME type, e.g. `application/pdf`; `None`: guessed from the
    /// name's extension, else `application/octet-stream`.
    pub content_type: Option<String>,
}

/// What to build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MimeDraft {
    pub from: Address,
    /// At least one.
    pub to: Vec<Address>,
    pub subject: String,
    /// The owner's text, `\n` line ends (CRLF is written by the builder).
    pub text: String,
    /// The `Message-ID` replied to, without angle brackets.
    pub in_reply_to: Option<String>,
    /// The thread's `References`, oldest first, without angle brackets;
    /// the builder appends `in_reply_to` if it is not the last already.
    pub references: Vec<String>,
    pub attachments: Vec<MimeAttachment>,
    /// The `Date` header, seconds since the epoch.
    pub date: Timestamp,
    /// The sender's offset from UTC for the `Date` header, in minutes.
    pub utc_offset_minutes: i32,
    /// The right side of the `Message-ID`: the sender's domain.
    pub message_id_domain: String,
    /// The left side of the `Message-ID`, and the seed of the multipart
    /// boundary: random, from the caller (128 bits as hex), so building
    /// stays deterministic.
    pub unique: String,
}

/// A built message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Built {
    /// The whole message, CRLF line ends.
    pub raw: Vec<u8>,
    /// Its `Message-ID` without angle brackets: `<unique>@<domain>`.
    pub message_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MimeError {
    #[error("the message has no recipient")]
    NoRecipient,
    /// An address that is not `local@domain`, or a header value with a
    /// line break in it (header injection).
    #[error("not a usable address or header: {0}")]
    Invalid(String),
    #[error("the files add up to {bytes} bytes, over the {limit}-byte limit")]
    TooLarge { bytes: u64, limit: u64 },
}

/// Builds the message for `draft`.
///
/// Every line of the result ends in CRLF, is 7-bit ASCII and stays under
/// 998 octets; header lines stay under 78 columns except where one address
/// or id is longer by itself. Any line break in a header value, an address
/// that is not `local@domain`, and a `Message-ID` half that is not an atom
/// are refused, so nothing in the draft can add a header.
pub fn build(draft: &MimeDraft) -> Result<Built, MimeError> {
    if draft.to.is_empty() {
        return Err(MimeError::NoRecipient);
    }
    let bytes = draft
        .attachments
        .iter()
        .fold(0u64, |sum, a| sum.saturating_add(a.bytes.len() as u64));
    if bytes > MAX_ATTACHMENTS {
        return Err(MimeError::TooLarge {
            bytes,
            limit: MAX_ATTACHMENTS,
        });
    }
    let (unique, host) = header::id_halves(&draft.unique, &draft.message_id_domain)?;
    let message_id = format!("{unique}@{host}");

    let mut head = String::new();
    head += &header::fold(
        "Date",
        &[header::date(draft.date, draft.utc_offset_minutes)?],
    );
    head += &header::fold("From", &header::mailbox("from", &draft.from)?);
    head += &header::fold("To", &header::mailboxes("to", &draft.to)?);
    head += &header::fold("Subject", &header::subject(&draft.subject)?);
    head += &header::fold("Message-ID", &[format!("<{message_id}>")]);
    let parent = match &draft.in_reply_to {
        Some(id) => match header::foreign_id("in-reply-to id", id)? {
            Some(id) => Some(id),
            None => {
                return Err(MimeError::Invalid(format!(
                    "the in-reply-to id {id:?} is not usable"
                )));
            }
        },
        None => None,
    };
    if let Some(parent) = parent {
        head += &header::fold("In-Reply-To", &[format!("<{parent}>")]);
    }
    let references = header::references(&draft.references, parent)?;
    if !references.is_empty() {
        let ids: Vec<String> = references.iter().map(|id| format!("<{id}>")).collect();
        head += &header::fold("References", &ids);
    }
    head += "MIME-Version: 1.0\r\n";

    let text_headers = "Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n";
    let text = body::quoted_printable(&draft.text).join("\r\n");
    if draft.attachments.is_empty() {
        let raw = format!("{head}{text_headers}\r\n{text}\r\n");
        return Ok(Built {
            raw: raw.into_bytes(),
            message_id,
        });
    }

    let mut parts = vec![format!("{text_headers}\r\n{text}\r\n")];
    for file in &draft.attachments {
        header::clean("file name", &file.name)?;
        let name = file.name.replace('\t', " ");
        let name = match name.trim_matches(' ') {
            "" => "file",
            name => name,
        };
        let kind = body::content_type(file.content_type.as_deref(), name)?;
        let lines = body::base64_lines(&file.bytes).join("\r\n");
        parts.push(format!(
            "{}\r\n{lines}\r\n",
            body::file_headers(name, &kind)
        ));
    }
    let boundary = boundary(unique, &parts);
    let mut raw = head;
    raw += &header::fold(
        "Content-Type",
        &[
            "multipart/mixed;".into(),
            format!("boundary=\"{boundary}\""),
        ],
    );
    raw += "\r\n";
    for part in &parts {
        raw += &format!("--{boundary}\r\n{part}");
    }
    raw += &format!("--{boundary}--\r\n");
    Ok(Built {
        raw: raw.into_bytes(),
        message_id,
    })
}

/// `=_doormat_` and the letters and digits of `unique` (`=_` never occurs
/// in quoted-printable or base64), with a counter added in the unlikely
/// case it still occurs in a part.
fn boundary(unique: &str, parts: &[String]) -> String {
    let seed: String = unique
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(40)
        .collect();
    let base = format!("=_doormat_{seed}");
    let occurs = |b: &str| parts.iter().any(|p| p.contains(&format!("--{b}")));
    let mut boundary = base.clone();
    let mut n = 0;
    while occurs(&boundary) {
        n += 1;
        boundary = format!("{base}_{n}");
    }
    boundary
}
