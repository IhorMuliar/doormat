//! Where a Gmail account may send its requests, its bearer tokens and its
//! refresh token: Google, over HTTPS, and nowhere else.
//!
//! The Gmail API address, and a client file's authorization and token
//! endpoints, must be `https` URLs on `accounts.google.com` or a
//! `*.googleapis.com` host, with no user name or password in them. A client
//! file that names anything else is refused when it is read, and a backend
//! for another API address is refused when it is built, so a tampered
//! client file or account row cannot send the owner's tokens elsewhere.
//!
//! Tests run against an in-process fake on the loopback address. They call
//! [`allow_loopback_for_tests`], which lets `http://127.0.0.1`,
//! `http://[::1]` and `http://localhost` through as well, and only in a
//! debug build: in a release build it does nothing.

use std::sync::atomic::{AtomicBool, Ordering};

use reqwest::Url;

static LOOPBACK: AtomicBool = AtomicBool::new(false);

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

fn google_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    host == "accounts.google.com" || (host.ends_with(".googleapis.com") && host.len() > ".googleapis.com".len())
}

fn loopback_host(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        None => false,
    }
}

/// `url` parsed, if it is somewhere a Gmail account may talk to; else why
/// not, naming it as `what` ("the Gmail API address", "the token endpoint").
pub(crate) fn check(url: &str, what: &str) -> Result<Url, String> {
    let parsed = Url::parse(url.trim()).map_err(|e| format!("{what} {url:?} is not a URL: {e}"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(format!("{what} {url:?} must not carry a user name or password"));
    }
    let host = parsed.host_str().unwrap_or_default();
    if parsed.scheme() == "https" && google_host(host) {
        return Ok(parsed);
    }
    if loopback_allowed() && matches!(parsed.scheme(), "http" | "https") && loopback_host(&parsed) {
        return Ok(parsed);
    }
    Err(format!(
        "{what} {url:?} is not Google's: a Google account only talks to https://accounts.google.com \
         and https://*.googleapis.com"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_googles_https_hosts_pass() {
        for ok in [
            "https://gmail.googleapis.com/",
            "https://oauth2.googleapis.com/token",
            "https://accounts.google.com/o/oauth2/auth",
            "https://www.googleapis.com/oauth2/v4/token",
            "HTTPS://Accounts.Google.COM/o/oauth2/v2/auth",
        ] {
            assert!(check(ok, "x").is_ok(), "{ok}");
        }
        for bad in [
            "http://gmail.googleapis.com/",
            "http://accounts.google.com/o/oauth2/auth",
            "https://googleapis.com/",
            "https://evil.example/token",
            "https://oauth2.googleapis.com.evil.example/token",
            "https://accounts.google.com.evil.example/",
            "https://user:pw@oauth2.googleapis.com/token",
            "ftp://gmail.googleapis.com/",
            "gmail.googleapis.com",
            "",
        ] {
            assert!(check(bad, "x").is_err(), "{bad}");
        }
    }
}
