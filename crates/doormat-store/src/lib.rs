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

mod actions;
mod query;
mod schema;
mod sync;

use std::path::Path;

use doormat_model::{Address, AttachmentMeta, Cursor, RemoteId, Role, Timestamp};
use rusqlite::{Connection, OptionalExtension, params};

pub use actions::PendingOperation;
pub use query::{AttachmentRow, ListKind, MessageRow, fts_query};
pub use sync::SyncBatch;

/// What can go wrong in the store.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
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
    /// A stored value could not be decoded. Only a damaged or hand-edited
    /// file produces this.
    #[error("corrupt store: {0}")]
    Corrupt(String),
}

pub type Result<T> = std::result::Result<T, StoreError>;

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

/// Which kind of backend serves an account.
// The model has no such type yet; this belongs there (see the crate report).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AccountKind {
    Jmap,
    Gmail,
    Graph,
}

impl AccountKind {
    fn as_str(self) -> &'static str {
        match self {
            AccountKind::Jmap => "jmap",
            AccountKind::Gmail => "gmail",
            AccountKind::Graph => "graph",
        }
    }

    fn parse(s: &str) -> Result<Self> {
        match s {
            "jmap" => Ok(AccountKind::Jmap),
            "gmail" => Ok(AccountKind::Gmail),
            "graph" => Ok(AccountKind::Graph),
            other => Err(StoreError::Corrupt(format!("account kind {other:?}"))),
        }
    }
}

/// One account as the store knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub id: AccountId,
    pub kind: AccountKind,
    /// The account's main address, for display and for choosing a sender.
    pub address: String,
    /// Where the account's change feed stands; `None` before the first sync.
    pub cursor: Option<Cursor>,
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
    /// The readable text the caller stored with the message.
    pub text: String,
    /// The original HTML, when the caller chose to store it.
    pub html: Option<String>,
    pub attachments: Vec<(AttachmentId, AttachmentMeta)>,
    pub list_unsubscribe: Option<String>,
    pub list_unsubscribe_post: Option<String>,
    pub authentication_results: Option<String>,
    pub spam_report: Option<String>,
}

/// The local store. One SQLite connection; see the crate docs.
pub struct Store {
    conn: Connection,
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
        conn.execute_batch(
            "PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA temp_store = MEMORY;",
        )?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        schema::migrate(&mut conn)?;
        Ok(Store { conn })
    }

    /// The underlying connection, for measurement and diagnostics. Writing
    /// through it bypasses the store's invariants.
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// Adds an account and returns its id.
    pub fn add_account(&mut self, kind: AccountKind, address: &str) -> Result<AccountId> {
        self.conn.execute(
            "INSERT INTO accounts (kind, address) VALUES (?1, ?2)",
            params![kind.as_str(), address],
        )?;
        Ok(AccountId(self.conn.last_insert_rowid()))
    }

    /// Removes an account with all its mailboxes, messages and queued actions.
    pub fn remove_account(&mut self, id: AccountId) -> Result<()> {
        let n = self
            .conn
            .execute("DELETE FROM accounts WHERE id = ?1", [id.0])?;
        if n == 0 {
            return Err(StoreError::UnknownAccount(id));
        }
        Ok(())
    }

    /// Every account, in the order they were added.
    pub fn accounts(&self) -> Result<Vec<Account>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT id, kind, address, cursor FROM accounts ORDER BY id")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, kind, address, cursor) = row?;
            out.push(Account {
                id: AccountId(id),
                kind: AccountKind::parse(&kind)?,
                address,
                cursor: cursor.map(Cursor),
            });
        }
        Ok(out)
    }

    /// One account, or `None` if there is no such id.
    pub fn account(&self, id: AccountId) -> Result<Option<Account>> {
        Ok(self.accounts()?.into_iter().find(|a| a.id == id))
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
        let tx = self.conn.transaction()?;
        sync::set_mailboxes(&tx, account, mailboxes)?;
        tx.commit()?;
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
        SyncBatch::begin(&mut self.conn, account)
    }

    /// Upserts one message in its own transaction. See [`SyncBatch::upsert`].
    pub fn upsert_message(
        &mut self,
        account: AccountId,
        message: &doormat_model::FetchedMessage,
        text: &str,
        html: Option<&str>,
    ) -> Result<MessageId> {
        let mut batch = self.begin_sync(account)?;
        let id = batch.upsert(message, text, html)?;
        batch.commit()?;
        Ok(id)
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

/// [`Role`] as stored: the number is its precedence when a message sits in
/// several mailboxes (lowest wins, Trash = 0 first), so a message's list role
/// is `min(role)`.
pub(crate) struct RoleRank;

impl RoleRank {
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
