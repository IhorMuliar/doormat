//! Google accounts: the OAuth clients they sign in through, each account's
//! refresh token, and the sign-in, for the CLI now and the window later.
//!
//! Everything lives in the [`SecretStore`] (the Keychain, service
//! `doormat`):
//!
//! - **Clients, by name.** Google's "Personal" user type lets a Cloud
//!   project's client be authorised only by the one account that created
//!   it, without the unverified-app screen or the 7-day token expiry, so
//!   the owner has one client per Google account (and perhaps a shared
//!   External one). Each is stored as Google's own client JSON under
//!   `google-client:<name>`; the names are listed in the item
//!   [`CLIENT_LIST_ITEM`]. The account records the name of its client
//!   (`accounts.oauth_client`).
//! - **One refresh token per account**, under the account's address like a
//!   password, wrapped so it can never be mistaken for one and naming the
//!   client that issued it:
//!   `{"type":"google-oauth-refresh-token","client":"<name>","refresh_token":"...","scope":"..."}`.
//!   A sign-in through another client replaces it whole. `scope` is what
//!   Google's token response said the grant covers; it decides whether the
//!   account can have instant mail ([`grants_imap`]). Items stored before it
//!   was recorded have none: they come from sign-ins that asked for
//!   `gmail.modify` only, so they are polled until the next sign-in.
//! - **The token and the account agree on the client.** A token is only
//!   ever refreshed through the client that issued it. When the client the
//!   account records and the one its token names differ, the account reads
//!   "Sign in again" (no refresh is tried), with one exception: a sign-in
//!   that moves an account to another client first stores the new token
//!   with the old pairing beside it (`previous`), then records the new
//!   client, then drops `previous`. Interrupted anywhere, the account is
//!   left with the old pairing or the new one, never a mix.
//! - **Names are never reused silently.** Importing a client under a name
//!   that holds a client with another client id is refused; with
//!   `replace` it is allowed only while no account uses that name.
//! - The single client of earlier builds, item [`LEGACY_CLIENT_ITEM`], is
//!   moved to the named scheme the first time clients are read: under its
//!   project id (or `default`), and the old item removed. Its name is kept
//!   in [`LEGACY_NAME_ITEM`]: a token an earlier build stored names no
//!   client, and is always that one's, however many clients are imported
//!   later.
//!
//! Access tokens are never stored: the backend keeps them in memory.

use std::sync::Arc;
use std::time::Duration;

use doormat_gmail::{GoogleClient, Mode, SignIn};

/// Lets loopback addresses stand in for Google's in a debug build, for
/// tests against a fake server (see `doormat_gmail::endpoints`). Does
/// nothing in a release build.
#[doc(hidden)]
pub use doormat_gmail::endpoints::allow_loopback_for_tests;

use crate::facade::{CoreError, CoreResult};
use crate::secrets::{Secret, SecretStore};

/// Where earlier builds kept their one Google client.
pub const LEGACY_CLIENT_ITEM: &str = "google-oauth-client";

/// The Keychain item listing the stored clients' names. Not an address,
/// so it never collides with an account's own item.
pub const CLIENT_LIST_ITEM: &str = "google-oauth-clients";

/// The name a client gets when its file names no project.
pub const DEFAULT_CLIENT_NAME: &str = "default";

/// The Keychain item naming the client of earlier builds once it moved to
/// the named scheme: the client every token that names none belongs to.
pub const LEGACY_NAME_ITEM: &str = "google-oauth-legacy-client";

/// The `type` of a stored refresh token.
const REFRESH_TYPE: &str = "google-oauth-refresh-token";

/// How long a sign-in waits for the owner to finish in the browser.
pub const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// A stored client and its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedClient {
    pub name: String,
    pub client: GoogleClient,
}

fn item(name: &str) -> String {
    format!("google-client:{name}")
}

/// Names are short and plain, as they go into Keychain account names and
/// command lines: letters, digits, `.`, `_`, `-`.
fn check_name(name: &str) -> CoreResult<()> {
    let ok = !name.is_empty()
        && name.len() <= 63
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if ok {
        Ok(())
    } else {
        Err(CoreError::Invalid(format!(
            "{name:?} cannot name a Google client: use letters, digits, '.', '_' or '-'"
        )))
    }
}

fn names(secrets: &dyn SecretStore) -> CoreResult<Vec<String>> {
    let Some(list) = secrets.get(CLIENT_LIST_ITEM)? else {
        return Ok(Vec::new());
    };
    serde_json::from_str::<Vec<String>>(list.expose())
        .map_err(|_| CoreError::Invalid(format!("the keychain item {CLIENT_LIST_ITEM} is not a list of names")))
}

fn set_names(secrets: &dyn SecretStore, names: &[String]) -> CoreResult<()> {
    secrets.set(CLIENT_LIST_ITEM, &Secret::new(serde_json::json!(names).to_string()))?;
    Ok(())
}

/// Moves the client of earlier builds to the named scheme, once.
fn migrate_legacy(secrets: &dyn SecretStore) -> CoreResult<()> {
    let Some(old) = secrets.get(LEGACY_CLIENT_ITEM)? else {
        return Ok(());
    };
    let client = GoogleClient::from_google_json(old.expose())
        .map_err(|e| CoreError::Invalid(format!("the stored Google client ({LEGACY_CLIENT_ITEM}): {e}")))?;
    let mut list = names(secrets)?;
    let base = client.project_id.clone().unwrap_or_else(|| DEFAULT_CLIENT_NAME.to_owned());
    let mut name = base.clone();
    let mut n = 2;
    while list.contains(&name) {
        // A name already taken by an imported client: keep both.
        if client_named(secrets, &name)?.client == client {
            break;
        }
        name = format!("{base}-{n}");
        n += 1;
    }
    secrets.set(&item(&name), &Secret::new(client.to_json()))?;
    secrets.set(LEGACY_NAME_ITEM, &Secret::new(name.clone()))?;
    if !list.contains(&name) {
        list.push(name);
        set_names(secrets, &list)?;
    }
    secrets.delete(LEGACY_CLIENT_ITEM)?;
    Ok(())
}

/// The client a token that names none belongs to: the client of the
/// earlier build that stored it, as recorded when it moved to the named
/// scheme; failing that, the first client stored (the one that build's
/// client became, since every later one is imported after it).
pub(crate) fn legacy_client_name(secrets: &dyn SecretStore) -> CoreResult<Option<String>> {
    migrate_legacy(secrets)?;
    let list = names(secrets)?;
    if let Some(n) = secrets.get(LEGACY_NAME_ITEM)?
        && list.iter().any(|l| l == n.expose())
    {
        return Ok(Some(n.expose().to_owned()));
    }
    Ok(list.into_iter().next())
}

fn client_named(secrets: &dyn SecretStore, name: &str) -> CoreResult<NamedClient> {
    let stored = secrets
        .get(&item(name))?
        .ok_or_else(|| CoreError::Invalid(format!("no Google client called {name:?} is stored")))?;
    let client = GoogleClient::from_google_json(stored.expose())
        .map_err(|e| CoreError::Invalid(format!("the stored Google client {name:?}: {e}")))?;
    Ok(NamedClient {
        name: name.to_owned(),
        client,
    })
}

/// Every stored client, in the order they were imported (the client of an
/// earlier build is moved to the named scheme first).
pub fn clients(secrets: &dyn SecretStore) -> CoreResult<Vec<NamedClient>> {
    migrate_legacy(secrets)?;
    names(secrets)?.iter().map(|n| client_named(secrets, n)).collect()
}

/// Reads the client file Google's Cloud console downloads and stores the
/// client under `name` (by default the file's `project_id`, or
/// [`DEFAULT_CLIENT_NAME`]). A client of that name with the same client id
/// is updated (a new secret, say); one with another client id is not
/// replaced: that is refused, as accounts may sign in through it (see
/// `Syncer::import_google_client` for replacing an unused one). Returns
/// what was stored, to confirm it; the secret is never shown.
pub fn import_client(secrets: &dyn SecretStore, json: &str, name: Option<&str>) -> CoreResult<NamedClient> {
    put_client(secrets, json, name, false)
}

/// The name `json`'s client would be stored under, and the client.
pub(crate) fn read_client_file(json: &str, name: Option<&str>) -> CoreResult<NamedClient> {
    let client = GoogleClient::from_google_json(json).map_err(CoreError::Invalid)?;
    let name = name
        .map(str::to_owned)
        .or_else(|| client.project_id.clone())
        .unwrap_or_else(|| DEFAULT_CLIENT_NAME.to_owned());
    check_name(&name)?;
    Ok(NamedClient { name, client })
}

/// [`import_client`], replacing a client of another id under the name only
/// with `replace` (the caller has checked that no account uses it).
pub(crate) fn put_client(secrets: &dyn SecretStore, json: &str, name: Option<&str>, replace: bool) -> CoreResult<NamedClient> {
    let NamedClient { name, client } = read_client_file(json, name)?;
    migrate_legacy(secrets)?;
    if !replace
        && let Some(old) = secrets.get(&item(&name))?
        && let Ok(old) = GoogleClient::from_google_json(old.expose())
        && old.client_id != client.client_id
    {
        return Err(CoreError::Invalid(format!(
            "another Google client (client id {}) is stored as {name:?}; import this one under another --name, \
             or replace it with --replace once no account uses it",
            old.client_id
        )));
    }
    secrets.set(&item(&name), &Secret::new(client.to_json()))?;
    let mut list = names(secrets)?;
    if !list.contains(&name) {
        list.push(name.clone());
        set_names(secrets, &list)?;
    }
    Ok(NamedClient { name, client })
}

/// Removes a stored client. The caller makes sure no account uses it
/// (`Syncer::remove_google_client` does).
pub fn remove_client(secrets: &dyn SecretStore, name: &str) -> CoreResult<()> {
    let mut list = names(secrets)?;
    if !list.iter().any(|n| n == name) {
        return Err(CoreError::Invalid(format!("no Google client called {name:?} is stored")));
    }
    secrets.delete(&item(name))?;
    list.retain(|n| n != name);
    set_names(secrets, &list)
}

/// The client called `name`, or, with no name, the only one stored. With
/// several stored and no name, or none at all, a settings error that says
/// what to do.
pub fn choose_client(secrets: &dyn SecretStore, name: Option<&str>) -> CoreResult<NamedClient> {
    let all = clients(secrets)?;
    if let Some(name) = name {
        return all.into_iter().find(|c| c.name == name).ok_or_else(|| {
            CoreError::Invalid(format!(
                "no Google client called {name:?} is stored (see `doormat google-client list`)"
            ))
        });
    }
    match all.len() {
        0 => Err(CoreError::Invalid(
            "no Google OAuth client is set up: run `doormat google-client import <file>` with the client file \
             from the Google Cloud console"
                .into(),
        )),
        1 => Ok(all.into_iter().next().expect("one")),
        _ => Err(CoreError::Invalid(format!(
            "several Google clients are stored ({}); choose one with --client",
            all.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")
        ))),
    }
}

/// A refresh token as it is stored under the account's address, naming the
/// client that issued it and, when known, the scopes it was granted.
pub(crate) fn wrap_refresh_token(token: &str, client: &str, scope: Option<&str>) -> Secret {
    let mut v = serde_json::json!({ "type": REFRESH_TYPE, "client": client, "refresh_token": token });
    if let Some(scope) = scope.filter(|s| !s.trim().is_empty()) {
        v["scope"] = serde_json::json!(scope);
    }
    Secret::new(v.to_string())
}

/// The scopes recorded with a stored refresh token, if any.
pub(crate) fn stored_scope(item: &Secret) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(item.expose()).ok()?;
    if v["type"] != REFRESH_TYPE {
        return None;
    }
    v["scope"].as_str().filter(|s| !s.trim().is_empty()).map(str::to_owned)
}

/// True when a stored Google sign-in was granted the scope Gmail's IMAP
/// needs (`https://mail.google.com/`), so the account can have instant
/// mail. An item that records no scope was stored by a build that asked
/// for `gmail.modify` only: false, and `doormat account reauth` fixes it.
pub fn grants_imap(item: &Secret) -> bool {
    stored_scope(item).is_some_and(|s| s.split_whitespace().any(|g| g == doormat_gmail::SCOPE))
}

/// The item a sign-in that moves an account from one client to another
/// stores first: the new token, and the old pairing beside it, so the
/// account works with whichever client it records at every moment of the
/// move.
pub(crate) fn wrap_moving_refresh_token(token: &str, client: &str, scope: Option<&str>, previous: (&str, &str)) -> Secret {
    let mut v = serde_json::json!({
        "type": REFRESH_TYPE, "client": client, "refresh_token": token,
        "previous": { "client": previous.1, "refresh_token": previous.0 },
    });
    if let Some(scope) = scope.filter(|s| !s.trim().is_empty()) {
        v["scope"] = serde_json::json!(scope);
    }
    Secret::new(v.to_string())
}

/// The refresh token in a stored item and the client it names (`None` for
/// an item an earlier build wrote), or `None` when the item is not a
/// Google sign-in (a password, say).
pub(crate) fn unwrap_refresh_token(item: &Secret) -> Option<(String, Option<String>)> {
    let v: serde_json::Value = serde_json::from_str(item.expose()).ok()?;
    if v["type"] != REFRESH_TYPE {
        return None;
    }
    let token = v["refresh_token"].as_str().filter(|t| !t.is_empty())?.to_owned();
    Some((token, v["client"].as_str().map(str::to_owned)))
}

/// The old pairing a move between clients left beside the new token
/// (token, client), if it is still there.
fn previous_pairing(item: &Secret) -> Option<(String, String)> {
    let v: serde_json::Value = serde_json::from_str(item.expose()).ok()?;
    let p = &v["previous"];
    Some((p["refresh_token"].as_str()?.to_owned(), p["client"].as_str()?.to_owned()))
}

/// What an account signs in with: a refresh token, the stored client that
/// issued it, and the scopes recorded with it (`None` when none are, as
/// for an old pairing a move between clients left behind).
pub(crate) struct Pairing {
    pub token: String,
    pub client: NamedClient,
    pub scope: Option<String>,
}

/// The refresh token in the account's stored `item` and the client to
/// refresh it through, given the client the account records (`recorded`).
///
/// - Both name the same client, or only one names any: that client (a
///   token that names none being the earlier build's client's, see
///   [`legacy_client_name`]).
/// - They differ: the old pairing an interrupted move between clients
///   left beside the token, if it is for the recorded client; else
///   [`CoreError::SignIn`], without refreshing anything through a client
///   that did not issue the token.
pub(crate) fn pairing(
    secrets: &dyn SecretStore,
    address: &str,
    item: &Secret,
    recorded: Option<&str>,
) -> CoreResult<Pairing> {
    let sign_in = |reason: String| CoreError::SignIn {
        address: address.to_owned(),
        reason,
    };
    let (token, issued_by) =
        unwrap_refresh_token(item).ok_or_else(|| sign_in("the saved item is not a Google sign-in".into()))?;
    let mut scope = stored_scope(item);
    let (token, name) = match (recorded, issued_by) {
        (Some(r), Some(i)) if r == i => (token, i),
        (Some(r), Some(i)) => match previous_pairing(item) {
            Some((old, client)) if client == r => {
                scope = None;
                (old, client)
            }
            _ => {
                return Err(sign_in(format!(
                    "its saved sign-in was issued by the Google client {i:?}, but the account uses {r:?}"
                )));
            }
        },
        (Some(r), None) => (token, r.to_owned()),
        (None, Some(i)) => (token, i),
        (None, None) => match legacy_client_name(secrets)? {
            Some(n) => (token, n),
            None => return choose_client(secrets, None).map(|client| Pairing { token, client, scope }),
        },
    };
    Ok(Pairing {
        token,
        client: choose_client(secrets, Some(&name))?,
        scope,
    })
}

/// A hook that stores a refresh token Google issued in place of the old
/// one, under `address`, for `client`, with the scopes recorded for the
/// old one (a renewal does not change the grant), but only while the
/// stored item still holds the token the refresh was made with, for that
/// client. Otherwise a sign-in has replaced it meanwhile (in this process
/// or another) and the renewed token of the old grant is dropped: the new
/// sign-in wins. Reading and writing the Keychain are two steps, so a
/// sign-in landing between them can still lose; the window is the length
/// of one `security` call. A failure to store is logged, not fatal: the old
/// token keeps working until Google retires it.
pub(crate) fn rotation_hook(
    secrets: Arc<dyn SecretStore>,
    address: String,
    client: String,
    scope: Option<String>,
) -> doormat_gmail::RotationHook {
    Arc::new(move |replaced: &str, token: &str| {
        let current = match secrets.get(&address) {
            Ok(item) => item,
            Err(e) => {
                crate::health::log(&format!("Google sign-in of {address}: reading the Google sign-in before storing its renewal failed: {e}"));
                return;
            }
        };
        let still = current.as_ref().and_then(unwrap_refresh_token).is_some_and(|(stored, named)| {
            stored == replaced && named.as_deref().is_none_or(|n| n == client)
        });
        if !still {
            crate::health::log(&format!("Google sign-in of {address}: a newer one is stored; the renewed token of the old one is dropped"));
            return;
        }
        let scope = current.as_ref().and_then(stored_scope).or_else(|| scope.clone());
        if let Err(e) = secrets.set(&address, &wrap_refresh_token(token, &client, scope.as_deref())) {
            crate::health::log(&format!("Google sign-in of {address}: storing the renewed Google sign-in failed: {e}"));
        }
    })
}

/// How the sign-in page is opened and the code comes back (see
/// [`doormat_gmail::oauth`]).
pub type SignInMode = Mode;

/// A finished sign-in: the refresh token, and the name of the client it
/// belongs to, to pass on to `add_account` (as `SecretSource::New` and
/// `AccountSetup::google_client`) or `sign_in_again`, and what Google
/// granted. (The account's check refreshes the token, and stores the
/// scopes that refresh reports with it.)
#[derive(Debug, Clone)]
pub struct SignedIn {
    pub refresh_token: Secret,
    pub client: String,
    /// The scopes granted, space-separated, as Google named them.
    pub scope: Option<String>,
}

impl SignedIn {
    /// True when the grant covers Gmail's IMAP, so the account gets
    /// instant mail.
    pub fn grants_imap(&self) -> bool {
        self.scope.as_deref().is_some_and(|s| s.split_whitespace().any(|g| g == doormat_gmail::SCOPE))
    }
}

/// Signs in to Google through the stored client `client` (or the only one)
/// and returns the refresh token. Blocks the calling thread (it runs its
/// own network runtime) until the owner is done, [`SIGN_IN_TIMEOUT`] at
/// most. `show` receives what to tell the owner: the authorization address
/// and what to do with it, never a code or token.
pub fn sign_in(
    secrets: &dyn SecretStore,
    client: Option<&str>,
    login_hint: Option<&str>,
    mode: SignInMode,
    show: Box<dyn FnMut(&str) + Send>,
) -> CoreResult<SignedIn> {
    let chosen = choose_client(secrets, client)?;
    let (refresh_token, scope) = sign_in_with(&chosen.client, login_hint, mode, show, SIGN_IN_TIMEOUT)?;
    Ok(SignedIn {
        refresh_token,
        client: chosen.name,
        scope,
    })
}

/// [`sign_in`] with a given client and timeout, for tests: the refresh
/// token and the scopes granted.
pub fn sign_in_with(
    client: &GoogleClient,
    login_hint: Option<&str>,
    mode: SignInMode,
    show: Box<dyn FnMut(&str) + Send>,
    timeout: Duration,
) -> CoreResult<(Secret, Option<String>)> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(CoreError::Runtime)?;
    let http = doormat_net::client_builder()
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| CoreError::Invalid(format!("cannot build the HTTP client: {e}")))?;
    let options = SignIn {
        login_hint: login_hint.map(str::to_owned),
        timeout,
        show,
    };
    let grant = runtime
        .block_on(doormat_gmail::sign_in(&http, client, options, mode))
        .map_err(|source| CoreError::Backend {
            address: login_hint.unwrap_or("Google").to_owned(),
            source,
        })?;
    runtime.shutdown_background();
    Ok((Secret::new(grant.refresh_token), grant.scope))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemorySecrets;

    const FILE: &str = r#"{"installed":{"client_id":"1-x.apps.googleusercontent.com","project_id":"mail-me",
        "client_secret":"GOCSPX-s","auth_uri":"https://accounts.google.com/o/oauth2/auth",
        "token_uri":"https://oauth2.googleapis.com/token"}}"#;

    #[test]
    fn clients_are_stored_by_name_and_chosen() {
        let secrets = MemorySecrets::new();
        assert!(matches!(choose_client(&secrets, None), Err(CoreError::Invalid(m)) if m.contains("google-client import")));
        let c = import_client(&secrets, FILE, None).unwrap();
        assert_eq!((c.name.as_str(), c.client.client_id.as_str()), ("mail-me", "1-x.apps.googleusercontent.com"));
        assert_eq!(choose_client(&secrets, None).unwrap().client.client_secret.as_deref(), Some("GOCSPX-s"));
        let other = FILE.replace("1-x", "2-y").replace("mail-me", "work");
        import_client(&secrets, &other, Some("work-personal")).unwrap();
        assert!(matches!(choose_client(&secrets, None), Err(CoreError::Invalid(m)) if m.contains("--client")));
        assert_eq!(choose_client(&secrets, Some("work-personal")).unwrap().client.client_id, "2-y.apps.googleusercontent.com");
        assert!(choose_client(&secrets, Some("nope")).is_err());
        // Importing under a taken name replaces that client.
        import_client(&secrets, &FILE.replace("GOCSPX-s", "GOCSPX-new"), Some("mail-me")).unwrap();
        let all = clients(&secrets).unwrap();
        assert_eq!(all.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["mail-me", "work-personal"]);
        assert_eq!(all[0].client.client_secret.as_deref(), Some("GOCSPX-new"));
        remove_client(&secrets, "mail-me").unwrap();
        assert_eq!(choose_client(&secrets, None).unwrap().name, "work-personal");
        assert!(remove_client(&secrets, "mail-me").is_err());
        assert!(import_client(&secrets, FILE, Some("bad name")).is_err());
        assert!(matches!(import_client(&secrets, "{not json", None), Err(CoreError::Invalid(m)) if !m.contains("not json")));
    }

    #[test]
    fn the_client_of_an_earlier_build_moves_to_the_named_scheme() {
        let secrets = MemorySecrets::new();
        // What earlier builds stored: no project id in it.
        let legacy = GoogleClient::from_google_json(&FILE.replace(r#""project_id":"mail-me","#, "")).unwrap();
        secrets.set(LEGACY_CLIENT_ITEM, &Secret::new(legacy.to_json())).unwrap();
        let all = clients(&secrets).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!((all[0].name.as_str(), &all[0].client), (DEFAULT_CLIENT_NAME, &legacy));
        assert_eq!(secrets.get(LEGACY_CLIENT_ITEM).unwrap(), None);
        // Only once: reading again changes nothing.
        assert_eq!(clients(&secrets).unwrap(), all);
        // With a project id, it is named after its project.
        let secrets = MemorySecrets::new();
        let with_project = GoogleClient::from_google_json(FILE).unwrap();
        secrets.set(LEGACY_CLIENT_ITEM, &Secret::new(with_project.to_json())).unwrap();
        assert_eq!(choose_client(&secrets, None).unwrap().name, "mail-me");
    }

    #[test]
    fn a_renewed_token_replaces_only_the_token_it_renews() {
        let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecrets::new());
        let me = "me@gmail.com";
        let hook = rotation_hook(secrets.clone(), me.into(), "mail-me".into(), Some(doormat_gmail::SCOPE.into()));
        secrets.set(me, &wrap_refresh_token("rt-old", "mail-me", Some(doormat_gmail::SCOPE))).unwrap();
        hook("rt-old", "rt-renewed");
        let stored = secrets.get(me).unwrap().unwrap();
        assert_eq!(unwrap_refresh_token(&stored), Some(("rt-renewed".into(), Some("mail-me".into()))));
        assert!(grants_imap(&stored), "the scope is kept");
        // A re-sign-in stored a new grant while a refresh of the old one
        // was in flight: the old one's renewal must not overwrite it.
        let newer = wrap_refresh_token("rt-new-sign-in", "mail-me", Some(doormat_gmail::MODIFY_SCOPE));
        secrets.set(me, &newer).unwrap();
        hook("rt-renewed", "rt-renewed-again");
        assert_eq!(secrets.get(me).unwrap().unwrap(), newer);
        // The same token under another client is another sign-in too.
        let other = wrap_refresh_token("rt-renewed", "work", None);
        secrets.set(me, &other).unwrap();
        hook("rt-renewed", "rt-x");
        assert_eq!(secrets.get(me).unwrap().unwrap(), other);
        // Nothing stored any more (the account was removed): nothing written.
        secrets.delete(me).unwrap();
        hook("rt-renewed", "rt-y");
        assert_eq!(secrets.get(me).unwrap(), None);
    }

    #[test]
    fn refresh_tokens_are_stored_recognisably_with_their_client() {
        let wrapped = wrap_refresh_token("1//tok", "mail-me", Some(doormat_gmail::SCOPE));
        assert!(wrapped.expose().contains(REFRESH_TYPE));
        assert_eq!(unwrap_refresh_token(&wrapped), Some(("1//tok".into(), Some("mail-me".into()))));
        assert!(grants_imap(&wrapped));
        let narrow = wrap_refresh_token("1//tok", "mail-me", Some(doormat_gmail::MODIFY_SCOPE));
        assert!(!grants_imap(&narrow));
        assert!(!grants_imap(&wrap_refresh_token("1//tok", "mail-me", None)));
        // As an earlier build wrote it.
        let old = Secret::new(r#"{"type":"google-oauth-refresh-token","refresh_token":"1//old"}"#);
        assert_eq!(unwrap_refresh_token(&old), Some(("1//old".into(), None)));
        assert!(!grants_imap(&old), "stored before scopes were recorded: gmail.modify");
        assert_eq!(unwrap_refresh_token(&Secret::new("a password")), None);
        assert_eq!(unwrap_refresh_token(&Secret::new(r#"{"type":"other","refresh_token":"x"}"#)), None);
    }
}
