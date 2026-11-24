//! Writing: who the owner can send from, a reply's draft, and queueing a
//! send or an unsubscribe in the outbox (the sync side carries them out;
//! see `engine::send`).

use std::path::Path;
use std::time::Duration;

use doormat_model::{AccountKind, Action, Address, Role};
use doormat_store::{AccountId, MessageId, OutboxId, OutboxKind, Store, StoreError};

use crate::api::{Draft, SenderAddress, SenderChoices, SenderDomain, SenderKind};
use crate::facade::{CoreError, CoreResult};
use crate::outbox::{IDENTITIES, SEND_DOMAINS, SendPayload, UnsubscribePayload, outbox_root, utc_offset_minutes, write_message};

/// The toast's sentences for a draft that cannot go yet.
pub const CHOOSE_FROM: &str = "Choose who this is from first.";
pub const ADD_TO: &str = "Add who it is to.";
pub const FILES_TOO_LARGE: &str = "Files over 25 MB cannot be sent.";
pub const NO_UNSUBSCRIBE: &str = "No trustworthy unsubscribe for this sender.";

/// The most arrival addresses the From picker lists.
const ARRIVALS: usize = 200;

/// The domain of an address, lower-cased, if it has one.
fn domain_of(address: &str) -> Option<String> {
    let (local, domain) = address.trim().rsplit_once('@')?;
    let domain = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    (!local.is_empty() && domain.contains('.')).then_some(domain)
}

/// An account's recorded identities (see `AccountSync::refresh_identities`):
/// `(email, name)`, an email of `*@domain` meaning any name at it.
fn identities(store: &Store, account: AccountId) -> CoreResult<Vec<(String, Option<String>)>> {
    let Some(json) = store.account_setting(account, IDENTITIES)? else {
        return Ok(Vec::new());
    };
    let v: serde_json::Value = serde_json::from_str(&json).unwrap_or_default();
    Ok(v.as_array()
        .map(|list| {
            list.iter()
                .filter_map(|i| {
                    let email = i["email"].as_str()?.trim().to_owned();
                    let name = i["name"].as_str().map(str::trim).filter(|n| !n.is_empty()).map(str::to_owned);
                    email.contains('@').then_some((email, name))
                })
                .collect()
        })
        .unwrap_or_default())
}

/// The domains set for an account with `doormat account domains`.
pub(crate) fn send_domains(store: &Store, account: AccountId) -> CoreResult<Vec<String>> {
    Ok(store
        .account_setting(account, SEND_DOMAINS)?
        .map(|v| {
            v.split(',')
                .map(|d| d.trim().trim_start_matches('@').trim_end_matches('.').to_ascii_lowercase())
                .filter(|d| !d.is_empty())
                .collect()
        })
        .unwrap_or_default())
}

/// Sets the domains any name of which the account sends (`None` or empty:
/// none). Gmail accounts send only from their verified addresses.
pub(crate) fn set_send_domains(store: &mut Store, account: i64, domains: &[String]) -> CoreResult<Vec<String>> {
    let a = store.account(AccountId(account))?.ok_or(CoreError::UnknownAccount(account))?;
    if a.kind == AccountKind::Gmail && !domains.is_empty() {
        return Err(CoreError::Invalid(format!(
            "{} is a Gmail account: it sends only from the addresses Gmail has verified",
            a.address
        )));
    }
    let mut clean: Vec<String> = Vec::new();
    for d in domains {
        let d = d.trim().trim_start_matches('@').trim_end_matches('.').to_ascii_lowercase();
        if d.is_empty() || !d.contains('.') || d.contains(|c: char| c.is_whitespace() || c == '@' || c == ',') {
            return Err(CoreError::Invalid(format!("{d:?} is not a domain")));
        }
        if !clean.contains(&d) {
            clean.push(d);
        }
    }
    let value = clean.join(",");
    store.set_account_setting(a.id, SEND_DOMAINS, (!value.is_empty()).then_some(value.as_str()))?;
    Ok(clean)
}

/// The From picker's choices, from one connection (see `Local::senders`).
pub(crate) fn senders(store: &Store) -> CoreResult<SenderChoices> {
    let accounts = store.accounts()?;
    let mut out = SenderChoices::default();
    let push = |out: &mut SenderChoices, address: &str, account: &doormat_store::Account, kind| {
        let address = address.trim();
        if address.is_empty() || out.addresses.iter().any(|a| a.address.eq_ignore_ascii_case(address)) {
            return;
        }
        out.addresses.push(SenderAddress {
            address: address.to_owned(),
            account_id: account.id.0,
            account_address: account.address.clone(),
            kind,
        });
    };
    for a in &accounts {
        push(&mut out, &a.address, a, SenderKind::Account);
    }
    for a in &accounts {
        for (email, _) in identities(store, a.id)? {
            if let Some(domain) = email.strip_prefix("*@") {
                // A wildcard identity: any name at the domain.
                let domain = domain.trim().to_ascii_lowercase();
                if a.kind != AccountKind::Gmail && !out.domains.iter().any(|d| d.domain == domain) {
                    out.domains.push(SenderDomain { domain, account_id: a.id.0 });
                }
            } else {
                push(&mut out, &email, a, SenderKind::Identity);
            }
        }
    }
    for a in accounts.iter().filter(|a| a.kind != AccountKind::Gmail) {
        for domain in send_domains(store, a.id)? {
            if !out.domains.iter().any(|d| d.domain == domain) {
                out.domains.push(SenderDomain { domain, account_id: a.id.0 });
            }
        }
    }
    let names: Vec<String> = out.domains.iter().map(|d| d.domain.clone()).collect();
    for (address, _) in store.arrival_addresses(&names, ARRIVALS)? {
        let Some(domain) = domain_of(&address) else { continue };
        let Some(owner) = out.domains.iter().find(|d| d.domain == domain).map(|d| d.account_id) else {
            continue;
        };
        if let Some(a) = accounts.iter().find(|a| a.id.0 == owner) {
            push(&mut out, &address, a, SenderKind::Arrival);
        }
    }
    Ok(out)
}

/// The account that sends `from`, if the owner sends from it: one listed
/// address, else any name at one of the domains.
pub(crate) fn sending_account(choices: &SenderChoices, from: &str) -> Option<i64> {
    let from = from.trim();
    if let Some(a) = choices.addresses.iter().find(|a| a.address.eq_ignore_ascii_case(from)) {
        return Some(a.account_id);
    }
    let domain = domain_of(from)?;
    choices.domains.iter().find(|d| d.domain == domain).map(|d| d.account_id)
}

/// "Re: " once: none is added to a subject that already starts with one.
fn reply_subject(subject: &str) -> String {
    let s = subject.trim();
    if s.get(..3).is_some_and(|p| p.eq_ignore_ascii_case("re:")) {
        s.to_owned()
    } else {
        format!("Re: {s}")
    }
}

/// A reply to message `id` (see `Local::reply_draft`).
pub(crate) fn reply_draft(store: &Store, id: i64) -> CoreResult<Draft> {
    let m = store.message_for_reading(MessageId(id))?.ok_or(CoreError::UnknownMessage(id))?;
    let choices = senders(store)?;
    let owns = |a: &str| sending_account(&choices, a).is_some();
    let arrival = m.delivered_to.as_deref().map(str::trim).filter(|d| owns(d)).map(str::to_owned);
    let (from, from_is_arrival) = match arrival {
        Some(d) => (Some(d), true),
        None => (m.to.iter().chain(&m.cc).map(|a| a.email.trim()).find(|a| owns(a)).map(str::to_owned), false),
    };
    let to: Vec<String> = if m.reply_to.is_empty() {
        m.from.first().map(|a| a.email.trim().to_owned()).into_iter().collect()
    } else {
        m.reply_to.iter().map(|a| a.email.trim().to_owned()).collect()
    };
    Ok(Draft {
        reply_to: Some(id),
        from,
        from_is_arrival,
        to,
        subject: reply_subject(&m.subject),
        text: String::new(),
        files: Vec::new(),
    })
}

/// 128 random bits as hex, from SQLite's generator.
fn random_hex(store: &Store) -> CoreResult<String> {
    Ok(store
        .connection()
        .query_row("SELECT lower(hex(randomblob(16)))", [], |r| r.get::<_, String>(0))
        .map_err(StoreError::from)?)
}

/// The first whole second at least `delay` from now, so the take-back
/// window is never shorter than asked (the outbox counts in seconds); with
/// no delay, now.
fn after(delay: Duration) -> i64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let at = now.saturating_add(delay);
    let secs = at.as_secs() + u64::from(!delay.is_zero() && at.subsec_nanos() > 0);
    i64::try_from(secs).unwrap_or(i64::MAX)
}

/// What `queue_send` learnt under the store's lock before reading files.
struct Plan {
    account: i64,
    from: Address,
    to: Vec<String>,
    in_reply_to: Option<String>,
    references: Vec<String>,
    thread_id: Option<String>,
    unique: String,
}

fn plan(store: &Store, draft: &Draft) -> CoreResult<Plan> {
    let from = draft.from.as_deref().map(str::trim).filter(|f| f.contains('@')).ok_or_else(|| CoreError::Invalid(CHOOSE_FROM.into()))?;
    let choices = senders(store)?;
    let account = sending_account(&choices, from).ok_or_else(|| CoreError::Invalid(CHOOSE_FROM.into()))?;
    let to: Vec<String> = draft.to.iter().map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()).collect();
    if !to.iter().any(|t| domain_of(t).is_some()) {
        return Err(CoreError::Invalid(ADD_TO.into()));
    }
    // The display name the provider knows the address by, if any.
    let name = store
        .accounts()?
        .iter()
        .find(|a| a.id.0 == account)
        .map(|a| identities(store, a.id))
        .transpose()?
        .unwrap_or_default()
        .into_iter()
        .find(|(e, _)| e.eq_ignore_ascii_case(from))
        .and_then(|(_, n)| n);
    let (mut in_reply_to, mut references, mut thread_id) = (None, Vec::new(), None);
    if let Some(rid) = draft.reply_to {
        let m = store.message_for_reading(MessageId(rid))?.ok_or(CoreError::UnknownMessage(rid))?;
        in_reply_to = m.message_id.clone();
        references = m.references.clone();
        if m.account.0 == account {
            thread_id = m.thread_id.clone();
        }
    }
    Ok(Plan {
        account,
        from: Address { name, email: from.to_owned() },
        to,
        in_reply_to,
        references,
        thread_id,
        unique: random_hex(store)?,
    })
}

/// The draft's files, read now (they are not read again), at most 25 MB
/// together.
fn read_files(files: &[std::path::PathBuf]) -> CoreResult<Vec<doormat_mime::MimeAttachment>> {
    let mut total: u64 = 0;
    for f in files {
        let len = std::fs::metadata(f)
            .map_err(|e| CoreError::Invalid(format!("Cannot read {}: {e}.", f.display())))?
            .len();
        total = total.saturating_add(len);
        if total > doormat_mime::MAX_ATTACHMENTS {
            return Err(CoreError::Invalid(FILES_TOO_LARGE.into()));
        }
    }
    files
        .iter()
        .map(|f| {
            let bytes = std::fs::read(f).map_err(|e| CoreError::Invalid(format!("Cannot read {}: {e}.", f.display())))?;
            let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
            Ok(doormat_mime::MimeAttachment { name, bytes, content_type: None })
        })
        .collect()
}

fn mime_error(e: doormat_mime::MimeError) -> CoreError {
    match e {
        doormat_mime::MimeError::NoRecipient => CoreError::Invalid(ADD_TO.into()),
        doormat_mime::MimeError::TooLarge { .. } => CoreError::Invalid(FILES_TOO_LARGE.into()),
        doormat_mime::MimeError::Invalid(what) => CoreError::Invalid(format!("Check the addresses: {what}.")),
    }
}

/// Builds `draft` now, keeps the built message beside the database and
/// queues it (see `Local::queue_send`). `lock` hands out the store.
pub(crate) fn queue_send<'s>(
    db: &Path,
    lock: impl Fn() -> std::sync::MutexGuard<'s, Store>,
    draft: &Draft,
    delay: Duration,
) -> CoreResult<i64> {
    let plan = plan(&lock(), draft)?;
    let attachments = read_files(&draft.files)?;
    let now = crate::engine::system_now();
    let domain = domain_of(&plan.from.email).ok_or_else(|| CoreError::Invalid(CHOOSE_FROM.into()))?;
    let built = doormat_mime::build(&doormat_mime::MimeDraft {
        from: plan.from.clone(),
        to: plan.to.iter().map(|t| Address { name: None, email: t.clone() }).collect(),
        subject: draft.subject.trim().to_owned(),
        text: draft.text.clone(),
        in_reply_to: plan.in_reply_to.clone(),
        references: plan.references.clone(),
        attachments,
        date: now,
        utc_offset_minutes: utc_offset_minutes(now),
        message_id_domain: domain,
        unique: plan.unique.clone(),
    })
    .map_err(mime_error)?;
    let root = outbox_root(db);
    write_message(&root, &plan.unique, &built.raw)
        .map_err(|e| CoreError::Invalid(format!("Cannot keep the message to send: {e}.")))?;
    let payload = SendPayload {
        folder: plan.unique.clone(),
        from: plan.from.email.clone(),
        to: plan.to.clone(),
        subject: draft.subject.trim().to_owned(),
        thread_id: plan.thread_id.clone(),
        reply_to: draft.reply_to,
    };
    let queued = lock().queue_outgoing(
        AccountId(plan.account),
        OutboxKind::Send,
        &payload.to_json(),
        Some(&built.message_id),
        after(delay),
    );
    match queued {
        Ok(id) => Ok(id.0),
        Err(e) => {
            let _ = std::fs::remove_dir_all(root.join(&plan.unique));
            Err(e.into())
        }
    }
}

/// Erases junk message `id` and queues its unsubscribe (see
/// `Local::queue_unsubscribe`).
pub(crate) fn queue_unsubscribe(store: &mut Store, id: i64, delay: Duration) -> CoreResult<i64> {
    let m = store.message(MessageId(id))?.ok_or(CoreError::UnknownMessage(id))?;
    let url = match (&m.role, &m.unsubscribe) {
        (Some(Role::Junk), Some(url)) => url.clone(),
        _ => return Err(CoreError::Invalid(NO_UNSUBSCRIBE.into())),
    };
    let payload = UnsubscribePayload { url, message: id };
    let outbox = store.queue_outgoing(m.account, OutboxKind::Unsubscribe, &payload.to_json(), None, after(delay))?;
    if let Err(e) = store.apply_action_list(&[MessageId(id)], &[Action::Trash]) {
        // All or nothing: without the erase, no unsubscribe either.
        let _ = store.cancel_outgoing(outbox);
        return Err(e.into());
    }
    Ok(outbox.0)
}

/// Takes back a queued entry and removes its folder (see
/// `Local::cancel_outgoing`).
pub(crate) fn cancel_outgoing(db: &Path, store: &mut Store, id: i64) -> CoreResult<bool> {
    let Some(entry) = store.outgoing(OutboxId(id))? else {
        return Ok(false);
    };
    let cancelled = store.cancel_outgoing(OutboxId(id))?;
    if cancelled {
        crate::outbox::remove_folder(&outbox_root(db), &entry.payload);
    }
    Ok(cancelled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_re_only() {
        assert_eq!(reply_subject("Hello"), "Re: Hello");
        assert_eq!(reply_subject("RE: Hello"), "RE: Hello");
        assert_eq!(reply_subject("re:Hello"), "re:Hello");
        assert_eq!(reply_subject(""), "Re: ");
        assert_eq!(reply_subject("Ré"), "Re: Ré");
    }

    #[test]
    fn domains_are_read_from_addresses() {
        assert_eq!(domain_of("Shop@Doormat.Test").as_deref(), Some("doormat.test"));
        assert_eq!(domain_of("nobody"), None);
        assert_eq!(domain_of("@x.example"), None);
        assert_eq!(domain_of("a@nodot"), None);
    }
}
