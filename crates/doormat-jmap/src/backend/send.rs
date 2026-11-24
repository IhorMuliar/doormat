//! Sending (RFC 8621 sections 6 and 7): identities, the submission, and
//! finding a sent message again by its `Message-ID`.
//!
//! A send is done the standard way, in three steps. The message is
//! uploaded as a blob. One request then imports it into the Drafts mailbox
//! with `$draft` and `$seen`, and creates an `EmailSubmission` for it whose
//! `onSuccessUpdateEmail` moves it from Drafts to Sent and clears `$draft`
//! (Stalwart 0.16 applies it in the same request, and answers with an
//! implicit `Email/set` under the submission's call id). So a copy in Sent
//! is always one the server submitted; a copy left in Drafts proves
//! nothing.
//!
//! How a failure is reported (see `Backend::send`):
//!
//! - Before the request that imports and submits is written (the session,
//!   the identities, the upload, no connection made): [`BackendError::NotSent`],
//!   or `Auth`, `Config`, `RateLimited`, which say the same. A blob the
//!   server reads and will not take (a 4xx to the upload) is `Refused`.
//! - That request turned away as a whole with a 4xx: `Refused` (or `Auth`,
//!   `RateLimited`): it ran none of its calls.
//! - From that request on, an answer that is lost, cut off or a server
//!   error means the server may have queued the mail:
//!   [`BackendError::Network`], and the caller asks
//!   [`find_sent`](JmapBackend::find_sent_message) instead of sending again.
//! - Only an answer in which the server says it did not submit is
//!   `Refused`; then the Drafts copy is destroyed, and the answer to the
//!   destroy is checked, so a leftover is reported, never assumed gone.
//!
//! `find_sent` counts a copy only when it is in Sent or has an
//! `EmailSubmission`. A Drafts copy that was submitted but not moved is
//! moved to Sent and counted; one with no submission is a leftover of an
//! attempt that never submitted, and is destroyed.
//!
//! **Which identity.** Stalwart 0.16 accepts a submission only when its
//! envelope `mailFrom` equals the identity's email exactly (`forbiddenFrom`
//! otherwise, in the JMAP layer, whatever the MTA's `mustMatchSender`
//! says), and an identity can only be made for one of the account's own
//! addresses. The `From` header is not checked. So mail from an address
//! with no identity of its own (any name on the owner's domain, which the
//! catch-all receives) goes with the header as written and an envelope
//! from an identity at the same domain, which keeps SPF and Stalwart's
//! DKIM signature (it signs for the envelope domain) aligned with `From`.
//! A wildcard identity (`*@domain`, which Stalwart lists for a `*` alias)
//! is tried first with the address itself, as RFC 8621 servers that
//! support wildcards expect; Stalwart refuses that with `forbiddenFrom`,
//! and the submission is made again from the fallback identity.

use std::collections::HashSet;

use doormat_model::{Address, Backend, BackendError, BackendResult, Identity, Outgoing, RemoteId};
use serde_json::{Value, json};

use super::JmapBackend;
use crate::client::{Failed, Responses};
use crate::protocol::{
    CORE, GetResponse, IdentityWire, MAIL, MethodError, QueryResponse, SUBMISSION, SetError,
    SetResponse, SubmissionWire,
};

const USING: &[&str] = &[CORE, MAIL, SUBMISSION];

/// How many of the newest messages in Sent `find_sent` reads when the
/// server's header search finds nothing. Stalwart 0.16 does not index
/// headers for search unless `indexEmailFields` lists `headers` (it does
/// not by default), so its `header` filter matches nothing at all.
const SCAN: usize = 256;

/// How many of the newest messages in Drafts `find_sent` reads, for a copy
/// submitted but not moved, or a leftover to clean up.
const DRAFT_SCAN: usize = 64;

/// An identity and the envelope sender to use with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct From {
    pub identity: String,
    pub mail_from: String,
}

/// The identity to submit with, and the one to fall back on when the
/// server refuses the first with `forbiddenFrom`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Plan {
    pub first: From,
    pub fallback: Option<From>,
}

/// Picks the identity for envelope sender `mail_from` (see the module
/// docs). `username` is the session's, the account's own address.
pub(super) fn plan(identities: &[IdentityWire], mail_from: &str, username: &str) -> Option<Plan> {
    let domain = domain_of(mail_from)?;
    if let Some(exact) = identities
        .iter()
        .find(|i| i.email.eq_ignore_ascii_case(mail_from))
    {
        return Some(Plan {
            first: From {
                identity: exact.id.clone(),
                mail_from: mail_from.to_owned(),
            },
            fallback: None,
        });
    }
    let plain = || identities.iter().filter(|i| !i.email.starts_with('*'));
    let own = |i: &&IdentityWire| i.email.eq_ignore_ascii_case(username);
    let same_domain =
        |i: &&IdentityWire| domain_of(&i.email).is_some_and(|d| d.eq_ignore_ascii_case(domain));
    let resolved = plain()
        .filter(same_domain)
        .find(own)
        .or_else(|| plain().find(same_domain))
        .or_else(|| plain().find(own))
        .or_else(|| plain().next())
        .map(|i| From {
            identity: i.id.clone(),
            mail_from: i.email.clone(),
        });
    let wildcard = identities
        .iter()
        .find(|i| i.email.eq_ignore_ascii_case(&format!("*@{domain}")));
    match wildcard {
        Some(w) => Some(Plan {
            first: From {
                identity: w.id.clone(),
                mail_from: mail_from.to_owned(),
            },
            fallback: resolved,
        }),
        None => resolved.map(|first| Plan {
            first,
            fallback: None,
        }),
    }
}

fn domain_of(address: &str) -> Option<&str> {
    address
        .rsplit_once('@')
        .map(|(_, d)| d)
        .filter(|d| !d.is_empty())
}

/// A failure before the request that imports and submits was written:
/// nothing can have been sent. Kinds that already say so stay.
fn before(e: BackendError) -> BackendError {
    match e {
        BackendError::Auth(_)
        | BackendError::Config(_)
        | BackendError::Refused(_)
        | BackendError::RateLimited
        | BackendError::NotSent(_) => e,
        other => BackendError::NotSent(other.to_string()),
    }
}

/// The request was turned away as a whole with a 4xx: it ran nothing.
fn rejected(e: BackendError) -> BackendError {
    match e {
        BackendError::Auth(_)
        | BackendError::Config(_)
        | BackendError::Refused(_)
        | BackendError::RateLimited => e,
        other => BackendError::Refused(format!("the server turned the request away: {other}")),
    }
}

/// A request that imports or submits failed.
fn failed(f: Failed) -> BackendError {
    match f {
        Failed::NotRun(e) => before(e),
        Failed::Rejected(e) => rejected(e),
        Failed::Unknown(e) => unknown(e),
    }
}

/// The outcome of a submission is not known.
fn unknown(e: impl std::fmt::Display) -> BackendError {
    BackendError::Network(format!("the server may have sent it: {e}"))
}

/// A method error that may come after the server already acted.
fn server_side(e: &MethodError) -> bool {
    matches!(
        e.kind.as_str(),
        "serverFail" | "serverUnavailable" | "serverPartialFail"
    )
}

fn describe(e: &SetError) -> String {
    match &e.description {
        Some(d) => format!("{}: {d}", e.kind),
        None => e.kind.clone(),
    }
}

fn describe_method(e: &MethodError) -> String {
    match &e.description {
        Some(d) => format!("{}: {d}", e.kind),
        None => e.kind.clone(),
    }
}

/// The two mailboxes a send goes through.
#[derive(Debug, Clone)]
struct Boxes {
    drafts: String,
    sent: String,
}

impl Boxes {
    /// The patch that files a submitted copy: out of Drafts, into Sent,
    /// `$draft` cleared, `$seen` set.
    fn file_in_sent(&self) -> Value {
        json!({
            format!("mailboxIds/{}", self.drafts): null,
            format!("mailboxIds/{}", self.sent): true,
            "keywords/$draft": null,
            "keywords/$seen": true,
        })
    }
}

/// What one import-and-submit (or submit) request came to.
enum Step {
    /// Submitted as `email`; `filed` when the server also moved it to Sent.
    Sent { email: String, filed: bool },
    /// Not imported, so not submitted either.
    NotImported(SetError),
    /// Imported as `email`, and the server said it did not submit it.
    Refused {
        email: String,
        why: String,
        forbidden_from: bool,
    },
    /// Imported as `email`; the submission's request was never written.
    NotSubmitted { email: String, why: BackendError },
}

impl JmapBackend {
    pub(super) async fn send_message(&self, m: &Outgoing) -> BackendResult<RemoteId> {
        if m.rcpt_to.is_empty() {
            return Err(BackendError::Refused("the message has no recipient".into()));
        }
        let session = self.client.session().await.map_err(before)?;
        if !session.can_submit {
            return Err(BackendError::Refused(
                "the server does not offer mail submission".into(),
            ));
        }
        let account = session.account_id.clone();
        let identities = self.identity_list(&account).await.map_err(before)?;
        let plan = plan(&identities, &m.mail_from, &session.username).ok_or_else(|| {
            BackendError::Refused(format!(
                "the account has no identity to send {} from",
                m.mail_from
            ))
        })?;
        let blob = self
            .client
            .upload(m.raw.clone(), "message/rfc822")
            .await
            .map_err(before)?;

        let mut fresh_roles = false;
        loop {
            let roles = self.role_ids().await.map_err(before)?;
            let boxes = Boxes {
                sent: roles.sent.ok_or_else(|| {
                    BackendError::Refused("the account has no Sent mailbox".into())
                })?,
                drafts: roles.drafts.ok_or_else(|| {
                    BackendError::Refused("the account has no Drafts mailbox".into())
                })?,
            };
            let step = self
                .import_and_submit(&account, &blob, &boxes, &plan.first, &m.rcpt_to)
                .await?;
            let step = match step {
                Step::NotImported(e)
                    if !fresh_roles
                        && e.kind == "invalidProperties"
                        && super::mentions(&e, "mailboxIds") =>
                {
                    // The cached Drafts mailbox is gone: resolve the roles
                    // again and import once more. Nothing was submitted.
                    *self.roles.lock().await = None;
                    fresh_roles = true;
                    continue;
                }
                Step::Refused {
                    email,
                    forbidden_from: true,
                    why,
                } => match &plan.fallback {
                    Some(fallback) => {
                        match self
                            .submit(&account, &email, &boxes, fallback, &m.rcpt_to)
                            .await?
                        {
                            Step::Refused { why, .. } => Step::Refused {
                                email,
                                why,
                                forbidden_from: false,
                            },
                            other => other,
                        }
                    }
                    None => Step::Refused {
                        email,
                        why,
                        forbidden_from: true,
                    },
                },
                other => other,
            };
            return match step {
                Step::Sent { email, filed } => {
                    if !filed {
                        // Sent either way; a copy left in Drafts still has
                        // its submission, which `find_sent` counts.
                        let _ = self.file_in_sent(&account, &email, &boxes).await;
                    }
                    Ok(email)
                }
                Step::NotImported(e) => Err(BackendError::Refused(format!(
                    "the server did not take the message: {}",
                    describe(&e)
                ))),
                Step::Refused { email, why, .. } => {
                    let note = match self.destroy(&account, &email).await {
                        Ok(()) => String::new(),
                        Err(e) => format!(" (its copy in Drafts is left: {e})"),
                    };
                    Err(BackendError::Refused(format!(
                        "the server did not send it: {why}{note}"
                    )))
                }
                Step::NotSubmitted { email, why } => {
                    // Never submitted: the copy goes, and if it cannot, it
                    // is a leftover `find_sent` never counts.
                    let _ = self.destroy(&account, &email).await;
                    Err(why)
                }
            };
        }
    }

    /// One request: the import into Drafts and the submission of the copy,
    /// which moves it to Sent once made.
    async fn import_and_submit(
        &self,
        account: &str,
        blob: &str,
        boxes: &Boxes,
        from: &From,
        rcpt_to: &[String],
    ) -> BackendResult<Step> {
        let import = json!({
            "accountId": account,
            "emails": { "e": {
                "blobId": blob,
                "mailboxIds": { boxes.drafts.clone(): true },
                "keywords": { "$draft": true, "$seen": true },
            } },
        });
        let calls = vec![
            ("Email/import", import, "i".to_owned()),
            (
                "EmailSubmission/set",
                submission(account, "#e", boxes, from, rcpt_to),
                "s".to_owned(),
            ),
        ];
        let mut r = self
            .client
            .request_checked(USING, calls)
            .await
            .map_err(failed)?;
        let imported: SetResponse = match r.take("i").map_err(unknown)? {
            Ok(set) => set,
            Err(e) if server_side(&e) => return Err(unknown(describe_method(&e))),
            Err(e) => {
                return Err(BackendError::Refused(format!(
                    "the server did not take the message: {}",
                    describe_method(&e)
                )));
            }
        };
        let email = imported
            .created
            .as_ref()
            .and_then(|c| c.get("e"))
            .and_then(|e| e["id"].as_str())
            .map(str::to_owned);
        let Some(email) = email else {
            return match imported.not_created.and_then(|mut n| n.remove("e")) {
                Some(e) => Ok(Step::NotImported(e)),
                None => Err(unknown(
                    "Email/import answered neither created nor notCreated",
                )),
            };
        };
        self.submitted(account, email, &mut r).await
    }

    /// A submission of an email already imported into Drafts.
    async fn submit(
        &self,
        account: &str,
        email: &str,
        boxes: &Boxes,
        from: &From,
        rcpt_to: &[String],
    ) -> BackendResult<Step> {
        let calls = vec![(
            "EmailSubmission/set",
            submission(account, email, boxes, from, rcpt_to),
            "s".to_owned(),
        )];
        let mut r = match self.client.request_checked(USING, calls).await {
            Ok(r) => r,
            // Not run, so not submitted; the Drafts copy is the caller's to
            // destroy.
            Err(Failed::NotRun(e)) => {
                return Ok(Step::NotSubmitted {
                    email: email.to_owned(),
                    why: before(e),
                });
            }
            Err(Failed::Rejected(e)) => {
                return Ok(Step::Refused {
                    email: email.to_owned(),
                    why: rejected(e).to_string(),
                    forbidden_from: false,
                });
            }
            Err(Failed::Unknown(e)) => return Err(unknown(e)),
        };
        self.submitted(account, email.to_owned(), &mut r).await
    }

    /// Reads the answer to the submission (call `s`) of `email`, and the
    /// implicit `Email/set` that filed it in Sent.
    async fn submitted(
        &self,
        account: &str,
        email: String,
        r: &mut Responses,
    ) -> BackendResult<Step> {
        let set: SetResponse = match r.take("s").map_err(unknown)? {
            Ok(set) => set,
            Err(e) if server_side(&e) => return Err(unknown(describe_method(&e))),
            Err(e) => {
                return Ok(Step::Refused {
                    email,
                    why: describe_method(&e),
                    forbidden_from: false,
                });
            }
        };
        if let Some(created) = set.created.as_ref().and_then(|c| c.get("s")) {
            // Stalwart answers `final` at once when no recipient took the
            // mail, `pending` when it queued it. A server may also report
            // `final` for mail it delivered at once, so the delivery
            // status decides; if it cannot be read, the mail counts as sent.
            if created["undoStatus"] == "final"
                && let Some(id) = created["id"].as_str()
                && let Some(why) = self.all_refused(account, id).await
            {
                return Ok(Step::Refused {
                    email,
                    why,
                    forbidden_from: false,
                });
            }
            let filed = matches!(
                r.take_implicit::<SetResponse>("s", "Email/set"),
                Some(Ok(update)) if update.updated.as_ref().is_some_and(|u| u.contains_key(&email))
            );
            return Ok(Step::Sent { email, filed });
        }
        match set.not_created.and_then(|mut n| n.remove("s")) {
            Some(e) => Ok(Step::Refused {
                forbidden_from: e.kind == "forbiddenFrom",
                why: describe(&e),
                email,
            }),
            None => Err(unknown(
                "EmailSubmission/set answered neither created nor notCreated",
            )),
        }
    }

    /// The recipients' replies when the server refused every one of them,
    /// else `None`.
    async fn all_refused(&self, account: &str, submission: &str) -> Option<String> {
        let call = (
            "EmailSubmission/get",
            json!({ "accountId": account, "ids": [submission], "properties": ["id", "deliveryStatus"] }),
            "g".to_owned(),
        );
        let mut r = self.client.request(USING, vec![call]).await.ok()?;
        let got: GetResponse<SubmissionWire> = r.ok("g").ok()?;
        let status = got
            .list
            .into_iter()
            .find(|s| s.id == submission)?
            .delivery_status?;
        if status.is_empty() || status.values().any(|s| s.delivered != "no") {
            return None;
        }
        let mut replies: Vec<String> = status
            .into_iter()
            .map(|(rcpt, s)| format!("{rcpt}: {}", s.smtp_reply))
            .collect();
        replies.sort();
        Some(replies.join("; "))
    }

    /// Destroys `email`, and fails unless the server says it did.
    async fn destroy(&self, account: &str, email: &str) -> BackendResult<()> {
        let call = (
            "Email/set",
            json!({ "accountId": account, "destroy": [email] }),
            "d".to_owned(),
        );
        let mut r = self.client.request(USING, vec![call]).await?;
        let set: SetResponse = r.ok("d")?;
        if set
            .destroyed
            .as_ref()
            .is_some_and(|d| d.iter().any(|i| i == email))
        {
            return Ok(());
        }
        match set.not_destroyed.and_then(|mut n| n.remove(email)) {
            Some(e) => Err(BackendError::Refused(format!(
                "the server did not destroy it: {}",
                describe(&e)
            ))),
            None => Err(BackendError::Protocol(
                "the server did not say it destroyed it".into(),
            )),
        }
    }

    /// Moves a submitted copy from Drafts to Sent (see [`Boxes::file_in_sent`]).
    async fn file_in_sent(&self, account: &str, email: &str, boxes: &Boxes) -> BackendResult<()> {
        let call = (
            "Email/set",
            json!({ "accountId": account, "update": { email: boxes.file_in_sent() } }),
            "f".to_owned(),
        );
        let mut r = self.client.request(USING, vec![call]).await?;
        let set: SetResponse = r.ok("f")?;
        if set.updated.as_ref().is_some_and(|u| u.contains_key(email)) {
            Ok(())
        } else {
            Err(BackendError::Protocol(format!("{email} was not moved to Sent")))
        }
    }

    async fn identity_list(&self, account: &str) -> BackendResult<Vec<IdentityWire>> {
        let call = (
            "Identity/get",
            json!({ "accountId": account, "properties": ["id", "name", "email"] }),
            "i".to_owned(),
        );
        let mut r = self.client.request(USING, vec![call]).await?;
        Ok(r.ok::<GetResponse<IdentityWire>>("i")?.list)
    }

    pub(super) async fn identities_of_account(&self) -> BackendResult<Vec<Identity>> {
        let session = self.client.session().await?;
        if !session.can_submit {
            return Ok(Vec::new());
        }
        let list = self.identity_list(&session.account_id).await?;
        Ok(list
            .into_iter()
            .map(|i| Identity {
                address: Address {
                    // Stalwart names every identity after the account's
                    // address (an alias's too) unless the owner gave it a
                    // name; that is no display name.
                    name: i.name.filter(|n| {
                        !n.trim().is_empty()
                            && !n.eq_ignore_ascii_case(&i.email)
                            && !n.eq_ignore_ascii_case(&session.username)
                    }),
                    email: i.email,
                },
                remote_id: Some(i.id),
            })
            .collect())
    }

    /// The sent message whose `Message-ID` is `message_id` (see the module
    /// docs for what counts). Reads the mailboxes afresh, so a Sent mailbox
    /// replaced since the send is the one searched. Asks the header search
    /// and, because Stalwart's finds nothing by default, also reads the
    /// newest [`SCAN`] messages in Sent and [`DRAFT_SCAN`] in Drafts, in
    /// the same request; then asks which candidates have a submission.
    pub(super) async fn find_sent_message(
        &self,
        message_id: &str,
    ) -> BackendResult<Option<RemoteId>> {
        let wanted = message_id
            .trim()
            .trim_start_matches('<')
            .trim_end_matches('>');
        if wanted.is_empty() {
            return Ok(None);
        }
        let account = self.account().await?;
        self.mailboxes().await?;
        let roles = self.role_ids().await?;
        let Some(sent) = roles.sent else {
            return Ok(None);
        };
        let get = |query: &str| {
            json!({
                "accountId": account,
                "#ids": { "resultOf": query, "name": "Email/query", "path": "/ids" },
                "properties": ["id", "messageId", "mailboxIds", "keywords"],
            })
        };
        let newest = |mailbox: &str, limit: usize| {
            json!({
                "accountId": account,
                "filter": { "inMailbox": mailbox },
                "sort": [{ "property": "receivedAt", "isAscending": false }],
                "limit": limit,
            })
        };
        let mut calls = vec![
            (
                "Email/query",
                json!({
                    "accountId": account,
                    "filter": { "header": ["Message-ID", format!("<{wanted}>")] },
                    "limit": 10,
                }),
                "h".to_owned(),
            ),
            ("Email/get", get("h"), "hg".to_owned()),
            ("Email/query", newest(&sent, SCAN), "n".to_owned()),
            ("Email/get", get("n"), "ng".to_owned()),
        ];
        if let Some(drafts) = &roles.drafts {
            calls.push(("Email/query", newest(drafts, DRAFT_SCAN), "d".to_owned()));
            calls.push(("Email/get", get("d"), "dg".to_owned()));
        }
        let mut r = self.client.request(USING, calls).await?;
        let mut found = Vec::new();
        // A server without header search may refuse the filter; the scans
        // below still answer.
        if let Ok(Ok(_)) = r.take::<QueryResponse>("h")
            && let Ok(Ok(got)) = r.take::<GetResponse<Value>>("hg")
        {
            found.extend(got.list);
        }
        let _: QueryResponse = r.ok("n")?;
        found.extend(r.ok::<GetResponse<Value>>("ng")?.list);
        if roles.drafts.is_some() {
            let _: QueryResponse = r.ok("d")?;
            found.extend(r.ok::<GetResponse<Value>>("dg")?.list);
        }
        let mut seen = HashSet::new();
        let candidates: Vec<&Value> = found
            .iter()
            .filter(|e| {
                e["messageId"]
                    .as_array()
                    .is_some_and(|ids| ids.iter().any(|v| v.as_str() == Some(wanted)))
            })
            .filter(|e| e["id"].as_str().is_some_and(|id| seen.insert(id.to_owned())))
            .collect();
        let id_of = |e: &Value| e["id"].as_str().unwrap_or_default().to_owned();
        let in_box = |e: &Value, mailbox: &str| e["mailboxIds"][mailbox] == true;
        if let Some(copy) = candidates.iter().find(|e| in_box(e, &sent)) {
            return Ok(Some(id_of(copy)));
        }
        if candidates.is_empty() {
            return Ok(None);
        }
        // Outside Sent (in Drafts, or moved elsewhere): only a submission
        // makes it a sent message.
        let ids: Vec<String> = candidates.iter().map(|e| id_of(e)).collect();
        let submitted = self.submitted_emails(&account, &ids).await?;
        let drafts = roles.drafts.as_deref();
        if let Some(copy) = candidates.iter().find(|e| submitted.contains(&id_of(e))) {
            let id = id_of(copy);
            if let Some(drafts) = drafts.filter(|d| in_box(copy, d)) {
                let boxes = Boxes {
                    drafts: drafts.to_owned(),
                    sent: sent.clone(),
                };
                let _ = self.file_in_sent(&account, &id, &boxes).await;
            }
            return Ok(Some(id));
        }
        // Leftovers of an attempt that never submitted: a copy in Drafts
        // still marked `$draft`. Anything else with this id (the arrival
        // of mail sent to oneself) is left alone.
        for copy in &candidates {
            if drafts.is_some_and(|d| in_box(copy, d)) && copy["keywords"]["$draft"] == true {
                let _ = self.destroy(&account, &id_of(copy)).await;
            }
        }
        Ok(None)
    }

    /// Which of `emails` have an `EmailSubmission`.
    async fn submitted_emails(&self, account: &str, emails: &[String]) -> BackendResult<HashSet<String>> {
        let calls = vec![
            (
                "EmailSubmission/query",
                json!({ "accountId": account, "filter": { "emailIds": emails } }),
                "q".to_owned(),
            ),
            (
                "EmailSubmission/get",
                json!({
                    "accountId": account,
                    "#ids": { "resultOf": "q", "name": "EmailSubmission/query", "path": "/ids" },
                    "properties": ["id", "emailId"],
                }),
                "g".to_owned(),
            ),
        ];
        let mut r = self.client.request(USING, calls).await?;
        let _: QueryResponse = r.ok("q")?;
        let got: GetResponse<Value> = r.ok("g")?;
        Ok(got
            .list
            .iter()
            .filter_map(|s| s["emailId"].as_str().map(str::to_owned))
            .collect())
    }
}

/// The `EmailSubmission/set` arguments creating `s` for `email` (an id, or
/// `#e` for the import in the same request), filing it in Sent once made.
fn submission(account: &str, email: &str, boxes: &Boxes, from: &From, rcpt_to: &[String]) -> Value {
    let rcpt: Vec<Value> = rcpt_to.iter().map(|r| json!({ "email": r })).collect();
    json!({
        "accountId": account,
        "create": { "s": {
            "identityId": from.identity,
            "emailId": email,
            "envelope": { "mailFrom": { "email": from.mail_from }, "rcptTo": rcpt },
        } },
        "onSuccessUpdateEmail": { "#s": boxes.file_in_sent() },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(list: &[(&str, &str)]) -> Vec<IdentityWire> {
        list.iter()
            .map(|(id, email)| IdentityWire {
                id: (*id).into(),
                name: None,
                email: (*email).into(),
            })
            .collect()
    }

    fn from(identity: &str, mail_from: &str) -> From {
        From {
            identity: identity.into(),
            mail_from: mail_from.into(),
        }
    }

    const ME: &str = "me@home.example";

    #[test]
    fn an_exact_identity_wins_whatever_the_case() {
        let list = ids(&[
            ("a", ME),
            ("b", "Shop@home.example"),
            ("w", "*@home.example"),
        ]);
        let p = plan(&list, "shop@HOME.example", ME).unwrap();
        assert_eq!(p.first, from("b", "shop@HOME.example"));
        assert_eq!(p.fallback, None);
    }

    #[test]
    fn any_name_goes_from_an_identity_at_its_domain() {
        let list = ids(&[
            ("o", "x@other.example"),
            ("s", "shop@home.example"),
            ("a", ME),
        ]);
        // The account's own address when it is at that domain...
        assert_eq!(
            plan(&list, "site-1@home.example", ME).unwrap().first,
            from("a", ME)
        );
        // ...else another identity there...
        let p = plan(&list, "y@other.example", ME).unwrap();
        assert_eq!(p.first, from("o", "x@other.example"));
        // ...else the account's own.
        let p = plan(&list, "z@third.example", ME).unwrap();
        assert_eq!(p.first, from("a", ME));
        assert_eq!(p.fallback, None);
    }

    #[test]
    fn a_wildcard_is_tried_first_with_a_fallback() {
        let list = ids(&[("a", ME), ("w", "*@home.example")]);
        let p = plan(&list, "site-1@home.example", ME).unwrap();
        assert_eq!(p.first, from("w", "site-1@home.example"));
        assert_eq!(p.fallback, Some(from("a", ME)));
    }

    #[test]
    fn no_identity_or_no_address_is_no_plan() {
        assert_eq!(plan(&[], "x@home.example", ME), None);
        assert_eq!(plan(&ids(&[("a", ME)]), "not-an-address", ME), None);
        // Only a wildcard elsewhere: nothing to send with.
        assert_eq!(
            plan(&ids(&[("w", "*@else.example")]), "x@home.example", ME),
            None
        );
    }

    #[test]
    fn failures_before_the_request_that_submits_are_not_sent() {
        // Before it: nothing can have left.
        for e in [
            BackendError::Network("dns error".into()),
            BackendError::Protocol("malformed session".into()),
        ] {
            assert!(matches!(before(e), BackendError::NotSent(_)));
        }
        assert!(matches!(before(BackendError::Auth("x".into())), BackendError::Auth(_)));
        assert!(matches!(before(BackendError::Config("x".into())), BackendError::Config(_)));
        assert!(matches!(before(BackendError::RateLimited), BackendError::RateLimited));
        assert!(matches!(
            before(BackendError::Refused("413 Payload Too Large".into())),
            BackendError::Refused(_)
        ));
        assert!(matches!(
            failed(Failed::NotRun(BackendError::Network("connection refused".into()))),
            BackendError::NotSent(_)
        ));
        // Turned away as a whole with a 4xx: a refusal, nothing ran.
        assert!(matches!(
            failed(Failed::Rejected(BackendError::Protocol("400 Bad Request".into()))),
            BackendError::Refused(_)
        ));
        assert!(matches!(failed(Failed::Rejected(BackendError::RateLimited)), BackendError::RateLimited));
        // After it went out: unknown.
        assert!(matches!(
            failed(Failed::Unknown(BackendError::Protocol("cut off".into()))),
            BackendError::Network(_)
        ));
    }

    #[test]
    fn the_submission_names_identity_envelope_and_email_and_files_it_in_sent() {
        let boxes = Boxes {
            drafts: "dr".into(),
            sent: "se".into(),
        };
        let s = submission(
            "A",
            "#e",
            &boxes,
            &from("i", "x@home.example"),
            &["r@x.example".into()],
        );
        assert_eq!(s["create"]["s"]["identityId"], "i");
        assert_eq!(s["create"]["s"]["emailId"], "#e");
        assert_eq!(
            s["create"]["s"]["envelope"]["mailFrom"]["email"],
            "x@home.example"
        );
        assert_eq!(
            s["create"]["s"]["envelope"]["rcptTo"][0]["email"],
            "r@x.example"
        );
        assert_eq!(
            s["onSuccessUpdateEmail"]["#s"],
            json!({ "mailboxIds/dr": null, "mailboxIds/se": true, "keywords/$draft": null, "keywords/$seen": true })
        );
    }
}
