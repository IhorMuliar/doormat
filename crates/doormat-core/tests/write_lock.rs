//! How long the sync side holds SQLite's write lock, and so how long a
//! window action can wait behind it: a first sync of 1,500 messages with
//! real-world bodies, then a full reconvert, while another thread applies
//! a local action every few milliseconds.
//!
//! A measurement, not a check: ignored by default, and skipped without the
//! public corpus at `local/corpus.jsonl`. Run in release:
//!
//!   cargo test --release -p doormat-core --test write_lock -- --ignored --nocapture

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use doormat_core::{Connector, Local, MemorySecrets, Secret, SecretStore, SyncOptions, Syncer, UserAction};
use doormat_model::{
    AccountKind, Action, Address, Backend, BackendError, BackendResult, Changes, Cursor, FetchedMessage, Mailbox,
    RemoteId, Role,
};
use doormat_store::Store;

const ADDRESS: &str = "me@doormat.test";
const MESSAGES: usize = 1500;

/// The page size the app's JMAP backend asks for (`syncer::JMAP_PAGE`).
const PAGE: usize = 25;

struct Corpus(Vec<FetchedMessage>);

struct Fake(Arc<Corpus>);

impl Backend for Fake {
    async fn mailboxes(&self) -> BackendResult<Vec<Mailbox>> {
        let mb = |id: &str, role| Mailbox { remote_id: id.into(), name: id.into(), role };
        Ok(vec![mb("in", Role::Inbox), mb("arch", Role::Archive), mb("junk", Role::Junk), mb("trash", Role::Trash)])
    }

    async fn changes(&self, since: Option<&Cursor>) -> BackendResult<Changes> {
        let from: usize = since.map_or(0, |c| c.0.parse().unwrap());
        let to = (from + PAGE).min(self.0.0.len());
        Ok(Changes {
            upserted: self.0.0[from..to].iter().map(|m| m.remote_id.clone()).collect(),
            listed: Vec::new(),
            removed: Vec::new(),
            cursor: Cursor(to.to_string()),
            has_more: to < self.0.0.len(),
        })
    }

    async fn fetch(&self, ids: &[RemoteId]) -> BackendResult<Vec<FetchedMessage>> {
        Ok(ids
            .iter()
            .map(|id| self.0.0[id[1..].parse::<usize>().unwrap()].clone())
            .collect())
    }

    async fn apply(&self, _id: &RemoteId, _action: &Action) -> BackendResult<()> {
        Ok(())
    }
}

struct FakeConnector(Arc<Corpus>);

impl Connector for FakeConnector {
    type Backend = Fake;

    fn connect(&self, _: &str, _: &str, _: &Secret) -> Result<Fake, BackendError> {
        Ok(Fake(self.0.clone()))
    }
}

fn corpus(path: &Path) -> Option<Corpus> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut out = Vec::new();
    for (i, line) in text.lines().cycle().take(MESSAGES).enumerate() {
        let v: serde_json::Value = serde_json::from_str(line).ok()?;
        let s = |k: &str| v[k].as_str().map(str::to_owned);
        out.push(FetchedMessage {
            remote_id: format!("m{i}"),
            mailbox_ids: vec![if i % 7 == 0 { "junk" } else { "in" }.into()],
            received_at: 1_700_000_000 + i as i64,
            subject: s("subject").unwrap_or_default(),
            from: vec![Address { name: s("from"), email: format!("sender{i}@example.com") }],
            to: vec![Address { name: None, email: ADDRESS.into() }],
            text_plain: s("text_plain"),
            html: s("html"),
            ..Default::default()
        });
    }
    Some(Corpus(out))
}

/// Applies a local action every 2 ms on its own connection until told to
/// stop; returns the slowest and the count.
fn hammer(local: Arc<Local>, id: i64, stop: Arc<AtomicBool>) -> std::thread::JoinHandle<(Duration, usize, usize)> {
    std::thread::spawn(move || {
        let (mut slowest, mut n, mut failed) = (Duration::ZERO, 0, 0);
        while !stop.load(Ordering::SeqCst) {
            let t = Instant::now();
            let action = if n % 2 == 0 { UserAction::MarkSeen } else { UserAction::MarkUnseen };
            if local.apply(id, action).is_err() {
                failed += 1;
            }
            slowest = slowest.max(t.elapsed());
            n += 1;
            std::thread::sleep(Duration::from_millis(2));
        }
        (slowest, n, failed)
    })
}

#[test]
#[ignore]
fn write_lock_during_a_bulk_first_sync_and_a_full_reconvert() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../local/corpus.jsonl");
    let Some(corpus) = corpus(&root) else {
        eprintln!("SKIPPED: no corpus at {}", root.display());
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("doormat.db");
    let id = {
        let mut s = Store::open(&db).unwrap();
        let a = s.add_account(AccountKind::Jmap, ADDRESS, Some("https://fake.invalid")).unwrap();
        let m = FetchedMessage { remote_id: "local".into(), subject: "window's own".into(), ..Default::default() };
        s.upsert_message(a, &m, "x", None).unwrap().0
    };
    let local = Arc::new(Local::open(&db).unwrap());
    let secrets = MemorySecrets::new();
    secrets.set(ADDRESS, &Secret::new("pw")).unwrap();
    let mut syncer =
        Syncer::with_connector(&local, Arc::new(secrets), SyncOptions::default(), FakeConnector(Arc::new(corpus)));
    let mut lines = Vec::new();
    lines.push(measure("first sync", &mut syncer, &local, id, |s| {
        let out = s.sync().unwrap();
        assert_eq!(out[0].result.as_ref().unwrap().added as usize, MESSAGES);
    }));
    lines.push(measure("full reconvert", &mut syncer, &local, id, |s| {
        s.reconvert(true).unwrap();
    }));
    for line in &lines {
        eprintln!("{line}");
    }
}

/// Runs `job` on the sync side while the window applies actions, and says
/// how long the longest write lock was and how slow the slowest action.
fn measure(
    what: &str,
    syncer: &mut Syncer<FakeConnector>,
    local: &Arc<Local>,
    id: i64,
    job: impl FnOnce(&mut Syncer<FakeConnector>),
) -> String {
    syncer.take_longest_write().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let ui = hammer(local.clone(), id, stop.clone());
    let t = Instant::now();
    job(syncer);
    let took = t.elapsed();
    stop.store(true, Ordering::SeqCst);
    let (slowest, n, failed) = ui.join().unwrap();
    let held = syncer.take_longest_write().unwrap();
    format!(
        "{what} (page {PAGE}): {took:.2?} in all; longest write lock {held:.2?}; window apply: slowest {slowest:.2?} of {n}, {failed} failed"
    )
}
