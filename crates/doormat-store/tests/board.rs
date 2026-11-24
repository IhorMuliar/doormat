//! The board: its two lists and their order, and pins coming down by
//! themselves once, after their day.

use doormat_model::{AccountKind, Action, Address, FetchedMessage, Mailbox, Role, Timestamp};
use doormat_store::{AccountId, Body, ListKind, MessageId, Store};

const DAY: i64 = 86_400;
/// 1 December 2026, 00:00 UTC.
const DEC1: Timestamp = 1_796_083_200;

fn setup() -> (Store, AccountId) {
    let mut s = Store::open_in_memory().unwrap();
    let a = s.add_account(AccountKind::Jmap, "me@example.com", None).unwrap();
    let boxes: Vec<Mailbox> = [("in", Role::Inbox), ("arch", Role::Archive), ("junk", Role::Junk), ("trash", Role::Trash)]
        .into_iter()
        .map(|(id, role)| Mailbox { remote_id: id.into(), name: id.into(), role })
        .collect();
    s.set_mailboxes(a, &boxes).unwrap();
    (s, a)
}

/// Stores a message received at `at` in `mailbox`, good until `until`.
fn put(s: &mut Store, a: AccountId, id: &str, at: Timestamp, mailbox: &str, until: Option<Timestamp>) -> MessageId {
    let m = FetchedMessage {
        remote_id: id.into(),
        mailbox_ids: vec![mailbox.into()],
        received_at: at,
        subject: id.into(),
        from: vec![Address { name: None, email: "x@shop.example".into() }],
        ..Default::default()
    };
    let mut batch = s.begin_sync(a).unwrap();
    let up = batch.upsert(&m, &Body { until, ..Body::text("text") }).unwrap();
    batch.commit().unwrap();
    up.id
}

fn pin(s: &mut Store, ids: &[MessageId]) {
    s.apply_action_list(ids, &[Action::SetFlagged(true), Action::Dismiss]).unwrap();
}

fn ids(rows: &[doormat_store::MessageRow]) -> Vec<MessageId> {
    rows.iter().map(|r| r.id).collect()
}

#[test]
fn dated_pins_come_first_soonest_first_and_the_rest_newest_first() {
    let (mut s, a) = setup();
    let now = DEC1 + 10 * 3600; // 1 Dec, 10:00
    let dec5_old = put(&mut s, a, "dec5-old", DEC1 - 9 * DAY, "in", Some(DEC1 + 4 * DAY));
    let dec5_new = put(&mut s, a, "dec5-new", DEC1 - 2 * DAY, "in", Some(DEC1 + 4 * DAY));
    let today = put(&mut s, a, "today", DEC1 - 5 * DAY, "in", Some(DEC1));
    let dec3 = put(&mut s, a, "dec3", DEC1 - 7 * DAY, "in", Some(DEC1 + 2 * DAY));
    let over = put(&mut s, a, "over", DEC1 - DAY, "in", Some(DEC1 - DAY));
    let plain_old = put(&mut s, a, "plain-old", DEC1 - 30 * DAY, "in", None);
    let plain_new = put(&mut s, a, "plain-new", DEC1 - 3 * DAY, "in", None);
    pin(&mut s, &[dec5_old, dec5_new, today, dec3, over, plain_old, plain_new]);
    // Flagged on the mat stays on the mat; junk and Trash are never pins.
    let mat = put(&mut s, a, "mat", DEC1, "in", Some(DEC1 + DAY));
    let junk = put(&mut s, a, "junk", DEC1, "junk", Some(DEC1 + DAY));
    let trash = put(&mut s, a, "trash", DEC1, "trash", None);
    s.apply_actions(&[mat, junk, trash], &Action::SetFlagged(true)).unwrap();

    let board = s.board(now, 50).unwrap();
    // Today's date is still to come until the day ends.
    assert_eq!(ids(&board.dated), [today, dec3, dec5_new, dec5_old]);
    // A date already over is on the undated list, by its date received.
    assert_eq!(ids(&board.undated), [over, plain_new, plain_old]);
    assert_eq!(board.dated.len() + board.undated.len(), s.count(ListKind::Board).unwrap() as usize);

    // At midnight today's pin is over.
    let board = s.board(DEC1 + DAY, 50).unwrap();
    assert_eq!(ids(&board.dated), [dec3, dec5_new, dec5_old]);
    assert_eq!(ids(&board.undated), [over, plain_new, today, plain_old]);

    let board = s.board(now, 2).unwrap();
    assert_eq!((ids(&board.dated), ids(&board.undated)), (vec![today, dec3], vec![over, plain_new]));
    assert_eq!(s.board(now, 0).unwrap(), Default::default());
}

#[test]
fn a_pin_comes_down_once_after_its_day_and_stays_put_away() {
    let (mut s, a) = setup();
    let ticket = put(&mut s, a, "ticket", DEC1 - DAY, "in", Some(DEC1 + 2 * DAY));
    let later = put(&mut s, a, "later", DEC1 - DAY, "in", Some(DEC1 + 9 * DAY));
    let undated = put(&mut s, a, "undated", DEC1 - DAY, "in", None);
    pin(&mut s, &[ticket, later, undated]);
    let queued = s.pending_operation_count().unwrap();

    // The first call ever only notes the time.
    assert_eq!(s.take_down_expired(DEC1).unwrap(), 0);
    // Not yet: the ticket's day (3 Dec) has not ended.
    assert_eq!(s.take_down_expired(DEC1 + 3 * DAY - 1).unwrap(), 0);
    assert_eq!(s.pending_operation_count().unwrap(), queued);
    // At midnight it comes down: unflagged, queued for the server, still
    // put away and searchable.
    assert_eq!(s.take_down_expired(DEC1 + 3 * DAY).unwrap(), 1);
    let row = s.row(ticket).unwrap().unwrap();
    assert!(!row.flagged);
    assert_eq!(row.role, Some(Role::Archive));
    assert_eq!(s.search("ticket", 5, None).unwrap().len(), 1);
    let last = s.pending_operations().unwrap().pop().unwrap();
    assert_eq!(last.action, Action::SetFlagged(false));
    assert_eq!(ids(&s.board(DEC1 + 3 * DAY, 10).unwrap().dated), [later]);

    // Once: pinned again by the owner, it is not taken down again.
    pin(&mut s, &[ticket]);
    assert_eq!(s.take_down_expired(DEC1 + 4 * DAY).unwrap(), 0);
    assert!(s.row(ticket).unwrap().unwrap().flagged);
    assert_eq!(ids(&s.board(DEC1 + 4 * DAY, 10).unwrap().undated), [undated, ticket]);
    assert!(s.row(undated).unwrap().unwrap().flagged);
}

#[test]
fn a_pin_pinned_after_its_day_is_never_taken_down() {
    let (mut s, a) = setup();
    assert_eq!(s.take_down_expired(DEC1).unwrap(), 0);
    let old = put(&mut s, a, "old", DEC1 - 9 * DAY, "in", Some(DEC1 - 5 * DAY));
    pin(&mut s, &[old]);
    for t in [DEC1 + 1, DEC1 + DAY, DEC1 + 30 * DAY] {
        assert_eq!(s.take_down_expired(t).unwrap(), 0);
    }
    let board = s.board(DEC1 + 30 * DAY, 10).unwrap();
    assert_eq!(ids(&board.undated), [old]);
}

#[test]
fn expiry_leaves_the_mat_alone_and_a_clock_set_back_counts_no_day_twice() {
    let (mut s, a) = setup();
    assert_eq!(s.take_down_expired(DEC1).unwrap(), 0);
    // Flagged in the inbox: on the mat, not a pin; expiry does not touch it.
    let mat = put(&mut s, a, "mat", DEC1 - DAY, "in", Some(DEC1 + DAY));
    s.apply_action(mat, &Action::SetFlagged(true)).unwrap();
    let a_pin = put(&mut s, a, "pin", DEC1 - DAY, "in", Some(DEC1 + DAY));
    pin(&mut s, &[a_pin]);
    assert_eq!(s.take_down_expired(DEC1 + 5 * DAY).unwrap(), 1);
    assert!(s.row(mat).unwrap().unwrap().flagged);
    assert!(!s.row(a_pin).unwrap().unwrap().flagged);

    // The clock goes back three days; the pin is pinned again. Its day
    // already counted, so it is not taken down when the clock passes it
    // again.
    pin(&mut s, &[a_pin]);
    assert_eq!(s.take_down_expired(DEC1 + 2 * DAY).unwrap(), 0);
    assert_eq!(s.take_down_expired(DEC1 + 4 * DAY).unwrap(), 0);
    assert!(s.row(a_pin).unwrap().unwrap().flagged);
}

#[test]
fn expiry_takes_down_every_pin_due_and_replaces_its_queued_flag() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.db");
    let mut s = Store::open(&path).unwrap();
    let a = s.add_account(AccountKind::Jmap, "me@example.com", None).unwrap();
    let boxes: Vec<Mailbox> = [("in", Role::Inbox), ("arch", Role::Archive)]
        .into_iter()
        .map(|(id, role)| Mailbox { remote_id: id.into(), name: id.into(), role })
        .collect();
    s.set_mailboxes(a, &boxes).unwrap();
    let pins: Vec<MessageId> =
        (0..20).map(|i| put(&mut s, a, &format!("p{i}"), DEC1, "in", Some(DEC1 + (i % 3) * DAY))).collect();
    pin(&mut s, &pins);
    assert_eq!(s.take_down_expired(DEC1).unwrap(), 0);
    // Another connection sees every pin whose day ended taken down.
    let before = s.pending_operation_count().unwrap();
    assert_eq!(s.take_down_expired(DEC1 + 10 * DAY).unwrap(), 20);
    let other = Store::open(&path).unwrap();
    assert_eq!(other.count(ListKind::Board).unwrap(), 0);
    // Each pin's SetFlagged(true) is replaced by the SetFlagged(false).
    assert_eq!(other.pending_operation_count().unwrap(), before);
}
