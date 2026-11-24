//! Writing: who the owner can send from, a reply's draft, and queueing a
//! send or an unsubscribe in the outbox (the sync side carries them out;
//! see `engine::send`).

use std::path::Path;
use std::time::Duration;

use doormat_model::{AccountKind, Address, Role};
use doormat_store::{AccountId, MessageId, OutboxId, OutboxState, Store, StoreError};

use crate::api::{Draft, Replaces, SavedDraft, SenderAddress, SenderChoices, SenderDomain, SenderKind, UnfinishedDraft};
use crate::facade::{CoreError, CoreResult};
use crate::outbox::{
    IDENTITIES, SEND_DOMAINS, SendPayload, UnsubscribePayload, keep_files, utc_offset_minutes, write_message,
};

/// The toast's sentences for a draft that cannot go yet.
pub const CHOOSE_FROM: &str = "Choose who this is from first.";
pub const ADD_TO: &str = "Add who it is to.";
pub const FILES_TOO_LARGE: &str = "Files over 25 MB cannot be sent.";
pub const NO_UNSUBSCRIBE: &str = "No trustworthy unsubscribe for this sender.";
pub const NOT_IN_JUNK: &str = "It is no longer in Junk.";
pub const ALREADY_UNSUBSCRIBING: &str = "Already unsubscribing from it.";
pub const NOT_REPLACEABLE: &str = "This draft is already on its way; it was not sent again.";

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

/// Whether account `account` sends as `from`: its own address, an identity
/// its provider lists, or any name at one of its domains (a wildcard
/// identity or `doormat account domains`; never for Gmail).
pub(crate) fn account_sends(store: &Store, account: &doormat_store::Account, from: &str) -> CoreResult<bool> {
    let from = from.trim();
    if account.address.trim().eq_ignore_ascii_case(from) {
        return Ok(true);
    }
    let domain = domain_of(from);
    for (email, _) in identities(store, account.id)? {
        if email.eq_ignore_ascii_case(from) {
            return Ok(true);
        }
        if account.kind != AccountKind::Gmail
            && let (Some(d), Some(wild)) = (domain.as_deref(), email.strip_prefix("*@"))
            && wild.trim().eq_ignore_ascii_case(d)
        {
            return Ok(true);
        }
    }
    if account.kind != AccountKind::Gmail
        && let Some(d) = domain
        && send_domains(store, account.id)?.contains(&d)
    {
        return Ok(true);
    }
    Ok(false)
}

/// The account that sends `from`: `preferred` (the account a reply's
/// message arrived at, or the one the window chose) when it can, else the
/// one the From picker names for it. `None` when no account sends it.
pub(crate) fn resolve_account(store: &Store, preferred: Option<i64>, from: &str) -> CoreResult<Option<i64>> {
    if let Some(p) = preferred
        && let Some(a) = store.account(AccountId(p))?
        && account_sends(store, &a, from)?
    {
        return Ok(Some(p));
    }
    Ok(sending_account(&senders(store)?, from))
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
    // The account that received it, so the reply stays in its thread, unless
    // it cannot send as that From.
    let account = match &from {
        Some(f) => resolve_account(store, Some(m.account.0), f)?,
        None => Some(m.account.0),
    };
    Ok(Draft {
        reply_to: Some(id),
        from,
        from_is_arrival,
        account,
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
    /// A reply's receiving account.
    receiving: Option<i64>,
    from: Address,
    to: Vec<String>,
    in_reply_to: Option<String>,
    references: Vec<String>,
    thread_id: Option<String>,
    unique: String,
}

fn plan(store: &Store, draft: &Draft) -> CoreResult<Plan> {
    let from = draft.from.as_deref().map(str::trim).filter(|f| f.contains('@')).ok_or_else(|| CoreError::Invalid(CHOOSE_FROM.into()))?;
    let replied = draft
        .reply_to
        .map(|rid| store.message_for_reading(MessageId(rid))?.ok_or(CoreError::UnknownMessage(rid)))
        .transpose()?;
    // Decided here, from the From and the receiving account, never from an
    // account the window worked out earlier (it may belong to an earlier
    // From): a reply goes through the account that received the message
    // when that account sends as `from`; anything else through the account
    // that does.
    let receiving = replied.as_ref().map(|m| m.account.0);
    let account = resolve_account(store, receiving, from)?.ok_or_else(|| CoreError::Invalid(CHOOSE_FROM.into()))?;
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
    if let Some(m) = replied {
        in_reply_to = m.message_id.clone();
        references = m.references.clone();
        if m.account.0 == account {
            thread_id = m.thread_id.clone();
        }
    }
    Ok(Plan {
        account,
        receiving,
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

/// Builds `draft` now, keeps the built message and the draft in the
/// outbox folder `root` and queues it, letting go of what it replaces in
/// the same transaction (see `Local::queue_send_replacing`). `lock` hands
/// out the store.
pub(crate) fn queue_send<'s>(
    root: &Path,
    lock: impl Fn() -> std::sync::MutexGuard<'s, Store>,
    draft: &Draft,
    delay: Duration,
    replaces: Replaces,
) -> CoreResult<i64> {
    let plan = plan(&lock(), draft)?;
    let attachments = read_files(&draft.files)?;
    let kept_files = {
        let named: Vec<(String, &[u8])> = attachments.iter().map(|a| (a.name.clone(), a.bytes.as_slice())).collect();
        keep_files(root, &plan.unique, &named)
    };
    let kept_files = match kept_files {
        Ok(k) => k,
        Err(e) => {
            let _ = std::fs::remove_dir_all(root.join(&plan.unique));
            return Err(CoreError::Invalid(format!("Cannot keep the message to send: {e}.")));
        }
    };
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
    .map_err(|e| {
        let _ = std::fs::remove_dir_all(root.join(&plan.unique));
        mime_error(e)
    })?;
    if let Err(e) = write_message(root, &plan.unique, &built.raw) {
        let _ = std::fs::remove_dir_all(root.join(&plan.unique));
        return Err(CoreError::Invalid(format!("Cannot keep the message to send: {e}.")));
    }
    let payload = SendPayload {
        folder: plan.unique.clone(),
        from: plan.from.email.clone(),
        to: plan.to.clone(),
        subject: draft.subject.trim().to_owned(),
        thread_id: plan.thread_id.clone(),
        reply_to: draft.reply_to,
        text: draft.text.clone(),
        from_is_arrival: draft.from_is_arrival,
        files: kept_files,
        receiving: plan.receiving,
    };
    let queued = lock().queue_send_replacing(
        AccountId(plan.account),
        &payload.to_json(),
        Some(&built.message_id),
        after(delay),
        replaces.entry.map(OutboxId),
        replaces.saved_draft,
    );
    match queued {
        Ok((id, replaced)) => {
            // Its files were read into the new message and copied into the
            // new folder above: the old folder can go.
            if let Some(old) = replaced {
                crate::outbox::remove_folder(root, &old.payload);
            }
            Ok(id.0)
        }
        Err(e) => {
            let _ = std::fs::remove_dir_all(root.join(&plan.unique));
            Err(match e {
                StoreError::NotReplaceable(_) => CoreError::Invalid(NOT_REPLACEABLE.into()),
                e => e.into(),
            })
        }
    }
}

/// The window's saved draft as stored (JSON).
fn saved_to_json(saved: &SavedDraft) -> String {
    let d = &saved.draft;
    serde_json::json!({
        "v": 1,
        "entry": saved.entry,
        "reply_to": d.reply_to,
        "from": d.from,
        "from_is_arrival": d.from_is_arrival,
        "account": d.account,
        "to": d.to,
        "subject": d.subject,
        "text": d.text,
        "files": d.files.iter().map(|f| f.to_string_lossy().into_owned()).collect::<Vec<_>>(),
    })
    .to_string()
}

fn saved_from_json(json: &str) -> Option<SavedDraft> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let strings = |key: &str| -> Vec<String> {
        v[key].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()).unwrap_or_default()
    };
    Some(SavedDraft {
        entry: v["entry"].as_i64(),
        draft: Draft {
            reply_to: v["reply_to"].as_i64(),
            from: v["from"].as_str().map(str::to_owned),
            from_is_arrival: v["from_is_arrival"].as_bool().unwrap_or_default(),
            account: v["account"].as_i64(),
            to: strings("to"),
            subject: v["subject"].as_str().unwrap_or_default().to_owned(),
            text: v["text"].as_str().unwrap_or_default().to_owned(),
            files: strings("files").into_iter().map(std::path::PathBuf::from).collect(),
        },
    })
}

/// Keeps `saved` as the window's saved draft, or with `None` removes it
/// (see `Local::save_draft`).
pub(crate) fn save_draft(store: &mut Store, saved: Option<&SavedDraft>) -> CoreResult<()> {
    let json = saved.map(saved_to_json);
    Ok(store.set_saved_draft(json.as_deref())?)
}

/// The window's saved draft, if one is kept (see `Local::saved_draft`). A
/// value that cannot be read back is no draft.
pub(crate) fn saved_draft(store: &Store) -> CoreResult<Option<SavedDraft>> {
    Ok(store.saved_draft()?.as_deref().and_then(saved_from_json))
}

/// Erases junk message `id` and queues its unsubscribe (see
/// `Local::queue_unsubscribe`): one transaction, refused unless the
/// message is in Junk now with no unsubscribe already queued.
pub(crate) fn queue_unsubscribe(store: &mut Store, id: i64, delay: Duration) -> CoreResult<i64> {
    let m = store.message(MessageId(id))?.ok_or(CoreError::UnknownMessage(id))?;
    let url = match (&m.role, &m.unsubscribe) {
        (Some(Role::Junk), Some(url)) => url.clone(),
        _ => return Err(CoreError::Invalid(NO_UNSUBSCRIBE.into())),
    };
    let payload = UnsubscribePayload { url, message: id };
    match store.queue_unsubscribe(MessageId(id), &payload.to_json(), after(delay)) {
        Ok(outbox) => Ok(outbox.0),
        Err(StoreError::NotInJunk(_)) => Err(CoreError::Invalid(NOT_IN_JUNK.into())),
        Err(StoreError::AlreadyQueued(_)) => Err(CoreError::Invalid(ALREADY_UNSUBSCRIBING.into())),
        Err(e) => Err(e.into()),
    }
}

/// Takes back a queued entry (see `Local::cancel_outgoing`). A send's
/// folder stays: the draft is the window's to take back first
/// (`discard_outgoing`).
pub(crate) fn cancel_outgoing(store: &mut Store, id: i64) -> CoreResult<bool> {
    Ok(store.cancel_outgoing(OutboxId(id))?)
}

/// The drafts of failed and taken-back sends the window has not taken
/// back (see `Local::unfinished_drafts`).
pub(crate) fn unfinished_drafts(root: &Path, store: &Store) -> CoreResult<Vec<UnfinishedDraft>> {
    let mut out = Vec::new();
    for e in store.unfinished_sends()? {
        let Some(p) = SendPayload::parse(&e.payload) else { continue };
        let files = p.file_paths(root).into_iter().filter(|f| f.is_file()).collect();
        let reason = match e.state {
            OutboxState::Failed => Some(
                e.last_error.clone().filter(|m| !m.trim().is_empty()).unwrap_or_else(|| "It could not be sent.".into()),
            ),
            _ => None,
        };
        out.push(UnfinishedDraft {
            id: e.id.0,
            draft: Draft {
                reply_to: p.reply_to,
                from: Some(p.from.clone()),
                from_is_arrival: p.from_is_arrival,
                // A reply keeps the account that received its message, not
                // the one the last attempt went through.
                account: Some(p.receiving.filter(|_| p.reply_to.is_some()).unwrap_or(e.account.0)),
                to: p.to.clone(),
                subject: p.subject.clone(),
                text: p.text.clone(),
                files,
            },
            reason,
        });
    }
    Ok(out)
}

/// The window has the draft of failed or taken-back send `id` back: its
/// kept files go (see `Local::discard_outgoing`).
pub(crate) fn discard_outgoing(root: &Path, store: &mut Store, id: i64) -> CoreResult<bool> {
    match store.discard_outgoing(OutboxId(id))? {
        Some(e) => {
            crate::outbox::remove_folder(root, &e.payload);
            Ok(true)
        }
        None => Ok(false),
    }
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
