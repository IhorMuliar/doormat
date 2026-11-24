//! Builds the message Doormat sends: a draft in, RFC 5322 bytes out.
//!
//! What it writes (see `docs/contract-prototype-rest.md` for the full
//! rules this crate must meet):
//!
//! - Headers: `Date`, `From`, `To`, `Subject`, `Message-ID`, and for a
//!   reply `In-Reply-To` and `References`; `MIME-Version: 1.0`. Non-ASCII
//!   display names and subjects as RFC 2047 encoded words (UTF-8, `B` or
//!   `Q`), folded under 78 characters; addresses never encoded.
//! - Body: `text/plain; charset=utf-8`, quoted-printable, no hard wrap of
//!   the owner's lines (soft line breaks only), CRLF line ends.
//! - Files: `multipart/mixed`, the text first, each file base64 in lines
//!   of 76, with `Content-Disposition: attachment` and an RFC 2231 encoded
//!   `filename*` for non-ASCII names.
//! - No Cc, no Bcc header, no quoting of the message replied to.
//!
//! Everything is plain data with no I/O and no randomness: the caller gives
//! the date and the unique part of the `Message-ID`, so the same draft
//! always builds the same bytes.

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
    /// The builder is not written yet (the contract step's stub).
    #[error("building messages is not written yet")]
    NotBuilt,
}

/// Builds the message for `draft`.
pub fn build(draft: &MimeDraft) -> Result<Built, MimeError> {
    // CONTRACT STUB (mime)
    let _ = draft;
    Err(MimeError::NotBuilt)
}
