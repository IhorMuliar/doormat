//! The outbox: mail to send and unsubscribes to make, each held for the
//! take-back window and then carried out by the sync side, never twice.
//!
//! An entry moves `Queued` → `Sending` → `Sent`, or ends `Failed` or
//! `Cancelled`. `Sending` is written (and committed) before the request
//! leaves, so after a crash, a timeout or any answer that does not say
//! whether the message went, the entry is still `Sending`: the sender then
//! asks the server (`Backend::find_sent`) and is never sent again.
//!
//! A send that failed or was taken back keeps its row (and the core its
//! files) until the window says it has the draft back
//! ([`Store::discard_outgoing`]), so a draft is never lost to a failure.

use doormat_model::Timestamp;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::{AccountId, MessageId, Result, Store, StoreError, actions};

/// The store's id for an outbox entry. Never reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OutboxId(pub i64);

/// What an entry does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutboxKind {
    /// Send a message (stored as `send`).
    Send,
    /// A one-click unsubscribe POST (stored as `unsubscribe`).
    Unsubscribe,
}

/// Where an entry stands (stored as 0 to 4, in this order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutboxState {
    /// Not handed to the server yet, or the server refused it outright
    /// (nothing was sent). Can be cancelled.
    Queued,
    /// Handed to the server and the outcome is not known: before another
    /// attempt, ask the server whether it has it. Can no longer be
    /// cancelled.
    Sending,
    /// Done: the server has it.
    Sent,
    /// Given up; `last_error` says why.
    Failed,
    /// Taken back before it was sent.
    Cancelled,
}

/// One entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxEntry {
    pub id: OutboxId,
    pub account: AccountId,
    pub kind: OutboxKind,
    /// What to do, as the core wrote it (JSON).
    pub payload: String,
    /// A send's `Message-ID`, without angle brackets.
    pub message_id: Option<String>,
    /// Not carried out before this time.
    pub not_before: Timestamp,
    /// Attempts started so far.
    pub attempts: u32,
    pub state: OutboxState,
    pub last_error: Option<String>,
    /// The server's id of the sent copy, once sent.
    pub remote_id: Option<String>,
    pub created_at: Timestamp,
    /// When it reached `Sent`, `Failed` or `Cancelled`.
    pub finished_at: Option<Timestamp>,
    /// When the outcome of a send first became unknown; from then on it is
    /// only looked for, never sent again.
    pub unsure_since: Option<Timestamp>,
    /// The window has the draft of this failed or taken-back send back.
    pub discarded: bool,
}

/// How an attempt ended (see [`Store::finish_outgoing`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboxOutcome<'a> {
    /// The server has it (for a send, `remote_id` is its copy's id).
    Sent { remote_id: Option<&'a str> },
    /// No answer, or one that does not say whether it went: the entry stays
    /// `Sending` and is offered again from `retry_at`. `since` is recorded
    /// as when it became unsure, unless an earlier time already is.
    Unknown { error: &'a str, retry_at: Timestamp, since: Timestamp },
    /// The server answered that it did not take it (nothing was sent):
    /// back to `Queued`, offered again from `retry_at`.
    Refused { error: &'a str, retry_at: Timestamp },
    /// Given up: `Failed`, never offered again.
    GaveUp { error: &'a str },
}

/// Finished entries (sent, failed, cancelled) are kept this long after
/// they finish, then pruned; a failed or cancelled send only once the
/// window has its draft back (`discarded`).
const KEEP_FINISHED: Timestamp = 7 * 86_400;

const ENTRY_COLUMNS: &str = "id, account_id, kind, payload, message_id, not_before, attempts, state, last_error, \
     remote_id, created_at, finished_at, unsure_since, discarded";

impl OutboxKind {
    fn encode(self) -> &'static str {
        match self {
            OutboxKind::Send => "send",
            OutboxKind::Unsubscribe => "unsubscribe",
        }
    }

    fn decode(s: &str) -> Result<Self> {
        match s {
            "send" => Ok(OutboxKind::Send),
            "unsubscribe" => Ok(OutboxKind::Unsubscribe),
            other => Err(StoreError::Corrupt(format!("outbox kind {other:?}"))),
        }
    }
}

impl OutboxState {
    const QUEUED: i64 = 0;
    const SENDING: i64 = 1;
    const SENT: i64 = 2;
    const FAILED: i64 = 3;
    const CANCELLED: i64 = 4;

    fn decode(v: i64) -> Result<Self> {
        Ok(match v {
            Self::QUEUED => OutboxState::Queued,
            Self::SENDING => OutboxState::Sending,
            Self::SENT => OutboxState::Sent,
            Self::FAILED => OutboxState::Failed,
            Self::CANCELLED => OutboxState::Cancelled,
            other => return Err(StoreError::Corrupt(format!("outbox state {other}"))),
        })
    }
}

type EntryRow = (
    (i64, i64, String, String, Option<String>, i64),
    (i64, i64, Option<String>, Option<String>, i64, Option<i64>),
    (Option<i64>, bool),
);

fn entry_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<EntryRow> {
    Ok((
        (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?),
        (r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?, r.get(11)?),
        (r.get(12)?, r.get(13)?),
    ))
}

fn entry_from(row: EntryRow) -> Result<OutboxEntry> {
    let (
        (id, account, kind, payload, message_id, not_before),
        (attempts, state, last_error, remote_id, created_at, finished_at),
        (unsure_since, discarded),
    ) = row;
    Ok(OutboxEntry {
        id: OutboxId(id),
        account: AccountId(account),
        kind: OutboxKind::decode(&kind)?,
        payload,
        message_id,
        not_before,
        attempts: u32::try_from(attempts).unwrap_or(u32::MAX),
        state: OutboxState::decode(state)?,
        last_error,
        remote_id,
        created_at,
        finished_at,
        unsure_since,
        discarded,
    })
}

/// Runs `f` as one immediate write transaction committed with a full sync
/// to the disk (`synchronous = FULL`, `fullfsync`), then goes back to the
/// store's usual `NORMAL`. In WAL mode `NORMAL` survives a crash of the
/// process but may lose the last commits to a power cut; for the outbox
/// that could undo a "sending" written before the message left (and so
/// send it twice), a take-back (and send what was taken back) or a queued
/// message (and lose it). These writes are a few per message sent.
fn durably<R>(conn: &mut Connection, f: impl FnOnce(&Connection) -> Result<R>) -> Result<R> {
    conn.execute_batch("PRAGMA synchronous = FULL; PRAGMA fullfsync = ON;")?;
    let out = (|| -> Result<R> {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let r = f(&tx)?;
        tx.commit()?;
        Ok(r)
    })();
    let restored = conn.execute_batch("PRAGMA synchronous = NORMAL; PRAGMA fullfsync = OFF;");
    let r = out?;
    restored?;
    Ok(r)
}

/// An unsubscribe that will not be made (taken back, or given up on):
/// its message, erased when it was queued, goes back to Junk, unless it has
/// left Trash since (the owner moved it). Run inside the transaction that
/// ends the entry, so a restart in between can never leave it in Trash.
fn unsubscribe_ended(tx: &Connection, id: OutboxId) -> Result<()> {
    let message: Option<i64> = tx
        .prepare_cached("SELECT message_ref FROM outbox WHERE id = ?1 AND kind = 'unsubscribe'")?
        .query_row([id.0], |r| r.get(0))
        .optional()?
        .flatten();
    let Some(message) = message else { return Ok(()) };
    let role: Option<Option<i64>> = tx
        .prepare_cached("SELECT role FROM messages WHERE id = ?1")?
        .query_row([message], |r| r.get(0))
        .optional()?;
    if role != Some(Some(crate::RoleRank::TRASH)) {
        return Ok(());
    }
    match actions::apply_one(tx, MessageId(message), &doormat_model::Action::Junk) {
        // No Junk mailbox any more: it stays in Trash rather than the
        // outbox never finishing.
        Ok(_) | Err(StoreError::MissingMailbox { .. }) => Ok(()),
        Err(e) => Err(e),
    }
}

impl Store {
    /// Queues an entry for `account`, to be carried out from `not_before`
    /// (now plus the take-back window). Returns its id. Committed durably
    /// (see `durably`).
    pub fn queue_outgoing(
        &mut self,
        account: AccountId,
        kind: OutboxKind,
        payload: &str,
        message_id: Option<&str>,
        not_before: Timestamp,
    ) -> Result<OutboxId> {
        durably(&mut self.conn, |tx| {
            let known = tx.prepare_cached("SELECT 1 FROM accounts WHERE id = ?1")?.exists([account.0])?;
            if !known {
                return Err(StoreError::UnknownAccount(account));
            }
            tx.prepare_cached(
                "INSERT INTO outbox (account_id, kind, payload, message_id, not_before, state, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6)",
            )?
            .execute(params![account.0, kind.encode(), payload, message_id, not_before, actions::now()])?;
            Ok(OutboxId(tx.last_insert_rowid()))
        })
    }

    /// Takes a queued entry back: `Cancelled`, and true. False, with
    /// nothing changed, once it is `Sending` or later (or unknown): it may
    /// be on its way, so the window says it could not be taken back.
    ///
    /// The check and the write are one statement under SQLite's write
    /// lock, as in [`start_outgoing`](Store::start_outgoing): of a cancel
    /// and a start racing on one entry (from two connections or two
    /// processes) exactly one wins.
    ///
    /// An unsubscribe taken back puts its message back in Junk in the same
    /// transaction (see [`unsubscribe_ended`]).
    pub fn cancel_outgoing(&mut self, id: OutboxId) -> Result<bool> {
        durably(&mut self.conn, |tx| {
            let n = tx
                .prepare_cached("UPDATE outbox SET state = 4, finished_at = ?2 WHERE id = ?1 AND state = 0")?
                .execute(params![id.0, actions::now()])?;
            if n == 1 {
                unsubscribe_ended(tx, id)?;
            }
            Ok(n == 1)
        })
    }

    /// The oldest entry of `account` due at `now` (`Queued` or `Sending`,
    /// `not_before <= now`), or `None`. Its `state` tells the sender
    /// whether an earlier attempt may have reached the server.
    pub fn next_outgoing(&self, account: AccountId, now: Timestamp) -> Result<Option<OutboxEntry>> {
        self.conn
            .prepare_cached(&format!(
                "SELECT {ENTRY_COLUMNS} FROM outbox WHERE account_id = ?1 AND state <= 1 AND not_before <= ?2
                 ORDER BY id LIMIT 1"
            ))?
            .query_row(params![account.0, now], entry_row)
            .optional()?
            .map(entry_from)
            .transpose()
    }

    /// The earliest `not_before` of any `Queued` or `Sending` entry, so the
    /// sync loop knows when to wake for it.
    pub fn next_outgoing_time(&self) -> Result<Option<Timestamp>> {
        Ok(self
            .conn
            .prepare_cached("SELECT min(not_before) FROM outbox WHERE state <= 1")?
            .query_row([], |r| r.get(0))?)
    }

    /// Starts an attempt: a `Queued` or `Sending` entry becomes `Sending`
    /// with one more attempt, committed (durably, see `durably`) before the
    /// caller sends. False when it is cancelled, finished or gone: then do
    /// nothing. A process that dies after this, whatever it got to do,
    /// leaves the entry `Sending`.
    pub fn start_outgoing(&mut self, id: OutboxId) -> Result<bool> {
        durably(&mut self.conn, |tx| {
            let n = tx
                .prepare_cached("UPDATE outbox SET state = 1, attempts = attempts + 1 WHERE id = ?1 AND state <= 1")?
                .execute([id.0])?;
            Ok(n == 1)
        })
    }

    /// Records how an attempt ended (see [`OutboxOutcome`]). Only an entry
    /// with an attempt started (`Sending`) changes, except that `GaveUp`
    /// also ends one still `Queued`; an unknown id, or one already
    /// finished or cancelled, is left alone. Also prunes entries finished more
    /// than seven days ago. An unsubscribe given up on puts its message back
    /// in Junk in the same transaction (see [`unsubscribe_ended`]).
    pub fn finish_outgoing(&mut self, id: OutboxId, outcome: OutboxOutcome<'_>) -> Result<()> {
        let now = actions::now();
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let started = std::time::Instant::now();
        let changed = match outcome {
            OutboxOutcome::Sent { remote_id } => tx
                .prepare_cached(
                    "UPDATE outbox SET state = 2, remote_id = ?2, finished_at = ?3, last_error = NULL
                     WHERE id = ?1 AND state = 1",
                )?
                .execute(params![id.0, remote_id, now])?,
            OutboxOutcome::Unknown { error, retry_at, since } => tx
                .prepare_cached(
                    "UPDATE outbox SET not_before = ?2, last_error = ?3, unsure_since = coalesce(unsure_since, ?4)
                     WHERE id = ?1 AND state = 1",
                )?
                .execute(params![id.0, retry_at, error, since])?,
            OutboxOutcome::Refused { error, retry_at } => tx
                .prepare_cached(
                    "UPDATE outbox SET state = 0, not_before = ?2, last_error = ?3 WHERE id = ?1 AND state = 1",
                )?
                .execute(params![id.0, retry_at, error])?,
            OutboxOutcome::GaveUp { error } => tx
                .prepare_cached(
                    "UPDATE outbox SET state = 3, finished_at = ?2, last_error = ?3 WHERE id = ?1 AND state <= 1",
                )?
                .execute(params![id.0, now, error])?,
        };
        if changed == 1 && matches!(outcome, OutboxOutcome::GaveUp { .. }) {
            unsubscribe_ended(&tx, id)?;
        }
        tx.prepare_cached(
            "DELETE FROM outbox WHERE state >= 2 AND finished_at < ?1 AND (state = 2 OR kind <> 'send' OR discarded = 1)",
        )?
        .execute([now - KEEP_FINISHED])?;
        tx.commit()?;
        crate::note_write(&self.longest_write, started);
        Ok(())
    }

    /// One entry, or `None` when there is no such id (any more).
    pub fn outgoing(&self, id: OutboxId) -> Result<Option<OutboxEntry>> {
        self.conn
            .prepare_cached(&format!("SELECT {ENTRY_COLUMNS} FROM outbox WHERE id = ?1"))?
            .query_row([id.0], entry_row)
            .optional()?
            .map(entry_from)
            .transpose()
    }

    /// Queues the one-click unsubscribe of junk message `message` and moves
    /// the message to Trash (queued for the server like any erase), in one
    /// durable transaction. Refused, with nothing changed, when the message
    /// is not in Junk any more ([`StoreError::NotInJunk`]) or already has an
    /// unsubscribe queued or on its way ([`StoreError::AlreadyQueued`]).
    pub fn queue_unsubscribe(&mut self, message: MessageId, payload: &str, not_before: Timestamp) -> Result<OutboxId> {
        durably(&mut self.conn, |tx| {
            let (account, role): (i64, Option<i64>) = tx
                .prepare_cached("SELECT account_id, role FROM messages WHERE id = ?1")?
                .query_row([message.0], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?
                .ok_or(StoreError::UnknownMessage(message))?;
            if role != Some(crate::RoleRank::JUNK) {
                return Err(StoreError::NotInJunk(message));
            }
            let queued = tx
                .prepare_cached(
                    "SELECT 1 FROM outbox WHERE message_ref = ?1 AND kind = 'unsubscribe' AND state <= 1",
                )?
                .exists([message.0])?;
            if queued {
                return Err(StoreError::AlreadyQueued(message));
            }
            tx.prepare_cached(
                "INSERT INTO outbox (account_id, kind, payload, not_before, state, created_at, message_ref)
                 VALUES (?1, 'unsubscribe', ?2, ?3, 0, ?4, ?5)",
            )?
            .execute(params![account, payload, not_before, actions::now(), message.0])?;
            let id = OutboxId(tx.last_insert_rowid());
            actions::apply_one(tx, message, &doormat_model::Action::Trash)?;
            Ok(id)
        })
    }

    /// Queues a send that replaces the kept draft of failed or taken-back
    /// send `replaces` (the window sent that draft again), in one durable
    /// transaction: the new entry is queued and the old one marked discarded
    /// together, so there is never a moment with two copies that could go.
    /// With `clear_saved_draft`, the window's saved draft (which this send
    /// is) goes in the same transaction. Returns the new id and the entry
    /// replaced, whose files the caller removes. Refused, with nothing
    /// changed, when `replaces` is queued, on its way or sent
    /// ([`StoreError::NotReplaceable`]); an id no longer kept (pruned
    /// after it was discarded) replaces nothing.
    #[allow(clippy::too_many_arguments)]
    pub fn queue_send_replacing(
        &mut self,
        account: AccountId,
        payload: &str,
        message_id: Option<&str>,
        not_before: Timestamp,
        replaces: Option<OutboxId>,
        clear_saved_draft: bool,
    ) -> Result<(OutboxId, Option<OutboxEntry>)> {
        durably(&mut self.conn, |tx| {
            let known = tx.prepare_cached("SELECT 1 FROM accounts WHERE id = ?1")?.exists([account.0])?;
            if !known {
                return Err(StoreError::UnknownAccount(account));
            }
            let replaced = match replaces {
                None => None,
                Some(old) => {
                    let entry = tx
                        .prepare_cached(&format!("SELECT {ENTRY_COLUMNS} FROM outbox WHERE id = ?1"))?
                        .query_row([old.0], entry_row)
                        .optional()?
                        .map(entry_from)
                        .transpose()?;
                    match entry {
                        None => None,
                        Some(e)
                            if e.kind == OutboxKind::Send
                                && matches!(e.state, OutboxState::Failed | OutboxState::Cancelled) =>
                        {
                            tx.prepare_cached("UPDATE outbox SET discarded = 1 WHERE id = ?1")?.execute([old.0])?;
                            Some(e)
                        }
                        Some(_) => return Err(StoreError::NotReplaceable(old.0)),
                    }
                }
            };
            tx.prepare_cached(
                "INSERT INTO outbox (account_id, kind, payload, message_id, not_before, state, created_at)
                 VALUES (?1, 'send', ?2, ?3, ?4, 0, ?5)",
            )?
            .execute(params![account.0, payload, message_id, not_before, actions::now()])?;
            let id = OutboxId(tx.last_insert_rowid());
            if clear_saved_draft {
                tx.prepare_cached("DELETE FROM settings WHERE key = ?1")?.execute([crate::SAVED_DRAFT])?;
            }
            Ok((id, replaced))
        })
    }

    /// The window has the draft of failed or taken-back send `id` back:
    /// marked discarded, and the entry returned so the caller can remove
    /// its files. `None`, with nothing changed, for an entry that is not a
    /// failed or cancelled send (still queued, on its way, sent, unknown).
    pub fn discard_outgoing(&mut self, id: OutboxId) -> Result<Option<OutboxEntry>> {
        durably(&mut self.conn, |tx| {
            let n = tx
                .prepare_cached("UPDATE outbox SET discarded = 1 WHERE id = ?1 AND kind = 'send' AND state IN (3, 4)")?
                .execute([id.0])?;
            if n == 0 {
                return Ok(None);
            }
            tx.prepare_cached(&format!("SELECT {ENTRY_COLUMNS} FROM outbox WHERE id = ?1"))?
                .query_row([id.0], entry_row)
                .optional()?
                .map(entry_from)
                .transpose()
        })
    }

    /// Failed and taken-back sends whose draft the window has not taken
    /// back yet, oldest first.
    pub fn unfinished_sends(&self) -> Result<Vec<OutboxEntry>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {ENTRY_COLUMNS} FROM outbox WHERE kind = 'send' AND state IN (3, 4) AND discarded = 0 ORDER BY id"
        ))?;
        let rows = stmt.query_map([], entry_row)?;
        rows.map(|r| entry_from(r?)).collect()
    }

    /// Every entry kept, oldest first (finished ones are pruned some days
    /// after they finish).
    pub fn outbox(&self) -> Result<Vec<OutboxEntry>> {
        let mut stmt = self
            .conn
            .prepare_cached(&format!("SELECT {ENTRY_COLUMNS} FROM outbox ORDER BY id"))?;
        let rows = stmt.query_map([], entry_row)?;
        rows.map(|r| entry_from(r?)).collect()
    }
}
