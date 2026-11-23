//! Spending the Gmail API's per-user quota at a steady rate instead of
//! running into it.
//!
//! Google meters each user of a Cloud project in quota units per minute
//! (6,000 at the time of writing), and each method has a price
//! (`messages.get` in `full` format 60 units, `messages.list` 5,
//! `history.list` 2, `messages.modify` 5). Going over brings 403 or 429
//! answers and backoff, so every request first takes its units from this
//! bucket: it holds up to a burst and refills continuously at the budget's
//! rate. A request that would overdraw it waits in turn (callers queue by
//! reserving, so a big request cannot be starved by small ones).

use std::time::Duration;

use tokio::sync::Mutex;
use tokio::time::Instant;

/// The documented per-user limit, in units per minute.
pub const USER_LIMIT_PER_MINUTE: u32 = 6_000;

/// What the backend spends by default: 95% of the limit, leaving room for
/// clock differences between this Mac and Google's meter.
pub const DEFAULT_PER_MINUTE: u32 = USER_LIMIT_PER_MINUTE / 20 * 19;

/// What each call costs, from the usage limits page.
pub(crate) mod cost {
    pub const GET_PROFILE: u32 = 1;
    pub const LABELS_LIST: u32 = 1;
    pub const HISTORY_LIST: u32 = 2;
    pub const MESSAGES_LIST: u32 = 5;
    pub const MESSAGES_GET_FULL: u32 = 60;
    pub const ATTACHMENTS_GET: u32 = 20;
    pub const MESSAGES_MODIFY: u32 = 5;
    pub const MESSAGES_TRASH: u32 = 20;
    pub const MESSAGES_UNTRASH: u32 = 5;
}

/// A token bucket in quota units.
#[derive(Debug)]
pub(crate) struct Bucket {
    state: Mutex<State>,
    /// Units per second.
    rate: f64,
    /// The most units held at once.
    burst: f64,
}

#[derive(Debug)]
struct State {
    /// May go below zero: units reserved by callers still waiting.
    units: f64,
    at: Instant,
}

impl Bucket {
    /// A bucket refilling at `per_minute` units a minute, holding at most
    /// a fifth of a minute's worth, full at the start.
    pub(crate) fn new(per_minute: u32) -> Self {
        let per_minute = f64::from(per_minute.max(1));
        let burst = (per_minute / 5.0).max(f64::from(cost::MESSAGES_GET_FULL));
        Bucket {
            state: Mutex::new(State {
                units: burst,
                at: Instant::now(),
            }),
            rate: per_minute / 60.0,
            burst,
        }
    }

    /// Takes `units`, waiting until the bucket has them.
    pub(crate) async fn take(&self, units: u32) {
        let wait = {
            let mut s = self.state.lock().await;
            let now = Instant::now();
            let refill = now.duration_since(s.at).as_secs_f64() * self.rate;
            s.units = (s.units + refill).min(self.burst);
            s.at = now;
            s.units -= f64::from(units);
            if s.units >= 0.0 {
                Duration::ZERO
            } else {
                Duration::from_secs_f64(-s.units / self.rate)
            }
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_burst_then_the_budgets_rate() {
        // 600 a minute is 10 a second, with a burst of 120.
        let b = Bucket::new(600);
        let start = tokio::time::Instant::now();
        b.take(120).await;
        assert!(start.elapsed() < Duration::from_millis(1));
        b.take(60).await;
        let t = start.elapsed().as_secs_f64();
        assert!((5.9..6.1).contains(&t), "{t}");
        // Two more callers queue behind each other.
        b.take(10).await;
        b.take(10).await;
        let t = start.elapsed().as_secs_f64();
        assert!((7.9..8.1).contains(&t), "{t}");
    }

    #[test]
    fn default_budget_is_under_the_limit() {
        assert_eq!(DEFAULT_PER_MINUTE, 5_700);
    }
}
