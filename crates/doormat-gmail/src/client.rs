//! One account's connection to the Gmail API: requests with a bearer
//! token, the quota bucket, and the mapping of Gmail's errors onto
//! [`BackendError`] (<https://developers.google.com/workspace/gmail/api/guides/handle-errors>):
//!
//! | Answer | Becomes |
//! |---|---|
//! | 401 | the token is refreshed and the request sent once more; a second 401 is `Auth` |
//! | 429, or 403 `rateLimitExceeded` / `userRateLimitExceeded` / `dailyLimitExceeded` / `quotaExceeded` or status `RESOURCE_EXHAUSTED` (Gmail's "Quota exceeded for quota metric 'Total Query Cost'", seen live without `Retry-After`) | waited out and retried, up to [`RATE_RETRIES`] times while each wait (`Retry-After`, else 1, 2, 4 s) is at most [`MAX_INLINE_WAIT`]; then `RateLimited`, and the account is paused until `Retry-After` has passed ([`QUOTA_PAUSE`] when Google named no time): calls fail fast, and [`Api::paused_until`] tells the caller when to come back |
//! | 403 `domainPolicy` | `Config`: the Workspace admin blocks the app |
//! | other 403 | handed to the caller: on an account-wide call `Auth` (the grant lacks the scope), on one message's call a refusal of that action |
//! | 5xx, transport failures | retried twice (1 s, 2 s), then `Network` |
//! | 404, 400 | handed to the caller, who knows what they mean there |

use std::time::Duration;

use doormat_model::{BackendError, BackendResult};
use reqwest::{Method, StatusCode, Url};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::sync::Mutex;
use tokio::time::Instant;

use crate::auth::Tokens;
use crate::quota::Bucket;
use crate::wire::ErrorBody;

/// How many times a rate-limited request is retried before giving up.
pub(crate) const RATE_RETRIES: u32 = 3;
/// The longest wait taken inside a call; a longer `Retry-After` ends the
/// call with `RateLimited` and the sync tries again later.
pub(crate) const MAX_INLINE_WAIT: Duration = Duration::from_secs(30);
/// How many times a server error or broken connection is retried.
const SERVER_RETRIES: u32 = 2;
/// How long an account pauses after a quota refusal that named no time:
/// Gmail's quota is per minute, so a minute.
pub(crate) const QUOTA_PAUSE: Duration = Duration::from_secs(60);

/// A failure the caller interprets: a status it must decide about, or an
/// error already mapped.
#[derive(Debug)]
pub(crate) enum Failure {
    /// 404: the message, attachment, history id or page does not exist.
    NotFound(String),
    /// 400: the request was refused as given (an invalid page token, a
    /// change Gmail does not allow on this message).
    BadRequest(String),
    /// 403 for a reason other than the quota or a domain policy.
    Forbidden(String),
    /// Other client errors.
    Refused(String),
    Backend(BackendError),
}

impl From<BackendError> for Failure {
    fn from(e: BackendError) -> Self {
        Failure::Backend(e)
    }
}

impl Failure {
    /// The mapping for account-wide calls with nothing special to do: a
    /// missing object or a refused request is the server answering
    /// something unexpected, and a 403 means the grant does not cover it.
    pub(crate) fn backend(self) -> BackendError {
        match self {
            Failure::NotFound(m) => BackendError::Protocol(format!("not found: {m}")),
            Failure::BadRequest(m) | Failure::Refused(m) => BackendError::Protocol(m),
            Failure::Forbidden(m) => BackendError::Auth(format!("Gmail refused access: {m}")),
            Failure::Backend(e) => e,
        }
    }
}

/// The Gmail API for one account.
pub(crate) struct Api {
    http: reqwest::Client,
    /// `https://gmail.googleapis.com/` (a fake server's address in tests).
    base: Url,
    pub(crate) tokens: Tokens,
    bucket: Bucket,
    /// Set after Google asked for a long pause: calls before then fail at
    /// once instead of spending quota on certain refusals.
    blocked_until: Mutex<Option<Instant>>,
    /// The waits used when Google gives no `Retry-After` (1, 2, 4 s).
    backoff: Duration,
}

impl Api {
    pub(crate) fn new(http: reqwest::Client, base: Url, tokens: Tokens, per_minute: u32, backoff: Duration) -> Self {
        Api {
            http,
            base,
            tokens,
            bucket: Bucket::new(per_minute),
            blocked_until: Mutex::new(None),
            backoff,
        }
    }

    /// `GET` `path` (relative to `gmail/v1/users/me/`) with a query.
    pub(crate) async fn get<T: DeserializeOwned>(&self, path: &str, query: &[(&str, &str)], cost: u32) -> Result<T, Failure> {
        let bytes = self.send(Method::GET, path, query, None, cost).await?;
        parse(&bytes, path)
    }

    /// `POST` `path` with a JSON body (or none).
    pub(crate) async fn post<T: DeserializeOwned>(&self, path: &str, body: Option<Value>, cost: u32) -> Result<T, Failure> {
        let bytes = self.send(Method::POST, path, &[], body, cost).await?;
        parse(&bytes, path)
    }

    fn url(&self, path: &str, query: &[(&str, &str)]) -> BackendResult<Url> {
        let mut url = self
            .base
            .join(&format!("gmail/v1/users/me/{path}"))
            .map_err(|e| BackendError::Config(format!("bad Gmail API address: {e}")))?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        Ok(url)
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<Value>,
        cost: u32,
    ) -> Result<Vec<u8>, Failure> {
        let url = self.url(path, query)?;
        let mut refreshed = false;
        let mut rate_tries = 0;
        let mut server_tries = 0;
        loop {
            self.wait_out_block().await?;
            self.bucket.take(cost).await;
            let token = self.tokens.access().await?;
            let mut request = self.http.request(method.clone(), url.clone()).bearer_auth(&token);
            request = match &body {
                Some(b) => request.json(b),
                None if method == Method::POST => request.header(reqwest::header::CONTENT_LENGTH, "0"),
                None => request,
            };
            let response = match request.send().await {
                Ok(r) => r,
                Err(e) => {
                    let mapped = doormat_net::transport_error(e);
                    if matches!(mapped, BackendError::Network(_)) && server_tries < SERVER_RETRIES {
                        server_tries += 1;
                        tokio::time::sleep(self.backoff * server_tries).await;
                        continue;
                    }
                    return Err(mapped.into());
                }
            };
            let status = response.status();
            let retry_after = retry_after(response.headers());
            let bytes = response.bytes().await.map_err(doormat_net::transport_error)?;
            if status.is_success() {
                return Ok(Vec::from(bytes));
            }
            let detail: ErrorBody = serde_json::from_slice(&bytes).unwrap_or_default();
            let reason = detail.error.errors.first().map(|e| e.reason.clone()).unwrap_or_default();
            let message = if detail.error.message.is_empty() {
                status.to_string()
            } else {
                detail.error.message.clone()
            };
            match status {
                StatusCode::UNAUTHORIZED if !refreshed => {
                    refreshed = true;
                    self.tokens.invalidate(&token).await;
                }
                StatusCode::UNAUTHORIZED => {
                    return Err(BackendError::Auth(format!("Gmail refused the access token: {message}")).into());
                }
                s if s == StatusCode::TOO_MANY_REQUESTS
                    || (s == StatusCode::FORBIDDEN
                        && (rate_reason(&reason) || detail.error.status.as_deref() == Some("RESOURCE_EXHAUSTED"))) =>
                {
                    let wait = retry_after.unwrap_or(self.backoff * (1 << rate_tries.min(5)));
                    if rate_tries < RATE_RETRIES && wait <= MAX_INLINE_WAIT {
                        rate_tries += 1;
                        tokio::time::sleep(wait).await;
                        continue;
                    }
                    // Google's own time if it gave one, else a quota
                    // minute; never shortened by a later, shorter answer.
                    let until = Instant::now() + retry_after.unwrap_or(QUOTA_PAUSE);
                    let mut blocked = self.blocked_until.lock().unwrap_or_else(|e| e.into_inner());
                    *blocked = Some(blocked.map_or(until, |b| b.max(until)));
                    return Err(BackendError::RateLimited.into());
                }
                StatusCode::FORBIDDEN if reason == "domainPolicy" => {
                    return Err(BackendError::Config(format!("the Workspace admin blocks this app: {message}")).into());
                }
                StatusCode::FORBIDDEN => return Err(Failure::Forbidden(message)),
                StatusCode::NOT_FOUND => return Err(Failure::NotFound(message)),
                StatusCode::BAD_REQUEST => {
                    let status_name = detail.error.status.unwrap_or_default();
                    return Err(Failure::BadRequest(format!("Gmail: 400 {status_name} {reason}: {message}")));
                }
                s if s.is_server_error() => {
                    if server_tries < SERVER_RETRIES {
                        server_tries += 1;
                        tokio::time::sleep(self.backoff * server_tries).await;
                        continue;
                    }
                    return Err(BackendError::Network(format!("Gmail: {s}: {message}")).into());
                }
                s => {
                    let status_name = detail.error.status.unwrap_or_default();
                    return Err(Failure::Refused(format!("Gmail: {s} {status_name} {reason}: {message}")));
                }
            }
        }
    }

    /// When the pause Google asked for ends, if one is still running. The
    /// caller (the core's syncer) keeps it beyond this backend's life, so
    /// no path starts a pass for the account before then.
    pub(crate) fn paused_until(&self) -> Option<std::time::Instant> {
        let until = (*self.blocked_until.lock().unwrap_or_else(|e| e.into_inner()))?;
        (until > Instant::now()).then(|| until.into_std())
    }

    /// Waits out a short block, or fails at once during a long one.
    async fn wait_out_block(&self) -> BackendResult<()> {
        let until = *self.blocked_until.lock().unwrap_or_else(|e| e.into_inner());
        let Some(until) = until else { return Ok(()) };
        let now = Instant::now();
        if until <= now {
            *self.blocked_until.lock().unwrap_or_else(|e| e.into_inner()) = None;
            return Ok(());
        }
        if until - now > MAX_INLINE_WAIT {
            return Err(BackendError::RateLimited);
        }
        tokio::time::sleep_until(until).await;
        Ok(())
    }
}

fn rate_reason(reason: &str) -> bool {
    matches!(
        reason,
        "rateLimitExceeded" | "userRateLimitExceeded" | "dailyLimitExceeded" | "quotaExceeded"
    )
}

/// `Retry-After` in seconds. The HTTP-date form is not used by Google's
/// APIs; it reads as absent, and the backoff applies.
fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    let v = headers.get(reqwest::header::RETRY_AFTER)?.to_str().ok()?;
    v.trim().parse::<u64>().ok().map(Duration::from_secs)
}

fn parse<T: DeserializeOwned>(bytes: &[u8], path: &str) -> Result<T, Failure> {
    serde_json::from_slice(bytes).map_err(|e| {
        let what = path.split('/').next().unwrap_or(path);
        Failure::Backend(BackendError::Protocol(format!("malformed {what} response: {e}")))
    })
}
