//! The sync loop against a fake server whose calls can be held open: the
//! window's calls never wait for a pass, a local action reaches the server
//! without being asked twice, `changed` comes only after a real change, and
//! errors, a lock held by another process and stopping mid-call are all
//! handled without spinning.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use doormat_core::{
    Connector, Local, LoopOptions, MailList, MemorySecrets, Secret, SecretStore, SyncLoop, SyncObserver,
    SyncOptions, SyncState, Syncer, UserAction,
};
use doormat_model::{
    AccountKind, Action, Address, Backend, BackendError, BackendResult, Changes, Cursor, FetchedMessage, Mailbox,
    RemoteId, Role,
};
use doormat_store::Store;
use tokio::sync::Notify;

const ADDRESS: &str = "me@doormat.test";

/// The fake server's state.
#[derive(Default)]
struct Server {
    messages: Mutex<HashMap<RemoteId, FetchedMessage>>,
    /// Bumped by every change; the change cursor is this number.
    version: AtomicU32,
    /// Hold every call open until released.
    hold: AtomicBool,
    released: Notify,
    /// Answer every call with a network error.
    offline: AtomicBool,
    calls: AtomicU32,
    applied: Mutex<Vec<(RemoteId, Action)>>,
    /// Told the name of each call as it starts.
    entered: Mutex<Option<Sender<&'static str>>>,
}

impl Server {
    fn with_mail() -> Arc<Server> {
        let s = Server::default();
        let mut m = s.messages.lock().unwrap();
        for i in 0..30 {
            let mailbox = if i % 10 == 9 { "junk" } else { "in" };
            let id = format!("r{i}");
            m.insert(
                id.clone(),
                FetchedMessage {
                    remote_id: id,
                    mailbox_ids: vec![mailbox.into()],
                    received_at: 1_700_000_000 + i,
                    subject: format!("Message {i}"),
                    from: vec![Address { name: Some("Sender".into()), email: "s@example.com".into() }],
                    to: vec![Address { name: None, email: ADDRESS.into() }],
                    html: Some(format!("<p>Body of message {i}, with a <a href=\"https://x.example/{i}\">link</a>.</p>")),
                    ..Default::default()
                },
            );
        }
        drop(m);
        Arc::new(s)
    }

    fn change(&self, id: &str, f: impl FnOnce(&mut FetchedMessage)) {
        f(self.messages.lock().unwrap().get_mut(id).unwrap());
        self.version.fetch_add(1, Ordering::SeqCst);
    }

    fn release(&self) {
        self.hold.store(false, Ordering::SeqCst);
        self.released.notify_waiters();
    }

    /// Every call starts here: counted, announced, held while `hold` is on
    /// (an async wait, as a slow network is), failed while `offline`.
    async fn enter(&self, call: &'static str) -> BackendResult<()> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(tx) = self.entered.lock().unwrap().as_ref() {
            let _ = tx.send(call);
        }
        loop {
            let released = self.released.notified();
            if !self.hold.load(Ordering::SeqCst) {
                break;
            }
            released.await;
        }
        if self.offline.load(Ordering::SeqCst) {
            return Err(BackendError::Network("connection refused".into()));
        }
        Ok(())
    }
}

struct Fake(Arc<Server>);

impl Backend for Fake {
    async fn mailboxes(&self) -> BackendResult<Vec<Mailbox>> {
        self.0.enter("mailboxes").await?;
        let mb = |id: &str, role| Mailbox { remote_id: id.into(), name: id.into(), role };
        Ok(vec![mb("in", Role::Inbox), mb("arch", Role::Archive), mb("junk", Role::Junk), mb("trash", Role::Trash)])
    }

    async fn changes(&self, since: Option<&Cursor>) -> BackendResult<Changes> {
        self.0.enter("changes").await?;
        let now = self.0.version.load(Ordering::SeqCst).to_string();
        let upserted = if since.is_some_and(|c| c.0 == now) {
            Vec::new()
        } else {
            self.0.messages.lock().unwrap().keys().cloned().collect()
        };
        Ok(Changes { upserted, removed: Vec::new(), cursor: Cursor(now), has_more: false })
    }

    async fn fetch(&self, ids: &[RemoteId]) -> BackendResult<Vec<FetchedMessage>> {
        self.0.enter("fetch").await?;
        let m = self.0.messages.lock().unwrap();
        Ok(ids.iter().filter_map(|id| m.get(id).cloned()).collect())
    }

    async fn apply(&self, id: &RemoteId, action: &Action) -> BackendResult<()> {
        self.0.enter("apply").await?;
        self.0.applied.lock().unwrap().push((id.clone(), action.clone()));
        self.0.change(id, |m| match action {
            Action::Dismiss => m.mailbox_ids = vec!["arch".into()],
            Action::Trash => m.mailbox_ids = vec!["trash".into()],
            Action::Restore => m.mailbox_ids = vec!["in".into()],
            Action::SetSeen(v) => m.seen = *v,
            Action::SetFlagged(v) => m.flagged = *v,
        });
        Ok(())
    }
}

struct FakeConnector(Arc<Server>);

impl Connector for FakeConnector {
    type Backend = Fake;

    fn connect(&self, _url: &str, _address: &str, _secret: &Secret) -> Result<Fake, BackendError> {
        Ok(Fake(self.0.clone()))
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Event {
    Changed,
    State(SyncState),
}

struct Observer(Mutex<Sender<Event>>);

impl SyncObserver for Observer {
    fn changed(&self) {
        let _ = self.0.lock().unwrap().send(Event::Changed);
    }

    fn state(&self, state: &SyncState) {
        let _ = self.0.lock().unwrap().send(Event::State(state.clone()));
    }
}

/// A database with one account on the fake server, the window's handle on
/// it, and a running loop.
struct World {
    _dir: tempfile::TempDir,
    local: Local,
    server: Arc<Server>,
    events: Receiver<Event>,
    sync: Option<SyncLoop>,
}

fn new_db(db: &Path) {
    let mut s = Store::open(db).unwrap();
    s.add_account(AccountKind::Jmap, ADDRESS, Some("https://fake.invalid")).unwrap();
}

impl World {
    fn start(interval: Duration) -> World {
        Self::start_with(interval, |_| {})
    }

    fn start_with(interval: Duration, before: impl FnOnce(&Path)) -> World {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("doormat.db");
        new_db(&db);
        before(&db);
        let local = Local::open(&db).unwrap();
        let server = Server::with_mail();
        let secrets = MemorySecrets::new();
        secrets.set(ADDRESS, &Secret::new("pw")).unwrap();
        let syncer = Syncer::with_connector(&local, Arc::new(secrets), SyncOptions::default(), FakeConnector(server.clone()));
        let (tx, events) = channel();
        let options = LoopOptions { interval, busy_retry: Duration::from_millis(200), ..LoopOptions::default() };
        let sync = SyncLoop::start(syncer, Arc::new(Observer(Mutex::new(tx))), options).unwrap();
        World { _dir: dir, local, server, events, sync: Some(sync) }
    }

    fn sync(&self) -> &SyncLoop {
        self.sync.as_ref().unwrap()
    }

    /// Events until one matches, failing after `within`.
    fn until(&self, within: Duration, what: impl Fn(&Event) -> bool) -> Vec<Event> {
        let deadline = Instant::now() + within;
        let mut seen = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(left) {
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

    /// Events until a job has ended (the state is idle again).
    fn until_idle(&self) -> Vec<Event> {
        self.until(Duration::from_secs(10), |e| matches!(e, Event::State(s) if !s.busy))
    }

    fn quiet_for(&self, d: Duration) -> Vec<Event> {
        let deadline = Instant::now() + d;
        let mut seen = Vec::new();
        while let Ok(e) = self.events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            seen.push(e);
        }
        seen
    }
}

/// The tests here run one at a time: two of them measure the process's CPU
/// time, which the others would add to.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

/// CPU time this process has used (user + system).
fn cpu_time() -> Duration {
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: `u` is a valid, writable rusage.
    assert_eq!(unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) }, 0);
    let tv = |t: libc::timeval| Duration::from_secs(t.tv_sec as u64) + Duration::from_micros(t.tv_usec as u64);
    tv(u.ru_utime) + tv(u.ru_stime)
}

/// The heart of the design: while the sync thread waits on a slow server,
/// every call the window makes returns at once, on its own connection.
#[test]
fn window_calls_return_at_once_while_a_pass_waits_on_the_network() {
    let _serial = serial();
    let w = World::start(Duration::from_secs(3600));
    let first = w.until_idle();
    assert!(first.contains(&Event::Changed), "the first pass filled the lists: {first:?}");
    assert_eq!(w.local.count(MailList::Inbox).unwrap(), 27);
    assert_eq!(w.local.count(MailList::UnseenJunk).unwrap(), 3);

    // Hold the server, ask for a pass, and wait until it is inside a call.
    let (tx, entered) = channel();
    *w.server.entered.lock().unwrap() = Some(tx);
    w.server.hold.store(true, Ordering::SeqCst);
    w.sync().sync_now();
    let call = entered.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(call, "mailboxes", "the pass is waiting on the network");
    w.until(Duration::from_secs(5), |e| matches!(e, Event::State(s) if s.busy));

    let inbox = w.local.list(MailList::Inbox, 50, None).unwrap();
    let mut slowest = Duration::ZERO;
    let mut time = |f: &mut dyn FnMut()| {
        let t = Instant::now();
        f();
        slowest = slowest.max(t.elapsed());
    };
    for (round, row) in inbox.iter().take(20).enumerate() {
        time(&mut || assert_eq!(w.local.list(MailList::Inbox, 50, None).unwrap().len(), 27 - round));
        time(&mut || assert!(w.local.list(MailList::UnseenJunk, 50, None).unwrap().len() == 3));
        time(&mut || assert_eq!(w.local.count(MailList::UnseenJunk).unwrap(), 3));
        time(&mut || assert!(w.local.message(row.id).unwrap().unwrap().text.contains("Body of message")));
        time(&mut || w.local.apply_all(&[row.id], UserAction::Dismiss).unwrap());
        w.sync().flush_soon();
    }
    eprintln!("slowest window call while the pass was held: {slowest:?}");
    // Debug build, any machine: generous. The release figures are in the
    // decision record.
    assert!(slowest < Duration::from_millis(50), "slowest window call took {slowest:?}");
    assert_eq!(w.local.count(MailList::Inbox).unwrap(), 7);
    assert!(w.server.applied.lock().unwrap().is_empty(), "nothing sent while held");

    // Released: the pass ends, then the queued flush sends all 20 at once.
    w.server.release();
    let deadline = Instant::now() + Duration::from_secs(5);
    while w.server.applied.lock().unwrap().len() < 20 {
        assert!(Instant::now() < deadline, "the flush did not follow");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(w.server.applied.lock().unwrap().iter().all(|(_, a)| *a == Action::Dismiss));
}

/// A local action wakes the loop, and the server has it within a round
/// trip, with no pull behind it.
#[test]
fn a_put_away_reaches_the_server_without_waiting_for_the_timer() {
    let _serial = serial();
    let w = World::start(Duration::from_secs(3600));
    w.until_idle();
    let calls = w.server.calls.load(Ordering::SeqCst);
    let id = w.local.list(MailList::Inbox, 1, None).unwrap()[0].id;
    let t = Instant::now();
    w.local.apply(id, UserAction::Dismiss).unwrap();
    w.sync().flush_soon();
    let deadline = Instant::now() + Duration::from_secs(2);
    while w.server.applied.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "not sent within 2 s");
        std::thread::sleep(Duration::from_millis(1));
    }
    eprintln!("put-away reached the fake server after {:?}", t.elapsed());
    w.until_idle();
    assert_eq!(w.server.calls.load(Ordering::SeqCst), calls + 1, "one apply, no pull");
}

/// `changed` follows a pass that changed a list, never one that did not;
/// the state goes busy, then idle with the time of success.
#[test]
fn changed_comes_only_after_a_real_change() {
    let _serial = serial();
    let w = World::start_with(Duration::from_secs(3600), |db| {
        // Text made by an older converter: reconverted on the sync thread.
        Store::open(db).unwrap().set_converter_version(0).unwrap();
    });
    assert!(w.local.text_is_stale().unwrap());
    let first = w.until_idle();
    assert_eq!(first.iter().filter(|e| **e == Event::Changed).count(), 1, "{first:?}");
    let Some(Event::State(idle)) = first.last() else { unreachable!() };
    assert!(idle.last_success.is_some() && idle.error.is_none());
    assert!(!w.local.text_is_stale().unwrap(), "reconverted before the first pass");

    // Nothing new on the server: a pass, and no `changed`.
    w.sync().sync_now();
    let quiet = w.until_idle();
    assert!(!quiet.contains(&Event::Changed), "{quiet:?}");
    assert!(matches!(quiet.first(), Some(Event::State(s)) if s.busy));

    // Read on another device: a change.
    w.server.change("r0", |m| m.seen = true);
    w.sync().sync_now();
    assert!(w.until_idle().contains(&Event::Changed));

    // A local action flushed: the server now agrees with the screen, so
    // nothing a list shows changed.
    let id = w.local.list(MailList::Inbox, 1, None).unwrap()[0].id;
    w.local.apply(id, UserAction::Keep).unwrap();
    w.sync().flush_soon();
    let flushed = w.until_idle();
    assert!(!flushed.contains(&Event::Changed), "{flushed:?}");
    w.sync().sync_now();
    assert!(!w.until_idle().contains(&Event::Changed));
}

/// Offline: the error is in the state, the thread lives on, and the next
/// pass that succeeds clears it.
#[test]
fn errors_show_in_the_state_and_never_end_the_loop() {
    let _serial = serial();
    let w = World::start(Duration::from_secs(3600));
    w.until_idle();
    w.server.offline.store(true, Ordering::SeqCst);
    w.sync().sync_now();
    let Some(Event::State(failed)) = w.until_idle().pop() else { unreachable!() };
    let error = failed.error.expect("an error");
    assert!(error.contains(ADDRESS) && error.contains("network"), "{error}");
    let succeeded = failed.last_success;

    // Still alive; a wake runs at once despite the backoff.
    w.server.offline.store(false, Ordering::SeqCst);
    w.sync().sync_now();
    let Some(Event::State(ok)) = w.until_idle().pop() else { unreachable!() };
    assert_eq!(ok.error, None);
    assert!(ok.last_success > succeeded);
}

/// The CLI holds the sync lock: the loop waits, reported busy, retries
/// without spinning, and runs as soon as the lock is free.
#[test]
fn another_process_syncing_is_waited_for_without_spinning() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("doormat.db");
    new_db(&db);
    let lock_file = doormat_core::sync_lock_path(&std::fs::canonicalize(&db).unwrap());
    let held = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&lock_file).unwrap();
    held.lock().unwrap();

    let local = Local::open(&db).unwrap();
    let server = Server::with_mail();
    let secrets = MemorySecrets::new();
    secrets.set(ADDRESS, &Secret::new("pw")).unwrap();
    let syncer = Syncer::with_connector(&local, Arc::new(secrets), SyncOptions::default(), FakeConnector(server.clone()));
    let (tx, events) = channel();
    let options = LoopOptions { busy_retry: Duration::from_millis(200), ..LoopOptions::default() };
    let w = World { _dir: dir, local, server, events, sync: None };
    let sync = SyncLoop::start(syncer, Arc::new(Observer(Mutex::new(tx))), options).unwrap();

    w.until(Duration::from_secs(5), |e| matches!(e, Event::State(s) if s.busy));
    let cpu = cpu_time();
    let waited = w.quiet_for(Duration::from_millis(1500));
    let used = cpu_time() - cpu;
    assert!(waited.is_empty(), "still busy, nothing else to say: {waited:?}");
    assert_eq!(w.server.calls.load(Ordering::SeqCst), 0, "no server call while the lock is held");
    assert!(used < Duration::from_millis(50), "{used:?} of CPU in 1.5 s of waiting");

    drop(held);
    let t = Instant::now();
    let done = w.until_idle();
    assert!(done.contains(&Event::Changed));
    assert!(t.elapsed() < Duration::from_secs(2), "ran {:?} after the lock was freed", t.elapsed());
    sync.stop();
}

/// Between passes the process sits at 0% CPU, and stopping ends a pass
/// stuck on the network at once.
#[test]
fn idle_costs_no_cpu_and_stop_cancels_a_stuck_call() {
    let _serial = serial();
    let w = World::start(Duration::from_secs(3600));
    w.until_idle();
    let cpu = cpu_time();
    assert!(w.quiet_for(Duration::from_secs(2)).is_empty());
    let used = cpu_time() - cpu;
    assert!(used < Duration::from_millis(20), "{used:?} of CPU in 2 s idle");

    let (tx, entered) = channel();
    *w.server.entered.lock().unwrap() = Some(tx);
    w.server.hold.store(true, Ordering::SeqCst);
    w.sync().sync_now();
    entered.recv_timeout(Duration::from_secs(5)).unwrap();
    let mut w = w;
    let t = Instant::now();
    w.sync.take().unwrap().stop();
    assert!(t.elapsed() < Duration::from_millis(500), "stop took {:?}", t.elapsed());
    // The window's handle is unaffected.
    assert_eq!(w.local.count(MailList::Inbox).unwrap(), 27);
}
