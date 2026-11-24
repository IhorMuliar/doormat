//! Spending the Gmail API's per-user quota at a steady rate instead of
//! running into it.
//!
//! Google meters each user of a Cloud project in quota units per minute
//! (6,000 at the time of writing), and each method has a price
//! (`messages.get` in `full` format 60 units, `messages.list` 5,
//! `history.list` 2, `messages.modify` 5, `messages.send` 100,
//! `settings.sendAs.list` 1). Going over brings 403 or 429
//! answers and backoff, so every request first takes its units from this
//! bucket: it holds up to a small burst and refills continuously. A request
//! that would overdraw it waits in turn (callers queue by reserving, so a
//! big request cannot be starved by small ones).
//!
//! In any 60 seconds a token bucket hands out at most its burst plus a
//! minute of refill, so the refill rate is the budget less the burst: no
//! minute, the first included, ever spends more than the budget (5,700
//! units by default, under Google's 6,000).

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
    pub const MESSAGES_SEND: u32 = 100;
    pub const SEND_AS_LIST: u32 = 1;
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
    /// A bucket that spends at most `per_minute` units in any minute: it
    /// holds a twentieth of that (at least one full fetch), full at the
    /// start, and refills at the rest, so burst plus a minute's refill is
    /// the budget.
    pub(crate) fn new(per_minute: u32) -> Self {
        // One full fetch must fit in the burst, and something must be left
        // to refill with.
        let per_minute = f64::from(per_minute.max(2 * cost::MESSAGES_GET_FULL));
        let burst = (per_minute / 20.0).max(f64::from(cost::MESSAGES_GET_FULL));
        Bucket {
            state: Mutex::new(State {
                units: burst,
                at: Instant::now(),
            }),
            rate: (per_minute - burst) / 60.0,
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
        // 1,200 a minute: a burst of 60 and 19 a second after it.
        let b = Bucket::new(1_200);
        let start = tokio::time::Instant::now();
        b.take(60).await;
        assert!(start.elapsed() < Duration::from_millis(1));
        b.take(57).await;
        let t = start.elapsed().as_secs_f64();
        assert!((2.9..3.1).contains(&t), "{t}");
        // Two more callers queue behind each other.
        b.take(19).await;
        b.take(19).await;
        let t = start.elapsed().as_secs_f64();
        assert!((4.9..5.1).contains(&t), "{t}");
    }

    #[tokio::test(start_paused = true)]
    async fn no_minute_spends_more_than_the_budget() {
        // Takers as greedy as can be: in the first minute (burst included)
        // and in every minute after, at most the budget is handed out.
        let b = Bucket::new(DEFAULT_PER_MINUTE);
        let start = tokio::time::Instant::now();
        let mut spent: Vec<(f64, u32)> = Vec::new();
        while start.elapsed() < Duration::from_secs(180) {
            b.take(cost::MESSAGES_GET_FULL).await;
            spent.push((start.elapsed().as_secs_f64(), cost::MESSAGES_GET_FULL));
        }
        for from in (0..120).map(f64::from) {
            let in_minute: u32 = spent.iter().filter(|(t, _)| *t >= from && *t < from + 60.0).map(|(_, u)| u).sum();
            assert!(in_minute <= DEFAULT_PER_MINUTE, "{in_minute} units in the minute from {from} s");
        }
    }

    #[test]
    fn default_budget_is_under_the_limit() {
        assert_eq!(DEFAULT_PER_MINUTE, 5_700);
        const { assert!(DEFAULT_PER_MINUTE <= USER_LIMIT_PER_MINUTE) };
    }
}
