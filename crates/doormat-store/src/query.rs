//! Reading: the lists, one message, and search.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

use doormat_model::{AttachmentMeta, Role, Timestamp};
use rusqlite::{OptionalExtension, Row, params};

use crate::{
    AccountId, AttachmentId, ListPosition, Message, MessageId, Result, RoleRank, Store, sync,
};
use rusqlite::Connection;

/// A list the window shows. Each spans every account, newest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ListKind {
    /// Messages whose list role is Inbox.
    Inbox,
    /// Messages whose list role is Junk.
    Junk,
    /// Junk that is not seen yet: the end of the catch-up list, and the
    /// count the window shows. Read through its own partial index
    /// (`messages_junk_unseen`).
    UnseenJunk,
    /// Flagged (kept) messages, wherever they are, except in Trash or Junk:
    /// mail thrown away or judged spam is not "kept".
    Flagged,
    /// The board: pins, which are flagged messages out of the inbox (and
    /// not in Junk or Trash). Mail flagged while still in the inbox stays
    /// on the mat and is not on the board. In [`Store::list`] newest first,
    /// like every list; [`Store::board`] splits and orders it the way the
    /// board shows it.
    Board,
}

/// One row of a list or of search results: just what the row shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageRow {
    pub id: MessageId,
    pub account: AccountId,
    pub received_at: Timestamp,
    /// The first `From` address.
    pub sender_name: Option<String>,
    pub sender_email: Option<String>,
    pub subject: String,
    /// The first 200 characters of the readable text, whitespace collapsed.
    pub preview: String,
    pub seen: bool,
    pub flagged: bool,
    /// Has at least one attachment that is not an inline image.
    pub has_attachments: bool,
    /// The name of the first of those, when it has one.
    pub file_name: Option<String>,
    /// The one-time code in the message, if the converter found one.
    pub code: Option<String>,
    /// The message's list role, so search results can be labelled (Trash,
    /// Junk, dismissed = Archive). `None` when it is in no mailbox.
    pub role: Option<Role>,
    /// The day the message is good until, as that date at 00:00 UTC (see
    /// `Body::until`).
    pub until: Option<Timestamp>,
    /// The junk row's reason line, "Gmail: SPF pass".
    pub junk_why: Option<String>,
    /// A trustworthy one-click unsubscribe is stored for it.
    pub can_unsubscribe: bool,
}

impl MessageRow {
    /// This row's place in its list, to continue a page after it.
    pub fn position(&self) -> ListPosition {
        ListPosition { received_at: self.received_at, id: self.id.0 }
    }
}

/// One result of Files mode: an attachment with the message it came with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentRow {
    pub id: AttachmentId,
    pub message: MessageRow,
    pub name: Option<String>,
    pub mime_type: String,
    pub size: u64,
    /// What the backend needs to download it.
    pub remote_ref: String,
}

impl AttachmentRow {
    /// This row's place in the Files list, to continue a page after it.
    pub fn position(&self) -> ListPosition {
        ListPosition { received_at: self.message.received_at, id: self.id.0 }
    }
}

/// The catch-up list as one snapshot: the inbox and the unseen junk (each up
/// to the limit asked for), how many each holds in all, and a fingerprint
/// of all of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatchUp {
    pub inbox: Vec<MessageRow>,
    pub unseen_junk: Vec<MessageRow>,
    pub inbox_count: u64,
    pub unseen_junk_count: u64,
    /// A hash of everything above: two reads with the same fingerprint
    /// show the window the same thing. The sync loop compares it with the
    /// window's last read to tell whether another process changed what is
    /// on screen.
    pub fingerprint: u64,
}

/// FNV-1a over the visible columns of the rows and the counts.
fn fingerprint(lists: [&[MessageRow]; 2], counts: [u64; 2]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |bytes: &[u8]| {
        for b in bytes.iter().chain(std::iter::once(&0xff)) {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    for (list, count) in lists.iter().zip(counts) {
        eat(&count.to_le_bytes());
        for r in *list {
            eat(&r.id.0.to_le_bytes());
            eat(&r.account.0.to_le_bytes());
            eat(&r.received_at.to_le_bytes());
            eat(&[r.seen as u8, r.flagged as u8, r.has_attachments as u8, r.role.map_or(255, RoleRank::encode) as u8]);
            eat(r.sender_name.as_deref().unwrap_or("").as_bytes());
            eat(r.sender_email.as_deref().unwrap_or("").as_bytes());
            eat(r.subject.as_bytes());
            eat(r.preview.as_bytes());
            eat(r.code.as_deref().unwrap_or("").as_bytes());
            eat(r.file_name.as_deref().unwrap_or("").as_bytes());
            eat(&r.until.unwrap_or(i64::MIN).to_le_bytes());
            eat(r.junk_why.as_deref().unwrap_or("").as_bytes());
            eat(&[r.can_unsubscribe as u8]);
        }
    }
    h
}

/// How many of an account's messages have one list role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoleCount {
    pub account: AccountId,
    /// `None` for messages in no mailbox.
    pub role: Option<Role>,
    pub messages: u64,
    /// Flagged messages among them.
    pub flagged: u64,
}

/// Terms beyond this many are ignored; nobody types them, and a pasted
/// paragraph should not turn into a hundred-way intersection.
const MAX_TERMS: usize = 16;

/// Turns what the owner typed into an FTS5 query, or `None` when nothing
/// searchable is left.
///
/// Every whitespace-separated word becomes a quoted string with a prefix
/// star, and all must match (in any column). Inside quotes FTS5 treats
/// every character literally, so operators, brackets, colons and stray
/// quotes (doubled) are just text, and no input can be a syntax error. A
/// word with inner punctuation becomes a phrase whose last token is a
/// prefix: `amazon.co` matches `amazon.com`, `п'ять` matches `пʼять`. Words
/// with no letter or digit the tokenizer keeps are dropped (a lone `ʼ`,
/// which the tokenizer treats as a separator, counts as none), because an
/// empty phrase would match nothing and empty the whole result.
pub fn fts_query(input: &str) -> Option<String> {
    // Control characters (NUL included, which would end the query string
    // inside FTS5) separate words like spaces do.
    let terms: Vec<String> = typed_words(input)
        .map(|w| format!("\"{}\"*", w.replace('"', "\"\"")))
        .collect();
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" AND "))
    }
}

/// A character that makes a token for the index's tokenizer (see
/// [`crate::fold`]): a word with none of them cannot match anything.
fn is_token_char(c: char) -> bool {
    crate::fold::is_token_char(c)
}

/// The typed words of `input` as `fts_query` takes them (split on
/// whitespace and control characters, words with no token character
/// dropped, at most [`MAX_TERMS`]).
fn typed_words(input: &str) -> impl Iterator<Item = &str> {
    input
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| w.chars().any(is_token_char))
        .take(MAX_TERMS)
}

const ROW_COLUMNS: &str = "m.id, m.account_id, m.received_at, m.sender_name, m.sender_email, \
     m.subject, m.preview, m.seen, m.flagged, m.has_attachments, m.role, m.code, \
     m.until, m.junk_why, m.unsubscribe IS NOT NULL, \
     CASE WHEN m.has_attachments THEN (SELECT f.name FROM attachments f \
     WHERE f.message_id = m.id AND f.inline = 0 ORDER BY f.id LIMIT 1) END";

/// The list of every file (`search_files_with` with nothing typed) leaves
/// out calendar invites: each is an "invite.ics" of its own and says
/// nothing its mail does not, and there are many. The other files of the
/// same mail are listed, and typing finds the invites too.
const NOT_INVITE: &str =
    "a.mime_type NOT IN ('text/calendar', 'application/ics') AND coalesce(a.name, '') NOT LIKE '%.ics'";

/// How many columns [`ROW_COLUMNS`] has: columns selected after them start
/// at this index.
const ROW_WIDTH: usize = 16;

fn message_row(r: &Row<'_>) -> rusqlite::Result<(MessageRow, Option<i64>)> {
    Ok((
        MessageRow {
            id: MessageId(r.get(0)?),
            account: AccountId(r.get(1)?),
            received_at: r.get(2)?,
            sender_name: r.get(3)?,
            sender_email: r.get(4)?,
            subject: r.get(5)?,
            preview: r.get(6)?,
            seen: r.get(7)?,
            flagged: r.get(8)?,
            has_attachments: r.get(9)?,
            code: r.get(11)?,
            role: None,
            until: r.get(12)?,
            junk_why: r.get(13)?,
            can_unsubscribe: r.get(14)?,
            file_name: r.get(15)?,
        },
        r.get(10)?,
    ))
}

fn finish(row: (MessageRow, Option<i64>)) -> Result<MessageRow> {
    let (mut row, role) = row;
    row.role = role.map(RoleRank::decode).transpose()?;
    Ok(row)
}

/// The `WHERE` condition of a list, with `prefix` before each column. The
/// conditions are literal so that SQLite can match them to the partial
/// index of unseen junk (`messages_junk_unseen`).
fn list_filter(kind: ListKind, prefix: &str) -> String {
    let p = prefix;
    match kind {
        ListKind::Inbox => format!("{p}role = {}", RoleRank::INBOX),
        ListKind::Junk => format!("{p}role = {}", RoleRank::JUNK),
        ListKind::UnseenJunk => format!("{p}role = {} AND {p}seen = 0", RoleRank::JUNK),
        // Trash and Junk rank below everything else.
        ListKind::Flagged => format!("{p}flagged = 1 AND ({p}role IS NULL OR {p}role > {})", RoleRank::JUNK),
        // Inbox ranks right after Junk: "after the inbox" leaves out all three.
        ListKind::Board => format!("{p}flagged = 1 AND ({p}role IS NULL OR {p}role > {})", RoleRank::INBOX),
    }
}

/// The board's condition (see [`ListKind::Board`]), for the board's
/// expiry.
pub(crate) fn board_filter(prefix: &str) -> String {
    list_filter(ListKind::Board, prefix)
}

/// The index a list must be read through, when the planner cannot be left
/// to choose. Without statistics SQLite takes `messages_role` for unseen
/// junk, which walks every junk message, seen or not, to find the unseen
/// few; the partial index holds exactly those.
fn list_index(kind: ListKind) -> &'static str {
    match kind {
        ListKind::UnseenJunk => "INDEXED BY messages_junk_unseen",
        // Pins are a few of all the mail; without this the planner walks
        // every message out of the inbox (`messages_role`) to find them.
        ListKind::Board => "INDEXED BY messages_flagged",
        ListKind::Inbox | ListKind::Junk | ListKind::Flagged => "",
    }
}

/// The keyset bound for "rows after `before`" in newest-first order.
fn bound(before: Option<ListPosition>) -> (i64, i64) {
    before.map_or((i64::MAX, i64::MAX), |p| (p.received_at, p.id))
}

/// The condition under which the message `m` is worth a notification now:
/// in the inbox (so not junk), unseen, nothing queued for it here, and
/// received at or after `?1`.
pub(crate) fn worth_announcing() -> String {
    format!(
        "m.role = {} AND m.seen = 0 AND m.received_at >= ?1
         AND NOT EXISTS (SELECT 1 FROM pending_ops p
                         WHERE p.account_id = m.account_id AND p.remote_id = m.remote_id)",
        RoleRank::INBOX
    )
}

/// The rows of waiting arrivals worth a notification as of now (see
/// `Store::deliverable_arrivals`), newest first, inside the caller's
/// transaction.
pub(crate) fn announceable(conn: &Connection, not_before: Timestamp) -> Result<Vec<MessageRow>> {
    let sql = format!(
        "SELECT {ROW_COLUMNS} FROM arrivals a
         JOIN messages m ON m.account_id = a.account_id AND m.remote_id = a.remote_id
         WHERE a.state = 0 AND {}
         ORDER BY m.received_at DESC, m.id DESC",
        worth_announcing()
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    let rows = stmt.query_map([not_before], message_row)?;
    rows.map(|r| finish(r?)).collect()
}

/// One message's list row inside the caller's transaction.
pub(crate) fn row_in(conn: &Connection, id: MessageId) -> Result<Option<MessageRow>> {
    let sql = format!("SELECT {ROW_COLUMNS} FROM messages m WHERE m.id = ?1");
    let row = conn.prepare_cached(&sql)?.query_row([id.0], message_row).optional()?;
    row.map(finish).transpose()
}

impl Store {
    /// One message's list row, or `None` when it is not stored (any more):
    /// what a notification shows, read again to act on it or to withdraw
    /// it once the message was dealt with elsewhere.
    pub fn row(&self, id: MessageId) -> Result<Option<MessageRow>> {
        row_in(&self.conn, id)
    }

    /// Up to `limit` rows of a list, newest first, starting after `before`
    /// (the position of the previous page's last row) when given.
    pub fn list(&self, kind: ListKind, limit: usize, before: Option<ListPosition>) -> Result<Vec<MessageRow>> {
        let filter = list_filter(kind, "m.");
        let index = list_index(kind);
        let sql = format!(
            "SELECT {ROW_COLUMNS} FROM messages m {index} WHERE {filter} AND (m.received_at, m.id) < (?1, ?2)
             ORDER BY m.received_at DESC, m.id DESC LIMIT ?3"
        );
        let (at, id) = bound(before);
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![at, id, limit as i64], message_row)?;
        rows.map(|r| finish(r?)).collect()
    }

    /// The catch-up list: up to `limit` inbox rows and up to `limit` unseen
    /// junk rows, newest first, with both counts, from one snapshot.
    pub fn catch_up(&self, limit: usize) -> Result<CatchUp> {
        self.snapshot(|s| {
            let inbox = s.list(ListKind::Inbox, limit, None)?;
            let unseen_junk = s.list(ListKind::UnseenJunk, limit, None)?;
            let inbox_count = s.count(ListKind::Inbox)?;
            let unseen_junk_count = s.count(ListKind::UnseenJunk)?;
            let fingerprint = fingerprint([&inbox, &unseen_junk], [inbox_count, unseen_junk_count]);
            Ok(CatchUp {
                inbox,
                unseen_junk,
                inbox_count,
                unseen_junk_count,
                fingerprint,
            })
        })
    }

    /// How many messages a list holds, e.g. for the junk count.
    pub fn count(&self, kind: ListKind) -> Result<u64> {
        let sql = format!("SELECT count(*) FROM messages {} WHERE {}", list_index(kind), list_filter(kind, ""));
        let n: i64 = self.conn.prepare_cached(&sql)?.query_row([], |r| r.get(0))?;
        Ok(n as u64)
    }

    /// Message counts by account and list role, for statistics.
    pub fn role_counts(&self) -> Result<Vec<RoleCount>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT account_id, role, count(*), sum(flagged) FROM messages
             GROUP BY account_id, role ORDER BY account_id, role",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (account, role, n, flagged) = row?;
            out.push(RoleCount {
                account: AccountId(account),
                role: role.map(RoleRank::decode).transpose()?,
                messages: n.max(0) as u64,
                flagged: flagged.max(0) as u64,
            });
        }
        Ok(out)
    }

    /// One message in full, its stored originals included, or `None` if
    /// there is no such id.
    pub fn message(&self, id: MessageId) -> Result<Option<Message>> {
        self.read_message(id, true)
    }

    /// One message as the reader shows it: like [`Store::message`] without
    /// reading the stored originals ([`Message::html`] and
    /// [`Message::text_plain`] are `None`; [`Message::has_original_html`]
    /// still says whether there is one). The originals can be hundreds of
    /// kilobytes and opening a message never needs them.
    pub fn message_for_reading(&self, id: MessageId) -> Result<Option<Message>> {
        self.read_message(id, false)
    }

    fn read_message(&self, id: MessageId, originals: bool) -> Result<Option<Message>> {
        // Three queries (the row, its mailboxes, its attachments) from one
        // snapshot, so a sync committing between them cannot mix two states.
        self.snapshot(|s| s.read_message_in(id, originals))
    }

    fn read_message_in(&self, id: MessageId, originals: bool) -> Result<Option<Message>> {
        let row = self
            .conn
            .prepare_cached(
                "SELECT m.account_id, m.remote_id, m.role, m.seen, m.flagged, m.received_at, m.subject,
                 d.thread_id, d.sent_at, d.size, d.message_id_header, d.in_reply_to, d.refs,
                 d.from_addrs, d.to_addrs, d.cc_addrs, d.reply_to_addrs, d.delivered_to,
                 d.list_unsubscribe, d.list_unsubscribe_post, d.authentication_results,
                 d.spam_report, d.body_text, CASE WHEN ?2 THEN d.html END, d.links,
                 CASE WHEN ?2 THEN d.text_plain END, d.html IS NOT NULL, d.needs_original, m.preview, m.code,
                 m.until, m.junk_why, m.unsubscribe, d.spam_score, d.dkim_signatures
                 FROM messages m JOIN message_details d ON d.message_id = m.id WHERE m.id = ?1",
            )?
            .query_row(params![id.0, originals], |r| {
                Ok((
                    (
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                        r.get::<_, bool>(3)?,
                        r.get::<_, bool>(4)?,
                        r.get::<_, i64>(5)?,
                        r.get::<_, String>(6)?,
                    ),
                    (
                        r.get::<_, Option<String>>(7)?,
                        r.get::<_, Option<i64>>(8)?,
                        r.get::<_, i64>(9)?,
                        r.get::<_, Option<String>>(10)?,
                        r.get::<_, String>(11)?,
                        r.get::<_, String>(12)?,
                    ),
                    (
                        r.get::<_, String>(13)?,
                        r.get::<_, String>(14)?,
                        r.get::<_, String>(15)?,
                        r.get::<_, String>(16)?,
                        r.get::<_, Option<String>>(17)?,
                    ),
                    (
                        r.get::<_, Option<String>>(18)?,
                        r.get::<_, Option<String>>(19)?,
                        r.get::<_, Option<String>>(20)?,
                        r.get::<_, Option<String>>(21)?,
                        r.get::<_, String>(22)?,
                        r.get::<_, Option<String>>(23)?,
                        r.get::<_, String>(24)?,
                        r.get::<_, Option<String>>(25)?,
                    ),
                    (
                        r.get::<_, bool>(26)?,
                        r.get::<_, bool>(27)?,
                        r.get::<_, String>(28)?,
                        r.get::<_, Option<String>>(29)?,
                    ),
                    (
                        r.get::<_, Option<i64>>(30)?,
                        r.get::<_, Option<String>>(31)?,
                        r.get::<_, Option<String>>(32)?,
                        r.get::<_, Option<String>>(33)?,
                        r.get::<_, String>(34)?,
                    ),
                ))
            })
            .optional()?;
        let Some((
            (account, remote_id, role, seen, flagged, received_at, subject),
            (thread_id, sent_at, size, message_id, in_reply_to, refs),
            (from, to, cc, reply_to, delivered_to),
            (list_unsubscribe, list_unsubscribe_post, authentication_results, spam_report, text, html, links, text_plain),
            (has_original_html, needs_original, preview, code),
            (until, junk_why, unsubscribe, spam_score, dkim_signatures),
        )) = row
        else {
            return Ok(None);
        };

        let mut mailboxes = Vec::new();
        {
            let mut stmt = self.conn.prepare_cached(
                "SELECT b.remote_id, b.role FROM message_mailboxes mm JOIN mailboxes b ON b.id = mm.mailbox_id
                 WHERE mm.message_id = ?1 ORDER BY b.id",
            )?;
            let rows = stmt.query_map([id.0], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
            for row in rows {
                let (remote, role) = row?;
                mailboxes.push((remote, RoleRank::decode(role)?));
            }
        }

        let mut attachments = Vec::new();
        {
            let mut stmt = self.conn.prepare_cached(
                "SELECT id, remote_ref, name, mime_type, size, inline FROM attachments
                 WHERE message_id = ?1 ORDER BY id",
            )?;
            let rows = stmt.query_map([id.0], |r| {
                Ok((
                    AttachmentId(r.get(0)?),
                    AttachmentMeta {
                        remote_ref: r.get(1)?,
                        name: r.get(2)?,
                        mime_type: r.get(3)?,
                        size: r.get::<_, i64>(4)?.max(0) as u64,
                        inline: r.get(5)?,
                    },
                ))
            })?;
            for row in rows {
                attachments.push(row?);
            }
        }

        Ok(Some(Message {
            id,
            account: AccountId(account),
            remote_id,
            thread_id,
            mailboxes,
            role: role.map(RoleRank::decode).transpose()?,
            seen,
            flagged,
            received_at,
            sent_at,
            size: size.max(0) as u64,
            message_id,
            in_reply_to: sync::parse_strings(&in_reply_to)?,
            references: sync::parse_strings(&refs)?,
            from: sync::parse_addresses(&from)?,
            to: sync::parse_addresses(&to)?,
            cc: sync::parse_addresses(&cc)?,
            reply_to: sync::parse_addresses(&reply_to)?,
            delivered_to,
            subject,
            preview,
            text,
            links: sync::parse_links(&links)?,
            html,
            text_plain,
            has_original_html,
            needs_original,
            code,
            attachments,
            list_unsubscribe,
            list_unsubscribe_post,
            authentication_results,
            spam_report,
            spam_score,
            dkim_signatures: sync::parse_strings(&dkim_signatures)?,
            until,
            junk_why,
            unsubscribe,
        }))
    }

    /// Messages matching what the owner typed, across every account and
    /// every mailbox (dismissed, Trash and Junk included, each labelled by
    /// [`MessageRow::role`]), newest first.
    ///
    /// Every typed word must match the start of a word in the subject, the
    /// sender's name or address, the recipients (including the address the
    /// message was delivered to), the readable text or an attachment's file
    /// name. Case and Latin diacritics are ignored. Any input is safe; input
    /// with nothing searchable returns no rows. Pages continue with
    /// `before` = the last row's id.
    pub fn search(&self, query: &str, limit: usize, before: Option<ListPosition>) -> Result<Vec<MessageRow>> {
        let Some(fts) = fts_query(query) else {
            return Ok(Vec::new());
        };
        // The inner query orders every match by date through the narrow
        // `messages_time` index; only the page's rows are read in full.
        let sql = format!(
            "SELECT {ROW_COLUMNS} FROM messages m WHERE m.id IN (
                 SELECT s.id FROM message_fts JOIN messages s INDEXED BY messages_time
                     ON s.id = message_fts.rowid
                 WHERE message_fts MATCH ?1 AND (s.received_at, s.id) < (?2, ?3)
                 ORDER BY s.received_at DESC, s.id DESC LIMIT ?4)
             ORDER BY m.received_at DESC, m.id DESC"
        );
        let (at, id) = bound(before);
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![fts, at, id, limit as i64], message_row)?;
        rows.map(|r| finish(r?)).collect()
    }

    /// Files mode: attachments (not inline images) whose file name, sender
    /// or message subject match every typed word by prefix, newest first.
    /// An empty query lists every file. Same rules as [`Store::search`].
    pub fn search_files(
        &self,
        query: &str,
        limit: usize,
        before: Option<ListPosition>,
    ) -> Result<Vec<AttachmentRow>> {
        let fts = fts_query(query);
        if fts.is_none() && !query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let ids = if fts.is_some() {
            "SELECT a.id FROM attachment_fts JOIN attachments a ON a.id = attachment_fts.rowid
             WHERE attachment_fts MATCH ?4 AND (a.received_at, a.id) < (?1, ?2)
             ORDER BY a.received_at DESC, a.id DESC LIMIT ?3"
        } else {
            "SELECT a.id FROM attachments a
             WHERE a.inline = 0 AND (a.received_at, a.id) < (?1, ?2) AND ?4 IS NULL
             ORDER BY a.received_at DESC, a.id DESC LIMIT ?3"
        };
        let sql = format!(
            "SELECT {ROW_COLUMNS}, a.id, a.name, a.mime_type, a.size, a.remote_ref
             FROM attachments a JOIN messages m ON m.id = a.message_id
             WHERE a.id IN ({ids}) ORDER BY a.received_at DESC, a.id DESC"
        );
        let (at, id) = bound(before);
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![at, id, limit as i64, fts], |r| {
            Ok((
                message_row(r)?,
                AttachmentId(r.get(ROW_WIDTH)?),
                r.get::<_, Option<String>>(ROW_WIDTH + 1)?,
                r.get::<_, String>(ROW_WIDTH + 2)?,
                r.get::<_, i64>(ROW_WIDTH + 3)?,
                r.get::<_, String>(ROW_WIDTH + 4)?,
            ))
        })?;
        rows.map(|r| {
            let (row, id, name, mime_type, size, remote_ref) = r?;
            Ok(AttachmentRow {
                id,
                message: finish(row)?,
                name,
                mime_type,
                size: size.max(0) as u64,
                remote_ref,
            })
        })
        .collect()
    }
}

/// What narrows a search besides the typed words.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct SearchOptions {
    /// Erased mail (Trash) is left out unless this is set.
    pub include_trash: bool,
    /// Only mail from this sender address (compared without case).
    pub sender: Option<String>,
}

/// One sender among a search's matches, for the "Only from" chips.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SenderCount {
    /// The display name of the sender's newest matching message, if any.
    pub name: Option<String>,
    /// The address, as stored (the chip filters by it).
    pub email: String,
    /// How many matches are from it, across all of them (not one page).
    pub messages: u64,
}

/// A highlighted range of a text: the UTF-8 bytes `start..end`, always on
/// character boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Mark {
    pub start: u32,
    pub end: u32,
}

/// The line a search result shows under its subject.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HitLine {
    pub id: MessageId,
    /// The first line of the readable text that matches a typed word, or
    /// the first line when none does (whitespace collapsed, at most 200
    /// characters, cut around the first match).
    pub line: String,
    /// Where the typed words match in `line`.
    pub marks: Vec<Mark>,
}

/// The board, as it shows: pins with a date still to come, soonest first,
/// then the others, newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BoardRows {
    /// "Until a date · comes down by itself": `until` is today or later
    /// (`until + DAY > now`), soonest first, ties newest first.
    pub dated: Vec<MessageRow>,
    /// "Until you take it down": no `until`, or one already past when it
    /// was pinned (expiry only takes down pins whose day ends while they
    /// are on the board; see `Store::take_down_expired`). Newest first.
    pub undated: Vec<MessageRow>,
}

/// Where the typed words of `query` match in `text`, by the index's own
/// rules: each word matches the start of a word (`pen` in `penstore`, not
/// in `opens`), case and Latin diacritics folded, the apostrophes the
/// tokenizer separates on treated alike. For subjects, senders and file
/// names, which the window highlights.
pub fn marks(text: &str, query: &str) -> Vec<Mark> {
    let words = Words::new(query);
    if words.0.is_empty() {
        return Vec::new();
    }
    words.marks(text)
}

/// The typed words of a query, each as the folded tokens the index's
/// phrase query has (`amazon.co` is `amazon`, then the prefix `co`).
struct Words(Vec<Vec<Vec<char>>>);

impl Words {
    fn new(query: &str) -> Self {
        Words(
            typed_words(query)
                .map(|w| crate::fold::tokens(w).into_iter().map(|t| t.folded).collect::<Vec<_>>())
                .filter(|w| !w.is_empty())
                .collect(),
        )
    }

    /// Where any word matches in `text`, ordered, overlapping and touching
    /// ranges merged. A word matches where its tokens are consecutive tokens
    /// of the text, all but the last whole and the last as a prefix, as FTS5
    /// matches the phrase `"w1 w2"*`; the mark runs from the first token's
    /// start to the end of the matched prefix.
    fn marks(&self, text: &str) -> Vec<Mark> {
        let tokens = crate::fold::tokens(text);
        let mut found: Vec<(usize, usize)> = Vec::new();
        for word in &self.0 {
            let k = word.len();
            if tokens.len() < k {
                continue;
            }
            let (whole, last) = word.split_at(k - 1);
            let last = &last[0];
            for i in 0..=tokens.len() - k {
                let tail = &tokens[i + k - 1];
                if whole.iter().zip(&tokens[i..]).all(|(w, t)| *w == t.folded) && tail.folded.starts_with(last) {
                    found.push((tokens[i].start, tail.ends[last.len() - 1]));
                }
            }
        }
        found.sort_unstable();
        let mut out: Vec<Mark> = Vec::new();
        for (start, end) in found {
            match out.last_mut() {
                Some(m) if start <= m.end as usize => m.end = m.end.max(end as u32),
                _ => out.push(Mark { start: start as u32, end: end as u32 }),
            }
        }
        out
    }
}

/// The longest hit line, in characters, `…` included.
const HIT_LINE_CHARS: usize = 200;

/// How many characters of a long line are kept before its first match.
const HIT_CONTEXT: usize = 30;

/// The hit line of one message's text (see [`HitLine`]).
fn hit_line(text: &str, words: &Words) -> (String, Vec<Mark>) {
    let mut first: Option<String> = None;
    for line in text.split('\n') {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            continue;
        }
        if !words.0.is_empty() {
            let marks = words.marks(&line);
            if !marks.is_empty() {
                return cut(&line, &marks);
            }
        }
        if first.is_none() {
            first = Some(line);
            if words.0.is_empty() {
                break;
            }
        }
    }
    first.map_or_else(|| (String::new(), Vec::new()), |l| cut(&l, &[]))
}

/// `line` cut to [`HIT_LINE_CHARS`] around its first mark, with `…` where
/// something was cut, and the marks moved to the cut line.
fn cut(line: &str, marks: &[Mark]) -> (String, Vec<Mark>) {
    let bytes: Vec<usize> = line.char_indices().map(|(i, _)| i).chain(std::iter::once(line.len())).collect();
    let n = bytes.len() - 1;
    if n <= HIT_LINE_CHARS {
        return (line.to_owned(), marks.to_vec());
    }
    let first = marks.first().map_or(0, |m| bytes.partition_point(|&b| b < m.start as usize));
    // Leave some context before the first match, but use the whole window
    // when the match is near the end; start at a word where one starts.
    let mut start = first.saturating_sub(HIT_CONTEXT).min(n - (HIT_LINE_CHARS - 1));
    if start > 0
        && let Some(space) = line[bytes[start]..bytes[first]].find(' ')
    {
        start = bytes.partition_point(|&b| b <= bytes[start] + space);
    }
    let lead = start > 0;
    let room = HIT_LINE_CHARS - usize::from(lead);
    let (end, tail) = if n - start <= room { (n, false) } else { (start + room - 1, true) };
    let (from, to) = (bytes[start], bytes[end]);
    let mut out = String::with_capacity(to - from + 6);
    if lead {
        out.push('…');
    }
    let shift = out.len();
    out.push_str(&line[from..to]);
    if tail {
        out.push('…');
    }
    let marks = marks
        .iter()
        .filter_map(|m| {
            let (s, e) = ((m.start as usize).max(from), (m.end as usize).min(to));
            (s < e).then(|| Mark { start: (s - from + shift) as u32, end: (e - from + shift) as u32 })
        })
        .collect();
    (out, marks)
}

/// What one walk over a search's matches found (see
/// `Store::walk_matches`).
struct Walk {
    /// The ids of the newest matches asked for, newest first.
    page: Vec<i64>,
    /// Every sender among the matches: (matches, newest (date, id)), most
    /// matches first, then newest first.
    groups: Vec<(u64, (i64, i64))>,
}

/// The sender counts of the last walk over a search's matches, so that
/// [`Store::search_senders`] right after the first page of the same search
/// (as the window asks for them, in one snapshot) does not walk every match
/// again. Valid only while nothing was written since (see
/// `Store::version`): a commit by any connection, or a write by this one,
/// makes the next call walk again.
pub(crate) struct SenderMemo {
    fts: String,
    include_trash: bool,
    version: (i64, u64),
    groups: Vec<(u64, (i64, i64))>,
}

/// The search filters of [`SearchOptions`] on the message `s`, with the
/// two options as `?5` (include Trash) and `?6` (sender, or NULL).
const OPTION_FILTER: &str = "(?5 OR s.role IS NOT 0) AND (?6 IS NULL OR s.sender_email = ?6 COLLATE NOCASE)";

/// The narrow index search reads its matches through: id, date, list role
/// and sender (schema version 10), so ordering and filtering thousands of
/// matches never reads the wide message rows.
const SEARCH_INDEX: &str = "INDEXED BY messages_search";

/// A day, in seconds: a pin's `until` is the start of its last day.
pub(crate) const DAY: i64 = 86_400;

impl Store {
    /// The board (see [`BoardRows`]), each part up to `limit` rows, from
    /// one snapshot. `now` decides which dates are still to come.
    pub fn board(&self, now: Timestamp, limit: usize) -> Result<BoardRows> {
        let filter = list_filter(ListKind::Board, "m.");
        let index = list_index(ListKind::Board);
        let dated_sql = format!(
            "SELECT {ROW_COLUMNS} FROM messages m {index} WHERE {filter} AND m.until IS NOT NULL AND m.until > ?1 - {DAY}
             ORDER BY m.until, m.received_at DESC, m.id DESC LIMIT ?2"
        );
        let undated_sql = format!(
            "SELECT {ROW_COLUMNS} FROM messages m {index} WHERE {filter} AND (m.until IS NULL OR m.until <= ?1 - {DAY})
             ORDER BY m.received_at DESC, m.id DESC LIMIT ?2"
        );
        self.snapshot(|s| {
            let read = |sql: &str| -> Result<Vec<MessageRow>> {
                let mut stmt = s.conn.prepare_cached(sql)?;
                let rows = stmt.query_map(params![now, limit as i64], message_row)?;
                rows.map(|r| finish(r?)).collect()
            };
            Ok(BoardRows { dated: read(&dated_sql)?, undated: read(&undated_sql)? })
        })
    }

    /// [`Store::search`] narrowed by `options`: Trash left out unless
    /// asked for, only one sender when given. Same order and paging. The
    /// filters are part of the query, so every page but the last is full.
    ///
    /// The first page (`before` = `None`) walks every match once and, in
    /// the same walk, counts them by sender for [`Store::search_senders`],
    /// which the window asks for right after it (see [`SenderMemo`]).
    pub fn search_with(
        &self,
        query: &str,
        options: &SearchOptions,
        limit: usize,
        before: Option<ListPosition>,
    ) -> Result<Vec<MessageRow>> {
        let Some(fts) = fts_query(query) else {
            return Ok(Vec::new());
        };
        if before.is_none() {
            return self.snapshot(|s| {
                let walk = s.walk_matches(&fts, options.include_trash, options.sender.as_deref(), limit)?;
                let mut rows = Vec::with_capacity(walk.page.len());
                for id in &walk.page {
                    rows.extend(row_in(&s.conn, MessageId(*id))?);
                }
                Ok(rows)
            });
        }
        let sql = format!(
            "SELECT {ROW_COLUMNS} FROM messages m WHERE m.id IN (
                 SELECT s.id FROM message_fts JOIN messages s {SEARCH_INDEX} ON s.id = message_fts.rowid
                 WHERE message_fts MATCH ?1 AND (s.received_at, s.id) < (?2, ?3) AND {OPTION_FILTER}
                 ORDER BY s.received_at DESC, s.id DESC LIMIT ?4)
             ORDER BY m.received_at DESC, m.id DESC"
        );
        let (at, id) = bound(before);
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(
            params![fts, at, id, limit as i64, options.include_trash, options.sender],
            message_row,
        )?;
        rows.map(|r| finish(r?)).collect()
    }

    /// [`Store::search_files`] narrowed by `options` (files of erased mail
    /// left out unless asked for; one sender), in the query, so pages are
    /// full.
    pub fn search_files_with(
        &self,
        query: &str,
        options: &SearchOptions,
        limit: usize,
        before: Option<ListPosition>,
    ) -> Result<Vec<AttachmentRow>> {
        let fts = fts_query(query);
        if fts.is_none() && !query.trim().is_empty() {
            return Ok(Vec::new());
        }
        // The message is joined through the narrow search index; CROSS JOIN
        // keeps the attachments (in date order, or the matches) outermost.
        let ids = if fts.is_some() {
            format!(
                "SELECT a.id FROM attachment_fts CROSS JOIN attachments a ON a.id = attachment_fts.rowid
                 CROSS JOIN messages s {SEARCH_INDEX} ON s.id = a.message_id
                 WHERE attachment_fts MATCH ?4 AND (a.received_at, a.id) < (?1, ?2) AND {OPTION_FILTER}
                 ORDER BY a.received_at DESC, a.id DESC LIMIT ?3"
            )
        } else {
            format!(
                "SELECT a.id FROM attachments a INDEXED BY attachments_files
                 CROSS JOIN messages s {SEARCH_INDEX} ON s.id = a.message_id
                 WHERE a.inline = 0 AND (a.received_at, a.id) < (?1, ?2) AND ?4 IS NULL AND {OPTION_FILTER} AND {NOT_INVITE}
                 ORDER BY a.received_at DESC, a.id DESC LIMIT ?3"
            )
        };
        let sql = format!(
            "SELECT {ROW_COLUMNS}, a.id, a.name, a.mime_type, a.size, a.remote_ref
             FROM attachments a JOIN messages m ON m.id = a.message_id
             WHERE a.id IN ({ids}) ORDER BY a.received_at DESC, a.id DESC"
        );
        let (at, id) = bound(before);
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(
            params![at, id, limit as i64, fts, options.include_trash, options.sender],
            |r| {
                Ok((
                    message_row(r)?,
                    AttachmentId(r.get(ROW_WIDTH)?),
                    r.get::<_, Option<String>>(ROW_WIDTH + 1)?,
                    r.get::<_, String>(ROW_WIDTH + 2)?,
                    r.get::<_, i64>(ROW_WIDTH + 3)?,
                    r.get::<_, String>(ROW_WIDTH + 4)?,
                ))
            },
        )?;
        rows.map(|r| {
            let (row, id, name, mime_type, size, remote_ref) = r?;
            Ok(AttachmentRow {
                id,
                message: finish(row)?,
                name,
                mime_type,
                size: size.max(0) as u64,
                remote_ref,
            })
        })
        .collect()
    }

    /// The `n` senders with the most matches of `query` under `options`
    /// (its `sender` ignored), most first, ties by the newest match. Counts
    /// every match, not one page. Addresses are grouped without ASCII case;
    /// each comes as its newest match spells it, with that match's name.
    /// Matches without a sender address (none, or an empty one) are not
    /// counted: there is nothing to filter them by.
    pub fn search_senders(&self, query: &str, options: &SearchOptions, n: usize) -> Result<Vec<SenderCount>> {
        let Some(fts) = fts_query(query) else {
            return Ok(Vec::new());
        };
        self.snapshot(|s| {
            let version = s.version()?;
            let memo = s.sender_memo.borrow_mut().take();
            let groups = match memo {
                Some(m) if m.fts == fts && m.include_trash == options.include_trash && m.version == version => m.groups,
                _ => s.walk_matches(&fts, options.include_trash, None, 0)?.groups,
            };
            let mut newest = s.conn.prepare_cached("SELECT sender_email, sender_name FROM messages WHERE id = ?1")?;
            let out = groups
                .iter()
                .take(n)
                .map(|&(count, (_, id))| {
                    let (email, name): (String, Option<String>) = newest.query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
                    Ok(SenderCount { name, email, messages: count })
                })
                .collect::<Result<Vec<_>>>()?;
            *s.sender_memo.borrow_mut() = Some(SenderMemo { fts, include_trash: options.include_trash, version, groups });
            Ok(out)
        })
    }

    /// What tells two reads of this connection apart: SQLite's
    /// `data_version` (another connection committed) and this connection's
    /// count of changed rows (it wrote itself).
    fn version(&self) -> Result<(i64, u64)> {
        let data: i64 = self.conn.prepare_cached("PRAGMA data_version")?.query_row([], |r| r.get(0))?;
        Ok((data, self.conn.total_changes()))
    }

    /// Walks every match of `fts` (Trash left out unless `include_trash`)
    /// once through the narrow search index: the newest `limit` of those
    /// from `sender` (any, when `None`) by (date, id), newest first, and
    /// all matches counted by sender address, kept in [`SenderMemo`].
    ///
    /// SQLite would sort every match by address to group them, which at
    /// 50,000 messages cost most of a keystroke for a short prefix; here a
    /// group's count and newest match are kept, and the newest match's
    /// address and name are read only for the senders shown.
    fn walk_matches(&self, fts: &str, include_trash: bool, sender: Option<&str>, limit: usize) -> Result<Walk> {
        let version = self.version()?;
        let sql = format!(
            "SELECT s.id, s.received_at, s.sender_email
             FROM message_fts JOIN messages s {SEARCH_INDEX} ON s.id = message_fts.rowid
             WHERE message_fts MATCH ?1 AND (?2 OR s.role IS NOT 0)"
        );
        // Lower-cased address -> (matches, newest (received_at, id)).
        let mut groups: HashMap<Vec<u8>, (u64, (i64, i64))> = HashMap::new();
        let mut top: BinaryHeap<Reverse<(i64, i64)>> = BinaryHeap::with_capacity(limit.min(1024) + 1);
        let mut key = Vec::new();
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let mut rows = stmt.query(params![fts, include_trash])?;
        while let Some(r) = rows.next()? {
            let at = (r.get::<_, i64>(1)?, r.get::<_, i64>(0)?);
            let email = match r.get_ref(2)? {
                rusqlite::types::ValueRef::Text(e) => e,
                _ => &[],
            };
            if limit > 0 && sender.is_none_or(|w| w.as_bytes().eq_ignore_ascii_case(email)) {
                top.push(Reverse(at));
                if top.len() > limit {
                    top.pop();
                }
            }
            if email.is_empty() {
                continue;
            }
            key.clear();
            key.extend(email.iter().map(u8::to_ascii_lowercase));
            match groups.get_mut(key.as_slice()) {
                Some((count, newest)) => {
                    *count += 1;
                    *newest = (*newest).max(at);
                }
                None => {
                    groups.insert(key.clone(), (1, at));
                }
            }
        }
        let mut groups: Vec<(u64, (i64, i64))> = groups.into_values().collect();
        groups.sort_unstable_by(|a, b| b.cmp(a));
        let mut page: Vec<(i64, i64)> = top.into_iter().map(|Reverse(at)| at).collect();
        page.sort_unstable_by(|a, b| b.cmp(a));
        *self.sender_memo.borrow_mut() =
            Some(SenderMemo { fts: fts.to_owned(), include_trash, version, groups: groups.clone() });
        Ok(Walk { page: page.into_iter().map(|(_, id)| id).collect(), groups })
    }

    /// The hit line of each of `ids` for `query` (see [`HitLine`]), in the
    /// order of `ids`; unknown ids are left out.
    pub fn hit_lines(&self, ids: &[MessageId], query: &str) -> Result<Vec<HitLine>> {
        let words = Words::new(query);
        self.snapshot(|s| {
            let mut stmt = s.conn.prepare_cached("SELECT body_text FROM message_details WHERE message_id = ?1")?;
            let mut out = Vec::with_capacity(ids.len());
            for id in ids {
                let Some(text) = stmt.query_row([id.0], |r| r.get::<_, String>(0)).optional()? else {
                    continue;
                };
                let (line, marks) = hit_line(&text, &words);
                out.push(HitLine { id: *id, line, marks });
            }
            Ok(out)
        })
    }

    /// One attachment with its message's row, or `None` when it is not
    /// stored (any more): what a file fetch needs to know (the account,
    /// the reference to download, the name to save it under).
    pub fn attachment(&self, id: AttachmentId) -> Result<Option<AttachmentRow>> {
        let sql = format!(
            "SELECT {ROW_COLUMNS}, a.id, a.name, a.mime_type, a.size, a.remote_ref
             FROM attachments a JOIN messages m ON m.id = a.message_id WHERE a.id = ?1"
        );
        let row = self
            .conn
            .prepare_cached(&sql)?
            .query_row([id.0], |r| {
                Ok((
                    message_row(r)?,
                    r.get::<_, Option<String>>(ROW_WIDTH + 1)?,
                    r.get::<_, String>(ROW_WIDTH + 2)?,
                    r.get::<_, i64>(ROW_WIDTH + 3)?,
                    r.get::<_, String>(ROW_WIDTH + 4)?,
                ))
            })
            .optional()?;
        row.map(|(row, name, mime_type, size, remote_ref)| {
            Ok(AttachmentRow {
                id,
                message: finish(row)?,
                name,
                mime_type,
                size: size.max(0) as u64,
                remote_ref,
            })
        })
        .transpose()
    }

    /// Addresses mail was delivered to (`delivered_to`) at any of
    /// `domains` (compared without case), with how many messages each,
    /// most first, at most `limit`: the owner's per-site aliases, for the
    /// From picker.
    pub fn arrival_addresses(&self, domains: &[String], limit: usize) -> Result<Vec<(String, u64)>> {
        if domains.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        // Grouped without ASCII case through `message_details_delivered`
        // (schema version 10), a scan of the distinct addresses only; the
        // few distinct values are filtered by domain here.
        let mut stmt = self.conn.prepare_cached(
            "SELECT delivered_to, count(*) FROM message_details INDEXED BY message_details_delivered
             WHERE delivered_to IS NOT NULL GROUP BY delivered_to COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (address, n) = row?;
            let domain = address.rsplit_once('@').map(|(_, d)| d.trim());
            if domain.is_some_and(|d| domains.iter().any(|w| w.trim().eq_ignore_ascii_case(d))) {
                out.push((address, n.max(0) as u64));
            }
        }
        out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        out.truncate(limit);
        Ok(out)
    }

    /// [`Store::search_senders`] for Files mode: the `n` senders of the
    /// most files matching `query` under `options` (its `sender`
    /// ignored; an empty query counts every file), most first, ties by the
    /// newest file. Counts every match, not one page; addresses grouped
    /// without ASCII case, each as its newest file's message spells it,
    /// with that message's display name.
    pub fn search_file_senders(&self, query: &str, options: &SearchOptions, n: usize) -> Result<Vec<SenderCount>> {
        let fts = fts_query(query);
        if (fts.is_none() && !query.trim().is_empty()) || n == 0 {
            return Ok(Vec::new());
        }
        let matches = if fts.is_some() {
            "SELECT a.received_at, a.id, s.sender_email, s.sender_name
             FROM attachment_fts CROSS JOIN attachments a ON a.id = attachment_fts.rowid
             CROSS JOIN messages s ON s.id = a.message_id
             WHERE attachment_fts MATCH ?1 AND (?2 OR s.role IS NOT 0)"
        } else {
            &format!(
                "SELECT a.received_at, a.id, s.sender_email, s.sender_name
                 FROM attachments a INDEXED BY attachments_files CROSS JOIN messages s ON s.id = a.message_id
                 WHERE a.inline = 0 AND ?1 IS NULL AND (?2 OR s.role IS NOT 0) AND {NOT_INVITE}"
            )
        };
        self.snapshot(|s| {
            // Lower-cased address -> its group.
            let mut groups: HashMap<String, FileSenders> = HashMap::new();
            let mut stmt = s.conn.prepare_cached(matches)?;
            let mut rows = stmt.query(params![fts, options.include_trash])?;
            while let Some(r) = rows.next()? {
                let at = (r.get::<_, i64>(0)?, r.get::<_, i64>(1)?);
                let Some(email) = r.get::<_, Option<String>>(2)?.filter(|e| !e.is_empty()) else {
                    continue;
                };
                let name: Option<String> = r.get(3)?;
                let entry = groups.entry(email.to_ascii_lowercase()).or_insert((0, at, email.clone(), name.clone()));
                entry.0 += 1;
                if at > entry.1 {
                    entry.1 = at;
                    entry.2 = email;
                    entry.3 = name;
                }
            }
            let mut out: Vec<FileSenders> = groups.into_values().collect();
            out.sort_unstable_by(|a, b| (b.0, b.1).cmp(&(a.0, a.1)));
            Ok(out
                .into_iter()
                .take(n)
                .map(|(messages, _, email, name)| SenderCount { name, email, messages })
                .collect())
        })
    }

    /// A fingerprint of each of `ids` that is the same only for copies of one
    /// mail: its `Message-ID`, sender, reply address, subject, readable text,
    /// links and files (name, type and size; the bytes are not here). A mail one of the owner's accounts forwards to another keeps
    /// all of them. None without a `Message-ID`. The whole mail and not only
    /// its headers, because the sender chooses those: a mail that only
    /// claims to be another must never stand in for it.
    pub fn copy_keys(&self, ids: &[MessageId]) -> Result<HashMap<MessageId, u64>> {
        use std::hash::{Hash, Hasher};
        let mut stmt = self.conn.prepare_cached(
            "SELECT d.message_id_header, lower(m.sender_email), m.subject, d.body_text, d.links,
                    d.reply_to_addrs,
                    (SELECT group_concat(quote(name) || ',' || quote(mime) || ',' || size, ';') FROM
                       (SELECT coalesce(name, '') AS name, lower(mime_type) AS mime, size FROM attachments
                        WHERE message_id = m.id AND inline = 0 ORDER BY 1, 2, 3))
             FROM messages m JOIN message_details d ON d.message_id = m.id WHERE m.id = ?1",
        )?;
        let mut out = HashMap::with_capacity(ids.len());
        for id in ids {
            let parts: Option<[Option<String>; 7]> = stmt
                .query_row([id.0], |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?]))
                .optional()?;
            let Some(parts) = parts.filter(|p| p[0].as_deref().is_some_and(|h| !h.trim().is_empty())) else {
                continue;
            };
            let mut h = std::hash::DefaultHasher::new();
            parts.hash(&mut h);
            out.insert(*id, h.finish());
        }
        Ok(out)
    }

    /// Each of `ids`' links as `(label, url)`, the label being the part of
    /// the readable text the link covers, in the order of `ids`; unknown
    /// ids are left out. For the link chip of a search result.
    pub fn links_of(&self, ids: &[MessageId]) -> Result<Vec<(MessageId, Vec<LabelledLink>)>> {
        self.snapshot(|s| {
            let mut stmt =
                s.conn.prepare_cached("SELECT body_text, links FROM message_details WHERE message_id = ?1")?;
            let mut out = Vec::with_capacity(ids.len());
            for id in ids {
                let Some((text, links)) = stmt
                    .query_row([id.0], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                    .optional()?
                else {
                    continue;
                };
                let links = crate::sync::parse_links(&links)?
                    .into_iter()
                    .map(|l| {
                        let label = text.get(l.start as usize..l.end as usize).unwrap_or_default().to_owned();
                        (label, l.url)
                    })
                    .collect();
                out.push((*id, links));
            }
            Ok(out)
        })
    }
}

/// One sender's files among the matches: how many, the newest's (date,
/// id), and its address and name as that newest spells them.
type FileSenders = (u64, (i64, i64), String, Option<String>);

/// A link of a message's readable text: the text it covers, and its URL.
pub type LabelledLink = (String, String);

#[cfg(test)]
mod tests {
    use super::{fts_query, marks};

    /// Random texts and typed words over an alphabet chosen to hit the
    /// tokenizer's corners (case, composed and decomposed diacritics,
    /// Cyrillic letters that do not fold, the three apostrophes, inner
    /// punctuation): `marks` finds a word exactly when FTS5 matches it.
    #[test]
    fn marks_agree_with_the_index_on_random_input() {
        let alphabet = [
            "a", "A", "b", "e", "é", "e\u{301}", "É", "s", "š", "Š", "z", "ž", "\u{328}", "п", "П", "я", "ї", "і", "и",
            "ґ", "г", "'", "’", "ʼ", ".", "-", " ", " ", "1", "ß", "ǅ", "\"",
        ];
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(&format!("CREATE VIRTUAL TABLE t USING fts5(x, tokenize = \"{}\", prefix = '{}');", crate::schema::TOKENIZE, crate::schema::PREFIX))
            .unwrap();
        let mut seed: u64 = 0x5eed_1234_abcd_0001;
        let mut next = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let mut checked = 0;
        for round in 0..3000 {
            let text: String = (0..1 + next(14)).map(|_| alphabet[next(alphabet.len())]).collect();
            let word: String = (0..1 + next(4)).map(|_| alphabet[next(alphabet.len())]).filter(|c| *c != " ").collect();
            let Some(fts) = fts_query(&word) else { continue };
            conn.execute("DELETE FROM t", []).unwrap();
            conn.execute("INSERT INTO t (rowid, x) VALUES (1, ?1)", [&text]).unwrap();
            let matched: bool = conn.query_row("SELECT count(*) FROM t WHERE t MATCH ?1", [&fts], |r| r.get::<_, i64>(0)).unwrap() > 0;
            let ms = marks(&text, &word);
            assert_eq!(matched, !ms.is_empty(), "round {round}: text {text:?}, word {word:?}, marks {ms:?}");
            for m in &ms {
                assert!(text.is_char_boundary(m.start as usize) && text.is_char_boundary(m.end as usize));
            }
            checked += 1;
        }
        assert!(checked > 2000, "{checked}");
    }

    #[test]
    fn query_quotes_every_word_as_a_prefix() {
        assert_eq!(fts_query("amazon").as_deref(), Some("\"amazon\"*"));
        assert_eq!(fts_query(" Нова  пошта ").as_deref(), Some("\"Нова\"* AND \"пошта\"*"));
        assert_eq!(fts_query("say \"hi\"").as_deref(), Some("\"say\"* AND \"\"\"hi\"\"\"*"));
        assert_eq!(fts_query("  ... -- ** "), None);
        assert_eq!(fts_query(""), None);
    }
}
