//! The columns and calls the contract step wired for real: the until date,
//! the junk reason and the unsubscribe link through upsert, reads and
//! rewrites; the board as a list; a pin as one transaction.

use doormat_model::{AccountKind, Action, Address, FetchedMessage, Mailbox, Role};
use doormat_store::{AccountId, Body, Extras, ListKind, Store};

fn setup(kind: AccountKind) -> (Store, AccountId) {
    let mut s = Store::open_in_memory().unwrap();
    let a = s.add_account(kind, "me@example.com", None).unwrap();
    let boxes: Vec<Mailbox> = [("in", Role::Inbox), ("arch", Role::Archive), ("junk", Role::Junk), ("trash", Role::Trash)]
        .into_iter()
        .map(|(id, role)| Mailbox { remote_id: id.into(), name: id.into(), role })
        .collect();
    s.set_mailboxes(a, &boxes).unwrap();
    (s, a)
}

fn msg(id: &str, at: i64, mailbox: &str) -> FetchedMessage {
    FetchedMessage {
        remote_id: id.into(),
        mailbox_ids: vec![mailbox.into()],
        received_at: at,
        subject: "Lisbon, 12-16 Dec".into(),
        from: vec![Address { name: None, email: "news@shop.example".into() }],
        list_unsubscribe: Some("<https://shop.example/u/1>".into()),
        spam_score: Some("spam, score=8.50".into()),
        dkim_signatures: vec!["v=1; d=shop.example; h=From:List-Unsubscribe".into()],
        ..Default::default()
    }
}

#[test]
fn until_reason_and_unsubscribe_go_through_upsert_reads_and_rewrites() {
    let (mut s, a) = setup(AccountKind::Gmail);
    let body = Body {
        until: Some(1_765_843_200),
        junk_why: Some("Gmail: SPF pass"),
        unsubscribe: Some("https://shop.example/u/1"),
        html: Some("<p>x</p>"),
        ..Body::text("Check-out 16 Dec")
    };
    let mut batch = s.begin_sync(a).unwrap();
    let id = batch.upsert(&msg("r1", 100, "junk"), &body).unwrap().id;
    batch.commit().unwrap();

    let row = s.row(id).unwrap().unwrap();
    assert_eq!(row.until, Some(1_765_843_200));
    assert_eq!(row.junk_why.as_deref(), Some("Gmail: SPF pass"));
    assert!(row.can_unsubscribe);
    assert_eq!(s.list(ListKind::Junk, 5, None).unwrap()[0], row);
    let m = s.message(id).unwrap().unwrap();
    assert_eq!(m.unsubscribe.as_deref(), Some("https://shop.example/u/1"));
    assert_eq!(m.spam_score.as_deref(), Some("spam, score=8.50"));
    assert_eq!(m.dkim_signatures, ["v=1; d=shop.example; h=From:List-Unsubscribe"]);

    // A reconvert reads the headers back with the originals...
    let o = &s.originals_after(None, 10).unwrap()[0];
    assert_eq!((o.received_at, o.headers.kind), (100, AccountKind::Gmail));
    assert_eq!(o.headers.sender_email.as_deref(), Some("news@shop.example"));
    assert_eq!(o.headers.dkim_signatures.len(), 1);
    // ...and a rewrite that only changes them is written.
    let rewrite = Body { until: None, junk_why: Some("Gmail: DMARC fail"), unsubscribe: None, ..Body::text("Check-out 16 Dec") };
    assert_eq!(s.rewrite_texts(&[(id, rewrite)], false).unwrap(), 1);
    let row = s.row(id).unwrap().unwrap();
    assert_eq!((row.until, row.junk_why.as_deref(), row.can_unsubscribe), (None, Some("Gmail: DMARC fail"), false));
    assert_eq!(s.rewrite_texts(&[(id, rewrite)], false).unwrap(), 0, "nothing changed the second time");

    // Mail without originals gets them through set_extras.
    let extras = Extras { code: None, until: Some(5), junk_why: None, unsubscribe: Some("https://u.example") };
    assert_eq!(s.set_extras(&[(id, extras)]).unwrap(), 1);
    assert_eq!(s.set_extras(&[(id, extras)]).unwrap(), 0);
    assert_eq!(s.row(id).unwrap().unwrap().until, Some(5));
}

#[test]
fn the_board_is_flagged_mail_out_of_the_inbox_and_a_pin_is_one_transaction() {
    let (mut s, a) = setup(AccountKind::Jmap);
    let inbox = s.upsert_message(a, &msg("mat", 300, "in"), "x", None).unwrap();
    let away = s.upsert_message(a, &msg("away", 200, "arch"), "x", None).unwrap();
    let junk = s.upsert_message(a, &msg("junk", 100, "junk"), "x", None).unwrap();
    s.apply_actions(&[inbox, away, junk], &Action::SetFlagged(true)).unwrap();
    // Flagged on the mat stays on the mat; junk is never a pin.
    let board: Vec<_> = s.list(ListKind::Board, 10, None).unwrap().into_iter().map(|r| r.id).collect();
    assert_eq!(board, [away]);
    assert_eq!(s.count(ListKind::Board).unwrap(), 1);

    let ops = s.apply_action_list(&[inbox], &[Action::SetFlagged(true), Action::Dismiss]).unwrap();
    assert_eq!(ops.len(), 2);
    let board: Vec<_> = s.list(ListKind::Board, 10, None).unwrap().into_iter().map(|r| r.id).collect();
    assert_eq!(board, [inbox, away]);
    assert_eq!(s.count(ListKind::Inbox).unwrap(), 0);
    // All or nothing.
    let gone = doormat_store::MessageId(999);
    assert!(s.apply_action_list(&[away, gone], &[Action::SetFlagged(false), Action::Dismiss]).is_err());
    assert_eq!(s.count(ListKind::Board).unwrap(), 2);
}
