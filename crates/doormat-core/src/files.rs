//! The cache of downloaded attachments: where a file goes, under which
//! name, how it is written, and how the cache stays small.
//!
//! - **Where**: `<caches>/files/<store id>/<attachment id>/<name>`, with
//!   `<caches>` the caches folder the app gives (`Local::set_caches_dir`),
//!   by default `~/Library/Caches/Doormat`. Never inside the database's
//!   folder: a cache is thrown away freely, the database never.
//! - **Name**: the sender's file name made safe: no path separator, no
//!   leading dot, no control character, at most 255 bytes (keeping the
//!   extension), `file-<id>` when nothing is left.
//! - **Written**: to a temporary name in the same folder, then renamed, so
//!   a half-written file never has the real name. Every file carries the
//!   macOS quarantine attribute (`com.apple.quarantine`) from before it has
//!   its name, so Quick Look and any copy the owner saves treat it as
//!   downloaded from the internet.
//! - **Bounded**: a file over [`MAX_FILE`] is not downloaded; after each
//!   download files older than 30 days go, then the oldest until the cache
//!   is under 1 GB.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// The largest attachment downloaded into the cache.
pub const MAX_FILE: u64 = 100 * 1024 * 1024;

/// Files older than this are pruned.
const KEEP_FOR: Duration = Duration::from_secs(30 * 86_400);

/// The cache is pruned, oldest first, down to this size.
const KEEP_AT_MOST: u64 = 1024 * 1024 * 1024;

/// The default caches folder: `~/Library/Caches/Doormat`.
pub fn default_caches_dir() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    home.join("Library/Caches/Doormat")
}

/// The cache folder for a store: `<caches>/files/<store id>`.
pub fn cache_dir(caches: &Path, store_id: &str) -> PathBuf {
    let id: String = store_id.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    caches.join("files").join(if id.is_empty() { "store".to_owned() } else { id })
}

/// A file name safe to create: no `/`, `\`, `:` or control characters, no
/// leading dots or spaces, at most 255 bytes with its extension kept;
/// `file-<id>` when nothing usable is left.
pub fn safe_name(name: Option<&str>, id: i64) -> String {
    let raw = name.unwrap_or_default();
    // The last path component only.
    let last = raw.rsplit(['/', '\\']).next().unwrap_or_default();
    let cleaned: String = last
        .chars()
        .map(|c| if c.is_control() || c == ':' || c == '\u{202e}' || c == '\u{202d}' { '_' } else { c })
        .collect();
    let trimmed = cleaned.trim().trim_start_matches(['.', ' ']).trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        return format!("file-{id}");
    }
    if trimmed.len() <= 255 {
        return trimmed.to_owned();
    }
    // Too long: cut the stem, keep a short extension.
    let (stem, ext) = match trimmed.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && e.len() <= 16 => (s, format!(".{e}")),
        _ => (trimmed, String::new()),
    };
    let mut cut = 255 - ext.len();
    while !stem.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}{ext}", &stem[..cut])
}

/// Where attachment `id` named `name` is (or would be) in `cache`.
pub fn file_path(cache: &Path, id: i64, name: Option<&str>) -> PathBuf {
    cache.join(id.to_string()).join(safe_name(name, id))
}

/// The quarantine value for a file Doormat downloaded now: flags, the time
/// in hex, the agent.
fn quarantine_value() -> String {
    let secs = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    format!("0081;{secs:08x};Doormat;")
}

/// Sets `com.apple.quarantine` on `path`.
#[cfg(target_vendor = "apple")]
pub fn quarantine(path: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(std::io::Error::other)?;
    let value = quarantine_value();
    // SAFETY: both strings are NUL-terminated and outlive the call; the
    // value is passed with its length.
    let rc = unsafe {
        libc::setxattr(
            c_path.as_ptr(),
            c"com.apple.quarantine".as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
            0,
        )
    };
    if rc == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

/// No quarantine attribute outside Apple platforms.
#[cfg(not(target_vendor = "apple"))]
pub fn quarantine(_path: &Path) -> std::io::Result<()> {
    let _ = quarantine_value();
    Ok(())
}

/// The quarantine value of `path`, if it has one (for tests and checks).
#[cfg(target_vendor = "apple")]
pub fn quarantine_of(path: &Path) -> Option<String> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut buf = [0u8; 256];
    // SAFETY: the buffer is passed with its length.
    let n = unsafe {
        libc::getxattr(c_path.as_ptr(), c"com.apple.quarantine".as_ptr(), buf.as_mut_ptr().cast(), buf.len(), 0, 0)
    };
    (n >= 0).then(|| String::from_utf8_lossy(&buf[..n as usize]).into_owned())
}

/// Writes `bytes` to `path` (creating its folder): a temporary name with
/// the quarantine attribute first, then renamed.
pub(crate) fn write_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().ok_or_else(|| std::io::Error::other("no folder"))?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".download-{}-{}", std::process::id(), nanos()));
    let written = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.flush()?;
        drop(f);
        quarantine(&tmp)?;
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

fn nanos() -> u128 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
}

/// Prunes `cache`: files older than 30 days, then the oldest until under
/// 1 GB, sparing `keep`. Empty folders go with their files.
pub(crate) fn prune(cache: &Path, keep: &Path) {
    let Ok(dirs) = std::fs::read_dir(cache) else { return };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    for d in dirs.flatten() {
        let Ok(inner) = std::fs::read_dir(d.path()) else { continue };
        for f in inner.flatten() {
            let Ok(meta) = f.metadata() else { continue };
            if meta.is_file() {
                files.push((meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len(), f.path()));
            }
        }
    }
    files.sort();
    let now = SystemTime::now();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    for (at, len, path) in &files {
        if path == keep {
            continue;
        }
        let old = now.duration_since(*at).is_ok_and(|age| age > KEEP_FOR);
        if (old || total > KEEP_AT_MOST) && std::fs::remove_file(path).is_ok() {
            total = total.saturating_sub(*len);
            if let Some(parent) = path.parent() {
                let _ = std::fs::remove_dir(parent);
            }
        }
    }
}

/// A sentence for the owner about a download that failed.
pub(crate) fn failure_sentence(e: &crate::CoreError) -> String {
    use doormat_model::BackendError as B;
    match e {
        crate::CoreError::Backend { source, .. } => match source {
            B::Network(_) => "It could not be downloaded: no answer from the server. Try again when online.".into(),
            B::RateLimited => "The server asked to wait; try again in a minute.".into(),
            B::NotFound(_) => "The server no longer has this file.".into(),
            B::Auth(_) => "The server refused the password; check the account.".into(),
            B::Refused(why) => crate::outbox::sentence(&format!("it could not be downloaded: {why}")),
            other => crate::outbox::sentence(&format!("it could not be downloaded: {other}")),
        },
        crate::CoreError::SignIn { .. } => "Sign in to the account again to download it.".into(),
        crate::CoreError::NoSecret(_) => "No password is saved for the account.".into(),
        other => crate::outbox::sentence(&format!("it could not be downloaded: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_made_safe() {
        assert_eq!(safe_name(Some("report.pdf"), 1), "report.pdf");
        assert_eq!(safe_name(Some("../../etc/passwd"), 1), "passwd");
        assert_eq!(safe_name(Some("C:\\Users\\x\\evil.exe"), 1), "evil.exe");
        assert_eq!(safe_name(Some(".hidden"), 1), "hidden");
        assert_eq!(safe_name(Some("..."), 7), "file-7");
        assert_eq!(safe_name(None, 7), "file-7");
        assert_eq!(safe_name(Some("a\u{0}b\nc:d"), 1), "a_b_c_d");
        assert_eq!(safe_name(Some("invoice\u{202e}fdp.exe"), 1), "invoice_fdp.exe");
        assert_eq!(safe_name(Some("Рахунок №5.pdf"), 1), "Рахунок №5.pdf");
        let long = format!("{}.pdf", "я".repeat(300));
        let s = safe_name(Some(&long), 1);
        assert!(s.len() <= 255 && s.ends_with(".pdf"), "{s}");
    }

    #[test]
    fn a_written_file_carries_the_quarantine_and_no_temporary_is_left() {
        let dir = tempfile::tempdir().unwrap();
        let path = file_path(dir.path(), 9, Some("a.txt"));
        write_file(&path, b"hello").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"hello");
        #[cfg(target_vendor = "apple")]
        assert!(quarantine_of(&path).is_some_and(|q| q.starts_with("0081;") && q.ends_with(";Doormat;")));
        let names: Vec<_> = std::fs::read_dir(path.parent().unwrap()).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(names.len(), 1);
    }
}
