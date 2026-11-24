//! The plain values the facade hands out: owned data only, no lifetimes,
//! no generics, so they map one to one onto UniFFI records and enums later.

use doormat_model::{AccountKind, Role, Timestamp};
use doormat_store::{AttachmentRow, ListKind, MessageRow};

use crate::engine::{PassReport, VerifyReport};

/// One configured account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountInfo {
    pub id: i64,
    pub kind: AccountKind,
    pub address: String,
    pub server_url: Option<String>,
    /// False until the first sync has committed a page.
    pub synced: bool,
    /// A full relisting after an expired cursor is under way.
    pub relisting: bool,
    /// Local actions not yet confirmed by the server.
    pub pending_actions: u64,
    /// Of those, how many the server has refused at least once.
    pub failing_actions: u64,
    /// Messages listed by the server but not fetchable so far.
    pub unfetched: u64,
    /// For a Google account, the name of the OAuth client it signs in
    /// through (`None`: the only one stored).
    pub oauth_client: Option<String>,
}

/// Whether an account has instant mail: a push connection that wakes its
/// sync the moment mail arrives, held by a running sync loop (the app, or
/// `doormat watch`). Without it the account is polled on the loop's timer,
/// which is not an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstantMail {
    /// A running loop has the account's push connection open, since then.
    Connected { since: std::time::SystemTime },
    /// A running loop is opening the connection, or waiting to try again;
    /// why it is not open (empty while a first attempt is under way).
    Reconnecting { reason: String },
    /// No push connection for now: the account is polled. Why.
    Polling { reason: String },
    /// A Gmail account whose stored sign-in lacks the scope Gmail's IMAP
    /// needs (signed in before instant mail existed): polled until
    /// `doormat account reauth <id>`.
    NeedsSignIn,
    /// No sync loop is running on this database (the app is closed).
    NotRunning,
}

impl InstantMail {
    /// Reads what a sync loop recorded for the account (see
    /// `sync_loop::record_push`): its process, its state and why.
    pub(crate) fn from_record(record: Option<&str>) -> InstantMail {
        let Some(v) = record.and_then(|r| serde_json::from_str::<serde_json::Value>(r).ok()) else {
            return InstantMail::NotRunning;
        };
        let pid = v["pid"].as_u64().and_then(|p| u32::try_from(p).ok());
        if !pid.is_some_and(process_alive) {
            return InstantMail::NotRunning;
        }
        let reason = v["detail"].as_str().unwrap_or_default().to_owned();
        let since = std::time::UNIX_EPOCH + std::time::Duration::from_secs(v["since"].as_u64().unwrap_or(0));
        match v["state"].as_str().unwrap_or_default() {
            "connected" => InstantMail::Connected { since },
            "connecting" | "waiting" => InstantMail::Reconnecting { reason },
            _ => InstantMail::Polling { reason },
        }
    }
}

/// True when a process with this id is running (it may belong to another
/// user: then it is running too).
#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    let Ok(pid) = i32::try_from(pid) else { return false };
    // SAFETY: signal 0 sends nothing; it only checks that the process exists.
    if unsafe { kill(pid, 0) } == 0 {
        return true;
    }
    // EPERM: it exists, and is someone else's.
    std::io::Error::last_os_error().raw_os_error() == Some(1)
}

#[cfg(not(unix))]
fn process_alive(_pid: u32) -> bool {
    true
}

/// What to set up a new account with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSetup {
    pub kind: AccountKind,
    pub address: String,
    /// The JMAP base URL, e.g. `https://mail.example.com`. For Gmail the
    /// API's address, or empty for Google's own.
    pub server_url: String,
    /// For Gmail, the name of the stored OAuth client the sign-in used
    /// (see [`crate::google`]); `None` when only one is stored.
    pub google_client: Option<String>,
}

/// The lists the window shows, each across every account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MailList {
    Inbox,
    Junk,
    /// Junk not seen yet: the end of the catch-up list (spec item 6, spam
    /// seen all the time without opening it).
    UnseenJunk,
    /// Flagged mail outside Trash and Junk (spec item 4, "kept at hand").
    Kept,
}

impl MailList {
    pub(crate) fn kind(self) -> ListKind {
        match self {
            MailList::Inbox => ListKind::Inbox,
            MailList::Junk => ListKind::Junk,
            MailList::UnseenJunk => ListKind::UnseenJunk,
            MailList::Kept => ListKind::Flagged,
        }
    }
}

/// Where a message is, as the owner thinks of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Location {
    Inbox,
    /// In the archive mailbox: put away, kept forever.
    Dismissed,
    Junk,
    Trash,
    Sent,
    Drafts,
    /// Only in folders or labels with no special meaning.
    Folder,
    /// In no mailbox at all.
    Nowhere,
}

impl Location {
    pub(crate) fn from_role(role: Option<Role>) -> Self {
        match role {
            Some(Role::Inbox) => Location::Inbox,
            Some(Role::Archive) => Location::Dismissed,
            Some(Role::Junk) => Location::Junk,
            Some(Role::Trash) => Location::Trash,
            Some(Role::Sent) => Location::Sent,
            Some(Role::Drafts) => Location::Drafts,
            Some(Role::Other) => Location::Folder,
            None => Location::Nowhere,
        }
    }
}

/// The catch-up list as the window reads it, from one snapshot: the inbox
/// and the unseen junk (each up to the limit), their full counts, and the
/// address of each account, by id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatchUpList {
    pub inbox: Vec<MessageSummary>,
    pub unseen_junk: Vec<MessageSummary>,
    pub inbox_count: u64,
    pub unseen_junk_count: u64,
    pub addresses: Vec<(i64, String)>,
}

/// Where a page of a list or of results ended. Pass the last row's
/// position to get the next page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PagePosition {
    pub received_at: Timestamp,
    pub id: i64,
}

/// One row of a list or of search results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageSummary {
    /// The message's local id: short, stable while it is stored, never
    /// reused. What a person types on the command line.
    pub id: i64,
    pub account_id: i64,
    pub received_at: Timestamp,
    pub sender_name: Option<String>,
    pub sender_email: Option<String>,
    pub subject: String,
    pub preview: String,
    pub seen: bool,
    /// Flagged: shown in the Kept list.
    pub kept: bool,
    pub has_files: bool,
    pub location: Location,
    /// The one-time code in the message (a sign-in or confirmation code),
    /// found when it was synced, to offer on the row and the notification.
    pub code: Option<String>,
}

impl MessageSummary {
    /// This row's position, to continue a page after it.
    pub fn position(&self) -> PagePosition {
        PagePosition {
            received_at: self.received_at,
            id: self.id,
        }
    }

    pub(crate) fn from_row(r: MessageRow) -> Self {
        MessageSummary {
            id: r.id.0,
            account_id: r.account.0,
            received_at: r.received_at,
            sender_name: r.sender_name,
            sender_email: r.sender_email,
            subject: r.subject,
            preview: r.preview,
            seen: r.seen,
            kept: r.flagged,
            has_files: r.has_attachments,
            location: Location::from_role(r.role),
            code: r.code,
        }
    }
}

/// New mail to announce: one message's row, with the address of its
/// account (see `SyncObserver::arrived`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arrival {
    pub summary: MessageSummary,
    pub account_address: String,
}

/// A person in a header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub name: Option<String>,
    pub email: String,
}

/// A link of [`MessageView::text`]: the UTF-8 bytes `start..end` are its
/// label, always on character boundaries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkView {
    pub start: u32,
    pub end: u32,
    pub url: String,
}

/// An attachment's description; the bytes are fetched on demand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileView {
    pub id: i64,
    pub name: Option<String>,
    pub mime_type: String,
    pub size: u64,
    /// An image referenced from the HTML rather than attached.
    pub inline: bool,
}

/// One message as shown when it is opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageView {
    pub summary: MessageSummary,
    /// The address of the account it belongs to.
    pub account_address: String,
    pub from: Vec<Person>,
    pub to: Vec<Person>,
    pub cc: Vec<Person>,
    pub reply_to: Vec<Person>,
    /// The address this copy was delivered to; a reply goes out from it.
    pub delivered_to: Option<String>,
    /// The `Date` header.
    pub sent_at: Option<Timestamp>,
    /// The readable text.
    pub text: String,
    pub links: Vec<LinkView>,
    pub files: Vec<FileView>,
    pub list_unsubscribe: Option<String>,
    pub list_unsubscribe_post: Option<String>,
    pub authentication_results: Option<String>,
    pub spam_report: Option<String>,
    /// The original HTML is stored and can be had from
    /// `Local::original_html`.
    pub has_original_html: bool,
    /// The readable text cannot stand in for the message (image-only mail),
    /// as the converter judged when it made the text: offer the original.
    pub needs_original: bool,
}

/// One result in Files mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileHit {
    pub file: FileView,
    pub message: MessageSummary,
}

impl FileHit {
    /// This result's position, to continue a page after it.
    pub fn position(&self) -> PagePosition {
        PagePosition {
            received_at: self.message.received_at,
            id: self.file.id,
        }
    }

    pub(crate) fn from_row(r: AttachmentRow) -> Self {
        FileHit {
            file: FileView {
                id: r.id.0,
                name: r.name,
                mime_type: r.mime_type,
                size: r.size,
                inline: false,
            },
            message: MessageSummary::from_row(r.message),
        }
    }
}

/// Something the owner does to a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UserAction {
    /// Out of the inbox, kept forever (archive).
    Dismiss,
    /// Never wanted again (Trash, purged by the provider).
    Trash,
    /// Back to the inbox.
    Restore,
    /// Back to Junk (reported as junk to the provider).
    Junk,
    /// Flag it: into the Kept list.
    Keep,
    Unkeep,
    MarkSeen,
    MarkUnseen,
}

impl UserAction {
    pub(crate) fn action(self) -> doormat_model::Action {
        use doormat_model::Action;
        match self {
            UserAction::Dismiss => Action::Dismiss,
            UserAction::Trash => Action::Trash,
            UserAction::Restore => Action::Restore,
            UserAction::Junk => Action::Junk,
            UserAction::Keep => Action::SetFlagged(true),
            UserAction::Unkeep => Action::SetFlagged(false),
            UserAction::MarkSeen => Action::SetSeen(true),
            UserAction::MarkUnseen => Action::SetSeen(false),
        }
    }
}

/// What kind of failure stopped a sync, coarse enough to say in a few
/// words to the owner (see `SyncState::error`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    /// The server could not be reached.
    Offline,
    /// The server refused the password.
    PasswordRefused,
    /// A Google account's sign-in was revoked or expired: sign in again.
    SignInAgain,
    /// No password is saved for the account.
    NoPassword,
    /// The Keychain could not be read.
    Keychain,
    /// The server asked us to slow down.
    ServerBusy,
    /// The server answered with something wrong or unexpected.
    Server,
    /// The account is set up wrongly on our side (its URL, its kind).
    Settings,
    /// The local store could not be read or written.
    Storage,
    /// Anything else.
    Other,
}

/// Why an account's sync stopped, for display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutcomeError {
    /// The full reason, for the log and the CLI.
    pub message: String,
    pub kind: ErrorKind,
    /// Retrying will not help until the owner acts (password refused,
    /// account set up wrongly).
    pub needs_attention: bool,
}

/// How one account's sync pass (or flush) ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncOutcome {
    pub account_id: i64,
    pub address: String,
    pub result: Result<PassReport, OutcomeError>,
}

/// How one account's verify pass ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyOutcome {
    pub account_id: i64,
    pub address: String,
    pub result: Result<VerifyReport, OutcomeError>,
}
