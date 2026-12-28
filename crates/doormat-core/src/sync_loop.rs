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
//!   short caption, with the full reason in [`crate::health::log`]; the next timed
//!   pass waits twice as long after each failed one in a row, up to
//!   [`LoopOptions::max_backoff`]. A wake still runs at once. Nothing ends
//!   the thread but [`SyncLoop::stop`].
//! - **Unsent actions** (refused, deferred, or not due yet) keep the state
//!   from reading as a clean success: "1 action not sent yet".
//! - **Actions the server would not take**: one it refused again and again
//!   is dropped by the engine and its message shown as the server has it;
//!   the state says so ("1 action refused by the server") for
//!   [`REFUSED_NOTICE`] after the last such drop, so the owner learns why
//!   a put-away came undone.
//! - **Stale text** (a new converter): reconverted on this thread before
//!   the first pass, never on the caller's. If it fails, the pass still
//!   runs, so queued actions are still sent.
//! - **Push**: after a pass, every account whose backend can push gets a
//!   stream, kept open on a thread of its own (see [`crate::push`]). When a
//!   stream connects or reports a change, that account alone is synced
//!   (others are not); news that comes while a pass runs makes one more
//!   pass after it, so a burst costs at most two. While every account's
//!   stream is connected, the timed full pass waits
//!   [`LoopOptions::push_interval`] (5 min) instead of the interval: it is
//!   only a safety net then. A stream that drops brings the interval back
//!   at once, so mail is never later than the timer would have had it.
//!   [`SyncWaker::sync_now`] also makes the streams check their connections,
//!   as a network change does. A stream that ended (a refused password, no
//!   push on the server, Gmail refusing the IMAP sign-in) is not revived by
//!   either: the account is polled and gets a new stream later, or at once
//!   when its sign-in changes (also when another process signed it in
//!   again). How each account's push stands is recorded in the store for
//!   `doormat account list`, a short write when it changes.
//! - **New mail**: after every pass, every arrival still waiting and still
//!   worth a notification goes to [`SyncObserver::arrived`] in one call,
//!   newest first, again after each pass until the app acknowledges it
//!   (`Local::acknowledge_arrivals`); see `Store::deliverable_arrivals`
//!   and [`crate::ANNOUNCE_WINDOW`].
//! - **Unfetched mail**: a pass that leaves messages it could not fetch is
//!   followed by a full pass 5 s later, doubling to 5 min while it keeps
//!   happening.
//! - **A long first sync** (a big Gmail mailbox at Google's quota pace):
//!   each pass pulls for at most `SyncOptions::pull_budget` and the next
//!   starts at once, so new mail is announced and put-aways are sent
//!   between passes instead of after hours.
//! - **The outbox**: every pass and flush sends what is due (see
//!   `engine::send`: never a message twice); the loop also wakes when the
//!   next entry's take-back window ends, and reports each entry that ended
//!   once, with [`SyncObserver::outgoing`]. An entry left overdue because
//!   its account cannot sync is looked at again 30 s later, doubling to
//!   5 min, so a failing account never makes the loop spin.
//! - **Files**: [`SyncWaker::fetch_file`] ends a pull in progress after its
//!   page, as the pull budget would, and the download runs before the next
//!   pass; each file asked for is fetched once and reported with
//!   [`SyncObserver::file_ready`].
//! - **The board**: after every pass, and at the start of every UTC day
//!   even without one, pins whose day is over are taken down
//!   (`Store::take_down_expired`) and the change is sent.
//! - **The network**: the push thread starts with the loop, so the
//!   system's network-change notification is heard from the start; after a
//!   failed pass, a change syncs at once instead of waiting out the
//!   backoff.
//! - **Stopping** cancels the network wait in progress (the engine makes
//!   dropping a step safe), ends the push thread, shuts the runtime down
//!   without waiting for its blocking tasks, and joins the thread. No
//!   callback starts after [`SyncLoop::stop`] returns. A stream never holds
//!   the sync lock and never delays a stop.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{JoinHandle, ThreadId};
use std::time::{Duration, Instant, SystemTime};

use crate::api::{AccountInfo, ErrorKind};
use crate::push::{PushHub, PushNotice, PushNoticeKind, PushStatus, gave_up_wait};
use crate::facade::{CoreError, CoreResult};
use crate::health::{self, log};
use crate::local::lock;
use crate::syncer::{Cancel, Connector, PushOffer, Syncer};

/// How the sync is doing, as the window shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncState {
    /// A sync or flush of this database is running (here, or in another
    /// process this loop is waiting for).
    pub busy: bool,
    /// When a full pass last finished with every account in order, no
    /// local action left unsent and none refused within [`REFUSED_NOTICE`].
    pub last_success: Option<SystemTime>,
    /// What is wrong, in a few words for a caption: the captions of
    /// [`caption`], [`NO_ACCOUNT`], [`unsent`] and [`refused`], distinct ones joined with
    /// " · ". The full reasons go to [`crate::health::log`]. `None` when all is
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
    /// New mail that deserves a notification, newest first, all in one
    /// call (after the pass's `changed`), so a batch can be shown as one
    /// summary: arrivals not acknowledged yet and still worth one (see
    /// `Store::deliverable_arrivals`). The same rows come again after later
    /// passes until acknowledged. Not called when there is none.
    fn arrived(&self, mail: &[crate::Arrival]) {
        let _ = mail;
    }
    /// A push stream event, as it happened (with its time), relayed on the
    /// loop's thread; for diagnostics such as `doormat watch`.
    fn push(&self, notice: &PushNotice) {
        let _ = notice;
    }
    /// A file asked for with [`SyncWaker::fetch_file`] is in the cache at
    /// this path, or could not be fetched (why, in a sentence). Once per
    /// request.
    fn file_ready(&self, attachment: i64, result: Result<std::path::PathBuf, String>) {
        let _ = (attachment, result);
    }
    /// A queued send or unsubscribe (its outbox id) was sent, given up on,
    /// or cancelled. Once per entry.
    fn outgoing(&self, id: i64, state: &crate::OutgoingState) {
        let _ = (id, state);
    }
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
    /// Keep a push stream open for every account whose backend has one.
    pub push: bool,
    /// The time between full passes while every account has a push stream
    /// open (never less than `interval`). The timer is then only a safety
    /// net, for an event the server failed to send.
    pub push_interval: Duration,
    /// The Darwin notification that means the network changed (see
    /// [`crate::NETWORK_CHANGE`]), or `None` to not listen for one.
    pub network_key: Option<String>,
}

impl Default for LoopOptions {
    fn default() -> Self {
        LoopOptions {
            interval: Duration::from_secs(60),
            busy_retry: Duration::from_secs(1),
            max_backoff: Duration::from_secs(15 * 60),
            push: true,
            push_interval: Duration::from_secs(5 * 60),
            network_key: Some(crate::NETWORK_CHANGE.to_owned()),
        }
    }
}

/// Bounds for [`LoopOptions`]: short enough never to overflow an
/// `Instant`, long enough that nothing spins.
const MIN_INTERVAL: Duration = Duration::from_secs(1);
const MAX_WAIT: Duration = Duration::from_secs(24 * 3600);
const MIN_BUSY_RETRY: Duration = Duration::from_millis(50);
const MAX_BUSY_RETRY: Duration = Duration::from_secs(60);

/// After a pass leaves messages it could not fetch, a full pass follows
/// this soon, doubling for each such pass in a row up to
/// [`RETRY_UNFETCHED_MAX`], instead of waiting for the next push event or
/// the long push timer.
const RETRY_UNFETCHED: Duration = Duration::from_secs(5);
const RETRY_UNFETCHED_MAX: Duration = Duration::from_secs(5 * 60);

/// How long the notice of actions the server refused for good stays in
/// the state after the last one.
pub const REFUSED_NOTICE: Duration = Duration::from_secs(3600);

/// After a pass asked for by push fails, a full pass follows this soon.
/// Push said there is something to fetch, and the longer push timer must
/// not leave it for minutes. The typical cause is a pooled connection a
/// restarted server has closed; the failed account's backend is made anew
/// for the next pass. If that full pass fails too, the usual backoff runs.
const RETRY_PUSHED: Duration = Duration::from_secs(2);

impl LoopOptions {
    /// These options with the interval between 1 s and a day, the busy
    /// retry between 50 ms and a minute, and the backoff cap and the push
    /// interval between the interval and a day.
    pub fn clamped(&self) -> Self {
        let interval = self.interval.clamp(MIN_INTERVAL, MAX_WAIT);
        LoopOptions {
            interval,
            busy_retry: self.busy_retry.clamp(MIN_BUSY_RETRY, MAX_BUSY_RETRY),
            max_backoff: self.max_backoff.clamp(interval, MAX_WAIT),
            push: self.push,
            push_interval: self.push_interval.clamp(interval, MAX_WAIT),
            network_key: self.network_key.clone(),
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

    /// The wait from the end of a full pass to the next timed one: the
    /// backoff after failures, else the push interval while push covers
    /// every account, else the interval.
    fn timed_wait(&self, failures: u32, push_covers_all: bool) -> Duration {
        if failures > 0 {
            self.backoff(failures)
        } else if push_covers_all {
            self.push_interval
        } else {
            self.interval
        }
    }
}

/// `now + d`, or a day from now if that overflows.
fn after(now: Instant, d: Duration) -> Instant {
    now.checked_add(d.min(MAX_WAIT)).unwrap_or(now)
}

/// What the thread has been asked to do.
#[derive(Debug, Default)]
struct Wake {
    /// A full pass.
    pass: bool,
    /// Passes for these accounts only (their push streams asked).
    accounts: BTreeSet<i64>,
    flush: bool,
    stop: bool,
    /// Every push stream should check its connection (a sync was asked for).
    kick: bool,
    /// Push news to hand to the observer, in order.
    notices: Vec<PushNotice>,
    /// Attachments to download, each once however often asked.
    files: BTreeSet<i64>,
}

struct Shared {
    wake: Mutex<Wake>,
    cv: Condvar,
    cancel: Arc<Cancel>,
    /// Set while files wait: a pull in progress ends after its page, as
    /// its budget would end it, so a file is not kept waiting behind a
    /// long first sync.
    interrupt: Arc<AtomicBool>,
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
    /// Asks for a full pass now (after the one running, if any), and for
    /// every push stream to check its connection: what the app calls when
    /// the owner asks, and should call when the Mac wakes from sleep.
    pub fn sync_now(&self) {
        let mut wake = lock(&self.shared.wake);
        wake.pass = true;
        wake.kick = true;
        drop(wake);
        self.shared.cv.notify_one();
    }

    /// Asks for queued actions to be sent now: call it after a local action.
    pub fn flush_soon(&self) {
        lock(&self.shared.wake).flush = true;
        self.shared.cv.notify_one();
    }

    /// Asks for attachment `id` to be downloaded into the cache; the loop
    /// reports it with [`SyncObserver::file_ready`]. A file already cached
    /// is reported at once; one asked for twice is fetched once. A pass in
    /// progress ends its pull early for it.
    pub fn fetch_file(&self, id: i64) {
        lock(&self.shared.wake).files.insert(id);
        self.shared.interrupt.store(true, Ordering::SeqCst);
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
        let interrupt = Arc::new(AtomicBool::new(false));
        syncer.set_interrupt(interrupt.clone());
        let shared = Arc::new(Shared {
            wake: Mutex::new(Wake::default()),
            cv: Condvar::new(),
            cancel,
            interrupt,
            done: Mutex::new(false),
            done_cv: Condvar::new(),
        });
        let theirs = shared.clone();
        let thread = std::thread::Builder::new()
            .name("doormat-sync".into())
            .spawn(move || {
                let _finished = Finished(theirs.clone());
                run(syncer, observer.as_ref(), theirs, &options);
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

    /// Asks for a full pass now, and for push streams to check their
    /// connections (see [`SyncWaker::sync_now`]).
    pub fn sync_now(&self) {
        self.waker().sync_now();
    }

    /// Asks for queued actions to be sent now.
    pub fn flush_soon(&self) {
        self.waker().flush_soon();
    }

    /// Asks for an attachment to be downloaded (see
    /// [`SyncWaker::fetch_file`]).
    pub fn fetch_file(&self, id: i64) {
        self.waker().fetch_file(id);
    }

    /// True once [`stop`](SyncLoop::stop) has been asked for.
    pub fn is_stopping(&self) -> bool {
        self.shared.stopping()
    }

    /// Ends the loop: cancels the network wait in progress, if any, ends
    /// the push thread, and waits for both threads to finish, so no
    /// observer callback starts after this returns. What the current job
    /// had committed stays. Safe to call more than once and from several
    /// threads at once (each waits for the end). Called from the loop's own
    /// thread (inside an observer callback), it only asks: the thread ends
    /// when the callback returns and makes no further callbacks.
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

#[derive(Debug, Clone, PartialEq, Eq)]
enum Job {
    /// A full pass, every account.
    Pass,
    /// A pass for these accounts, asked for by their push streams.
    Accounts(Vec<i64>),
    Flush,
    /// No network: hand push news to the observer, reconnect streams if
    /// asked, and set the timer again (push health may have changed).
    Relay { notices: Vec<PushNotice>, kick: bool },
    /// Download these attachments into the cache.
    Files(Vec<i64>),
    /// No network: take down the pins whose day is over (the daily tick).
    Board,
}

impl Job {
    fn is_pass(&self) -> bool {
        matches!(self, Job::Pass | Job::Accounts(_))
    }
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

    fn arrived(&self, mail: &[crate::Arrival]) {
        if !mail.is_empty() && !self.shared.stopping() {
            self.observer.arrived(mail);
        }
    }

    fn push(&self, notice: &PushNotice) {
        if !self.shared.stopping() {
            self.observer.push(notice);
        }
    }

    fn file_ready(&self, id: i64, result: Result<std::path::PathBuf, String>) {
        if !self.shared.stopping() {
            self.observer.file_ready(id, result);
        }
    }

    fn outgoing(&self, id: i64, state: &crate::OutgoingState) {
        if !self.shared.stopping() {
            self.observer.outgoing(id, state);
        }
    }
}

/// When the loop next looks at the outbox, after a job: when its next
/// entry is due, or, when one is overdue (its account could not be synced,
/// so the job left it), 30 s later, doubling to 5 min while that lasts, so
/// an account that keeps failing never makes the loop spin.
fn outbox_wake<C: Connector>(syncer: &mut Syncer<C>, overdue: &mut u32) -> Option<Instant> {
    let now = Instant::now();
    match syncer.next_outgoing_time() {
        Ok(Some(t)) => {
            let wall = crate::engine::system_now();
            if t < wall {
                *overdue += 1;
                let wait = Duration::from_secs(30)
                    .saturating_mul(1 << (*overdue - 1).min(4))
                    .min(Duration::from_secs(300));
                Some(after(now, wait))
            } else {
                *overdue = 0;
                Some(after(now, at_wall(t)))
            }
        }
        Ok(None) => {
            *overdue = 0;
            None
        }
        Err(e) => {
            log(&format!("reading the outbox: {e}"));
            Some(after(now, Duration::from_secs(30)))
        }
    }
}

/// How long from now until the wall clock reads `t` (seconds), and a
/// little more, so the wake never comes before the second has begun.
fn at_wall(t: doormat_model::Timestamp) -> Duration {
    let target = std::time::UNIX_EPOCH + Duration::from_secs(t.max(0) as u64);
    target.duration_since(SystemTime::now()).unwrap_or(Duration::ZERO) + Duration::from_millis(20)
}

/// Five seconds into the next UTC day: when pins whose day just ended come
/// down even if no pass runs.
fn next_board_tick() -> Instant {
    let now = crate::engine::system_now();
    let next = (now.div_euclid(doormat_text::DAY) + 1) * doormat_text::DAY + 5;
    after(Instant::now(), at_wall(next))
}

/// Push notices kept for the loop to relay, at most: a stream reporting
/// changes faster than they are relayed keeps one pending `Changed` per
/// account (the pass it asks for is already in `accounts`), and past this
/// bound the oldest notice goes, a `Changed` first.
const MAX_NOTICES: usize = 64;

/// Adds a push notice to those waiting to be relayed, coalesced and
/// bounded (see [`MAX_NOTICES`]).
fn queue_notice(notices: &mut Vec<PushNotice>, notice: PushNotice) {
    let repeat = matches!(
        notice.kind,
        PushNoticeKind::Changed | PushNoticeKind::Kicked | PushNoticeKind::NetworkChanged
    ) && notices.iter().any(|n| n.account_id == notice.account_id && n.kind == notice.kind);
    if repeat {
        return;
    }
    if notices.len() >= MAX_NOTICES {
        let drop = notices.iter().position(|n| n.kind == PushNoticeKind::Changed).unwrap_or(0);
        notices.remove(drop);
    }
    notices.push(notice);
}

/// Waits until there is a job, or `None` when the loop is to stop. Push
/// news is relayed at once, except right after a relay when other work is
/// ready, so a steady stream of notices never starves a pass; a requested
/// job waits for `blocked_until` (another process's sync); a timed pass
/// waits for `next_pass`.
/// When the times the loop keeps are due (see [`next_job`]).
struct Timers {
    next_pass: Instant,
    blocked_until: Option<Instant>,
    /// When an outbox entry is next due, if any.
    next_outbox: Option<Instant>,
    /// The daily board tick.
    next_board: Instant,
}

fn next_job(shared: &Shared, timers: &Timers, after_relay: bool) -> Option<Job> {
    let Timers {
        next_pass,
        blocked_until,
        next_outbox,
        next_board,
    } = *timers;
    let mut wake = lock(&shared.wake);
    loop {
        if wake.stop {
            return None;
        }
        let now = Instant::now();
        let blocked = blocked_until.filter(|t| *t > now);
        let outbox_due = next_outbox.is_some_and(|t| now >= t);
        let work_ready = blocked.is_none()
            && (wake.pass || now >= next_pass || !wake.accounts.is_empty() || wake.flush || outbox_due || !wake.files.is_empty());
        if (!wake.notices.is_empty() || wake.kick) && !(after_relay && work_ready) {
            return Some(Job::Relay {
                notices: std::mem::take(&mut wake.notices),
                kick: std::mem::take(&mut wake.kick),
            });
        }
        if now >= next_board {
            return Some(Job::Board);
        }
        if blocked.is_none() {
            // A file first: the owner is waiting for it.
            if !wake.files.is_empty() {
                shared.interrupt.store(false, Ordering::SeqCst);
                return Some(Job::Files(std::mem::take(&mut wake.files).into_iter().collect()));
            }
            if wake.pass || now >= next_pass {
                wake.pass = false;
                // A pass pushes queued actions first, and covers every
                // account.
                wake.flush = false;
                wake.accounts.clear();
                return Some(Job::Pass);
            }
            if !wake.accounts.is_empty() {
                return Some(Job::Accounts(std::mem::take(&mut wake.accounts).into_iter().collect()));
            }
            if wake.flush || outbox_due {
                wake.flush = false;
                return Some(Job::Flush);
            }
        }
        // While another process holds the sync lock, only its retry and
        // the board's tick (no network) can wake the loop.
        let until = match blocked {
            Some(t) => t.min(next_board),
            None => next_pass.min(next_board).min(next_outbox.unwrap_or(next_pass)),
        };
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
        ErrorKind::SignInAgain => who("Sign in again"),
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

/// The notice for local actions the server refused for good (dropped, the
/// message shown as the server has it): "1 action refused by the server",
/// "3 actions refused by the server".
pub fn refused(n: u64) -> String {
    if n == 1 {
        "1 action refused by the server".into()
    } else {
        format!("{n} actions refused by the server")
    }
}

/// The caption for one account's failure; the full reason goes to the log.
fn account_caption(o: &crate::SyncOutcome) -> Option<String> {
    let e = o.result.as_ref().err()?;
    log(&format!("account {}: {}", o.account_id, e.message));
    Some(caption(e.kind, &o.address))
}

/// The state's error: every distinct caption among the parts, joined with
/// " · ".
fn join(parts: [&Option<String>; 5]) -> Option<String> {
    let mut out: Vec<&str> = Vec::new();
    for c in parts.iter().filter_map(|p| p.as_deref()).flat_map(|p| p.split(" · ")) {
        if !out.contains(&c) {
            out.push(c);
        }
    }
    (!out.is_empty()).then(|| out.join(" · "))
}

/// True when every account has a push connection open, so the timer can
/// wait the longer push interval.
fn push_covers(push: &PushHub, accounts: &[AccountInfo]) -> bool {
    let entries = push.entries();
    !accounts.is_empty()
        && accounts
            .iter()
            .all(|a| entries.iter().any(|e| e.id == a.id && e.status == PushStatus::Connected))
}

/// Gives every account that should have a push stream one, and ends the
/// streams of accounts that are gone. A stream comes from the backend the
/// account's last pass used, so an account whose pass failed gets one
/// after its next good pass. A stream that gave up on a refused password
/// is replaced only after a pass of that account succeeded (`ok`), so a
/// wrong password is never retried by push; one that gave up for another
/// reason (no push on the server, Gmail refusing the IMAP sign-in), after
/// [`gave_up_wait`]: 30 minutes, doubling while it keeps happening.
///
/// An account whose address, server or sign-in changed since its stream
/// was made gets a new stream at once, labelled with the sign-in of the
/// backend that made it (never with one read separately, which a sign-in
/// landing in between could make newer than the backend). If that backend
/// is older than the account (a sign-in another process made after the
/// last pass), the old stream ends and the account is returned, to be
/// synced now, which makes a current backend. If the current backend
/// cannot push (a new sign-in that granted no IMAP), the old stream ends:
/// it neither lingers nor counts as connected for the timer.
fn refresh_push<C: Connector>(
    push: &mut PushHub,
    syncer: &mut Syncer<C>,
    accounts: &[AccountInfo],
    ok: &[i64],
) -> Vec<i64> {
    let entries = push.entries();
    for e in &entries {
        if !accounts.iter().any(|a| a.id == e.id) {
            push.unwatch(e.id);
        }
    }
    let mut resync = Vec::new();
    for a in accounts {
        let identity = (a.address.clone(), a.server_url.clone(), syncer.sign_in_mark(a.id));
        let entry = entries.iter().find(|e| e.id == a.id);
        let changed = entry.is_some_and(|e| e.made_for != identity);
        let want = match entry {
            None => true,
            Some(_) if changed => true,
            Some(e) => match e.status {
                PushStatus::GaveUp { auth: true, .. } => ok.contains(&a.id),
                PushStatus::GaveUp { auth: false, at } => at.elapsed() >= gave_up_wait(e.ends),
                _ => false,
            },
        };
        if !want {
            continue;
        }
        match syncer.push_offer(a.id) {
            PushOffer::Stream(stream, made_under) => {
                push.watch(a.id, (a.address.clone(), a.server_url.clone(), made_under), stream);
            }
            PushOffer::NoPush => {
                if entry.is_some() {
                    push.unwatch(a.id);
                }
            }
            PushOffer::Stale => {
                if entry.is_some() {
                    push.unwatch(a.id);
                }
                resync.push(a.id);
            }
            PushOffer::NoBackend => {
                if changed {
                    push.unwatch(a.id);
                }
            }
        }
    }
    resync
}

/// The account setting a running loop records its push state in.
pub(crate) const PUSH_SETTING: &str = "push";

/// Records, for other processes (`doormat account list`), how each
/// account's push stands, where that changed since the last record: one
/// short write per change, none for a reported change of mail.
fn record_push<C: Connector>(
    syncer: &mut Syncer<C>,
    push: &PushHub,
    accounts: &[AccountInfo],
    enabled: bool,
    reasons: &BTreeMap<i64, String>,
    recorded: &mut BTreeMap<i64, String>,
) {
    let entries = push.entries();
    let started = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    for a in accounts {
        let reason = reasons.get(&a.id).cloned().unwrap_or_default();
        let (state, detail) = match entries.iter().find(|e| e.id == a.id) {
            None if !enabled => ("off", "push is turned off in this sync loop".to_owned()),
            None => ("none", "no push connection: the account cannot push, or its last pass failed".to_owned()),
            Some(e) => match e.status {
                PushStatus::Connected => ("connected", String::new()),
                PushStatus::Connecting => ("connecting", reason),
                PushStatus::Waiting => ("waiting", reason),
                PushStatus::GaveUp { .. } => ("gave-up", reason),
            },
        };
        let key = format!("{state}\n{detail}");
        if recorded.get(&a.id) == Some(&key) {
            continue;
        }
        let value = serde_json::json!({
            "pid": std::process::id(), "state": state, "detail": detail, "since": started,
        })
        .to_string();
        match syncer.record_push(a.id, &value) {
            Ok(()) => {
                recorded.insert(a.id, key);
            }
            Err(e) => log(&format!("recording the push state: {e}")),
        }
    }
    recorded.retain(|id, _| accounts.iter().any(|a| a.id == *id));
}

/// Asks for a flush when actions are queued: a pass that failed before it
/// could push leaves its send to one.
fn flush_if_pending<C: Connector>(syncer: &mut Syncer<C>, shared: &Shared) {
    if syncer.pending_actions().unwrap_or(1) > 0 {
        lock(&shared.wake).flush = true;
    }
}

/// The loop's thread.
fn run<C: Connector>(mut syncer: Syncer<C>, observer: &dyn SyncObserver, shared: Arc<Shared>, options: &LoopOptions) {
    let mut report = Reporter {
        observer,
        shared: &shared,
        state: SyncState::default(),
    };
    let mut failed_passes: u32 = 0;
    // When the last full pass ended: the timer counts from there.
    let mut last_full: Option<Instant> = None;
    let mut next_pass = Instant::now();
    // A full pass soon: after a pass asked for by push failed, after a
    // network change while failing, or to fetch what a pass could not.
    let mut retry_soon: Option<Instant> = None;
    let mut unfetched_passes: u32 = 0;
    let mut blocked_until = None;
    let mut text_checked = false;
    // What is wrong: the last full pass as a whole (or "no account"),
    // each account as of its latest pass, and the last flush since.
    let mut pass_error: Option<String> = None;
    let mut account_errors: BTreeMap<i64, String> = BTreeMap::new();
    let mut flush_error: Option<String> = None;
    // Actions dropped after refusals: how many since the notice began, and
    // when the last one was.
    let mut refused_actions: Option<(u64, Instant)> = None;
    let mut accounts: Vec<AccountInfo> = Vec::new();
    // The last reason each account's stream gave for not being open, and
    // the push state last recorded for each.
    let mut push_reasons: BTreeMap<i64, String> = BTreeMap::new();
    let mut push_recorded: BTreeMap<i64, String> = BTreeMap::new();
    // Push news arrives on the push thread; it only sets flags here, and
    // the loop relays it on its own thread.
    let theirs = shared.clone();
    let mut push = PushHub::new(
        Arc::new(move |notice: PushNotice| {
            let mut wake = lock(&theirs.wake);
            if matches!(notice.kind, PushNoticeKind::Connected | PushNoticeKind::Changed) {
                wake.accounts.insert(notice.account_id);
            }
            queue_notice(&mut wake.notices, notice);
            drop(wake);
            theirs.cv.notify_one();
        }),
        options.network_key.clone(),
    );
    // The network watcher runs from the start, so a loop launched offline
    // hears the network come back.
    if options.network_key.is_some() {
        push.start();
    }
    // Commits by other connections up to now are in what the window's
    // first read will show.
    let _ = syncer.foreign_change();
    // What the outbox finished before now is not news.
    if let Err(e) = syncer.finished_outgoing() {
        log(&format!("reading the outbox: {e}"));
    }
    let mut overdue_outbox = 0u32;
    let mut next_outbox = outbox_wake(&mut syncer, &mut overdue_outbox);
    let mut next_board = next_board_tick();
    let mut after_relay = false;
    loop {
        let timers = Timers {
            next_pass,
            blocked_until,
            next_outbox,
            next_board,
        };
        let Some(job) = next_job(&shared, &timers, after_relay) else {
            break;
        };
        after_relay = matches!(job, Job::Relay { .. });
        if job == Job::Board {
            next_board = next_board_tick();
            match syncer.take_down_expired() {
                Ok(0) => {}
                Ok(_) => {
                    if syncer.take_list_changes().unwrap_or(true) {
                        report.changed();
                    }
                    lock(&shared.wake).flush = true;
                }
                Err(e) => log(&format!("taking down expired pins: {e}")),
            }
            continue;
        }
        if let Job::Files(ids) = &job {
            report.busy(true);
            match syncer.fetch_files(ids) {
                Ok(results) => {
                    for (id, r) in results {
                        report.file_ready(id, r);
                    }
                }
                Err(CoreError::Stopped) => return,
                Err(CoreError::Busy) => {
                    lock(&shared.wake).files.extend(ids.iter().copied());
                    shared.interrupt.store(true, Ordering::SeqCst);
                    blocked_until = Some(after(Instant::now(), options.busy_retry));
                    continue;
                }
                Err(e) => {
                    log(&format!("downloading files: {e}"));
                    let why = crate::files::failure_sentence(&e);
                    for id in ids {
                        report.file_ready(*id, Err(why.clone()));
                    }
                }
            }
            blocked_until = None;
            report.busy(false);
            continue;
        }
        if let Job::Relay { notices, kick } = &job {
            for n in notices {
                report.push(n);
                match &n.kind {
                    PushNoticeKind::Connected => {
                        health::push_connected();
                        push_reasons.remove(&n.account_id);
                    }
                    PushNoticeKind::Lost { reason, .. } | PushNoticeKind::GaveUp { reason, .. } => {
                        health::push_lost();
                        log(&format!("account {}: push: {reason}", n.account_id));
                        push_reasons.insert(n.account_id, reason.clone());
                    }
                    PushNoticeKind::NetworkChanged => health::network_changed(),
                    _ => {}
                }
            }
            record_push(&mut syncer, &push, &accounts, options.push, &push_reasons, &mut push_recorded);
            if *kick {
                push.kick();
            }
            let failing = failed_passes > 0 || !account_errors.is_empty();
            if failing && notices.iter().any(|n| n.kind == PushNoticeKind::NetworkChanged) {
                // Launched offline, or the network went away: it may be
                // back, so try now instead of at the end of the backoff.
                retry_soon = Some(Instant::now());
            }
            if let Some(end) = last_full {
                next_pass = after(end, options.timed_wait(failed_passes, push_covers(&push, &accounts)));
            }
            if let Some(t) = retry_soon {
                next_pass = next_pass.min(t);
            }
            continue;
        }
        if job == Job::Pass {
            retry_soon = None;
        }
        blocked_until = None;
        report.busy(true);
        let mut changed = false;
        let result = match &job {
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
            Job::Accounts(ids) => syncer.sync_accounts(ids),
            Job::Flush => syncer.flush(),
            Job::Relay { .. } | Job::Files(_) | Job::Board => unreachable!("handled above"),
        };
        // After every pass, pins whose day is over come down (queued for
        // the server, which the flush asked for here sends).
        if job.is_pass() {
            match syncer.take_down_expired() {
                Ok(0) => {}
                Ok(_) => lock(&shared.wake).flush = true,
                Err(e) => log(&format!("taking down expired pins: {e}")),
            }
        }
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
        if job.is_pass() && !matches!(result, Err(CoreError::Stopped | CoreError::Busy)) {
            health::pass(result.as_ref().map_or(true, |all| all.iter().any(|o| o.result.is_err())));
        }
        let now = Instant::now();
        let mut ok: Vec<i64> = Vec::new();
        // A pass that stopped at its pull budget with pages to come: the
        // next one follows at once, after this one's news is out.
        let more = matches!(&result, Ok(outcomes) if outcomes.iter().any(|o| o.result.as_ref().is_ok_and(|r| r.more)));
        // Actions the server refused for good in this job.
        let dropped: u64 = match &result {
            Ok(outcomes) => outcomes
                .iter()
                .filter_map(|o| o.result.as_ref().ok())
                .map(|r| r.actions_refused)
                .sum(),
            Err(_) => 0,
        };
        if dropped > 0 {
            let before = refused_actions.map_or(0, |(n, _)| n);
            refused_actions = Some((before + dropped, now));
        }
        // How many messages the pass left unfetched or unconfirmed.
        let result_unfetched: Result<u64, ()> = match &result {
            Ok(outcomes) => Ok(outcomes
                .iter()
                .filter_map(|o| o.result.as_ref().ok())
                .map(|r| r.unfetched + r.unconfirmed)
                .sum()),
            Err(_) => Err(()),
        };
        // Sends and unsubscribes that ended, once each; and when to look
        // at the outbox next.
        if !matches!(result, Err(CoreError::Stopped | CoreError::Busy)) {
            match syncer.finished_outgoing() {
                Ok(list) => {
                    for (id, state) in list {
                        report.outgoing(id, &state);
                    }
                }
                Err(e) => log(&format!("reading the outbox: {e}")),
            }
            next_outbox = outbox_wake(&mut syncer, &mut overdue_outbox);
        }
        match result {
            Err(CoreError::Stopped) => return,
            Err(CoreError::Busy) => {
                // Keep the job and stay busy: someone else is syncing.
                let mut wake = lock(&shared.wake);
                match &job {
                    Job::Pass => wake.pass = true,
                    Job::Accounts(ids) => wake.accounts.extend(ids.iter().copied()),
                    Job::Flush => wake.flush = true,
                    Job::Relay { .. } | Job::Files(_) | Job::Board => {}
                }
                blocked_until = Some(after(now, options.busy_retry));
                continue;
            }
            Err(e) => {
                log(&e.to_string());
                let c = caption(crate::error_kind(&e), "");
                match &job {
                    Job::Pass => {
                        pass_error = Some(c);
                        failed_passes += 1;
                        last_full = Some(now);
                        // The pass failed before it could push: the send
                        // request stays, tried once more as a flush.
                        flush_if_pending(&mut syncer, &shared);
                    }
                    Job::Accounts(ids) => {
                        for id in ids {
                            account_errors.insert(*id, c.clone());
                        }
                        retry_soon = Some(after(now, RETRY_PUSHED));
                        flush_if_pending(&mut syncer, &shared);
                    }
                    Job::Flush | Job::Relay { .. } | Job::Files(_) | Job::Board => flush_error = Some(c),
                }
            }
            Ok(outcomes) => {
                ok = outcomes.iter().filter(|o| o.result.is_ok()).map(|o| o.account_id).collect();
                match &job {
                    Job::Pass => {
                        last_full = Some(now);
                        account_errors = outcomes
                            .iter()
                            .filter_map(|o| Some((o.account_id, account_caption(o)?)))
                            .collect();
                        // Nothing to sync: the window shows how to add an account.
                        pass_error = outcomes.is_empty().then(|| NO_ACCOUNT.to_owned());
                        if account_errors.is_empty() {
                            failed_passes = 0;
                            flush_error = None;
                        } else {
                            failed_passes += 1;
                            // An account may have failed before its push (a
                            // Keychain hiccup): the send request stays, tried
                            // once more as a flush.
                            flush_if_pending(&mut syncer, &shared);
                        }
                    }
                    Job::Accounts(_) => {
                        for o in &outcomes {
                            match account_caption(o) {
                                Some(c) => {
                                    account_errors.insert(o.account_id, c);
                                }
                                None => {
                                    account_errors.remove(&o.account_id);
                                }
                            }
                        }
                        if outcomes.iter().any(|o| o.result.is_err()) {
                            retry_soon = Some(after(now, RETRY_PUSHED));
                            flush_if_pending(&mut syncer, &shared);
                        }
                    }
                    Job::Flush | Job::Relay { .. } | Job::Files(_) | Job::Board => {
                        let captions: Vec<String> = outcomes.iter().filter_map(account_caption).collect();
                        flush_error = (!captions.is_empty()).then(|| captions.join(" · "));
                    }
                }
            }
        }
        if job.is_pass() && more {
            retry_soon = Some(now);
        }
        if job.is_pass() {
            // Messages left unfetched are tried again soon, backing off.
            if let Ok(outcomes) = &result_unfetched {
                if *outcomes > 0 {
                    unfetched_passes += 1;
                    let wait = RETRY_UNFETCHED
                        .saturating_mul(1 << (unfetched_passes - 1).min(16))
                        .min(RETRY_UNFETCHED_MAX);
                    let at = after(now, wait);
                    retry_soon = Some(retry_soon.map_or(at, |t| t.min(at)));
                } else if job == Job::Pass {
                    unfetched_passes = 0;
                }
            }
            // New mail, after the reload it belongs to.
            match syncer.deliverable_arrivals() {
                Ok(mail) => report.arrived(&mail),
                Err(e) => log(&format!("reading new mail: {e}")),
            }
            match syncer.accounts() {
                Ok(a) => accounts = a,
                Err(e) => log(&format!("reading the accounts: {e}")),
            }
            if options.push {
                let resync = refresh_push(&mut push, &mut syncer, &accounts, &ok);
                if !resync.is_empty() {
                    lock(&shared.wake).accounts.extend(resync);
                }
            }
            record_push(&mut syncer, &push, &accounts, options.push, &push_reasons, &mut push_recorded);
            // Errors of accounts that are gone go with them.
            account_errors.retain(|id, _| accounts.iter().any(|a| a.id == *id));
        }
        if let Some(end) = last_full {
            next_pass = after(end, options.timed_wait(failed_passes, push_covers(&push, &accounts)));
        }
        if let Some(t) = retry_soon {
            next_pass = next_pass.min(t);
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
        let accounts_caption =
            (!account_errors.is_empty()).then(|| account_errors.values().cloned().collect::<Vec<_>>().join(" · "));
        if refused_actions.is_some_and(|(_, at)| at.elapsed() >= REFUSED_NOTICE) {
            refused_actions = None;
        }
        let refused_caption = refused_actions.map(|(n, _)| refused(n));
        let mut state = SyncState {
            busy: false,
            error: join([&pass_error, &accounts_caption, &flush_error, &notice, &refused_caption]),
            ..report.state.clone()
        };
        if job.is_pass()
            && pass_error.is_none()
            && account_errors.is_empty()
            && pending == Some(0)
            && refused_actions.is_none()
        {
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
            push_interval: Duration::ZERO,
            ..LoopOptions::default()
        }
        .clamped();
        assert_eq!(wild.interval, MAX_WAIT);
        assert_eq!(wild.busy_retry, MIN_BUSY_RETRY, "zero cannot spin");
        assert_eq!(wild.max_backoff, MAX_WAIT);
        assert_eq!(wild.push_interval, MAX_WAIT, "never below the interval");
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
    fn push_notices_are_coalesced_per_account_and_bounded() {
        let n = |account_id, kind| PushNotice {
            account_id,
            at: SystemTime::now(),
            kind,
        };
        let mut q = Vec::new();
        for _ in 0..1000 {
            queue_notice(&mut q, n(1, PushNoticeKind::Changed));
            queue_notice(&mut q, n(2, PushNoticeKind::Changed));
            queue_notice(&mut q, n(0, PushNoticeKind::Kicked));
        }
        assert_eq!(q.len(), 3, "one of each per account");
        for i in 0..200 {
            queue_notice(
                &mut q,
                n(3, PushNoticeKind::Lost {
                    reason: format!("{i}"),
                    retry_in: Duration::from_secs(1),
                }),
            );
        }
        assert_eq!(q.len(), MAX_NOTICES);
        assert!(!q.iter().any(|x| x.kind == PushNoticeKind::Changed), "changes go first");
        assert!(matches!(&q.last().unwrap().kind, PushNoticeKind::Lost { reason, .. } if reason == "199"));
    }

    #[test]
    fn notices_read_as_captions() {
        assert_eq!(unsent(1), "1 action not sent yet");
        assert_eq!(unsent(3), "3 actions not sent yet");
        let off = Some("Offline".to_owned());
        let n = Some(unsent(2));
        assert_eq!(join([&off, &None, &None, &n, &None]).as_deref(), Some("Offline · 2 actions not sent yet"));
        assert_eq!(join([&None, &None, &None, &None, &None]), None);
        let store = Some("Local storage problem".to_owned());
        assert_eq!(join([&store, &off, &None, &store, &None]).as_deref(), Some("Local storage problem · Offline"));
        assert_eq!(refused(1), "1 action refused by the server");
        assert_eq!(refused(2), "2 actions refused by the server");
        let r = Some(refused(1));
        assert_eq!(join([&None, &None, &None, &None, &r]).as_deref(), Some("1 action refused by the server"));
    }
}
