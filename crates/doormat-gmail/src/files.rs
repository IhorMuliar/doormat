//! Downloading a file of a message (`users.messages.attachments.get`).
//!
//! A file's reference is `<partId>:<attachmentId>` (see `convert`). Google
//! documents the part id as "the immutable ID of the message part"
//! (<https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.messages>)
//! and says nothing about how long an attachment id lasts. In practice a
//! new one is handed out on every `messages.get` (Stack Overflow 28104157;
//! Material Security's 2023 report found the old ones kept working). So
//! the stored id is tried first (20 units), and when Gmail refuses it (404
//! or 400) the message is read again (`messages.get`, `full`, 60 units),
//! the part found by its part id, and its current attachment id used. A
//! small part Gmail returns inline has no attachment id (`<partId>:`) and
//! is read from `messages.get` directly.
//!
//! The decoded file is at most the backend's download limit (50 MB by
//! default, Gmail's limit for a received message); the base64url answer
//! is refused unread beyond what that limit encodes to.
//!
//! What comes back must be the whole file: an answer with no `data`, or
//! an empty one, or bytes whose number differs from the part's `size`
//! (the decoded size, "encoding notwithstanding", as `attachments.get`
//! and the message's part both state it), is an error, so a cut-off or
//! missing file is never handed on to be cached.

use doormat_model::{BackendError, BackendResult, RemoteId};
use reqwest::Method;

use crate::client::{Api, Call, Failure, Root, parse};
use crate::quota::cost;
use crate::wire::{Message, PartBody};

/// The largest file downloaded by default: Gmail receives messages of up
/// to 50 MB (<https://support.google.com/a/answer/1366776>).
pub const MAX_DOWNLOAD: usize = 50 << 20;

/// What came back for an attachment id.
enum Got {
    Bytes(Vec<u8>),
    /// Gmail does not know this attachment id (any more).
    Stale,
}

/// The bytes of the file `remote_ref` of message `message`.
pub(crate) async fn download(
    api: &Api,
    message: &RemoteId,
    remote_ref: &str,
    max: usize,
    timeout: std::time::Duration,
) -> BackendResult<Vec<u8>> {
    if !crate::backend::valid_id(message) {
        return Err(BackendError::NotFound(message.clone()));
    }
    let Some((part_id, attachment_id)) = remote_ref.split_once(':') else {
        return Err(BackendError::Refused(format!("{remote_ref:?} is not a Gmail file reference")));
    };
    if valid_attachment_id(attachment_id)
        && let Got::Bytes(b) = attachment(api, message, attachment_id, max, timeout).await?
    {
        return Ok(b);
    }
    // The stored id is refused, malformed or absent: find the part again.
    let path = format!("messages/{message}");
    let m: Message = match api.get(&path, &[("format", "full")], cost::MESSAGES_GET_FULL).await {
        Ok(m) => m,
        Err(e) => return Err(one_message(message, e)),
    };
    let part = m
        .payload
        .as_ref()
        .and_then(|p| crate::mime::find_part(p, part_id))
        .ok_or_else(|| BackendError::NotFound(format!("{message}/{remote_ref}")))?;
    let body = part.body.clone().unwrap_or_default();
    if body.size > max as u64 {
        return Err(too_large(max));
    }
    if let Some(data) = body.data.as_deref().filter(|d| !d.is_empty()) {
        return whole(decode(data, message, max)?, body.size, message);
    }
    match body.attachment_id.as_deref().filter(|a| !a.is_empty()) {
        None => Err(BackendError::Protocol(format!("message {message}: Gmail gave the file neither its data nor an attachment id"))),
        Some(fresh) if valid_attachment_id(fresh) => match attachment(api, message, fresh, max, timeout).await? {
            // The message's part states the size too: both must agree.
            Got::Bytes(b) => whole(b, body.size, message),
            // Refused a moment after `messages.get` handed it out: retry
            // later, the file is not gone.
            Got::Stale => Err(BackendError::Protocol(format!("message {message}: Gmail refused the file's current attachment id"))),
        },
        Some(_) => Err(BackendError::Protocol(format!("message {message}: an attachment id that cannot be put in a URL"))),
    }
}

/// `messages.attachments.get` for one id.
async fn attachment(
    api: &Api,
    message: &RemoteId,
    id: &str,
    max: usize,
    timeout: std::time::Duration,
) -> BackendResult<Got> {
    let path = format!("messages/{message}/attachments/{id}");
    // base64 of `max` bytes, unpadded, plus the JSON around it.
    let limit = max.div_ceil(3) * 4 + 4096;
    let call = Call::new(Method::GET, Root::Api, &path, cost::ATTACHMENTS_GET).limit(limit).timeout(timeout);
    match api.call(call).await {
        Ok(bytes) => {
            let part: PartBody = parse(&bytes, "attachments").map_err(Failure::backend)?;
            let data = part
                .data
                .as_deref()
                .filter(|d| !d.is_empty())
                .ok_or_else(|| BackendError::Protocol(format!("message {message}: Gmail sent the file without its data")))?;
            whole(decode(data, message, max)?, part.size, message).map(Got::Bytes)
        }
        Err(Failure::NotFound(_) | Failure::BadRequest(_)) => Ok(Got::Stale),
        Err(Failure::TooLarge(_)) => Err(too_large(max)),
        Err(e) => Err(one_message(message, e)),
    }
}

fn decode(data: &str, message: &RemoteId, max: usize) -> BackendResult<Vec<u8>> {
    let bytes = crate::mime::decode_base64(data)
        .ok_or_else(|| BackendError::Protocol(format!("message {message}: a file is not base64url")))?;
    if bytes.len() > max {
        return Err(too_large(max));
    }
    Ok(bytes)
}

/// `bytes`, when there are exactly `size` of them (the part's stated,
/// decoded size); otherwise the file came back cut off or padded.
fn whole(bytes: Vec<u8>, size: u64, message: &RemoteId) -> BackendResult<Vec<u8>> {
    if bytes.len() as u64 != size {
        return Err(BackendError::Protocol(format!(
            "message {message}: the file came back as {} bytes, not the {size} its part states",
            bytes.len()
        )));
    }
    Ok(bytes)
}

fn too_large(max: usize) -> BackendError {
    BackendError::Refused(format!("the file is larger than {} MB", max >> 20))
}

/// A failure on one message's call: 404 is the message being gone, other
/// refusals are this download being refused, not the account failing.
fn one_message(message: &RemoteId, e: Failure) -> BackendError {
    match e {
        Failure::NotFound(_) => BackendError::NotFound(message.clone()),
        Failure::BadRequest(m) | Failure::Forbidden(m) | Failure::Refused(m) => BackendError::Refused(m),
        Failure::TooLarge(m) => BackendError::Protocol(m),
        Failure::Backend(e) => e,
    }
}

/// Attachment ids are base64url text, much longer than message ids; only
/// such text is ever put into a URL.
fn valid_attachment_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 8192 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_base64url_attachment_ids_reach_a_url() {
        assert!(valid_attachment_id("ANGjdJ8-pdf_x"));
        for bad in ["", "../x", "a/b", "a?b", "a%2F", "a b", "a.b"] {
            assert!(!valid_attachment_id(bad), "{bad}");
        }
    }
}
