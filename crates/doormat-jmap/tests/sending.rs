//! Sending, finding sent mail, identities and downloads against the local
//! Stalwart 0.16 from `dev/stalwart/`. Each test skips with a message when
//! that server is not running. Every message goes to the test's own domain,
//! which the server delivers locally: nothing leaves the machine.

mod support;

use std::time::Duration;

use doormat_jmap::JmapBackend;
use doormat_model::{Backend, BackendError, FetchedMessage, Outgoing};
use serde_json::json;
use support::{ALIAS, Account, resp, smtp_send};

static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn message_id(hint: &str) -> String {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_micros();
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{hint}.{t}.{n}@doormat.test")
}

/// A plain message, or with `file` a multipart/mixed one carrying it.
fn raw(from: &str, to: &str, subject: &str, id: &str, file: Option<(&str, &[u8])>) -> Vec<u8> {
    let mut m = format!(
        "From: Tester <{from}>\r\nTo: <{to}>\r\nSubject: {subject}\r\n\
         Date: Tue, 24 Nov 2026 10:00:00 +0000\r\nMessage-ID: <{id}>\r\nMIME-Version: 1.0\r\n"
    );
    match file {
        None => m.push_str("Content-Type: text/plain; charset=utf-8\r\n\r\nHello there.\r\n"),
        Some((name, bytes)) => {
            m.push_str("Content-Type: multipart/mixed; boundary=\"b0und\"\r\n\r\n--b0und\r\n");
            m.push_str("Content-Type: text/plain; charset=utf-8\r\n\r\nFile attached.\r\n--b0und\r\n");
            m.push_str(&format!(
                "Content-Type: application/octet-stream; name=\"{name}\"\r\n\
                 Content-Disposition: attachment; filename=\"{name}\"\r\n\
                 Content-Transfer-Encoding: base64\r\n\r\n"
            ));
            for line in base64(bytes).as_bytes().chunks(76) {
                m.push_str(std::str::from_utf8(line).unwrap());
                m.push_str("\r\n");
            }
            m.push_str("--b0und--\r\n");
        }
    }
    m.into_bytes()
}

fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= c.len() {
                out.push(A[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn outgoing(from: &str, to: &[&str], raw: Vec<u8>, id: &str) -> Outgoing {
    Outgoing {
        raw,
        mail_from: from.into(),
        rcpt_to: to.iter().map(|s| s.to_string()).collect(),
        message_id: id.into(),
        thread_id: None,
    }
}

/// Every message in the account with `Message-ID` `id`, waiting until there
/// are `n` of them (local delivery is queued).
async fn with_id(a: &Account, b: &JmapBackend, id: &str, n: usize) -> Vec<FetchedMessage> {
    for _ in 0..100 {
        let all = b.fetch(&a.all_ids().await).await.unwrap();
        let found: Vec<FetchedMessage> = all
            .into_iter()
            .filter(|m| m.message_id.as_deref() == Some(id))
            .collect();
        if found.len() >= n {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{n} messages with Message-ID {id} did not appear");
}

/// The envelope sender the server used for the submission of `email`.
async fn envelope_from(a: &Account, email: &str) -> String {
    let v = a
        .jmap_submission(json!([
            ["EmailSubmission/query", { "accountId": a.account_id, "filter": { "emailIds": [email] } }, "q"],
            ["EmailSubmission/get", { "accountId": a.account_id,
                "#ids": { "resultOf": "q", "name": "EmailSubmission/query", "path": "/ids" } }, "g"],
        ]))
        .await;
    resp(&v, "g")["list"][0]["envelope"]["mailFrom"]["email"]
        .as_str()
        .unwrap_or_else(|| panic!("no submission for {email}: {v}"))
        .to_owned()
}

/// The ids of the messages in the mailbox with `role`.
async fn in_mailbox(a: &Account, role: &str) -> Vec<String> {
    let mailbox = a.mailbox(role).await.unwrap();
    let v = a
        .jmap(json!([["Email/query", { "accountId": a.account_id, "filter": { "inMailbox": mailbox } }, "q"]]))
        .await;
    resp(&v, "q")["ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i.as_str().unwrap().to_owned())
        .collect()
}

async fn keywords(a: &Account, email: &str) -> serde_json::Value {
    let v = a
        .jmap(json!([["Email/get", { "accountId": a.account_id, "ids": [email], "properties": ["keywords"] }, "g"]]))
        .await;
    resp(&v, "g")["list"][0]["keywords"].clone()
}

/// Imports `raw` into Drafts as a draft, as an attempt that never
/// submitted leaves it; with `submit`, also submits it without filing it,
/// as an attempt cut off between the two would.
async fn leave_in_drafts(a: &Account, raw: &[u8], submit: bool) -> String {
    let drafts = a.mailbox("drafts").await.unwrap();
    let v = a
        .jmap_submission(json!([["Identity/get", { "accountId": a.account_id }, "i"]]))
        .await;
    let identity = resp(&v, "i")["list"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["email"] == a.address.as_str())
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let blob = support::upload(a, raw).await;
    let mut calls = vec![json!(["Email/import", { "accountId": a.account_id, "emails": { "e": {
        "blobId": blob, "mailboxIds": { drafts: true }, "keywords": { "$draft": true, "$seen": true },
    } } }, "e"])];
    if submit {
        calls.push(json!(["EmailSubmission/set", { "accountId": a.account_id, "create": { "s": {
            "identityId": identity, "emailId": "#e",
            "envelope": { "mailFrom": { "email": a.address }, "rcptTo": [{ "email": a.address }] },
        } } }, "s"]));
    }
    let v = a.jmap_submission(json!(calls)).await;
    if submit {
        assert!(resp(&v, "s")["created"]["s"]["id"].is_string(), "{v}");
    }
    resp(&v, "e")["created"]["e"]["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn a_drafts_copy_counts_as_sent_only_with_a_submission() {
    let server = server_or_skip!();
    let a = server.account("drafts").await;
    let b = a.backend(50);

    // Never submitted: not sent, and cleaned up.
    let id = message_id("leftover");
    let left = leave_in_drafts(&a, &raw(&a.address, &a.address, "Leftover", &id, None), false).await;
    assert_eq!(in_mailbox(&a, "drafts").await, vec![left]);
    assert_eq!(b.find_sent(&id).await.unwrap(), None);
    assert!(in_mailbox(&a, "drafts").await.is_empty(), "the leftover is destroyed");
    assert!(a.all_ids().await.is_empty());

    // Submitted but not filed: sent, and moved to Sent.
    let id = message_id("unfiled");
    let copy = leave_in_drafts(&a, &raw(&a.address, &a.address, "Unfiled", &id, None), true).await;
    assert_eq!(b.find_sent(&id).await.unwrap().as_deref(), Some(copy.as_str()));
    assert_eq!(in_mailbox(&a, "sent").await, vec![copy.clone()]);
    assert!(in_mailbox(&a, "drafts").await.is_empty());
    assert_eq!(keywords(&a, &copy).await, json!({ "$seen": true }));
    // Its arrival in the inbox, with the same Message-ID, is left alone.
    let both = with_id(&a, &b, &id, 2).await;
    assert_eq!(both.len(), 2);
    assert_eq!(b.find_sent(&id).await.unwrap().as_deref(), Some(copy.as_str()));
    server.remove(a).await;
}

#[tokio::test]
async fn a_message_sent_to_itself_arrives_and_leaves_a_sent_copy() {
    let server = server_or_skip!();
    let a = server.account("sendself").await;
    let b = a.backend(50);
    let id = message_id("self");
    assert_eq!(b.find_sent(&id).await.unwrap(), None, "nothing sent yet");

    let raw = raw(&a.address, &a.address, "To myself", &id, None);
    let sent = b
        .send(&outgoing(&a.address, &[&a.address], raw, &id))
        .await
        .expect("send");

    let both = with_id(&a, &b, &id, 2).await;
    let sent_box = a.mailbox("sent").await.unwrap();
    let inbox = a.mailbox("inbox").await.unwrap();
    let copy = both.iter().find(|m| m.remote_id == sent).expect("the Sent copy");
    assert_eq!(copy.mailbox_ids, vec![sent_box]);
    assert!(copy.seen, "the Sent copy is $seen");
    // Imported into Drafts and filed in Sent by the submission's
    // onSuccessUpdateEmail: no longer a draft, nothing left in Drafts.
    assert_eq!(keywords(&a, &sent).await, json!({ "$seen": true }));
    assert!(in_mailbox(&a, "drafts").await.is_empty());
    assert_eq!(copy.subject, "To myself");
    assert_eq!(copy.from[0].email, a.address);
    assert_eq!(copy.from[0].name.as_deref(), Some("Tester"));
    let arrival = both.iter().find(|m| m.remote_id != sent).expect("the arrival");
    assert_eq!(arrival.mailbox_ids, vec![inbox]);
    assert!(!arrival.seen);
    assert_eq!(arrival.subject, "To myself");
    assert_eq!(arrival.delivered_to.as_deref(), Some(a.address.as_str()));
    assert_eq!(arrival.text_plain.as_deref().map(str::trim), Some("Hello there."));

    // Found by its Message-ID, with or without brackets; another is not.
    assert_eq!(b.find_sent(&id).await.unwrap().as_deref(), Some(sent.as_str()));
    assert_eq!(
        b.find_sent(&format!("<{id}>")).await.unwrap().as_deref(),
        Some(sent.as_str())
    );
    assert_eq!(b.find_sent(&message_id("other")).await.unwrap(), None);
    assert_eq!(b.find_sent("").await.unwrap(), None);
    server.remove(a).await;
}

#[tokio::test]
async fn sends_from_an_alias_and_from_any_name_on_the_domain() {
    let server = server_or_skip!();
    let a = server.account("sendalias").await;
    let b = a.backend(50);
    let shop = format!("{ALIAS}@{}", a.domain);
    let site = format!("site-7@{}", a.domain);

    // From the alias, to the alias: its own identity and envelope.
    let id1 = message_id("alias");
    let s1 = b
        .send(&outgoing(&shop, &[&shop], raw(&shop, &shop, "From the alias", &id1, None), &id1))
        .await
        .expect("send from the alias");
    // From a name nobody configured: the catch-all receives it, and it
    // goes out with that From and the account's envelope.
    let id2 = message_id("site");
    let s2 = b
        .send(&outgoing(&site, &[&a.address], raw(&site, &a.address, "From a site address", &id2, None), &id2))
        .await
        .expect("send from any name on the domain");

    let first = with_id(&a, &b, &id1, 2).await;
    let arrival = first.iter().find(|m| m.remote_id != s1).unwrap();
    assert_eq!(arrival.from[0].email, shop);
    assert_eq!(arrival.delivered_to.as_deref(), Some(shop.as_str()));
    assert_eq!(envelope_from(&a, &s1).await, shop);

    let second = with_id(&a, &b, &id2, 2).await;
    let arrival = second.iter().find(|m| m.remote_id != s2).unwrap();
    assert_eq!(arrival.from[0].email, site, "the From header is as written");
    assert_eq!(arrival.delivered_to.as_deref(), Some(a.address.as_str()));
    assert_eq!(envelope_from(&a, &s2).await, a.address);
    assert_eq!(b.find_sent(&id2).await.unwrap().as_deref(), Some(s2.as_str()));
    server.remove(a).await;
}

#[tokio::test]
async fn a_wildcard_identity_is_tried_and_falls_back() {
    let server = server_or_skip!();
    let a = server.account("sendwild").await;
    server.add_alias(&a, "*").await;
    let b = a.backend(50);
    let wildcard = format!("*@{}", a.domain);
    let listed = b.identities().await.unwrap();
    assert!(listed.iter().any(|i| i.address.email == wildcard), "{listed:?}");

    // Stalwart refuses the wildcard identity with any concrete envelope
    // (forbiddenFrom); the send goes again from the account's identity.
    let any = format!("any-9@{}", a.domain);
    let id = message_id("wild");
    let sent = b
        .send(&outgoing(&any, &[&a.address], raw(&any, &a.address, "Wildcard", &id, None), &id))
        .await
        .expect("send through the wildcard's fallback");
    let both = with_id(&a, &b, &id, 2).await;
    assert!(both.iter().any(|m| m.remote_id != sent && m.from[0].email == any));
    assert_eq!(envelope_from(&a, &sent).await, a.address);
    // The fallback's submission filed it in Sent too.
    assert_eq!(in_mailbox(&a, "sent").await, vec![sent.clone()]);
    assert!(in_mailbox(&a, "drafts").await.is_empty());
    server.remove(a).await;
}

#[tokio::test]
async fn a_refused_recipient_is_refused_and_leaves_no_copy() {
    let server = server_or_skip!();
    let a = server.account("sendrefused").await;
    server.set_catch_all(&a, None).await;
    let b = a.backend(50);
    let nobody = format!("nobody@{}", a.domain);
    let id = message_id("refused");
    let err = b
        .send(&outgoing(&a.address, &[&nobody], raw(&a.address, &nobody, "Nobody", &id, None), &id))
        .await
        .unwrap_err();
    assert!(
        matches!(&err, BackendError::Refused(m) if m.contains("550")),
        "{err:?}"
    );
    assert!(a.all_ids().await.is_empty(), "the copy was destroyed, in Drafts or Sent");
    assert_eq!(b.find_sent(&id).await.unwrap(), None);

    // No recipients at all: refused before anything is uploaded.
    let mut none = outgoing(&a.address, &[], raw(&a.address, &a.address, "x", &id, None), &id);
    none.rcpt_to.clear();
    assert!(matches!(b.send(&none).await, Err(BackendError::Refused(_))));
    server.remove(a).await;
}

#[tokio::test]
async fn a_sent_file_downloads_byte_for_byte() {
    let server = server_or_skip!();
    let a = server.account("download").await;
    let b = a.backend(50);
    // Every byte value, several times over, and an odd length.
    let bytes: Vec<u8> = (0..70_001u32).map(|i| (i * 7 % 256) as u8).collect();
    let id = message_id("file");
    let raw = raw(&a.address, &a.address, "A file", &id, Some(("data.bin", &bytes)));
    let sent = b
        .send(&outgoing(&a.address, &[&a.address], raw, &id))
        .await
        .unwrap();
    let both = with_id(&a, &b, &id, 2).await;
    let arrival = both.iter().find(|m| m.remote_id != sent).unwrap();
    let file = &arrival.attachments[0];
    assert_eq!(file.name.as_deref(), Some("data.bin"));
    let got = b.download(&arrival.remote_id, &file.remote_ref).await.unwrap();
    assert_eq!(got.len(), bytes.len());
    assert!(got == bytes, "the bytes differ");

    // Bounded: a smaller limit refuses the same file.
    let small = JmapBackend::builder(
        std::env::var("DOORMAT_STALWART_URL").unwrap_or_else(|_| "http://127.0.0.1:18080".into()),
        doormat_jmap::Credentials::basic(&a.address, &a.password),
    )
    .max_download(1000)
    .build()
    .unwrap();
    assert!(matches!(
        small.download(&arrival.remote_id, &file.remote_ref).await,
        Err(BackendError::Refused(_))
    ));
    // A blob that does not exist.
    assert!(matches!(
        b.download(&arrival.remote_id, "zzzzzzzzzzzzzzzzzzzz").await,
        Err(BackendError::NotFound(_) | BackendError::Protocol(_))
    ));
    server.remove(a).await;
}

#[tokio::test]
async fn identities_list_the_address_and_its_alias() {
    let server = server_or_skip!();
    let a = server.account("identities").await;
    let b = a.backend(50);
    let list = b.identities().await.unwrap();
    let mut emails: Vec<&str> = list.iter().map(|i| i.address.email.as_str()).collect();
    emails.sort();
    let shop = format!("{ALIAS}@{}", a.domain);
    let mut want = vec![a.address.as_str(), shop.as_str()];
    want.sort();
    assert_eq!(emails, want);
    assert!(list.iter().all(|i| i.remote_id.is_some()));
    // Stalwart names them after the account's address: no display name.
    assert!(list.iter().all(|i| i.address.name.is_none()), "{list:?}");
    server.remove(a).await;
}

#[tokio::test]
async fn delivered_mail_brings_its_spam_score_and_dkim_signatures() {
    let server = server_or_skip!();
    let a = server.account("headers").await;
    let raw = support::rfc822(
        "news@letters.example",
        &a.address,
        "Signed twice",
        "DKIM-Signature: v=1; a=rsa-sha256; d=letters.example; s=s1;\n h=From:List-Unsubscribe:List-Unsubscribe-Post; b=AAAA\n\
         DKIM-Signature: v=1; a=rsa-sha256; d=esp.example; s=s2; h=From; b=BBBB",
        "hello\n",
    );
    smtp_send(&[("news@letters.example", &[a.address.as_str()], raw.as_str())]).await;
    let ids = a.wait_for(1).await;
    let m = a.backend(50).fetch(&ids).await.unwrap().remove(0);
    assert!(
        m.spam_score.as_deref().is_some_and(|s| s.contains("score=")),
        "{:?}",
        m.spam_score
    );
    assert_eq!(m.dkim_signatures.len(), 2, "{:?}", m.dkim_signatures);
    assert!(m.dkim_signatures[0].contains("d=letters.example"));
    assert!(m.dkim_signatures[0].contains("List-Unsubscribe-Post"), "unfolded whole");
    assert!(m.dkim_signatures[1].contains("d=esp.example"));
    server.remove(a).await;
}
