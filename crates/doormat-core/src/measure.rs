//! Measurement on a real store, for the spec's technical questions (how big
//! the local store gets, how fast search and lists are). Read-only towards
//! the store: sizes that need a changed database are taken on a temporary
//! copy.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension};

use crate::api::Location;
use crate::facade::{CoreError, CoreResult, Doormat};

/// Message counts for one account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountStats {
    pub address: String,
    pub messages: u64,
    /// Messages per location, largest first.
    pub by_location: Vec<(Location, u64)>,
    /// Flagged messages (wherever they are).
    pub flagged: u64,
}

/// Where the bytes of the database file go.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SizeBreakdown {
    /// List rows: the `messages` table, its indexes and mailbox membership.
    pub message_rows: u64,
    /// The readable text, apportioned from the details table by payload.
    pub readable_text: u64,
    /// The stored original HTML, apportioned the same way.
    pub original_html: u64,
    /// The stored original `text/plain` parts, apportioned the same way.
    pub original_plain: u64,
    /// The rest of the details table: headers, addresses, links.
    pub details_other: u64,
    /// Both full-text indexes with all their shadow tables.
    pub search_index: u64,
    /// Attachment metadata and its indexes.
    pub attachments: u64,
    /// Everything else in use: accounts, queue, schema.
    pub other: u64,
    /// Pages not used by any table (free list).
    pub free: u64,
}

/// What [`Doormat::stats`] measured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreStats {
    pub accounts: Vec<AccountStats>,
    pub messages: u64,
    /// The database file and its write-ahead log, as on disk now.
    pub file_bytes: u64,
    pub wal_bytes: u64,
    /// Per-table sizes, when the SQLite build has the `dbstat` table.
    pub breakdown: Option<SizeBreakdown>,
    /// Raw byte sums of the stored bodies.
    pub text_bytes: u64,
    pub html_bytes: u64,
    pub plain_bytes: u64,
    pub messages_with_html: u64,
    /// A compacted copy (`VACUUM INTO`) of the store.
    pub compact_bytes: u64,
    /// The same copy with every stored original body removed.
    pub compact_without_originals_bytes: u64,
    /// Attachment metadata (the bytes themselves are never stored).
    pub attachments: u64,
    pub attachment_bytes: u64,
    /// Of those, inline images referenced from HTML.
    pub inline_attachments: u64,
    pub inline_attachment_bytes: u64,
}

/// A term of the search index with the number of messages containing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Term {
    pub term: String,
    pub messages: u64,
}

/// One message's stored originals, as [`Doormat::for_each_original`] gives
/// them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Original {
    pub id: i64,
    /// The account's address.
    pub account: String,
    pub subject: String,
    pub sender_name: Option<String>,
    pub sender_email: Option<String>,
    pub text_plain: Option<String>,
    pub html: Option<String>,
}

/// A temporary file removed when dropped, with its SQLite side files.
struct TempDb(PathBuf);

impl TempDb {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        TempDb(std::env::temp_dir().join(format!(
            "doormat-{tag}-{}-{nanos}.db",
            std::process::id()
        )))
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let mut p = self.0.clone().into_os_string();
            p.push(suffix);
            let _ = std::fs::remove_file(p);
        }
    }
}

fn file_size(p: &Path) -> u64 {
    std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

fn sidecar(p: &Path, suffix: &str) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

fn sql(e: rusqlite::Error) -> CoreError {
    CoreError::Store(e.into())
}

/// Copies the database consistently into `to` (which must not exist).
fn vacuum_into(conn: &Connection, to: &Path) -> CoreResult<()> {
    let target = to
        .to_str()
        .ok_or_else(|| CoreError::Invalid(format!("path {} is not UTF-8", to.display())))?;
    conn.execute("VACUUM INTO ?1", [target]).map_err(sql)?;
    Ok(())
}

fn breakdown(conn: &Connection, text: u64, html: u64, plain: u64) -> rusqlite::Result<Option<SizeBreakdown>> {
    let probe = conn
        .query_row("SELECT 1 FROM pragma_module_list WHERE name = 'dbstat'", [], |_| Ok(()))
        .optional()?;
    if probe.is_none() {
        return Ok(None);
    }
    let mut b = SizeBreakdown::default();
    let mut stmt = conn.prepare(
        "SELECT coalesce(s.tbl_name, d.name), sum(d.pgsize), sum(d.payload)
         FROM dbstat d LEFT JOIN sqlite_schema s ON s.name = d.name GROUP BY 1",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))
    })?;
    let mut used = 0u64;
    for row in rows {
        let (table, pages, payload) = row?;
        let pages = pages.max(0) as u64;
        used += pages;
        match table.as_str() {
            "messages" | "message_mailboxes" | "mailboxes" => b.message_rows += pages,
            "message_details" => {
                let payload = (payload.max(1) as u64).max(text + html + plain);
                let share = |n: u64| (pages as u128 * n as u128 / payload as u128) as u64;
                b.readable_text += share(text);
                b.original_html += share(html);
                b.original_plain += share(plain);
                b.details_other += pages - share(text) - share(html) - share(plain);
            }
            t if t.starts_with("message_fts") || t.starts_with("attachment_fts") => b.search_index += pages,
            "attachments" => b.attachments += pages,
            _ => b.other += pages,
        }
    }
    let page_size: i64 = conn.query_row("PRAGMA page_size", [], |r| r.get(0))?;
    let page_count: i64 = conn.query_row("PRAGMA page_count", [], |r| r.get(0))?;
    b.free = ((page_size * page_count).max(0) as u64).saturating_sub(used);
    Ok(Some(b))
}

impl Doormat {
    /// Counts and sizes of the store (see [`StoreStats`]). Takes a few
    /// seconds on a large store: it writes two compacted temporary copies to
    /// measure the size with and without the stored originals.
    pub fn stats(&self) -> CoreResult<StoreStats> {
        let path = self.path().to_path_buf();
        self.with_store(|store| {
            let accounts = store.accounts()?;
            let mut per: Vec<AccountStats> = accounts
                .iter()
                .map(|a| AccountStats {
                    address: a.address.clone(),
                    messages: 0,
                    by_location: Vec::new(),
                    flagged: 0,
                })
                .collect();
            let mut messages = 0;
            for c in store.role_counts()? {
                messages += c.messages;
                if let Some(i) = accounts.iter().position(|a| a.id == c.account) {
                    per[i].messages += c.messages;
                    per[i].flagged += c.flagged;
                    per[i].by_location.push((Location::from_role(c.role), c.messages));
                }
            }
            for a in &mut per {
                a.by_location.sort_by(|x, y| y.1.cmp(&x.1));
            }

            let conn = store.connection();
            let (text_bytes, html_bytes, plain_bytes, with_html): (i64, i64, i64, i64) = conn
                .query_row(
                    "SELECT coalesce(sum(length(CAST(body_text AS BLOB))), 0),
                            coalesce(sum(length(CAST(html AS BLOB))), 0),
                            coalesce(sum(length(CAST(text_plain AS BLOB))), 0),
                            count(html)
                     FROM message_details",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .map_err(sql)?;
            let (attachments, attachment_bytes, inline, inline_bytes): (i64, i64, i64, i64) = conn
                .query_row(
                    "SELECT count(*), coalesce(sum(size), 0),
                            coalesce(sum(inline), 0), coalesce(sum(CASE WHEN inline THEN size END), 0)
                     FROM attachments",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .map_err(sql)?;
            let (text_bytes, html_bytes, plain_bytes) =
                (text_bytes.max(0) as u64, html_bytes.max(0) as u64, plain_bytes.max(0) as u64);
            let breakdown = breakdown(conn, text_bytes, html_bytes, plain_bytes).map_err(sql)?;

            let copy = TempDb::new("stats");
            vacuum_into(conn, &copy.0)?;
            let compact_bytes = file_size(&copy.0);
            let c = Connection::open(&copy.0).map_err(sql)?;
            c.execute_batch(
                "UPDATE message_details SET html = NULL, text_plain = NULL; VACUUM;",
            )
            .map_err(sql)?;
            drop(c);
            let compact_without_originals_bytes = file_size(&copy.0);

            let wal_bytes = file_size(&sidecar(&path, "-wal"));
            Ok(StoreStats {
                accounts: per,
                messages,
                file_bytes: file_size(&path) + wal_bytes,
                wal_bytes,
                breakdown,
                text_bytes,
                html_bytes,
                plain_bytes,
                messages_with_html: with_html.max(0) as u64,
                compact_bytes,
                compact_without_originals_bytes,
                attachments: attachments.max(0) as u64,
                attachment_bytes: attachment_bytes.max(0) as u64,
                inline_attachments: inline.max(0) as u64,
                inline_attachment_bytes: inline_bytes.max(0) as u64,
            })
        })
    }

    /// Every term of the message search index with how many messages hold
    /// it, most common first. The benchmark draws its queries from it.
    pub fn search_vocabulary(&self) -> CoreResult<Vec<Term>> {
        self.with_store(|store| {
            let conn = store.connection();
            conn.execute_batch(
                "CREATE VIRTUAL TABLE IF NOT EXISTS temp.doormat_vocab
                 USING fts5vocab(main, message_fts, row);",
            )
            .map_err(sql)?;
            let mut stmt = conn
                .prepare("SELECT term, doc FROM temp.doormat_vocab ORDER BY doc DESC, term")
                .map_err(sql)?;
            let rows = stmt
                .query_map([], |r| {
                    Ok(Term {
                        term: r.get(0)?,
                        messages: r.get::<_, i64>(1)?.max(0) as u64,
                    })
                })
                .map_err(sql)?;
            rows.collect::<rusqlite::Result<_>>().map_err(sql)
        })
    }

    /// Calls `f` with every message's stored original bodies, oldest id
    /// first, for re-running the text conversion on real mail. Messages
    /// synced while `keep_original_bodies` was off have neither part.
    pub fn for_each_original(&self, mut f: impl FnMut(Original) -> CoreResult<()>) -> CoreResult<()> {
        self.with_store(|store| {
            let mut stmt = store
                .connection()
                .prepare(
                    "SELECT m.id, a.address, m.subject, m.sender_name, m.sender_email,
                            d.text_plain, d.html
                     FROM messages m JOIN message_details d ON d.message_id = m.id
                     JOIN accounts a ON a.id = m.account_id ORDER BY m.id",
                )
                .map_err(sql)?;
            let mut rows = stmt.query([]).map_err(sql)?;
            while let Some(r) = rows.next().map_err(sql)? {
                f(Original {
                    id: r.get(0).map_err(sql)?,
                    account: r.get(1).map_err(sql)?,
                    subject: r.get(2).map_err(sql)?,
                    sender_name: r.get(3).map_err(sql)?,
                    sender_email: r.get(4).map_err(sql)?,
                    text_plain: r.get(5).map_err(sql)?,
                    html: r.get(6).map_err(sql)?,
                })?;
            }
            Ok(())
        })
    }

    /// Writes a consistent, compacted copy of the store to `to`, e.g. to
    /// measure writes without touching the real data. `to` must not exist.
    pub fn snapshot(&self, to: &Path) -> CoreResult<()> {
        self.with_store(|store| vacuum_into(store.connection(), to))
    }
}
