//! [`PushHub`]: the thread that keeps every account's push stream open,
//! so new mail is synced within moments of reaching the server.
//!
//! The sync loop hands the hub one [`PushStream`] per account that has one
//! (made by the backend its last good pass used) and hears back through a
//! callback: [`PushNoticeKind::Connected`] and [`PushNoticeKind::Changed`]
//! make it sync that account; the others only change how healthy push is,
//! which decides how long its safety-net timer waits.
//!
//! - **Its own thread and runtime** (`doormat-push`, current-thread
//!   tokio). A stream never touches the store or the sync lock, so a pass
//!   that waits on the network, a reconvert, a lock held by the CLI or an
//!   observer callback never delays reading it, and it never delays them.
//! - **Reconnecting**: after an error, 1 s, then doubling up to 5 min, each
//!   wait drawn between half and all of that (jitter, so several accounts
//!   or devices do not retry in step). A connection that lived 60 s or
//!   more starts the doubling again from 1 s; one that keeps failing at
//!   once (a proxy that ends the response) never spins. A refused
//!   password, a set-up problem or a server without push ends the stream:
//!   retrying a refused password would count towards the server's ban.
//!   The loop gives an account whose stream ended a new one later (see
//!   [`gave_up_wait`]): never in a loop, and at once when its sign-in
//!   changed.
//! - **Network changes** (and an explicit [`PushHub::kick`], which the
//!   app's `syncNow` makes): a stream waiting to retry tries at once with
//!   its backoff reset, and an open connection older than 3 s is reopened,
//!   since it may be bound to an interface that is gone. On Apple
//!   platforms the hub hears of network changes itself, through the
//!   system's `com.apple.system.config.network_change` notification, which
//!   configd posts whenever the network configuration changes (also on
//!   wake, when interfaces come back). Elsewhere only `kick` does. The
//!   loop starts the thread at once for this, before any account has a
//!   stream, and syncs at once on a network change after a failed pass.
//! - **Stopping**: the thread waits on a notification, so [`PushHub::stop`]
//!   ends it at once; the runtime is shut down without waiting for blocking
//!   tasks (a DNS lookup).
//! - **Idle**: between events the thread sleeps in the kernel. A healthy
//!   stream wakes it once per server keep-alive (JMAP: every 60 s) or per
//!   IDLE renewal (Gmail's IMAP: every 8 minutes).

use std::collections::HashMap;
use std::future::Future;
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use doormat_model::{BackendError, PushEvent, PushStream};
use tokio::sync::Notify;

use crate::local::lock;

/// The first wait after a failed connection; it doubles from there.
const RETRY_FIRST: Duration = Duration::from_secs(1);
/// The longest wait between two connection attempts.
const RETRY_MAX: Duration = Duration::from_secs(300);
/// A connection that lived this long was healthy: the next failure starts
/// the backoff again from [`RETRY_FIRST`].
const HEALTHY: Duration = Duration::from_secs(60);
/// A connection younger than this is not reopened on a network change: a
/// burst of notifications must not reconnect again and again.
const FRESH: Duration = Duration::from_secs(3);

/// After a stream ended for a reason other than a refused password (the
/// server offers no push, Gmail refused the IMAP sign-in or has IMAP
/// turned off), the first new attempt comes this much later...
pub(crate) const RETRY_GAVE_UP: Duration = Duration::from_secs(30 * 60);
/// ...doubling for each such end in a row, up to this.
pub(crate) const RETRY_GAVE_UP_MAX: Duration = Duration::from_secs(8 * 3600);

/// How long after the `ends`-th end in a row (without connecting between)
/// a new stream is tried: 30 min, 1 h, 2 h, ... at most 8 h.
pub(crate) fn gave_up_wait(ends: u32) -> Duration {
    RETRY_GAVE_UP.saturating_mul(1 << ends.saturating_sub(1).min(8)).min(RETRY_GAVE_UP_MAX)
}

/// The system notification posted whenever the network configuration
/// changes (`kNotifySCNetworkChange` in `<notify_keys.h>`).
pub const NETWORK_CHANGE: &str = "com.apple.system.config.network_change";

/// Something that happened to a push stream, for the loop and, through
/// it, for diagnostics (`doormat watch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushNotice {
    /// The account; 0 for a notice about all of them.
    pub account_id: i64,
    /// When it happened.
    pub at: SystemTime,
    pub kind: PushNoticeKind,
}

/// What happened to a push stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushNoticeKind {
    /// A connection is open; the account is synced once to catch up with
    /// whatever changed while none was.
    Connected,
    /// The server reported a change; the account is synced.
    Changed,
    /// The connection was lost or could not be made; the next attempt is
    /// after `retry_in` (sooner if the network changes).
    Lost { reason: String, retry_in: Duration },
    /// The stream ended: a refused password, a set-up problem, a server
    /// without push, or a sign-in the push server refused. The account is
    /// polled on the timer until a pass gives it a new stream: after
    /// `retry_in`, or, with `None` (a refused password), after a pass of
    /// the account succeeds. A new sign-in gives it one at once.
    GaveUp { reason: String, retry_in: Option<Duration> },
    /// A sync was asked for: every stream checks its connection now.
    /// Account 0.
    Kicked,
    /// The system says the network changed: every stream checks its
    /// connection now, and a loop whose last pass failed syncs at once.
    /// Account 0.
    NetworkChanged,
}

/// How one account's stream is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushStatus {
    /// Opening a connection.
    Connecting,
    /// A connection is open.
    Connected,
    /// Waiting to try again.
    Waiting,
    /// Ended (see [`PushNoticeKind::GaveUp`]); `auth` when the password
    /// was refused.
    GaveUp { auth: bool, at: Instant },
}

/// The hub's callback into the loop. Called on the push thread.
pub(crate) type News = Arc<dyn Fn(PushNotice) + Send + Sync>;

/// What an account's stream was made for: its address, its server, and
/// which sign-in its secret held (see `Syncer::sign_in_mark`). An account
/// whose row or sign-in changed gets a new stream.
pub(crate) type MadeFor = (String, Option<String>, Option<String>);

/// One account given to the hub: what its stream was made for, how it is
/// doing, and how many times in a row its streams ended without ever
/// connecting.
struct Entry {
    identity: MadeFor,
    status: PushStatus,
    ends: u32,
}

/// One account's entry, as the loop sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EntryView {
    pub id: i64,
    pub made_for: MadeFor,
    pub status: PushStatus,
    /// Ends in a row without connecting (see [`gave_up_wait`]).
    pub ends: u32,
}

#[derive(Default)]
struct HubState {
    stop: bool,
    kick: bool,
    incoming: Vec<(i64, Box<dyn PushStream>)>,
    ended: Vec<i64>,
    entries: HashMap<i64, Entry>,
}

struct HubShared {
    state: Mutex<HubState>,
    wake: Notify,
}

impl HubShared {
    fn set_status(&self, id: i64, status: PushStatus) {
        if let Some(e) = lock(&self.state).entries.get_mut(&id) {
            e.status = status;
            match status {
                PushStatus::Connected => e.ends = 0,
                PushStatus::GaveUp { .. } => e.ends += 1,
                _ => {}
            }
        }
    }

    /// The wait before a new stream after this one ends now.
    fn retry_after_end(&self, id: i64) -> Duration {
        let ends = lock(&self.state).entries.get(&id).map_or(0, |e| e.ends);
        gave_up_wait(ends + 1)
    }
}

/// The push thread and the streams it keeps (see the module docs). Owned
/// by the sync loop's thread; dropping it stops it.
pub(crate) struct PushHub {
    shared: Arc<HubShared>,
    news: News,
    network_key: Option<String>,
    thread: Option<JoinHandle<()>>,
}

impl PushHub {
    /// A hub that reports to `news` and, when `network_key` is given (see
    /// [`NETWORK_CHANGE`]), reconnects when that system notification is
    /// posted. The thread starts with the first stream.
    pub(crate) fn new(news: News, network_key: Option<String>) -> Self {
        PushHub {
            shared: Arc::new(HubShared {
                state: Mutex::new(HubState::default()),
                wake: Notify::new(),
            }),
            news,
            network_key,
            thread: None,
        }
    }

    /// Starts the thread now, if it is not running: the network watcher
    /// then works before any account has a stream (launched offline, the
    /// network coming back still says so). True when it runs.
    pub(crate) fn start(&mut self) -> bool {
        if self.thread.is_none() {
            let shared = self.shared.clone();
            let news = self.news.clone();
            let key = self.network_key.clone();
            match std::thread::Builder::new()
                .name("doormat-push".into())
                .spawn(move || run(shared, news, key))
            {
                Ok(t) => self.thread = Some(t),
                Err(e) => crate::health::log(&format!("cannot start the push thread: {e}")),
            }
        }
        self.thread.is_some()
    }

    /// Keeps `stream` open for `account`, replacing a stream it had. The
    /// count of ends in a row carries over from that stream, unless the
    /// account changed (a new sign-in starts again).
    pub(crate) fn watch(&mut self, account: i64, identity: MadeFor, stream: Box<dyn PushStream>) {
        if !self.start() {
            return;
        }
        let mut st = lock(&self.shared.state);
        let ends = st
            .entries
            .get(&account)
            .filter(|e| e.identity == identity)
            .map_or(0, |e| e.ends);
        st.entries.insert(
            account,
            Entry {
                identity,
                status: PushStatus::Connecting,
                ends,
            },
        );
        st.incoming.push((account, stream));
        drop(st);
        self.shared.wake.notify_one();
    }

    /// Ends the account's stream, if it has one.
    pub(crate) fn unwatch(&mut self, account: i64) {
        let mut st = lock(&self.shared.state);
        if st.entries.remove(&account).is_some() {
            st.ended.push(account);
            drop(st);
            self.shared.wake.notify_one();
        }
    }

    /// Every stream checks its connection now (see the module docs).
    pub(crate) fn kick(&self) {
        if self.thread.is_some() {
            lock(&self.shared.state).kick = true;
            self.shared.wake.notify_one();
        }
    }

    /// The accounts given to the hub, with what their stream was made for
    /// and how it is doing.
    pub(crate) fn entries(&self) -> Vec<EntryView> {
        lock(&self.shared.state)
            .entries
            .iter()
            .map(|(id, e)| EntryView {
                id: *id,
                made_for: e.identity.clone(),
                status: e.status,
                ends: e.ends,
            })
            .collect()
    }

    /// Ends the thread and waits for it, which is at once.
    pub(crate) fn stop(&mut self) {
        lock(&self.shared.state).stop = true;
        self.shared.wake.notify_one();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for PushHub {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The push thread.
fn run(shared: Arc<HubShared>, news: News, network_key: Option<String>) {
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            crate::health::log(&format!("cannot start the push runtime: {e}"));
            return;
        }
    };
    rt.block_on(hub(shared, news, network_key));
    rt.shutdown_background();
}

/// One stream's controls.
struct Control {
    kick: Notify,
}

async fn hub(shared: Arc<HubShared>, news: News, network_key: Option<String>) {
    let network = network_key.as_deref().and_then(crate::netwatch::NetWatch::new);
    let mut tasks: HashMap<i64, (tokio::task::JoinHandle<()>, Arc<Control>)> = HashMap::new();
    loop {
        let woken = shared.wake.notified();
        let (incoming, ended, kick) = {
            let mut st = lock(&shared.state);
            if st.stop {
                break;
            }
            (std::mem::take(&mut st.incoming), std::mem::take(&mut st.ended), std::mem::take(&mut st.kick))
        };
        for id in ended {
            if let Some((task, _)) = tasks.remove(&id) {
                task.abort();
            }
        }
        for (id, stream) in incoming {
            if let Some((task, _)) = tasks.remove(&id) {
                task.abort();
            }
            let control = Arc::new(Control { kick: Notify::new() });
            let task = tokio::spawn(keep(id, stream, control.clone(), shared.clone(), news.clone()));
            tasks.insert(id, (task, control));
        }
        if kick {
            kick_all(&tasks, &news, PushNoticeKind::Kicked);
        }
        match &network {
            Some(n) => {
                if let Either::B(()) = race(woken, n.changed()).await {
                    kick_all(&tasks, &news, PushNoticeKind::NetworkChanged);
                }
            }
            None => woken.await,
        }
    }
    for (task, _) in tasks.into_values() {
        task.abort();
    }
}

fn kick_all(tasks: &HashMap<i64, (tokio::task::JoinHandle<()>, Arc<Control>)>, news: &News, kind: PushNoticeKind) {
    for (_, control) in tasks.values() {
        control.kick.notify_one();
    }
    news(PushNotice {
        account_id: 0,
        at: SystemTime::now(),
        kind,
    });
}

/// Errors after which calling again cannot help until the account changes.
fn permanent(e: &BackendError) -> bool {
    matches!(e, BackendError::Auth(_) | BackendError::Config(_) | BackendError::Refused(_))
}

/// Keeps one account's stream open until it gives up or is aborted.
async fn keep(id: i64, mut stream: Box<dyn PushStream>, control: Arc<Control>, shared: Arc<HubShared>, news: News) {
    let tell = |kind| {
        news(PushNotice {
            account_id: id,
            at: SystemTime::now(),
            kind,
        })
    };
    let mut backoff = Backoff::new(id);
    let mut open_since: Option<Instant> = None;
    loop {
        let got = race(stream.next(), control.kick.notified()).await;
        match got {
            Either::A(Ok(PushEvent::Connected)) => {
                open_since = Some(Instant::now());
                shared.set_status(id, PushStatus::Connected);
                tell(PushNoticeKind::Connected);
            }
            Either::A(Ok(PushEvent::Changed)) => tell(PushNoticeKind::Changed),
            Either::A(Err(e)) => {
                if open_since.take().is_some_and(|t| t.elapsed() >= HEALTHY) {
                    backoff.reset();
                }
                if permanent(&e) {
                    let auth = matches!(e, BackendError::Auth(_));
                    let retry_in = (!auth).then(|| shared.retry_after_end(id));
                    shared.set_status(id, PushStatus::GaveUp { auth, at: Instant::now() });
                    tell(PushNoticeKind::GaveUp {
                        reason: e.to_string(),
                        retry_in,
                    });
                    return;
                }
                let wait = backoff.next();
                shared.set_status(id, PushStatus::Waiting);
                tell(PushNoticeKind::Lost {
                    reason: e.to_string(),
                    retry_in: wait,
                });
                if let Either::B(()) = race(tokio::time::sleep(wait), control.kick.notified()).await {
                    backoff.reset();
                }
                shared.set_status(id, PushStatus::Connecting);
            }
            Either::B(()) => {
                // The network changed. A connection being made starts
                // again; an open one that may be bound to an interface that
                // is gone is reopened.
                backoff.reset();
                if open_since.is_some_and(|t| t.elapsed() >= FRESH) {
                    stream.reset();
                    open_since = None;
                    shared.set_status(id, PushStatus::Connecting);
                }
            }
        }
    }
}

/// Exponential backoff with jitter: each wait is drawn between half and
/// all of a bound that doubles from [`RETRY_FIRST`] to [`RETRY_MAX`].
struct Backoff {
    bound: Duration,
    seed: u64,
}

impl Backoff {
    fn new(salt: i64) -> Self {
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        Backoff {
            bound: RETRY_FIRST,
            seed: (now ^ (salt as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)) | 1,
        }
    }

    fn reset(&mut self) {
        self.bound = RETRY_FIRST;
    }

    fn next(&mut self) -> Duration {
        // xorshift64: enough to spread retries; nothing depends on it.
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        let fraction = 0.5 + (self.seed >> 11) as f64 / (1u64 << 53) as f64 / 2.0;
        let wait = self.bound.mul_f64(fraction);
        self.bound = (self.bound * 2).min(RETRY_MAX);
        wait
    }
}

pub(crate) enum Either<A, B> {
    A(A),
    B(B),
}

/// Runs both futures until one ends, `a` first when both are ready.
pub(crate) async fn race<A: Future, B: Future>(a: A, b: B) -> Either<A::Output, B::Output> {
    let mut a = pin!(a);
    let mut b = pin!(b);
    std::future::poll_fn(|cx| {
        if let Poll::Ready(v) = a.as_mut().poll(cx) {
            return Poll::Ready(Either::A(v));
        }
        if let Poll::Ready(v) = b.as_mut().poll(cx) {
            return Poll::Ready(Either::B(v));
        }
        Poll::Pending
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ended_stream_is_retried_ever_later_up_to_eight_hours() {
        let mins: Vec<u64> = (1..=7).map(|n| gave_up_wait(n).as_secs() / 60).collect();
        assert_eq!(mins, [30, 60, 120, 240, 480, 480, 480]);
        assert_eq!(gave_up_wait(0), RETRY_GAVE_UP);
        assert_eq!(gave_up_wait(u32::MAX), RETRY_GAVE_UP_MAX);
    }

    #[test]
    fn backoff_doubles_with_jitter_up_to_the_cap_and_resets() {
        let mut b = Backoff::new(7);
        let waits: Vec<Duration> = (0..12).map(|_| b.next()).collect();
        let mut bound = RETRY_FIRST;
        for w in &waits {
            assert!(*w >= bound / 2 && *w <= bound, "{w:?} outside {bound:?}");
            bound = (bound * 2).min(RETRY_MAX);
        }
        assert!(waits[11] >= RETRY_MAX / 2, "capped at five minutes: {:?}", waits[11]);
        b.reset();
        assert!(b.next() <= RETRY_FIRST);
    }
}
