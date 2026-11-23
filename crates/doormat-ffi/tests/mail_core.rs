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
                &Body { text: "Track your parcel", links: &links, needs_original: id == "i2", ..Body::default() },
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
    core.apply(MailAction::Restore, vec![rows[4].id]).unwrap();
    core.apply(MailAction::SetFlagged(true), vec![rows[4].id]).unwrap();
    let back = core.letter(rows[4].id).unwrap().row;
    assert!(back.flagged && back.place == Place::Inbox);

    // Without a running loop these are no-ops, not errors.
    core.sync_now();
    core.stop();
}
