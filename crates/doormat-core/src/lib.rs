//! Doormat's core: accounts and their secrets, the sync engine, the sync
//! loop, and the two halves every client is built from.
//!
//! - [`Local`] is the window's half: open the store, list, read, search,
//!   act. Plain owned values in and out ([`api`]). Never waits for the
//!   network or for a sync.
//! - [`Syncer`] is the sync half: its own connection, the network runtime
//!   and the backends; sync, flush, verify, reconvert, account changes.
//! - [`SyncLoop`] runs a [`Syncer`] on a background thread: a pass at once,
//!   then on a timer and whenever woken, reporting to a [`SyncObserver`].
//! - [`Doormat`] puts both halves behind one object, for the CLI and tests.
//! - [`engine`] is the sync engine, generic over [`doormat_model::Backend`];
//!   its module docs say how a pass stays crash-safe.
//! - [`secrets`] keeps passwords out of the store: in the macOS Keychain, or
//!   in memory for tests.
//! - [`google`] keeps the Google OAuth client and each Gmail account's
//!   refresh token there too, and runs the sign-in.
//! - [`measure`] answers the spec's technical questions on a real store.
//! - [`reconvert`] rebuilds stored readable text after a converter upgrade.
//!
//! Threading: the two halves have one SQLite connection each on the same
//! file (WAL), so reads never wait for a sync and a local action waits at
//! most for one page's commit. Network work runs inside a current-thread
//! tokio runtime on whichever thread owns the [`Syncer`]. The core starts
//! two threads, both from the [`SyncLoop`]: the loop's own, and, once an
//! account has a push stream, the push thread that keeps the streams open
//! (see the [`SyncLoop`] docs).

pub mod api;
mod compose;
pub mod engine;
mod facade;
pub mod files;
pub mod google;
pub mod health;
mod local;
pub mod measure;
pub mod microsoft;
mod netwatch;
pub mod outbox;
mod push;
pub mod reconvert;
pub mod secrets;
mod sync_loop;
mod syncer;

pub use api::{
    AccountInfo, AccountSetup, Arrival, BoardList, CatchUpList, Draft, ErrorKind, FileHit, FilePage, FileView, HitLink,
    InstantMail,
    LinkView, Location, MailList, Mark, MessageSummary, MessageView, OutcomeError, OutgoingState, PagePosition, Person,
    Replaces, SavedDraft, SearchHit, SearchOptions, SearchPage, SenderAddress, SenderChoices, SenderCount, SenderDomain, SenderKind,
    SyncOutcome, UnfinishedDraft, UserAction, VerifyOutcome,
};
pub use doormat_model::AccountKind;
pub use compose::{ADD_TO, ALREADY_UNSUBSCRIBING, CHOOSE_FROM, FILES_TOO_LARGE, NOT_IN_JUNK, NOT_REPLACEABLE, NO_UNSUBSCRIBE};
pub use doormat_store::{OutboxEntry, OutboxKind, OutboxState, StoreError};
pub use engine::{PassReport, SyncOptions, VerifyReport};
pub use facade::{CoreError, CoreResult, Doormat, SecretSource};
pub use local::Local;
pub use reconvert::ReconvertReport;
pub use secrets::{KeychainSecrets, MemorySecrets, Secret, SecretError, SecretStore};
pub use sync_loop::{
    LoopOptions, NO_ACCOUNT, REFUSED_NOTICE, SyncLoop, SyncObserver, SyncState, SyncWaker, caption, refused, unsent,
};
pub use push::{NETWORK_CHANGE, PushNotice, PushNoticeKind, PushStatus};
pub use syncer::{
    ANNOUNCE_WINDOW, ARRIVAL_MEMORY, AccountTarget, AnyBackend, Cancel, Connector, JmapConnector, MailConnector, PushOffer,
    Syncer,
    error_kind, sync_lock_path,
};
