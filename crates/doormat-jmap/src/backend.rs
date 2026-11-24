//! [`doormat_model::Backend`] over JMAP.

use std::collections::HashSet;
use std::time::Duration;

use doormat_model::{
    Action, Backend, BackendError, BackendResult, Changes, Cursor, FetchedMessage, Identity,
    Mailbox, Outgoing, PushStream, RemoteId, Role,
};
use reqwest::Url;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::client::{Call, Client, Credentials, Use, method_error};
use crate::push::JmapPush;
use crate::convert;
use crate::cursor::{Anchor, Phase, Position};
use crate::protocol::{
    BODY_PROPERTIES, CORE, ChangesResponse, EMAIL_PROPERTIES, EmailWire, GetResponse, MAIL,
    MailboxWire, QueryResponse, SetError, SetResponse,
};
use crate::time::{format_utc, parse_rfc3339};

mod send;

const USING: &[&str] = &[CORE, MAIL];

/// The largest file [`Backend::download`] reads by default: twice
/// Stalwart's default `maxSizeAttachmentsPerEmail` (50 MB), so any one
/// attachment fits and a wrong reference cannot fill memory.
const MAX_DOWNLOAD: u64 = 100 * 1024 * 1024;

/// Names tried, in order, for the archive mailbox when the account has none.
/// The second is used when a folder called `Archive` already serves another
/// role (say, Sent renamed by hand) and must be left alone.
const ARCHIVE_NAMES: &[&str] = &["Archive", "Doormat Archive"];

/// 9999-12-31T23:59:59Z: a resume time that includes every message.
const LATEST: i64 = 253_402_300_799;

/// How often, and how far apart, the initial listing checks that the
/// server's index has caught up before reading its first page (see
/// `list_first`): up to five seconds in all, then a retryable error.
const SETTLE_TRIES: u32 = 25;
const SETTLE_WAIT: Duration = Duration::from_millis(200);

/// How many messages at the end of the sorted listing the settle check
/// reads to confirm they are in `receivedAt` order.
const SETTLE_TAIL: usize = 50;

/// How often a listing page is read again when every message on it was
/// destroyed between the query and the read of its dates.
const PAGE_TRIES: u32 = 5;

/// Settings for one JMAP account. Built with [`JmapBackend::builder`].
#[derive(Debug)]
pub struct JmapBuilder {
    base: String,
    credentials: Credentials,
    page_size: usize,
    timeout: Duration,
    trust_session_urls: bool,
    ping: Duration,
    max_download: u64,
}

impl JmapBuilder {
    /// The largest file a download reads (default 100 MiB); a larger one
    /// is refused before or while it is read.
    pub fn max_download(mut self, bytes: u64) -> Self {
        self.max_download = bytes;
        self
    }

    /// The keep-alive interval a push stream asks the server for (default
    /// 60 s; see [`crate::push`]). A stream that hears nothing for about
    /// one and a half intervals takes its connection for dead. Stalwart
    /// sends no ping more often than every 30 s, whatever is asked.
    pub fn ping_interval(mut self, every: Duration) -> Self {
        self.ping = every.max(Duration::from_secs(1));
        self
    }

    /// Messages per page of the initial listing and of `Email/changes`
    /// (default 500). Never more than the server's `maxObjectsInGet`, whatever
    /// is set here. Tests use small pages to exercise paging without
    /// thousands of messages.
    pub fn page_size(mut self, n: usize) -> Self {
        self.page_size = n.max(1);
        self
    }

    /// Timeout for a whole request, response body included (default 120 s,
    /// enough for a full `fetch` batch of large HTML mail).
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Use the session's `apiUrl` as the server wrote it, even when it names
    /// another origin than the base URL. Off by default: behind a reverse
    /// proxy the server often advertises an internal or port-less address,
    /// so such URLs are moved onto the base URL's origin instead, which also
    /// keeps the credentials from going anywhere else.
    pub fn trust_session_urls(mut self, trust: bool) -> Self {
        self.trust_session_urls = trust;
        self
    }

    /// Builds the backend. No network traffic happens until the first call.
    pub fn build(self) -> BackendResult<JmapBackend> {
        let base = Url::parse(&self.base)
            .map_err(|e| BackendError::Config(format!("bad base URL {:?}: {e}", self.base)))?;
        if !matches!(base.scheme(), "https" | "http") || base.host_str().is_none() {
            return Err(BackendError::Config(format!(
                "bad base URL {:?}",
                self.base
            )));
        }
        Ok(JmapBackend {
            client: Client::new(
                base.clone(),
                self.credentials.clone(),
                Use::Api {
                    timeout: self.timeout,
                },
                self.trust_session_urls,
            )?,
            page_size: self.page_size,
            max_download: self.max_download,
            roles: Mutex::new(None),
            resolving: Mutex::new(()),
            push: PushSettings {
                base,
                credentials: self.credentials,
                trust_session_urls: self.trust_session_urls,
                ping: self.ping,
            },
        })
    }
}

/// One JMAP mail account, tested against Stalwart 0.16.
///
/// ```no_run
/// use doormat_jmap::{Credentials, JmapBackend};
/// let backend = JmapBackend::builder(
///     "https://mail.example.com",
///     Credentials::basic("me@example.com", "app_..."),
/// )
/// .build()?;
/// # Ok::<(), doormat_model::BackendError>(())
/// ```
///
/// The session is discovered at `<base>/.well-known/jmap` on first use and
/// cached; the server's request limits are honoured from it.
pub struct JmapBackend {
    client: Client,
    page_size: usize,
    max_download: u64,
    /// Mailbox ids by role, for `apply`. Replaced by every `mailboxes()`.
    roles: Mutex<Option<RoleIds>>,
    /// Held for the whole of `mailboxes()`, so two calls on one backend
    /// cannot both find no archive and both create one.
    resolving: Mutex<()>,
    /// What a push stream is built from: each gets its own HTTP client.
    push: PushSettings,
}

/// The settings a [`JmapPush`] stream is made with.
#[derive(Debug, Clone)]
struct PushSettings {
    base: Url,
    credentials: Credentials,
    trust_session_urls: bool,
    ping: Duration,
}

#[derive(Debug, Clone)]
struct RoleIds {
    inbox: String,
    archive: String,
    trash: String,
    /// `None` for an account without a junk mailbox: then `Action::Junk`
    /// fails as a configuration error and everything else works.
    junk: Option<String>,
    /// Where `send` files its copy; `None` for an account without one,
    /// which then cannot send.
    sent: Option<String>,
    /// Where `send` imports the message before it is submitted (it moves
    /// to `sent` once the submission is made); `None` for an account
    /// without one, which then cannot send.
    drafts: Option<String>,
}

impl JmapBackend {
    /// Starts configuring a backend for the server at `base_url` (scheme and
    /// host, e.g. `https://mail.example.com`).
    pub fn builder(base_url: impl Into<String>, credentials: Credentials) -> JmapBuilder {
        JmapBuilder {
            base: base_url.into(),
            credentials,
            page_size: 500,
            timeout: Duration::from_secs(120),
            trust_session_urls: false,
            ping: crate::push::PING,
            max_download: MAX_DOWNLOAD,
        }
    }

    async fn account(&self) -> BackendResult<String> {
        Ok(self.client.session().await?.account_id.clone())
    }

    async fn get_mailboxes(&self, account: &str) -> BackendResult<Vec<MailboxWire>> {
        let call = (
            "Mailbox/get",
            json!({ "accountId": account, "properties": ["id", "name", "parentId", "role"] }),
            "m".to_owned(),
        );
        let mut r = self.client.request(USING, vec![call]).await?;
        Ok(r.ok::<GetResponse<MailboxWire>>("m")?.list)
    }

    /// Creates the archive mailbox. Stalwart 0.16 creates one for new
    /// accounts only when its `defaultFolders` setting lists it, which it
    /// does not by default, so most accounts lack it.
    ///
    /// A top-level folder with the same name blocks the create with
    /// `alreadyExists`. If that folder has no role (one an IMAP client made),
    /// it is given the archive role, so the mail already in it stays where
    /// the user expects it. If it serves another role, it is left alone and
    /// the next name in [`ARCHIVE_NAMES`] is tried.
    async fn create_archive(&self, account: &str, known: &[MailboxWire]) -> BackendResult<()> {
        let mut known = known.to_vec();
        for name in ARCHIVE_NAMES {
            let call = (
                "Mailbox/set",
                json!({ "accountId": account, "create": { "a": { "name": name, "role": "archive" } } }),
                "c".to_owned(),
            );
            let mut r = self.client.request(USING, vec![call]).await?;
            let set: SetResponse = r.ok("c")?;
            if set.created.is_some_and(|c| c.contains_key("a")) {
                return Ok(());
            }
            let err = set.not_created.and_then(|mut n| n.remove("a"));
            let existing = match err {
                Some(SetError {
                    kind,
                    existing_id: Some(existing),
                    ..
                }) if kind == "alreadyExists" => existing,
                // Another client created an archive meanwhile.
                Some(e) if role_taken(&e) => return Ok(()),
                Some(e) => return Err(set_error("Mailbox", name, e)),
                None => {
                    return Err(BackendError::Protocol(
                        "Mailbox/set ignored the archive create".into(),
                    ));
                }
            };
            if !known.iter().any(|m| m.id == existing) {
                known = self.get_mailboxes(account).await?;
            }
            let role = known
                .iter()
                .find(|m| m.id == existing)
                .map(|m| convert::role(m.role.as_deref()));
            match role {
                Some(Role::Archive) => return Ok(()),
                // No role, or not visible: a plain folder, which can take it.
                Some(Role::Other) if no_role(&known, &existing) => {}
                None => {}
                // Sent, Trash or another role: not ours to repurpose.
                Some(_) => continue,
            }
            let call = (
                "Mailbox/set",
                json!({ "accountId": account, "update": { existing.clone(): { "role": "archive" } } }),
                "u".to_owned(),
            );
            let mut r = self.client.request(USING, vec![call]).await?;
            let set: SetResponse = r.ok("u")?;
            return match set.not_updated.and_then(|mut n| n.remove(&existing)) {
                None => Ok(()),
                Some(e) if role_taken(&e) => Ok(()),
                Some(e) => Err(set_error("Mailbox", &existing, e)),
            };
        }
        Err(BackendError::Protocol(format!(
            "every archive name ({}) is taken by a mailbox with another role",
            ARCHIVE_NAMES.join(", ")
        )))
    }

    async fn role_ids(&self) -> BackendResult<RoleIds> {
        if let Some(ids) = self.roles.lock().await.clone() {
            return Ok(ids);
        }
        self.mailboxes().await?;
        self.roles
            .lock()
            .await
            .clone()
            .ok_or_else(|| BackendError::Protocol("mailbox roles unresolved".into()))
    }

    /// The page size in effect: the configured one, capped at the server's
    /// `maxObjectsInGet` so a page of ids can always be fetched in one call.
    async fn page(&self) -> BackendResult<usize> {
        let limits = self.client.session().await?.limits;
        Ok(effective_page(self.page_size, limits.max_objects_in_get))
    }

    /// The first page of the initial listing. The `Email` state is read in
    /// the same request, before the query, so `Email/changes` from it covers
    /// every change made while the listing runs.
    ///
    /// That only holds if the query sees every message that existed at that
    /// state. Stalwart 0.16 indexes `receivedAt` asynchronously: for about
    /// 100 to 250 ms after a batch of messages arrives, sorted queries return
    /// them unsorted at the end and filtered queries leave them out. A
    /// message in that state could be passed over by the paging once it is
    /// indexed and moves up, and as it predates the recorded state the
    /// changes would not report it either. So the first page is only used
    /// when the same request shows the index settled (see [`Settle`]). If it
    /// does not settle within [`SETTLE_TRIES`] attempts the listing does not
    /// start, and the caller gets a retryable [`BackendError::Network`].
    async fn list_first(&self, account: &str, page: usize) -> BackendResult<Changes> {
        let mut state: Option<String> = None;
        let mut unsettled = true;
        for _ in 0..SETTLE_TRIES {
            let mut calls = Vec::new();
            if state.is_none() {
                calls.push((
                    "Email/get",
                    json!({ "accountId": account, "ids": [] }),
                    "s".to_owned(),
                ));
            }
            let count = |filter: Option<Value>| {
                let mut a = json!({ "accountId": account, "limit": 1, "calculateTotal": true });
                if let Some(f) = filter {
                    a["filter"] = f;
                }
                a
            };
            // Calls run in order: two counts of everything around the count
            // through the index, so mail arriving in between cannot make
            // them agree by accident.
            calls.push(("Email/query", count(None), "all1".to_owned()));
            calls.push((
                "Email/query",
                count(Some(json!({ "before": format_utc(LATEST) }))),
                "indexed".to_owned(),
            ));
            calls.push(("Email/query", count(None), "all2".to_owned()));
            let tail = json!({
                "accountId": account,
                "sort": [{ "property": "receivedAt", "isAscending": false }],
                "position": -(SETTLE_TAIL.min(page) as i64),
                "limit": SETTLE_TAIL.min(page),
            });
            calls.push(("Email/query", tail, "tail".to_owned()));
            calls.push((
                "Email/get",
                json!({
                    "accountId": account,
                    "#ids": { "resultOf": "tail", "name": "Email/query", "path": "/ids" },
                    "properties": ["receivedAt"],
                }),
                "tailt".to_owned(),
            ));
            calls.extend(self.page_calls(account, None, None, page));
            let mut r = self.client.request(USING, calls).await?;
            if state.is_none() {
                state = Some(r.ok::<GetResponse<Value>>("s")?.state);
            }
            let tail: QueryResponse = r.ok("tail")?;
            let settle = Settle {
                all_before: r.ok::<QueryResponse>("all1")?.total,
                indexed: r.ok::<QueryResponse>("indexed")?.total,
                all_after: r.ok::<QueryResponse>("all2")?.total,
                tail: received_times(&tail.ids, &r.ok("tailt")?),
            };
            if settle.settled() {
                unsettled = false;
                let state = state.clone().unwrap_or_default();
                if let Some(changes) = self.list_page(account, state, r.ok("q")?, r.ok("t")?, page)
                {
                    return Ok(changes);
                }
            }
            tokio::time::sleep(SETTLE_WAIT).await;
        }
        Err(BackendError::Network(if unsettled {
            "the server's receivedAt index is still catching up with new mail (index lag); \
             retry the listing later"
                .into()
        } else {
            "every message of the first listing page vanished while it was read; retry".into()
        }))
    }

    /// A later page: resumes right after the anchor. When the anchor message
    /// has been destroyed meanwhile (`anchorNotFound`), resumes at its
    /// `receivedAt` instead; that repeats the messages received in the same
    /// second, which is harmless, and skips none.
    async fn list_next(
        &self,
        account: &str,
        state: String,
        after: Anchor,
        page: usize,
    ) -> BackendResult<Changes> {
        for attempt in 1..=PAGE_TRIES {
            let calls = self.page_calls(account, Some(&after), None, page);
            let mut r = self.client.request(USING, calls).await?;
            let (found, times) = match r.take::<QueryResponse>("q")? {
                Ok(found) => (found, r.ok("t")?),
                Err(e) if e.kind == "anchorNotFound" => {
                    let calls = self.page_calls(account, None, Some(after.at), page);
                    let mut r = self.client.request(USING, calls).await?;
                    (r.ok("q")?, r.ok("t")?)
                }
                Err(e) => return Err(method_error(e)),
            };
            if let Some(changes) = self.list_page(account, state.clone(), found, times, page) {
                return Ok(changes);
            }
            if attempt < PAGE_TRIES {
                tokio::time::sleep(SETTLE_WAIT).await;
            }
        }
        Err(BackendError::Network(
            "every message of a listing page vanished while it was read; retry".into(),
        ))
    }

    /// One page of the listing: the query (call `q`) and, by result
    /// reference in the same request, the `receivedAt` of its messages plus
    /// the current `Email` state (call `t`).
    fn page_calls(
        &self,
        account: &str,
        after: Option<&Anchor>,
        at_or_before: Option<i64>,
        page: usize,
    ) -> Vec<Call> {
        let times = json!({
            "accountId": account,
            "#ids": { "resultOf": "q", "name": "Email/query", "path": "/ids" },
            "properties": ["receivedAt"],
        });
        vec![
            (
                "Email/query",
                query_args(account, after, at_or_before, page),
                "q".to_owned(),
            ),
            ("Email/get", times, "t".to_owned()),
        ]
    }

    /// Turns a query page into `Changes`: either the next listing cursor, or,
    /// after the last page, the hand-over to `Email/changes`. `None` when no
    /// message of a full page could serve as the anchor (all destroyed
    /// between the query and the read of their dates): the page must be read
    /// again, never saved with an empty anchor.
    fn list_page(
        &self,
        account: &str,
        state: String,
        found: QueryResponse,
        times: GetResponse<Value>,
        page: usize,
    ) -> Option<Changes> {
        let limit = found.limit.unwrap_or(page).min(page);
        if found.ids.is_empty() || found.ids.len() < limit {
            // Done listing: continue with Email/changes from the state taken
            // before the first page. Anything changed since is replayed.
            let has_more = times.state != state;
            return Some(Changes {
                upserted: found.ids,
                listed: Vec::new(),
                removed: Vec::new(),
                cursor: Position::changes(account, state).encode(),
                has_more,
            });
        }
        // Resume after the last message whose receivedAt is known. Normally
        // that is the page's last; one destroyed between the query and the
        // get in the same request only makes the next page repeat a few.
        let at = received_times(&found.ids, &times);
        let anchor = found
            .ids
            .iter()
            .zip(&at)
            .rev()
            .find_map(|(id, t)| t.map(|at| Anchor { id: id.clone(), at }))?;
        Some(Changes {
            upserted: found.ids,
            listed: Vec::new(),
            removed: Vec::new(),
            cursor: Position::listing(account, state, anchor).encode(),
            has_more: true,
        })
    }

    async fn incremental(
        &self,
        account: &str,
        since: String,
        page: usize,
    ) -> BackendResult<Changes> {
        let call = (
            "Email/changes",
            json!({ "accountId": account, "sinceState": since, "maxChanges": page }),
            "c".to_owned(),
        );
        let mut r = self.client.request(USING, vec![call]).await?;
        let ch: ChangesResponse = match r.take("c")? {
            Ok(ch) => ch,
            Err(e) if e.kind == "cannotCalculateChanges" => {
                return Err(BackendError::CursorExpired);
            }
            Err(e) => return Err(method_error(e)),
        };
        let removed: HashSet<&str> = ch.destroyed.iter().map(String::as_str).collect();
        let mut seen = HashSet::new();
        let upserted = ch
            .created
            .iter()
            .chain(&ch.updated)
            .filter(|id| !removed.contains(id.as_str()) && seen.insert(id.as_str()))
            .cloned()
            .collect();
        Ok(Changes {
            upserted,
            listed: Vec::new(),
            removed: ch.destroyed.clone(),
            cursor: Position::changes(account, ch.new_state).encode(),
            has_more: ch.has_more_changes,
        })
    }

    /// One `Email/set` update. The outer error is the transport or method
    /// failure; the inner one is the server's reason for not updating `id`.
    async fn update_email(
        &self,
        account: &str,
        id: &RemoteId,
        patch: Value,
    ) -> BackendResult<Result<(), SetError>> {
        let call = (
            "Email/set",
            json!({ "accountId": account, "update": { id.clone(): patch } }),
            "u".to_owned(),
        );
        let mut r = self.client.request(USING, vec![call]).await?;
        let set: SetResponse = r.ok("u")?;
        match set.not_updated.and_then(|mut n| n.remove(id)) {
            Some(e) => Ok(Err(e)),
            None if set.updated.is_some_and(|u| u.contains_key(id)) => Ok(Ok(())),
            None => Err(BackendError::Protocol(format!("Email/set ignored {id}"))),
        }
    }

    async fn set_keyword(
        &self,
        account: &str,
        id: &RemoteId,
        keyword: &str,
        on: bool,
    ) -> BackendResult<()> {
        self.update_email(account, id, keyword_patch(keyword, on))
            .await?
            .map_err(|e| set_error("Email", id, e))
    }

    async fn move_to(&self, account: &str, id: &RemoteId, role: Role) -> BackendResult<()> {
        let patch = |ids: &RoleIds| -> BackendResult<Value> {
            let mailbox = match role {
                Role::Archive => &ids.archive,
                Role::Trash => &ids.trash,
                Role::Junk => ids
                    .junk
                    .as_ref()
                    .ok_or_else(|| BackendError::Refused("the account has no junk mailbox".into()))?,
                _ => &ids.inbox,
            };
            let mut p = json!({ "mailboxIds": { mailbox.clone(): true } });
            // The junk mark, defined once for every move so that a queue
            // whose moves were coalesced ends exactly as the moves sent one
            // by one: a put-away or a restore says "not junk" (dropping the
            // marker Stalwart set on delivery), Junk says "junk" (with no
            // contrary verdict left beside it), Trash leaves it as it is.
            match role {
                Role::Inbox | Role::Archive => p["keywords/$junk"] = Value::Null,
                Role::Junk => {
                    p["keywords/$junk"] = json!(true);
                    p["keywords/$notjunk"] = Value::Null;
                }
                _ => {}
            }
            Ok(p)
        };
        let ids = self.role_ids().await?;
        match self.update_email(account, id, patch(&ids)?).await? {
            Ok(()) => Ok(()),
            // The cached mailbox is gone (deleted or recreated elsewhere):
            // resolve the roles again and retry once.
            Err(e) if e.kind == "invalidProperties" && mentions(&e, "mailboxIds") => {
                *self.roles.lock().await = None;
                let ids = self.role_ids().await?;
                self.update_email(account, id, patch(&ids)?)
                    .await?
                    .map_err(|e| set_error("Email", id, e))
            }
            Err(e) => Err(set_error("Email", id, e)),
        }
    }
}

fn mentions(e: &SetError, property: &str) -> bool {
    e.properties
        .as_ref()
        .is_some_and(|p| p.iter().any(|p| p == property))
}

fn role_taken(e: &SetError) -> bool {
    e.kind == "invalidProperties" && mentions(e, "role")
}

fn set_error(kind: &str, id: &str, e: SetError) -> BackendError {
    if e.kind == "notFound" {
        return BackendError::NotFound(id.to_owned());
    }
    let props = e
        .properties
        .map(|p| format!(" ({})", p.join(", ")))
        .unwrap_or_default();
    BackendError::Protocol(format!(
        "{kind}/set {id}: {}{props}: {}",
        e.kind,
        e.description.unwrap_or_default()
    ))
}

/// `true` when the mailbox `id` in `known` has no role at all (as opposed
/// to a role Doormat maps to [`Role::Other`], such as `important`).
fn no_role(known: &[MailboxWire], id: &str) -> bool {
    known.iter().any(|m| m.id == id && m.role.is_none())
}

/// The mailbox serving `role`. When several do (two archives made by two
/// clients), the smallest id wins, so every device picks the same one.
fn pick(list: &[Mailbox], role: Role) -> Option<String> {
    list.iter()
        .filter(|m| m.role == role)
        .map(|m| m.remote_id.clone())
        .min()
}

/// A configured page size capped at the server's `maxObjectsInGet`.
fn effective_page(configured: usize, max_objects_in_get: usize) -> usize {
    configured.min(max_objects_in_get).max(1)
}

/// The `receivedAt` of each id, in the order of `ids`; `None` for a message
/// the get did not return (destroyed meanwhile) or with an unreadable date.
fn received_times(ids: &[String], got: &GetResponse<Value>) -> Vec<Option<i64>> {
    let by_id: std::collections::HashMap<&str, i64> = got
        .list
        .iter()
        .filter_map(|e| Some((e["id"].as_str()?, parse_rfc3339(e["receivedAt"].as_str()?)?)))
        .collect();
    ids.iter()
        .map(|id| by_id.get(id.as_str()).copied())
        .collect()
}

/// The arguments of one page of the newest-first listing.
fn query_args(
    account: &str,
    after: Option<&Anchor>,
    at_or_before: Option<i64>,
    page: usize,
) -> Value {
    let mut args = json!({
        "accountId": account,
        "sort": [{ "property": "receivedAt", "isAscending": false }],
        "limit": page,
    });
    if let Some(a) = after {
        args["anchor"] = json!(a.id);
        args["anchorOffset"] = json!(1);
    } else {
        args["position"] = json!(0);
    }
    if let Some(t) = at_or_before {
        // `before` is exclusive and receivedAt has whole seconds. Clamped so
        // the date stays within 1970-01-01T00:00:01Z..9999-12-31T23:59:59Z,
        // whatever time a cursor carries.
        let before = t.clamp(0, LATEST - 1) + 1;
        args["filter"] = json!({ "before": format_utc(before) });
    }
    args
}

/// What the settle check of the initial listing read, all in one request.
#[derive(Debug)]
struct Settle {
    /// Every message, counted without the index, before and after...
    all_before: Option<u64>,
    all_after: Option<u64>,
    /// ...the count of messages the `receivedAt` index matches.
    indexed: Option<u64>,
    /// `receivedAt` of the last messages of the sorted listing, in order.
    /// Messages missing from the index sort there, out of order.
    tail: Vec<Option<i64>>,
}

impl Settle {
    fn settled(&self) -> bool {
        let counts = match (self.all_before, self.indexed, self.all_after) {
            (Some(a), Some(i), Some(b)) => a == i && i == b,
            // A server that does not report totals proves nothing.
            _ => false,
        };
        let known: Vec<i64> = self.tail.iter().flatten().copied().collect();
        counts && known.windows(2).all(|w| w[0] >= w[1])
    }
}

impl Backend for JmapBackend {
    /// Every mailbox, named by its full path. Creates the archive mailbox
    /// when the account has none, then caches the inbox, archive and trash
    /// ids for [`Backend::apply`].
    async fn mailboxes(&self) -> BackendResult<Vec<Mailbox>> {
        let _one_at_a_time = self.resolving.lock().await;
        // Always resolved afresh: a role another client moved is picked up
        // at the next sync, and a failure below leaves no stale ids behind.
        *self.roles.lock().await = None;
        let account = self.account().await?;
        let mut wire = self.get_mailboxes(&account).await?;
        if !wire
            .iter()
            .any(|m| convert::role(m.role.as_deref()) == Role::Archive)
        {
            self.create_archive(&account, &wire).await?;
            wire = self.get_mailboxes(&account).await?;
        }
        let list = convert::mailboxes(&wire);
        let find = |role: Role| {
            pick(&list, role).ok_or_else(|| {
                BackendError::Protocol(format!("the account has no {role:?} mailbox"))
            })
        };
        let ids = RoleIds {
            inbox: find(Role::Inbox)?,
            archive: find(Role::Archive)?,
            trash: find(Role::Trash)?,
            junk: pick(&list, Role::Junk),
            sent: pick(&list, Role::Sent),
            drafts: pick(&list, Role::Drafts),
        };
        *self.roles.lock().await = Some(ids);
        Ok(list)
    }

    /// The initial listing pages through `Email/query` sorted by
    /// `receivedAt` descending, resuming each page after the previous page's
    /// last message. The `Email` state is recorded before the first page and
    /// carried in the cursor; when the listing ends, the cursor continues
    /// with `Email/changes` from that state. A message that arrives, moves
    /// or disappears during the listing is therefore reported by the changes
    /// that follow, even if the listing missed it or listed it twice.
    async fn changes(&self, since: Option<&Cursor>) -> BackendResult<Changes> {
        let account = self.account().await?;
        let page = self.page().await?;
        let Some(cursor) = since else {
            return self.list_first(&account, page).await;
        };
        let pos = Position::decode(cursor)
            .filter(|p| p.account == account)
            .ok_or(BackendError::CursorExpired)?;
        match pos.phase {
            Phase::List { after } => self.list_next(&account, pos.state, after, page).await,
            Phase::Changes => self.incremental(&account, pos.state, page).await,
        }
    }

    /// Fetches in as few requests as the server's limits allow: up to
    /// `maxObjectsInGet` ids per `Email/get`, up to `maxCallsInRequest` calls
    /// per request, at most `maxConcurrentRequests` requests in flight. Body
    /// values are fetched whole. The caller bounds memory by how many ids it
    /// passes at once.
    async fn fetch(&self, ids: &[RemoteId]) -> BackendResult<Vec<FetchedMessage>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let session = self.client.session().await?;
        let account = session.account_id.clone();
        let per_get = session.limits.max_objects_in_get.max(1);
        let per_request = session.limits.max_calls_in_request.max(1);

        let batches: Vec<Vec<Call>> = ids
            .chunks(per_get)
            .enumerate()
            .map(|(i, chunk)| {
                let args = json!({
                    "accountId": account,
                    "ids": chunk,
                    "properties": EMAIL_PROPERTIES,
                    "bodyProperties": BODY_PROPERTIES,
                    "fetchTextBodyValues": true,
                    "fetchHTMLBodyValues": true,
                    "maxBodyValueBytes": 0,
                });
                ("Email/get", args, format!("g{i}"))
            })
            .collect::<Vec<_>>()
            .chunks(per_request)
            .map(<[Call]>::to_vec)
            .collect();

        // All requests are started together; the client's limiter keeps no
        // more than maxConcurrentRequests of them on the wire.
        let requests = batches.into_iter().map(|calls| {
            let call_ids: Vec<String> = calls.iter().map(|c| c.2.clone()).collect();
            let account_address = session.username.clone();
            let server_name = session.server_name.clone();
            async move {
                let mut r = self.client.request(USING, calls).await?;
                let mut out = Vec::new();
                for id in call_ids {
                    let got: GetResponse<EmailWire> = r.ok(&id)?;
                    for w in got.list {
                        out.push(convert::message(w, &account_address, server_name.as_deref())?);
                    }
                }
                BackendResult::Ok(out)
            }
        });
        let mut messages = Vec::with_capacity(ids.len());
        for part in doormat_net::join_all(requests).await {
            messages.extend(part?);
        }
        Ok(messages)
    }

    /// Dismiss, Trash, Restore and Junk replace the message's whole mailbox set
    /// with the one target mailbox; the markers patch a single keyword.
    /// Sending the same action twice leaves the same state.
    async fn apply(&self, id: &RemoteId, action: &Action) -> BackendResult<()> {
        let account = self.account().await?;
        match action {
            Action::Dismiss => self.move_to(&account, id, Role::Archive).await,
            Action::Trash => self.move_to(&account, id, Role::Trash).await,
            Action::Restore => self.move_to(&account, id, Role::Inbox).await,
            Action::Junk => self.move_to(&account, id, Role::Junk).await,
            Action::SetSeen(on) => self.set_keyword(&account, id, "$seen", *on).await,
            Action::SetFlagged(on) => self.set_keyword(&account, id, "$flagged", *on).await,
        }
    }

    /// Uploads the message, imports it into Sent with `$seen` and submits
    /// it, in that order (see `send.rs` for the identity it goes from and
    /// how failures are told apart).
    async fn send(&self, message: &Outgoing) -> BackendResult<RemoteId> {
        self.send_message(message).await
    }

    /// Looks in Sent for the message by its `Message-ID` header.
    async fn find_sent(&self, message_id: &str) -> BackendResult<Option<RemoteId>> {
        self.find_sent_message(message_id).await
    }

    /// The blob through the session's `downloadUrl`, on the base origin,
    /// at most [`JmapBuilder::max_download`] bytes. A JMAP blob id needs no
    /// message id.
    async fn download(&self, message: &RemoteId, remote_ref: &str) -> BackendResult<Vec<u8>> {
        let _ = message;
        self.client.download(remote_ref, self.max_download).await
    }

    /// `Identity/get`; empty on a server without submission.
    async fn identities(&self) -> BackendResult<Vec<Identity>> {
        self.identities_of_account().await
    }

    /// An EventSource stream on its own HTTP client (see [`JmapPush`]).
    /// `None` only if that client cannot be built; a server without an
    /// `eventSourceUrl` is found out on the first `next`, as
    /// [`BackendError::Refused`].
    fn push(&self) -> Option<Box<dyn PushStream>> {
        let s = &self.push;
        JmapPush::new(s.base.clone(), s.credentials.clone(), s.trust_session_urls, s.ping)
            .ok()
            .map(|p| Box::new(p) as Box<dyn PushStream>)
    }
}

fn keyword_patch(keyword: &str, on: bool) -> Value {
    let mut p = json!({});
    p[format!("keywords/{keyword}")] = if on { json!(true) } else { Value::Null };
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyword_patches_set_and_clear() {
        assert_eq!(
            keyword_patch("$seen", true),
            json!({ "keywords/$seen": true })
        );
        assert_eq!(
            keyword_patch("$flagged", false),
            json!({ "keywords/$flagged": null })
        );
    }

    #[test]
    fn set_errors_map_not_found() {
        let e: SetError = serde_json::from_str(r#"{"type":"notFound"}"#).unwrap();
        assert!(matches!(set_error("Email", "x", e), BackendError::NotFound(id) if id == "x"));
        let e: SetError = serde_json::from_str(
            r#"{"type":"invalidProperties","description":"mailboxId zz does not exist.","properties":["mailboxIds"]}"#,
        )
        .unwrap();
        assert!(
            matches!(set_error("Email", "x", e), BackendError::Protocol(m) if m.contains("mailboxIds"))
        );
    }

    #[test]
    fn query_resumes_after_anchor_or_at_time() {
        let first = query_args("A", None, None, 7);
        assert_eq!(first["position"], 0);
        assert_eq!(first["limit"], 7);
        assert_eq!(first["sort"][0]["isAscending"], false);
        let anchor = Anchor {
            id: "m1".into(),
            at: 0,
        };
        let next = query_args("A", Some(&anchor), None, 7);
        assert_eq!(
            (next["anchor"].as_str(), next["anchorOffset"].as_i64()),
            (Some("m1"), Some(1))
        );
        let fallback = query_args("A", None, Some(1_795_427_226), 7);
        assert_eq!(fallback["filter"]["before"], "2026-11-23T09:47:07Z");
    }

    #[test]
    fn resume_dates_stay_in_range() {
        for (t, want) in [
            (i64::MIN, "1970-01-01T00:00:01Z"),
            (-5, "1970-01-01T00:00:01Z"),
            (LATEST, "9999-12-31T23:59:59Z"),
            (i64::MAX, "9999-12-31T23:59:59Z"),
        ] {
            assert_eq!(query_args("A", None, Some(t), 1)["filter"]["before"], want);
        }
    }

    #[test]
    fn page_size_is_capped_by_the_server() {
        assert_eq!(effective_page(10_000, 500), 500);
        assert_eq!(effective_page(4, 500), 4);
        assert_eq!(effective_page(0, 500), 1);
    }

    fn settle(a: Option<u64>, i: Option<u64>, b: Option<u64>, tail: &[i64]) -> bool {
        Settle {
            all_before: a,
            indexed: i,
            all_after: b,
            tail: tail.iter().map(|t| Some(*t)).collect(),
        }
        .settled()
    }

    #[test]
    fn settle_check_needs_equal_reported_totals_and_a_sorted_tail() {
        assert!(settle(Some(5), Some(5), Some(5), &[9, 8, 8, 2]));
        assert!(settle(Some(0), Some(0), Some(0), &[]));
        // Missing totals never compare equal.
        assert!(!settle(None, None, None, &[]));
        assert!(!settle(Some(5), None, Some(5), &[]));
        // Lagging index.
        assert!(!settle(Some(5), Some(4), Some(5), &[]));
        // Mail arrived between the counts.
        assert!(!settle(Some(4), Some(4), Some(5), &[]));
        // Unindexed messages sorted to the end, out of order.
        assert!(!settle(Some(5), Some(5), Some(5), &[9, 3, 7]));
    }

    #[test]
    fn duplicate_roles_resolve_to_the_smallest_id() {
        let mb = |id: &str, role| Mailbox {
            remote_id: id.into(),
            name: id.into(),
            role,
        };
        let list = [
            mb("q", Role::Archive),
            mb("a", Role::Inbox),
            mb("h", Role::Archive),
        ];
        assert_eq!(pick(&list, Role::Archive).as_deref(), Some("h"));
        assert_eq!(pick(&list, Role::Trash), None);
    }

    #[test]
    fn a_vanished_page_is_read_again_not_saved() {
        let b = JmapBackend::builder("http://127.0.0.1:1", Credentials::basic("u", "p"))
            .build()
            .unwrap();
        let q = |ids: &[&str]| QueryResponse {
            ids: ids.iter().map(|s| s.to_string()).collect(),
            total: None,
            limit: None,
        };
        let times = |json: &str| -> GetResponse<Value> {
            serde_json::from_str(&format!(r#"{{"state":"s1","list":{json}}}"#)).unwrap()
        };
        // Full page, every message gone before its date was read.
        assert!(
            b.list_page("A", "s0".into(), q(&["x", "y"]), times("[]"), 2)
                .is_none()
        );
        // Full page, the last one gone: anchored on the one before.
        let c = b
            .list_page(
                "A",
                "s0".into(),
                q(&["x", "y"]),
                times(r#"[{"id":"x","receivedAt":"2026-11-23T09:47:06Z"}]"#),
                2,
            )
            .unwrap();
        assert!(c.has_more && c.cursor.0.contains(r#""id":"x""#));
        // Short page: the listing is done and hands over to Email/changes.
        let done = b
            .list_page("A", "s0".into(), q(&["x"]), times("[]"), 2)
            .unwrap();
        assert!(done.cursor.0.contains(r#""phase":"changes""#) && done.has_more);
    }

    #[test]
    fn rejects_bad_base_urls() {
        for url in ["", "mail.example.com", "ftp://mail.example.com", "https://"] {
            assert!(
                matches!(
                    JmapBackend::builder(url, Credentials::basic("u", "p")).build(),
                    Err(BackendError::Config(_))
                ),
                "{url}"
            );
        }
    }
}
