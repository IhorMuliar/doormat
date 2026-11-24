//! Where a Gmail account may send its requests, its bearer tokens and its
//! refresh token: Google, over HTTPS, and nowhere else.
//!
//! The Gmail API address, and a client file's authorization and token
//! endpoints, must each be the exact `https` address Google serves for that
//! purpose ([`Endpoint`]): host and path, default port, no query, no user
//! name or password. A host list alone is not enough: `googleapis.com`
//! subdomains serve content their customers control (storage buckets), and
//! `www.googleapis.com` serves other APIs that store what is posted to
//! them, none of which may ever receive a refresh token. A client
//! file that names anything else is refused when it is read, and a backend
//! for another API address is refused when it is built, so a tampered
//! client file or account row cannot send the owner's tokens elsewhere.
//!
//! Under the pinned API address, the backend builds request addresses in
//! two trees only ([`within_api`]): `gmail/v1/users/me/` for every method,
//! and `upload/gmail/v1/users/me/` for the media upload of
//! `messages.send`, which Google serves on the same host
//! (<https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.messages/send>).
//!
//! The instant-mail connection ([`crate::push`]) is pinned the same way:
//! [`IMAP_HOST`] on [`IMAP_PORT`], TLS with the system's certificate
//! verification for that name, and nothing else; it exists only for an
//! account whose API address is Google's, and the access token is written
//! only after the TLS handshake with that host has completed.
//!
//! Tests run against an in-process fake on the loopback address. They call
//! [`allow_loopback_for_tests`], which lets `http://127.0.0.1`,
//! `http://[::1]` and `http://localhost` through as well, and only in a
//! debug build: in a release build it does nothing.

use std::sync::atomic::{AtomicBool, Ordering};

use reqwest::Url;

static LOOPBACK: AtomicBool = AtomicBool::new(false);

/// Gmail's IMAP server, the only host the instant-mail connection reaches
/// (<https://developers.google.com/workspace/gmail/imap/imap-smtp>).
pub const IMAP_HOST: &str = "imap.gmail.com";

/// Its implicit-TLS port.
pub const IMAP_PORT: u16 = 993;

/// Lets loopback addresses (and only those) stand in for Google's, for the
/// rest of the process, so tests can point a backend and a client at a fake
/// server. Has no effect in a release build.
#[doc(hidden)]
pub fn allow_loopback_for_tests() {
    if cfg!(debug_assertions) {
        LOOPBACK.store(true, Ordering::SeqCst);
    }
}

/// True when [`allow_loopback_for_tests`] took effect.
#[doc(hidden)]
pub fn loopback_allowed() -> bool {
    cfg!(debug_assertions) && LOOPBACK.load(Ordering::SeqCst)
}

/// Which of a Gmail account's three addresses a URL is meant to be. Each is
/// pinned to its own host AND path: a host alone is not enough, because
/// `www.googleapis.com` also serves other Google APIs, some of which store
/// whatever is posted to them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Endpoint {
    /// The Gmail API's base address.
    Api,
    /// The consent page the browser is sent to.
    Authorization,
    /// Where the code, the refresh token and the client secret are posted.
    Token,
}

impl Endpoint {
    /// The exact (host, path) pairs Google uses, as written in the client
    /// files it has issued over the years.
    fn allowed(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Endpoint::Api => &[("gmail.googleapis.com", "/")],
            Endpoint::Authorization => {
                &[("accounts.google.com", "/o/oauth2/auth"), ("accounts.google.com", "/o/oauth2/v2/auth")]
            }
            Endpoint::Token => &[
                ("oauth2.googleapis.com", "/token"),
                ("www.googleapis.com", "/oauth2/v4/token"),
                ("www.googleapis.com", "/oauth2/v3/token"),
                ("accounts.google.com", "/o/oauth2/token"),
            ],
        }
    }

    fn describe(self) -> &'static str {
        match self {
            Endpoint::Api => "https://gmail.googleapis.com/",
            Endpoint::Authorization => "https://accounts.google.com/o/oauth2/auth",
            Endpoint::Token => "https://oauth2.googleapis.com/token",
        }
    }
}

pub(crate) fn google_endpoint(url: &Url, kind: Endpoint) -> bool {
    let host = url.host_str().unwrap_or_default();
    url.scheme() == "https"
        && url.port().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && kind.allowed().iter().any(|(h, p)| host.eq_ignore_ascii_case(h) && url.path() == *p)
}

/// True when `url`, built from the pinned API address `base`, is still on
/// its origin and under one of the two trees the backend calls: the
/// methods (`gmail/v1/users/me/`) and the media upload
/// (`upload/gmail/v1/users/me/`). A path that would climb out of them
/// (`..`, an encoded slash) is refused before any token is attached.
pub(crate) fn within_api(base: &Url, url: &Url) -> bool {
    let path = url.path();
    let Some(rest) = path.strip_prefix(base.path()) else { return false };
    url.scheme() == base.scheme()
        && url.host_str() == base.host_str()
        && url.port_or_known_default() == base.port_or_known_default()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && ["gmail/v1/users/me/", "upload/gmail/v1/users/me/"].iter().any(|tree| rest.starts_with(tree))
        && !rest.split('/').any(|s| s == ".." || s == "." || s.contains('%'))
}

pub(crate) fn loopback_host(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        None => false,
    }
}

/// `url` parsed, if it is the address of that kind that Google serves;
/// else why not, naming it as `what` ("the Gmail API address", "the token
/// endpoint").
pub(crate) fn check(url: &str, kind: Endpoint, what: &str) -> Result<Url, String> {
    let parsed = Url::parse(url.trim()).map_err(|e| format!("{what} {url:?} is not a URL: {e}"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(format!("{what} {url:?} must not carry a user name or password"));
    }
    if google_endpoint(&parsed, kind) {
        return Ok(parsed);
    }
    if loopback_allowed() && matches!(parsed.scheme(), "http" | "https") && loopback_host(&parsed) {
        return Ok(parsed);
    }
    Err(format!("{what} {url:?} is not Google's: it must be {} (or another address Google itself issues for it)", kind.describe()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_passes_only_its_own_google_addresses() {
        use Endpoint::*;
        for (kind, ok) in [
            (Api, "https://gmail.googleapis.com/"),
            (Api, "https://gmail.googleapis.com"),
            (Token, "https://oauth2.googleapis.com/token"),
            (Token, "https://www.googleapis.com/oauth2/v4/token"),
            (Authorization, "https://accounts.google.com/o/oauth2/auth"),
            (Authorization, "HTTPS://Accounts.Google.COM/o/oauth2/v2/auth"),
        ] {
            assert!(check(ok, kind, "x").is_ok(), "{kind:?} {ok}");
        }
        for (kind, bad) in [
            (Api, "http://gmail.googleapis.com/"),
            (Api, "https://gmail.googleapis.com/gmail/v1/"),
            (Api, "https://www.googleapis.com/"),
            (Api, "https://gmail.googleapis.com:8443/"),
            (Authorization, "http://accounts.google.com/o/oauth2/auth"),
            (Authorization, "https://accounts.google.com/o/oauth2/auth?redirect=https://evil.example"),
            (Authorization, "https://oauth2.googleapis.com/token"),
            (Token, "https://googleapis.com/token"),
            // Other Google APIs on an allowed host, which would store the posted token.
            (Token, "https://www.googleapis.com/upload/storage/v1/b/bucket/o"),
            (Token, "https://www.googleapis.com/oauth2/v4/token?uploadType=media"),
            (Token, "https://www.googleapis.com/oauth2/v4/token/../../storage/v1/b/bucket/o"),
            (Token, "https://oauth2.googleapis.com/token#x"),
            (Token, "https://oauth2.googleapis.com:444/token"),
            (Token, "https://storage.googleapis.com/bucket/token"),
            (Token, "https://bucket.storage.googleapis.com/token"),
            (Token, "https://gmail.googleapis.com/token"),
            (Token, "https://evil.example/token"),
            (Token, "https://oauth2.googleapis.com.evil.example/token"),
            (Token, "https://accounts.google.com.evil.example/o/oauth2/token"),
            (Token, "https://user:pw@oauth2.googleapis.com/token"),
            (Token, "ftp://oauth2.googleapis.com/token"),
            (Token, "oauth2.googleapis.com/token"),
            (Token, ""),
        ] {
            assert!(check(bad, kind, "x").is_err(), "{kind:?} {bad}");
        }
    }

    #[test]
    fn requests_stay_in_the_method_and_upload_trees() {
        let base = check("https://gmail.googleapis.com/", Endpoint::Api, "x").unwrap();
        for ok in [
            "gmail/v1/users/me/messages",
            "gmail/v1/users/me/settings/sendAs",
            "upload/gmail/v1/users/me/messages/send?uploadType=media",
        ] {
            assert!(within_api(&base, &base.join(ok).unwrap()), "{ok}");
        }
        for bad in [
            "gmail/v1/users/other/messages",
            "upload/storage/v1/b/bucket/o",
            "gmail/v1/users/me/../../../upload/storage/v1/b/x",
            "gmail/v1/users/me/messages%2F..%2Fx",
            "https://www.googleapis.com/upload/gmail/v1/users/me/messages/send",
            "https://gmail.googleapis.com:444/gmail/v1/users/me/messages",
            "//evil.example/gmail/v1/users/me/messages",
            "resumable/upload/gmail/v1/users/me/messages/send",
        ] {
            assert!(!within_api(&base, &base.join(bad).unwrap()), "{bad}");
        }
    }
}
