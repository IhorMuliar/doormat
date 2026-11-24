//! Integration tests against the local Stalwart 0.16 from `dev/stalwart/`.
//! Each test skips with a message when that server is not running.

mod support;

use std::collections::{BTreeSet, HashMap};

use doormat_jmap::{Credentials, JmapBackend};
use doormat_model::{Action, Backend, BackendError, Changes, Cursor, FetchedMessage, Role};
use serde_json::json;
use support::{ALIAS, resp, rfc822, smtp_send};

const NOW: i64 = 1_795_420_800; // 2026-11-23T08:00:00Z

/// Follows the feed from `cursor` until the server has nothing more.
async fn drain(b: &JmapBackend, mut cursor: Option<Cursor>) -> (Vec<Changes>, Cursor) {
    let mut pages = Vec::new();
    loop {
        let page = b.changes(cursor.as_ref()).await.expect("changes");
        cursor = Some(page.cursor.clone());
        let more = page.has_more;
        pages.push(page);
        if !more {
            return (pages, cursor.unwrap());
        }
        assert!(pages.len() < 1000, "feed does not end");
    }
}

async fn one(b: &JmapBackend, id: &str) -> FetchedMessage {
    let mut got = b.fetch(&[id.to_owned()]).await.expect("fetch");
    assert_eq!(got.len(), 1, "{id} not fetched");
    got.remove(0)
}

fn set_of<'a>(ids: impl IntoIterator<Item = &'a String>) -> BTreeSet<String> {
    ids.into_iter().cloned().collect()
}

#[tokio::test]
async fn full_listing_equals_the_seeded_set_newest_first() {
    let server = server_or_skip!();
    let a = server.account("listing").await;
    let seeded = a.import_many(23, NOW).await;
    let b = a.backend(4);

    let (pages, _) = drain(&b, None).await;
    // 23 messages in pages of 4: five full pages and one of three.
    let sizes: Vec<usize> = pages.iter().map(|p| p.upserted.len()).collect();
    assert_eq!(sizes, vec![4, 4, 4, 4, 4, 3]);
    let listed: Vec<String> = pages.iter().flat_map(|p| p.upserted.clone()).collect();
    assert_eq!(listed, seeded, "every message once, newest first");
    assert!(pages.iter().all(|p| p.removed.is_empty()));
    server.remove(a).await;
}

#[tokio::test]
async fn incremental_changes_after_new_mail_a_move_and_a_delete() {
    let server = server_or_skip!();
    let a = server.account("incremental").await;
    let ids = a.import_many(6, NOW).await;
    let b = a.backend(4);
    let (_, cursor) = drain(&b, None).await;

    // Eight changes against pages of four: the feed has to cross
    // hasMoreChanges at least once.
    let fresh = a.import_many(6, NOW + 600).await;
    let trash = a.mailbox("trash").await.unwrap();
    a.set(json!({ "update": { ids[1].clone(): { "mailboxIds": { trash: true } } } }))
        .await;
    a.set(json!({ "destroy": [ids[2]] })).await;

    let (pages, cursor) = drain(&b, Some(cursor)).await;
    assert!(pages.len() >= 2 && pages[0].has_more, "{pages:?}");
    assert!(
        pages
            .iter()
            .all(|p| p.upserted.len() + p.removed.len() <= 4)
    );
    let upserted = set_of(pages.iter().flat_map(|p| &p.upserted));
    let removed = set_of(pages.iter().flat_map(|p| &p.removed));
    let mut want = set_of(&fresh);
    want.insert(ids[1].clone());
    assert_eq!(upserted, want);
    assert_eq!(removed, set_of([&ids[2]]));

    // Nothing new: an empty page, and the cursor still works.
    let quiet = b.changes(Some(&cursor)).await.unwrap();
    assert!(quiet.upserted.is_empty() && quiet.removed.is_empty() && !quiet.has_more);
    server.remove(a).await;
}

#[tokio::test]
async fn changes_during_the_initial_listing_are_not_lost() {
    let server = server_or_skip!();
    let a = server.account("during").await;
    let inbox = a.mailbox("inbox").await.unwrap();
    // 12 messages; the 3rd to 5th share one receivedAt second, so the
    // anchor of the first page sits inside a tie.
    let msgs: Vec<(String, i64)> = (0..12)
        .map(|i| {
            let at = if (2..=4).contains(&i) {
                NOW - 120
            } else {
                NOW - 60 * i
            };
            (
                rfc822("a@sender.example", &a.address, &format!("m{i}"), "", "x\n"),
                at,
            )
        })
        .collect();
    a.import(&inbox, &msgs).await;
    let b = a.backend(3);

    let first = b.changes(None).await.unwrap();
    assert!(first.has_more);
    let mut known: BTreeSet<String> = set_of(&first.upserted);
    let anchor = first.upserted.last().unwrap().clone();

    // While the listing is between pages: new mail arrives, the anchor and an
    // already listed message are deleted (shifting every position), and
    // another already listed message is moved. The listing will not show
    // that one again (it is newer than the anchor), so only the replay of
    // Email/changes can report the move.
    let arrived = a.import_many(1, NOW + 60).await;
    let listed_victim = first.upserted[0].clone();
    let moved = first.upserted[1].clone();
    a.set(json!({ "destroy": [anchor, listed_victim] })).await;
    let trash = a.mailbox("trash").await.unwrap();
    a.set(json!({ "update": { moved.clone(): { "mailboxIds": { trash: true } } } }))
        .await;

    let mut cursor = first.cursor;
    let mut relisted = BTreeSet::new();
    let mut replayed = BTreeSet::new();
    loop {
        let listing = cursor.0.contains(r#""phase":"list""#);
        let p = b.changes(Some(&cursor)).await.unwrap();
        known.extend(p.upserted.iter().cloned());
        for r in &p.removed {
            known.remove(r);
        }
        if listing {
            &mut relisted
        } else {
            &mut replayed
        }
        .extend(p.upserted.iter().cloned());
        cursor = p.cursor;
        if !p.has_more {
            break;
        }
    }
    // The caller's view after applying every page equals the server.
    assert_eq!(known, set_of(&a.all_ids().await));
    assert!(known.contains(&arrived[0]));
    assert!(!relisted.contains(&moved), "the listing showed it again");
    assert!(replayed.contains(&moved), "the move was not replayed");
    // And the feed carries on incrementally from there.
    let later = a.import_many(1, NOW + 120).await;
    let (pages, _) = drain(&b, Some(cursor)).await;
    assert!(pages.iter().any(|p| p.upserted.contains(&later[0])));
    server.remove(a).await;
}

#[tokio::test]
async fn actions_set_exact_state_and_are_idempotent() {
    let server = server_or_skip!();
    let a = server.account("actions").await;
    let b = a.backend(50);
    let boxes = b.mailboxes().await.unwrap();
    let by_role: HashMap<Role, String> = boxes
        .iter()
        .filter(|m| m.role != Role::Other)
        .map(|m| (m.role, m.remote_id.clone()))
        .collect();

    // A message in the inbox and a user folder at once.
    let v = a
        .jmap(json!([["Mailbox/set", { "accountId": a.account_id, "create": { "f": { "name": "Receipts" } } }, "f"]]))
        .await;
    let folder = resp(&v, "f")["created"]["f"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let raw = rfc822("a@sender.example", &a.address, "act", "", "x\n");
    let id = a
        .import(&by_role[&Role::Inbox], &[(raw, NOW)])
        .await
        .remove(0);
    a.set(json!({ "update": { id.clone(): { "mailboxIds": { by_role[&Role::Inbox].clone(): true, folder: true }, "keywords": { "$junk": true } } } })).await;

    for (action, role) in [
        (Action::Dismiss, Role::Archive),
        (Action::Trash, Role::Trash),
        (Action::Restore, Role::Inbox),
    ] {
        for _ in 0..2 {
            b.apply(&id, &action).await.unwrap();
            assert_eq!(
                one(&b, &id).await.mailbox_ids,
                vec![by_role[&role].clone()],
                "{action:?}"
            );
        }
    }
    // Restore also dropped the $junk keyword.
    let v = a.jmap(json!([["Email/get", { "accountId": a.account_id, "ids": [id], "properties": ["keywords"] }, "g"]])).await;
    assert!(resp(&v, "g")["list"][0]["keywords"].get("$junk").is_none());

    for on in [true, true, false, false] {
        b.apply(&id, &Action::SetSeen(on)).await.unwrap();
        assert_eq!(one(&b, &id).await.seen, on);
        b.apply(&id, &Action::SetFlagged(on)).await.unwrap();
        assert_eq!(one(&b, &id).await.flagged, on);
    }
    server.remove(a).await;
}

/// Rescue from Junk and its undo: Restore leaves Junk and drops `$junk`;
/// Junk moves it back and reports it as junk again; each step is
/// idempotent.
#[tokio::test]
async fn junk_and_restore_undo_each_other_and_are_idempotent() {
    let server = server_or_skip!();
    let a = server.account("junk").await;
    let b = a.backend(50);
    let boxes = b.mailboxes().await.unwrap();
    let by_role: HashMap<Role, String> = boxes
        .iter()
        .filter(|m| m.role != Role::Other)
        .map(|m| (m.role, m.remote_id.clone()))
        .collect();
    let raw = rfc822("spam@sender.example", &a.address, "win a prize", "", "x\n");
    let id = a.import(&by_role[&Role::Junk], &[(raw, NOW)]).await.remove(0);
    a.set(json!({ "update": { id.clone(): { "keywords": { "$junk": true, "$notjunk": true } } } })).await;
    let keywords = || async {
        let v = a.jmap(json!([["Email/get", { "accountId": a.account_id, "ids": [id], "properties": ["keywords"] }, "g"]])).await;
        let k = resp(&v, "g")["list"][0]["keywords"].clone();
        (k.get("$junk").is_some(), k.get("$notjunk").is_some())
    };

    for (action, role, junk) in [
        (Action::Restore, Role::Inbox, false),
        (Action::Junk, Role::Junk, true),
        (Action::Restore, Role::Inbox, false),
        (Action::Junk, Role::Junk, true),
    ] {
        for _ in 0..2 {
            b.apply(&id, &action).await.unwrap();
            assert_eq!(one(&b, &id).await.mailbox_ids, vec![by_role[&role].clone()], "{action:?}");
            let (has_junk, has_notjunk) = keywords().await;
            assert_eq!(has_junk, junk, "{action:?}: $junk");
            if action == Action::Junk {
                assert!(!has_notjunk, "Junk leaves no $notjunk beside $junk");
            }
        }
    }
    server.remove(a).await;
}

/// The junk mark is part of every move, so coalesced moves end as the
/// moves one by one: rescue then put-away equals the put-away alone; junk
/// then erase keeps the mark (Trash leaves it).
#[tokio::test]
async fn moves_set_the_junk_mark_the_same_however_they_are_queued() {
    let server = server_or_skip!();
    let a = server.account("junkmark").await;
    let b = a.backend(50);
    let boxes = b.mailboxes().await.unwrap();
    let by_role: HashMap<Role, String> = boxes
        .iter()
        .filter(|m| m.role != Role::Other)
        .map(|m| (m.role, m.remote_id.clone()))
        .collect();
    let spam = |n: u32| rfc822("spam@sender.example", &a.address, &format!("spam {n}"), "", "x\n");
    let ids = a.import(&by_role[&Role::Junk], &[(spam(1), NOW), (spam(2), NOW), (spam(3), NOW)]).await;
    for id in &ids {
        a.set(json!({ "update": { id.clone(): { "keywords": { "$junk": true } } } })).await;
    }
    let state = |id: &String| {
        let id = id.clone();
        let (a, b) = (&a, &b);
        async move {
            let v = a.jmap(json!([["Email/get", { "accountId": a.account_id, "ids": [id], "properties": ["keywords"] }, "g"]])).await;
            let junk = resp(&v, "g")["list"][0]["keywords"].get("$junk").is_some();
            (one(b, &id).await.mailbox_ids, junk)
        }
    };
    // One by one, and as coalesced (the put-away alone).
    b.apply(&ids[0], &Action::Restore).await.unwrap();
    b.apply(&ids[0], &Action::Dismiss).await.unwrap();
    b.apply(&ids[1], &Action::Dismiss).await.unwrap();
    assert_eq!(state(&ids[0]).await, state(&ids[1]).await);
    assert_eq!(state(&ids[0]).await, (vec![by_role[&Role::Archive].clone()], false));
    // Junk then erase: in Trash, still marked junk.
    b.apply(&ids[2], &Action::Restore).await.unwrap();
    b.apply(&ids[2], &Action::Junk).await.unwrap();
    b.apply(&ids[2], &Action::Trash).await.unwrap();
    assert_eq!(state(&ids[2]).await, (vec![by_role[&Role::Trash].clone()], true));
    server.remove(a).await;
}

#[tokio::test]
async fn missing_messages_are_not_found_and_left_out_of_fetch() {
    let server = server_or_skip!();
    let a = server.account("missing").await;
    let ids = a.import_many(2, NOW).await;
    a.set(json!({ "destroy": [ids[0]] })).await;
    let b = a.backend(50);

    for action in [
        Action::Dismiss,
        Action::Trash,
        Action::Restore,
        Action::SetSeen(true),
        Action::SetFlagged(false),
    ] {
        let err = b.apply(&ids[0], &action).await.unwrap_err();
        assert!(
            matches!(&err, BackendError::NotFound(x) if *x == ids[0]),
            "{action:?}: {err:?}"
        );
    }
    let got = b
        .fetch(&[ids[0].clone(), ids[1].clone(), "zzzzzz".into()])
        .await
        .unwrap();
    assert_eq!(
        got.iter().map(|m| m.remote_id.clone()).collect::<Vec<_>>(),
        vec![ids[1].clone()]
    );
    server.remove(a).await;
}

#[tokio::test]
async fn unusable_cursors_are_expired() {
    let server = server_or_skip!();
    let a = server.account("expired").await;
    let b = a.backend(50);
    // A well-formed state Stalwart cannot compute changes from: it answers
    // cannotCalculateChanges, as for a state older than its change log.
    let future = Cursor(format!(
        r#"{{"v":1,"account":"{}","state":"szzzzz","phase":"changes"}}"#,
        a.account_id
    ));
    let other_account = Cursor(r#"{"v":1,"account":"nope","state":"n","phase":"changes"}"#.into());
    for c in [future, other_account, Cursor("garbage".into())] {
        let err = b.changes(Some(&c)).await.unwrap_err();
        assert!(matches!(err, BackendError::CursorExpired), "{c:?}: {err:?}");
    }
    server.remove(a).await;
}

#[tokio::test]
async fn archive_mailbox_is_created_once_when_missing() {
    let server = server_or_skip!();
    let a = server.account("archive").await;
    assert_eq!(
        a.mailbox("archive").await,
        None,
        "Stalwart 0.16 creates no Archive by default"
    );
    let b = a.backend(50);
    let first = b.mailboxes().await.unwrap();
    let again = b.mailboxes().await.unwrap();
    for list in [&first, &again] {
        let archives: Vec<_> = list.iter().filter(|m| m.role == Role::Archive).collect();
        assert_eq!(archives.len(), 1);
        assert_eq!(archives[0].name, "Archive");
    }
    for role in [
        Role::Inbox,
        Role::Junk,
        Role::Trash,
        Role::Sent,
        Role::Drafts,
    ] {
        assert!(first.iter().any(|m| m.role == role), "{role:?}");
    }
    server.remove(a).await;
}

#[tokio::test]
async fn a_plain_archive_folder_gets_the_role() {
    let server = server_or_skip!();
    let a = server.account("plainarch").await;
    // What an IMAP client leaves behind: a folder named Archive, no role.
    let v = a
        .jmap(json!([["Mailbox/set", { "accountId": a.account_id, "create": { "f": { "name": "Archive" } } }, "f"]]))
        .await;
    let folder = resp(&v, "f")["created"]["f"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let list = a.backend(50).mailboxes().await.unwrap();
    let archive = list.iter().find(|m| m.role == Role::Archive).unwrap();
    assert_eq!(archive.remote_id, folder);
    assert_eq!(list.iter().filter(|m| m.name == "Archive").count(), 1);
    server.remove(a).await;
}

#[tokio::test]
async fn envelope_recipient_from_alias_catch_all_and_direct_mail() {
    let server = server_or_skip!();
    let a = server.account("envelope").await;
    let shop = format!("{ALIAS}@{}", a.domain);
    let site = format!("site-x@{}", a.domain);
    let unsub = "List-Unsubscribe: <https://shop.example/u>\nList-Unsubscribe-Post: List-Unsubscribe=One-Click";
    let cases = [
        // (envelope recipient, To header, expected delivered_to)
        (shop.clone(), shop.clone(), shop.clone()),
        (site.clone(), site.clone(), site.clone()),
        (a.address.clone(), a.address.clone(), a.address.clone()),
        // Catch-all reached through Bcc: the original address is unknowable.
        (
            format!("hidden@{}", a.domain),
            "list@other.example".to_owned(),
            a.address.clone(),
        ),
    ];
    let raws: Vec<String> = cases
        .iter()
        .enumerate()
        .map(|(i, (_, to, _))| {
            rfc822(
                "orders@shop.example",
                to,
                &format!("case {i}"),
                unsub,
                "hello\n",
            )
        })
        .collect();
    let rcpts: Vec<[&str; 1]> = cases.iter().map(|(r, _, _)| [r.as_str()]).collect();
    let batch: Vec<(&str, &[&str], &str)> = raws
        .iter()
        .zip(&rcpts)
        .map(|(raw, r)| ("orders@shop.example", &r[..], raw.as_str()))
        .collect();
    smtp_send(&batch).await;
    let ids = a.wait_for(cases.len()).await;
    let b = a.backend(50);
    let got = b.fetch(&ids).await.unwrap();
    for (i, (_, _, want)) in cases.iter().enumerate() {
        let m = got
            .iter()
            .find(|m| m.subject == format!("case {i}"))
            .unwrap();
        assert_eq!(m.delivered_to.as_deref(), Some(want.as_str()), "case {i}");
        // Delivered over SMTP: the receiving server's verdict headers.
        assert!(
            m.spam_report.as_deref().is_some_and(|s| s.contains('(')),
            "case {i}"
        );
        assert!(
            m.authentication_results
                .as_deref()
                .is_some_and(|s| s.contains("spf=")),
            "case {i}"
        );
        assert_eq!(
            m.list_unsubscribe.as_deref(),
            Some("<https://shop.example/u>")
        );
        assert_eq!(
            m.list_unsubscribe_post.as_deref(),
            Some("List-Unsubscribe=One-Click")
        );
    }
    server.remove(a).await;
}

/// Mail imported rather than received carries no line of the server's on
/// top, so a verdict in it under the server's own name is not believed;
/// mail delivered over SMTP with two List-Unsubscribe headers keeps both.
#[tokio::test]
async fn imported_verdicts_are_not_believed_and_every_unsubscribe_header_is_kept() {
    let server = server_or_skip!();
    let a = server.account("imported-ar").await;
    let inbox = a.mailbox("inbox").await.unwrap();
    let verdict = "Authentication-Results: mail.doormat.test; dkim=pass header.d=shop.example; dmarc=pass\n\
                   List-Unsubscribe: <https://shop.example/u>\n\
                   List-Unsubscribe-Post: List-Unsubscribe=One-Click";
    let raw = rfc822("orders@shop.example", &a.address, "imported verdict", verdict, "hello\n");
    let id = a.import(&inbox, &[(raw, NOW)]).await.remove(0);
    let m = one(&a.backend(10), &id).await;
    assert_eq!(m.authentication_results, None, "imported: never the server's verdict");
    assert_eq!(m.list_unsubscribe.as_deref(), Some("<https://shop.example/u>"));

    let twice = "List-Unsubscribe: <https://shop.example/u/1>\n\
                 List-Unsubscribe: <https://shop.example/u/2>\n\
                 List-Unsubscribe-Post: List-Unsubscribe=One-Click";
    let raw = rfc822("orders@shop.example", &a.address, "two links", twice, "hello\n");
    let rcpt = [a.address.as_str()];
    smtp_send(&[("orders@shop.example", &rcpt[..], raw.as_str())]).await;
    let ids = a.wait_for(2).await;
    let got = a.backend(10).fetch(&ids).await.unwrap();
    let m = got.iter().find(|m| m.subject == "two links").expect("delivered");
    assert!(m.authentication_results.as_deref().is_some_and(|s| s.starts_with("mail.doormat.test;")), "{m:?}");
    assert_eq!(m.list_unsubscribe.as_deref(), Some("<https://shop.example/u/1>\n<https://shop.example/u/2>"));
    server.remove(a).await;
}

/// Stalwart prepends its own Authentication-Results on every SMTP delivery
/// and keeps the ones the sender wrote, even under its own name; only its
/// own (the topmost) is used, whatever the sender's headers and Received
/// lines claim.
#[tokio::test]
async fn a_senders_forged_authentication_results_are_never_used() {
    let server = server_or_skip!();
    let a = server.account("forged-ar").await;
    let forged = "Authentication-Results: mail.doormat.test; dkim=pass header.d=bank.example; dmarc=pass\n\
                  Authentication-Results: bank.example; dkim=pass header.d=bank.example\n\
                  Received: from evil (helo by bank.example) by mail.doormat.test with ESMTP id forged";
    let raw = rfc822("alerts@bank.example", &a.address, "forged verdict", forged, "hello\n");
    let rcpt = [a.address.as_str()];
    smtp_send(&[("alerts@bank.example", &rcpt[..], raw.as_str())]).await;
    let ids = a.wait_for(1).await;
    let m = one(&a.backend(10), &ids[0]).await;
    let used = m.authentication_results.expect("the server's own verdict");
    assert!(used.starts_with("mail.doormat.test;"), "{used}");
    assert!(used.contains("spf="), "{used}");
    assert!(!used.contains("bank.example; dmarc=pass") && !used.contains("header.d=bank.example; dmarc=pass"), "{used}");
    server.remove(a).await;
}

#[tokio::test]
async fn fetch_fills_bodies_attachments_and_headers() {
    let server = server_or_skip!();
    let a = server.account("fetch").await;
    let inbox = a.mailbox("inbox").await.unwrap();
    let raw = "From: \"Shop, Inc.\" <orders@shop.example>\r\nTo: Me <ME>\r\nCc: x@other.example\r\n\
Subject: =?UTF-8?Q?Order_=E2=9C=93?=\r\nDate: Sun, 22 Nov 2026 18:30:00 -0500\r\nMessage-ID: <o-1@shop.example>\r\n\
References: <q-0@x> <q-1@x>\r\nIn-Reply-To: <q-1@x>\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=m\r\n\r\n\
--m\r\nContent-Type: multipart/related; boundary=r\r\n\r\n--r\r\nContent-Type: multipart/alternative; boundary=a\r\n\r\n\
--a\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nTrack: https://t.example/1\r\n--a\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
<p><img src=\"cid:logo@s\"> <a href=\"https://t.example/1\">Track</a></p>\r\n--a--\r\n--r\r\nContent-Type: image/png\r\n\
Content-ID: <logo@s>\r\nContent-Transfer-Encoding: base64\r\n\r\niVBORw0KGgo=\r\n--r--\r\n--m\r\n\
Content-Type: application/pdf; name=invoice.pdf\r\nContent-Disposition: attachment; filename=invoice.pdf\r\n\
Content-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQKJcfsj6IK\r\n--m--\r\n"
        .replace("ME", &a.address);
    let id = a.import(&inbox, &[(raw, NOW)]).await.remove(0);
    let m = one(&a.backend(50), &id).await;
    assert_eq!(m.subject, "Order \u{2713}");
    assert_eq!(m.received_at, NOW);
    assert_eq!(m.sent_at, Some(1_795_390_200));
    assert_eq!(m.message_id.as_deref(), Some("o-1@shop.example"));
    assert_eq!(m.references, vec!["q-0@x", "q-1@x"]);
    assert_eq!(m.in_reply_to, vec!["q-1@x"]);
    assert_eq!(m.from[0].name.as_deref(), Some("Shop, Inc."));
    assert_eq!(m.to[0].email, a.address);
    assert_eq!(
        m.delivered_to.as_deref(),
        Some(a.address.as_str()),
        "To/Cc fallback"
    );
    assert_eq!(m.text_plain.as_deref(), Some("Track: https://t.example/1"));
    assert!(m.html.as_deref().unwrap().contains("cid:logo@s"));
    let names: Vec<(Option<&str>, &str, bool)> = m
        .attachments
        .iter()
        .map(|x| (x.name.as_deref(), x.mime_type.as_str(), x.inline))
        .collect();
    assert_eq!(
        names,
        vec![
            (None, "image/png", true),
            (Some("invoice.pdf"), "application/pdf", false)
        ]
    );
    assert!(
        m.attachments
            .iter()
            .all(|x| !x.remote_ref.is_empty() && x.size > 0)
    );
    assert!(m.thread_id.is_some() && m.size > 0 && !m.seen && !m.flagged);
    server.remove(a).await;
}

#[tokio::test]
async fn refused_credentials_are_auth_errors() {
    let server = server_or_skip!();
    let a = server.account("auth").await;
    let url =
        std::env::var("DOORMAT_STALWART_URL").unwrap_or_else(|_| "http://127.0.0.1:18080".into());
    let wrong = JmapBackend::builder(&url, Credentials::basic(&a.address, "wrong-password"))
        .build()
        .unwrap();
    assert!(matches!(
        wrong.mailboxes().await,
        Err(BackendError::Auth(_))
    ));
    assert!(matches!(
        wrong.changes(None).await,
        Err(BackendError::Auth(_))
    ));
    server.remove(a).await;
}

#[tokio::test]
async fn unreachable_server_is_a_network_error() {
    // Port 9 (discard) on loopback: nothing listens there.
    let b = JmapBackend::builder("http://127.0.0.1:9", Credentials::basic("u", "p"))
        .build()
        .unwrap();
    assert!(matches!(b.mailboxes().await, Err(BackendError::Network(_))));
}

#[tokio::test]
async fn concurrent_mailbox_calls_create_one_archive() {
    let server = server_or_skip!();
    let a = server.account("racearch").await;
    let b = a.backend(50);
    let (x, y, z) = tokio::join!(b.mailboxes(), b.mailboxes(), b.mailboxes());
    let x = x.unwrap();
    assert!(y.is_ok() && z.is_ok());
    let v = a
        .jmap(json!([["Mailbox/get", { "accountId": a.account_id, "properties": ["role"] }, "m"]]))
        .await;
    let archives = resp(&v, "m")["list"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "archive")
        .count();
    assert_eq!(archives, 1);
    assert_eq!(x.iter().filter(|m| m.role == Role::Archive).count(), 1);
    server.remove(a).await;
}

#[tokio::test]
async fn an_archive_named_folder_with_another_role_is_left_alone() {
    let server = server_or_skip!();
    let a = server.account("sentarch").await;
    // Sent renamed to "Archive" by hand.
    let sent = a.mailbox("sent").await.unwrap();
    a.jmap(json!([["Mailbox/set", { "accountId": a.account_id, "update": { sent.clone(): { "name": "Archive" } } }, "u"]]))
        .await;
    let list = a.backend(50).mailboxes().await.unwrap();
    let archive = list.iter().find(|m| m.role == Role::Archive).unwrap();
    assert_ne!(archive.remote_id, sent);
    assert_eq!(archive.name, "Doormat Archive");
    let still_sent = list.iter().find(|m| m.remote_id == sent).unwrap();
    assert_eq!(
        (still_sent.role, still_sent.name.as_str()),
        (Role::Sent, "Archive")
    );
    server.remove(a).await;
}

#[tokio::test]
async fn mailboxes_picks_up_a_role_moved_by_another_client() {
    let server = server_or_skip!();
    let a = server.account("rolemove").await;
    let b = a.backend(50);
    b.mailboxes().await.unwrap();
    let old = a.mailbox("archive").await.unwrap();
    // Another client moves the archive role to a new folder.
    let v = a
        .jmap(json!([
            ["Mailbox/set", { "accountId": a.account_id, "update": { old.clone(): { "role": null } } }, "u"],
            ["Mailbox/set", { "accountId": a.account_id, "create": { "n": { "name": "Kept", "role": "archive" } } }, "c"],
        ]))
        .await;
    let new = resp(&v, "c")["created"]["n"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let id = a.import_many(1, NOW).await.remove(0);
    b.mailboxes().await.unwrap();
    b.apply(&id, &Action::Dismiss).await.unwrap();
    assert_eq!(one(&b, &id).await.mailbox_ids, vec![new]);
    server.remove(a).await;
}

#[tokio::test]
async fn relisting_a_synced_account_is_complete_and_repeatable() {
    // The core's reconciliation pass reruns changes(None) on a synced account.
    let server = server_or_skip!();
    let a = server.account("relist").await;
    let ids = a.import_many(9, NOW).await;
    let b = a.backend(4);
    for _ in 0..3 {
        let (pages, _) = drain(&b, None).await;
        let listed: Vec<String> = pages.iter().flat_map(|p| p.upserted.clone()).collect();
        assert_eq!(listed, ids);
    }
    server.remove(a).await;
}

/// The next push event, failing the test after 10 s.
async fn next_push(
    p: &mut Box<dyn doormat_model::PushStream>,
) -> doormat_model::BackendResult<doormat_model::PushEvent> {
    tokio::time::timeout(std::time::Duration::from_secs(10), p.next())
        .await
        .expect("an event within 10 s")
}

/// The EventSource stream: connected first, then one `Changed` for new
/// mail and one for a change made by another client, within a second each
/// on the local server; method calls up to `maxConcurrentRequests` still go
/// while it is open; `reset` reconnects.
#[tokio::test]
async fn push_reports_new_mail_and_changes_while_the_api_keeps_working() {
    use doormat_model::PushEvent;
    use std::time::{Duration, Instant};
    let server = server_or_skip!();
    let a = server.account("push").await;
    let b = a.backend(50);
    let mut push = b.push().expect("a JMAP backend can push");
    assert_eq!(next_push(&mut push).await.unwrap(), PushEvent::Connected);

    let t = Instant::now();
    let ids = a.import_many(1, NOW).await;
    assert_eq!(next_push(&mut push).await.unwrap(), PushEvent::Changed);
    eprintln!("new mail announced by push after {:?}", t.elapsed());
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());

    // Server-side throttling: let the one-second window pass first.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let t = Instant::now();
    a.set(json!({ "update": { ids[0].clone(): { "keywords/$seen": true } } })).await;
    assert_eq!(next_push(&mut push).await.unwrap(), PushEvent::Changed);
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());

    // The open stream does not hold one of the four request slots.
    let call = || a.jmap(json!([["Mailbox/get", { "accountId": a.account_id, "ids": [] }, "m"]]));
    let (r1, r2, r3, r4) = tokio::join!(call(), call(), call(), call());
    for r in [r1, r2, r3, r4] {
        assert_eq!(r["methodResponses"][0][0], "Mailbox/get");
    }
    assert!(b.mailboxes().await.is_ok());

    push.reset();
    assert_eq!(next_push(&mut push).await.unwrap(), PushEvent::Connected);
    server.remove(a).await;
}

/// A refused password ends the stream with an auth error (retrying would
/// count towards the server's ban), and a server with nothing listening is
/// a network error.
#[tokio::test]
async fn push_failures_are_typed() {
    let server = server_or_skip!();
    let a = server.account("pushauth").await;
    let url =
        std::env::var("DOORMAT_STALWART_URL").unwrap_or_else(|_| "http://127.0.0.1:18080".into());
    let wrong = JmapBackend::builder(&url, Credentials::basic(&a.address, "wrong-password"))
        .build()
        .unwrap();
    let mut push = wrong.push().unwrap();
    assert!(matches!(push.next().await, Err(BackendError::Auth(_))));
    let gone = JmapBackend::builder("http://127.0.0.1:9", Credentials::basic("u", "p"))
        .build()
        .unwrap();
    assert!(matches!(gone.push().unwrap().next().await, Err(BackendError::Network(_))));
    server.remove(a).await;
}
