//! The core end to end against the local Stalwart from `dev/stalwart/`:
//! the facade and the engine with the real JMAP backend. Each test makes
//! its own account (see doormat-jmap's harness, shared by path) and skips
//! with a message when the server is not running.
//!
//! The tests are plain `#[test]`s: the facade runs its own runtime, which
//! cannot be started from inside another one, so the harness's async
//! helpers run on a separate runtime between facade calls.

#[path = "../../doormat-jmap/tests/support/mod.rs"]
mod support;

use std::collections::BTreeSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use doormat_core::engine::{AccountSync, PassReport, SyncOptions};
use doormat_core::{
    AccountKind, AccountSetup, CoreError, Doormat, Location, MailList, MemorySecrets, Secret,
    SecretSource, UserAction,
};
use doormat_jmap::{Credentials, JmapBackend};
use doormat_model::{
    Action, Backend, BackendError, BackendResult, Changes, Cursor, FetchedMessage, Mailbox,
    RemoteId,
};
use doormat_store::{AccountId, Store};
use serde_json::json;
use support::{Account, Server, resp, rfc822, smtp_send};

const NOW: i64 = 1_795_420_800; // 2026-11-23T08:00:00Z

fn url() -> String {
    std::env::var("DOORMAT_STALWART_URL").unwrap_or_else(|_| "http://127.0.0.1:18080".into())
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// A test's world: its runtime for the harness, the server, its account and
/// a fresh database with the account added through the facade.
struct World {
    rt: tokio::runtime::Runtime,
    server: Server,
    account: Account,
    _dir: tempfile::TempDir,
    db: std::path::PathBuf,
    core: Doormat,
}

impl World {
    fn new(hint: &str) -> Option<World> {
        let rt = rt();
        let server = rt.block_on(support::server())?;
        let account = rt.block_on(server.account(hint));
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("doormat.db");
        let core = Doormat::open_with_secrets(&db, Box::new(MemorySecrets::new())).unwrap();
        core.add_account(
            AccountSetup {
                kind: AccountKind::Jmap,
                address: account.address.clone(),
                server_url: url(),
                google_client: None,
            },
            SecretSource::New(Secret::new(account.password.clone())),
        )
        .unwrap();
        Some(World {
            rt,
            server,
            account,
            _dir: dir,
            db,
            core,
        })
    }

    fn finish(self) {
        self.rt.block_on(self.server.remove(self.account));
    }

    fn backend(&self, page: usize) -> JmapBackend {
        self.account.backend(page)
    }

    fn server_ids(&self) -> BTreeSet<String> {
        self.rt.block_on(self.account.all_ids()).into_iter().collect()
    }

    /// The account's messages as the store holds them, by remote id.
    fn local_ids(&self) -> BTreeSet<String> {
        let s = Store::open(&self.db).unwrap();
        s.remote_ids(AccountId(1)).unwrap().into_iter().collect()
    }

    fn local_id(&self, remote: &str) -> i64 {
        let s = Store::open(&self.db).unwrap();
        s.find_message(AccountId(1), remote).unwrap().unwrap().0
    }

    /// The server's mailbox ids for a message.
    fn mailboxes_of(&self, remote: &str) -> Vec<String> {
        let v = self.rt.block_on(self.account.jmap(json!([["Email/get", {
            "accountId": self.account.account_id, "ids": [remote], "properties": ["mailboxIds"],
        }, "g"]])));
        let mut ids: Vec<String> = resp(&v, "g")["list"][0]["mailboxIds"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        ids.sort();
        ids
    }

    fn mailbox(&self, role: &str) -> String {
        self.rt.block_on(self.account.mailbox(role)).unwrap()
    }

    fn sync(&self) -> PassReport {
        let mut out = self.core.sync().unwrap();
        assert_eq!(out.len(), 1);
        out.remove(0).result.expect("sync")
    }
}

macro_rules! world_or_skip {
    ($hint:expr) => {
        match World::new($hint) {
            Some(w) => w,
            None => return,
        }
    };
}

#[test]
fn first_sync_equals_the_servers_content() {
    let w = world_or_skip!("first");
    w.rt.block_on(w.account.import_many(12, NOW));
    let junk = w.mailbox("junk");
    let spam = rfc822("x@spam.example", &w.account.address, "Cheap pills", "", "buy now\n");
    w.rt.block_on(w.account.import(&junk, &[(spam, NOW - 30)]));
    let html = rfc822(
        "shop@shop.example",
        &w.account.address,
        "Order shipped",
        "",
        "Track it at https://track.example/abc\n",
    );
    w.rt.block_on(w.account.import(&w.mailbox("inbox"), &[(html, NOW + 60)]));

    let r = w.sync();
    assert_eq!((r.added, r.removed), (14, 0));
    assert_eq!(w.local_ids(), w.server_ids());
    assert_eq!(w.core.count(MailList::Inbox).unwrap(), 13);
    assert_eq!(w.core.count(MailList::Junk).unwrap(), 1);

    let newest = &w.core.list(MailList::Inbox, 1, None).unwrap()[0];
    assert_eq!(newest.subject, "Order shipped");
    let m = w.core.message(newest.id).unwrap().unwrap();
    assert!(m.text.contains("Track it at"));
    assert_eq!(m.links.len(), 1);
    assert_eq!(m.links[0].url, "https://track.example/abc");
    assert_eq!(m.summary.location, Location::Inbox);

    // A second sync finds nothing new.
    let r = w.sync();
    assert_eq!((r.added, r.updated, r.removed), (0, 0, 0));
    w.finish();
}

#[test]
fn a_wrong_password_is_refused_and_leaves_nothing_behind() {
    let rt = rt();
    let Some(server) = rt.block_on(support::server()) else {
        return;
    };
    let account = rt.block_on(server.account("wrongpw"));
    let dir = tempfile::tempdir().unwrap();
    let core = Doormat::open_with_secrets(dir.path().join("d.db"), Box::new(MemorySecrets::new())).unwrap();
    let err = core
        .add_account(
            AccountSetup {
                kind: AccountKind::Jmap,
                address: account.address.clone(),
                server_url: url(),
                google_client: None,
            },
            SecretSource::New(Secret::new("not-the-password")),
        )
        .unwrap_err();
    assert!(
        matches!(err, CoreError::Backend { source: BackendError::Auth(_), .. }),
        "{err:?}"
    );
    assert!(core.accounts().unwrap().is_empty());
    // And an existing secret that is not there is reported as such.
    let err = core
        .add_account(
            AccountSetup {
                kind: AccountKind::Jmap,
                address: account.address.clone(),
                server_url: url(),
                google_client: None,
            },
            SecretSource::Existing,
        )
        .unwrap_err();
    assert!(matches!(err, CoreError::NoSecret(_)), "{err:?}");
    rt.block_on(server.remove(account));
}

#[test]
fn a_local_dismiss_is_immediate_survives_an_early_sync_and_reaches_the_server() {
    let w = world_or_skip!("dismiss");
    let ids = w.rt.block_on(w.account.import_many(3, NOW));
    w.sync();
    let target = w.local_id(&ids[0]);

    w.core.apply(target, UserAction::Dismiss).unwrap();
    let inbox: Vec<i64> = w.core.list(MailList::Inbox, 10, None).unwrap().iter().map(|m| m.id).collect();
    assert!(!inbox.contains(&target), "gone from the inbox at once");
    assert_eq!(w.core.message(target).unwrap().unwrap().summary.location, Location::Dismissed);

    // Before the action is sent, another client marks the message read and
    // a pull (no push) brings that state in. The dismiss must hold.
    w.rt.block_on(w.account.set(json!({ "update": { ids[0].clone(): { "keywords/$seen": true } } })));
    let backend = w.backend(50);
    let mut store = Store::open(&w.db).unwrap();
    let opts = SyncOptions::default();
    let mut report = PassReport::default();
    w.rt.block_on(AccountSync::new(&mut store, AccountId(1), &backend, &opts).pull(&mut report))
        .unwrap();
    assert_eq!(report.updated, 1);
    drop(store);
    let m = w.core.message(target).unwrap().unwrap();
    assert_eq!(m.summary.location, Location::Dismissed, "still dismissed after the early sync");
    assert!(m.summary.seen, "and the other client's change is in");
    assert_eq!(w.core.count(MailList::Inbox).unwrap(), 2);

    // The next pass sends it; the server then has it in the archive only.
    let r = w.sync();
    assert_eq!(r.actions_sent, 1);
    assert_eq!(w.mailboxes_of(&ids[0]), [w.mailbox("archive")]);
    assert_eq!(w.core.count(MailList::Inbox).unwrap(), 2);
    assert_eq!(w.core.accounts().unwrap()[0].pending_actions, 0);

    // Keep, then restore from Trash, through flush.
    w.core.apply(target, UserAction::Trash).unwrap();
    w.core.apply(target, UserAction::Keep).unwrap();
    let flushed = w.core.flush().unwrap();
    assert_eq!(flushed[0].result.as_ref().unwrap().actions_sent, 2);
    assert_eq!(w.mailboxes_of(&ids[0]), [w.mailbox("trash")]);
    w.core.apply(target, UserAction::Restore).unwrap();
    w.sync();
    assert_eq!(w.mailboxes_of(&ids[0]), [w.mailbox("inbox")]);
    let kept: Vec<i64> = w.core.list(MailList::Kept, 10, None).unwrap().iter().map(|m| m.id).collect();
    assert_eq!(kept, [target]);
    w.finish();
}

#[test]
fn new_mail_over_smtp_appears_after_sync() {
    let w = world_or_skip!("smtp");
    w.rt.block_on(w.account.import_many(2, NOW));
    w.sync();
    let raw = rfc822(
        "friend@outside.example",
        &w.account.address,
        "Lunch on Friday",
        "",
        "Shall we meet at noon?\n",
    );
    w.rt.block_on(smtp_send(&[("friend@outside.example", &[w.account.address.as_str()], &raw)]));
    w.rt.block_on(w.account.wait_for(3));

    let r = w.sync();
    assert_eq!(r.added, 1);
    assert_eq!(w.local_ids(), w.server_ids());
    let hits = w.core.search("lunch fri", 10, None).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].subject, "Lunch on Friday");
    w.finish();
}

/// A backend that counts fetched ids and can hang one `changes` call, as a
/// crash at that point would leave things.
struct Flaky {
    inner: JmapBackend,
    hang_at: Option<u32>,
    changes_calls: AtomicU32,
    fetched: Mutex<Vec<RemoteId>>,
}

impl Backend for Flaky {
    async fn mailboxes(&self) -> BackendResult<Vec<Mailbox>> {
        self.inner.mailboxes().await
    }

    async fn changes(&self, since: Option<&Cursor>) -> BackendResult<Changes> {
        let n = self.changes_calls.fetch_add(1, Ordering::SeqCst) + 1;
        if Some(n) == self.hang_at {
            std::future::pending::<()>().await;
        }
        self.inner.changes(since).await
    }

    async fn fetch(&self, ids: &[RemoteId]) -> BackendResult<Vec<FetchedMessage>> {
        self.fetched.lock().unwrap().extend(ids.iter().cloned());
        self.inner.fetch(ids).await
    }

    async fn apply(&self, id: &RemoteId, action: &Action) -> BackendResult<()> {
        self.inner.apply(id, action).await
    }
}

#[test]
fn a_crash_between_pages_resumes_without_a_gap_or_redone_pages() {
    let w = world_or_skip!("crash");
    w.rt.block_on(w.account.import_many(23, NOW));
    let opts = SyncOptions::default();
    let flaky = |hang_at| Flaky {
        inner: w.backend(5),
        hang_at,
        changes_calls: AtomicU32::new(0),
        fetched: Mutex::new(Vec::new()),
    };

    // The third page never arrives: the pass is abandoned there.
    let first = flaky(Some(3));
    let mut store = Store::open(&w.db).unwrap();
    let abandoned = w.rt.block_on(async {
        tokio::time::timeout(
            Duration::from_secs(3),
            AccountSync::new(&mut store, AccountId(1), &first, &opts).pass(),
        )
        .await
    });
    assert!(abandoned.is_err(), "the pass should have been cut off");
    drop(store);
    assert_eq!(w.local_ids().len(), 10, "two pages committed");

    // A fresh connection, as after a restart, picks up after page two.
    let second = flaky(None);
    let mut store = Store::open(&w.db).unwrap();
    let r = w
        .rt
        .block_on(AccountSync::new(&mut store, AccountId(1), &second, &opts).pass())
        .unwrap();
    assert_eq!(r.added, 13);
    let refetched = second.fetched.lock().unwrap().clone();
    assert_eq!(refetched.len(), 13, "committed pages are not fetched again");
    drop(store);
    assert_eq!(w.local_ids(), w.server_ids());
    w.finish();
}

#[test]
fn an_expired_cursor_relists_and_keeps_messages_with_queued_actions() {
    let w = world_or_skip!("expired");
    let ids = w.rt.block_on(w.account.import_many(8, NOW));
    w.sync();

    // Two messages are destroyed; one of them has a dismiss queued that is
    // not due yet. Then the cursor becomes unusable.
    let pending = w.local_id(&ids[5]);
    {
        let mut store = Store::open(&w.db).unwrap();
        let op = store
            .apply_action(doormat_store::MessageId(pending), &Action::Dismiss)
            .unwrap();
        let later = doormat_core::engine::system_now() + 3600;
        store.fail_operation(op, "not yet", Some(later)).unwrap();
        store
            .set_cursor(AccountId(1), Some(&Cursor("not a cursor".into())))
            .unwrap();
    }
    w.rt.block_on(w.account.set(json!({ "destroy": [ids[2], ids[5]] })));
    w.rt.block_on(w.account.import_many(1, NOW + 600));

    let r = w.sync();
    assert!(r.relisted);
    assert_eq!((r.added, r.removed), (1, 1));
    let mut want = w.server_ids();
    want.insert(ids[5].clone());
    assert_eq!(w.local_ids(), want, "only the message without a queued action is gone");
    assert!(!w.core.accounts().unwrap()[0].relisting);

    // Incremental again: a change is picked up by the normal feed.
    w.rt.block_on(w.account.import_many(1, NOW + 1200));
    let r = w.sync();
    assert!(!r.relisted);
    assert_eq!(r.added, 1);
    w.finish();
}

#[test]
fn verify_repairs_a_damaged_store_and_reports_it() {
    let w = world_or_skip!("verify");
    let ids = w.rt.block_on(w.account.import_many(9, NOW));
    w.sync();
    let cursor_before;
    {
        let mut store = Store::open(&w.db).unwrap();
        cursor_before = store.account(AccountId(1)).unwrap().unwrap().cursor;
        let lost = store.find_message(AccountId(1), &ids[4]).unwrap().unwrap();
        store
            .connection()
            .execute("DELETE FROM messages WHERE id = ?1", [lost.0])
            .unwrap();
        let ghost = FetchedMessage {
            remote_id: "ghost-message".into(),
            mailbox_ids: vec![w.mailbox("inbox")],
            subject: "never on the server".into(),
            ..Default::default()
        };
        store.upsert_message(AccountId(1), &ghost, "boo", None).unwrap();
    }
    assert_ne!(w.local_ids(), w.server_ids());

    let out = w.core.verify().unwrap();
    let r = out[0].result.as_ref().unwrap();
    assert_eq!((r.server, r.local, r.fetched, r.removed), (9, 9, 1, 1));
    assert_eq!(w.local_ids(), w.server_ids());
    let store = Store::open(&w.db).unwrap();
    assert_eq!(store.account(AccountId(1)).unwrap().unwrap().cursor, cursor_before);
    drop(store);

    // The incremental feed is undisturbed.
    w.rt.block_on(w.account.import_many(1, NOW + 60));
    assert_eq!(w.sync().added, 1);
    assert_eq!(w.local_ids(), w.server_ids());
    w.finish();
}

#[test]
fn a_dismiss_made_by_another_client_is_picked_up() {
    // Another client (here a second backend) moves a message out of the
    // inbox; the next sync moves it locally too.
    let w = world_or_skip!("twoclients");
    let ids = w.rt.block_on(w.account.import_many(2, NOW));
    w.sync();
    let other = JmapBackend::builder(url(), Credentials::basic(&w.account.address, &w.account.password))
        .build()
        .unwrap();
    w.rt.block_on(other.apply(&ids[1], &Action::Dismiss)).unwrap();
    let r = w.sync();
    assert_eq!(r.updated, 1);
    assert_eq!(w.core.count(MailList::Inbox).unwrap(), 1);
    w.finish();
}

#[test]
fn a_changed_server_or_a_re_added_account_never_reuses_the_cached_session() {
    let w = world_or_skip!("cache");
    w.rt.block_on(w.account.import_many(1, NOW));
    assert_eq!(w.sync().added, 1);

    // The account row now names another server (nothing listens there):
    // the cached session for the old one must not be used.
    Store::open(&w.db)
        .unwrap()
        .connection()
        .execute("UPDATE accounts SET server_url = 'http://127.0.0.1:1' WHERE id = 1", [])
        .unwrap();
    let out = w.core.sync().unwrap();
    assert!(out[0].result.as_ref().is_err_and(|e| e.message.contains("network")), "{out:?}");

    // Removed and added again: a new id, never the old one.
    w.core.remove_account(1, false).unwrap();
    let again = w
        .core
        .add_account(
            AccountSetup {
                kind: AccountKind::Jmap,
                address: w.account.address.clone(),
                server_url: url(),
                google_client: None,
            },
            SecretSource::Existing,
        )
        .unwrap();
    assert_eq!(again.id, 2);
    let out = w.core.sync().unwrap();
    assert_eq!(out[0].result.as_ref().unwrap().added, 1);
    w.finish();
}
