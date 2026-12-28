//! [`Local`]: the window's side of the core. Reads and local actions on
//! one SQLite connection of its own, never the network and never the
//! single-syncer lock.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use doormat_store::{AttachmentId, ListPosition, MessageId, Store, StoreError};

use crate::api::{
    AccountInfo, BoardList, CatchUpList, Draft, FileHit, FilePage, FileView, HitLink, LinkView, Location, MailList, Mark,
    MessageSummary, MessageView, PagePosition, Person, SearchHit, SearchOptions, SearchPage, SenderChoices, SenderCount,
    UserAction,
};
use crate::facade::{CoreError, CoreResult};
use crate::syncer::sync_lock_path;

/// The window's handle on the store: lists, one message, search, and the
/// owner's actions, each a short synchronous call on this handle's own
/// connection.
///
/// Nothing here waits for the network or for a sync pass. A sync runs on
/// another connection to the same file ([`crate::Syncer`]); SQLite's WAL lets
/// these reads run while it commits, and an action (a write) waits at most
/// for one page's commit, never for a network call, because the engine holds
/// no transaction across one. The type is `Send + Sync`; the mutex inside
/// only orders this handle's own callers.
pub struct Local {
    path: PathBuf,
    /// The single-syncer lock file, from the database's canonical path, so
    /// every path to the same file (a symlink, `..`, another spelling)
    /// shares it.
    lock_path: PathBuf,
    /// The outbox's folder, likewise from the canonical path, so the app
    /// and the CLI opening one file by two spellings share it.
    outbox_dir: PathBuf,
    store: Mutex<Store>,
    window: Arc<WindowMark>,
    /// The store's identity, read once at open (see `Store::store_id`).
    store_id: String,
    /// This store's file cache (see [`crate::files`]), shared with the
    /// [`crate::Syncer`] made from this handle.
    cache: Arc<Mutex<PathBuf>>,
}

/// What the window last read of the catch-up list: the limit it asked for
/// and the fingerprint of what it got (`doormat_store::CatchUp`). Shared
/// with the [`crate::Syncer`] made from this [`Local`], which compares it
/// with the file after another process wrote to it, to tell whether the
/// window is stale.
#[derive(Debug, Default)]
pub(crate) struct WindowMark(Mutex<Option<(usize, u64)>>);

impl WindowMark {
    pub(crate) fn get(&self) -> Option<(usize, u64)> {
        *lock(&self.0)
    }

    fn set(&self, limit: usize, fingerprint: u64) {
        *lock(&self.0) = Some((limit, fingerprint));
    }
}

/// Locks a mutex, taking it over even if a panic poisoned it: the store's
/// transactions roll back on drop, so no half-done state is behind it.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn position(p: Option<PagePosition>) -> Option<ListPosition> {
    p.map(|p| ListPosition {
        received_at: p.received_at,
        id: p.id,
    })
}

/// A row with its copy key; junk has none, so it never stands in for mail.
fn keyed(r: doormat_store::MessageRow, keys: &std::collections::HashMap<MessageId, u64>) -> MessageSummary {
    let key = keys.get(&r.id).copied();
    let mut m = MessageSummary::from_row(r);
    m.copy_key = key.filter(|_| m.location != crate::Location::Junk);
    m
}

fn marks(v: Vec<doormat_store::Mark>) -> Vec<Mark> {
    v.into_iter().map(|m| Mark { start: m.start, end: m.end }).collect()
}

fn store_options(o: &SearchOptions) -> doormat_store::SearchOptions {
    doormat_store::SearchOptions {
        include_trash: o.include_trash,
        sender: o.sender.clone(),
    }
}

/// How many senders the "Only from" chips show.
const TOP_SENDERS: usize = 4;

fn sender_counts(v: Vec<doormat_store::SenderCount>) -> Vec<SenderCount> {
    v.into_iter()
        .map(|c| SenderCount {
            name: c.name,
            email: c.email,
            messages: c.messages,
        })
        .collect()
}

/// Labels of links that are never the one worth a chip.
const NOT_USEFUL: &[&str] = &[
    "unsubscribe", "відписатися", "отписаться", "privacy", "terms", "preferences", "manage", "view in browser",
    "view online", "view this email", "web version", "browser", "facebook", "instagram", "twitter", "linkedin",
    "youtube", "telegram", "tiktok", "help", "support", "contact", "app store", "google play", "download the app",
];

/// The message's one useful link, for a row's chip: the only
/// web link left once unsubscribe, settings, social and footer links are
/// set aside, with its label (the host when the label is the address
/// itself). `None` when there is not exactly one.
pub(crate) fn useful_link(links: &[(String, String)]) -> Option<HitLink> {
    let mut found: Vec<(&str, &str)> = Vec::new();
    for (label, url) in links {
        let lower_url = url.to_ascii_lowercase();
        if !(lower_url.starts_with("https://") || lower_url.starts_with("http://")) {
            continue;
        }
        let label_l = label.trim().to_lowercase();
        if lower_url.contains("unsubscribe") || NOT_USEFUL.iter().any(|w| label_l.contains(w)) {
            continue;
        }
        if label.trim().is_empty() {
            continue;
        }
        if !found.iter().any(|(_, u)| *u == url.as_str()) {
            found.push((label.trim(), url.as_str()));
        }
    }
    let [(label, url)] = found.as_slice() else {
        return None;
    };
    let host = reqwest_free_host(url);
    let label = if label.contains("://") || label.chars().count() > 40 { host.clone()? } else { (*label).to_owned() };
    Some(HitLink { label, url: (*url).to_owned() })
}

/// The host of an http(s) URL, without a URL parser.
fn reqwest_free_host(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let host = rest.split(['/', '?', '#']).next()?;
    let host = host.rsplit('@').next()?.split(':').next()?;
    (!host.is_empty()).then(|| host.trim_start_matches("www.").to_ascii_lowercase())
}

fn people(v: Vec<doormat_model::Address>) -> Vec<Person> {
    v.into_iter()
        .map(|a| Person {
            name: a.name,
            email: a.email,
        })
        .collect()
}

/// Every account with its queue and retry counts, as both sides report it.
pub(crate) fn account_infos(store: &Store) -> CoreResult<Vec<AccountInfo>> {
    let ops = store.pending_operations()?;
    store
        .accounts()?
        .into_iter()
        .map(|a| {
            let mine = ops.iter().filter(|o| o.account == a.id);
            Ok(AccountInfo {
                id: a.id.0,
                kind: a.kind,
                pending_actions: mine.clone().count() as u64,
                failing_actions: mine.filter(|o| o.attempts > 0).count() as u64,
                unfetched: store.unfetched(a.id)?.len() as u64,
                address: a.address,
                server_url: a.server_url,
                synced: a.cursor.is_some(),
                relisting: a.relisting,
                oauth_client: a.oauth_client,
            })
        })
        .collect()
}

impl Local {
    /// Opens the store at `path`, creating it and its folder if needed and
    /// bringing its schema up to date.
    pub fn open(path: impl AsRef<Path>) -> CoreResult<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)
                .map_err(|e| CoreError::Invalid(format!("cannot create {}: {e}", dir.display())))?;
        }
        let mut store = Store::open(&path)?;
        store.leave_checkpoints_to_others()?;
        // Resolved now that the file exists.
        let canonical = std::fs::canonicalize(&path)
            .map_err(|e| CoreError::Invalid(format!("cannot resolve {}: {e}", path.display())))?;
        // A new, empty store's text is by definition this converter's.
        if store.converter_version()?.is_none() && store.role_counts()?.is_empty() {
            store.set_converter_version(doormat_text::CONVERTER_VERSION)?;
        }
        let store_id = store.store_id()?;
        let cache = crate::files::cache_dir(&crate::files::default_caches_dir(), &store_id);
        Ok(Local {
            path,
            lock_path: sync_lock_path(&canonical),
            outbox_dir: crate::outbox::outbox_root(&canonical),
            store: Mutex::new(store),
            window: Arc::default(),
            store_id,
            cache: Arc::new(Mutex::new(cache)),
        })
    }

    /// Puts downloaded files under `caches` (the app's caches folder), in
    /// `<caches>/files/<store id>/`, from now on, for this handle and the
    /// sync side made from it. Refused for a folder inside the database's
    /// own: the cache is thrown away freely, the database never.
    pub fn set_caches_dir(&self, caches: impl AsRef<Path>) -> CoreResult<PathBuf> {
        let caches = caches.as_ref();
        std::fs::create_dir_all(caches)
            .map_err(|e| CoreError::Invalid(format!("cannot create {}: {e}", caches.display())))?;
        let real = std::fs::canonicalize(caches)
            .map_err(|e| CoreError::Invalid(format!("cannot resolve {}: {e}", caches.display())))?;
        let db_dir = std::fs::canonicalize(&self.path).ok().and_then(|p| p.parent().map(Path::to_path_buf));
        if db_dir.is_some_and(|d| real.starts_with(&d)) {
            return Err(CoreError::Invalid(format!(
                "{} is inside the database's folder; give a caches folder elsewhere",
                caches.display()
            )));
        }
        let dir = crate::files::cache_dir(&real, &self.store_id);
        *lock(&self.cache) = dir.clone();
        Ok(dir)
    }

    /// The folder downloaded files go in.
    pub fn cache_dir(&self) -> PathBuf {
        lock(&self.cache).clone()
    }

    pub(crate) fn cache_handle(&self) -> Arc<Mutex<PathBuf>> {
        self.cache.clone()
    }

    /// The store file, as given to [`open`](Local::open).
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The file whose lock every syncer of this database holds.
    pub fn lock_path(&self) -> &Path {
        &self.lock_path
    }

    /// The folder the outbox keeps its messages and drafts in:
    /// `<canonical database path>.outbox`.
    pub fn outbox_dir(&self) -> &Path {
        &self.outbox_dir
    }

    pub(crate) fn store(&self) -> MutexGuard<'_, Store> {
        lock(&self.store)
    }

    pub(crate) fn window_mark(&self) -> Arc<WindowMark> {
        self.window.clone()
    }

    /// The catch-up list (the inbox, then the unseen junk, each up to
    /// `limit`) with both counts and the account addresses, all from one
    /// snapshot, so a sync committing meanwhile cannot show a message twice
    /// or count it in the wrong list. Recorded as what the window shows.
    ///
    /// An inbox row without a code carries its one useful link; junk never
    /// does, so a link in it is not one click away.
    pub fn catch_up(&self, limit: u32) -> CoreResult<CatchUpList> {
        let store = self.store();
        let (c, accounts, links, keys) = store.snapshot(|s| {
            let c = s.catch_up(limit as usize)?;
            let ids: Vec<MessageId> = c.inbox.iter().filter(|r| r.code.is_none()).map(|r| r.id).collect();
            let links = s.links_of(&ids)?;
            let keys = s.copy_keys(&c.inbox.iter().map(|r| r.id).collect::<Vec<_>>())?;
            Ok((c, s.accounts()?, links, keys))
        })?;
        drop(store);
        self.window.set(limit as usize, c.fingerprint);
        let mut inbox: Vec<MessageSummary> = c.inbox.into_iter().map(MessageSummary::from_row).collect();
        // `links` is in the rows' order, with some left out.
        let mut links = links.iter().peekable();
        for row in &mut inbox {
            row.copy_key = keys.get(&MessageId(row.id)).copied();
            if let Some((_, l)) = links.next_if(|(id, _)| id.0 == row.id) {
                row.link = useful_link(l);
            }
        }
        Ok(CatchUpList {
            inbox,
            unseen_junk: c.unseen_junk.into_iter().map(MessageSummary::from_row).collect(),
            inbox_count: c.inbox_count,
            unseen_junk_count: c.unseen_junk_count,
            addresses: accounts.into_iter().map(|a| (a.id.0, a.address)).collect(),
        })
    }

    /// The inbox count and the unseen junk count, from one snapshot.
    pub fn counts(&self) -> CoreResult<(u64, u64)> {
        Ok(self.store().snapshot(|s| {
            Ok((s.count(doormat_store::ListKind::Inbox)?, s.count(doormat_store::ListKind::UnseenJunk)?))
        })?)
    }

    /// Every account, in the order they were added.
    pub fn accounts(&self) -> CoreResult<Vec<AccountInfo>> {
        account_infos(&self.store())
    }

    /// Each account's id with its address: what a list row needs to say
    /// which account it is in. One read of the (tiny) accounts table.
    pub fn account_addresses(&self) -> CoreResult<Vec<(i64, String)>> {
        Ok(self.store().accounts()?.into_iter().map(|a| (a.id.0, a.address)).collect())
    }

    /// Up to `limit` rows of a list, newest first, after `after` when given.
    pub fn list(&self, list: MailList, limit: u32, after: Option<PagePosition>) -> CoreResult<Vec<MessageSummary>> {
        let rows = self.store().list(list.kind(), limit as usize, position(after))?;
        Ok(rows.into_iter().map(MessageSummary::from_row).collect())
    }

    /// How many messages a list holds.
    pub fn count(&self, list: MailList) -> CoreResult<u64> {
        Ok(self.store().count(list.kind())?)
    }

    /// One message with its readable text, links and files, or `None`. The
    /// stored originals are not read (see [`original_html`](Local::original_html)).
    pub fn message(&self, id: i64) -> CoreResult<Option<MessageView>> {
        let store = self.store();
        let read = store.snapshot(|s| {
            let Some(m) = s.message_for_reading(MessageId(id))? else {
                return Ok(None);
            };
            let account = s.account(m.account)?;
            let kind = account.as_ref().map_or(doormat_model::AccountKind::Jmap, |a| a.kind);
            Ok(Some((m, account.map(|a| a.address).unwrap_or_default(), kind)))
        })?;
        drop(store);
        let Some((m, account_address, kind)) = read else {
            return Ok(None);
        };
        let has_files = m.attachments.iter().any(|(_, a)| !a.inline);
        let sender = m.from.first().cloned();
        let reasons = doormat_text::junk::reasons(
            crate::reconvert::provider(kind),
            m.spam_report.as_deref(),
            m.spam_score.as_deref(),
            m.authentication_results.as_deref(),
        );
        Ok(Some(MessageView {
            summary: MessageSummary {
                id,
                account_id: m.account.0,
                received_at: m.received_at,
                sender_name: sender.as_ref().and_then(|a| a.name.clone()),
                sender_email: sender.map(|a| a.email),
                preview: m.preview,
                subject: m.subject,
                seen: m.seen,
                kept: m.flagged,
                has_files,
                file_name: m.attachments.iter().find(|(_, a)| !a.inline).and_then(|(_, a)| a.name.clone()),
                link: None,
                copy_key: None,
                location: Location::from_role(m.role),
                code: m.code,
                until: crate::api::still_to_come(m.until),
                junk_why: m.junk_why,
                can_unsubscribe: m.unsubscribe.is_some(),
            },
            account_address,
            from: people(m.from),
            to: people(m.to),
            cc: people(m.cc),
            reply_to: people(m.reply_to),
            delivered_to: m.delivered_to,
            sent_at: m.sent_at,
            text: m.text,
            links: m
                .links
                .into_iter()
                .map(|l| LinkView {
                    start: l.start,
                    end: l.end,
                    url: l.url,
                })
                .collect(),
            files: m
                .attachments
                .into_iter()
                .map(|(id, a)| FileView {
                    id: id.0,
                    name: a.name,
                    mime_type: a.mime_type,
                    size: a.size,
                    inline: a.inline,
                })
                .collect(),
            list_unsubscribe: m.list_unsubscribe,
            list_unsubscribe_post: m.list_unsubscribe_post,
            authentication_results: m.authentication_results,
            spam_report: m.spam_report,
            has_original_html: m.has_original_html,
            needs_original: m.needs_original,
            reason_source: reasons.as_ref().map(|r| r.source.clone()),
            reasons: reasons.map(|r| r.lines).unwrap_or_default(),
            unsubscribe: m.unsubscribe,
        }))
    }

    /// One message's list row with its account's address, or `None` when
    /// the message is not stored (any more): what a notification is read
    /// again by, to act on it or to withdraw it once it was dealt with on
    /// another device. One indexed read.
    pub fn row(&self, id: i64) -> CoreResult<Option<(MessageSummary, String)>> {
        let store = self.store();
        let read = store.snapshot(|s| {
            let Some(r) = s.row(MessageId(id))? else {
                return Ok(None);
            };
            let address = s.account(r.account)?.map(|a| a.address).unwrap_or_default();
            Ok(Some((MessageSummary::from_row(r), address)))
        })?;
        Ok(read)
    }

    /// The app has shown these messages' notifications (or a summary of
    /// them): they are not delivered again. Unknown ids are ignored.
    /// Returns how many were waiting. One short write, no sync lock.
    pub fn acknowledge_arrivals(&self, ids: &[i64]) -> CoreResult<usize> {
        let ids: Vec<MessageId> = ids.iter().copied().map(MessageId).collect();
        Ok(self.store().acknowledge_arrivals(&ids)?)
    }

    /// Puts the message away only if it is in the inbox right now, deciding
    /// and writing in one transaction (see `Store::put_away_if_in_inbox`),
    /// for a notification's button: its row as it was just before, with its
    /// account's address, or `None` and nothing changed.
    pub fn put_away_if_waiting(&self, id: i64) -> CoreResult<Option<(MessageSummary, String)>> {
        let mut store = self.store();
        let Some(row) = store.put_away_if_in_inbox(MessageId(id))? else {
            return Ok(None);
        };
        let address = store.account(row.account)?.map(|a| a.address).unwrap_or_default();
        Ok(Some((MessageSummary::from_row(row), address)))
    }

    /// This store's identity (see `Store::store_id`), read when it was
    /// opened.
    pub fn store_id(&self) -> &str {
        &self.store_id
    }

    /// The message's original HTML, when it was stored.
    pub fn original_html(&self, id: i64) -> CoreResult<Option<String>> {
        Ok(self.store().message(MessageId(id))?.and_then(|m| m.html))
    }

    /// Messages matching every typed word by prefix, across all accounts
    /// and mailboxes, newest first.
    pub fn search(&self, query: &str, limit: u32, after: Option<PagePosition>) -> CoreResult<Vec<MessageSummary>> {
        let rows = self.store().search(query, limit as usize, position(after))?;
        Ok(rows.into_iter().map(MessageSummary::from_row).collect())
    }

    /// Files mode: attachments whose name, sender or subject match every
    /// typed word by prefix, newest first. An empty query lists all files.
    pub fn search_files(&self, query: &str, limit: u32, after: Option<PagePosition>) -> CoreResult<Vec<FileHit>> {
        let rows = self.store().search_files(query, limit as usize, position(after))?;
        Ok(rows.into_iter().map(FileHit::from_row).collect())
    }

    /// Applies an action locally and queues it for the server, in one
    /// transaction, and returns at once. While a sync commits a page it
    /// waits for it (a few tens of milliseconds at worst); a write lock held
    /// past `doormat_store::BUSY_WAIT` fails with
    /// `CoreError::Store(StoreError::Busy)` and nothing applied. The server hears of it at the next
    /// sync or flush.
    pub fn apply(&self, id: i64, action: UserAction) -> CoreResult<()> {
        let mut store = self.store();
        before_pinning(&mut store, action)?;
        match store.apply_action_list(&[MessageId(id)], &action.actions()) {
            Ok(_) => Ok(()),
            Err(StoreError::UnknownMessage(_)) => Err(CoreError::UnknownMessage(id)),
            Err(e) => Err(e.into()),
        }
    }

    /// Applies one action to several messages in one transaction: all of
    /// them, or none if any id is unknown or anything fails.
    pub fn apply_all(&self, ids: &[i64], action: UserAction) -> CoreResult<()> {
        let messages: Vec<MessageId> = ids.iter().copied().map(MessageId).collect();
        let mut store = self.store();
        before_pinning(&mut store, action)?;
        match store.apply_action_list(&messages, &action.actions()) {
            Ok(_) => Ok(()),
            Err(StoreError::UnknownMessage(m)) => Err(CoreError::UnknownMessage(m.0)),
            Err(e) => Err(e.into()),
        }
    }

    /// Whether syncs store each message's original HTML and plain part (on
    /// by default; see `Store::keep_original_bodies`).
    pub fn keep_original_bodies(&self) -> CoreResult<bool> {
        Ok(self.store().keep_original_bodies()?)
    }

    /// Turns storing the original bodies on or off for messages synced
    /// from now on.
    pub fn set_keep_original_bodies(&self, on: bool) -> CoreResult<()> {
        Ok(self.store().set_keep_original_bodies(on)?)
    }

    /// True when the stored readable text was made by another version of
    /// the text converter than this build's (or by one too old to record
    /// its version): a reconvert should run, on the sync side.
    pub fn text_is_stale(&self) -> CoreResult<bool> {
        Ok(self.store().converter_version()? != Some(doormat_text::CONVERTER_VERSION))
    }

    /// The board (pins with a date to come, soonest first; then the
    /// others, newest first; each up to `limit`) with the counts its
    /// caption and buttons need, from one snapshot.
    pub fn board(&self, limit: u32) -> CoreResult<BoardList> {
        use doormat_store::ListKind;
        let now = crate::engine::system_now();
        let store = self.store();
        let (b, counts, accounts, keys) = store.snapshot(|s| {
            let b = s.board(now, limit as usize)?;
            let counts = (s.count(ListKind::Inbox)?, s.count(ListKind::UnseenJunk)?, s.count(ListKind::Junk)?);
            let keys = s.copy_keys(&b.dated.iter().chain(&b.undated).map(|r| r.id).collect::<Vec<_>>())?;
            Ok((b, counts, s.accounts()?, keys))
        })?;
        Ok(BoardList {
            dated: b.dated.into_iter().map(|r| keyed(r, &keys)).collect(),
            undated: b.undated.into_iter().map(|r| keyed(r, &keys)).collect(),
            inbox_count: counts.0,
            unseen_junk_count: counts.1,
            junk_count: counts.2,
            addresses: accounts.into_iter().map(|a| (a.id.0, a.address)).collect(),
        })
    }

    /// A page of search results for `query` under `options`, newest
    /// first, each with its hit line and highlights; with the top senders
    /// of every match on the first page (`after` = `None`) only.
    pub fn search_page(
        &self,
        query: &str,
        options: &SearchOptions,
        limit: u32,
        after: Option<PagePosition>,
    ) -> CoreResult<SearchPage> {
        let o = store_options(options);
        let store = self.store();
        let (rows, lines, senders, accounts, links, keys) = store.snapshot(|s| {
            let rows = s.search_with(query, &o, limit as usize, position(after))?;
            let ids: Vec<MessageId> = rows.iter().map(|r| r.id).collect();
            let lines = s.hit_lines(&ids, query)?;
            let senders = if after.is_none() { s.search_senders(query, &o, TOP_SENDERS)? } else { Vec::new() };
            let links = s.links_of(&ids)?;
            let keys = s.copy_keys(&ids)?;
            Ok((rows, lines, senders, s.accounts()?, links, keys))
        })?;
        drop(store);
        let address = |id: i64| accounts.iter().find(|a| a.id.0 == id).map(|a| a.address.clone()).unwrap_or_default();
        let hits = rows
            .into_iter()
            .map(|r| {
                let line = lines.iter().find(|l| l.id == r.id);
                let link = links.iter().find(|(id, _)| *id == r.id).and_then(|(_, l)| useful_link(l));
                let sender = r.sender_name.clone().filter(|n| !n.trim().is_empty()).or_else(|| r.sender_email.clone());
                let summary = keyed(r, &keys);
                SearchHit {
                    account_address: address(summary.account_id),
                    hit_line: line.map(|l| l.line.clone()).unwrap_or_else(|| summary.preview.clone()),
                    hit_marks: line.map(|l| marks(l.marks.clone())).unwrap_or_default(),
                    subject_marks: marks(doormat_store::marks(&summary.subject, query)),
                    sender_marks: sender.map(|n| marks(doormat_store::marks(&n, query))).unwrap_or_default(),
                    link,
                    summary,
                }
            })
            .collect();
        Ok(SearchPage {
            hits,
            senders: sender_counts(senders),
        })
    }

    /// Files mode under `options`, with the file names' highlights.
    pub fn search_files_page(
        &self,
        query: &str,
        options: &SearchOptions,
        limit: u32,
        after: Option<PagePosition>,
    ) -> CoreResult<Vec<FileHit>> {
        let (rows, keys) = self.store().snapshot(|s| {
            let rows = s.search_files_with(query, &store_options(options), limit as usize, position(after))?;
            let ids: Vec<MessageId> = rows.iter().map(|r| r.message.id).collect();
            let keys = s.copy_keys(&ids)?;
            Ok((rows, keys))
        })?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let name_marks = r.name.as_deref().map(|n| marks(doormat_store::marks(n, query))).unwrap_or_default();
                let mut hit = FileHit::from_row(r);
                hit.message.copy_key = keys.get(&MessageId(hit.message.id)).copied();
                FileHit {
                    name_marks,
                    ..hit
                }
            })
            .collect())
    }

    /// Files mode under `options` with the top senders of every matching
    /// file on the first page (`after` = `None`), as message search has
    /// them: the "Only from" chips.
    pub fn file_page(
        &self,
        query: &str,
        options: &SearchOptions,
        limit: u32,
        after: Option<PagePosition>,
    ) -> CoreResult<FilePage> {
        let files = self.search_files_page(query, options, limit, after)?;
        let senders = if after.is_none() {
            let o = store_options(options);
            sender_counts(self.store().search_file_senders(query, &o, TOP_SENDERS)?)
        } else {
            Vec::new()
        };
        Ok(FilePage { files, senders })
    }

    /// A reply to message `id`: From is the address it was delivered to
    /// when the owner sends from it (`from_is_arrival`), else the first To
    /// or Cc address the owner sends from, else `None` (the window opens
    /// the picker); To is its Reply-To, else its From; the subject gains
    /// one "Re: ". Unknown id: [`CoreError::UnknownMessage`].
    pub fn reply_draft(&self, id: i64) -> CoreResult<Draft> {
        crate::compose::reply_draft(&self.store(), id)
    }

    /// The addresses and domains the owner can send from: every account's
    /// address, then the identities the provider lists (read by the sync,
    /// at most daily), then the addresses on the owner's domains that mail
    /// arrived at; no address twice. Domains are the accounts' wildcard
    /// identities and `send_domains` settings; Gmail accounts offer only
    /// their verified addresses.
    pub fn senders(&self) -> CoreResult<SenderChoices> {
        crate::compose::senders(&self.store())
    }

    /// Sets the domains any name of which account `account` sends
    /// (replacing those set before; none clears them). Returns them as
    /// stored.
    pub fn set_send_domains(&self, account: i64, domains: &[String]) -> CoreResult<Vec<String>> {
        crate::compose::set_send_domains(&mut self.store(), account, domains)
    }

    /// Queues `draft` to be sent once `delay` has passed (the take-back
    /// window) and returns the outbox id, for `cancel_outgoing`. The
    /// message is built now with its files, which are read once, and kept
    /// beside the database (`<database>.outbox/`), so neither the window nor
    /// a retry depends on the originals. Refused with the toast's sentence
    /// ([`CoreError::Invalid`]) without a From the owner sends from, without
    /// an address to send to, or with over 25 MB of files. It does not put
    /// the replied letter away: the window does, as part of its take-back.
    pub fn queue_send(&self, draft: &Draft, delay: Duration) -> CoreResult<i64> {
        self.queue_send_replacing(draft, delay, crate::api::Replaces::default())
    }

    /// Like [`queue_send`](Local::queue_send), for a draft that replaces
    /// what the window kept: the failed or taken-back send it came back
    /// from (`replaces.entry`, sent again) is let go, and the saved draft
    /// (`replaces.saved_draft`) removed, in the transaction that queues it,
    /// so there are never two copies that could go and a crash between
    /// keeps the old draft rather than losing it. Refused with
    /// [`crate::NOT_REPLACEABLE`] when that entry is itself queued, on its
    /// way or sent.
    pub fn queue_send_replacing(&self, draft: &Draft, delay: Duration, replaces: crate::api::Replaces) -> CoreResult<i64> {
        crate::compose::queue_send(&self.outbox_dir, || self.store(), draft, delay, replaces)
    }

    /// Keeps the draft on the window's screen (`None`: there is none to
    /// keep), replacing the one kept before, so it survives a quit or a
    /// crash. One short write; the window calls it shortly after each
    /// change and at quit. It goes when its send is queued
    /// (`Replaces::saved_draft`) or when the window removes it.
    pub fn save_draft(&self, saved: Option<&crate::api::SavedDraft>) -> CoreResult<()> {
        crate::compose::save_draft(&mut self.store(), saved)
    }

    /// The draft the window saved, if one is kept.
    pub fn saved_draft(&self) -> CoreResult<Option<crate::api::SavedDraft>> {
        crate::compose::saved_draft(&self.store())
    }

    /// Erases junk message `id` now (queued for the server like any erase)
    /// and queues its one-click unsubscribe for after `delay`, all or
    /// nothing. Refused unless it is in Junk with a trustworthy
    /// unsubscribe. Returns the outbox id. Taking it back is
    /// `cancel_outgoing` and then `apply(Junk)`.
    pub fn queue_unsubscribe(&self, id: i64, delay: Duration) -> CoreResult<i64> {
        crate::compose::queue_unsubscribe(&mut self.store(), id, delay)
    }

    /// Takes back a queued send or unsubscribe: true when it was still
    /// waiting (it will not go), false when it is already on its way, done,
    /// or unknown. A send's draft is kept, as for a failed one, until
    /// [`discard_outgoing`](Local::discard_outgoing).
    pub fn cancel_outgoing(&self, id: i64) -> CoreResult<bool> {
        crate::compose::cancel_outgoing(&mut self.store(), id)
    }

    /// The sends that did not go out (failed, may not have been sent, taken
    /// back) whose draft the window has not taken back yet, oldest first:
    /// each draft as it was queued, its files the copies kept in the
    /// outbox, and why it did not go (`None` when it was taken back).
    pub fn unfinished_drafts(&self) -> CoreResult<Vec<crate::api::UnfinishedDraft>> {
        crate::compose::unfinished_drafts(&self.outbox_dir, &self.store())
    }

    /// The window has the draft of failed or taken-back send `id` back on
    /// screen and it was sent again or closed for good: its kept message
    /// and files are removed. False, with nothing changed, for an entry
    /// that is not such a send (queued, on its way, sent, unknown).
    pub fn discard_outgoing(&self, id: i64) -> CoreResult<bool> {
        crate::compose::discard_outgoing(&self.outbox_dir, &mut self.store(), id)
    }

    /// The account that sends `from`: `preferred` (a reply's account) when
    /// it can, else the one the From picker names for it; `None` when no
    /// account sends it. A reply whose From the account that received it
    /// cannot send as goes through this one, and the window says so.
    pub fn sending_account(&self, preferred: Option<i64>, from: &str) -> CoreResult<Option<i64>> {
        crate::compose::resolve_account(&self.store(), preferred, from)
    }

    /// The outbox: every entry kept (finished ones for a week), oldest
    /// first.
    pub fn outbox(&self) -> CoreResult<Vec<doormat_store::OutboxEntry>> {
        Ok(self.store().outbox()?)
    }

    /// The downloaded copy of attachment `id`, if one is in the cache.
    pub fn cached_file(&self, id: i64) -> CoreResult<Option<PathBuf>> {
        let Some(a) = self.store().attachment(AttachmentId(id))? else {
            return Ok(None);
        };
        let path = crate::files::file_path(&self.cache_dir(), id, a.name.as_deref());
        Ok(path.is_file().then_some(path))
    }

    /// Runs `f` on this handle's connection. For the measurement tools in
    /// [`crate::measure`]; writing through it bypasses the store's rules.
    pub(crate) fn with_store<R>(&self, f: impl FnOnce(&Store) -> R) -> R {
        f(&self.store())
    }
}

/// A pin (or a flag, which pins mail out of the inbox) brings the board's
/// expiry check up to now first, in the same handle: a pin whose day is
/// already over when it is made then lies before the check's mark, so it
/// never comes down by itself (`Store::take_down_expired` takes down only
/// days that end after its last run). Pins already due come down now, as
/// the next check would have them. No schema needed.
fn before_pinning(store: &mut Store, action: UserAction) -> CoreResult<()> {
    if matches!(action, UserAction::Pin | UserAction::Keep) {
        store.take_down_expired(crate::engine::system_now())?;
    }
    Ok(())
}
