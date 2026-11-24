//! The exported object on a store filled directly: the catch-up list's
//! order and limits, counts, a letter, all-or-nothing actions. No network
//! and no sync thread (the loop itself is tested in doormat-core).

use doormat_ffi::{MailAction, MailCore, MailError, NativeInt, Place};
use doormat_model::{AccountKind, Address, AttachmentMeta, FetchedMessage, Link, Mailbox, Role};
use doormat_store::{Body, Store};

fn fill(db: &std::path::Path) {
    let mut s = Store::open(db).unwrap();
    let a = s.add_account(AccountKind::Jmap, "me@doormat.test", Some("https://x.invalid")).unwrap();
    let mb = |id: &str, role| Mailbox { remote_id: id.into(), name: id.into(), role };
    s.set_mailboxes(a, &[mb("in", Role::Inbox), mb("arch", Role::Archive), mb("junk", Role::Junk), mb("trash", Role::Trash)]).unwrap();
    let msg = |id: &str, at: i64, mailbox: &str, seen: bool| FetchedMessage {
        remote_id: id.into(),
        mailbox_ids: vec![mailbox.into()],
        received_at: at,
        seen,
        subject: format!("subject {id}"),
        from: vec![Address { name: None, email: format!("{id}@sender.test") }],
        to: vec![Address { name: Some("Me".into()), email: "me@doormat.test".into() }],
        delivered_to: Some("shop@doormat.test".into()),
        attachments: vec![
            AttachmentMeta {
                remote_ref: "b1".into(),
                name: Some("label.pdf".into()),
                mime_type: "application/pdf".into(),
                size: 1234,
                inline: false,
            },
            AttachmentMeta { remote_ref: "b2".into(), name: None, mime_type: "image/png".into(), size: 9, inline: true },
        ],
        ..Default::default()
    };
    let mut batch = s.begin_sync(a).unwrap();
    for (id, at, mailbox, seen) in [
        ("i1", 100, "in", false),
        ("i2", 300, "in", true),
        ("i3", 200, "in", false),
        ("j1", 150, "junk", false),
        ("j2", 400, "junk", true),
        ("j3", 250, "junk", false),
    ] {
        let links = [Link { start: 0, end: 5, url: "https://track.example/1".into() }];
        batch
            .upsert(
                &msg(id, at, mailbox, seen),
                &Body {
                    text: "Track your parcel",
                    links: &links,
                    needs_original: id == "i2",
                    code: (id == "i3").then_some("482913"),
                    ..Body::default()
                },
            )
            .unwrap();
    }
    batch.commit().unwrap();
}

#[test]
fn catch_up_counts_letter_and_actions() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("sub").join("doormat.db");
    let core = MailCore::open(db.to_str().unwrap().into()).unwrap();
    assert!(core.catch_up(NativeInt(50)).unwrap().is_empty(), "a new store opens empty");
    fill(&db);

    let rows = core.catch_up(NativeInt(50)).unwrap();
    let subjects: Vec<&str> = rows.iter().map(|r| r.subject.as_str()).collect();
    assert_eq!(subjects, ["subject i2", "subject i3", "subject i1", "subject j3", "subject j1"], "inbox, then unseen junk");
    assert_eq!(rows[0].place, Place::Inbox);
    assert_eq!(rows[3].place, Place::Junk);
    assert_eq!(rows[0].account, "me@doormat.test");
    assert_eq!((rows[0].sender_name.as_str(), rows[0].sender_email.as_str()), ("i2@sender.test", "i2@sender.test"));
    assert_eq!(rows[0].ids, [rows[0].id]);
    assert!(rows[0].has_attachment);
    assert_eq!(rows[0].received_at, std::time::UNIX_EPOCH + std::time::Duration::from_secs(300));
    // The limit caps each part.
    let few: Vec<String> = core.catch_up(NativeInt(1)).unwrap().into_iter().map(|r| r.subject).collect();
    assert_eq!(few, ["subject i2", "subject j3"]);
    assert!(core.catch_up(NativeInt(-5)).unwrap().is_empty());

    let counts = core.counts().unwrap();
    assert_eq!((counts.inbox, counts.junk_unseen), (NativeInt(3), NativeInt(2)));
    let snap = core.catch_up_snapshot(NativeInt(1)).unwrap();
    assert_eq!(snap.rows.len(), 2, "the limit caps each part");
    assert_eq!(snap.counts, counts, "the counts are of the whole lists, from the same read");

    // The code is on the row and the letter; one row reads by id.
    assert_eq!(rows[1].code.as_deref(), Some("482913"));
    assert_eq!(rows[0].code, None);
    assert_eq!(core.letter(rows[1].id).unwrap().row.code.as_deref(), Some("482913"));
    assert_eq!(core.row(rows[1].id).unwrap().as_ref(), Some(&rows[1]));
    assert_eq!(core.row(999).unwrap(), None, "nil once the message is gone");

    let letter = core.letter(rows[0].id).unwrap();
    assert_eq!(letter.text, "Track your parcel");
    assert_eq!((letter.links[0].start, letter.links[0].end), (NativeInt(0), NativeInt(5)));
    assert_eq!(letter.to, ["me@doormat.test"]);
    assert_eq!(letter.delivered_to.as_deref(), Some("shop@doormat.test"));
    assert_eq!(letter.files.len(), 1, "inline images are not files");
    assert_eq!((letter.files[0].name.as_str(), letter.files[0].size), ("label.pdf", 1234));
    assert!(letter.needs_original);
    assert!(!core.letter(rows[1].id).unwrap().needs_original);
    assert!(matches!(core.letter(999), Err(MailError::UnknownMessage { id: 999 })));

    // All or nothing: an unknown id refuses the whole batch.
    let ids = [rows[0].id, rows[1].id];
    assert!(matches!(core.apply(MailAction::PutAway, vec![ids[0], 999]), Err(MailError::UnknownMessage { id: 999 })));
    assert_eq!(core.counts().unwrap().inbox, NativeInt(3));
    core.apply(MailAction::PutAway, ids.to_vec()).unwrap();
    assert_eq!(core.counts().unwrap().inbox, NativeInt(1));
    assert_eq!(core.letter(ids[0]).unwrap().row.place, Place::Archive);
    // Seeing junk takes it off the catch-up list.
    core.apply(MailAction::SetSeen(true), vec![rows[3].id]).unwrap();
    assert_eq!(core.counts().unwrap().junk_unseen, NativeInt(1));
    core.apply(MailAction::Erase, vec![rows[4].id]).unwrap();
    assert_eq!(core.letter(rows[4].id).unwrap().row.place, Place::Trash);
    core.apply(MailAction::Junk, vec![rows[4].id]).unwrap();
    assert_eq!(core.letter(rows[4].id).unwrap().row.place, Place::Junk);
    core.apply(MailAction::Restore, vec![rows[4].id]).unwrap();
    core.apply(MailAction::SetFlagged(true), vec![rows[4].id]).unwrap();
    let back = core.letter(rows[4].id).unwrap().row;
    assert!(back.flagged && back.place == Place::Inbox);

    // Without a running loop these are no-ops, not errors.
    core.sync_now();
    core.stop();
}

/// Records the observer calls.
#[derive(Default)]
struct Calls(std::sync::Mutex<Vec<doormat_ffi::SyncState>>, std::sync::atomic::AtomicU32);

impl doormat_ffi::MailObserver for Calls {
    fn changed(&self) {
        self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    fn state(&self, state: doormat_ffi::SyncState) {
        self.0.lock().unwrap().push(state);
    }

    fn arrived(&self, rows: Vec<doormat_ffi::MailRow>) {
        assert!(!rows.is_empty(), "arrived is never called with nothing");
    }

    fn file_ready(&self, _attachment_id: i64, path: Option<String>, error: Option<String>) {
        assert!(path.is_some() != error.is_some(), "a path or an error");
    }

    fn outgoing(&self, _id: i64, _state: doormat_ffi::OutgoingState) {}
}

/// The contract step's surface where its mapping is mechanical: a pin and
/// a take-down as one action each, every junk message, file ids, search
/// pages with their rows.
#[test]
fn pins_junk_files_and_search_map_through() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("doormat.db");
    fill(&db);
    let core = MailCore::open(db.to_str().unwrap().into()).unwrap();
    let mat = core.catch_up(NativeInt(10)).unwrap();
    let first = mat[0].id;

    core.apply(MailAction::Pin, vec![first]).unwrap();
    let pinned = core.letter(first).unwrap().row;
    assert!(pinned.flagged && pinned.place == Place::Archive, "flagged and off the mat");
    assert_eq!(core.counts().unwrap().inbox, NativeInt(2));
    core.apply(MailAction::TakeDown, vec![first]).unwrap();
    let down = core.letter(first).unwrap().row;
    assert!(!down.flagged && down.place == Place::Archive, "unflagged and still put away");

    // Junk again: seen junk too, newest first.
    let junk: Vec<i64> = core.junk(NativeInt(10)).unwrap().iter().map(|r| r.received_at_secs()).collect();
    assert_eq!(junk, [400, 250, 150]);

    let letter = core.letter(first).unwrap();
    assert_eq!(letter.files.len(), 1);
    assert!(letter.files[0].id > 0);
    assert_eq!((letter.cc.len(), letter.reply_to.len(), letter.reasons.len()), (0, 0, 0));

    let page = core.search("subject".into(), None, None, NativeInt(50)).unwrap();
    assert_eq!(page.hits.len(), 6);
    assert_eq!(page.hits[0].row.account, "me@doormat.test");
    let files = core.search_files(String::new(), None, NativeInt(50), None).unwrap();
    assert!(files.iter().all(|f| f.file.name == "label.pdf" && f.file.id > 0));

    // Unknown pieces are refused whole, as before.
    assert!(matches!(
        core.apply(MailAction::Pin, vec![first, 999_999]),
        Err(MailError::UnknownMessage { .. })
    ));
}

trait Secs {
    fn received_at_secs(&self) -> i64;
}

impl Secs for doormat_ffi::MailRow {
    fn received_at_secs(&self) -> i64 {
        self.received_at.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
    }
}

/// Starts from several threads at once, with intervals out of range,
/// make one loop; stops from several threads at once all return once it
/// has ended; starting again after a stop works. (A store with no account,
/// so no keychain is read.)
#[test]
fn start_is_idempotent_and_stop_is_safe_concurrently() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("doormat.db");
    let core = MailCore::open(db.to_str().unwrap().into()).unwrap();
    let calls = std::sync::Arc::new(Calls::default());
    let starts: Vec<_> = [f64::NAN, f64::MAX, -5.0, 0.0, 1e-9, f64::INFINITY, 60.0, 1e300]
        .into_iter()
        .map(|interval| {
            let (core, calls) = (core.clone(), calls.clone());
            std::thread::spawn(move || core.start(calls, interval))
        })
        .collect();
    for s in starts {
        s.join().unwrap();
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while calls.0.lock().unwrap().len() < 2 {
        assert!(std::time::Instant::now() < deadline, "no first pass");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    std::thread::sleep(std::time::Duration::from_millis(100));
    let states = calls.0.lock().unwrap().clone();
    assert_eq!(states.len(), 2, "one loop: busy, then idle: {states:?}");
    assert_eq!(states[1].error.as_deref(), Some("No account yet"));

    let stops: Vec<_> = (0..4)
        .map(|_| {
            let core = core.clone();
            std::thread::spawn(move || core.stop())
        })
        .collect();
    for s in stops {
        s.join().unwrap();
    }
    core.stop();
    let after = calls.0.lock().unwrap().len();
    core.sync_now();
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(calls.0.lock().unwrap().len(), after, "nothing after stop returned");

    core.start(calls.clone(), 60.0);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while calls.0.lock().unwrap().len() < after + 2 {
        assert!(std::time::Instant::now() < deadline, "no pass after restart");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    core.stop();
}
