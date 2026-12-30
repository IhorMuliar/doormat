//! [`doormat_model::Backend`] over Microsoft Graph.
//!
//! - Mailboxes are folders, with the roles their `wellKnownName` gives them
//!   (see [`crate::folders`]); an archive folder is created when there is
//!   none, because the trait promises one.
//! - `changes` walks every folder's delta feed (`/me/mailFolders/{id}/messages/delta`),
//!   a page per folder per call, and reports removals as `@removed` entries
//!   name them. An expired link is [`BackendError::CursorExpired`].
//! - `fetch` reads one message at a time, its attachments listed with it and
//!   their bytes left for `download`.
//! - There is no push: the token is a Graph one, so no IMAP connection can be
//!   made with it, and a webhook would need a public address. Every request
//!   carries `Prefer: IdType="ImmutableId"`, so an id survives a move.

use std::collections::HashSet;
use std::time::Duration;

use doormat_model::{
    Action, Backend, BackendError, BackendResult, Changes, Cursor, FetchedMessage, Identity, Mailbox, Outgoing, RemoteId,
    Role,
};
use serde_json::{Value, json};

use crate::auth::{MsClient, RotationHook, Tokens};
use crate::client::{Api, Failure};
use crate::convert;
use crate::cursor::State;
use crate::endpoints;
use crate::folders::{self, Folders};

/// The Graph API's address.
pub const API_BASE: &str = endpoints::API;

/// Delta pages read by one `changes` call before it hands back. Graph caps a
/// page at about ten items, so this is the listing's real budget: a few
/// hundred messages a call, and the rest on the next one.
const PAGES_PER_CALL: usize = 30;

/// What a message fetch asks for; headers included, since the junk list
/// reads them.
const SELECT: &str = "id,conversationId,parentFolderId,isRead,flag,receivedDateTime,sentDateTime,internetMessageId,subject,from,toRecipients,ccRecipients,replyTo,body,hasAttachments,internetMessageHeaders";

/// Settings for one account. Built with [`MsBackend::builder`].
pub struct MsBuilder {
    base: String,
    client: MsClient,
    refresh_token: String,
    access: Option<(String, u64)>,
    page_size: usize,
    timeout: Duration,
    backoff: Duration,
    on_rotate: Option<RotationHook>,
    transfer_timeout: Duration,
    max_download: usize,
}

impl std::fmt::Debug for MsBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MsBuilder")
            .field("base", &self.base)
            .field("client", &self.client)
            .field("page_size", &self.page_size)
            .finish_non_exhaustive()
    }
}

impl MsBuilder {
    /// The API's address (default [`API_BASE`]); a loopback one only in
    /// tests.
    pub fn api_base(mut self, base: impl Into<String>) -> Self {
        self.base = base.into();
        self
    }

    /// Messages per delta page (default 50, at most 500).
    pub fn page_size(mut self, n: usize) -> Self {
        self.page_size = n.clamp(1, 500);
        self
    }

    /// Timeout for one request, body included (default 60 s).
    pub fn timeout(mut self, t: Duration) -> Self {
        self.timeout = t;
        self
    }

    /// The first wait of the retry backoff (default 1 s).
    pub fn backoff(mut self, t: Duration) -> Self {
        self.backoff = t;
        self
    }

    /// A known access token and its lifetime, from a sign-in just made.
    pub fn access_token(mut self, token: impl Into<String>, expires_in: u64) -> Self {
        self.access = Some((token.into(), expires_in));
        self
    }

    /// Called when Microsoft issues a new refresh token, so it can be stored
    /// in place of the old one.
    pub fn on_new_refresh_token(mut self, hook: RotationHook) -> Self {
        self.on_rotate = Some(hook);
        self
    }

    /// Timeout for one download (default 5 minutes). For tests.
    #[doc(hidden)]
    pub fn transfer_timeout(mut self, t: Duration) -> Self {
        self.transfer_timeout = t;
        self
    }

    /// The largest file [`Backend::download`] returns.
    pub fn max_download(mut self, bytes: usize) -> Self {
        self.max_download = bytes;
        self
    }

    /// Builds the backend. No network traffic happens until the first call.
    pub fn build(self) -> BackendResult<MsBackend> {
        let mut base = endpoints::checked(&self.base, endpoints::Endpoint::Api, "the Graph API address")?;
        if !base.path().ends_with('/') {
            base.set_path(&format!("{}/", base.path()));
        }
        let http = doormat_net::client_builder()
            .timeout(self.timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| BackendError::Protocol(format!("cannot build the HTTP client: {e}")))?;
        let tokens = Tokens::new(http.clone(), self.client, self.refresh_token, self.on_rotate);
        if let Some((token, expires_in)) = self.access {
            tokens.seed(token, expires_in);
        }
        Ok(MsBackend {
            api: Api::new(http, base, tokens, self.backoff),
            page: self.page_size,
            transfer_timeout: self.transfer_timeout,
            max_download: self.max_download,
            folders: tokio::sync::Mutex::new(None),
            address: tokio::sync::Mutex::new(None),
        })
    }
}

/// One Exchange Online mailbox over Graph.
pub struct MsBackend {
    api: Api,
    page: usize,
    transfer_timeout: Duration,
    max_download: usize,
    /// The folder ids, read once per backend.
    folders: tokio::sync::Mutex<Option<Folders>>,
    /// The account's address, read once per backend.
    address: tokio::sync::Mutex<Option<String>>,
}

impl MsBackend {
    pub fn builder(client: MsClient, refresh_token: impl Into<String>) -> MsBuilder {
        MsBuilder {
            base: API_BASE.to_owned(),
            client,
            refresh_token: refresh_token.into(),
            access: None,
            page_size: 50,
            timeout: Duration::from_secs(60),
            backoff: Duration::from_secs(1),
            on_rotate: None,
            transfer_timeout: Duration::from_secs(300),
            max_download: crate::outgoing::MAX_DOWNLOAD,
        }
    }

    /// The refresh token in use now, which Microsoft may have replaced.
    pub fn refresh_token(&self) -> String {
        self.api.refresh_token()
    }

    /// The tenant the account signs in to.
    pub fn tenant(&self) -> &str {
        self.api.tenant()
    }

    /// Once: every folder with its role, created if the mailbox has none.
    async fn folders(&self) -> BackendResult<Folders> {
        let mut slot = self.folders.lock().await;
        if let Some(f) = slot.as_ref() {
            return Ok(Folders {
                inbox: f.inbox.clone(),
                archive: f.archive.clone(),
                junk: f.junk.clone(),
                trash: f.trash.clone(),
                sent: f.sent.clone(),
                drafts: f.drafts.clone(),
            });
        }
        let mut read = self.api.folders().await?;
        if read.archive.is_none() {
            // The trait promises an archive: make one.
            let created = self
                .api
                .post("me/mailFolders", &json!({"displayName": "Archive"}))
                .await
                .map_err(|f| f.backend())?;
            read.archive = created.get("id").and_then(|i| i.as_str()).map(str::to_owned);
        }
        *slot = Some(Folders {
            inbox: read.inbox.clone(),
            archive: read.archive.clone(),
            junk: read.junk.clone(),
            trash: read.trash.clone(),
            sent: read.sent.clone(),
            drafts: read.drafts.clone(),
        });
        Ok(read)
    }

    async fn address(&self) -> BackendResult<String> {
        let mut slot = self.address.lock().await;
        if let Some(a) = slot.as_ref() {
            return Ok(a.clone());
        }
        let me = self.api.get("me?$select=mail").await.map_err(|f| f.backend())?;
        let a = me
            .get("mail")
            .and_then(|m| m.as_str())
            .filter(|m| !m.is_empty())
            .ok_or_else(|| BackendError::Protocol("the account has no mail address".into()))?
            .to_owned();
        *slot = Some(a.clone());
        Ok(a)
    }

    /// Every folder's delta address, seeding the walk when the cursor has
    /// none.
    async fn state(&self, since: Option<&Cursor>) -> BackendResult<State> {
        match since {
            Some(c) => State::parse(c),
            None => {
                let f = self.folders().await?;
                let order = [f.inbox, f.archive, f.junk, f.trash, f.sent, f.drafts]
                    .into_iter()
                    .flatten()
                    .collect();
                Ok(State::seed(order))
            }
        }
    }
}

impl Backend for MsBackend {
    async fn mailboxes(&self) -> BackendResult<Vec<Mailbox>> {
        let f = self.folders().await?;
        let mut out = Vec::new();
        let named = [
            (f.inbox.as_deref(), Role::Inbox, "Inbox"),
            (f.archive.as_deref(), Role::Archive, "Archive"),
            (f.junk.as_deref(), Role::Junk, "Junk Email"),
            (f.trash.as_deref(), Role::Trash, "Deleted Items"),
            (f.sent.as_deref(), Role::Sent, "Sent Items"),
            (f.drafts.as_deref(), Role::Drafts, "Drafts"),
        ];
        for (id, role, name) in named {
            if let Some(id) = id {
                out.push(Mailbox {
                    remote_id: id.to_owned(),
                    name: name.to_owned(),
                    role,
                });
            }
        }
        Ok(out)
    }

    async fn changes(&self, since: Option<&Cursor>) -> BackendResult<Changes> {
        let mut state = self.state(since).await?;
        let mut upserted: Vec<RemoteId> = Vec::new();
        let mut removed: Vec<RemoteId> = Vec::new();
        let mut seen: HashSet<RemoteId> = HashSet::new();
        let mut walked = 0;
        let order = state.order.clone();
        'folders: for folder in order {
            loop {
                if walked >= PAGES_PER_CALL {
                    break 'folders;
                }
                let listing = state.listing.contains(&folder);
                let address = match state.address(&folder) {
                    Some(address) => address.to_owned(),
                    None if listing => {
                        format!("me/mailFolders/{folder}/messages?$top={}&$select=id", self.page)
                    }
                    None => {
                        // Nothing has been listed for it yet: start now.
                        state.listing.insert(folder.clone());
                        continue;
                    }
                };
                walked += 1;
                let page = self.api.get(&address).await.map_err(|f| match f {
                    Failure::NotFound(_) | Failure::BadRequest(_) => BackendError::CursorExpired,
                    f => f.backend(),
                })?;
                for item in page.get("value").and_then(|v| v.as_array()).into_iter().flatten() {
                    let Some(id) = item.get("id").and_then(|i| i.as_str()) else {
                        continue;
                    };
                    if !seen.insert(id.to_owned()) {
                        continue;
                    }
                    if item.get("@removed").is_some() {
                        removed.push(id.to_owned());
                    } else {
                        upserted.push(id.to_owned());
                    }
                }
                let next = page.get("@odata.nextLink").and_then(|v| v.as_str()).filter(|l| !l.is_empty());
                let link = page.get("@odata.deltaLink").and_then(|v| v.as_str()).filter(|l| !l.is_empty());
                if listing {
                    // A listing page only pages; its end hands the folder to
                    // its delta, and the next turn starts that.
                    match next {
                        Some(next) => state.next.insert(folder.clone(), next.to_owned()),
                        None => {
                            // The listing is over: from here the folder is
                            // followed by its delta.
                            state.listing.remove(&folder);
                            state.next.insert(
                                folder.clone(),
                                format!("me/mailFolders/{folder}/messages/delta?$top={}&$select=id", self.page),
                            );
                            continue;
                        }
                    };
                    continue;
                }
                if state.advance(&folder, next, link).is_err() {
                    // A delta page always carries one of the two; keep the
                    // address so the next call can ask again.
                    state.next.insert(folder.clone(), address);
                    continue 'folders;
                }
                if next.is_none() {
                    continue 'folders;
                }
            }
        }
        state.seeded = state.listing.is_empty() && state.order.iter().all(|f| state.links.contains_key(f));
        let has_more = !state.seeded;
        // A move shows as `@removed` in the folder it left and as an add in
        // the one it entered, often in the same pass. The add wins: the id
        // is fetched again (now in its new folder) rather than dropped.
        let present: HashSet<&RemoteId> = upserted.iter().collect();
        removed.retain(|id| !present.contains(id));
        Ok(Changes {
            upserted,
            listed: Vec::new(),
            removed,
            cursor: state.to_cursor(),
            has_more,
        })
    }

    async fn fetch(&self, ids: &[RemoteId]) -> BackendResult<Vec<FetchedMessage>> {
        let account = self.address().await?;
        let mut out = Vec::new();
        for id in ids {
            if !convert::valid_id(id) {
                continue;
            }
            let path = format!("me/messages/{id}?$select={SELECT}&$expand=attachments($select=id,name,contentType,size,isInline)");
            match self.api.get(&path).await {
                Ok(v) => {
                    let m = convert::message(&v, &account).map_err(BackendError::Protocol)?;
                    out.push(m);
                }
                // Gone between the listing and now: left out.
                Err(Failure::NotFound(_)) => {}
                Err(f) => return Err(f.backend()),
            }
        }
        Ok(out)
    }

    async fn apply(&self, id: &RemoteId, action: &Action) -> BackendResult<()> {
        if !convert::valid_id(id) {
            return Err(BackendError::NotFound(id.clone()));
        }
        let plan = folders::plan(action);
        if let Some(role) = plan.move_to {
            let f = self.folders().await?;
            let destination = f.id(role)?;
            if plan.report_junk {
                // Outlook's own junk report, moving it as it goes.
                let body = json!({"reportAction": "junk", "isMessageMoveRequested": true});
                match self.api.post(&format!("me/messages/{id}/reportMessage"), &body).await {
                    Ok(_) => {}
                    // Already in Junk, or the report is refused: the move
                    // below still puts it away.
                    Err(Failure::BadRequest(_)) => {}
                    Err(f) => return Err(f.backend()),
                }
            }
            let body = json!({"destinationId": destination});
            match self.api.post(&format!("me/messages/{id}/move"), &body).await {
                Ok(_) => {}
                // Already there: Graph answers 400 for a move to the same
                // folder on some mailboxes. Not a failure of the action.
                Err(Failure::BadRequest(m)) if m.contains("ErrorItemNotFound") || m.contains("same folder") => {}
                Err(f) => return Err(f.backend()),
            }
        }
        let mut patch = serde_json::Map::new();
        if let Some(seen) = plan.seen {
            patch.insert("isRead".into(), Value::Bool(seen));
        }
        if let Some(flagged) = plan.flagged {
            patch.insert(
                "flag".into(),
                json!({"flagStatus": if flagged { "flagged" } else { "notFlagged" }}),
            );
        }
        if !patch.is_empty() {
            self.api
                .patch(&format!("me/messages/{id}"), &Value::Object(patch))
                .await
                .map_err(|f| f.backend())?;
        }
        Ok(())
    }

    async fn account_address(&self) -> BackendResult<Option<String>> {
        Ok(Some(self.address().await?))
    }

    async fn send(&self, message: &Outgoing) -> BackendResult<RemoteId> {
        crate::outgoing::send(&self.api, message).await
    }

    async fn find_sent(&self, message_id: &str) -> BackendResult<Option<RemoteId>> {
        crate::outgoing::find_sent(&self.api, message_id).await
    }

    async fn download(&self, message: &RemoteId, remote_ref: &str) -> BackendResult<Vec<u8>> {
        crate::outgoing::download(&self.api, message, remote_ref, self.max_download, self.transfer_timeout).await
    }

    async fn identities(&self) -> BackendResult<Vec<Identity>> {
        crate::outgoing::identities(&self.api).await
    }

    /// None: no push. The token is a Graph one, so no IMAP IDLE can be
    /// opened with it, and a webhook needs a public address the Mac does not
    /// have. The sync's timer is the only trigger.
    fn push(&self) -> Option<Box<dyn doormat_model::PushStream>> {
        None
    }
}
