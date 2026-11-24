//! Google OAuth tokens for an installed app: the client, the token
//! endpoint, and the access-token cache every API call goes through.
//!
//! The refresh token is long-lived and stored by the caller (the Keychain);
//! access tokens live about an hour and are kept only in memory here,
//! refreshed a minute before they expire and once more when the API
//! answers 401. A refresh Google refuses with `invalid_grant` (revoked,
//! expired, or the password changed) is [`BackendError::Auth`]: only a new
//! sign-in helps.

use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use doormat_model::{BackendError, BackendResult};
use serde::Deserialize;

/// The OAuth client Doormat signs in with: a "Desktop app" client of the
/// owner's own Google Cloud project.
#[derive(Clone, PartialEq, Eq)]
pub struct GoogleClient {
    pub client_id: String,
    /// The Cloud project the client belongs to, as Google's file names it.
    pub project_id: Option<String>,
    /// Google issues a secret to desktop clients too, though it cannot be
    /// kept secret in an installed app; PKCE is what protects the flow. Sent
    /// when present.
    pub client_secret: Option<String>,
    /// The authorization endpoint (`https://accounts.google.com/o/oauth2/auth`).
    pub auth_uri: String,
    /// The token endpoint (`https://oauth2.googleapis.com/token`).
    pub token_uri: String,
}

impl fmt::Debug for GoogleClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GoogleClient")
            .field("client_id", &self.client_id)
            .field("project_id", &self.project_id)
            .field("client_secret", &self.client_secret.as_ref().map(|_| "<redacted>"))
            .field("auth_uri", &self.auth_uri)
            .field("token_uri", &self.token_uri)
            .finish()
    }
}

/// Google's default endpoints, used when a client file leaves them out.
pub const AUTH_URI: &str = "https://accounts.google.com/o/oauth2/v2/auth";
pub const TOKEN_URI: &str = "https://oauth2.googleapis.com/token";

#[derive(Deserialize)]
struct ClientFile {
    installed: Option<ClientEntry>,
    web: Option<ClientEntry>,
}

#[derive(Deserialize)]
struct ClientEntry {
    client_id: String,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    client_secret: Option<String>,
    #[serde(default)]
    auth_uri: Option<String>,
    #[serde(default)]
    token_uri: Option<String>,
}

impl GoogleClient {
    /// Reads the JSON file the Cloud console downloads for an OAuth client
    /// (`{"installed": {"client_id", "client_secret", "auth_uri",
    /// "token_uri", ...}}`). A "Web application" file (`"web"`) is read the
    /// same way. Errors never quote the file, which holds the secret.
    ///
    /// A file whose authorization or token endpoint is not an `https`
    /// Google address is refused (see [`crate::endpoints`]): the code and
    /// the refresh token are only ever sent to Google.
    pub fn from_google_json(json: &str) -> Result<Self, String> {
        let file: ClientFile =
            serde_json::from_str(json).map_err(|e| format!("not a Google OAuth client file: {}", e.classify_name()))?;
        let entry = file
            .installed
            .or(file.web)
            .ok_or("the file has no \"installed\" client (create a Desktop app client)")?;
        if entry.client_id.trim().is_empty() {
            return Err("the client file has an empty client_id".into());
        }
        let auth_uri = entry.auth_uri.unwrap_or_else(|| AUTH_URI.to_owned());
        let token_uri = entry.token_uri.unwrap_or_else(|| TOKEN_URI.to_owned());
        crate::endpoints::check(&auth_uri, crate::endpoints::Endpoint::Authorization, "the client file's authorization endpoint")?;
        crate::endpoints::check(&token_uri, crate::endpoints::Endpoint::Token, "the client file's token endpoint")?;
        Ok(GoogleClient {
            client_id: entry.client_id.trim().to_owned(),
            project_id: entry.project_id.map(|p| p.trim().to_owned()).filter(|p| !p.is_empty()),
            client_secret: entry.client_secret.filter(|s| !s.is_empty()),
            auth_uri,
            token_uri,
        })
    }

    /// The client as Doormat stores it (one Keychain item), the same shape
    /// as Google's file so [`from_google_json`](Self::from_google_json)
    /// reads both.
    pub fn to_json(&self) -> String {
        serde_json::json!({
            "installed": {
                "client_id": self.client_id,
                "project_id": self.project_id,
                "client_secret": self.client_secret,
                "auth_uri": self.auth_uri,
                "token_uri": self.token_uri,
            }
        })
        .to_string()
    }
}

trait ClassifyName {
    fn classify_name(&self) -> &'static str;
}

impl ClassifyName for serde_json::Error {
    fn classify_name(&self) -> &'static str {
        match self.classify() {
            serde_json::error::Category::Io => "unreadable",
            serde_json::error::Category::Syntax => "invalid JSON",
            serde_json::error::Category::Data => "unexpected fields",
            serde_json::error::Category::Eof => "truncated JSON",
        }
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

/// Posts a form to the token endpoint and maps its answer.
pub(crate) async fn token_request(
    http: &reqwest::Client,
    client: &GoogleClient,
    form: &[(&str, &str)],
) -> BackendResult<TokenResponse> {
    // Built in a block: the serializer is not `Send` and must not live
    // across the await below.
    let body = {
        let mut body = url::form_urlencoded::Serializer::new(String::new());
        body.append_pair("client_id", &client.client_id);
        if let Some(secret) = &client.client_secret {
            body.append_pair("client_secret", secret);
        }
        for (k, v) in form {
            body.append_pair(k, v);
        }
        body.finish()
    };
    let response = http
        .post(&client.token_uri)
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
    let detail = match &err.error_description {
        Some(d) => format!("{}: {d}", err.error),
        None => err.error.clone(),
    };
    Err(match (status.as_u16(), err.error.as_str()) {
        // Revoked, expired (an app in Testing loses it after 7 days), or the
        // account's password changed: only signing in again helps.
        (_, "invalid_grant") => BackendError::Auth(format!("Google refused the sign-in ({detail}); sign in again")),
        // A client deleted or reset in the Cloud console, or a secret that
        // no longer matches: a sign-in with a working client fixes it.
        (_, "invalid_client" | "unauthorized_client") => {
            BackendError::Auth(format!("Google refused the OAuth client ({detail}); sign in again"))
        }
        (_, e) if owner_only(e) => BackendError::Auth(format!("{CLIENT_OWNER_ONLY} ({detail})")),
        (429, _) => BackendError::RateLimited,
        (s, _) if s >= 500 => BackendError::Network(format!("token endpoint: HTTP {s}")),
        (s, _) => BackendError::Protocol(format!("token endpoint: HTTP {s} {detail}")),
    })
}

/// What a refusal by a client of Google's "Personal" (or "Internal") user
/// type means for the owner.
pub const CLIENT_OWNER_ONLY: &str = "this Google client only works for the account that created it; \
     sign in with that account, or import and choose that account's own client";

/// Google's error names for a client that refuses this account: a
/// Personal-type client used by another account, an Internal one by an
/// account outside its organisation, a Workspace that blocks the app.
pub(crate) fn owner_only(error: &str) -> bool {
    matches!(error, "client_user_mismatch" | "org_internal" | "admin_policy_enforced")
}

/// Called when Google issues a new refresh token on a refresh, with the
/// token the refresh was made with and the new one, so the caller can
/// store the new one in place of the old: only if what it stores still is
/// the old one (a sign-in made meanwhile, elsewhere, must not be
/// overwritten by a refresh of the grant it replaced).
pub type RotationHook = Arc<dyn Fn(&str, &str) + Send + Sync>;

struct Access {
    token: String,
    expires: Instant,
}

/// Refresh a token this long before Google says it expires, so a request
/// never starts with a token about to lapse.
const EARLY: Duration = Duration::from_secs(60);

/// What every user of one account's sign-in shares: the API calls on the
/// sync thread and the IMAP push connection on the push thread. Plain and
/// `tokio::sync` locks only, which belong to no runtime, so both threads
/// may use them; a refresh made by one serves the other, and a refresh
/// token Google renews reaches both at once.
struct Cell {
    refresh: Mutex<String>,
    access: tokio::sync::Mutex<Option<Access>>,
    /// The scopes the grant covers, space-separated as Google writes them:
    /// as recorded with the stored token, then as each token response
    /// reports them.
    scope: Mutex<Option<String>>,
}

/// The access-token cache of one account, with the HTTP client of the
/// runtime it is used on (a reqwest connection belongs to the runtime that
/// made it, so each thread brings its own; see [`with_http`](Self::with_http)).
pub(crate) struct Tokens {
    http: reqwest::Client,
    client: GoogleClient,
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
    pub(crate) fn new(
        http: reqwest::Client,
        client: GoogleClient,
        refresh: String,
        scope: Option<String>,
        on_rotate: Option<RotationHook>,
    ) -> Self {
        Tokens {
            http,
            client,
            cell: Arc::new(Cell {
                refresh: Mutex::new(refresh),
                access: tokio::sync::Mutex::new(None),
                scope: Mutex::new(scope.filter(|s| !s.trim().is_empty())),
            }),
            on_rotate,
        }
    }

    /// The same sign-in, its tokens shared, refreshed through `http`: for
    /// a user on another runtime (the push thread).
    pub(crate) fn with_http(&self, http: reqwest::Client) -> Tokens {
        Tokens {
            http,
            client: self.client.clone(),
            cell: self.cell.clone(),
            on_rotate: self.on_rotate.clone(),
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

    /// The current refresh token (Google may have issued a new one).
    pub(crate) fn refresh_token(&self) -> String {
        locked(&self.cell.refresh).clone()
    }

    /// The scopes the grant covers, as last known (`None`: not known, as
    /// for a token stored before scopes were recorded, until its first
    /// refresh).
    pub(crate) fn scope(&self) -> Option<String> {
        locked(&self.cell.scope).clone()
    }

    /// True when the grant is known to cover `scope`.
    pub(crate) fn grants(&self, scope: &str) -> bool {
        self.scope().is_some_and(|s| s.split_whitespace().any(|g| g == scope))
    }

    /// A valid access token, refreshing it first if it is missing or about
    /// to expire. One refresh at a time: concurrent callers wait for it.
    pub(crate) async fn access(&self) -> BackendResult<String> {
        Ok(self.access_lasting(EARLY).await?.0)
    }

    /// An access token valid for at least `life` more, refreshing it first
    /// if the one held lapses sooner, and when it lapses. For a connection
    /// whose session ends with its token (Gmail's IMAP).
    pub(crate) async fn access_lasting(&self, life: Duration) -> BackendResult<(String, Instant)> {
        let mut slot = self.cell.access.lock().await;
        if let Some(a) = slot.as_ref().filter(|a| a.expires > Instant::now() + life.max(EARLY)) {
            return Ok((a.token.clone(), a.expires));
        }
        let refresh = self.refresh_token();
        let r = token_request(&self.http, &self.client, &[("grant_type", "refresh_token"), ("refresh_token", &refresh)])
            .await?;
        if let Some(new) = r.refresh_token.filter(|t| !t.is_empty() && *t != refresh) {
            *locked(&self.cell.refresh) = new.clone();
            if let Some(hook) = &self.on_rotate {
                hook(&refresh, &new);
            }
        }
        if let Some(scope) = r.scope.filter(|s| !s.trim().is_empty()) {
            *locked(&self.cell.scope) = Some(scope);
        }
        let token = r.access_token.clone();
        let expires = Instant::now() + Duration::from_secs(r.expires_in.unwrap_or(3600));
        *slot = Some(Access {
            token: r.access_token,
            expires,
        });
        Ok((token, expires))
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
    fn reads_googles_client_file_without_quoting_it() {
        let json = r#"{"installed":{"client_id":"123.apps.googleusercontent.com","project_id":"p",
            "auth_uri":"https://accounts.google.com/o/oauth2/auth","token_uri":"https://oauth2.googleapis.com/token",
            "auth_provider_x509_cert_url":"https://www.googleapis.com/oauth2/v1/certs",
            "client_secret":"GOCSPX-shh","redirect_uris":["http://localhost"]}}"#;
        let c = GoogleClient::from_google_json(json).unwrap();
        assert_eq!(c.client_id, "123.apps.googleusercontent.com");
        assert_eq!(c.client_secret.as_deref(), Some("GOCSPX-shh"));
        assert_eq!(c.token_uri, "https://oauth2.googleapis.com/token");
        assert!(!format!("{c:?}").contains("GOCSPX"));
        assert_eq!(GoogleClient::from_google_json(&c.to_json()).unwrap(), c);
        let e = GoogleClient::from_google_json(r#"{"installed":{"client_secret":"GOCSPX-shh"}}"#).unwrap_err();
        assert!(!e.contains("GOCSPX"), "{e}");
        assert!(GoogleClient::from_google_json(r#"{"other":{}}"#).is_err());
        assert_eq!(c.project_id.as_deref(), Some("p"));
        let minimal = GoogleClient::from_google_json(r#"{"installed":{"client_id":"x"}}"#).unwrap();
        assert_eq!(minimal.project_id, None);
        assert_eq!((minimal.auth_uri.as_str(), minimal.token_uri.as_str()), (AUTH_URI, TOKEN_URI));
    }

    #[test]
    fn a_client_file_with_endpoints_elsewhere_than_google_is_refused() {
        for (auth, token) in [
            ("https://accounts.google.com/o/oauth2/auth", "https://tokens.evil.example/token"),
            ("https://accounts.google.com/o/oauth2/auth", "http://oauth2.googleapis.com/token"),
            ("https://login.evil.example/auth", "https://oauth2.googleapis.com/token"),
        ] {
            let json = format!(
                r#"{{"installed":{{"client_id":"x","client_secret":"GOCSPX-shh","auth_uri":"{auth}","token_uri":"{token}"}}}}"#
            );
            let e = GoogleClient::from_google_json(&json).unwrap_err();
            assert!(e.contains("not Google's") && !e.contains("GOCSPX"), "{e}");
        }
    }
}
