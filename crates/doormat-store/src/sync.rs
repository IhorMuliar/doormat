//! Writing what a sync brings: mailboxes, message upserts and removals.

use doormat_model::{Address, Cursor, FetchedMessage, Link, Mailbox, Role};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::{AccountId, MessageId, Result, RoleRank, StoreError, actions};

/// Characters of body text kept as the list row's preview.
const PREVIEW_CHARS: usize = 200;

/// A message body as the store keeps it: the readable text with its links
/// and preview, and optionally the originals it was made from.
#[derive(Debug, Clone, Copy, Default)]
pub struct Body<'a> {
    /// The readable text; it feeds search and, without `preview`, the
    /// list row's preview.
    pub text: &'a str,
    /// The list row's preview line. `None` takes the start of `text`.
    pub preview: Option<&'a str>,
    /// Clickable ranges of `text`.
    pub links: &'a [Link],
    /// The original HTML, stored only when given.
    pub html: Option<&'a str>,
    /// The original `text/plain` part, stored only when given.
    pub text_plain: Option<&'a str>,
}

impl<'a> Body<'a> {
    /// Readable text alone: no links, no stored originals.
    pub fn text(text: &'a str) -> Self {
        Body {
            text,
            ..Body::default()
        }
    }
}

/// What [`SyncBatch::upsert`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Upserted {
    pub id: MessageId,
    /// True when the message was not stored before.
    pub created: bool,
}

/// One sync's worth of writes for one account, in one transaction.
///
/// Dropping the batch without [`commit`](SyncBatch::commit) rolls it back.
pub struct SyncBatch<'a> {
    tx: Transaction<'a>,
    account: AccountId,
}

impl<'a> SyncBatch<'a> {
    pub(crate) fn begin(conn: &'a mut Connection, account: AccountId) -> Result<Self> {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let exists = tx
            .prepare_cached("SELECT 1 FROM accounts WHERE id = ?1")?
            .exists([account.0])?;
        if !exists {
            return Err(StoreError::UnknownAccount(account));
        }
        Ok(SyncBatch { tx, account })
    }

    /// Inserts or updates a message, keyed by the account and the message's
    /// remote id; upserting the same message twice leaves the store as one
    /// upsert does. The message keeps its [`MessageId`] across updates.
    ///
    /// The body's text is the readable text (the caller converts HTML);
    /// see [`Body`] for the rest.
    ///
    /// Mailbox remote ids the store does not know yet get a placeholder
    /// mailbox with [`Role::Other`], filled in by the next
    /// [`Store::set_mailboxes`](crate::Store::set_mailboxes), so membership is
    /// never lost to the order in which a sync learns things.
    ///
    /// Actions still queued for this message are re-applied after the
    /// server's state is written (see the crate docs).
    pub fn upsert(&mut self, message: &FetchedMessage, body: &Body<'_>) -> Result<Upserted> {
        upsert(&self.tx, self.account, message, body)
    }

    /// Removes messages that no longer exist on the server, with their
    /// queued actions (there is nothing left to apply them to). Unknown ids
    /// are ignored. Returns how many messages were removed.
    pub fn remove(&mut self, remote_ids: &[doormat_model::RemoteId]) -> Result<usize> {
        let mut del = self
            .tx
            .prepare_cached("DELETE FROM messages WHERE account_id = ?1 AND remote_id = ?2")?;
        let mut ops = self
            .tx
            .prepare_cached("DELETE FROM pending_ops WHERE account_id = ?1 AND remote_id = ?2")?;
        let mut unfetched = self
            .tx
            .prepare_cached("DELETE FROM unfetched WHERE account_id = ?1 AND remote_id = ?2")?;
        let mut removed = 0;
        for id in remote_ids {
            removed += del.execute(params![self.account.0, id])?;
            ops.execute(params![self.account.0, id])?;
            unfetched.execute(params![self.account.0, id])?;
        }
        Ok(removed)
    }

    /// Records that a listed message could not be fetched in a usable form,
    /// so it is retried later (see [`Store::unfetched`]). Recording it
    /// again raises its attempt count.
    pub fn note_unfetched(&mut self, remote_id: &str, error: &str) -> Result<()> {
        self.tx
            .prepare_cached(
                "INSERT INTO unfetched (account_id, remote_id, error, attempts) VALUES (?1, ?2, ?3, 1)
                 ON CONFLICT (account_id, remote_id)
                 DO UPDATE SET error = excluded.error, attempts = attempts + 1",
            )?
            .execute(params![self.account.0, remote_id, error])?;
        Ok(())
    }

    /// Forgets unfetched messages the server no longer has. (A successful
    /// [`upsert`](SyncBatch::upsert) forgets its message by itself.)
    pub fn forget_unfetched(&mut self, remote_ids: &[doormat_model::RemoteId]) -> Result<()> {
        let mut stmt = self
            .tx
            .prepare_cached("DELETE FROM unfetched WHERE account_id = ?1 AND remote_id = ?2")?;
        for id in remote_ids {
            stmt.execute(params![self.account.0, id])?;
        }
        Ok(())
    }

    /// During a relisting ([`Store::begin_relist`]): records that the
    /// listing named these ids, in the same transaction as their page.
    pub fn mark_listed(&mut self, remote_ids: &[doormat_model::RemoteId]) -> Result<()> {
        let mut stmt = self
            .tx
            .prepare_cached("INSERT OR IGNORE INTO relist_seen (account_id, remote_id) VALUES (?1, ?2)")?;
        for id in remote_ids {
            stmt.execute(params![self.account.0, id])?;
        }
        Ok(())
    }

    /// Ends a relisting: clears [`Account::relisting`](crate::Account) and
    /// its marks. Commit it together with the removal of what the listing
    /// no longer contained.
    pub fn finish_relist(&mut self) -> Result<()> {
        self.tx
            .execute("UPDATE accounts SET relisting = 0 WHERE id = ?1", [self.account.0])?;
        self.tx
            .execute("DELETE FROM relist_seen WHERE account_id = ?1", [self.account.0])?;
        Ok(())
    }

    /// Stores the change cursor, so it commits with the changes it covers.
    pub fn set_cursor(&mut self, cursor: Option<&Cursor>) -> Result<()> {
        set_cursor(&self.tx, self.account, cursor)
    }

    /// Commits everything in the batch.
    pub fn commit(self) -> Result<()> {
        self.tx.commit()?;
        Ok(())
    }
}

pub(crate) fn set_cursor(conn: &Connection, account: AccountId, cursor: Option<&Cursor>) -> Result<()> {
    let n = conn.execute(
        "UPDATE accounts SET cursor = ?2 WHERE id = ?1",
        params![account.0, cursor.map(|c| c.0.as_str())],
    )?;
    if n == 0 {
        return Err(StoreError::UnknownAccount(account));
    }
    Ok(())
}

pub(crate) fn set_mailboxes(conn: &Connection, account: AccountId, mailboxes: &[Mailbox]) -> Result<()> {
    if !conn
        .prepare_cached("SELECT 1 FROM accounts WHERE id = ?1")?
        .exists([account.0])?
    {
        return Err(StoreError::UnknownAccount(account));
    }
    // Messages whose role may change: those in a mailbox being removed or
    // whose role changes. Collected before the change, recomputed after.
    conn.execute_batch("CREATE TEMP TABLE IF NOT EXISTS touched (id INTEGER PRIMARY KEY); DELETE FROM touched;")?;
    let mut existing = Vec::new();
    {
        let mut stmt = conn.prepare_cached("SELECT id, remote_id, role FROM mailboxes WHERE account_id = ?1")?;
        let rows = stmt.query_map([account.0], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))
        })?;
        for row in rows {
            existing.push(row?);
        }
    }
    let mut touch = conn.prepare_cached(
        "INSERT OR IGNORE INTO touched (id) SELECT message_id FROM message_mailboxes WHERE mailbox_id = ?1",
    )?;
    for (id, remote_id, role) in &existing {
        match mailboxes.iter().find(|m| &m.remote_id == remote_id) {
            Some(m) if RoleRank::encode(m.role) == *role => {}
            _ => {
                touch.execute([id])?;
            }
        }
    }
    let mut upsert = conn.prepare_cached(
        "INSERT INTO mailboxes (account_id, remote_id, name, role) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (account_id, remote_id) DO UPDATE SET name = excluded.name, role = excluded.role",
    )?;
    for m in mailboxes {
        upsert.execute(params![account.0, m.remote_id, m.name, RoleRank::encode(m.role)])?;
    }
    let mut delete = conn.prepare_cached("DELETE FROM mailboxes WHERE id = ?1")?;
    for (id, remote_id, _) in &existing {
        if !mailboxes.iter().any(|m| &m.remote_id == remote_id) {
            delete.execute([id])?;
        }
    }
    conn.execute(
        &format!("UPDATE messages SET role = ({ROLE_OF}) WHERE id IN (SELECT id FROM touched)"),
        [],
    )?;
    conn.execute("DELETE FROM touched", [])?;
    Ok(())
}

/// The list role of the message `messages.id`: the lowest rank among its
/// mailboxes.
pub(crate) const ROLE_OF: &str = "SELECT min(b.role) FROM message_mailboxes mm \
     JOIN mailboxes b ON b.id = mm.mailbox_id WHERE mm.message_id = messages.id";

fn upsert(tx: &Transaction<'_>, account: AccountId, m: &FetchedMessage, body: &Body<'_>) -> Result<Upserted> {
    let text = body.text;
    let existing: Option<(i64, i64)> = tx
        .prepare_cached("SELECT id, fts_hash FROM messages WHERE account_id = ?1 AND remote_id = ?2")?
        .query_row(params![account.0, m.remote_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;

    let files: Vec<&str> = m
        .attachments
        .iter()
        .filter(|a| !a.inline)
        .filter_map(|a| a.name.as_deref())
        .collect();
    let index = IndexText::new(m, text, &files);
    let hash = index.hash();

    let sender = m.from.first();
    let preview = body.preview.map_or_else(|| preview(text), str::to_owned);
    let has_files = m.attachments.iter().any(|a| !a.inline);
    let (id, reindex) = match existing {
        Some((id, old_hash)) => {
            tx.prepare_cached(
                "UPDATE messages SET received_at = ?2, seen = ?3, flagged = ?4, has_attachments = ?5,
                 sender_name = ?6, sender_email = ?7, subject = ?8, preview = ?9, fts_hash = ?10
                 WHERE id = ?1",
            )?
            .execute(params![
                id,
                m.received_at,
                m.seen,
                m.flagged,
                has_files,
                sender.and_then(|a| a.name.as_deref()),
                sender.map(|a| a.email.as_str()),
                m.subject,
                preview,
                hash
            ])?;
            (id, old_hash != hash)
        }
        None => {
            tx.prepare_cached(
                "INSERT INTO messages (account_id, remote_id, received_at, seen, flagged,
                 has_attachments, sender_name, sender_email, subject, preview, fts_hash)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            )?
            .execute(params![
                account.0,
                m.remote_id,
                m.received_at,
                m.seen,
                m.flagged,
                has_files,
                sender.and_then(|a| a.name.as_deref()),
                sender.map(|a| a.email.as_str()),
                m.subject,
                preview,
                hash
            ])?;
            (tx.last_insert_rowid(), true)
        }
    };

    tx.prepare_cached(
        "INSERT OR REPLACE INTO message_details (message_id, thread_id, sent_at, size,
         message_id_header, in_reply_to, refs, from_addrs, to_addrs, cc_addrs, reply_to_addrs,
         delivered_to, list_unsubscribe, list_unsubscribe_post, authentication_results,
         spam_report, body_text, html, links, text_plain)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)",
    )?
    .execute(params![
        id,
        m.thread_id,
        m.sent_at,
        i64::try_from(m.size).unwrap_or(i64::MAX),
        m.message_id,
        json_strings(&m.in_reply_to),
        json_strings(&m.references),
        json_addresses(&m.from),
        json_addresses(&m.to),
        json_addresses(&m.cc),
        json_addresses(&m.reply_to),
        m.delivered_to,
        m.list_unsubscribe,
        m.list_unsubscribe_post,
        m.authentication_results,
        m.spam_report,
        text,
        body.html,
        json_links(body.links),
        body.text_plain,
    ])?;

    // Membership: exactly the server's list, then queued actions on top.
    tx.prepare_cached("DELETE FROM message_mailboxes WHERE message_id = ?1")?
        .execute([id])?;
    for remote in &m.mailbox_ids {
        let mailbox = mailbox_id(tx, account, remote)?;
        tx.prepare_cached("INSERT OR IGNORE INTO message_mailboxes (message_id, mailbox_id) VALUES (?1, ?2)")?
            .execute(params![id, mailbox])?;
    }

    // Attachments are replaced as a whole (the trigger drops their index
    // rows); their ids change, which nothing outside holds on to for long.
    tx.prepare_cached("DELETE FROM attachments WHERE message_id = ?1")?
        .execute([id])?;
    for a in &m.attachments {
        tx.prepare_cached(
            "INSERT INTO attachments (message_id, received_at, remote_ref, name, mime_type, size, inline)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?
        .execute(params![
            id,
            m.received_at,
            a.remote_ref,
            a.name,
            a.mime_type,
            i64::try_from(a.size).unwrap_or(i64::MAX),
            a.inline
        ])?;
        if let (false, Some(name)) = (a.inline, &a.name) {
            tx.prepare_cached("INSERT INTO attachment_fts (rowid, name, sender, subject) VALUES (?1, ?2, ?3, ?4)")?
                .execute(params![tx.last_insert_rowid(), name, index.sender, m.subject])?;
        }
    }

    if reindex {
        // A changed message's old row goes first; new rows are inserted.
        if existing.is_some() {
            tx.prepare_cached("DELETE FROM message_fts WHERE rowid = ?1")?
                .execute([id])?;
        }
        tx.prepare_cached(
            "INSERT INTO message_fts (rowid, subject, sender, recipients, body, attachments)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?
        .execute(params![id, m.subject, index.sender, index.recipients, text, index.files])?;
    }

    actions::reapply_pending(tx, account, &m.remote_id, MessageId(id))?;
    refresh_role(tx, MessageId(id))?;
    tx.prepare_cached("DELETE FROM unfetched WHERE account_id = ?1 AND remote_id = ?2")?
        .execute(params![account.0, m.remote_id])?;
    Ok(Upserted {
        id: MessageId(id),
        created: existing.is_none(),
    })
}

pub(crate) fn refresh_role(conn: &Connection, id: MessageId) -> Result<()> {
    conn.prepare_cached(&format!("UPDATE messages SET role = ({ROLE_OF}) WHERE id = ?1"))?
        .execute([id.0])?;
    Ok(())
}

/// The local id of a mailbox, creating a placeholder for an unknown one.
fn mailbox_id(conn: &Connection, account: AccountId, remote: &str) -> Result<i64> {
    let found: Option<i64> = conn
        .prepare_cached("SELECT id FROM mailboxes WHERE account_id = ?1 AND remote_id = ?2")?
        .query_row(params![account.0, remote], |r| r.get(0))
        .optional()?;
    if let Some(id) = found {
        return Ok(id);
    }
    conn.prepare_cached("INSERT INTO mailboxes (account_id, remote_id, name, role) VALUES (?1, ?2, ?2, ?3)")?
        .execute(params![account.0, remote, RoleRank::encode(Role::Other)])?;
    Ok(conn.last_insert_rowid())
}

/// The id of the account's mailbox with `role`, if it has one.
pub(crate) fn mailbox_with_role(conn: &Connection, account: AccountId, role: Role) -> Result<i64> {
    conn.prepare_cached("SELECT id FROM mailboxes WHERE account_id = ?1 AND role = ?2 ORDER BY id LIMIT 1")?
        .query_row(params![account.0, RoleRank::encode(role)], |r| r.get(0))
        .optional()?
        .ok_or(StoreError::MissingMailbox { account, role })
}

/// The searchable text of a message beyond subject and body.
struct IndexText<'a> {
    subject: &'a str,
    body: &'a str,
    sender: String,
    recipients: String,
    files: String,
}

impl<'a> IndexText<'a> {
    fn new(m: &'a FetchedMessage, body: &'a str, files: &[&str]) -> Self {
        let recipients = {
            let mut s = addresses_text(m.to.iter().chain(&m.cc));
            if let Some(d) = &m.delivered_to {
                s.push(' ');
                s.push_str(d);
            }
            s
        };
        IndexText {
            subject: &m.subject,
            body,
            sender: addresses_text(&m.from),
            recipients,
            files: files.join(" "),
        }
    }

    /// FNV-1a over every indexed column, so a re-sync that changed only
    /// flags or mailboxes skips rewriting the message's index row.
    fn hash(&self) -> i64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for part in [self.subject, self.body, &self.sender, &self.recipients, &self.files] {
            for b in part.bytes().chain(std::iter::once(0)) {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        h as i64
    }
}

fn addresses_text<'a>(addrs: impl IntoIterator<Item = &'a Address>) -> String {
    let mut s = String::new();
    for a in addrs {
        if let Some(name) = &a.name {
            s.push_str(name);
            s.push(' ');
        }
        s.push_str(&a.email);
        s.push(' ');
    }
    s
}

/// The first [`PREVIEW_CHARS`] characters of `text` with runs of whitespace
/// collapsed to one space.
fn preview(text: &str) -> String {
    let mut out = String::new();
    let mut count = 0;
    for word in text.split_whitespace() {
        if count > 0 {
            out.push(' ');
            count += 1;
        }
        for c in word.chars() {
            if count >= PREVIEW_CHARS {
                return out;
            }
            out.push(c);
            count += 1;
        }
        if count >= PREVIEW_CHARS {
            break;
        }
    }
    out
}

fn json_strings(v: &[String]) -> String {
    serde_json::to_string(v).expect("strings serialize")
}

fn json_addresses(v: &[Address]) -> String {
    let pairs: Vec<(Option<&str>, &str)> = v.iter().map(|a| (a.name.as_deref(), a.email.as_str())).collect();
    serde_json::to_string(&pairs).expect("addresses serialize")
}

fn json_links(v: &[Link]) -> String {
    let triples: Vec<(u32, u32, &str)> = v.iter().map(|l| (l.start, l.end, l.url.as_str())).collect();
    serde_json::to_string(&triples).expect("links serialize")
}

pub(crate) fn parse_links(s: &str) -> Result<Vec<Link>> {
    let triples: Vec<(u32, u32, String)> =
        serde_json::from_str(s).map_err(|e| StoreError::Corrupt(format!("links: {e}")))?;
    Ok(triples.into_iter().map(|(start, end, url)| Link { start, end, url }).collect())
}

pub(crate) fn parse_strings(s: &str) -> Result<Vec<String>> {
    serde_json::from_str(s).map_err(|e| StoreError::Corrupt(format!("string list: {e}")))
}

pub(crate) fn parse_addresses(s: &str) -> Result<Vec<Address>> {
    let pairs: Vec<(Option<String>, String)> =
        serde_json::from_str(s).map_err(|e| StoreError::Corrupt(format!("address list: {e}")))?;
    Ok(pairs.into_iter().map(|(name, email)| Address { name, email }).collect())
}

#[cfg(test)]
mod tests {
    use super::preview;

    #[test]
    fn preview_collapses_whitespace_and_truncates_on_chars() {
        assert_eq!(preview("  a\n\n b\tc  "), "a b c");
        let long = "й".repeat(500);
        assert_eq!(preview(&long).chars().count(), 200);
    }
}
