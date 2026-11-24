//! Local actions and the queue that carries them to the servers.

use doormat_model::{Action, RemoteId, Role, Timestamp};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::{AccountId, MessageId, OperationId, Result, RoleRank, Store, StoreError, sync};

/// A queued action waiting to be sent to the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingOperation {
    pub id: OperationId,
    pub account: AccountId,
    /// The message on the server. Remote, not local, so the operation
    /// survives the message's local id changing.
    pub remote_id: RemoteId,
    pub action: Action,
    /// Failed attempts so far.
    pub attempts: u32,
    /// Of those, how many the server answered with a refusal of this
    /// action for this message (see [`Store::refuse_operation`]).
    pub refusals: u32,
    /// It is not offered for sending before this time.
    pub not_before: Timestamp,
    pub last_error: Option<String>,
}

const OP_COLUMNS: &str = "id, account_id, remote_id, action, attempts, not_before, last_error, refusals";

/// The condition, on a `pending_ops` row named `o`, that no action queued
/// earlier for the same message is still in the queue: a message's actions
/// go out strictly in the order they were taken, so one waiting for its
/// retry holds back every later one for that message.
const FIRST_FOR_MESSAGE: &str = "NOT EXISTS (SELECT 1 FROM pending_ops e
     WHERE e.account_id = o.account_id AND e.remote_id = o.remote_id AND e.id < o.id)";

type OpRow = (i64, i64, String, String, i64, i64, Option<String>, i64);

fn op_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<OpRow> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?))
}

fn op_from((id, account, remote_id, action, attempts, not_before, last_error, refusals): OpRow) -> Result<PendingOperation> {
    Ok(PendingOperation {
        id: OperationId(id),
        account: AccountId(account),
        remote_id,
        action: decode(&action)?,
        attempts: u32::try_from(attempts).unwrap_or(u32::MAX),
        refusals: u32::try_from(refusals).unwrap_or(u32::MAX),
        not_before,
        last_error,
    })
}

/// Actions in one class overwrite each other's effect, so a newer one
/// replaces an older one still queued; actions in different classes commute.
/// The exception is Trash (see [`replaces`]).
fn class(action: &Action) -> i64 {
    match action {
        Action::Dismiss | Action::Trash | Action::Restore | Action::Junk => 0,
        Action::SetSeen(_) => 1,
        Action::SetFlagged(_) => 2,
    }
}

/// Whether queuing `action` drops an older queued action of its class.
/// Every move replaces the message's mailboxes, but the backends also set
/// the junk mark with a move: a put-away and a restore clear it, Junk sets
/// it, Trash leaves it. So every move except Trash decides the whole end
/// state and may replace an older one; Trash queues after it instead, so
/// that "junk, then erase" leaves the message marked as junk, as sending
/// the two one by one would.
fn replaces(action: &Action) -> bool {
    !matches!(action, Action::Trash)
}

fn encode(action: &Action) -> &'static str {
    match action {
        Action::Dismiss => "dismiss",
        Action::Trash => "trash",
        Action::Restore => "restore",
        Action::Junk => "junk",
        Action::SetSeen(true) => "seen:1",
        Action::SetSeen(false) => "seen:0",
        Action::SetFlagged(true) => "flagged:1",
        Action::SetFlagged(false) => "flagged:0",
    }
}

fn decode(s: &str) -> Result<Action> {
    Ok(match s {
        "dismiss" => Action::Dismiss,
        "trash" => Action::Trash,
        "restore" => Action::Restore,
        "junk" => Action::Junk,
        "seen:1" => Action::SetSeen(true),
        "seen:0" => Action::SetSeen(false),
        "flagged:1" => Action::SetFlagged(true),
        "flagged:0" => Action::SetFlagged(false),
        other => return Err(StoreError::Corrupt(format!("action {other:?}"))),
    })
}

/// Applies an action's effect to the local copy, without queueing it.
/// Moves do what the provider will do, as the [`Action`] docs describe: on
/// a folder provider (JMAP) the membership becomes exactly the target; on a
/// label provider (Gmail) only the place mailboxes (inbox, archive, junk,
/// trash) are replaced, and user labels, Sent and Drafts stay.
fn apply_local(conn: &Connection, account: AccountId, id: MessageId, action: &Action) -> Result<()> {
    let only = |role: Role| -> Result<()> {
        let mailbox = sync::mailbox_with_role(conn, account, role)?;
        if has_labels(conn, account)? {
            conn.prepare_cached(
                "DELETE FROM message_mailboxes WHERE message_id = ?1 AND mailbox_id IN
                   (SELECT id FROM mailboxes WHERE account_id = ?2 AND role IN (?3, ?4, ?5, ?6))",
            )?
            .execute(params![
                id.0,
                account.0,
                RoleRank::encode(Role::Inbox),
                RoleRank::encode(Role::Archive),
                RoleRank::encode(Role::Junk),
                RoleRank::encode(Role::Trash)
            ])?;
        } else {
            conn.prepare_cached("DELETE FROM message_mailboxes WHERE message_id = ?1")?
                .execute([id.0])?;
        }
        conn.prepare_cached("INSERT OR IGNORE INTO message_mailboxes (message_id, mailbox_id) VALUES (?1, ?2)")?
            .execute(params![id.0, mailbox])?;
        Ok(())
    };
    match action {
        Action::Dismiss => only(Role::Archive)?,
        Action::Trash => only(Role::Trash)?,
        Action::Restore => only(Role::Inbox)?,
        Action::Junk => only(Role::Junk)?,
        Action::SetSeen(v) => {
            conn.prepare_cached("UPDATE messages SET seen = ?2 WHERE id = ?1")?
                .execute(params![id.0, v])?;
        }
        Action::SetFlagged(v) => {
            conn.prepare_cached("UPDATE messages SET flagged = ?2 WHERE id = ?1")?
                .execute(params![id.0, v])?;
        }
    }
    Ok(())
}

/// True when the account's provider files mail under labels (Gmail), so a
/// move keeps the message's other labels.
fn has_labels(conn: &Connection, account: AccountId) -> Result<bool> {
    let kind: Option<String> = conn
        .prepare_cached("SELECT kind FROM accounts WHERE id = ?1")?
        .query_row([account.0], |r| r.get(0))
        .optional()?;
    Ok(kind.as_deref() == Some(doormat_model::AccountKind::Gmail.as_str()))
}

/// Re-applies the actions still queued for a message over the server state
/// a sync has just written. The caller refreshes the message's role.
pub(crate) fn reapply_pending(
    conn: &Connection,
    account: AccountId,
    remote_id: &str,
    id: MessageId,
) -> Result<()> {
    let mut stmt = conn.prepare_cached(
        "SELECT action FROM pending_ops WHERE account_id = ?1 AND remote_id = ?2 ORDER BY id",
    )?;
    let actions: Vec<String> = stmt
        .query_map(params![account.0, remote_id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for a in actions {
        apply_local(conn, account, id, &decode(&a)?)?;
    }
    Ok(())
}

/// [`Store::apply_action`] inside the caller's transaction.
pub(crate) fn apply_one(tx: &Connection, message: MessageId, action: &Action) -> Result<OperationId> {
    let (account, remote_id): (i64, String) = tx
        .prepare_cached("SELECT account_id, remote_id FROM messages WHERE id = ?1")?
        .query_row([message.0], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .ok_or(StoreError::UnknownMessage(message))?;
    let account = AccountId(account);
    apply_local(tx, account, message, action)?;
    sync::refresh_role(tx, message)?;
    if replaces(action) {
        tx.prepare_cached("DELETE FROM pending_ops WHERE account_id = ?1 AND remote_id = ?2 AND class = ?3")?
            .execute(params![account.0, remote_id, class(action)])?;
    }
    tx.prepare_cached(
        "INSERT INTO pending_ops (account_id, remote_id, action, class, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?
    .execute(params![account.0, remote_id, encode(action), class(action), now()])?;
    Ok(OperationId(tx.last_insert_rowid()))
}

/// The setting holding when [`Store::take_down_expired`] last ran.
const BOARD_CHECKED_AT: &str = "board_checked_at";

pub(crate) fn now() -> Timestamp {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as Timestamp)
        .unwrap_or(0)
}

impl Store {
    /// Applies `action` to the local copy and queues it for the server, in
    /// one transaction: the screen and the queue never disagree.
    ///
    /// A queued action of the same kind for the same message (a move, the
    /// seen marker, or the flag) that the server has not confirmed yet is
    /// dropped, because the new one decides the end state; except that a
    /// move to Trash queues behind an earlier move (see `replaces`). That also stops
    /// an old action, retried late, from overtaking a newer one.
    ///
    /// While another connection holds the write lock (a sync page
    /// committing) it waits, up to `BUSY_WAIT`, then fails with
    /// [`StoreError::Busy`] having written nothing.
    pub fn apply_action(&mut self, message: MessageId, action: &Action) -> Result<OperationId> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let started = std::time::Instant::now();
        let op = apply_one(&tx, message, action)?;
        tx.commit()?;
        crate::note_write(&self.longest_write, started);
        Ok(op)
    }

    /// Applies `action` to every message in `messages` in one transaction:
    /// all of them, or (on any error, such as an unknown id) none.
    pub fn apply_actions(&mut self, messages: &[MessageId], action: &Action) -> Result<Vec<OperationId>> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let started = std::time::Instant::now();
        let ops = messages
            .iter()
            .map(|m| apply_one(&tx, *m, action))
            .collect::<Result<Vec<_>>>()?;
        tx.commit()?;
        crate::note_write(&self.longest_write, started);
        Ok(ops)
    }

    /// Applies every one of `actions`, in order, to every message in
    /// `messages`, in one transaction: all of them, or (on any error) none.
    /// What a pin is made of (`SetFlagged(true)` and `Dismiss`), so the
    /// board never shows a pin still on the mat.
    pub fn apply_action_list(&mut self, messages: &[MessageId], actions: &[Action]) -> Result<Vec<OperationId>> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let started = std::time::Instant::now();
        let mut ops = Vec::with_capacity(messages.len() * actions.len());
        for m in messages {
            for a in actions {
                ops.push(apply_one(&tx, *m, a)?);
            }
        }
        tx.commit()?;
        crate::note_write(&self.longest_write, started);
        Ok(ops)
    }

    /// Takes down the pins whose day is over: every board message with an
    /// `until` whose day ended after the last call and at or before `now`
    /// (`until + DAY` in that range) is unflagged, as a queued
    /// `SetFlagged(false)`, and stays where it is (put away, searchable).
    /// The time of the call is kept in the settings, so a pin whose day was
    /// already over when it was pinned is never taken down by itself, and
    /// the first call ever takes nothing down. Returns how many.
    ///
    /// The setting never goes back: with the clock set back, the next calls
    /// take nothing down until it passes the last call again, so no pin's
    /// day is counted twice.
    pub fn take_down_expired(&mut self, now: Timestamp) -> Result<usize> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let started = std::time::Instant::now();
        let last: Option<Timestamp> = tx
            .prepare_cached("SELECT value FROM settings WHERE key = ?1")?
            .query_row([BOARD_CHECKED_AT], |r| r.get::<_, String>(0))
            .optional()?
            .map(|v| v.parse().map_err(|_| StoreError::Corrupt(format!("{BOARD_CHECKED_AT} {v:?}"))))
            .transpose()?;
        let mut taken = 0;
        if let Some(last) = last.filter(|&l| l < now) {
            let day = crate::query::DAY;
            let due: Vec<i64> = tx
                .prepare_cached(&format!(
                    "SELECT m.id FROM messages m INDEXED BY messages_flagged WHERE {} AND m.until IS NOT NULL
                     AND m.until > ?1 - {day} AND m.until <= ?2 - {day} ORDER BY m.id",
                    crate::query::board_filter("m.")
                ))?
                .query_map(params![last, now], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            for id in &due {
                apply_one(&tx, MessageId(*id), &Action::SetFlagged(false))?;
            }
            taken = due.len();
        }
        let checked = last.map_or(now, |l| l.max(now));
        tx.prepare_cached(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        )?
        .execute(params![BOARD_CHECKED_AT, checked.to_string()])?;
        tx.commit()?;
        crate::note_write(&self.longest_write, started);
        Ok(taken)
    }

    /// Puts the message away (as [`apply_action`](Store::apply_action)
    /// would) only if it is in the inbox right now, deciding and writing
    /// in one transaction, so a move made meanwhile (by a sync or another
    /// device's action) is never overwritten. Returns the row as it was
    /// just before, or `None` when the message is not in the inbox or not
    /// stored, and then nothing changes.
    pub fn put_away_if_in_inbox(&mut self, message: MessageId) -> Result<Option<crate::MessageRow>> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let started = std::time::Instant::now();
        let Some(row) = crate::query::row_in(&tx, message)? else {
            return Ok(None);
        };
        if row.role != Some(Role::Inbox) {
            return Ok(None);
        }
        apply_one(&tx, message, &Action::Dismiss)?;
        tx.commit()?;
        crate::note_write(&self.longest_write, started);
        Ok(Some(row))
    }

    /// The oldest queued action that may be sent at `now` (one whose retry
    /// time has come, with no earlier action for its message still
    /// queued), or `None`. It stays queued until
    /// [`complete_operation`](Store::complete_operation) or
    /// [`fail_operation`](Store::fail_operation); if the process dies while
    /// sending, it is sent again, which the backends' idempotent `apply`
    /// makes safe.
    pub fn next_operation(&self, now: Timestamp) -> Result<Option<PendingOperation>> {
        self.conn
            .prepare_cached(&format!(
                "SELECT {OP_COLUMNS} FROM pending_ops o WHERE not_before <= ?1 AND {FIRST_FOR_MESSAGE}
                 ORDER BY id LIMIT 1"
            ))?
            .query_row([now], op_row)
            .optional()?
            .map(op_from)
            .transpose()
    }

    /// Like [`next_operation`](Store::next_operation), for one account and
    /// only among operations queued after `after`: a sync walks the queue in
    /// order with it, so an action it leaves queued (failed, or skipped)
    /// never hides the ones behind it, an action superseded meanwhile is
    /// not offered, and one queued meanwhile still is. An action is never
    /// offered while an earlier one for the same message is still queued,
    /// whether that one is waiting for its retry time or was left queued
    /// earlier in this walk: Trash never overtakes a Junk in backoff.
    pub fn next_operation_for(
        &self,
        account: AccountId,
        now: Timestamp,
        after: Option<OperationId>,
    ) -> Result<Option<PendingOperation>> {
        self.conn
            .prepare_cached(&format!(
                "SELECT {OP_COLUMNS} FROM pending_ops o WHERE account_id = ?1 AND not_before <= ?2 AND id > ?3
                 AND {FIRST_FOR_MESSAGE} ORDER BY id LIMIT 1"
            ))?
            .query_row(params![account.0, now, after.map_or(0, |o| o.0)], op_row)
            .optional()?
            .map(op_from)
            .transpose()
    }

    /// Every queued action, oldest first, e.g. to show which are failing.
    pub fn pending_operations(&self) -> Result<Vec<PendingOperation>> {
        let mut stmt = self
            .conn
            .prepare_cached(&format!("SELECT {OP_COLUMNS} FROM pending_ops ORDER BY id"))?;
        let rows = stmt.query_map([], op_row)?;
        rows.map(|r| op_from(r?)).collect()
    }

    /// The server confirmed the operation: drop it from the queue. Only that
    /// operation: one the owner queued for the same message while it was
    /// being sent has its own id and stays queued. Unknown ids (an operation
    /// superseded while it was being sent) are ignored.
    pub fn complete_operation(&mut self, id: OperationId) -> Result<()> {
        self.conn
            .prepare_cached("DELETE FROM pending_ops WHERE id = ?1")?
            .execute([id.0])?;
        Ok(())
    }

    /// Sending the operation failed. With `retry_at`, it stays queued and is
    /// offered again from that time, with its attempt count raised; the new
    /// count is returned so the caller can apply its own limit. With `None`
    /// it is given up and removed: the local copy keeps the action's effect
    /// until the next sync of that message shows the server's state.
    pub fn fail_operation(
        &mut self,
        id: OperationId,
        error: &str,
        retry_at: Option<Timestamp>,
    ) -> Result<u32> {
        match retry_at {
            Some(at) => {
                let attempts: Option<i64> = self
                    .conn
                    .prepare_cached(
                        "UPDATE pending_ops SET attempts = attempts + 1, not_before = ?2, last_error = ?3
                         WHERE id = ?1 RETURNING attempts",
                    )?
                    .query_row(params![id.0, at, error], |r| r.get(0))
                    .optional()?;
                Ok(attempts.map_or(0, |a| u32::try_from(a).unwrap_or(u32::MAX)))
            }
            None => {
                let attempts: Option<i64> = self
                    .conn
                    .prepare_cached("DELETE FROM pending_ops WHERE id = ?1 RETURNING attempts + 1")?
                    .query_row([id.0], |r| r.get(0))
                    .optional()?;
                Ok(attempts.map_or(0, |a| u32::try_from(a).unwrap_or(u32::MAX)))
            }
        }
    }

    /// The server refused the operation (it answered, and said no to this
    /// action for this message): like [`fail_operation`](Store::fail_operation)
    /// with a retry time, and also counted as a refusal. Returns the
    /// refusals so far, so the caller can give up after a few.
    pub fn refuse_operation(&mut self, id: OperationId, error: &str, retry_at: Timestamp) -> Result<u32> {
        let refusals: Option<i64> = self
            .conn
            .prepare_cached(
                "UPDATE pending_ops SET attempts = attempts + 1, refusals = refusals + 1, not_before = ?2,
                 last_error = ?3 WHERE id = ?1 RETURNING refusals",
            )?
            .query_row(params![id.0, retry_at, error], |r| r.get(0))
            .optional()?;
        Ok(refusals.map_or(0, |a| u32::try_from(a).unwrap_or(u32::MAX)))
    }

    /// How many actions are queued, ready or waiting for a retry.
    pub fn pending_operation_count(&self) -> Result<u64> {
        let n: i64 = self
            .conn
            .query_row("SELECT count(*) FROM pending_ops", [], |r| r.get(0))?;
        Ok(n as u64)
    }
}
