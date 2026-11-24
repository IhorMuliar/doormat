//! Writing what a sync brings: mailboxes, message upserts and removals.

use doormat_model::{Address, Cursor, FetchedMessage, Link, Mailbox, Role, Timestamp};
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
    /// The converter judged the text unable to stand in for the message
    /// (image-only mail): the reader offers the original instead.
    pub needs_original: bool,
    /// The one-time code found in the subject and text, shown on the row.
    pub code: Option<&'a str>,
    /// The day the message is good until (`doormat_text::find_until`), as
    /// that date at 00:00 UTC: a pin with one comes down by itself after it.
    pub until: Option<Timestamp>,
    /// The junk row's reason line, "Gmail: SPF pass"
    /// (`doormat_text::junk::Reasons::row_line`).
    pub junk_why: Option<&'a str>,
    /// The trustworthy one-click unsubscribe URL
    /// (`doormat_text::junk::unsubscribe`).
    pub unsubscribe: Option<&'a str>,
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
    /// When the write lock was taken, and where the store keeps the
    /// longest hold (see `Store::take_longest_write`).
    started: std::time::Instant,
    longest: &'a std::cell::Cell<std::time::Duration>,
}

impl<'a> SyncBatch<'a> {
    pub(crate) fn begin(
        conn: &'a mut Connection,
        longest: &'a std::cell::Cell<std::time::Duration>,
        account: AccountId,
    ) -> Result<Self> {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let started = std::time::Instant::now();
        let exists = tx
            .prepare_cached("SELECT 1 FROM accounts WHERE id = ?1")?
            .exists([account.0])?;
        if !exists {
            return Err(StoreError::UnknownAccount(account));
        }
        Ok(SyncBatch {
            tx,
            account,
            started,
            longest,
        })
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
    ///
    /// A message stored for the first time is recorded as an arrival in
    /// the same transaction (see
    /// [`Store::deliverable_arrivals`](crate::Store::deliverable_arrivals)),
    /// whichever kind of pass stores it, and only the first time its remote
    /// id is ever stored.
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

    /// Sets [`Account::verify_due`](crate::Account): the first page of a
    /// first full listing commits with it, so the check that follows the
    /// listing cannot be lost to a crash.
    pub fn set_verify_due(&mut self) -> Result<()> {
        self.tx
            .execute("UPDATE accounts SET verify_due = 1 WHERE id = ?1", [self.account.0])?;
        Ok(())
    }

    /// Stores the change cursor, so it commits with the changes it covers.
    pub fn set_cursor(&mut self, cursor: Option<&Cursor>) -> Result<()> {
        set_cursor(&self.tx, self.account, cursor)
    }

    /// The account's stored change cursor as this transaction sees it. A
    /// sync compares it with the cursor its page was pulled from before
    /// committing.
    pub fn cursor(&self) -> Result<Option<Cursor>> {
        let c: Option<String> = self
            .tx
            .prepare_cached("SELECT cursor FROM accounts WHERE id = ?1")?
            .query_row([self.account.0], |r| r.get(0))?;
        Ok(c.map(Cursor))
    }

    /// The account's write generation as this transaction sees it (see
    /// [`Store::sync_generation`](crate::Store::sync_generation)).
    pub fn generation(&self) -> Result<i64> {
        generation(&self.tx, self.account)
    }

    /// Commits everything in the batch and advances the account's write
    /// generation.
    pub fn commit(self) -> Result<()> {
        bump_generation(&self.tx, self.account)?;
        self.tx.commit()?;
        crate::note_write(self.longest, self.started);
        Ok(())
    }
}

pub(crate) fn generation(conn: &Connection, account: AccountId) -> Result<i64> {
    conn.prepare_cached("SELECT sync_gen FROM accounts WHERE id = ?1")?
        .query_row([account.0], |r| r.get(0))
        .optional()?
        .ok_or(StoreError::UnknownAccount(account))
}

pub(crate) fn bump_generation(conn: &Connection, account: AccountId) -> Result<()> {
    conn.prepare_cached("UPDATE accounts SET sync_gen = sync_gen + 1 WHERE id = ?1")?
        .execute([account.0])?;
    Ok(())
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
    bump_generation(conn, account)?;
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
                 sender_name = ?6, sender_email = ?7, subject = ?8, preview = ?9, fts_hash = ?10, code = ?11,
                 until = ?12, junk_why = ?13, unsubscribe = ?14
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
                hash,
                body.code,
                body.until,
                body.junk_why,
                body.unsubscribe
            ])?;
            (id, old_hash != hash)
        }
        None => {
            tx.prepare_cached(
                "INSERT INTO messages (account_id, remote_id, received_at, seen, flagged,
                 has_attachments, sender_name, sender_email, subject, preview, fts_hash, code,
                 until, junk_why, unsubscribe)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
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
                hash,
                body.code,
                body.until,
                body.junk_why,
                body.unsubscribe
            ])?;
            (tx.last_insert_rowid(), true)
        }
    };

    tx.prepare_cached(
        "INSERT OR REPLACE INTO message_details (message_id, thread_id, sent_at, size,
         message_id_header, in_reply_to, refs, from_addrs, to_addrs, cc_addrs, reply_to_addrs,
         delivered_to, list_unsubscribe, list_unsubscribe_post, authentication_results,
         spam_report, body_text, html, links, text_plain, needs_original, spam_score, dkim_signatures)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21,
                 ?22, ?23)",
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
        body.needs_original,
        m.spam_score,
        json_strings(&m.dkim_signatures),
    ])?;

    // Membership: exactly the server's list, then queued actions on top.
    tx.prepare_cached("DELETE FROM message_mailboxes WHERE message_id = ?1")?
        .execute([id])?;
    for remote in &m.mailbox_ids {
        let mailbox = mailbox_id(tx, account, remote)?;
        tx.prepare_cached("INSERT OR IGNORE INTO message_mailboxes (message_id, mailbox_id) VALUES (?1, ?2)")?
            .execute(params![id, mailbox])?;
    }

    write_attachments(tx, id, m, &index.sender, reindex)?;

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

    if existing.is_none() {
        tx.prepare_cached(
            "INSERT OR IGNORE INTO arrivals (account_id, remote_id, received_at, recorded_at) VALUES (?1, ?2, ?3, ?4)",
        )?
        .execute(params![account.0, m.remote_id, m.received_at, actions::now()])?;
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

/// Writes a message's attachment rows. When the list is the same as the
/// stored one (same order, references, names, types, sizes), the rows and
/// their ids are kept, so a sync that changed only flags or mailboxes never
/// moves a file in the Files list or breaks a page position; only their
/// date and, if the sender or subject changed, their index rows are
/// refreshed. Otherwise the list is replaced (the trigger drops the old
/// index rows). Every non-inline attachment is indexed, named or not, so
/// an unnamed file is still found by sender and subject.
fn write_attachments(tx: &Transaction<'_>, id: i64, m: &FetchedMessage, sender: &str, reindex: bool) -> Result<()> {
    type Stored = (i64, String, Option<String>, String, i64, bool);
    let stored: Vec<Stored> = tx
        .prepare_cached(
            "SELECT id, remote_ref, name, mime_type, size, inline FROM attachments WHERE message_id = ?1 ORDER BY id",
        )?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let same = stored.len() == m.attachments.len()
        && stored.iter().zip(&m.attachments).all(|(s, a)| {
            s.1 == a.remote_ref
                && s.2 == a.name
                && s.3 == a.mime_type
                && s.4 == i64::try_from(a.size).unwrap_or(i64::MAX)
                && s.5 == a.inline
        });
    let index = |row: i64, name: Option<&str>| -> Result<()> {
        tx.prepare_cached("INSERT INTO attachment_fts (rowid, name, sender, subject) VALUES (?1, ?2, ?3, ?4)")?
            .execute(params![row, name.unwrap_or(""), sender, m.subject])?;
        Ok(())
    };
    if same {
        tx.prepare_cached("UPDATE attachments SET received_at = ?2 WHERE message_id = ?1 AND received_at != ?2")?
            .execute(params![id, m.received_at])?;
        if reindex {
            for (row, _, name, _, _, inline) in &stored {
                if !inline {
                    tx.prepare_cached("DELETE FROM attachment_fts WHERE rowid = ?1")?.execute([row])?;
                    index(*row, name.as_deref())?;
                }
            }
        }
        return Ok(());
    }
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
        if !a.inline {
            index(tx.last_insert_rowid(), a.name.as_deref())?;
        }
    }
    Ok(())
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

/// Replaces a stored message's readable text, preview, links, code,
/// `needs_original` verdict, until date, junk reason and unsubscribe link
/// (the rest of `body` is ignored) and rewrites its rows in both full-text indexes,
/// leaving its id, mailboxes, markers, attachments and queued actions
/// alone. Returns whether it rewrote anything: only if something changed,
/// unless `always`, which rewrites the stored text and both index rows
/// regardless (a repair for a damaged index).
pub(crate) fn rewrite_text(tx: &Transaction<'_>, id: MessageId, body: &Body<'_>, always: bool) -> Result<bool> {
    type Row = (String, i64, String, String, String, String, String, String, Option<String>, bool, Option<String>);
    type Extra = (Option<Timestamp>, Option<String>, Option<String>);
    let row: Option<(Row, Extra)> = tx
        .prepare_cached(
            "SELECT m.subject, m.fts_hash, m.preview, d.body_text, d.links,
                    d.from_addrs, d.to_addrs, d.cc_addrs, d.delivered_to, d.needs_original, m.code,
                    m.until, m.junk_why, m.unsubscribe
             FROM messages m JOIN message_details d ON d.message_id = m.id WHERE m.id = ?1",
        )?
        .query_row([id.0], |r| {
            Ok((
                (
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                ),
                (r.get(11)?, r.get(12)?, r.get(13)?),
            ))
        })
        .optional()?;
    let Some((
        (subject, old_hash, old_preview, old_text, old_links, from, to, cc, delivered_to, old_needs, old_code),
        (old_until, old_why, old_unsubscribe),
    )) = row
    else {
        return Ok(false);
    };
    let preview = body.preview.map_or_else(|| preview(body.text), str::to_owned);
    let links = json_links(body.links);
    if !always
        && old_text == body.text
        && old_preview == preview
        && old_links == links
        && old_needs == body.needs_original
        && old_code.as_deref() == body.code
        && old_until == body.until
        && old_why.as_deref() == body.junk_why
        && old_unsubscribe.as_deref() == body.unsubscribe
    {
        return Ok(false);
    }
    let files: Vec<(i64, Option<String>)> = tx
        .prepare_cached("SELECT id, name FROM attachments WHERE message_id = ?1 AND inline = 0 ORDER BY id")?
        .query_map([id.0], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let names: Vec<&str> = files.iter().filter_map(|(_, n)| n.as_deref()).collect();
    let (from, to, cc) = (parse_addresses(&from)?, parse_addresses(&to)?, parse_addresses(&cc)?);
    let index = IndexText::parts(&subject, body.text, &from, &to, &cc, delivered_to.as_deref(), &names);
    let hash = index.hash();

    tx.prepare_cached("UPDATE message_details SET body_text = ?2, links = ?3, needs_original = ?4 WHERE message_id = ?1")?
        .execute(params![id.0, body.text, links, body.needs_original])?;
    tx.prepare_cached(
        "UPDATE messages SET preview = ?2, fts_hash = ?3, code = ?4, until = ?5, junk_why = ?6, unsubscribe = ?7
         WHERE id = ?1",
    )?
    .execute(params![id.0, preview, hash, body.code, body.until, body.junk_why, body.unsubscribe])?;
    if always || hash != old_hash {
        tx.prepare_cached("DELETE FROM message_fts WHERE rowid = ?1")?.execute([id.0])?;
        tx.prepare_cached(
            "INSERT INTO message_fts (rowid, subject, sender, recipients, body, attachments)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?
        .execute(params![id.0, subject, index.sender, index.recipients, body.text, index.files])?;
    }
    // The Files index holds name, sender and subject: rebuilt from what is
    // stored, so both indexes are consistent with the rewrite.
    for (row, name) in &files {
        tx.prepare_cached("DELETE FROM attachment_fts WHERE rowid = ?1")?.execute([row])?;
        tx.prepare_cached("INSERT INTO attachment_fts (rowid, name, sender, subject) VALUES (?1, ?2, ?3, ?4)")?
            .execute(params![row, name.as_deref().unwrap_or(""), index.sender, subject])?;
    }
    Ok(true)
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
        Self::parts(&m.subject, body, &m.from, &m.to, &m.cc, m.delivered_to.as_deref(), files)
    }

    fn parts(
        subject: &'a str,
        body: &'a str,
        from: &[Address],
        to: &[Address],
        cc: &[Address],
        delivered_to: Option<&str>,
        files: &[&str],
    ) -> Self {
        let mut recipients = addresses_text(to.iter().chain(cc));
        if let Some(d) = delivered_to {
            recipients.push(' ');
            recipients.push_str(d);
        }
        IndexText {
            subject,
            body,
            sender: addresses_text(from),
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
