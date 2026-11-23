//! The Gmail backend against the in-process fake Gmail API (tests/fake):
//! listing, history, the hand-over between them, expiry, every action, MIME
//! decoding, token refresh, refused grants and rate limits. No Google
//! account is involved.

mod fake;

use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

use doormat_gmail::{GmailBackend, GoogleClient, labels::ARCHIVE};
use doormat_model::{Action, Backend, BackendError, Cursor, Role};
use fake::{Fake, Scripted, simple};
use serde_json::json;

const ME: &str = "me@gmail.com";

fn client(f: &Fake) -> GoogleClient {
    GoogleClient::from_google_json(&f.client_json()).unwrap()
}

fn backend_with(f: &Fake, page: usize) -> GmailBackend {
    GmailBackend::builder(client(f), "rt-initial")
        .api_base(&f.url)
        .page_size(page)
        .units_per_minute(10_000_000)
        .backoff(Duration::from_millis(20))
        .build()
        .unwrap()
}

fn backend(f: &Fake) -> GmailBackend {
    backend_with(f, 7)
}

/// A mailbox of `n` messages, one a minute apart, newest `m0`; every fifth
/// is spam, every seventh in Trash, the rest in the inbox or archived.
fn mailbox(n: usize) -> Fake {
    let f = Fake::start(ME);
    {
        let mut s = f.state();
        for i in 0..n {
            let labels: &[&str] = if i % 5 == 4 {
                &["SPAM"]
            } else if i % 7 == 6 {
                &["TRASH", "Label_1"]
            } else if i % 2 == 0 {
                &["INBOX", "UNREAD"]
            } else {
                &["Label_1"]
            };
            s.add(simple(&format!("m{i:03}"), 1_800_000_000_000 - i as i64 * 60_000, labels, &format!("Message {i}")));
        }
    }
    f
}

/// What a store following the feed would hold: applies pages until the
/// backend has no more, as the engine does.
async fn follow(b: &GmailBackend, from: Option<Cursor>, held: &mut BTreeSet<String>) -> (Cursor, Vec<Vec<String>>) {
    let mut cursor = from;
    let mut pages = Vec::new();
    loop {
        let c = b.changes(cursor.as_ref()).await.unwrap();
        for id in &c.removed {
            held.remove(id);
        }
        // As the engine does: fetch what changed, and what is listed but
        // not held yet; an id the server no longer has is simply not stored.
        let to_fetch: Vec<String> = c
            .upserted
            .iter()
            .chain(c.listed.iter().filter(|id| !held.contains(*id)))
            .cloned()
            .collect();
        let fetched = b.fetch(&to_fetch).await.unwrap();
        for m in &fetched {
            held.insert(m.remote_id.clone());
        }
        let ids: BTreeSet<&String> = c.upserted.iter().chain(&c.listed).collect();
        assert!(c.removed.iter().all(|r| !ids.contains(r)), "a page both upserts and removes an id");
        pages.push(c.listed.clone());
        cursor = Some(c.cursor);
        if !c.has_more {
            return (cursor.unwrap(), pages);
        }
    }
}

fn all_ids(f: &Fake) -> BTreeSet<String> {
    f.state().messages.iter().map(|m| m.id.clone()).collect()
}

#[tokio::test]
async fn a_full_listing_is_the_whole_mailbox_newest_first_spam_and_trash_included() {
    let f = mailbox(50);
    let b = backend(&f);
    let mut held = BTreeSet::new();
    let (_, pages) = follow(&b, None, &mut held).await;
    assert_eq!(held, all_ids(&f));
    // Listing pages come newest first, seven at a time.
    let listed: Vec<String> = pages.iter().flatten().cloned().collect();
    let mut sorted = listed.clone();
    sorted.sort();
    assert_eq!(listed, sorted, "m000 is the newest");
    assert_eq!(pages[0].len(), 7);
    // The history id was read before the first page.
    let calls = f.state().calls.clone();
    let profile = calls.iter().position(|c| c.contains("/profile")).unwrap();
    let first_list = calls.iter().position(|c| c.contains("/messages?")).unwrap();
    assert!(profile < first_list);
    assert!(calls.iter().all(|c| !c.contains("/messages?") || c.contains("includeSpamTrash=true")));
}

#[tokio::test]
async fn incremental_history_reports_new_changed_and_gone_mail() {
    let f = mailbox(10);
    let b = backend(&f);
    let mut held = BTreeSet::new();
    let (cursor, _) = follow(&b, None, &mut held).await;
    {
        let mut s = f.state();
        s.add(simple("new1", 1_900_000_000_000, &["INBOX", "UNREAD"], "New"));
        // Added and deleted between two syncs: must not be fetched or kept.
        s.add(simple("flash", 1_900_000_000_001, &["INBOX"], "Gone at once"));
        s.delete("flash");
        s.modify("m001", &["STARRED"], &["Label_1"]);
        s.delete("m003");
    }
    let c = b.changes(Some(&cursor)).await.unwrap();
    assert!(!c.has_more);
    let up: BTreeSet<&str> = c.upserted.iter().map(String::as_str).collect();
    let gone: BTreeSet<&str> = c.removed.iter().map(String::as_str).collect();
    assert_eq!(up, BTreeSet::from(["new1", "m001"]));
    assert_eq!(gone, BTreeSet::from(["flash", "m003"]));
    let fetched = b.fetch(&c.upserted).await.unwrap();
    let starred = fetched.iter().find(|m| m.remote_id == "m001").unwrap();
    assert!(starred.flagged);
    assert_eq!(starred.mailbox_ids, vec![ARCHIVE.to_owned()], "Label_1 removed: only archived");
    // Nothing more: the cursor stands still and reports nothing.
    let again = b.changes(Some(&c.cursor)).await.unwrap();
    assert!(again.upserted.is_empty() && again.removed.is_empty() && !again.has_more);
}

#[tokio::test]
async fn mail_that_changes_while_the_listing_runs_is_not_lost() {
    let f = mailbox(40);
    let b = backend(&f);
    let mut held = BTreeSet::new();
    let first = b.changes(None).await.unwrap();
    for m in b.fetch(&first.listed).await.unwrap() {
        held.insert(m.remote_id);
    }
    {
        let mut s = f.state();
        // New mail at the top, which the listing has passed already.
        s.add(simple("arrived", 1_900_000_000_000, &["INBOX", "UNREAD"], "Arrived during the listing"));
        // A message not listed yet, moved out of the inbox.
        s.modify("m030", &[], &["INBOX"]);
    }
    let second = b.changes(Some(&first.cursor)).await.unwrap();
    // The arrival comes with the very next page, not after the listing.
    assert!(second.upserted.contains(&"arrived".to_owned()));
    let cursor = second.cursor.clone();
    for m in b.fetch(&[second.upserted, second.listed].concat()).await.unwrap() {
        held.insert(m.remote_id);
    }
    // Listed messages deleted: the fake's page tokens are offsets, so every
    // later page shifts up by two, and without stepping back the listing
    // would skip two messages.
    {
        let mut s = f.state();
        s.delete("m002");
        s.delete("m010");
    }
    follow(&b, Some(cursor), &mut held).await;
    assert_eq!(held, all_ids(&f));
    let m030 = b.fetch(&["m030".to_owned()]).await.unwrap().remove(0);
    assert!(!m030.mailbox_ids.contains(&"INBOX".to_owned()));
    // Pages listed twice cost list calls, never a second fetch.
    for id in all_ids(&f) {
        let n = f.count(&format!("/messages/{id}?"));
        assert!(n <= 2, "{id} fetched {n} times");
    }
}

#[tokio::test]
async fn a_mass_deletion_during_the_listing_starts_it_again_without_refetching() {
    let f = mailbox(60);
    let b = backend_with(&f, 5);
    let mut held = BTreeSet::new();
    let mut c = b.changes(None).await.unwrap();
    for _ in 0..4 {
        let to_fetch: Vec<String> = c.listed.iter().filter(|id| !held.contains(*id)).cloned().collect();
        for m in b.fetch(&to_fetch).await.unwrap() {
            held.insert(m.remote_id);
        }
        c = b.changes(Some(&c.cursor)).await.unwrap();
    }
    for m in b.fetch(&c.listed).await.unwrap() {
        held.insert(m.remote_id);
    }
    // Trash emptied in Gmail: more deletions than the remembered pages cover.
    let trashed: Vec<String> = f
        .state()
        .messages
        .iter()
        .filter(|m| m.labels.contains("TRASH") || m.labels.contains("SPAM"))
        .map(|m| m.id.clone())
        .collect();
    assert!(trashed.len() > 5 * 10 / 4);
    for id in &trashed {
        f.state().delete(id);
        held.remove(id);
    }
    let fetches_before = f.count("/messages/m");
    let lists_before = f.count("/messages?");
    follow(&b, Some(c.cursor), &mut held).await;
    assert_eq!(held, all_ids(&f));
    assert!(f.count("/messages?") > lists_before + 60 / 5 - 5, "listed again from the top");
    // Only messages never fetched before were fetched.
    let fresh = f.count("/messages/m") - fetches_before;
    assert!(fresh <= 60 - 25, "{fresh}");
}

#[tokio::test]
async fn a_long_first_sync_keeps_its_history_fresh() {
    // Every listing call also reads the history, so the history id the
    // feed stands on moves with the listing and never ages out.
    let f = mailbox(30);
    let b = backend(&f);
    let first = b.changes(None).await.unwrap();
    let second = b.changes(Some(&first.cursor)).await.unwrap();
    assert!(second.has_more);
    assert_eq!(f.count("/history?"), 1);
}

#[tokio::test]
async fn an_expired_history_id_is_an_expired_cursor() {
    let f = mailbox(3);
    let b = backend(&f);
    let mut held = BTreeSet::new();
    let (cursor, _) = follow(&b, None, &mut held).await;
    {
        let mut s = f.state();
        s.add(simple("x", 1_900_000_000_000, &["INBOX"], "x"));
        s.oldest_history = s.current_history() + 1;
    }
    assert!(matches!(b.changes(Some(&cursor)).await, Err(BackendError::CursorExpired)));
    // A cursor of another backend or mailbox is expired too.
    assert!(matches!(
        b.changes(Some(&Cursor(r#"{"v":1,"account":"b","state":"s","phase":"changes"}"#.into()))).await,
        Err(BackendError::CursorExpired)
    ));
    let other = r#"{"v":1,"account":"someone@gmail.com","history":{"start":"1"},"phase":"history"}"#;
    assert!(matches!(b.changes(Some(&Cursor(other.into()))).await, Err(BackendError::CursorExpired)));
    // Relisting from scratch works: a fresh history id is kept again.
    {
        let mut s = f.state();
        s.oldest_history = s.current_history();
    }
    let mut again = BTreeSet::new();
    follow(&b, None, &mut again).await;
    assert_eq!(again, all_ids(&f));
}

#[tokio::test]
async fn mailboxes_are_the_places_user_labels_and_a_synthetic_archive() {
    let f = mailbox(1);
    let b = backend(&f);
    let list = b.mailboxes().await.unwrap();
    let find = |id: &str| list.iter().find(|m| m.remote_id == id).map(|m| m.role);
    assert_eq!(find("INBOX"), Some(Role::Inbox));
    assert_eq!(find(ARCHIVE), Some(Role::Archive));
    assert_eq!(find("SPAM"), Some(Role::Junk));
    assert_eq!(find("TRASH"), Some(Role::Trash));
    assert_eq!(find("SENT"), Some(Role::Sent));
    assert_eq!(find("DRAFT"), Some(Role::Drafts));
    assert_eq!(find("Label_1"), Some(Role::Other));
    assert_eq!(find("UNREAD"), None);
    assert_eq!(find("CATEGORY_UPDATES"), None);
    assert_eq!(b.account_address().await.unwrap().as_deref(), Some(ME));
}

#[tokio::test]
async fn every_action_is_exact_idempotent_and_keeps_user_labels() {
    let f = Fake::start(ME);
    f.state().add(simple("a", 1_800_000_000_000, &["INBOX", "UNREAD", "Label_1"], "a"));
    let b = backend(&f);
    let labels = |f: &Fake| f.state().labels_of("a");
    let id = "a".to_owned();
    let steps: [(Action, &[&str]); 9] = [
        (Action::SetSeen(true), &["INBOX", "Label_1"]),
        (Action::SetFlagged(true), &["INBOX", "Label_1", "STARRED"]),
        (Action::Dismiss, &["Label_1", "STARRED"]),
        (Action::Junk, &["Label_1", "SPAM", "STARRED"]),
        (Action::Restore, &["INBOX", "Label_1", "STARRED"]),
        // Gmail's own trash: Trash becomes the only place label.
        (Action::Trash, &["Label_1", "STARRED", "TRASH"]),
        (Action::Dismiss, &["Label_1", "STARRED"]),
        (Action::Trash, &["Label_1", "STARRED", "TRASH"]),
        (Action::Restore, &["INBOX", "Label_1", "STARRED"]),
    ];
    for (action, want) in steps {
        b.apply(&id, &action).await.unwrap();
        assert_eq!(labels(&f), want, "{action:?}");
        // Sent twice, as a crash between send and confirm would: the same.
        b.apply(&id, &action).await.unwrap();
        assert_eq!(labels(&f), want, "{action:?} twice");
    }
    b.apply(&id, &Action::SetSeen(false)).await.unwrap();
    b.apply(&id, &Action::SetFlagged(false)).await.unwrap();
    assert_eq!(labels(&f), ["INBOX", "Label_1", "UNREAD"]);
    // What the message reports matches what the actions did.
    b.apply(&id, &Action::Dismiss).await.unwrap();
    let m = b.fetch(std::slice::from_ref(&id)).await.unwrap().remove(0);
    assert_eq!(m.mailbox_ids, vec![ARCHIVE.to_owned(), "Label_1".to_owned()]);
    assert!(!m.seen && !m.flagged);
    // Trash uses the API's trash call, Restore its untrash.
    assert!(f.count("/messages/a/trash") >= 1 && f.count("/messages/a/untrash") >= 1);
    // A missing message is NotFound, for every action.
    for action in [Action::Dismiss, Action::Trash, Action::Restore, Action::Junk, Action::SetSeen(true)] {
        assert!(matches!(b.apply(&"zz404".to_owned(), &action).await, Err(BackendError::NotFound(i)) if i == "zz404"));
    }
    // Gmail refusing one change for one message is Refused.
    f.state().add(simple("d", 1_800_000_000_001, &["DRAFT"], "draft"));
    assert!(matches!(b.apply(&"d".to_owned(), &Action::SetFlagged(true)).await, Err(BackendError::Refused(_))));
}

#[tokio::test]
async fn fetch_leaves_out_gone_mail_and_isolates_a_bad_message() {
    let f = mailbox(5);
    let b = backend(&f);
    let ids: Vec<String> = ["m000", "nope", "m001"].iter().map(|s| s.to_string()).collect();
    let got = b.fetch(&ids).await.unwrap();
    assert_eq!(got.iter().map(|m| m.remote_id.as_str()).collect::<Vec<_>>(), ["m000", "m001"]);
    // One unreadable message fails the batch; the others are handed over
    // from memory on the one-by-one retry, not read twice.
    f.state().scripted.push_back(Scripted {
        path: "/messages/m002".into(),
        status: 200,
        retry_after: None,
        body: json!({"id": "m002", "payload": "not a part"}),
    });
    let batch: Vec<String> = ["m002", "m003", "m004"].iter().map(|s| s.to_string()).collect();
    assert!(matches!(b.fetch(&batch).await, Err(BackendError::Protocol(_))));
    let before = f.count("/messages/m003");
    for id in &batch[1..] {
        assert_eq!(b.fetch(std::slice::from_ref(id)).await.unwrap().len(), 1);
    }
    assert_eq!(f.count("/messages/m003"), before);
}

fn load(f: &Fake, fixture: &str) -> fake::Msg {
    let v: serde_json::Value = serde_json::from_str(fixture).unwrap();
    fake::Msg {
        id: v["id"].as_str().unwrap().to_owned(),
        thread_id: v["threadId"].as_str().unwrap().to_owned(),
        labels: v["labelIds"].as_array().unwrap().iter().map(|l| l.as_str().unwrap().to_owned()).collect(),
        internal_date: v["internalDate"].as_str().unwrap().parse().unwrap(),
        payload: v["payload"].clone(),
        size: v["sizeEstimate"].as_u64().unwrap(),
        attachments: {
            let _ = f;
            HashMap::new()
        },
    }
}

#[tokio::test]
async fn a_nested_mime_tree_decodes_into_body_files_and_headers() {
    let f = Fake::start(ME);
    let mut m = load(&f, include_str!("fixtures/message-nested.json"));
    m.attachments.insert("ANGjdJ8html".into(), include_bytes!("fixtures/html-body.bin").to_vec());
    f.state().add(m);
    let b = backend(&f);
    let m = b.fetch(&["18c9a0f2b3d4e5f6".to_owned()]).await.unwrap().remove(0);
    assert_eq!(m.thread_id.as_deref(), Some("18c9a0f2b3d4e5f0"));
    assert_eq!(m.mailbox_ids, vec!["INBOX".to_owned(), "Label_1".to_owned()]);
    assert!(!m.seen && m.flagged);
    assert_eq!(m.received_at, 1_795_427_226);
    // Mon, 23 Nov 2026 01:30:00 +0200 is 2026-11-22T23:30:00Z.
    assert_eq!(m.sent_at, Some(1_795_390_200));
    assert_eq!(m.size, 48_213);
    assert_eq!(m.subject, "Your order ✓ shipped");
    assert_eq!(m.from[0].name.as_deref(), Some("Магазин"));
    assert_eq!(m.from[0].email, "orders@shop.example");
    assert_eq!(m.to[0].email, "site-a@owner.example");
    assert_eq!(m.cc[0].name.as_deref(), Some("Carol"));
    assert_eq!(m.reply_to[0].email, "support@shop.example");
    assert_eq!(m.message_id.as_deref(), Some("order-42@shop.example"));
    assert_eq!(m.in_reply_to, vec!["q-1@owner.example"]);
    assert_eq!(m.references, vec!["q-0@owner.example", "q-1@owner.example"]);
    // Forwarded from the owner's per-site address: that is the one to reply from.
    assert_eq!(m.delivered_to.as_deref(), Some("site-a@owner.example"));
    assert_eq!(m.list_unsubscribe.as_deref(), Some("<https://shop.example/u/1>, <mailto:u@shop.example>"));
    assert_eq!(m.list_unsubscribe_post.as_deref(), Some("List-Unsubscribe=One-Click"));
    assert!(m.authentication_results.as_deref().unwrap().starts_with("mx.google.com; dkim=pass"));
    assert_eq!(m.spam_report, None);
    // windows-1251 plain body, decoded from base64url.
    assert!(m.text_plain.as_deref().unwrap().starts_with("Замовлення 42 відправлено."), "{:?}", m.text_plain);
    // The HTML body came as an attachment part and is still the body.
    let html = m.html.as_deref().unwrap();
    assert!(html.contains("Order 42 shipped.") && html.contains("cid:logo@shop.example"));
    assert_eq!(f.count("/attachments/ANGjdJ8html"), 1);
    assert_eq!(f.count("/attachments/ANGjdJ8pdf"), 0, "files are described, never downloaded");
    let files: Vec<(Option<&str>, &str, u64, bool, &str)> = m
        .attachments
        .iter()
        .map(|a| (a.name.as_deref(), a.mime_type.as_str(), a.size, a.inline, a.remote_ref.as_str()))
        .collect();
    assert_eq!(
        files,
        vec![
            (Some("logo.png"), "image/png", 2048, true, "0.1.1:ANGjdJ8logo"),
            (Some("invoice-42.pdf"), "application/pdf", 15_000, false, "1:ANGjdJ8pdf"),
            (Some("notes.txt"), "text/plain", 16, false, "2:"),
            (None, "message/rfc822", 900, false, "3:ANGjdJ8eml"),
        ]
    );
}

#[tokio::test]
async fn parts_gmail_converted_to_utf8_are_read_as_utf8_whatever_they_declare() {
    // As Gmail delivers them (seen live): the header still says
    // windows-1251 or iso-8859-1, the bytes are UTF-8, and header values
    // come decoded.
    let f = Fake::start(ME);
    let mut m = simple("conv", 1_800_000_000_000, &["INBOX"], "Привіт, café");
    m.payload["headers"][4]["value"] = json!("text/plain; charset=windows-1251");
    m.payload["body"]["data"] = json!(base64_url("Замовлення відправлено — дякуємо, café".as_bytes()));
    f.state().add(m);
    let mut h = simple("conv-html", 1_800_000_000_001, &["INBOX"], "x");
    h.payload["mimeType"] = json!("text/html");
    h.payload["headers"][4]["value"] = json!("text/html; charset=iso-8859-1");
    h.payload["body"]["data"] = json!(base64_url("<p>Grüße – naïve</p>".as_bytes()));
    f.state().add(h);
    let b = backend(&f);
    let got = b.fetch(&["conv".to_owned(), "conv-html".to_owned()]).await.unwrap();
    assert_eq!(got[0].text_plain.as_deref(), Some("Замовлення відправлено — дякуємо, café"));
    assert_eq!(got[0].subject, "Привіт, café");
    assert_eq!(got[1].html.as_deref(), Some("<p>Grüße – naïve</p>"));
}

fn base64_url(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

#[tokio::test]
async fn a_single_part_html_message_in_a_legacy_charset() {
    let f = Fake::start(ME);
    f.state().add(load(&f, include_str!("fixtures/message-baltic.json")));
    let b = backend(&f);
    let m = b.fetch(&["18c9a0f2b3d4e5f7".to_owned()]).await.unwrap().remove(0);
    assert_eq!(m.text_plain, None);
    assert!(m.html.as_deref().unwrap().contains("ąčęėįšųūž"), "{:?}", m.html);
    assert_eq!(m.mailbox_ids, vec![ARCHIVE.to_owned(), "SENT".to_owned()]);
    assert!(m.seen);
    // No Delivered-To, a gmail.com account: no guess from other recipients.
    assert_eq!(m.delivered_to, None);
    assert!(m.attachments.is_empty());
}

#[tokio::test]
async fn an_expired_access_token_is_refreshed_once_and_the_call_repeated() {
    let f = mailbox(2);
    let b = backend(&f);
    b.mailboxes().await.unwrap();
    assert_eq!(f.count("POST /token"), 1);
    // Cached: no refresh for the next call.
    b.mailboxes().await.unwrap();
    assert_eq!(f.count("POST /token"), 1);
    f.state().expire_access_tokens();
    b.mailboxes().await.unwrap();
    assert_eq!(f.count("POST /token"), 2);
    assert_eq!(f.count("GET /gmail/v1/users/me/labels"), 4, "the refused call was sent again");
    // A token Google keeps refusing even fresh is an auth failure.
    for _ in 0..2 {
        f.state().scripted.push_back(Scripted {
            path: "/labels".into(),
            status: 401,
            retry_after: None,
            body: json!({"error": {"code": 401, "message": "Invalid Credentials", "errors": [{"reason": "authError"}]}}),
        });
    }
    assert!(matches!(b.mailboxes().await, Err(BackendError::Auth(_))));
}

#[tokio::test]
async fn a_revoked_refresh_token_is_an_auth_error_that_asks_to_sign_in_again() {
    let f = mailbox(1);
    f.state().refresh_tokens.clear();
    let b = backend(&f);
    match b.changes(None).await {
        Err(BackendError::Auth(m)) => assert!(m.contains("invalid_grant") && m.contains("sign in again"), "{m}"),
        other => panic!("{other:?}"),
    }
    // A client Google no longer accepts (deleted or reset in the Cloud
    // console): also only a sign-in, with a working client, helps.
    let mut c = client(&f);
    c.client_secret = Some("wrong".into());
    let b = GmailBackend::builder(c, "rt-initial").api_base(&f.url).build().unwrap();
    match b.mailboxes().await {
        Err(BackendError::Auth(m)) => assert!(m.contains("invalid_client") && m.contains("sign in again"), "{m}"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn rate_limits_are_waited_out_or_reported() {
    let f = mailbox(1);
    let b = backend(&f);
    b.mailboxes().await.unwrap();
    // A short Retry-After is waited out inside the call.
    f.state().scripted.push_back(Scripted {
        path: "/labels".into(),
        status: 429,
        retry_after: Some(1),
        body: json!({"error": {"code": 429, "message": "Too many concurrent requests for user", "errors": [{"reason": "rateLimitExceeded"}]}}),
    });
    let t = Instant::now();
    b.mailboxes().await.unwrap();
    assert!(t.elapsed() >= Duration::from_secs(1));
    // 403 with a rate-limit reason, no Retry-After: backoff, then success.
    f.state().scripted.push_back(Scripted {
        path: "/labels".into(),
        status: 403,
        retry_after: None,
        body: json!({"error": {"code": 403, "message": "User Rate Limit Exceeded", "errors": [{"reason": "userRateLimitExceeded"}]}}),
    });
    b.mailboxes().await.unwrap();
    // The per-minute quota as Gmail reported it live: 403, status
    // RESOURCE_EXHAUSTED, no Retry-After. Waited out like the others.
    f.state().scripted.push_back(Scripted {
        path: "/labels".into(),
        status: 403,
        retry_after: None,
        body: json!({"error": {"code": 403, "status": "RESOURCE_EXHAUSTED",
            "message": "Quota exceeded for quota metric 'Total Query Cost' and limit 'Units per minute per user' of service 'gmail.googleapis.com' for consumer 'project_number:1'.",
            "errors": [{"reason": "rateLimitExceeded", "domain": "usageLimits"}]}}),
    });
    b.mailboxes().await.unwrap();
    f.state().scripted.push_back(Scripted {
        path: "/labels".into(),
        status: 403,
        retry_after: None,
        body: json!({"error": {"code": 403, "status": "RESOURCE_EXHAUSTED", "message": "Quota exceeded", "errors": [{"reason": "somethingNew"}]}}),
    });
    b.mailboxes().await.unwrap();
    // A long Retry-After ends the call, and later calls fail at once
    // without spending quota on certain refusals.
    f.state().scripted.push_back(Scripted {
        path: "/labels".into(),
        status: 429,
        retry_after: Some(600),
        body: json!({"error": {"code": 429, "message": "slow down", "errors": [{"reason": "rateLimitExceeded"}]}}),
    });
    assert!(matches!(b.mailboxes().await, Err(BackendError::RateLimited)));
    let before = f.state().calls.len();
    assert!(matches!(b.changes(None).await, Err(BackendError::RateLimited)));
    assert_eq!(f.state().calls.len(), before);
    // Server errors are retried, then reported as the network.
    for _ in 0..3 {
        f.state().scripted.push_back(Scripted {
            path: "/profile".into(),
            status: 503,
            retry_after: None,
            body: json!({"error": {"code": 503, "message": "Backend Error", "errors": [{"reason": "backendError"}]}}),
        });
    }
    let b = backend(&f);
    assert!(matches!(b.account_address().await, Err(BackendError::Network(_))));
    // A domain policy is the account's set-up, not a rate limit.
    f.state().scripted.push_back(Scripted {
        path: "/labels".into(),
        status: 403,
        retry_after: None,
        body: json!({"error": {"code": 403, "message": "The domain administrators have disabled Gmail apps.", "errors": [{"reason": "domainPolicy"}]}}),
    });
    assert!(matches!(b.mailboxes().await, Err(BackendError::Config(_))));
}

#[tokio::test]
async fn the_quota_budget_paces_fetches() {
    // 1,200 units a minute is a burst of 60 and 19 a second after it:
    // three full fetches (180 units) take about six seconds once the
    // burst is spent.
    let f = mailbox(4);
    let b = GmailBackend::builder(client(&f), "rt-initial")
        .api_base(&f.url)
        .units_per_minute(1_200)
        .build()
        .unwrap();
    b.mailboxes().await.unwrap();
    let t = Instant::now();
    let ids: Vec<String> = ["m000", "m001", "m002"].iter().map(|s| s.to_string()).collect();
    assert_eq!(b.fetch(&ids).await.unwrap().len(), 3);
    let secs = t.elapsed().as_secs_f64();
    assert!((5.0..8.0).contains(&secs), "{secs}");
}

#[tokio::test]
async fn a_capped_history_drain_still_steps_back_for_its_deletions() {
    // Page size 7. After the first page, ten messages above the listing's
    // position are deleted and thirty more changes follow, so the history
    // catch-up stops at its cap several times before the listing can go on;
    // and more history arrives meanwhile. The deletions seen in the capped
    // calls must still make the listing step back.
    let f = mailbox(40);
    let b = backend(&f);
    let mut held = BTreeSet::new();
    let first = b.changes(None).await.unwrap();
    for m in b.fetch(&first.listed).await.unwrap() {
        held.insert(m.remote_id);
    }
    {
        let mut s = f.state();
        for i in 0..7 {
            s.delete(&format!("m{i:03}"));
        }
        for i in 20..35 {
            s.modify(&format!("m{i:03}"), &["STARRED"], &[]);
        }
    }
    for i in 0..7 {
        held.remove(&format!("m{i:03}"));
    }
    let second = b.changes(Some(&first.cursor)).await.unwrap();
    assert!(second.listed.is_empty(), "capped: the listing waits for the history");
    assert!(second.upserted.len() + second.removed.len() <= 2 * 7, "{second:?}");
    for m in b.fetch(&second.upserted).await.unwrap() {
        held.insert(m.remote_id);
    }
    f.state().add(simple("later", 1_900_000_000_000, &["INBOX"], "More history"));
    follow(&b, Some(second.cursor), &mut held).await;
    assert_eq!(held, all_ids(&f));
}

#[tokio::test]
async fn one_call_hands_back_about_a_page_however_much_history_waits() {
    let f = mailbox(30);
    let b = backend(&f);
    let first = b.changes(None).await.unwrap();
    for i in 7..30 {
        f.state().modify(&format!("m{i:03}"), &["STARRED"], &[]);
        f.state().modify(&format!("m{i:03}"), &[], &["STARRED"]);
    }
    let mut cursor = first.cursor;
    loop {
        let c = b.changes(Some(&cursor)).await.unwrap();
        let n = c.upserted.len() + c.listed.len() + c.removed.len();
        assert!(n <= 3 * 7, "{n} ids in one call");
        cursor = c.cursor;
        if !c.has_more {
            break;
        }
    }
}

#[tokio::test]
async fn a_page_token_gmail_rejects_is_an_expired_cursor() {
    let f = mailbox(20);
    let b = backend(&f);
    let first = b.changes(None).await.unwrap();
    // The listing token as Gmail would reject it (expired, or not its own).
    f.state().scripted.push_back(Scripted {
        path: "/messages".into(),
        status: 400,
        retry_after: None,
        body: json!({"error": {"code": 400, "message": "Invalid pageToken", "errors": [{"reason": "invalidArgument"}]}}),
    });
    assert!(matches!(b.changes(Some(&first.cursor)).await, Err(BackendError::CursorExpired)));
    // A history page token, too: 404 and 400 alike.
    let mut held = BTreeSet::new();
    let (cursor, _) = follow(&b, None, &mut held).await;
    for status in [400, 404] {
        f.state().scripted.push_back(Scripted {
            path: "/history".into(),
            status,
            retry_after: None,
            body: json!({"error": {"code": status, "message": "Invalid pageToken", "errors": [{"reason": "invalidArgument"}]}}),
        });
        assert!(matches!(b.changes(Some(&cursor)).await, Err(BackendError::CursorExpired)), "{status}");
    }
    // The fake itself refuses tokens it did not issue.
    let other = Fake::start(ME);
    for i in 0..10 {
        other.state().add(simple(&format!("o{i}"), 1_800_000_000_000 - i * 1000, &["INBOX"], "o"));
    }
    let b2 = backend(&other);
    let theirs = b2.changes(None).await.unwrap();
    // A cursor whose page token is this fake's, read by the other: refused.
    let mut v: serde_json::Value = serde_json::from_str(&theirs.cursor.0).unwrap();
    v["account"] = json!(ME);
    v["token"] = json!("not-a-token");
    assert!(matches!(b2.changes(Some(&Cursor(v.to_string()))).await, Err(BackendError::CursorExpired)));
}

#[tokio::test]
async fn a_missing_body_part_is_a_fetch_failure_not_a_gone_message() {
    let f = Fake::start(ME);
    let mut m = load(&f, include_str!("fixtures/message-nested.json"));
    // The HTML body's attachment id is no longer served.
    m.attachments.clear();
    f.state().add(m);
    f.state().add(simple("ok", 1_800_000_000_000, &["INBOX"], "fine"));
    let b = backend(&f);
    let id = "18c9a0f2b3d4e5f6".to_owned();
    assert!(matches!(b.fetch(std::slice::from_ref(&id)).await, Err(BackendError::Protocol(m)) if m.contains("body part")));
    // In a batch, it fails the batch (the engine retries one by one and
    // records this one as unfetched); it is never left out as gone.
    assert!(matches!(b.fetch(&[id, "ok".to_owned()]).await, Err(BackendError::Protocol(_))));
    // A body whose base64 is malformed, likewise.
    let mut bad = simple("bad", 1_800_000_000_001, &["INBOX"], "bad");
    bad.payload["body"]["data"] = json!("@@@ not base64 @@@");
    f.state().add(bad);
    assert!(matches!(b.fetch(&["bad".to_owned()]).await, Err(BackendError::Protocol(m)) if m.contains("base64")));
}

#[tokio::test]
async fn a_403_for_one_message_is_a_refusal_and_for_the_account_an_auth_failure() {
    let f = mailbox(2);
    let b = backend(&f);
    let forbidden = || Scripted {
        path: String::new(),
        status: 403,
        retry_after: None,
        body: json!({"error": {"code": 403, "message": "Insufficient Permission", "errors": [{"reason": "insufficientPermissions"}]}}),
    };
    f.state().scripted.push_back(Scripted {
        path: "/messages/m000/modify".into(),
        ..forbidden()
    });
    assert!(matches!(b.apply(&"m000".to_owned(), &Action::SetSeen(true)).await, Err(BackendError::Refused(_))));
    f.state().scripted.push_back(Scripted {
        path: "/labels".into(),
        ..forbidden()
    });
    assert!(matches!(b.mailboxes().await, Err(BackendError::Auth(_))));
}

#[tokio::test]
async fn a_pause_google_asks_for_outlives_the_call_and_is_reported() {
    let f = mailbox(1);
    let b = backend(&f);
    b.mailboxes().await.unwrap();
    assert_eq!(b.paused_until(), None);
    f.state().scripted.push_back(Scripted {
        path: "/labels".into(),
        status: 429,
        retry_after: Some(600),
        body: json!({"error": {"code": 429, "message": "slow down", "errors": [{"reason": "rateLimitExceeded"}]}}),
    });
    assert!(matches!(b.mailboxes().await, Err(BackendError::RateLimited)));
    let left = b.paused_until().unwrap().saturating_duration_since(Instant::now());
    assert!(left > Duration::from_secs(590), "{left:?}");
    // The quota refusal without Retry-After, after its retries: a minute.
    let f = mailbox(1);
    let b = backend(&f);
    for _ in 0..4 {
        f.state().scripted.push_back(Scripted {
            path: "/labels".into(),
            status: 403,
            retry_after: None,
            body: json!({"error": {"code": 403, "status": "RESOURCE_EXHAUSTED", "message": "Quota exceeded",
                "errors": [{"reason": "rateLimitExceeded"}]}}),
        });
    }
    assert!(matches!(b.mailboxes().await, Err(BackendError::RateLimited)));
    let left = b.paused_until().unwrap().saturating_duration_since(Instant::now());
    assert!(left > Duration::from_secs(55) && left <= Duration::from_secs(60), "{left:?}");
    let before = f.state().calls.len();
    assert!(matches!(b.changes(None).await, Err(BackendError::RateLimited)));
    assert_eq!(f.state().calls.len(), before, "no request during the pause");
}

#[tokio::test]
async fn an_api_address_or_client_that_is_not_googles_is_refused() {
    let f = mailbox(1);
    for base in ["https://gmail.evil.example/", "http://gmail.googleapis.com/", "http://10.0.0.1/"] {
        assert!(
            matches!(GmailBackend::builder(client(&f), "rt-initial").api_base(base).build(), Err(BackendError::Config(_))),
            "{base}"
        );
    }
    let mut c = client(&f);
    c.token_uri = "https://tokens.evil.example/token".into();
    assert!(matches!(GmailBackend::builder(c, "rt-initial").build(), Err(BackendError::Config(_))));
}
