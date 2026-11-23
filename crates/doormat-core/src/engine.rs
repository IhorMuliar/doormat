//! The sync engine: moves one account's mail between a [`Backend`] and the
//! [`Store`].
//!
//! A pass ([`AccountSync::pass`]) runs three steps in order:
//!
//! 1. **Push**: send queued local actions. Done first so the pull that
//!    follows reads a server that already has them.
//! 2. **Mailboxes**: refresh the mailbox list (and with it the roles that
//!    decide which list a message is in).
//! 3. **Pull**: follow the change feed from the stored cursor until the
//!    server has nothing more.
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
//! - An action leaves the queue only when the server confirmed it (or
//!   reported the message gone). A crash between the server's answer and
//!   the queue update sends it again, which `Backend::apply` makes safe.
//! - An action queued while a page is in flight is re-applied by the store
//!   on top of that page's upsert, so the screen never reverts.
//! - A listed message that cannot be fetched in a usable form is recorded
//!   in the page's transaction and retried on every pass (see
//!   `Store::unfetched`), instead of stalling the feed or being dropped.
//! - An expired cursor starts a relisting whose progress is stored with each
//!   page; local messages the full listing did not name are removed only
//!   after the server confirms, message by message, that it no longer has
//!   them, and never while an action for them is queued.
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
use std::time::{Duration, Instant};

use doormat_model::{Backend, BackendError, FetchedMessage, Link, RemoteId, Timestamp};
use doormat_store::{AccountId, Body, PendingOperation, Store, StoreError};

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
}

impl Default for SyncOptions {
    fn default() -> Self {
        SyncOptions {
            fetch_batch: 100,
            retry_base: Duration::from_secs(30),
            retry_max: Duration::from_secs(3600),
            clock: system_now,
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
    /// Queued actions whose message the server no longer has; done.
    pub actions_gone: u64,
    /// Queued actions the server refused for now; retried later.
    pub actions_deferred: u64,
    /// Pages of changes committed.
    pub pages: u64,
    /// The cursor had expired and the account was listed again in full.
    pub relisted: bool,
    /// Listed messages that could not be fetched in this pass; kept for
    /// retry (see `Store::unfetched`).
    pub unfetched: u64,
    /// Wall time of the pass (or step).
    pub duration: Duration,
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
    /// Wall time of the verify pass.
    pub duration: Duration,
}

/// A failed sync step.
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Backend(#[from] BackendError),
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
}

impl Prepared {
    fn new(mut message: FetchedMessage, keep_originals: bool) -> Self {
        let r = doormat_text::readable(message.text_plain.as_deref(), message.html.as_deref());
        if !keep_originals {
            message.html = None;
            message.text_plain = None;
        }
        Prepared {
            message,
            links: r
                .links
                .into_iter()
                .map(|l| Link {
                    start: l.start,
                    end: l.end,
                    url: l.url,
                })
                .collect(),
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

/// How many times one pass may start a relisting. A server that expires a
/// fresh listing's cursor again and again is broken, not slow.
const MAX_RELISTS: u32 = 2;

/// One account's sync, over a borrowed store connection and backend.
pub struct AccountSync<'a, B: Backend> {
    store: &'a mut Store,
    account: AccountId,
    backend: &'a B,
    options: &'a SyncOptions,
}

impl<'a, B: Backend> AccountSync<'a, B> {
    /// A sync of `account` through `backend`, writing to `store`.
    pub fn new(store: &'a mut Store, account: AccountId, backend: &'a B, options: &'a SyncOptions) -> Self {
        AccountSync {
            store,
            account,
            backend,
            options,
        }
    }

    /// One full pass: push, mailboxes, pull (see the module docs). Stops at
    /// the first error; everything committed before it stays, and the next
    /// pass continues from there.
    pub async fn pass(&mut self) -> SyncResult<PassReport> {
        let started = Instant::now();
        let mut report = PassReport::default();
        self.push(&mut report).await?;
        self.refresh_mailboxes().await?;
        self.pull(&mut report).await?;
        report.duration = started.elapsed();
        Ok(report)
    }

    /// Sends the account's queued actions whose time has come.
    ///
    /// - Confirmed, or the message is gone (`NotFound`): the action is done.
    /// - `Network` or `RateLimited`: rescheduled with backoff, and the step
    ///   stops with the error, since the server is unreachable or wants less
    ///   traffic.
    /// - `Auth` or `Config`: the step stops with the error and the action
    ///   stays as it was; only the owner can fix that.
    /// - Anything else (the server refused this one action): rescheduled
    ///   with backoff, and the next action is tried. An action is never
    ///   given up on: its effect stays on screen and it is retried until the
    ///   server takes it, with the last error kept for display.
    pub async fn push(&mut self, report: &mut PassReport) -> SyncResult<()> {
        let now = (self.options.clock)();
        let mut tried = HashSet::new();
        while let Some(op) = self.store.next_operation_for(self.account, now)? {
            // A deferred action is scheduled after `now` and not offered
            // again; this only guards against a clock that runs backwards.
            if !tried.insert(op.id) {
                break;
            }
            match self.backend.apply(&op.remote_id, &op.action).await {
                Ok(()) => {
                    self.store.complete_operation(op.id)?;
                    report.actions_sent += 1;
                }
                Err(BackendError::NotFound(_)) => {
                    self.store.complete_operation(op.id)?;
                    report.actions_gone += 1;
                }
                Err(e @ (BackendError::Network(_) | BackendError::RateLimited)) => {
                    self.defer(&op, &e, now)?;
                    return Err(e.into());
                }
                Err(e @ (BackendError::Auth(_) | BackendError::Config(_))) => return Err(e.into()),
                Err(e) => {
                    self.defer(&op, &e, now)?;
                    report.actions_deferred += 1;
                }
            }
        }
        Ok(())
    }

    fn defer(&mut self, op: &PendingOperation, error: &BackendError, now: Timestamp) -> SyncResult<()> {
        let base = self.options.retry_base.as_secs().max(1);
        let max = self.options.retry_max.as_secs().max(base);
        let wait = base.saturating_mul(1u64 << op.attempts.min(20)).min(max);
        let at = now.saturating_add(i64::try_from(wait).unwrap_or(i64::MAX));
        self.store.fail_operation(op.id, &error.to_string(), Some(at))?;
        Ok(())
    }

    /// Replaces the stored mailbox list with the server's.
    pub async fn refresh_mailboxes(&mut self) -> SyncResult<()> {
        let mailboxes = self.backend.mailboxes().await?;
        self.store.set_mailboxes(self.account, &mailboxes)?;
        Ok(())
    }

    /// Follows the change feed from the stored cursor until `has_more` is
    /// false, one transaction per page; retries earlier unfetched messages
    /// first; handles an expired cursor by relisting (see the module docs).
    pub async fn pull(&mut self, report: &mut PassReport) -> SyncResult<()> {
        let started = Instant::now();
        self.retry_unfetched(report).await?;
        let mut relists = 0;
        loop {
            let account = self
                .store
                .account(self.account)?
                .ok_or(StoreError::UnknownAccount(self.account))?;
            report.relisted |= account.relisting;
            let cursor = account.cursor;
            let changes = match self.backend.changes(cursor.as_ref()).await {
                Ok(c) => c,
                Err(BackendError::CursorExpired) if cursor.is_some() && relists < MAX_RELISTS => {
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

            let fetched = self.fetch(&changes.upserted).await?;
            let mut batch = self.store.begin_sync(self.account)?;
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
            }
            batch.set_cursor(Some(&changes.cursor))?;
            batch.commit()?;
            report.pages += 1;

            if !changes.has_more {
                break;
            }
            let idle = changes.upserted.is_empty() && changes.removed.is_empty();
            if idle && cursor.as_ref() == Some(&changes.cursor) {
                return Err(BackendError::Protocol(
                    "the server reports more changes but its cursor does not move".into(),
                )
                .into());
            }
        }
        if self
            .store
            .account(self.account)?
            .is_some_and(|a| a.relisting)
        {
            self.finish_relist(report).await?;
        }
        report.duration = started.elapsed();
        Ok(())
    }

    /// The end of a relisting: local messages the listing did not name are
    /// asked for directly. What the server still returns is stored again
    /// and kept; the rest is removed. Messages with a queued action are not
    /// candidates at all. Each batch commits on its own and is marked, so a
    /// crash here only repeats the unfinished part.
    async fn finish_relist(&mut self, report: &mut PassReport) -> SyncResult<()> {
        let unseen = self.store.relist_unseen(self.account)?;
        for chunk in unseen.chunks(self.options.fetch_batch.max(1)) {
            let fetched = self.fetch(chunk).await?;
            let present: HashSet<&str> = fetched
                .ok
                .iter()
                .map(|p| p.message.remote_id.as_str())
                .chain(fetched.failed.iter().map(|(id, _)| id.as_str()))
                .collect();
            let gone: Vec<RemoteId> = chunk
                .iter()
                .filter(|id| !present.contains(id.as_str()))
                .cloned()
                .collect();
            let mut batch = self.store.begin_sync(self.account)?;
            for p in &fetched.ok {
                batch.upsert(&p.message, &p.body())?;
                report.updated += 1;
            }
            let mut listed: Vec<RemoteId> = present.iter().map(|s| (*s).to_owned()).collect();
            listed.sort();
            batch.mark_listed(&listed)?;
            report.removed += batch.remove(&gone)? as u64;
            batch.commit()?;
        }
        let mut batch = self.store.begin_sync(self.account)?;
        batch.finish_relist()?;
        batch.commit()?;
        Ok(())
    }

    /// Fetches messages recorded as unfetched by earlier passes: stored
    /// when they come back, forgotten when the server no longer has them.
    async fn retry_unfetched(&mut self, report: &mut PassReport) -> SyncResult<()> {
        let ids: Vec<RemoteId> = self
            .store
            .unfetched(self.account)?
            .into_iter()
            .map(|(id, _, _)| id)
            .collect();
        for chunk in ids.chunks(self.options.fetch_batch.max(1)) {
            let fetched = self.fetch(chunk).await?;
            let answered: HashSet<&str> = fetched
                .ok
                .iter()
                .map(|p| p.message.remote_id.as_str())
                .chain(fetched.failed.iter().map(|(id, _)| id.as_str()))
                .collect();
            let gone: Vec<RemoteId> = chunk
                .iter()
                .filter(|id| !answered.contains(id.as_str()))
                .cloned()
                .collect();
            let mut batch = self.store.begin_sync(self.account)?;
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
            batch.forget_unfetched(&gone)?;
            batch.commit()?;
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
        let mut out = Fetched::default();
        for chunk in ids.chunks(self.options.fetch_batch.max(1)) {
            match self.backend.fetch(chunk).await {
                Ok(messages) => out
                    .ok
                    .extend(messages.into_iter().map(|m| Prepared::new(m, keep))),
                Err(BackendError::Protocol(_)) if chunk.len() > 1 => {
                    for id in chunk {
                        match self.backend.fetch(std::slice::from_ref(id)).await {
                            Ok(messages) => out
                                .ok
                                .extend(messages.into_iter().map(|m| Prepared::new(m, keep))),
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

    /// The safety net against any server quirk: lists every message on the
    /// server from scratch (ids only), compares with the store, fetches what
    /// is missing and removes what is gone, and reports the counts.
    ///
    /// It never reads or writes the stored change cursor, so the next
    /// incremental pass continues exactly where it would have: whatever
    /// verify stored early is upserted again by the feed, and nothing it
    /// removes can come back (servers do not reuse ids). A local message
    /// the listing does not contain is removed only after the server, asked
    /// for it by id, does not return it, which also protects against a
    /// concurrent sync that stored a message after the listing was read.
    /// Messages with a queued action are kept.
    pub async fn verify(&mut self) -> SyncResult<VerifyReport> {
        let started = Instant::now();
        let mut report = VerifyReport::default();
        let mut server: HashSet<RemoteId> = HashSet::new();
        let mut cursor = None;
        loop {
            let c = self.backend.changes(cursor.as_ref()).await?;
            for id in &c.removed {
                server.remove(id);
            }
            server.extend(c.upserted);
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
        let mut missing: Vec<RemoteId> = server
            .iter()
            .filter(|id| !local_set.contains(id.as_str()))
            .cloned()
            .collect();
        missing.sort();
        let pending = self.store.pending_remote_ids(self.account)?;
        let mut extra = Vec::new();
        for id in local.iter().filter(|id| !server.contains(*id)) {
            if pending.contains(id) {
                report.kept_pending += 1;
            } else {
                extra.push(id.clone());
            }
        }

        for chunk in missing.chunks(self.options.fetch_batch.max(1)) {
            let fetched = self.fetch(chunk).await?;
            let mut batch = self.store.begin_sync(self.account)?;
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
        }

        for chunk in extra.chunks(self.options.fetch_batch.max(1)) {
            let fetched = self.fetch(chunk).await?;
            let present: HashSet<&str> = fetched
                .ok
                .iter()
                .map(|p| p.message.remote_id.as_str())
                .chain(fetched.failed.iter().map(|(id, _)| id.as_str()))
                .collect();
            let gone: Vec<RemoteId> = chunk
                .iter()
                .filter(|id| !present.contains(id.as_str()))
                .cloned()
                .collect();
            let mut batch = self.store.begin_sync(self.account)?;
            for p in &fetched.ok {
                batch.upsert(&p.message, &p.body())?;
            }
            report.confirmed += present.len() as u64;
            report.removed += batch.remove(&gone)? as u64;
            batch.commit()?;
        }
        report.duration = started.elapsed();
        Ok(report)
    }
}
