//! [`Syncer`]: the sync side of the core. Its own SQLite connection, the
//! network runtime and the backends, owned by whichever thread syncs.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::Poll;

use doormat_jmap::{Credentials, JmapBackend};
use doormat_model::{AccountKind, Backend, BackendError, PushStream};
use doormat_store::{Account, AccountId, Store};
use tokio::runtime::Runtime;
use tokio::sync::Notify;

use crate::api::{
    AccountInfo, AccountSetup, Arrival, ErrorKind, MessageSummary, OutcomeError, SyncOutcome, VerifyOutcome,
};
use crate::engine::{AccountSync, PassReport, SyncError, SyncOptions};
use crate::facade::{CoreError, CoreResult, SecretSource};
use crate::local::{Local, WindowMark, account_infos};
use crate::secrets::{Secret, SecretStore};

/// How old new mail may be and still be announced: 12 hours. Mail that
/// arrived while the app was not running (or the Mac slept) is announced
/// on the first pass after, as one batch, if it is still unseen in the
/// inbox and no older than this; older mail waits in the list. It also
/// keeps an import of old mail (another client appending a mailbox) from
/// firing.
pub const ANNOUNCE_WINDOW: std::time::Duration = std::time::Duration::from_secs(12 * 3600);

/// How long a recorded arrival is kept, counted from when it was recorded:
/// long enough to outlast [`ANNOUNCE_WINDOW`], after which it could not be
/// announced anyway, so the table stays small whatever the mail's dates.
pub const ARRIVAL_MEMORY: std::time::Duration = std::time::Duration::from_secs(24 * 3600);

/// JMAP listing page size the app uses. A page commits in one transaction
/// with its cursor, so this bounds how long a sync holds the write lock and
/// so how long a window action can wait: on 1,500 public messages, 200 per
/// page held it up to 139 ms, 50 up to 49 ms, 25 up to 32 ms (one large
/// message alone takes about that; tests/write_lock.rs). It also bounds what
/// a page holds in memory before its commit.
const JMAP_PAGE: usize = 25;

/// Makes the backend for an account. The sync side is generic over it so
/// that tests can put a backend of their own (one that blocks, say) behind
/// the real sync loop; the app uses [`JmapConnector`].
pub trait Connector: Send + 'static {
    /// The backend this connector makes.
    type Backend: Backend + Send + 'static;

    /// A backend for the account at `server_url` signing in as `address`
    /// with `secret`. Building it must not touch the network; the first
    /// call on it does.
    fn connect(&self, server_url: &str, address: &str, secret: &Secret) -> Result<Self::Backend, BackendError>;
}

/// JMAP servers (Stalwart, Fastmail), the only kind supported so far.
#[derive(Debug, Clone, Copy, Default)]
pub struct JmapConnector;

impl Connector for JmapConnector {
    type Backend = JmapBackend;

    fn connect(&self, server_url: &str, address: &str, secret: &Secret) -> Result<JmapBackend, BackendError> {
        JmapBackend::builder(server_url.trim(), Credentials::basic(address, secret.expose()))
            .page_size(JMAP_PAGE)
            .build()
    }
}

/// The lock file of the database at `db`, which should be the file's
/// canonical path ([`Local`] resolves it).
pub fn sync_lock_path(db: &Path) -> PathBuf {
    let mut p = db.as_os_str().to_owned();
    p.push(".sync-lock");
    PathBuf::from(p)
}

/// The single-syncer lock: an exclusive advisory lock on a file beside the
/// database, held for the whole of every operation that writes server
/// state (sync, flush, verify, reconvert, account add and remove), in
/// whichever process runs it. Released when dropped, or by the system when
/// the process ends however it ends. Reads and local actions never take it.
pub(crate) struct SyncLock {
    _file: std::fs::File,
}

/// Takes the single-syncer lock at `path`, or reports [`CoreError::Busy`]
/// at once. A fresh open of the lock file each time: an advisory lock
/// belongs to the open file, so two threads of this process exclude each
/// other just as two processes do.
pub(crate) fn take_sync_lock(path: &Path) -> CoreResult<SyncLock> {
    let io = |source| CoreError::Lock {
        path: path.display().to_string(),
        source,
    };
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(io)?;
    match file.try_lock() {
        Ok(()) => Ok(SyncLock { _file: file }),
        Err(std::fs::TryLockError::WouldBlock) => Err(CoreError::Busy),
        Err(std::fs::TryLockError::Error(e)) => Err(io(e)),
    }
}

/// A stop request another thread can make while the sync side waits on the
/// network. A step racing it is dropped at its next await, which the engine
/// makes safe (no transaction is open across an await; a dropped page is
/// pulled again by the next pass).
#[derive(Debug, Default)]
pub struct Cancel {
    stopped: AtomicBool,
    notify: Notify,
}

impl Cancel {
    /// A request not made yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Makes the request: a step running now ends at its next await with
    /// [`CoreError::Stopped`], and so does every later one.
    pub fn cancel(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    /// Whether the request was made.
    pub fn is_cancelled(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// Runs `f` until it ends or the request is made, whichever is first.
    async fn race<F: Future>(&self, f: F) -> Option<F::Output> {
        let mut notified = pin!(self.notify.notified());
        // Registered before the flag is read, so a request made at any
        // moment is either seen here or wakes the poll below.
        notified.as_mut().enable();
        if self.is_cancelled() {
            return None;
        }
        let mut f = pin!(f);
        std::future::poll_fn(|cx| {
            if let Poll::Ready(v) = f.as_mut().poll(cx) {
                return Poll::Ready(Some(v));
            }
            if notified.as_mut().poll(cx).is_ready() {
                return Poll::Ready(None);
            }
            Poll::Pending
        })
        .await
    }
}

/// A backend with the account details it was built from: it is used only
/// while the account row still says the same, so a changed address or
/// server (or a removed account) never gets the old session.
struct CachedBackend<B> {
    address: String,
    server_url: Option<String>,
    backend: B,
}

/// A boxed engine step borrowing the engine for `'s`.
type StepFuture<'s, R> = Pin<Box<dyn Future<Output = Result<R, SyncError>> + 's>>;

/// Everything that talks to the servers, for one database: sync, flush,
/// verify, reconvert and account changes.
///
/// It has its own SQLite connection (opened on first use), separate from
/// [`Local`]'s, and a current-thread tokio runtime (started on the first
/// network call) that runs on the calling thread. Methods take `&mut self`:
/// one thread owns a `Syncer` at a time, the sync loop's thread in the app,
/// the main thread in the CLI. Every operation holds the database's
/// single-syncer lock for its whole duration and fails with
/// [`CoreError::Busy`] at once if another holder has it, in this process or
/// another.
///
/// Its connection tracks list changes (`Store::track_list_changes`), so
/// [`take_list_changes`](Syncer::take_list_changes) tells whether what it
/// wrote changed anything a list shows.
pub struct Syncer<C: Connector = JmapConnector> {
    path: PathBuf,
    lock_path: PathBuf,
    store: Option<Store>,
    runtime: Option<Runtime>,
    backends: HashMap<AccountId, CachedBackend<C::Backend>>,
    secrets: Arc<dyn SecretStore>,
    options: SyncOptions,
    connector: C,
    cancel: Option<Arc<Cancel>>,
    /// What the window last read, to compare after another process writes.
    window: Arc<WindowMark>,
    /// `PRAGMA data_version` as of the last look (see
    /// [`foreign_change`](Syncer::foreign_change)).
    data_version: Option<i64>,
}

impl<C: Connector> Drop for Syncer<C> {
    /// The runtime goes down in the background: a DNS lookup or another
    /// blocking task still running must not hold up whoever drops this
    /// (the sync loop's stop, the app quitting).
    fn drop(&mut self) {
        if let Some(rt) = self.runtime.take() {
            rt.shutdown_background();
        }
    }
}

/// The kind of a failure, for a short caption.
pub fn error_kind(e: &CoreError) -> ErrorKind {
    match e {
        CoreError::Backend { source, .. } => match source {
            BackendError::Network(_) => ErrorKind::Offline,
            BackendError::Auth(_) => ErrorKind::PasswordRefused,
            BackendError::RateLimited => ErrorKind::ServerBusy,
            BackendError::Config(_) => ErrorKind::Settings,
            BackendError::Protocol(_)
            | BackendError::Refused(_)
            | BackendError::NotFound(_)
            | BackendError::CursorExpired => ErrorKind::Server,
        },
        CoreError::NoSecret(_) => ErrorKind::NoPassword,
        CoreError::Secret(_) => ErrorKind::Keychain,
        CoreError::Invalid(_) | CoreError::UnknownAccount(_) => ErrorKind::Settings,
        CoreError::Store(_) => ErrorKind::Storage,
        CoreError::UnknownMessage(_)
        | CoreError::Runtime(_)
        | CoreError::Busy
        | CoreError::Lock { .. }
        | CoreError::Stopped => ErrorKind::Other,
    }
}

pub(crate) fn outcome_error(e: &CoreError) -> OutcomeError {
    let needs_attention = match e {
        CoreError::Backend { source, .. } => {
            matches!(source, BackendError::Auth(_) | BackendError::Config(_))
        }
        CoreError::NoSecret(_) | CoreError::Secret(_) | CoreError::Invalid(_) => true,
        _ => false,
    };
    // The outcome already names the account.
    let message = match e {
        CoreError::Backend { source, .. } => source.to_string(),
        other => other.to_string(),
    };
    OutcomeError {
        message,
        kind: error_kind(e),
        needs_attention,
    }
}

fn sync_error(e: SyncError, address: &str) -> CoreError {
    match e {
        SyncError::Store(e) => CoreError::Store(e),
        SyncError::Backend(source) => CoreError::Backend {
            address: address.to_owned(),
            source,
        },
        SyncError::Concurrent => CoreError::Busy,
    }
}

/// The network runtime: one thread (the caller's), with the I/O and time
/// drivers reqwest and the JMAP backend need. A sync is a sequence of
/// requests; nothing in it needs a second thread.
fn new_runtime() -> CoreResult<Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(CoreError::Runtime)
}

impl Syncer<JmapConnector> {
    /// The sync side for the database `local` has open, with passwords
    /// from `secrets`.
    pub fn new(local: &Local, secrets: Arc<dyn SecretStore>, options: SyncOptions) -> Self {
        Self::with_connector(local, secrets, options, JmapConnector)
    }
}

impl<C: Connector> Syncer<C> {
    /// Like [`Syncer::new`], with backends made by `connector`.
    pub fn with_connector(local: &Local, secrets: Arc<dyn SecretStore>, options: SyncOptions, connector: C) -> Self {
        Syncer {
            path: local.path().to_path_buf(),
            lock_path: local.lock_path().to_path_buf(),
            store: None,
            runtime: None,
            backends: HashMap::new(),
            secrets,
            options,
            connector,
            cancel: None,
            window: local.window_mark(),
            data_version: None,
        }
    }

    /// Makes every later network wait race `cancel`: once it is cancelled,
    /// a step ends at its next await with [`CoreError::Stopped`].
    pub fn set_cancel(&mut self, cancel: Arc<Cancel>) {
        self.cancel = Some(cancel);
    }

    /// The sync side's own connection, opened on first use.
    fn store(&mut self) -> CoreResult<&mut Store> {
        let slot = &mut self.store;
        Ok(match slot {
            Some(s) => s,
            None => {
                let s = Store::open(&self.path)?;
                s.track_list_changes()?;
                slot.insert(s)
            }
        })
    }

    /// True when another connection (another process, such as the CLI)
    /// committed since the last comparison and the catch-up list in the
    /// file is no longer what the window last read.
    ///
    /// The version is sampled before the fingerprint is read and taken as
    /// seen only once that comparison is done: a commit landing at any
    /// moment either is in the fingerprint compared, or moves the version
    /// again for the next call. A failed read takes nothing as seen. Before
    /// the window has read the list at all, any such commit counts.
    pub fn foreign_change(&mut self) -> CoreResult<bool> {
        let window = self.window.clone();
        let now = self.store()?.data_version()?;
        let Some(before) = self.data_version else {
            // The first look: what is committed now is what the window's
            // first read will show.
            self.data_version = Some(now);
            return Ok(false);
        };
        if before == now {
            return Ok(false);
        }
        let stale = match window.get() {
            None => true,
            Some((limit, seen)) => self.store()?.catch_up(limit)?.fingerprint != seen,
        };
        self.data_version = Some(now);
        Ok(stale)
    }

    /// Local actions not yet confirmed by the server, every account.
    pub fn pending_actions(&mut self) -> CoreResult<u64> {
        Ok(self.store()?.pending_operation_count()?)
    }

    /// The longest this side held the write lock in one transaction since
    /// the last call (see `Store::take_longest_write`).
    pub fn take_longest_write(&mut self) -> CoreResult<std::time::Duration> {
        Ok(self.store()?.take_longest_write())
    }

    fn runtime(&mut self) -> CoreResult<&Runtime> {
        let rt = &mut self.runtime;
        Ok(match rt {
            Some(r) => r,
            None => rt.insert(new_runtime()?),
        })
    }

    fn lock(&self) -> CoreResult<SyncLock> {
        take_sync_lock(&self.lock_path)
    }

    /// True when what this side wrote since the last call (or since it
    /// opened) left a message row visibly different: a list or a search
    /// would show something else. See `Store::take_list_changes`.
    pub fn take_list_changes(&mut self) -> CoreResult<bool> {
        Ok(self.store()?.take_list_changes()?)
    }

    /// Every account, as the sync side's connection sees it.
    pub fn accounts(&mut self) -> CoreResult<Vec<AccountInfo>> {
        account_infos(self.store()?)
    }

    /// Adds an account after checking that the server accepts the
    /// credentials (reading its mailboxes, which also creates the archive
    /// mailbox if the account has none). Only then is a new password saved
    /// and the account stored, so a typo leaves nothing behind.
    pub fn add_account(&mut self, setup: AccountSetup, secret: SecretSource) -> CoreResult<AccountInfo> {
        let address = setup.address.trim().to_owned();
        if address.is_empty() || !address.contains('@') {
            return Err(CoreError::Invalid(format!("{address:?} is not a mail address")));
        }
        if setup.kind != AccountKind::Jmap {
            return Err(CoreError::Invalid(format!(
                "{} accounts are not supported yet",
                setup.kind.as_str()
            )));
        }
        let _held = self.lock()?;
        if self
            .store()?
            .accounts()?
            .iter()
            .any(|a| a.address.eq_ignore_ascii_case(&address))
        {
            return Err(CoreError::Invalid(format!("{address} is already set up")));
        }
        let password = match &secret {
            SecretSource::New(s) => s.clone(),
            SecretSource::Existing => self
                .secrets
                .get(&address)?
                .ok_or_else(|| CoreError::NoSecret(address.clone()))?,
        };
        let backend_error = |source| CoreError::Backend {
            address: address.clone(),
            source,
        };
        let backend = self
            .connector
            .connect(&setup.server_url, &address, &password)
            .map_err(backend_error)?;
        let mailboxes = self
            .runtime()?
            .block_on(backend.mailboxes())
            .map_err(backend_error)?;
        if let SecretSource::New(s) = &secret {
            self.secrets.set(&address, s)?;
        }
        let server_url = setup.server_url.trim().to_owned();
        let store = self.store()?;
        let id = store.add_account(setup.kind, &address, Some(&server_url))?;
        store.set_mailboxes(id, &mailboxes)?;
        self.backends.insert(
            id,
            CachedBackend {
                address,
                server_url: Some(server_url),
                backend,
            },
        );
        self.accounts()?
            .into_iter()
            .find(|a| a.id == id.0)
            .ok_or(CoreError::UnknownAccount(id.0))
    }

    /// Removes an account and all its local mail and queued actions. The
    /// server is not touched. With `forget_secret`, its password is removed
    /// from the secret store too.
    pub fn remove_account(&mut self, id: i64, forget_secret: bool) -> CoreResult<()> {
        let _held = self.lock()?;
        let store = self.store()?;
        let account = store.account(AccountId(id))?.ok_or(CoreError::UnknownAccount(id))?;
        store.remove_account(account.id)?;
        self.backends.remove(&account.id);
        if forget_secret {
            self.secrets.delete(&account.address)?;
        }
        Ok(())
    }

    /// One sync pass for every account, one after another. An account that
    /// fails does not stop the others; each outcome says how it went.
    pub fn sync(&mut self) -> CoreResult<Vec<SyncOutcome>> {
        self.sync_some(None)
    }

    /// One sync pass for each of these accounts (ids that name no account
    /// are skipped): what a push event asks for, so one account's new mail
    /// does not sync the others.
    pub fn sync_accounts(&mut self, ids: &[i64]) -> CoreResult<Vec<SyncOutcome>> {
        self.sync_some(Some(ids))
    }

    fn sync_some(&mut self, only: Option<&[i64]>) -> CoreResult<Vec<SyncOutcome>> {
        let held = self.lock()?;
        let accounts = self.store()?.accounts()?;
        let mut out = Vec::with_capacity(accounts.len());
        for account in accounts {
            if only.is_some_and(|ids| !ids.contains(&account.id.0)) {
                continue;
            }
            let result = match self.run(&held, account.id, |sync| Box::pin(async move { sync.pass().await })) {
                Err(CoreError::Stopped) => return Err(CoreError::Stopped),
                r => r.map_err(|e| outcome_error(&e)),
            };
            out.push(SyncOutcome {
                account_id: account.id.0,
                address: account.address,
                result,
            });
        }
        Ok(out)
    }

    /// One sync pass for one account.
    pub fn sync_account(&mut self, id: i64) -> CoreResult<PassReport> {
        let held = self.lock()?;
        self.run(&held, AccountId(id), |sync| Box::pin(async move { sync.pass().await }))
    }

    /// Sends queued actions now, without pulling, for the accounts that
    /// have any.
    pub fn flush(&mut self) -> CoreResult<Vec<SyncOutcome>> {
        let held = self.lock()?;
        let store = self.store()?;
        let pending: Vec<AccountId> = store.pending_operations()?.into_iter().map(|o| o.account).collect();
        let accounts = store.accounts()?;
        let mut out = Vec::new();
        for account in accounts {
            if !pending.contains(&account.id) {
                continue;
            }
            let result = self.run(&held, account.id, |sync| {
                Box::pin(async move {
                    let mut report = PassReport::default();
                    sync.push(&mut report).await?;
                    Ok(report)
                })
            });
            let result = match result {
                Err(CoreError::Stopped) => return Err(CoreError::Stopped),
                r => r.map_err(|e| outcome_error(&e)),
            };
            out.push(SyncOutcome {
                account_id: account.id.0,
                address: account.address,
                result,
            });
        }
        Ok(out)
    }

    /// A push stream for the account, from the backend its last pass used,
    /// or `None`: the account is gone, its last pass failed (so its
    /// credentials are in doubt), or its backend cannot push. No network.
    pub fn push_stream(&mut self, id: i64) -> Option<Box<dyn PushStream>> {
        self.backends.get(&AccountId(id)).and_then(|c| c.backend.push())
    }

    /// New mail worth a notification now, newest first, each with its
    /// account's address (see `Store::deliverable_arrivals`): waiting
    /// arrivals whose message is still unseen in the inbox, untouched here,
    /// and received within [`ANNOUNCE_WINDOW`]. Consumes nothing: the same
    /// rows come again until acknowledged ([`Local::acknowledge_arrivals`]).
    /// Needs no sync lock: one short transaction.
    pub fn deliverable_arrivals(&mut self) -> CoreResult<Vec<Arrival>> {
        let now = (self.options.clock)();
        let window = ANNOUNCE_WINDOW.as_secs() as i64;
        let store = self.store()?;
        let rows = store.deliverable_arrivals(now - window, now - ARRIVAL_MEMORY.as_secs() as i64)?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let accounts = store.accounts()?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let account_address = accounts
                    .iter()
                    .find(|a| a.id == r.account)
                    .map(|a| a.address.clone())
                    .unwrap_or_default();
                Arrival {
                    summary: MessageSummary::from_row(r),
                    account_address,
                }
            })
            .collect())
    }

    /// The verify pass for every account (see `AccountSync::verify`).
    pub fn verify(&mut self) -> CoreResult<Vec<VerifyOutcome>> {
        let held = self.lock()?;
        let accounts = self.store()?.accounts()?;
        let mut out = Vec::new();
        for account in accounts {
            let result = match self.run(&held, account.id, |sync| Box::pin(async move { sync.verify().await })) {
                Err(CoreError::Stopped) => return Err(CoreError::Stopped),
                r => r.map_err(|e| outcome_error(&e)),
            };
            out.push(VerifyOutcome {
                account_id: account.id.0,
                address: account.address,
                result,
            });
        }
        Ok(out)
    }

    /// True when the stored readable text was made by another converter
    /// version than this build's: [`reconvert`](Syncer::reconvert) should run.
    pub fn text_is_stale(&mut self) -> CoreResult<bool> {
        Ok(self.store()?.converter_version()? != Some(doormat_text::CONVERTER_VERSION))
    }

    /// Rebuilds every message's readable text, preview, links, image-only
    /// verdict and index rows from its stored originals with this build's
    /// converter, in bounded transactions, and records the converter
    /// version (see [`crate::reconvert`]). No network. Takes the sync lock,
    /// because it rewrites what syncs write: a sync running elsewhere
    /// (perhaps an older build) makes it return [`CoreError::Busy`]. Reads
    /// and local actions go on meanwhile. With `all`, every message with
    /// originals is rewritten even if unchanged, repairing a damaged search
    /// index. A cancelled [`Cancel`] stops it between batches with
    /// [`CoreError::Stopped`], leaving the old version recorded.
    pub fn reconvert(&mut self, all: bool) -> CoreResult<crate::ReconvertReport> {
        let _held = self.lock()?;
        let cancel = self.cancel.clone();
        let stop = move || cancel.as_ref().is_some_and(|c| c.is_cancelled());
        let report = crate::reconvert::reconvert_until(
            self.store()?,
            &crate::reconvert::current,
            doormat_text::CONVERTER_VERSION,
            all,
            &stop,
        )?;
        if report.interrupted {
            return Err(CoreError::Stopped);
        }
        Ok(report)
    }

    /// Runs one engine step for an account: on this side's connection, the
    /// runtime and the account's backend, with the sync lock held (the
    /// `_lock` argument proves it), racing the [`Cancel`] if one is set.
    /// The account is read afresh here; a cached backend built for another
    /// address or server, or for an account that is gone, is dropped. A
    /// backend that failed is dropped too, so the next call starts with a
    /// fresh session and re-reads the password.
    fn run<R>(
        &mut self,
        _lock: &SyncLock,
        id: AccountId,
        step: impl for<'s> Fn(&'s mut AccountSync<'_, C::Backend>) -> StepFuture<'s, R>,
    ) -> CoreResult<R> {
        self.store()?;
        if self.runtime.is_none() {
            self.runtime = Some(new_runtime()?);
        }
        let Syncer {
            store,
            runtime,
            backends,
            secrets,
            options,
            connector,
            cancel,
            ..
        } = self;
        let (Some(store), Some(rt)) = (store.as_mut(), runtime.as_ref()) else {
            unreachable!("opened above");
        };
        let Some(account) = store.account(id)? else {
            backends.remove(&id);
            return Err(CoreError::UnknownAccount(id.0));
        };
        if backends
            .get(&id)
            .is_some_and(|c| c.address != account.address || c.server_url != account.server_url)
        {
            backends.remove(&id);
        }
        let result = {
            let cached = match backends.entry(id) {
                Entry::Occupied(e) => e.into_mut(),
                Entry::Vacant(e) => e.insert(CachedBackend {
                    address: account.address.clone(),
                    server_url: account.server_url.clone(),
                    backend: backend_for(connector, secrets.as_ref(), &account)?,
                }),
            };
            let mut sync = AccountSync::new(store, id, &cached.backend, options);
            let fut = step(&mut sync);
            match cancel {
                None => rt.block_on(fut),
                Some(c) => match rt.block_on(c.race(fut)) {
                    Some(r) => r,
                    None => return Err(CoreError::Stopped),
                },
            }
        };
        result.map_err(|e| {
            backends.remove(&id);
            sync_error(e, &account.address)
        })
    }
}

fn backend_for<C: Connector>(connector: &C, secrets: &dyn SecretStore, account: &Account) -> CoreResult<C::Backend> {
    match account.kind {
        AccountKind::Jmap => {}
        other => {
            return Err(CoreError::Invalid(format!(
                "{}: {} accounts are not supported yet",
                account.address,
                other.as_str()
            )));
        }
    }
    let url = account
        .server_url
        .as_deref()
        .ok_or_else(|| CoreError::Invalid(format!("{}: no server URL", account.address)))?;
    let secret = secrets
        .get(&account.address)?
        .ok_or_else(|| CoreError::NoSecret(account.address.clone()))?;
    connector
        .connect(url, &account.address, &secret)
        .map_err(|source| CoreError::Backend {
            address: account.address.clone(),
            source,
        })
}
