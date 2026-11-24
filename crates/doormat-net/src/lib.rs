//! What Doormat's HTTP backends share, so the JMAP and Gmail crates do not
//! each carry a copy:
//!
//! - [`client_builder`]: the `reqwest` settings every backend starts from
//!   (user agent, connect timeout), on the workspace's one HTTP stack
//!   (rustls with the platform verifier, HTTP/2).
//! - [`transport_error`]: a failure before a usable response, as a
//!   [`BackendError`].
//! - [`join_all`] and [`join_bounded`]: running futures side by side without
//!   the `futures` crate.
//! - [`civil`]: converting between calendar dates and Unix days, which both
//!   the JMAP dates (RFC 3339) and mail `Date` headers (RFC 5322) need.
//! - [`one_click_unsubscribe`]: the junk list's unsubscribe request, which
//!   reaches only public HTTPS hosts (see its module).

use std::future::Future;
use std::pin::Pin;
use std::task::Poll;
use std::time::Duration;

use doormat_model::BackendError;

mod unsubscribe;

pub use unsubscribe::{
    UNSUBSCRIBE_READ_LIMIT, UNSUBSCRIBE_TIMEOUT, UnsubscribePolicy, is_public, one_click_unsubscribe,
    one_click_unsubscribe_with,
};

/// How long a TCP and TLS connection may take to open.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// The user agent every request carries.
pub const USER_AGENT: &str = concat!("doormat/", env!("CARGO_PKG_VERSION"));

/// A `reqwest` client builder with the settings every Doormat backend uses:
/// the user agent and the connect timeout. Each backend adds its own
/// timeouts and redirect policy.
pub fn client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .user_agent(USER_AGENT)
}

/// Maps a reqwest failure: anything before a usable response is a network
/// problem the caller may retry; a body that cannot be decoded is the
/// server's.
pub fn transport_error(e: reqwest::Error) -> BackendError {
    if e.is_decode() {
        BackendError::Protocol(e.to_string())
    } else {
        BackendError::Network(e.to_string())
    }
}

/// The `authserv-id` of an `Authentication-Results` value (RFC 8601
/// section 2.2): who wrote it, such as `mx.google.com`. Comments and
/// white space before it, and a version after it, are skipped; `None`
/// when there is none.
pub fn authserv_id(value: &str) -> Option<String> {
    let mut rest = value.trim_start();
    // Leading comments, possibly nested.
    while rest.starts_with('(') {
        let mut depth = 0usize;
        let mut end = None;
        for (i, c) in rest.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(i + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
        rest = rest[end?..].trim_start();
    }
    let id: String = if let Some(quoted) = rest.strip_prefix('"') {
        quoted.split('"').next()?.to_owned()
    } else {
        rest.split(|c: char| c == ';' || c == '(' || c.is_whitespace()).next()?.to_owned()
    };
    let id = id.trim().trim_end_matches('.').to_ascii_lowercase();
    (!id.is_empty()).then_some(id)
}

/// Of a message's `Authentication-Results` values, topmost first, the
/// topmost one written by one of `trusted` (authserv-ids, compared without
/// case): the receiving server's own verdict. A sender can put any such
/// header into its mail, so one from anyone else is never used; `None`
/// when no trusted one is there. The value comes back unfolded and
/// trimmed.
pub fn trusted_authentication_results<'a>(
    values: impl IntoIterator<Item = &'a str>,
    trusted: &[&str],
) -> Option<String> {
    values
        .into_iter()
        .find(|v| authserv_id(v).is_some_and(|id| trusted.iter().any(|t| t.trim_end_matches('.').eq_ignore_ascii_case(&id))))
        .map(|v| v.replace("\r\n", "").replace(['\r', '\n'], "").trim().to_owned())
}

/// The host a `Received` line says received the message: its `by` clause
/// (RFC 5321 section 4.4), lower-cased, a trailing dot dropped. Comments,
/// where a `from` clause keeps the sender's own words (`(helo by
/// bank.example)`), are skipped, and only the first `by` outside them
/// counts. `None` when there is none.
pub fn received_by(value: &str) -> Option<String> {
    // The value up to its date, comments removed (nested, with escapes).
    let clauses = value.rsplit_once(';').map_or(value, |(c, _)| c);
    let mut plain = String::with_capacity(clauses.len());
    let (mut depth, mut escaped) = (0usize, false);
    for c in clauses.chars().take(4096) {
        match c {
            _ if escaped => escaped = false,
            '\\' if depth > 0 => escaped = true,
            '(' => depth += 1,
            ')' if depth > 0 => {
                depth -= 1;
                plain.push(' ');
            }
            _ if depth > 0 => {}
            c => plain.push(c),
        }
    }
    if depth > 0 {
        return None;
    }
    let mut words = plain.split_whitespace();
    while let Some(w) = words.next() {
        if w.eq_ignore_ascii_case("from") {
            // The sender's name for itself is never the `by`.
            words.next();
        } else if w.eq_ignore_ascii_case("by") {
            let host = words.next()?.trim_end_matches('.').to_ascii_lowercase();
            return (!host.is_empty()).then_some(host);
        }
    }
    None
}

/// Every instance of one header, topmost first, as one stored value: each
/// unfolded (no CR or LF left in it) and trimmed, joined by `\n`, so a
/// reader can tell one header from several (`doormat_text::junk` offers no
/// unsubscribe when `List-Unsubscribe` or `List-Unsubscribe-Post` appears
/// more than once). An empty instance is still an instance and is kept, as
/// an empty line: a second header that says nothing is still a second
/// header. `None` only when the header does not appear at all.
pub fn header_instances<'a>(values: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let all: Vec<String> = values
        .into_iter()
        .map(|v| v.replace(['\r', '\n'], "").trim().to_owned())
        .collect();
    (!all.is_empty()).then(|| all.join("\n"))
}

/// Polls every future to completion concurrently, keeping their order.
/// A few lines instead of the `futures` crate.
pub async fn join_all<F: Future>(futures: impl IntoIterator<Item = F>) -> Vec<F::Output> {
    let mut pending: Vec<Pin<Box<F>>> = futures.into_iter().map(Box::pin).collect();
    let mut done: Vec<Option<F::Output>> = pending.iter().map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut all = true;
        for (fut, slot) in pending.iter_mut().zip(done.iter_mut()) {
            if slot.is_none() {
                match fut.as_mut().poll(cx) {
                    Poll::Ready(v) => *slot = Some(v),
                    Poll::Pending => all = false,
                }
            }
        }
        if all { Poll::Ready(()) } else { Poll::Pending }
    })
    .await;
    done.into_iter().flatten().collect()
}

/// Like [`join_all`], with at most `limit` futures running at once: the
/// next one starts as soon as one finishes. Results keep the input order.
/// For servers that limit concurrent requests per user (Gmail).
pub async fn join_bounded<F: Future>(futures: impl IntoIterator<Item = F>, limit: usize) -> Vec<F::Output> {
    let limit = limit.max(1);
    let mut waiting = futures.into_iter().enumerate();
    let mut running: Vec<(usize, Pin<Box<F>>)> = Vec::new();
    let mut done: Vec<(usize, F::Output)> = Vec::new();
    std::future::poll_fn(|cx| {
        loop {
            while running.len() < limit {
                match waiting.next() {
                    Some((i, f)) => running.push((i, Box::pin(f))),
                    None => break,
                }
            }
            if running.is_empty() {
                return Poll::Ready(());
            }
            let before = running.len();
            let mut i = 0;
            while i < running.len() {
                if let Poll::Ready(v) = running[i].1.as_mut().poll(cx) {
                    let (index, _) = running.swap_remove(i);
                    done.push((index, v));
                } else {
                    i += 1;
                }
            }
            // Nothing finished: wait to be woken. Something did: start the
            // next ones and poll them at once.
            if running.len() == before {
                return Poll::Pending;
            }
        }
    })
    .await;
    done.sort_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, v)| v).collect()
}

/// Calendar arithmetic on the proleptic Gregorian calendar, after Howard
/// Hinnant's algorithms (<https://howardhinnant.github.io/date_algorithms.html>).
/// Hand-written because the backends need exactly these two conversions and a
/// date library would be the largest dependency in either crate.
pub mod civil {
    /// Days since 1970-01-01 for the date `y-m-d` (`m` 1..=12, `d` 1..=31).
    pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
        let y = if m <= 2 { y - 1 } else { y };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let mp = (m + 9) % 12;
        let doy = (153 * mp + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    /// The date `(y, m, d)` of the day `z` days after 1970-01-01.
    pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
        let z = z + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = yoe + era * 400 + i64::from(m <= 2);
        (y, m, d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn join_all_keeps_order() {
        let out = join_all((0..5).map(|i| async move {
            tokio::task::yield_now().await;
            i * 2
        }))
        .await;
        assert_eq!(out, vec![0, 2, 4, 6, 8]);
    }

    #[tokio::test]
    async fn join_bounded_keeps_order_and_the_limit() {
        let running = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        let out = join_bounded(
            (0..20u64).map(|i| {
                let (running, most) = (running.clone(), most.clone());
                async move {
                    let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                    most.fetch_max(now, Ordering::SeqCst);
                    // Later ones finish first, so order is really restored.
                    tokio::time::sleep(Duration::from_millis(20 - i)).await;
                    running.fetch_sub(1, Ordering::SeqCst);
                    i
                }
            }),
            3,
        )
        .await;
        assert_eq!(out, (0..20).collect::<Vec<_>>());
        assert_eq!(most.load(Ordering::SeqCst), 3);
        assert!(join_bounded(std::iter::empty::<std::future::Ready<()>>(), 3).await.is_empty());
    }

    #[test]
    fn received_lines_name_who_received_them() {
        let own = "from client.doormat.test (unknown [192.168.117.1])\r\n\tby mail.doormat.test (Stalwart SMTP) with ESMTPS id 1; Tue, 24 Nov 2026 18:00:30 +0200";
        assert_eq!(received_by(own).as_deref(), Some("mail.doormat.test"));
        assert_eq!(received_by("by MAIL.Doormat.Test. with LMTP; 1 Jan 2026").as_deref(), Some("mail.doormat.test"));
        // The sender's words inside a comment are not the by clause.
        let forged = "from evil (helo by bank.example) by mail.doormat.test with ESMTP id forged";
        assert_eq!(received_by(forged).as_deref(), Some("mail.doormat.test"));
        assert_eq!(received_by("from by by x.example").as_deref(), Some("x.example"));
        assert_eq!(received_by("from x (by y.example; nested (by z)) with SMTP; date").as_deref(), None);
        assert_eq!(received_by("from x (unclosed by y.example"), None);
        assert_eq!(received_by("from a.example with SMTP"), None);
    }

    #[test]
    fn several_instances_of_a_header_stay_apart() {
        assert_eq!(header_instances(Vec::<&str>::new()), None);
        assert_eq!(header_instances([" <https://a.example/u>,\r\n <mailto:u@a.example> "]).as_deref(),
            Some("<https://a.example/u>, <mailto:u@a.example>"));
        assert_eq!(header_instances(["<https://a.example/u>", "<https://b.example/u>"]).as_deref(),
            Some("<https://a.example/u>\n<https://b.example/u>"));
        // An empty instance counts: it is kept as an empty line.
        assert_eq!(header_instances(["List-Unsubscribe=One-Click", " \r\n"]).as_deref(), Some("List-Unsubscribe=One-Click\n"));
        assert_eq!(header_instances(["", "<https://a.example/u>"]).as_deref(), Some("\n<https://a.example/u>"));
        assert_eq!(header_instances([""]).as_deref(), Some(""));
    }

    #[test]
    fn authserv_ids_are_read_past_comments_and_versions() {
        assert_eq!(authserv_id("mx.google.com;\r\n       dkim=pass").as_deref(), Some("mx.google.com"));
        assert_eq!(authserv_id(" (comment (nested)) MX.Google.com 1; spf=pass").as_deref(), Some("mx.google.com"));
        assert_eq!(authserv_id("\"mail.doormat.test\"; none").as_deref(), Some("mail.doormat.test"));
        assert_eq!(authserv_id("   ;dkim=pass"), None);
        assert_eq!(authserv_id("(unclosed"), None);
        let values = ["forged.example; dkim=pass", "mx.google.com;\r\n dkim=pass header.d=a.example", "mx.google.com; dkim=fail"];
        assert_eq!(
            trusted_authentication_results(values, &["mx.google.com"]).as_deref(),
            Some("mx.google.com; dkim=pass header.d=a.example")
        );
        assert_eq!(trusted_authentication_results(["mx.google.com.evil; dkim=pass"], &["mx.google.com"]), None);
        assert_eq!(trusted_authentication_results(Vec::<&str>::new(), &["mx.google.com"]), None);
    }

    #[test]
    fn civil_round_trips() {
        assert_eq!(civil::days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil::days_from_civil(2000, 2, 29), 11_016);
        for z in [-719_468, -1, 0, 11_016, 20_780, 2_932_896] {
            let (y, m, d) = civil::civil_from_days(z);
            assert_eq!(civil::days_from_civil(y, m, d), z);
        }
    }
}
