//! Doormat's Gmail backend: the Gmail REST API (v1, `users/me`) for Gmail
//! and Google Workspace mailboxes, and Google's OAuth for installed apps.
//!
//! [`GmailBackend`] implements [`doormat_model::Backend`] for one account:
//!
//! ```no_run
//! use doormat_gmail::{GmailBackend, GoogleClient};
//! use doormat_model::Backend;
//!
//! # async fn run(client: GoogleClient, refresh_token: String) -> doormat_model::BackendResult<()> {
//! let backend = GmailBackend::builder(client, refresh_token).build()?;
//! let mailboxes = backend.mailboxes().await?; // labels, plus a synthetic Archive
//! let first_page = backend.changes(None).await?;
//! # Ok(()) }
//! ```
//!
//! - [`labels`]: how labels map to roles and what each action does to them.
//! - [`oauth`]: the sign-in (PKCE, loopback redirect, three ways to get the
//!   code back).
//! - [`quota`]: why requests are paced, and at what rate.
//! - [`endpoints`]: requests and tokens go to Google over HTTPS only.
//! - Sending, finding sent mail and send-as addresses: see
//!   [`GmailBackend`]'s `send`, `find_sent` and `identities`; files are
//!   downloaded by part id and attachment id (`download`).
//! - [`push`]: instant mail, an IMAP connection in IDLE on the inbox used
//!   only to wake the sync (`imap` holds its wire format).
//!
//! Like the JMAP backend it is a thin layer over `reqwest` and
//! `serde_json` (no Google SDK), sharing the HTTP settings in
//! `doormat-net`; the IMAP client is hand-written on tokio and rustls.

mod auth;
mod backend;
mod charset;
mod client;
mod convert;
mod cursor;
mod files;
pub mod endpoints;
mod headers;
mod imap;
pub mod labels;
mod mime;
mod outgoing;
pub mod oauth;
pub mod push;
pub mod quota;
mod wire;

pub use auth::{AUTH_URI, CLIENT_OWNER_ONLY, GoogleClient, RotationHook, TOKEN_URI};
pub use backend::{API_BASE, GmailBackend, GmailBuilder};
pub use files::MAX_DOWNLOAD;
pub use outgoing::MAX_SEND;
pub use oauth::{Grant, MODIFY_SCOPE, Mode, PasteReader, SCOPE, SignIn, sign_in};
pub use push::ImapTiming;
