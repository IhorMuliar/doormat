//! The Gmail API's JSON, as far as Doormat reads it
//! (<https://developers.google.com/workspace/gmail/api/reference/rest>).
//! Only the fields used are declared; serde ignores the rest.

use serde::Deserialize;

/// `users.getProfile`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Profile {
    pub email_address: String,
    /// The mailbox's current history id.
    pub history_id: String,
}

/// `users.labels.list`.
#[derive(Debug, Deserialize)]
pub(crate) struct LabelList {
    #[serde(default)]
    pub labels: Vec<Label>,
}

/// One label.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Label {
    pub id: String,
    pub name: String,
    /// `system` or `user`.
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
}

/// `users.messages.list`: ids only.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MessageList {
    #[serde(default)]
    pub messages: Vec<MessageRef>,
    #[serde(default)]
    pub next_page_token: Option<String>,
}

/// A message named by id, as lists and history records give it.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct MessageRef {
    pub id: String,
}

/// `users.history.list`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HistoryList {
    #[serde(default)]
    pub history: Vec<History>,
    #[serde(default)]
    pub next_page_token: Option<String>,
    /// The mailbox's current history id; where the next call starts once
    /// there is no next page.
    #[serde(default)]
    pub history_id: Option<String>,
}

/// One history record. Each list may name several messages.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct History {
    #[serde(default)]
    pub messages: Vec<MessageRef>,
    #[serde(default)]
    pub messages_added: Vec<Changed>,
    #[serde(default)]
    pub messages_deleted: Vec<Changed>,
    #[serde(default)]
    pub labels_added: Vec<Changed>,
    #[serde(default)]
    pub labels_removed: Vec<Changed>,
}

/// The message a history change is about.
#[derive(Debug, Deserialize)]
pub(crate) struct Changed {
    pub message: MessageRef,
}

/// `users.messages.get` with `format=full`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Message {
    pub id: String,
    #[serde(default)]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub label_ids: Vec<String>,
    /// Epoch milliseconds, as a string: when Google accepted the message.
    #[serde(default)]
    pub internal_date: Option<String>,
    #[serde(default)]
    pub size_estimate: u64,
    #[serde(default)]
    pub payload: Option<Part>,
}

/// One MIME part, with its children for a `multipart/*`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Part {
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default)]
    pub mime_type: String,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub headers: Vec<Header>,
    #[serde(default)]
    pub body: Option<PartBody>,
    #[serde(default)]
    pub parts: Vec<Part>,
}

/// A header as written in the message.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Header {
    pub name: String,
    #[serde(default)]
    pub value: String,
}

/// A part's content: inline `data` (base64url, transfer encoding already
/// removed), or an `attachmentId` to fetch it by.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PartBody {
    #[serde(default)]
    pub attachment_id: Option<String>,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub data: Option<String>,
}

/// `users.messages.send`: the sent message (its id, thread and labels).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Sent {
    #[serde(default)]
    pub id: String,
}

/// `users.settings.sendAs.list`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SendAsList {
    #[serde(default)]
    pub send_as: Vec<SendAs>,
}

/// One send-as address
/// (<https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.settings.sendAs>).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SendAs {
    #[serde(default)]
    pub send_as_email: String,
    #[serde(default)]
    pub display_name: Option<String>,
    /// The address the account signs in with; it has no verification
    /// status (that "only applies to custom from aliases").
    #[serde(default)]
    pub is_primary: bool,
    /// `accepted` (ready to use) or `pending` (awaiting verification).
    #[serde(default)]
    pub verification_status: Option<String>,
}

/// An error response: `{"error": {"code", "message", "status", "errors": [{"reason"}]}}`.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct ErrorBody {
    #[serde(default)]
    pub error: ErrorDetail,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct ErrorDetail {
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub errors: Vec<ErrorItem>,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct ErrorItem {
    #[serde(default)]
    pub reason: String,
}
