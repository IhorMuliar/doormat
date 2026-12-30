//! Microsoft accounts: the tenant they sign in to, each account's refresh
//! token, and the sign-in itself.
//!
//! There is no client to import: Doormat signs in with a Microsoft client id
//! that the identity platform has already pre-authorised against Graph, so
//! there is nothing to register and nothing to choose. What an account
//! records instead is its **tenant**, which a borrowed multitenant client
//! needs named (or the picker offers every organisation in the world).
//!
//! Everything lives in the [`SecretStore`] (the Keychain, service
//! `doormat`): one item per account, under its address like a password,
//! wrapped so it can never be mistaken for one and naming the tenant it
//! belongs to: `{"type":"microsoft-oauth-refresh-token","tenant":"<guid>","refresh_token":"..."}`.
//! A sign-in replaces it whole.
//!
//! Access tokens are never stored: the backend keeps them in memory.

use std::sync::Arc;
use std::time::Duration;

use doormat_microsoft::{MsClient, PasteReader, SignIn};
use crate::facade::{CoreError, CoreResult};
use crate::secrets::{Secret, SecretStore};

/// The `type` of a stored refresh token.
const REFRESH_TYPE: &str = "microsoft-oauth-refresh-token";

/// How long a sign-in waits for the owner to finish in the browser.
pub const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Opens an address in a browser.
pub type Opener = Box<dyn FnOnce(&str) -> std::io::Result<()> + Send>;

/// A finished sign-in.
pub struct SignedIn {
    pub refresh_token: Secret,
    pub tenant: String,
}

/// The stored item for a refresh token and its tenant.
pub(crate) fn wrap_refresh_token(token: &str, tenant: &str) -> Secret {
    Secret::new(
        serde_json::json!({ "type": REFRESH_TYPE, "tenant": tenant, "refresh_token": token }).to_string(),
    )
}

/// The token and tenant of a stored item, if it is one.
pub(crate) fn unwrap_refresh_token(item: &Secret) -> Option<(String, String)> {
    let v: serde_json::Value = serde_json::from_str(item.expose()).ok()?;
    if v["type"] != REFRESH_TYPE {
        return None;
    }
    Some((
        v["refresh_token"].as_str()?.to_owned(),
        v["tenant"].as_str()?.to_owned(),
    ))
}

/// The token and tenant an account's backend is built from.
pub(crate) fn pairing(item: &Secret, address: &str) -> CoreResult<(String, String)> {
    unwrap_refresh_token(item).ok_or_else(|| CoreError::SignIn {
        address: address.to_owned(),
        reason: "the saved item is not a Microsoft sign-in".into(),
    })
}

/// A hook that stores a refresh token Microsoft issued in place of the old
/// one, only when what is stored still is the old one: a sign-in made
/// meanwhile must not be overwritten by a refresh of the grant it replaced.
pub(crate) fn rotation_hook(secrets: Arc<dyn SecretStore>, address: String) -> doormat_microsoft::RotationHook {
    Arc::new(move |old: &str, new: &str| {
        let Some(stored) = secrets.get(&address).ok().flatten() else {
            return;
        };
        let Some((token, tenant)) = unwrap_refresh_token(&stored) else {
            return;
        };
        if token == old {
            let _ = secrets.set(&address, &wrap_refresh_token(new, &tenant));
        }
    })
}

/// Signs in for `tenant`, calling `show` with what to tell the owner.
pub fn sign_in(
    tenant: &str,
    login_hint: Option<&str>,
    open: Option<Opener>,
    read: PasteReader,
    show: Box<dyn FnMut(&str) + Send>,
) -> CoreResult<SignedIn> {
    sign_in_with(tenant, login_hint, open, read, show, SIGN_IN_TIMEOUT)
}

/// [`sign_in`] with a timeout, for tests.
pub fn sign_in_with(
    tenant: &str,
    login_hint: Option<&str>,
    open: Option<Opener>,
    read: PasteReader,
    show: Box<dyn FnMut(&str) + Send>,
    timeout: Duration,
) -> CoreResult<SignedIn> {
    let client = MsClient::new(tenant).map_err(|source| CoreError::Backend {
        address: login_hint.unwrap_or(tenant).to_owned(),
        source,
    })?;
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
        open,
        read,
    };
    let grant = runtime
        .block_on(doormat_microsoft::sign_in(&http, &client, options))
        .map_err(|source| CoreError::Backend {
            address: login_hint.unwrap_or(tenant).to_owned(),
            source,
        })?;
    runtime.shutdown_background();
    Ok(SignedIn {
        refresh_token: Secret::new(grant.refresh_token),
        tenant: tenant.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemorySecrets;

    #[test]
    fn tokens_are_stored_recognisably_with_their_tenant() {
        let wrapped = wrap_refresh_token("M.C5-abc", "3415f2f7-f5a8-4092-b52a-003aaf844853");
        let stored = unwrap_refresh_token(&wrapped).unwrap();
        assert_eq!(stored.0, "M.C5-abc");
        assert_eq!(stored.1, "3415f2f7-f5a8-4092-b52a-003aaf844853");
        // A password is not one.
        assert_eq!(unwrap_refresh_token(&Secret::new("hunter2")), None);
        assert_eq!(unwrap_refresh_token(&Secret::new(r#"{"type":"other"}"#)), None);
    }

    #[test]
    fn the_tenant_is_named_or_the_account_asks_to_sign_in_again() {
        let item = wrap_refresh_token("t", "ktu.lt");
        assert_eq!(pairing(&item, "me@ktu.lt").unwrap(), ("t".to_owned(), "ktu.lt".to_owned()));
        assert!(matches!(pairing(&Secret::new("x"), "me@ktu.lt"), Err(CoreError::SignIn { .. })));
    }

    #[test]
    fn a_renewed_token_replaces_only_the_one_it_renews() {
        let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecrets::new());
        let me = "me@ktu.lt";
        let hook = rotation_hook(secrets.clone(), me.into());
        secrets.set(me, &wrap_refresh_token("old", "ktu.lt")).unwrap();
        hook("old", "renewed");
        assert_eq!(unwrap_refresh_token(&secrets.get(me).unwrap().unwrap()).unwrap().0, "renewed");
        // A newer sign-in wins over an in-flight refresh of the old grant.
        let newer = wrap_refresh_token("signed-in-again", "ktu.lt");
        secrets.set(me, &newer).unwrap();
        hook("renewed", "renewed-again");
        assert_eq!(secrets.get(me).unwrap().unwrap(), newer);
        // The account was removed: nothing is written.
        secrets.delete(me).unwrap();
        hook("renewed-again", "x");
        assert_eq!(secrets.get(me).unwrap(), None);
    }
}
