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
//! no polling, no timer thread, 0% CPU. It tells its [`SyncObserver`] when
//! what the window shows may have changed ([`SyncObserver::changed`]) and
//! when its [`SyncState`] moves between busy, idle and failing
//! ([`SyncObserver::state`]). `changed` follows a job that changed a message
//! row, a reconvert that rewrote text, or a commit by another process (the
//! CLI) that left the window's last catch-up read out of date; never a job
//! that changed nothing.
//!
//! - **Another process syncing** (the CLI holds the single-syncer lock):
//!   the job is kept and tried again every [`LoopOptions::busy_retry`],
//!   reported as busy, since a sync of this database is in fact running.
//! - **Errors** (offline, a refused password): reported in the state as a
//!   short caption, with the full reason on standard error; the next timed
//!   pass waits twice as long after each failed one in a row, up to
//!   [`LoopOptions::max_backoff`]. A wake still runs at once. Nothing ends
//!   the thread but [`SyncLoop::stop`].
//! - **Unsent actions** (refused, deferred, or not due yet) keep the state
//!   from reading as a clean success: "1 action not sent yet".
//! - **Stale text** (a new converter): reconverted on this thread before
//!   the first pass, never on the caller's. If it fails, the pass still
//!   runs, so queued actions are still sent.
//! - **Stopping** cancels the network wait in progress (the engine makes
//!   dropping a step safe), shuts the runtime down without waiting for its
//!   blocking tasks, and joins the thread. No callback starts after
//!   [`SyncLoop::stop`] returns.

use std::sync::{Arc, Condvar, Mutex};
use std::thread::{JoinHandle, ThreadId};
use std::time::{Duration, Instant, SystemTime};

use crate::api::ErrorKind;
use crate::facade::{CoreError, CoreResult};
use crate::local::lock;
use crate::syncer::{Cancel, Connector, Syncer};

/// How the sync is doing, as the window shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncState {
    /// A sync or flush of this database is running (here, or in another
    /// process this loop is waiting for).
    pub busy: bool,
    /// When a full pass last finished with every account in order and no
    /// local action left unsent.
    pub last_success: Option<SystemTime>,
    /// What is wrong, in a few words for a caption: the captions of
    /// [`caption`], [`NO_ACCOUNT`] and [`unsent`], distinct ones joined with
    /// " · ". The full reasons go to standard error. `None` when all is
    /// well.
    pub error: Option<String>,
}

/// Who hears from the loop. Called on the loop's thread; an implementation
/// hands the news to its own thread and returns.
pub trait SyncObserver: Send + Sync {
    /// What the window shows may have changed: reload it.
    fn changed(&self);
    /// The state moved: a job started or ended, or its error changed.
    fn state(&self, state: &SyncState);
}

/// The loop's timing. [`SyncLoop::start`] clamps every value to a sane
/// range (see [`LoopOptions::clamped`]).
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

/// Bounds for [`LoopOptions`]: short enough never to overflow an
/// `Instant`, long enough that nothing spins.
const MIN_INTERVAL: Duration = Duration::from_secs(1);
const MAX_WAIT: Duration = Duration::from_secs(24 * 3600);
const MIN_BUSY_RETRY: Duration = Duration::from_millis(50);
const MAX_BUSY_RETRY: Duration = Duration::from_secs(60);

impl LoopOptions {
    /// These options with the interval between 1 s and a day, the busy
    /// retry between 50 ms and a minute, and the backoff cap between the
    /// interval and a day.
    pub fn clamped(&self) -> Self {
        let interval = self.interval.clamp(MIN_INTERVAL, MAX_WAIT);
        LoopOptions {
            interval,
            busy_retry: self.busy_retry.clamp(MIN_BUSY_RETRY, MAX_BUSY_RETRY),
            max_backoff: self.max_backoff.clamp(interval, MAX_WAIT),
        }
    }

    /// The wait before the next timed pass after `failures` failed passes
    /// in a row: the interval, doubled for each failure after the first,
    /// capped at `max_backoff`.
    pub fn backoff(&self, failures: u32) -> Duration {
        let cap = self.max_backoff.max(self.interval);
        let factor = 1u32 << failures.saturating_sub(1).min(16);
        self.interval.saturating_mul(factor).min(cap)
    }
}

/// `now + d`, or a day from now if that overflows.
fn after(now: Instant, d: Duration) -> Instant {
    now.checked_add(d.min(MAX_WAIT)).unwrap_or(now)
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
    /// Set by the thread as the very last thing it does.
    done: Mutex<bool>,
    done_cv: Condvar,
}

impl Shared {
    fn stopping(&self) -> bool {
        lock(&self.wake).stop
    }
}

/// Marks the thread finished when it ends, however it ends.
struct Finished(Arc<Shared>);

impl Drop for Finished {
    fn drop(&mut self) {
        *lock(&self.0.done) = true;
        self.0.done_cv.notify_all();
    }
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
    thread: Mutex<Option<JoinHandle<()>>>,
    thread_id: ThreadId,
}

impl SyncLoop {
    /// Starts the loop's thread with `syncer`, which it owns from now on.
    /// The first full pass starts at once. `options` are clamped first.
    pub fn start<C: Connector>(
        mut syncer: Syncer<C>,
        observer: Arc<dyn SyncObserver>,
        options: LoopOptions,
    ) -> CoreResult<Self> {
        let options = options.clamped();
        let cancel = Arc::new(Cancel::new());
        syncer.set_cancel(cancel.clone());
        let shared = Arc::new(Shared {
            wake: Mutex::new(Wake::default()),
            cv: Condvar::new(),
            cancel,
            done: Mutex::new(false),
            done_cv: Condvar::new(),
        });
        let theirs = shared.clone();
        let thread = std::thread::Builder::new()
            .name("doormat-sync".into())
            .spawn(move || {
                let _finished = Finished(theirs.clone());
                run(syncer, observer.as_ref(), &theirs, &options);
            })
            .map_err(CoreError::Runtime)?;
        Ok(SyncLoop {
            shared,
            thread_id: thread.thread().id(),
            thread: Mutex::new(Some(thread)),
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

    /// True once [`stop`](SyncLoop::stop) has been asked for.
    pub fn is_stopping(&self) -> bool {
        self.shared.stopping()
    }

    /// Ends the loop: cancels the network wait in progress, if any, and
    /// waits for the thread to finish, so no observer callback starts after
    /// this returns. What the current job had committed stays. Safe to call
    /// more than once and from several threads at once (each waits for the
    /// end). Called from the loop's own thread (inside an observer
    /// callback), it only asks: the thread ends when the callback returns
    /// and makes no further callbacks.
    pub fn stop(&self) {
        lock(&self.shared.wake).stop = true;
        self.shared.cancel.cancel();
        self.shared.cv.notify_all();
        if std::thread::current().id() == self.thread_id {
            return;
        }
        let mut done = lock(&self.shared.done);
        while !*done {
            done = self.shared.done_cv.wait(done).unwrap_or_else(|e| e.into_inner());
        }
        drop(done);
        if let Some(t) = lock(&self.thread).take() {
            // It has finished; a panic on it was reported there.
            let _ = t.join();
        }
    }
}

impl Drop for SyncLoop {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Job {
    Pass,
    Flush,
}

/// Talks to the observer: each state once, and nothing once a stop has
/// been asked for.
struct Reporter<'a> {
    observer: &'a dyn SyncObserver,
    shared: &'a Shared,
    state: SyncState,
}

impl Reporter<'_> {
    fn set(&mut self, state: SyncState) {
        if state != self.state {
            self.state = state;
            if !self.shared.stopping() {
                self.observer.state(&self.state);
            }
        }
    }

    fn busy(&mut self, busy: bool) {
        let state = SyncState {
            busy,
            ..self.state.clone()
        };
        self.set(state);
    }

    fn changed(&self) {
        if !self.shared.stopping() {
            self.observer.changed();
        }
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

/// A few words for the window's caption: what went wrong, and for whom
/// when it is one account's problem (`address` empty when it is not).
pub fn caption(kind: ErrorKind, address: &str) -> String {
    let who = |what: &str| {
        if address.is_empty() {
            what.to_owned()
        } else {
            format!("{what} for {address}")
        }
    };
    match kind {
        ErrorKind::Offline => "Offline".into(),
        ErrorKind::PasswordRefused => who("Password refused"),
        ErrorKind::NoPassword => who("No password saved"),
        ErrorKind::Keychain => "Keychain not available".into(),
        ErrorKind::ServerBusy => "Server busy, retrying later".into(),
        ErrorKind::Server => "Server problem".into(),
        ErrorKind::Settings => who("Check the account settings"),
        ErrorKind::Storage => "Local storage problem".into(),
        ErrorKind::Other => "Sync problem".into(),
    }
}

/// The caption shown when the store has no account to sync.
pub const NO_ACCOUNT: &str = "No account yet";

/// The notice for local actions the server has not confirmed yet:
/// "1 action not sent yet", "3 actions not sent yet".
pub fn unsent(n: u64) -> String {
    if n == 1 {
        "1 action not sent yet".into()
    } else {
        format!("{n} actions not sent yet")
    }
}

/// The caption for the failing accounts (distinct captions joined with
/// " · "), or `None` if none failed. The full reasons go to the log.
fn failures(outcomes: &[crate::SyncOutcome]) -> Option<String> {
    let mut captions: Vec<String> = Vec::new();
    for o in outcomes {
        if let Err(e) = &o.result {
            log(&format!("{}: {}", o.address, e.message));
            let c = caption(e.kind, &o.address);
            if !captions.contains(&c) {
                captions.push(c);
            }
        }
    }
    (!captions.is_empty()).then(|| captions.join(" · "))
}

/// The detailed reason for a failure, on standard error (which the app's
/// unified log collects when it runs under launchd or Xcode).
fn log(detail: &str) {
    eprintln!("doormat-sync: {detail}");
}

/// The state's error: every distinct caption among the parts, joined with
/// " · ".
fn join(parts: [&Option<String>; 3]) -> Option<String> {
    let mut out: Vec<&str> = Vec::new();
    for c in parts.iter().filter_map(|p| p.as_deref()).flat_map(|p| p.split(" · ")) {
        if !out.contains(&c) {
            out.push(c);
        }
    }
    (!out.is_empty()).then(|| out.join(" · "))
}

/// The loop's thread.
fn run<C: Connector>(mut syncer: Syncer<C>, observer: &dyn SyncObserver, shared: &Shared, options: &LoopOptions) {
    let mut report = Reporter {
        observer,
        shared,
        state: SyncState::default(),
    };
    let mut failed_passes: u32 = 0;
    let mut next_pass = Instant::now();
    let mut blocked_until = None;
    let mut text_checked = false;
    // What the last pass, and the last flush since it, said was wrong.
    let mut pass_error: Option<String> = None;
    let mut flush_error: Option<String> = None;
    // Commits by other connections up to now are in what the window's
    // first read will show.
    let _ = syncer.foreign_change();
    while let Some(job) = next_job(shared, next_pass, blocked_until) {
        blocked_until = None;
        report.busy(true);
        let mut changed = false;
        let result = match job {
            Job::Pass => {
                if !text_checked {
                    match syncer.text_is_stale().and_then(|stale| {
                        if stale { syncer.reconvert(false).map(|r| r.changed) } else { Ok(0) }
                    }) {
                        Ok(rewritten) => {
                            text_checked = true;
                            changed |= rewritten > 0;
                        }
                        Err(CoreError::Stopped) => return,
                        // The pass below meets the same lock and waits.
                        Err(CoreError::Busy) => {}
                        // The pass still runs, so queued actions still go;
                        // the next start tries the reconvert again.
                        Err(e) => {
                            log(&format!("reconvert: {e}"));
                            text_checked = true;
                        }
                    }
                }
                syncer.sync()
            }
            Job::Flush => syncer.flush(),
        };
        // Whatever the outcome, committed pages may have changed the lists;
        // and another process may have written meanwhile.
        changed |= syncer.take_list_changes().unwrap_or(false);
        if changed {
            // The window reloads; other processes' commits stay unexamined
            // until the next job compares them with what it then read.
            report.changed();
        } else if syncer.foreign_change().unwrap_or(false) {
            report.changed();
        }
        let now = Instant::now();
        match result {
            Err(CoreError::Stopped) => return,
            Err(CoreError::Busy) => {
                // Keep the job and stay busy: someone else is syncing.
                let mut wake = lock(&shared.wake);
                match job {
                    Job::Pass => wake.pass = true,
                    Job::Flush => wake.flush = true,
                }
                blocked_until = Some(after(now, options.busy_retry));
                continue;
            }
            Err(e) => {
                log(&e.to_string());
                let c = Some(caption(crate::error_kind(&e), ""));
                match job {
                    Job::Pass => {
                        pass_error = c;
                        failed_passes += 1;
                        next_pass = after(now, options.backoff(failed_passes));
                        // The pass failed before it could push: the send
                        // request stays, tried once more as a flush.
                        if syncer.pending_actions().unwrap_or(1) > 0 {
                            lock(&shared.wake).flush = true;
                        }
                    }
                    Job::Flush => flush_error = c,
                }
            }
            Ok(outcomes) if job == Job::Pass && outcomes.is_empty() => {
                // Nothing to sync: the window shows how to add an account.
                pass_error = Some(NO_ACCOUNT.into());
                flush_error = None;
                failed_passes = 0;
                next_pass = after(now, options.interval);
            }
            Ok(outcomes) => match job {
                Job::Pass => {
                    pass_error = failures(&outcomes);
                    if pass_error.is_some() {
                        failed_passes += 1;
                        next_pass = after(now, options.backoff(failed_passes));
                        // An account may have failed before its push (a
                        // Keychain hiccup): the send request stays, tried
                        // once more as a flush.
                        if syncer.pending_actions().unwrap_or(1) > 0 {
                            lock(&shared.wake).flush = true;
                        }
                    } else {
                        failed_passes = 0;
                        flush_error = None;
                        next_pass = after(now, options.interval);
                    }
                }
                Job::Flush => flush_error = failures(&outcomes),
            },
        }
        // Actions the server has not taken yet are part of the state, and a
        // pass that leaves any is not a clean success.
        // A count that cannot be read is not zero: no success claimed.
        let pending = match syncer.pending_actions() {
            Ok(n) => Some(n),
            Err(e) => {
                log(&format!("reading the queued actions: {e}"));
                None
            }
        };
        let notice = match pending {
            Some(0) => None,
            Some(n) => Some(unsent(n)),
            None => Some(caption(ErrorKind::Storage, "")),
        };
        let mut state = SyncState {
            busy: false,
            error: join([&pass_error, &flush_error, &notice]),
            ..report.state.clone()
        };
        if job == Job::Pass && pass_error.is_none() && pending == Some(0) {
            state.last_success = Some(SystemTime::now());
        }
        report.set(state);
    }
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

    #[test]
    fn options_are_clamped_and_never_overflow() {
        let wild = LoopOptions {
            interval: Duration::MAX,
            busy_retry: Duration::ZERO,
            max_backoff: Duration::ZERO,
        }
        .clamped();
        assert_eq!(wild.interval, MAX_WAIT);
        assert_eq!(wild.busy_retry, MIN_BUSY_RETRY, "zero cannot spin");
        assert_eq!(wild.max_backoff, MAX_WAIT);
        let tiny = LoopOptions {
            interval: Duration::from_nanos(1),
            ..LoopOptions::default()
        }
        .clamped();
        assert_eq!(tiny.interval, MIN_INTERVAL);
        let now = Instant::now();
        assert!(after(now, wild.backoff(u32::MAX)) > now);
        assert!(after(now, Duration::MAX) > now);
    }

    #[test]
    fn notices_read_as_captions() {
        assert_eq!(unsent(1), "1 action not sent yet");
        assert_eq!(unsent(3), "3 actions not sent yet");
        let off = Some("Offline".to_owned());
        let n = Some(unsent(2));
        assert_eq!(join([&off, &None, &n]).as_deref(), Some("Offline · 2 actions not sent yet"));
        assert_eq!(join([&None, &None, &None]), None);
        let store = Some("Local storage problem".to_owned());
        assert_eq!(join([&store, &off, &store]).as_deref(), Some("Local storage problem · Offline"));
    }
}
