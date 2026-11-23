//! The sync engine against an in-memory fake server, for the paths a real
//! server will not produce on demand: failures at chosen calls, expired
//! cursors, unfetchable messages, a pass dropped mid-page.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use doormat_core::engine::{AccountSync, PassReport, SyncError, SyncOptions};
use doormat_model::{
    AccountKind, Action, Backend, BackendError, BackendResult, Changes, Cursor, FetchedMessage,
    Mailbox, RemoteId, Role,
};
use doormat_store::{AccountId, ListKind, Store};

// ---- the fake server -----------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Method {
    Mailboxes,
    Changes,
    Fetch,
    Apply,
}

/// What a scripted call does instead of its normal work.
enum Fault {
    Fail(fn() -> BackendError),
    /// Never completes, as if the process died while waiting.
    Hang,
}

#[derive(Default)]
struct Server {
    messages: BTreeMap<RemoteId, FetchedMessage>,
    /// Every change, in order: the id that changed. Cursors index into it.
    log: Vec<RemoteId>,
    /// Cursors carry the generation they were issued in; bumping it expires
    /// every cursor issued before.
    generation: u32,
    /// Fetching these fails with a protocol error.
    unfetchable: HashSet<RemoteId>,
    next_id: u64,
}

#[derive(Default)]
struct Fake {
    server: Mutex<Server>,
    page: usize,
    faults: Mutex<HashMap<(Method, u32), Fault>>,
    calls: Mutex<HashMap<Method, u32>>,
    /// Every id passed to `fetch`, across calls.
    fetched: Mutex<Vec<RemoteId>>,
    applied: Mutex<Vec<(RemoteId, Action)>>,
}

const INBOX: &str = "mb-inbox";
const ARCHIVE: &str = "mb-archive";
const TRASH: &str = "mb-trash";
const JUNK: &str = "mb-junk";

fn mailboxes() -> Vec<Mailbox> {
    [(INBOX, Role::Inbox), (ARCHIVE, Role::Archive), (TRASH, Role::Trash), (JUNK, Role::Junk)]
        .into_iter()
        .map(|(id, role)| Mailbox {
            remote_id: id.into(),
            name: id.into(),
            role,
        })
        .collect()
}

impl Fake {
    fn new(page: usize) -> Self {
        Fake {
            page,
            ..Default::default()
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Server> {
        self.server.lock().unwrap()
    }

    /// Adds `n` messages to the inbox, each newer than the last.
    fn deliver(&self, n: usize) -> Vec<RemoteId> {
        let mut s = self.lock();
        (0..n)
            .map(|_| {
                s.next_id += 1;
                let id = format!("m{:04}", s.next_id);
                let m = FetchedMessage {
                    remote_id: id.clone(),
                    mailbox_ids: vec![INBOX.into()],
                    received_at: 1_000_000 + s.next_id as i64 * 60,
                    subject: format!("message {}", s.next_id),
                    html: Some(format!("<p>Hello <a href=\"https://example.com/{id}\">link</a></p>")),
                    ..Default::default()
                };
                s.messages.insert(id.clone(), m);
                s.log.push(id.clone());
                id
            })
            .collect()
    }

    /// Destroys a message; `logged` false hides it from the change feed
    /// (only a full listing can notice).
    fn destroy(&self, id: &str, logged: bool) {
        let mut s = self.lock();
        s.messages.remove(id);
        if logged {
            s.log.push(id.into());
        }
    }

    fn set_flag(&self, id: &str, on: bool) {
        let mut s = self.lock();
        s.messages.get_mut(id).unwrap().flagged = on;
        s.log.push(id.into());
    }

    fn expire_cursors(&self) {
        let mut s = self.lock();
        s.generation += 1;
    }

    fn ids(&self) -> BTreeSet<RemoteId> {
        self.lock().messages.keys().cloned().collect()
    }

    fn mailbox_of(&self, id: &str) -> Vec<RemoteId> {
        self.lock().messages[id].mailbox_ids.clone()
    }

    fn fault(&self, method: Method, nth: u32, fault: Fault) {
        self.faults.lock().unwrap().insert((method, nth), fault);
    }

    fn calls(&self, method: Method) -> u32 {
        self.calls.lock().unwrap().get(&method).copied().unwrap_or(0)
    }

    async fn enter(&self, method: Method) -> BackendResult<()> {
        let n = {
            let mut calls = self.calls.lock().unwrap();
            let n = calls.entry(method).or_default();
            *n += 1;
            *n
        };
        let fault = self.faults.lock().unwrap().remove(&(method, n));
        match fault {
            None => Ok(()),
            Some(Fault::Fail(e)) => Err(e()),
            Some(Fault::Hang) => std::future::pending().await,
        }
    }
}

impl Backend for Fake {
    async fn mailboxes(&self) -> BackendResult<Vec<Mailbox>> {
        self.enter(Method::Mailboxes).await?;
        Ok(mailboxes())
    }

    async fn changes(&self, since: Option<&Cursor>) -> BackendResult<Changes> {
        self.enter(Method::Changes).await?;
        let s = self.lock();
        let page = self.page;
        let Some(cursor) = since else {
            return Ok(list_page(&s, 0, s.log.len(), page));
        };
        let c = cursor.0.as_str();
        if let Some(rest) = c.strip_prefix("list:") {
            // A listing page: "list:<offset>:<log position when it began>".
            let (offset, at) = rest.split_once(':').ok_or(BackendError::CursorExpired)?;
            let offset: usize = offset.parse().map_err(|_| BackendError::CursorExpired)?;
            let at: usize = at.parse().map_err(|_| BackendError::CursorExpired)?;
            return Ok(list_page(&s, offset, at, page));
        }
        // "log:<generation>:<position>".
        let (generation, from) = c
            .strip_prefix("log:")
            .and_then(|r| r.split_once(':'))
            .and_then(|(g, n)| Some((g.parse::<u32>().ok()?, n.parse::<usize>().ok()?)))
            .ok_or(BackendError::CursorExpired)?;
        if generation < s.generation {
            return Err(BackendError::CursorExpired);
        }
        let to = (from + page).min(s.log.len());
        let mut upserted = Vec::new();
        let mut removed = Vec::new();
        for id in &s.log[from..to] {
            let list = if s.messages.contains_key(id) { &mut upserted } else { &mut removed };
            if !list.contains(id) {
                list.push(id.clone());
            }
        }
        Ok(Changes {
            upserted,
            removed,
            cursor: Cursor(format!("log:{}:{to}", s.generation)),
            has_more: to < s.log.len(),
        })
    }

    async fn fetch(&self, ids: &[RemoteId]) -> BackendResult<Vec<FetchedMessage>> {
        self.enter(Method::Fetch).await?;
        let s = self.lock();
        if ids.iter().any(|id| s.unfetchable.contains(id)) {
            return Err(BackendError::Protocol("body truncated".into()));
        }
        self.fetched.lock().unwrap().extend(ids.iter().cloned());
        Ok(ids.iter().filter_map(|id| s.messages.get(id).cloned()).collect())
    }

    async fn apply(&self, id: &RemoteId, action: &Action) -> BackendResult<()> {
        self.enter(Method::Apply).await?;
        let mut s = self.lock();
        let m = s
            .messages
            .get_mut(id)
            .ok_or_else(|| BackendError::NotFound(id.clone()))?;
        match action {
            Action::Dismiss => m.mailbox_ids = vec![ARCHIVE.into()],
            Action::Trash => m.mailbox_ids = vec![TRASH.into()],
            Action::Restore => m.mailbox_ids = vec![INBOX.into()],
            Action::SetSeen(v) => m.seen = *v,
            Action::SetFlagged(v) => m.flagged = *v,
        }
        s.log.push(id.clone());
        self.applied.lock().unwrap().push((id.clone(), action.clone()));
        Ok(())
    }
}

fn list_page(s: &Server, offset: usize, at: usize, page: usize) -> Changes {
    let mut all: Vec<&FetchedMessage> = s.messages.values().collect();
    all.sort_by(|a, b| b.received_at.cmp(&a.received_at).then(b.remote_id.cmp(&a.remote_id)));
    let ids: Vec<RemoteId> = all.iter().skip(offset).take(page).map(|m| m.remote_id.clone()).collect();
    if ids.len() < page {
        Changes {
            upserted: ids,
            removed: Vec::new(),
            cursor: Cursor(format!("log:{}:{at}", s.generation)),
            has_more: at < s.log.len(),
        }
    } else {
        Changes {
            upserted: ids,
            removed: Vec::new(),
            cursor: Cursor(format!("list:{}:{at}", offset + page)),
            has_more: true,
        }
    }
}

// ---- helpers -------------------------------------------------------------

thread_local! {
    static NOW: Cell<i64> = const { Cell::new(1_800_000_000) };
}

fn clock() -> i64 {
    NOW.with(Cell::get)
}

fn advance(secs: i64) {
    NOW.with(|n| n.set(n.get() + secs));
}

fn options() -> SyncOptions {
    SyncOptions {
        fetch_batch: 4,
        clock,
        ..SyncOptions::default()
    }
}

fn setup() -> (Store, AccountId) {
    let mut store = Store::open_in_memory().unwrap();
    let a = store.add_account(AccountKind::Jmap, "me@example.com", None).unwrap();
    (store, a)
}

async fn pass(store: &mut Store, a: AccountId, fake: &Fake) -> Result<PassReport, SyncError> {
    let opts = options();
    AccountSync::new(store, a, fake, &opts).pass().await
}

fn local_ids(store: &Store, a: AccountId) -> BTreeSet<RemoteId> {
    store.remote_ids(a).unwrap().into_iter().collect()
}

fn local(store: &Store, a: AccountId, remote: &str) -> doormat_store::MessageId {
    store.find_message(a, remote).unwrap().unwrap()
}

// ---- tests ---------------------------------------------------------------

#[tokio::test]
async fn first_pass_stores_everything_in_pages_with_text_and_links() {
    let fake = Fake::new(10);
    fake.deliver(25);
    let (mut store, a) = setup();
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!((r.added, r.updated, r.removed), (25, 0, 0));
    assert_eq!(r.pages, 3);
    assert_eq!(local_ids(&store, a), fake.ids());
    let m = store.message(local(&store, a, "m0001")).unwrap().unwrap();
    assert_eq!(m.text.trim(), "Hello link");
    assert_eq!(m.links.len(), 1);
    assert_eq!(&m.text[m.links[0].start as usize..m.links[0].end as usize], "link");
    assert!(m.html.is_some(), "originals are kept by default");

    // Nothing changed: one empty page, no work.
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!((r.added, r.updated, r.removed, r.pages), (0, 0, 0, 1));
}

#[tokio::test]
async fn originals_are_not_stored_when_the_setting_is_off() {
    let fake = Fake::new(10);
    fake.deliver(2);
    let (mut store, a) = setup();
    store.set_keep_original_bodies(false).unwrap();
    pass(&mut store, a, &fake).await.unwrap();
    let m = store.message(local(&store, a, "m0001")).unwrap().unwrap();
    assert_eq!(m.html, None);
    assert_eq!(m.text.trim(), "Hello link");
}

#[tokio::test]
async fn network_error_mid_pull_keeps_committed_pages_and_resumes_without_redoing_them() {
    let fake = Fake::new(10);
    fake.deliver(25);
    let (mut store, a) = setup();
    fake.fault(Method::Changes, 2, Fault::Fail(|| BackendError::Network("connection reset".into())));
    let err = pass(&mut store, a, &fake).await.unwrap_err();
    assert!(matches!(err, SyncError::Backend(BackendError::Network(_))));
    assert!(!err.needs_attention());
    assert_eq!(store.remote_ids(a).unwrap().len(), 10);
    assert!(store.account(a).unwrap().unwrap().cursor.is_some());

    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!(r.added, 15);
    assert_eq!(local_ids(&store, a), fake.ids());
    // Every message was fetched exactly once.
    let fetched = fake.fetched.lock().unwrap();
    assert_eq!(fetched.len(), 25);
    assert_eq!(fetched.iter().collect::<HashSet<_>>().len(), 25);
}

#[tokio::test]
async fn a_pass_dropped_mid_page_loses_nothing_and_resumes_after_the_last_commit() {
    let fake = Fake::new(10);
    fake.deliver(25);
    let (mut store, a) = setup();
    // The second page's first fetch never answers: the pass is dropped
    // there, as a crash would end it.
    fake.fault(Method::Fetch, 4, Fault::Hang);
    let opts = options();
    let dropped = tokio::time::timeout(
        Duration::from_millis(200),
        AccountSync::new(&mut store, a, &fake, &opts).pass(),
    )
    .await;
    assert!(dropped.is_err(), "the pass should have hung");
    assert_eq!(store.remote_ids(a).unwrap().len(), 10);

    let before = fake.fetched.lock().unwrap().len();
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!(r.added, 15);
    assert_eq!(fake.fetched.lock().unwrap().len() - before, 15, "committed pages are not fetched again");
    assert_eq!(local_ids(&store, a), fake.ids());
}

#[tokio::test]
async fn auth_error_on_a_queued_action_stops_the_pass_before_pulling() {
    let fake = Fake::new(10);
    let ids = fake.deliver(3);
    let (mut store, a) = setup();
    pass(&mut store, a, &fake).await.unwrap();
    store.apply_action(local(&store, a, &ids[0]), &Action::Dismiss).unwrap();
    fake.deliver(1);
    let changes_before = fake.calls(Method::Changes);
    fake.fault(Method::Apply, 1, Fault::Fail(|| BackendError::Auth("password refused".into())));

    let err = pass(&mut store, a, &fake).await.unwrap_err();
    assert!(err.needs_attention());
    assert_eq!(fake.calls(Method::Changes), changes_before, "no pull after an auth error");
    let ops = store.pending_operations().unwrap();
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].attempts, 0, "the action is not blamed for the credentials");
    assert_eq!(store.count(ListKind::Inbox).unwrap(), 2, "the dismiss stays on screen");

    // Once the credentials work, the action goes out and the new mail comes in.
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!((r.actions_sent, r.added), (1, 1));
    assert_eq!(fake.mailbox_of(&ids[0]), [ARCHIVE]);
}

#[tokio::test]
async fn not_found_on_a_queued_action_completes_it() {
    let fake = Fake::new(10);
    let ids = fake.deliver(2);
    let (mut store, a) = setup();
    pass(&mut store, a, &fake).await.unwrap();
    store.apply_action(local(&store, a, &ids[0]), &Action::Trash).unwrap();
    fake.destroy(&ids[0], true);

    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!((r.actions_sent, r.actions_gone, r.removed), (0, 1, 1));
    assert_eq!(store.pending_operation_count().unwrap(), 0);
    assert_eq!(local_ids(&store, a), fake.ids());
}

#[tokio::test]
async fn network_error_on_an_action_reschedules_it_with_backoff() {
    let fake = Fake::new(10);
    let ids = fake.deliver(2);
    let (mut store, a) = setup();
    pass(&mut store, a, &fake).await.unwrap();
    store.apply_action(local(&store, a, &ids[0]), &Action::Dismiss).unwrap();
    fake.fault(Method::Apply, 1, Fault::Fail(|| BackendError::Network("timeout".into())));

    assert!(matches!(
        pass(&mut store, a, &fake).await,
        Err(SyncError::Backend(BackendError::Network(_)))
    ));
    let op = &store.pending_operations().unwrap()[0];
    assert_eq!(op.attempts, 1);
    assert_eq!(op.not_before, clock() + 30);
    assert!(op.last_error.as_deref().unwrap().contains("timeout"));

    // Not due yet: the pass pulls without sending, and the dismiss holds
    // even though the server reports the message changed meanwhile.
    fake.set_flag(&ids[0], true);
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!((r.actions_sent, r.updated), (0, 1));
    assert_eq!(store.count(ListKind::Inbox).unwrap(), 1);
    let m = store.message(local(&store, a, &ids[0])).unwrap().unwrap();
    assert_eq!((m.role, m.flagged), (Some(Role::Archive), true));

    advance(31);
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!(r.actions_sent, 1);
    assert_eq!(fake.mailbox_of(&ids[0]), [ARCHIVE]);
    assert_eq!(store.count(ListKind::Inbox).unwrap(), 1);

    // A second failure waits twice as long.
    store.apply_action(local(&store, a, &ids[1]), &Action::Dismiss).unwrap();
    fake.fault(Method::Apply, 3, Fault::Fail(|| BackendError::RateLimited));
    fake.fault(Method::Apply, 4, Fault::Fail(|| BackendError::RateLimited));
    assert!(pass(&mut store, a, &fake).await.is_err());
    advance(31);
    assert!(pass(&mut store, a, &fake).await.is_err());
    assert_eq!(store.pending_operations().unwrap()[0].not_before, clock() + 60);
}

#[tokio::test]
async fn an_action_the_server_refuses_is_deferred_and_the_others_still_go() {
    let fake = Fake::new(10);
    let ids = fake.deliver(2);
    let (mut store, a) = setup();
    pass(&mut store, a, &fake).await.unwrap();
    store.apply_action(local(&store, a, &ids[0]), &Action::Dismiss).unwrap();
    store.apply_action(local(&store, a, &ids[1]), &Action::SetFlagged(true)).unwrap();
    fake.fault(Method::Apply, 1, Fault::Fail(|| BackendError::Protocol("invalidProperties".into())));

    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!((r.actions_sent, r.actions_deferred), (1, 1));
    assert_eq!(store.pending_operations().unwrap().len(), 1, "never given up");
    assert_eq!(store.count(ListKind::Inbox).unwrap(), 1, "its effect stays on screen");
}

#[tokio::test]
async fn expired_cursor_relists_and_removes_only_what_is_gone() {
    let fake = Fake::new(4);
    let ids = fake.deliver(10);
    let (mut store, a) = setup();
    pass(&mut store, a, &fake).await.unwrap();

    // Two messages vanish without a trace in the feed; one has an action
    // queued that is not due yet.
    fake.destroy(&ids[2], false);
    fake.destroy(&ids[5], false);
    let op = store.apply_action(local(&store, a, &ids[5]), &Action::Dismiss).unwrap();
    store.fail_operation(op, "later", Some(clock() + 3600)).unwrap();
    fake.deliver(1);
    fake.expire_cursors();

    let r = pass(&mut store, a, &fake).await.unwrap();
    assert!(r.relisted);
    assert_eq!((r.added, r.removed), (1, 1));
    let mut want = fake.ids();
    want.insert(ids[5].clone());
    assert_eq!(local_ids(&store, a), want);
    assert!(!store.account(a).unwrap().unwrap().relisting);

    // The incremental feed works again from the new cursor.
    fake.deliver(1);
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert!(!r.relisted);
    assert_eq!(r.added, 1);
}

#[tokio::test]
async fn a_relisting_interrupted_by_an_error_resumes_and_still_sweeps() {
    let fake = Fake::new(3);
    let ids = fake.deliver(10);
    let (mut store, a) = setup();
    pass(&mut store, a, &fake).await.unwrap();
    fake.destroy(&ids[0], false);
    fake.destroy(&ids[9], false);
    fake.expire_cursors();
    let n = fake.calls(Method::Changes);
    // Call n+1 is refused as expired, n+2 is the first listing page, n+3
    // the second; that one fails.
    fake.fault(Method::Changes, n + 3, Fault::Fail(|| BackendError::Network("reset".into())));
    assert!(pass(&mut store, a, &fake).await.is_err());
    assert!(store.account(a).unwrap().unwrap().relisting);
    assert_eq!(store.remote_ids(a).unwrap().len(), 10, "nothing removed before the listing is complete");

    let r = pass(&mut store, a, &fake).await.unwrap();
    assert!(r.relisted);
    assert_eq!(r.removed, 2);
    assert_eq!(local_ids(&store, a), fake.ids());
    assert!(!store.account(a).unwrap().unwrap().relisting);
}

#[tokio::test]
async fn verify_repairs_a_damaged_store_and_leaves_the_cursor_alone() {
    let fake = Fake::new(4);
    let ids = fake.deliver(9);
    let (mut store, a) = setup();
    pass(&mut store, a, &fake).await.unwrap();
    let cursor = store.account(a).unwrap().unwrap().cursor;

    // Damage: a row lost, a row that the server never had.
    let lost = local(&store, a, &ids[3]);
    store.connection().execute("DELETE FROM messages WHERE id = ?1", [lost.0]).unwrap();
    let ghost = FetchedMessage {
        remote_id: "ghost".into(),
        mailbox_ids: vec![INBOX.into()],
        subject: "ghost".into(),
        ..Default::default()
    };
    store.upsert_message(a, &ghost, "boo", None).unwrap();
    // A message gone from the server but with a queued action is kept.
    fake.destroy(&ids[4], false);
    let op = store.apply_action(local(&store, a, &ids[4]), &Action::Dismiss).unwrap();
    store.fail_operation(op, "later", Some(clock() + 3600)).unwrap();

    let opts = options();
    let r = AccountSync::new(&mut store, a, &fake, &opts).verify().await.unwrap();
    assert_eq!((r.server, r.local, r.fetched, r.removed, r.kept_pending), (8, 9, 1, 1, 1));
    assert_eq!(store.account(a).unwrap().unwrap().cursor, cursor);
    let mut want = fake.ids();
    want.insert(ids[4].clone());
    assert_eq!(local_ids(&store, a), want);

    // A second verify finds nothing to do, and the feed still works.
    let r = AccountSync::new(&mut store, a, &fake, &opts).verify().await.unwrap();
    assert_eq!((r.fetched, r.removed), (0, 0));
    fake.deliver(1);
    assert_eq!(pass(&mut store, a, &fake).await.unwrap().added, 1);
}

#[tokio::test]
async fn a_message_that_cannot_be_fetched_is_kept_for_retry_not_dropped() {
    let fake = Fake::new(10);
    let ids = fake.deliver(6);
    fake.lock().unfetchable.insert(ids[2].clone());
    let (mut store, a) = setup();

    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!((r.added, r.unfetched), (5, 1));
    let unfetched = store.unfetched(a).unwrap();
    assert_eq!(unfetched.len(), 1);
    assert_eq!(unfetched[0].0, ids[2]);

    // Still broken: retried, counted, kept.
    pass(&mut store, a, &fake).await.unwrap();
    assert_eq!(store.unfetched(a).unwrap()[0].2, 2);

    fake.lock().unfetchable.clear();
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!(r.added, 1);
    assert!(store.unfetched(a).unwrap().is_empty());
    assert_eq!(local_ids(&store, a), fake.ids());
}

#[tokio::test]
async fn an_unfetched_message_the_server_then_deletes_is_forgotten() {
    let fake = Fake::new(10);
    let ids = fake.deliver(3);
    fake.lock().unfetchable.insert(ids[1].clone());
    let (mut store, a) = setup();
    pass(&mut store, a, &fake).await.unwrap();
    fake.lock().unfetchable.clear();
    fake.destroy(&ids[1], true);
    pass(&mut store, a, &fake).await.unwrap();
    assert!(store.unfetched(a).unwrap().is_empty());
    assert_eq!(local_ids(&store, a), fake.ids());
}

#[tokio::test]
async fn a_local_action_survives_a_pull_that_runs_before_it_is_sent() {
    let fake = Fake::new(10);
    let ids = fake.deliver(2);
    let (mut store, a) = setup();
    pass(&mut store, a, &fake).await.unwrap();
    store.apply_action(local(&store, a, &ids[1]), &Action::Dismiss).unwrap();
    assert_eq!(store.count(ListKind::Inbox).unwrap(), 1);

    // Another client marks it read; a pull (no push) brings that in.
    fake.lock().messages.get_mut(&ids[1]).unwrap().seen = true;
    fake.lock().log.push(ids[1].clone());
    let opts = options();
    let mut report = PassReport::default();
    AccountSync::new(&mut store, a, &fake, &opts).pull(&mut report).await.unwrap();
    assert_eq!(report.updated, 1);
    assert_eq!(store.count(ListKind::Inbox).unwrap(), 1, "still dismissed on screen");
    assert!(store.message(local(&store, a, &ids[1])).unwrap().unwrap().seen);

    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!(r.actions_sent, 1);
    assert_eq!(fake.mailbox_of(&ids[1]), [ARCHIVE]);
    assert_eq!(store.count(ListKind::Inbox).unwrap(), 1);
    assert_eq!(store.pending_operation_count().unwrap(), 0);
}
