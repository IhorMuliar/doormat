//! Sending, finding what was sent, send-as addresses, and file downloads.
//!
//! A send is Graph's MIME form: `POST /me/sendMail` with `Content-Type:
//! text/plain` and the base64 RFC 5322 message as the body. It keeps our
//! `Message-ID`, `In-Reply-To` and `References` (the JSON form would rewrite
//! them), answers `202 Accepted`, and files the copy in Sent Items itself.
//!
//! `202` means accepted, not delivered. When the answer is lost the copy is
//! looked for by `internetMessageId`, which is why [`send`] returns the id of
//! the sent copy and the trait's caller only ever sends once.

use std::time::Duration;

use base64::Engine as _;
use doormat_model::{Address, BackendError, BackendResult, Identity, RemoteId};
use serde_json::Value;

use crate::client::{Api, Failure};

/// The largest MIME message Graph takes, base64 included: the JSON limit is
/// 4 MB for a write and base64 adds a third, so about 3 MB of message.
pub const MAX_SEND: usize = 3 * 1024 * 1024;

/// The largest file [`download`] returns.
pub const MAX_DOWNLOAD: usize = 32 * 1024 * 1024;

/// Sends `out`, returning the id of the copy in Sent Items. Errors before
/// the request is written are [`BackendError::NotSent`]; after it, anything
/// is [`BackendError::Network`]/[`BackendError::Protocol`] (the outcome is
/// unknown and the caller looks it up).
pub async fn send(api: &Api, out: &doormat_model::Outgoing) -> BackendResult<RemoteId> {
    if out.raw.len() > MAX_SEND {
        return Err(BackendError::Refused(format!(
            "the message is {} bytes; Graph's MIME send takes about {MAX_SEND}",
            out.raw.len()
        )));
    }
    let body = base64::engine::general_purpose::STANDARD.encode(&out.raw);
    let token_ok = api.tokens.access().await.is_ok();
    if !token_ok {
        let e = api.tokens.access().await.err().unwrap_or(BackendError::NotSent("no token".into()));
        return Err(match e {
            e @ (BackendError::Auth(_) | BackendError::Config(_) | BackendError::Network(_)) => {
                BackendError::NotSent(e.to_string())
            }
            e => e,
        });
    }
    match api.post_raw("me/sendMail", "text/plain", body.into_bytes()).await {
        Ok(()) => {}
        Err(Failure::Throttled) | Err(Failure::Unauthorized(_)) => {
            return Err(BackendError::NotSent("Graph refused the send before taking it".into()));
        }
        Err(Failure::BadRequest(m)) => {
            return Err(BackendError::Refused(m));
        }
        Err(f) => return Err(f.backend()),
    }
    // The copy is in Sent Items; its id is what the caller stores.
    match find_sent(api, &out.message_id).await {
        Ok(Some(id)) => Ok(id),
        // Accepted but not found yet: the copy is being filed. An empty id
        // says so, and the next sync picks the message up.
        _ => Ok(String::new()),
    }
}

/// The id of the sent message whose `Message-ID` is `message_id`.
pub async fn find_sent(api: &Api, message_id: &str) -> BackendResult<Option<RemoteId>> {
    if message_id.trim().is_empty() {
        return Ok(None);
    }
    let escaped = message_id.replace('\'', "''");
    let filter = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("$filter", &format!("internetMessageId eq '<{escaped}>'"))
        .append_pair("$select", "id")
        .append_pair("$top", "1")
        .finish();
    let page = api.get(&format!("me/messages?{filter}")).await.map_err(Failure::backend)?;
    Ok(page
        .get("value")
        .and_then(|v| v.as_array())
        .and_then(|v| v.first())
        .and_then(|m| m.get("id"))
        .and_then(|i| i.as_str())
        .map(str::to_owned))
}

/// The primary address, as `GET /me` names it. Graph has no verified send-as
/// list for a delegated token, so this is the only identity.
pub async fn identities(api: &Api) -> BackendResult<Vec<Identity>> {
    let me: Value = api
        .get("me?$select=mail,displayName")
        .await
        .map_err(Failure::backend)?;
    let email = me
        .get("mail")
        .and_then(|m| m.as_str())
        .filter(|m| !m.is_empty())
        .ok_or_else(|| BackendError::Protocol("the account has no mail address".into()))?;
    Ok(vec![Identity {
        address: Address {
            name: me.get("displayName").and_then(|n| n.as_str()).map(str::to_owned),
            email: email.to_owned(),
        },
        remote_id: None,
    }])
}

/// An attachment's bytes.
pub async fn download(api: &Api, message: &RemoteId, remote_ref: &str, limit: usize, _timeout: Duration) -> BackendResult<Vec<u8>> {
    if !crate::convert::valid_id(message) || !crate::convert::valid_id(remote_ref) {
        return Err(BackendError::Refused("bad attachment reference".into()));
    }
    let path = format!("me/messages/{message}/attachments/{remote_ref}/$value");
    let bytes = api.bytes(&path).await.map_err(|f| match f {
        // A reference (cloud link) attachment answers 405.
        Failure::BadRequest(m) if m.contains("405") => {
            BackendError::Refused("the attachment is a cloud link, not stored in the mailbox".into())
        }
        f => f.backend(),
    })?;
    if bytes.len() > limit {
        return Err(BackendError::Refused(format!(
            "the file is {} bytes, over the {limit} byte limit",
            bytes.len()
        )));
    }
    Ok(bytes)
}
