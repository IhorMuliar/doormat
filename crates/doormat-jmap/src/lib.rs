//! Doormat's JMAP backend (RFC 8620, RFC 8621), built and tested against
//! Stalwart 0.16.
//!
//! [`JmapBackend`] implements [`doormat_model::Backend`] for one account:
//!
//! ```no_run
//! use doormat_jmap::{Credentials, JmapBackend};
//! use doormat_model::Backend;
//!
//! # async fn run() -> doormat_model::BackendResult<()> {
//! let backend = JmapBackend::builder(
//!     "https://mail.example.com",
//!     Credentials::basic("me@example.com", "app_..."),
//! )
//! .build()?;
//! let mailboxes = backend.mailboxes().await?; // creates Archive if missing
//! let first_page = backend.changes(None).await?;
//! # Ok(()) }
//! ```
//!
//! The client is a thin layer over `reqwest` and `serde_json` rather than a
//! JMAP library, so the same HTTP stack can serve the Gmail API and
//! Microsoft Graph backends and the dependency tree stays small.

mod backend;
mod client;
mod convert;
mod cursor;
mod protocol;
mod time;

pub use backend::{JmapBackend, JmapBuilder};
pub use client::Credentials;
