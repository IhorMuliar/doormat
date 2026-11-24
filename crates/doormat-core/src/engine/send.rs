//! The outbox step of a pass: sends whose take-back window is over, and
//! one-click unsubscribes, each carried out at most once.
//!
//! # Never twice
//!
//! - An entry is made `Sending` (committed to the disk) before any request
//!   that could send it. After a crash, a timeout, a lost connection, a 5xx
//!   or an answer that cannot be read, it stays `Sending`, and the next
//!   attempt first asks the server whether it has the message
//!   (`Backend::find_sent` by its `Message-ID`). Only an answer of "no" lets
//!   it be sent again; when the server cannot tell, the entry waits and it
//!   asks again, never sending blind.
//! - JMAP's `find_sent` reads the newest 256 messages in Sent, so the
//!   question is asked soon: retries wait at most [`OUTBOX_RETRY_MAX`]. A
//!   `Sending` entry older than [`UNSURE_AFTER`] whose message the server
//!   cannot find is given up on rather than sent: by then it may have
//!   scrolled out of what the server searches.
//! - A failure that says nothing left this Mac (no network, no DNS, no
//!   connection made, a rate limit, a request turned away before it was
//!   read) puts the entry back to `Queued` and it is tried again after
//!   backoff, for as long as it takes, never given up on by count.
//! - A clear refusal (the server read the message and said no) fails the
//!   entry at once, with a sentence for the owner.
//! - The built message is sent as it was queued: same bytes, same
//!   `Message-ID`, so asking for it by id always asks for this message.

use std::collections::HashSet;
use std::time::Duration;

use doormat_model::{Backend, BackendError, Outgoing, RemoteId};
use doormat_store::{OutboxEntry, OutboxId, OutboxKind, OutboxOutcome, OutboxState};

use super::{AccountSync, PassReport, SyncError, SyncResult};
use crate::outbox::{IDENTITIES, IDENTITIES_AT, SendPayload, UnsubscribePayload, retry_at, sentence};

/// The shortest wait before an entry is tried again.
pub const OUTBOX_RETRY_MIN: Duration = Duration::from_secs(30);

/// The longest wait before an entry is tried again (or its server asked
/// whether it has it): well inside the time in which 256 other messages
/// could be sent from the account, which is how far back JMAP's
/// `find_sent` looks.
pub const OUTBOX_RETRY_MAX: Duration = Duration::from_secs(5 * 60);

/// A `Sending` entry this old whose message the server does not find is
/// given up on, not sent again: it may have gone out and since left the
/// part of Sent the server searches.
pub const UNSURE_AFTER: i64 = 3 * 86_400;

/// An unsubscribe that keeps failing for want of an answer is given up on
/// after this long: the sender's page is down, and junk mail is not worth
/// days of trying.
const UNSUBSCRIBE_GIVE_UP: i64 = 86_400;

/// What JMAP puts before a failure that came before the message was
/// handed over (see doormat-jmap's `send`).
const NOTHING_SENT: &str = "nothing was sent: ";

/// How a failed send attempt is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendFailure {
    /// Nothing left this Mac, or the server turned the request away
    /// before reading it: back to `Queued`, tried again after backoff.
    NothingSent,
    /// The account's credentials or set-up: like `NothingSent`, and the
    /// pass reports the account's error.
    Account,
    /// The server read it and said no: failed at once.
    Refused,
    /// It may have gone: ask the server before anything else.
    Unknown,
}

/// Reads a send's failure (see [`SendFailure`]). When in doubt it is
/// `Unknown`, which costs a question to the server, never a second copy.
pub fn classify_send_error(e: &BackendError) -> SendFailure {
    match e {
        BackendError::RateLimited | BackendError::NotSent(_) => SendFailure::NothingSent,
        BackendError::Auth(_) | BackendError::Config(_) => SendFailure::Account,
        BackendError::Refused(m) => match m.find(NOTHING_SENT) {
            Some(i) => {
                let why = &m[i + NOTHING_SENT.len()..];
                if why.starts_with("network:") || why.starts_with("rate limited") {
                    SendFailure::NothingSent
                } else {
                    // Turned away as a request (a 4xx, an answer that made
                    // no sense) before anything was sent: trying the same
                    // request again will not help.
                    SendFailure::Refused
                }
            }
            None => SendFailure::Refused,
        },
        BackendError::Network(_) | BackendError::Protocol(_) | BackendError::NotFound(_) | BackendError::CursorExpired => {
            SendFailure::Unknown
        }
    }
}

/// The reason a refusal gives, without the error kind's prefix.
fn reason(e: &BackendError) -> String {
    match e {
        BackendError::Refused(m) | BackendError::Network(m) | BackendError::Protocol(m) => m.clone(),
        other => other.to_string(),
    }
}


/// How often an account's identities are read again.
const IDENTITIES_EVERY: i64 = 86_400;

/// What an attempt at one entry came to, for the step's loop.
enum Step {
    /// Go on with the next entry.
    Next,
    /// Stop the step: the network looks unusable; the rest waits.
    Stop,
}

impl<B: Backend> AccountSync<'_, B> {
    /// Carries out the account's outbox entries whose time has come, oldest
    /// first, each at most once per call (see the module docs). Does
    /// nothing without an outbox folder ([`AccountSync::with_outbox`]).
    /// Store errors end the step; a send's failure is recorded on its entry
    /// and only an account-level one (the credentials) ends the pass.
    pub async fn send_outbox(&mut self, report: &mut PassReport) -> SyncResult<()> {
        if self.outbox.is_none() {
            return Ok(());
        }
        let mut tried: HashSet<OutboxId> = HashSet::new();
        loop {
            let now = (self.options.clock)();
            let Some(entry) = self.store.next_outgoing(self.account, now)? else {
                break;
            };
            if !tried.insert(entry.id) {
                break;
            }
            let step = match entry.kind {
                OutboxKind::Send => self.send_entry(&entry, report).await?,
                OutboxKind::Unsubscribe => self.unsubscribe_entry(&entry, report).await?,
            };
            if let Step::Stop = step {
                break;
            }
        }
        Ok(())
    }

    fn finish(&mut self, id: OutboxId, outcome: OutboxOutcome<'_>) -> SyncResult<()> {
        self.store.finish_outgoing(id, outcome)?;
        Ok(())
    }

    async fn send_entry(&mut self, entry: &OutboxEntry, report: &mut PassReport) -> SyncResult<Step> {
        let now = (self.options.clock)();
        let Some(payload) = SendPayload::parse(&entry.payload) else {
            self.finish(entry.id, OutboxOutcome::GaveUp { error: "The message to send could not be read back." })?;
            report.outgoing_failed += 1;
            return Ok(Step::Next);
        };
        let Some(message_id) = entry.message_id.clone().filter(|m| !m.is_empty()) else {
            self.finish(entry.id, OutboxOutcome::GaveUp { error: "The message to send has no Message-ID." })?;
            report.outgoing_failed += 1;
            return Ok(Step::Next);
        };
        // Sending already: an earlier attempt may have reached the server.
        if entry.state == OutboxState::Sending {
            match self.backend.find_sent(&message_id).await {
                Ok(Some(remote)) => {
                    self.finish(entry.id, OutboxOutcome::Sent { remote_id: Some(&remote) })?;
                    report.outgoing_sent += 1;
                    self.store_sent_copy(&remote).await?;
                    return Ok(Step::Next);
                }
                Ok(None) if now.saturating_sub(entry.created_at) > UNSURE_AFTER => {
                    self.finish(entry.id, OutboxOutcome::GaveUp {
                        error: "It may not have been sent. Look in Sent before writing it again.",
                    })?;
                    report.outgoing_failed += 1;
                    return Ok(Step::Next);
                }
                Ok(None) => {}
                Err(e) => {
                    // The server cannot tell: wait and ask again, never send blind.
                    let error = format!("waiting to ask the server whether it went: {e}");
                    self.finish(entry.id, OutboxOutcome::Unknown { error: &error, retry_at: retry_at(entry.created_at, now) })?;
                    report.outgoing_waiting += 1;
                    return match classify_send_error(&e) {
                        SendFailure::Account => Err(SyncError::Backend(e)),
                        _ => Ok(Step::Stop),
                    };
                }
            }
        }
        let raw = match std::fs::read(payload.message_path(self.outbox.unwrap_or(std::path::Path::new("")))) {
            Ok(raw) => raw,
            Err(e) => {
                // GaveUp ends a Queued entry or a Sending one (after the
                // server said it does not have it).
                let error = format!("The message to send was lost before it went ({e}).");
                self.finish(entry.id, OutboxOutcome::GaveUp { error: &error })?;
                report.outgoing_failed += 1;
                return Ok(Step::Next);
            }
        };
        // Committed before the request: whatever happens from here, the
        // next attempt asks the server first.
        if !self.store.start_outgoing(entry.id)? {
            // Taken back meanwhile.
            return Ok(Step::Next);
        }
        let message = Outgoing {
            raw,
            mail_from: payload.from.clone(),
            rcpt_to: payload.to.clone(),
            message_id,
            thread_id: payload.thread_id.clone(),
        };
        let result = self.backend.send(&message).await;
        let now = (self.options.clock)();
        match result {
            Ok(remote) => {
                self.finish(entry.id, OutboxOutcome::Sent { remote_id: Some(&remote) })?;
                report.outgoing_sent += 1;
                self.store_sent_copy(&remote).await?;
                Ok(Step::Next)
            }
            Err(e) => match classify_send_error(&e) {
                SendFailure::Unknown => {
                    let error = e.to_string();
                    self.finish(entry.id, OutboxOutcome::Unknown { error: &error, retry_at: retry_at(entry.created_at, now) })?;
                    report.outgoing_waiting += 1;
                    Ok(Step::Stop)
                }
                SendFailure::NothingSent => {
                    let error = e.to_string();
                    self.finish(entry.id, OutboxOutcome::Refused { error: &error, retry_at: retry_at(entry.created_at, now) })?;
                    report.outgoing_waiting += 1;
                    Ok(Step::Stop)
                }
                SendFailure::Account => {
                    let error = e.to_string();
                    self.finish(entry.id, OutboxOutcome::Refused { error: &error, retry_at: retry_at(entry.created_at, now) })?;
                    report.outgoing_waiting += 1;
                    Err(SyncError::Backend(e))
                }
                SendFailure::Refused => {
                    let error = sentence(&reason(&e));
                    self.finish(entry.id, OutboxOutcome::GaveUp { error: &error })?;
                    report.outgoing_failed += 1;
                    Ok(Step::Next)
                }
            },
        }
    }

    /// Stores the copy the server filed in Sent at once, so it is there
    /// locally after the pass even when this was a flush with no pull. A
    /// copy that cannot be fetched now is left to the retry of every pass.
    async fn store_sent_copy(&mut self, remote: &RemoteId) -> SyncResult<()> {
        if remote.is_empty() {
            return Ok(());
        }
        self.refetch(remote).await
    }

    async fn unsubscribe_entry(&mut self, entry: &OutboxEntry, report: &mut PassReport) -> SyncResult<Step> {
        let Some(payload) = UnsubscribePayload::parse(&entry.payload) else {
            self.finish(entry.id, OutboxOutcome::GaveUp { error: "The unsubscribe could not be read back." })?;
            report.outgoing_failed += 1;
            return Ok(Step::Next);
        };
        if !self.store.start_outgoing(entry.id)? {
            return Ok(Step::Next);
        }
        let result = doormat_net::one_click_unsubscribe_with(&payload.url, &self.options.unsubscribe).await;
        let now = (self.options.clock)();
        match result {
            Ok(()) => {
                self.finish(entry.id, OutboxOutcome::Sent { remote_id: None })?;
                report.outgoing_sent += 1;
            }
            Err(BackendError::Refused(why)) => {
                let error = sentence(&why);
                self.finish(entry.id, OutboxOutcome::GaveUp { error: &error })?;
                report.outgoing_failed += 1;
            }
            Err(_) if now.saturating_sub(entry.created_at) > UNSUBSCRIBE_GIVE_UP => {
                self.finish(entry.id, OutboxOutcome::GaveUp { error: "The unsubscribe page could not be reached." })?;
                report.outgoing_failed += 1;
            }
            Err(e) => {
                // Asking again is harmless: back to Queued.
                let error = e.to_string();
                self.finish(entry.id, OutboxOutcome::Refused { error: &error, retry_at: retry_at(entry.created_at, now) })?;
                report.outgoing_waiting += 1;
            }
        }
        Ok(Step::Next)
    }

    /// The account's identities, read from the provider at most once a day
    /// into the account's settings (for the From picker). A failure is
    /// tried again an hour later and never fails the pass.
    pub(crate) async fn refresh_identities(&mut self) -> SyncResult<()> {
        let now = (self.options.clock)();
        let at: Option<i64> = self
            .store
            .account_setting(self.account, IDENTITIES_AT)?
            .and_then(|v| v.parse().ok());
        if at.is_some_and(|t| t <= now && now - t < IDENTITIES_EVERY) {
            return Ok(());
        }
        match self.backend.identities().await {
            Ok(list) => {
                let json: Vec<serde_json::Value> = list
                    .iter()
                    .map(|i| serde_json::json!({ "email": i.address.email, "name": i.address.name }))
                    .collect();
                let value = serde_json::Value::Array(json).to_string();
                self.store.set_account_setting(self.account, IDENTITIES, Some(&value))?;
                self.store.set_account_setting(self.account, IDENTITIES_AT, Some(&now.to_string()))?;
            }
            Err(_) => {
                let later = now - IDENTITIES_EVERY + 3600;
                self.store.set_account_setting(self.account, IDENTITIES_AT, Some(&later.to_string()))?;
            }
        }
        Ok(())
    }

    /// The bytes of attachment `remote_ref` of message `message`, at most
    /// `limit` of them.
    pub(crate) async fn download(&self, message: &RemoteId, remote_ref: &str, limit: u64) -> SyncResult<Vec<u8>> {
        let bytes = self.backend.download(message, remote_ref).await?;
        if bytes.len() as u64 > limit {
            return Err(SyncError::Backend(BackendError::Refused(format!(
                "the file is larger than {} MB",
                limit / (1024 * 1024)
            ))));
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_are_read_on_the_side_of_asking_first() {
        use BackendError as E;
        let c = |e: E| classify_send_error(&e);
        assert_eq!(c(E::RateLimited), SendFailure::NothingSent);
        assert_eq!(c(E::Refused("nothing was sent: network: error sending request".into())), SendFailure::NothingSent);
        assert_eq!(c(E::Refused("nothing was sent: rate limited".into())), SendFailure::NothingSent);
        assert_eq!(
            c(E::Refused("the server did not send it: nothing was sent: network: connection refused".into())),
            SendFailure::NothingSent
        );
        assert_eq!(c(E::Refused("nothing was sent: protocol: 413 Payload Too Large".into())), SendFailure::Refused);
        assert_eq!(c(E::Refused("the server did not send it: forbiddenFrom".into())), SendFailure::Refused);
        assert_eq!(c(E::Auth("password".into())), SendFailure::Account);
        assert_eq!(c(E::Config("url".into())), SendFailure::Account);
        for e in [E::Network("timeout".into()), E::Network("502 Bad Gateway".into()), E::Protocol("garbled".into()), E::CursorExpired] {
            assert_eq!(c(e), SendFailure::Unknown);
        }
    }
}
