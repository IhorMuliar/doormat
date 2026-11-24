//! The outbox: mail to send and unsubscribes to make, each held for the
//! take-back window and then carried out by the sync side, never twice.
//!
//! An entry moves `Queued` → `Sending` → `Sent`, or ends `Failed` or
//! `Cancelled`. `Sending` is written (and committed) before the request
//! leaves, so after a crash, a timeout or any answer that does not say
//! whether the message went, the entry is still `Sending`: the sender then
//! asks the server (`Backend::find_sent`) before it may send again.

use doormat_model::Timestamp;

use crate::{AccountId, Result, Store, StoreError};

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
}

/// How an attempt ended (see [`Store::finish_outgoing`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboxOutcome<'a> {
    /// The server has it (for a send, `remote_id` is its copy's id).
    Sent { remote_id: Option<&'a str> },
    /// No answer, or one that does not say whether it went: the entry stays
    /// `Sending` and is offered again from `retry_at`.
    Unknown { error: &'a str, retry_at: Timestamp },
    /// The server answered that it did not take it (nothing was sent):
    /// back to `Queued`, offered again from `retry_at`.
    Refused { error: &'a str, retry_at: Timestamp },
    /// Given up: `Failed`, never offered again.
    GaveUp { error: &'a str },
}

impl Store {
    /// Queues an entry for `account`, to be carried out from `not_before`
    /// (now plus the take-back window). Returns its id.
    pub fn queue_outgoing(
        &mut self,
        account: AccountId,
        kind: OutboxKind,
        payload: &str,
        message_id: Option<&str>,
        not_before: Timestamp,
    ) -> Result<OutboxId> {
        // CONTRACT STUB (store)
        let _ = (account, kind, payload, message_id, not_before);
        Err(StoreError::NotBuilt("queue_outgoing"))
    }

    /// Takes a queued entry back: `Cancelled`, and true. False, with
    /// nothing changed, once it is `Sending` or later (or unknown): it may
    /// be on its way, so the window says it could not be taken back.
    pub fn cancel_outgoing(&mut self, id: OutboxId) -> Result<bool> {
        // CONTRACT STUB (store)
        let _ = id;
        Err(StoreError::NotBuilt("cancel_outgoing"))
    }

    /// The oldest entry of `account` due at `now` (`Queued` or `Sending`,
    /// `not_before <= now`), or `None`. Its `state` tells the sender
    /// whether an earlier attempt may have reached the server.
    pub fn next_outgoing(&self, account: AccountId, now: Timestamp) -> Result<Option<OutboxEntry>> {
        // CONTRACT STUB (store)
        let _ = (account, now);
        Ok(None)
    }

    /// The earliest `not_before` of any `Queued` or `Sending` entry, so the
    /// sync loop knows when to wake for it.
    pub fn next_outgoing_time(&self) -> Result<Option<Timestamp>> {
        // CONTRACT STUB (store)
        Ok(None)
    }

    /// Starts an attempt: a `Queued` or `Sending` entry becomes `Sending`
    /// with one more attempt, committed before the caller sends. False when
    /// it is cancelled, finished or gone: then do nothing.
    pub fn start_outgoing(&mut self, id: OutboxId) -> Result<bool> {
        // CONTRACT STUB (store)
        let _ = id;
        Err(StoreError::NotBuilt("start_outgoing"))
    }

    /// Records how an attempt ended (see [`OutboxOutcome`]).
    pub fn finish_outgoing(&mut self, id: OutboxId, outcome: OutboxOutcome<'_>) -> Result<()> {
        // CONTRACT STUB (store)
        let _ = (id, outcome);
        Err(StoreError::NotBuilt("finish_outgoing"))
    }

    /// One entry, or `None` when there is no such id (any more).
    pub fn outgoing(&self, id: OutboxId) -> Result<Option<OutboxEntry>> {
        // CONTRACT STUB (store)
        let _ = id;
        Ok(None)
    }

    /// Every entry kept, oldest first (finished ones are pruned some days
    /// after they finish).
    pub fn outbox(&self) -> Result<Vec<OutboxEntry>> {
        // CONTRACT STUB (store)
        Ok(Vec::new())
    }
}
