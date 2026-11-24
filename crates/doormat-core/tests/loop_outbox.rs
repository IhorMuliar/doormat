//! The sync loop's outbox, file and board work against a fake server: a
//! send goes when its take-back window ends and is reported once; a file
//! asked for during a first sync that does not end arrives within moments;
//! pins whose day is over come down after a pass.

mod common;

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{Fake, FakeConnector, SendDoes};
use doormat_core::{
    Draft, Local, LoopOptions, MemorySecrets, OutgoingState, Secret, SecretStore, SyncLoop, SyncObserver, SyncOptions,
    SyncState, Syncer,
};
use doormat_model::{Action, AccountKind, AttachmentMeta, BackendError, FetchedMessage};
use doormat_store::{AccountId, Body, Store};

const ME: &str = "me@doormat.test";

#[derive(Debug, Clone, PartialEq)]
enum Event {
    Changed,
    State(SyncState),
    File(i64, Result<PathBuf, String>),
    Outgoing(i64, OutgoingState),
}

struct Observer(Mutex<Sender<Event>>);

impl SyncObserver for Observer {
    fn changed(&self) {
        let _ = self.0.lock().unwrap().send(Event::Changed);
    }
    fn state(&self, state: &SyncState) {
        let _ = self.0.lock().unwrap().send(Event::State(state.clone()));
    }
    fn file_ready(&self, id: i64, result: Result<PathBuf, String>) {
        let _ = self.0.lock().unwrap().send(Event::File(id, result));
    }
    fn outgoing(&self, id: i64, state: &OutgoingState) {
        let _ = self.0.lock().unwrap().send(Event::Outgoing(id, state.clone()));
    }
}

struct World {
    _dir: tempfile::TempDir,
    caches: tempfile::TempDir,
    local: Local,
    account: AccountId,
    fake: Arc<Fake>,
    events: Receiver<Event>,
    sync: SyncLoop,
}

fn world(prepare: impl FnOnce(&mut Store, AccountId, &Fake)) -> World {
    let dir = tempfile::tempdir().unwrap();
    let caches = tempfile::tempdir().unwrap();
    let db = dir.path().join("doormat.db");
    let local = Local::open(&db).unwrap();
    local.set_caches_dir(caches.path()).unwrap();
    let mut store = Store::open(&db).unwrap();
    let account = store.add_account(AccountKind::Jmap, ME, Some("http://127.0.0.1:1")).unwrap();
    store.set_mailboxes(account, &common::mailboxes()).unwrap();
    let fake = Fake::new();
    prepare(&mut store, account, &fake);
    drop(store);
    let secrets = MemorySecrets::new();
    secrets.set(ME, &Secret::new("pw")).unwrap();
    let syncer = Syncer::with_connector(&local, Arc::new(secrets), SyncOptions::default(), FakeConnector(fake.clone()));
    let (tx, events) = channel();
    let options = LoopOptions {
        interval: Duration::from_secs(600),
        push: false,
        network_key: None,
        ..LoopOptions::default()
    };
    let sync = SyncLoop::start(syncer, Arc::new(Observer(Mutex::new(tx))), options).unwrap();
    World { _dir: dir, caches, local, account, fake, events, sync }
}

impl World {
    /// Events until one matches, within `limit`.
    fn until(&self, limit: Duration, want: impl Fn(&Event) -> bool) -> Vec<Event> {
        let end = Instant::now() + limit;
        let mut seen = Vec::new();
        loop {
            let left = end.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(left) {
                Ok(e) => {
                    let hit = want(&e);
                    seen.push(e);
                    if hit {
                        return seen;
                    }
                }
                Err(_) => panic!("timed out; saw {seen:?}"),
            }
        }
    }

    fn until_idle(&self) -> Vec<Event> {
        self.until(Duration::from_secs(5), |e| matches!(e, Event::State(s) if !s.busy))
    }

    fn draft(&self) -> Draft {
        Draft {
            from: Some(ME.into()),
            to: vec!["you@else.example".into()],
            subject: "from the loop".into(),
            text: "Hi".into(),
            ..Draft::default()
        }
    }
}

#[test]
fn a_send_goes_when_its_window_ends_and_is_reported_once() {
    let w = world(|_, _, _| {});
    w.until_idle();
    let queued = Instant::now();
    let id = w.local.queue_send(&w.draft(), Duration::from_secs(1)).unwrap();
    w.sync.flush_soon();
    let seen = w.until(Duration::from_secs(5), |e| matches!(e, Event::Outgoing(..)));
    assert_eq!(seen.last(), Some(&Event::Outgoing(id, OutgoingState::Sent)));
    assert!(queued.elapsed() >= Duration::from_millis(900), "not before its window ended");
    assert!(queued.elapsed() < Duration::from_secs(4));
    assert_eq!(w.fake.sends(), 1);
    // The sent copy was stored: the list changed.
    let rest = w.until(Duration::from_secs(3), |e| matches!(e, Event::State(s) if !s.busy));
    assert!(seen.iter().chain(&rest).any(|e| *e == Event::Changed));
    // Reported once, and its folder is gone.
    w.sync.sync_now();
    let later = w.until_idle();
    assert!(!later.iter().any(|e| matches!(e, Event::Outgoing(..))));
    let root = w.local.outbox_dir();
    assert!(root.is_dir(), "the outbox folder is beside the canonical database path");
    assert_eq!(std::fs::read_dir(root).map(|d| d.count()).unwrap_or(0), 0);
}

#[test]
fn a_refused_send_is_reported_with_its_sentence_and_a_taken_back_one_never_goes() {
    let w = world(|_, _, _| {});
    w.until_idle();
    w.fake.script_send([SendDoes::Fail(BackendError::Refused("the server did not send it: forbiddenFrom".into()))]);
    let id = w.local.queue_send(&w.draft(), Duration::ZERO).unwrap();
    w.sync.flush_soon();
    let seen = w.until(Duration::from_secs(5), |e| matches!(e, Event::Outgoing(..)));
    assert_eq!(
        seen.last(),
        Some(&Event::Outgoing(id, OutgoingState::Failed("The server did not send it: forbiddenFrom.".into())))
    );
    let back = w.local.queue_send(&w.draft(), Duration::from_secs(1)).unwrap();
    w.sync.flush_soon();
    assert!(w.local.cancel_outgoing(back).unwrap());
    std::thread::sleep(Duration::from_millis(1600));
    w.sync.sync_now();
    let rest = w.until_idle();
    assert!(!rest.iter().any(|e| matches!(e, Event::Outgoing(..))), "a cancelled entry is not news: {rest:?}");
    assert_eq!(w.fake.sends(), 1);
    // Both drafts are kept, files and all, for the window to take back:
    // the loop's clean-up of ended entries leaves them be.
    let kept: Vec<(i64, Option<String>)> =
        w.local.unfinished_drafts().unwrap().into_iter().map(|u| (u.id, u.reason)).collect();
    assert_eq!(kept, [(id, Some("The server did not send it: forbiddenFrom.".into())), (back, None)]);
    assert_eq!(std::fs::read_dir(w.local.outbox_dir()).unwrap().count(), 2);
    assert!(w.local.discard_outgoing(id).unwrap() && w.local.discard_outgoing(back).unwrap());
    assert_eq!(std::fs::read_dir(w.local.outbox_dir()).unwrap().count(), 0);
}

#[test]
fn a_file_asked_for_during_a_first_sync_that_does_not_end_comes_at_once() {
    let bytes: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    let mut attachment = 0;
    let w = world(|store, account, fake| {
        let m = FetchedMessage {
            remote_id: "m1".into(),
            mailbox_ids: vec![common::INBOX.into()],
            received_at: 1_800_000_000,
            subject: "Invoice".into(),
            attachments: vec![AttachmentMeta {
                remote_ref: "blob1".into(),
                name: Some("../.invoice 5.pdf".into()),
                mime_type: "application/pdf".into(),
                size: bytes.len() as u64,
                inline: false,
            }],
            ..Default::default()
        };
        let mut b = store.begin_sync(account).unwrap();
        let up = b.upsert(&m, &Body::text("Invoice attached.")).unwrap();
        b.commit().unwrap();
        attachment = store.message(up.id).unwrap().unwrap().attachments[0].0.0;
        fake.files.lock().unwrap().insert("blob1".into(), bytes.clone());
        fake.messages.lock().unwrap().insert("m1".into(), m);
        // A first sync whose pages never end, each a quarter second.
        *fake.endless_pages.lock().unwrap() = Some(Duration::from_millis(250));
    });
    // Let the pull get going.
    std::thread::sleep(Duration::from_millis(600));
    assert!(w.local.cached_file(attachment).unwrap().is_none());
    let asked = Instant::now();
    w.sync.fetch_file(attachment);
    w.sync.fetch_file(attachment);
    let seen = w.until(Duration::from_secs(5), |e| matches!(e, Event::File(..)));
    let took = asked.elapsed();
    let Some(Event::File(id, Ok(path))) = seen.last().cloned() else { panic!("{seen:?}") };
    assert_eq!(id, attachment);
    assert!(took < Duration::from_secs(2), "{took:?}: the pull gave way");
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(path.file_name().unwrap(), "invoice 5.pdf", "a safe name");
    assert!(path.starts_with(w.caches.path().canonicalize().unwrap()), "{path:?} under the app's caches");
    assert!(doormat_core::files::quarantine_of(&path).is_some(), "quarantined");
    assert_eq!(w.local.cached_file(attachment).unwrap(), Some(path.clone()));
    // Asked twice, fetched once; asked again, answered from the cache.
    w.sync.fetch_file(attachment);
    let seen = w.until(Duration::from_secs(5), |e| matches!(e, Event::File(..)));
    assert!(matches!(seen.last(), Some(Event::File(_, Ok(p))) if *p == path));
    assert_eq!(w.fake.download_calls.load(Ordering::SeqCst), 1);
    // A file that is not there says so.
    w.sync.fetch_file(987_654);
    let seen = w.until(Duration::from_secs(5), |e| matches!(e, Event::File(..)));
    assert!(matches!(seen.last(), Some(Event::File(987_654, Err(why))) if why.contains("no longer")));
    assert!(w.fake.pages.load(Ordering::SeqCst) > 0, "the sync went on meanwhile");
    w.sync.stop();
}

#[test]
fn a_file_that_comes_back_short_is_never_cached() {
    let mut attachment = 0;
    let w = world(|store, account, fake| {
        let m = FetchedMessage {
            remote_id: "m1".into(),
            mailbox_ids: vec![common::INBOX.into()],
            received_at: 1_800_000_000,
            subject: "Invoice".into(),
            attachments: vec![AttachmentMeta {
                remote_ref: "blob1".into(),
                name: Some("invoice.pdf".into()),
                mime_type: "application/pdf".into(),
                size: 1000,
                inline: false,
            }],
            ..Default::default()
        };
        let mut b = store.begin_sync(account).unwrap();
        let up = b.upsert(&m, &Body::text("Invoice attached.")).unwrap();
        b.commit().unwrap();
        attachment = store.message(up.id).unwrap().unwrap().attachments[0].0.0;
        // The server hands back less than the mail states (and, below,
        // more): neither is the file.
        fake.files.lock().unwrap().insert("blob1".into(), vec![7; 999]);
        fake.messages.lock().unwrap().insert("m1".into(), m);
    });
    w.until_idle();
    for len in [999, 1001, 0] {
        w.fake.files.lock().unwrap().insert("blob1".into(), vec![7; len]);
        w.sync.fetch_file(attachment);
        let seen = w.until(Duration::from_secs(5), |e| matches!(e, Event::File(..)));
        let Some(Event::File(id, Err(why))) = seen.last().cloned() else { panic!("{len}: {seen:?}") };
        assert_eq!(id, attachment);
        assert!(why.contains(&format!("{len} bytes")) && why.contains("1000"), "{why}");
        assert_eq!(w.local.cached_file(attachment).unwrap(), None, "{len}: nothing cached");
    }
    w.fake.files.lock().unwrap().insert("blob1".into(), vec![7; 1000]);
    w.sync.fetch_file(attachment);
    let seen = w.until(Duration::from_secs(5), |e| matches!(e, Event::File(..)));
    assert!(matches!(seen.last(), Some(Event::File(_, Ok(_)))), "{seen:?}");
    w.sync.stop();
}

#[test]
fn pins_whose_day_is_over_come_down_after_a_pass() {
    let day = 86_400;
    let now = doormat_core::engine::system_now();
    let mut pinned = 0;
    let w = world(|store, account, fake| {
        // The board was last checked a week ago; the account is synced
        // (no full listing, which would fetch the message again).
        store.take_down_expired(now - 7 * day).unwrap();
        store.set_cursor(account, Some(&doormat_model::Cursor("c0".into()))).unwrap();
        let m = FetchedMessage {
            remote_id: "pin".into(),
            mailbox_ids: vec![common::ARCHIVE.into()],
            flagged: true,
            received_at: now - 10 * day,
            subject: "Hotel".into(),
            ..Default::default()
        };
        let mut b = store.begin_sync(account).unwrap();
        pinned = b.upsert(&m, &Body { until: Some((now / day - 2) * day), ..Body::text("x") }).unwrap().id.0;
        b.commit().unwrap();
        fake.messages.lock().unwrap().insert("pin".into(), m);
    });
    let seen = w.until(Duration::from_secs(5), |_| {
        w.fake.applied.lock().unwrap().iter().any(|(id, a)| id == "pin" && *a == Action::SetFlagged(false))
    });
    assert!(seen.contains(&Event::Changed), "{seen:?}");
    assert!(!w.local.message(pinned).unwrap().unwrap().summary.kept);
    let _ = w.account;
}
