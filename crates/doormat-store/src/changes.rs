//! Whether a connection's own writes changed what a list shows.
//!
//! The sync loop tells the window to reload after a pass only when the
//! pass changed something on screen. Its own report cannot say so: a pass
//! rewrites every message the server mentions, and an upsert of a message
//! with a queued action first writes the server's state and then puts the
//! local action back, which changes nothing in the end. So the store
//! watches the rows themselves, on the syncing connection only.
//!
//! [`Store::track_list_changes`] installs `TEMP` triggers, which belong to
//! one connection and fire only for its statements, so the window's own
//! actions (on its own connection) are never mistaken for the sync's. The
//! first time a pass touches a message row, the row's visible columns as
//! they were are copied into a temporary table; [`Store::take_list_changes`]
//! compares those copies with the rows now and empties the table. A row
//! changed and changed back, or inserted and removed again, counts as no
//! change. The table is transactional, so a rolled-back page leaves no
//! trace, and it lives in memory (`temp_store = MEMORY`).

use rusqlite::OptionalExtension;

use crate::{Result, Store};

/// The columns of `messages` that a list row shows.
const VISIBLE: &[&str] = &[
    "account_id",
    "received_at",
    "role",
    "seen",
    "flagged",
    "has_attachments",
    "sender_name",
    "sender_email",
    "subject",
    "preview",
    "code",
];

impl Store {
    /// Starts recording which message rows this connection's writes touch,
    /// for [`take_list_changes`](Store::take_list_changes). Idempotent. Only
    /// writes made through this `Store` are recorded.
    pub fn track_list_changes(&self) -> Result<()> {
        let cols = VISIBLE.join(", ");
        let old: Vec<String> = VISIBLE.iter().map(|c| format!("old.{c}")).collect();
        let old = old.join(", ");
        let differs: Vec<String> = VISIBLE.iter().map(|c| format!("old.{c} IS NOT new.{c}")).collect();
        let differs = differs.join(" OR ");
        self.conn.execute_batch(&format!(
            "CREATE TEMP TABLE IF NOT EXISTS list_before (
                 id INTEGER PRIMARY KEY, existed INTEGER NOT NULL, {cols});
             CREATE TEMP TRIGGER IF NOT EXISTS list_before_insert AFTER INSERT ON messages BEGIN
                 INSERT OR IGNORE INTO list_before (id, existed) VALUES (new.id, 0);
             END;
             CREATE TEMP TRIGGER IF NOT EXISTS list_before_delete AFTER DELETE ON messages BEGIN
                 INSERT OR IGNORE INTO list_before (id, existed, {cols}) VALUES (old.id, 1, {old});
             END;
             CREATE TEMP TRIGGER IF NOT EXISTS list_before_update AFTER UPDATE ON messages
                 WHEN {differs} BEGIN
                 INSERT OR IGNORE INTO list_before (id, existed, {cols}) VALUES (old.id, 1, {old});
             END;"
        ))?;
        Ok(())
    }

    /// True when, since tracking started or since the last call, this
    /// connection's committed writes left any message row visibly different
    /// from before: added, removed, or with a list column changed (a move,
    /// a marker, the subject or preview, the sender). Forgets what it
    /// compared. False when tracking was never started.
    pub fn take_list_changes(&self) -> Result<bool> {
        let tracked = self
            .conn
            .prepare_cached("SELECT 1 FROM temp.sqlite_master WHERE type = 'table' AND name = 'list_before'")?
            .query_row([], |_| Ok(()))
            .optional()?
            .is_some();
        if !tracked {
            return Ok(false);
        }
        let differs: Vec<String> = VISIBLE.iter().map(|c| format!("b.{c} IS NOT m.{c}")).collect();
        let changed: bool = self.conn.query_row(
            &format!(
                "SELECT EXISTS (SELECT 1 FROM temp.list_before b LEFT JOIN main.messages m ON m.id = b.id
                 WHERE (b.existed = 1) != (m.id IS NOT NULL)
                    OR (b.existed = 1 AND ({})))",
                differs.join(" OR ")
            ),
            [],
            |r| r.get(0),
        )?;
        self.conn.execute("DELETE FROM temp.list_before", [])?;
        Ok(changed)
    }
}
