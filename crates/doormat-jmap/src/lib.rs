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
//!
//! Sending uploads the message, imports it into Sent with `$seen` and
//! submits it in one request; which identity it goes from, and how a lost
//! answer is told from a refusal, is in `backend/send.rs`. Uploads and
//! downloads go through the session's `uploadUrl` and `downloadUrl`, moved
//! onto the configured origin like `apiUrl`.
//!
//! [`doormat_model::Backend::push`] gives an EventSource stream
//! ([`JmapPush`]) on its own HTTP client; see [`push`] for what it asks the
//! server for and how it tells a dead connection.

mod backend;
mod client;
mod convert;
mod cursor;
mod protocol;
pub mod push;
mod time;

pub use backend::{JmapBackend, JmapBuilder};
pub use client::Credentials;
pub use push::JmapPush;
