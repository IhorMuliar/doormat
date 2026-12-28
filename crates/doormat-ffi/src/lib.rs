//! Doormat's core as the Mac window sees it, exported through UniFFI.
//!
//! One object, [`MailCore`], with two sides that never wait for each other:
//!
//! - **The window's calls** ([`MailCore::catch_up`], [`MailCore::counts`],
//!   [`MailCore::letter`], [`MailCore::apply`]) run on the caller's thread
//!   against the core's [`Local`] half: one SQLite connection of their own,
//!   no network, no sync lock. They return in well under a millisecond
//!   even while a sync pass waits on a slow request. Call them off the main
//!   thread all the same (the window uses a worker): an `apply` waits while
//!   a sync page commits (tens of milliseconds at worst), and a damaged or
//!   locked file can make any of them slow.
//! - **Sync** runs on one background thread ([`MailCore::start`]): the
//!   core's [`SyncLoop`] with its own connection, the tokio runtime and the
//!   backends. It reports through a [`MailObserver`] the window implements.
//!   The loop lives in Rust, not Swift, so the iPhone app and the relay can
//!   reuse it as it is.
//!
//! The Swift names follow the window's `MailCore` protocol (see
//! `apps/mac/build-core.sh` for how the package consumes them).

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use doormat_core::{
    Arrival, CoreError, KeychainSecrets, Local, Location, LoopOptions, MessageSummary, PagePosition, SecretStore,
    SyncLoop, SyncObserver, SyncOptions, Syncer, UserAction,
};

uniffi::setup_scaffolding!();

/// A count, limit or byte offset: Swift's `Int` (configured in
/// `uniffi.toml`), carried as an `i64`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct NativeInt(pub i64);

uniffi::custom_newtype!(NativeInt, i64);

impl NativeInt {
    fn of(n: impl TryInto<i64>) -> Self {
        NativeInt(n.try_into().unwrap_or(i64::MAX))
    }
}

/// Why a call failed.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum MailError {
    /// No message has this id (any more): it was removed by a sync since
    /// the list was read. Reload the list.
    #[error("no message with id {id}")]
    UnknownMessage { id: i64 },
    /// Another writer held the database's write lock for over 20 s, so
    /// nothing was applied. Sync transactions are kept to tens of
    /// milliseconds, so this means a hung writer (or a tool holding a
    /// transaction open). Try again; show it if it persists.
    #[error("the database is busy")]
    Busy,
    /// The store could not be read or written (a damaged file, a full
    /// disk, a store made by a newer build).
    #[error("{message}")]
    Store { message: String },
    /// Anything else, such as a path that cannot be created.
    #[error("{message}")]
    Other { message: String },
    /// What was asked cannot be done as given (a draft with no sender, an
    /// unsubscribe for mail that offers none, a file too large), said in a
    /// sentence for the toast.
    #[error("{message}")]
    Invalid { message: String },
}

impl From<CoreError> for MailError {
    fn from(e: CoreError) -> Self {
        match e {
            CoreError::UnknownMessage(id) => MailError::UnknownMessage { id },
            CoreError::Store(doormat_core::StoreError::Busy) => MailError::Busy,
            CoreError::Store(e) => MailError::Store { message: e.to_string() },
            CoreError::Invalid(message) => MailError::Invalid { message },
            other => MailError::Other {
                message: other.to_string(),
            },
        }
    }
}

/// Where a message is, as the window labels it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum Place {
    Inbox,
    Junk,
    /// Put away: in the archive, kept forever.
    Archive,
    /// Erased: in Trash, purged by the provider after about 30 days.
    Trash,
    Sent,
    /// Drafts, a folder or label of no special meaning, or no mailbox.
    Other,
}

impl From<Location> for Place {
    fn from(l: Location) -> Self {
        match l {
            Location::Inbox => Place::Inbox,
            Location::Junk => Place::Junk,
            Location::Dismissed => Place::Archive,
            Location::Trash => Place::Trash,
            Location::Sent => Place::Sent,
            Location::Drafts | Location::Folder | Location::Nowhere => Place::Other,
        }
    }
}

/// One row of a list.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct MailRow {
    /// The row's newest message: its local id, stable while it is stored.
    pub id: i64,
    /// Every message the row stands for (one, until threads are decided).
    pub ids: Vec<i64>,
    /// The address of the account the message is in.
    pub account: String,
    /// The account's id: small, never reused. The window gives each
    /// account's address a colour by it.
    pub account_id: i64,
    /// The sender's display name, or the address when there is none.
    pub sender_name: String,
    /// The sender's address; empty for a message without a sender.
    pub sender_email: String,
    pub subject: String,
    /// One line: the sender's preview text or the start of the message.
    pub preview: String,
    /// When the provider received it; lists are newest first by it.
    pub received_at: SystemTime,
    pub seen: bool,
    pub flagged: bool,
    /// Has a file that is not an inline image.
    pub has_attachment: bool,
    pub place: Place,
    /// The one-time code in the message (sign-in, confirmation), as it
    /// should be pasted, when the converter found exactly one worth
    /// offering. Found at sync, so reading it costs nothing.
    pub code: Option<String>,
    /// The day it is good until ("Pin until 16 Dec"): that date at 00:00
    /// UTC, so format it in UTC. `nil` once the day is over.
    #[uniffi(default)]
    pub until: Option<SystemTime>,
    /// Junk only: the row's reason line, "Gmail: SPF pass".
    #[uniffi(default)]
    pub junk_why: Option<String>,
    /// A trustworthy one-click unsubscribe exists ("can unsubscribe").
    #[uniffi(default)]
    pub can_unsubscribe: bool,
    /// The name of its first file, when it has one.
    #[uniffi(default)]
    pub file_name: Option<String>,
    /// Its one useful link ("Track parcel"): only on the catch-up list's
    /// inbox rows. Never on junk.
    #[uniffi(default)]
    pub link: Option<LinkChip>,
    /// The same only for copies of one mail in two of the owner's accounts
    /// (one forwards to the other): the window shows them as one row. Never
    /// on junk.
    #[uniffi(default)]
    pub copy_key: Option<String>,
}

/// A link in [`Letter::text`]: the UTF-8 bytes `start..end` of the text are
/// its label, always on character boundaries; `url` is its full target.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct MailLink {
    pub start: NativeInt,
    pub end: NativeInt,
    pub url: String,
}

/// A file attached to a message (inline images are not files). The bytes
/// are fetched on demand, later.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct MailFile {
    /// The attachment's id, for `fetchFile` and `cachedFile`. A sync that
    /// rewrites the message's files gives them new ids.
    #[uniffi(default)]
    pub id: i64,
    /// The file name, empty when the sender gave none.
    pub name: String,
    pub mime_type: String,
    /// Bytes.
    pub size: i64,
}

/// One message opened.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct Letter {
    pub row: MailRow,
    /// The `To` addresses.
    pub to: Vec<String>,
    /// The `Cc` addresses.
    #[uniffi(default)]
    pub cc: Vec<String>,
    /// The `Reply-To` addresses; a reply goes to them, else to the sender.
    #[uniffi(default)]
    pub reply_to: Vec<String>,
    /// The address this copy was delivered to; a reply goes out from it.
    pub delivered_to: Option<String>,
    /// The readable text.
    pub text: String,
    pub links: Vec<MailLink>,
    pub files: Vec<MailFile>,
    /// Image-only mail: the text cannot stand in for it, offer the
    /// original. Judged when the message was converted, at sync.
    pub needs_original: bool,
    /// Every reason it was judged junk, in order ("Gmail does not say
    /// why", "SPF pass", ...); empty when none is known.
    #[uniffi(default)]
    pub reasons: Vec<String>,
    /// Who judged it: "Gmail", "Stalwart", "Microsoft".
    #[uniffi(default)]
    pub reason_source: Option<String>,
}

/// Something the owner does to messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum MailAction {
    /// Out of the inbox, kept forever (the archive).
    PutAway,
    /// Never wanted again: to Trash, which the provider purges.
    Erase,
    /// Back to the inbox. Out of Junk this also tells the server the
    /// message is not junk (its `$junk` marker is removed).
    Restore,
    /// Back to Junk, reported to the server as junk: undoes a rescue to
    /// the inbox, or an erase of a junk message.
    Junk,
    SetSeen(bool),
    SetFlagged(bool),
    /// Onto the board: flagged and off the mat, in one transaction.
    Pin,
    /// Off the board: unflagged and put away, in one transaction.
    TakeDown,
}

impl From<MailAction> for UserAction {
    fn from(a: MailAction) -> Self {
        match a {
            MailAction::PutAway => UserAction::Dismiss,
            MailAction::Erase => UserAction::Trash,
            MailAction::Restore => UserAction::Restore,
            MailAction::Junk => UserAction::Junk,
            MailAction::SetSeen(true) => UserAction::MarkSeen,
            MailAction::SetSeen(false) => UserAction::MarkUnseen,
            MailAction::SetFlagged(true) => UserAction::Keep,
            MailAction::SetFlagged(false) => UserAction::Unkeep,
            MailAction::Pin => UserAction::Pin,
            MailAction::TakeDown => UserAction::TakeDown,
        }
    }
}

/// The board, read in one snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct Board {
    /// "Until a date · comes down by itself": soonest first.
    pub dated: Vec<MailRow>,
    /// "Until you take it down": newest first.
    pub undated: Vec<MailRow>,
    pub counts: Counts,
    /// All junk, seen or not ("Junk again · N").
    pub junk: NativeInt,
}

/// A highlighted range: the UTF-8 bytes `start..end` of its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Record)]
pub struct TextMark {
    pub start: NativeInt,
    pub end: NativeInt,
}

/// Where a page of results ended: the last row's time and id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Record)]
pub struct PageAfter {
    pub received_at: SystemTime,
    /// The message's id (for files: the file's id).
    pub id: i64,
}

/// One search result.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct SearchHit {
    pub row: MailRow,
    /// The first line of the text with a match, else the first line.
    pub hit: String,
    pub hit_marks: Vec<TextMark>,
    pub subject_marks: Vec<TextMark>,
    /// In `row.sender_name`.
    pub sender_marks: Vec<TextMark>,
    /// The message's one useful link (a "Track parcel" chip), when it has
    /// exactly one worth offering.
    #[uniffi(default)]
    pub link: Option<LinkChip>,
}

/// A link worth a chip: its label, and the URL it opens.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct LinkChip {
    pub label: String,
    pub url: String,
}

/// A sender among all the matches ("Only from" chips).
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct SenderCount {
    /// The display name, or the address when there is none.
    pub name: String,
    /// What `search(sender:)` takes.
    pub email: String,
    pub count: NativeInt,
}

/// A page of results, with the top senders on the first page.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct SearchPage {
    pub hits: Vec<SearchHit>,
    pub senders: Vec<SenderCount>,
}

/// One Files result: the file and the message it came with.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct FileRow {
    pub file: MailFile,
    pub row: MailRow,
    /// In `file.name`.
    pub name_marks: Vec<TextMark>,
}

/// A page of Files results, with the top senders of all the matching
/// files on the first page (the "Only from" chips, as for messages).
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct FilePage {
    pub files: Vec<FileRow>,
    pub senders: Vec<SenderCount>,
}

/// A reply or a new email being written.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct Draft {
    /// The message replied to; `nil` for a new email.
    pub reply_to: Option<i64>,
    /// `nil` until chosen ("Choose who this is from").
    pub from: Option<String>,
    /// `from` is the address the replied message was sent to.
    pub from_is_arrival: bool,
    /// The address of the account that sends it: for a reply, the account
    /// that received the message, unless it cannot send as `from`. `nil`:
    /// whichever account sends `from`.
    pub account: Option<String>,
    pub to: Vec<String>,
    pub subject: String,
    pub text: String,
    /// Files to attach, by path.
    pub files: Vec<String>,
}

/// The draft on the window's screen, kept by the core so it survives a
/// quit or a crash.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct SavedDraft {
    /// As typed; for a reply, `account` is the account that received it.
    pub draft: Draft,
    /// The unfinished send it came back from, if any (`UnfinishedDraft.id`).
    pub entry: Option<i64>,
}

/// A send that did not go out, whose draft the window has not taken back.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct UnfinishedDraft {
    /// Its outbox id, for `discardOutgoing`.
    pub id: i64,
    /// The draft as it was queued; its files are copies kept in the outbox.
    pub draft: Draft,
    /// Why it did not go, a sentence; `nil` when it was taken back.
    pub reason: Option<String>,
}

/// Where a From address comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum SenderKind {
    /// An account's own address.
    Account,
    /// An identity the provider lists.
    Identity,
    /// An address on the owner's domain that mail arrived at.
    Arrival,
}

/// An address the owner can send from.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct SenderAddress {
    pub address: String,
    /// The address of the account that sends it, and its id (its colour).
    pub account: String,
    pub account_id: i64,
    pub kind: SenderKind,
}

/// The From picker's choices: addresses, and the domains on which any
/// name can be typed.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct SenderChoices {
    pub addresses: Vec<SenderAddress>,
    pub domains: Vec<String>,
}

/// How a queued send or unsubscribe ended.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum OutgoingState {
    Sent,
    Failed { message: String },
    Cancelled,
}

impl From<&doormat_core::OutgoingState> for OutgoingState {
    fn from(s: &doormat_core::OutgoingState) -> Self {
        match s {
            doormat_core::OutgoingState::Sent => OutgoingState::Sent,
            doormat_core::OutgoingState::Failed(message) => OutgoingState::Failed { message: message.clone() },
            doormat_core::OutgoingState::Cancelled => OutgoingState::Cancelled,
        }
    }
}

/// What the window shows as numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Record)]
pub struct Counts {
    /// Messages in the inbox, seen or not.
    pub inbox: NativeInt,
    /// Junk not seen yet.
    pub junk_unseen: NativeInt,
}

/// The window's reload in one read: the catch-up rows and the counts from
/// the same snapshot, so a count can never disagree with the rows.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct CatchUp {
    /// The inbox newest first, then the unseen junk newest first.
    pub rows: Vec<MailRow>,
    pub counts: Counts,
}

/// How the sync is doing.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct SyncState {
    /// A sync of this database is running (here, or in another process
    /// such as the `doormat` CLI, which the loop is waiting for).
    pub busy: bool,
    /// When a full pass last finished with every account in order and no
    /// local action left unsent.
    pub last_success: Option<SystemTime>,
    /// What is wrong, in a few words for a caption: "Offline", "Password
    /// refused for <address>", "Sign in again for <address>" (a Google
    /// account whose sign-in was revoked or expired), "No password saved
    /// for <address>", "Keychain
    /// not available", "Server busy, retrying later", "Server problem",
    /// "Check the account settings for <address>", "Local storage problem",
    /// "Sync problem", "No account yet" (the store has no account: show how
    /// to add one), and "1 action not sent yet" / "<n> actions not sent
    /// yet" while local actions wait for the server. Several are joined
    /// with " · ". The full reasons go to standard error. `None` when all
    /// is well.
    pub error: Option<String>,
}

impl From<&doormat_core::SyncState> for SyncState {
    fn from(s: &doormat_core::SyncState) -> Self {
        SyncState {
            busy: s.busy,
            last_success: s.last_success,
            error: s.error.clone(),
        }
    }
}

/// What the window implements to hear from the sync thread. All are
/// called on that thread: hop to the main thread and return at once.
#[uniffi::export(foreign)]
pub trait MailObserver: Send + Sync {
    /// A pass or flush changed what a list would show: reload it. Never
    /// called after one that changed nothing.
    fn changed(&self);
    /// The sync went busy, idle, or its error changed.
    fn state(&self, state: SyncState);
    /// New mail worth a notification, newest first, all of it in one call
    /// after a pass's `changed`, so many at once (the morning after a night
    /// asleep, a first sync) can be one summary instead of a banner each.
    /// A row is mail in the inbox, unseen, with nothing done to it in this
    /// app, received in the last 12 hours, and not yet acknowledged. The
    /// same rows come again after later passes until
    /// `MailCore.acknowledgeArrivals(ids:)` takes them (de-duplicate by
    /// id), and stop coming once they no longer qualify (read, moved,
    /// acted on, too old). Each message can arrive once per store, ever:
    /// the first time it is stored. Never called with nothing.
    fn arrived(&self, rows: Vec<MailRow>);
    /// A file asked for with `fetchFile(id:)` is downloaded (`path`), or
    /// could not be (`error`, a sentence). Once per request.
    fn file_ready(&self, attachment_id: i64, path: Option<String>, error: Option<String>);
    /// A queued send or unsubscribe (the id `send` or `unsubscribe`
    /// returned) was sent or failed for good. A cancelled one is not
    /// reported: `cancelOutgoing` already said so when it returned true.
    fn outgoing(&self, id: i64, state: OutgoingState);
}

/// Hands the core loop's news to the foreign observer.
struct Relay(Arc<dyn MailObserver>);

impl SyncObserver for Relay {
    fn changed(&self) {
        self.0.changed();
    }

    fn state(&self, state: &doormat_core::SyncState) {
        self.0.state(state.into());
    }

    fn arrived(&self, mail: &[Arrival]) {
        let rows = mail
            .iter()
            .map(|a| row(a.summary.clone(), a.account_address.clone()))
            .collect();
        self.0.arrived(rows);
    }

    fn file_ready(&self, attachment: i64, result: Result<std::path::PathBuf, String>) {
        match result {
            Ok(path) => self.0.file_ready(attachment, Some(path.display().to_string()), None),
            Err(e) => self.0.file_ready(attachment, None, Some(e)),
        }
    }

    fn outgoing(&self, id: i64, state: &doormat_core::OutgoingState) {
        self.0.outgoing(id, state.into());
    }
}

/// Doormat's core for one database: the window's calls, and the sync loop.
#[derive(uniffi::Object)]
pub struct MailCore {
    local: Local,
    secrets: Arc<dyn SecretStore>,
    /// The running loop. Held only for an instant, never while waiting for
    /// the loop's thread: an observer callback may call back in.
    running: Mutex<Option<Arc<SyncLoop>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn time(secs: i64) -> SystemTime {
    if secs >= 0 {
        UNIX_EPOCH + Duration::from_secs(secs as u64)
    } else {
        UNIX_EPOCH - Duration::from_secs(secs.unsigned_abs())
    }
}

fn row(m: MessageSummary, account: String) -> MailRow {
    let sender_email = m.sender_email.unwrap_or_default();
    let sender_name = m
        .sender_name
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| sender_email.clone());
    MailRow {
        id: m.id,
        ids: vec![m.id],
        account,
        account_id: m.account_id,
        sender_name,
        sender_email,
        subject: m.subject,
        preview: m.preview,
        received_at: time(m.received_at),
        seen: m.seen,
        flagged: m.kept,
        has_attachment: m.has_files,
        place: m.location.into(),
        code: m.code,
        until: m.until.map(time),
        junk_why: m.junk_why,
        can_unsubscribe: m.can_unsubscribe,
        file_name: m.file_name,
        copy_key: m.copy_key.map(|k| format!("{k:016x}")),
        link: m.link.map(|l| LinkChip { label: l.label, url: l.url }),
    }
}

fn marks(v: Vec<doormat_core::Mark>) -> Vec<TextMark> {
    v.into_iter()
        .map(|m| TextMark {
            start: NativeInt::of(m.start),
            end: NativeInt::of(m.end),
        })
        .collect()
}

fn page(after: Option<PageAfter>) -> Option<PagePosition> {
    after.map(|p| PagePosition {
        received_at: match p.received_at.duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_secs() as i64,
            Err(e) => -(e.duration().as_secs() as i64),
        },
        id: p.id,
    })
}

fn limit(n: NativeInt) -> u32 {
    u32::try_from(n.0.max(0)).unwrap_or(u32::MAX)
}

/// A delay in seconds as a duration: 0 to a day; 10 if not a number.
fn delay(seconds: f64) -> Duration {
    if seconds.is_nan() {
        Duration::from_secs(10)
    } else {
        Duration::from_secs_f64(seconds.clamp(0.0, 86_400.0))
    }
}

fn address_of(addresses: &[(i64, String)], id: i64) -> String {
    addresses
        .iter()
        .find(|(a, _)| *a == id)
        .map(|(_, address)| address.clone())
        .unwrap_or_default()
}

/// The id of the account whose address is `address`, ignoring case.
fn account_id_of(addresses: &[(i64, String)], address: &str) -> Option<i64> {
    addresses.iter().find(|(_, a)| a.eq_ignore_ascii_case(address.trim())).map(|(id, _)| *id)
}

fn draft_in(draft: Draft, addresses: &[(i64, String)]) -> doormat_core::Draft {
    doormat_core::Draft {
        reply_to: draft.reply_to,
        from: draft.from,
        from_is_arrival: draft.from_is_arrival,
        account: draft.account.and_then(|a| account_id_of(addresses, &a)),
        to: draft.to,
        subject: draft.subject,
        text: draft.text,
        files: draft.files.into_iter().map(std::path::PathBuf::from).collect(),
    }
}

fn draft_out(d: doormat_core::Draft, addresses: &[(i64, String)]) -> Draft {
    Draft {
        reply_to: d.reply_to,
        from: d.from,
        from_is_arrival: d.from_is_arrival,
        account: d.account.map(|id| address_of(addresses, id)),
        to: d.to,
        subject: d.subject,
        text: d.text,
        files: d.files.into_iter().map(|p| p.display().to_string()).collect(),
    }
}

fn sender_counts(v: Vec<doormat_core::SenderCount>) -> Vec<SenderCount> {
    v.into_iter()
        .map(|c| SenderCount {
            name: c.name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| c.email.clone()),
            email: c.email,
            count: NativeInt::of(c.messages),
        })
        .collect()
}

fn file_rows(addresses: &[(i64, String)], hits: Vec<doormat_core::FileHit>) -> Vec<FileRow> {
    hits.into_iter()
        .map(|h| {
            let account = address_of(addresses, h.message.account_id);
            FileRow {
                file: file(h.file),
                row: row(h.message, account),
                name_marks: marks(h.name_marks),
            }
        })
        .collect()
}

fn file(f: doormat_core::FileView) -> MailFile {
    MailFile {
        id: f.id,
        name: f.name.unwrap_or_default(),
        mime_type: f.mime_type,
        size: NativeInt::of(f.size).0,
    }
}

impl MailCore {
    fn with_secrets(path: String, secrets: KeychainSecrets) -> Result<Arc<Self>, MailError> {
        Ok(Arc::new(MailCore {
            local: Local::open(path)?,
            secrets: Arc::new(secrets),
            running: Mutex::new(None),
        }))
    }
}

/// What the sync has been doing since the process started, for the app's
/// health line.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct HealthCounters {
    pub passes: u64,
    pub failed_passes: u64,
    pub push_connects: u64,
    pub push_losses: u64,
    pub network_changes: u64,
    /// Failures written to standard error.
    pub errors: u64,
}

/// The counters now. Needs no open store.
#[uniffi::export]
pub fn health_counters() -> HealthCounters {
    let c = doormat_core::health::counters();
    HealthCounters {
        passes: c.passes,
        failed_passes: c.failed_passes,
        push_connects: c.push_connects,
        push_losses: c.push_losses,
        network_changes: c.network_changes,
        errors: c.errors,
    }
}

#[uniffi::export]
impl MailCore {
    /// Opens the store at `path`, creating it and its folder if needed and
    /// bringing its schema up to date. Fast: no network, no sync thread
    /// (see [`start`](MailCore::start)). Passwords come from the login
    /// keychain (service `doormat`, account = the address).
    #[uniffi::constructor]
    pub fn open(path: String) -> Result<Arc<Self>, MailError> {
        Self::with_secrets(path, KeychainSecrets::new())
    }

    /// Like [`open`](MailCore::open), with passwords from the keychain file
    /// at `keychain` instead of the login keychain, so development runs
    /// never touch the owner's (the CLI's `DOORMAT_KEYCHAIN`).
    #[uniffi::constructor]
    pub fn open_with_keychain(path: String, keychain: String) -> Result<Arc<Self>, MailError> {
        Self::with_secrets(path, KeychainSecrets::with("doormat", Some(keychain.into())))
    }

    /// The catch-up list: the inbox newest first, then the junk not seen
    /// yet, newest first, both read from one snapshot. `limit` caps each of
    /// the two parts, so junk always shows however full the inbox is.
    pub fn catch_up(&self, limit: NativeInt) -> Result<Vec<MailRow>, MailError> {
        Ok(self.catch_up_snapshot(limit)?.rows)
    }

    /// [`catch_up`](MailCore::catch_up) and [`counts`](MailCore::counts)
    /// read in one transaction: what the window should call to reload, so
    /// a commit between two calls cannot show a row beside a count of zero.
    pub fn catch_up_snapshot(&self, limit: NativeInt) -> Result<CatchUp, MailError> {
        let limit = u32::try_from(limit.0.max(0)).unwrap_or(u32::MAX);
        let list = self.local.catch_up(limit)?;
        let address = |id: i64| {
            list.addresses
                .iter()
                .find(|(a, _)| *a == id)
                .map(|(_, address)| address.clone())
                .unwrap_or_default()
        };
        let rows = list
            .inbox
            .iter()
            .chain(&list.unseen_junk)
            .map(|m| row(m.clone(), address(m.account_id)))
            .collect();
        Ok(CatchUp {
            rows,
            counts: Counts {
                inbox: NativeInt::of(list.inbox_count),
                junk_unseen: NativeInt::of(list.unseen_junk_count),
            },
        })
    }

    /// How many messages are in the inbox, and how much junk is unseen,
    /// from one snapshot.
    pub fn counts(&self) -> Result<Counts, MailError> {
        let (inbox, junk) = self.local.counts()?;
        Ok(Counts {
            inbox: NativeInt::of(inbox),
            junk_unseen: NativeInt::of(junk),
        })
    }

    /// One message opened: its readable text, links and files. Reads no
    /// original HTML and parses nothing.
    pub fn letter(&self, id: i64) -> Result<Letter, MailError> {
        let m = self.local.message(id)?.ok_or(MailError::UnknownMessage { id })?;
        Ok(Letter {
            row: row(m.summary, m.account_address),
            to: m.to.into_iter().map(|p| p.email).collect(),
            cc: m.cc.into_iter().map(|p| p.email).collect(),
            reply_to: m.reply_to.into_iter().map(|p| p.email).collect(),
            delivered_to: m.delivered_to,
            text: m.text,
            links: m
                .links
                .into_iter()
                .map(|l| MailLink {
                    start: NativeInt::of(l.start),
                    end: NativeInt::of(l.end),
                    url: l.url,
                })
                .collect(),
            files: m.files.into_iter().filter(|f| !f.inline).map(file).collect(),
            needs_original: m.needs_original,
            reasons: m.reasons,
            reason_source: m.reason_source,
        })
    }

    /// Every junk message, seen or not, newest first, up to `limit`: the
    /// end of the list after "Junk again".
    pub fn junk(&self, limit: NativeInt) -> Result<Vec<MailRow>, MailError> {
        let addresses = self.local.account_addresses()?;
        let rows = self.local.list(doormat_core::MailList::Junk, self::limit(limit), None)?;
        Ok(rows
            .into_iter()
            .map(|m| {
                let account = address_of(&addresses, m.account_id);
                row(m, account)
            })
            .collect())
    }

    /// The board: pins with a date still to come (soonest first), then the
    /// others (newest first), each up to `limit`, with the counts its
    /// caption and buttons need, from one snapshot.
    pub fn board(&self, limit: NativeInt) -> Result<Board, MailError> {
        let b = self.local.board(self::limit(limit))?;
        let to_row = |m: &MessageSummary| row(m.clone(), address_of(&b.addresses, m.account_id));
        Ok(Board {
            dated: b.dated.iter().map(to_row).collect(),
            undated: b.undated.iter().map(to_row).collect(),
            counts: Counts {
                inbox: NativeInt::of(b.inbox_count),
                junk_unseen: NativeInt::of(b.unseen_junk_count),
            },
            junk: NativeInt::of(b.junk_count),
        })
    }

    /// Messages matching every typed word by the start of a word, across
    /// every account, erased mail left out, newest first; only from
    /// `sender` when given. A page continues after `after`; the first page
    /// also carries the top 4 senders of all the matches.
    pub fn search(
        &self,
        query: String,
        sender: Option<String>,
        after: Option<PageAfter>,
        limit: NativeInt,
    ) -> Result<SearchPage, MailError> {
        let options = doormat_core::SearchOptions { include_trash: false, sender };
        let p = self.local.search_page(&query, &options, self::limit(limit), page(after))?;
        Ok(SearchPage {
            hits: p
                .hits
                .into_iter()
                .map(|h| SearchHit {
                    row: row(h.summary, h.account_address),
                    hit: h.hit_line,
                    hit_marks: marks(h.hit_marks),
                    subject_marks: marks(h.subject_marks),
                    sender_marks: marks(h.sender_marks),
                    link: h.link.map(|l| LinkChip { label: l.label, url: l.url }),
                })
                .collect(),
            senders: sender_counts(p.senders),
        })
    }

    /// Files mode: files whose name, sender or subject match every typed
    /// word by prefix (all files for an empty query), erased mail left
    /// out, newest first; only from `sender` when given.
    #[uniffi::method(default(sender = None))]
    pub fn search_files(
        &self,
        query: String,
        after: Option<PageAfter>,
        limit: NativeInt,
        sender: Option<String>,
    ) -> Result<Vec<FileRow>, MailError> {
        let addresses = self.local.account_addresses()?;
        let options = doormat_core::SearchOptions { include_trash: false, sender };
        let hits = self.local.search_files_page(&query, &options, self::limit(limit), page(after))?;
        Ok(file_rows(&addresses, hits))
    }

    /// [`search_files`](MailCore::search_files) with the top 4 senders of
    /// every matching file on the first page (`after` nil), counted as for
    /// messages: the "Only from" chips of Files mode.
    pub fn search_files_page(
        &self,
        query: String,
        sender: Option<String>,
        after: Option<PageAfter>,
        limit: NativeInt,
    ) -> Result<FilePage, MailError> {
        let addresses = self.local.account_addresses()?;
        let options = doormat_core::SearchOptions { include_trash: false, sender };
        let p = self.local.file_page(&query, &options, self::limit(limit), page(after))?;
        Ok(FilePage {
            files: file_rows(&addresses, p.files),
            senders: sender_counts(p.senders),
        })
    }

    /// Puts downloaded files under `path`, the app's caches folder (in
    /// `<path>/files/<store id>/`), and returns that folder. Call it after
    /// opening, before `start`; until then files go under
    /// `~/Library/Caches/Doormat`. A folder inside the database's own is
    /// refused: the cache is thrown away freely, the database never.
    pub fn set_cache_directory(&self, path: String) -> Result<String, MailError> {
        Ok(self.local.set_caches_dir(path)?.display().to_string())
    }

    /// Asks the sync thread to download attachment `id` into the cache;
    /// `MailObserver.fileReady` says when it is there (or why not).
    /// Returns at once; nothing happens while the sync is not started.
    pub fn fetch_file(&self, id: i64) {
        if let Some(running) = self.running() {
            running.fetch_file(id);
        }
    }

    /// The path of attachment `id`'s downloaded copy, if it is cached.
    pub fn cached_file(&self, id: i64) -> Result<Option<String>, MailError> {
        Ok(self.local.cached_file(id)?.map(|p| p.display().to_string()))
    }

    /// A reply to message `id`, ready to edit: From the address it was
    /// sent to when known, To its Reply-To or sender, "Re: " subject.
    pub fn reply_draft(&self, id: i64) -> Result<Draft, MailError> {
        let d = self.local.reply_draft(id)?;
        let addresses = self.local.account_addresses()?;
        Ok(draft_out(d, &addresses))
    }

    /// The sends that did not go out (failed, may not have been sent, taken
    /// back) whose drafts the window has not taken back, oldest first, each
    /// with why (`nil` when taken back). Reads the store and the outbox's
    /// folder: call it on the worker.
    pub fn unfinished_drafts(&self) -> Result<Vec<UnfinishedDraft>, MailError> {
        let addresses = self.local.account_addresses()?;
        Ok(self
            .local
            .unfinished_drafts()?
            .into_iter()
            .map(|u| UnfinishedDraft { id: u.id, draft: draft_out(u.draft, &addresses), reason: u.reason })
            .collect())
    }

    /// The draft of unfinished send `id` is back on screen and was sent
    /// again or closed for good: its kept message and files are removed.
    /// False when `id` is not such a send. Removes files: call it on the
    /// worker.
    pub fn discard_outgoing(&self, id: i64) -> Result<bool, MailError> {
        Ok(self.local.discard_outgoing(id)?)
    }

    /// The address of the account that sends `from`: `preferred` (a
    /// reply's account) when it can, else the one that does; `nil` when
    /// none does.
    pub fn sending_account(&self, from: String, preferred: Option<String>) -> Result<Option<String>, MailError> {
        let addresses = self.local.account_addresses()?;
        let preferred = preferred.and_then(|p| account_id_of(&addresses, &p));
        Ok(self.local.sending_account(preferred, &from)?.map(|id| address_of(&addresses, id)))
    }

    /// The addresses (and domains) the owner can send from.
    pub fn senders(&self) -> Result<SenderChoices, MailError> {
        let c = self.local.senders()?;
        Ok(SenderChoices {
            addresses: c
                .addresses
                .into_iter()
                .map(|a| SenderAddress {
                    address: a.address,
                    account: a.account_address,
                    account_id: a.account_id,
                    kind: match a.kind {
                        doormat_core::SenderKind::Account => SenderKind::Account,
                        doormat_core::SenderKind::Identity => SenderKind::Identity,
                        doormat_core::SenderKind::Arrival => SenderKind::Arrival,
                    },
                })
                .collect(),
            domains: c.domains.into_iter().map(|d| d.domain).collect(),
        })
    }

    /// Queues `draft` to go out after `delay_seconds` (the take-back
    /// window; 10 if not a number) and returns its outbox id. Never sent
    /// twice. `MailObserver.outgoing` reports how it ended. The account it
    /// goes through is decided here, from its From and (for a reply) the
    /// account that received the message; `draft.account` is not used.
    /// `replacing`: the unfinished send whose draft this is, sent again; it
    /// is let go in the same transaction, and when that one is itself on
    /// its way nothing is queued (`MailError.Invalid`). `saved_draft`: this
    /// is the saved draft (`saveDraft`), which goes in the same transaction.
    /// Reads the draft's files and writes the outbox's folder: call it on
    /// the worker.
    pub fn send(
        &self,
        draft: Draft,
        delay_seconds: f64,
        replacing: Option<i64>,
        saved_draft: bool,
    ) -> Result<i64, MailError> {
        let addresses = self.local.account_addresses()?;
        let d = draft_in(draft, &addresses);
        let replaces = doormat_core::Replaces { entry: replacing, saved_draft };
        let id = self.local.queue_send_replacing(&d, delay(delay_seconds), replaces)?;
        if let Some(running) = self.running() {
            running.flush_soon();
        }
        Ok(id)
    }

    /// Erases junk message `id` at once and queues its one-click
    /// unsubscribe for after `delay_seconds`. Fails with
    /// `MailError.Invalid` when it has no trustworthy one.
    pub fn unsubscribe(&self, id: i64, delay_seconds: f64) -> Result<i64, MailError> {
        let outbox = self.local.queue_unsubscribe(id, delay(delay_seconds))?;
        if let Some(running) = self.running() {
            running.flush_soon();
        }
        Ok(outbox)
    }

    /// Keeps the draft on screen (`nil`: none), in place of the one kept
    /// before, so a quit or a crash never loses it. One short write: call
    /// it on the worker, shortly after each change and at quit.
    pub fn save_draft(&self, saved: Option<SavedDraft>) -> Result<(), MailError> {
        let addresses = self.local.account_addresses()?;
        let saved = saved.map(|s| doormat_core::SavedDraft { draft: draft_in(s.draft, &addresses), entry: s.entry });
        Ok(self.local.save_draft(saved.as_ref())?)
    }

    /// The draft the window saved, if one is kept.
    pub fn saved_draft(&self) -> Result<Option<SavedDraft>, MailError> {
        let addresses = self.local.account_addresses()?;
        Ok(self
            .local
            .saved_draft()?
            .map(|s| SavedDraft { draft: draft_out(s.draft, &addresses), entry: s.entry }))
    }

    /// Takes back a queued send or unsubscribe: true when it will not go,
    /// false when it is already on its way or done. An unsubscribe's
    /// message is back in Junk when this returns true.
    pub fn cancel_outgoing(&self, id: i64) -> Result<bool, MailError> {
        let cancelled = self.local.cancel_outgoing(id)?;
        if cancelled && let Some(running) = self.running() {
            // An unsubscribe's move back to Junk is a queued action.
            running.flush_soon();
        }
        Ok(cancelled)
    }

    /// One message's row as it is now, or `nil` when the message is gone
    /// (removed by a sync since). For a notification: read it before acting
    /// on a banner, and withdraw the banner when the row is no longer
    /// unseen in the inbox (handled on another device). One indexed read,
    /// no network.
    pub fn row(&self, id: i64) -> Result<Option<MailRow>, MailError> {
        Ok(self.local.row(id)?.map(|(summary, address)| row(summary, address)))
    }

    /// The system accepted these messages' banners (or the app showed a
    /// summary of them on purpose): `arrived` delivers them no more. Ids of
    /// messages that are gone or were not waiting are ignored. A write
    /// that fails is logged; the rows then simply come again.
    pub fn acknowledge_arrivals(&self, ids: Vec<i64>) {
        if let Err(e) = self.local.acknowledge_arrivals(&ids) {
            doormat_core::health::log(&format!("acknowledging arrivals: {e}"));
        }
    }

    /// A banner's put-away: if the message is in the inbox right now it is
    /// put away (queued for the server like any put-away, and the sync
    /// thread woken) and its row as it was just before is returned, to copy
    /// the code from; otherwise nothing changes and it returns `nil`. The
    /// check and the write are one transaction, so a move made meanwhile is
    /// never overwritten.
    pub fn put_away_if_waiting(&self, id: i64) -> Result<Option<MailRow>, MailError> {
        let before = self.local.put_away_if_waiting(id)?;
        if before.is_some()
            && let Some(running) = self.running()
        {
            running.flush_soon();
        }
        Ok(before.map(|(summary, address)| row(summary, address)))
    }

    /// This store's identity: random, made with the store and kept in it.
    /// Put it in every notification, and ignore a notification whose
    /// identity differs (left over from another store).
    pub fn store_id(&self) -> String {
        self.local.store_id().to_owned()
    }

    /// Applies `action` to every message in `ids` locally and queues it for
    /// the server, in one transaction: all of them or, if any id is
    /// unknown, none. Then wakes the sync thread to send it, so the server
    /// has it a round trip later. While a sync page commits it waits for it
    /// (tens of milliseconds at worst); after 20 s of another writer's lock
    /// it fails with [`MailError::Busy`] and applies nothing.
    pub fn apply(&self, action: MailAction, ids: Vec<i64>) -> Result<(), MailError> {
        self.local.apply_all(&ids, action.into())?;
        if let Some(running) = self.running() {
            running.flush_soon();
        }
        Ok(())
    }

    /// Starts the sync thread: a pass at once (after reconverting stored
    /// text if this build's converter is newer), then one every `interval`
    /// seconds (clamped to 1 s .. 1 day; 60 if not a number), at once after
    /// [`sync_now`](MailCore::sync_now), and a send of queued actions after
    /// every [`apply`](MailCore::apply). Each account whose server can push
    /// (JMAP EventSource) gets a stream on a thread of its own: new mail is
    /// synced and announced (`MailObserver.arrived`) within moments, and
    /// while every account's stream is open the timer waits 5 minutes
    /// instead of `interval`. It reports to `observer` on its own thread.
    /// While a loop is running (not stopping), starting again does nothing:
    /// the first observer and interval stay.
    #[uniffi::method(default(interval = 60.0))]
    pub fn start(&self, observer: Arc<dyn MailObserver>, interval: f64) {
        let interval = if interval.is_nan() {
            Duration::from_secs(60)
        } else {
            Duration::from_secs_f64(interval.clamp(1.0, 86_400.0))
        };
        // One lock around the check and the publish, so two starts cannot
        // both spawn, and an apply or sync_now right after start always
        // finds the loop to wake. Nothing here waits for a thread.
        let mut running = lock(&self.running);
        if running.as_ref().is_some_and(|r| !r.is_stopping()) {
            return;
        }
        let syncer = Syncer::new(&self.local, self.secrets.clone(), SyncOptions::default());
        let options = LoopOptions {
            interval,
            ..LoopOptions::default()
        };
        match SyncLoop::start(syncer, Arc::new(Relay(observer.clone())), options) {
            Ok(started) => *running = Some(Arc::new(started)),
            Err(e) => {
                drop(running);
                observer.state(SyncState {
                    busy: false,
                    last_success: None,
                    error: Some(e.to_string()),
                });
            }
        }
    }

    /// Asks the sync thread for a full pass now, and every push stream to
    /// check its connection. Returns at once. Call it when the owner asks
    /// and when the Mac wakes from sleep (`NSWorkspace.didWakeNotification`):
    /// network changes are noticed by the core itself, but a wake with the
    /// same network may not post one.
    pub fn sync_now(&self) {
        if let Some(running) = self.running() {
            running.sync_now();
        }
    }

    /// Ends the sync thread: cancels a network wait in progress and waits
    /// for the thread to finish, so no observer callback starts after this
    /// returns. What it had committed stays. Safe to call when stopped,
    /// twice, or from several threads at once. Called from inside an
    /// observer callback, it only asks the thread to end once the callback
    /// returns (no further callbacks are made).
    pub fn stop(&self) {
        let Some(running) = self.running() else {
            return;
        };
        running.stop();
        let mut slot = lock(&self.running);
        if slot.as_ref().is_some_and(|r| Arc::ptr_eq(r, &running)) {
            *slot = None;
        }
    }
}

impl MailCore {
    /// The running loop, if any, without holding the lock while it is used.
    fn running(&self) -> Option<Arc<SyncLoop>> {
        lock(&self.running).clone()
    }
}

impl Drop for MailCore {
    fn drop(&mut self) {
        self.stop();
    }
}
