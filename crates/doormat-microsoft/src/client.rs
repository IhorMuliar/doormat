//! The Graph client: one request at a time, with the token, the immutable-id
//! preference, the retry Graph asks for, and the one retry after a 401.
//!
//! Graph throttles per mailbox (10 000 requests in 10 minutes, 4 at once)
//! and answers 429 with `Retry-After`. Only a handful of failures are worth
//! retrying here: a 429, and a 5xx before a body came back. Everything else
//! is handed to the caller as a [`Failure`], which knows how to become a
//! [`BackendError`].

use std::time::Duration;

use doormat_model::{BackendError, BackendResult};
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderValue, RETRY_AFTER};
use reqwest::{Method, StatusCode};
use serde_json::Value;

use crate::auth::Tokens;

/// How many times one request is tried for a 429 or a 5xx.
const TRIES: usize = 3;

/// What a failed request was, before it becomes a [`BackendError`]: the
/// caller sometimes needs the difference (a 404 on a message is "gone", not
/// an error).
#[derive(Debug)]
pub enum Failure {
    /// The message or folder is gone.
    NotFound(String),
    /// Graph judged the request itself wrong.
    BadRequest(String),
    /// The access token was refused even after a refresh.
    Unauthorized(String),
    /// Throttled past the retries.
    Throttled,
    /// Anything else, already a [`BackendError`].
    Other(BackendError),
}

impl Failure {
    /// The same failure as a [`BackendError`], for callers that do not care
    /// which it was.
    pub fn backend(self) -> BackendError {
        match self {
            Failure::NotFound(id) => BackendError::NotFound(id),
            Failure::BadRequest(m) | Failure::Unauthorized(m) => BackendError::Protocol(m),
            Failure::Throttled => BackendError::RateLimited,
            Failure::Other(e) => e,
        }
    }
}

/// Graph's error body, of which only the code is read.
#[derive(serde::Deserialize, Default)]
struct GraphError {
    error: Option<GraphErrorBody>,
}

#[derive(serde::Deserialize, Default)]
struct GraphErrorBody {
    #[serde(default)]
    code: String,
    #[serde(default)]
    message: String,
}

fn describe(bytes: &[u8]) -> String {
    let parsed: GraphError = serde_json::from_slice(bytes).unwrap_or_default();
    match parsed.error {
        Some(e) if !e.code.is_empty() => format!("{}: {}", e.code, e.message),
        _ => String::from_utf8_lossy(&bytes[..bytes.len().min(300)]).into_owned(),
    }
}

/// The mail API of one account.
pub struct Api {
    http: reqwest::Client,
    base: url::Url,
    pub(crate) tokens: Tokens,
    backoff: Duration,
}

impl std::fmt::Debug for Api {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Api").field("base", &self.base).finish_non_exhaustive()
    }
}

/// The headers every request carries: the immutable id, so an id never
/// changes under a move, and JSON in and out.
fn base_headers() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(ACCEPT, HeaderValue::from_static("application/json"));
    h.insert(
        "Prefer",
        HeaderValue::from_static("IdType=\"ImmutableId\", outlook.body-content-type=\"text\""),
    );
    h
}

impl Api {
    pub fn new(http: reqwest::Client, base: url::Url, tokens: Tokens, backoff: Duration) -> Self {
        Api {
            http,
            base,
            tokens,
            backoff,
        }
    }

    /// An absolute address for `path`, relative to the API base. `path` may
    /// carry a query string.
    fn url(&self, path: &str) -> BackendResult<url::Url> {
        self.base
            .join(path)
            .map_err(|e| BackendError::Config(format!("bad Graph path {path}: {e}")))
    }

    async fn once(&self, method: Method, url: &url::Url, body: Option<&Value>) -> BackendResult<reqwest::Response> {
        let token = self.tokens.access().await?;
        let mut req = self
            .http
            .request(method.clone(), url.clone())
            .headers(base_headers())
            .bearer_auth(token.clone());
        if let Some(v) = body {
            req = req.header(CONTENT_TYPE, "application/json").body(serde_json::to_vec(v).unwrap_or_default());
        }
        let response = req.send().await.map_err(doormat_net::transport_error)?;
        if response.status() == StatusCode::UNAUTHORIZED {
            // The token was refused: drop it and try once more, so a token
            // revoked under us costs one refresh, not a failed pass.
            self.tokens.invalidate(&token).await;
            let fresh = self.tokens.access().await?;
            let retry = self
                .http
                .request(method, url.clone())
                .headers(base_headers())
                .bearer_auth(fresh)
                .send()
                .await
                .map_err(doormat_net::transport_error)?;
            return Ok(retry);
        }
        Ok(response)
    }

    /// One request, retried for what Graph asks to be retried, and mapped.
    pub async fn request(&self, method: Method, path: &str, body: Option<&Value>) -> Result<Value, Failure> {
        let url = self.url(path).map_err(Failure::Other)?;
        let mut wait = self.backoff;
        for attempt in 1..=TRIES {
            let response = match self.once(method.clone(), &url, body).await {
                Ok(r) => r,
                Err(e @ (BackendError::Network(_) | BackendError::RateLimited)) if attempt < TRIES => {
                    tokio::time::sleep(wait).await;
                    wait *= 2;
                    if matches!(e, BackendError::Network(_)) && attempt + 1 == TRIES {
                        return Err(Failure::Other(e));
                    }
                    continue;
                }
                Err(e) => return Err(Failure::Other(e)),
            };
            let status = response.status();
            let retry_after = response
                .headers()
                .get(RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
                .map(Duration::from_secs);
            let bytes = response.bytes().await.map_err(doormat_net::transport_error).map_err(Failure::Other)?;
            if status.is_success() {
                if bytes.is_empty() {
                    return Ok(Value::Null);
                }
                return serde_json::from_slice(&bytes)
                    .map_err(|e| Failure::Other(BackendError::Protocol(format!("Graph answered with something unreadable: {e}"))));
            }
            let described = describe(&bytes);
            let retryable = status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error();
            if retryable && attempt < TRIES {
                if let Some(after) = retry_after {
                    tokio::time::sleep(after).await;
                } else {
                    tokio::time::sleep(wait).await;
                    wait *= 2;
                }
                continue;
            }
            return Err(match status {
                StatusCode::NOT_FOUND => Failure::NotFound(described),
                StatusCode::TOO_MANY_REQUESTS => Failure::Throttled,
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Failure::Unauthorized(described),
                s if s.is_client_error() => Failure::BadRequest(format!("HTTP {s}: {described}")),
                s => Failure::Other(BackendError::Protocol(format!("Graph: HTTP {s}: {described}"))),
            });
        }
        Err(Failure::Throttled)
    }

    pub async fn get(&self, path: &str) -> Result<Value, Failure> {
        self.request(Method::GET, path, None).await
    }

    pub async fn post(&self, path: &str, body: &Value) -> Result<Value, Failure> {
        self.request(Method::POST, path, Some(body)).await
    }

    pub async fn patch(&self, path: &str, body: &Value) -> Result<Value, Failure> {
        self.request(Method::PATCH, path, Some(body)).await
    }

    /// A POST whose body is already bytes with its own content type (a MIME
    /// message to `sendMail`).
    pub async fn post_raw(&self, path: &str, content_type: &str, body: Vec<u8>) -> Result<(), Failure> {
        let url = self.url(path).map_err(Failure::Other)?;
        let token = self.tokens.access().await.map_err(Failure::Other)?;
        let response = self
            .http
            .post(url)
            .headers(base_headers())
            .bearer_auth(token)
            .header(CONTENT_TYPE, content_type)
            .body(body)
            .send()
            .await
            .map_err(doormat_net::transport_error)
            .map_err(Failure::Other)?;
        let status = response.status();
        let bytes = response.bytes().await.map_err(doormat_net::transport_error).map_err(Failure::Other)?;
        if status.is_success() {
            return Ok(());
        }
        Err(match status {
            StatusCode::TOO_MANY_REQUESTS => Failure::Throttled,
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Failure::Unauthorized(describe(&bytes)),
            s if s.is_client_error() => Failure::BadRequest(format!("HTTP {s}: {}", describe(&bytes))),
            s => Failure::Other(BackendError::Protocol(format!("sendMail: HTTP {s}: {}", describe(&bytes)))),
        })
    }

    /// A raw body (a download), bounded by the caller's size.
    pub async fn bytes(&self, path: &str) -> Result<Vec<u8>, Failure> {
        let url = self.url(path).map_err(Failure::Other)?;
        let token = self.tokens.access().await.map_err(Failure::Other)?;
        let response = self
            .http
            .get(url)
            .bearer_auth(token)
            .send()
            .await
            .map_err(doormat_net::transport_error)
            .map_err(Failure::Other)?;
        let status = response.status();
        let bytes = response.bytes().await.map_err(doormat_net::transport_error).map_err(Failure::Other)?;
        if status.is_success() {
            Ok(bytes.to_vec())
        } else {
            Err(match status {
                StatusCode::NOT_FOUND => Failure::NotFound(describe(&bytes)),
                s => Failure::Other(BackendError::Protocol(format!("Graph: HTTP {s}: {}", describe(&bytes)))),
            })
        }
    }

    /// The tenant of the sign-in behind this API.
    pub fn tenant(&self) -> &str {
        self.tokens.tenant()
    }

    /// The refresh token in use, for the caller to store when it changes.
    pub fn refresh_token(&self) -> String {
        self.tokens.refresh_token()
    }
}
