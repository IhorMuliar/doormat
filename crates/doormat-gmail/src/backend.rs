//! [`doormat_model::Backend`] over the Gmail API.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use doormat_model::{
    Action, Backend, BackendError, BackendResult, Changes, Cursor, FetchedMessage, Identity, Mailbox, Outgoing,
    PushStream, RemoteId,
};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::auth::{GoogleClient, RotationHook, Tokens};
use crate::client::{Api, Failure};
use crate::convert;
use crate::cursor::{HistoryPos, Phase, Position};
use crate::labels;
use crate::push::{GmailPush, ImapSettings, ImapTiming};
use crate::quota::{DEFAULT_PER_MINUTE, cost};
use crate::wire::{HistoryList, LabelList, Message, MessageList, PartBody, Profile};

/// The Gmail API's address.
pub const API_BASE: &str = "https://gmail.googleapis.com/";

/// History pages read, at most, by one listing call before its listing
/// page: the listing only moves on once the history is caught up, so a
/// deletion is always seen before the next page is read (see `changes`).
/// A call also stops draining once it has a page's worth of messages to
/// hand back, so what one call returns is about two pages at most and its
/// fetch fits the engine's pull budget at quota pace.
const DRAIN_PAGES: usize = 20;

/// Listing pages remembered for stepping back after a deletion; a larger
/// step starts the listing again from the top, which costs list calls only.
const STEP_BACK: usize = 10;

/// Settings for one Gmail account. Built with [`GmailBackend::builder`].
pub struct GmailBuilder {
    base: String,
    client: GoogleClient,
    refresh_token: String,
    access: Option<(String, u64)>,
    page_size: usize,
    per_minute: u32,
    concurrency: usize,
    timeout: Duration,
    backoff: Duration,
    on_rotate: Option<RotationHook>,
    scope: Option<String>,
    push_address: Option<String>,
    imap_timing: Option<ImapTiming>,
    transfer_timeout: Duration,
    max_download: usize,
}

impl std::fmt::Debug for GmailBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GmailBuilder")
            .field("base", &self.base)
            .field("client", &self.client)
            .field("page_size", &self.page_size)
            .field("per_minute", &self.per_minute)
            .finish_non_exhaustive()
    }
}

impl GmailBuilder {
    /// The API's address (default [`API_BASE`]). It must be an `https`
    /// Google address, or [`build`](Self::build) refuses it (see
    /// [`crate::endpoints`]); tests point it at a fake on the loopback
    /// address after `endpoints::allow_loopback_for_tests`.
    pub fn api_base(mut self, base: impl Into<String>) -> Self {
        self.base = base.into();
        self
    }

    /// Messages per page of the listing, and history records per page of
    /// the change feed (default 25, at most 500, the API's maximum). A page
    /// is fetched and committed as one unit, so this bounds the write lock
    /// and the memory a page holds.
    pub fn page_size(mut self, n: usize) -> Self {
        self.page_size = n.clamp(1, 500);
        self
    }

    /// Quota units spent per minute at most (default
    /// [`DEFAULT_PER_MINUTE`], 95% of the per-user limit).
    pub fn units_per_minute(mut self, n: u32) -> Self {
        self.per_minute = n.max(1);
        self
    }

    /// Message fetches in flight at once (default 4): enough to keep the
    /// quota busy over one HTTP/2 connection, few enough to stay clear of
    /// Gmail's per-user concurrent-request limit.
    pub fn concurrency(mut self, n: usize) -> Self {
        self.concurrency = n.max(1);
        self
    }

    /// Timeout for one request, body included (default 60 s).
    pub fn timeout(mut self, t: Duration) -> Self {
        self.timeout = t;
        self
    }

    /// The first wait of the retry backoff (default 1 s: 1, 2, 4 s, as
    /// Google's error guide recommends). Tests shorten it.
    pub fn backoff(mut self, t: Duration) -> Self {
        self.backoff = t;
        self
    }

    /// A known access token and its lifetime in seconds (what a sign-in
    /// just returned), so the first call does not refresh.
    pub fn access_token(mut self, token: impl Into<String>, expires_in: u64) -> Self {
        self.access = Some((token.into(), expires_in));
        self
    }

    /// Called when Google issues a new refresh token on a refresh, with
    /// the token it replaces, so it can be stored in place of that one
    /// (see [`RotationHook`]).
    pub fn on_new_refresh_token(mut self, hook: RotationHook) -> Self {
        self.on_rotate = Some(hook);
        self
    }

    /// The scopes the stored grant covers, as recorded with the refresh
    /// token (space-separated). Until the first refresh says otherwise,
    /// they decide whether [`Backend::push`] offers instant mail.
    pub fn granted_scope(mut self, scope: Option<String>) -> Self {
        self.scope = scope;
        self
    }

    /// The account's address, which the IMAP sign-in names: with it, and a
    /// grant of [`crate::oauth::SCOPE`], the backend offers instant mail
    /// (see [`crate::push`]). Without it, it offers none.
    pub fn push_address(mut self, address: impl Into<String>) -> Self {
        self.push_address = Some(address.into()).filter(|a: &String| !a.trim().is_empty());
        self
    }

    /// Timeout for one send or one file download, the transfer included
    /// (default 5 minutes: a 35 MB upload on a slow line). Tests shorten it.
    #[doc(hidden)]
    pub fn transfer_timeout(mut self, t: Duration) -> Self {
        self.transfer_timeout = t;
        self
    }

    /// The largest file [`Backend::download`] returns, in bytes (default
    /// [`crate::MAX_DOWNLOAD`]); a larger one is refused unread.
    pub fn max_download(mut self, bytes: usize) -> Self {
        self.max_download = bytes;
        self
    }

    /// The IMAP connection's timings (default [`ImapTiming::default`]).
    /// For tests.
    #[doc(hidden)]
    pub fn imap_timing(mut self, timing: ImapTiming) -> Self {
        self.imap_timing = Some(timing);
        self
    }

    /// Builds the backend. No network traffic happens until the first call.
    /// An API address that is not Google's, or a client whose token
    /// endpoint is not, is a [`BackendError::Config`].
    pub fn build(self) -> BackendResult<GmailBackend> {
        let mut base = crate::endpoints::check(&self.base, crate::endpoints::Endpoint::Api, "the Gmail API address").map_err(BackendError::Config)?;
        crate::endpoints::check(&self.client.token_uri, crate::endpoints::Endpoint::Token, "the Google client's token endpoint")
            .map_err(BackendError::Config)?;
        if !base.path().ends_with('/') {
            base.set_path(&format!("{}/", base.path()));
        }
        // No redirects: the bearer token must only go where it was meant to.
        let http = doormat_net::client_builder()
            .timeout(self.timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| BackendError::Protocol(format!("cannot build the HTTP client: {e}")))?;
        // Instant mail goes to Gmail's IMAP for Google's API, to a routed
        // fake for a loopback one in tests, and nowhere else.
        let imap = match (self.push_address, crate::push::target_for(&base)) {
            (Some(address), Some((target, routed))) => Some(ImapSettings {
                address,
                target,
                timing: self.imap_timing.or(routed).unwrap_or_default(),
            }),
            _ => None,
        };
        let tokens = Tokens::new(http.clone(), self.client, self.refresh_token, self.scope, self.on_rotate);
        if let Some((token, expires_in)) = self.access {
            tokens.seed(token, expires_in);
        }
        Ok(GmailBackend {
            imap,
            api: Api::new(http, base, tokens, self.per_minute, self.backoff),
            page: self.page_size,
            concurrency: self.concurrency,
            transfer_timeout: self.transfer_timeout,
            max_download: self.max_download,
            profile: Mutex::new(None),
            held: std::sync::Mutex::new(HashMap::new()),
        })
    }
}

/// One Gmail or Google Workspace mailbox over the Gmail API (`users/me`).
///
/// - Mailboxes are labels (see [`crate::labels`] for the mapping and for
///   what each action does to them), with a synthetic archive.
/// - `changes(None)` reads the history id first, then lists every message
///   (Spam and Trash included) newest first, a page per call, each call
///   first catching up with the history since that id; when the listing
///   ends it follows the history alone. An expired history id (HTTP 404)
///   is [`BackendError::CursorExpired`].
/// - `fetch` reads each message in `full` format, a few at a time, within
///   the quota budget.
/// - Push: an IMAP connection in IDLE on the inbox, as a wake-up signal
///   only (see [`crate::push`]), for an account granted
///   [`crate::oauth::SCOPE`]; one granted only `gmail.modify` is polled.
pub struct GmailBackend {
    api: Api,
    /// What an instant-mail stream is made from, when the account can
    /// have one.
    imap: Option<ImapSettings>,
    page: usize,
    concurrency: usize,
    transfer_timeout: Duration,
    max_download: usize,
    /// The account's address, read once per backend.
    profile: Mutex<Option<String>>,
    /// Messages of a batch that failed because of another message in it,
    /// kept for the one-by-one retry the engine makes next, so their quota
    /// is not spent twice.
    held: std::sync::Mutex<HashMap<RemoteId, FetchedMessage>>,
}

impl GmailBackend {
    /// Starts configuring the backend of the account whose refresh token is
    /// `refresh_token`, signed in through `client`.
    pub fn builder(client: GoogleClient, refresh_token: impl Into<String>) -> GmailBuilder {
        GmailBuilder {
            base: API_BASE.to_owned(),
            client,
            refresh_token: refresh_token.into(),
            access: None,
            page_size: 25,
            per_minute: DEFAULT_PER_MINUTE,
            concurrency: 4,
            timeout: Duration::from_secs(60),
            backoff: Duration::from_secs(1),
            on_rotate: None,
            scope: None,
            push_address: None,
            imap_timing: None,
            transfer_timeout: crate::outgoing::TRANSFER_TIMEOUT,
            max_download: crate::files::MAX_DOWNLOAD,
        }
    }

    /// The refresh token in use now: the one it was built with, or a newer
    /// one Google issued on a refresh.
    pub fn refresh_token(&self) -> String {
        self.api.tokens.refresh_token()
    }

    /// The scopes the grant covers, as last known: recorded with the token,
    /// then as Google's token responses name them.
    pub fn granted_scope(&self) -> Option<String> {
        self.api.tokens.scope()
    }

    /// True when the grant covers IMAP, so [`Backend::push`] can offer
    /// instant mail (given the account's address).
    pub fn grants_imap(&self) -> bool {
        self.api.tokens.grants(crate::oauth::SCOPE)
    }

    /// When the pause Google asked for (a 429's `Retry-After`, or a minute
    /// after a quota refusal) ends, if it has not yet. Until then every
    /// call fails at once with [`BackendError::RateLimited`]; the caller
    /// should not start a pass for the account before this time, even with
    /// a new backend.
    pub fn paused_until(&self) -> Option<std::time::Instant> {
        self.api.paused_until()
    }

    async fn read_profile(&self) -> BackendResult<Profile> {
        let p: Profile = self
            .api
            .get("profile", &[], cost::GET_PROFILE)
            .await
            .map_err(Failure::backend)?;
        *self.profile.lock().await = Some(p.email_address.clone());
        Ok(p)
    }

    async fn address(&self) -> BackendResult<String> {
        if let Some(a) = self.profile.lock().await.clone() {
            return Ok(a);
        }
        Ok(self.read_profile().await?.email_address)
    }

    /// One listing page. A page token Gmail no longer accepts (400 or 404:
    /// expired, or not one of its own) is [`BackendError::CursorExpired`],
    /// so the engine lists again from the top instead of retrying the same
    /// token forever.
    async fn list_page(&self, token: Option<&str>) -> BackendResult<MessageList> {
        let page = self.page.to_string();
        let mut q = vec![("maxResults", page.as_str()), ("includeSpamTrash", "true")];
        if let Some(t) = token {
            q.push(("pageToken", t));
        }
        match self.api.get("messages", &q, cost::MESSAGES_LIST).await {
            Ok(l) => Ok(l),
            Err(Failure::NotFound(_) | Failure::BadRequest(_)) if token.is_some() => Err(BackendError::CursorExpired),
            Err(e) => Err(e.backend()),
        }
    }

    /// One page of history from `pos`, reduced to upserts and removals, and
    /// where the next page starts. The bool is true when more pages follow.
    async fn replay(&self, pos: &HistoryPos) -> BackendResult<(Reduced, HistoryPos, bool)> {
        let page = self.page.to_string();
        let mut q = vec![("startHistoryId", pos.start.as_str()), ("maxResults", page.as_str())];
        if let Some(t) = &pos.token {
            q.push(("pageToken", t));
        }
        let list: HistoryList = match self.api.get("history", &q, cost::HISTORY_LIST).await {
            Ok(l) => l,
            // The sync guide: a start outside the kept history is a 404,
            // and the client must list everything again. A start id or
            // page token Gmail rejects as invalid (400) cannot be replayed
            // either; retrying it would wedge the account.
            Err(Failure::NotFound(_) | Failure::BadRequest(_)) => return Err(BackendError::CursorExpired),
            Err(e) => return Err(e.backend()),
        };
        let reduced = reduce(&list);
        Ok(match list.next_page_token.filter(|t| !t.is_empty()) {
            Some(token) => (
                reduced,
                HistoryPos {
                    start: pos.start.clone(),
                    token: Some(token),
                },
                true,
            ),
            None => (
                reduced,
                HistoryPos {
                    start: list.history_id.filter(|h| !h.is_empty()).unwrap_or_else(|| pos.start.clone()),
                    token: None,
                },
                false,
            ),
        })
    }

    /// History from `pos` until it is caught up, reduced as one: a message
    /// deleted on any page is removed. It stops early, with the bool true,
    /// after [`DRAIN_PAGES`] pages or once it holds a page's worth of
    /// messages, whichever comes first: the caller hands that back and
    /// goes on from the returned position next time.
    async fn drain(&self, pos: &HistoryPos) -> BackendResult<(Reduced, HistoryPos, bool)> {
        let mut all = Reduced::default();
        let mut pos = pos.clone();
        for _ in 0..DRAIN_PAGES {
            let (page, next, more) = self.replay(&pos).await?;
            all.merge(page);
            pos = next;
            if !more {
                return Ok((all, pos, false));
            }
            if all.upserted.len() + all.removed.len() >= self.page {
                break;
            }
        }
        Ok((all, pos, true))
    }

    /// One message, or `None` when Gmail no longer has it. `None` only ever
    /// means that `messages.get` answered 404: any failure after it (a body
    /// part that cannot be had or read) is an error, because the message
    /// exists and must not be taken for gone.
    async fn fetch_one(&self, id: &RemoteId, account: &str) -> BackendResult<Option<FetchedMessage>> {
        if let Some(m) = self.held.lock().unwrap_or_else(|e| e.into_inner()).remove(id) {
            return Ok(Some(m));
        }
        if !valid_id(id) {
            return Ok(None);
        }
        let m: Message = match self
            .api
            .get(&format!("messages/{id}"), &[("format", "full")], cost::MESSAGES_GET_FULL)
            .await
        {
            Ok(m) => m,
            Err(Failure::NotFound(_)) => return Ok(None),
            Err(e) => return Err(e.backend()),
        };
        let mut bodies = HashMap::new();
        for aid in convert::bodies_to_fetch(&m) {
            let part: PartBody = match self
                .api
                .get(&format!("messages/{id}/attachments/{aid}"), &[], cost::ATTACHMENTS_GET)
                .await
            {
                Ok(p) => p,
                // The message was there a moment ago; a body part missing
                // now (deleted between the calls, or an attachment id
                // that changed) is this fetch failing, retried later. If
                // the message is gone, the retry's `messages.get` says so.
                Err(Failure::NotFound(m)) => {
                    return Err(BackendError::Protocol(format!("message {id}: a body part is missing: {m}")));
                }
                Err(e) => return Err(e.backend()),
            };
            let bytes = crate::mime::decode_base64(part.data.as_deref().unwrap_or_default())
                .ok_or_else(|| BackendError::Protocol(format!("message {id}: a body part is not base64url")))?;
            bodies.insert(aid, bytes);
        }
        convert::message(m, &bodies, account)
            .map(Some)
            .map_err(|e| BackendError::Protocol(format!("message {id}: {e}")))
    }

    /// One `POST` on a message; 404 is the message being gone. Any other
    /// refusal (400, a 403 that is not the quota, another client error)
    /// is this one action being refused for this message, not the account
    /// failing.
    async fn on_message(&self, id: &RemoteId, verb: &str, body: Option<Value>, units: u32) -> BackendResult<()> {
        match self
            .api
            .post::<Value>(&format!("messages/{id}/{verb}"), body, units)
            .await
        {
            Ok(_) => Ok(()),
            Err(Failure::NotFound(_)) => Err(BackendError::NotFound(id.clone())),
            Err(Failure::BadRequest(m) | Failure::Forbidden(m) | Failure::Refused(m)) => Err(BackendError::Refused(m)),
            Err(Failure::TooLarge(m)) => Err(BackendError::Protocol(m)),
            Err(Failure::Backend(e)) => Err(e),
        }
    }
}

/// Gmail ids are hexadecimal; anything else cannot name a message and is
/// never put into a URL.
pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// A page of history as the contract wants it.
#[derive(Debug, Default, PartialEq, Eq)]
struct Reduced {
    upserted: Vec<RemoteId>,
    removed: Vec<RemoteId>,
}

impl Reduced {
    /// Adds a later page: its deletions also cancel earlier upserts.
    fn merge(&mut self, later: Reduced) {
        let gone: HashSet<&str> = later.removed.iter().map(String::as_str).collect();
        self.upserted.retain(|id| !gone.contains(id.as_str()));
        let mut known: HashSet<String> = self.upserted.iter().chain(&self.removed).cloned().collect();
        for id in later.upserted {
            if known.insert(id.clone()) {
                self.upserted.push(id);
            }
        }
        for id in later.removed {
            if !self.removed.contains(&id) {
                self.removed.push(id);
            }
        }
    }
}

/// Reduces history records to the messages to fetch again and the messages
/// that are gone. Message ids are never reused, so a deletion is final: a
/// message deleted anywhere on the page is removed, whatever else the page
/// says about it (added before, labels changed after). Every other message
/// named is fetched again; one that no longer exists by then is simply not
/// returned by the fetch.
fn reduce(list: &HistoryList) -> Reduced {
    let deleted: HashSet<&str> = list
        .history
        .iter()
        .flat_map(|h| &h.messages_deleted)
        .map(|c| c.message.id.as_str())
        .collect();
    let mut seen = HashSet::new();
    let mut out = Reduced::default();
    for h in &list.history {
        let named = h
            .messages
            .iter()
            .chain(h.messages_added.iter().map(|c| &c.message))
            .chain(h.labels_added.iter().map(|c| &c.message))
            .chain(h.labels_removed.iter().map(|c| &c.message))
            .chain(h.messages_deleted.iter().map(|c| &c.message));
        for m in named {
            if !seen.insert(m.id.as_str()) {
                continue;
            }
            if deleted.contains(m.id.as_str()) {
                out.removed.push(m.id.clone());
            } else {
                out.upserted.push(m.id.clone());
            }
        }
    }
    out
}

impl Backend for GmailBackend {
    /// The labels as mailboxes (one `labels.list`), with the synthetic
    /// archive. Nothing is created on the server.
    async fn mailboxes(&self) -> BackendResult<Vec<Mailbox>> {
        let list: LabelList = self
            .api
            .get("labels", &[], cost::LABELS_LIST)
            .await
            .map_err(Failure::backend)?;
        Ok(labels::mailboxes(&list.labels))
    }

    /// See [`GmailBackend`]. The listing's ids come as
    /// [`Changes::listed`] and the history's as `upserted`. Each listing call
    /// first catches up with the history since the listing began, so mail
    /// that arrives while a long first sync runs shows up within a page,
    /// and the history id the feed stands on is never older than one page
    /// (Google keeps history "at least a week", sometimes only hours).
    ///
    /// Google does not document whether a page token is a position or an
    /// offset. If it is an offset, a message deleted above it shifts every
    /// later page up and the next page would skip one. So when the history
    /// reports `d` deletions since the last page, the listing steps back
    /// `ceil(d / page) + 1` pages (the extra one for a deletion that landed
    /// between the history read and the page read) and lists them again;
    /// beyond [`STEP_BACK`] pages it starts again from the top. Pages read
    /// twice cost a list call each, never a fetch: their messages are
    /// `listed`, and the caller fetches only those it does not hold.
    ///
    /// No step back can follow the last listing page, so a deletion that
    /// lands while that page is read can still shift a message past it
    /// (Gmail empties Trash and Spam daily); the engine closes that gap by
    /// checking the finished listing against an id-only one.
    ///
    /// One call hands back a listing page and at most about a page of
    /// history (see [`DRAIN_PAGES`]), so fetching it fits a pull budget.
    /// A page token Gmail rejects is [`BackendError::CursorExpired`].
    async fn changes(&self, since: Option<&Cursor>) -> BackendResult<Changes> {
        let Some(cursor) = since else {
            // The history id is read before the first page: everything that
            // changes from here on is in the history replayed afterwards.
            let profile = self.read_profile().await?;
            let list = self.list_page(None).await?;
            let history = HistoryPos {
                start: profile.history_id,
                token: None,
            };
            let phase = match list.next_page_token.filter(|t| !t.is_empty()) {
                Some(token) => Phase::List {
                    token,
                    back: vec![String::new()],
                    deleted: 0,
                },
                None => Phase::History,
            };
            return Ok(Changes {
                upserted: Vec::new(),
                listed: dedup(list.messages.into_iter().map(|m| m.id)),
                removed: Vec::new(),
                cursor: Position::new(&profile.email_address, history, phase).encode(),
                // At least one history call follows, even after a one-page
                // listing.
                has_more: true,
            });
        };
        let account = self.address().await?;
        let pos = Position::decode(cursor)
            .filter(|p| p.account.eq_ignore_ascii_case(&account))
            .ok_or(BackendError::CursorExpired)?;
        match pos.phase {
            Phase::History => {
                let (replayed, history, more) = self.replay(&pos.history).await?;
                Ok(Changes {
                    upserted: replayed.upserted,
                    listed: Vec::new(),
                    removed: replayed.removed,
                    cursor: Position::new(&account, history, Phase::History).encode(),
                    has_more: more,
                })
            }
            Phase::List {
                token,
                mut back,
                deleted: earlier,
            } => {
                let (replayed, history, capped) = self.drain(&pos.history).await?;
                if capped {
                    // Not caught up: the listing waits for the history, and
                    // the deletions seen so far are kept for its step back.
                    let deleted = earlier.saturating_add(replayed.removed.len());
                    return Ok(Changes {
                        upserted: replayed.upserted,
                        listed: Vec::new(),
                        removed: replayed.removed,
                        cursor: Position::new(&account, history, Phase::List { token, back, deleted }).encode(),
                        has_more: true,
                    });
                }
                let deleted = earlier.saturating_add(replayed.removed.len());
                let read: Option<String> = if deleted == 0 {
                    Some(token)
                } else {
                    let step = deleted.div_ceil(self.page) + 1;
                    if step <= back.len() {
                        let at = back.len() - step;
                        let t = back[at].clone();
                        back.truncate(at);
                        Some(t).filter(|t| !t.is_empty())
                    } else {
                        back.clear();
                        None
                    }
                };
                let list = self.list_page(read.as_deref()).await?;
                back.push(read.unwrap_or_default());
                if back.len() > STEP_BACK {
                    back.remove(0);
                }
                let removed: HashSet<&str> = replayed.removed.iter().map(String::as_str).collect();
                let upserted: HashSet<&str> = replayed.upserted.iter().map(String::as_str).collect();
                let listed = dedup(
                    list.messages
                        .into_iter()
                        .map(|m| m.id)
                        .filter(|id| !removed.contains(id.as_str()) && !upserted.contains(id.as_str())),
                );
                let phase = match list.next_page_token.filter(|t| !t.is_empty()) {
                    Some(token) => Phase::List { token, back, deleted: 0 },
                    None => Phase::History,
                };
                Ok(Changes {
                    upserted: replayed.upserted,
                    listed,
                    removed: replayed.removed,
                    cursor: Position::new(&account, history, phase).encode(),
                    has_more: true,
                })
            }
        }
    }

    /// Fetches up to [`GmailBuilder::concurrency`] messages at once, each
    /// paying its quota first. A message `messages.get` answers 404 for is
    /// left out; any other failure, a body part that is missing or
    /// unreadable included, fails the call, as the contract asks (the engine then
    /// retries one by one, and the messages already read are handed over
    /// from memory instead of being read again).
    async fn fetch(&self, ids: &[RemoteId]) -> BackendResult<Vec<FetchedMessage>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        if ids.len() > 1 {
            self.held.lock().unwrap_or_else(|e| e.into_inner()).clear();
        }
        let account = self.address().await?;
        // Collected first: a closure inside the awaited iterator would make
        // the future not `Send`.
        let pending: Vec<_> = ids.iter().map(|id| self.fetch_one(id, &account)).collect();
        let results = doormat_net::join_bounded(pending, self.concurrency).await;
        let mut out = Vec::with_capacity(ids.len());
        let mut failure = None;
        for r in results {
            match r {
                Ok(Some(m)) => out.push(m),
                Ok(None) => {}
                Err(e) => {
                    failure.get_or_insert(e);
                }
            }
        }
        match failure {
            None => Ok(out),
            Some(e) => {
                if matches!(e, BackendError::Protocol(_)) && ids.len() > 1 {
                    let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
                    held.extend(out.into_iter().map(|m| (m.remote_id.clone(), m)));
                }
                Err(e)
            }
        }
    }

    /// See [`crate::labels`] for what each action sends.
    async fn apply(&self, id: &RemoteId, action: &Action) -> BackendResult<()> {
        if !valid_id(id) {
            return Err(BackendError::NotFound(id.clone()));
        }
        let plan = labels::plan(action);
        if plan.trash {
            self.on_message(id, "trash", None, cost::MESSAGES_TRASH).await?;
        }
        if plan.untrash {
            match self.on_message(id, "untrash", None, cost::MESSAGES_UNTRASH).await {
                // Not in Trash: nothing to undo, and the modify below still
                // goes.
                Ok(()) | Err(BackendError::Refused(_)) => {}
                Err(e) => return Err(e),
            }
        }
        if !plan.add.is_empty() || !plan.remove.is_empty() {
            let body = json!({ "addLabelIds": plan.add, "removeLabelIds": plan.remove });
            self.on_message(id, "modify", Some(body), cost::MESSAGES_MODIFY).await?;
        }
        Ok(())
    }

    /// The address `users.getProfile` names.
    async fn account_address(&self) -> BackendResult<Option<String>> {
        Ok(Some(self.address().await?))
    }

    /// `messages.send` through the upload address, with the `threadId`
    /// for a reply (see [`crate::outgoing`]). Gmail files the copy under
    /// `SENT`. A refusal is [`BackendError::Refused`]; a server error, a
    /// timeout or a lost answer is [`BackendError::Network`] (or
    /// `Protocol` for an answer that cannot be read): the message may have
    /// gone, so it is never sent again here.
    async fn send(&self, message: &Outgoing) -> BackendResult<RemoteId> {
        crate::outgoing::send(&self.api, message, self.transfer_timeout).await
    }

    /// `messages.list` with `q=rfc822msgid:<id>` among sent mail, Spam and
    /// Trash included.
    async fn find_sent(&self, message_id: &str) -> BackendResult<Option<RemoteId>> {
        crate::outgoing::find_sent(&self.api, message_id).await
    }

    /// `messages.attachments.get` by the stored reference, finding the
    /// part again by its part id when Gmail refuses the attachment id (see
    /// [`crate::files`]).
    async fn download(&self, message: &RemoteId, remote_ref: &str) -> BackendResult<Vec<u8>> {
        crate::files::download(&self.api, message, remote_ref, self.max_download, self.transfer_timeout).await
    }

    /// The verified `sendAs` addresses: the primary one and accepted
    /// aliases.
    async fn identities(&self) -> BackendResult<Vec<Identity>> {
        crate::outgoing::identities(&self.api).await
    }

    /// An IMAP IDLE stream on the inbox (see [`crate::push`]), when the
    /// grant covers IMAP and the address is known; else `None`, and the
    /// account is polled. Its token state is shared with this backend; it
    /// has its own HTTP client for refreshing it on its own runtime.
    fn push(&self) -> Option<Box<dyn PushStream>> {
        let imap = self.imap.as_ref()?;
        if !self.grants_imap() {
            return None;
        }
        let http = doormat_net::client_builder()
            .timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .ok()?;
        Some(Box::new(GmailPush::new(self.api.tokens.with_http(http), imap.clone())))
    }
}

/// Ids in their first order, each once.
fn dedup(ids: impl IntoIterator<Item = RemoteId>) -> Vec<RemoteId> {
    let mut seen = HashSet::new();
    ids.into_iter().filter(|id| seen.insert(id.clone())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn history(json: &str) -> HistoryList {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn history_reduces_to_upserts_and_final_deletions() {
        let h = history(
            r#"{"historyId":"90","history":[
                {"id":"81","messages":[{"id":"a"}],"messagesAdded":[{"message":{"id":"a","labelIds":["INBOX"]}}]},
                {"id":"82","labelsAdded":[{"message":{"id":"b"},"labelIds":["STARRED"]}]},
                {"id":"83","messagesAdded":[{"message":{"id":"c"}}]},
                {"id":"84","messagesDeleted":[{"message":{"id":"c"}}]},
                {"id":"85","labelsRemoved":[{"message":{"id":"c"},"labelIds":["INBOX"]}]},
                {"id":"86","messagesDeleted":[{"message":{"id":"gone-before"}}]},
                {"id":"87","labelsRemoved":[{"message":{"id":"a"},"labelIds":["UNREAD"]}]}
            ]}"#,
        );
        assert_eq!(
            reduce(&h),
            Reduced {
                upserted: vec!["a".into(), "b".into()],
                removed: vec!["c".into(), "gone-before".into()],
            }
        );
        assert_eq!(reduce(&history(r#"{"historyId":"90"}"#)), Reduced::default());
    }

    #[test]
    fn ids_that_cannot_be_gmail_ids_never_reach_a_url() {
        assert!(valid_id("18c1f2a3b4d5e6f7"));
        for bad in ["", "../profile", "a/b", "a?b", "a b", "a%2Fb"] {
            assert!(!valid_id(bad), "{bad}");
        }
    }

    #[test]
    fn bad_api_addresses_are_configuration_errors() {
        let client = GoogleClient {
            client_id: "c".into(),
            project_id: None,
            client_secret: None,
            auth_uri: crate::auth::AUTH_URI.into(),
            token_uri: crate::auth::TOKEN_URI.into(),
        };
        for url in [
            "",
            "gmail.googleapis.com",
            "ftp://x",
            "https://",
            "http://gmail.googleapis.com/",
            "https://gmail.evil.example/",
        ] {
            assert!(
                matches!(GmailBackend::builder(client.clone(), "r").api_base(url).build(), Err(BackendError::Config(_))),
                "{url}"
            );
        }
    }
}
