//! A thin JMAP client: session discovery, one POST per batch of method calls,
//! and the mapping of HTTP and JMAP failures onto [`BackendError`].

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use doormat_model::{BackendError, BackendResult};
use doormat_net::transport_error;
use reqwest::{StatusCode, Url, redirect};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::{RwLock, Semaphore};

use crate::protocol::{
    CoreLimits, MAIL, MethodError, Problem, ResponseWire, SUBMISSION, SessionWire, UploadWire,
};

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
    /// The blob endpoints' URI templates as the server wrote them; each is
    /// expanded and then moved onto the base origin when used.
    pub upload_url: Option<String>,
    pub download_url: Option<String>,
    /// The server offers `urn:ietf:params:jmap:submission` (sending).
    pub can_submit: bool,
    /// The host name the server gives itself in the session's URLs (before
    /// they are moved onto the configured origin): Stalwart builds them from
    /// its configured hostname, which is also the authserv-id of the
    /// Authentication-Results it writes on receipt.
    pub server_name: Option<String>,
    /// Enforces the server's `maxConcurrentRequests`.
    limiter: Semaphore,
}

/// One HTTP connection pool and the cached session of one account.
pub(crate) struct Client {
    http: reqwest::Client,
    /// The same, following no redirect at all: for requests that create,
    /// import or submit mail ([`Client::request_checked`]). A 307 or 308
    /// would have the request written a second time, and a request that may
    /// already have been carried out must never be.
    http_once: reqwest::Client,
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

/// Why a request failed, by whether the server can have acted on it.
#[derive(Debug)]
pub(crate) enum Failed {
    /// The server cannot have run any of the calls: no connection was
    /// made, the session could not be read, or the request was turned away
    /// with a 4xx status before it was processed.
    NotRun(BackendError),
    /// The server read the request and turned it away as a whole with a
    /// 4xx status (credentials, limits, a request it will not take), so it
    /// ran none of the calls. Sending the same request again would get the
    /// same answer, except after a rate limit.
    Rejected(BackendError),
    /// The server may have run some or all of the calls: the connection
    /// broke or timed out after the request went out, the answer was a
    /// server error, or it could not be read.
    Unknown(BackendError),
}

impl Failed {
    pub(crate) fn into_inner(self) -> BackendError {
        match self {
            Failed::NotRun(e) | Failed::Rejected(e) | Failed::Unknown(e) => e,
        }
    }
}

/// One method invocation: name, arguments, call id.
pub(crate) type Call = (&'static str, Value, String);

/// The responses of one request, looked up by call id.
pub(crate) struct Responses {
    /// Every response by call id, in the order the server gave them. A
    /// call may have more than one: `EmailSubmission/set` with
    /// `onSuccessUpdateEmail` is followed by an implicit `Email/set` under
    /// the same id (RFC 8621 section 7.5).
    by_id: HashMap<String, Vec<(String, Value)>>,
    /// The method each call id was sent as; a response under another name
    /// (other than `error`) does not answer that call.
    sent: HashMap<String, &'static str>,
}

impl Responses {
    fn new(responses: Vec<(String, Value, String)>, sent: HashMap<String, &'static str>) -> Self {
        let mut by_id: HashMap<String, Vec<(String, Value)>> = HashMap::new();
        for (name, args, id) in responses {
            by_id.entry(id).or_default().push((name, args));
        }
        Responses { by_id, sent }
    }

    /// The typed result of call `id`, or the method error the server
    /// returned for it.
    pub(crate) fn take<T: DeserializeOwned>(
        &mut self,
        id: &str,
    ) -> BackendResult<Result<T, MethodError>> {
        let sent = self.sent.get(id).copied().unwrap_or_default();
        let list = self
            .by_id
            .get_mut(id)
            .filter(|l| !l.is_empty())
            .ok_or_else(|| BackendError::Protocol(format!("no response for call {id}")))?;
        // The call's own answer (or its error) comes first; an implicit
        // response after it is left for `take_implicit`.
        let at = list
            .iter()
            .position(|(n, _)| n == sent || n == "error")
            .unwrap_or(0);
        let (name, args) = list.remove(at);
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

    /// The implicit response named `name` that the server added under call
    /// `id` (see [`Responses`]), if it gave one.
    pub(crate) fn take_implicit<T: DeserializeOwned>(
        &mut self,
        id: &str,
        name: &str,
    ) -> Option<BackendResult<T>> {
        let list = self.by_id.get_mut(id)?;
        let at = list.iter().position(|(n, _)| n == name)?;
        let (_, args) = list.remove(at);
        Some(serde_json::from_value(args).map_err(|e| {
            BackendError::Protocol(format!("malformed implicit {name} response: {e}"))
        }))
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
        let configure = |builder: reqwest::ClientBuilder| match usage {
            Use::Api { timeout } => builder.timeout(timeout),
            Use::Stream => builder
                .http1_only()
                .tcp_keepalive(Duration::from_secs(30)),
        };
        let build = |builder: reqwest::ClientBuilder| {
            builder
                .build()
                .map_err(|e| BackendError::Protocol(format!("cannot build the HTTP client: {e}")))
        };
        let http = build(configure(doormat_net::client_builder().redirect(policy)))?;
        let http_once = match usage {
            Use::Api { .. } => build(configure(
                doormat_net::client_builder().redirect(redirect::Policy::none()),
            ))?,
            // A stream never creates anything.
            Use::Stream => http.clone(),
        };
        Ok(Self {
            http,
            http_once,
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
        self.request_checked(using, calls)
            .await
            .map_err(Failed::into_inner)
    }

    /// Like [`request`](Client::request), for requests that create, import
    /// or submit mail: no redirect is followed (a redirect is an answer that
    /// does not say what happened, so the outcome is unknown), and a request
    /// the server cannot have run is told from one it may have run, so only
    /// the first is ever tried again blindly. Once the request has been
    /// written, every failure is [`Failed::Unknown`] unless the server
    /// itself answered with a 4xx.
    pub(crate) async fn request_checked(
        &self,
        using: &[&str],
        calls: Vec<Call>,
    ) -> Result<Responses, Failed> {
        let session = self.session().await.map_err(Failed::NotRun)?;
        let sent = calls
            .iter()
            .map(|(name, _, id)| (id.clone(), *name))
            .collect();
        let body = json!({ "using": using, "methodCalls": calls });
        let wire: ResponseWire = {
            let _permit = session.limiter.acquire().await.map_err(|_| {
                Failed::NotRun(BackendError::Protocol("request limiter closed".into()))
            })?;
            let response = self
                .credentials
                .authorize(self.http_once.post(session.api_url.clone()))
                .json(&body)
                .send()
                .await
                .map_err(|e| {
                    // With no redirect followed there is one connection to
                    // make: failing to make it is the only sign the request
                    // was never written.
                    if e.is_connect() || e.is_builder() {
                        Failed::NotRun(transport_error(e))
                    } else {
                        Failed::Unknown(transport_error(e))
                    }
                })?;
            let status = response.status();
            if status.is_redirection() {
                return Err(Failed::Unknown(BackendError::Network(format!(
                    "the server answered {status} instead of carrying out the request"
                ))));
            }
            let response = check_status(response).await.map_err(|e| {
                // A 4xx is the request refused as a whole (credentials,
                // limits, a malformed request); a 5xx may come from a proxy
                // that gave up while the server was still working on it.
                if status.is_client_error() {
                    Failed::Rejected(e)
                } else {
                    Failed::Unknown(e)
                }
            })?;
            let bytes = response
                .bytes()
                .await
                .map_err(|e| Failed::Unknown(transport_error(e)))?;
            serde_json::from_slice(&bytes).map_err(|e| {
                Failed::Unknown(BackendError::Protocol(format!("malformed response: {e}")))
            })?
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
        Ok(Responses::new(wire.method_responses, sent))
    }

    /// Uploads `data` as one blob of type `kind` to the session's
    /// `uploadUrl` (RFC 8620 section 6.1) and returns its blob id.
    pub(crate) async fn upload(&self, data: Vec<u8>, kind: &str) -> BackendResult<String> {
        let session = self.session().await?;
        let template = session
            .upload_url
            .as_deref()
            .ok_or_else(|| BackendError::Refused("the server offers no blob upload".into()))?;
        let url = self.session_url(&expand(template, &[("accountId", &session.account_id)]))?;
        let response = self
            .credentials
            .authorize(self.http.post(url))
            .header(reqwest::header::CONTENT_TYPE, kind)
            .body(data)
            .send()
            .await
            .map_err(transport_error)?;
        let status = response.status();
        let response = check_status(response).await.map_err(|e| match e {
            // The server read the blob and will not take it (too large,
            // over quota): a refusal, not a failure to reach it.
            BackendError::Protocol(m) if status.is_client_error() => BackendError::Refused(m),
            other => other,
        })?;
        let bytes = response.bytes().await.map_err(transport_error)?;
        let wire: UploadWire = serde_json::from_slice(&bytes)
            .map_err(|e| BackendError::Protocol(format!("malformed upload answer: {e}")))?;
        Ok(wire.blob_id)
    }

    /// Downloads blob `blob_id` through the session's `downloadUrl` (RFC
    /// 8620 section 6.2). More than `max` bytes is refused, whatever the
    /// server says the size is, so a wrong reference cannot fill memory.
    pub(crate) async fn download(&self, blob_id: &str, max: u64) -> BackendResult<Vec<u8>> {
        let session = self.session().await?;
        let template = session
            .download_url
            .as_deref()
            .ok_or_else(|| BackendError::Refused("the server offers no blob download".into()))?;
        let raw = expand(
            template,
            &[
                ("accountId", &session.account_id),
                ("blobId", blob_id),
                ("name", "file"),
                ("type", "application/octet-stream"),
            ],
        );
        let url = self.session_url(&raw)?;
        let response = self
            .credentials
            .authorize(self.http.get(url))
            .send()
            .await
            .map_err(transport_error)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Err(BackendError::NotFound(blob_id.to_owned()));
        }
        let mut response = check_status(response).await?;
        let too_large = || BackendError::Refused(format!("the file is larger than {max} bytes"));
        if response.content_length().is_some_and(|n| n > max) {
            return Err(too_large());
        }
        let mut data = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
            if data.len() as u64 + chunk.len() as u64 > max {
                return Err(too_large());
            }
            data.extend_from_slice(&chunk);
        }
        Ok(data)
    }
}

/// Expands the simple `{name}` variables of an RFC 6570 level-1 URI
/// template, percent-encoding each value (everything but the unreserved
/// characters). Unknown variables are left as written.
pub(crate) fn expand(template: &str, vars: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match after.find('}') {
            Some(close) => {
                let name = &after[..close];
                match vars.iter().find(|(n, _)| *n == name) {
                    Some((_, value)) => out.push_str(&encode(value)),
                    None => {
                        out.push('{');
                        out.push_str(name);
                        out.push('}');
                    }
                }
                rest = &after[close + 1..];
            }
            None => {
                out.push_str(&rest[open..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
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
    let server_name = base
        .join(&wire.api_url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.trim_end_matches('.').to_ascii_lowercase()))
        .filter(|h| !h.is_empty());
    let api_url = resolve_session_url(&wire.api_url, base, trust_session_urls)?;
    Ok(Session {
        server_name,
        api_url,
        account_id,
        username: wire.username,
        state: wire.state,
        limits,
        event_source_url: wire.event_source_url,
        upload_url: wire.upload_url,
        download_url: wire.download_url,
        can_submit: wire.capabilities.contains_key(SUBMISSION),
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
        assert!(session.can_submit);
        let upload = expand(session.upload_url.as_deref().unwrap(), &[("accountId", "b")]);
        assert_eq!(
            resolve_session_url(&upload, &base(), false).unwrap().as_str(),
            "http://127.0.0.1:18080/jmap/upload/b/"
        );
        let download = expand(
            session.download_url.as_deref().unwrap(),
            &[
                ("accountId", "b"),
                ("blobId", "c1x"),
                ("name", "file"),
                ("type", "application/octet-stream"),
            ],
        );
        assert_eq!(
            resolve_session_url(&download, &base(), false).unwrap().as_str(),
            "http://127.0.0.1:18080/jmap/download/b/c1x/file?accept=application%2Foctet-stream"
        );
    }

    #[test]
    fn templates_expand_with_every_value_encoded() {
        assert_eq!(
            expand("/d/{accountId}/{blobId}/{name}?accept={type}", &[
                ("accountId", "a/b"),
                ("blobId", "x y"),
                ("name", "r\u{e9}sum\u{e9}.pdf"),
                ("type", "text/plain"),
            ]),
            "/d/a%2Fb/x%20y/r%C3%A9sum%C3%A9.pdf?accept=text%2Fplain"
        );
        // Unknown variables and an unclosed brace stay as written.
        assert_eq!(expand("/u/{other}/{accountId", &[("accountId", "a")]), "/u/{other}/{accountId");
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
        Responses::new(
            wire.method_responses,
            sent.iter().map(|(id, n)| (id.to_string(), *n)).collect(),
        )
    }

    /// `onSuccessUpdateEmail`'s implicit `Email/set` comes under the
    /// submission's call id, after it: each is read by its own name.
    #[test]
    fn an_implicit_response_under_the_same_id_is_kept_apart() {
        use crate::protocol::SetResponse;
        let json = r#"{"methodResponses":[
            ["EmailSubmission/set",{"created":{"s":{"id":"S1"}}},"s"],
            ["Email/set",{"updated":{"M1":null}},"s"]]}"#;
        let mut r = responses(json, &[("s", "EmailSubmission/set")]);
        let sub: SetResponse = r.ok("s").unwrap();
        assert!(sub.created.unwrap().contains_key("s"));
        let set: SetResponse = r.take_implicit("s", "Email/set").unwrap().unwrap();
        assert!(set.updated.unwrap().contains_key("M1"));
        assert!(r.take_implicit::<SetResponse>("s", "Email/set").is_none());
        // Without the implicit one, nothing is made up.
        let json = r#"{"methodResponses":[["EmailSubmission/set",{"created":{}},"s"]]}"#;
        let mut r = responses(json, &[("s", "EmailSubmission/set")]);
        assert!(r.take_implicit::<SetResponse>("s", "Email/set").is_none());
        assert!(r.ok::<SetResponse>("s").is_ok());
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
