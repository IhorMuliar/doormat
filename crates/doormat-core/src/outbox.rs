//! What the core keeps for an outbox entry (the store's `outbox` table holds
//! the entry itself): the payload it writes, and the folder beside the
//! database where a send's built message waits.
//!
//! A send is built with `doormat-mime` when it is queued, files included,
//! and written to `<database>.outbox/<folder>/message.eml` before the entry
//! is queued. So the take-back window and every retry send exactly those
//! bytes, with the same `Message-ID`, and never read the original files
//! again: a file moved or changed after Send does not change what goes.
//!
//! The draft itself is kept too, so it is never lost: its text and
//! addresses in the entry's payload, its files copied into
//! `<folder>/files/<n>/<name>`. A send that fails, may not have gone, or is
//! taken back keeps all of it until the window says it has the draft back
//! (`Local::discard_outgoing`); only a sent one's folder goes by itself.
//!
//! `<database>` is the database's canonical path, so every spelling of
//! it (a symlink, `..`) shares one outbox folder.

use std::io::Write;
use std::path::{Path, PathBuf};

use doormat_model::Timestamp;

/// The account settings the identities the provider lists are recorded in
/// (JSON, read daily by the sync), when they were read, and the domains any
/// name of which the account sends (`doormat account domains`).
pub(crate) const IDENTITIES: &str = "identities";
pub(crate) const IDENTITIES_AT: &str = "identities_at";
pub(crate) const SEND_DOMAINS: &str = "send_domains";

/// The file a send's built message is kept in, inside its folder.
pub(crate) const MESSAGE_FILE: &str = "message.eml";

/// The folder inside an entry's folder that keeps the draft's files.
pub(crate) const FILES_DIR: &str = "files";

/// The folder beside the database that holds the outbox's messages. `db`
/// should be the canonical path (see `Local::outbox_dir`).
pub fn outbox_root(db: &Path) -> PathBuf {
    let mut p = db.as_os_str().to_owned();
    p.push(".outbox");
    PathBuf::from(p)
}

/// A send waiting in the outbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SendPayload {
    /// The folder under the outbox root holding [`MESSAGE_FILE`]: the
    /// random half of the `Message-ID`, hex only.
    pub folder: String,
    /// The envelope sender.
    pub from: String,
    /// The envelope recipients.
    pub to: Vec<String>,
    pub subject: String,
    /// The provider's thread the reply joins (Gmail).
    pub thread_id: Option<String>,
    /// The local id of the message replied to.
    pub reply_to: Option<i64>,
    /// The draft's text, as written.
    pub text: String,
    /// `from` was the address the replied message was delivered to.
    pub from_is_arrival: bool,
    /// The draft's files, as paths under the folder
    /// (`files/<n>/<name>`).
    pub files: Vec<String>,
    /// A reply's receiving account (the replied message's), which a draft
    /// coming back from this entry keeps; `None` for new mail and for
    /// entries queued before it was kept.
    pub receiving: Option<i64>,
}

impl SendPayload {
    pub fn to_json(&self) -> String {
        serde_json::json!({
            "v": 3,
            "folder": self.folder,
            "from": self.from,
            "to": self.to,
            "subject": self.subject,
            "thread_id": self.thread_id,
            "reply_to": self.reply_to,
            "text": self.text,
            "from_is_arrival": self.from_is_arrival,
            "files": self.files,
            "receiving": self.receiving,
        })
        .to_string()
    }

    pub fn parse(json: &str) -> Option<Self> {
        let v: serde_json::Value = serde_json::from_str(json).ok()?;
        let folder = v["folder"].as_str()?.to_owned();
        if !safe_folder(&folder) {
            return None;
        }
        Some(SendPayload {
            folder,
            from: v["from"].as_str()?.to_owned(),
            to: v["to"].as_array()?.iter().filter_map(|t| t.as_str().map(str::to_owned)).collect(),
            subject: v["subject"].as_str().unwrap_or_default().to_owned(),
            thread_id: v["thread_id"].as_str().map(str::to_owned),
            reply_to: v["reply_to"].as_i64(),
            text: v["text"].as_str().unwrap_or_default().to_owned(),
            from_is_arrival: v["from_is_arrival"].as_bool().unwrap_or_default(),
            // Only paths the outbox wrote: `files/<n>/<name>`, one plain
            // name, so none points outside the folder.
            files: v["files"]
                .as_array()
                .map(|list| list.iter().filter_map(|f| f.as_str()).filter(|f| safe_file(f)).map(str::to_owned).collect())
                .unwrap_or_default(),
            receiving: v["receiving"].as_i64(),
        })
    }

    /// Where its message is, under `root`.
    pub fn message_path(&self, root: &Path) -> PathBuf {
        root.join(&self.folder).join(MESSAGE_FILE)
    }

    /// Where its kept files are, under `root`.
    pub fn file_paths(&self, root: &Path) -> Vec<PathBuf> {
        let dir = root.join(&self.folder);
        self.files.iter().map(|f| dir.join(f)).collect()
    }
}

/// A file path the outbox writes inside an entry's folder:
/// `files/<digits>/<one plain name>`.
fn safe_file(path: &str) -> bool {
    let mut parts = path.split('/');
    let (Some(dir), Some(n), Some(name), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    dir == FILES_DIR
        && !n.is_empty()
        && n.bytes().all(|b| b.is_ascii_digit())
        && !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['\\', '\0'])
}

/// Copies the draft's files (already read) into `<root>/<folder>/files/`,
/// each under its own name in a numbered folder, and returns their paths
/// under the folder.
pub(crate) fn keep_files(root: &Path, folder: &str, files: &[(String, &[u8])]) -> std::io::Result<Vec<String>> {
    let mut kept = Vec::with_capacity(files.len());
    for (n, (name, bytes)) in files.iter().enumerate() {
        let name: String = name.chars().filter(|c| *c != '/' && *c != '\\' && *c != '\0').collect();
        let name = if name.is_empty() || name == "." || name == ".." { "file".to_owned() } else { name };
        let rel = format!("{FILES_DIR}/{n}/{name}");
        let path = root.join(folder).join(&rel);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut f = std::fs::File::create(&path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        kept.push(rel);
    }
    Ok(kept)
}

/// An unsubscribe waiting in the outbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnsubscribePayload {
    pub url: String,
    /// The local id of the junk message it came from.
    pub message: i64,
}

impl UnsubscribePayload {
    pub fn to_json(&self) -> String {
        serde_json::json!({ "v": 1, "url": self.url, "message": self.message }).to_string()
    }

    pub fn parse(json: &str) -> Option<Self> {
        let v: serde_json::Value = serde_json::from_str(json).ok()?;
        Some(UnsubscribePayload {
            url: v["url"].as_str()?.to_owned(),
            message: v["message"].as_i64().unwrap_or_default(),
        })
    }
}

/// A folder name the outbox made: letters and digits only, so no payload
/// can point outside the outbox root.
pub(crate) fn safe_folder(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// The folder of a send entry's payload, if it is one.
pub(crate) fn folder_of(payload: &str) -> Option<String> {
    SendPayload::parse(payload).map(|p| p.folder)
}

/// Writes `bytes` as `<root>/<folder>/message.eml`: to a temporary name,
/// flushed to the disk, then renamed, so a crash never leaves a half
/// message under the real name.
pub(crate) fn write_message(root: &Path, folder: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    let dir = root.join(folder);
    std::fs::create_dir_all(&dir)?;
    let tmp = dir.join(format!("{MESSAGE_FILE}.part"));
    let path = dir.join(MESSAGE_FILE);
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, &path)?;
    if let Ok(d) = std::fs::File::open(&dir) {
        let _ = d.sync_all();
    }
    Ok(path)
}

/// Removes an entry's folder, if it has one. A folder already gone is fine.
pub(crate) fn remove_folder(root: &Path, payload: &str) {
    if let Some(folder) = folder_of(payload) {
        let _ = std::fs::remove_dir_all(root.join(folder));
    }
}

/// Removes folders under `root` that no kept entry names (one queued, on
/// its way, or a failed or taken-back send whose draft the window has not
/// taken back) and that are older than an hour (left by a crash between
/// writing a message and queueing it, or before a finished entry's folder
/// was removed).
pub(crate) fn remove_orphans(root: &Path, live: &[String]) {
    let Ok(entries) = std::fs::read_dir(root) else { return };
    let hour = std::time::Duration::from_secs(3600);
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !safe_folder(&name) || live.contains(&name) {
            continue;
        }
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age >= hour);
        if old {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// When an entry that just failed is tried again: half its age (since it
/// was queued), between [`crate::engine::OUTBOX_RETRY_MIN`] and
/// [`crate::engine::OUTBOX_RETRY_MAX`], from `now`. Never by count: an
/// entry waiting a week still gets a try every five minutes.
pub(crate) fn retry_at(created_at: Timestamp, now: Timestamp) -> Timestamp {
    let min = crate::engine::OUTBOX_RETRY_MIN.as_secs() as i64;
    let max = crate::engine::OUTBOX_RETRY_MAX.as_secs() as i64;
    let age = now.saturating_sub(created_at).max(0);
    now.saturating_add((age / 2).clamp(min, max))
}

/// The local time zone's offset from UTC at `at`, in minutes, for the
/// `Date` header.
pub(crate) fn utc_offset_minutes(at: Timestamp) -> i32 {
    #[cfg(target_vendor = "apple")]
    {
        let t: libc::time_t = at as libc::time_t;
        // SAFETY: `localtime_r` writes only into `tm`, which outlives it.
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        let ok = unsafe { !libc::localtime_r(&t, &mut tm).is_null() };
        if ok {
            return i32::try_from(tm.tm_gmtoff / 60).unwrap_or(0);
        }
        0
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        let _ = at;
        0
    }
}

/// Turns a backend's reason into a sentence for the owner: a capital
/// first letter and a full stop.
pub(crate) fn sentence(text: &str) -> String {
    let t = text.trim().trim_end_matches('.');
    let mut c = t.chars();
    let mut out = match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect::<String>(),
        None => return "Something went wrong.".into(),
    };
    out.push('.');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payloads_round_trip_and_folders_stay_inside() {
        let p = SendPayload {
            folder: "a1b2".into(),
            from: "me@x.example".into(),
            to: vec!["you@y.example".into()],
            subject: "Re: hi".into(),
            thread_id: Some("t1".into()),
            reply_to: Some(7),
            text: "Thanks.\n".into(),
            from_is_arrival: true,
            files: vec!["files/0/a.pdf".into()],
            receiving: Some(3),
        };
        assert_eq!(SendPayload::parse(&p.to_json()), Some(p));
        assert_eq!(SendPayload::parse(r#"{"folder":"../x","from":"a@b","to":[]}"#), None);
        // A version-1 payload reads with no text and no files.
        let v1 = SendPayload::parse(r#"{"v":1,"folder":"ab","from":"a@b","to":["c@d"],"subject":"s"}"#).unwrap();
        assert_eq!((v1.text.as_str(), v1.files.len(), v1.from_is_arrival, v1.receiving), ("", 0, false, None));
        // Kept file paths never leave the folder.
        let odd = r#"{"folder":"ab","from":"a@b","to":[],"files":["files/0/ok.txt","../x","files/1/../../x","files/x/y","/etc/passwd","files/2/a/b"]}"#;
        assert_eq!(SendPayload::parse(odd).unwrap().files, ["files/0/ok.txt"]);
        assert!(!safe_folder("a/b") && !safe_folder("") && !safe_folder(".x"));
        let u = UnsubscribePayload { url: "https://x.example/u".into(), message: 3 };
        assert_eq!(UnsubscribePayload::parse(&u.to_json()), Some(u));
    }

    #[test]
    fn retries_wait_between_half_a_minute_and_five_minutes_by_age() {
        assert_eq!(retry_at(1000, 1010), 1040);
        assert_eq!(retry_at(1000, 1200), 1300);
        assert_eq!(retry_at(1000, 1000 + 86_400 * 30), 1000 + 86_400 * 30 + 300);
        assert_eq!(retry_at(2000, 1000), 1030, "a clock set back still waits the least");
    }

    #[test]
    fn reasons_read_as_sentences() {
        assert_eq!(sentence("the server did not send it: forbiddenFrom"), "The server did not send it: forbiddenFrom.");
        assert_eq!(sentence("  "), "Something went wrong.");
    }
}
