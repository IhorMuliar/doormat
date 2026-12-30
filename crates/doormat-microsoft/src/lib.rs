//! Doormat's Microsoft 365 backend: the Graph mail API for one Exchange
//! Online mailbox, and the sign-in a client without a registration of its own
//! has to use.
//!
//! [`MsBackend`] implements [`doormat_model::Backend`] for one account:
//!
//! ```no_run
//! use doormat_microsoft::{MsBackend, MsClient};
//! use doormat_model::Backend;
//!
//! # async fn run(tenant: &str, refresh_token: String) -> doormat_model::BackendResult<()> {
//! let client = MsClient::new(tenant).unwrap();
//! let backend = MsBackend::builder(client, refresh_token).build()?;
//! let mailboxes = backend.mailboxes().await?; // folders, with roles
//! # Ok(()) }
//! ```
//!
//! - [`folders`]: what each action does to the mailbox.
//! - [`oauth`]: the sign-in. Doormat borrows a Microsoft client id that the
//!   identity platform has already pre-authorised against Graph
//!   ([`auth::CLIENT_ID`]), which is what gets past a tenant whose users may
//!   not consent to mail scopes — and why the sign-in ends on Microsoft's
//!   page and the address has to be pasted back.
//! - [`endpoints`]: requests and tokens go to Microsoft over HTTPS only.
//! - No push: [`MsBackend::push`] is `None`, and the sync's timer drives it.
//!
//! Like the other backends it is a thin layer over `reqwest` and
//! `serde_json` (no Microsoft SDK), on the HTTP settings in `doormat-net`.

mod auth;
mod backend;
mod client;
mod convert;
mod cursor;
pub mod endpoints;
pub mod folders;
pub mod oauth;
mod outgoing;

pub use auth::{CLIENT_ID, MsClient, REDIRECT_URI, RotationHook, SCOPE};
pub use backend::{API_BASE, MsBackend, MsBuilder};
pub use client::Failure;
pub use oauth::{Grant, PasteReader, SignIn, authorize_url, sign_in};
pub use outgoing::{MAX_DOWNLOAD, MAX_SEND};
