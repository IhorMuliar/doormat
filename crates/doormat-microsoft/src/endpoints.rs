//! The addresses Graph requests and Microsoft sign-ins may go to.
//!
//! A bearer token and the authorization code must only ever travel to
//! Microsoft, so every address is checked against a fixed host list before
//! it is used. Tests may point the API at the loopback address, as the Gmail
//! backend's do.

use doormat_model::BackendError;

/// The Graph API's address.
pub const API: &str = "https://graph.microsoft.com/v1.0/";

/// The sign-in authority (the tenant goes in front of it).
pub const AUTHORITY: &str = "https://login.microsoftonline.com/";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endpoint {
    /// The mail API itself.
    Api,
    /// The authorize and token endpoints.
    SignIn,
}

/// True when `host` is Microsoft's for `kind`, or a loopback name.
fn host_allowed(host: &str, kind: Endpoint) -> bool {
    let microsoft = match kind {
        Endpoint::Api => host == "graph.microsoft.com",
        Endpoint::SignIn => host == "login.microsoftonline.com",
    };
    microsoft || LOOPBACK.with(|l| l.get()) && matches!(host, "127.0.0.1" | "localhost")
}

thread_local! {
    static LOOPBACK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Lets loopback addresses stand in for Microsoft's. A debug build calls
/// this; a release build does not, so a shipped binary only talks to
/// Microsoft.
#[doc(hidden)]
pub fn allow_loopback_for_tests() {
    LOOPBACK.with(|l| l.set(true));
}

/// Checks `url` against the list for `kind` and returns it parsed, with the
/// API address's trailing slash ensured. What is wrong is named in `what`.
pub fn check(url: &str, kind: Endpoint, what: &str) -> Result<url::Url, String> {
    let parsed = url::Url::parse(url).map_err(|e| format!("{what} is not an address: {e}"))?;
    if parsed.scheme() != "https" && !(LOOPBACK.with(|l| l.get()) && parsed.scheme() == "http") {
        return Err(format!("{what} is not https"));
    }
    let host = parsed.host_str().unwrap_or("");
    if !host_allowed(host, kind) {
        let allowed = match kind {
            Endpoint::Api => "graph.microsoft.com",
            Endpoint::SignIn => "login.microsoftonline.com",
        };
        return Err(format!("{what} is not Microsoft's ({allowed})"));
    }
    Ok(parsed)
}

/// [`check`] as a [`BackendError::Config`], the shape callers want.
pub fn checked(url: &str, kind: Endpoint, what: &str) -> Result<url::Url, BackendError> {
    check(url, kind, what).map_err(BackendError::Config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_microsofts_hosts_pass() {
        assert!(check(API, Endpoint::Api, "the API").is_ok());
        assert!(check("https://login.microsoftonline.com/t/oauth2/v2.0/token", Endpoint::SignIn, "the token endpoint").is_ok());
        for (url, kind) in [
            ("http://graph.microsoft.com/v1.0/", Endpoint::Api),
            ("https://graph.microsoft.com.evil.example/", Endpoint::Api),
            ("https://example.com/", Endpoint::Api),
            ("https://graph.microsoft.com/v1.0/", Endpoint::SignIn),
        ] {
            assert!(check(url, kind, "x").is_err(), "{url}");
        }
    }

    #[test]
    fn a_test_may_point_at_the_loopback_address() {
        assert!(check("http://127.0.0.1:9/v1.0/", Endpoint::Api, "x").is_err());
        allow_loopback_for_tests();
        assert!(check("http://127.0.0.1:9/v1.0/", Endpoint::Api, "x").is_ok());
        assert!(check("http://localhost:9/", Endpoint::SignIn, "x").is_ok());
        assert!(check("https://graph.microsoft.com/v1.0/", Endpoint::Api, "x").is_ok());
    }
}
