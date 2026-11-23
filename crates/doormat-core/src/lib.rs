//! Doormat's core: accounts and their secrets, the sync engine, and the
//! facade the Mac app (through UniFFI, later) and the `doormat` CLI call.
//!
//! - [`Doormat`] is the facade: open the store, list, read, search, act,
//!   sync. Plain owned values in and out ([`api`]).
//! - [`engine`] is the sync engine, generic over [`doormat_model::Backend`];
//!   its module docs say how a pass stays crash-safe.
//! - [`secrets`] keeps passwords out of the store: in the macOS Keychain, or
//!   in memory for tests.
//! - [`measure`] answers the spec's technical questions on a real store.
//! - [`reconvert`] rebuilds stored readable text after a converter upgrade.
//!
//! Threading: reads and local actions are synchronous calls on one SQLite
//! connection. Network work runs on a second connection inside a
//! current-thread tokio runtime that the facade starts on the first sync;
//! nothing here spawns threads.

pub mod api;
pub mod engine;
mod facade;
pub mod measure;
pub mod reconvert;
pub mod secrets;

pub use api::{
    AccountInfo, AccountSetup, FileHit, FileView, LinkView, Location, MailList, MessageSummary,
    MessageView, OutcomeError, PagePosition, Person, SyncOutcome, UserAction, VerifyOutcome,
};
pub use doormat_model::AccountKind;
pub use engine::{PassReport, SyncOptions, VerifyReport};
pub use reconvert::ReconvertReport;
pub use facade::{CoreError, CoreResult, Doormat, SecretSource, sync_lock_path};
pub use secrets::{KeychainSecrets, MemorySecrets, Secret, SecretError, SecretStore};
