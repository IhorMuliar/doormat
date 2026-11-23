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
    /// Does the work (an `apply` reaches the server), then never answers:
    /// a crash between the server's confirmation and the queue update.
    HangAfter,
}

/// Code run inside a backend call, e.g. another writer acting meanwhile.
type Hook = Box<dyn FnMut() + Send>;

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
    /// Left out of full listings (a server quirk) though they exist.
    hidden: HashSet<RemoteId>,
    /// Applying an action to these never gets an answer.
    timeouts: HashSet<RemoteId>,
    next_id: u64,
    /// Listings name their messages as `listed` (as the Gmail backend
    /// does) and each page repeats the one before it, as a listing that
    /// steps back after a deletion would.
    listed_mode: bool,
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
    /// Run at the start of every `apply` / `fetch`.
    apply_hook: Mutex<Option<Hook>>,
    fetch_hook: Mutex<Option<Hook>>,
    changes_hook: Mutex<Option<Hook>>,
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

    fn on_apply(&self, hook: impl FnMut() + Send + 'static) {
        *self.apply_hook.lock().unwrap() = Some(Box::new(hook));
    }

    fn on_changes(&self, hook: impl FnMut() + Send + 'static) {
        *self.changes_hook.lock().unwrap() = Some(Box::new(hook));
    }

    fn on_fetch(&self, hook: impl FnMut() + Send + 'static) {
        *self.fetch_hook.lock().unwrap() = Some(Box::new(hook));
    }

    fn run_hook(slot: &Mutex<Option<Hook>>) {
        let taken = slot.lock().unwrap().take();
        if let Some(mut hook) = taken {
            hook();
            let mut slot = slot.lock().unwrap();
            if slot.is_none() {
                *slot = Some(hook);
            }
        }
    }

    /// Returns whether the call should hang after doing its work.
    async fn enter(&self, method: Method) -> BackendResult<bool> {
        let n = {
            let mut calls = self.calls.lock().unwrap();
            let n = calls.entry(method).or_default();
            *n += 1;
            *n
        };
        let fault = self.faults.lock().unwrap().remove(&(method, n));
        match fault {
            None => Ok(false),
            Some(Fault::Fail(e)) => Err(e()),
            Some(Fault::Hang) => std::future::pending().await,
            Some(Fault::HangAfter) => Ok(true),
        }
    }
}

impl Backend for Fake {
    async fn mailboxes(&self) -> BackendResult<Vec<Mailbox>> {
        self.enter(Method::Mailboxes).await?;
        Ok(mailboxes())
    }

    async fn changes(&self, since: Option<&Cursor>) -> BackendResult<Changes> {
        Fake::run_hook(&self.changes_hook);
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
            listed: Vec::new(),
            removed,
            cursor: Cursor(format!("log:{}:{to}", s.generation)),
            has_more: to < s.log.len(),
        })
    }

    async fn fetch(&self, ids: &[RemoteId]) -> BackendResult<Vec<FetchedMessage>> {
        self.enter(Method::Fetch).await?;
        Fake::run_hook(&self.fetch_hook);
        let s = self.lock();
        if ids.iter().any(|id| s.unfetchable.contains(id)) {
            return Err(BackendError::Protocol("body truncated".into()));
        }
        self.fetched.lock().unwrap().extend(ids.iter().cloned());
        Ok(ids.iter().filter_map(|id| s.messages.get(id).cloned()).collect())
    }

    async fn apply(&self, id: &RemoteId, action: &Action) -> BackendResult<()> {
        let hang_after = self.enter(Method::Apply).await?;
        Fake::run_hook(&self.apply_hook);
        if self.lock().timeouts.contains(id) {
            return Err(BackendError::Network("timed out".into()));
        }
        self.apply_now(id, action)?;
        if hang_after {
            std::future::pending::<()>().await;
        }
        Ok(())
    }
}

impl Fake {
    fn apply_now(&self, id: &RemoteId, action: &Action) -> BackendResult<()> {
        let mut s = self.lock();
        let m = s
            .messages
            .get_mut(id)
            .ok_or_else(|| BackendError::NotFound(id.clone()))?;
        match action {
            Action::Dismiss => m.mailbox_ids = vec![ARCHIVE.into()],
            Action::Trash => m.mailbox_ids = vec![TRASH.into()],
            Action::Restore => m.mailbox_ids = vec![INBOX.into()],
            Action::Junk => m.mailbox_ids = vec![JUNK.into()],
            Action::SetSeen(v) => m.seen = *v,
            Action::SetFlagged(v) => m.flagged = *v,
        }
        s.log.push(id.clone());
        self.applied.lock().unwrap().push((id.clone(), action.clone()));
        Ok(())
    }
}

fn list_page(s: &Server, offset: usize, at: usize, page: usize) -> Changes {
    let mut all: Vec<&FetchedMessage> = s.messages.values().filter(|m| !s.hidden.contains(&m.remote_id)).collect();
    all.sort_by(|a, b| b.received_at.cmp(&a.received_at).then(b.remote_id.cmp(&a.remote_id)));
    let ids: Vec<RemoteId> = all.iter().skip(offset).take(page).map(|m| m.remote_id.clone()).collect();
    if s.listed_mode {
        let again = all.iter().skip(offset.saturating_sub(page)).take(offset.min(page)).map(|m| m.remote_id.clone());
        let listed: Vec<RemoteId> = again.chain(ids.iter().cloned()).collect();
        let (cursor, has_more) = if ids.len() < page {
            (Cursor(format!("log:{}:{at}", s.generation)), at < s.log.len())
        } else {
            (Cursor(format!("list:{}:{at}", offset + page)), true)
        };
        return Changes {
            upserted: Vec::new(),
            listed,
            removed: Vec::new(),
            cursor,
            has_more,
        };
    }
    if ids.len() < page {
        Changes {
            upserted: ids,
            listed: Vec::new(),
            removed: Vec::new(),
            cursor: Cursor(format!("log:{}:{at}", s.generation)),
            has_more: at < s.log.len(),
        }
    } else {
        Changes {
            upserted: ids,
            listed: Vec::new(),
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

/// A store in a file, so a second connection (the window, or another
/// writer) can act on it while a pass runs.
fn setup_file() -> (tempfile::TempDir, std::path::PathBuf, Store, AccountId) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("d.db");
    let mut store = Store::open(&path).unwrap();
    let a = store.add_account(AccountKind::Jmap, "me@example.com", None).unwrap();
    (dir, path, store, a)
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

    // One unanswered action is deferred; the pass goes on.
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!((r.actions_sent, r.actions_deferred), (0, 1));
    assert!(!r.is_clean());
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

/// An action the backend cannot carry out for this message (here: the
/// account has no junk mailbox on the server) is deferred like any refused
/// action; it does not stop the account: mailboxes are refreshed, the pull
/// runs, the actions behind it are sent.
#[tokio::test]
async fn an_action_that_cannot_be_carried_out_does_not_stop_the_pass() {
    let fake = Fake::new(10);
    let ids = fake.deliver(2);
    let (mut store, a) = setup();
    pass(&mut store, a, &fake).await.unwrap();
    store.apply_action(local(&store, a, &ids[0]), &Action::Junk).unwrap();
    store.apply_action(local(&store, a, &ids[1]), &Action::Dismiss).unwrap();
    fake.deliver(1);
    let (mailboxes, changes) = (fake.calls(Method::Mailboxes), fake.calls(Method::Changes));
    fake.fault(Method::Apply, 1, Fault::Fail(|| BackendError::Refused("the account has no junk mailbox".into())));

    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!((r.actions_sent, r.actions_deferred, r.added), (1, 1, 1), "{r:?}");
    assert!(fake.calls(Method::Mailboxes) > mailboxes && fake.calls(Method::Changes) > changes);
    assert_eq!(fake.mailbox_of(&ids[1]), [ARCHIVE], "the action behind it went");
    let ops = store.pending_operations().unwrap();
    assert_eq!((ops.len(), ops[0].action.clone(), ops[0].attempts), (1, Action::Junk, 1));
}

/// A message's actions reach the server in the order they were taken: when
/// one is deferred, the ones behind it for the same message wait too.
#[tokio::test]
async fn a_deferred_action_holds_back_the_later_ones_for_its_message() {
    let fake = Fake::new(10);
    let ids = fake.deliver(2);
    let (mut store, a) = setup();
    pass(&mut store, a, &fake).await.unwrap();
    let m = local(&store, a, &ids[0]);
    store.apply_action(m, &Action::Junk).unwrap();
    store.apply_action(m, &Action::Trash).unwrap();
    store.apply_action(local(&store, a, &ids[1]), &Action::Dismiss).unwrap();
    fake.fault(Method::Apply, 1, Fault::Fail(|| BackendError::Refused("not now".into())));

    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!((r.actions_sent, r.actions_deferred), (1, 1), "{r:?}");
    assert_eq!(fake.mailbox_of(&ids[0]), [INBOX], "Trash did not overtake the deferred Junk");
    assert_eq!(fake.mailbox_of(&ids[1]), [ARCHIVE]);
    let queued: Vec<Action> = store.pending_operations().unwrap().into_iter().map(|o| o.action).collect();
    assert_eq!(queued, [Action::Junk, Action::Trash]);
}

#[tokio::test]
async fn listed_messages_already_held_are_not_fetched_again_except_in_a_relisting() {
    let fake = Fake::new(4);
    fake.lock().listed_mode = true;
    let ids = fake.deliver(10);
    let (mut store, a) = setup();
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!(local_ids(&store, a), fake.ids());
    assert_eq!(r.added, 10);
    // Every page but the first repeated the one before: still one fetch each.
    let fetched = fake.fetched.lock().unwrap().clone();
    assert_eq!(fetched.len(), 10, "{fetched:?}");

    // A change the feed never reported, then an expired cursor: the
    // relisting fetches everything it lists again, so the stale copy is
    // replaced, and marks it all as listed.
    fake.lock().messages.get_mut(&ids[3]).unwrap().seen = true;
    fake.expire_cursors();
    fake.fetched.lock().unwrap().clear();
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert!(r.relisted);
    assert_eq!(r.removed, 0);
    let refetched: BTreeSet<RemoteId> = fake.fetched.lock().unwrap().iter().cloned().collect();
    assert_eq!(refetched, fake.ids());
    assert!(store.message(local(&store, a, &ids[3])).unwrap().unwrap().seen);
}

#[tokio::test]
async fn a_pull_stops_at_its_budget_and_the_next_pass_goes_on() {
    let fake = Fake::new(3);
    fake.deliver(10);
    let (mut store, a) = setup();
    let opts = SyncOptions {
        pull_budget: Duration::ZERO,
        ..options()
    };
    let mut passes = 0;
    loop {
        passes += 1;
        let r = AccountSync::new(&mut store, a, &fake, &opts).pass().await.unwrap();
        assert!(r.pages <= 1);
        if !r.more {
            break;
        }
    }
    assert_eq!(passes, 4);
    assert_eq!(local_ids(&store, a), fake.ids());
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

    // Still broken: retried, counted, kept, and the pass is not clean.
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!(store.unfetched(a).unwrap()[0].2, 2);
    assert_eq!(r.unfetched, 1);
    assert!(!r.is_clean());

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

#[tokio::test]
async fn a_newer_action_queued_while_one_is_being_sent_stays_queued_and_goes_next() {
    let fake = Fake::new(10);
    let ids = fake.deliver(1);
    let (_dir, path, mut store, a) = setup_file();
    pass(&mut store, a, &fake).await.unwrap();
    let m = local(&store, a, &ids[0]);
    store.apply_action(m, &Action::Trash).unwrap();

    // While Trash is on the wire, the owner restores the message from the
    // window (another connection). Restore's own send then goes unanswered.
    let window_path = path.clone();
    let mut once = Some(());
    fake.on_apply(move || {
        if once.take().is_some() {
            let mut window = Store::open(&window_path).unwrap();
            window.apply_action(m, &Action::Restore).unwrap();
        }
    });
    fake.fault(Method::Apply, 2, Fault::Fail(|| BackendError::Network("timeout".into())));
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!((r.actions_sent, r.actions_deferred), (1, 1));
    assert_eq!(fake.mailbox_of(&ids[0]), [TRASH], "Trash reached the server");
    let queued = store.pending_operations().unwrap();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].action, Action::Restore, "completing Trash left Restore queued");
    assert_eq!(store.message(m).unwrap().unwrap().role, Some(Role::Inbox), "the screen shows the restore");

    advance(31);
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!(r.actions_sent, 1);
    assert_eq!(fake.mailbox_of(&ids[0]), [INBOX]);
    assert_eq!(store.pending_operation_count().unwrap(), 0);
    assert_eq!(store.count(ListKind::Inbox).unwrap(), 1);
}

#[tokio::test]
async fn not_found_for_a_spared_message_removes_it_once_a_fetch_confirms() {
    let fake = Fake::new(4);
    let ids = fake.deliver(6);
    let (mut store, a) = setup();
    pass(&mut store, a, &fake).await.unwrap();
    // Gone on the server without a trace; an action for it is queued and
    // not due, so the relisting spares the local row.
    fake.destroy(&ids[1], false);
    let op = store.apply_action(local(&store, a, &ids[1]), &Action::Dismiss).unwrap();
    store.fail_operation(op, "later", Some(clock() + 100)).unwrap();
    fake.expire_cursors();
    pass(&mut store, a, &fake).await.unwrap();
    assert!(store.find_message(a, &ids[1]).unwrap().is_some(), "spared for its action");

    advance(101);
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!((r.actions_gone, r.removed), (1, 1));
    assert!(store.find_message(a, &ids[1]).unwrap().is_none(), "no phantom left");
    assert_eq!(store.pending_operation_count().unwrap(), 0);
    assert_eq!(local_ids(&store, a), fake.ids());
}

#[tokio::test]
async fn not_found_for_a_message_the_server_still_returns_is_retried_not_dropped() {
    let fake = Fake::new(10);
    let ids = fake.deliver(1);
    let (mut store, a) = setup();
    pass(&mut store, a, &fake).await.unwrap();
    store.apply_action(local(&store, a, &ids[0]), &Action::Dismiss).unwrap();
    fake.fault(Method::Apply, 1, Fault::Fail(|| BackendError::NotFound("m0001".into())));
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!((r.actions_gone, r.actions_deferred), (0, 1));
    assert!(store.find_message(a, &ids[0]).unwrap().is_some());
    assert_eq!(store.pending_operation_count().unwrap(), 1);
}

#[tokio::test]
async fn a_relisting_confirmation_that_fails_is_kept_for_retry_and_not_clean() {
    let fake = Fake::new(4);
    let ids = fake.deliver(6);
    let (mut store, a) = setup();
    pass(&mut store, a, &fake).await.unwrap();
    // The server leaves one message out of listings and cannot deliver it.
    fake.lock().hidden.insert(ids[2].clone());
    fake.lock().unfetchable.insert(ids[2].clone());
    fake.expire_cursors();

    let r = pass(&mut store, a, &fake).await.unwrap();
    assert!(r.relisted);
    assert_eq!((r.removed, r.unconfirmed), (0, 1));
    assert!(!r.is_clean());
    assert!(store.find_message(a, &ids[2]).unwrap().is_some(), "not removed");
    assert_eq!(store.unfetched(a).unwrap()[0].0, ids[2]);

    // Still failing: the retry counts it as unconfirmed again.
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert!(!r.relisted);
    assert_eq!((r.unconfirmed, r.unfetched), (1, 0));
    assert!(!r.is_clean());

    // Fetchable again: the retry confirms it and the record goes.
    fake.lock().unfetchable.clear();
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert!(r.is_clean());
    assert!(store.unfetched(a).unwrap().is_empty());

    // Unconfirmed again, then really gone: the retry removes it.
    fake.lock().unfetchable.insert(ids[2].clone());
    fake.expire_cursors();
    pass(&mut store, a, &fake).await.unwrap();
    fake.lock().unfetchable.clear();
    fake.destroy(&ids[2], false);
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!(r.removed, 1);
    assert!(store.find_message(a, &ids[2]).unwrap().is_none());
    assert!(store.unfetched(a).unwrap().is_empty());
}

#[tokio::test]
async fn a_verify_confirmation_that_fails_is_unconfirmed_not_confirmed() {
    let fake = Fake::new(4);
    let ids = fake.deliver(5);
    let (mut store, a) = setup();
    pass(&mut store, a, &fake).await.unwrap();
    fake.lock().hidden.insert(ids[0].clone());
    fake.lock().unfetchable.insert(ids[0].clone());
    let opts = options();
    let r = AccountSync::new(&mut store, a, &fake, &opts).verify().await.unwrap();
    assert_eq!((r.confirmed, r.removed, r.unconfirmed), (0, 0, 1));
    assert!(!r.is_clean());
    assert!(store.find_message(a, &ids[0]).unwrap().is_some());
    assert_eq!(store.unfetched(a).unwrap().len(), 1);
}

#[tokio::test]
async fn an_action_that_keeps_timing_out_does_not_hold_back_other_messages() {
    let fake = Fake::new(10);
    let ids = fake.deliver(3);
    let (mut store, a) = setup();
    pass(&mut store, a, &fake).await.unwrap();
    fake.lock().timeouts.insert(ids[0].clone());
    store.apply_action(local(&store, a, &ids[0]), &Action::Dismiss).unwrap();
    store.apply_action(local(&store, a, &ids[1]), &Action::Dismiss).unwrap();
    store.apply_action(local(&store, a, &ids[0]), &Action::SetFlagged(true)).unwrap();
    store.apply_action(local(&store, a, &ids[2]), &Action::Dismiss).unwrap();

    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!((r.actions_sent, r.actions_deferred), (2, 1));
    assert_eq!(fake.mailbox_of(&ids[1]), [ARCHIVE]);
    assert_eq!(fake.mailbox_of(&ids[2]), [ARCHIVE]);
    // The timed-out message's other action waits for the next push untried.
    let left = store.pending_operations().unwrap();
    assert_eq!(left.len(), 2);
    assert!(left.iter().all(|o| o.remote_id == ids[0]));
    assert_eq!(left.iter().find(|o| o.action == Action::SetFlagged(true)).unwrap().attempts, 0);

    // Two different messages unanswered in a row: the server is out of
    // reach and the push stops.
    fake.lock().timeouts.insert(ids[1].clone());
    store.apply_action(local(&store, a, &ids[1]), &Action::Restore).unwrap();
    advance(3600);
    assert!(matches!(
        pass(&mut store, a, &fake).await,
        Err(SyncError::Backend(BackendError::Network(_)))
    ));
}

#[tokio::test]
async fn backoff_counts_from_the_moment_the_attempt_failed() {
    let fake = Fake::new(10);
    let ids = fake.deliver(1);
    let (mut store, a) = setup();
    pass(&mut store, a, &fake).await.unwrap();
    store.apply_action(local(&store, a, &ids[0]), &Action::Dismiss).unwrap();
    fake.lock().timeouts.insert(ids[0].clone());
    // The attempt takes 100 seconds before it fails.
    fake.on_apply(|| advance(100));
    let before = clock();
    pass(&mut store, a, &fake).await.unwrap();
    assert_eq!(store.pending_operations().unwrap()[0].not_before, before + 100 + 30);
}

#[tokio::test]
async fn a_failing_retry_of_old_unfetched_mail_does_not_block_new_mail() {
    let fake = Fake::new(10);
    let ids = fake.deliver(2);
    fake.lock().unfetchable.insert(ids[0].clone());
    let (mut store, a) = setup();
    pass(&mut store, a, &fake).await.unwrap();
    assert_eq!(store.unfetched(a).unwrap().len(), 1);

    fake.deliver(3);
    // The pull's fetch is call n+1; the retry's (after it) fails outright.
    let n = fake.calls(Method::Fetch);
    fake.fault(Method::Fetch, n + 2, Fault::Fail(|| BackendError::Network("reset".into())));
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!(r.added, 3, "new mail first");
    assert!(r.retry_error.is_some());
    assert!(!r.is_clean());
    assert_eq!(store.unfetched(a).unwrap().len(), 1, "still recorded");
}

#[tokio::test]
async fn a_crash_after_the_server_confirmed_an_action_replays_it_harmlessly() {
    let fake = Fake::new(10);
    let ids = fake.deliver(2);
    let (mut store, a) = setup();
    pass(&mut store, a, &fake).await.unwrap();
    store.apply_action(local(&store, a, &ids[0]), &Action::Trash).unwrap();
    store.apply_action(local(&store, a, &ids[1]), &Action::SetFlagged(true)).unwrap();

    // The server applies Trash, then the process dies before the queue
    // row is removed.
    fake.fault(Method::Apply, 1, Fault::HangAfter);
    let opts = options();
    let dropped = tokio::time::timeout(
        Duration::from_millis(200),
        AccountSync::new(&mut store, a, &fake, &opts).pass(),
    )
    .await;
    assert!(dropped.is_err());
    assert_eq!(fake.mailbox_of(&ids[0]), [TRASH]);
    assert_eq!(store.pending_operation_count().unwrap(), 2, "both still queued");

    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!(r.actions_sent, 2);
    let applied = fake.applied.lock().unwrap().clone();
    assert_eq!(applied.iter().filter(|(id, act)| id == &ids[0] && *act == Action::Trash).count(), 2);
    assert_eq!(fake.mailbox_of(&ids[0]), [TRASH], "sent twice, same end state");
    assert_eq!(store.pending_operation_count().unwrap(), 0);
    let m = store.message(local(&store, a, &ids[0])).unwrap().unwrap();
    assert_eq!(m.role, Some(Role::Trash));
    assert!(store.message(local(&store, a, &ids[1])).unwrap().unwrap().flagged);
}

#[tokio::test]
async fn a_page_written_by_someone_else_meanwhile_is_dropped_and_pulled_again() {
    let fake = Fake::new(10);
    fake.deliver(3);
    let (_dir, path, mut store, a) = setup_file();
    // While the first page is being fetched, another writer commits a sync
    // write for the account (as a second syncer would).
    let other_path = path.clone();
    let mut once = Some(());
    fake.on_fetch(move || {
        if once.take().is_some() {
            let mut other = Store::open(&other_path).unwrap();
            other.set_cursor(a, Some(&Cursor("someone-else".into()))).unwrap();
            let batch = other.begin_sync(a).unwrap();
            batch.commit().unwrap();
        }
    });
    // Someone else's cursor is unusable to this backend: the restarted pull
    // must start from it (and so relist), never commit the stale page.
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert!(r.relisted);
    assert_eq!(local_ids(&store, a), fake.ids());
    assert_eq!(fake.fetched.lock().unwrap().len(), 6, "the first page was fetched again");
}

#[tokio::test]
async fn a_writer_that_never_stops_makes_the_step_give_up_instead_of_overwriting() {
    let fake = Fake::new(10);
    fake.deliver(2);
    let (_dir, path, mut store, a) = setup_file();
    let other_path = path.clone();
    fake.on_fetch(move || {
        let mut other = Store::open(&other_path).unwrap();
        other.begin_sync(a).unwrap().commit().unwrap();
    });
    assert!(matches!(pass(&mut store, a, &fake).await, Err(SyncError::Concurrent)));
    assert!(store.remote_ids(a).unwrap().is_empty(), "nothing stale was written");
}

#[tokio::test]
async fn an_expired_cursor_another_writer_already_replaced_is_followed_not_relisted() {
    let fake = Fake::new(10);
    fake.deliver(3);
    let (_dir, path, mut store, a) = setup_file();
    pass(&mut store, a, &fake).await.unwrap();
    fake.deliver(2);
    // The stored cursor is reported expired, but by then another writer
    // has stored a newer, valid one (from the start of the change log).
    let n = fake.calls(Method::Changes);
    fake.fault(Method::Changes, n + 1, Fault::Fail(|| BackendError::CursorExpired));
    let other_path = path.clone();
    let generation = fake.lock().generation;
    let mut once = Some(());
    fake.on_changes(move || {
        if once.take().is_some() {
            let mut other = Store::open(&other_path).unwrap();
            let mut batch = other.begin_sync(a).unwrap();
            batch.set_cursor(Some(&Cursor(format!("log:{generation}:0")))).unwrap();
            batch.commit().unwrap();
        }
    });
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert!(!r.relisted, "followed the stored cursor instead of relisting");
    assert!(!store.account(a).unwrap().unwrap().relisting);
    assert_eq!(local_ids(&store, a), fake.ids());
}

#[tokio::test]
async fn any_answer_between_two_timeouts_resets_the_stop_rule() {
    let fake = Fake::new(10);
    let ids = fake.deliver(3);
    let (mut store, a) = setup();
    pass(&mut store, a, &fake).await.unwrap();
    fake.lock().timeouts.insert(ids[0].clone());
    fake.lock().timeouts.insert(ids[2].clone());
    for id in &ids {
        store.apply_action(local(&store, a, id), &Action::Dismiss).unwrap();
    }
    // Timeout, refusal, timeout: not two unanswered in a row.
    fake.fault(Method::Apply, 2, Fault::Fail(|| BackendError::Protocol("invalidProperties".into())));
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!((r.actions_sent, r.actions_deferred), (0, 3));
}

/// Junk deferred (no answer), then Trash on the same message: while the
/// Junk waits out its backoff, a pass sends nothing for that message, and
/// the server ends with the Trash, as on screen.
#[tokio::test]
async fn a_deferred_move_followed_by_another_move_lands_in_order() {
    let fake = Fake::new(10);
    let ids = fake.deliver(2);
    let (mut store, a) = setup();
    pass(&mut store, a, &fake).await.unwrap();
    let m = local(&store, a, &ids[0]);
    store.apply_action(m, &Action::Junk).unwrap();
    fake.fault(Method::Apply, 1, Fault::Fail(|| BackendError::Network("timeout".into())));
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!(r.actions_deferred, 1);
    // Taken while the Junk is in backoff; another message's action too.
    store.apply_action(m, &Action::Trash).unwrap();
    store.apply_action(local(&store, a, &ids[1]), &Action::Dismiss).unwrap();
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!(r.actions_sent, 1, "{r:?}");
    assert_eq!(fake.mailbox_of(&ids[0]), [INBOX], "the Trash did not go before the Junk");
    assert_eq!(fake.mailbox_of(&ids[1]), [ARCHIVE]);
    advance(31);
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!(r.actions_sent, 2);
    let sent: Vec<Action> = fake.applied.lock().unwrap().iter().filter(|(id, _)| *id == ids[0]).map(|(_, a)| a.clone()).collect();
    assert_eq!(sent, [Action::Junk, Action::Trash]);
    assert_eq!(fake.mailbox_of(&ids[0]), [TRASH]);
    assert_eq!(store.message(m).unwrap().unwrap().role, Some(Role::Trash));
}

/// The server refuses one action for one message every time: after
/// MAX_REFUSALS refusals it is dropped, the message is fetched again so the
/// screen shows the server's state, and the pass says so. An action that
/// only goes unanswered is never dropped.
#[tokio::test]
async fn an_action_refused_again_and_again_is_dropped_and_the_message_refetched() {
    let fake = Fake::new(10);
    let ids = fake.deliver(2);
    let (mut store, a) = setup();
    pass(&mut store, a, &fake).await.unwrap();
    let m = local(&store, a, &ids[0]);
    store.apply_action(m, &Action::Dismiss).unwrap();
    for n in 1..=doormat_core::engine::MAX_REFUSALS {
        fake.fault(Method::Apply, n, Fault::Fail(|| BackendError::Refused("labels cannot be changed on a draft".into())));
    }
    for n in 1..doormat_core::engine::MAX_REFUSALS {
        let r = pass(&mut store, a, &fake).await.unwrap();
        assert_eq!((r.actions_deferred, r.actions_refused), (1, 0), "refusal {n}");
        assert_eq!(store.message(m).unwrap().unwrap().role, Some(Role::Archive), "still shown as done");
        advance(3600);
    }
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert_eq!((r.actions_deferred, r.actions_refused), (0, 1), "{r:?}");
    assert!(!r.is_clean());
    assert_eq!(store.pending_operation_count().unwrap(), 0, "dropped");
    assert_eq!(store.message(m).unwrap().unwrap().role, Some(Role::Inbox), "back to the server's state");
    assert_eq!(fake.mailbox_of(&ids[0]), [INBOX]);

    // Unanswered, again and again: kept.
    store.apply_action(local(&store, a, &ids[1]), &Action::Dismiss).unwrap();
    fake.lock().timeouts.insert(ids[1].clone());
    for _ in 0..(doormat_core::engine::MAX_REFUSALS + 2) {
        let r = pass(&mut store, a, &fake).await.unwrap();
        assert_eq!(r.actions_refused, 0);
        advance(3600);
    }
    assert_eq!(store.pending_operation_count().unwrap(), 1);
}

/// A listing that skipped a message (the server deleted mail while it
/// paged) is checked against an id-only listing as soon as it ends, in the
/// same pass, and the skipped message is fetched.
#[tokio::test]
async fn a_finished_listing_is_checked_at_once_and_what_it_skipped_is_fetched() {
    let fake = Fake::new(4);
    let ids = fake.deliver(9);
    // The first listing passes over one message; later ones do not.
    fake.lock().hidden.insert(ids[3].clone());
    let fake = std::sync::Arc::new(fake);
    let theirs = fake.clone();
    let mut calls = 0;
    fake.on_changes(move || {
        calls += 1;
        // Calls 1-3 are the listing (4 + 4 + 1); the check starts after.
        if calls == 4 {
            theirs.lock().hidden.clear();
        }
    });
    let (mut store, a) = setup();
    let r = pass(&mut store, a, fake.as_ref()).await.unwrap();
    assert!(r.verified);
    assert_eq!(r.added, 9, "{r:?}");
    assert_eq!(local_ids(&store, a), fake.ids());
    assert!(!store.account(a).unwrap().unwrap().verify_due);
    // Only once: the next pass follows the feed alone.
    let before = fake.calls(Method::Changes);
    let r = pass(&mut store, a, fake.as_ref()).await.unwrap();
    assert!(!r.verified);
    assert_eq!(fake.calls(Method::Changes) - before, 1);
}

/// The check is recorded with the listing's first page: an error before
/// it ran (or during it) leaves it due, and the next pass runs it.
#[tokio::test]
async fn a_listing_check_cut_short_runs_on_the_next_pass() {
    let fake = Fake::new(10);
    fake.deliver(3);
    let (mut store, a) = setup();
    // Changes 1 is the listing; 2 the check's listing, which fails.
    fake.fault(Method::Changes, 2, Fault::Fail(|| BackendError::Network("reset".into())));
    assert!(pass(&mut store, a, &fake).await.is_err());
    assert!(store.account(a).unwrap().unwrap().verify_due);
    let r = pass(&mut store, a, &fake).await.unwrap();
    assert!(r.verified);
    assert!(!store.account(a).unwrap().unwrap().verify_due);
}
