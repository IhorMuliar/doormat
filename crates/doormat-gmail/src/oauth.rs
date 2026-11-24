//! Signing in to Google as an installed app
//! (<https://developers.google.com/identity/protocols/oauth2/native-app>):
//! the authorization code flow with PKCE (S256) and a loopback redirect
//! (`http://127.0.0.1:<port>`), asking for `https://mail.google.com/` with
//! offline access and a forced consent screen, so a refresh token always
//! comes back. That scope is the one Gmail's IMAP accepts for XOAUTH2, and
//! the instant-mail connection ([`crate::push`]) needs it; it covers every
//! API call the backend makes as well. A grant of the narrower
//! `gmail.modify`, which earlier builds asked for, still syncs, by polling.
//!
//! Three ways to get the code back, for three situations:
//!
//! - [`Mode::Browser`]: the given opener shows the authorization page in
//!   the system browser; Google redirects it to the loopback listener.
//! - [`Mode::Print`]: the page's address is shown for the owner to open in
//!   any browser on this Mac; the loopback listener receives the redirect.
//! - [`Mode::Paste`]: for a browser that cannot reach this Mac's loopback
//!   (another machine): the address is shown, and the owner pastes back
//!   the address the browser ended on (it fails to load, which is
//!   expected), or just its `code`.
//!
//! The code, the verifier and the tokens are never shown or logged; the
//! `state` value ties the redirect to this sign-in. The loopback listener
//! takes only `GET /?...` (the redirect address's own path) carrying this
//! sign-in's `state`: any other request, a redirect with a missing or
//! wrong `state` included, is answered with a failure page and the
//! listener goes on waiting, so a stray or forged request can neither end
//! the sign-in nor be told it succeeded. A pasted address must carry the
//! `state` too; only a bare code, which has none, is taken without it.

use std::time::Duration;

use aws_lc_rs::digest;
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use doormat_model::{BackendError, BackendResult};
use reqwest::Url;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::auth::{GoogleClient, token_request};

/// What a sign-in asks for: full mail access, the only scope Gmail's IMAP
/// accepts for XOAUTH2 (<https://developers.google.com/workspace/gmail/imap/xoauth2-protocol>,
/// "OAuth 2.0 scopes"), which the IDLE connection that wakes the sync
/// needs. A superset of [`MODIFY_SCOPE`] for every Gmail API call.
pub const SCOPE: &str = "https://mail.google.com/";

/// Read, change and label mail; what earlier builds asked for. Enough for
/// every API call the backend makes, not for IMAP: an account granted
/// only this is polled.
pub const MODIFY_SCOPE: &str = "https://www.googleapis.com/auth/gmail.modify";

/// Opens an address in a browser (`/usr/bin/open` in the CLI; injected in
/// tests).
pub type Opener = Box<dyn FnOnce(&str) -> std::io::Result<()> + Send>;

/// Reads back, once, what the owner pastes: one line, the address the
/// browser ended on or the bare code. It holds a code, so it should not
/// echo it (the CLI reads it like a password on a terminal).
pub type PasteReader = Box<dyn FnOnce() -> std::io::Result<String> + Send>;

/// How the authorization page is opened and the code comes back.
pub enum Mode {
    /// Open the page with this function (the system browser), and receive
    /// the redirect on the loopback listener. If it fails, the address is
    /// shown instead and the listener still waits.
    Browser(Opener),
    /// Show the address; receive the redirect on the loopback listener.
    Print,
    /// Show the address; read the redirected address (or the bare code)
    /// with this reader.
    Paste(PasteReader),
}

/// What a sign-in asks for besides the mode.
pub struct SignIn {
    /// The address to suggest on Google's account chooser.
    pub login_hint: Option<String>,
    /// How long to wait for the owner, from the moment the address is shown.
    pub timeout: Duration,
    /// Shows text to the owner: the authorization address and what to do
    /// with it. Never given a code or token.
    pub show: Box<dyn FnMut(&str) + Send>,
}

/// What a completed sign-in yields. `Debug` never shows the tokens.
pub struct Grant {
    /// The long-lived token: store it (the Keychain), never print it.
    pub refresh_token: String,
    pub access_token: String,
    /// Seconds the access token stays valid.
    pub expires_in: u64,
    /// The scopes Google granted, space-separated, as its token response
    /// names them (`None` when it named none). Stored with the refresh
    /// token: it decides whether instant mail is possible.
    pub scope: Option<String>,
}

impl std::fmt::Debug for Grant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Grant")
            .field("expires_in", &self.expires_in)
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

/// The values one authorization request is made of.
struct Request {
    verifier: String,
    state: String,
    redirect_uri: String,
    url: String,
}

fn random_token(bytes: usize) -> BackendResult<String> {
    let mut buf = vec![0u8; bytes];
    SystemRandom::new()
        .fill(&mut buf)
        .map_err(|_| BackendError::Protocol("the system random generator failed".into()))?;
    Ok(URL_SAFE_NO_PAD.encode(&buf))
}

/// The S256 challenge: base64url (unpadded) of SHA-256 of the verifier.
pub(crate) fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, verifier.as_bytes()).as_ref())
}

fn request(client: &GoogleClient, port: u16, login_hint: Option<&str>) -> BackendResult<Request> {
    // 32 random bytes: a 43-character verifier, RFC 7636's minimum length
    // with 256 bits of entropy.
    let verifier = random_token(32)?;
    let state = random_token(16)?;
    let redirect_uri = format!("http://127.0.0.1:{port}");
    let mut url = Url::parse(&client.auth_uri)
        .map_err(|e| BackendError::Config(format!("bad authorization address in the Google client: {e}")))?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("client_id", &client.client_id)
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("response_type", "code")
            .append_pair("scope", SCOPE)
            .append_pair("code_challenge", &challenge(&verifier))
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", &state)
            .append_pair("access_type", "offline")
            .append_pair("prompt", "consent");
        if let Some(hint) = login_hint.filter(|h| !h.is_empty()) {
            q.append_pair("login_hint", hint);
        }
    }
    Ok(Request {
        verifier,
        state,
        redirect_uri,
        url: url.into(),
    })
}

/// What came back on the redirect: a code or Google's error, each with
/// the `state` it carried (`None` for a bare code, which has none, and for
/// Google's own error page, which is not a redirect).
#[derive(Debug, PartialEq, Eq)]
enum Reply {
    Code { code: String, state: Option<String> },
    Error { error: String, state: Option<String> },
}

impl Reply {
    fn state(&self) -> Option<&str> {
        match self {
            Reply::Code { state, .. } | Reply::Error { state, .. } => state.as_deref(),
        }
    }
}

/// True when `input` is a bare code rather than an address.
fn is_bare_code(input: &str) -> bool {
    let input = input.trim();
    !(input.contains("code=") || input.contains("error=") || input.starts_with('/') || input.contains("://"))
}

/// Reads a redirect target (`/?state=..&code=..`, a full
/// `http://127.0.0.1:port/?...` address, or a bare code) into a reply.
fn parse_reply(input: &str) -> Option<Reply> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    if is_bare_code(input) {
        return Some(Reply::Code {
            code: input.to_owned(),
            state: None,
        });
    }
    let url = Url::parse(input)
        .or_else(|_| Url::parse(&format!("http://127.0.0.1{}", if input.starts_with('/') { input.to_owned() } else { format!("/?{input}") })))
        .ok()?;
    // The parameters come in the query; read the fragment as well, in case
    // a browser moved them there.
    let mut pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    if let Some(f) = url.fragment() {
        pairs.extend(url::form_urlencoded::parse(f.as_bytes()).into_owned());
    }
    let get = |k: &str| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    if let Some(e) = get("error") {
        return Some(Reply::Error {
            error: e,
            state: get("state"),
        });
    }
    // Google's own error page (`accounts.google.com/signin/oauth/error`),
    // pasted instead of a redirect: `authError` is base64 of a small record
    // that starts with the error's name.
    if let Some(blob) = get("authError") {
        let bytes = crate::mime::decode_base64(&blob).unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes);
        let name = ["client_user_mismatch", "org_internal", "admin_policy_enforced", "access_denied", "invalid_client", "disallowed_useragent"]
            .into_iter()
            .find(|n| text.contains(n))
            .unwrap_or("unknown error");
        return Some(Reply::Error {
            error: name.to_owned(),
            state: None,
        });
    }
    Some(Reply::Code {
        code: get("code").filter(|c| !c.is_empty())?,
        state: get("state"),
    })
}

const DONE_PAGE: &str = "<!doctype html><meta charset=utf-8><title>Doormat</title>\
<p style=\"font:16px -apple-system,sans-serif;margin:3em\">Doormat is signed in. You can close this tab.</p>";
const FAILED_PAGE: &str = "<!doctype html><meta charset=utf-8><title>Doormat</title>\
<p style=\"font:16px -apple-system,sans-serif;margin:3em\">The sign-in did not complete. Return to Doormat.</p>";

/// The reply a loopback request carries, if it is this sign-in's redirect:
/// `GET` on the redirect address's own path (`/`), with a query, and the
/// `state` this sign-in sent. Anything else is `None`.
fn redirect_reply(request_line: &str, expected_state: &str) -> Option<Reply> {
    let target = request_line.strip_prefix("GET ")?.split_whitespace().next()?;
    let (path, query) = target.split_once('?')?;
    if path != "/" {
        return None;
    }
    let reply = parse_reply(&format!("/?{query}"))?;
    (reply.state() == Some(expected_state)).then_some(reply)
}

/// Answers loopback connections until one carries this sign-in's redirect
/// (see [`redirect_reply`]); every other request gets the failure page and
/// a 400 or 404, and the listener keeps waiting.
async fn receive(listener: &TcpListener, expected_state: &str) -> BackendResult<Reply> {
    loop {
        let (mut sock, _) = listener
            .accept()
            .await
            .map_err(|e| BackendError::Network(format!("the sign-in listener failed: {e}")))?;
        let mut buf = Vec::with_capacity(2048);
        let mut chunk = [0u8; 2048];
        // The request line and headers; a redirect has no body.
        while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 64 * 1024 {
            match tokio::time::timeout(Duration::from_secs(10), sock.read(&mut chunk)).await {
                Ok(Ok(0)) | Ok(Err(_)) | Err(_) => break,
                Ok(Ok(n)) => buf.extend_from_slice(&chunk[..n]),
            }
        }
        let head = String::from_utf8_lossy(&buf);
        let request_line = head.lines().next().unwrap_or("");
        let reply = redirect_reply(request_line, expected_state);
        let (status, page) = match &reply {
            Some(Reply::Code { .. }) => ("200 OK", DONE_PAGE),
            Some(Reply::Error { .. }) => ("200 OK", FAILED_PAGE),
            // The right path but not this sign-in's state: refused.
            None if request_line.starts_with("GET /?") => ("400 Bad Request", FAILED_PAGE),
            // A favicon or a stray request: not ours.
            None => ("404 Not Found", FAILED_PAGE),
        };
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
            page.len()
        );
        let _ = sock.write_all(response.as_bytes()).await;
        let _ = sock.shutdown().await;
        if let Some(r) = reply {
            return Ok(r);
        }
    }
}

/// Runs the whole sign-in: shows or opens the authorization page, waits for
/// the code, checks `state`, and exchanges the code (with the PKCE
/// verifier) for tokens. Fails with [`BackendError::Auth`] when the owner
/// declines or does not grant the Gmail permission, and when Google gives
/// no refresh token.
pub async fn sign_in(http: &reqwest::Client, client: &GoogleClient, options: SignIn, mode: Mode) -> BackendResult<Grant> {
    let SignIn {
        login_hint,
        timeout,
        mut show,
    } = options;
    use crate::endpoints::Endpoint;
    for (url, kind, what) in [
        (&client.auth_uri, Endpoint::Authorization, "authorization endpoint"),
        (&client.token_uri, Endpoint::Token, "token endpoint"),
    ] {
        crate::endpoints::check(url, kind, &format!("the Google client's {what}")).map_err(BackendError::Config)?;
    }
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|e| BackendError::Network(format!("cannot listen on the loopback address: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| BackendError::Network(format!("cannot listen on the loopback address: {e}")))?
        .port();
    let req = request(client, port, login_hint.as_deref())?;
    let reply = match mode {
        Mode::Browser(open) => {
            show("Opening the Google sign-in page in your browser…");
            if open(&req.url).is_err() {
                show(&format!("Could not open a browser. Open this address to sign in:\n\n{}\n", req.url));
            }
            wait(timeout, receive(&listener, &req.state)).await?
        }
        Mode::Print => {
            show(&format!("Open this address in a browser on this Mac to sign in:\n\n{}\n", req.url));
            wait(timeout, receive(&listener, &req.state)).await?
        }
        Mode::Paste(reader) => {
            drop(listener);
            show(&format!(
                "Open this address in any browser to sign in:\n\n{}\n\n\
                 After you allow access the browser goes to an address starting with \
                 http://127.0.0.1:{port}/ that does not load. Copy that whole address \
                 from the address bar and paste it here:",
                req.url
            ));
            let line = wait(
                timeout,
                async move {
                    tokio::task::spawn_blocking(reader)
                        .await
                        .map_err(|_| BackendError::Protocol("reading the pasted address failed".into()))?
                        .map_err(|e| BackendError::Protocol(format!("reading the pasted address failed: {e}")))
                },
            )
            .await?;
            let reply = parse_reply(&line).ok_or_else(|| BackendError::Auth("nothing was pasted".into()))?;
            // An address must be this sign-in's redirect; only a bare code
            // has no state to check (and Google's own error page, which
            // can only end the sign-in).
            let from_google_error_page = matches!(&reply, Reply::Error { state: None, .. });
            if !is_bare_code(&line) && !from_google_error_page && reply.state() != Some(req.state.as_str()) {
                return Err(BackendError::Auth(
                    "the pasted address does not belong to this sign-in (its state is missing or wrong); start again"
                        .into(),
                ));
            }
            reply
        }
    };
    let code = match reply {
        Reply::Error { error, .. } if crate::auth::owner_only(&error) => {
            return Err(BackendError::Auth(format!("{} ({error})", crate::auth::CLIENT_OWNER_ONLY)));
        }
        Reply::Error { error, .. } => return Err(BackendError::Auth(format!("Google did not grant access ({error})"))),
        Reply::Code { code, .. } => code,
    };
    let tokens = token_request(
        http,
        client,
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("code_verifier", &req.verifier),
            ("redirect_uri", &req.redirect_uri),
        ],
    )
    .await?;
    let granted = |scope: &String| scope.split_whitespace().any(|s| s == SCOPE || s == MODIFY_SCOPE);
    if tokens.scope.as_ref().is_some_and(|s| !granted(s)) {
        return Err(BackendError::Auth(
            "the Gmail permission was not granted; sign in again and tick it".into(),
        ));
    }
    let refresh_token = tokens
        .refresh_token
        .filter(|t| !t.is_empty())
        .ok_or_else(|| BackendError::Auth("Google returned no refresh token; sign in again".into()))?;
    Ok(Grant {
        refresh_token,
        access_token: tokens.access_token,
        expires_in: tokens.expires_in.unwrap_or(3600),
        scope: tokens.scope.filter(|s| !s.trim().is_empty()),
    })
}

async fn wait<T>(limit: Duration, f: impl std::future::Future<Output = BackendResult<T>>) -> BackendResult<T> {
    tokio::time::timeout(limit, f)
        .await
        .map_err(|_| BackendError::Auth("the sign-in timed out; start again".into()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_is_rfc7636s_example() {
        // RFC 7636 appendix B.
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn the_request_asks_for_offline_access_with_pkce() {
        let client = GoogleClient {
            client_id: "id.apps.googleusercontent.com".into(),
            project_id: None,
            client_secret: Some("s".into()),
            auth_uri: "https://accounts.google.com/o/oauth2/auth".into(),
            token_uri: "https://oauth2.googleapis.com/token".into(),
        };
        let r = request(&client, 51234, Some("me@gmail.com")).unwrap();
        let url = Url::parse(&r.url).unwrap();
        let q: std::collections::HashMap<String, String> = url.query_pairs().into_owned().collect();
        assert_eq!(q["redirect_uri"], "http://127.0.0.1:51234");
        assert_eq!(q["scope"], SCOPE);
        assert_eq!(q["access_type"], "offline");
        assert_eq!(q["prompt"], "consent");
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q["code_challenge"], challenge(&r.verifier));
        assert_eq!(q["state"], r.state);
        assert_eq!(q["login_hint"], "me@gmail.com");
        assert!(!r.url.contains(&r.verifier) && !r.url.contains("client_secret"));
        assert_eq!(r.verifier.len(), 43);
    }

    #[test]
    fn replies_from_every_form_of_paste() {
        let code = |c: &str, s: Option<&str>| Reply::Code {
            code: c.into(),
            state: s.map(str::to_owned),
        };
        assert_eq!(
            parse_reply("http://127.0.0.1:5000/?state=st&code=4/0Ab&scope=x"),
            Some(code("4/0Ab", Some("st")))
        );
        assert_eq!(parse_reply("/?code=abc&state=st"), Some(code("abc", Some("st"))));
        assert_eq!(parse_reply("  4/0AbCdEf  \n"), Some(code("4/0AbCdEf", None)));
        assert_eq!(parse_reply("code=abc&state=s"), Some(code("abc", Some("s"))));
        assert_eq!(
            parse_reply("http://127.0.0.1:5000/?error=access_denied&state=st"),
            Some(Reply::Error {
                error: "access_denied".into(),
                state: Some("st".into())
            })
        );
        // Google's error page for a Personal client used by another account.
        let blob = base64::engine::general_purpose::URL_SAFE.encode(b"\n\x14client_user_mismatch\x12\x05other");
        assert_eq!(
            parse_reply(&format!("https://accounts.google.com/signin/oauth/error?authError={blob}&client_id=x")),
            Some(Reply::Error {
                error: "client_user_mismatch".into(),
                state: None
            })
        );
        assert_eq!(parse_reply(""), None);
        assert_eq!(parse_reply("/favicon.ico"), None);
    }

    #[test]
    fn the_listener_takes_only_this_sign_ins_redirect_on_its_own_path() {
        let ok = redirect_reply("GET /?state=st&code=c1&scope=x HTTP/1.1", "st");
        assert_eq!(
            ok,
            Some(Reply::Code {
                code: "c1".into(),
                state: Some("st".into())
            })
        );
        assert!(matches!(
            redirect_reply("GET /?error=access_denied&state=st HTTP/1.1", "st"),
            Some(Reply::Error { .. })
        ));
        for refused in [
            "GET /?code=c1 HTTP/1.1",
            "GET /?state=other&code=c1 HTTP/1.1",
            "GET /?error=access_denied HTTP/1.1",
            "GET /callback?state=st&code=c1 HTTP/1.1",
            "GET /favicon.ico?state=st&code=c1 HTTP/1.1",
            "GET //evil?state=st&code=c1 HTTP/1.1",
            "POST /?state=st&code=c1 HTTP/1.1",
            "GET / HTTP/1.1",
            "",
        ] {
            assert_eq!(redirect_reply(refused, "st"), None, "{refused}");
        }
    }
}
