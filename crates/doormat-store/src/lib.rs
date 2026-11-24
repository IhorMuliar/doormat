//! Doormat's local store: every message's headers and readable text for all
//! accounts in one SQLite file, with a full-text index for search.
//!
//! The store is a cache of the servers plus a queue of the owner's actions
//! that the servers have not confirmed yet. Deleting the file loses nothing
//! but those queued actions; a full sync rebuilds the rest.
//!
//! The API is synchronous and a [`Store`] is one connection: callers decide
//! the threading. Several `Store`s may open the same file (WAL mode lets
//! readers run while one writer writes).
//!
//! # Ordering
//!
//! Every list and search is newest first by `received_at` (ties broken by
//! id), across all accounts. Pages continue from a [`ListPosition`].
//!
//! # Search
//!
//! One SQLite FTS5 index over subject, sender, recipients, readable text and
//! file names, contentless (the text is stored once, in the message's
//! details) with prefix indexes for 1 to 3 letters; see [`Store::search`].
//! The choices and their measurements are in `examples/bench`.
//!
//! # Local actions and sync
//!
//! [`Store::apply_action`] changes the message locally and queues the action
//! in one transaction. While an action is queued, every sync upsert of that
//! message first writes the server's state and then re-applies the queued
//! actions on top, so a sync that ran before the server saw the action cannot
//! undo it on screen. Once the action is confirmed ([`Store::complete_operation`])
//! the next sync shows the server's state, which by then includes it.
//!
//! Two pieces of sync state live here so that they commit with the pages
//! they belong to and survive a crash: a full relisting's progress
//! ([`Store::begin_relist`]) and the messages a sync could not fetch yet
//! ([`Store::unfetched`]).

mod actions;
mod changes;
mod fold;
mod outbox;
mod query;
mod schema;
mod sync;

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::time::{Duration, Instant};

use std::collections::HashSet;

use doormat_model::{AccountKind, Address, AttachmentMeta, Cursor, Link, RemoteId, Role, Timestamp};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

pub use actions::PendingOperation;
pub use outbox::{OutboxEntry, OutboxId, OutboxKind, OutboxOutcome, OutboxState};
pub use query::{
    AttachmentRow, BoardRows, CatchUp, HitLine, ListKind, Mark, MessageRow, RoleCount, SearchOptions, SenderCount,
    fts_query, marks,
};
pub use sync::{Body, SyncBatch, Upserted};

/// The setting holding the window's saved draft (see [`Store::saved_draft`]).
pub(crate) const SAVED_DRAFT: &str = "saved_draft";

/// What can go wrong in the store.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("sqlite: {0}")]
    Sqlite(rusqlite::Error),
    /// Another connection held the database's write lock for longer than
    /// [`BUSY_WAIT`]: nothing was written. Only a writer that hangs (or a
    /// tool holding a transaction open) causes it; sync transactions are
    /// bounded to a few tens of milliseconds.
    #[error("the database stayed locked by another writer for over {} s", BUSY_WAIT.as_secs())]
    Busy,
    /// The file was written by a newer build; opening it could damage it.
    #[error("store schema version {found} is newer than this build supports ({supported})")]
    TooNew { found: i64, supported: i64 },
    #[error("no account with id {0:?}")]
    UnknownAccount(AccountId),
    #[error("no message with id {0:?}")]
    UnknownMessage(MessageId),
    /// An action needs a mailbox with this role and the account has none.
    /// The backend guarantees an archive mailbox, so for Dismiss this means
    /// the mailboxes were not synced yet.
    #[error("account {account:?} has no {role:?} mailbox")]
    MissingMailbox { account: AccountId, role: Role },
    /// An unsubscribe was asked for a message no longer in Junk.
    #[error("message {0:?} is not in Junk")]
    NotInJunk(MessageId),
    /// An unsubscribe was asked for a message that already has one queued.
    #[error("message {0:?} already has an unsubscribe queued")]
    AlreadyQueued(MessageId),
    /// A send was to replace the kept draft of an outbox entry that is not
    /// a failed or taken-back send (it is queued, on its way or sent).
    #[error("outbox entry {0} is not a draft that can be replaced")]
    NotReplaceable(i64),
    /// A stored value could not be decoded. Only a damaged or hand-edited
    /// file produces this.
    #[error("corrupt store: {0}")]
    Corrupt(String),
}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked};
        match e.sqlite_error_code() {
            Some(DatabaseBusy | DatabaseLocked) => StoreError::Busy,
            _ => StoreError::Sqlite(e),
        }
    }
}

pub type Result<T> = std::result::Result<T, StoreError>;

/// How long a write waits for another connection's write lock before it
/// fails with [`StoreError::Busy`]. Generous: a local action must not be
/// lost because a sync page was committing.
pub const BUSY_WAIT: Duration = Duration::from_secs(20);

/// SQLite's busy handler: sleep a millisecond and try again, until
/// [`BUSY_WAIT`] is used up. SQLite's own timeout backs off to 100 ms sleeps,
/// which would add up to 100 ms to a wait for a lock held 10 ms; this one
/// starts the write within about a millisecond of the lock coming free.
fn wait_for_lock(attempt: i32) -> bool {
    if attempt as u128 >= BUSY_WAIT.as_millis() {
        return false;
    }
    std::thread::sleep(Duration::from_millis(1));
    true
}

/// The store's id for an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AccountId(pub i64);

/// The store's id for a message: stable while the message is stored and
/// never reused after it is removed. It says nothing about order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MessageId(pub i64);

/// The store's id for an attachment. A re-sync that rewrites a message's
/// attachment list gives its attachments new ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AttachmentId(pub i64);

/// Where a page of a list or of results ended: pass the last row's
/// position to get the rows after it. For messages `id` is the
/// [`MessageId`]'s value, for files the [`AttachmentId`]'s.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ListPosition {
    pub received_at: Timestamp,
    pub id: i64,
}

/// The id of a queued action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OperationId(pub i64);

/// The stored headers that decide a message's junk reason and
/// unsubscribe link, with what they are read against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredHeaders {
    /// The kind of the account the message is in (who filtered it).
    pub kind: AccountKind,
    /// The first `From` address.
    pub sender_email: Option<String>,
    pub list_unsubscribe: Option<String>,
    pub list_unsubscribe_post: Option<String>,
    pub authentication_results: Option<String>,
    pub spam_report: Option<String>,
    pub spam_score: Option<String>,
    pub dkim_signatures: Vec<String>,
}

/// A message's stored original bodies (see [`Store::originals_after`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredOriginals {
    pub id: MessageId,
    /// The subject, which a one-time code may be in.
    pub subject: String,
    /// When it was received: an until date is never before that day.
    pub received_at: Timestamp,
    pub text_plain: Option<String>,
    pub html: Option<String>,
    pub headers: StoredHeaders,
}

/// A message's stored readable text and what was found in it (see
/// [`Store::texts_without_originals_after`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredText {
    pub id: MessageId,
    pub subject: String,
    pub received_at: Timestamp,
    pub text: String,
    pub code: Option<String>,
    pub until: Option<Timestamp>,
    pub junk_why: Option<String>,
    pub unsubscribe: Option<String>,
    pub headers: StoredHeaders,
}

/// What [`Store::set_extras`] writes: what the converter finds in a
/// message besides its text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Extras<'a> {
    pub code: Option<&'a str>,
    pub until: Option<Timestamp>,
    pub junk_why: Option<&'a str>,
    pub unsubscribe: Option<&'a str>,
}

/// One account as the store knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub id: AccountId,
    pub kind: AccountKind,
    /// The account's main address, for display and for choosing a sender.
    pub address: String,
    /// The server's address, for kinds that need one (the JMAP base URL).
    pub server_url: Option<String>,
    /// Where the account's change feed stands; `None` before the first sync.
    pub cursor: Option<Cursor>,
    /// A full relisting is in progress (see [`Store::begin_relist`]).
    pub relisting: bool,
    /// A full listing (the first sync, or a relisting) has begun and has
    /// not been checked against an id-only listing yet (see
    /// [`Store::set_verify_due`]).
    pub verify_due: bool,
    /// For a Google account, the name of the OAuth client it signs in
    /// through; `None` means the only one stored.
    pub oauth_client: Option<String>,
}

/// One message in full, as shown when it is opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub id: MessageId,
    pub account: AccountId,
    pub remote_id: RemoteId,
    pub thread_id: Option<RemoteId>,
    /// Remote ids of the mailboxes the message is in, with their roles.
    pub mailboxes: Vec<(RemoteId, Role)>,
    /// The most significant role among `mailboxes` (Trash, then Junk, Inbox,
    /// Drafts, Sent, Archive, Other); `None` when it is in no mailbox.
    pub role: Option<Role>,
    pub seen: bool,
    pub flagged: bool,
    pub received_at: Timestamp,
    pub sent_at: Option<Timestamp>,
    pub size: u64,
    pub message_id: Option<String>,
    pub in_reply_to: Vec<String>,
    pub references: Vec<String>,
    pub from: Vec<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub reply_to: Vec<Address>,
    pub delivered_to: Option<String>,
    pub subject: String,
    /// The list row's one-line preview.
    pub preview: String,
    /// The readable text the caller stored with the message.
    pub text: String,
    /// The links of `text`, in order.
    pub links: Vec<Link>,
    /// The original HTML, when the caller chose to store it.
    pub html: Option<String>,
    /// The original `text/plain` part, when the caller chose to store it.
    pub text_plain: Option<String>,
    /// The original HTML is stored (also when this read left it out; see
    /// [`Store::message_for_reading`]).
    pub has_original_html: bool,
    /// The readable text cannot stand in for the message (image-only mail),
    /// as judged when it was converted; the reader should offer the
    /// original.
    pub needs_original: bool,
    /// The one-time code found when it was converted, if any.
    pub code: Option<String>,
    pub attachments: Vec<(AttachmentId, AttachmentMeta)>,
    pub list_unsubscribe: Option<String>,
    pub list_unsubscribe_post: Option<String>,
    pub authentication_results: Option<String>,
    pub spam_report: Option<String>,
    pub spam_score: Option<String>,
    pub dkim_signatures: Vec<String>,
    /// The day it is good until, as that date at 00:00 UTC.
    pub until: Option<Timestamp>,
    /// The junk row's reason line.
    pub junk_why: Option<String>,
    /// The trustworthy one-click unsubscribe URL, if there is one.
    pub unsubscribe: Option<String>,
}

/// The local store. One SQLite connection; see the crate docs.
pub struct Store {
    conn: Connection,
    /// The longest this connection has held the write lock in one
    /// transaction since the last [`Store::take_longest_write`].
    longest_write: Cell<Duration>,
    /// The last search's sender counts (see `query::SenderMemo`).
    sender_memo: RefCell<Option<query::SenderMemo>>,
}

impl Store {
    /// Opens the store at `path`, creating it if needed, and brings its
    /// schema up to date.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::setup(Connection::open(path)?)
    }

    /// A store that lives in memory only, for tests and tools.
    pub fn open_in_memory() -> Result<Self> {
        Self::setup(Connection::open_in_memory()?)
    }

    fn setup(mut conn: Connection) -> Result<Self> {
        // WAL: readers never block the writer, and a commit is one append.
        // synchronous=NORMAL is durable against crashes in WAL mode; a power
        // cut may lose the last commits, which a sync re-fetches.
        conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get::<_, String>(0))?;
        // Foreign keys stay off while migrating: SQLite's table-rebuild
        // procedure (schema version 3) needs them off, and the pragma cannot
        // change inside a transaction.
        conn.execute_batch(
            "PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = OFF;
             PRAGMA temp_store = MEMORY;",
        )?;
        conn.busy_handler(Some(wait_for_lock))?;
        schema::migrate(&mut conn)?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        ensure_identity(&conn)?;
        Ok(Store {
            conn,
            longest_write: Cell::new(Duration::ZERO),
            sender_memo: RefCell::new(None),
        })
    }

    /// The longest this connection held SQLite's write lock in one of its
    /// batched write transactions (a sync page, a mailbox list, a reconvert
    /// batch, a set of local actions) since the last call, and starts
    /// counting again. While it holds the lock, another connection's write
    /// waits; this is how long at worst.
    pub fn take_longest_write(&self) -> Duration {
        self.longest_write.replace(Duration::ZERO)
    }

    /// Runs `f` inside one read transaction, so every query in it sees the
    /// same snapshot of the file even while another connection commits
    /// (WAL). Inside a transaction already, `f` just runs in it.
    pub fn snapshot<R>(&self, f: impl FnOnce(&Store) -> Result<R>) -> Result<R> {
        if !self.conn.is_autocommit() {
            return f(self);
        }
        self.conn.execute_batch("BEGIN DEFERRED")?;
        let out = f(self);
        // A read transaction has nothing to keep; ending it can only fail
        // if the connection is broken, which the next call reports.
        let _ = self.conn.execute_batch("COMMIT");
        out
    }

    /// Leaves WAL checkpoints to the other connections on the file (`PRAGMA
    /// wal_autocheckpoint = 0`). The connection whose commit crosses the
    /// threshold runs the checkpoint itself, inside that commit's call; the
    /// window's connection turns this on so a local action never pays for
    /// copying a sync's pages into the main file. The sync side, which
    /// writes nearly everything, keeps checkpointing.
    pub fn leave_checkpoints_to_others(&self) -> Result<()> {
        self.conn.execute_batch("PRAGMA wal_autocheckpoint = 0")?;
        Ok(())
    }

    /// SQLite's `data_version`: it changes when any other connection
    /// (another `Store` in this process or another process) commits to the
    /// file, and never for this connection's own commits.
    pub fn data_version(&self) -> Result<i64> {
        Ok(self.conn.query_row("PRAGMA data_version", [], |r| r.get(0))?)
    }

    /// The underlying connection, for measurement and diagnostics. Writing
    /// through it bypasses the store's invariants.
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// Adds an account and returns its id. `server_url` is where its server
    /// is, for kinds that need one.
    pub fn add_account(
        &mut self,
        kind: AccountKind,
        address: &str,
        server_url: Option<&str>,
    ) -> Result<AccountId> {
        self.conn.execute(
            "INSERT INTO accounts (kind, address, server_url) VALUES (?1, ?2, ?3)",
            params![kind.as_str(), address, server_url],
        )?;
        Ok(AccountId(self.conn.last_insert_rowid()))
    }

    /// Records the OAuth client a Google account signs in through (`None`:
    /// the only one stored).
    pub fn set_oauth_client(&mut self, id: AccountId, client: Option<&str>) -> Result<()> {
        let n = self
            .conn
            .execute("UPDATE accounts SET oauth_client = ?2 WHERE id = ?1", params![id.0, client])?;
        if n == 0 {
            return Err(StoreError::UnknownAccount(id));
        }
        Ok(())
    }

    /// Removes an account with all its mailboxes, messages, queued actions
    /// and named values.
    pub fn remove_account(&mut self, id: AccountId) -> Result<()> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let n = tx.execute("DELETE FROM accounts WHERE id = ?1", [id.0])?;
        if n == 0 {
            return Err(StoreError::UnknownAccount(id));
        }
        tx.execute("DELETE FROM settings WHERE key LIKE 'account:' || ?1 || ':%'", [id.0])?;
        tx.commit()?;
        Ok(())
    }

    /// Every account, in the order they were added.
    pub fn accounts(&self) -> Result<Vec<Account>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, kind, address, server_url, cursor, relisting, oauth_client, verify_due FROM accounts ORDER BY id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, bool>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, bool>(7)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, kind, address, server_url, cursor, relisting, oauth_client, verify_due) = row?;
            out.push(Account {
                id: AccountId(id),
                kind: AccountKind::parse(&kind)
                    .ok_or_else(|| StoreError::Corrupt(format!("account kind {kind:?}")))?,
                address,
                server_url,
                cursor: cursor.map(Cursor),
                relisting,
                verify_due,
                oauth_client,
            });
        }
        Ok(out)
    }

    /// One account, or `None` if there is no such id.
    pub fn account(&self, id: AccountId) -> Result<Option<Account>> {
        Ok(self.accounts()?.into_iter().find(|a| a.id == id))
    }

    /// Marks whether the account's last full listing still needs its
    /// id-only check: set when a listing begins (the first sync's first
    /// page, [`begin_relist`](Store::begin_relist)), cleared once the check
    /// ran to the end. It survives a crash, so an interrupted check runs
    /// again.
    pub fn set_verify_due(&mut self, account: AccountId, due: bool) -> Result<()> {
        let n = self
            .conn
            .execute("UPDATE accounts SET verify_due = ?2 WHERE id = ?1", params![account.0, due])?;
        if n == 0 {
            return Err(StoreError::UnknownAccount(account));
        }
        Ok(())
    }

    /// Stores an account's change cursor on its own. A sync should set it
    /// with [`SyncBatch::set_cursor`] instead, in the same transaction as the
    /// changes it covers.
    pub fn set_cursor(&mut self, account: AccountId, cursor: Option<&Cursor>) -> Result<()> {
        sync::set_cursor(&self.conn, account, cursor)
    }

    /// Replaces an account's mailboxes with `mailboxes`: new ones are added,
    /// names and roles updated, and mailboxes not in the list removed (their
    /// messages lose that membership). Messages whose roles change as a
    /// result move between lists in the same transaction.
    pub fn set_mailboxes(
        &mut self,
        account: AccountId,
        mailboxes: &[doormat_model::Mailbox],
    ) -> Result<()> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let started = Instant::now();
        sync::set_mailboxes(&tx, account, mailboxes)?;
        tx.commit()?;
        note_write(&self.longest_write, started);
        Ok(())
    }

    /// The account's mailboxes, in the order they were first seen.
    pub fn mailboxes(&self, account: AccountId) -> Result<Vec<doormat_model::Mailbox>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT remote_id, name, role FROM mailboxes WHERE account_id = ?1 ORDER BY id",
        )?;
        let rows = stmt.query_map([account.0], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (remote_id, name, role) = row?;
            out.push(doormat_model::Mailbox {
                remote_id,
                name,
                role: RoleRank::decode(role)?,
            });
        }
        Ok(out)
    }

    /// Starts a write transaction for a sync: upserts, removals and the new
    /// cursor commit together or not at all. Batching many upserts in one
    /// transaction is also what makes a first sync fast.
    pub fn begin_sync(&mut self, account: AccountId) -> Result<SyncBatch<'_>> {
        SyncBatch::begin(&mut self.conn, &self.longest_write, account)
    }

    /// Upserts one message in its own transaction, with `text` as its
    /// readable text (no links) and `html` as its stored original. For
    /// tools and tests; a sync uses [`SyncBatch::upsert`].
    pub fn upsert_message(
        &mut self,
        account: AccountId,
        message: &doormat_model::FetchedMessage,
        text: &str,
        html: Option<&str>,
    ) -> Result<MessageId> {
        let mut batch = self.begin_sync(account)?;
        let up = batch.upsert(message, &Body { html, ..Body::text(text) })?;
        batch.commit()?;
        Ok(up.id)
    }

    /// Starts a full relisting of an account whose change cursor has
    /// expired: clears the cursor (so the next `changes` lists everything),
    /// forgets any earlier relisting's marks and sets
    /// [`Account::relisting`], in one transaction. The sync then marks every
    /// listed id with [`SyncBatch::mark_listed`] and, once the listing and
    /// its catch-up are done, removes what [`Store::relist_unseen`] names
    /// and calls [`SyncBatch::finish_relist`]. All of it survives a crash.
    /// It also sets [`Account::verify_due`].
    pub fn begin_relist(&mut self, account: AccountId) -> Result<()> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let n = tx.execute(
            "UPDATE accounts SET cursor = NULL, relisting = 1, verify_due = 1 WHERE id = ?1",
            [account.0],
        )?;
        if n == 0 {
            return Err(StoreError::UnknownAccount(account));
        }
        tx.execute("DELETE FROM relist_seen WHERE account_id = ?1", [account.0])?;
        sync::bump_generation(&tx, account)?;
        tx.commit()?;
        Ok(())
    }

    /// During a relisting: the account's local messages the listing has not
    /// named, leaving out those with a queued action (an action the owner
    /// took is never dropped on the strength of a listing).
    pub fn relist_unseen(&self, account: AccountId) -> Result<Vec<RemoteId>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT m.remote_id FROM messages m WHERE m.account_id = ?1
             AND NOT EXISTS (SELECT 1 FROM relist_seen s
                             WHERE s.account_id = m.account_id AND s.remote_id = m.remote_id)
             AND NOT EXISTS (SELECT 1 FROM pending_ops p
                             WHERE p.account_id = m.account_id AND p.remote_id = m.remote_id)
             ORDER BY m.id",
        )?;
        let rows = stmt.query_map([account.0], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Messages of the account that were listed but could not be fetched
    /// yet: `(remote id, last error, attempts)`, oldest first.
    pub fn unfetched(&self, account: AccountId) -> Result<Vec<(RemoteId, String, u32)>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT remote_id, error, attempts FROM unfetched WHERE account_id = ?1 ORDER BY remote_id",
        )?;
        let rows = stmt.query_map([account.0], |r| {
            Ok((r.get(0)?, r.get(1)?, u32::try_from(r.get::<_, i64>(2)?).unwrap_or(u32::MAX)))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The remote id of every message stored for the account.
    pub fn remote_ids(&self, account: AccountId) -> Result<Vec<RemoteId>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT remote_id FROM messages WHERE account_id = ?1 ORDER BY id")?;
        let rows = stmt.query_map([account.0], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Which of `ids` the account holds a stored copy of. One indexed
    /// lookup per id, for a page of a listing.
    pub fn held_among(&self, account: AccountId, ids: &[RemoteId]) -> Result<HashSet<RemoteId>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT 1 FROM messages WHERE account_id = ?1 AND remote_id = ?2")?;
        let mut held = HashSet::new();
        for id in ids {
            if stmt.exists(params![account.0, id])? {
                held.insert(id.clone());
            }
        }
        Ok(held)
    }

    /// Remote ids of the account's messages that have a queued action.
    pub fn pending_remote_ids(&self, account: AccountId) -> Result<HashSet<RemoteId>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT DISTINCT remote_id FROM pending_ops WHERE account_id = ?1")?;
        let rows = stmt.query_map([account.0], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The account's write generation: a counter every sync write advances
    /// (a committed [`SyncBatch`], [`Store::set_mailboxes`],
    /// [`Store::begin_relist`]). A sync step reads it before fetching from the
    /// server and checks [`SyncBatch::generation`] before writing what it
    /// fetched: if another writer stored anything for the account meanwhile,
    /// the snapshot may be older than what is stored and is not written.
    /// Local actions do not advance it; a sync upsert re-applies them.
    pub fn sync_generation(&self, account: AccountId) -> Result<i64> {
        sync::generation(&self.conn, account)
    }

    /// Whether a sync stores each message's original HTML and `text/plain`
    /// part next to the readable text. On by default: measuring the text
    /// conversion on real mail needs the originals. Turning it off affects
    /// messages synced from then on; stored originals stay until the
    /// message is next updated.
    pub fn keep_original_bodies(&self) -> Result<bool> {
        Ok(self.setting("keep_original_bodies")?.is_none_or(|v| v != "0"))
    }

    /// Sets [`keep_original_bodies`](Store::keep_original_bodies).
    pub fn set_keep_original_bodies(&mut self, on: bool) -> Result<()> {
        self.set_setting("keep_original_bodies", if on { "1" } else { "0" })
    }

    /// Messages after `after` (in id order) that have a stored original
    /// HTML or plain part, at most `limit`: what [`Store::rewrite_texts`]
    /// can rebuild without the network.
    pub fn originals_after(&self, after: Option<MessageId>, limit: usize) -> Result<Vec<StoredOriginals>> {
        let sql = format!(
            "SELECT d.message_id, m.subject, m.received_at, d.text_plain, d.html, {HEADER_COLUMNS}
             FROM message_details d JOIN messages m ON m.id = d.message_id JOIN accounts a ON a.id = m.account_id
             WHERE d.message_id > ?1 AND (d.html IS NOT NULL OR d.text_plain IS NOT NULL)
             ORDER BY d.message_id LIMIT ?2"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![after.map_or(0, |m| m.0), limit as i64], |r| {
            Ok((MessageId(r.get(0)?), r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, raw_headers(r, 5)?))
        })?;
        rows.map(|row| {
            let (id, subject, received_at, text_plain, html, raw) = row?;
            Ok(StoredOriginals {
                id,
                subject,
                received_at,
                text_plain,
                html,
                headers: stored_headers(raw)?,
            })
        })
        .collect()
    }

    /// Messages after `after` (in id order) with no stored original, at
    /// most `limit`: their text cannot be rebuilt, but their code can be
    /// found again in it.
    pub fn texts_without_originals_after(&self, after: Option<MessageId>, limit: usize) -> Result<Vec<StoredText>> {
        let sql = format!(
            "SELECT d.message_id, m.subject, m.received_at, d.body_text, m.code, m.until, m.junk_why, m.unsubscribe,
                    {HEADER_COLUMNS}
             FROM message_details d JOIN messages m ON m.id = d.message_id JOIN accounts a ON a.id = m.account_id
             WHERE d.message_id > ?1 AND d.html IS NULL AND d.text_plain IS NULL
             ORDER BY d.message_id LIMIT ?2"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![after.map_or(0, |m| m.0), limit as i64], |r| {
            Ok((
                (MessageId(r.get(0)?), r.get(1)?, r.get(2)?, r.get(3)?),
                (r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?),
                raw_headers(r, 8)?,
            ))
        })?;
        rows.map(|row| {
            let ((id, subject, received_at, text), (code, until, junk_why, unsubscribe), raw) = row?;
            Ok(StoredText {
                id,
                subject,
                received_at,
                text,
                code,
                until,
                junk_why,
                unsubscribe,
                headers: stored_headers(raw)?,
            })
        })
        .collect()
    }

    /// Sets what the converter found in each message besides its text
    /// (code, until date, junk reason, unsubscribe link), in one
    /// transaction; returns how many changed. Unknown ids are skipped. For
    /// messages whose text cannot be rebuilt (no stored original).
    pub fn set_extras(&mut self, rows: &[(MessageId, Extras<'_>)]) -> Result<usize> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let started = Instant::now();
        let mut changed = 0;
        {
            let mut stmt = tx.prepare_cached(
                "UPDATE messages SET code = ?2, until = ?3, junk_why = ?4, unsubscribe = ?5
                 WHERE id = ?1 AND (code IS NOT ?2 OR until IS NOT ?3 OR junk_why IS NOT ?4 OR unsubscribe IS NOT ?5)",
            )?;
            for (id, e) in rows {
                changed += stmt.execute(params![id.0, e.code, e.until, e.junk_why, e.unsubscribe])?;
            }
        }
        tx.commit()?;
        note_write(&self.longest_write, started);
        Ok(changed)
    }

    /// Sets the code of each message, in one transaction; returns how many
    /// changed. Unknown ids are skipped.
    pub fn set_codes(&mut self, codes: &[(MessageId, Option<&str>)]) -> Result<usize> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let started = Instant::now();
        let mut changed = 0;
        {
            let mut stmt = tx.prepare_cached("UPDATE messages SET code = ?2 WHERE id = ?1 AND code IS NOT ?2")?;
            for (id, code) in codes {
                changed += stmt.execute(params![id.0, code])?;
            }
        }
        tx.commit()?;
        note_write(&self.longest_write, started);
        Ok(changed)
    }

    /// How many messages have neither original part stored: their text can
    /// only be rebuilt by fetching them again.
    pub fn count_without_originals(&self) -> Result<u64> {
        let n: i64 = self.conn.query_row(
            "SELECT count(*) FROM message_details WHERE html IS NULL AND text_plain IS NULL",
            [],
            |r| r.get(0),
        )?;
        Ok(n.max(0) as u64)
    }

    /// Rewrites the readable text, preview, links and `needs_original` of
    /// these messages (only those fields of each [`Body`] are used) and their rows in both
    /// full-text indexes, in one transaction. Ids, mailboxes, markers,
    /// attachments and queued actions are untouched. Only messages whose
    /// text, preview or links differ are written, unless `always`, which
    /// rewrites every one with its index rows (a repair for a damaged
    /// index). Returns how many were written; unknown ids are skipped.
    pub fn rewrite_texts(&mut self, rewrites: &[(MessageId, Body<'_>)], always: bool) -> Result<usize> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let started = Instant::now();
        let mut changed = 0;
        for (id, body) in rewrites {
            if sync::rewrite_text(&tx, *id, body, always)? {
                changed += 1;
            }
        }
        tx.commit()?;
        note_write(&self.longest_write, started);
        Ok(changed)
    }

    /// The text converter version the stored readable text was made with
    /// (see `doormat_text::CONVERTER_VERSION`), if recorded.
    pub fn converter_version(&self) -> Result<Option<u32>> {
        Ok(self.setting("converter_version")?.and_then(|v| v.parse().ok()))
    }

    /// Records the converter version the stored readable text is made with.
    pub fn set_converter_version(&mut self, version: u32) -> Result<()> {
        self.set_setting("converter_version", &version.to_string())
    }

    /// A small named value kept for one account, outside its sync state:
    /// what the core records about the account for other processes to
    /// read, such as which sign-in its secret holds or how its push
    /// connection is doing. Stored in the settings as
    /// `account:<id>:<name>`; removed with the account.
    pub fn account_setting(&self, account: AccountId, name: &str) -> Result<Option<String>> {
        self.setting(&format!("account:{}:{name}", account.0))
    }

    /// Sets (or with `None` removes) one of the account's named values
    /// (see [`account_setting`](Store::account_setting)). One short write.
    pub fn set_account_setting(&mut self, account: AccountId, name: &str, value: Option<&str>) -> Result<()> {
        let key = format!("account:{}:{name}", account.0);
        match value {
            Some(v) => self.set_setting(&key, v),
            None => {
                self.conn.execute("DELETE FROM settings WHERE key = ?1", [key])?;
                Ok(())
            }
        }
    }

    /// The window's saved draft (the core's JSON), if one is kept: the
    /// draft on screen, so it survives a quit or a crash.
    pub fn saved_draft(&self) -> Result<Option<String>> {
        self.setting(SAVED_DRAFT)
    }

    /// Keeps (or with `None` removes) the window's saved draft. One short
    /// write.
    pub fn set_saved_draft(&mut self, value: Option<&str>) -> Result<()> {
        match value {
            Some(v) => self.set_setting(SAVED_DRAFT, v),
            None => {
                self.conn.execute("DELETE FROM settings WHERE key = ?1", [SAVED_DRAFT])?;
                Ok(())
            }
        }
    }

    fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .prepare_cached("SELECT value FROM settings WHERE key = ?1")?
            .query_row([key], |r| r.get(0))
            .optional()?)
    }

    fn set_setting(&mut self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// New mail worth a notification now, newest first: the waiting
    /// arrivals whose message is in the inbox (and so not junk), unseen,
    /// has no local action queued and was received at or after
    /// `not_before`. Nothing is consumed: the same rows come back on every
    /// call until [`acknowledge_arrivals`](Store::acknowledge_arrivals)
    /// takes them, so a crash, a quit or a refused banner loses nothing.
    /// A waiting arrival that is no longer worth a notification is dropped
    /// for good (a later change never brings it back), and every arrival
    /// recorded before `forget_before` is deleted. One short write
    /// transaction.
    ///
    /// An arrival is recorded the first time a message is stored
    /// ([`SyncBatch::upsert`]), by any kind of pass, once per remote id:
    /// old mail is kept out by being seen or older than `not_before`.
    pub fn deliverable_arrivals(&mut self, not_before: Timestamp, forget_before: Timestamp) -> Result<Vec<MessageRow>> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let started = Instant::now();
        tx.prepare_cached("DELETE FROM arrivals WHERE recorded_at < ?1")?
            .execute([forget_before])?;
        tx.prepare_cached(&format!(
            "UPDATE arrivals SET state = 2 WHERE state = 0 AND NOT EXISTS (
                 SELECT 1 FROM messages m
                 WHERE m.account_id = arrivals.account_id AND m.remote_id = arrivals.remote_id AND {})",
            query::worth_announcing()
        ))?
        .execute([not_before])?;
        let rows = query::announceable(&tx, not_before)?;
        tx.commit()?;
        note_write(&self.longest_write, started);
        Ok(rows)
    }

    /// The app showed these messages' notifications (or a summary of
    /// them): they are never delivered again. Ids of messages that are
    /// gone, or not waiting, are ignored. Returns how many it took.
    pub fn acknowledge_arrivals(&mut self, messages: &[MessageId]) -> Result<usize> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let started = Instant::now();
        let mut n = 0;
        {
            let mut stmt = tx.prepare_cached(
                "UPDATE arrivals SET state = 1 WHERE state = 0
                 AND (account_id, remote_id) = (SELECT account_id, remote_id FROM messages WHERE id = ?1)",
            )?;
            for m in messages {
                n += stmt.execute([m.0])?;
            }
        }
        tx.commit()?;
        note_write(&self.longest_write, started);
        Ok(n)
    }

    /// Arrivals waiting to be announced, for tests and diagnostics.
    pub fn waiting_arrivals(&self) -> Result<u64> {
        let n: i64 = self
            .conn
            .query_row("SELECT count(*) FROM arrivals WHERE state = 0", [], |r| r.get(0))?;
        Ok(n.max(0) as u64)
    }

    /// This store's identity: random, made when the store was first opened
    /// by this version or later, and kept in its settings. A notification
    /// carries it, so one left over from another store (a reset, another
    /// database) never acts on this one.
    pub fn store_id(&self) -> Result<String> {
        self.setting("store_id")?
            .ok_or_else(|| StoreError::Corrupt("the store has no identity".into()))
    }

    /// The local id of a message by its remote id, e.g. to open the message
    /// a notification is about.
    pub fn find_message(&self, account: AccountId, remote_id: &str) -> Result<Option<MessageId>> {
        Ok(self
            .conn
            .prepare_cached("SELECT id FROM messages WHERE account_id = ?1 AND remote_id = ?2")?
            .query_row(params![account.0, remote_id], |r| r.get(0))
            .optional()?
            .map(MessageId))
    }
}

/// The columns [`raw_headers`] reads, from `messages m`, `message_details
/// d` and `accounts a`.
const HEADER_COLUMNS: &str = "a.kind, m.sender_email, d.list_unsubscribe, d.list_unsubscribe_post, \
     d.authentication_results, d.spam_report, d.spam_score, d.dkim_signatures";

type RawHeaders = (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
);

fn raw_headers(r: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<RawHeaders> {
    Ok((
        r.get(at)?,
        r.get(at + 1)?,
        r.get(at + 2)?,
        r.get(at + 3)?,
        r.get(at + 4)?,
        r.get(at + 5)?,
        r.get(at + 6)?,
        r.get(at + 7)?,
    ))
}

fn stored_headers(raw: RawHeaders) -> Result<StoredHeaders> {
    let (kind, sender_email, list_unsubscribe, list_unsubscribe_post, authentication_results, spam_report, spam_score, dkim) =
        raw;
    Ok(StoredHeaders {
        kind: AccountKind::parse(&kind).ok_or_else(|| StoreError::Corrupt(format!("account kind {kind:?}")))?,
        sender_email,
        list_unsubscribe,
        list_unsubscribe_post,
        authentication_results,
        spam_report,
        spam_score,
        dkim_signatures: sync::parse_strings(&dkim)?,
    })
}

/// Gives the store its identity (see [`Store::store_id`]) if it has none.
/// Read first, so opening an established store writes nothing; two
/// processes creating it at once keep the first.
fn ensure_identity(conn: &Connection) -> Result<()> {
    let have = conn
        .prepare_cached("SELECT 1 FROM settings WHERE key = 'store_id'")?
        .exists([])?;
    if !have {
        conn.execute(
            "INSERT OR IGNORE INTO settings (key, value) VALUES ('store_id', ?1)",
            [random_id()],
        )?;
    }
    Ok(())
}

/// 128 random bits as 32 hex digits, from the system's random source
/// (with the clock and process id mixed in should it be unreadable).
fn random_id() -> String {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    if std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes)).is_err() {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let mixed = t ^ (u128::from(std::process::id()) << 64) ^ (&bytes as *const _ as usize as u128);
        bytes = mixed.to_le_bytes();
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Keeps the longer of `started.elapsed()` and what `longest` holds.
pub(crate) fn note_write(longest: &Cell<Duration>, started: Instant) {
    longest.set(longest.get().max(started.elapsed()));
}

/// [`Role`] as stored: the number is its precedence when a message sits in
/// several mailboxes (lowest wins, Trash = 0 first), so a message's list role
/// is `min(role)`.
pub(crate) struct RoleRank;

impl RoleRank {
    pub(crate) const TRASH: i64 = 0;
    pub(crate) const JUNK: i64 = 1;
    pub(crate) const INBOX: i64 = 2;

    pub(crate) fn encode(role: Role) -> i64 {
        match role {
            Role::Trash => 0,
            Role::Junk => 1,
            Role::Inbox => 2,
            Role::Drafts => 3,
            Role::Sent => 4,
            Role::Archive => 5,
            Role::Other => 6,
        }
    }

    pub(crate) fn decode(value: i64) -> Result<Role> {
        Ok(match value {
            0 => Role::Trash,
            1 => Role::Junk,
            2 => Role::Inbox,
            3 => Role::Drafts,
            4 => Role::Sent,
            5 => Role::Archive,
            6 => Role::Other,
            other => return Err(StoreError::Corrupt(format!("role {other}"))),
        })
    }
}
