//! The outbox against a fake server, for every way a send can fail: the
//! rules under test are that a message is delivered at most once, whatever
//! the server answers or fails to answer (once its outcome is unknown it is
//! never sent again, only looked for), that one certain never to have left
//! is retried for as long as it takes, and that no draft is ever lost.

mod common;

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use common::{Fake, FakeBackend, FindDoes, SendDoes, Sink};
use doormat_core::engine::{
    AccountSync, MAY_NOT_HAVE_BEEN_SENT, OUTBOX_RETRY_MAX, OUTBOX_RETRY_MIN, SyncError, SyncOptions, UNSURE_FOR,
    UNSURE_GIVE_UP,
};
use doormat_core::{CoreError, Draft, Local};
use doormat_model::{AccountKind, BackendError, FetchedMessage, Role};
use doormat_store::{AccountId, Body, OutboxEntry, OutboxId, OutboxState, Store};

thread_local! {
    static NOW: Cell<i64> = const { Cell::new(0) };
}

fn clock() -> i64 {
    NOW.with(Cell::get)
}

fn advance(secs: i64) {
    NOW.with(|n| n.set(n.get() + secs));
}

const ME: &str = "me@doormat.test";

struct World {
    _dir: tempfile::TempDir,
    db: PathBuf,
    local: Local,
    store: Store,
    account: AccountId,
    fake: Arc<Fake>,
    options: SyncOptions,
}

impl World {
    fn new() -> World {
        // A little ahead of the wall clock, which stamps what is queued, so
        // an entry queued with no delay is due even if a second turns.
        NOW.with(|n| n.set(doormat_core::engine::system_now() + 2));
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("doormat.db");
        let local = Local::open(&db).unwrap();
        let mut store = Store::open(&db).unwrap();
        let account = store.add_account(AccountKind::Jmap, ME, Some("http://127.0.0.1:1")).unwrap();
        store.set_mailboxes(account, &common::mailboxes()).unwrap();
        World {
            _dir: dir,
            db,
            local,
            store,
            account,
            fake: Fake::new(),
            options: SyncOptions {
                clock,
                unsubscribe: Sink::policy(),
                ..SyncOptions::default()
            },
        }
    }

    fn draft(&self, subject: &str) -> Draft {
        Draft {
            from: Some(ME.into()),
            to: vec!["you@else.example".into()],
            subject: subject.into(),
            text: "Hello.\nSecond line.".into(),
            ..Draft::default()
        }
    }

    fn queue(&self, subject: &str, delay: u64) -> i64 {
        self.local.queue_send(&self.draft(subject), Duration::from_secs(delay)).unwrap()
    }

    /// One pass (push, outbox, mailboxes, pull) as the syncer runs it.
    async fn pass(&mut self) -> Result<doormat_core::PassReport, SyncError> {
        let root = self.local.outbox_dir().to_path_buf();
        let backend = FakeBackend(self.fake.clone());
        AccountSync::new(&mut self.store, self.account, &backend, &self.options)
            .with_outbox(&root)
            .pass()
            .await
    }

    fn entry(&self, id: i64) -> OutboxEntry {
        self.store.outgoing(OutboxId(id)).unwrap().unwrap()
    }

    fn message_id(&self, id: i64) -> String {
        self.entry(id).message_id.unwrap()
    }

    /// Moves the clock to when the entry is next tried.
    fn until_due(&self, id: i64) {
        let wait = self.entry(id).not_before - clock();
        if wait > 0 {
            advance(wait);
        }
    }

    fn folder_exists(&self, id: i64) -> bool {
        let e = self.entry(id);
        let v: serde_json::Value = serde_json::from_str(&e.payload).unwrap();
        self.local.outbox_dir().join(v["folder"].as_str().unwrap()).exists()
    }

    /// The draft kept for outbox entry `id`, if the window has it to take back.
    fn unfinished(&self, id: i64) -> Option<doormat_core::UnfinishedDraft> {
        self.local.unfinished_drafts().unwrap().into_iter().find(|u| u.id == id)
    }
}

#[tokio::test]
async fn a_send_goes_once_and_its_copy_is_stored_in_sent() {
    let mut w = World::new();
    let id = w.queue("hello", 0);
    let mid = w.message_id(id);
    assert!(mid.ends_with("@doormat.test"), "{mid}");
    let r = w.pass().await.unwrap();
    assert_eq!(r.outgoing_sent, 1);
    let e = w.entry(id);
    assert_eq!(e.state, OutboxState::Sent);
    assert_eq!((w.fake.sends(), w.fake.delivered(&mid)), (1, 1));
    // The copy in Sent is stored at once.
    let remote = e.remote_id.unwrap();
    let local = w.store.find_message(w.account, &remote).unwrap().expect("sent copy stored");
    assert_eq!(w.store.message(local).unwrap().unwrap().role, Some(Role::Sent));
    // What went is the message built when it was queued.
    let raw = String::from_utf8(w.fake.raw(&mid).unwrap()).unwrap();
    assert!(raw.contains(&format!("Message-ID: <{mid}>")));
    assert!(raw.contains("Subject: hello\r\n") && raw.contains("To: you@else.example\r\n"));
    // Nothing more goes on later passes.
    advance(3600);
    w.pass().await.unwrap();
    assert_eq!(w.fake.sends(), 1);
}

#[tokio::test]
async fn an_answer_lost_after_the_server_took_it_is_found_and_never_sent_again() {
    let cases: [fn() -> BackendError; 4] = [
        || BackendError::Network("operation timed out".into()),
        || BackendError::Network("connection reset after the request was sent".into()),
        || BackendError::Network("502 Bad Gateway".into()),
        || BackendError::Protocol("the answer could not be read".into()),
    ];
    for make in cases {
        let lost = make();
        let mut w = World::new();
        let id = w.queue("lost answer", 0);
        let mid = w.message_id(id);
        w.fake.script_send([SendDoes::AcceptThenFail(make())]);
        let r = w.pass().await.unwrap();
        assert_eq!(r.outgoing_waiting, 1);
        assert_eq!(w.entry(id).state, OutboxState::Sending, "{lost}");
        // Not taken back once it may have gone.
        assert!(!w.local.cancel_outgoing(id).unwrap());
        let wait = w.entry(id).not_before - clock();
        assert!(wait >= OUTBOX_RETRY_MIN.as_secs() as i64 && wait <= OUTBOX_RETRY_MAX.as_secs() as i64);
        w.until_due(id);
        w.pass().await.unwrap();
        assert_eq!(w.entry(id).state, OutboxState::Sent, "{lost}");
        assert_eq!((w.fake.sends(), w.fake.finds(), w.fake.delivered(&mid)), (1, 1, 1), "{lost}");
    }
}

#[tokio::test]
async fn when_the_server_cannot_say_whether_it_went_the_outbox_waits_and_asks_again() {
    let mut w = World::new();
    let id = w.queue("unknown", 0);
    let mid = w.message_id(id);
    w.fake.script_send([SendDoes::AcceptThenFail(BackendError::Network("timed out".into()))]);
    w.pass().await.unwrap();
    w.fake.script_find((0..6).map(|_| FindDoes::Fail(BackendError::Network("offline".into()))));
    for asked in 1..=6 {
        w.until_due(id);
        w.pass().await.unwrap();
        let e = w.entry(id);
        assert_eq!(e.state, OutboxState::Sending);
        assert_eq!(w.fake.finds(), asked);
        assert_eq!(w.fake.sends(), 1, "never sent blind");
        assert!(e.not_before - clock() <= OUTBOX_RETRY_MAX.as_secs() as i64);
    }
    w.until_due(id);
    w.pass().await.unwrap();
    assert_eq!(w.entry(id).state, OutboxState::Sent);
    assert_eq!((w.fake.sends(), w.fake.delivered(&mid)), (1, 1));
}

#[tokio::test]
async fn a_crash_while_sending_asks_the_server_first() {
    // The attempt had reached the server.
    let mut w = World::new();
    let id = w.queue("crash after", 0);
    let mid = w.message_id(id);
    assert!(w.store.start_outgoing(OutboxId(id)).unwrap());
    w.fake.file_in_sent(&mid);
    w.pass().await.unwrap();
    assert_eq!(w.entry(id).state, OutboxState::Sent);
    assert_eq!((w.fake.sends(), w.fake.finds(), w.fake.delivered(&mid)), (0, 1, 1));

    // It had not: it is still never sent blind, only looked for, and
    // after a while its draft comes back for the owner to check Sent.
    let mut w = World::new();
    let id = w.queue("crash before", 0);
    assert!(w.store.start_outgoing(OutboxId(id)).unwrap());
    w.pass().await.unwrap();
    assert_eq!(w.entry(id).state, OutboxState::Sending);
    assert_eq!((w.fake.sends(), w.fake.finds()), (0, 1));
    while w.entry(id).state == OutboxState::Sending {
        w.until_due(id);
        w.pass().await.unwrap();
    }
    assert_eq!(w.entry(id).state, OutboxState::Failed);
    assert_eq!(w.fake.sends(), 0);
}

#[tokio::test]
async fn a_sent_copy_that_shows_up_late_is_found_and_never_sent_again() {
    let mut w = World::new();
    let id = w.queue("late copy", 0);
    let mid = w.message_id(id);
    w.fake.script_send([SendDoes::AcceptThenFail(BackendError::Network("operation timed out".into()))]);
    // The server has it, but does not show it for the first few questions.
    w.fake.script_find((0..4).map(|_| FindDoes::NotYet));
    w.pass().await.unwrap();
    for asked in 1..=4 {
        w.until_due(id);
        w.pass().await.unwrap();
        let e = w.entry(id);
        assert_eq!(e.state, OutboxState::Sending, "question {asked}");
        assert!(e.unsure_since.is_some());
        assert_eq!(w.fake.sends(), 1, "question {asked}: never sent again");
    }
    w.until_due(id);
    w.pass().await.unwrap();
    assert_eq!(w.entry(id).state, OutboxState::Sent);
    assert_eq!((w.fake.sends(), w.fake.finds(), w.fake.delivered(&mid)), (1, 5, 1));
}

#[tokio::test]
async fn a_clear_refusal_fails_at_once_with_a_sentence() {
    let mut w = World::new();
    let id = w.queue("refused", 0);
    w.fake.script_send([SendDoes::Fail(BackendError::Refused(
        "the server did not send it: forbiddenFrom: not your address".into(),
    ))]);
    let r = w.pass().await.unwrap();
    assert_eq!(r.outgoing_failed, 1);
    let e = w.entry(id);
    assert_eq!(e.state, OutboxState::Failed);
    assert_eq!(e.last_error.as_deref(), Some("The server did not send it: forbiddenFrom: not your address."));
    advance(86_400);
    w.pass().await.unwrap();
    assert_eq!(w.fake.sends(), 1, "a failed entry never goes again");
    // A request turned away as a request (a 4xx) before anything was sent.
    let id = w.queue("too large", 0);
    w.fake.script_send([SendDoes::Fail(BackendError::Refused("413 Payload Too Large".into()))]);
    w.pass().await.unwrap();
    assert_eq!(w.entry(id).state, OutboxState::Failed);
    // Its draft is kept for the window, with the reason.
    let u = w.unfinished(id).expect("the draft is kept");
    assert_eq!(u.reason.as_deref(), Some("413 Payload Too Large."));
    assert_eq!((u.draft.subject.as_str(), u.draft.text.as_str()), ("too large", "Hello.\nSecond line."));
}

#[tokio::test]
async fn when_nothing_left_this_mac_it_is_retried_for_as_long_as_it_takes() {
    let mut w = World::new();
    let id = w.queue("offline", 0);
    let mid = w.message_id(id);
    let failures: Vec<SendDoes> = (0..60)
        .map(|i| match i % 3 {
            0 => SendDoes::Fail(BackendError::NotSent("network: error sending request: dns error".into())),
            1 => SendDoes::Fail(BackendError::RateLimited),
            _ => SendDoes::Fail(BackendError::NotSent("the access token could not be refreshed: network: offline".into())),
        })
        .collect();
    w.fake.script_send(failures);
    for attempt in 1..=60u32 {
        w.pass().await.unwrap();
        let e = w.entry(id);
        assert_eq!(e.state, OutboxState::Queued, "attempt {attempt}: back to waiting, never given up");
        assert_eq!(e.attempts, attempt);
        let wait = e.not_before - clock();
        assert!((OUTBOX_RETRY_MIN.as_secs() as i64..=OUTBOX_RETRY_MAX.as_secs() as i64).contains(&wait), "wait {wait}");
        w.until_due(id);
    }
    // While it waits it can still be taken back; here it is not.
    w.pass().await.unwrap();
    assert_eq!(w.entry(id).state, OutboxState::Sent);
    assert_eq!(w.fake.delivered(&mid), 1);
    assert_eq!(w.fake.finds(), 0, "nothing had left: no question needed");
}

#[tokio::test]
async fn an_entry_waiting_out_an_outage_can_still_be_taken_back() {
    let mut w = World::new();
    let id = w.queue("offline", 0);
    w.fake.script_send([SendDoes::Fail(BackendError::RateLimited)]);
    w.pass().await.unwrap();
    assert!(w.local.cancel_outgoing(id).unwrap());
    // Its draft is kept until the window has it back.
    assert!(w.folder_exists(id));
    assert_eq!(w.unfinished(id).unwrap().reason, None);
    w.until_due(id);
    advance(1000);
    w.pass().await.unwrap();
    assert_eq!(w.fake.sends(), 1);
}

#[tokio::test]
async fn refused_credentials_keep_the_entry_and_fail_the_pass() {
    let mut w = World::new();
    let id = w.queue("auth", 0);
    w.fake.script_send([SendDoes::Fail(BackendError::Auth("password refused".into()))]);
    assert!(matches!(w.pass().await, Err(SyncError::Backend(BackendError::Auth(_)))));
    assert_eq!(w.entry(id).state, OutboxState::Queued);
    w.until_due(id);
    w.pass().await.unwrap();
    assert_eq!(w.entry(id).state, OutboxState::Sent);
    assert_eq!(w.fake.sends(), 2);
    assert_eq!(w.fake.delivered(&w.message_id(id)), 1);
}

#[tokio::test]
async fn take_back_inside_the_delay_sends_nothing() {
    let mut w = World::new();
    let id = w.queue("take back", 10);
    assert!(w.folder_exists(id));
    // Not due yet.
    w.pass().await.unwrap();
    assert_eq!(w.fake.sends(), 0);
    assert!(w.local.cancel_outgoing(id).unwrap());
    assert_eq!(w.entry(id).state, OutboxState::Cancelled);
    assert!(w.folder_exists(id), "kept until the window has the draft back");
    assert!(!w.local.cancel_outgoing(id).unwrap(), "only once");
    assert!(w.local.discard_outgoing(id).unwrap());
    assert!(!w.folder_exists(id), "let go once the window has it");
    assert!(w.unfinished(id).is_none());
    advance(60);
    w.pass().await.unwrap();
    assert_eq!(w.fake.sends(), 0);

    // One not taken back goes when its time comes.
    NOW.with(|n| n.set(doormat_core::engine::system_now()));
    let id = w.queue("goes", 10);
    w.pass().await.unwrap();
    assert_eq!(w.fake.sends(), 0);
    advance(12);
    w.pass().await.unwrap();
    assert_eq!(w.entry(id).state, OutboxState::Sent);
    assert!(!w.local.cancel_outgoing(id).unwrap(), "already sent: it cannot be taken back");
}

#[tokio::test]
async fn a_send_the_server_cannot_find_is_looked_for_a_quarter_hour_then_its_draft_comes_back() {
    let mut w = World::new();
    let file = w._dir.path().join("receipt.pdf");
    std::fs::write(&file, b"%PDF receipt").unwrap();
    let mut d = w.draft("unsure");
    d.files = vec![file.clone()];
    let id = w.local.queue_send(&d, Duration::ZERO).unwrap();
    // It never reached the server, but the answer looked lost.
    w.fake.script_send([SendDoes::Fail(BackendError::Network("timed out".into()))]);
    w.pass().await.unwrap();
    let started = clock();
    let mut questions = 0;
    while w.entry(id).state == OutboxState::Sending {
        w.until_due(id);
        w.pass().await.unwrap();
        questions += 1;
        assert_eq!(w.fake.sends(), 1, "never sent again");
    }
    let e = w.entry(id);
    assert_eq!(e.state, OutboxState::Failed);
    assert_eq!(e.last_error.as_deref(), Some(MAY_NOT_HAVE_BEEN_SENT));
    // About a quarter of an hour, a handful of questions with backoff.
    assert_eq!(clock() - started, UNSURE_FOR);
    assert!((5..=15).contains(&questions), "{questions} questions");
    // The draft comes back whole, its file a copy kept in the outbox.
    let u = w.unfinished(id).expect("the draft is kept");
    assert_eq!(u.reason.as_deref(), Some(MAY_NOT_HAVE_BEEN_SENT));
    assert_eq!((u.draft.from.as_deref(), u.draft.to.clone()), (Some(ME), vec!["you@else.example".to_owned()]));
    assert_eq!(u.draft.account, Some(w.account.0));
    std::fs::remove_file(&file).unwrap();
    assert_eq!(u.draft.files.len(), 1);
    assert!(u.draft.files[0].starts_with(w.local.outbox_dir()));
    assert_eq!(u.draft.files[0].file_name().unwrap(), "receipt.pdf");
    assert_eq!(std::fs::read(&u.draft.files[0]).unwrap(), b"%PDF receipt");
    // Sent again from the kept draft, then let go.
    let again = w.local.queue_send(&u.draft, Duration::ZERO).unwrap();
    assert!(w.local.discard_outgoing(id).unwrap());
    assert!(!w.folder_exists(id));
    w.pass().await.unwrap();
    assert_eq!(w.entry(again).state, OutboxState::Sent);
    let raw = String::from_utf8(w.fake.raw(&w.message_id(again)).unwrap()).unwrap();
    assert!(raw.contains("receipt.pdf"), "{raw}");
}

#[tokio::test]
async fn a_send_the_server_never_can_look_for_ends_after_a_day_and_its_draft_comes_back() {
    let mut w = World::new();
    let id = w.queue("never answered", 0);
    w.fake.script_send([SendDoes::AcceptThenFail(BackendError::Network("timed out".into()))]);
    w.pass().await.unwrap();
    let since = w.entry(id).unsure_since.unwrap();
    // Every question fails, for as long as the test asks.
    w.fake.script_find((0..1000).map(|_| FindDoes::Fail(BackendError::Network("offline".into()))));
    let mut questions = 0;
    while w.entry(id).state == OutboxState::Sending {
        w.until_due(id);
        w.pass().await.unwrap();
        questions += 1;
        assert!(questions < 1000, "never given up");
        assert_eq!(w.fake.sends(), 1, "never sent again");
    }
    let e = w.entry(id);
    assert_eq!(e.state, OutboxState::Failed);
    assert_eq!(e.last_error.as_deref(), Some(MAY_NOT_HAVE_BEEN_SENT));
    let waited = clock() - since;
    assert!((UNSURE_GIVE_UP..UNSURE_GIVE_UP + OUTBOX_RETRY_MAX.as_secs() as i64 + 1).contains(&waited), "{waited}");
    let u = w.unfinished(id).expect("the draft is given back");
    assert_eq!(u.reason.as_deref(), Some(MAY_NOT_HAVE_BEEN_SENT));
    assert_eq!(u.draft.subject, "never answered");
}

#[tokio::test]
async fn a_draft_sent_again_replaces_its_kept_copy_in_one_step() {
    let mut w = World::new();
    let id = w.queue("first try", 0);
    w.fake.script_send([SendDoes::Fail(BackendError::Refused("no".into()))]);
    w.pass().await.unwrap();
    let u = w.unfinished(id).unwrap();
    w.local.save_draft(Some(&doormat_core::SavedDraft { draft: u.draft.clone(), entry: Some(id) })).unwrap();
    let again = w
        .local
        .queue_send_replacing(&u.draft, Duration::from_secs(60), doormat_core::Replaces { entry: Some(id), saved_draft: true })
        .unwrap();
    // One copy that can go: the new one; the old one is let go with its folder.
    assert!(w.unfinished(id).is_none());
    assert!(!w.folder_exists(id));
    assert!(w.folder_exists(again));
    assert_eq!(w.local.saved_draft().unwrap(), None);
    // Sending it a second time as a replacement of the same entry adds no
    // copy beside the one on its way.
    let refused = w
        .local
        .queue_send_replacing(&u.draft, Duration::from_secs(60), doormat_core::Replaces { entry: Some(again), saved_draft: false });
    assert!(matches!(&refused, Err(CoreError::Invalid(m)) if m == doormat_core::NOT_REPLACEABLE), "{refused:?}");
    assert_eq!(w.local.outbox().unwrap().iter().filter(|e| e.state == OutboxState::Queued).count(), 1);
}

#[tokio::test]
async fn the_saved_draft_survives_a_reopen_of_the_store() {
    let w = World::new();
    assert_eq!(w.local.saved_draft().unwrap(), None);
    let saved = doormat_core::SavedDraft {
        draft: Draft { reply_to: Some(7), account: Some(w.account.0), files: vec![PathBuf::from("/tmp/a b.pdf")], ..w.draft("Re: hi") },
        entry: Some(3),
    };
    w.local.save_draft(Some(&saved)).unwrap();
    drop(w.local);
    let again = Local::open(&w.db).unwrap();
    assert_eq!(again.saved_draft().unwrap(), Some(saved));
    again.save_draft(None).unwrap();
    assert_eq!(again.saved_draft().unwrap(), None);
}

#[tokio::test]
async fn a_send_that_never_left_is_retried_days_later_and_never_given_up() {
    let mut w = World::new();
    let id = w.queue("never left", 0);
    w.fake.script_send([SendDoes::Fail(BackendError::NotSent("dns error".into()))]);
    w.pass().await.unwrap();
    // Four days later (the old rule gave up after three).
    advance(4 * 86_400);
    w.fake.script_send([SendDoes::Fail(BackendError::NotSent("dns error".into()))]);
    w.pass().await.unwrap();
    assert_eq!(w.entry(id).state, OutboxState::Queued);
    w.until_due(id);
    w.pass().await.unwrap();
    assert_eq!(w.entry(id).state, OutboxState::Sent);
    assert_eq!((w.fake.sends(), w.fake.finds()), (3, 0));
}

#[tokio::test]
async fn the_outbox_folder_is_the_same_through_a_symlink() {
    let w = World::new();
    let link_dir = tempfile::tempdir().unwrap();
    let link = link_dir.path().join("linked.db");
    std::os::unix::fs::symlink(&w.db, &link).unwrap();
    let through = Local::open(&link).unwrap();
    assert_eq!(through.outbox_dir(), w.local.outbox_dir());
    assert!(!through.outbox_dir().starts_with(link_dir.path()));
    let id = through.queue_send(&w.draft("linked"), Duration::from_secs(60)).unwrap();
    assert!(w.folder_exists(id), "queued through the link, found by the real path");
}

#[tokio::test]
async fn files_are_sent_as_they_were_when_queued() {
    let mut w = World::new();
    let file = w._dir.path().join("Рахунок №5.pdf");
    std::fs::write(&file, b"%PDF-1.7 first version").unwrap();
    let mut d = w.draft("with a file");
    d.files = vec![file.clone()];
    let id = w.local.queue_send(&d, Duration::from_secs(10)).unwrap();
    // The original changes and disappears during the take-back window.
    std::fs::write(&file, b"changed").unwrap();
    std::fs::remove_file(&file).unwrap();
    advance(11);
    w.pass().await.unwrap();
    let raw = String::from_utf8(w.fake.raw(&w.message_id(id)).unwrap()).unwrap();
    assert!(raw.contains("multipart/mixed"));
    // base64 of "%PDF-1.7 first version"
    assert!(raw.contains("JVBERi0xLjcgZmlyc3QgdmVyc2lvbg=="), "{raw}");
    assert!(raw.contains("filename*"), "a Ukrainian name in RFC 2231 form");
}

#[tokio::test]
async fn drafts_that_cannot_go_are_refused_with_the_toasts_sentence() {
    let w = World::new();
    let invalid = |d: Draft| match w.local.queue_send(&d, Duration::ZERO) {
        Err(CoreError::Invalid(m)) => m,
        other => panic!("{other:?}"),
    };
    assert_eq!(invalid(Draft { from: None, ..w.draft("x") }), doormat_core::CHOOSE_FROM);
    assert_eq!(invalid(Draft { from: Some("stranger@else.example".into()), ..w.draft("x") }), doormat_core::CHOOSE_FROM);
    assert_eq!(invalid(Draft { to: vec![], ..w.draft("x") }), doormat_core::ADD_TO);
    assert_eq!(invalid(Draft { to: vec!["nobody".into()], ..w.draft("x") }), doormat_core::ADD_TO);
    let big = w._dir.path().join("big.bin");
    std::fs::File::create(&big).unwrap().set_len(26 * 1024 * 1024).unwrap();
    assert_eq!(invalid(Draft { files: vec![big], ..w.draft("x") }), doormat_core::FILES_TOO_LARGE);
    assert!(invalid(Draft { to: vec!["a@b.example\r\nBcc: x@y.example".into()], ..w.draft("x") }).starts_with("Check the addresses"));
    assert!(w.local.outbox().unwrap().is_empty(), "nothing queued");
}

/// A junk message with a trustworthy unsubscribe stored, as a sync would
/// have stored it.
fn junk_with_unsubscribe(w: &mut World, url: &str) -> i64 {
    let m = FetchedMessage {
        remote_id: "j1".into(),
        mailbox_ids: vec![common::JUNK.into()],
        received_at: 1_800_000_000,
        subject: "Sale".into(),
        ..Default::default()
    };
    let mut batch = w.store.begin_sync(w.account).unwrap();
    let up = batch.upsert(&m, &Body { unsubscribe: Some(url), ..Body::text("Sale!") }).unwrap();
    batch.commit().unwrap();
    up.id.0
}

#[tokio::test]
async fn an_unsubscribe_is_posted_once_after_its_delay_and_the_erase_is_at_once() {
    let mut w = World::new();
    let sink = common::sink(200);
    let id = junk_with_unsubscribe(&mut w, &sink.url());
    let entry = w.local.queue_unsubscribe(id, Duration::from_secs(10)).unwrap();
    assert_eq!(w.local.message(id).unwrap().unwrap().summary.location, doormat_core::Location::Trash, "erased at once");
    w.pass().await.unwrap();
    assert!(sink.requests().is_empty(), "not before its delay");
    advance(11);
    w.pass().await.unwrap();
    assert_eq!(w.entry(entry).state, OutboxState::Sent);
    let seen = sink.requests();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].0.starts_with("POST /unsubscribe?u=1 "));
    assert_eq!(seen[0].1, b"List-Unsubscribe=One-Click");
    advance(3600);
    w.pass().await.unwrap();
    assert_eq!(sink.requests().len(), 1);
}

#[tokio::test]
async fn an_unsubscribe_taken_back_is_never_posted_and_the_message_returns_to_junk() {
    let mut w = World::new();
    let sink = common::sink(200);
    let id = junk_with_unsubscribe(&mut w, &sink.url());
    let entry = w.local.queue_unsubscribe(id, Duration::from_secs(10)).unwrap();
    assert!(w.local.cancel_outgoing(entry).unwrap());
    w.local.apply(id, doormat_core::UserAction::Junk).unwrap();
    assert_eq!(w.local.message(id).unwrap().unwrap().summary.location, doormat_core::Location::Junk);
    advance(60);
    w.pass().await.unwrap();
    assert!(sink.requests().is_empty());
}

#[tokio::test]
async fn an_unsubscribe_refused_by_the_page_fails_and_one_without_trust_is_not_queued() {
    let mut w = World::new();
    let sink = common::sink(404);
    let id = junk_with_unsubscribe(&mut w, &sink.url());
    let entry = w.local.queue_unsubscribe(id, Duration::ZERO).unwrap();
    // Not junk any more (it was erased): no second unsubscribe.
    let again = w.local.queue_unsubscribe(id, Duration::ZERO);
    assert!(matches!(&again, Err(CoreError::Invalid(m)) if m == doormat_core::NO_UNSUBSCRIBE), "{again:?}");
    // Back in Junk while the first is still queued: still none.
    w.local.apply(id, doormat_core::UserAction::Junk).unwrap();
    let again = w.local.queue_unsubscribe(id, Duration::ZERO);
    assert!(matches!(&again, Err(CoreError::Invalid(m)) if m == doormat_core::ALREADY_UNSUBSCRIBING), "{again:?}");
    assert_eq!(w.local.outbox().unwrap().len(), 1);
    w.pass().await.unwrap();
    let e = w.entry(entry);
    assert_eq!(e.state, OutboxState::Failed);
    assert!(e.last_error.unwrap().contains("404"));
    // The app's own policy never reaches the loopback sink.
    let mut strict = World::new();
    strict.options.unsubscribe = doormat_net::UnsubscribePolicy::default();
    let sink = common::sink(200);
    let id = junk_with_unsubscribe(&mut strict, &format!("https://localhost:{}/u", sink.port));
    let entry = strict.local.queue_unsubscribe(id, Duration::ZERO).unwrap();
    strict.pass().await.unwrap();
    assert_eq!(strict.entry(entry).state, OutboxState::Failed);
    assert!(sink.requests().is_empty());
    // The core itself put the erased message back in Junk with the failure,
    // whether or not a window was there to hear of it, and told the server
    // in the same pass: the erase, then the move back.
    let applied: Vec<doormat_model::Action> =
        strict.fake.applied.lock().unwrap().iter().filter(|(r, _)| r.as_str() == "j1").map(|(_, a)| a.clone()).collect();
    assert_eq!(applied, [doormat_model::Action::Trash, doormat_model::Action::Junk]);
}

#[tokio::test]
async fn an_unsubscribe_taken_back_is_back_in_junk_with_the_cancel_itself() {
    let mut w = World::new();
    let sink = common::sink(200);
    let id = junk_with_unsubscribe(&mut w, &sink.url());
    let entry = w.local.queue_unsubscribe(id, Duration::from_secs(10)).unwrap();
    assert!(w.local.cancel_outgoing(entry).unwrap());
    assert_eq!(w.local.message(id).unwrap().unwrap().summary.location, doormat_core::Location::Junk);
}
