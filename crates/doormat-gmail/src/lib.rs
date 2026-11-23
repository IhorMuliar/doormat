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
//!
//! Like the JMAP backend it is a thin layer over `reqwest` and
//! `serde_json` (no Google SDK), sharing the HTTP settings in
//! `doormat-net`.

mod auth;
mod backend;
mod charset;
mod client;
mod convert;
mod cursor;
pub mod endpoints;
mod headers;
pub mod labels;
mod mime;
pub mod oauth;
pub mod quota;
mod wire;

pub use auth::{AUTH_URI, CLIENT_OWNER_ONLY, GoogleClient, RotationHook, TOKEN_URI};
pub use backend::{API_BASE, GmailBackend, GmailBuilder};
pub use oauth::{Grant, Mode, PasteReader, SCOPE, SignIn, sign_in};
