//! The outbox: queued, taken back, started, finished; never sent twice,
//! never lost, also across connections and a crash.

use doormat_model::AccountKind;
use doormat_store::{AccountId, OutboxId, OutboxKind, OutboxOutcome, OutboxState, Store, StoreError};

fn setup() -> (Store, AccountId) {
    let mut s = Store::open_in_memory().unwrap();
    let a = s.add_account(AccountKind::Jmap, "me@example.com", None).unwrap();
    (s, a)
}

fn state(s: &Store, id: OutboxId) -> OutboxState {
    s.outgoing(id).unwrap().unwrap().state
}

#[test]
fn an_entry_is_queued_with_what_it_carries() {
    let (mut s, a) = setup();
    let id = s.queue_outgoing(a, OutboxKind::Send, "{\"to\":\"x\"}", Some("abc@me.example"), 110).unwrap();
    let u = s.queue_outgoing(a, OutboxKind::Unsubscribe, "{}", None, 120).unwrap();
    let e = s.outgoing(id).unwrap().unwrap();
    assert_eq!((e.account, e.kind, e.payload.as_str(), e.message_id.as_deref()), (a, OutboxKind::Send, "{\"to\":\"x\"}", Some("abc@me.example")));
    assert_eq!((e.not_before, e.attempts, e.state, e.last_error, e.remote_id, e.finished_at), (110, 0, OutboxState::Queued, None, None, None));
    assert!(e.created_at > 1_700_000_000);
    assert_eq!(s.outgoing(u).unwrap().unwrap().kind, OutboxKind::Unsubscribe);
    assert_eq!(s.outbox().unwrap().iter().map(|e| e.id).collect::<Vec<_>>(), [id, u]);
    assert!(s.outgoing(OutboxId(999)).unwrap().is_none());

    let missing = AccountId(42);
    assert!(matches!(
        s.queue_outgoing(missing, OutboxKind::Send, "{}", None, 0),
        Err(StoreError::UnknownAccount(x)) if x == missing
    ));
    assert_eq!(s.outbox().unwrap().len(), 2);
    // The outbox goes with its account.
    s.remove_account(a).unwrap();
    assert!(s.outbox().unwrap().is_empty());
}

#[test]
fn only_a_queued_entry_can_be_taken_back_and_a_cancelled_one_never_starts() {
    let (mut s, a) = setup();
    let id = s.queue_outgoing(a, OutboxKind::Send, "{}", None, 100).unwrap();
    assert!(s.cancel_outgoing(id).unwrap());
    let e = s.outgoing(id).unwrap().unwrap();
    assert_eq!(e.state, OutboxState::Cancelled);
    assert!(e.finished_at.is_some());
    assert!(!s.cancel_outgoing(id).unwrap(), "twice");
    assert!(!s.start_outgoing(id).unwrap());
    assert_eq!(s.outgoing(id).unwrap().unwrap().attempts, 0);
    assert!(s.next_outgoing(a, i64::MAX).unwrap().is_none());
    assert_eq!(s.next_outgoing_time().unwrap(), None);
    // A finish for it (a confused caller) changes nothing.
    s.finish_outgoing(id, OutboxOutcome::Sent { remote_id: Some("m1") }).unwrap();
    assert_eq!(state(&s, id), OutboxState::Cancelled);

    // Once started it may be on its way: it can no longer be taken back.
    let id = s.queue_outgoing(a, OutboxKind::Send, "{}", None, 100).unwrap();
    assert!(s.start_outgoing(id).unwrap());
    assert!(!s.cancel_outgoing(id).unwrap());
    assert_eq!(state(&s, id), OutboxState::Sending);
    assert!(!s.cancel_outgoing(OutboxId(999)).unwrap());
    assert!(!s.start_outgoing(OutboxId(999)).unwrap());
}

#[test]
fn the_next_entry_is_the_oldest_due_one_of_the_account() {
    let (mut s, a) = setup();
    let b = s.add_account(AccountKind::Gmail, "b@gmail.com", None).unwrap();
    let late = s.queue_outgoing(a, OutboxKind::Send, "{}", None, 300).unwrap();
    let early = s.queue_outgoing(a, OutboxKind::Send, "{}", None, 100).unwrap();
    let other = s.queue_outgoing(b, OutboxKind::Send, "{}", None, 50).unwrap();
    assert_eq!(s.next_outgoing_time().unwrap(), Some(50));
    assert!(s.next_outgoing(a, 99).unwrap().is_none());
    assert_eq!(s.next_outgoing(a, 100).unwrap().unwrap().id, early);
    // Both due: id order.
    assert_eq!(s.next_outgoing(a, 300).unwrap().unwrap().id, late);
    assert_eq!(s.next_outgoing(b, 300).unwrap().unwrap().id, other);
    s.cancel_outgoing(late).unwrap();
    assert_eq!(s.next_outgoing(a, 300).unwrap().unwrap().id, early);
    s.cancel_outgoing(other).unwrap();
    assert_eq!(s.next_outgoing_time().unwrap(), Some(100));
}

#[test]
fn each_outcome_moves_the_entry_where_it_says() {
    let (mut s, a) = setup();
    let id = s.queue_outgoing(a, OutboxKind::Send, "{}", Some("m@me"), 100).unwrap();
    assert!(s.start_outgoing(id).unwrap());
    let e = s.next_outgoing(a, 100).unwrap().unwrap();
    assert_eq!((e.id, e.state, e.attempts), (id, OutboxState::Sending, 1));

    // No answer: still Sending (the sender asks the server before trying
    // again), offered again from the retry time.
    s.finish_outgoing(id, OutboxOutcome::Unknown { error: "timed out", retry_at: 200, since: 150 }).unwrap();
    let e = s.outgoing(id).unwrap().unwrap();
    assert_eq!((e.state, e.not_before, e.last_error.as_deref()), (OutboxState::Sending, 200, Some("timed out")));
    assert_eq!(e.unsure_since, Some(150));
    // The first time it became unsure is kept.
    s.finish_outgoing(id, OutboxOutcome::Unknown { error: "timed out", retry_at: 200, since: 190 }).unwrap();
    assert_eq!(s.outgoing(id).unwrap().unwrap().unsure_since, Some(150));
    assert!(!s.cancel_outgoing(id).unwrap());
    assert!(s.next_outgoing(a, 199).unwrap().is_none());
    assert_eq!(s.next_outgoing(a, 200).unwrap().unwrap().state, OutboxState::Sending);

    // A second attempt the server refuses outright: Queued again (nothing
    // went), so it can be taken back again.
    assert!(s.start_outgoing(id).unwrap());
    s.finish_outgoing(id, OutboxOutcome::Refused { error: "503", retry_at: 300 }).unwrap();
    let e = s.outgoing(id).unwrap().unwrap();
    assert_eq!((e.state, e.not_before, e.attempts, e.last_error.as_deref()), (OutboxState::Queued, 300, 2, Some("503")));
    // A refusal for an entry not being sent changes nothing.
    s.finish_outgoing(id, OutboxOutcome::Refused { error: "late", retry_at: 900 }).unwrap();
    assert_eq!(s.outgoing(id).unwrap().unwrap().not_before, 300);

    assert!(s.start_outgoing(id).unwrap());
    s.finish_outgoing(id, OutboxOutcome::Sent { remote_id: Some("sent-1") }).unwrap();
    let e = s.outgoing(id).unwrap().unwrap();
    assert_eq!((e.state, e.remote_id.as_deref(), e.last_error, e.attempts), (OutboxState::Sent, Some("sent-1"), None, 3));
    assert!(e.finished_at.is_some());
    assert!(!s.start_outgoing(id).unwrap(), "never sent twice");
    assert!(s.next_outgoing(a, i64::MAX).unwrap().is_none());
    // A late outcome for a sent entry is ignored.
    s.finish_outgoing(id, OutboxOutcome::GaveUp { error: "late" }).unwrap();
    assert_eq!(state(&s, id), OutboxState::Sent);

    let id = s.queue_outgoing(a, OutboxKind::Unsubscribe, "{}", None, 100).unwrap();
    assert!(s.start_outgoing(id).unwrap());
    s.finish_outgoing(id, OutboxOutcome::GaveUp { error: "410 Gone" }).unwrap();
    let e = s.outgoing(id).unwrap().unwrap();
    assert_eq!((e.state, e.last_error.as_deref()), (OutboxState::Failed, Some("410 Gone")));
    assert!(e.finished_at.is_some());
    assert!(!s.start_outgoing(id).unwrap());
    // Giving up one never started (nothing went) is allowed too.
    let id = s.queue_outgoing(a, OutboxKind::Send, "{}", None, 100).unwrap();
    s.finish_outgoing(id, OutboxOutcome::GaveUp { error: "bad draft" }).unwrap();
    assert_eq!(state(&s, id), OutboxState::Failed);
    s.finish_outgoing(OutboxId(999), OutboxOutcome::Sent { remote_id: None }).unwrap();
}

#[test]
fn finished_entries_are_pruned_after_a_week() {
    let (mut s, a) = setup();
    let old = s.queue_outgoing(a, OutboxKind::Send, "{}", None, 0).unwrap();
    let recent = s.queue_outgoing(a, OutboxKind::Send, "{}", None, 0).unwrap();
    let waiting = s.queue_outgoing(a, OutboxKind::Send, "{}", None, 0).unwrap();
    s.cancel_outgoing(old).unwrap();
    s.cancel_outgoing(recent).unwrap();
    let now = s.outgoing(old).unwrap().unwrap().finished_at.unwrap();
    s.connection()
        .execute("UPDATE outbox SET finished_at = ?1, created_at = 0 WHERE id = ?2", rusqlite::params![now - 8 * 86_400, old.0])
        .unwrap();
    s.connection().execute("UPDATE outbox SET created_at = 0 WHERE id = ?1", [waiting.0]).unwrap();
    let sent = s.queue_outgoing(a, OutboxKind::Send, "{}", None, 0).unwrap();
    s.start_outgoing(sent).unwrap();
    s.finish_outgoing(sent, OutboxOutcome::Sent { remote_id: None }).unwrap();
    // A taken-back send whose draft the window has not taken back stays,
    // however old; a queued entry stays too.
    assert_eq!(s.outbox().unwrap().iter().map(|e| e.id).collect::<Vec<_>>(), [old, recent, waiting, sent]);
    let sent_old = s.queue_outgoing(a, OutboxKind::Send, "{}", None, 0).unwrap();
    s.start_outgoing(sent_old).unwrap();
    s.finish_outgoing(sent_old, OutboxOutcome::Sent { remote_id: None }).unwrap();
    let unsub = s.queue_outgoing(a, OutboxKind::Unsubscribe, "{}", None, 0).unwrap();
    s.cancel_outgoing(unsub).unwrap();
    assert!(s.discard_outgoing(old).unwrap().is_some());
    s.connection()
        .execute(
            "UPDATE outbox SET finished_at = ?1 WHERE id IN (?2, ?3, ?4)",
            rusqlite::params![now - 8 * 86_400, old.0, sent_old.0, unsub.0],
        )
        .unwrap();
    s.finish_outgoing(OutboxId(999), OutboxOutcome::Sent { remote_id: None }).unwrap();
    // Once discarded, what finished over a week ago goes.
    assert_eq!(s.outbox().unwrap().iter().map(|e| e.id).collect::<Vec<_>>(), [recent, waiting, sent]);
}

#[test]
fn only_a_failed_or_cancelled_send_can_be_discarded_and_until_then_it_is_unfinished() {
    let (mut s, a) = setup();
    let failed = s.queue_outgoing(a, OutboxKind::Send, "{\"f\":1}", None, 0).unwrap();
    s.finish_outgoing(failed, OutboxOutcome::GaveUp { error: "It may not have been sent." }).unwrap();
    let cancelled = s.queue_outgoing(a, OutboxKind::Send, "{}", None, 0).unwrap();
    s.cancel_outgoing(cancelled).unwrap();
    let queued = s.queue_outgoing(a, OutboxKind::Send, "{}", None, 0).unwrap();
    let sending = s.queue_outgoing(a, OutboxKind::Send, "{}", None, 0).unwrap();
    s.start_outgoing(sending).unwrap();
    let sent = s.queue_outgoing(a, OutboxKind::Send, "{}", None, 0).unwrap();
    s.start_outgoing(sent).unwrap();
    s.finish_outgoing(sent, OutboxOutcome::Sent { remote_id: None }).unwrap();
    let unsub = s.queue_outgoing(a, OutboxKind::Unsubscribe, "{}", None, 0).unwrap();
    s.cancel_outgoing(unsub).unwrap();

    let ids = |s: &Store| s.unfinished_sends().unwrap().iter().map(|e| e.id).collect::<Vec<_>>();
    assert_eq!(ids(&s), [failed, cancelled]);
    for id in [queued, sending, sent, unsub, OutboxId(999)] {
        assert!(s.discard_outgoing(id).unwrap().is_none(), "{id:?}");
    }
    let e = s.discard_outgoing(failed).unwrap().unwrap();
    assert_eq!((e.id, e.payload.as_str(), e.discarded), (failed, "{\"f\":1}", true));
    assert_eq!(ids(&s), [cancelled]);
    assert_eq!(state(&s, queued), OutboxState::Queued);
    assert_eq!(state(&s, sending), OutboxState::Sending);
}

#[test]
fn an_unsubscribe_is_queued_with_its_erase_only_for_junk_and_only_once() {
    use doormat_model::{Action, FetchedMessage, Mailbox, Role};
    let (mut s, a) = setup();
    let boxes: Vec<Mailbox> = [("in", Role::Inbox), ("junk", Role::Junk), ("trash", Role::Trash)]
        .into_iter()
        .map(|(id, role)| Mailbox { remote_id: id.into(), name: id.into(), role })
        .collect();
    s.set_mailboxes(a, &boxes).unwrap();
    let put = |s: &mut Store, id: &str, mailbox: &str| {
        let m = FetchedMessage { remote_id: id.into(), mailbox_ids: vec![mailbox.into()], received_at: 100, ..Default::default() };
        let mut batch = s.begin_sync(a).unwrap();
        let up = batch.upsert(&m, &doormat_store::Body::text("text")).unwrap();
        batch.commit().unwrap();
        up.id
    };
    let junk = put(&mut s, "j1", "junk");
    let inbox = put(&mut s, "i1", "in");
    let ops = s.pending_operations().unwrap().len();

    let id = s.queue_unsubscribe(junk, "{\"url\":\"https://u.example\"}", 50).unwrap();
    let e = s.outgoing(id).unwrap().unwrap();
    assert_eq!((e.kind, e.state, e.not_before, e.account), (OutboxKind::Unsubscribe, OutboxState::Queued, 50, a));
    assert_eq!(s.message(junk).unwrap().unwrap().role, Some(Role::Trash));
    assert_eq!(s.pending_operations().unwrap().len(), ops + 1);

    // Back in Junk with its unsubscribe still queued: refused, nothing changes.
    s.apply_action_list(&[junk], &[Action::Junk]).unwrap();
    let before = (s.outbox().unwrap().len(), s.pending_operations().unwrap().len());
    assert!(matches!(s.queue_unsubscribe(junk, "{}", 50), Err(StoreError::AlreadyQueued(m)) if m == junk));
    assert_eq!((s.outbox().unwrap().len(), s.pending_operations().unwrap().len()), before);
    assert_eq!(s.message(junk).unwrap().unwrap().role, Some(Role::Junk));
    // Once that one is taken back, a new one may be queued.
    assert!(s.cancel_outgoing(id).unwrap());
    assert!(s.queue_unsubscribe(junk, "{}", 50).is_ok());

    // Not in Junk: refused, nothing changes.
    let before = (s.outbox().unwrap().len(), s.pending_operations().unwrap().len());
    assert!(matches!(s.queue_unsubscribe(inbox, "{}", 50), Err(StoreError::NotInJunk(m)) if m == inbox));
    assert_eq!((s.outbox().unwrap().len(), s.pending_operations().unwrap().len()), before);
    assert_eq!(s.message(inbox).unwrap().unwrap().role, Some(Role::Inbox));
    assert!(matches!(s.queue_unsubscribe(doormat_store::MessageId(999), "{}", 50), Err(StoreError::UnknownMessage(_))));
}

#[test]
fn a_crash_between_start_and_finish_leaves_the_entry_sending() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("outbox.db");
    let (id, a) = {
        let mut s = Store::open(&path).unwrap();
        let a = s.add_account(AccountKind::Jmap, "me@example.com", None).unwrap();
        let id = s.queue_outgoing(a, OutboxKind::Send, "{}", Some("m@me"), 10).unwrap();
        assert!(s.start_outgoing(id).unwrap());
        // The process dies here, the request perhaps sent.
        std::mem::forget(s);
        (id, a)
    };
    let mut s = Store::open(&path).unwrap();
    let e = s.next_outgoing(a, 10).unwrap().unwrap();
    assert_eq!((e.id, e.state, e.attempts), (id, OutboxState::Sending, 1));
    assert!(!s.cancel_outgoing(id).unwrap(), "it may have gone");
    // The sender asks the server, which has it.
    s.finish_outgoing(id, OutboxOutcome::Sent { remote_id: Some("found") }).unwrap();
    assert!(s.next_outgoing(a, i64::MAX).unwrap().is_none());
}

/// Take-back from the window and the sync loop's start on another
/// connection, racing on the same entries: for every entry exactly one of
/// them wins, never both, never neither.
#[test]
fn cancel_and_start_racing_on_two_connections_never_both_win() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("race.db");
    let mut s = Store::open(&path).unwrap();
    let a = s.add_account(AccountKind::Jmap, "me@example.com", None).unwrap();
    let ids: Vec<OutboxId> = (0..60).map(|_| s.queue_outgoing(a, OutboxKind::Send, "{}", None, 0).unwrap()).collect();
    drop(s);
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let run = |cancel: bool| {
        let (path, ids, barrier) = (path.clone(), ids.clone(), barrier.clone());
        std::thread::spawn(move || {
            let mut s = Store::open(&path).unwrap();
            barrier.wait();
            ids.iter()
                .map(|id| if cancel { s.cancel_outgoing(*id).unwrap() } else { s.start_outgoing(*id).unwrap() })
                .collect::<Vec<bool>>()
        })
    };
    let (cancels, starts) = (run(true), run(false));
    let (cancels, starts) = (cancels.join().unwrap(), starts.join().unwrap());
    let s = Store::open(&path).unwrap();
    for (i, id) in ids.iter().enumerate() {
        assert!(cancels[i] != starts[i], "entry {i}: cancel {} start {}", cancels[i], starts[i]);
        let want = if cancels[i] { OutboxState::Cancelled } else { OutboxState::Sending };
        assert_eq!(state(&s, *id), want);
    }
}

#[test]
fn a_send_replacing_a_kept_draft_queues_and_lets_the_old_one_go_together() {
    let (mut s, a) = setup();
    let failed = s.queue_outgoing(a, OutboxKind::Send, "{}", Some("old@me"), 0).unwrap();
    assert!(s.start_outgoing(failed).unwrap());
    s.finish_outgoing(failed, OutboxOutcome::GaveUp { error: "no" }).unwrap();
    s.set_saved_draft(Some("{\"text\":\"hi\"}")).unwrap();

    let (new, replaced) = s.queue_send_replacing(a, "{\"n\":1}", Some("new@me"), 0, Some(failed), true).unwrap();
    assert_eq!(replaced.map(|e| e.id), Some(failed));
    assert!(s.outgoing(failed).unwrap().unwrap().discarded);
    assert!(s.unfinished_sends().unwrap().is_empty(), "only one copy that can go: the new one");
    assert_eq!(state(&s, new), OutboxState::Queued);
    assert_eq!(s.saved_draft().unwrap(), None, "the saved draft went with it");

    // An entry that may still go cannot be replaced: nothing changes.
    s.set_saved_draft(Some("{}")).unwrap();
    let before = s.outbox().unwrap();
    let refused = s.queue_send_replacing(a, "{}", Some("x@me"), 0, Some(new), true);
    assert!(matches!(refused, Err(StoreError::NotReplaceable(id)) if id == new.0), "{refused:?}");
    assert_eq!(s.outbox().unwrap(), before);
    assert_eq!(s.saved_draft().unwrap().as_deref(), Some("{}"));
    // One no longer kept replaces nothing; the saved draft stays unless asked.
    let (_, none) = s.queue_send_replacing(a, "{}", Some("y@me"), 0, Some(OutboxId(999)), false).unwrap();
    assert!(none.is_none());
    assert_eq!(s.saved_draft().unwrap().as_deref(), Some("{}"));
}

#[test]
fn an_unsubscribe_that_ends_undone_puts_its_message_back_in_junk_in_the_same_write() {
    use doormat_model::{FetchedMessage, Mailbox, Role};
    let (mut s, a) = setup();
    let boxes: Vec<Mailbox> = [("in", Role::Inbox), ("junk", Role::Junk), ("trash", Role::Trash)]
        .into_iter()
        .map(|(id, role)| Mailbox { remote_id: id.into(), name: id.into(), role })
        .collect();
    s.set_mailboxes(a, &boxes).unwrap();
    let put = |s: &mut Store, id: &str| {
        let m = FetchedMessage { remote_id: id.into(), mailbox_ids: vec!["junk".into()], received_at: 100, ..Default::default() };
        let mut batch = s.begin_sync(a).unwrap();
        let up = batch.upsert(&m, &doormat_store::Body::text("text")).unwrap();
        batch.commit().unwrap();
        up.id
    };
    let role = |s: &Store, m| s.message(m).unwrap().unwrap().role;

    // Taken back: in Junk again as the cancel returns.
    let taken = put(&mut s, "j1");
    let id = s.queue_unsubscribe(taken, "{}", 50).unwrap();
    assert_eq!(role(&s, taken), Some(Role::Trash));
    assert!(s.cancel_outgoing(id).unwrap());
    assert_eq!(role(&s, taken), Some(Role::Junk));

    // Given up on: in Junk again with the failure.
    let failed = put(&mut s, "j2");
    let id = s.queue_unsubscribe(failed, "{}", 0).unwrap();
    assert!(s.start_outgoing(id).unwrap());
    s.finish_outgoing(id, OutboxOutcome::GaveUp { error: "404" }).unwrap();
    assert_eq!(role(&s, failed), Some(Role::Junk));

    // Moved elsewhere meanwhile: left where the owner put it.
    let moved = put(&mut s, "j3");
    let id = s.queue_unsubscribe(moved, "{}", 0).unwrap();
    s.apply_action_list(&[moved], &[doormat_model::Action::Restore]).unwrap();
    assert!(s.start_outgoing(id).unwrap());
    s.finish_outgoing(id, OutboxOutcome::GaveUp { error: "404" }).unwrap();
    assert_eq!(role(&s, moved), Some(Role::Inbox));

    // Done: it stays erased.
    let done = put(&mut s, "j4");
    let id = s.queue_unsubscribe(done, "{}", 0).unwrap();
    assert!(s.start_outgoing(id).unwrap());
    s.finish_outgoing(id, OutboxOutcome::Sent { remote_id: None }).unwrap();
    assert_eq!(role(&s, done), Some(Role::Trash));
}
