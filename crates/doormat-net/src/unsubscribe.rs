//! The junk list's one-click unsubscribe (RFC 8058), made so that a link in
//! a junk message can never turn Doormat into a way into the owner's own
//! network or a request the owner did not mean.
//!
//! - **What is sent**: one HTTPS `POST` with the body
//!   `List-Unsubscribe=One-Click` (`application/x-www-form-urlencoded`), the
//!   user agent and nothing else: no cookies (the HTTP stack has no cookie
//!   store), no credentials, no `Referer`, no proxy.
//! - **Where it may go**: an `https:` URL without user name or password,
//!   whose host is a name, never an IP literal. The name is resolved here,
//!   and if any address it resolves to is not public (loopback, private,
//!   link-local, carrier-grade NAT, documentation, multicast, reserved, or
//!   an IPv6 form of one of those), nothing connects at all. The connection
//!   uses exactly the addresses checked, so a second lookup cannot swap in
//!   another.
//! - **Redirects**: followed only to `https:` on the same host, at most 3;
//!   any other is refused.
//! - **Bounds**: 10 s for the whole request, at most 16 KiB of the answer
//!   read (the rest is never downloaded).
//! - **Outcome**: a 2xx is done. A 4xx, a redirect elsewhere, or a host
//!   that is not public is [`BackendError::Refused`]: asking again will not
//!   help. A 5xx, a 429, a timeout or no network is [`BackendError::Network`].

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use doormat_model::BackendError;
use reqwest::Url;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};

/// How long the whole request may take, redirects included.
pub const UNSUBSCRIBE_TIMEOUT: Duration = Duration::from_secs(10);

/// How much of the answer is read before the connection is dropped.
pub const UNSUBSCRIBE_READ_LIMIT: usize = 16 * 1024;

/// How many redirects (to the same host) are followed.
const MAX_REDIRECTS: usize = 3;

/// What [`one_click_unsubscribe_with`] may reach. The default is the only
/// one the app uses; the other exists so tests can reach a sink on the
/// loopback address.
#[derive(Debug, Clone)]
pub struct UnsubscribePolicy {
    /// Plain `http:` and loopback addresses are allowed (tests only).
    loopback: bool,
    /// Names answered from here instead of DNS (tests only).
    hosts: Vec<(String, IpAddr)>,
    timeout: Duration,
}

impl Default for UnsubscribePolicy {
    fn default() -> Self {
        UnsubscribePolicy {
            loopback: false,
            hosts: Vec::new(),
            timeout: UNSUBSCRIBE_TIMEOUT,
        }
    }
}

impl UnsubscribePolicy {
    /// For tests: also allows `http:` and loopback addresses (still never
    /// an IP literal, a private or a link-local address).
    #[doc(hidden)]
    pub fn loopback_for_tests() -> Self {
        UnsubscribePolicy {
            loopback: true,
            ..Self::default()
        }
    }

    /// For tests: answers `name` with `ip` instead of asking DNS. The
    /// address is still checked like any other.
    #[doc(hidden)]
    pub fn with_host(mut self, name: &str, ip: IpAddr) -> Self {
        self.hosts.push((name.to_ascii_lowercase(), ip));
        self
    }

    /// For tests: another overall timeout.
    #[doc(hidden)]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    fn scheme_allowed(&self, scheme: &str) -> bool {
        scheme == "https" || (self.loopback && scheme == "http")
    }
}

/// An address the request refuses to connect to.
#[derive(Debug)]
struct NotPublic(String);

impl std::fmt::Display for NotPublic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotPublic {}

/// True for an address on the public internet: what an unsubscribe may
/// reach. Everything else (the owner's own machine and network, link-local
/// and shared address space, documentation, benchmarking, multicast and
/// reserved ranges, and IPv6 forms that embed one of those) is not.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => public_v4(v4),
        IpAddr::V6(v6) => public_v6(v6),
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0                                   // "this network", 0.0.0.0
        || a == 10                             // private
        || a == 127                            // loopback
        || (a == 100 && (64..128).contains(&b)) // shared (carrier-grade NAT)
        || (a == 169 && b == 254)              // link-local
        || (a == 172 && (16..32).contains(&b)) // private
        || (a == 192 && b == 0 && c == 0)      // IETF protocol assignments
        || (a == 192 && b == 0 && c == 2)      // documentation
        || (a == 192 && b == 88 && c == 99)    // 6to4 relay anycast
        || (a == 192 && b == 168)              // private
        || (a == 198 && (b == 18 || b == 19))  // benchmarking
        || (a == 198 && b == 51 && c == 100)   // documentation
        || (a == 203 && b == 0 && c == 113)    // documentation
        || a >= 224) // multicast, reserved, broadcast
}

fn public_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    // Forms that carry an IPv4 address: judged by it.
    if let Some(v4) = ip.to_ipv4_mapped() {
        return public_v4(v4);
    }
    if s[0] == 0x64 && s[1] == 0xff9b && s[2..6] == [0, 0, 0, 0] {
        // NAT64 (64:ff9b::/96).
        return public_v4(Ipv4Addr::new((s[6] >> 8) as u8, s[6] as u8, (s[7] >> 8) as u8, s[7] as u8));
    }
    if s[0] == 0x2002 {
        // 6to4 (2002::/16): the IPv4 address follows.
        return public_v4(Ipv4Addr::new((s[1] >> 8) as u8, s[1] as u8, (s[2] >> 8) as u8, s[2] as u8));
    }
    // Only global unicast (2000::/3) is public at all.
    if s[0] & 0xe000 != 0x2000 {
        return false;
    }
    let protocol = s[0] == 0x2001 && s[1] < 0x0200; // IETF protocol assignments, Teredo, ORCHID
    let documentation = (s[0] == 0x2001 && s[1] == 0x0db8) || s[0] == 0x3fff;
    !(protocol || documentation)
}

/// Resolves names for the unsubscribe client and refuses any that leads to
/// an address that is not public, before a connection is made.
struct PublicOnly {
    loopback: bool,
    hosts: Vec<(String, IpAddr)>,
}

fn allowed(ip: IpAddr, loopback: bool) -> bool {
    is_public(ip) || (loopback && ip.is_loopback())
}

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().trim_end_matches('.').to_ascii_lowercase();
        let fixed: Vec<IpAddr> = self.hosts.iter().filter(|(n, _)| *n == host).map(|(_, ip)| *ip).collect();
        let loopback = self.loopback;
        Box::pin(async move {
            let found: Vec<SocketAddr> = if fixed.is_empty() {
                tokio::net::lookup_host((host.as_str(), 0)).await?.collect()
            } else {
                fixed.into_iter().map(|ip| SocketAddr::new(ip, 0)).collect()
            };
            if found.is_empty() {
                return Err(format!("{host} has no address").into());
            }
            if let Some(bad) = found.iter().find(|a| !allowed(a.ip(), loopback)) {
                return Err(Box::new(NotPublic(format!("{host} leads to {}, which is not on the public internet", bad.ip()))) as _);
            }
            let addrs: Addrs = Box::new(found.into_iter());
            Ok(addrs)
        })
    }
}

/// The URL, if a one-click unsubscribe may be made to it under `policy`.
fn checked_url(url: &str, policy: &UnsubscribePolicy) -> Result<Url, BackendError> {
    let refuse = |why: &str| BackendError::Refused(format!("not a safe unsubscribe address: {why}"));
    let u = Url::parse(url.trim()).map_err(|_| refuse("it is not a URL"))?;
    if !policy.scheme_allowed(u.scheme()) {
        return Err(refuse("it is not https"));
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err(refuse("it carries a user name or password"));
    }
    match (u.host_str(), u.domain()) {
        (None, _) | (Some(""), _) => return Err(refuse("it has no host")),
        (Some(_), None) => return Err(refuse("its host is an IP address, not a name")),
        (Some(_), Some(_)) => {}
    }
    Ok(u)
}

/// True when `next` is somewhere a redirect from `first` may go.
fn same_site(first: &Url, next: &Url, policy: &UnsubscribePolicy) -> bool {
    policy.scheme_allowed(next.scheme())
        && next.domain().is_some()
        && next.username().is_empty()
        && next.password().is_none()
        && next.host_str().map(str::to_ascii_lowercase) == first.host_str().map(str::to_ascii_lowercase)
}

/// Whether a refusal of ours is somewhere in the error's sources.
fn refused_address(e: &(dyn std::error::Error + 'static)) -> Option<String> {
    let mut at: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(err) = at {
        if let Some(n) = err.downcast_ref::<NotPublic>() {
            return Some(n.0.clone());
        }
        at = err.source();
    }
    None
}

/// Makes a one-click unsubscribe (RFC 8058) to `url` under the default,
/// strict policy (see the module docs): an HTTPS `POST` of
/// `List-Unsubscribe=One-Click`, with no cookies and no credentials, to a
/// public address only, following redirects only to `https:` on the same
/// host, within 10 s. A 2xx is done; a 4xx, a redirect elsewhere or an
/// address that is not public is [`BackendError::Refused`] (retrying will
/// not help); anything else is [`BackendError::Network`].
pub async fn one_click_unsubscribe(url: &str) -> Result<(), BackendError> {
    one_click_unsubscribe_with(url, &UnsubscribePolicy::default()).await
}

/// [`one_click_unsubscribe`] under `policy`.
pub async fn one_click_unsubscribe_with(url: &str, policy: &UnsubscribePolicy) -> Result<(), BackendError> {
    let target = checked_url(url, policy)?;
    let first = target.clone();
    let redirects = policy.clone();
    let client = crate::client_builder()
        .timeout(policy.timeout)
        .connect_timeout(policy.timeout)
        .no_proxy()
        .referer(false)
        .https_only(!policy.loopback)
        .dns_resolver(Arc::new(PublicOnly {
            loopback: policy.loopback,
            hosts: policy.hosts.clone(),
        }))
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() > MAX_REDIRECTS {
                attempt.error("too many redirects")
            } else if same_site(&first, attempt.url(), &redirects) {
                attempt.follow()
            } else {
                attempt.error("it redirected to another site")
            }
        }))
        .build()
        .map_err(|e| BackendError::Network(format!("cannot make the HTTP client: {e}")))?;
    let sent = client
        .post(target)
        .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body("List-Unsubscribe=One-Click")
        .send()
        .await;
    let mut response = match sent {
        Ok(r) => r,
        Err(e) => {
            if let Some(why) = refused_address(&e) {
                return Err(BackendError::Refused(why));
            }
            if e.is_redirect() {
                return Err(BackendError::Refused("the unsubscribe page redirected to another site".into()));
            }
            return Err(crate::transport_error(e));
        }
    };
    let status = response.status();
    // Read a little of the answer and drop the rest unread.
    let mut read = 0usize;
    while read < UNSUBSCRIBE_READ_LIMIT {
        match response.chunk().await {
            Ok(Some(c)) => read += c.len(),
            _ => break,
        }
    }
    drop(response);
    if status.is_success() {
        Ok(())
    } else if status.as_u16() == 429 || status.is_server_error() {
        Err(BackendError::Network(format!("the unsubscribe page answered {status}")))
    } else {
        Err(BackendError::Refused(format!("the unsubscribe page answered {status}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_addresses_pass() {
        let no = [
            "0.0.0.0", "10.1.2.3", "127.0.0.1", "100.64.0.1", "169.254.169.254", "172.16.0.1", "172.31.255.255",
            "192.0.0.8", "192.0.2.1", "192.168.1.1", "198.18.0.1", "198.51.100.1", "203.0.113.9", "224.0.0.1",
            "240.0.0.1", "255.255.255.255", "::", "::1", "fc00::1", "fd12::1", "fe80::1", "ff02::1", "::ffff:127.0.0.1",
            "::ffff:10.0.0.1", "64:ff9b::7f00:1", "2002:c0a8:101::1", "2001:db8::1", "2001::1", "fec0::1", "100::1",
        ];
        for a in no {
            assert!(!is_public(a.parse().unwrap()), "{a} must not count as public");
        }
        let yes = ["1.1.1.1", "8.8.8.8", "172.32.0.1", "100.128.0.1", "2a00:1450:4001::1", "::ffff:8.8.8.8", "64:ff9b::808:808"];
        for a in yes {
            assert!(is_public(a.parse().unwrap()), "{a} is public");
        }
    }

    #[test]
    fn urls_are_checked_before_anything_connects() {
        let p = UnsubscribePolicy::default();
        for bad in [
            "http://shop.example/u",
            "mailto:u@shop.example",
            "https://127.0.0.1/u",
            "https://[::1]/u",
            "https://10.0.0.1/u",
            "https://user:pw@shop.example/u",
            "not a url",
        ] {
            assert!(matches!(checked_url(bad, &p), Err(BackendError::Refused(_))), "{bad}");
        }
        assert!(checked_url("https://shop.example/u?id=1", &p).is_ok());
        assert!(checked_url("http://sink.test:8080/u", &UnsubscribePolicy::loopback_for_tests()).is_ok());
    }
}
