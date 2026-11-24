//! Rebuilding stored text with another converter, without the network.

use doormat_core::reconvert::{Converted, reconvert};
use doormat_core::{Doormat, MemorySecrets};
use doormat_model::{AccountKind, Action, AttachmentMeta, FetchedMessage, Link, Mailbox, Role};
use doormat_store::{Body, ListKind, Store};

fn newer(_plain: Option<&str>, html: Option<&str>) -> Converted {
    let html = html.unwrap_or_default();
    Converted {
        text: format!("Rebuilt quokka text from {} bytes", html.len()),
        preview: "Rebuilt preview".into(),
        links: vec![Link {
            start: 0,
            end: 7,
            url: "https://new.example/track".into(),
        }],
        needs_original: true,
    }
}

#[test]
fn reconvert_rewrites_text_preview_links_and_search_and_keeps_everything_else() {
    let mut s = Store::open_in_memory().unwrap();
    let a = s.add_account(AccountKind::Jmap, "me@example.com", None).unwrap();
    let mb = |id: &str, role| Mailbox { remote_id: id.into(), name: id.into(), role };
    s.set_mailboxes(a, &[mb("in", Role::Inbox), mb("arch", Role::Archive)]).unwrap();
    let mut m = FetchedMessage {
        remote_id: "r1".into(),
        mailbox_ids: vec!["in".into()],
        received_at: 100,
        subject: "Your order".into(),
        html: Some("<p>Old wombat text</p>".into()),
        attachments: vec![AttachmentMeta {
            remote_ref: "b1".into(),
            name: Some("label.pdf".into()),
            mime_type: "application/pdf".into(),
            size: 9,
            inline: false,
        }],
        ..Default::default()
    };
    let old_links = [Link { start: 4, end: 10, url: "https://old.example".into() }];
    let mut batch = s.begin_sync(a).unwrap();
    let id = batch
        .upsert(
            &m,
            &Body {
                text: "Old wombat text",
                preview: Some("Old preview"),
                links: &old_links,
                html: m.html.as_deref(),
                text_plain: None,
                needs_original: false,
                code: None,
                ..Body::default()
            },
        )
        .unwrap()
        .id;
    // A second message synced without originals.
    m.remote_id = "r2".into();
    m.html = None;
    m.attachments.clear();
    batch.upsert(&m, &Body::text("no originals here")).unwrap();
    batch.commit().unwrap();
    s.apply_action(id, &Action::Dismiss).unwrap();
    let file_id = s.search_files("label", 10, None).unwrap()[0].id;

    let r = reconvert(&mut s, &newer, 7, false).unwrap();
    assert_eq!((r.examined, r.changed, r.need_refetch, r.version), (1, 1, 1, 7));
    assert_eq!(s.converter_version().unwrap(), Some(7));

    let got = s.message(id).unwrap().unwrap();
    assert_eq!(got.text, "Rebuilt quokka text from 22 bytes");
    assert_eq!(got.links, [Link { start: 0, end: 7, url: "https://new.example/track".into() }]);
    assert!(got.needs_original, "the converter's verdict is stored with the text");
    let hits = s.search("quokka", 10, None).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, id, "same id");
    assert_eq!(hits[0].preview, "Rebuilt preview");
    assert!(s.search("wombat", 10, None).unwrap().is_empty(), "old text left the index");
    assert_eq!(s.search("order", 10, None).unwrap().len(), 2, "subjects still indexed");
    let files = s.search_files("label", 10, None).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].id, file_id, "attachments untouched");

    // Mailboxes, markers and the queued action are untouched.
    assert_eq!(got.role, Some(Role::Archive));
    assert_eq!(s.pending_operation_count().unwrap(), 1);
    assert_eq!(s.next_operation(i64::MAX).unwrap().unwrap().action, Action::Dismiss);
    assert_eq!(s.count(ListKind::Inbox).unwrap(), 1);

    // Running it again changes nothing.
    assert_eq!(reconvert(&mut s, &newer, 7, false).unwrap().changed, 0);
    s.connection()
        .execute("INSERT INTO message_fts(message_fts) VALUES ('integrity-check')", [])
        .unwrap();
}

#[test]
fn a_store_knows_when_its_text_is_stale() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("d.db");
    let core = Doormat::open_with_secrets(&db, Box::new(MemorySecrets::new())).unwrap();
    assert!(!core.text_is_stale().unwrap(), "a new store is current");
    drop(core);
    Store::open(&db).unwrap().set_converter_version(0).unwrap();
    let core = Doormat::open_with_secrets(&db, Box::new(MemorySecrets::new())).unwrap();
    assert!(core.text_is_stale().unwrap());
    let r = core.reconvert(false).unwrap();
    assert_eq!((r.examined, r.version), (0, doormat_text::CONVERTER_VERSION));
    assert!(!core.text_is_stale().unwrap());
}

#[test]
fn reconvert_all_rewrites_unchanged_text_and_repairs_the_index() {
    let mut s = Store::open_in_memory().unwrap();
    let a = s.add_account(AccountKind::Jmap, "me@example.com", None).unwrap();
    let m = FetchedMessage {
        remote_id: "r1".into(),
        mailbox_ids: vec!["in".into()],
        subject: "Parcel".into(),
        html: Some("<p>x</p>".into()),
        ..Default::default()
    };
    let current = newer(None, m.html.as_deref());
    let mut batch = s.begin_sync(a).unwrap();
    let id = batch
        .upsert(
            &m,
            &Body {
                text: &current.text,
                preview: Some(&current.preview),
                links: &current.links,
                html: m.html.as_deref(),
                text_plain: None,
                needs_original: current.needs_original,
                code: None,
                ..Body::default()
            },
        )
        .unwrap()
        .id;
    batch.commit().unwrap();
    // Damage the index: the message's row is gone.
    s.connection().execute("DELETE FROM message_fts WHERE rowid = ?1", [id.0]).unwrap();
    assert!(s.search("quokka", 10, None).unwrap().is_empty());

    // The text is already current: the default run writes nothing...
    assert_eq!(reconvert(&mut s, &newer, 7, false).unwrap().changed, 0);
    assert!(s.search("quokka", 10, None).unwrap().is_empty());
    // ...and --all rewrites it, index rows included.
    let r = reconvert(&mut s, &newer, 7, true).unwrap();
    assert_eq!((r.examined, r.changed), (1, 1));
    assert_eq!(s.search("quokka", 10, None).unwrap().len(), 1);
    assert_eq!(s.search("parcel", 10, None).unwrap().len(), 1);
}

/// A reconvert finds every message's code again with this build's finder:
/// from the new text where originals are stored, from the stored text
/// where they are not; a stale code is replaced either way.
#[test]
fn reconvert_finds_codes_again_with_and_without_originals() {
    let mut s = Store::open_in_memory().unwrap();
    let a = s.add_account(AccountKind::Jmap, "me@example.com", None).unwrap();
    let mb = |id: &str, role| Mailbox { remote_id: id.into(), name: id.into(), role };
    s.set_mailboxes(a, &[mb("in", Role::Inbox)]).unwrap();
    let text = "Your verification code is 482913. It expires in 10 minutes.";
    let mut ids = Vec::new();
    for (remote, plain) in [("with", Some(text)), ("without", None)] {
        let m = FetchedMessage {
            remote_id: remote.into(),
            mailbox_ids: vec!["in".into()],
            received_at: 100,
            subject: "Sign in to Example".into(),
            text_plain: plain.map(str::to_owned),
            ..Default::default()
        };
        let mut batch = s.begin_sync(a).unwrap();
        let up = batch
            .upsert(&m, &Body { text_plain: plain, code: Some("stale"), ..Body::text(text) })
            .unwrap();
        batch.commit().unwrap();
        ids.push(up.id);
    }
    let current = |plain: Option<&str>, html: Option<&str>| doormat_core::reconvert::current(plain, html);
    reconvert(&mut s, &current, 1, false).unwrap();
    let with_text = s.message(ids[0]).unwrap().unwrap().text;
    let want_with = doormat_core::reconvert::code("Sign in to Example", &with_text);
    let want_without = doormat_core::reconvert::code("Sign in to Example", text);
    assert_eq!(s.row(ids[0]).unwrap().unwrap().code, want_with);
    assert_eq!(s.row(ids[1]).unwrap().unwrap().code, want_without);
    assert_ne!(want_without.as_deref(), Some("stale"));
}
