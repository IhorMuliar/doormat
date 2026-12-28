//! What the sync has been doing since the process started: a few counters
//! the Mac app writes into its hourly health line, and [`log`], the one way
//! the core reports a failure's full reason.
//!
//! `log` writes to standard error, which the Mac app points at
//! `~/Library/Logs/Doormat/errors.log` (launched from the Finder it would
//! be `/dev/null`). Every line carries the time (UTC), and every word with
//! an `@` is replaced, so no address, the owner's or a correspondent's,
//! ends up in the file; name an account by its id.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{SystemTime, UNIX_EPOCH};

use doormat_net::civil::civil_from_days;

/// The longest reason kept: a server's answer can be a whole page.
const LONGEST: usize = 400;

static PASSES: AtomicU64 = AtomicU64::new(0);
static FAILED_PASSES: AtomicU64 = AtomicU64::new(0);
static PUSH_CONNECTS: AtomicU64 = AtomicU64::new(0);
static PUSH_LOSSES: AtomicU64 = AtomicU64::new(0);
static NETWORK_CHANGES: AtomicU64 = AtomicU64::new(0);
static ERRORS: AtomicU64 = AtomicU64::new(0);

/// Counts since the process started.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HealthCounters {
    /// Sync passes finished, full ones and those of one account.
    pub passes: u64,
    /// Of those, passes in which an account (or the pass itself) failed.
    pub failed_passes: u64,
    /// Push connections opened.
    pub push_connects: u64,
    /// Push connections lost, refused or given up on.
    pub push_losses: u64,
    /// Network changes the system reported.
    pub network_changes: u64,
    /// Lines [`log`] wrote.
    pub errors: u64,
}

/// The counters now.
pub fn counters() -> HealthCounters {
    HealthCounters {
        passes: PASSES.load(Relaxed),
        failed_passes: FAILED_PASSES.load(Relaxed),
        push_connects: PUSH_CONNECTS.load(Relaxed),
        push_losses: PUSH_LOSSES.load(Relaxed),
        network_changes: NETWORK_CHANGES.load(Relaxed),
        errors: ERRORS.load(Relaxed),
    }
}

pub(crate) fn pass(failed: bool) {
    PASSES.fetch_add(1, Relaxed);
    if failed {
        FAILED_PASSES.fetch_add(1, Relaxed);
    }
}

pub(crate) fn push_connected() {
    PUSH_CONNECTS.fetch_add(1, Relaxed);
}

pub(crate) fn push_lost() {
    PUSH_LOSSES.fetch_add(1, Relaxed);
}

pub(crate) fn network_changed() {
    NETWORK_CHANGES.fetch_add(1, Relaxed);
}

/// Writes one failure's reason to standard error (see the module docs).
pub fn log(detail: &str) {
    ERRORS.fetch_add(1, Relaxed);
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    eprintln!("{} doormat: {}", stamp(secs), clean(detail));
}

/// `2026-12-28T07:15:02Z`.
fn stamp(secs: u64) -> String {
    let (y, m, d) = civil_from_days((secs / 86_400) as i64);
    let s = secs % 86_400;
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", s / 3600, s / 60 % 60, s % 60)
}

/// One line, addresses replaced, cut at [`LONGEST`] characters.
fn clean(detail: &str) -> String {
    let words: Vec<&str> = detail
        .split_whitespace()
        .map(|w| if w.contains('@') { "<address>" } else { w })
        .collect();
    words.join(" ").chars().take(LONGEST).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_is_one_short_line_without_addresses() {
        assert_eq!(
            clean("account 2: 550 <ann@example.org>\r\n  no such user, says me@example.com:"),
            "account 2: 550 <address> no such user, says <address>"
        );
        assert_eq!(clean(&"é".repeat(1000)).chars().count(), LONGEST);
    }

    #[test]
    fn the_time_is_utc() {
        assert_eq!(stamp(1_798_434_902), "2026-12-28T05:15:02Z");
        assert_eq!(stamp(0), "1970-01-01T00:00:00Z");
    }
}
