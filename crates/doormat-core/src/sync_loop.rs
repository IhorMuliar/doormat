//! [`SyncLoop`]: the background thread that keeps a database in sync, for
//! the Mac app now and the iPhone app and the relay later.
//!
//! One thread owns a [`Syncer`] (its own connection, the runtime, the
//! backends). It runs a full pass at once, then one every
//! [`LoopOptions::interval`], and whenever it is woken:
//! [`SyncWaker::sync_now`] asks for a full pass, [`SyncWaker::flush_soon`]
//! (after a local action) for a push of queued actions only, so a put-away
//! reaches the server within a round trip without a pull behind it.
//!
//! Between jobs the thread sleeps on a condition variable with a deadline:
//! no polling, no timer thread, 0% CPU. It tells its [`SyncObserver`] when a
//! job changed what a list shows ([`SyncObserver::changed`], never after a
//! job that changed nothing) and when its [`SyncState`] moves between busy,
//! idle and failing ([`SyncObserver::state`]).
//!
//! - **Another process syncing** (the CLI holds the single-syncer lock):
//!   the job is kept and tried again every [`LoopOptions::busy_retry`],
//!   reported as busy, since a sync of this database is in fact running.
//! - **Errors** (offline, a refused password): reported in the state; the
//!   next timed pass waits twice as long after each failed one in a row, up
//!   to [`LoopOptions::max_backoff`]. A wake still runs at once. Nothing
//!   ends the thread but [`SyncLoop::stop`].
//! - **Stale text** (a new converter): reconverted on this thread before
//!   the first pass, never on the caller's.
//! - **Stopping** cancels the network wait in progress (the engine makes
//!   dropping a step safe) and joins the thread.

use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use crate::facade::{CoreError, CoreResult};
use crate::local::lock;
use crate::syncer::{Cancel, Connector, Syncer};

/// How the sync is doing, as the window shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncState {
    /// A sync or flush of this database is running (here, or in another
    /// process this loop is waiting for).
    pub busy: bool,
    /// When a full pass last finished with every account in order.
    pub last_success: Option<SystemTime>,
    /// Why the last job failed, one `address: reason` per failing account;
    /// `None` once a full pass succeeds again.
    pub error: Option<String>,
}

/// Who hears from the loop. Called on the loop's thread; an implementation
/// hands the news to its own thread and returns.
pub trait SyncObserver: Send + Sync {
    /// A pass or flush changed what a list (or a search) would show.
    fn changed(&self);
    /// The state moved: a job started or ended, or its error changed.
    fn state(&self, state: &SyncState);
}

/// The loop's timing.
#[derive(Debug, Clone)]
pub struct LoopOptions {
    /// Time between the end of one full pass and the start of the next.
    pub interval: Duration,
    /// While another process holds the sync lock, how often to try again.
    pub busy_retry: Duration,
    /// The longest wait for the next timed pass after failures (never less
    /// than `interval`).
    pub max_backoff: Duration,
}

impl Default for LoopOptions {
    fn default() -> Self {
        LoopOptions {
            interval: Duration::from_secs(60),
            busy_retry: Duration::from_secs(1),
            max_backoff: Duration::from_secs(15 * 60),
        }
    }
}

impl LoopOptions {
    /// The wait before the next timed pass after `failures` failed passes
    /// in a row: the interval, doubled for each failure after the first,
    /// capped at `max_backoff`.
    pub fn backoff(&self, failures: u32) -> Duration {
        let cap = self.max_backoff.max(self.interval);
        let factor = 1u32 << failures.saturating_sub(1).min(16);
        self.interval.saturating_mul(factor).min(cap)
    }
}

/// What the thread has been asked to do.
#[derive(Debug, Default)]
struct Wake {
    pass: bool,
    flush: bool,
    stop: bool,
}

struct Shared {
    wake: Mutex<Wake>,
    cv: Condvar,
    cancel: Arc<Cancel>,
}

/// A handle that wakes a running loop. Cheap to clone and to call from any
/// thread: it sets a flag and signals, and never waits for the loop.
#[derive(Clone)]
pub struct SyncWaker {
    shared: Arc<Shared>,
}

impl SyncWaker {
    /// Asks for a full pass now (after the one running, if any).
    pub fn sync_now(&self) {
        lock(&self.shared.wake).pass = true;
        self.shared.cv.notify_one();
    }

    /// Asks for queued actions to be sent now: call it after a local action.
    pub fn flush_soon(&self) {
        lock(&self.shared.wake).flush = true;
        self.shared.cv.notify_one();
    }
}

/// The running loop. Dropping it stops it, like [`stop`](SyncLoop::stop).
pub struct SyncLoop {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl SyncLoop {
    /// Starts the loop's thread with `syncer`, which it owns from now on.
    /// The first full pass starts at once.
    pub fn start<C: Connector>(
        mut syncer: Syncer<C>,
        observer: Arc<dyn SyncObserver>,
        options: LoopOptions,
    ) -> CoreResult<Self> {
        let cancel = Arc::new(Cancel::new());
        syncer.set_cancel(cancel.clone());
        let shared = Arc::new(Shared {
            wake: Mutex::new(Wake::default()),
            cv: Condvar::new(),
            cancel,
        });
        let theirs = shared.clone();
        let thread = std::thread::Builder::new()
            .name("doormat-sync".into())
            .spawn(move || run(syncer, observer.as_ref(), &theirs, &options))
            .map_err(CoreError::Runtime)?;
        Ok(SyncLoop {
            shared,
            thread: Some(thread),
        })
    }

    /// A handle to wake this loop from other threads.
    pub fn waker(&self) -> SyncWaker {
        SyncWaker {
            shared: self.shared.clone(),
        }
    }

    /// Asks for a full pass now.
    pub fn sync_now(&self) {
        self.waker().sync_now();
    }

    /// Asks for queued actions to be sent now.
    pub fn flush_soon(&self) {
        self.waker().flush_soon();
    }

    /// Ends the loop: cancels the network wait in progress, if any, and
    /// waits for the thread to finish. What the current job had committed
    /// stays; the rest is done by the next pass after a restart.
    pub fn stop(mut self) {
        self.shut_down();
    }

    fn shut_down(&mut self) {
        lock(&self.shared.wake).stop = true;
        self.shared.cancel.cancel();
        self.shared.cv.notify_all();
        if let Some(t) = self.thread.take() {
            // A panic on the loop's thread has already been reported there.
            let _ = t.join();
        }
    }
}

impl Drop for SyncLoop {
    fn drop(&mut self) {
        self.shut_down();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Job {
    Pass,
    Flush,
}

/// Tells the observer about state changes, once each.
struct Reporter<'a> {
    observer: &'a dyn SyncObserver,
    state: SyncState,
}

impl Reporter<'_> {
    fn set(&mut self, state: SyncState) {
        if state != self.state {
            self.state = state;
            self.observer.state(&self.state);
        }
    }

    fn busy(&mut self, busy: bool) {
        let state = SyncState {
            busy,
            ..self.state.clone()
        };
        self.set(state);
    }
}

/// Waits until there is a job, or `None` when the loop is to stop. A
/// requested job waits for `blocked_until` (another process's sync); a
/// timed pass waits for `next_pass`.
fn next_job(shared: &Shared, next_pass: Instant, blocked_until: Option<Instant>) -> Option<Job> {
    let mut wake = lock(&shared.wake);
    loop {
        if wake.stop {
            return None;
        }
        let now = Instant::now();
        let blocked = blocked_until.filter(|t| *t > now);
        if blocked.is_none() {
            if wake.pass || now >= next_pass {
                wake.pass = false;
                // A pass pushes queued actions first.
                wake.flush = false;
                return Some(Job::Pass);
            }
            if wake.flush {
                wake.flush = false;
                return Some(Job::Flush);
            }
        }
        let until = blocked.unwrap_or(next_pass);
        wake = shared
            .cv
            .wait_timeout(wake, until.saturating_duration_since(now))
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
}

/// `address: reason` for each failing account, or `None` if none failed.
fn failures(outcomes: &[crate::SyncOutcome]) -> Option<String> {
    let failed: Vec<String> = outcomes
        .iter()
        .filter_map(|o| o.result.as_ref().err().map(|e| (o, e)))
        .map(|(o, e)| {
            // Some reasons name the account already ("x@y: no server URL").
            if e.message.starts_with(&o.address) {
                e.message.clone()
            } else {
                format!("{}: {}", o.address, e.message)
            }
        })
        .collect();
    (!failed.is_empty()).then(|| failed.join("; "))
}

/// The loop's thread.
fn run<C: Connector>(mut syncer: Syncer<C>, observer: &dyn SyncObserver, shared: &Shared, options: &LoopOptions) {
    let mut report = Reporter {
        observer,
        state: SyncState::default(),
    };
    let mut failed_passes: u32 = 0;
    let mut next_pass = Instant::now();
    let mut blocked_until = None;
    let mut text_checked = false;
    while let Some(job) = next_job(shared, next_pass, blocked_until) {
        blocked_until = None;
        report.busy(true);
        let result = match job {
            Job::Pass => {
                let reconverted = if text_checked {
                    Ok(())
                } else {
                    reconvert_if_stale(&mut syncer).inspect(|()| text_checked = true)
                };
                reconverted.and_then(|()| syncer.sync())
            }
            Job::Flush => syncer.flush(),
        };
        // Whatever the outcome, committed pages may have changed the lists.
        if syncer.take_list_changes().unwrap_or(false) {
            observer.changed();
        }
        let now = Instant::now();
        let mut state = SyncState {
            busy: false,
            ..report.state.clone()
        };
        match result {
            Err(CoreError::Stopped) => return,
            Err(CoreError::Busy) => {
                // Keep the job and stay busy: someone else is syncing.
                let mut wake = lock(&shared.wake);
                match job {
                    Job::Pass => wake.pass = true,
                    Job::Flush => wake.flush = true,
                }
                blocked_until = Some(now + options.busy_retry);
                continue;
            }
            Err(e) => {
                state.error = Some(e.to_string());
                if job == Job::Pass {
                    failed_passes += 1;
                    next_pass = now + options.backoff(failed_passes);
                }
            }
            Ok(outcomes) => match (job, failures(&outcomes)) {
                (Job::Pass, None) => {
                    failed_passes = 0;
                    state.error = None;
                    state.last_success = Some(SystemTime::now());
                    next_pass = now + options.interval;
                }
                (Job::Pass, Some(why)) => {
                    failed_passes += 1;
                    state.error = Some(why);
                    next_pass = now + options.backoff(failed_passes);
                }
                // A flush covers only accounts with queued actions; only a
                // full pass clears an error.
                (Job::Flush, Some(why)) => state.error = Some(why),
                (Job::Flush, None) => {}
            },
        }
        report.set(state);
    }
}

/// Rebuilds the stored text first if this build's converter is newer than
/// the one that made it.
fn reconvert_if_stale<C: Connector>(syncer: &mut Syncer<C>) -> CoreResult<()> {
    if syncer.text_is_stale()? {
        syncer.reconvert(false)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_from_the_interval_up_to_the_cap() {
        let o = LoopOptions::default();
        let secs: Vec<u64> = (1..=7).map(|n| o.backoff(n).as_secs()).collect();
        assert_eq!(secs, [60, 120, 240, 480, 900, 900, 900]);
        assert_eq!(o.backoff(1000).as_secs(), 900);
        let slow = LoopOptions {
            interval: Duration::from_secs(3600),
            ..o
        };
        assert_eq!(slow.backoff(3).as_secs(), 3600, "never below the interval");
    }
}
