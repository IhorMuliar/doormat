//! Writing and files end to end, through the core, against the local
//! Stalwart from `dev/stalwart/`: a message sent to the account itself
//! arrives once with its Delivered-To and leaves its copy in Sent; a send
//! taken back inside its window never reaches the server; a reply carries
//! its threading headers; a file goes and comes back byte for byte; a pin
//! with a date comes down after it. Every address is on the test's own
//! domain, which the server delivers locally: nothing leaves the machine.
//! Each test skips with a message when the server is not running.

#[path = "../../doormat-jmap/tests/support/mod.rs"]
mod support;

use std::cell::Cell;
use std::time::{Duration, Instant};

use doormat_core::{
    AccountKind, AccountSetup, Doormat, Draft, Location, MemorySecrets, OutboxState, Secret, SecretSource, SyncOptions,
    UserAction,
};
use doormat_model::Role;
use doormat_store::{AccountId, Store};
use serde_json::json;
use support::{Account, Server, resp, rfc822};

fn url() -> String {
    std::env::var("DOORMAT_STALWART_URL").unwrap_or_else(|_| "http://127.0.0.1:18080".into())
}

thread_local! {
    /// The sync side's clock on this test's thread (the facade syncs on
    /// the caller's thread): the wall clock, or a time the test sets.
    static CLOCK: Cell<i64> = const { Cell::new(0) };
}

fn clock() -> i64 {
    match CLOCK.with(Cell::get) {
        0 => doormat_core::engine::system_now(),
        t => t,
    }
}

fn set_clock(t: i64) {
    CLOCK.with(|c| c.set(t));
}

struct World {
    rt: tokio::runtime::Runtime,
    server: Server,
    account: Account,
    dir: tempfile::TempDir,
    caches: tempfile::TempDir,
    db: std::path::PathBuf,
    core: Doormat,
}

impl World {
    fn new(hint: &str) -> Option<World> {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let server = rt.block_on(support::server())?;
        let account = rt.block_on(server.account(hint));
        let dir = tempfile::tempdir().unwrap();
        let caches = tempfile::tempdir().unwrap();
        let db = dir.path().join("doormat.db");
        let options = SyncOptions {
            clock,
            ..SyncOptions::default()
        };
        let core = Doormat::open_with(&db, Box::new(MemorySecrets::new()), options).unwrap();
        core.set_caches_dir(caches.path()).unwrap();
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
        let w = World { rt, server, account, dir, caches, db, core };
        w.sync();
        Some(w)
    }

    fn finish(self) {
        self.rt.block_on(self.server.remove(self.account));
    }

    fn sync(&self) {
        for o in self.core.sync().unwrap() {
            o.result.expect("sync");
        }
    }

    fn draft(&self, subject: &str) -> Draft {
        Draft {
            from: Some(self.account.address.clone()),
            to: vec![self.account.address.clone()],
            subject: subject.into(),
            text: "Hello from the core.\nА це другий рядок.".into(),
            ..Draft::default()
        }
    }

    fn entry(&self, id: i64) -> doormat_core::OutboxEntry {
        self.core.outbox().unwrap().into_iter().find(|e| e.id.0 == id).unwrap()
    }

    /// Sends outbox entry `id` now and checks that it went.
    fn send(&self, id: i64) -> String {
        for o in self.core.flush().unwrap() {
            o.result.expect("flush");
        }
        let e = self.entry(id);
        assert_eq!(e.state, OutboxState::Sent, "{:?}", e.last_error);
        e.message_id.unwrap()
    }

    /// The local messages with this Message-ID, as `(local id, role)`.
    fn with_id(&self, message_id: &str) -> Vec<(i64, Option<Role>)> {
        let s = Store::open(&self.db).unwrap();
        let mut out = Vec::new();
        for remote in s.remote_ids(AccountId(1)).unwrap() {
            let id = s.find_message(AccountId(1), &remote).unwrap().unwrap();
            let m = s.message(id).unwrap().unwrap();
            if m.message_id.as_deref() == Some(message_id) {
                out.push((id.0, m.role));
            }
        }
        out
    }

    /// Syncs until the delivered copy (not the one in Sent) is stored.
    fn arrived(&self, message_id: &str) -> i64 {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            self.sync();
            if let Some((id, _)) = self.with_id(message_id).into_iter().find(|(_, r)| *r != Some(Role::Sent)) {
                return id;
            }
            assert!(Instant::now() < end, "{message_id} did not arrive");
            std::thread::sleep(Duration::from_millis(300));
        }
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
fn mail_sent_to_self_arrives_once_with_its_delivered_to_and_its_copy_in_sent() {
    let w = world_or_skip!("selfsend");
    let id = w.core.queue_send(&w.draft("Sent to myself"), Duration::ZERO).unwrap();
    let mid = w.send(id);
    // The copy in Sent is stored by the send itself, before any pull.
    let local = w.with_id(&mid);
    assert_eq!(local.iter().filter(|(_, r)| *r == Some(Role::Sent)).count(), 1, "{local:?}");
    let got = w.arrived(&mid);
    let m = w.core.message(got).unwrap().unwrap();
    assert_eq!(m.delivered_to.as_deref().map(str::to_ascii_lowercase), Some(w.account.address.to_ascii_lowercase()));
    assert_eq!(m.summary.subject, "Sent to myself");
    assert!(m.text.contains("А це другий рядок."), "{:?}", m.text);
    // Once: one copy in Sent, one delivered, however often it syncs.
    w.sync();
    let local = w.with_id(&mid);
    assert_eq!(local.len(), 2, "{local:?}");
    assert!(w.core.flush().unwrap().iter().all(|o| o.result.is_ok()));
    assert_eq!(w.with_id(&mid).len(), 2);
    w.finish();
}

#[test]
fn a_send_taken_back_inside_its_window_never_reaches_the_server() {
    let w = world_or_skip!("takeback");
    let id = w.core.queue_send(&w.draft("Taken back"), Duration::from_secs(30)).unwrap();
    let mid = w.entry(id).message_id.unwrap();
    // A flush inside the window sends nothing.
    w.core.flush().unwrap();
    assert_eq!(w.entry(id).state, OutboxState::Queued);
    assert!(w.core.cancel_outgoing(id).unwrap());
    assert_eq!(w.entry(id).state, OutboxState::Cancelled);
    w.core.flush().unwrap();
    std::thread::sleep(Duration::from_secs(2));
    w.sync();
    assert!(w.with_id(&mid).is_empty(), "nothing in Sent, nothing delivered");
    let v = w.rt.block_on(w.account.jmap(json!([["Email/query", {
        "accountId": w.account.account_id, "filter": { "subject": "Taken back" },
    }, "q"]])));
    assert_eq!(resp(&v, "q")["ids"].as_array().unwrap().len(), 0);
    w.finish();
}

#[test]
fn a_reply_is_threaded_and_goes_from_the_address_it_was_sent_to() {
    let w = world_or_skip!("reply");
    // Mail from the shop's alias on the test domain, to the account.
    let shop = format!("{}@{}", support::ALIAS, w.account.domain);
    let raw = rfc822(&format!("Pen Store <{shop}>"), &w.account.address, "Order 58213 has shipped", "", "Track it.\n");
    let inbox = w.rt.block_on(w.account.mailbox("inbox")).unwrap();
    w.rt.block_on(w.account.import(&inbox, &[(raw, doormat_core::engine::system_now() - 60)]));
    w.sync();
    let original = w.core.list(doormat_core::MailList::Inbox, 10, None).unwrap()[0].clone();
    let original_mid = Store::open(&w.db).unwrap().message(doormat_store::MessageId(original.id)).unwrap().unwrap().message_id.unwrap();
    let mut d = w.core.reply_draft(original.id).unwrap();
    assert_eq!(d.from.as_deref().map(str::to_ascii_lowercase), Some(w.account.address.to_ascii_lowercase()));
    assert_eq!(d.to, std::slice::from_ref(&shop));
    assert_eq!(d.subject, "Re: Order 58213 has shipped");
    d.text = "Thank you.".into();
    let id = w.core.queue_send(&d, Duration::ZERO).unwrap();
    let mid = w.send(id);
    let got = w.arrived(&mid);
    let s = Store::open(&w.db).unwrap();
    let reply = s.message(doormat_store::MessageId(got)).unwrap().unwrap();
    assert_eq!(reply.in_reply_to, std::slice::from_ref(&original_mid));
    assert_eq!(reply.references.last(), Some(&original_mid));
    assert_eq!(reply.subject, "Re: Order 58213 has shipped");
    assert_eq!(reply.delivered_to.as_deref().map(str::to_ascii_lowercase), Some(shop.to_ascii_lowercase()));
    // The core leaves the replied letter where it was (the window puts it
    // away as part of its take-back).
    assert_eq!(w.core.message(original.id).unwrap().unwrap().summary.location, Location::Inbox);
    w.finish();
}

#[test]
fn a_file_goes_and_comes_back_byte_for_byte_into_the_quarantined_cache() {
    let w = world_or_skip!("files");
    let bytes: Vec<u8> = (0..150_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    let path = w.dir.path().join("Рахунок №5.pdf");
    std::fs::write(&path, &bytes).unwrap();
    let mut d = w.draft("A file for myself");
    d.files = vec![path.clone()];
    let id = w.core.queue_send(&d, Duration::ZERO).unwrap();
    std::fs::remove_file(&path).unwrap();
    let mid = w.send(id);
    let got = w.arrived(&mid);
    let m = w.core.message(got).unwrap().unwrap();
    let file = m.files.iter().find(|f| !f.inline).expect("the file");
    assert_eq!(file.name.as_deref(), Some("Рахунок №5.pdf"));
    assert_eq!(w.core.cached_file(file.id).unwrap(), None);
    let cached = w.core.fetch_file(file.id).unwrap();
    assert_eq!(std::fs::read(&cached).unwrap(), bytes);
    assert_eq!(cached.file_name().unwrap(), "Рахунок №5.pdf");
    assert!(cached.starts_with(w.caches.path().canonicalize().unwrap()));
    assert!(!cached.starts_with(w.dir.path()), "never beside the database");
    assert!(doormat_core::files::quarantine_of(&cached).is_some());
    assert_eq!(w.core.cached_file(file.id).unwrap(), Some(cached));
    w.finish();
}

#[test]
fn a_pin_with_a_date_comes_down_the_day_after_and_stays_put_away() {
    let w = world_or_skip!("board");
    let now = doormat_core::engine::system_now();
    let raw = rfc822(
        &format!("Hotel <{}@{}>", support::ALIAS, w.account.domain),
        &w.account.address,
        "Your booking is confirmed",
        "",
        "Check-in: 12 Dec 2026\nCheck-out: 16 Dec 2026\nSee you soon.\n",
    );
    let inbox = w.rt.block_on(w.account.mailbox("inbox")).unwrap();
    let remote = w.rt.block_on(w.account.import(&inbox, &[(raw, now - 60)])).remove(0);
    w.sync();
    let row = w.core.list(doormat_core::MailList::Inbox, 10, None).unwrap()[0].clone();
    let until = row.until.expect("the check-out day was found");
    let day = 86_400;
    assert_eq!(doormat_net::civil::civil_from_days(until / day), (2026, 12, 16));
    w.core.apply(row.id, UserAction::Pin).unwrap();
    w.core.flush().unwrap();
    let b = w.core.board(10).unwrap();
    assert_eq!(b.dated.iter().map(|r| r.id).collect::<Vec<_>>(), [row.id]);
    let flagged = |w: &World| {
        let v = w.rt.block_on(w.account.jmap(json!([["Email/get", {
            "accountId": w.account.account_id, "ids": [remote], "properties": ["keywords"],
        }, "g"]])));
        resp(&v, "g")["list"][0]["keywords"]["$flagged"] == true
    };
    assert!(flagged(&w), "pinned on the server too");
    // On its day it stays up; the day after, it comes down by itself.
    set_clock(until + 3600);
    assert_eq!(w.core.take_down_expired().unwrap(), 0);
    set_clock(until + day + 60);
    assert_eq!(w.core.take_down_expired().unwrap(), 1);
    assert_eq!(w.core.take_down_expired().unwrap(), 0, "once");
    set_clock(0);
    w.core.flush().unwrap();
    assert!(!flagged(&w), "taken down on the server");
    let b = w.core.board(10).unwrap();
    assert!(b.dated.is_empty() && b.undated.is_empty());
    let s = w.core.message(row.id).unwrap().unwrap().summary;
    assert_eq!(s.location, Location::Dismissed, "still put away, still searchable");
    assert!(!w.core.search_page("booking", &Default::default(), 10, None).unwrap().hits.is_empty());
    w.finish();
}
