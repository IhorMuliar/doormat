//! [`Doormat`]: the core as one object, for the `doormat` CLI and the
//! tests: [`Local`] (the window's side) and a [`Syncer`] (the sync side)
//! on the same database, called from one thread.
//!
//! The Mac app does not use it: it keeps the [`Local`] on its main thread
//! and hands a [`Syncer`] to the [`crate::SyncLoop`]'s thread.

use std::path::Path;
use std::sync::{Arc, Mutex};

use doormat_model::BackendError;
use doormat_store::StoreError;

use crate::api::{
    AccountInfo, AccountSetup, FileHit, MailList, MessageSummary, MessageView, PagePosition, SyncOutcome,
    UserAction, VerifyOutcome,
};
use crate::engine::{PassReport, SyncOptions};
use crate::local::{Local, lock};
use crate::secrets::{KeychainSecrets, Secret, SecretError, SecretStore};
use crate::syncer::Syncer;

/// What can go wrong in a core call.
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
    /// A Google account's sign-in no longer works (revoked, expired, or
    /// never saved): only signing in again helps.
    #[error("{address}: sign in again ({reason})")]
    SignIn { address: String, reason: String },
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
    /// The sync side was asked to stop (`Cancel`) and dropped the step it
    /// was in; what it had committed stays, and the next pass goes on from
    /// there.
    #[error("the sync was stopped")]
    Stopped,
}

/// The result of a core call.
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

/// Doormat's core as one object: the local store, the accounts and their
/// sync.
///
/// Reads and local actions go to the [`Local`] half and return at once;
/// they never wait for the network or for a sync, even one running on
/// another thread through the same `Doormat`. Network calls go to the
/// [`Syncer`] half: its own connection, plus a current-thread tokio runtime
/// created on the first network call, so opening the store and showing the
/// inbox start neither. Every method takes `&self` and the type is
/// `Send + Sync`.
pub struct Doormat {
    local: Local,
    sync: Mutex<Syncer>,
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
    pub fn open_with(path: impl AsRef<Path>, secrets: Box<dyn SecretStore>, options: SyncOptions) -> CoreResult<Self> {
        let local = Local::open(path)?;
        let sync = Syncer::new(&local, Arc::from(secrets), options);
        Ok(Doormat {
            local,
            sync: Mutex::new(sync),
        })
    }

    /// The store file.
    pub fn path(&self) -> &Path {
        self.local.path()
    }

    /// The window's half, for callers that want reads without the facade.
    pub fn local(&self) -> &Local {
        &self.local
    }

    // ---- accounts -------------------------------------------------------

    /// Every account, in the order they were added.
    pub fn accounts(&self) -> CoreResult<Vec<AccountInfo>> {
        self.local.accounts()
    }

    /// Adds an account after checking the credentials with the server (see
    /// [`Syncer::add_account`]).
    pub fn add_account(&self, setup: AccountSetup, secret: SecretSource) -> CoreResult<AccountInfo> {
        lock(&self.sync).add_account(setup, secret)
    }

    /// Replaces a Google account's sign-in (see [`Syncer::sign_in_again`]).
    pub fn sign_in_again(&self, id: i64, refresh_token: Secret, client: Option<&str>) -> CoreResult<AccountInfo> {
        lock(&self.sync).sign_in_again(id, refresh_token, client)
    }

    /// Whether each account has instant mail now (see
    /// [`Syncer::instant_mail`]).
    pub fn instant_mail(&self) -> CoreResult<Vec<(i64, crate::InstantMail)>> {
        lock(&self.sync).instant_mail()
    }

    /// The stored Google clients and the accounts using each (see
    /// [`Syncer::google_clients`]).
    pub fn google_clients(&self) -> CoreResult<Vec<(crate::google::NamedClient, Vec<String>)>> {
        lock(&self.sync).google_clients()
    }

    /// Stores a Google client from its Cloud console file (see
    /// [`Syncer::import_google_client`]).
    pub fn import_google_client(
        &self,
        json: &str,
        name: Option<&str>,
        replace: bool,
    ) -> CoreResult<crate::google::NamedClient> {
        lock(&self.sync).import_google_client(json, name, replace)
    }

    /// Removes a stored Google client no account uses (see
    /// [`Syncer::remove_google_client`]).
    pub fn remove_google_client(&self, name: &str) -> CoreResult<()> {
        lock(&self.sync).remove_google_client(name)
    }

    /// Removes an account and all its local mail and queued actions (see
    /// [`Syncer::remove_account`]).
    pub fn remove_account(&self, id: i64, forget_secret: bool) -> CoreResult<()> {
        lock(&self.sync).remove_account(id, forget_secret)
    }

    // ---- reading --------------------------------------------------------

    /// Up to `limit` rows of a list, newest first, after `after` when given.
    pub fn list(&self, list: MailList, limit: u32, after: Option<PagePosition>) -> CoreResult<Vec<MessageSummary>> {
        self.local.list(list, limit, after)
    }

    /// How many messages a list holds.
    pub fn count(&self, list: MailList) -> CoreResult<u64> {
        self.local.count(list)
    }

    /// One message with its readable text, links and files, or `None`.
    pub fn message(&self, id: i64) -> CoreResult<Option<MessageView>> {
        self.local.message(id)
    }

    /// The message's original HTML, when it was stored.
    pub fn original_html(&self, id: i64) -> CoreResult<Option<String>> {
        self.local.original_html(id)
    }

    /// Messages matching every typed word by prefix, across all accounts
    /// and mailboxes, newest first.
    pub fn search(&self, query: &str, limit: u32, after: Option<PagePosition>) -> CoreResult<Vec<MessageSummary>> {
        self.local.search(query, limit, after)
    }

    /// Files mode: attachments whose name, sender or subject match every
    /// typed word by prefix, newest first. An empty query lists all files.
    pub fn search_files(&self, query: &str, limit: u32, after: Option<PagePosition>) -> CoreResult<Vec<FileHit>> {
        self.local.search_files(query, limit, after)
    }

    /// The board, from one snapshot (see [`Local::board`]).
    pub fn board(&self, limit: u32) -> CoreResult<crate::BoardList> {
        self.local.board(limit)
    }

    /// A page of search results with hit lines and the top senders (see
    /// [`Local::search_page`]).
    pub fn search_page(
        &self,
        query: &str,
        options: &crate::SearchOptions,
        limit: u32,
        after: Option<PagePosition>,
    ) -> CoreResult<crate::SearchPage> {
        self.local.search_page(query, options, limit, after)
    }

    /// A page of Files mode with the top senders (see [`Local::file_page`]).
    pub fn file_page(
        &self,
        query: &str,
        options: &crate::SearchOptions,
        limit: u32,
        after: Option<PagePosition>,
    ) -> CoreResult<crate::FilePage> {
        self.local.file_page(query, options, limit, after)
    }

    // ---- writing --------------------------------------------------------

    /// A reply's draft (see [`Local::reply_draft`]).
    pub fn reply_draft(&self, id: i64) -> CoreResult<crate::Draft> {
        self.local.reply_draft(id)
    }

    /// Who the owner can send from (see [`Local::senders`]).
    pub fn senders(&self) -> CoreResult<crate::SenderChoices> {
        self.local.senders()
    }

    /// Sets an account's sending domains (see [`Local::set_send_domains`]).
    pub fn set_send_domains(&self, account: i64, domains: &[String]) -> CoreResult<Vec<String>> {
        self.local.set_send_domains(account, domains)
    }

    /// Queues a send (see [`Local::queue_send`]); a [`flush`](Doormat::flush)
    /// or [`sync`](Doormat::sync) once `delay` has passed sends it.
    pub fn queue_send(&self, draft: &crate::Draft, delay: std::time::Duration) -> CoreResult<i64> {
        self.local.queue_send(draft, delay)
    }

    /// Erases a junk message and queues its unsubscribe (see
    /// [`Local::queue_unsubscribe`]).
    pub fn queue_unsubscribe(&self, id: i64, delay: std::time::Duration) -> CoreResult<i64> {
        self.local.queue_unsubscribe(id, delay)
    }

    /// Takes back a queued send or unsubscribe (see
    /// [`Local::cancel_outgoing`]).
    pub fn cancel_outgoing(&self, id: i64) -> CoreResult<bool> {
        self.local.cancel_outgoing(id)
    }

    /// Every outbox entry kept, oldest first.
    pub fn outbox(&self) -> CoreResult<Vec<crate::OutboxEntry>> {
        self.local.outbox()
    }

    /// Drafts of sends that did not go out (see [`Local::unfinished_drafts`]).
    pub fn unfinished_drafts(&self) -> CoreResult<Vec<crate::UnfinishedDraft>> {
        self.local.unfinished_drafts()
    }

    /// Lets go of an unfinished send's draft (see [`Local::discard_outgoing`]).
    pub fn discard_outgoing(&self, id: i64) -> CoreResult<bool> {
        self.local.discard_outgoing(id)
    }

    // ---- files ----------------------------------------------------------

    /// Puts downloaded files under this caches folder (see
    /// [`Local::set_caches_dir`]).
    pub fn set_caches_dir(&self, caches: impl AsRef<Path>) -> CoreResult<std::path::PathBuf> {
        self.local.set_caches_dir(caches)
    }

    /// The cached copy of an attachment, if downloaded.
    pub fn cached_file(&self, id: i64) -> CoreResult<Option<std::path::PathBuf>> {
        self.local.cached_file(id)
    }

    /// Downloads an attachment into the cache now (or finds it there) and
    /// returns where it is; a failure is [`CoreError::Invalid`] with the
    /// sentence the window would show. Takes the sync lock.
    pub fn fetch_file(&self, id: i64) -> CoreResult<std::path::PathBuf> {
        let mut results = lock(&self.sync).fetch_files(&[id])?;
        match results.pop() {
            Some((_, Ok(path))) => Ok(path),
            Some((_, Err(why))) => Err(CoreError::Invalid(why)),
            None => Err(CoreError::Invalid("nothing was fetched".into())),
        }
    }

    // ---- acting ---------------------------------------------------------

    /// Applies an action locally and queues it for the server, in one
    /// transaction, and returns at once. The server hears of it at the next
    /// [`sync`](Doormat::sync) or [`flush`](Doormat::flush).
    pub fn apply(&self, id: i64, action: UserAction) -> CoreResult<()> {
        self.local.apply(id, action)
    }

    /// Applies one action to several messages in one transaction: all of
    /// them, or none if any id is unknown or anything fails.
    pub fn apply_all(&self, ids: &[i64], action: UserAction) -> CoreResult<()> {
        self.local.apply_all(ids, action)
    }

    /// Whether syncs store each message's original HTML and plain part (on
    /// by default; see `Store::keep_original_bodies`).
    pub fn keep_original_bodies(&self) -> CoreResult<bool> {
        self.local.keep_original_bodies()
    }

    /// Turns storing the original bodies on or off for messages synced
    /// from now on.
    pub fn set_keep_original_bodies(&self, on: bool) -> CoreResult<()> {
        self.local.set_keep_original_bodies(on)
    }

    // ---- network --------------------------------------------------------
    //
    // Every call here takes the single-syncer lock for its whole duration
    // and fails with `CoreError::Busy` at once if another holder has it.

    /// One sync pass for every account (see [`Syncer::sync`]).
    pub fn sync(&self) -> CoreResult<Vec<SyncOutcome>> {
        lock(&self.sync).sync()
    }

    /// One sync pass for one account.
    pub fn sync_account(&self, id: i64) -> CoreResult<PassReport> {
        lock(&self.sync).sync_account(id)
    }

    /// Sends queued actions now, without pulling.
    pub fn flush(&self) -> CoreResult<Vec<SyncOutcome>> {
        lock(&self.sync).flush()
    }

    /// Takes down the pins whose day is over (see
    /// [`Syncer::take_down_expired`]).
    pub fn take_down_expired(&self) -> CoreResult<usize> {
        lock(&self.sync).take_down_expired()
    }

    /// The verify pass for every account (see `AccountSync::verify`).
    pub fn verify(&self) -> CoreResult<Vec<VerifyOutcome>> {
        lock(&self.sync).verify()
    }

    /// True when the stored readable text was made by another version of
    /// the text converter than this build's: [`reconvert`](Doormat::reconvert)
    /// should run.
    pub fn text_is_stale(&self) -> CoreResult<bool> {
        self.local.text_is_stale()
    }

    /// Rebuilds the stored readable text with this build's converter (see
    /// [`Syncer::reconvert`]).
    pub fn reconvert(&self, all: bool) -> CoreResult<crate::ReconvertReport> {
        lock(&self.sync).reconvert(all)
    }

    // ---- measurement ----------------------------------------------------

    /// Runs `f` on the read connection. For the measurement tools in
    /// [`crate::measure`]; writing through it bypasses the store's rules.
    pub(crate) fn with_store<R>(&self, f: impl FnOnce(&doormat_store::Store) -> R) -> R {
        self.local.with_store(f)
    }

    /// Takes the single-syncer lock as a sync would, for tests.
    #[cfg(test)]
    fn sync_lock(&self) -> CoreResult<crate::syncer::SyncLock> {
        crate::syncer::take_sync_lock(self.local.lock_path())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemorySecrets;
    use doormat_model::{AccountKind, FetchedMessage, Mailbox, Role};
    use doormat_store::Store;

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
            google_client: None,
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
            .open(crate::sync_lock_path(&std::fs::canonicalize(&db).unwrap()))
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
