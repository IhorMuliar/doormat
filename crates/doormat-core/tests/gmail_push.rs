//! Instant mail for Gmail accounts through the real sync loop, against the
//! fake Gmail API and the fake IMAP server of doormat-gmail's tests: a
//! change on one account's IDLE connection syncs and announces that
//! account only; each account has its own connection; an account without
//! the IMAP scope stays on polling until a new sign-in (made by another
//! process while the loop runs) grants it; the timer relaxes only while
//! the connection is healthy; a refused IMAP sign-in ends in polling,
//! never in a reconnect loop or an error in the sync state. No Google
//! account is involved.

#[path = "../../doormat-gmail/tests/fake/mod.rs"]
mod fake;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use doormat_core::{
    AccountKind, AccountSetup, Arrival, CoreError, Doormat, InstantMail, Local, LoopOptions, MemorySecrets,
    PushNotice, PushNoticeKind, PushOffer, Secret, SecretSource, SecretStore, SyncLoop, SyncObserver, SyncOptions,
    SyncState, Syncer,
};
use doormat_gmail::{ImapTiming, MODIFY_SCOPE, SCOPE};
use fake::imap::{INVALID_CREDENTIALS, ImapFake};
use fake::{Fake, simple};

const ME: &str = "me@gmail.com";
const WORK: &str = "work@company.example";

/// Secrets shared between the test, the facade and the loop.
struct Shared(Arc<MemorySecrets>);

impl SecretStore for Shared {
    fn get(&self, account: &str) -> Result<Option<Secret>, doormat_core::SecretError> {
        self.0.get(account)
    }
    fn set(&self, account: &str, secret: &Secret) -> Result<(), doormat_core::SecretError> {
        self.0.set(account, secret)
    }
    fn delete(&self, account: &str) -> Result<(), doormat_core::SecretError> {
        self.0.delete(account)
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

fn timing() -> ImapTiming {
    ImapTiming {
        echo: Duration::from_millis(300),
        command: Duration::from_secs(2),
        ..ImapTiming::default()
    }
}

#[derive(Debug, Clone)]
enum Event {
    State(SyncState),
    Arrived(Vec<Arrival>),
    Push(PushNotice),
    Changed,
}

/// Records every callback and acknowledges what arrives, as the app does
/// once its banners are shown.
struct Observer(Mutex<Sender<Event>>, Arc<Local>);

impl SyncObserver for Observer {
    fn changed(&self) {
        let _ = self.0.lock().unwrap().send(Event::Changed);
    }
    fn state(&self, state: &SyncState) {
        let _ = self.0.lock().unwrap().send(Event::State(state.clone()));
    }
    fn arrived(&self, mail: &[Arrival]) {
        let _ = self.0.lock().unwrap().send(Event::Arrived(mail.to_vec()));
        let ids: Vec<i64> = mail.iter().map(|a| a.summary.id).collect();
        self.1.acknowledge_arrivals(&ids).unwrap();
    }
    fn push(&self, notice: &PushNotice) {
        let _ = self.0.lock().unwrap().send(Event::Push(notice.clone()));
    }
}

/// A database with Gmail accounts on fake APIs, their IMAP served by one
/// fake, and the sync loop on it.
struct World {
    _dir: tempfile::TempDir,
    db: PathBuf,
    secrets: Arc<MemorySecrets>,
    imap: ImapFake,
    events: Receiver<Event>,
    sync: Option<SyncLoop>,
}

impl World {
    /// `apis[0]`'s token endpoint and client serve every account (the
    /// others accept its tokens).
    fn new(apis: &[&Fake]) -> World {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("doormat.db");
        let secrets = Arc::new(MemorySecrets::new());
        doormat_core::google::import_client(secrets.as_ref(), &apis[0].client_json(), None).unwrap();
        let imap = ImapFake::start();
        for api in apis {
            imap.serve(api, Some(timing()));
        }
        let (_tx, events) = channel();
        World { _dir: dir, db, secrets, imap, events, sync: None }
    }

    fn core(&self) -> Doormat {
        Doormat::open_with(&self.db, Box::new(Shared(self.secrets.clone())), SyncOptions::default()).unwrap()
    }

    fn add(&self, api: &Fake, refresh_token: &str) -> i64 {
        let setup = AccountSetup {
            kind: AccountKind::Gmail,
            address: String::new(),
            server_url: api.url.clone(),
            google_client: None,
        };
        self.core().add_account(setup, SecretSource::New(Secret::new(refresh_token))).unwrap().id
    }

    fn start(&mut self, interval: Duration) {
        let local = Arc::new(Local::open(&self.db).unwrap());
        let syncer = Syncer::new(&local, Arc::new(Shared(self.secrets.clone())), SyncOptions::default());
        let (tx, events) = channel();
        self.events = events;
        let options = LoopOptions {
            interval,
            push_interval: Duration::from_secs(3600),
            busy_retry: Duration::from_millis(50),
            network_key: None,
            ..LoopOptions::default()
        };
        self.sync = Some(SyncLoop::start(syncer, Arc::new(Observer(Mutex::new(tx), local)), options).unwrap());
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

    /// Everything that comes within `d`.
    fn during(&self, d: Duration) -> Vec<Event> {
        let deadline = Instant::now() + d;
        let mut seen = Vec::new();
        while let Ok(e) = self.events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            seen.push(e);
        }
        seen
    }

    fn connected(&self, id: i64) -> Vec<Event> {
        self.until(Duration::from_secs(10), |e| {
            matches!(e, Event::Push(n) if n.account_id == id && n.kind == PushNoticeKind::Connected)
        })
    }
}

impl Drop for World {
    fn drop(&mut self) {
        if let Some(s) = self.sync.take() {
            s.stop();
        }
    }
}

fn subjects(events: &[Event]) -> Vec<(String, String)> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Arrived(mail) => Some(mail.iter().map(|a| (a.account_address.clone(), a.summary.subject.clone()))),
            _ => None,
        })
        .flatten()
        .collect()
}

fn errors(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::State(s) => s.error.clone(),
            _ => None,
        })
        .collect()
}

fn two_mailboxes() -> (Fake, Fake) {
    let a = Fake::start(ME);
    let b = Fake::start(WORK);
    b.state().open = true;
    a.state().refresh_tokens.insert("rt-work".into());
    let old = now_ms() - 3 * 86_400_000;
    a.state().add(simple("a1", old, &["INBOX"], "Old order"));
    b.state().add(simple("b1", old, &["INBOX"], "Old standup"));
    (a, b)
}

#[test]
fn a_change_on_one_accounts_connection_syncs_and_announces_that_account_only() {
    let (a, b) = two_mailboxes();
    let mut w = World::new(&[&a, &b]);
    let me = w.add(&a, "rt-initial");
    let work = w.add(&b, "rt-work");
    w.start(Duration::from_secs(3600));
    w.connected(me);
    w.connected(work);
    w.during(Duration::from_millis(500));
    // One connection each, both idling on the inbox.
    assert_eq!((w.imap.idling(ME), w.imap.idling(WORK)), (1, 1));
    assert_eq!(w.imap.state().connections, 2);

    let work_history = b.count("/history");
    a.state().add(simple("a9", now_ms(), &["INBOX", "UNREAD"], "Your code is 551122"));
    let t = Instant::now();
    assert_eq!(w.imap.send(ME, b"* 2 EXISTS\r\n* 1 RECENT\r\n"), 1);
    let seen = w.until(Duration::from_secs(5), |e| matches!(e, Event::Arrived(..)));
    let latency = t.elapsed();
    assert_eq!(subjects(&seen), [(ME.to_owned(), "Your code is 551122".to_owned())]);
    assert!(latency < Duration::from_secs(2), "{latency:?}");
    eprintln!("IMAP EXISTS to arrived, fake servers: {latency:?}");
    // The echo pass runs too; neither touched the other account.
    let later = w.during(Duration::from_millis(800));
    assert!(subjects(&later).is_empty(), "announced once: {later:?}");
    assert_eq!(b.count("/history"), work_history, "the other account was not synced");
    assert!(errors(&later).is_empty());
}

#[test]
fn an_account_without_the_imap_scope_is_polled_until_a_new_sign_in_grants_it() {
    let a = Fake::start(ME);
    a.state().granted_scope = MODIFY_SCOPE.into();
    let mut w = World::new(&[&a]);
    let me = w.add(&a, "rt-initial");
    let item = w.secrets.get(ME).unwrap().unwrap();
    assert!(item.expose().contains(MODIFY_SCOPE), "the granted scope is stored with the token");
    assert_eq!(w.core().instant_mail().unwrap(), [(me, InstantMail::NeedsSignIn)]);

    w.start(Duration::from_secs(1));
    // Polled on the 1 s timer, never connected, never an error.
    let passes = a.count("/labels");
    let seen = w.during(Duration::from_millis(2600));
    assert!(a.count("/labels") >= passes + 2, "the timer keeps polling");
    assert_eq!(w.imap.state().connections, 0);
    assert!(!seen.iter().any(|e| matches!(e, Event::Push(n) if n.account_id == me)));
    assert!(errors(&seen).is_empty(), "{:?}", errors(&seen));

    // Another process signs in again, granting full mail access: the
    // running loop picks it up and connects, without a restart.
    a.state().granted_scope = SCOPE.into();
    a.state().refresh_tokens.insert("rt-full".into());
    let other = w.core();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match other.sign_in_again(me, Secret::new("rt-full"), None) {
            Ok(_) => break,
            Err(CoreError::Busy) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => panic!("{e}"),
        }
    }
    assert!(w.secrets.get(ME).unwrap().unwrap().expose().contains(r#""scope":"https://mail.google.com/""#));
    w.connected(me);
    assert_eq!(w.imap.state().connections, 1);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !matches!(other.instant_mail().unwrap()[0].1, InstantMail::Connected { .. }) {
        assert!(Instant::now() < deadline, "{:?}", other.instant_mail().unwrap());
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_timer_relaxes_only_while_the_connection_is_healthy_and_a_refused_login_ends_in_polling() {
    let a = Fake::start(ME);
    let mut w = World::new(&[&a]);
    let me = w.add(&a, "rt-initial");
    w.start(Duration::from_secs(1));
    w.connected(me);
    w.during(Duration::from_millis(300));
    // Connected: the 1 s timer waits the push interval (an hour) instead.
    let passes = a.count("/labels");
    w.during(Duration::from_millis(2500));
    assert_eq!(a.count("/labels"), passes, "no timed pass while the connection is healthy");

    // Gmail drops the connection and then refuses the IMAP sign-in.
    w.imap.state().refuse = Some(INVALID_CREDENTIALS.into());
    w.imap.hang_up(ME);
    let seen = w.until(Duration::from_secs(10), |e| {
        matches!(e, Event::Push(n) if matches!(n.kind, PushNoticeKind::GaveUp { .. }))
    });
    let gave_up = seen
        .iter()
        .find_map(|e| match e {
            Event::Push(PushNotice { kind: PushNoticeKind::GaveUp { reason, retry_in }, .. }) => Some((reason.clone(), *retry_in)),
            _ => None,
        })
        .unwrap();
    assert!(gave_up.0.contains("AUTHENTICATIONFAILED"), "{gave_up:?}");
    assert_eq!(gave_up.1, Some(Duration::from_secs(30 * 60)), "tried again in half an hour, not in a loop");
    let logins = w.imap.state().logins;

    // Polling again at the 1 s timer; no more sign-ins, even when a sync is
    // asked for; and the sync state shows nothing wrong.
    let passes = a.count("/labels");
    w.sync.as_ref().unwrap().sync_now();
    let later = w.during(Duration::from_millis(2500));
    assert!(a.count("/labels") >= passes + 2, "the timer is back to its interval");
    assert_eq!(w.imap.state().logins, logins, "no reconnect storm");
    assert!(errors(&seen).is_empty() && errors(&later).is_empty(), "{:?}", errors(&later));
    match &w.core().instant_mail().unwrap()[0].1 {
        InstantMail::Polling { reason } => assert!(reason.contains("refused the IMAP sign-in"), "{reason}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_loop_that_is_not_running_is_reported_as_such() {
    let a = Fake::start(ME);
    let w = World::new(&[&a]);
    let me = w.add(&a, "rt-initial");
    assert_eq!(w.core().instant_mail().unwrap(), [(me, InstantMail::NotRunning)]);
    // A record left by a process that is gone reads the same.
    let mut store = doormat_store::Store::open(&w.db).unwrap();
    let dead = r#"{"pid":999999,"state":"connected","detail":"","since":1}"#;
    store.set_account_setting(doormat_store::AccountId(me), "push", Some(dead)).unwrap();
    assert_eq!(w.core().instant_mail().unwrap(), [(me, InstantMail::NotRunning)]);
    let path: &Path = &w.db;
    assert!(path.exists());
}

/// A sign-in another process completes after this side's last pass: the
/// cached backend is older than the account, so it offers no stream
/// labelled as the new sign-in; a pass makes a current one, whose stream
/// carries the new mark.
#[test]
fn a_stream_is_never_labelled_with_a_sign_in_newer_than_its_backend() {
    let a = Fake::start(ME);
    let w = World::new(&[&a]);
    let me = w.add(&a, "rt-initial");
    let local = Local::open(&w.db).unwrap();
    let mut syncer = Syncer::new(&local, Arc::new(Shared(w.secrets.clone())), SyncOptions::default());
    syncer.sync_account(me).unwrap();
    assert!(matches!(syncer.push_offer(me), PushOffer::Stream(_, None)));
    a.state().refresh_tokens.insert("rt-again".into());
    w.core().sign_in_again(me, Secret::new("rt-again"), None).unwrap();
    let mark = syncer.sign_in_mark(me);
    assert!(mark.is_some());
    assert!(matches!(syncer.push_offer(me), PushOffer::Stale), "the old backend offers nothing");
    syncer.sync_account(me).unwrap();
    match syncer.push_offer(me) {
        PushOffer::Stream(_, made_under) => assert_eq!(made_under, mark),
        _ => panic!("a current backend offers a stream"),
    }
}

/// A re-sign-in that granted only gmail.modify, made by another process
/// while the loop holds a connection: the loop's next pass rebuilds the
/// backend, which cannot push, and the old connection is dropped, so the
/// timer is back to its interval.
#[test]
fn a_new_sign_in_without_the_imap_scope_ends_the_old_connection() {
    let a = Fake::start(ME);
    let mut w = World::new(&[&a]);
    let me = w.add(&a, "rt-initial");
    w.start(Duration::from_secs(1));
    w.connected(me);
    w.during(Duration::from_millis(300));
    assert_eq!(w.imap.idling(ME), 1);
    a.state().granted_scope = MODIFY_SCOPE.into();
    a.state().refresh_tokens.insert("rt-narrow".into());
    let other = w.core();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match other.sign_in_again(me, Secret::new("rt-narrow"), None) {
            Ok(_) => break,
            Err(CoreError::Busy) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => panic!("{e}"),
        }
    }
    // The relaxed timer would wait an hour: a change on the old connection
    // brings the pass that notices the new sign-in.
    w.imap.send(ME, b"* 3 EXISTS\r\n");
    assert!(w.imap.wait_for(Duration::from_secs(5), |s| s.connections == 1) && wait_until(|| w.imap.idling(ME) == 0));
    let passes = a.count("/labels");
    w.during(Duration::from_millis(2500));
    assert!(a.count("/labels") >= passes + 2, "polled on the 1 s timer again");
    assert_eq!(w.imap.state().connections, 1, "no new connection for a grant without IMAP");
    assert_eq!(other.instant_mail().unwrap(), [(me, InstantMail::NeedsSignIn)]);
}

fn wait_until(what: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if what() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    what()
}
