//! Gmail accounts through the core, against the fake Gmail API of
//! doormat-gmail's tests: adding them (under the address Google names, never
//! twice), the unified inbox across two of them, put-aways that keep the
//! owner's labels, "Sign in again" when Google refuses the sign-in, and a
//! first sync split into passes by the pull budget. No Google account is
//! involved.

#[path = "../../doormat-gmail/tests/fake/mod.rs"]
mod fake;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use doormat_core::{
    AccountKind, AccountSetup, CoreError, Doormat, ErrorKind, Location, MailList, MemorySecrets, Secret, SecretSource,
    SecretStore, SyncOptions, Syncer, UserAction, caption,
};
use fake::{Fake, simple};

/// Secrets shared between the test and the core.
struct Shared(Arc<MemorySecrets>);

impl SecretStore for Shared {
    fn get(&self, account: &str) -> Result<Option<Secret>, doormat_core::SecretError> {
        self.0.get(account)
    }
    fn set(&self, account: &str, secret: &Secret) -> Result<(), doormat_core::SecretError> {
        self.0.set(account, secret)
    }
    fn delete(&self, account: &str) -> Result<(), doormat_core::SecretError> {
        self.0.delete(account)
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

/// Two mailboxes: `me@gmail.com` on `a` (whose token endpoint serves both)
/// and `work@company.example` on `b`, each with recent mail.
fn two_mailboxes() -> (Fake, Fake) {
    let a = Fake::start("me@gmail.com");
    let b = Fake::start("work@company.example");
    b.state().open = true;
    a.state().refresh_tokens.insert("rt-work".into());
    let t = now_ms();
    {
        let mut s = a.state();
        s.add(simple("a1", t - 60_000, &["INBOX", "UNREAD", "Label_1"], "Your order"));
        s.add(simple("a2", t - 120_000, &["INBOX", "UNREAD"], "Code 123456"));
        s.add(simple("a3", t - 180_000, &["SPAM", "UNREAD"], "Prize"));
        s.add(simple("a4", t - 240_000, &["Label_1"], "Archived receipt"));
    }
    {
        let mut s = b.state();
        s.add(simple("b1", t - 90_000, &["INBOX", "UNREAD"], "Standup"));
        s.add(simple("b2", t - 150_000, &["SENT"], "Re: plan"));
    }
    (a, b)
}

fn open(db: &Path, a: &Fake, options: SyncOptions) -> (Doormat, Arc<MemorySecrets>) {
    let secrets = Arc::new(MemorySecrets::new());
    doormat_core::google::import_client(secrets.as_ref(), &a.client_json(), None).unwrap();
    let core = Doormat::open_with(db, Box::new(Shared(secrets.clone())), options).unwrap();
    (core, secrets)
}

fn gmail(url: &str) -> AccountSetup {
    AccountSetup {
        kind: AccountKind::Gmail,
        address: String::new(),
        server_url: url.to_owned(),
        google_client: None,
    }
}

#[test]
fn two_gmail_accounts_make_one_inbox() {
    let (a, b) = two_mailboxes();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("doormat.db");
    let (core, secrets) = open(&db, &a, SyncOptions::default());

    let me = core.add_account(gmail(&a.url), SecretSource::New(Secret::new("rt-initial"))).unwrap();
    assert_eq!((me.kind, me.address.as_str()), (AccountKind::Gmail, "me@gmail.com"));
    // The only stored client, named after its project, is recorded.
    assert_eq!(me.oauth_client.as_deref(), Some("doormat-test"));
    let work = core.add_account(gmail(&b.url), SecretSource::New(Secret::new("rt-work"))).unwrap();
    assert_eq!(work.address, "work@company.example");
    // The refresh token is stored under the address, marked as what it is.
    let item = secrets.get("me@gmail.com").unwrap().unwrap();
    assert!(item.expose().contains("google-oauth-refresh-token") && item.expose().contains("rt-initial"));
    assert!(item.expose().contains(r#""client":"doormat-test""#));
    // The same address twice is refused, and nothing is stored for it.
    match core.add_account(gmail(&a.url), SecretSource::New(Secret::new("rt-initial"))) {
        Err(CoreError::Invalid(m)) => assert!(m.contains("already set up"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(core.accounts().unwrap().len(), 2);

    let outcomes = core.sync().unwrap();
    assert!(outcomes.iter().all(|o| o.result.is_ok()), "{outcomes:?}");
    let inbox = core.list(MailList::Inbox, 50, None).unwrap();
    let subjects: Vec<(&str, i64)> = inbox.iter().map(|m| (m.subject.as_str(), m.account_id)).collect();
    assert_eq!(subjects, vec![("Your order", me.id), ("Standup", work.id), ("Code 123456", me.id)]);
    assert_eq!(core.count(MailList::UnseenJunk).unwrap(), 1);
    // Archived and sent mail is searchable, each where it belongs.
    let receipt = core.search("archived", 10, None).unwrap();
    assert_eq!(receipt[0].location, Location::Dismissed);
    let sent = core.search("plan", 10, None).unwrap();
    assert_eq!((sent[0].location, sent[0].account_id), (Location::Sent, work.id));

    // New mail from both accounts is announced together, each row with its
    // account's address.
    let mut syncer = Syncer::new(core.local(), Arc::new(Shared(secrets.clone())), SyncOptions::default());
    let arrivals = syncer.deliverable_arrivals().unwrap();
    let mut from: Vec<&str> = arrivals.iter().map(|r| r.account_address.as_str()).collect();
    from.dedup();
    assert_eq!(from, vec!["me@gmail.com", "work@company.example", "me@gmail.com"]);
    assert_eq!(arrivals[0].summary.subject, "Your order");
    assert_eq!(arrivals[2].summary.code.as_deref(), Some("123456"));
}

#[test]
fn a_put_away_keeps_the_owners_labels_here_and_on_gmail() {
    let (a, _b) = two_mailboxes();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("doormat.db");
    let (core, _) = open(&db, &a, SyncOptions::default());
    core.add_account(gmail(&a.url), SecretSource::New(Secret::new("rt-initial"))).unwrap();
    core.sync().unwrap();
    let order = core.list(MailList::Inbox, 10, None).unwrap().into_iter().find(|m| m.subject == "Your order").unwrap();
    core.apply(order.id, UserAction::Dismiss).unwrap();
    let mailboxes = |core: &Doormat| {
        let s = doormat_store::Store::open(core.path()).unwrap();
        let mut m: Vec<String> = s
            .message(doormat_store::MessageId(order.id))
            .unwrap()
            .unwrap()
            .mailboxes
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        m.sort();
        m
    };
    // Locally at once: out of the inbox, still labelled.
    assert_eq!(mailboxes(&core), vec!["DOORMAT_ARCHIVE", "Label_1"]);
    assert_eq!(core.message(order.id).unwrap().unwrap().summary.location, Location::Dismissed);
    core.flush().unwrap();
    assert_eq!(a.state().labels_of("a1"), vec!["Label_1", "UNREAD"]);
    // The next sync reads the same back.
    core.sync().unwrap();
    assert_eq!(mailboxes(&core), vec!["DOORMAT_ARCHIVE", "Label_1"]);
    // Kept, read, trashed and restored: each lands on Gmail as on screen.
    core.apply(order.id, UserAction::Keep).unwrap();
    core.apply(order.id, UserAction::MarkSeen).unwrap();
    core.apply(order.id, UserAction::Trash).unwrap();
    core.flush().unwrap();
    assert_eq!(a.state().labels_of("a1"), vec!["Label_1", "STARRED", "TRASH"]);
    core.apply(order.id, UserAction::Restore).unwrap();
    core.sync().unwrap();
    assert_eq!(a.state().labels_of("a1"), vec!["INBOX", "Label_1", "STARRED"]);
    let row = core.message(order.id).unwrap().unwrap().summary;
    assert_eq!((row.location, row.kept, row.seen), (Location::Inbox, true, true));
}

#[test]
fn a_refused_sign_in_asks_to_sign_in_again_for_that_account_only() {
    let (a, b) = two_mailboxes();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("doormat.db");
    let (core, _) = open(&db, &a, SyncOptions::default());
    let me = core.add_account(gmail(&a.url), SecretSource::New(Secret::new("rt-initial"))).unwrap();
    core.add_account(gmail(&b.url), SecretSource::New(Secret::new("rt-work"))).unwrap();
    core.sync().unwrap();

    // Revoked in the Google account's settings.
    a.state().refresh_tokens.remove("rt-initial");
    a.state().expire_access_tokens();
    a.state().add(simple("a9", now_ms(), &["INBOX"], "After the revoke"));
    // A fresh syncer has no cached access token, as after a restart.
    let outcomes = core.sync().unwrap();
    let mine = outcomes.iter().find(|o| o.account_id == me.id).unwrap();
    let e = mine.result.as_ref().unwrap_err();
    assert_eq!(e.kind, ErrorKind::SignInAgain, "{e:?}");
    assert!(e.needs_attention);
    assert_eq!(caption(e.kind, &mine.address), "Sign in again for me@gmail.com");
    // The other account is not held up.
    assert!(outcomes.iter().find(|o| o.account_id != me.id).unwrap().result.is_ok());

    // A sign-in for another Google account is refused.
    a.state().refresh_tokens.insert("rt-other".into());
    a.state().email = "someone-else@gmail.com".into();
    match core.sign_in_again(me.id, Secret::new("rt-other"), None) {
        Err(CoreError::Invalid(m)) => assert!(m.contains("someone-else@gmail.com"), "{m}"),
        other => panic!("{other:?}"),
    }
    a.state().email = "me@gmail.com".into();
    // Signing in again restores it, and the mail is still there.
    a.state().refresh_tokens.insert("rt-again".into());
    core.sign_in_again(me.id, Secret::new("rt-again"), None).unwrap();
    let outcomes = core.sync().unwrap();
    assert!(outcomes.iter().all(|o| o.result.is_ok()), "{outcomes:?}");
    assert!(core.search("revoke", 10, None).unwrap().len() == 1);
    assert_eq!(core.count(MailList::Inbox).unwrap(), 4);
}

#[test]
fn no_sign_in_saved_or_no_client_imported_say_what_to_do() {
    let (a, _b) = two_mailboxes();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("doormat.db");
    let (core, secrets) = open(&db, &a, SyncOptions::default());
    core.add_account(gmail(&a.url), SecretSource::New(Secret::new("rt-initial"))).unwrap();
    drop(core);
    // Opened again (the app restarted): the backend is made from the
    // Keychain, where the sign-in is gone.
    secrets.delete("me@gmail.com").unwrap();
    let reopen = || Doormat::open_with(&db, Box::new(Shared(secrets.clone())), SyncOptions::default()).unwrap();
    let e = reopen().sync().unwrap().remove(0).result.unwrap_err();
    assert_eq!(e.kind, ErrorKind::SignInAgain, "{e:?}");
    // Something that is not a Google sign-in under the address: the same.
    secrets.set("me@gmail.com", &Secret::new("a password")).unwrap();
    assert_eq!(reopen().sync().unwrap().remove(0).result.unwrap_err().kind, ErrorKind::SignInAgain);
    // Without the Google client nothing can sign in: a settings problem.
    secrets
        .set("me@gmail.com", &Secret::new(r#"{"type":"google-oauth-refresh-token","refresh_token":"rt-initial"}"#))
        .unwrap();
    doormat_core::google::remove_client(secrets.as_ref(), "doormat-test").unwrap();
    let e = reopen().sync().unwrap().remove(0).result.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Settings);
    assert!(e.message.contains("google-client"), "{}", e.message);
}

#[test]
fn a_big_first_sync_runs_as_several_passes_without_losing_mail() {
    let a = Fake::start("me@gmail.com");
    let t = now_ms();
    // More than one listing page (25), within the quota's opening burst.
    for i in 0..30 {
        a.state().add(simple(&format!("m{i:02}"), t - i * 60_000, &["INBOX"], &format!("Message {i}")));
    }
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("doormat.db");
    // A pass ends after its first page.
    let options = SyncOptions {
        pull_budget: Duration::ZERO,
        ..SyncOptions::default()
    };
    let (core, _) = open(&db, &a, options);
    core.add_account(gmail(&a.url), SecretSource::New(Secret::new("rt-initial"))).unwrap();
    let mut passes = 0;
    loop {
        passes += 1;
        let o = core.sync().unwrap().remove(0);
        let r = o.result.unwrap();
        if passes == 1 {
            // Mail arriving in the middle of the first sync.
            a.state().add(simple("late", now_ms(), &["INBOX", "UNREAD"], "Late arrival"));
        }
        if !r.more {
            break;
        }
        assert!(passes < 20);
    }
    assert!(passes > 1, "the budget split the first sync");
    assert_eq!(core.count(MailList::Inbox).unwrap(), 31);
}


fn setup_with(url: &str, client: &str) -> AccountSetup {
    AccountSetup {
        google_client: Some(client.to_owned()),
        ..gmail(url)
    }
}

#[test]
fn each_account_signs_in_through_its_own_client_and_can_move_to_another() {
    let (a, b) = two_mailboxes();
    // Two "Personal" clients, one per Google account, on one token endpoint.
    let personal_a = a.add_client("client-a", "mail-me", "rt-a");
    let personal_b = a.add_client("client-b", "mail-work", "rt-b");
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("doormat.db");
    let secrets = Arc::new(MemorySecrets::new());
    let import = |json: &str, name: Option<&str>| doormat_core::google::import_client(secrets.as_ref(), json, name).unwrap();
    assert_eq!(import(&personal_a, None).name, "mail-me");
    assert_eq!(import(&personal_b, Some("work")).name, "work");
    let core = Doormat::open_with(&db, Box::new(Shared(secrets.clone())), SyncOptions::default()).unwrap();

    // With two clients stored, an account must say which.
    match core.add_account(gmail(&a.url), SecretSource::New(Secret::new("rt-a"))) {
        Err(CoreError::Invalid(m)) => assert!(m.contains("--client"), "{m}"),
        other => panic!("{other:?}"),
    }
    // A token used with a client that did not issue it is refused.
    match core.add_account(setup_with(&a.url, "work"), SecretSource::New(Secret::new("rt-a"))) {
        Err(CoreError::SignIn { reason, .. }) => assert!(reason.contains("invalid_grant"), "{reason}"),
        other => panic!("{other:?}"),
    }
    let me = core.add_account(setup_with(&a.url, "mail-me"), SecretSource::New(Secret::new("rt-a"))).unwrap();
    let work = core.add_account(setup_with(&b.url, "work"), SecretSource::New(Secret::new("rt-b"))).unwrap();
    assert_eq!((me.oauth_client.as_deref(), work.oauth_client.as_deref()), (Some("mail-me"), Some("work")));
    // A fresh process refreshes each account through its own client.
    drop(core);
    let core = Doormat::open_with(&db, Box::new(Shared(secrets.clone())), SyncOptions::default()).unwrap();
    let outcomes = core.sync().unwrap();
    assert!(outcomes.iter().all(|o| o.result.is_ok()), "{outcomes:?}");
    let uses = |core: &Doormat| -> Vec<(String, Vec<String>)> {
        core.google_clients().unwrap().into_iter().map(|(c, users)| (c.name, users)).collect()
    };
    assert_eq!(
        uses(&core),
        vec![("mail-me".into(), vec!["me@gmail.com".into()]), ("work".into(), vec!["work@company.example".into()])]
    );
    match core.remove_google_client("mail-me") {
        Err(CoreError::Invalid(m)) => assert!(m.contains("me@gmail.com") && m.contains("reauth"), "{m}"),
        other => panic!("{other:?}"),
    }

    // The me account moves to a third client (its own Personal project
    // after a shared Testing one): a sign-in there replaces the token, the
    // account records the client, and its mail stays.
    let newer = a.add_client("client-c", "mail-me-personal", "rt-c");
    import(&newer, None);
    let before = core.count(MailList::Inbox).unwrap();
    let moved = core.sign_in_again(me.id, Secret::new("rt-c"), Some("mail-me-personal")).unwrap();
    assert_eq!(moved.oauth_client.as_deref(), Some("mail-me-personal"));
    let item = secrets.get("me@gmail.com").unwrap().unwrap();
    assert!(item.expose().contains("rt-c") && !item.expose().contains("rt-a"));
    assert!(item.expose().contains(r#""client":"mail-me-personal""#));
    // The old client's token no longer works: only the new one is used.
    a.state().other_clients.get_mut("client-a").unwrap().1.clear();
    drop(core);
    let core = Doormat::open_with(&db, Box::new(Shared(secrets.clone())), SyncOptions::default()).unwrap();
    assert!(core.sync().unwrap().iter().all(|o| o.result.is_ok()));
    assert_eq!(core.count(MailList::Inbox).unwrap(), before);
    core.remove_google_client("mail-me").unwrap();
    assert_eq!(uses(&core).iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["work", "mail-me-personal"]);

    // A client Google stops accepting (reset in the Cloud console) asks
    // for a sign-in, for that account only.
    a.state().other_clients.get_mut("client-b").unwrap().0 = "rotated".into();
    drop(core);
    let core = Doormat::open_with(&db, Box::new(Shared(secrets.clone())), SyncOptions::default()).unwrap();
    let outcomes = core.sync().unwrap();
    let w = outcomes.iter().find(|o| o.account_id == work.id).unwrap().result.as_ref().unwrap_err();
    assert_eq!(w.kind, ErrorKind::SignInAgain, "{w:?}");
    assert!(outcomes.iter().find(|o| o.account_id == me.id).unwrap().result.is_ok());
}

#[test]
fn the_client_and_sign_in_of_an_earlier_build_keep_working() {
    let (a, _b) = two_mailboxes();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("doormat.db");
    let secrets = Arc::new(MemorySecrets::new());
    // As an earlier build left things: one unnamed client item, a token
    // that names no client, an account that records none.
    let legacy = doormat_gmail_client(&a.client_json());
    secrets.set(doormat_core::google::LEGACY_CLIENT_ITEM, &Secret::new(legacy)).unwrap();
    secrets
        .set("me@gmail.com", &Secret::new(r#"{"type":"google-oauth-refresh-token","refresh_token":"rt-initial"}"#))
        .unwrap();
    {
        let mut s = doormat_store::Store::open(&db).unwrap();
        s.add_account(AccountKind::Gmail, "me@gmail.com", Some(&a.url)).unwrap();
    }
    let core = Doormat::open_with(&db, Box::new(Shared(secrets.clone())), SyncOptions::default()).unwrap();
    let o = core.sync().unwrap().remove(0);
    assert!(o.result.is_ok(), "{o:?}");
    assert_eq!(core.count(MailList::Inbox).unwrap(), 2);
    // The client moved to the named scheme, under its project id, once.
    assert_eq!(secrets.get(doormat_core::google::LEGACY_CLIENT_ITEM).unwrap(), None);
    let clients = core.google_clients().unwrap();
    assert_eq!(clients.len(), 1);
    assert_eq!((clients[0].0.name.as_str(), clients[0].1.clone()), ("doormat-test", vec!["me@gmail.com".to_owned()]));
    // A new client can be added beside it, and the account still uses the old.
    let other = a.add_client("client-z", "other-project", "rt-z");
    doormat_core::google::import_client(secrets.as_ref(), &other, None).unwrap();
    drop(core);
    let core = Doormat::open_with(&db, Box::new(Shared(secrets.clone())), SyncOptions::default()).unwrap();
    assert!(core.sync().unwrap().remove(0).result.is_ok());
}

/// The client file as an earlier build stored it (Google's shape).
fn doormat_gmail_client(json: &str) -> String {
    let mut v: serde_json::Value = serde_json::from_str(json).unwrap();
    v["installed"].as_object_mut().unwrap().remove("redirect_uris");
    v.to_string()
}
