//! Google accounts: where the OAuth client and each account's refresh token
//! are kept, and the sign-in, for the CLI now and the window later.
//!
//! Both live in the [`SecretStore`] (the Keychain, service `doormat`):
//!
//! - The OAuth client of the owner's Cloud project, one item under the
//!   account name [`GOOGLE_CLIENT_ITEM`], stored as Google's own client
//!   JSON (`{"installed": {...}}`). Imported once from the file the Cloud
//!   console downloads ([`import_client`]).
//! - Each Gmail account's refresh token, under the account's address like a
//!   password, but wrapped so it can never be mistaken for one:
//!   `{"type":"google-oauth-refresh-token","refresh_token":"..."}`.
//!
//! Access tokens are never stored: the backend keeps them in memory.

use std::sync::Arc;
use std::time::Duration;

use doormat_gmail::{GoogleClient, Mode, SignIn};

use crate::facade::{CoreError, CoreResult};
use crate::secrets::{Secret, SecretStore};

/// The Keychain account name of the Google OAuth client. Not an address, so
/// it can never collide with an account's own item.
pub const GOOGLE_CLIENT_ITEM: &str = "google-oauth-client";

/// The `type` of a stored refresh token.
const REFRESH_TYPE: &str = "google-oauth-refresh-token";

/// How long a sign-in waits for the owner to finish in the browser.
pub const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Reads the client file Google's Cloud console downloads and stores the
/// client in `secrets`, replacing any earlier one. Returns the client id
/// (not secret) to confirm what was stored; the secret is never shown.
pub fn import_client(secrets: &dyn SecretStore, json: &str) -> CoreResult<String> {
    let client = GoogleClient::from_google_json(json).map_err(CoreError::Invalid)?;
    secrets.set(GOOGLE_CLIENT_ITEM, &Secret::new(client.to_json()))?;
    Ok(client.client_id)
}

/// The stored Google OAuth client, or a settings error that says how to
/// import one.
pub fn client(secrets: &dyn SecretStore) -> CoreResult<GoogleClient> {
    let item = secrets.get(GOOGLE_CLIENT_ITEM)?.ok_or_else(|| {
        CoreError::Invalid(
            "no Google OAuth client is set up: run `doormat google-client import <file>` with the client file \
             from the Google Cloud console"
                .into(),
        )
    })?;
    GoogleClient::from_google_json(item.expose()).map_err(|e| CoreError::Invalid(format!("the stored Google client: {e}")))
}

/// A refresh token as it is stored under the account's address.
pub(crate) fn wrap_refresh_token(token: &str) -> Secret {
    Secret::new(serde_json::json!({ "type": REFRESH_TYPE, "refresh_token": token }).to_string())
}

/// The refresh token in a stored item, or `None` when the item is not one
/// (a password, say).
pub(crate) fn unwrap_refresh_token(item: &Secret) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(item.expose()).ok()?;
    (v["type"] == REFRESH_TYPE)
        .then(|| v["refresh_token"].as_str().map(str::to_owned))
        .flatten()
        .filter(|t| !t.is_empty())
}

/// A hook that stores a refresh token Google issued in place of the old
/// one, under `address`. A failure to store is logged, not fatal: the old
/// token keeps working until Google retires it.
pub(crate) fn rotation_hook(secrets: Arc<dyn SecretStore>, address: String) -> doormat_gmail::RotationHook {
    Arc::new(move |token: &str| {
        if let Err(e) = secrets.set(&address, &wrap_refresh_token(token)) {
            eprintln!("doormat-sync: {address}: storing the renewed Google sign-in failed: {e}");
        }
    })
}

/// How the sign-in page is opened and the code comes back (see
/// [`doormat_gmail::oauth`]).
pub type SignInMode = Mode;

/// Signs in to Google with the stored client and returns the refresh token,
/// to pass to `add_account` or `sign_in_again` as
/// `SecretSource::New`. Blocks the calling thread (it runs its own
/// network runtime) until the owner is done, [`SIGN_IN_TIMEOUT`] at most.
/// `show` receives what to tell the owner: the authorization address and
/// what to do with it, never a code or token.
pub fn sign_in(
    secrets: &dyn SecretStore,
    login_hint: Option<&str>,
    mode: SignInMode,
    show: Box<dyn FnMut(&str) + Send>,
) -> CoreResult<Secret> {
    let client = client(secrets)?;
    sign_in_with(&client, login_hint, mode, show, SIGN_IN_TIMEOUT)
}

/// [`sign_in`] with a given client and timeout, for tests.
pub fn sign_in_with(
    client: &GoogleClient,
    login_hint: Option<&str>,
    mode: SignInMode,
    show: Box<dyn FnMut(&str) + Send>,
    timeout: Duration,
) -> CoreResult<Secret> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(CoreError::Runtime)?;
    let http = doormat_net::client_builder()
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| CoreError::Invalid(format!("cannot build the HTTP client: {e}")))?;
    let options = SignIn {
        login_hint: login_hint.map(str::to_owned),
        timeout,
        show,
    };
    let grant = runtime
        .block_on(doormat_gmail::sign_in(&http, client, options, mode))
        .map_err(|source| CoreError::Backend {
            address: login_hint.unwrap_or("Google").to_owned(),
            source,
        })?;
    runtime.shutdown_background();
    Ok(Secret::new(grant.refresh_token))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemorySecrets;

    #[test]
    fn the_client_and_tokens_are_stored_recognisably() {
        let secrets = MemorySecrets::new();
        assert!(matches!(client(&secrets), Err(CoreError::Invalid(m)) if m.contains("google-client import")));
        let id = import_client(
            &secrets,
            r#"{"installed":{"client_id":"1-x.apps.googleusercontent.com","client_secret":"GOCSPX-s",
                "auth_uri":"https://accounts.google.com/o/oauth2/auth","token_uri":"https://oauth2.googleapis.com/token"}}"#,
        )
        .unwrap();
        assert_eq!(id, "1-x.apps.googleusercontent.com");
        assert_eq!(client(&secrets).unwrap().client_secret.as_deref(), Some("GOCSPX-s"));
        assert!(matches!(import_client(&secrets, "{not json"), Err(CoreError::Invalid(m)) if !m.contains("not json")));

        let wrapped = wrap_refresh_token("1//tok");
        assert!(wrapped.expose().contains(REFRESH_TYPE));
        assert_eq!(unwrap_refresh_token(&wrapped).as_deref(), Some("1//tok"));
        assert_eq!(unwrap_refresh_token(&Secret::new("a password")), None);
        assert_eq!(unwrap_refresh_token(&Secret::new(r#"{"type":"other","refresh_token":"x"}"#)), None);
    }
}
