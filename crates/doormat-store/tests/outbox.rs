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
    s.finish_outgoing(id, OutboxOutcome::Unknown { error: "timed out", retry_at: 200 }).unwrap();
    let e = s.outgoing(id).unwrap().unwrap();
    assert_eq!((e.state, e.not_before, e.last_error.as_deref()), (OutboxState::Sending, 200, Some("timed out")));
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
    // Only what finished over a week ago goes; a queued entry, however old, stays.
    assert_eq!(s.outbox().unwrap().iter().map(|e| e.id).collect::<Vec<_>>(), [recent, waiting, sent]);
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
