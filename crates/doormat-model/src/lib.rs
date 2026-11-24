//! The contract between Doormat's parts.
//!
//! A backend (JMAP, later the Gmail API and Microsoft Graph) turns a provider
//! into the plain values below; the store persists them; the core's sync
//! engine moves them between the two. Nothing here does I/O.
//!
//! Provider concepts are reduced to what every backend has:
//! - a message sits in one or more mailboxes (JMAP mailboxes, Gmail labels,
//!   Graph folders), and a mailbox may carry a [`Role`];
//! - "seen" and "flagged" are the only portable markers;
//! - changes are pulled with an opaque [`Cursor`];
//! - a backend that can hear about changes as they happen offers a
//!   [`PushStream`]; one that cannot has none, and is polled.

use std::future::Future;
use std::pin::Pin;

/// The provider's id for a message or mailbox. Opaque, unique per account.
pub type RemoteId = String;

/// Seconds since the Unix epoch, UTC.
pub type Timestamp = i64;

/// Which kind of backend serves an account. The store records it; the core
/// picks the [`Backend`] implementation by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AccountKind {
    Jmap,
    Gmail,
    Graph,
}

impl AccountKind {
    /// The stable lowercase name, as stored and as typed on a command line.
    pub fn as_str(self) -> &'static str {
        match self {
            AccountKind::Jmap => "jmap",
            AccountKind::Gmail => "gmail",
            AccountKind::Graph => "graph",
        }
    }

    /// The kind named by [`as_str`](AccountKind::as_str), or `None`.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "jmap" => Some(AccountKind::Jmap),
            "gmail" => Some(AccountKind::Gmail),
            "graph" => Some(AccountKind::Graph),
            _ => None,
        }
    }
}

/// A link in a message's readable text: the UTF-8 bytes `start..end` of the
/// text are its label, `url` its full target. Produced by `doormat-text`,
/// persisted by the store, shown by the window, so it lives in the contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub start: u32,
    pub end: u32,
    pub url: String,
}

/// What a mailbox is for. Doormat's lists are defined by role, never by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Inbox,
    /// Where dismissed mail goes. It is never purged by the provider.
    Archive,
    Junk,
    /// Purged by the provider after about 30 days.
    Trash,
    Sent,
    Drafts,
    /// A user folder or label with no special meaning to Doormat.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mailbox {
    pub remote_id: RemoteId,
    pub name: String,
    pub role: Role,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Address {
    /// Display name, if the header had one.
    pub name: Option<String>,
    /// `local@domain`, as written by the sender.
    pub email: String,
}

/// An attachment's description. The bytes are fetched on demand, never at sync.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentMeta {
    /// What the backend needs to download it later (JMAP blob id, Gmail
    /// attachment id, Graph attachment id).
    pub remote_ref: String,
    pub name: Option<String>,
    pub mime_type: String,
    pub size: u64,
    /// True for images referenced from the HTML body rather than attached.
    pub inline: bool,
}

/// One message as a backend delivers it: metadata, the body text and the
/// attachment list. Bodies arrive undecoded for display: `html` is the
/// sender's markup, and turning it into readable text is `doormat-text`'s job.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FetchedMessage {
    pub remote_id: RemoteId,
    pub thread_id: Option<RemoteId>,
    pub mailbox_ids: Vec<RemoteId>,
    pub seen: bool,
    pub flagged: bool,

    /// When the provider received it. Lists and search sort on this.
    pub received_at: Timestamp,
    /// The `Date` header, which the sender controls.
    pub sent_at: Option<Timestamp>,
    /// Size of the whole message on the server, attachments included.
    pub size: u64,

    /// `Message-ID` without angle brackets.
    pub message_id: Option<String>,
    pub in_reply_to: Vec<String>,
    pub references: Vec<String>,

    pub from: Vec<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub reply_to: Vec<Address>,
    /// The envelope recipient: the address this copy was delivered to. A reply
    /// goes out from it. `None` when the provider does not record it.
    pub delivered_to: Option<String>,
    pub subject: String,

    /// The `text/plain` body, if the message has one.
    pub text_plain: Option<String>,
    /// The `text/html` body, if the message has one.
    pub html: Option<String>,
    pub attachments: Vec<AttachmentMeta>,

    /// Raw header values, kept for the junk list (unsubscribe, and why a
    /// message was judged spam). The two `List-Unsubscribe` headers hold
    /// every instance, each unfolded, one per line
    /// (`doormat_net::header_instances`): the junk list offers nothing
    /// for a message with several. `authentication_results` is only the
    /// receiving server's own verdict, `None` when it wrote none.
    pub list_unsubscribe: Option<String>,
    pub list_unsubscribe_post: Option<String>,
    pub authentication_results: Option<String>,
    /// The provider's own spam verdict header, e.g. Stalwart's
    /// `X-Spam-Result` or Microsoft's `X-Forefront-Antispam-Report`.
    pub spam_report: Option<String>,
    /// The provider's spam score header when it has one apart from the
    /// verdict, e.g. Stalwart's `X-Spam-Score` (`spam, score=13.20`).
    pub spam_score: Option<String>,
    /// Every `DKIM-Signature` header, topmost first, unfolded. The junk
    /// list offers an unsubscribe only when a passing signature aligned with
    /// the sender covers the `List-Unsubscribe` headers (its `h=` tag).
    pub dkim_signatures: Vec<String>,
}

/// A message ready to hand to the provider: its RFC 5322 bytes (made by
/// `doormat-mime`) and its envelope.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Outgoing {
    /// The whole message, headers and body, CRLF line ends.
    pub raw: Vec<u8>,
    /// The envelope sender: the address the message is from.
    pub mail_from: String,
    /// The envelope recipients, each `local@domain`.
    pub rcpt_to: Vec<String>,
    /// The `Message-ID` header without angle brackets. [`Backend::find_sent`]
    /// looks for it after an attempt whose outcome is unknown.
    pub message_id: String,
    /// The provider's thread of the message replied to (Gmail's
    /// `threadId`), so the reply joins it; `None` for new mail.
    pub thread_id: Option<RemoteId>,
}

/// An address the provider lets this account send from.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Identity {
    /// The address and its display name. An `email` of `*@domain` means
    /// any address at that domain (a JMAP wildcard identity).
    pub address: Address,
    /// The provider's id for it (a JMAP `Identity` id, a Gmail `sendAs`
    /// address), when sending needs one.
    pub remote_id: Option<String>,
}

/// Where a backend's change feed stands. Opaque to everything but the backend
/// that produced it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor(pub String);

/// What changed on the server since a cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changes {
    /// New messages, and messages whose mailboxes or markers changed. The
    /// caller fetches them again.
    pub upserted: Vec<RemoteId>,
    /// Messages a full listing names that the backend does not report as
    /// changed. The caller fetches those it does not hold yet; one it holds
    /// is current, because the backend reports in `upserted` every change
    /// made since its listing began. Only when the caller relists after an
    /// expired cursor (and so may hold copies older than the listing) does
    /// it fetch them all. Lets a backend list some pages twice, to close a
    /// gap its paging may have, without fetching any message twice.
    pub listed: Vec<RemoteId>,
    /// Messages that no longer exist on the server.
    pub removed: Vec<RemoteId>,
    /// Store this once the changes above are applied.
    pub cursor: Cursor,
    /// True when the server has more changes after `cursor`; call again.
    pub has_more: bool,
}

/// A change Doormat makes to a message. Each is applied to the local store
/// first and sent to the provider afterwards, so it must be safe to send twice.
///
/// The four moves set where the message is (inbox, archive, Trash, Junk).
/// On a provider with folders (JMAP) the message's mailboxes become exactly
/// the target. On one with labels (Gmail) only the labels that say where it
/// is change; the owner's own labels, and Sent or Draft, stay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Out of the inbox, kept forever: move to the archive mailbox.
    Dismiss,
    /// Never wanted again: move to Trash, where the provider purges it.
    Trash,
    /// Back to the inbox, from the archive, Trash or Junk.
    Restore,
    /// Into Junk, and the provider is told it is junk. Undoes a
    /// [`Restore`](Action::Restore) out of Junk, or an erase of a junk
    /// message.
    Junk,
    SetSeen(bool),
    SetFlagged(bool),
}

#[derive(Debug, thiserror::Error)]
pub enum BackendError {
    /// The credentials were refused. Retrying will not help.
    #[error("authentication failed: {0}")]
    Auth(String),
    /// The server could not be reached, or the connection broke. Retry later.
    #[error("network: {0}")]
    Network(String),
    /// The cursor is too old for the server to replay; list everything again.
    #[error("the change cursor has expired")]
    CursorExpired,
    #[error("not found: {0}")]
    NotFound(RemoteId),
    /// The server asked us to slow down.
    #[error("rate limited")]
    RateLimited,
    /// The server answered with something this backend does not understand.
    #[error("protocol: {0}")]
    Protocol(String),
    /// The account is set up wrongly on our side, e.g. a server address that
    /// is not a URL. Retrying will not help. For the whole account only: a
    /// problem with one action is [`Refused`](BackendError::Refused).
    #[error("configuration: {0}")]
    Config(String),
    /// This one action cannot be carried out for this message (the account
    /// has no mailbox it needs, the server refused the change). The rest of
    /// the account is fine: the action is retried later and the others go.
    #[error("refused: {0}")]
    Refused(String),
    /// For [`Backend::send`] only: the request that hands the message over
    /// was never written (the sign-in or its token refresh failed, the
    /// name did not resolve, no connection was made, a rate limit answered
    /// before the upload). Nothing left this Mac; trying again is safe.
    #[error("nothing was sent: {0}")]
    NotSent(String),
}

pub type BackendResult<T> = Result<T, BackendError>;

/// What a push connection reports. It never carries the changes
/// themselves: the sync pulls those through [`Backend::changes`], so a
/// missed or repeated event costs at most one pass, never mail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PushEvent {
    /// A connection is open and the server is listening. Whatever changed
    /// while none was open is not reported by it, so sync once now.
    Connected,
    /// Something the sync reads (messages, mailboxes) changed on the
    /// server: sync the account.
    Changed,
}

/// The future [`PushStream::next`] returns.
pub type PushFuture<'a> = Pin<Box<dyn Future<Output = BackendResult<PushEvent>> + Send + 'a>>;

/// One account's long-lived connection to its server's change
/// notifications: JMAP EventSource, or for Gmail an IMAP connection in
/// IDLE on the inbox, used only as a wake-up signal.
///
/// It is made without network traffic and connects on the first
/// [`next`](PushStream::next). The owner of the stream decides when to
/// reconnect and how fast; the stream only says what happened. It owns
/// everything it needs (its own HTTP client included), so it can run on a
/// thread and runtime of its own, apart from the backend that made it.
pub trait PushStream: Send {
    /// Waits for the next event, opening a connection first when none is
    /// open (the first call, after an error, after [`reset`](PushStream::reset)).
    ///
    /// An error means the connection is gone or could not be made; the
    /// next call opens a new one. A dead connection is detected by the
    /// stream itself (a missed server keep-alive is reported as
    /// [`BackendError::Network`]). [`BackendError::Auth`],
    /// [`BackendError::Config`] and [`BackendError::Refused`] (the server
    /// offers no push) mean calling again will not help until the account
    /// changes.
    ///
    /// Dropping the future is safe at any point: an open connection stays
    /// usable, a half-made one is abandoned.
    fn next(&mut self) -> PushFuture<'_>;

    /// Closes the connection, if one is open; the next
    /// [`next`](PushStream::next) opens a new one. For when the network
    /// changed under it and it may be dead without knowing.
    fn reset(&mut self);
}

/// One account on one mail provider.
pub trait Backend: Send + Sync {
    /// Every mailbox, with roles resolved. Guarantees an [`Role::Archive`]
    /// mailbox exists, creating it on the server if it has to.
    fn mailboxes(&self) -> impl Future<Output = BackendResult<Vec<Mailbox>>> + Send;

    /// Changes since `since`. With `None`, lists every message in the account
    /// (as `upserted` or `listed`), in pages, newest first.
    fn changes(
        &self,
        since: Option<&Cursor>,
    ) -> impl Future<Output = BackendResult<Changes>> + Send;

    /// Full messages for the given ids. Ids that no longer exist are left out
    /// of the result rather than failing the call. Bodies come back whole, so
    /// the caller bounds memory by how many ids it passes at once.
    fn fetch(
        &self,
        ids: &[RemoteId],
    ) -> impl Future<Output = BackendResult<Vec<FetchedMessage>>> + Send;

    /// Applies one action to one message. Idempotent.
    fn apply(
        &self,
        id: &RemoteId,
        action: &Action,
    ) -> impl Future<Output = BackendResult<()>> + Send;

    /// The address the provider knows this account by, when it can say
    /// (Gmail's profile names it); `None` when it cannot. Account setup
    /// uses it where the owner signs in without typing an address, so the
    /// account is stored under the address the provider actually serves.
    fn account_address(&self) -> impl Future<Output = BackendResult<Option<String>>> + Send {
        std::future::ready(Ok(None))
    }

    /// A push connection for this account, or `None` when the backend
    /// cannot push and the sync must rely on its timer. Makes no network
    /// call; the stream connects when first polled. Each call returns a
    /// new, independent stream.
    fn push(&self) -> Option<Box<dyn PushStream>> {
        None
    }

    /// Hands a message to the provider for delivery, and files a copy in
    /// the account's Sent mailbox (JMAP: `Email/import` into Sent with
    /// `$seen`, then `EmailSubmission/set`; Gmail: `messages.send`, which
    /// files it itself). Returns the provider's id of the sent copy.
    ///
    /// Not idempotent: the caller calls it again for one message only when
    /// the earlier attempt is certain to have sent nothing:
    /// [`BackendError::NotSent`] (the request was never written),
    /// [`BackendError::RateLimited`], [`BackendError::Auth`] or
    /// [`BackendError::Config`]. [`BackendError::Refused`] is the server
    /// reading the message and saying no. Anything else (a
    /// [`BackendError::Network`] or [`BackendError::Protocol`] error after
    /// the request started going out) means the outcome is unknown: the
    /// caller then only asks [`find_sent`](Backend::find_sent), never sends
    /// again.
    fn send(&self, message: &Outgoing) -> impl Future<Output = BackendResult<RemoteId>> + Send {
        let _ = message;
        std::future::ready(Err(BackendError::Refused("this backend cannot send mail".into())))
    }

    /// The provider's id of the sent message whose `Message-ID` is
    /// `message_id` (without angle brackets), or `None` when it has none:
    /// asked after a send whose outcome is unknown, so a message is never
    /// sent twice. An error means it could not tell; the caller must not
    /// send again until it can.
    fn find_sent(&self, message_id: &str) -> impl Future<Output = BackendResult<Option<RemoteId>>> + Send {
        let _ = message_id;
        std::future::ready(Err(BackendError::Refused("this backend cannot look for sent mail".into())))
    }

    /// The bytes of an attachment of message `message`, by its
    /// [`AttachmentMeta::remote_ref`] (Gmail's needs the message's id; a
    /// JMAP blob id does not). The whole file in memory: the caller bounds
    /// what it asks for.
    fn download(&self, message: &RemoteId, remote_ref: &str) -> impl Future<Output = BackendResult<Vec<u8>>> + Send {
        let _ = (message, remote_ref);
        std::future::ready(Err(BackendError::Refused("this backend cannot download files".into())))
    }

    /// The addresses this account may send from, as the provider lists
    /// them (JMAP `Identity/get`, Gmail's verified `sendAs` addresses).
    /// Empty when the provider has no such list.
    fn identities(&self) -> impl Future<Output = BackendResult<Vec<Identity>>> + Send {
        std::future::ready(Ok(Vec::new()))
    }
}
