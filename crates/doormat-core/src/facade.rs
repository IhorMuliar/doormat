//! [`Doormat`]: the one object the Mac app (through UniFFI, later) and the
//! CLI talk to.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use doormat_jmap::{Credentials, JmapBackend};
use doormat_model::{AccountKind, Backend, BackendError};
use doormat_store::{Account, AccountId, ListPosition, MessageId, Store, StoreError};
use tokio::runtime::Runtime;

use crate::api::{
    AccountInfo, AccountSetup, FileHit, FileView, LinkView, Location, MailList, MessageSummary,
    MessageView, OutcomeError, PagePosition, Person, SyncOutcome, UserAction, VerifyOutcome,
};
use crate::engine::{AccountSync, PassReport, SyncError, SyncOptions};
use crate::secrets::{KeychainSecrets, Secret, SecretError, SecretStore};

/// What can go wrong in a facade call.
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Secret(#[from] SecretError),
    /// A backend call for the named account failed.
    #[error("{address}: {source}")]
    Backend { address: String, source: BackendError },
    #[error("no account with id {0}")]
    UnknownAccount(i64),
    #[error("no message with id {0}")]
    UnknownMessage(i64),
    #[error("no password is stored for {0}")]
    NoSecret(String),
    #[error("{0}")]
    Invalid(String),
    #[error("cannot start the network runtime: {0}")]
    Runtime(std::io::Error),
    /// Another sync, flush, verify or account change is running on this
    /// database (in this process or another one, such as the CLI next to
    /// the app). Nothing was done; try again when it has finished.
    #[error("another sync is running on this database")]
    Busy,
    /// The sync lock file could not be opened or locked.
    #[error("cannot lock {path}: {source}")]
    Lock { path: String, source: std::io::Error },
}

/// The result of a facade call.
pub type CoreResult<T> = Result<T, CoreError>;

/// How a new account gets its password.
#[derive(Debug, Clone)]
pub enum SecretSource {
    /// Save this one in the secret store (the Keychain).
    New(Secret),
    /// Use the item already in the secret store under the account's
    /// address.
    Existing,
}

/// JMAP listing page size the app uses. With the engine's fetch batches it
/// bounds what a page holds in memory before its commit (the converted text,
/// plus the originals while they are kept).
const JMAP_PAGE: usize = 200;

/// The sync side: its own store connection, the network runtime and the
/// backends, all created on first use.
#[derive(Default)]
struct SyncSide {
    store: Option<Store>,
    runtime: Option<Runtime>,
    backends: HashMap<AccountId, CachedBackend>,
}

/// A backend with the account details it was built from: it is used only
/// while the account row still says the same, so a changed address or
/// server (or a removed account) never gets the old session.
struct CachedBackend {
    address: String,
    server_url: Option<String>,
    backend: JmapBackend,
}

/// The single-syncer lock: an exclusive advisory lock on a file beside the
/// database, held for the whole of every operation that writes server
/// state (sync, flush, verify, account add and remove), in whichever
/// process runs it. Released when dropped, or by the system when the
/// process ends however it ends. Reads and local actions never take it.
struct SyncLock {
    _file: std::fs::File,
}

/// The lock file of the database at `db`, which should be the file's
/// canonical path (the facade resolves it).
pub fn sync_lock_path(db: &Path) -> PathBuf {
    let mut p = db.as_os_str().to_owned();
    p.push(".sync-lock");
    PathBuf::from(p)
}

/// Doormat's core: the local store, the accounts and their sync.
///
/// Reads (lists, a message, search) and local actions use one SQLite
/// connection and return at once; they never wait for the network. Sync,
/// flush and verify use a second connection on the same file plus a
/// current-thread tokio runtime, both created on the first network call, so
/// opening the store and showing the inbox start neither. Every method takes
/// `&self` and the type is `Send + Sync`: the app may call reads from the
/// main thread while a sync runs on another.
pub struct Doormat {
    path: PathBuf,
    /// The lock file, from the database's canonical path, so every path
    /// to the same file (a symlink, `..`, a different spelling) shares it.
    lock_path: PathBuf,
    ui: Mutex<Store>,
    sync: Mutex<SyncSide>,
    secrets: Box<dyn SecretStore>,
    options: SyncOptions,
}

/// Locks a mutex, taking it over even if a panic poisoned it: the store's
/// transactions roll back on drop, so no half-done state is behind it.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn position(p: Option<PagePosition>) -> Option<ListPosition> {
    p.map(|p| ListPosition {
        received_at: p.received_at,
        id: p.id,
    })
}

fn people(v: Vec<doormat_model::Address>) -> Vec<Person> {
    v.into_iter()
        .map(|a| Person {
            name: a.name,
            email: a.email,
        })
        .collect()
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

fn outcome_error(e: &CoreError) -> OutcomeError {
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
        needs_attention,
    }
}

impl Doormat {
    /// Opens (creating it and its folder if needed) the store at `path`,
    /// with passwords in the macOS Keychain.
    pub fn open(path: impl AsRef<Path>) -> CoreResult<Self> {
        Self::open_with_secrets(path, Box::new(KeychainSecrets::new()))
    }

    /// Like [`open`](Doormat::open), with another secret store (tests use
    /// memory).
    pub fn open_with_secrets(path: impl AsRef<Path>, secrets: Box<dyn SecretStore>) -> CoreResult<Self> {
        Self::open_with(path, secrets, SyncOptions::default())
    }

    /// Like [`open_with_secrets`](Doormat::open_with_secrets), with sync
    /// options.
    pub fn open_with(
        path: impl AsRef<Path>,
        secrets: Box<dyn SecretStore>,
        options: SyncOptions,
    ) -> CoreResult<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)
                .map_err(|e| CoreError::Invalid(format!("cannot create {}: {e}", dir.display())))?;
        }
        let mut store = Store::open(&path)?;
        // Resolved now that the file exists.
        let canonical = std::fs::canonicalize(&path)
            .map_err(|e| CoreError::Invalid(format!("cannot resolve {}: {e}", path.display())))?;
        let lock_path = sync_lock_path(&canonical);
        // A new, empty store's text is by definition this converter's.
        if store.converter_version()?.is_none() && store.role_counts()?.is_empty() {
            store.set_converter_version(doormat_text::CONVERTER_VERSION)?;
        }
        Ok(Doormat {
            path,
            lock_path,
            ui: Mutex::new(store),
            sync: Mutex::new(SyncSide::default()),
            secrets,
            options,
        })
    }

    /// The store file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    // ---- accounts -------------------------------------------------------

    /// Every account, in the order they were added.
    pub fn accounts(&self) -> CoreResult<Vec<AccountInfo>> {
        let ui = lock(&self.ui);
        let ops = ui.pending_operations()?;
        ui.accounts()?
            .into_iter()
            .map(|a| {
                let mine = ops.iter().filter(|o| o.account == a.id);
                Ok(AccountInfo {
                    id: a.id.0,
                    kind: a.kind,
                    pending_actions: mine.clone().count() as u64,
                    failing_actions: mine.filter(|o| o.attempts > 0).count() as u64,
                    unfetched: ui.unfetched(a.id)?.len() as u64,
                    address: a.address,
                    server_url: a.server_url,
                    synced: a.cursor.is_some(),
                    relisting: a.relisting,
                })
            })
            .collect()
    }

    /// Adds an account after checking that the server accepts the
    /// credentials (reading its mailboxes, which also creates the archive
    /// mailbox if the account has none). Only then is a new password saved
    /// and the account stored, so a typo leaves nothing behind.
    pub fn add_account(&self, setup: AccountSetup, secret: SecretSource) -> CoreResult<AccountInfo> {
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
        let _sync = self.sync_lock()?;
        if lock(&self.ui).accounts()?.iter().any(|a| a.address.eq_ignore_ascii_case(&address)) {
            return Err(CoreError::Invalid(format!("{address} is already set up")));
        }
        let password = match &secret {
            SecretSource::New(s) => s.clone(),
            SecretSource::Existing => self
                .secrets
                .get(&address)?
                .ok_or_else(|| CoreError::NoSecret(address.clone()))?,
        };
        let backend = jmap_backend(&setup.server_url, &address, &password)
            .map_err(|source| CoreError::Backend { address: address.clone(), source })?;

        let mut side = lock(&self.sync);
        let mailboxes = runtime(&mut side)?
            .block_on(backend.mailboxes())
            .map_err(|source| CoreError::Backend { address: address.clone(), source })?;
        if let SecretSource::New(s) = &secret {
            self.secrets.set(&address, s)?;
        }
        let server_url = setup.server_url.trim().to_owned();
        let id = {
            let mut ui = lock(&self.ui);
            let id = ui.add_account(setup.kind, &address, Some(&server_url))?;
            ui.set_mailboxes(id, &mailboxes)?;
            id
        };
        side.backends.insert(
            id,
            CachedBackend {
                address: address.clone(),
                server_url: Some(server_url),
                backend,
            },
        );
        drop(side);
        self.accounts()?
            .into_iter()
            .find(|a| a.id == id.0)
            .ok_or(CoreError::UnknownAccount(id.0))
    }

    /// Removes an account and all its local mail and queued actions. The
    /// server is not touched. With `forget_secret`, its password is removed
    /// from the secret store too.
    pub fn remove_account(&self, id: i64, forget_secret: bool) -> CoreResult<()> {
        let _sync = self.sync_lock()?;
        let account = self.account(AccountId(id))?;
        let mut side = lock(&self.sync);
        side.backends.remove(&account.id);
        lock(&self.ui).remove_account(account.id)?;
        if forget_secret {
            self.secrets.delete(&account.address)?;
        }
        Ok(())
    }

    fn account(&self, id: AccountId) -> CoreResult<Account> {
        lock(&self.ui)
            .account(id)?
            .ok_or(CoreError::UnknownAccount(id.0))
    }

    // ---- reading --------------------------------------------------------

    /// Up to `limit` rows of a list, newest first, after `after` when given.
    pub fn list(&self, list: MailList, limit: u32, after: Option<PagePosition>) -> CoreResult<Vec<MessageSummary>> {
        let rows = lock(&self.ui).list(list.kind(), limit as usize, position(after))?;
        Ok(rows.into_iter().map(MessageSummary::from_row).collect())
    }

    /// How many messages a list holds.
    pub fn count(&self, list: MailList) -> CoreResult<u64> {
        Ok(lock(&self.ui).count(list.kind())?)
    }

    /// One message with its readable text, links and files, or `None`.
    pub fn message(&self, id: i64) -> CoreResult<Option<MessageView>> {
        let ui = lock(&self.ui);
        let Some(m) = ui.message(MessageId(id))? else {
            return Ok(None);
        };
        let account_address = ui.account(m.account)?.map(|a| a.address).unwrap_or_default();
        let has_files = m.attachments.iter().any(|(_, a)| !a.inline);
        let sender = m.from.first().cloned();
        Ok(Some(MessageView {
            summary: MessageSummary {
                id,
                account_id: m.account.0,
                received_at: m.received_at,
                sender_name: sender.as_ref().and_then(|a| a.name.clone()),
                sender_email: sender.map(|a| a.email),
                preview: String::new(),
                subject: m.subject,
                seen: m.seen,
                kept: m.flagged,
                has_files,
                location: Location::from_role(m.role),
            },
            account_address,
            from: people(m.from),
            to: people(m.to),
            cc: people(m.cc),
            reply_to: people(m.reply_to),
            delivered_to: m.delivered_to,
            sent_at: m.sent_at,
            text: m.text,
            links: m
                .links
                .into_iter()
                .map(|l| LinkView {
                    start: l.start,
                    end: l.end,
                    url: l.url,
                })
                .collect(),
            files: m
                .attachments
                .into_iter()
                .map(|(id, a)| FileView {
                    id: id.0,
                    name: a.name,
                    mime_type: a.mime_type,
                    size: a.size,
                    inline: a.inline,
                })
                .collect(),
            list_unsubscribe: m.list_unsubscribe,
            list_unsubscribe_post: m.list_unsubscribe_post,
            authentication_results: m.authentication_results,
            spam_report: m.spam_report,
            has_original_html: m.html.is_some(),
        }))
    }

    /// The message's original HTML, when it was stored.
    pub fn original_html(&self, id: i64) -> CoreResult<Option<String>> {
        Ok(lock(&self.ui).message(MessageId(id))?.and_then(|m| m.html))
    }

    /// Messages matching every typed word by prefix, across all accounts
    /// and mailboxes, newest first.
    pub fn search(&self, query: &str, limit: u32, after: Option<PagePosition>) -> CoreResult<Vec<MessageSummary>> {
        let rows = lock(&self.ui).search(query, limit as usize, position(after))?;
        Ok(rows.into_iter().map(MessageSummary::from_row).collect())
    }

    /// Files mode: attachments whose name, sender or subject match every
    /// typed word by prefix, newest first. An empty query lists all files.
    pub fn search_files(&self, query: &str, limit: u32, after: Option<PagePosition>) -> CoreResult<Vec<FileHit>> {
        let rows = lock(&self.ui).search_files(query, limit as usize, position(after))?;
        Ok(rows.into_iter().map(FileHit::from_row).collect())
    }

    // ---- acting ---------------------------------------------------------

    /// Applies an action locally and queues it for the server, in one
    /// transaction, and returns at once. The server hears of it at the next
    /// [`sync`](Doormat::sync) or [`flush`](Doormat::flush).
    pub fn apply(&self, id: i64, action: UserAction) -> CoreResult<()> {
        match lock(&self.ui).apply_action(MessageId(id), &action.action()) {
            Ok(_) => Ok(()),
            Err(StoreError::UnknownMessage(_)) => Err(CoreError::UnknownMessage(id)),
            Err(e) => Err(e.into()),
        }
    }

    /// Applies one action to several messages in one transaction: all of
    /// them, or none if any id is unknown or anything fails.
    pub fn apply_all(&self, ids: &[i64], action: UserAction) -> CoreResult<()> {
        let messages: Vec<MessageId> = ids.iter().copied().map(MessageId).collect();
        match lock(&self.ui).apply_actions(&messages, &action.action()) {
            Ok(_) => Ok(()),
            Err(StoreError::UnknownMessage(m)) => Err(CoreError::UnknownMessage(m.0)),
            Err(e) => Err(e.into()),
        }
    }

    /// Whether syncs store each message's original HTML and plain part (on
    /// by default; see `Store::keep_original_bodies`).
    pub fn keep_original_bodies(&self) -> CoreResult<bool> {
        Ok(lock(&self.ui).keep_original_bodies()?)
    }

    /// Turns storing the original bodies on or off for messages synced
    /// from now on.
    pub fn set_keep_original_bodies(&self, on: bool) -> CoreResult<()> {
        Ok(lock(&self.ui).set_keep_original_bodies(on)?)
    }

    // ---- network --------------------------------------------------------
    //
    // Every call here takes the single-syncer lock for its whole duration
    // and fails with `CoreError::Busy` at once if another holder has it.

    /// One sync pass for every account, one after another. An account that
    /// fails does not stop the others; each outcome says how it went.
    pub fn sync(&self) -> CoreResult<Vec<SyncOutcome>> {
        let held = self.sync_lock()?;
        let accounts = self.ui_accounts()?;
        Ok(accounts
            .into_iter()
            .map(|account| SyncOutcome {
                account_id: account.id.0,
                result: self
                    .run(&held, account.id, |sync| Box::pin(async move { sync.pass().await }))
                    .map_err(|e| outcome_error(&e)),
                address: account.address,
            })
            .collect())
    }

    /// One sync pass for one account.
    pub fn sync_account(&self, id: i64) -> CoreResult<PassReport> {
        let held = self.sync_lock()?;
        self.run(&held, AccountId(id), |sync| Box::pin(async move { sync.pass().await }))
    }

    /// Sends queued actions now, without pulling.
    pub fn flush(&self) -> CoreResult<Vec<SyncOutcome>> {
        let held = self.sync_lock()?;
        let pending: Vec<AccountId> = lock(&self.ui)
            .pending_operations()?
            .into_iter()
            .map(|o| o.account)
            .collect();
        let mut out = Vec::new();
        for account in self.ui_accounts()? {
            if !pending.contains(&account.id) {
                continue;
            }
            let result = self
                .run(&held, account.id, |sync| {
                    Box::pin(async move {
                        let mut report = PassReport::default();
                        sync.push(&mut report).await?;
                        Ok(report)
                    })
                })
                .map_err(|e| outcome_error(&e));
            out.push(SyncOutcome {
                account_id: account.id.0,
                address: account.address,
                result,
            });
        }
        Ok(out)
    }

    /// The verify pass for every account (see `AccountSync::verify`).
    pub fn verify(&self) -> CoreResult<Vec<VerifyOutcome>> {
        let held = self.sync_lock()?;
        let mut out = Vec::new();
        for account in self.ui_accounts()? {
            let result = self
                .run(&held, account.id, |sync| Box::pin(async move { sync.verify().await }))
                .map_err(|e| outcome_error(&e));
            out.push(VerifyOutcome {
                account_id: account.id.0,
                address: account.address,
                result,
            });
        }
        Ok(out)
    }

    /// True when the stored readable text was made by another version of
    /// the text converter than this build's (or by one too old to record
    /// its version): [`reconvert`](Doormat::reconvert) should run.
    pub fn text_is_stale(&self) -> CoreResult<bool> {
        Ok(lock(&self.ui).converter_version()? != Some(doormat_text::CONVERTER_VERSION))
    }

    /// Rebuilds every message's readable text, preview, links and index
    /// rows from its stored originals with this build's converter, in
    /// bounded transactions, and records the converter version (see
    /// [`crate::reconvert`]). No network. Takes the sync lock, because it
    /// rewrites what syncs write: a sync running elsewhere (perhaps an
    /// older build) makes it return [`CoreError::Busy`]. Reads and local
    /// actions go on meanwhile. With `all`, every message with originals is
    /// rewritten even if unchanged, repairing a damaged search index.
    pub fn reconvert(&self, all: bool) -> CoreResult<crate::ReconvertReport> {
        let _held = self.sync_lock()?;
        let mut guard = lock(&self.sync);
        let side = &mut *guard;
        let store = match &mut side.store {
            Some(s) => s,
            slot @ None => slot.insert(Store::open(&self.path)?),
        };
        Ok(crate::reconvert::reconvert(
            store,
            &crate::reconvert::current,
            doormat_text::CONVERTER_VERSION,
            all,
        )?)
    }

    /// The accounts, read and released before any network work.
    fn ui_accounts(&self) -> CoreResult<Vec<Account>> {
        Ok(lock(&self.ui).accounts()?)
    }

    /// Takes the single-syncer lock, or reports [`CoreError::Busy`] at once.
    /// A fresh open of the lock file each time: an advisory lock belongs to
    /// the open file, so two threads of this process exclude each other
    /// just as two processes do.
    fn sync_lock(&self) -> CoreResult<SyncLock> {
        let path = &self.lock_path;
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

    /// Runs one engine step for an account on the sync side: its own
    /// connection, the runtime and the account's backend, with the sync
    /// lock held (the `_lock` argument proves it). The account is read
    /// afresh here; a cached backend built for another address or server,
    /// or for an account that is gone, is dropped. A backend that failed is
    /// dropped too, so the next call starts with a fresh session and
    /// re-reads the password.
    fn run<R>(
        &self,
        _lock: &SyncLock,
        id: AccountId,
        step: impl for<'s> Fn(&'s mut AccountSync<'_, JmapBackend>) -> StepFuture<'s, R>,
    ) -> CoreResult<R> {
        let mut guard = lock(&self.sync);
        let SyncSide {
            store,
            runtime: rt,
            backends,
        } = &mut *guard;
        let store = match store {
            Some(s) => s,
            None => store.insert(Store::open(&self.path)?),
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
        let rt = match rt {
            Some(r) => r,
            None => rt.insert(new_runtime()?),
        };
        let result = {
            let cached = match backends.entry(id) {
                Entry::Occupied(e) => e.into_mut(),
                Entry::Vacant(e) => e.insert(CachedBackend {
                    address: account.address.clone(),
                    server_url: account.server_url.clone(),
                    backend: self.backend_for(&account)?,
                }),
            };
            let mut sync = AccountSync::new(store, id, &cached.backend, &self.options);
            rt.block_on(step(&mut sync))
        };
        result.map_err(|e| {
            backends.remove(&id);
            sync_error(e, &account.address)
        })
    }

    fn backend_for(&self, account: &Account) -> CoreResult<JmapBackend> {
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
        let secret = self
            .secrets
            .get(&account.address)?
            .ok_or_else(|| CoreError::NoSecret(account.address.clone()))?;
        jmap_backend(url, &account.address, &secret).map_err(|source| CoreError::Backend {
            address: account.address.clone(),
            source,
        })
    }

    // ---- measurement ----------------------------------------------------

    /// Runs `f` on the read connection. For the measurement tools in
    /// [`crate::measure`]; writing through it bypasses the store's rules.
    pub(crate) fn with_store<R>(&self, f: impl FnOnce(&Store) -> R) -> R {
        f(&lock(&self.ui))
    }
}

/// A boxed engine step borrowing the engine for `'s`.
type StepFuture<'s, R> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<R, SyncError>> + 's>>;

fn runtime(side: &mut SyncSide) -> CoreResult<&Runtime> {
    let rt = &mut side.runtime;
    Ok(match rt {
        Some(r) => r,
        None => rt.insert(new_runtime()?),
    })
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

fn jmap_backend(url: &str, address: &str, secret: &Secret) -> Result<JmapBackend, BackendError> {
    JmapBackend::builder(url.trim(), Credentials::basic(address, secret.expose()))
        .page_size(JMAP_PAGE)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemorySecrets;
    use doormat_model::{FetchedMessage, Mailbox, Role};

    const ADDRESS: &str = "me@doormat.test";

    fn open(db: &Path) -> Doormat {
        let secrets = MemorySecrets::new();
        secrets.set(ADDRESS, &Secret::new("pw")).unwrap();
        Doormat::open_with_secrets(db, Box::new(secrets)).unwrap()
    }

    fn busy<T: std::fmt::Debug>(r: CoreResult<T>) -> bool {
        matches!(r, Err(CoreError::Busy))
    }

    /// Two facades on one file, as the app and the CLI would have: while
    /// one holds the sync lock, every network-side call of the other is
    /// refused as busy at once, and its reads and local actions are not
    /// held up at all.
    #[test]
    fn one_syncer_per_database_and_local_work_never_waits() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("doormat.db");
        let a = open(&db);
        let b = open(&db);
        let message = {
            let mut s = Store::open(&db).unwrap();
            // Nothing listens on port 1: a sync that gets the lock fails fast.
            let acc = s.add_account(AccountKind::Jmap, ADDRESS, Some("http://127.0.0.1:1")).unwrap();
            let mb = |id: &str, role| Mailbox { remote_id: id.into(), name: id.into(), role };
            s.set_mailboxes(acc, &[mb("in", Role::Inbox), mb("arch", Role::Archive)]).unwrap();
            let m = FetchedMessage {
                remote_id: "r1".into(),
                mailbox_ids: vec!["in".into()],
                subject: "hello".into(),
                ..Default::default()
            };
            s.upsert_message(acc, &m, "hello world", None).unwrap()
        };

        let held = a.sync_lock().unwrap();
        assert!(busy(b.sync()));
        assert!(busy(b.sync_account(1)));
        assert!(busy(b.flush()));
        assert!(busy(b.verify()));
        assert!(busy(b.remove_account(1, false)));
        let setup = AccountSetup {
            kind: AccountKind::Jmap,
            address: "other@doormat.test".into(),
            server_url: "http://127.0.0.1:1".into(),
        };
        assert!(busy(b.add_account(setup, SecretSource::New(Secret::new("pw")))));
        // The holder's own other calls are excluded too (another thread of
        // the app, say).
        assert!(busy(a.sync()));

        let t = std::time::Instant::now();
        b.apply(message.0, UserAction::Dismiss).unwrap();
        assert_eq!(b.count(MailList::Inbox).unwrap(), 0);
        assert_eq!(b.search("hello", 10, None).unwrap().len(), 1);
        assert!(t.elapsed() < std::time::Duration::from_secs(1), "local work does not wait");

        drop(held);
        // Now the flush runs: the server is unreachable, so the action is
        // deferred and kept.
        let out = b.flush().unwrap();
        let report = out[0].result.as_ref().unwrap();
        assert_eq!((report.actions_sent, report.actions_deferred), (0, 1));
        assert!(!report.is_clean());
        let info = &b.accounts().unwrap()[0];
        assert_eq!((info.pending_actions, info.failing_actions), (1, 1));

        // A lock held by another process, simulated by locking the file.
        let other = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(sync_lock_path(&std::fs::canonicalize(&db).unwrap()))
            .unwrap();
        other.lock().unwrap();
        assert!(busy(a.sync()));
        drop(other);
        assert!(a.sync().is_ok());
    }
}

#[cfg(all(test, unix))]
mod symlink_tests {
    use super::*;
    use crate::secrets::MemorySecrets;

    /// The same file through a symlink (and through a `..` path) shares
    /// one lock with the real path.
    #[test]
    fn every_path_to_one_database_shares_its_lock() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("data").join("doormat.db");
        let a = Doormat::open_with_secrets(&real, Box::new(MemorySecrets::new())).unwrap();
        let link = dir.path().join("link.db");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let b = Doormat::open_with_secrets(&link, Box::new(MemorySecrets::new())).unwrap();
        let dotted = dir.path().join("data").join("..").join("data").join("doormat.db");
        let c = Doormat::open_with_secrets(&dotted, Box::new(MemorySecrets::new())).unwrap();

        let held = a.sync_lock().unwrap();
        assert!(matches!(b.sync(), Err(CoreError::Busy)));
        assert!(matches!(c.sync(), Err(CoreError::Busy)));
        drop(held);
        let held = b.sync_lock().unwrap();
        assert!(matches!(a.sync(), Err(CoreError::Busy)));
        drop(held);
        assert!(a.sync().is_ok());
    }
}
