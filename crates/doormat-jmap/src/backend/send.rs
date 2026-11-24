//! Sending (RFC 8621 sections 6 and 7): identities, the copy in Sent, the
//! submission, and finding a sent message again by its `Message-ID`.
//!
//! A send is three steps. The message is uploaded as a blob; one request
//! then imports it into the Sent mailbox with `$seen` and creates an
//! `EmailSubmission` for it. Nothing can have gone out before that request,
//! so every failure up to it is [`BackendError::Refused`] (or `Auth` /
//! `Config`, which say the same). From that request on, an answer that is
//! lost, cut off or a server error means the server may have queued the
//! mail: that is [`BackendError::Network`], and the caller asks
//! [`find_sent`](JmapBackend::find_sent_message) before trying again. Only
//! an answer in which the server says it did not submit is `Refused`, and
//! then the copy in Sent is destroyed, so it cannot later be taken for
//! proof that the mail went.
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

/// A failure before the import: nothing can have been sent.
fn before(e: BackendError) -> BackendError {
    match e {
        BackendError::Auth(_) | BackendError::Config(_) | BackendError::Refused(_) => e,
        other => BackendError::Refused(format!("nothing was sent: {other}")),
    }
}

/// A request that imports or submits failed.
fn failed(f: Failed) -> BackendError {
    match f {
        Failed::NotRun(e) => before(e),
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

/// What one import-and-submit (or submit) request came to.
enum Step {
    /// Submitted: the id of the copy in Sent.
    Sent(String),
    /// Not imported, so not submitted either.
    NotImported(SetError),
    /// Imported as `email`, and the server said it did not submit it.
    Refused {
        email: String,
        why: String,
        forbidden_from: bool,
    },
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
            let sent =
                self.role_ids().await.map_err(before)?.sent.ok_or_else(|| {
                    BackendError::Refused("the account has no Sent mailbox".into())
                })?;
            let step = self
                .import_and_submit(&account, &blob, &sent, &plan.first, &m.rcpt_to)
                .await?;
            let step = match step {
                Step::NotImported(e)
                    if !fresh_roles
                        && e.kind == "invalidProperties"
                        && super::mentions(&e, "mailboxIds") =>
                {
                    // The cached Sent mailbox is gone: resolve the roles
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
                        match self.submit(&account, &email, fallback, &m.rcpt_to).await? {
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
                Step::Sent(id) => Ok(id),
                Step::NotImported(e) => Err(BackendError::Refused(format!(
                    "the server did not take the message: {}",
                    describe(&e)
                ))),
                Step::Refused { email, why, .. } => {
                    let note = match self.destroy(&account, &email).await {
                        Ok(()) => String::new(),
                        Err(e) => format!(" (its copy in Sent is left: {e})"),
                    };
                    Err(BackendError::Refused(format!(
                        "the server did not send it: {why}{note}"
                    )))
                }
            };
        }
    }

    /// One request: the import into Sent and the submission of the copy.
    async fn import_and_submit(
        &self,
        account: &str,
        blob: &str,
        sent: &str,
        from: &From,
        rcpt_to: &[String],
    ) -> BackendResult<Step> {
        let import = json!({
            "accountId": account,
            "emails": { "e": {
                "blobId": blob,
                "mailboxIds": { sent: true },
                "keywords": { "$seen": true },
            } },
        });
        let calls = vec![
            ("Email/import", import, "i".to_owned()),
            (
                "EmailSubmission/set",
                submission(account, "#e", from, rcpt_to),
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

    /// A submission of an email already in Sent.
    async fn submit(
        &self,
        account: &str,
        email: &str,
        from: &From,
        rcpt_to: &[String],
    ) -> BackendResult<Step> {
        let calls = vec![(
            "EmailSubmission/set",
            submission(account, email, from, rcpt_to),
            "s".to_owned(),
        )];
        let mut r = match self.client.request_checked(USING, calls).await {
            Ok(r) => r,
            // Not run, so not submitted; the copy in Sent is the caller's
            // to destroy.
            Err(Failed::NotRun(e)) => {
                return Ok(Step::Refused {
                    email: email.to_owned(),
                    why: format!("nothing was sent: {e}"),
                    forbidden_from: false,
                });
            }
            Err(Failed::Unknown(e)) => return Err(unknown(e)),
        };
        self.submitted(account, email.to_owned(), &mut r).await
    }

    /// Reads the answer to the submission (call `s`) of `email`.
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
            return Ok(Step::Sent(email));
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

    async fn destroy(&self, account: &str, email: &str) -> BackendResult<()> {
        let call = (
            "Email/set",
            json!({ "accountId": account, "destroy": [email] }),
            "d".to_owned(),
        );
        let mut r = self.client.request(USING, vec![call]).await?;
        let _: Value = r.ok("d")?;
        Ok(())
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

    /// The copy in Sent whose `Message-ID` is `message_id`. Reads the
    /// mailboxes afresh, so a Sent mailbox replaced since the send is the
    /// one searched. Asks the header search and, because Stalwart's
    /// finds nothing by default, also reads the newest [`SCAN`] messages
    /// in Sent, in the same request.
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
        let Some(sent) = self.role_ids().await?.sent else {
            return Ok(None);
        };
        let get = |query: &str| {
            json!({
                "accountId": account,
                "#ids": { "resultOf": query, "name": "Email/query", "path": "/ids" },
                "properties": ["id", "messageId"],
            })
        };
        let calls = vec![
            (
                "Email/query",
                json!({
                    "accountId": account,
                    "filter": { "inMailbox": sent, "header": ["Message-ID", format!("<{wanted}>")] },
                    "limit": 10,
                }),
                "h".to_owned(),
            ),
            ("Email/get", get("h"), "hg".to_owned()),
            (
                "Email/query",
                json!({
                    "accountId": account,
                    "filter": { "inMailbox": sent },
                    "sort": [{ "property": "receivedAt", "isAscending": false }],
                    "limit": SCAN,
                }),
                "n".to_owned(),
            ),
            ("Email/get", get("n"), "ng".to_owned()),
        ];
        let mut r = self.client.request(USING, calls).await?;
        let mut found = Vec::new();
        // A server without header search may refuse the filter; the scan
        // below still answers.
        if let Ok(Ok(_)) = r.take::<QueryResponse>("h")
            && let Ok(Ok(got)) = r.take::<GetResponse<Value>>("hg")
        {
            found.extend(got.list);
        }
        let _: QueryResponse = r.ok("n")?;
        found.extend(r.ok::<GetResponse<Value>>("ng")?.list);
        Ok(found.iter().find_map(|e| {
            let ids = e["messageId"].as_array()?;
            ids.iter()
                .any(|v| v.as_str() == Some(wanted))
                .then(|| e["id"].as_str().map(str::to_owned))?
        }))
    }
}

/// The `EmailSubmission/set` arguments creating `s` for `email` (an id, or
/// `#e` for the import in the same request).
fn submission(account: &str, email: &str, from: &From, rcpt_to: &[String]) -> Value {
    let rcpt: Vec<Value> = rcpt_to.iter().map(|r| json!({ "email": r })).collect();
    json!({
        "accountId": account,
        "create": { "s": {
            "identityId": from.identity,
            "emailId": email,
            "envelope": { "mailFrom": { "email": from.mail_from }, "rcptTo": rcpt },
        } },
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
    fn failures_before_the_import_say_nothing_was_sent() {
        assert!(matches!(
            before(BackendError::Network("x".into())),
            BackendError::Refused(_)
        ));
        assert!(matches!(
            before(BackendError::Protocol("x".into())),
            BackendError::Refused(_)
        ));
        assert!(matches!(
            before(BackendError::Auth("x".into())),
            BackendError::Auth(_)
        ));
        assert!(matches!(
            before(BackendError::Config("x".into())),
            BackendError::Config(_)
        ));
        assert!(matches!(
            failed(Failed::Unknown(BackendError::Protocol("cut off".into()))),
            BackendError::Network(_)
        ));
        assert!(matches!(
            failed(Failed::NotRun(BackendError::RateLimited)),
            BackendError::Refused(_)
        ));
    }

    #[test]
    fn the_submission_names_identity_envelope_and_email() {
        let s = submission(
            "A",
            "#e",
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
    }
}
