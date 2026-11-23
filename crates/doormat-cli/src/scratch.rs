//! A private scratch directory for copies of the real database (`stats`,
//! `bench`), removed on every exit path a process can see.
//!
//! The directory has a random name, is created with mode 0700 and fails if
//! the name exists (no following an attacker's symlink or reusing their
//! directory), and is removed:
//! - when the [`Scratch`] is dropped: normal return and `?` errors;
//! - from a panic hook: release builds abort on panic without unwinding,
//!   so drops would not run;
//! - from a SIGINT, SIGTERM or SIGHUP handler (Ctrl-C during a benchmark),
//!   which unlinks the known files with async-signal-safe calls only and
//!   exits.
//!
//! Only SIGKILL or a power cut can leave it behind; the system's temporary
//! folder cleanup then removes it.

use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::sync::atomic::{AtomicPtr, Ordering};

/// The database copy's name inside the directory; its SQLite side files
/// are the same name with these suffixes.
pub const COPY: &str = "copy.db";
const SIDE: [&str; 4] = ["", "-wal", "-shm", "-journal"];

/// The files to unlink, then the directory to remove, as leaked C strings
/// a signal handler can read without allocating or locking.
static PATHS: [AtomicPtr<libc::c_char>; 5] = [const { AtomicPtr::new(std::ptr::null_mut()) }; 5];

fn cleanup_now() {
    for slot in &PATHS {
        let p = slot.swap(std::ptr::null_mut(), Ordering::SeqCst);
        if !p.is_null() {
            // SAFETY: `p` came from `CString::into_raw` in `Scratch::new`
            // and is never freed, so it is a valid NUL-terminated string.
            // unlink and rmdir are async-signal-safe; failure is ignored
            // (the file may not exist).
            unsafe {
                if libc::unlink(p) != 0 {
                    libc::rmdir(p);
                }
            }
        }
    }
}

extern "C" fn on_signal(_: libc::c_int) {
    cleanup_now();
    // SAFETY: _exit is async-signal-safe and ends the process at once.
    unsafe { libc::_exit(130) };
}

fn install_handlers() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            cleanup_now();
            previous(info);
        }));
        for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            // SAFETY: `on_signal` has the C signature `signal` expects and
            // only makes async-signal-safe calls.
            unsafe {
                libc::signal(sig, on_signal as *const () as libc::sighandler_t);
            }
        }
    });
}

/// A private scratch directory; see the module docs.
pub struct Scratch {
    dir: Option<tempfile::TempDir>,
}

impl Scratch {
    pub fn new(tag: &str) -> std::io::Result<Self> {
        install_handlers();
        let dir = tempfile::Builder::new()
            .prefix(&format!("doormat-{tag}-"))
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let mut paths: Vec<PathBuf> = SIDE
            .iter()
            .map(|s| dir.path().join(format!("{COPY}{s}")))
            .collect();
        paths.push(dir.path().to_path_buf());
        for (slot, p) in PATHS.iter().zip(paths) {
            let c = CString::new(p.as_os_str().as_bytes()).map_err(std::io::Error::other)?;
            slot.store(c.into_raw(), Ordering::SeqCst);
        }
        Ok(Scratch { dir: Some(dir) })
    }

    pub fn path(&self) -> &Path {
        self.dir.as_ref().map_or(Path::new(""), |d| d.path())
    }

    /// Where the database copy goes.
    pub fn copy(&self) -> PathBuf {
        self.path().join(COPY)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Forget the signal paths first, then remove the whole directory.
        for slot in &PATHS {
            slot.store(std::ptr::null_mut(), Ordering::SeqCst);
        }
        if let Some(dir) = self.dir.take() {
            let _ = dir.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_random_and_removed() {
        let a = Scratch::new("test").unwrap();
        let b = Scratch::new("test2").unwrap();
        assert_ne!(a.path(), b.path());
        let mode = std::fs::metadata(b.path()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        std::fs::write(b.copy(), b"x").unwrap();
        let path = b.path().to_path_buf();
        drop(b);
        assert!(!path.exists());
        let kept = a.path().to_path_buf();
        drop(a);
        assert!(!kept.exists());
    }
}
