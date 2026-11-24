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
//! | 5xx, timeout, connection lost, for `messages.send` ([`Repeat::Once`]) | `Network` at once, never repeated: Google may have sent the message, so the outcome is unknown and the caller asks `find_sent` before trying again; only a connection never made is retried |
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

/// The largest answer read by default: far above any JSON Gmail sends
/// for the calls that use it, and only a guard against an endless body.
pub(crate) const DEFAULT_LIMIT: usize = 256 << 20;

/// Which tree of the API a call goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Root {
    /// `gmail/v1/users/me/`: every method.
    Api,
    /// `upload/gmail/v1/users/me/`: the media upload of `messages.send`.
    Upload,
}

impl Root {
    pub(crate) fn prefix(self) -> &'static str {
        match self {
            Root::Api => "gmail/v1/users/me/",
            Root::Upload => "upload/gmail/v1/users/me/",
        }
    }
}

/// What a failed call may do again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Repeat {
    /// Reads and idempotent changes: a server error or a broken
    /// connection is retried, as Google's error guide advises.
    Safe,
    /// A request that must never reach Google twice (`messages.send`):
    /// repeated only after an answer that says it was not carried out (a
    /// 401 before the refresh, a rate refusal) or when no connection was
    /// made. A server error, a timeout or a connection lost after the
    /// request went out is [`BackendError::Network`] at once: the outcome
    /// is unknown.
    Once,
}

/// A request body.
#[derive(Debug, Clone)]
pub(crate) enum Payload {
    None,
    Json(Value),
    /// Bytes sent as they are, with their content type.
    Raw { content_type: String, bytes: Vec<u8> },
}

/// One call's settings.
#[derive(Debug, Clone)]
pub(crate) struct Call<'a> {
    pub method: Method,
    pub root: Root,
    /// Relative to the root's prefix.
    pub path: &'a str,
    pub query: &'a [(&'a str, &'a str)],
    pub payload: Payload,
    /// Quota units, taken from the bucket before each attempt.
    pub cost: u32,
    pub repeat: Repeat,
    /// The most bytes of answer read.
    pub limit: usize,
    /// Replaces the client's timeout for this call (a large transfer).
    pub timeout: Option<Duration>,
}

impl<'a> Call<'a> {
    pub(crate) fn new(method: Method, root: Root, path: &'a str, cost: u32) -> Self {
        Call {
            method,
            root,
            path,
            query: &[],
            payload: Payload::None,
            cost,
            repeat: Repeat::Safe,
            limit: DEFAULT_LIMIT,
            timeout: None,
        }
    }

    pub(crate) fn query(mut self, query: &'a [(&'a str, &'a str)]) -> Self {
        self.query = query;
        self
    }

    pub(crate) fn payload(mut self, payload: Payload) -> Self {
        self.payload = payload;
        self
    }

    pub(crate) fn once(mut self) -> Self {
        self.repeat = Repeat::Once;
        self
    }

    pub(crate) fn limit(mut self, limit: usize) -> Self {
        self.limit = limit;
        self
    }

    pub(crate) fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }
}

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
    /// The answer was larger than the call allows; it was not read.
    TooLarge(String),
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
            Failure::TooLarge(m) => BackendError::Protocol(m),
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
        let bytes = self.call(Call::new(Method::GET, Root::Api, path, cost).query(query)).await?;
        parse(&bytes, path)
    }

    /// `POST` `path` with a JSON body (or none).
    pub(crate) async fn post<T: DeserializeOwned>(&self, path: &str, body: Option<Value>, cost: u32) -> Result<T, Failure> {
        let payload = body.map_or(Payload::None, Payload::Json);
        let bytes = self.call(Call::new(Method::POST, Root::Api, path, cost).payload(payload)).await?;
        parse(&bytes, path)
    }

    /// The address of `path` under `root`, with a query. Every address
    /// the backend builds stays under the API's own base, in one of the two
    /// trees [`crate::endpoints::within_api`] allows.
    fn url(&self, root: Root, path: &str, query: &[(&str, &str)]) -> BackendResult<Url> {
        let mut url = self
            .base
            .join(&format!("{}{path}", root.prefix()))
            .map_err(|e| BackendError::Config(format!("bad Gmail API address: {e}")))?;
        if !crate::endpoints::within_api(&self.base, &url) {
            return Err(BackendError::Config(format!("{path:?} is not a Gmail API path")));
        }
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        Ok(url)
    }

    /// Makes one call, retrying what [`Call::repeat`] allows, and returns
    /// the answer's body (at most [`Call::limit`] bytes).
    pub(crate) async fn call(&self, call: Call<'_>) -> Result<Vec<u8>, Failure> {
        let url = self.url(call.root, call.path, call.query)?;
        let once = call.repeat == Repeat::Once;
        let mut refreshed = false;
        let mut rate_tries = 0;
        let mut server_tries = 0;
        // For a call that must not reach Google twice, a failure before its
        // request was written says so: nothing went.
        let unwritten = |e: BackendError| -> Failure { if once { not_written(e) } else { e }.into() };
        loop {
            self.wait_out_block().await.map_err(unwritten)?;
            self.bucket.take(call.cost).await;
            let token = self.tokens.access().await.map_err(unwritten)?;
            let mut request = self.http.request(call.method.clone(), url.clone()).bearer_auth(&token);
            if let Some(t) = call.timeout {
                request = request.timeout(t);
            }
            request = match &call.payload {
                Payload::Json(b) => request.json(b),
                Payload::Raw { content_type, bytes } => request
                    .header(reqwest::header::CONTENT_TYPE, content_type.as_str())
                    .body(bytes.clone()),
                Payload::None if call.method == Method::POST => request.header(reqwest::header::CONTENT_LENGTH, "0"),
                Payload::None => request,
            };
            let mut response = match request.send().await {
                Ok(r) => r,
                Err(e) => {
                    // A request that must not reach Google twice is sent
                    // again only when no connection was ever made: any
                    // later failure may come after Google acted on it.
                    let unsent = e.is_connect() || e.is_builder();
                    let retry = if once { unsent } else { true };
                    let mapped = doormat_net::transport_error(e);
                    if retry && matches!(mapped, BackendError::Network(_)) && server_tries < SERVER_RETRIES {
                        server_tries += 1;
                        tokio::time::sleep(self.backoff * server_tries).await;
                        continue;
                    }
                    return Err(if unsent { unwritten(mapped) } else { mapped.into() });
                }
            };
            let status = response.status();
            let retry_after = retry_after(response.headers());
            let bytes = read_limited(&mut response, call.limit).await?;
            if status.is_success() {
                return Ok(bytes);
            }
            let detail: ErrorBody = serde_json::from_slice(&bytes).unwrap_or_default();
            let reason = detail.error.errors.first().map(|e| e.reason.clone()).unwrap_or_default();
            let message = if detail.error.message.is_empty() {
                status.to_string()
            } else {
                detail.error.message.clone()
            };
            match status {
                // Refused before anything was done: safe to repeat even
                // for a request that must not reach Google twice.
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
                // A server error says nothing about whether the request
                // was carried out: one that must not reach Google twice
                // is never repeated, and its outcome is unknown.
                s if s.is_server_error() => {
                    if !once && server_tries < SERVER_RETRIES {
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

/// A failure before the request of a [`Repeat::Once`] call was written (the
/// access token could not be had, the name did not resolve, no connection
/// was made): [`BackendError::NotSent`]. Kinds that already say nothing
/// went (a refused sign-in, the account's set-up, a rate limit) stay.
fn not_written(e: BackendError) -> BackendError {
    match e {
        BackendError::Auth(_) | BackendError::Config(_) | BackendError::RateLimited | BackendError::NotSent(_) => e,
        other => BackendError::NotSent(other.to_string()),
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

/// The answer's body, refused unread past `limit` bytes. A body cut off
/// is a transport failure.
async fn read_limited(response: &mut reqwest::Response, limit: usize) -> Result<Vec<u8>, Failure> {
    let too_large = || Failure::TooLarge(format!("Gmail's answer is larger than {limit} bytes"));
    if response.content_length().is_some_and(|n| n > limit as u64) {
        return Err(too_large());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(doormat_net::transport_error)? {
        if body.len() + chunk.len() > limit {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

pub(crate) fn parse<T: DeserializeOwned>(bytes: &[u8], path: &str) -> Result<T, Failure> {
    serde_json::from_slice(bytes).map_err(|e| {
        let what = path.split('/').next().unwrap_or(path);
        Failure::Backend(BackendError::Protocol(format!("malformed {what} response: {e}")))
    })
}
