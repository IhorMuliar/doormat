//! Microsoft OAuth tokens: the client Doormat signs in with, the token
//! endpoint, and the short-lived access-token cache every API call goes
//! through.
//!
//! Doormat has no registration of its own on this provider, so the client is
//! a Microsoft one that the identity platform has already pre-authorised
//! against Graph (`preAuthorizedApplications`): signing in with it shows no
//! consent screen and leaves no consent record, which is what gets past a
//! tenant whose users may not consent to mail scopes. The cost is that the
//! tenant sees the borrowed app in its sign-in log and the owner cannot
//! revoke the grant from My Apps.
//!
//! The refresh token is long-lived and stored by the caller (the Keychain);
//! access tokens live about an hour and stay in memory here, refreshed a
//! minute before they expire and once more when the API answers 401. A
//! refresh Microsoft refuses because the grant is gone (revoked, expired,
//! the password changed, a Conditional Access sign-in interval) is
//! [`BackendError::Auth`]: only a new sign-in helps.

use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use doormat_model::{BackendError, BackendResult};
use serde::Deserialize;

use crate::endpoints::{self, Endpoint};

/// The client id Doormat signs in with: Microsoft Teams', pre-authorised for
/// `Mail.ReadWrite` and `Mail.Send`. It is not ours, so it may change
/// without notice; [`MsClient::client_id`] is where to put another.
pub const CLIENT_ID: &str = "1fec8e78-bce4-4aaf-ab1b-5451cc387264";

/// Where Microsoft sends the browser after the sign-in. The Teams client has
/// no loopback redirect, only this page (and its app scheme), so the page's
/// address, which carries the code, is read back instead.
pub const REDIRECT_URI: &str = "https://login.microsoftonline.com/common/oauth2/nativeclient";

/// Graph read, change and send, with a refresh token.
///
/// The mail scopes are named one by one on purpose: `https://graph.microsoft.com/.default`
/// would be answered from the pre-authorised set but hands back no refresh
/// token, so the account would die within the hour.
pub const SCOPE: &str = "openid profile offline_access https://graph.microsoft.com/Mail.ReadWrite https://graph.microsoft.com/Mail.Send";

/// What a sign-in asks for on the account chooser.
#[derive(Clone, PartialEq, Eq)]
pub struct MsClient {
    /// The directory to sign in to, as a GUID or a domain. A borrowed
    /// client is multitenant, so the tenant has to be named or the account
    /// picker offers every organisation in the world.
    pub tenant: String,
    pub client_id: String,
    pub redirect_uri: String,
    pub scope: String,
    auth_uri: String,
    token_uri: String,
}

impl fmt::Debug for MsClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MsClient")
            .field("tenant", &self.tenant)
            .field("client_id", &self.client_id)
            .field("redirect_uri", &self.redirect_uri)
            .finish()
    }
}

impl MsClient {
    /// A client for `tenant` (a GUID, or a verified domain), the endpoints
    /// derived from it. An empty tenant is [`BackendError::Config`]: without
    /// one, a borrowed multitenant client makes the owner pick their
    /// organisation by hand on every sign-in.
    pub fn new(tenant: impl Into<String>) -> Result<Self, BackendError> {
        Self::with_client_id(tenant, CLIENT_ID)
    }

    /// The same with another client id, for when Microsoft's changes or the
    /// owner finally has a registration of their own.
    pub fn with_client_id(tenant: impl Into<String>, client_id: impl Into<String>) -> Result<Self, BackendError> {
        let tenant = tenant.into();
        let tenant = tenant.trim();
        if tenant.is_empty() {
            return Err(BackendError::Config("the microsoft client needs a tenant".into()));
        }
        let client_id = client_id.into();
        let client_id = client_id.trim();
        if client_id.is_empty() {
            return Err(BackendError::Config("the microsoft client needs a client id".into()));
        }
        let base = format!("{}{tenant}/oauth2/v2.0/", endpoints::AUTHORITY);
        let client = MsClient {
            tenant: tenant.to_owned(),
            client_id: client_id.to_owned(),
            redirect_uri: REDIRECT_URI.to_owned(),
            scope: SCOPE.to_owned(),
            auth_uri: format!("{base}authorize"),
            token_uri: format!("{base}token"),
        };
        client.check()?;
        Ok(client)
    }

    /// The URLs this client will send the code and the refresh token to.
    pub fn auth_uri(&self) -> &str {
        &self.auth_uri
    }

    pub fn token_uri(&self) -> &str {
        &self.token_uri
    }

    fn check(&self) -> BackendResult<()> {
        endpoints::checked(&self.auth_uri, Endpoint::SignIn, "the Microsoft authorization endpoint")?;
        endpoints::checked(&self.token_uri, Endpoint::SignIn, "the Microsoft token endpoint")?;
        Ok(())
    }
}

/// What the token endpoint returned.
#[derive(Deserialize)]
pub(crate) struct TokenResponse {
    pub access_token: String,
    #[serde(default)]
    pub expires_in: Option<u64>,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
}

#[derive(Deserialize, Default)]
struct TokenError {
    #[serde(default)]
    error: String,
    #[serde(default)]
    error_description: Option<String>,
}

/// Error names that mean the grant itself is gone: a refreshed token that
/// lapsed unused, a revoked or password-reset grant, a Conditional Access
/// sign-in interval, MFA now demanded. Signing in again is the only fix.
fn grant_gone(description: &str) -> bool {
    ["AADSTS700082", "AADSTS50173", "AADSTS50076", "AADSTS50079", "AADSTS70043", "AADSTS70008", "AADSTS65001"]
        .iter()
        .any(|c| description.contains(c))
}

/// Posts a form to the token endpoint and maps its answer.
pub(crate) async fn token_request(
    http: &reqwest::Client,
    client: &MsClient,
    form: &[(&str, &str)],
) -> BackendResult<TokenResponse> {
    // Built in a block: the serializer is not `Send` and must not live
    // across the await below.
    let body = {
        let mut body = url::form_urlencoded::Serializer::new(String::new());
        body.append_pair("client_id", &client.client_id);
        for (k, v) in form {
            body.append_pair(k, v);
        }
        body.finish()
    };
    let response = http
        .post(client.token_uri())
        .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .map_err(doormat_net::transport_error)?;
    let status = response.status();
    let bytes = response.bytes().await.map_err(doormat_net::transport_error)?;
    if status.is_success() {
        return serde_json::from_slice(&bytes)
            .map_err(|_| BackendError::Protocol("the token endpoint answered with something unreadable".into()));
    }
    let err: TokenError = serde_json::from_slice(&bytes).unwrap_or_default();
    let detail = format!(
        "{}: {}",
        err.error,
        err.error_description.clone().unwrap_or_default()
    );
    if grant_gone(&detail) {
        return Err(BackendError::Auth(format!("Microsoft no longer accepts the sign-in ({detail}); sign in again")));
    }
    Err(match (status.as_u16(), err.error.as_str()) {
        (_, "invalid_grant") => BackendError::Auth(format!("Microsoft refused the sign-in ({detail}); sign in again")),
        (_, "invalid_client" | "unauthorized_client") => {
            BackendError::Auth(format!("Microsoft refused the client ({detail}); sign in again"))
        }
        (429, _) => BackendError::RateLimited,
        (s, _) if s >= 500 => BackendError::Network(format!("token endpoint: HTTP {s}")),
        (s, _) => BackendError::Protocol(format!("token endpoint: HTTP {s} {detail}")),
    })
}

/// Called when Microsoft issues a new refresh token on a refresh, with the
/// token the refresh was made with and the new one, so the caller can store
/// the new one in place of the old: only if what it stores still is the old
/// one (a sign-in made meanwhile must not be overwritten by a refresh of the
/// grant it replaced).
pub type RotationHook = Arc<dyn Fn(&str, &str) + Send + Sync>;

struct Access {
    token: String,
    expires: Instant,
}

/// Refresh a token this long before Microsoft says it expires, so a request
/// never starts with a token about to lapse.
const EARLY: Duration = Duration::from_secs(60);

/// One account's token state: the refresh token and the access token
/// cached for it. Plain and `tokio::sync` locks only, which belong to no
/// runtime, so the sync thread and anything else may share it.
struct Cell {
    refresh: Mutex<String>,
    access: tokio::sync::Mutex<Option<Access>>,
}

pub(crate) struct Tokens {
    http: reqwest::Client,
    client: MsClient,
    cell: Arc<Cell>,
    on_rotate: Option<RotationHook>,
}

impl fmt::Debug for Tokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Tokens(redacted)")
    }
}

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Tokens {
    pub(crate) fn new(http: reqwest::Client, client: MsClient, refresh: String, on_rotate: Option<RotationHook>) -> Self {
        Tokens {
            http,
            client,
            cell: Arc::new(Cell {
                refresh: Mutex::new(refresh),
                access: tokio::sync::Mutex::new(None),
            }),
            on_rotate,
        }
    }

    /// Starts with a known access token (the one a sign-in just returned).
    pub(crate) fn seed(&self, token: String, expires_in: u64) {
        if let Ok(mut slot) = self.cell.access.try_lock() {
            *slot = Some(Access {
                token,
                expires: Instant::now() + Duration::from_secs(expires_in),
            });
        }
    }

    /// The tenant this sign-in belongs to.
    pub(crate) fn tenant(&self) -> &str {
        &self.client.tenant
    }

    /// The current refresh token (Microsoft may have issued a new one).
    pub(crate) fn refresh_token(&self) -> String {
        locked(&self.cell.refresh).clone()
    }

    /// A valid access token, refreshing it first if it is missing or about
    /// to expire. One refresh at a time: concurrent callers wait for it.
    pub(crate) async fn access(&self) -> BackendResult<String> {
        let mut slot = self.cell.access.lock().await;
        if let Some(a) = slot.as_ref().filter(|a| a.expires > Instant::now() + EARLY) {
            return Ok(a.token.clone());
        }
        let refresh = self.refresh_token();
        let r = token_request(
            &self.http,
            &self.client,
            &[("grant_type", "refresh_token"), ("refresh_token", &refresh), ("scope", &self.client.scope)],
        )
        .await?;
        if let Some(new) = r.refresh_token.filter(|t| !t.is_empty() && *t != refresh) {
            *locked(&self.cell.refresh) = new.clone();
            if let Some(hook) = &self.on_rotate {
                hook(&refresh, &new);
            }
        }
        let token = r.access_token.clone();
        let expires = Instant::now() + Duration::from_secs(r.expires_in.unwrap_or(3600));
        *slot = Some(Access {
            token: r.access_token,
            expires,
        });
        Ok(token)
    }

    /// Forgets `stale` (the server refused it), unless another call already
    /// replaced it, so the next [`access`](Self::access) refreshes.
    pub(crate) async fn invalidate(&self, stale: &str) {
        let mut slot = self.cell.access.lock().await;
        if slot.as_ref().is_some_and(|a| a.token == stale) {
            *slot = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_endpoints_carry_the_tenant_and_are_microsofts() {
        let c = MsClient::new("3415f2f7-f5a8-4092-b52a-003aaf844853").unwrap();
        assert_eq!(
            c.auth_uri(),
            "https://login.microsoftonline.com/3415f2f7-f5a8-4092-b52a-003aaf844853/oauth2/v2.0/authorize"
        );
        assert_eq!(c.token_uri(), c.token_uri());
        assert!(c.auth_uri().ends_with("/oauth2/v2.0/authorize"));
        assert_eq!(c.client_id, CLIENT_ID);
        assert_eq!(c.redirect_uri, REDIRECT_URI);
        assert!(c.scope.contains("Mail.ReadWrite") && c.scope.contains("offline_access"));
        assert!(!c.scope.contains(".default"), "a .default request carries no refresh token");
    }

    #[test]
    fn a_tenant_is_needed() {
        assert!(matches!(MsClient::new("  "), Err(BackendError::Config(_))));
        assert!(matches!(MsClient::with_client_id("t", " "), Err(BackendError::Config(_))));
        assert!(MsClient::new("ktu.lt").is_ok());
    }

    #[test]
    fn grant_gone_names_the_codes_that_need_a_new_sign_in() {
        assert!(grant_gone("AADSTS700082: the refresh token has expired"));
        assert!(grant_gone("AADSTS50173: the grant has been revoked"));
        assert!(!grant_gone("AADSTS90033: a transient error"));
    }
}
