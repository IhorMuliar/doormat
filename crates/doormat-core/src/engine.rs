//! The sync engine: moves one account's mail between a [`Backend`] and the
//! [`Store`].
//!
//! A pass ([`AccountSync::pass`]) runs four steps in order:
//!
//! 1. **Push**: send queued local actions, then the outbox entries whose
//!    take-back window is over (see [`AccountSync::send_outbox`]: never a
//!    message twice). Done first so the pull that follows reads a server
//!    that already has them, the sent copy in Sent included.
//! 2. **Mailboxes**: refresh the mailbox list (and with it the roles that
//!    decide which list a message is in).
//! 3. **Pull**: follow the change feed from the stored cursor until the
//!    server has nothing more, or until the pass's pull budget is spent
//!    (`PassReport::more`; the next pass goes on from the stored cursor).
//! 4. **Retry**: fetch messages earlier passes could not fetch. Last, so a
//!    message that keeps failing never delays new mail, and its failure
//!    does not fail the pass.
//!
//! # New mail
//!
//! The store records every message it stores for the first time as an
//! arrival, in the same transaction (`SyncBatch::upsert`), whichever step
//! stores it; the sync loop announces those still worth it. The engine
//! takes no part in deciding what is new.
//!
//! # One syncer per database
//!
//! The engine assumes it is the only writer of server state for the
//! account; the facade guarantees it with a lock file shared by every
//! process. As a second line of defence every write of fetched data checks
//! the account's write generation (`Store::sync_generation`), and every page
//! the cursor it was pulled from: if anything else wrote meanwhile, the
//! fetched data is discarded and fetched again, never written over newer
//! state.
//!
//! # Why a crash cannot lose mail or an action
//!
//! - Each page of changes is fetched and converted in memory first, then
//!   written in **one** store transaction together with its removals and
//!   the cursor that follows it. A crash before the commit leaves the store
//!   at the previous page's cursor, so the page is read again; a crash after
//!   it never re-reads a committed page. No transaction is ever open across
//!   an `.await`, so the window's own writes (a dismiss) are never blocked
//!   behind network I/O.
//! - An action leaves the queue only when the server confirmed it (or the
//!   server reported the message gone and a fetch by id confirmed it). A
//!   crash between the server's answer and the queue update sends it again,
//!   which `Backend::apply` makes safe. Completing an action clears only that
//!   action: one the owner queued for the same message meanwhile is sent
//!   after it.
//! - An action queued while a page is in flight is re-applied by the store
//!   on top of that page's upsert, so the screen never reverts.
//! - A listed message that cannot be fetched in a usable form, or a local
//!   message whose existence could not be confirmed, is recorded with its
//!   page and retried on every pass (see `Store::unfetched`), instead of
//!   stalling the feed, being dropped, or being counted as checked.
//! - An expired cursor starts a relisting whose progress is stored with each
//!   page; local messages the full listing did not name are removed only
//!   after the server, asked for each by id, does not return it, and never
//!   while an action for them is queued.
//! - A full listing can still skip a message if the server deletes mail
//!   while it pages (an offset-like page token moves past one). So when a
//!   full listing ends (the first sync, or a relisting), the pull at once
//!   runs [`AccountSync::verify`]'s id-only comparison and fetches whatever
//!   the store lacks. The need for it is stored with the listing's first
//!   page (`Account::verify_due`) and cleared only once it ran to the end,
//!   so a crash or an error in between makes the next pass run it.
//!
//! # Where the store lives
//!
//! The engine borrows a `&mut Store` (one synchronous rusqlite connection)
//! for the whole pass and only touches it between awaits, in short
//! synchronous sections. The facade gives the engine its own connection,
//! separate from the one the window reads and writes through; SQLite's WAL
//! lets the window read while a page commits, and a window write waits at
//! most for one page's commit.

use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

mod send;
pub use send::{OUTBOX_RETRY_MAX, OUTBOX_RETRY_MIN, MAY_NOT_HAVE_BEEN_SENT, SendFailure, UNSURE_FOR, UNSURE_GIVE_UP, classify_send_error};

use doormat_model::{AccountKind, Backend, BackendError, FetchedMessage, Link, RemoteId, Timestamp};
use doormat_store::{AccountId, Body, PendingOperation, Store, StoreError, SyncBatch};

/// How a sync behaves. [`SyncOptions::default`] is what the app uses.
#[derive(Debug, Clone)]
pub struct SyncOptions {
    /// Messages fetched per `Backend::fetch` call. Bounds the memory a page
    /// holds before its commit together with the backend's page size.
    pub fetch_batch: usize,
    /// The first retry of a failed action waits this long; each further
    /// failure doubles it, up to `retry_max`.
    pub retry_base: Duration,
    /// The longest wait between retries of a failed action.
    pub retry_max: Duration,
    /// The current time. Replaceable so tests can move time forward.
    pub clock: fn() -> Timestamp,
    /// How long one pass may keep pulling pages before it ends with
    /// [`PassReport::more`] set, so the caller can announce new mail and
    /// send queued actions before the next pass goes on. A first sync of a
    /// large Gmail mailbox, paced by Google's quota, takes hours.
    pub pull_budget: Duration,
    /// Where one-click unsubscribes may go. The default is the only one
    /// the app uses; tests reach a sink on the loopback address.
    pub unsubscribe: doormat_net::UnsubscribePolicy,
}

impl Default for SyncOptions {
    fn default() -> Self {
        SyncOptions {
            fetch_batch: 100,
            retry_base: Duration::from_secs(30),
            retry_max: Duration::from_secs(3600),
            clock: system_now,
            pull_budget: Duration::from_secs(60),
            unsubscribe: doormat_net::UnsubscribePolicy::default(),
        }
    }
}

/// Seconds since the Unix epoch, from the system clock.
pub fn system_now() -> Timestamp {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as Timestamp)
        .unwrap_or(0)
}

/// What one pass (or one of its steps) did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PassReport {
    /// Messages stored for the first time.
    pub added: u64,
    /// Messages already stored and written again with the server's state.
    pub updated: u64,
    /// Messages removed because the server no longer has them.
    pub removed: u64,
    /// Queued actions the server confirmed.
    pub actions_sent: u64,
    /// Queued actions whose message the server no longer has; done, and
    /// the message removed locally.
    pub actions_gone: u64,
    /// Queued actions the server refused or did not answer; retried later.
    pub actions_deferred: u64,
    /// Queued actions dropped because the server refused them
    /// [`MAX_REFUSALS`] times: their message was fetched again, so what is
    /// shown is the server's state, not the action's effect.
    pub actions_refused: u64,
    /// A full listing ended in this pass and was checked against an
    /// id-only listing (see the module docs).
    pub verified: bool,
    /// Pages of changes committed.
    pub pages: u64,
    /// The cursor had expired and the account was listed again in full.
    pub relisted: bool,
    /// Listed messages that could not be fetched in this pass; kept for
    /// retry (see `Store::unfetched`).
    pub unfetched: u64,
    /// Local messages a relisting could not confirm or rule out because
    /// fetching them failed; kept, and retried like unfetched ones. A pass
    /// with any is not a clean one.
    pub unconfirmed: u64,
    /// Why the retry of earlier unfetched messages stopped, if it did. The
    /// pass itself still counts as done.
    pub retry_error: Option<String>,
    /// Wall time of the pass (or step).
    pub duration: Duration,
    /// The pull stopped at [`SyncOptions::pull_budget`] with pages still
    /// to come; everything pulled is committed, and the next pass goes on
    /// from there. Run another soon.
    pub more: bool,
    /// Outbox entries (sends and unsubscribes) carried out in this pass.
    pub outgoing_sent: u64,
    /// Outbox entries given up on in this pass (refused by the server).
    pub outgoing_failed: u64,
    /// Outbox entries tried and left for later (no answer, offline).
    pub outgoing_waiting: u64,
}

impl PassReport {
    /// True when nothing in the pass is left uncertain or failing.
    pub fn is_clean(&self) -> bool {
        self.unfetched == 0
            && self.unconfirmed == 0
            && self.actions_deferred == 0
            && self.actions_refused == 0
            && self.retry_error.is_none()
    }
}

/// What [`AccountSync::verify`] found and repaired.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VerifyReport {
    /// Messages the server lists.
    pub server: u64,
    /// Messages the store held before the repair.
    pub local: u64,
    /// On the server, missing locally, now fetched and stored.
    pub fetched: u64,
    /// Stored locally, gone from the server, now removed.
    pub removed: u64,
    /// Stored locally and not in the listing, but the server still returns
    /// them when asked directly; kept and refreshed.
    pub confirmed: u64,
    /// Not on the server but kept because an action for them is queued.
    pub kept_pending: u64,
    /// Missing locally and not fetchable now; kept for retry.
    pub unfetched: u64,
    /// Stored locally, not in the listing, and the fetch that would have
    /// confirmed or ruled them out failed; kept for retry. A verify with any
    /// is not a clean one.
    pub unconfirmed: u64,
    /// Wall time of the verify pass.
    pub duration: Duration,
}

impl VerifyReport {
    /// True when every difference was resolved.
    pub fn is_clean(&self) -> bool {
        self.unfetched == 0 && self.unconfirmed == 0
    }
}

/// A failed sync step.
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Backend(#[from] BackendError),
    /// Something else kept writing this account's sync state while the
    /// step ran, so what it fetched could not be written safely. Only
    /// possible if a writer bypasses the facade's lock; retry later.
    #[error("another sync keeps writing this account; try again when it is done")]
    Concurrent,
}

impl SyncError {
    /// True when retrying without the owner's help cannot succeed: refused
    /// credentials or a wrongly set up account.
    pub fn needs_attention(&self) -> bool {
        matches!(
            self,
            SyncError::Backend(BackendError::Auth(_) | BackendError::Config(_))
        )
    }
}

/// The result of a sync step.
pub type SyncResult<T> = Result<T, SyncError>;

/// A message converted for the store, held until its page commits.
struct Prepared {
    message: FetchedMessage,
    text: String,
    preview: String,
    links: Vec<Link>,
    needs_original: bool,
    found: crate::reconvert::Found,
}

impl Prepared {
    /// `kind`: the account's, which decides how its junk headers read.
    fn new(mut message: FetchedMessage, keep_originals: bool, kind: AccountKind) -> Self {
        let r = crate::reconvert::current(message.text_plain.as_deref(), message.html.as_deref());
        if !keep_originals {
            message.html = None;
            message.text_plain = None;
        }
        let found = crate::reconvert::found(
            &message.subject,
            &r.text,
            message.received_at,
            &crate::reconvert::JunkHeaders::of(&message, kind),
        );
        Prepared {
            found,
            message,
            needs_original: r.needs_original,
            links: r.links,
            text: r.text,
            preview: r.preview,
        }
    }

    fn body(&self) -> Body<'_> {
        Body {
            text: &self.text,
            preview: Some(&self.preview),
            links: &self.links,
            html: self.message.html.as_deref(),
            text_plain: self.message.text_plain.as_deref(),
            needs_original: self.needs_original,
            code: self.found.code.as_deref(),
            until: self.found.until,
            junk_why: self.found.junk_why.as_deref(),
            unsubscribe: self.found.unsubscribe.as_deref(),
        }
    }
}

/// The result of fetching a set of ids: what came back, and what the server
/// would not deliver in a usable form (with the reason).
#[derive(Default)]
struct Fetched {
    ok: Vec<Prepared>,
    failed: Vec<(RemoteId, String)>,
}

impl Fetched {
    /// Ids of `asked` that neither came back nor failed: the server does not
    /// have them.
    fn gone(&self, asked: &[RemoteId]) -> Vec<RemoteId> {
        let answered: HashSet<&str> = self
            .ok
            .iter()
            .map(|p| p.message.remote_id.as_str())
            .chain(self.failed.iter().map(|(id, _)| id.as_str()))
            .collect();
        asked
            .iter()
            .filter(|id| !answered.contains(id.as_str()))
            .cloned()
            .collect()
    }
}

/// How the retry list marks a local message whose existence a relisting or
/// verify could not confirm (as opposed to one never fetched).
const UNCONFIRMED: &str = "could not confirm it still exists: ";

/// How many times one pass may start a relisting. A server that expires a
/// fresh listing's cursor again and again is broken, not slow.
const MAX_RELISTS: u32 = 2;

/// How often a step fetches again because another writer changed the
/// account between its fetch and its write, before giving up.
const MAX_STALE: u32 = 5;

/// How many actions in a row may go unanswered (network errors) before the
/// push stops: one may be a single message timing out, two in a row mean
/// the server is out of reach.
const MAX_NETWORK_FAILURES: u32 = 2;

/// How many times the server may refuse one action for one message
/// ([`BackendError::Refused`]: it answered, and said no, such as Gmail on a
/// label change to a draft) before the action is dropped and the message
/// fetched again. A refusal can be passing (a mailbox not created yet), so
/// the first ones are retried with backoff; one that keeps coming is not,
/// and retrying it forever would leave the screen showing an action that
/// never happens.
pub const MAX_REFUSALS: u32 = 3;

/// What became of one sent action, besides an error.
enum Sent {
    Done,
    /// The message is gone; this many local copies were removed (0 or 1).
    Gone(usize),
    /// Not taken this time, for this reason; retried later.
    Refused(String),
}

/// One account's sync, over a borrowed store connection and backend.
///
/// **The caller must hold the database's single-syncer lock** for as long
/// as it drives this, or be certain nothing else syncs the file. The
/// facade ([`crate::Doormat`]) takes the lock around every step it runs;
/// code that uses the engine directly (tests, tools) is on its own. The
/// generation and cursor checks below stop a stale write, but two
/// unlocked syncers can still undo each other's sends and repeat work.
pub struct AccountSync<'a, B: Backend> {
    store: &'a mut Store,
    account: AccountId,
    backend: &'a B,
    options: &'a SyncOptions,
    /// Where the outbox keeps the messages it sends (see
    /// [`AccountSync::with_outbox`]); without it the outbox is left alone.
    outbox: Option<&'a Path>,
    /// Set from elsewhere when the pull should end early (a file is
    /// wanted), as the pull budget would end it.
    interrupt: Option<&'a AtomicBool>,
}

impl<'a, B: Backend> AccountSync<'a, B> {
    /// A sync of `account` through `backend`, writing to `store`.
    pub fn new(store: &'a mut Store, account: AccountId, backend: &'a B, options: &'a SyncOptions) -> Self {
        AccountSync {
            store,
            account,
            backend,
            options,
            outbox: None,
            interrupt: None,
        }
    }

    /// Sends due outbox entries in every pass and flush (see
    /// [`send_outbox`](AccountSync::send_outbox)); `dir` holds the built
    /// messages (`<database>.outbox`).
    pub fn with_outbox(mut self, dir: &'a Path) -> Self {
        self.outbox = Some(dir);
        self
    }

    /// Ends the pull after the page in flight whenever `flag` is set, as the
    /// pull budget does (`PassReport::more`): something else is waiting
    /// for the sync thread.
    pub fn with_interrupt(mut self, flag: &'a AtomicBool) -> Self {
        self.interrupt = Some(flag);
        self
    }

    fn interrupted(&self) -> bool {
        self.interrupt.is_some_and(|f| f.load(Ordering::SeqCst))
    }

    /// One full pass: push, mailboxes, pull, retry (see the module docs).
    /// Stops at the first error of the first three; everything committed
    /// before it stays, and the next pass continues from there.
    pub async fn pass(&mut self) -> SyncResult<PassReport> {
        let started = Instant::now();
        let mut report = PassReport::default();
        // What earlier passes could not fetch; this pass's own failures wait
        // for the next one.
        let earlier: Vec<(RemoteId, String)> = self
            .store
            .unfetched(self.account)?
            .into_iter()
            .map(|(id, error, _)| (id, error))
            .collect();
        self.push(&mut report).await?;
        self.send_outbox(&mut report).await?;
        self.refresh_mailboxes().await?;
        self.pull(&mut report).await?;
        match self.retry_unfetched(&earlier, &mut report).await {
            Ok(()) => {}
            Err(SyncError::Backend(e)) => report.retry_error = Some(e.to_string()),
            Err(e) => return Err(e),
        }
        self.refresh_identities().await?;
        report.duration = started.elapsed();
        Ok(report)
    }

    /// Sends the account's queued actions whose time has come, oldest
    /// first, each exactly once per push.
    ///
    /// - Confirmed: the action is done.
    /// - `NotFound`: the message is asked for by id; if the server returns
    ///   nothing it is gone, and the message is removed locally with its
    ///   queued actions. If the server still returns it, the action is
    ///   retried later.
    /// - Whenever an action is rescheduled, the rest of its message's actions
    ///   wait for the next push, so a message's actions reach the server in
    ///   the order they were taken; other messages' actions are still sent.
    /// - `Network`: that action is rescheduled with backoff. Two unanswered
    ///   in a row (with no answer of any kind, a refusal included, in
    ///   between) stop the push with the error: the server is out of reach.
    /// - `RateLimited`: rescheduled, and the push stops at once.
    /// - `Auth` or `Config` (the account's credentials or set-up): the push
    ///   stops and the action stays as it was; only the owner can fix that.
    /// - `Refused` (the server said no to this action for this message):
    ///   rescheduled, and counted; the [`MAX_REFUSALS`]th refusal drops the
    ///   action and fetches the message again, so the screen returns to the
    ///   server's state, and the pass reports it (`actions_refused`).
    /// - Anything else (`Protocol`: the answer could not be understood):
    ///   rescheduled, and the rest of the queue and the pass go on.
    ///
    /// Apart from repeated refusals an action is never given up on: its
    /// effect stays on screen and it is retried until the server takes it,
    /// with the last error kept for display. Backoff counts from the moment
    /// the attempt failed. The store never offers an action while an
    /// earlier one for its message is still queued.
    pub async fn push(&mut self, report: &mut PassReport) -> SyncResult<()> {
        let mut after = None;
        let mut unanswered = 0;
        let mut waiting: HashSet<RemoteId> = HashSet::new();
        loop {
            let now = (self.options.clock)();
            let Some(op) = self.store.next_operation_for(self.account, now, after)? else {
                break;
            };
            after = Some(op.id);
            if waiting.contains(&op.remote_id) {
                continue;
            }
            let outcome = match self.backend.apply(&op.remote_id, &op.action).await {
                Ok(()) => Ok(Sent::Done),
                Err(BackendError::NotFound(_)) => self.confirm_gone(&op).await?,
                Err(e) => Err(e),
            };
            match outcome {
                Ok(Sent::Done) => {
                    self.store.complete_operation(op.id)?;
                    report.actions_sent += 1;
                    unanswered = 0;
                }
                Ok(Sent::Gone(removed)) => {
                    report.actions_gone += 1;
                    report.removed += removed as u64;
                    unanswered = 0;
                }
                Ok(Sent::Refused(why)) => {
                    self.defer(&op, &why)?;
                    report.actions_deferred += 1;
                    waiting.insert(op.remote_id.clone());
                    unanswered = 0;
                }
                Err(e @ BackendError::Network(_)) => {
                    self.defer(&op, &e.to_string())?;
                    report.actions_deferred += 1;
                    waiting.insert(op.remote_id.clone());
                    unanswered += 1;
                    if unanswered >= MAX_NETWORK_FAILURES {
                        return Err(e.into());
                    }
                }
                Err(e @ BackendError::RateLimited) => {
                    self.defer(&op, &e.to_string())?;
                    report.actions_deferred += 1;
                    return Err(e.into());
                }
                Err(e @ (BackendError::Auth(_) | BackendError::Config(_))) => return Err(e.into()),
                Err(e @ BackendError::Refused(_)) => {
                    let refusals = self.store.refuse_operation(op.id, &e.to_string(), self.retry_at(&op))?;
                    unanswered = 0;
                    waiting.insert(op.remote_id.clone());
                    if refusals >= MAX_REFUSALS {
                        self.store.complete_operation(op.id)?;
                        self.refetch(&op.remote_id).await?;
                        report.actions_refused += 1;
                    } else {
                        report.actions_deferred += 1;
                    }
                }
                // The server answered, if only with something unexpected.
                Err(e) => {
                    self.defer(&op, &e.to_string())?;
                    report.actions_deferred += 1;
                    waiting.insert(op.remote_id.clone());
                    unanswered = 0;
                }
            }
        }
        Ok(())
    }

    /// After `NotFound` for an action: asks for the message by id. Nothing
    /// back means it is gone, and it is removed locally together with every
    /// action queued for it (there is nothing left to apply them to), so a
    /// message a relisting spared for its queued action cannot linger.
    /// The outer error is the store's; the inner one the fetch's.
    async fn confirm_gone(&mut self, op: &PendingOperation) -> SyncResult<Result<Sent, BackendError>> {
        let found = match self.backend.fetch(std::slice::from_ref(&op.remote_id)).await {
            Ok(found) => found,
            Err(e) => return Ok(Err(e)),
        };
        if !found.is_empty() {
            return Ok(Ok(Sent::Refused(
                "the server reported the message missing but still returns it".into(),
            )));
        }
        let mut batch = self.store.begin_sync(self.account)?;
        let removed = batch.remove(std::slice::from_ref(&op.remote_id))?;
        batch.commit()?;
        Ok(Ok(Sent::Gone(removed)))
    }

    /// When a failed action is next offered: the backoff after its
    /// attempts so far, counted from now.
    fn retry_at(&self, op: &PendingOperation) -> i64 {
        let base = self.options.retry_base.as_secs().max(1);
        let max = self.options.retry_max.as_secs().max(base);
        let wait = base.saturating_mul(1u64 << op.attempts.min(20)).min(max);
        let failed_at = (self.options.clock)();
        failed_at.saturating_add(i64::try_from(wait).unwrap_or(i64::MAX))
    }

    fn defer(&mut self, op: &PendingOperation, error: &str) -> SyncResult<()> {
        let at = self.retry_at(op);
        self.store.fail_operation(op.id, error, Some(at))?;
        Ok(())
    }

    /// After an action was dropped: the message as the server has it now,
    /// stored over the action's local effect (later actions still queued
    /// for it are applied again on top, as on every sync). Gone, it is
    /// removed; not fetchable now, it is recorded for the retry at the end
    /// of every pass, which stores it then.
    async fn refetch(&mut self, id: &RemoteId) -> SyncResult<()> {
        let ids = std::slice::from_ref(id);
        let fetched = match self.fetch(ids).await {
            Ok(f) => f,
            Err(SyncError::Backend(e)) => Fetched {
                ok: Vec::new(),
                failed: vec![(id.clone(), e.to_string())],
            },
            Err(e) => return Err(e),
        };
        let gone = fetched.gone(ids);
        let mut batch = self.store.begin_sync(self.account)?;
        for p in &fetched.ok {
            batch.upsert(&p.message, &p.body())?;
        }
        for (id, error) in &fetched.failed {
            batch.note_unfetched(id, error)?;
        }
        batch.remove(&gone)?;
        batch.commit()?;
        Ok(())
    }

    /// Replaces the stored mailbox list with the server's.
    pub async fn refresh_mailboxes(&mut self) -> SyncResult<()> {
        let mailboxes = self.backend.mailboxes().await?;
        self.store.set_mailboxes(self.account, &mailboxes)?;
        Ok(())
    }

    /// Starts a write of data fetched when the account's write generation
    /// was `generation`; `None` (and nothing written) if anything wrote to
    /// the account since, so the caller fetches again.
    fn begin_if_current(&mut self, generation: i64) -> SyncResult<Option<SyncBatch<'_>>> {
        let batch = self.store.begin_sync(self.account)?;
        if batch.generation()? == generation {
            Ok(Some(batch))
        } else {
            Ok(None)
        }
    }

    /// Follows the change feed from the stored cursor until `has_more` is
    /// false, one transaction per page; handles an expired cursor by
    /// relisting (see the module docs). A page is committed only if the
    /// stored cursor is still the one it was pulled from and nothing else
    /// wrote to the account meanwhile; otherwise it is dropped and the pull
    /// starts again from what is stored.
    pub async fn pull(&mut self, report: &mut PassReport) -> SyncResult<()> {
        let started = Instant::now();
        let mut relists = 0;
        let mut stale = 0;
        loop {
            let account = self
                .store
                .account(self.account)?
                .ok_or(StoreError::UnknownAccount(self.account))?;
            report.relisted |= account.relisting;
            let cursor = account.cursor;
            let generation = self.store.sync_generation(self.account)?;
            let changes = match self.backend.changes(cursor.as_ref()).await {
                Ok(c) => c,
                Err(BackendError::CursorExpired) if cursor.is_some() && relists < MAX_RELISTS => {
                    // The expired cursor must still be the stored one: if
                    // another writer moved on meanwhile, follow it instead
                    // of throwing its progress away.
                    let now_stored = self.store.account(self.account)?.and_then(|a| a.cursor);
                    if now_stored != cursor || self.store.sync_generation(self.account)? != generation {
                        stale += 1;
                        if stale > MAX_STALE {
                            return Err(SyncError::Concurrent);
                        }
                        continue;
                    }
                    self.store.begin_relist(self.account)?;
                    relists += 1;
                    report.relisted = true;
                    continue;
                }
                Err(BackendError::CursorExpired) => {
                    return Err(BackendError::Protocol(
                        "the server keeps expiring the cursor of a fresh full listing".into(),
                    )
                    .into());
                }
                Err(e) => return Err(e.into()),
            };

            // Listed messages already held are current (the backend reports
            // their changes as upserted), unless this is a relisting, which
            // may hold copies older than the listing.
            let to_fetch: Vec<RemoteId> = if changes.listed.is_empty() {
                changes.upserted.clone()
            } else {
                let held = if account.relisting {
                    HashSet::new()
                } else {
                    self.store.held_among(self.account, &changes.listed)?
                };
                let mut seen = HashSet::new();
                changes
                    .upserted
                    .iter()
                    .chain(changes.listed.iter().filter(|id| !held.contains(*id)))
                    .filter(|id| seen.insert(id.as_str()))
                    .cloned()
                    .collect()
            };
            let fetched = self.fetch(&to_fetch).await?;
            let mut batch = self.store.begin_sync(self.account)?;
            if batch.cursor()? != cursor || batch.generation()? != generation {
                drop(batch);
                stale += 1;
                if stale > MAX_STALE {
                    return Err(SyncError::Concurrent);
                }
                continue;
            }
            for p in &fetched.ok {
                if batch.upsert(&p.message, &p.body())?.created {
                    report.added += 1;
                } else {
                    report.updated += 1;
                }
            }
            for (id, error) in &fetched.failed {
                batch.note_unfetched(id, error)?;
            }
            report.unfetched += fetched.failed.len() as u64;
            report.removed += batch.remove(&changes.removed)? as u64;
            if account.relisting {
                batch.mark_listed(&changes.upserted)?;
                batch.mark_listed(&changes.listed)?;
            }
            if cursor.is_none() {
                // A full listing begins: it is checked once it ends.
                batch.set_verify_due()?;
            }
            batch.set_cursor(Some(&changes.cursor))?;
            batch.commit()?;
            report.pages += 1;

            if !changes.has_more {
                break;
            }
            if started.elapsed() >= self.options.pull_budget || self.interrupted() {
                report.more = true;
                break;
            }
            let idle = changes.upserted.is_empty() && changes.listed.is_empty() && changes.removed.is_empty();
            if idle && cursor.as_ref() == Some(&changes.cursor) {
                return Err(BackendError::Protocol(
                    "the server reports more changes but its cursor does not move".into(),
                )
                .into());
            }
        }
        // A relisting is finished only once its listing is complete; then,
        // like a first sync's, the listing is checked against an id-only
        // one, at once.
        if !report.more && self.store.account(self.account)?.is_some_and(|a| a.relisting) {
            self.finish_relist(report).await?;
        }
        if !report.more && self.store.account(self.account)?.is_some_and(|a| a.verify_due) {
            let mut check = VerifyReport::default();
            self.verify_listing(&mut check, true).await?;
            self.store.set_verify_due(self.account, false)?;
            report.added += check.fetched;
            report.removed += check.removed;
            report.unfetched += check.unfetched;
            report.unconfirmed += check.unconfirmed;
            report.verified = true;
        }
        report.duration = started.elapsed();
        Ok(())
    }

    /// The end of a relisting: local messages the listing did not name are
    /// asked for directly. What the server still returns is stored again
    /// and kept; what it does not return is removed; what could not be
    /// fetched is kept and recorded for retry, not counted as checked.
    /// Messages with a queued action are not candidates at all. Each batch
    /// commits on its own and is marked, so a crash here only repeats the
    /// unfinished part.
    async fn finish_relist(&mut self, report: &mut PassReport) -> SyncResult<()> {
        let unseen = self.store.relist_unseen(self.account)?;
        for chunk in unseen.chunks(self.options.fetch_batch.max(1)) {
            let mut stale = 0;
            loop {
                let generation = self.store.sync_generation(self.account)?;
                let fetched = self.fetch(chunk).await?;
                let gone = fetched.gone(chunk);
                let Some(mut batch) = self.begin_if_current(generation)? else {
                    stale += 1;
                    if stale > MAX_STALE {
                        return Err(SyncError::Concurrent);
                    }
                    continue;
                };
                let mut answered = Vec::new();
                for p in &fetched.ok {
                    batch.upsert(&p.message, &p.body())?;
                    answered.push(p.message.remote_id.clone());
                }
                for (id, error) in &fetched.failed {
                    batch.note_unfetched(id, &format!("{UNCONFIRMED}{error}"))?;
                    answered.push(id.clone());
                }
                report.updated += fetched.ok.len() as u64;
                report.unconfirmed += fetched.failed.len() as u64;
                batch.mark_listed(&answered)?;
                report.removed += batch.remove(&gone)? as u64;
                batch.commit()?;
                break;
            }
        }
        let mut batch = self.store.begin_sync(self.account)?;
        batch.finish_relist()?;
        batch.commit()?;
        Ok(())
    }

    /// Fetches `ids`, messages recorded as unfetched by earlier passes: stored
    /// when they come back, recorded again when they fail again. Those the
    /// server does not return are gone: forgotten, and removed locally if a
    /// copy is stored and no action is queued for it (a queued action is
    /// settled by its own `NotFound`).
    ///
    /// Each one that fails again is counted in the report, as unconfirmed
    /// if it was recorded by a relisting or verify that could not confirm
    /// it, as unfetched otherwise, so such a pass is never reported clean.
    async fn retry_unfetched(&mut self, earlier: &[(RemoteId, String)], report: &mut PassReport) -> SyncResult<()> {
        let unconfirmed: HashSet<&str> = earlier
            .iter()
            .filter(|(_, e)| e.starts_with(UNCONFIRMED))
            .map(|(id, _)| id.as_str())
            .collect();
        let ids: Vec<RemoteId> = earlier.iter().map(|(id, _)| id.clone()).collect();
        for chunk in ids.chunks(self.options.fetch_batch.max(1)) {
            let mut stale = 0;
            loop {
                let generation = self.store.sync_generation(self.account)?;
                let fetched = self.fetch(chunk).await?;
                let pending = self.store.pending_remote_ids(self.account)?;
                let gone = fetched.gone(chunk);
                let removable: Vec<RemoteId> = gone.iter().filter(|id| !pending.contains(*id)).cloned().collect();
                let Some(mut batch) = self.begin_if_current(generation)? else {
                    stale += 1;
                    if stale > MAX_STALE {
                        return Err(SyncError::Concurrent);
                    }
                    continue;
                };
                for p in &fetched.ok {
                    if batch.upsert(&p.message, &p.body())?.created {
                        report.added += 1;
                    } else {
                        report.updated += 1;
                    }
                }
                for (id, error) in &fetched.failed {
                    if unconfirmed.contains(id.as_str()) {
                        batch.note_unfetched(id, &format!("{UNCONFIRMED}{error}"))?;
                        report.unconfirmed += 1;
                    } else {
                        batch.note_unfetched(id, error)?;
                        report.unfetched += 1;
                    }
                }
                batch.forget_unfetched(&gone)?;
                report.removed += batch.remove(&removable)? as u64;
                batch.commit()?;
                break;
            }
        }
        Ok(())
    }

    /// Fetches and converts `ids` in batches of `fetch_batch`. Ids the
    /// server no longer has are simply absent. A batch the backend refuses
    /// as a `Protocol` error is retried one id at a time, so one bad message
    /// cannot hold back the rest; ids that still fail are returned in
    /// `failed`. Any other error ends the fetch.
    async fn fetch(&self, ids: &[RemoteId]) -> SyncResult<Fetched> {
        let keep = self.store.keep_original_bodies()?;
        let kind = self
            .store
            .account(self.account)?
            .map(|a| a.kind)
            .ok_or(StoreError::UnknownAccount(self.account))?;
        let mut out = Fetched::default();
        for chunk in ids.chunks(self.options.fetch_batch.max(1)) {
            match self.backend.fetch(chunk).await {
                Ok(messages) => out
                    .ok
                    .extend(messages.into_iter().map(|m| Prepared::new(m, keep, kind))),
                Err(BackendError::Protocol(_)) if chunk.len() > 1 => {
                    for id in chunk {
                        match self.backend.fetch(std::slice::from_ref(id)).await {
                            Ok(messages) => out
                                .ok
                                .extend(messages.into_iter().map(|m| Prepared::new(m, keep, kind))),
                            Err(BackendError::Protocol(e)) => out.failed.push((id.clone(), e)),
                            Err(e) => return Err(e.into()),
                        }
                    }
                }
                Err(BackendError::Protocol(e)) => {
                    out.failed.extend(chunk.iter().map(|id| (id.clone(), e.clone())));
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(out)
    }

    /// The safety net against any server quirk: refreshes the mailboxes,
    /// lists every message on the server from scratch (ids only), compares
    /// with the store, fetches what is missing and removes what is gone,
    /// and reports the counts.
    ///
    /// It never reads or writes the stored change cursor, so the next
    /// incremental pass continues exactly where it would have. Each batch
    /// it writes was fetched after the mailbox refresh and is written only
    /// if nothing else wrote to the account since its fetch. A local
    /// message the listing does not contain is removed only after the
    /// server, asked for it by id, does not return it; if that fetch fails
    /// the message is kept, recorded for retry and reported as unconfirmed.
    /// Messages with a queued action are kept.
    pub async fn verify(&mut self) -> SyncResult<VerifyReport> {
        let started = Instant::now();
        let mut report = VerifyReport::default();
        self.refresh_mailboxes().await?;
        self.verify_listing(&mut report, false).await?;
        report.duration = started.elapsed();
        Ok(report)
    }

    /// [`verify`](AccountSync::verify) without the mailbox refresh: what
    /// the pull runs when a full listing ends. The listing is of ids only
    /// (`Backend::changes` from scratch, never a fetch); only what differs
    /// is fetched. A cursor the server expires during it starts it again
    /// once. With `skip_recorded`, messages already in the retry list (see
    /// `Store::unfetched`) are left to the retry that ends every pass, so a
    /// pass neither fetches nor counts them twice.
    async fn verify_listing(&mut self, report: &mut VerifyReport, skip_recorded: bool) -> SyncResult<()> {
        let mut server: HashSet<RemoteId> = HashSet::new();
        let mut cursor = None;
        let mut restarted = false;
        loop {
            let c = match self.backend.changes(cursor.as_ref()).await {
                Ok(c) => c,
                Err(BackendError::CursorExpired) if cursor.is_some() && !restarted => {
                    restarted = true;
                    server.clear();
                    cursor = None;
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            for id in &c.removed {
                server.remove(id);
            }
            server.extend(c.upserted);
            server.extend(c.listed);
            if !c.has_more {
                break;
            }
            if cursor.as_ref() == Some(&c.cursor) {
                return Err(BackendError::Protocol(
                    "the server reports more changes but its cursor does not move".into(),
                )
                .into());
            }
            cursor = Some(c.cursor);
        }
        report.server = server.len() as u64;

        let local: Vec<RemoteId> = self.store.remote_ids(self.account)?;
        report.local = local.len() as u64;
        let local_set: HashSet<&str> = local.iter().map(String::as_str).collect();
        let recorded: HashSet<RemoteId> = if skip_recorded {
            self.store.unfetched(self.account)?.into_iter().map(|(id, _, _)| id).collect()
        } else {
            HashSet::new()
        };
        let mut missing: Vec<RemoteId> = server
            .iter()
            .filter(|id| !local_set.contains(id.as_str()) && !recorded.contains(*id))
            .cloned()
            .collect();
        missing.sort();
        let pending = self.store.pending_remote_ids(self.account)?;
        let mut extra = Vec::new();
        for id in local.iter().filter(|id| !server.contains(*id) && !recorded.contains(*id)) {
            if pending.contains(id) {
                report.kept_pending += 1;
            } else {
                extra.push(id.clone());
            }
        }

        for chunk in missing.chunks(self.options.fetch_batch.max(1)) {
            let mut stale = 0;
            loop {
                let generation = self.store.sync_generation(self.account)?;
                let fetched = self.fetch(chunk).await?;
                let Some(mut batch) = self.begin_if_current(generation)? else {
                    stale += 1;
                    if stale > MAX_STALE {
                        return Err(SyncError::Concurrent);
                    }
                    continue;
                };
                for p in &fetched.ok {
                    if batch.upsert(&p.message, &p.body())?.created {
                        report.fetched += 1;
                    }
                }
                for (id, error) in &fetched.failed {
                    batch.note_unfetched(id, error)?;
                }
                report.unfetched += fetched.failed.len() as u64;
                batch.commit()?;
                break;
            }
        }

        for chunk in extra.chunks(self.options.fetch_batch.max(1)) {
            let mut stale = 0;
            loop {
                let generation = self.store.sync_generation(self.account)?;
                let fetched = self.fetch(chunk).await?;
                let gone = fetched.gone(chunk);
                let Some(mut batch) = self.begin_if_current(generation)? else {
                    stale += 1;
                    if stale > MAX_STALE {
                        return Err(SyncError::Concurrent);
                    }
                    continue;
                };
                for p in &fetched.ok {
                    batch.upsert(&p.message, &p.body())?;
                }
                for (id, error) in &fetched.failed {
                    batch.note_unfetched(id, &format!("{UNCONFIRMED}{error}"))?;
                }
                report.confirmed += fetched.ok.len() as u64;
                report.unconfirmed += fetched.failed.len() as u64;
                report.removed += batch.remove(&gone)? as u64;
                batch.commit()?;
                break;
            }
        }
        Ok(())
    }
}
