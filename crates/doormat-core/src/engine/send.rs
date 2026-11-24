//! The outbox step of a pass: sends whose take-back window is over, and
//! one-click unsubscribes, each carried out at most once.
//!
//! # Never twice
//!
//! - An entry is made `Sending` (committed to the disk) before any request
//!   that could send it. After a crash, a timeout, a lost connection, a 5xx
//!   or an answer that cannot be read, it stays `Sending`, its outcome
//!   unknown, and it is never sent again: a sent copy may simply not be
//!   visible yet (Gmail), or lie beyond what the server searches (JMAP reads
//!   the newest 256 in Sent). The following passes only ask the server
//!   whether it has the message (`Backend::find_sent` by its `Message-ID`),
//!   with backoff, for [`UNSURE_FOR`]: found, it is sent; still not found
//!   then, it ends as "may not have been sent", its draft kept for the
//!   window with a sentence telling the owner to look in Sent. While the
//!   server cannot answer at all, it keeps waiting and asking, for at most
//!   [`UNSURE_GIVE_UP`] (a day), and then ends the same way.
//! - Only a failure that is certain nothing left this Mac
//!   (`BackendError::NotSent`: no sign-in, no DNS, no connection; a rate
//!   limit; refused credentials or settings) puts the entry back to
//!   `Queued`, and it is tried again after backoff for as long as it takes,
//!   never given up on.
//! - A clear refusal (the server read the message and said no) fails the
//!   entry at once, with a sentence for the owner; the window gets the
//!   draft back.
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

/// How long after its outcome became unknown a send is looked for before
/// it ends as "may not have been sent" (it is never sent again).
pub const UNSURE_FOR: i64 = 15 * 60;

/// How long after its outcome became unknown a send is given up on even
/// when the server never could answer whether it has it: it then ends as
/// "may not have been sent" and its draft goes back to the window, as when
/// the server answers "not found" for [`UNSURE_FOR`]. Never sent again.
pub const UNSURE_GIVE_UP: i64 = 24 * 3600;

/// The sentence for a send whose outcome stayed unknown.
pub const MAY_NOT_HAVE_BEEN_SENT: &str = "It may not have been sent. Look in Sent before sending it again.";

/// An unsubscribe that keeps failing for want of an answer is given up on
/// after this long: the sender's page is down, and junk mail is not worth
/// days of trying.
const UNSUBSCRIBE_GIVE_UP: i64 = 86_400;

/// How a failed send attempt is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendFailure {
    /// Nothing left this Mac: back to `Queued`, tried again after backoff.
    NothingSent,
    /// The account's credentials or set-up: like `NothingSent`, and the
    /// pass reports the account's error.
    Account,
    /// The server read it and said no: failed at once.
    Refused,
    /// It may have gone: never sent again, only looked for.
    Unknown,
}

/// Reads a send's failure (see [`SendFailure`]). When in doubt it is
/// `Unknown`, which costs a question to the server, never a second copy.
pub fn classify_send_error(e: &BackendError) -> SendFailure {
    match e {
        BackendError::RateLimited | BackendError::NotSent(_) => SendFailure::NothingSent,
        BackendError::Auth(_) | BackendError::Config(_) => SendFailure::Account,
        BackendError::Refused(_) => SendFailure::Refused,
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


/// When a send whose outcome became unknown at `since` is looked for
/// again: with the outbox's backoff counted from `since`, and never later
/// than the end of [`UNSURE_FOR`], so the last question comes on time.
fn look_again_at(since: i64, now: i64) -> i64 {
    let end = since.saturating_add(UNSURE_FOR);
    let next = retry_at(since, now);
    if now < end { next.min(end) } else { next }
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
        let mut put_back = false;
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
                OutboxKind::Unsubscribe => {
                    let failed = report.outgoing_failed;
                    let step = self.unsubscribe_entry(&entry, report).await?;
                    put_back |= report.outgoing_failed > failed;
                    step
                }
            };
            if let Step::Stop = step {
                break;
            }
        }
        // An unsubscribe given up on moved its message back to Junk (a
        // queued action, see `Store::finish_outgoing`): sent now, not a pass
        // later.
        if put_back {
            self.push(report).await?;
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
        // It is never sent again, only looked for.
        if entry.state == OutboxState::Sending {
            let since = entry.unsure_since.unwrap_or(now);
            return match self.backend.find_sent(&message_id).await {
                Ok(Some(remote)) => {
                    self.finish(entry.id, OutboxOutcome::Sent { remote_id: Some(&remote) })?;
                    report.outgoing_sent += 1;
                    self.store_sent_copy(&remote).await?;
                    Ok(Step::Next)
                }
                Ok(None) if now.saturating_sub(since) >= UNSURE_FOR => {
                    self.finish(entry.id, OutboxOutcome::GaveUp { error: MAY_NOT_HAVE_BEEN_SENT })?;
                    report.outgoing_failed += 1;
                    Ok(Step::Next)
                }
                Ok(None) => {
                    let error = "not in Sent yet; looking again";
                    self.finish(entry.id, OutboxOutcome::Unknown { error, retry_at: look_again_at(since, now), since })?;
                    report.outgoing_waiting += 1;
                    Ok(Step::Next)
                }
                Err(e) if now.saturating_sub(since) >= UNSURE_GIVE_UP => {
                    // A day without an answer: the draft goes back to the
                    // owner rather than wait for ever.
                    self.finish(entry.id, OutboxOutcome::GaveUp { error: MAY_NOT_HAVE_BEEN_SENT })?;
                    report.outgoing_failed += 1;
                    match classify_send_error(&e) {
                        SendFailure::Account => Err(SyncError::Backend(e)),
                        _ => Ok(Step::Stop),
                    }
                }
                Err(e) => {
                    // The server cannot tell: wait and ask again.
                    let error = format!("waiting to ask the server whether it went: {e}");
                    self.finish(entry.id, OutboxOutcome::Unknown { error: &error, retry_at: look_again_at(since, now), since })?;
                    report.outgoing_waiting += 1;
                    match classify_send_error(&e) {
                        SendFailure::Account => Err(SyncError::Backend(e)),
                        _ => Ok(Step::Stop),
                    }
                }
            };
        }
        let raw = match std::fs::read(payload.message_path(self.outbox.unwrap_or(std::path::Path::new("")))) {
            Ok(raw) => raw,
            Err(e) => {
                // Only a Queued entry gets here: nothing was sent.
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
                    self.finish(entry.id, OutboxOutcome::Unknown { error: &error, retry_at: look_again_at(now, now), since: now })?;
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
    fn failures_are_read_on_the_side_of_never_sending_twice() {
        use BackendError as E;
        let c = |e: E| classify_send_error(&e);
        assert_eq!(c(E::RateLimited), SendFailure::NothingSent);
        assert_eq!(c(E::NotSent("dns error".into())), SendFailure::NothingSent);
        // Only the typed error says nothing went, never a reason's words.
        assert_eq!(c(E::Refused("nothing was sent: network: error sending request".into())), SendFailure::Refused);
        assert_eq!(c(E::Refused("the server did not send it: forbiddenFrom".into())), SendFailure::Refused);
        assert_eq!(c(E::Auth("password".into())), SendFailure::Account);
        assert_eq!(c(E::Config("url".into())), SendFailure::Account);
        for e in [E::Network("timeout".into()), E::Network("502 Bad Gateway".into()), E::Protocol("garbled".into()), E::CursorExpired] {
            assert_eq!(c(e), SendFailure::Unknown);
        }
    }

    #[test]
    fn an_unsure_send_is_looked_for_with_backoff_and_last_at_the_end() {
        assert_eq!(look_again_at(1000, 1000), 1030);
        assert_eq!(look_again_at(1000, 1600), 1900);
        assert_eq!(look_again_at(1000, 1850), 1900, "the last question comes when the time is up");
        assert_eq!(look_again_at(1000, 1950), 2250, "past the end (the server could not answer): on as before");
    }
}
