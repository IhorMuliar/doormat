//! Signing in to Microsoft for Graph.
//!
//! The authorization code flow, without PKCE (Microsoft's endpoint accepts
//! the code alone for a public client) and with Microsoft's own redirect
//! page instead of a loopback listener: the borrowed client has only
//! `https://login.microsoftonline.com/common/oauth2/nativeclient` and its app
//! scheme registered, so the browser ends on a page whose address carries the
//! code, and that address is pasted back.
//!
//! That page usually renders blank and looks broken. It is not: the code is
//! in its `code` parameter. [`parse_reply`] takes either the whole address or
//! a bare code.
//!
//! The `state` value ties the pasted address to this sign-in; an address
//! carrying another one is refused. Only a bare code, which has no state, is
//! taken on trust.

use std::time::Duration;

use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use doormat_model::{BackendError, BackendResult};
use url::Url;

use crate::auth::{MsClient, token_request};

/// Opens an address in a browser (`/usr/bin/open` in the CLI; injected in
/// tests).
pub type Opener = Box<dyn FnOnce(&str) -> std::io::Result<()> + Send>;

/// Reads back, once, what the owner pastes: the address the browser ended
/// on, or just its `code`. It holds a code, so it should not echo it (the CLI
/// reads it like a password on a terminal).
pub type PasteReader = Box<dyn FnOnce() -> std::io::Result<String> + Send>;

/// What a sign-in asks for.
pub struct SignIn {
    /// The address to suggest on the account picker.
    pub login_hint: Option<String>,
    /// How long to wait for the owner, from the moment the address is shown.
    pub timeout: Duration,
    /// Shows text to the owner: the authorization address and what to do
    /// with it. Never given a code or token.
    pub show: Box<dyn FnMut(&str) + Send>,
    /// Where to send the owner when there is a browser to send them to. When
    /// `None` the address is only shown.
    pub open: Option<Opener>,
    /// Reads the pasted address (or code).
    pub read: PasteReader,
}

/// What a completed sign-in yields. `Debug` never shows the tokens.
pub struct Grant {
    /// The long-lived token: store it (the Keychain), never print it.
    pub refresh_token: String,
    pub access_token: String,
    /// Seconds the access token stays valid.
    pub expires_in: u64,
    /// The scopes Microsoft granted, space-separated, as its token response
    /// names them (`None` when it named none).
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

fn random_state() -> BackendResult<String> {
    let mut buf = [0u8; 16];
    SystemRandom::new()
        .fill(&mut buf)
        .map_err(|_| BackendError::Protocol("the system random generator failed".into()))?;
    Ok(URL_SAFE_NO_PAD.encode(buf))
}

/// The address to open. `login_hint` only prefills the picker.
pub fn authorize_url(client: &MsClient, state: &str, login_hint: Option<&str>) -> BackendResult<String> {
    let mut url = Url::parse(client.auth_uri())
        .map_err(|e| BackendError::Config(format!("bad authorization address in the Microsoft client: {e}")))?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("client_id", &client.client_id)
            .append_pair("redirect_uri", &client.redirect_uri)
            .append_pair("response_type", "code")
            .append_pair("response_mode", "query")
            .append_pair("scope", &client.scope)
            .append_pair("state", state);
        if let Some(hint) = login_hint.filter(|h| !h.is_empty()) {
            q.append_pair("login_hint", hint);
        }
    }
    Ok(url.into())
}

/// What came back: a code or Microsoft's error, each with the `state` it
/// carried (`None` for a bare code, which has none).
#[derive(Debug, PartialEq, Eq)]
pub enum Reply {
    Code { code: String, state: Option<String> },
    Error { error: String, state: Option<String> },
}

/// True when `input` is a bare code rather than an address.
fn is_bare_code(input: &str) -> bool {
    let input = input.trim();
    !(input.contains("code=") || input.contains("error=") || input.contains("://"))
}

/// Reads a pasted address, a query string, or a bare code into a reply.
pub fn parse_reply(input: &str) -> Option<Reply> {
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
        .or_else(|_| Url::parse(&format!("https://login.microsoftonline.com/common/oauth2/nativeclient?{input}")))
        .ok()?;
    let mut pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    if let Some(f) = url.fragment() {
        pairs.extend(url::form_urlencoded::parse(f.as_bytes()).into_owned());
    }
    let get = |k: &str| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    if let Some(e) = get("error") {
        let detail = get("error_description").unwrap_or_default();
        return Some(Reply::Error {
            error: if detail.is_empty() { e } else { format!("{e}: {detail}") },
            state: get("state"),
        });
    }
    Some(Reply::Code {
        code: get("code").filter(|c| !c.is_empty())?,
        state: get("state"),
    })
}

/// Runs the whole sign-in: shows or opens the authorization page, reads the
/// pasted address, checks `state`, and exchanges the code for tokens. Fails
/// with [`BackendError::Auth`] when the owner declines, when the grant is
/// missing, and when Microsoft returns no refresh token.
pub async fn sign_in(http: &reqwest::Client, client: &MsClient, options: SignIn) -> BackendResult<Grant> {
    let SignIn {
        login_hint,
        timeout,
        mut show,
        open,
        read,
    } = options;
    let state = random_state()?;
    let url = authorize_url(client, &state, login_hint.as_deref())?;
    show(&format!(
        "Open this address in a browser to sign in:\n\n{url}\n\n\
         Sign in, and on \"Are you trying to sign in to Microsoft Teams?\" press Continue. \
         The page after that looks blank or broken; its address bar carries the code. \
         Copy that whole address and paste it here:"
    ));
    if let Some(open) = open {
        if open(&url).is_err() {
            show("Could not open a browser; open the address above yourself.");
        }
    }
    let line = tokio::time::timeout(
        timeout,
        async move {
            tokio::task::spawn_blocking(read)
                .await
                .map_err(|_| BackendError::Protocol("reading the pasted address failed".into()))?
                .map_err(|e| BackendError::Protocol(format!("reading the pasted address failed: {e}")))
        },
    )
    .await
    .map_err(|_| BackendError::Auth("the sign-in timed out; start again".into()))??;
    let reply = parse_reply(&line).ok_or_else(|| BackendError::Auth("nothing was pasted".into()))?;
    // An address must be this sign-in's; only a bare code has no state.
    if !is_bare_code(&line) && reply.state() != Some(state.as_str()) {
        return Err(BackendError::Auth(
            "the pasted address does not belong to this sign-in (its state is missing or wrong); start again".into(),
        ));
    }
    let code = match reply {
        Reply::Error { error, .. } => return Err(BackendError::Auth(format!("Microsoft did not grant access ({error})"))),
        Reply::Code { code, .. } => code,
    };
    let tokens = token_request(
        http,
        client,
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", &client.redirect_uri),
            ("scope", &client.scope),
        ],
    )
    .await?;
    if tokens.scope.as_ref().is_some_and(|s| !s.to_ascii_lowercase().contains("mail")) {
        return Err(BackendError::Auth("the mail permission was not granted; sign in again".into()));
    }
    let refresh_token = tokens
        .refresh_token
        .filter(|t| !t.is_empty())
        .ok_or_else(|| BackendError::Auth("Microsoft returned no refresh token; sign in again".into()))?;
    Ok(Grant {
        refresh_token,
        access_token: tokens.access_token,
        expires_in: tokens.expires_in.unwrap_or(3600),
        scope: tokens.scope.filter(|s| !s.trim().is_empty()),
    })
}

impl Reply {
    fn state(&self) -> Option<&str> {
        match self {
            Reply::Code { state, .. } | Reply::Error { state, .. } => state.as_deref(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_authorization_address_carries_the_state_and_the_redirect() {
        let c = MsClient::new("ktu.lt").unwrap();
        let url = Url::parse(&authorize_url(&c, "st123", Some("me@ktu.lt")).unwrap()).unwrap();
        assert_eq!(url.host_str(), Some("login.microsoftonline.com"));
        let q: std::collections::HashMap<String, String> = url.query_pairs().into_owned().collect();
        assert_eq!(q["redirect_uri"], crate::auth::REDIRECT_URI);
        assert_eq!(q["state"], "st123");
        assert_eq!(q["response_mode"], "query");
        assert_eq!(q["login_hint"], "me@ktu.lt");
        assert!(q["scope"].contains("Mail.ReadWrite"));
        assert!(q["scope"].contains("offline_access"));
    }

    #[test]
    fn reads_the_pasted_address_the_bare_code_and_an_error() {
        let code = |c: &str, s: Option<&str>| Reply::Code {
            code: c.into(),
            state: s.map(str::to_owned),
        };
        assert_eq!(
            parse_reply("https://login.microsoftonline.com/common/oauth2/nativeclient?code=1.ATs&state=st&session_state=x"),
            Some(code("1.ATs", Some("st")))
        );
        assert_eq!(parse_reply("  M.C5_abc-1.  \n"), Some(code("M.C5_abc-1.", None)));
        assert_eq!(parse_reply("code=1.ATs&state=st"), Some(code("1.ATs", Some("st"))));
        assert!(matches!(
            parse_reply("https://x/?error=access_denied&error_description=nope&state=st"),
            Some(Reply::Error { state: Some(_), .. })
        ));
        assert_eq!(parse_reply(""), None);
        assert_eq!(parse_reply("https://x/?state=st"), None);
    }
}
