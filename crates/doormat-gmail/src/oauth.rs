//! Signing in to Google as an installed app
//! (<https://developers.google.com/identity/protocols/oauth2/native-app>):
//! the authorization code flow with PKCE (S256) and a loopback redirect
//! (`http://127.0.0.1:<port>`), asking for `gmail.modify` with offline
//! access and a forced consent screen, so a refresh token always comes
//! back.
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
//! `state` value ties the redirect to this sign-in.

use std::io::BufRead;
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

/// Read, change and label mail; no permanent deletion, no settings.
pub const SCOPE: &str = "https://www.googleapis.com/auth/gmail.modify";

/// Opens an address in a browser (`/usr/bin/open` in the CLI; injected in
/// tests).
pub type Opener = Box<dyn FnOnce(&str) -> std::io::Result<()> + Send>;

/// How the authorization page is opened and the code comes back.
pub enum Mode {
    /// Open the page with this function (the system browser), and receive
    /// the redirect on the loopback listener. If it fails, the address is
    /// shown instead and the listener still waits.
    Browser(Opener),
    /// Show the address; receive the redirect on the loopback listener.
    Print,
    /// Show the address; read the redirected address (or the bare code)
    /// from this reader, one line.
    Paste(Box<dyn BufRead + Send>),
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
}

impl std::fmt::Debug for Grant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Grant")
            .field("expires_in", &self.expires_in)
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

/// What came back on the redirect: a code or Google's error.
#[derive(Debug, PartialEq, Eq)]
enum Reply {
    Code { code: String, state: Option<String> },
    Error(String),
}

/// Reads a redirect target (`/?state=..&code=..`, a full
/// `http://127.0.0.1:port/?...` address, or a bare code) into a reply.
fn parse_reply(input: &str) -> Option<Reply> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    let looks_like_url = input.contains("code=") || input.contains("error=") || input.starts_with('/') || input.contains("://");
    if !looks_like_url {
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
        return Some(Reply::Error(e));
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
        return Some(Reply::Error(name.to_owned()));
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

/// Answers loopback connections until one carries the redirect.
async fn receive(listener: &TcpListener) -> BackendResult<Reply> {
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
        let target = head
            .lines()
            .next()
            .and_then(|l| l.strip_prefix("GET "))
            .and_then(|l| l.split_whitespace().next())
            .unwrap_or("");
        let reply = parse_reply(target).filter(|_| target.contains('?'));
        let (status, page) = match &reply {
            Some(Reply::Code { .. }) => ("200 OK", DONE_PAGE),
            Some(Reply::Error(_)) => ("200 OK", FAILED_PAGE),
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
            wait(timeout, receive(&listener)).await?
        }
        Mode::Print => {
            show(&format!("Open this address in a browser on this Mac to sign in:\n\n{}\n", req.url));
            wait(timeout, receive(&listener)).await?
        }
        Mode::Paste(mut reader) => {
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
                    tokio::task::spawn_blocking(move || {
                        let mut line = String::new();
                        reader.read_line(&mut line).map(|_| line)
                    })
                    .await
                    .map_err(|_| BackendError::Protocol("reading the pasted address failed".into()))?
                    .map_err(|e| BackendError::Protocol(format!("reading the pasted address failed: {e}")))
                },
            )
            .await?;
            parse_reply(&line).ok_or_else(|| BackendError::Auth("nothing was pasted".into()))?
        }
    };
    let code = match reply {
        Reply::Error(e) if crate::auth::owner_only(&e) => {
            return Err(BackendError::Auth(format!("{} ({e})", crate::auth::CLIENT_OWNER_ONLY)));
        }
        Reply::Error(e) => return Err(BackendError::Auth(format!("Google did not grant access ({e})"))),
        Reply::Code { state: Some(s), .. } if s != req.state => {
            return Err(BackendError::Auth(
                "the redirect does not belong to this sign-in (state mismatch); start again".into(),
            ));
        }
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
    let granted = |scope: &String| scope.split_whitespace().any(|s| s == SCOPE || s == "https://mail.google.com/");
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
            Some(Reply::Error("access_denied".into()))
        );
        // Google's error page for a Personal client used by another account.
        let blob = base64::engine::general_purpose::URL_SAFE.encode(b"\n\x14client_user_mismatch\x12\x05other");
        assert_eq!(
            parse_reply(&format!("https://accounts.google.com/signin/oauth/error?authError={blob}&client_id=x")),
            Some(Reply::Error("client_user_mismatch".into()))
        );
        assert_eq!(parse_reply(""), None);
        assert_eq!(parse_reply("/favicon.ico"), None);
    }
}
