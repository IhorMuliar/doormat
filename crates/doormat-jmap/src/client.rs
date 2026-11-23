//! A thin JMAP client: session discovery, one POST per batch of method calls,
//! and the mapping of HTTP and JMAP failures onto [`BackendError`].

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use doormat_model::{BackendError, BackendResult};
use reqwest::{StatusCode, Url, redirect};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::{RwLock, Semaphore};

use crate::protocol::{CoreLimits, MAIL, MethodError, Problem, ResponseWire, SessionWire};

/// How the backend proves who it is.
///
/// Only HTTP Basic exists today. A bearer variant (a Stalwart API key, or an
/// OAuth access token with a refresh hook) is added here without touching
/// the callers: every request asks the credentials to authorize it.
#[derive(Clone)]
#[non_exhaustive]
pub enum Credentials {
    /// HTTP Basic: an account name and its password or app password.
    Basic { username: String, password: String },
}

impl Credentials {
    /// HTTP Basic credentials. On Stalwart the username is the account's
    /// address (`me@example.com`) and the password is preferably an app
    /// password, which can be revoked without changing the account password.
    pub fn basic(username: impl Into<String>, password: impl Into<String>) -> Self {
        Self::Basic {
            username: username.into(),
            password: password.into(),
        }
    }

    fn authorize(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match self {
            Self::Basic { username, password } => request.basic_auth(username, Some(password)),
        }
    }
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Basic { username, .. } => f
                .debug_struct("Basic")
                .field("username", username)
                .field("password", &"<redacted>")
                .finish(),
        }
    }
}

/// What the backend learned from the session resource.
#[derive(Debug)]
pub(crate) struct Session {
    /// Where method calls go, after the origin check in [`resolve_session_url`].
    pub api_url: Url,
    /// The primary mail account.
    pub account_id: String,
    /// The authenticated user as the server names it (`me@example.com` on
    /// Stalwart). Used to recognise mail delivered to the account's own
    /// address rather than to one of its aliases.
    pub username: String,
    pub state: String,
    pub limits: CoreLimits,
    /// The EventSource URI template as the server wrote it, unexpanded and
    /// not yet moved onto the base origin (see `push::event_source_url`).
    pub event_source_url: Option<String>,
    /// Enforces the server's `maxConcurrentRequests`.
    limiter: Semaphore,
}

/// One HTTP connection pool and the cached session of one account.
pub(crate) struct Client {
    http: reqwest::Client,
    base: Url,
    credentials: Credentials,
    trust_session_urls: bool,
    session: RwLock<Option<Arc<Session>>>,
}

/// What a [`Client`] is for, which decides how its HTTP client is built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Use {
    /// Method calls: one timeout for the whole request, HTTP/2 when the
    /// server offers it.
    Api { timeout: Duration },
    /// One long-lived push response: no overall timeout (the stream
    /// watches the server's keep-alive itself), HTTP/1.1 only, so that
    /// dropping a dead stream closes its TCP connection instead of leaving
    /// a shared HTTP/2 connection in the pool for method calls to hang on,
    /// and TCP keep-alive as a second line.
    Stream,
}

/// One method invocation: name, arguments, call id.
pub(crate) type Call = (&'static str, Value, String);

/// The responses of one request, looked up by call id.
pub(crate) struct Responses {
    by_id: HashMap<String, (String, Value)>,
    /// The method each call id was sent as; a response under another name
    /// (other than `error`) does not answer that call.
    sent: HashMap<String, &'static str>,
}

impl Responses {
    /// The typed result of call `id`, or the method error the server
    /// returned for it.
    pub(crate) fn take<T: DeserializeOwned>(
        &mut self,
        id: &str,
    ) -> BackendResult<Result<T, MethodError>> {
        let (name, args) = self
            .by_id
            .remove(id)
            .ok_or_else(|| BackendError::Protocol(format!("no response for call {id}")))?;
        let sent = self.sent.get(id).copied().unwrap_or_default();
        if name != "error" && name != sent {
            return Err(BackendError::Protocol(format!(
                "call {id} was {sent}, the response is {name}"
            )));
        }
        if name == "error" {
            let err: MethodError = serde_json::from_value(args)
                .map_err(|e| BackendError::Protocol(format!("malformed method error: {e}")))?;
            return Ok(Err(err));
        }
        serde_json::from_value(args)
            .map(Ok)
            .map_err(|e| BackendError::Protocol(format!("malformed {name} response: {e}")))
    }

    /// Like [`Responses::take`], with method errors mapped by [`method_error`].
    pub(crate) fn ok<T: DeserializeOwned>(&mut self, id: &str) -> BackendResult<T> {
        self.take(id)?.map_err(method_error)
    }
}

/// Maps a method error that no caller handles specially.
pub(crate) fn method_error(err: MethodError) -> BackendError {
    let detail = match &err.description {
        Some(d) => format!("{}: {d}", err.kind),
        None => err.kind.clone(),
    };
    match err.kind.as_str() {
        // The account is not (or no longer) reachable with these credentials.
        "accountNotFound" | "forbidden" => BackendError::Auth(detail),
        "serverUnavailable" => BackendError::Network(detail),
        _ => BackendError::Protocol(detail),
    }
}

impl Client {
    pub(crate) fn new(
        base: Url,
        credentials: Credentials,
        usage: Use,
        trust_session_urls: bool,
    ) -> BackendResult<Self> {
        let host = base.host_str().map(str::to_owned);
        // Session discovery redirects from /.well-known/jmap; never follow a
        // redirect that would carry the credentials to another host.
        let policy = redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= 5 {
                attempt.error("too many redirects")
            } else if attempt.url().host_str().map(str::to_owned) == host {
                attempt.follow()
            } else {
                attempt.stop()
            }
        });
        let builder = reqwest::Client::builder()
            .redirect(policy)
            .connect_timeout(Duration::from_secs(15))
            .user_agent(concat!("doormat/", env!("CARGO_PKG_VERSION")));
        let builder = match usage {
            Use::Api { timeout } => builder.timeout(timeout),
            Use::Stream => builder
                .http1_only()
                .tcp_keepalive(Duration::from_secs(30)),
        };
        let http = builder
            .build()
            .map_err(|e| BackendError::Protocol(format!("cannot build the HTTP client: {e}")))?;
        Ok(Self {
            http,
            base,
            credentials,
            trust_session_urls,
            session: RwLock::new(None),
        })
    }

    /// The cached session, fetched on first use and again after the server
    /// reports a new session state.
    pub(crate) async fn session(&self) -> BackendResult<Arc<Session>> {
        if let Some(s) = self.session.read().await.as_ref() {
            return Ok(s.clone());
        }
        let mut slot = self.session.write().await;
        if let Some(s) = slot.as_ref() {
            return Ok(s.clone());
        }
        let fresh = Arc::new(self.fetch_session().await?);
        *slot = Some(fresh.clone());
        Ok(fresh)
    }

    /// Drops the cached session, so the next call fetches it again (a push
    /// stream does after every lost connection, in case its URL moved).
    pub(crate) async fn forget_session(&self) {
        *self.session.write().await = None;
    }

    /// Resolves a URL the session named, by the same rule as `apiUrl`
    /// (see [`resolve_session_url`]).
    pub(crate) fn session_url(&self, raw: &str) -> BackendResult<Url> {
        resolve_session_url(raw, &self.base, self.trust_session_urls)
    }

    /// Opens an EventSource response at `url` (already resolved by
    /// [`session_url`](Client::session_url), so the credentials only go to
    /// the configured origin). Fails unless the server answers 2xx with
    /// `text/event-stream`.
    pub(crate) async fn open_event_stream(&self, url: Url) -> BackendResult<reqwest::Response> {
        let response = self
            .credentials
            .authorize(self.http.get(url))
            .header(reqwest::header::ACCEPT, "text/event-stream")
            .header(reqwest::header::CACHE_CONTROL, "no-cache")
            .send()
            .await
            .map_err(transport_error)?;
        if matches!(
            response.status(),
            StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED
        ) {
            return Err(BackendError::Refused(format!(
                "the server has no push endpoint ({})",
                response.status()
            )));
        }
        let response = check_status(response).await?;
        let kind = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        if !kind.trim_start().starts_with("text/event-stream") {
            return Err(BackendError::Protocol(format!(
                "the push endpoint answered with {kind:?}, not an event stream"
            )));
        }
        Ok(response)
    }

    async fn fetch_session(&self) -> BackendResult<Session> {
        let url = self
            .base
            .join("/.well-known/jmap")
            .map_err(|e| BackendError::Config(format!("bad base URL: {e}")))?;
        let response = self
            .credentials
            .authorize(self.http.get(url))
            .send()
            .await
            .map_err(transport_error)?;
        let response = check_status(response).await?;
        let body = response.bytes().await.map_err(transport_error)?;
        let wire: SessionWire = serde_json::from_slice(&body)
            .map_err(|e| BackendError::Protocol(format!("malformed session: {e}")))?;
        session_from_wire(wire, &self.base, self.trust_session_urls)
    }

    /// Sends one request with the given calls and returns their responses.
    pub(crate) async fn request(
        &self,
        using: &[&str],
        calls: Vec<Call>,
    ) -> BackendResult<Responses> {
        let session = self.session().await?;
        let sent = calls
            .iter()
            .map(|(name, _, id)| (id.clone(), *name))
            .collect();
        let body = json!({ "using": using, "methodCalls": calls });
        let wire: ResponseWire = {
            let _permit = session
                .limiter
                .acquire()
                .await
                .map_err(|_| BackendError::Protocol("request limiter closed".into()))?;
            let response = self
                .credentials
                .authorize(self.http.post(session.api_url.clone()))
                .json(&body)
                .send()
                .await
                .map_err(transport_error)?;
            let response = check_status(response).await?;
            let bytes = response.bytes().await.map_err(transport_error)?;
            serde_json::from_slice(&bytes)
                .map_err(|e| BackendError::Protocol(format!("malformed response: {e}")))?
        };
        if wire
            .session_state
            .as_deref()
            .is_some_and(|s| s != session.state)
        {
            // RFC 8620 section 3.4: the session changed (new account, new
            // limits, new URLs). Fetch it again before the next request.
            let mut slot = self.session.write().await;
            if slot.as_ref().is_some_and(|s| Arc::ptr_eq(s, &session)) {
                *slot = None;
            }
        }
        let by_id = wire
            .method_responses
            .into_iter()
            .map(|(name, args, id)| (id, (name, args)))
            .collect();
        Ok(Responses { by_id, sent })
    }
}

/// Builds the session, resolving every URL against the configured base.
pub(crate) fn session_from_wire(
    wire: SessionWire,
    base: &Url,
    trust_session_urls: bool,
) -> BackendResult<Session> {
    let account_id = wire.primary_accounts.get(MAIL).cloned().ok_or_else(|| {
        BackendError::Auth("the server lists no mail account for these credentials".into())
    })?;
    let limits = match wire.capabilities.get(crate::protocol::CORE) {
        Some(v) => serde_json::from_value(v.clone())
            .map_err(|e| BackendError::Protocol(format!("malformed core capability: {e}")))?,
        None => CoreLimits::default(),
    };
    let api_url = resolve_session_url(&wire.api_url, base, trust_session_urls)?;
    Ok(Session {
        api_url,
        account_id,
        username: wire.username,
        state: wire.state,
        limits,
        event_source_url: wire.event_source_url,
        limiter: Semaphore::new(limits.max_concurrent_requests.max(1)),
    })
}

/// Resolves a URL from the session object.
///
/// Stalwart builds these URLs from `STALWART_PUBLIC_URL`, or from its
/// configured hostname as `https://<hostname>`; behind a reverse proxy, or on
/// a non-default port, that can name a host the client cannot reach. Unless
/// the caller opted to trust the session, a URL on another origin is moved
/// to the origin the client was configured with, keeping its path. This also
/// means the credentials are only ever sent to that origin.
pub(crate) fn resolve_session_url(raw: &str, base: &Url, trust: bool) -> BackendResult<Url> {
    let mut url = base
        .join(raw)
        .map_err(|e| BackendError::Protocol(format!("bad URL {raw:?} in session: {e}")))?;
    if trust || url.origin() == base.origin() {
        return Ok(url);
    }
    let rewrite = |url: &mut Url| -> Result<(), ()> {
        url.set_scheme(base.scheme())?;
        url.set_host(base.host_str()).map_err(|_| ())?;
        url.set_port(base.port())
    };
    rewrite(&mut url)
        .map_err(|()| BackendError::Protocol(format!("cannot move {raw:?} onto {base}")))?;
    Ok(url)
}

/// Maps a reqwest failure: anything before a usable response is a network
/// problem the caller may retry.
fn transport_error(e: reqwest::Error) -> BackendError {
    if e.is_decode() {
        BackendError::Protocol(e.to_string())
    } else {
        BackendError::Network(e.to_string())
    }
}

/// Maps a non-success HTTP status, reading the problem document if any.
async fn check_status(response: reqwest::Response) -> BackendResult<reqwest::Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body = response.bytes().await.unwrap_or_default();
    let problem: Problem = serde_json::from_slice(&body).unwrap_or_default();
    Err(status_error(status, &problem))
}

pub(crate) fn status_error(status: StatusCode, problem: &Problem) -> BackendError {
    let detail = problem.detail.clone().unwrap_or_else(|| status.to_string());
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => BackendError::Auth(detail),
        StatusCode::TOO_MANY_REQUESTS => BackendError::RateLimited,
        // RFC 8620 section 3.6.1: too many requests in flight is a limit
        // error; waiting fixes it, so it is a rate limit to the caller.
        _ if problem.kind == "urn:ietf:params:jmap:error:limit"
            && problem.limit.as_deref() == Some("maxConcurrentRequests") =>
        {
            BackendError::RateLimited
        }
        s if s.is_server_error() => BackendError::Network(format!("{s}: {detail}")),
        s => BackendError::Protocol(format!("{s}: {detail}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCAL_SESSION: &str = include_str!("../tests/fixtures/session-local.json");

    fn base() -> Url {
        Url::parse("http://127.0.0.1:18080").unwrap()
    }

    #[test]
    fn session_urls_are_moved_onto_the_configured_origin() {
        // Recorded from the dev server: it advertises https://mail.doormat.test.
        let wire: SessionWire = serde_json::from_str(LOCAL_SESSION).unwrap();
        assert_eq!(wire.api_url, "https://mail.doormat.test/jmap/");
        let session = session_from_wire(wire, &base(), false).unwrap();
        assert_eq!(session.api_url.as_str(), "http://127.0.0.1:18080/jmap/");
        assert_eq!(session.account_id, "b");
        assert_eq!(session.username, "alice@doormat.test");
        assert_eq!(session.limits.max_objects_in_get, 500);
        assert_eq!(session.limits.max_calls_in_request, 16);
        assert_eq!(session.limits.max_concurrent_requests, 4);
    }

    #[test]
    fn trusted_and_same_origin_urls_are_kept() {
        let b = Url::parse("https://mail.example.com").unwrap();
        let same = resolve_session_url("https://mail.example.com/jmap/", &b, false).unwrap();
        assert_eq!(same.as_str(), "https://mail.example.com/jmap/");
        let rel = resolve_session_url("/jmap/", &b, false).unwrap();
        assert_eq!(rel.as_str(), "https://mail.example.com/jmap/");
        let other = resolve_session_url("https://internal:8443/jmap/", &b, true).unwrap();
        assert_eq!(other.as_str(), "https://internal:8443/jmap/");
        let moved = resolve_session_url("https://internal:8443/jmap/", &b, false).unwrap();
        assert_eq!(moved.as_str(), "https://mail.example.com/jmap/");
    }

    #[test]
    fn a_session_without_a_mail_account_is_an_auth_failure() {
        // What Stalwart answers to an unauthenticated session request.
        let wire: SessionWire = serde_json::from_str(
            r#"{"capabilities":{},"accounts":{},"primaryAccounts":{},"username":"",
                "apiUrl":"https://mail.example.com/jmap/","state":"0"}"#,
        )
        .unwrap();
        assert!(matches!(
            session_from_wire(wire, &base(), false),
            Err(BackendError::Auth(_))
        ));
    }

    #[test]
    fn statuses_map_onto_backend_errors() {
        let none = Problem::default();
        assert!(matches!(
            status_error(StatusCode::UNAUTHORIZED, &none),
            BackendError::Auth(_)
        ));
        assert!(matches!(
            status_error(StatusCode::FORBIDDEN, &none),
            BackendError::Auth(_)
        ));
        assert!(matches!(
            status_error(StatusCode::TOO_MANY_REQUESTS, &none),
            BackendError::RateLimited
        ));
        assert!(matches!(
            status_error(StatusCode::BAD_GATEWAY, &none),
            BackendError::Network(_)
        ));
        assert!(matches!(
            status_error(StatusCode::NOT_FOUND, &none),
            BackendError::Protocol(_)
        ));
        let limit: Problem = serde_json::from_str(
            r#"{"type":"urn:ietf:params:jmap:error:limit","limit":"maxConcurrentRequests","status":400}"#,
        )
        .unwrap();
        assert!(matches!(
            status_error(StatusCode::BAD_REQUEST, &limit),
            BackendError::RateLimited
        ));
        let size: Problem = serde_json::from_str(
            r#"{"type":"urn:ietf:params:jmap:error:limit","limit":"maxSizeRequest","status":400}"#,
        )
        .unwrap();
        assert!(matches!(
            status_error(StatusCode::BAD_REQUEST, &size),
            BackendError::Protocol(_)
        ));
    }

    #[test]
    fn method_errors_map_onto_backend_errors() {
        let err = |kind: &str| MethodError {
            kind: kind.into(),
            description: None,
        };
        assert!(matches!(
            method_error(err("accountNotFound")),
            BackendError::Auth(_)
        ));
        assert!(matches!(
            method_error(err("forbidden")),
            BackendError::Auth(_)
        ));
        assert!(matches!(
            method_error(err("serverUnavailable")),
            BackendError::Network(_)
        ));
        assert!(matches!(
            method_error(err("invalidArguments")),
            BackendError::Protocol(_)
        ));
        assert!(matches!(
            method_error(err("accountNotSupportedByMethod")),
            BackendError::Protocol(_)
        ));
    }

    fn responses(json: &str, sent: &[(&str, &'static str)]) -> Responses {
        let wire: ResponseWire = serde_json::from_str(json).unwrap();
        Responses {
            by_id: wire
                .method_responses
                .into_iter()
                .map(|(name, args, id)| (id, (name, args)))
                .collect(),
            sent: sent.iter().map(|(id, n)| (id.to_string(), *n)).collect(),
        }
    }

    #[test]
    fn a_response_must_answer_the_call_it_claims() {
        use crate::protocol::{ChangesResponse, GetResponse};
        let json = r#"{"methodResponses":[
            ["Email/get",{"state":"s","list":[]},"a"],
            ["Mailbox/get",{"state":"s","list":[]},"b"],
            ["error",{"type":"cannotCalculateChanges"},"c"]]}"#;
        let mut r = responses(
            json,
            &[
                ("a", "Email/get"),
                ("b", "Email/get"),
                ("c", "Email/changes"),
            ],
        );
        assert!(r.ok::<GetResponse<Value>>("a").is_ok());
        assert!(matches!(
            r.ok::<GetResponse<Value>>("b"),
            Err(BackendError::Protocol(_))
        ));
        let err = r.take::<ChangesResponse>("c").unwrap().unwrap_err();
        assert_eq!(err.kind, "cannotCalculateChanges");
        assert!(matches!(
            r.ok::<GetResponse<Value>>("z"),
            Err(BackendError::Protocol(_))
        ));
    }

    #[test]
    fn required_arrays_are_required() {
        use crate::protocol::{ChangesResponse, GetResponse};
        let json = r#"{"methodResponses":[
            ["Email/changes",{"newState":"t","hasMoreChanges":false,"created":["x"],"updated":[]},"c"],
            ["Email/get",{"state":"s"},"g"]]}"#;
        let mut r = responses(json, &[("c", "Email/changes"), ("g", "Email/get")]);
        assert!(matches!(
            r.ok::<ChangesResponse>("c"),
            Err(BackendError::Protocol(_))
        ));
        assert!(matches!(
            r.ok::<GetResponse<Value>>("g"),
            Err(BackendError::Protocol(_))
        ));
    }

    #[test]
    fn credentials_never_print_the_password() {
        let c = Credentials::basic("me@example.com", "hunter2");
        let shown = format!("{c:?}");
        assert!(shown.contains("me@example.com") && !shown.contains("hunter2"));
    }
}
