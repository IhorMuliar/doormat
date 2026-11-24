//! Sending (`users.messages.send`), finding a sent message again
//! (`users.messages.list` with `rfc822msgid:`), and the addresses the
//! account may send from (`users.settings.sendAs.list`).
//!
//! - The message goes to the upload address
//!   `upload/gmail/v1/users/me/messages/send` as it is, RFC 5322 bytes,
//!   never base64 in JSON. New mail is a simple upload
//!   (`uploadType=media`, `Content-Type: message/rfc822`). A reply must
//!   name its `threadId` in the Message resource to join the thread, and a
//!   simple upload carries no resource, so a reply is a multipart upload
//!   (`uploadType=multipart`, `multipart/related`: the JSON
//!   `{"threadId": ...}` first, then the message)
//!   (<https://developers.google.com/workspace/gmail/api/guides/uploads>,
//!   <https://developers.google.com/workspace/gmail/api/guides/threads>).
//!   Gmail files the sent copy under `SENT` itself.
//! - At most 36,700,160 bytes ([`MAX_SEND`], the method's `maxSize` in
//!   the API's discovery document); a larger message is refused here,
//!   before any request.
//! - 100 quota units a send, 5 a search, 1 a send-as listing
//!   (<https://developers.google.com/workspace/gmail/api/reference/quota>).
//! - A send is made once ([`Repeat::Once`]). A failure before its request
//!   was written (no access token could be had, the name did not resolve,
//!   no connection was made) is [`BackendError::NotSent`]; a refused
//!   sign-in is `Auth` and a rate limit `RateLimited`, which say the same.
//!   An answer that says it was refused (400, 403, another 4xx) is
//!   [`BackendError::Refused`]; whatever leaves it open whether Google took
//!   the message (a 5xx, a timeout, a connection lost after the request
//!   began, an answer that cannot be read) is [`BackendError::Network`] or
//!   [`BackendError::Protocol`], the contract's "outcome unknown", and is
//!   never retried here.

use doormat_model::{Address, BackendError, BackendResult, Identity, Outgoing, RemoteId};
use reqwest::Method;
use serde_json::json;

use crate::client::{Api, Call, Failure, Payload, Root, parse};
use crate::quota::cost;
use crate::wire::{MessageList, SendAsList, Sent};

/// The largest message `messages.send` accepts: its upload `maxSize`
/// (`36700160`) in <https://gmail.googleapis.com/$discovery/rest?version=v1>.
pub const MAX_SEND: usize = 36_700_160;

/// How long one send may take, upload included: a 35 MB message on a
/// slow uplink needs more than the default request timeout.
pub(crate) const TRANSFER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

/// Hands `m` to Gmail; the id of the sent message.
pub(crate) async fn send(api: &Api, m: &Outgoing, timeout: std::time::Duration) -> BackendResult<RemoteId> {
    if m.raw.is_empty() {
        return Err(BackendError::Refused("the message is empty".into()));
    }
    if m.raw.len() > MAX_SEND {
        return Err(BackendError::Refused(format!(
            "the message is {} bytes; Gmail sends at most {MAX_SEND}",
            m.raw.len()
        )));
    }
    let thread = m.thread_id.as_deref().map(str::trim).filter(|t| !t.is_empty());
    let (upload, payload) = match thread {
        None => (
            "media",
            Payload::Raw {
                content_type: "message/rfc822".into(),
                bytes: m.raw.clone(),
            },
        ),
        Some(t) => ("multipart", multipart(&json!({ "threadId": t }).to_string(), &m.raw)),
    };
    let query = [("uploadType", upload)];
    let call = Call::new(Method::POST, Root::Upload, "messages/send", cost::MESSAGES_SEND)
        .query(&query)
        .payload(payload)
        .once()
        .timeout(timeout);
    let sent: Sent = match api.call(call).await {
        // Google took it: an answer that cannot be read still leaves the
        // outcome unknown, never refused.
        Ok(bytes) => parse(&bytes, "messages/send").map_err(Failure::backend)?,
        Err(Failure::BadRequest(e) | Failure::Forbidden(e) | Failure::NotFound(e) | Failure::Refused(e)) => {
            return Err(BackendError::Refused(e));
        }
        Err(Failure::TooLarge(e)) => return Err(BackendError::Protocol(e)),
        Err(Failure::Backend(e)) => return Err(e),
    };
    if sent.id.is_empty() {
        return Err(BackendError::Protocol("Gmail answered the send without a message id".into()));
    }
    Ok(sent.id)
}

/// A `multipart/related` upload body: the JSON resource, then the message.
/// The boundary is one the message does not contain.
fn multipart(json: &str, raw: &[u8]) -> Payload {
    let boundary = (0u32..)
        .map(|n| format!("doormat_upload_{n:08x}"))
        .find(|b| !contains(raw, b.as_bytes()))
        .expect("some boundary is not in the message");
    let mut body = Vec::with_capacity(raw.len() + json.len() + 200);
    body.extend_from_slice(format!("--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n").as_bytes());
    body.extend_from_slice(json.as_bytes());
    body.extend_from_slice(format!("\r\n--{boundary}\r\nContent-Type: message/rfc822\r\n\r\n").as_bytes());
    body.extend_from_slice(raw);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    Payload::Raw {
        content_type: format!("multipart/related; boundary={boundary}"),
        bytes: body,
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// The sent message whose `Message-ID` is `message_id`: `messages.list`
/// with `q=rfc822msgid:<id>`, `labelIds=SENT`, Spam and Trash included (a
/// sent message the owner erased still counts as sent). Any failure is an
/// error: the caller must not send again until it can tell.
pub(crate) async fn find_sent(api: &Api, message_id: &str) -> BackendResult<Option<RemoteId>> {
    let id = message_id.trim();
    let id = id.strip_prefix('<').and_then(|i| i.strip_suffix('>')).unwrap_or(id);
    // A search for anything else would not be exact, and "nothing found"
    // must never come from a query that could not match.
    if id.is_empty()
        || id.len() > 998
        || !id.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'<' | b'>' | b'(' | b')' | b'{' | b'}' | b'\\'))
    {
        return Err(BackendError::Refused(format!("{message_id:?} is not a Message-ID Gmail can search for")));
    }
    let q = format!("rfc822msgid:{id}");
    let query = [
        ("q", q.as_str()),
        ("labelIds", "SENT"),
        ("includeSpamTrash", "true"),
        ("maxResults", "10"),
    ];
    let list: MessageList = api.get("messages", &query, cost::MESSAGES_LIST).await.map_err(Failure::backend)?;
    Ok(list.messages.into_iter().map(|m| m.id).find(|i| !i.is_empty()))
}

/// The verified send-as addresses: the primary one, and aliases whose
/// `verificationStatus` is `accepted` (a `pending` one would have its From
/// rewritten). `remote_id` is the send-as address.
pub(crate) async fn identities(api: &Api) -> BackendResult<Vec<Identity>> {
    let list: SendAsList = api
        .get("settings/sendAs", &[], cost::SEND_AS_LIST)
        .await
        .map_err(Failure::backend)?;
    Ok(list
        .send_as
        .into_iter()
        .filter(|s| s.is_primary || s.verification_status.as_deref() == Some("accepted"))
        .map(|s| (s.send_as_email.trim().to_owned(), s.display_name))
        .filter(|(email, _)| email.contains('@'))
        .map(|(email, name)| Identity {
            address: Address {
                name: name.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()),
                email: email.clone(),
            },
            remote_id: Some(email),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_multipart_upload_uses_a_boundary_the_message_lacks() {
        let raw = b"Subject: x\r\n\r\n--doormat_upload_00000000\r\n";
        let Payload::Raw { content_type, bytes } = multipart(r#"{"threadId":"t1"}"#, raw) else {
            panic!("not raw");
        };
        assert_eq!(content_type, "multipart/related; boundary=doormat_upload_00000001");
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.starts_with("--doormat_upload_00000001\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{\"threadId\":\"t1\"}\r\n"));
        assert!(text.ends_with("\r\n--doormat_upload_00000001--\r\n"));
        assert!(text.contains("Content-Type: message/rfc822\r\n\r\nSubject: x\r\n"));
    }
}
