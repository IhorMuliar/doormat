//! [`Syncer`]: the sync side of the core. Its own SQLite connection, the
//! network runtime and the backends, owned by whichever thread syncs.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::Poll;

use doormat_gmail::GmailBackend;
use doormat_jmap::{Credentials, JmapBackend};
use doormat_microsoft::MsBackend;
use doormat_model::{
    AccountKind, Action, Backend, BackendError, BackendResult, Changes, Cursor, FetchedMessage, Identity, Mailbox,
    Outgoing, PushStream, RemoteId,
};
use doormat_store::{Account, AccountId, AttachmentId, MessageId, OutboxState, Store};
use tokio::runtime::Runtime;
use tokio::sync::Notify;

use crate::api::{
    AccountInfo, AccountSetup, Arrival, ErrorKind, InstantMail, MessageSummary, OutcomeError, OutgoingState,
    SyncOutcome, VerifyOutcome,
};
use crate::engine::{AccountSync, PassReport, SyncError, SyncOptions};
use crate::facade::{CoreError, CoreResult, SecretSource};
use crate::local::{Local, WindowMark, account_infos};
use crate::secrets::{Secret, SecretStore};
use doormat_microsoft::MsClient;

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

/// Gmail listing and history page size, for the same reason as
/// [`JMAP_PAGE`]: a page is fetched, then committed in one transaction.
const GMAIL_PAGE: usize = 25;

/// The account a backend is wanted for.
#[derive(Debug, Clone, Copy)]
pub struct AccountTarget<'a> {
    pub kind: AccountKind,
    /// Empty while a Google account is being added: the provider names it.
    pub address: &'a str,
    pub server_url: Option<&'a str>,
    /// For a Google account, the name of the client it signs in through,
    /// when it is recorded.
    pub oauth_client: Option<&'a str>,
    /// The backend is for checking a sign-in (whose account it is), not
    /// for syncing: a refresh token the provider renews meanwhile is kept
    /// in memory only, never stored, so a sign-in that turns out to be for
    /// another account leaves nothing behind. The caller stores
    /// [`Connector::current_secret`] once the check passed.
    pub checking: bool,
}

/// Makes the backend for an account. The sync side is generic over it so
/// that tests can put a backend of their own (one that blocks, say) behind
/// the real sync loop; the app uses [`MailConnector`].
pub trait Connector: Send + 'static {
    /// The backend this connector makes.
    type Backend: Backend + Send + 'static;

    /// A backend for the JMAP account at `server_url` signing in as
    /// `address` with `secret`. Building it must not touch the network;
    /// the first call on it does.
    fn connect(&self, server_url: &str, address: &str, secret: &Secret) -> Result<Self::Backend, BackendError>;

    /// A backend for an account of any kind. `secret` is the account's
    /// stored item (a password, or a wrapped refresh token); `secrets` is
    /// where other credentials live (the Google client) and where a renewed
    /// token goes. Without network. By default only JMAP accounts are
    /// supported, through [`connect`](Connector::connect).
    fn connect_account(
        &self,
        target: &AccountTarget<'_>,
        secret: &Secret,
        _secrets: &Arc<dyn SecretStore>,
    ) -> CoreResult<Self::Backend> {
        if target.kind != AccountKind::Jmap {
            return Err(CoreError::Invalid(format!(
                "{}: {} accounts are not supported here",
                target.address,
                target.kind.as_str()
            )));
        }
        let url = target
            .server_url
            .ok_or_else(|| CoreError::Invalid(format!("{}: no server URL", target.address)))?;
        self.connect(url, target.address, secret).map_err(|source| CoreError::Backend {
            address: target.address.to_owned(),
            source,
        })
    }

    /// The account's secret as it should be stored now, if the backend has
    /// a newer one than it was made with (a refresh token Google renewed).
    fn current_secret(&self, _backend: &Self::Backend) -> Option<Secret> {
        None
    }

    /// The name of the OAuth client the backend signs in through, for
    /// recording it on an account that records none yet.
    fn oauth_client(&self, _backend: &Self::Backend) -> Option<String> {
        None
    }

    /// Until when the provider asked this backend to pause (a rate limit
    /// with a time to it), if that is still ahead. The syncer keeps it
    /// beyond the backend's life and starts no step for the account before
    /// then.
    fn paused_until(&self, _backend: &Self::Backend) -> Option<std::time::Instant> {
        None
    }
}

/// JMAP servers (Stalwart, Fastmail) only.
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

/// Every kind Doormat supports: JMAP servers and Gmail. What the app and
/// the CLI use.
#[derive(Debug, Clone, Copy, Default)]
pub struct MailConnector;

/// A backend of any supported kind. A Gmail backend carries the name of
/// the client it signs in through; a Microsoft one its tenant.
pub enum AnyBackend {
    Jmap(JmapBackend),
    Gmail(GmailBackend, String),
    Graph(MsBackend, String),
}

impl Backend for AnyBackend {
    async fn mailboxes(&self) -> BackendResult<Vec<Mailbox>> {
        match self {
            AnyBackend::Jmap(b) => b.mailboxes().await,
            AnyBackend::Gmail(b, _) => b.mailboxes().await,
            AnyBackend::Graph(b, _) => b.mailboxes().await,
        }
    }

    async fn changes(&self, since: Option<&Cursor>) -> BackendResult<Changes> {
        match self {
            AnyBackend::Jmap(b) => b.changes(since).await,
            AnyBackend::Gmail(b, _) => b.changes(since).await,
            AnyBackend::Graph(b, _) => b.changes(since).await,
        }
    }

    async fn fetch(&self, ids: &[RemoteId]) -> BackendResult<Vec<FetchedMessage>> {
        match self {
            AnyBackend::Jmap(b) => b.fetch(ids).await,
            AnyBackend::Gmail(b, _) => b.fetch(ids).await,
            AnyBackend::Graph(b, _) => b.fetch(ids).await,
        }
    }

    async fn apply(&self, id: &RemoteId, action: &Action) -> BackendResult<()> {
        match self {
            AnyBackend::Jmap(b) => b.apply(id, action).await,
            AnyBackend::Gmail(b, _) => b.apply(id, action).await,
            AnyBackend::Graph(b, _) => b.apply(id, action).await,
        }
    }

    async fn account_address(&self) -> BackendResult<Option<String>> {
        match self {
            AnyBackend::Jmap(b) => b.account_address().await,
            AnyBackend::Gmail(b, _) => b.account_address().await,
            AnyBackend::Graph(b, _) => b.account_address().await,
        }
    }

    fn push(&self) -> Option<Box<dyn PushStream>> {
        match self {
            AnyBackend::Jmap(b) => b.push(),
            // IMAP IDLE on the inbox as a wake-up signal, for an account
            // granted the IMAP scope; others are polled.
            AnyBackend::Gmail(b, _) => b.push(),
            // Graph cannot push from a Mac without a public address: polled.
            AnyBackend::Graph(b, _) => b.push(),
        }
    }

    async fn send(&self, message: &Outgoing) -> BackendResult<RemoteId> {
        match self {
            AnyBackend::Jmap(b) => b.send(message).await,
            AnyBackend::Gmail(b, _) => b.send(message).await,
            AnyBackend::Graph(b, _) => b.send(message).await,
        }
    }

    async fn find_sent(&self, message_id: &str) -> BackendResult<Option<RemoteId>> {
        match self {
            AnyBackend::Jmap(b) => b.find_sent(message_id).await,
            AnyBackend::Gmail(b, _) => b.find_sent(message_id).await,
            AnyBackend::Graph(b, _) => b.find_sent(message_id).await,
        }
    }

    async fn download(&self, message: &RemoteId, remote_ref: &str) -> BackendResult<Vec<u8>> {
        match self {
            AnyBackend::Jmap(b) => b.download(message, remote_ref).await,
            AnyBackend::Gmail(b, _) => b.download(message, remote_ref).await,
            AnyBackend::Graph(b, _) => b.download(message, remote_ref).await,
        }
    }

    async fn identities(&self) -> BackendResult<Vec<Identity>> {
        match self {
            AnyBackend::Jmap(b) => b.identities().await,
            AnyBackend::Gmail(b, _) => b.identities().await,
            AnyBackend::Graph(b, _) => b.identities().await,
        }
    }
}

impl Connector for MailConnector {
    type Backend = AnyBackend;

    fn connect(&self, server_url: &str, address: &str, secret: &Secret) -> Result<AnyBackend, BackendError> {
        JmapConnector.connect(server_url, address, secret).map(AnyBackend::Jmap)
    }

    fn connect_account(
        &self,
        target: &AccountTarget<'_>,
        secret: &Secret,
        secrets: &Arc<dyn SecretStore>,
    ) -> CoreResult<AnyBackend> {
        match target.kind {
            AccountKind::Jmap => JmapConnector
                .connect_account(target, secret, secrets)
                .map(AnyBackend::Jmap),
            AccountKind::Gmail => {
                // The token and the client that issued it; a disagreement
                // with the account's recorded client is a sign-in to redo.
                let crate::google::Pairing { token, client: chosen, scope } =
                    crate::google::pairing(secrets.as_ref(), target.address, secret, target.oauth_client)?;
                // Google's own API, whatever the account row says; the
                // backend refuses any address that is not Google's (a
                // loopback fake only in tests).
                let base = match target.server_url.map(str::trim) {
                    None | Some("") => doormat_gmail::API_BASE,
                    Some(url) => url,
                };
                let mut builder = GmailBackend::builder(chosen.client, token)
                    .api_base(base)
                    .page_size(GMAIL_PAGE)
                    .granted_scope(scope.clone());
                if !target.address.is_empty() && !target.checking {
                    // Instant mail signs in to IMAP as the account's address.
                    builder = builder
                        .push_address(target.address)
                        .on_new_refresh_token(crate::google::rotation_hook(
                            secrets.clone(),
                            target.address.to_owned(),
                            chosen.name.clone(),
                            scope,
                        ));
                }
                let name = chosen.name;
                builder.build().map(|b| AnyBackend::Gmail(b, name)).map_err(|source| CoreError::Backend {
                    address: target.address.to_owned(),
                    source,
                })
            }
            AccountKind::Graph => {
                let (token, tenant) = crate::microsoft::pairing(secret, target.address)?;
                let chosen = MsClient::new(tenant.clone()).map_err(|source| CoreError::Backend {
                    address: target.address.to_owned(),
                    source,
                })?;
                let base = match target.server_url.map(str::trim) {
                    None | Some("") => doormat_microsoft::API_BASE,
                    Some(url) => url,
                };
                let mut builder = MsBackend::builder(chosen, token).api_base(base);
                if !target.address.is_empty() && !target.checking {
                    builder = builder.on_new_refresh_token(crate::microsoft::rotation_hook(
                        secrets.clone(),
                        target.address.to_owned(),
                    ));
                }
                builder
                    .build()
                    .map(|b| AnyBackend::Graph(b, tenant))
                    .map_err(|source| CoreError::Backend {
                        address: target.address.to_owned(),
                        source,
                    })
            }
        }
    }

    fn oauth_client(&self, backend: &AnyBackend) -> Option<String> {
        match backend {
            AnyBackend::Gmail(_, client) => Some(client.clone()),
            // No client to choose: Graph signs in with Microsoft's own id.
            AnyBackend::Graph(_, tenant) => Some(tenant.clone()),
            AnyBackend::Jmap(_) => None,
        }
    }

    fn current_secret(&self, backend: &AnyBackend) -> Option<Secret> {
        match backend {
            AnyBackend::Gmail(b, client) => Some(crate::google::wrap_refresh_token(
                &b.refresh_token(),
                client,
                b.granted_scope().as_deref(),
            )),
            AnyBackend::Graph(b, tenant) => Some(crate::microsoft::wrap_refresh_token(&b.refresh_token(), tenant)),
            AnyBackend::Jmap(_) => None,
        }
    }

    fn paused_until(&self, backend: &AnyBackend) -> Option<std::time::Instant> {
        match backend {
            AnyBackend::Gmail(b, _) => b.paused_until(),
            // Graph pacing is per request, not a minute-long quota pause.
            AnyBackend::Graph(_, _) => None,
            AnyBackend::Jmap(_) => None,
        }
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
    oauth_client: Option<String>,
    /// The sign-in mark it was made under (see [`Syncer::sign_in_mark`]).
    sign_in: Option<String>,
    backend: B,
}

/// What an account's cached backend offers for push (see
/// [`Syncer::push_offer`]).
pub enum PushOffer {
    /// A new stream, and the sign-in mark of the backend that made it.
    Stream(Box<dyn PushStream>, Option<String>),
    /// The backend is current and cannot push (a JMAP server without an
    /// event source, a Gmail grant without the IMAP scope): any stream
    /// the account had must end.
    NoPush,
    /// The backend was made for an older row or sign-in of the account: a
    /// pass of the account makes a current one.
    Stale,
    /// No backend: the account is gone or its last pass failed.
    NoBackend,
}

/// The account setting that marks which sign-in an account's secret holds.
const SIGN_IN_SETTING: &str = "sign-in";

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
pub struct Syncer<C: Connector = MailConnector> {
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
    /// Accounts whose provider asked for a pause, and until when: kept here
    /// rather than only in the backend, which is dropped after a failure,
    /// so no path (the timer, another account's pages, a CLI loop, a
    /// verify) starts a step for the account before then.
    paused: HashMap<AccountId, std::time::Instant>,
    /// Where the outbox keeps the messages it sends (`<database>.outbox`).
    outbox_dir: PathBuf,
    /// The file cache's folder, shared with the [`Local`] this was made
    /// from (the app may set it after the loop started).
    cache: Arc<Mutex<PathBuf>>,
    /// Set by the sync loop when a file is wanted: a pull in progress ends
    /// after its page (see `AccountSync::with_interrupt`).
    interrupt: Option<Arc<AtomicBool>>,
    /// Finished outbox entries already reported (see
    /// [`finished_outgoing`](Syncer::finished_outgoing)); `None` before the
    /// first call.
    reported: Option<HashSet<i64>>,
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
            BackendError::Network(_) | BackendError::NotSent(_) => ErrorKind::Offline,
            BackendError::Auth(_) => ErrorKind::PasswordRefused,
            BackendError::RateLimited => ErrorKind::ServerBusy,
            BackendError::Config(_) => ErrorKind::Settings,
            BackendError::Protocol(_)
            | BackendError::Refused(_)
            | BackendError::NotFound(_)
            | BackendError::CursorExpired => ErrorKind::Server,
        },
        CoreError::SignIn { .. } => ErrorKind::SignInAgain,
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
        CoreError::NoSecret(_) | CoreError::Secret(_) | CoreError::Invalid(_) | CoreError::SignIn { .. } => true,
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

fn sync_error(e: SyncError, kind: AccountKind, address: &str) -> CoreError {
    match e {
        SyncError::Store(e) => CoreError::Store(e),
        SyncError::Backend(source) => backend_error(kind, address, source),
        SyncError::Concurrent => CoreError::Busy,
    }
}

/// A backend failure for the account. For a Google account a refused
/// credential is a sign-in to redo, not a password to retype.
fn backend_error(kind: AccountKind, address: &str, source: BackendError) -> CoreError {
    match (kind, source) {
        (AccountKind::Gmail, BackendError::Auth(reason)) => CoreError::SignIn {
            address: address.to_owned(),
            reason,
        },
        (_, source) => CoreError::Backend {
            address: address.to_owned(),
            source,
        },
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

impl Syncer<MailConnector> {
    /// The sync side for the database `local` has open, with passwords and
    /// sign-ins from `secrets`, for every supported kind of account.
    pub fn new(local: &Local, secrets: Arc<dyn SecretStore>, options: SyncOptions) -> Self {
        Self::with_connector(local, secrets, options, MailConnector)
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
            paused: HashMap::new(),
            outbox_dir: local.outbox_dir().to_path_buf(),
            cache: local.cache_handle(),
            interrupt: None,
            reported: None,
        }
    }

    /// Makes every pull end after its page in flight while `flag` is set
    /// (the sync loop sets it when a file is wanted).
    pub fn set_interrupt(&mut self, flag: Arc<AtomicBool>) {
        self.interrupt = Some(flag);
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
    /// mailbox if a JMAP account has none). Only then is a new secret saved
    /// and the account stored, so a typo leaves nothing behind.
    ///
    /// A Gmail account is added with the refresh token of a fresh sign-in
    /// (`SecretSource::New`, from [`crate::google::sign_in`]); its address
    /// is the one Google's profile names, whatever `setup.address` says
    /// (a login hint), and a second account for an address already set up
    /// is refused. Until that check has passed the tokens live in memory
    /// only: a refresh token Google renews while the check runs is not
    /// stored under any address, so a sign-in for the wrong account leaves
    /// nothing behind. Gmail accounts talk to Google's API only:
    /// `setup.server_url` is left empty (a loopback fake is accepted in
    /// tests).
    pub fn add_account(&mut self, setup: AccountSetup, secret: SecretSource) -> CoreResult<AccountInfo> {
        let oauth = matches!(setup.kind, AccountKind::Gmail | AccountKind::Graph);
        let mut address = setup.address.trim().to_owned();
        if !oauth && (address.is_empty() || !address.contains('@')) {
            return Err(CoreError::Invalid(format!("{address:?} is not a mail address")));
        }
        let server_url = match setup.server_url.trim() {
            "" if setup.kind == AccountKind::Gmail => doormat_gmail::API_BASE.to_owned(),
            "" if setup.kind == AccountKind::Graph => doormat_microsoft::API_BASE.to_owned(),
            url => url.to_owned(),
        };
        let _held = self.lock()?;
        let taken = |store: &mut Store, address: &str| -> CoreResult<()> {
            if store.accounts()?.iter().any(|a| a.address.eq_ignore_ascii_case(address)) {
                return Err(CoreError::Invalid(format!("{address} is already set up")));
            }
            Ok(())
        };
        if !oauth {
            taken(self.store()?, &address)?;
        }
        let client = match setup.kind {
            AccountKind::Gmail => {
                Some(crate::google::choose_client(self.secrets.as_ref(), setup.google_client.as_deref())?.name)
            }
            // No client to choose: the tenant the sign-in went to is what
            // the account records instead.
            AccountKind::Graph => Some(
                setup
                    .google_client
                    .clone()
                    .filter(|t| !t.trim().is_empty())
                    .ok_or_else(|| CoreError::Invalid("a Microsoft account needs its tenant".into()))?,
            ),
            _ => None,
        };
        let stored = match (&secret, &client) {
            (SecretSource::New(s), None) => s.clone(),
            // The scopes are learnt from the check's refresh below, and
            // stored with the token then (`current_secret`).
            (SecretSource::New(token), Some(client)) if setup.kind == AccountKind::Graph => {
                crate::microsoft::wrap_refresh_token(token.expose(), client)
            }
            (SecretSource::New(token), Some(client)) => crate::google::wrap_refresh_token(token.expose(), client, None),
            (SecretSource::Existing, _) if address.is_empty() => {
                return Err(CoreError::Invalid("an existing sign-in needs the account's address".into()));
            }
            (SecretSource::Existing, _) => self
                .secrets
                .get(&address)?
                .ok_or_else(|| CoreError::NoSecret(address.clone()))?,
        };
        let target = AccountTarget {
            kind: setup.kind,
            address: &address,
            server_url: Some(&server_url),
            oauth_client: client.as_deref(),
            checking: oauth,
        };
        let backend = self.connector.connect_account(&target, &stored, &self.secrets)?;
        let kind = setup.kind;
        let failed = |address: &str| {
            let address = if address.is_empty() { "the new account".to_owned() } else { address.to_owned() };
            move |source| backend_error(kind, &address, source)
        };
        if oauth {
            let named = self
                .runtime()?
                .block_on(backend.account_address())
                .map_err(failed(&address))?
                .ok_or_else(|| CoreError::Invalid("the provider did not say which address signed in".into()))?;
            address = named.trim().to_owned();
            taken(self.store()?, &address)?;
        }
        let mailboxes = self
            .runtime()?
            .block_on(backend.mailboxes())
            .map_err(failed(&address))?;
        match (&secret, self.connector.current_secret(&backend)) {
            (_, Some(newer)) => self.secrets.set(&address, &newer)?,
            (SecretSource::New(_), None) => self.secrets.set(&address, &stored)?,
            (SecretSource::Existing, None) => {}
        }
        let store = self.store()?;
        let id = store.add_account(setup.kind, &address, Some(&server_url))?;
        store.set_oauth_client(id, client.as_deref())?;
        store.set_mailboxes(id, &mailboxes)?;
        // A backend made for the check stores no renewed token: the first
        // sync makes one that does.
        if !oauth {
            self.backends.insert(
                id,
                CachedBackend {
                    address,
                    server_url: Some(server_url),
                    oauth_client: client,
                    sign_in: None,
                    backend,
                },
            );
        }
        self.accounts()?
            .into_iter()
            .find(|a| a.id == id.0)
            .ok_or(CoreError::UnknownAccount(id.0))
    }

    /// Replaces a Gmail account's sign-in with the refresh token of a new
    /// one (what "Sign in again" asks for), after checking with Google that
    /// it signs in to this account's address and not another. Nothing is
    /// stored before that check passed, a refresh token Google renews
    /// during it included. `client` is the stored client the new sign-in
    /// went through: another one than before moves the account to it (its
    /// token replaces the old one, and the account records the new
    /// client). `None` keeps the account's client. Local mail and queued
    /// actions are kept.
    ///
    /// A move between clients writes the new token with the old pairing
    /// beside it, then records the new client, then drops the old pairing
    /// (see [`crate::google`]): interrupted at any point, the account signs
    /// in with the old pairing or the new one.
    pub fn sign_in_again(&mut self, id: i64, refresh_token: Secret, client: Option<&str>) -> CoreResult<AccountInfo> {
        let _held = self.lock()?;
        let account = self.store()?.account(AccountId(id))?.ok_or(CoreError::UnknownAccount(id))?;
        if !matches!(account.kind, AccountKind::Gmail | AccountKind::Graph) {
            return Err(CoreError::Invalid(format!(
                "{} is not an account that signs in with OAuth; it uses a password",
                account.address
            )));
        }
        if account.kind == AccountKind::Graph {
            let tenant = client
                .map(str::to_owned)
                .or_else(|| account.oauth_client.clone())
                .ok_or_else(|| CoreError::Invalid("the account has no tenant recorded".into()))?;
            let stored = crate::microsoft::wrap_refresh_token(refresh_token.expose(), &tenant);
            let target = AccountTarget {
                kind: account.kind,
                address: &account.address,
                server_url: None,
                oauth_client: Some(&tenant),
                checking: true,
            };
            let backend = self.connector.connect_account(&target, &stored, &self.secrets)?;
            let named = self
                .runtime()?
                .block_on(backend.account_address())
                .map_err(|source| backend_error(account.kind, &account.address, source))?
                .unwrap_or_else(|| account.address.clone());
            if !named.eq_ignore_ascii_case(&account.address) {
                return Err(CoreError::Invalid(format!(
                    "signed in as {named}, not {}",
                    account.address
                )));
            }
            self.secrets.set(&account.address, &stored)?;
            return self
                .accounts()?
                .into_iter()
                .find(|a| a.id == id)
                .ok_or(CoreError::UnknownAccount(id));
        }
        let wanted = client.map(str::to_owned).or_else(|| account.oauth_client.clone());
        let client = crate::google::choose_client(self.secrets.as_ref(), wanted.as_deref())?.name;
        let stored = crate::google::wrap_refresh_token(refresh_token.expose(), &client, None);
        let target = AccountTarget {
            kind: account.kind,
            address: &account.address,
            server_url: account.server_url.as_deref(),
            oauth_client: Some(&client),
            checking: true,
        };
        let backend = self.connector.connect_account(&target, &stored, &self.secrets)?;
        let named = self
            .runtime()?
            .block_on(backend.account_address())
            .map_err(|source| backend_error(account.kind, &account.address, source))?
            .unwrap_or_default();
        if !named.eq_ignore_ascii_case(&account.address) {
            return Err(CoreError::Invalid(format!(
                "that sign-in is for {named}, not {}; sign in with {} instead",
                account.address, account.address
            )));
        }
        let newest = self.connector.current_secret(&backend).unwrap_or(stored);
        let new_token = crate::google::unwrap_refresh_token(&newest)
            .map(|(t, _)| t)
            .unwrap_or_else(|| refresh_token.expose().to_owned());
        // What the check's refresh said the new grant covers.
        let scope = crate::google::stored_scope(&newest);
        let scope = scope.as_deref();
        // The pairing the account signs in with now, if it has a working one.
        let old = match self.secrets.get(&account.address)? {
            Some(item) => {
                crate::google::pairing(self.secrets.as_ref(), &account.address, &item, account.oauth_client.as_deref()).ok()
            }
            None => None,
        };
        let moving = account.oauth_client.as_deref().is_some_and(|c| c != client);
        match old.filter(|o| moving && o.client.name != client) {
            Some(o) => {
                let between =
                    crate::google::wrap_moving_refresh_token(&new_token, &client, scope, (&o.token, &o.client.name));
                self.secrets.set(&account.address, &between)?;
                self.store()?.set_oauth_client(account.id, Some(&client))?;
                self.secrets
                    .set(&account.address, &crate::google::wrap_refresh_token(&new_token, &client, scope))?;
            }
            None => {
                self.secrets
                    .set(&account.address, &crate::google::wrap_refresh_token(&new_token, &client, scope))?;
                if account.oauth_client.as_deref() != Some(client.as_str()) {
                    self.store()?.set_oauth_client(account.id, Some(&client))?;
                }
            }
        }
        // A sync loop in another process (the app, while the CLI signs in)
        // sees the mark change and makes its backend, and its push stream,
        // anew from the new sign-in: instant mail starts without a restart.
        self.bump_sign_in_mark(account.id)?;
        // The backend made for the check stores no renewed token; the next
        // pass makes one from the Keychain that does.
        self.backends.remove(&account.id);
        self.paused.remove(&account.id);
        self.accounts()?
            .into_iter()
            .find(|a| a.id == id)
            .ok_or(CoreError::UnknownAccount(id))
    }

    /// Stores a Google client from the file the Cloud console downloads,
    /// under `name` (default: its project id). A client of that name with
    /// the same client id is updated. One with another client id is
    /// replaced only with `replace`, and never while an account signs in
    /// through that name: its refresh token would then be sent to a client
    /// that did not issue it.
    pub fn import_google_client(&mut self, json: &str, name: Option<&str>, replace: bool) -> CoreResult<crate::google::NamedClient> {
        let wanted = crate::google::read_client_file(json, name)?;
        if replace
            && let Some((existing, users)) =
                self.google_clients()?.into_iter().find(|(c, _)| c.name == wanted.name)
            && existing.client.client_id != wanted.client.client_id
            && !users.is_empty()
        {
            return Err(CoreError::Invalid(format!(
                "{} sign{} in through the Google client {:?}; it cannot be replaced by another client while in use",
                users.join(", "),
                if users.len() == 1 { "s" } else { "" },
                wanted.name
            )));
        }
        crate::google::put_client(self.secrets.as_ref(), json, name, replace)
    }

    /// The stored Google clients, each with the addresses of the accounts
    /// that sign in through it (an account that records no client uses the
    /// one its token names, or, for a token an earlier build stored, that
    /// build's client).
    pub fn google_clients(&mut self) -> CoreResult<Vec<(crate::google::NamedClient, Vec<String>)>> {
        let clients = crate::google::clients(self.secrets.as_ref())?;
        let accounts = self.store()?.accounts()?;
        let mut out: Vec<(crate::google::NamedClient, Vec<String>)> = clients.into_iter().map(|c| (c, Vec::new())).collect();
        let legacy = crate::google::legacy_client_name(self.secrets.as_ref())?;
        for a in accounts.iter().filter(|a| a.kind == AccountKind::Gmail) {
            let issued_by = || {
                self.secrets
                    .get(&a.address)
                    .ok()
                    .flatten()
                    .and_then(|s| crate::google::unwrap_refresh_token(&s))
                    .and_then(|(_, c)| c)
            };
            let name = a.oauth_client.clone().or_else(issued_by).or_else(|| legacy.clone());
            if let Some(entry) = out.iter_mut().find(|(c, _)| Some(&c.name) == name.as_ref()) {
                entry.1.push(a.address.clone());
            }
        }
        Ok(out)
    }

    /// Removes a stored Google client, refused while an account signs in
    /// through it.
    pub fn remove_google_client(&mut self, name: &str) -> CoreResult<()> {
        let users = self
            .google_clients()?
            .into_iter()
            .find(|(c, _)| c.name == name)
            .map(|(_, users)| users)
            .ok_or_else(|| CoreError::Invalid(format!("no Google client called {name:?} is stored")))?;
        if !users.is_empty() {
            return Err(CoreError::Invalid(format!(
                "{} still sign{} in through {name:?}; move {} first with `doormat account reauth <id> --client OTHER`",
                users.join(", "),
                if users.len() == 1 { "s" } else { "" },
                if users.len() == 1 { "it" } else { "them" },
            )));
        }
        crate::google::remove_client(self.secrets.as_ref(), name)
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

    /// Sends queued actions, and the outbox entries whose time has come,
    /// now, without pulling, for the accounts that have any.
    pub fn flush(&mut self) -> CoreResult<Vec<SyncOutcome>> {
        let held = self.lock()?;
        let now = (self.options.clock)();
        let store = self.store()?;
        let pending: Vec<AccountId> = store.pending_operations()?.into_iter().map(|o| o.account).collect();
        let accounts = store.accounts()?;
        let mut due: Vec<AccountId> = Vec::new();
        for a in &accounts {
            if store.next_outgoing(a.id, now)?.is_some() {
                due.push(a.id);
            }
        }
        let mut out = Vec::new();
        for account in accounts {
            if !pending.contains(&account.id) && !due.contains(&account.id) {
                continue;
            }
            let result = self.run(&held, account.id, |sync| {
                Box::pin(async move {
                    let mut report = PassReport::default();
                    sync.push(&mut report).await?;
                    sync.send_outbox(&mut report).await?;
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

    /// Which sign-in the account's stored secret holds: a value that
    /// changes whenever [`sign_in_again`](Syncer::sign_in_again) replaces
    /// it, in whichever process. `None` until the first re-sign-in. A
    /// backend, or a push stream, made under another mark is made anew.
    pub fn sign_in_mark(&mut self, id: i64) -> Option<String> {
        self.store().ok()?.account_setting(AccountId(id), SIGN_IN_SETTING).ok().flatten()
    }

    fn bump_sign_in_mark(&mut self, id: AccountId) -> CoreResult<()> {
        let store = self.store()?;
        let n: u64 = store
            .account_setting(id, SIGN_IN_SETTING)?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        store.set_account_setting(id, SIGN_IN_SETTING, Some(&(n + 1).to_string()))?;
        Ok(())
    }

    /// Records how the account's push stands, for other processes to read
    /// ([`instant_mail`](Syncer::instant_mail)): a JSON value the sync loop
    /// writes when it changes. One short write.
    pub(crate) fn record_push(&mut self, id: i64, value: &str) -> CoreResult<()> {
        self.store()?
            .set_account_setting(AccountId(id), crate::sync_loop::PUSH_SETTING, Some(value))?;
        Ok(())
    }

    /// Whether each account has instant mail now, and if not, why: from
    /// what a running sync loop (the app, or `doormat watch`) recorded,
    /// and, for a Gmail account, whether its stored sign-in was granted
    /// the IMAP scope. Reads the Keychain for Gmail accounts; no network.
    pub fn instant_mail(&mut self) -> CoreResult<Vec<(i64, InstantMail)>> {
        let accounts = self.store()?.accounts()?;
        let mut out = Vec::with_capacity(accounts.len());
        for a in accounts {
            if a.kind == AccountKind::Gmail {
                let granted = self.secrets.get(&a.address)?.is_some_and(|item| crate::google::grants_imap(&item));
                if !granted {
                    out.push((a.id.0, InstantMail::NeedsSignIn));
                    continue;
                }
            }
            let record = self.store()?.account_setting(a.id, crate::sync_loop::PUSH_SETTING)?;
            out.push((a.id.0, InstantMail::from_record(record.as_deref())));
        }
        Ok(out)
    }

    /// A push stream for the account, from the backend its last pass used,
    /// or `None`: the account is gone, its last pass failed (so its
    /// credentials are in doubt), its backend is older than the account's
    /// row or sign-in, or it cannot push. No network.
    pub fn push_stream(&mut self, id: i64) -> Option<Box<dyn PushStream>> {
        match self.push_offer(id) {
            PushOffer::Stream(stream, _) => Some(stream),
            _ => None,
        }
    }

    /// What the account's cached backend offers for push, judged against
    /// the account as stored now (see [`PushOffer`]). The stream and the
    /// sign-in mark it is labelled with come from one look at the same
    /// backend, so a sign-in made elsewhere after the last pass can never
    /// label a stream of the old one as new. No network.
    pub fn push_offer(&mut self, id: i64) -> PushOffer {
        let Some(cached) = self.backends.get(&AccountId(id)) else {
            return PushOffer::NoBackend;
        };
        let (address, server_url, sign_in) =
            (cached.address.clone(), cached.server_url.clone(), cached.sign_in.clone());
        let Ok(store) = self.store() else { return PushOffer::NoBackend };
        let current = store.account(AccountId(id)).ok().flatten();
        let mark = store.account_setting(AccountId(id), SIGN_IN_SETTING).ok().flatten();
        match current {
            None => PushOffer::NoBackend,
            Some(a) if a.address != address || a.server_url != server_url || mark != sign_in => PushOffer::Stale,
            Some(_) => match self.backends.get(&AccountId(id)).and_then(|c| c.backend.push()) {
                Some(stream) => PushOffer::Stream(stream, sign_in),
                None => PushOffer::NoPush,
            },
        }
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

    /// When the next outbox entry is due (`Queued` or `Sending`, any
    /// account), or `None` when the outbox is empty.
    pub fn next_outgoing_time(&mut self) -> CoreResult<Option<doormat_model::Timestamp>> {
        Ok(self.store()?.next_outgoing_time()?)
    }

    /// Takes the pins whose day is over off the board (see
    /// `Store::take_down_expired`), queued for the server like any action.
    /// Returns how many. No sync lock: a local write.
    pub fn take_down_expired(&mut self) -> CoreResult<usize> {
        let now = (self.options.clock)();
        Ok(self.store()?.take_down_expired(now)?)
    }

    /// Outbox entries that ended since the last call, with how: sent, or
    /// given up on with the reason as a sentence. Each is reported once;
    /// the first call reports none (it only learns what has already ended,
    /// so a restart never repeats old news; the window asks
    /// `Local::unfinished_drafts` for drafts to bring back) and clears
    /// folders no entry needs any more. A sent entry's folder is removed; a
    /// failed or taken-back send keeps its folder until its draft is
    /// discarded.
    pub fn finished_outgoing(&mut self) -> CoreResult<Vec<(i64, OutgoingState)>> {
        let entries = self.store()?.outbox()?;
        let root = self.outbox_dir.clone();
        let first = self.reported.is_none();
        let reported = self.reported.get_or_insert_with(HashSet::new);
        let mut out = Vec::new();
        for e in &entries {
            let state = match e.state {
                OutboxState::Sent => OutgoingState::Sent,
                OutboxState::Failed => OutgoingState::Failed(
                    e.last_error.clone().filter(|m| !m.trim().is_empty()).unwrap_or_else(|| "It could not be sent.".into()),
                ),
                OutboxState::Cancelled => OutgoingState::Cancelled,
                OutboxState::Queued | OutboxState::Sending => continue,
            };
            if reported.insert(e.id.0) {
                if e.state == OutboxState::Sent || e.discarded {
                    crate::outbox::remove_folder(&root, &e.payload);
                }
                if !first && state != OutgoingState::Cancelled {
                    out.push((e.id.0, state));
                }
            }
        }
        reported.retain(|id| entries.iter().any(|e| e.id.0 == *id));
        if first {
            let live: Vec<String> = entries
                .iter()
                .filter(|e| match e.state {
                    OutboxState::Queued | OutboxState::Sending => true,
                    OutboxState::Failed | OutboxState::Cancelled => !e.discarded,
                    OutboxState::Sent => false,
                })
                .filter_map(|e| crate::outbox::folder_of(&e.payload))
                .collect();
            crate::outbox::remove_orphans(&root, &live);
        }
        Ok(out)
    }

    /// Downloads attachments into the file cache (see [`crate::files`]),
    /// each with where it now is or why it could not be had, as a sentence.
    /// One already cached is not downloaded again. Holds the sync lock.
    pub fn fetch_files(&mut self, ids: &[i64]) -> CoreResult<Vec<(i64, Result<PathBuf, String>)>> {
        let held = self.lock()?;
        let cache = crate::local::lock(&self.cache).clone();
        let mut out = Vec::with_capacity(ids.len());
        for &id in ids {
            let r = self.fetch_file(&held, &cache, id);
            match r {
                Err(CoreError::Stopped) => return Err(CoreError::Stopped),
                Err(CoreError::Store(e)) => return Err(CoreError::Store(e)),
                Err(e) => out.push((id, Err(crate::files::failure_sentence(&e)))),
                Ok(r) => out.push((id, r)),
            }
        }
        Ok(out)
    }

    fn fetch_file(&mut self, held: &SyncLock, cache: &Path, id: i64) -> CoreResult<Result<PathBuf, String>> {
        let store = self.store()?;
        let Some(row) = store.attachment(AttachmentId(id))? else {
            return Ok(Err("This file is no longer in the mail.".into()));
        };
        let path = crate::files::file_path(cache, id, row.name.as_deref());
        if path.is_file() {
            return Ok(Ok(path));
        }
        if row.size > crate::files::MAX_FILE {
            return Ok(Err(format!(
                "This file is {} MB; files over {} MB are not downloaded.",
                row.size.div_ceil(1024 * 1024),
                crate::files::MAX_FILE / (1024 * 1024)
            )));
        }
        let Some(message) = store.message_for_reading(MessageId(row.message.id.0))? else {
            return Ok(Err("This file is no longer in the mail.".into()));
        };
        let (remote, reference) = (message.remote_id.clone(), row.remote_ref.clone());
        let bytes = self.run(held, message.account, move |sync| {
            let (remote, reference) = (remote.clone(), reference.clone());
            Box::pin(async move { sync.download(&remote, &reference, crate::files::MAX_FILE).await })
        })?;
        // The size the message states for the file is its decoded size, on
        // JMAP and Gmail alike: other than that, it came back cut off or
        // padded, and a wrong file is never cached.
        if row.size > 0 && bytes.len() as u64 != row.size {
            return Ok(Err(format!(
                "It came back as {} bytes, not the {} the mail states; try again later.",
                bytes.len(),
                row.size
            )));
        }
        if let Err(e) = crate::files::write_file(&path, &bytes) {
            return Ok(Err(format!("It was downloaded but could not be saved: {e}.")));
        }
        crate::files::prune(cache, &path);
        Ok(Ok(path))
    }

    /// Runs one engine step for an account: on this side's connection, the
    /// runtime and the account's backend, with the sync lock held (the
    /// `_lock` argument proves it), racing the [`Cancel`] if one is set.
    /// The account is read afresh here; a cached backend built for another
    /// address or server, or for an account that is gone, is dropped. A
    /// backend that failed is dropped too, so the next call starts with a
    /// fresh session and re-reads the password. While the account's
    /// provider asked for a pause (see [`Connector::paused_until`]; kept
    /// here across backends), the step is not run at all and the account
    /// reports `RateLimited`.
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
            paused,
            outbox_dir,
            interrupt,
            ..
        } = self;
        let (Some(store), Some(rt)) = (store.as_mut(), runtime.as_ref()) else {
            unreachable!("opened above");
        };
        let Some(account) = store.account(id)? else {
            backends.remove(&id);
            return Err(CoreError::UnknownAccount(id.0));
        };
        let sign_in = store.account_setting(id, SIGN_IN_SETTING)?;
        if backends.get(&id).is_some_and(|c| {
            c.address != account.address
                || c.server_url != account.server_url
                || c.oauth_client != account.oauth_client
                || c.sign_in != sign_in
        }) {
            backends.remove(&id);
        }
        // The provider asked for a pause: nothing goes out before its end,
        // whichever path asked for this step.
        let now = std::time::Instant::now();
        let until = paused
            .get(&id)
            .copied()
            .into_iter()
            .chain(backends.get(&id).and_then(|c| connector.paused_until(&c.backend)))
            .max()
            .filter(|t| *t > now);
        match until {
            Some(t) => {
                paused.insert(id, t);
                return Err(backend_error(account.kind, &account.address, BackendError::RateLimited));
            }
            None => {
                paused.remove(&id);
            }
        }
        let result = {
            let cached = match backends.entry(id) {
                Entry::Occupied(e) => e.into_mut(),
                Entry::Vacant(e) => {
                    let backend = backend_for(connector, secrets, &account)?;
                    // A Google account from before clients had names records
                    // the one it resolved to, so a client imported later
                    // never makes its choice ambiguous.
                    let mut oauth_client = account.oauth_client.clone();
                    if let Some(name) = connector.oauth_client(&backend).filter(|_| oauth_client.is_none()) {
                        store.set_oauth_client(id, Some(&name))?;
                        oauth_client = Some(name);
                    }
                    e.insert(CachedBackend {
                        address: account.address.clone(),
                        server_url: account.server_url.clone(),
                        oauth_client,
                        sign_in,
                        backend,
                    })
                }
            };
            let mut sync = AccountSync::new(store, id, &cached.backend, options).with_outbox(outbox_dir);
            if let Some(flag) = interrupt.as_deref() {
                sync = sync.with_interrupt(flag);
            }
            let fut = step(&mut sync);
            let r = match cancel {
                None => rt.block_on(fut),
                Some(c) => match rt.block_on(c.race(fut)) {
                    Some(r) => r,
                    None => return Err(CoreError::Stopped),
                },
            };
            // Kept here: the backend is dropped below if the step failed.
            if let Some(t) = connector.paused_until(&cached.backend) {
                paused.insert(id, t);
            }
            r
        };
        result.map_err(|e| {
            backends.remove(&id);
            sync_error(e, account.kind, &account.address)
        })
    }
}

fn backend_for<C: Connector>(connector: &C, secrets: &Arc<dyn SecretStore>, account: &Account) -> CoreResult<C::Backend> {
    let secret = secrets.get(&account.address)?.ok_or_else(|| match account.kind {
        AccountKind::Gmail => CoreError::SignIn {
            address: account.address.clone(),
            reason: "no Google sign-in is saved for it".into(),
        },
        _ => CoreError::NoSecret(account.address.clone()),
    })?;
    let target = AccountTarget {
        kind: account.kind,
        address: &account.address,
        server_url: account.server_url.as_deref(),
        oauth_client: account.oauth_client.as_deref(),
        checking: false,
    };
    connector.connect_account(&target, &secret, secrets)
}
