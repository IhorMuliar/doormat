//! Where account passwords live.
//!
//! [`SecretStore`] is the seam: the Keychain in the app and the CLI
//! ([`KeychainSecrets`]), memory in tests ([`MemorySecrets`]). Secrets are
//! keyed by the account's mail address.
//!
//! A [`Secret`] never prints: its `Debug` is redacted and it has no
//! `Display`, so it cannot end up in a log line or an error by accident.

use std::collections::HashMap;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;

/// A password or token. Read it with [`expose`](Secret::expose) only where
/// it is handed to a backend.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Wraps a password or token.
    pub fn new(value: impl Into<String>) -> Self {
        Secret(value.into())
    }

    /// The secret's value.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(redacted)")
    }
}

/// What can go wrong reading or writing a secret. Messages never contain
/// the secret.
#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    /// The account name cannot be passed safely (see [`KeychainSecrets`]).
    #[error("invalid account name for the keychain: {0:?}")]
    InvalidAccount(String),
    #[error("keychain: {0}")]
    Keychain(String),
}

/// Storage for account secrets, keyed by mail address.
pub trait SecretStore: Send + Sync {
    /// The secret for `account`, or `None` when there is none.
    fn get(&self, account: &str) -> Result<Option<Secret>, SecretError>;
    /// Stores (or replaces) the secret for `account`.
    fn set(&self, account: &str, secret: &Secret) -> Result<(), SecretError>;
    /// Removes the secret for `account`; removing a missing one is not an
    /// error.
    fn delete(&self, account: &str) -> Result<(), SecretError>;
}

/// Secrets in memory, for tests.
#[derive(Debug, Default)]
pub struct MemorySecrets {
    map: Mutex<HashMap<String, Secret>>,
}

impl MemorySecrets {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }
}

impl SecretStore for MemorySecrets {
    fn get(&self, account: &str) -> Result<Option<Secret>, SecretError> {
        Ok(self.lock().get(account).cloned())
    }

    fn set(&self, account: &str, secret: &Secret) -> Result<(), SecretError> {
        self.lock().insert(account.to_owned(), secret.clone());
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<(), SecretError> {
        self.lock().remove(account);
        Ok(())
    }
}

impl MemorySecrets {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Secret>> {
        // A panic while holding this lock cannot leave the map half-written.
        self.map.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The macOS Keychain, through `/usr/bin/security`: generic passwords with
/// service `doormat` (by default) and the mail address as the account.
///
/// Why a subprocess rather than the Security framework: the app is unsigned
/// and rebuilt all the time (there is no paid Apple account). A Keychain
/// item trusts the application that created it, and a rebuilt unsigned
/// binary is a different application each time, so framework calls would
/// raise an access prompt after every build. Items created and read through
/// `security` trust `/usr/bin/security`, which never changes. An item made
/// by another program (Keychain Access, say) may still prompt once.
///
/// Writing keeps the password out of every process's argument list: the
/// command goes to `security -i` on standard input, with the password as
/// hex (`-X`), so no quoting of arbitrary passwords is involved. Reading
/// uses `-g`, whose output gives non-printable or quote-bearing passwords
/// as hex and is therefore unambiguous (`-w` is not: it prints some
/// passwords raw and others as hex). The output is parsed in memory and
/// never shown, and errors carry only the exit status.
#[derive(Debug, Clone)]
pub struct KeychainSecrets {
    service: String,
    keychain: Option<PathBuf>,
}

const SECURITY: &str = "/usr/bin/security";
/// `security`'s exit status for "the specified item could not be found".
const NOT_FOUND: i32 = 44;

impl Default for KeychainSecrets {
    fn default() -> Self {
        KeychainSecrets {
            service: "doormat".into(),
            keychain: None,
        }
    }
}

impl KeychainSecrets {
    /// The user's default keychain, service `doormat`.
    pub fn new() -> Self {
        Self::default()
    }

    /// A specific keychain file and service, for tests (a throwaway
    /// keychain keeps the login keychain untouched).
    pub fn with(service: impl Into<String>, keychain: Option<PathBuf>) -> Self {
        KeychainSecrets {
            service: service.into(),
            keychain,
        }
    }

    /// The keychain file argument, if one is set.
    fn keychain_arg(&self) -> Option<&str> {
        self.keychain.as_deref().and_then(|p| p.to_str())
    }

    fn command(&self, sub: &str, account: &str) -> Command {
        let mut c = Command::new(SECURITY);
        c.args([sub, "-a", account, "-s", &self.service]);
        c.stdin(Stdio::null());
        c
    }
}

/// Account and service names go into `security -i`'s command line inside
/// double quotes, so they must not contain quotes, backslashes, whitespace
/// or control characters. Mail addresses never do.
fn check_name(s: &str) -> Result<(), SecretError> {
    let ok = !s.is_empty()
        && s
            .chars()
            .all(|c| !c.is_whitespace() && !c.is_control() && c != '"' && c != '\\' && c != '\'');
    if ok {
        Ok(())
    } else {
        Err(SecretError::InvalidAccount(s.to_owned()))
    }
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(DIGITS[usize::from(b >> 4)] as char);
        s.push(DIGITS[usize::from(b & 15)] as char);
    }
    s
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let digit = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    s.as_bytes()
        .chunks(2)
        .map(|p| Some(digit(p[0])? << 4 | digit(p[1])?))
        .collect()
}

/// The password from `find-generic-password -g` output, which holds one
/// line `password: "text"`, `password: 0xHEX  "escaped"` or `password: `.
fn parse_password(output: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(output);
    let line = text.lines().find_map(|l| l.strip_prefix("password:"))?;
    let value = line.strip_prefix(' ').unwrap_or(line);
    if let Some(rest) = value.strip_prefix("0x") {
        let digits: String = rest.chars().take_while(char::is_ascii_hexdigit).collect();
        return String::from_utf8(unhex(&digits)?).ok();
    }
    if value.is_empty() {
        return Some(String::new());
    }
    let inner = value.strip_prefix('"')?.strip_suffix('"')?;
    Some(inner.to_owned())
}

fn status_error(what: &str, code: Option<i32>) -> SecretError {
    SecretError::Keychain(match code {
        Some(c) => format!("{what} failed (security exited with status {c})"),
        None => format!("{what} failed (security was killed)"),
    })
}

fn spawn_error(e: std::io::Error) -> SecretError {
    SecretError::Keychain(format!("cannot run {SECURITY}: {e}"))
}

impl SecretStore for KeychainSecrets {
    fn get(&self, account: &str) -> Result<Option<Secret>, SecretError> {
        check_name(account)?;
        let mut c = self.command("find-generic-password", account);
        c.arg("-g");
        c.args(self.keychain_arg());
        let out = c.output().map_err(spawn_error)?;
        match out.status.code() {
            Some(0) => {}
            Some(NOT_FOUND) => return Ok(None),
            code => return Err(status_error("reading the keychain item", code)),
        }
        // `security` writes the password line to stderr; look in both.
        parse_password(&out.stderr)
            .or_else(|| parse_password(&out.stdout))
            .map(|p| Some(Secret(p)))
            .ok_or_else(|| SecretError::Keychain("unexpected output from security".into()))
    }

    fn set(&self, account: &str, secret: &Secret) -> Result<(), SecretError> {
        check_name(account)?;
        check_name(&self.service)?;
        let mut line = format!(
            "add-generic-password -U -a \"{account}\" -s \"{}\" -X \"{}\"",
            self.service,
            hex(secret.expose().as_bytes())
        );
        if let Some(kc) = self.keychain_arg() {
            check_name(kc)?;
            line.push_str(&format!(" \"{kc}\""));
        }
        line.push('\n');
        let mut child = Command::new(SECURITY)
            .arg("-i")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(spawn_error)?;
        let written = child
            .stdin
            .take()
            .map(|mut stdin| stdin.write_all(line.as_bytes()))
            .unwrap_or(Ok(()));
        drop(line);
        let status = child.wait().map_err(spawn_error)?;
        written.map_err(|e| SecretError::Keychain(format!("writing to security: {e}")))?;
        if status.success() {
            Ok(())
        } else {
            Err(status_error("saving the keychain item", status.code()))
        }
    }

    fn delete(&self, account: &str) -> Result<(), SecretError> {
        check_name(account)?;
        let mut c = self.command("delete-generic-password", account);
        c.args(self.keychain_arg());
        c.stdout(Stdio::null()).stderr(Stdio::null());
        let status = c.status().map_err(spawn_error)?;
        match status.code() {
            Some(0) | Some(NOT_FOUND) => Ok(()),
            code => Err(status_error("deleting the keychain item", code)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips() {
        let s = "we \"ird' \\ pass\tword ✓\nключ";
        assert_eq!(unhex(&hex(s.as_bytes())).unwrap(), s.as_bytes());
        assert_eq!(unhex("abc"), None);
        assert_eq!(unhex("zz"), None);
    }

    #[test]
    fn parses_every_password_line_form() {
        assert_eq!(parse_password(b"keychain: \"x\"\npassword: \"deadbeef\"\n").as_deref(), Some("deadbeef"));
        assert_eq!(parse_password(b"password: \n").as_deref(), Some(""));
        assert_eq!(
            parse_password(b"password: 0x7461620968657265  \"tab\\011here\"\n").as_deref(),
            Some("tab\there")
        );
        assert_eq!(parse_password(b"attributes only\n"), None);
    }

    #[test]
    fn names_with_quotes_or_spaces_are_refused() {
        assert!(check_name("alice@doormat.test").is_ok());
        for bad in ["", "a b", "a\"b", "a\\b", "a\nb", "a'b"] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn debug_never_shows_the_secret() {
        assert_eq!(format!("{:?}", Secret::new("hunter2")), "Secret(redacted)");
    }

    /// Round trip through a throwaway keychain file, so the login keychain
    /// is never touched.
    #[cfg(target_os = "macos")]
    #[test]
    fn keychain_round_trip_with_awkward_passwords() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.keychain-db");
        let kc = path.to_str().unwrap();
        let ok = |args: &[&str]| {
            Command::new(SECURITY)
                .args(args)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        };
        if !ok(&["create-keychain", "-p", "test", kc]) {
            eprintln!("SKIPPED: cannot create a test keychain");
            return;
        }
        assert!(ok(&["unlock-keychain", "-p", "test", kc]));
        let store = KeychainSecrets::with("doormat-test", Some(path.clone()));
        let account = "alice@doormat.test";
        assert_eq!(store.get(account).unwrap(), None);
        for pw in ["plain", "deadbeef", "", "we \"ird' \\ $HOME ;", "tab\there\nline", "ключ ✓"] {
            store.set(account, &Secret::new(pw)).unwrap();
            assert_eq!(store.get(account).unwrap().as_ref().map(Secret::expose), Some(pw), "{pw:?}");
        }
        store.delete(account).unwrap();
        assert_eq!(store.get(account).unwrap(), None);
        store.delete(account).unwrap();
        ok(&["delete-keychain", kc]);
    }
}
