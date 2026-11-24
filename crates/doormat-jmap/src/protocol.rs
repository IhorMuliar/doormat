//! The JMAP wire format this backend reads (RFC 8620 core, RFC 8621 mail).
//!
//! Only the fields Doormat uses are declared; serde ignores the rest, so a
//! server adding properties never breaks parsing. Requests are built with
//! `serde_json::json!` next to the code that sends them.

use std::collections::HashMap;

use serde::Deserialize;
use serde_json::Value;

pub(crate) const CORE: &str = "urn:ietf:params:jmap:core";
pub(crate) const MAIL: &str = "urn:ietf:params:jmap:mail";
/// RFC 8621 section 7: identities and email submission.
pub(crate) const SUBMISSION: &str = "urn:ietf:params:jmap:submission";

/// The session resource (RFC 8620 section 2).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SessionWire {
    #[serde(default)]
    pub capabilities: HashMap<String, Value>,
    #[serde(default)]
    pub primary_accounts: HashMap<String, String>,
    #[serde(default)]
    pub username: String,
    pub api_url: String,
    /// The EventSource push endpoint, a URI template with `types`,
    /// `closeafter` and `ping` (RFC 8620 section 7.3). Absent on a server
    /// that cannot push this way.
    #[serde(default)]
    pub event_source_url: Option<String>,
    /// Blob upload and download endpoints, URI templates (RFC 8620
    /// section 6). Absent on a server that offers neither.
    #[serde(default)]
    pub upload_url: Option<String>,
    #[serde(default)]
    pub download_url: Option<String>,
    pub state: String,
}

/// `urn:ietf:params:jmap:core` limits. A server that omits one gets the
/// smallest value RFC 8620 recommends servers support.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CoreLimits {
    #[serde(default = "default_concurrent")]
    pub max_concurrent_requests: usize,
    #[serde(default = "default_calls")]
    pub max_calls_in_request: usize,
    #[serde(default = "default_objects")]
    pub max_objects_in_get: usize,
}

fn default_concurrent() -> usize {
    4
}
fn default_calls() -> usize {
    16
}
fn default_objects() -> usize {
    500
}

impl Default for CoreLimits {
    fn default() -> Self {
        Self {
            max_concurrent_requests: default_concurrent(),
            max_calls_in_request: default_calls(),
            max_objects_in_get: default_objects(),
        }
    }
}

/// The response envelope (RFC 8620 section 3.4).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResponseWire {
    pub method_responses: Vec<(String, Value, String)>,
    #[serde(default)]
    pub session_state: Option<String>,
}

/// A method-level error (RFC 8620 section 3.6.2): the invocation name is
/// `"error"` and the arguments carry the type.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct MethodError {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub description: Option<String>,
}

/// An RFC 7807 problem document, sent for request-level errors.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct Problem {
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub limit: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GetResponse<T> {
    pub state: String,
    /// Required: a response without it is malformed, never "no results".
    pub list: Vec<T>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QueryResponse {
    pub ids: Vec<String>,
    /// Present when `calculateTotal` was asked for.
    #[serde(default)]
    pub total: Option<u64>,
    /// Present when the server capped the page below the requested limit.
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ChangesResponse {
    pub new_state: String,
    pub has_more_changes: bool,
    // Required, like `list` above: a response that leaves them out must not
    // advance the cursor past changes nobody saw.
    pub created: Vec<String>,
    pub updated: Vec<String>,
    pub destroyed: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SetResponse {
    #[serde(default)]
    pub created: Option<HashMap<String, Value>>,
    #[serde(default)]
    pub updated: Option<HashMap<String, Option<Value>>>,
    #[serde(default)]
    pub not_created: Option<HashMap<String, SetError>>,
    #[serde(default)]
    pub not_updated: Option<HashMap<String, SetError>>,
    #[serde(default)]
    pub destroyed: Option<Vec<String>>,
    #[serde(default)]
    pub not_destroyed: Option<HashMap<String, SetError>>,
}

/// Why one object in a `/set` call was not changed (RFC 8620 section 5.3).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SetError {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub description: Option<String>,
    /// Sent with `alreadyExists`: the object that blocked the create.
    #[serde(default)]
    pub existing_id: Option<String>,
    #[serde(default)]
    pub properties: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MailboxWire {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct AddressWire {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BodyPartWire {
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default)]
    pub blob_id: Option<String>,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(rename = "type", default)]
    pub mime_type: String,
    #[serde(default)]
    pub cid: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BodyValueWire {
    pub value: String,
    /// Bodies are asked for whole (`maxBodyValueBytes: 0`); a truncated one
    /// is a server fault, not a shorter body.
    #[serde(default)]
    pub is_truncated: bool,
}

/// The header properties fetched with every message. `:all` returns every
/// instance in message order, so the first one is the topmost. A sender can
/// put any header in its mail, so the Authentication-Results used are only
/// the receiving server's own (see `convert::message`).
pub(crate) const HDR_LIST_UNSUBSCRIBE: &str = "header:List-Unsubscribe:asText:all";
pub(crate) const HDR_LIST_UNSUBSCRIBE_POST: &str = "header:List-Unsubscribe-Post:asText:all";
pub(crate) const HDR_AUTH_RESULTS: &str = "header:Authentication-Results:asText:all";
/// Stalwart 0.16 writes `X-Spam-Result` (every matched rule with its score),
/// `X-Spam-Score` (`spam, score=13.20`) and `X-Spam-Status` (`Yes`/`No`).
pub(crate) const HDR_SPAM_RESULT: &str = "header:X-Spam-Result:asText:all";
/// Stalwart's score line (`spam, score=13.20`), apart from the rules.
pub(crate) const HDR_SPAM_SCORE: &str = "header:X-Spam-Score:asText:all";
/// Every signature, topmost first, so the junk list can check which
/// headers a passing signature covers.
pub(crate) const HDR_DKIM_SIGNATURE: &str = "header:DKIM-Signature:asText:all";
/// Stalwart writes `Delivered-To` with the envelope recipient on local delivery.
pub(crate) const HDR_DELIVERED_TO: &str = "header:Delivered-To:asAddresses:all";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EmailWire {
    pub id: String,
    #[serde(default)]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub mailbox_ids: HashMap<String, bool>,
    #[serde(default)]
    pub keywords: HashMap<String, bool>,
    pub received_at: String,
    #[serde(default)]
    pub sent_at: Option<String>,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub message_id: Option<Vec<String>>,
    #[serde(default)]
    pub in_reply_to: Option<Vec<String>>,
    #[serde(default)]
    pub references: Option<Vec<String>>,
    #[serde(default)]
    pub from: Option<Vec<AddressWire>>,
    #[serde(default)]
    pub to: Option<Vec<AddressWire>>,
    #[serde(default)]
    pub cc: Option<Vec<AddressWire>>,
    #[serde(default)]
    pub reply_to: Option<Vec<AddressWire>>,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub text_body: Vec<BodyPartWire>,
    #[serde(default)]
    pub html_body: Vec<BodyPartWire>,
    #[serde(default)]
    pub attachments: Vec<BodyPartWire>,
    #[serde(default)]
    pub body_values: HashMap<String, BodyValueWire>,
    #[serde(rename = "header:List-Unsubscribe:asText:all", default)]
    pub list_unsubscribe: Vec<String>,
    #[serde(rename = "header:List-Unsubscribe-Post:asText:all", default)]
    pub list_unsubscribe_post: Vec<String>,
    #[serde(rename = "header:Authentication-Results:asText:all", default)]
    pub authentication_results: Vec<String>,
    #[serde(rename = "header:X-Spam-Result:asText:all", default)]
    pub spam_result: Vec<String>,
    #[serde(rename = "header:X-Spam-Score:asText:all", default)]
    pub spam_score: Vec<String>,
    #[serde(rename = "header:DKIM-Signature:asText:all", default)]
    pub dkim_signatures: Vec<String>,
    #[serde(rename = "header:Delivered-To:asAddresses:all", default)]
    pub delivered_to: Vec<Option<Vec<AddressWire>>>,
    /// Every header in message order, topmost first, values raw. Only the
    /// names' order and the `Received` lines are read: whether the server
    /// itself received the message (see `convert::receivers_verdict`).
    #[serde(default)]
    pub headers: Vec<HeaderWire>,
}

/// One header of [`EmailWire::headers`] (RFC 8621 section 4.1.2).
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct HeaderWire {
    pub name: String,
    #[serde(default)]
    pub value: String,
}

/// Every `Email` property [`EmailWire`] reads, in request form.
pub(crate) const EMAIL_PROPERTIES: &[&str] = &[
    "id",
    "threadId",
    "mailboxIds",
    "keywords",
    "receivedAt",
    "sentAt",
    "size",
    "messageId",
    "inReplyTo",
    "references",
    "from",
    "to",
    "cc",
    "replyTo",
    "subject",
    "textBody",
    "htmlBody",
    "attachments",
    "bodyValues",
    HDR_LIST_UNSUBSCRIBE,
    HDR_LIST_UNSUBSCRIBE_POST,
    HDR_AUTH_RESULTS,
    HDR_SPAM_RESULT,
    HDR_SPAM_SCORE,
    HDR_DKIM_SIGNATURE,
    HDR_DELIVERED_TO,
    "headers",
];

/// Body part properties: enough to describe an attachment without its bytes.
pub(crate) const BODY_PROPERTIES: &[&str] = &["partId", "blobId", "size", "name", "type", "cid"];

/// What the upload endpoint answers (RFC 8620 section 6.1).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UploadWire {
    pub blob_id: String,
}

/// An `Identity` (RFC 8621 section 6).
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct IdentityWire {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    pub email: String,
}

/// The parts of an `EmailSubmission` that tell whether it went anywhere.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SubmissionWire {
    pub id: String,
    #[serde(default)]
    pub delivery_status: Option<HashMap<String, DeliveryStatusWire>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeliveryStatusWire {
    #[serde(default)]
    pub smtp_reply: String,
    /// `queued`, `yes`, `no` or `unknown`.
    #[serde(default)]
    pub delivered: String,
}
