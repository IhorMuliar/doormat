//! Push and new-mail announcements, against a fake server whose push
//! stream the test drives: a push event syncs that account within moments
//! and announces its new mail once; a batch comes in one call, newest
//! first; nothing is announced during a first sync or a relisting, or for
//! mail that is seen, junk, acted on here or too old; restarts announce
//! what came meanwhile once; a stream that fails is retried without
//! spinning, one refused password is not retried at all, and neither holds
//! the sync lock or delays a stop.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use doormat_core::{
    Arrival, Connector, Local, LoopOptions, MailList, MemorySecrets, PushNotice, PushNoticeKind, Secret, SyncLoop,
    SyncObserver, SyncOptions, SyncState, Syncer, UserAction,
};
use doormat_model::{
    AccountKind, Action, Address, Backend, BackendError, BackendResult, Changes, Cursor, FetchedMessage, Mailbox,
    PushEvent, PushFuture, PushStream, RemoteId, Role,
};
use doormat_store::Store;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

const ADDRESS: &str = "me@doormat.test";

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64
}

/// What a fake push stream does when it (re)connects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Connect {
    Ok,
    Offline,
    Refused,
}

#[derive(Default)]
struct Server {
    messages: Mutex<HashMap<RemoteId, FetchedMessage>>,
    version: AtomicU32,
    /// The next incremental `changes` says the cursor expired.
    expire: AtomicBool,
    /// The next `changes` fails as the network does.
    drop_next: AtomicBool,
    /// Passes seen, counted by their `mailboxes` call.
    passes: AtomicU32,
    /// Push: how a connection attempt ends, how many were made, and the
    /// sender of the open connection, if any.
    connect: Mutex<Option<Connect>>,
    connects: AtomicU32,
    open: Mutex<Option<UnboundedSender<BackendResult<PushEvent>>>>,
    /// Backends asked for a push stream.
    streams_made: AtomicU32,
}

impl Server {
    fn new(old: usize) -> Arc<Server> {
        let s = Arc::new(Server::default());
        *s.connect.lock().unwrap() = Some(Connect::Ok);
        let t = now() - 3 * 86_400;
        for i in 0..old {
            s.put(&format!("old{i}"), t + i as i64, "in", false);
        }
        s
    }

    /// A message on the server, as if delivered.
    fn put(&self, id: &str, received_at: i64, mailbox: &str, seen: bool) {
        self.messages.lock().unwrap().insert(
            id.into(),
            FetchedMessage {
                remote_id: id.into(),
                mailbox_ids: vec![mailbox.into()],
                received_at,
                seen,
                subject: format!("Subject {id}"),
                from: vec![Address { name: Some("Sender".into()), email: "s@example.com".into() }],
                text_plain: Some(format!("Your code is 4821 for {id}")),
                ..Default::default()
            },
        );
        self.version.fetch_add(1, Ordering::SeqCst);
    }

    /// Sends an event on the open push connection; false if none is open.
    fn push(&self, e: BackendResult<PushEvent>) -> bool {
        self.open.lock().unwrap().as_ref().is_some_and(|tx| tx.send(e).is_ok())
    }

    /// Ends the open push connection (the server went away).
    fn hang_up(&self) {
        self.open.lock().unwrap().take();
    }
}

struct Fake(Arc<Server>);

impl Backend for Fake {
    async fn mailboxes(&self) -> BackendResult<Vec<Mailbox>> {
        self.0.passes.fetch_add(1, Ordering::SeqCst);
        let mb = |id: &str, role| Mailbox { remote_id: id.into(), name: id.into(), role };
        Ok(vec![mb("in", Role::Inbox), mb("arch", Role::Archive), mb("junk", Role::Junk), mb("trash", Role::Trash)])
    }

    async fn changes(&self, since: Option<&Cursor>) -> BackendResult<Changes> {
        if since.is_some() && self.0.expire.swap(false, Ordering::SeqCst) {
            return Err(BackendError::CursorExpired);
        }
        if self.0.drop_next.swap(false, Ordering::SeqCst) {
            return Err(BackendError::Network("connection reset".into()));
        }
        let now = self.0.version.load(Ordering::SeqCst).to_string();
        let upserted = if since.is_some_and(|c| c.0 == now) {
            Vec::new()
        } else {
            self.0.messages.lock().unwrap().keys().cloned().collect()
        };
        Ok(Changes { upserted, removed: Vec::new(), cursor: Cursor(now), has_more: false })
    }

    async fn fetch(&self, ids: &[RemoteId]) -> BackendResult<Vec<FetchedMessage>> {
        let m = self.0.messages.lock().unwrap();
        Ok(ids.iter().filter_map(|id| m.get(id).cloned()).collect())
    }

    async fn apply(&self, id: &RemoteId, action: &Action) -> BackendResult<()> {
        if let Some(m) = self.0.messages.lock().unwrap().get_mut(id) {
            match action {
                Action::Dismiss => m.mailbox_ids = vec!["arch".into()],
                Action::SetSeen(v) => m.seen = *v,
                _ => {}
            }
        }
        self.0.version.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn push(&self) -> Option<Box<dyn PushStream>> {
        self.0.streams_made.fetch_add(1, Ordering::SeqCst);
        Some(Box::new(FakePush { server: self.0.clone(), rx: None }))
    }
}

struct FakePush {
    server: Arc<Server>,
    rx: Option<UnboundedReceiver<BackendResult<PushEvent>>>,
}

impl PushStream for FakePush {
    fn next(&mut self) -> PushFuture<'_> {
        Box::pin(async move {
            let Some(rx) = self.rx.as_mut() else {
                self.server.connects.fetch_add(1, Ordering::SeqCst);
                let how = self.server.connect.lock().unwrap().unwrap_or(Connect::Ok);
                return match how {
                    Connect::Offline => Err(BackendError::Network("connection refused".into())),
                    Connect::Refused => Err(BackendError::Auth("401".into())),
                    Connect::Ok => {
                        let (tx, rx) = unbounded_channel();
                        *self.server.open.lock().unwrap() = Some(tx);
                        self.rx = Some(rx);
                        Ok(PushEvent::Connected)
                    }
                };
            };
            match rx.recv().await {
                Some(Ok(e)) => Ok(e),
                Some(Err(e)) => {
                    self.rx = None;
                    Err(e)
                }
                None => {
                    self.rx = None;
                    Err(BackendError::Network("the server closed the push connection".into()))
                }
            }
        })
    }

    fn reset(&mut self) {
        self.rx = None;
    }
}

struct FakeConnector(Arc<Server>);

impl Connector for FakeConnector {
    type Backend = Fake;

    fn connect(&self, _url: &str, _address: &str, _secret: &Secret) -> Result<Fake, BackendError> {
        Ok(Fake(self.0.clone()))
    }
}

#[derive(Debug, Clone)]
enum Event {
    Changed,
    #[allow(dead_code)] // Shown when a test fails.
    State(SyncState),
    Arrived(Vec<Arrival>, Instant),
    Push(PushNotice),
}

struct Observer(Mutex<Sender<Event>>);

impl SyncObserver for Observer {
    fn changed(&self) {
        let _ = self.0.lock().unwrap().send(Event::Changed);
    }
    fn state(&self, state: &SyncState) {
        let _ = self.0.lock().unwrap().send(Event::State(state.clone()));
    }
    fn arrived(&self, mail: &[Arrival]) {
        let _ = self.0.lock().unwrap().send(Event::Arrived(mail.to_vec(), Instant::now()));
    }
    fn push(&self, notice: &PushNotice) {
        let _ = self.0.lock().unwrap().send(Event::Push(notice.clone()));
    }
}

struct World {
    dir: tempfile::TempDir,
    local: Local,
    server: Arc<Server>,
    events: Receiver<Event>,
    sync: Option<SyncLoop>,
}

fn options() -> LoopOptions {
    LoopOptions {
        interval: Duration::from_secs(3600),
        push_interval: Duration::from_secs(3600),
        busy_retry: Duration::from_millis(100),
        network_key: None,
        ..LoopOptions::default()
    }
}

fn secrets() -> Arc<MemorySecrets> {
    let s = MemorySecrets::new();
    doormat_core::SecretStore::set(&s, ADDRESS, &Secret::new("pw")).unwrap();
    Arc::new(s)
}

impl World {
    fn new(server: Arc<Server>) -> World {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("doormat.db");
        Store::open(&db).unwrap().add_account(AccountKind::Jmap, ADDRESS, Some("https://fake.invalid")).unwrap();
        let local = Local::open(&db).unwrap();
        let (_tx, events) = channel();
        World { dir, local, server, events, sync: None }
    }

    fn db(&self) -> std::path::PathBuf {
        self.dir.path().join("doormat.db")
    }

    fn start(&mut self, options: LoopOptions) {
        let syncer = Syncer::with_connector(&self.local, secrets(), SyncOptions::default(), FakeConnector(self.server.clone()));
        let (tx, events) = channel();
        self.events = events;
        self.sync = Some(SyncLoop::start(syncer, Arc::new(Observer(Mutex::new(tx))), options).unwrap());
    }

    fn stop(&mut self) {
        if let Some(s) = self.sync.take() {
            s.stop();
        }
    }

    fn until(&self, within: Duration, what: impl Fn(&Event) -> bool) -> Vec<Event> {
        let deadline = Instant::now() + within;
        let mut seen = Vec::new();
        loop {
            match self.events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(e) => {
                    let done = what(&e);
                    seen.push(e);
                    if done {
                        return seen;
                    }
                }
                Err(_) => panic!("timed out; events so far: {seen:?}"),
            }
        }
    }

    /// Everything until the loop has been quiet for `quiet`.
    fn settle(&self, quiet: Duration) -> Vec<Event> {
        let mut seen = Vec::new();
        while let Ok(e) = self.events.recv_timeout(quiet) {
            seen.push(e);
        }
        seen
    }

    /// Waits for the stream to connect and its catch-up pass to end.
    fn connected(&self) {
        self.until(Duration::from_secs(5), |e| matches!(e, Event::Push(n) if n.kind == PushNoticeKind::Connected));
        self.settle(Duration::from_millis(300));
    }
}

impl Drop for World {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The tests here run one at a time: they count attempts over time and
/// measure the process's CPU time.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn arrivals(events: &[Event]) -> Vec<Vec<String>> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Arrived(mail, _) => Some(mail.iter().map(|a| a.summary.subject.clone()).collect()),
            _ => None,
        })
        .collect()
}

/// The first sync announces none of the old mail; then a push event
/// syncs at once and announces the new message once, with its code;
/// another event with nothing new announces nothing.
#[test]
fn a_push_event_announces_new_mail_within_moments_and_once() {
    let _serial = serial();
    let mut w = World::new(Server::new(30));
    w.start(options());
    w.connected();
    assert_eq!(w.local.count(MailList::Inbox).unwrap(), 30);
    assert_eq!(w.server.streams_made.load(Ordering::SeqCst), 1);

    let mut latencies = Vec::new();
    for i in 0..10 {
        w.server.put(&format!("new{i}"), now(), "in", false);
        let t = Instant::now();
        assert!(w.server.push(Ok(PushEvent::Changed)));
        let seen = w.until(Duration::from_secs(5), |e| matches!(e, Event::Arrived(..)));
        let Some(Event::Arrived(mail, at)) = seen.last() else { unreachable!() };
        latencies.push(at.duration_since(t));
        assert_eq!(mail.len(), 1);
        assert_eq!(mail[0].summary.subject, format!("Subject new{i}"));
        assert_eq!(mail[0].summary.code.as_deref(), Some("4821"), "the code is on the row");
        assert_eq!(mail[0].account_address, ADDRESS);
        assert!(seen.iter().any(|e| matches!(e, Event::Changed)), "changed before arrived");
    }
    latencies.sort();
    eprintln!("push event to arrived, fake server: median {:?}, worst {:?}", latencies[5], latencies[9]);
    assert!(latencies[9] < Duration::from_secs(1));

    // Nothing new: a pass, and no announcement.
    assert!(w.server.push(Ok(PushEvent::Changed)));
    assert!(arrivals(&w.settle(Duration::from_millis(500))).is_empty());
}

/// A night's mail comes in one call, newest first, leaving out what is
/// seen, junk, or older than the window.
#[test]
fn a_batch_comes_in_one_call_newest_first_without_seen_junk_or_old_mail() {
    let _serial = serial();
    let mut w = World::new(Server::new(5));
    w.start(options());
    w.connected();
    let t = now();
    for i in 0..10 {
        w.server.put(&format!("night{i}"), t - 3600 * 8 + i * 600, "in", false);
    }
    w.server.put("read-on-phone", t - 60, "in", true);
    w.server.put("spam", t - 30, "junk", false);
    w.server.put("ancient", t - 3600 * 13, "in", false);
    assert!(w.server.push(Ok(PushEvent::Changed)));
    let seen = w.until(Duration::from_secs(5), |e| matches!(e, Event::Arrived(..)));
    let got = arrivals(&seen).remove(0);
    let want: Vec<String> = (0..10).rev().map(|i| format!("Subject night{i}")).collect();
    assert_eq!(got, want);
    assert!(arrivals(&w.settle(Duration::from_millis(300))).is_empty(), "one call");
}

/// Mail that came while the app was not running is announced once by the
/// first pass after launch; a second launch announces nothing again.
#[test]
fn mail_from_while_the_app_was_closed_is_announced_once_after_launch() {
    let _serial = serial();
    let mut w = World::new(Server::new(3));
    w.start(options());
    w.connected();
    w.stop();
    let t = now();
    w.server.put("while-closed-1", t - 3600, "in", false);
    w.server.put("while-closed-2", t - 60, "in", false);
    w.server.put("too-old", t - 3600 * 20, "in", false);
    w.start(options());
    let seen = w.until(Duration::from_secs(5), |e| matches!(e, Event::Arrived(..)));
    assert_eq!(arrivals(&seen), [["Subject while-closed-2", "Subject while-closed-1"]]);
    assert!(arrivals(&w.settle(Duration::from_millis(500))).is_empty());
    w.stop();
    w.start(options());
    w.connected();
    assert!(arrivals(&w.settle(Duration::from_millis(300))).is_empty());
}

/// A relisting (expired cursor) brings everything again: nothing is
/// announced, not even the message that arrived meanwhile, and mail
/// announced before is not announced again.
#[test]
fn nothing_is_announced_during_a_relisting() {
    let _serial = serial();
    let mut w = World::new(Server::new(20));
    w.start(options());
    w.connected();
    w.server.put("before", now(), "in", false);
    assert!(w.server.push(Ok(PushEvent::Changed)));
    w.until(Duration::from_secs(5), |e| matches!(e, Event::Arrived(..)));

    w.server.expire.store(true, Ordering::SeqCst);
    w.server.put("during", now(), "in", false);
    assert!(w.server.push(Ok(PushEvent::Changed)));
    let seen = w.settle(Duration::from_millis(500));
    assert!(arrivals(&seen).is_empty(), "{seen:?}");
    assert_eq!(w.local.count(MailList::Inbox).unwrap(), 22);
    let acc = Store::open(w.db()).unwrap().accounts().unwrap().remove(0);
    assert!(acc.caught_up && !acc.relisting, "caught up again after the relisting");
    w.server.put("after", now(), "in", false);
    assert!(w.server.push(Ok(PushEvent::Changed)));
    let seen = w.until(Duration::from_secs(5), |e| matches!(e, Event::Arrived(..)));
    assert_eq!(arrivals(&seen), [["Subject after"]]);
}

/// Mail the owner already acted on here before it could be announced is
/// not announced; nor is mail seen on another device meanwhile.
#[test]
fn mail_acted_on_before_the_announcement_is_not_announced() {
    let _serial = serial();
    let w = World::new(Server::new(2));
    let mut syncer = Syncer::with_connector(&w.local, secrets(), SyncOptions::default(), FakeConnector(w.server.clone()));
    syncer.sync().unwrap();
    assert!(syncer.take_arrivals().unwrap().is_empty(), "the first sync announces nothing");
    let t = now();
    w.server.put("dismissed-here", t, "in", false);
    w.server.put("flagged-here", t, "in", false);
    w.server.put("kept", t, "in", false);
    syncer.sync().unwrap();
    for (subject, action) in [("Subject dismissed-here", UserAction::Dismiss), ("Subject flagged-here", UserAction::Keep)] {
        let row = w.local.list(MailList::Inbox, 50, None).unwrap().into_iter().find(|r| r.subject == subject).unwrap();
        w.local.apply(row.id, action).unwrap();
    }
    let got: Vec<String> = syncer.take_arrivals().unwrap().into_iter().map(|a| a.summary.subject).collect();
    assert_eq!(got, ["Subject kept"]);
    // The banner's row, read again: gone from the inbox once handled.
    let kept = w.local.list(MailList::Inbox, 50, None).unwrap().into_iter().find(|r| r.subject == "Subject kept").unwrap();
    w.local.apply(kept.id, UserAction::Dismiss).unwrap();
    let (row, address) = w.local.row(kept.id).unwrap().unwrap();
    assert_eq!((row.location, address.as_str()), (doormat_core::Location::Dismissed, ADDRESS));
    assert!(w.local.row(999_999).unwrap().is_none());
}

/// While the stream is open the sync lock is free (another syncer runs a
/// pass), the timer waits the push interval, and the loop stops at once.
/// When the stream drops, the timer comes back to the interval.
#[test]
fn an_open_stream_holds_no_lock_lengthens_the_timer_and_never_delays_stop() {
    let _serial = serial();
    let mut w = World::new(Server::new(3));
    w.start(LoopOptions { interval: Duration::from_secs(1), push_interval: Duration::from_secs(3600), ..options() });
    w.connected();
    let mut other = Syncer::with_connector(&w.local, secrets(), SyncOptions::default(), FakeConnector(w.server.clone()));
    other.sync().expect("the lock is free while the stream is open");

    let passes = w.server.passes.load(Ordering::SeqCst);
    w.settle(Duration::from_millis(2500));
    assert_eq!(w.server.passes.load(Ordering::SeqCst), passes, "no timed pass while push is healthy");

    // The connection drops and cannot be made again: the 1 s timer is back.
    *w.server.connect.lock().unwrap() = Some(Connect::Offline);
    w.server.hang_up();
    w.until(Duration::from_secs(5), |e| matches!(e, Event::Push(n) if matches!(n.kind, PushNoticeKind::Lost { .. })));
    let passes = w.server.passes.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(2500));
    assert!(w.server.passes.load(Ordering::SeqCst) > passes, "the timer runs again");

    let t = Instant::now();
    w.stop();
    assert!(t.elapsed() < Duration::from_millis(500), "stop took {:?}", t.elapsed());
}

/// A server that refuses connections is retried with a doubling wait, not
/// in a loop; a refused password is not retried at all until a pass
/// succeeds, and then once.
#[test]
fn failing_streams_back_off_and_a_refused_password_is_not_retried() {
    let _serial = serial();
    let server = Server::new(3);
    *server.connect.lock().unwrap() = Some(Connect::Offline);
    let mut w = World::new(server);
    w.start(options());
    w.settle(Duration::from_millis(3500));
    let tries = w.server.connects.load(Ordering::SeqCst);
    // At 0, ~0.5-1 s, then ~1-2 s later, then ~2-4 s later.
    assert!((2..=4).contains(&tries), "{tries} attempts in 3.5 s");
    w.stop();

    *w.server.connect.lock().unwrap() = Some(Connect::Refused);
    w.server.connects.store(0, Ordering::SeqCst);
    w.start(options());
    w.until(Duration::from_secs(5), |e| matches!(e, Event::Push(n) if matches!(n.kind, PushNoticeKind::GaveUp { .. })));
    w.settle(Duration::from_millis(1500));
    assert_eq!(w.server.connects.load(Ordering::SeqCst), 1, "a refused password is tried once");
    *w.server.connect.lock().unwrap() = Some(Connect::Ok);
    w.sync.as_ref().unwrap().sync_now();
    w.until(Duration::from_secs(5), |e| matches!(e, Event::Push(n) if n.kind == PushNoticeKind::Connected));
    assert_eq!(w.server.connects.load(Ordering::SeqCst), 2, "a good pass gives it one new try");
}

unsafe extern "C" {
    fn notify_post(name: *const std::ffi::c_char) -> u32;
}

/// A network change (here a private notification standing in for the
/// system's) reopens an open connection older than a few seconds, and the
/// account is synced on reconnecting.
#[test]
fn a_network_change_reopens_the_connection() {
    let _serial = serial();
    let key = format!("dev.doormat.test.network.{}", std::process::id());
    let mut w = World::new(Server::new(3));
    w.start(LoopOptions { network_key: Some(key.clone()), ..options() });
    w.connected();
    assert_eq!(w.server.connects.load(Ordering::SeqCst), 1);
    std::thread::sleep(Duration::from_millis(3100));
    let passes = w.server.passes.load(Ordering::SeqCst);
    let name = std::ffi::CString::new(key).unwrap();
    // SAFETY: a valid NUL-terminated name.
    assert_eq!(unsafe { notify_post(name.as_ptr()) }, 0);
    w.until(Duration::from_secs(5), |e| matches!(e, Event::Push(n) if n.kind == PushNoticeKind::Connected));
    assert_eq!(w.server.connects.load(Ordering::SeqCst), 2);
    w.settle(Duration::from_millis(300));
    assert!(w.server.passes.load(Ordering::SeqCst) > passes, "synced after reconnecting");
}

/// CPU time this process has used (user + system).
fn cpu_time() -> Duration {
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: `u` is a valid, writable rusage.
    assert_eq!(unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) }, 0);
    let tv = |t: libc::timeval| Duration::from_secs(t.tv_sec as u64) + Duration::from_micros(t.tv_usec as u64);
    tv(u.ru_utime) + tv(u.ru_stime)
}

/// With a stream open and nothing happening, the process sits idle.
#[test]
fn an_open_stream_costs_no_cpu() {
    let _serial = serial();
    let mut w = World::new(Server::new(3));
    w.start(options());
    w.connected();
    let cpu = cpu_time();
    assert!(w.settle(Duration::from_secs(2)).is_empty());
    let used = cpu_time() - cpu;
    assert!(used < Duration::from_millis(20), "{used:?} of CPU in 2 s idle");
}

/// A pass asked for by push that fails (a stale connection after the
/// server restarted) is followed by a full pass seconds later, not left to
/// the long push timer.
#[test]
fn a_failed_push_pass_is_retried_soon() {
    let _serial = serial();
    let mut w = World::new(Server::new(3));
    w.start(options());
    w.connected();
    w.server.put("after-restart", now(), "in", false);
    w.server.drop_next.store(true, Ordering::SeqCst);
    let t = Instant::now();
    assert!(w.server.push(Ok(PushEvent::Changed)));
    let seen = w.until(Duration::from_secs(6), |e| matches!(e, Event::Arrived(..)));
    assert!(
        seen.iter().any(|e| matches!(e, Event::State(s) if s.error.as_deref() == Some("Offline"))),
        "{seen:?}"
    );
    assert_eq!(arrivals(&seen), [["Subject after-restart"]]);
    assert!(t.elapsed() >= Duration::from_secs(2) && t.elapsed() < Duration::from_secs(4), "{:?}", t.elapsed());
}
