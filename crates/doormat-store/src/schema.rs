//! The schema and its migrations.
//!
//! The database's `PRAGMA user_version` is the number of migrations applied.
//! Each migration runs in its own transaction together with the version bump,
//! so a crash mid-upgrade leaves the file at the previous version.

use rusqlite::{Connection, TransactionBehavior};

use crate::{Result, StoreError};

/// The tokenizer shared by both full-text tables, and so by every query.
///
/// - `unicode61` folds case for Latin and Cyrillic alike (Київ = КИЇВ = київ).
/// - `remove_diacritics 2` folds Latin diacritics, so Lithuanian `ąžuolas`
///   is found by `azuolas` and French `café` by `cafe`, in both composed and
///   decomposed spelling. It leaves Cyrillic letters alone: Ukrainian `й`,
///   `ї` and `ґ` are letters of their own, not `и`, `і` and `г` with a mark.
/// - U+02BC (modifier letter apostrophe, the recommended Ukrainian
///   apostrophe) is a letter to Unicode and would otherwise glue `пʼять`
///   into one token while `п'ять` and `п’ять` split; making it a separator
///   gives all three spellings the same tokens.
pub(crate) const TOKENIZE: &str = "unicode61 remove_diacritics 2 separators 'ʼ'";

/// The extra separators in [`TOKENIZE`]; the query builder must agree.
pub(crate) const SEPARATORS: &str = "ʼ";

/// Prefix lengths with their own index. The benchmark (`examples/bench`)
/// measured, at 250,000 messages: without a prefix index a common 2-letter
/// prefix takes 50 ms p50 and 1 letter 240 ms; with `'1 2 3'` every 1 to 3
/// letter prefix takes about 12 ms p95, for 2.5 times the index size.
/// `'2 3'` saves 12% of that but leaves the first keystroke at 190 ms p95.
pub(crate) const PREFIX: &str = "1 2 3";

/// The highest schema version this build knows.
pub(crate) const VERSION: i64 = MIGRATIONS.len() as i64;

/// The migrations, in order. Never edit one that has shipped; append.
const MIGRATIONS: &[&str] = &[V1, V2, V3, V4, V5, V6, V7, V8, V9, V10, V11, V12];

/// Version 1. (Its accounts and message details gained columns in version
/// 2.)
///
/// Message ids are assigned in insertion order and never reused; order is by
/// `received_at` (then id) through indexes, not by id. The benchmark
/// compared this with ids built from `received_at`, which make newest-first
/// plain rowid order: that took short-prefix search from about 11 ms to
/// 0.05 ms at 250,000 messages but made the full-text index 47% larger, and
/// left the slowest queries (common 4-letter prefixes, two common words)
/// where they were.
const V1: &str = r#"
CREATE TABLE accounts (
    id       INTEGER PRIMARY KEY,
    kind     TEXT NOT NULL,
    address  TEXT NOT NULL,
    cursor   TEXT
);

CREATE TABLE mailboxes (
    id          INTEGER PRIMARY KEY,
    account_id  INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    remote_id   TEXT NOT NULL,
    name        TEXT NOT NULL,
    role        INTEGER NOT NULL,
    UNIQUE (account_id, remote_id)
);

-- One row per message, holding only what a list row shows, so that list
-- queries touch few pages. `role` is the most significant role among the
-- message's mailboxes (see `RoleRank`), NULL when it is in none.
CREATE TABLE messages (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id       INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    remote_id        TEXT NOT NULL,
    received_at      INTEGER NOT NULL,
    role             INTEGER,
    seen             INTEGER NOT NULL,
    flagged          INTEGER NOT NULL,
    has_attachments  INTEGER NOT NULL,
    sender_name      TEXT,
    sender_email     TEXT,
    subject          TEXT NOT NULL,
    preview          TEXT NOT NULL,
    fts_hash         INTEGER NOT NULL,
    UNIQUE (account_id, remote_id)
);
CREATE INDEX messages_role ON messages(role, received_at);
CREATE INDEX messages_flagged ON messages(received_at) WHERE flagged = 1;
-- Narrow copy of (id, received_at) so that ordering thousands of search
-- matches by date reads a small index instead of the wide rows.
CREATE INDEX messages_time ON messages(id, received_at);

-- Everything else about a message, read only when it is opened.
CREATE TABLE message_details (
    message_id              INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
    thread_id               TEXT,
    sent_at                 INTEGER,
    size                    INTEGER NOT NULL,
    message_id_header       TEXT,
    in_reply_to             TEXT NOT NULL,
    refs                    TEXT NOT NULL,
    from_addrs              TEXT NOT NULL,
    to_addrs                TEXT NOT NULL,
    cc_addrs                TEXT NOT NULL,
    reply_to_addrs          TEXT NOT NULL,
    delivered_to            TEXT,
    list_unsubscribe        TEXT,
    list_unsubscribe_post   TEXT,
    authentication_results  TEXT,
    spam_report             TEXT,
    body_text               TEXT NOT NULL,
    html                    TEXT
);

CREATE TABLE message_mailboxes (
    message_id  INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    mailbox_id  INTEGER NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    PRIMARY KEY (message_id, mailbox_id)
) WITHOUT ROWID;
CREATE INDEX message_mailboxes_mailbox ON message_mailboxes(mailbox_id);

-- `received_at` is the message's, copied so the Files list is an index scan.
CREATE TABLE attachments (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    message_id   INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    received_at  INTEGER NOT NULL,
    remote_ref   TEXT NOT NULL,
    name         TEXT,
    mime_type    TEXT NOT NULL,
    size         INTEGER NOT NULL,
    inline       INTEGER NOT NULL
);
CREATE INDEX attachments_message ON attachments(message_id);
CREATE INDEX attachments_files ON attachments(received_at) WHERE inline = 0;

CREATE VIRTUAL TABLE message_fts USING fts5(
    subject, sender, recipients, body, attachments,
    content = '', contentless_delete = 1,
    tokenize = "{TOKENIZE}", prefix = '{PREFIX}'
);

-- Files mode: one row per attachment that is not an inline image.
CREATE VIRTUAL TABLE attachment_fts USING fts5(
    name, sender, subject,
    content = '', contentless_delete = 1,
    tokenize = "{TOKENIZE}", prefix = '{PREFIX}'
);

-- Foreign-key cascades fire these too, so removing an account cleans the
-- index.
CREATE TRIGGER messages_deleted AFTER DELETE ON messages BEGIN
    DELETE FROM message_fts WHERE rowid = old.id;
END;
CREATE TRIGGER attachments_deleted AFTER DELETE ON attachments BEGIN
    DELETE FROM attachment_fts WHERE rowid = old.id;
END;

-- Actions applied locally and not yet confirmed by the server.
CREATE TABLE pending_ops (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id  INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    remote_id   TEXT NOT NULL,
    action      TEXT NOT NULL,
    class       INTEGER NOT NULL,
    attempts    INTEGER NOT NULL DEFAULT 0,
    not_before  INTEGER NOT NULL DEFAULT 0,
    last_error  TEXT,
    created_at  INTEGER NOT NULL
);
CREATE INDEX pending_ops_message ON pending_ops(account_id, remote_id);
"#;

/// Version 2: what the core's sync engine and window need beyond version 1.
///
/// - `accounts.server_url`: where the account's server is (JMAP base URL).
/// - `accounts.relisting` and `relist_seen`: a full relisting after an
///   expired cursor, made crash-safe. While `relisting` is 1 every listed id
///   is recorded in `relist_seen` in the same transaction as its page, so a
///   relisting interrupted at any point resumes and still knows, at the end,
///   which local messages the server no longer has.
/// - `message_details.links`: the readable text's links (`[[start, end,
///   url], ...]`), which the text alone cannot give back.
/// - `message_details.text_plain`: the original `text/plain` part, stored
///   with the original HTML while `keep_original_bodies` is on, so the text
///   conversion can be re-run and judged on real mail.
/// - `unfetched`: messages the server listed but would not deliver in a
///   usable form (a backend `Protocol` error for that one message). The
///   sync moves on instead of stalling every later page, and keeps each one
///   here, in the same transaction as the page, to retry on every pass
///   until it is stored or the server no longer has it. Nothing listed is
///   ever silently dropped.
/// - `settings`: small named values (see `Store::keep_original_bodies`).
const V2: &str = r#"
ALTER TABLE accounts ADD COLUMN server_url TEXT;
ALTER TABLE accounts ADD COLUMN relisting INTEGER NOT NULL DEFAULT 0;

CREATE TABLE relist_seen (
    account_id  INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    remote_id   TEXT NOT NULL,
    PRIMARY KEY (account_id, remote_id)
) WITHOUT ROWID;

ALTER TABLE message_details ADD COLUMN links TEXT NOT NULL DEFAULT '[]';
ALTER TABLE message_details ADD COLUMN text_plain TEXT;

CREATE TABLE unfetched (
    account_id  INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    remote_id   TEXT NOT NULL,
    error       TEXT NOT NULL,
    attempts    INTEGER NOT NULL,
    PRIMARY KEY (account_id, remote_id)
) WITHOUT ROWID;

CREATE TABLE settings (
    key    TEXT PRIMARY KEY,
    value  TEXT NOT NULL
) WITHOUT ROWID;
"#;

/// Version 3: account ids are never reused, and every account carries a
/// write generation.
///
/// - `accounts.id` becomes `AUTOINCREMENT`, so an id once removed never
///   names another account (anything that cached "account 3" cannot end up
///   acting on a different account). SQLite cannot add `AUTOINCREMENT` to an
///   existing column, so the table is rebuilt with its rows and ids; the
///   other tables refer to it by name and keep working. `migrate` runs this
///   with foreign keys off, as SQLite's table-rebuild procedure requires.
/// - `accounts.sync_gen` counts the account's sync writes (pages, mailbox
///   lists, relistings, repairs). A sync step reads it before fetching from
///   the server and writes its snapshot only if it is unchanged, so a
///   snapshot can never overwrite state another writer stored after it was
///   fetched.
/// - Unnamed attachments that are not inline images join the Files index
///   (by sender and subject), as new syncs now index them.
const V3: &str = r#"
CREATE TABLE accounts_v3 (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    kind        TEXT NOT NULL,
    address     TEXT NOT NULL,
    cursor      TEXT,
    server_url  TEXT,
    relisting   INTEGER NOT NULL DEFAULT 0,
    sync_gen    INTEGER NOT NULL DEFAULT 0
);
INSERT INTO accounts_v3 (id, kind, address, cursor, server_url, relisting)
    SELECT id, kind, address, cursor, server_url, relisting FROM accounts;
DROP TABLE accounts;
ALTER TABLE accounts_v3 RENAME TO accounts;

-- Unnamed non-inline attachments were left out of the Files index before;
-- index them by sender and subject.
INSERT INTO attachment_fts (rowid, name, sender, subject)
    SELECT a.id, '', coalesce(m.sender_name, '') || ' ' || coalesce(m.sender_email, ''), m.subject
    FROM attachments a JOIN messages m ON m.id = a.message_id
    WHERE a.inline = 0 AND a.name IS NULL;
"#;

/// Version 4: what the Mac window's catch-up list and reader need.
///
/// - `messages_junk_unseen`: a partial index of junk that is not seen yet,
///   in date order. The catch-up list ends with unseen junk and the window
///   shows how much there is; with this index both are a scan of exactly
///   those rows, however much seen junk piles up beside them. It holds only
///   unseen junk, so it costs next to nothing.
/// - `message_details.needs_original`: the converter judged the message
///   image-only (`doormat_text::needs_original`), so its readable text cannot
///   stand in for it and the reader offers the original. Computed when the
///   message is converted, at sync or reconvert, so opening a message never
///   parses HTML.
/// - The stored converter version is forgotten: text converted before this
///   version has no `needs_original` worked out, which is exactly what stale
///   text means, so the next reconvert fills it in from the stored originals.
const V4: &str = r#"
CREATE INDEX messages_junk_unseen ON messages(received_at) WHERE role = 1 AND seen = 0;
ALTER TABLE message_details ADD COLUMN needs_original INTEGER NOT NULL DEFAULT 0;
DELETE FROM settings WHERE key = 'converter_version';
"#;

/// Version 5: notifications and the code on the row.
///
/// - `messages.code`: the one-time code the converter found in the
///   message (`doormat_text::find_code`), shown on the list row and offered
///   on the notification. Computed at sync and at reconvert.
/// - `accounts.caught_up`: the account's change feed has been followed to
///   its end since the account was added or last relisted. Only messages
///   first stored after that are new mail; the first full sync and a
///   relisting bring old mail, which must never be announced. Accounts
///   that already have a cursor and are not relisting have synced before.
/// - `arrivals`: new mail to announce, and what was announced. A sync
///   writes a row in the same transaction as the message it first stores,
///   so a crash between the store and the announcement loses nothing.
///   The announcer decides each row once (`state` 1 announced, 2 passed
///   over: seen, moved, acted on, or too old by then) and never again. A
///   row outlives its message, so a message removed and listed again (a
///   relisting, a verify) is never announced twice; rows are pruned only
///   once they are too old to be announced anyway.
/// - The stored converter version is forgotten, so the next reconvert
///   fills in the codes of mail stored before this version.
const V5: &str = r#"
ALTER TABLE messages ADD COLUMN code TEXT;
ALTER TABLE accounts ADD COLUMN caught_up INTEGER NOT NULL DEFAULT 0;
UPDATE accounts SET caught_up = 1 WHERE cursor IS NOT NULL AND relisting = 0;
CREATE TABLE arrivals (
    account_id   INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    remote_id    TEXT NOT NULL,
    received_at  INTEGER NOT NULL,
    state        INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (account_id, remote_id)
) WITHOUT ROWID;
CREATE INDEX arrivals_pending ON arrivals(account_id) WHERE state = 0;
DELETE FROM settings WHERE key = 'converter_version';
"#;

/// Version 6: arrivals are recorded whenever a message is first stored,
/// and announced in two phases.
///
/// - `arrivals.recorded_at`: when the row was written. Rows are pruned by
///   it, so neither mail dated in the future nor a store synced only by
///   the CLI (which never announces) makes the table grow.
/// - `arrivals.state` now means: 0 waiting to be announced (delivered on
///   every pass while it is still worth a notification), 1 acknowledged by
///   the app (its banner was shown), 2 dropped (no longer worth one).
///   Version 5's 1 (announced) and 2 (passed over) keep their place.
/// - Every message already stored gets a dropped row, so nothing stored
///   before this version is ever announced, whatever pass it came from
///   (a first sync interrupted before the upgrade included).
/// - `accounts.caught_up` is dropped: whether a message is new no longer
///   depends on the kind of pass that stored it.
const V6: &str = r#"
ALTER TABLE arrivals ADD COLUMN recorded_at INTEGER NOT NULL DEFAULT 0;
UPDATE arrivals SET recorded_at = CAST(strftime('%s', 'now') AS INTEGER);
UPDATE arrivals SET state = 2 WHERE state = 0;
INSERT OR IGNORE INTO arrivals (account_id, remote_id, received_at, state, recorded_at)
    SELECT account_id, remote_id, received_at, 2, CAST(strftime('%s', 'now') AS INTEGER) FROM messages;
ALTER TABLE accounts DROP COLUMN caught_up;
"#;

/// Version 7: `accounts.oauth_client`, the name of the OAuth client a
/// Google account signs in through (one client per Google account, each in
/// the Keychain under its name). `NULL` for JMAP accounts, and for Google
/// accounts added before clients had names: they use the only client
/// stored.
const V7: &str = r#"
ALTER TABLE accounts ADD COLUMN oauth_client TEXT;
"#;

/// Version 8: a check after every full listing, and actions the server
/// keeps refusing.
///
/// - `accounts.verify_due`: a full listing (the first sync, or a relisting
///   after an expired cursor) has started and its id-only check against a
///   second listing has not run yet. A listing whose server deletes mail
///   while it pages (Gmail empties Trash and Spam daily) can skip a
///   message; the check finds it. Set for every Gmail account, so one
///   whose first sync is under way when this version arrives gets it too.
/// - `pending_ops.refusals`: how many times the server refused this
///   action for this message (as opposed to not answering). After a few
///   the action is dropped and the message fetched again.
const V8: &str = r#"
ALTER TABLE accounts ADD COLUMN verify_due INTEGER NOT NULL DEFAULT 0;
UPDATE accounts SET verify_due = 1 WHERE kind = 'gmail' OR relisting = 1;
ALTER TABLE pending_ops ADD COLUMN refusals INTEGER NOT NULL DEFAULT 0;
"#;

/// Version 9: the board, the junk list's reasons, and the outbox. Only
/// adds: no row of mail, of queued actions or of anything else is touched
/// but the converter version.
///
/// - `messages.until`: the day a kept message is good until
///   (`doormat_text::find_until`), as that date at 00:00 UTC; `NULL` when
///   it names none. Pins with one are the board's "Until a date" list and
///   come down by themselves after it.
/// - `messages.junk_why`: the junk row's reason line ("Gmail: SPF pass"),
///   from the stored verdict headers (`doormat_text::junk::reasons`).
/// - `messages.unsubscribe`: the trustworthy one-click unsubscribe URL
///   (`doormat_text::junk::unsubscribe`); `NULL` when there is none.
/// - `message_details.spam_score` and `dkim_signatures`: two more headers
///   the junk list needs (Stalwart's `X-Spam-Score`; every
///   `DKIM-Signature`, a JSON list of strings).
/// - `outbox`: mail to send and unsubscribes to make, each held until
///   `not_before` (the take-back window) and then sent by the sync side.
///   `state` 0 queued (not handed to the server yet, or refused by it
///   outright; can be cancelled), 1 sending (handed over, the outcome not
///   known: never sent again before the server is asked whether it has
///   it), 2 sent, 3 failed (given up, `last_error` says why), 4 cancelled.
///   `kind` is `send` or `unsubscribe`; `payload` is the core's JSON;
///   `message_id` a send's `Message-ID`; `remote_id` the sent copy's id.
/// - The stored converter version is forgotten, so the next reconvert
///   works out the three new message columns for mail already stored.
const V9: &str = r#"
ALTER TABLE messages ADD COLUMN until INTEGER;
ALTER TABLE messages ADD COLUMN junk_why TEXT;
ALTER TABLE messages ADD COLUMN unsubscribe TEXT;
ALTER TABLE message_details ADD COLUMN spam_score TEXT;
ALTER TABLE message_details ADD COLUMN dkim_signatures TEXT NOT NULL DEFAULT '[]';
CREATE TABLE outbox (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id   INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    kind         TEXT NOT NULL,
    payload      TEXT NOT NULL,
    message_id   TEXT,
    not_before   INTEGER NOT NULL,
    attempts     INTEGER NOT NULL DEFAULT 0,
    state        INTEGER NOT NULL DEFAULT 0,
    last_error   TEXT,
    remote_id    TEXT,
    created_at   INTEGER NOT NULL,
    finished_at  INTEGER
);
CREATE INDEX outbox_due ON outbox(account_id, not_before) WHERE state <= 1;
DELETE FROM settings WHERE key = 'converter_version';
"#;

/// Version 10: two indexes, for search and the From picker. Only adds.
///
/// - `messages_search`: `messages_time`'s `(id, received_at)` plus the
///   list role and the sender address. Search reads its matches through
///   it, and with Trash left out (the default) and the "Only from" filter
///   it must look at both for every match; this way it never reads the
///   wide message rows, and counting matches by sender is a scan of it.
/// - `message_details_delivered`: the addresses mail was delivered to,
///   without case, so the owner's per-site aliases are listed from the
///   index instead of a scan of every message's details.
const V10: &str = r#"
CREATE INDEX messages_search ON messages(id, received_at, role, sender_email);
CREATE INDEX message_details_delivered ON message_details(delivered_to COLLATE NOCASE)
    WHERE delivered_to IS NOT NULL;
"#;

/// Version 11: what the outbox needs so that no send goes twice and no
/// draft is lost. Only adds.
///
/// - `outbox.unsure_since`: when a send's outcome first became unknown
///   (it was handed over and no clear answer came). From then on it is
///   never sent again, only looked for, until it is found or given up as
///   "may not have been sent".
/// - `outbox.discarded`: the window has the draft of a failed or
///   taken-back send back (1), so its kept files can go and the entry can
///   be pruned. Entries finished before this version had their files
///   removed already, so they count as discarded.
/// - `outbox.message_ref`: the local message an unsubscribe came from, so
///   a second one for the same message can be refused in the same
///   transaction that queues it; filled in for unsubscribes already kept.
const V11: &str = r#"
ALTER TABLE outbox ADD COLUMN unsure_since INTEGER;
ALTER TABLE outbox ADD COLUMN discarded INTEGER NOT NULL DEFAULT 0;
ALTER TABLE outbox ADD COLUMN message_ref INTEGER;
UPDATE outbox SET discarded = 1 WHERE state >= 2;
UPDATE outbox SET message_ref = json_extract(payload, '$.message')
    WHERE kind = 'unsubscribe' AND json_valid(payload);
CREATE INDEX outbox_message ON outbox(message_ref) WHERE message_ref IS NOT NULL AND state <= 1;
"#;

/// Version 12: every stored one-click unsubscribe offer is forgotten, and
/// nothing else changes.
///
/// The offers were decided by older rules: one that dropped an empty
/// second `List-Unsubscribe` (or `-Post`) before counting, and before it
/// ones that kept only the first instance or believed a sender's own
/// `Authentication-Results`. The headers those rules stored cannot tell
/// what was dropped, so no stored offer can be trusted, and none may be
/// queued. A message gets its offer back, by the current rule, when it is
/// fetched again.
const V12: &str = r#"
UPDATE messages SET unsubscribe = NULL WHERE unsubscribe IS NOT NULL;
"#;

/// Brings the schema up to [`VERSION`].
///
/// Each step runs in an immediate (write-locked) transaction that reads the
/// version again after taking the lock, so two processes opening an old
/// file at once never run the same step twice: the second one waits, then
/// sees the step done. The caller runs this with foreign keys off (see
/// [`V3`]).
pub(crate) fn migrate(conn: &mut Connection) -> Result<()> {
    let version = |c: &Connection| -> Result<i64> { Ok(c.query_row("PRAGMA user_version", [], |r| r.get(0))?) };
    // Fast path without a write lock: the file is current.
    if version(conn)? == VERSION {
        return Ok(());
    }
    loop {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let found = version(&tx)?;
        if found > VERSION {
            return Err(StoreError::TooNew {
                found,
                supported: VERSION,
            });
        }
        if found == VERSION {
            tx.commit()?;
            return Ok(());
        }
        let sql = MIGRATIONS[found as usize]
            .replace("{TOKENIZE}", TOKENIZE)
            .replace("{PREFIX}", PREFIX);
        tx.execute_batch(&sql)?;
        tx.pragma_update(None, "user_version", found + 1)?;
        tx.commit()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file written by a version-1 build gains version 2's columns with
    /// their defaults, and keeps its data.
    #[test]
    fn version_one_files_are_upgraded_in_place() {
        let mut conn = Connection::open_in_memory().unwrap();
        let v1 = V1.replace("{TOKENIZE}", TOKENIZE).replace("{PREFIX}", PREFIX);
        conn.execute_batch(&v1).unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        conn.execute("INSERT INTO accounts (kind, address, cursor) VALUES ('jmap', 'a@b', 'c1')", [])
            .unwrap();

        migrate(&mut conn).unwrap();
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(version, VERSION);
        let (cursor, url, relisting): (String, Option<String>, i64) = conn
            .query_row("SELECT cursor, server_url, relisting FROM accounts", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        assert_eq!((cursor.as_str(), url, relisting), ("c1", None, 0));

        // The rebuilt table still anchors the cascades, and ids are not reused.
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        conn.execute("INSERT INTO mailboxes (account_id, remote_id, name, role) VALUES (1, 'm', 'm', 2)", [])
            .unwrap();
        conn.execute("DELETE FROM accounts WHERE id = 1", []).unwrap();
        let left: i64 = conn.query_row("SELECT count(*) FROM mailboxes", [], |r| r.get(0)).unwrap();
        assert_eq!(left, 0);
        conn.execute("INSERT INTO accounts (kind, address) VALUES ('jmap', 'c@d')", []).unwrap();
        assert_eq!(conn.last_insert_rowid(), 2);
    }

    /// A version-5 store (its first sync perhaps interrupted, with waiting
    /// arrivals for mail it listed) announces nothing it already holds
    /// after the upgrade; mail stored after it is recorded as usual.
    #[test]
    fn nothing_stored_before_version_six_is_ever_announced() {
        let mut conn = Connection::open_in_memory().unwrap();
        for m in &MIGRATIONS[..5] {
            conn.execute_batch(&m.replace("{TOKENIZE}", TOKENIZE).replace("{PREFIX}", PREFIX)).unwrap();
        }
        conn.pragma_update(None, "user_version", 5).unwrap();
        conn.execute_batch(
            "INSERT INTO accounts (kind, address, cursor, caught_up) VALUES ('jmap', 'a@b', 'c1', 1);
             INSERT INTO messages (account_id, remote_id, received_at, seen, flagged, has_attachments,
                                   subject, preview, fts_hash)
                 VALUES (1, 'listed', 100, 0, 0, 0, 's', 'p', 0), (1, 'waiting', 100, 0, 0, 0, 's', 'p', 0);
             INSERT INTO arrivals (account_id, remote_id, received_at, state) VALUES (1, 'waiting', 100, 0);",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let waiting: i64 = conn.query_row("SELECT count(*) FROM arrivals WHERE state = 0", [], |r| r.get(0)).unwrap();
        let dropped: i64 = conn.query_row("SELECT count(*) FROM arrivals WHERE state = 2", [], |r| r.get(0)).unwrap();
        assert_eq!((waiting, dropped), (0, 2));
        let has_column: i64 = conn
            .query_row("SELECT count(*) FROM pragma_table_info('accounts') WHERE name = 'caught_up'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(has_column, 0, "caught_up is gone");
    }

    /// A version-7 store: Gmail accounts (a first sync perhaps under way)
    /// and relisting accounts get their listing checked; queued actions
    /// start with no refusals.
    #[test]
    fn version_eight_schedules_a_check_of_gmail_listings() {
        let mut conn = Connection::open_in_memory().unwrap();
        for m in &MIGRATIONS[..7] {
            conn.execute_batch(&m.replace("{TOKENIZE}", TOKENIZE).replace("{PREFIX}", PREFIX)).unwrap();
        }
        conn.pragma_update(None, "user_version", 7).unwrap();
        conn.execute_batch(
            "INSERT INTO accounts (kind, address, cursor) VALUES ('gmail', 'g@gmail.com', 'c'), ('jmap', 'j@x', 'c');
             INSERT INTO accounts (kind, address, relisting) VALUES ('jmap', 'r@x', 1);
             INSERT INTO pending_ops (account_id, remote_id, action, class, created_at) VALUES (2, 'm', 'dismiss', 0, 1);",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let due: Vec<(String, i64)> = conn
            .prepare("SELECT address, verify_due FROM accounts ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(due, [("g@gmail.com".into(), 1), ("j@x".into(), 0), ("r@x".into(), 1)]);
        let refusals: i64 = conn.query_row("SELECT refusals FROM pending_ops", [], |r| r.get(0)).unwrap();
        assert_eq!(refusals, 0);
    }

    /// A version-8 store (the owner's, once this build is installed): mail,
    /// queued actions, arrivals and settings all stay; the new columns are
    /// empty, the outbox exists and is empty, and the converter version is
    /// forgotten so a reconvert fills the new columns in.
    #[test]
    fn version_nine_keeps_everything_and_forgets_the_converter() {
        let mut conn = Connection::open_in_memory().unwrap();
        for m in &MIGRATIONS[..8] {
            conn.execute_batch(&m.replace("{TOKENIZE}", TOKENIZE).replace("{PREFIX}", PREFIX)).unwrap();
        }
        conn.pragma_update(None, "user_version", 8).unwrap();
        conn.execute_batch(
            "INSERT INTO accounts (kind, address, cursor) VALUES ('jmap', 'a@b', 'c1');
             INSERT INTO mailboxes (account_id, remote_id, name, role) VALUES (1, 'in', 'Inbox', 2);
             INSERT INTO messages (account_id, remote_id, received_at, role, seen, flagged, has_attachments,
                                   subject, preview, fts_hash, code)
                 VALUES (1, 'r1', 100, 2, 0, 1, 0, 'Ticket', 'p', 7, '4821');
             INSERT INTO message_details (message_id, size, in_reply_to, refs, from_addrs, to_addrs, cc_addrs,
                                          reply_to_addrs, body_text, list_unsubscribe)
                 VALUES (1, 10, '[]', '[]', '[]', '[]', '[]', '[]', 'text', '<https://u.example/1>');
             INSERT INTO message_mailboxes (message_id, mailbox_id) VALUES (1, 1);
             INSERT INTO message_fts (rowid, subject, sender, recipients, body, attachments)
                 VALUES (1, 'Ticket', '', '', 'text', '');
             INSERT INTO pending_ops (account_id, remote_id, action, class, created_at)
                 VALUES (1, 'r1', 'dismiss', 0, 1), (1, 'r1', 'flagged:1', 2, 1);
             INSERT INTO arrivals (account_id, remote_id, received_at, state, recorded_at) VALUES (1, 'r1', 100, 0, 1);
             INSERT INTO settings (key, value) VALUES ('converter_version', '2'), ('store_id', 'x'),
                                                      ('keep_original_bodies', '0');",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(version, VERSION);
        let row: (String, Option<String>, i64, Option<i64>, Option<String>, Option<String>) = conn
            .query_row("SELECT subject, code, flagged, until, junk_why, unsubscribe FROM messages", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
            })
            .unwrap();
        assert_eq!(row, ("Ticket".into(), Some("4821".into()), 1, None, None, None));
        let details: (String, Option<String>, String, Option<String>) = conn
            .query_row("SELECT body_text, list_unsubscribe, dkim_signatures, spam_score FROM message_details", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .unwrap();
        assert_eq!(details, ("text".into(), Some("<https://u.example/1>".into()), "[]".into(), None));
        let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("SELECT count(*) FROM pending_ops"), 2);
        assert_eq!(count("SELECT count(*) FROM arrivals WHERE state = 0"), 1);
        assert_eq!(count("SELECT count(*) FROM message_mailboxes"), 1);
        assert_eq!(count("SELECT count(*) FROM message_fts WHERE message_fts MATCH 'ticket'"), 1);
        assert_eq!(count("SELECT count(*) FROM outbox"), 0);
        assert_eq!(count("SELECT count(*) FROM settings WHERE key = 'converter_version'"), 0);
        assert_eq!(count("SELECT count(*) FROM settings WHERE key IN ('store_id', 'keep_original_bodies')"), 2);
        // The outbox follows its account.
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        conn.execute(
            "INSERT INTO outbox (account_id, kind, payload, not_before, created_at) VALUES (1, 'send', '{}', 0, 0)",
            [],
        )
        .unwrap();
        conn.execute("DELETE FROM accounts WHERE id = 1", []).unwrap();
        assert_eq!(count("SELECT count(*) FROM outbox"), 0);
    }

    /// A version-9 store keeps everything (mail, queued actions, the
    /// outbox) and gains the two indexes, which search and the From picker
    /// then read through.
    #[test]
    fn version_ten_adds_the_search_and_arrival_indexes() {
        let mut conn = Connection::open_in_memory().unwrap();
        for m in &MIGRATIONS[..9] {
            conn.execute_batch(&m.replace("{TOKENIZE}", TOKENIZE).replace("{PREFIX}", PREFIX)).unwrap();
        }
        conn.pragma_update(None, "user_version", 9).unwrap();
        conn.execute_batch(
            "INSERT INTO accounts (kind, address, cursor) VALUES ('jmap', 'a@b', 'c1');
             INSERT INTO mailboxes (account_id, remote_id, name, role) VALUES (1, 'in', 'Inbox', 2);
             INSERT INTO messages (account_id, remote_id, received_at, role, seen, flagged, has_attachments,
                                   sender_email, subject, preview, fts_hash, until)
                 VALUES (1, 'r1', 100, 2, 0, 1, 0, 'x@shop.example', 'Ticket', 'p', 7, 86400);
             INSERT INTO message_details (message_id, size, in_reply_to, refs, from_addrs, to_addrs, cc_addrs,
                                          reply_to_addrs, body_text, delivered_to)
                 VALUES (1, 10, '[]', '[]', '[]', '[]', '[]', '[]', 'text', 'Shop@Me.example');
             INSERT INTO message_fts (rowid, subject, sender, recipients, body, attachments)
                 VALUES (1, 'Ticket', 'x@shop.example', '', 'text', '');
             INSERT INTO pending_ops (account_id, remote_id, action, class, created_at) VALUES (1, 'r1', 'dismiss', 0, 1);
             INSERT INTO outbox (account_id, kind, payload, not_before, created_at) VALUES (1, 'send', '{}', 5, 1);",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("PRAGMA user_version"), VERSION);
        assert_eq!(count("SELECT count(*) FROM sqlite_schema WHERE name IN ('messages_search', 'message_details_delivered')"), 2);
        assert_eq!(count("SELECT count(*) FROM messages WHERE until = 86400 AND sender_email = 'x@shop.example'"), 1);
        assert_eq!(count("SELECT count(*) FROM message_details WHERE delivered_to = 'Shop@Me.example'"), 1);
        assert_eq!(count("SELECT count(*) FROM pending_ops"), 1);
        assert_eq!(count("SELECT count(*) FROM outbox WHERE state = 0"), 1);
        assert_eq!(count("SELECT count(*) FROM message_fts WHERE message_fts MATCH 'tick*'"), 1);
        let plan: String = conn
            .prepare(
                "EXPLAIN QUERY PLAN SELECT delivered_to, count(*) FROM message_details
                 INDEXED BY message_details_delivered
                 WHERE delivered_to IS NOT NULL GROUP BY delivered_to COLLATE NOCASE",
            )
            .unwrap()
            .query_map([], |r| r.get::<_, String>(3))
            .unwrap()
            .map(|r| r.unwrap())
            .collect::<Vec<_>>()
            .join("; ");
        assert!(plan.contains("COVERING INDEX message_details_delivered"), "{plan}");
    }

    /// Several processes opening an old file at the same moment: every one
    /// succeeds and each step ran once.
    #[test]
    fn concurrent_opens_of_an_old_file_migrate_it_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get::<_, String>(0)).unwrap();
            let v1 = V1.replace("{TOKENIZE}", TOKENIZE).replace("{PREFIX}", PREFIX);
            conn.execute_batch(&v1).unwrap();
            conn.pragma_update(None, "user_version", 1).unwrap();
        }
        let threads: Vec<_> = (0..6)
            .map(|_| {
                let path = path.clone();
                std::thread::spawn(move || crate::Store::open(&path).map(|_| ()))
            })
            .collect();
        for t in threads {
            t.join().unwrap().unwrap();
        }
        let conn = Connection::open(&path).unwrap();
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(version, VERSION);
    }

    /// A version-11 store forgets every stored unsubscribe offer, so none
    /// decided by an older rule can be queued, and changes nothing else:
    /// every other column of every table is as it was.
    #[test]
    fn version_twelve_forgets_unsubscribe_offers_and_nothing_else() {
        let mut conn = Connection::open_in_memory().unwrap();
        for m in &MIGRATIONS[..11] {
            conn.execute_batch(&m.replace("{TOKENIZE}", TOKENIZE).replace("{PREFIX}", PREFIX)).unwrap();
        }
        conn.pragma_update(None, "user_version", 11).unwrap();
        conn.execute_batch(
            r#"INSERT INTO accounts (kind, address, cursor) VALUES ('jmap', 'a@b', 'c1');
             INSERT INTO mailboxes (account_id, remote_id, name, role) VALUES (1, 'jk', 'Junk', 1);
             INSERT INTO messages (account_id, remote_id, received_at, role, seen, flagged, has_attachments,
                                   sender_email, subject, preview, fts_hash, junk_why, unsubscribe, code)
                 VALUES (1, 'r1', 100, 1, 0, 0, 0, 'x@shop.example', 'Sale', 'p', 7, 'Stalwart: X (5.00)',
                         'https://shop.example/u', NULL),
                        (1, 'r2', 200, 2, 1, 1, 0, 'y@else.example', 'Ticket', 'q', 8, NULL, NULL, '4821');
             INSERT INTO message_details (message_id, size, in_reply_to, refs, from_addrs, to_addrs, cc_addrs,
                                          reply_to_addrs, body_text, list_unsubscribe, list_unsubscribe_post)
                 VALUES (1, 10, '[]', '[]', '[]', '[]', '[]', '[]', 'text', '<https://shop.example/u>',
                         'List-Unsubscribe=One-Click');
             INSERT INTO message_mailboxes (message_id, mailbox_id) VALUES (1, 1);
             INSERT INTO pending_ops (account_id, remote_id, action, class, created_at) VALUES (1, 'r1', 'junk', 0, 1);
             INSERT INTO outbox (account_id, kind, payload, not_before, created_at, message_ref)
                 VALUES (1, 'unsubscribe', '{"v":1,"url":"https://shop.example/u","message":1}', 5, 1, 1);
             INSERT INTO settings (key, value) VALUES ('converter_version', '4'), ('store_id', 'x');"#,
        )
        .unwrap();
        let dump = |conn: &Connection| -> Vec<String> {
            let tables: Vec<String> = conn
                .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE '%fts%' ORDER BY name")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            let mut out = Vec::new();
            for t in tables {
                let mut stmt = conn.prepare(&format!("SELECT * FROM \"{t}\"")).unwrap();
                let names: Vec<String> = stmt.column_names().map(str::to_owned).collect();
                let rows = stmt
                    .query_map([], |r| {
                        let mut cells = Vec::new();
                        for (i, n) in names.iter().enumerate() {
                            let v: rusqlite::types::Value = r.get(i)?;
                            cells.push(format!("{n}={v:?}"));
                        }
                        Ok(cells.join(","))
                    })
                    .unwrap()
                    .map(|r| r.unwrap());
                out.extend(rows.map(|row| format!("{t}: {row}")));
            }
            let schema: Vec<String> = conn
                .prepare("SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL ORDER BY name")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            out.sort();
            out.extend(schema);
            out
        };
        let before = dump(&conn);
        migrate(&mut conn).unwrap();
        let after = dump(&conn);
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(version, VERSION);
        let offers: i64 = conn.query_row("SELECT count(*) FROM messages WHERE unsubscribe IS NOT NULL", [], |r| r.get(0)).unwrap();
        assert_eq!(offers, 0, "no stored offer survives");
        // Exactly one cell differs: the offer of message 1.
        let changed: Vec<(&String, &String)> = before.iter().zip(&after).filter(|(b, a)| b != a).collect();
        assert_eq!(before.len(), after.len());
        assert_eq!(changed.len(), 1, "{changed:#?}");
        let (b, a) = changed[0];
        assert!(b.starts_with("messages: id=Integer(1)"), "{b}");
        assert_eq!(b.replace(r#"unsubscribe=Text("https://shop.example/u")"#, "unsubscribe=Null"), *a);
    }

    /// A version-10 outbox keeps every entry; those already finished (whose
    /// files are gone) count as discarded, live ones do not, and kept
    /// unsubscribes learn which message they came from.
    #[test]
    fn version_eleven_marks_finished_entries_discarded() {
        let mut conn = Connection::open_in_memory().unwrap();
        for m in &MIGRATIONS[..10] {
            conn.execute_batch(&m.replace("{TOKENIZE}", TOKENIZE).replace("{PREFIX}", PREFIX)).unwrap();
        }
        conn.pragma_update(None, "user_version", 10).unwrap();
        conn.execute_batch(
            r#"INSERT INTO accounts (kind, address, cursor) VALUES ('jmap', 'a@b', 'c1');
             INSERT INTO outbox (account_id, kind, payload, not_before, state, created_at) VALUES
                 (1, 'send', '{}', 5, 0, 1), (1, 'send', '{}', 5, 1, 1), (1, 'send', '{}', 5, 3, 1),
                 (1, 'unsubscribe', '{"v":1,"url":"https://u.example","message":7}', 5, 0, 1);"#,
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let rows: Vec<(i64, i64, Option<i64>, Option<i64>)> = conn
            .prepare("SELECT state, discarded, unsure_since, message_ref FROM outbox ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(rows, [(0, 0, None, None), (1, 0, None, None), (3, 1, None, None), (0, 0, None, Some(7))]);
    }
}
