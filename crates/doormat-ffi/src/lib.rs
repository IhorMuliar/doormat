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
    Arrival, CoreError, KeychainSecrets, Local, Location, LoopOptions, MessageSummary, SecretStore, SyncLoop,
    SyncObserver, SyncOptions, Syncer, UserAction,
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
}

impl From<CoreError> for MailError {
    fn from(e: CoreError) -> Self {
        match e {
            CoreError::UnknownMessage(id) => MailError::UnknownMessage { id },
            CoreError::Store(doormat_core::StoreError::Busy) => MailError::Busy,
            CoreError::Store(e) => MailError::Store { message: e.to_string() },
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
    /// The address this copy was delivered to; a reply goes out from it.
    pub delivered_to: Option<String>,
    /// The readable text.
    pub text: String,
    pub links: Vec<MailLink>,
    pub files: Vec<MailFile>,
    /// Image-only mail: the text cannot stand in for it, offer the
    /// original. Judged when the message was converted, at sync.
    pub needs_original: bool,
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
            files: m
                .files
                .into_iter()
                .filter(|f| !f.inline)
                .map(|f| MailFile {
                    name: f.name.unwrap_or_default(),
                    mime_type: f.mime_type,
                    size: NativeInt::of(f.size).0,
                })
                .collect(),
            needs_original: m.needs_original,
        })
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
            eprintln!("doormat: acknowledging arrivals: {e}");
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
