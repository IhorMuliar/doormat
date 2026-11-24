//! Sending, finding sent mail, downloading files, send-as addresses and the
//! junk headers, against the in-process fake Gmail API (tests/fake). No
//! Google account is involved.

mod fake;

use std::collections::HashMap;
use std::time::Duration;

use doormat_gmail::{GmailBackend, GoogleClient, MAX_SEND};
use doormat_model::{Backend, BackendError, Outgoing};
use fake::{Fake, Lose, Scripted, simple};
use serde_json::json;

const ME: &str = "me@gmail.com";

fn builder(f: &Fake) -> doormat_gmail::GmailBuilder {
    GmailBackend::builder(GoogleClient::from_google_json(&f.client_json()).unwrap(), "rt-initial")
        .api_base(&f.url)
        .units_per_minute(10_000_000)
        .backoff(Duration::from_millis(20))
}

fn backend(f: &Fake) -> GmailBackend {
    builder(f).build().unwrap()
}

fn outgoing(message_id: &str, thread: Option<&str>) -> Outgoing {
    let raw = format!(
        "From: Me <me@gmail.com>\r\nTo: friend@else.example\r\nSubject: Re: Lunch\r\nMessage-ID: <{message_id}>\r\n\
         MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nSee you at one.\r\n\
         --doormat_upload_00000000\r\n"
    );
    Outgoing {
        raw: raw.into_bytes(),
        mail_from: ME.into(),
        rcpt_to: vec!["friend@else.example".into()],
        message_id: message_id.into(),
        thread_id: thread.map(str::to_owned),
    }
}

const SEND: &str = "POST /upload/gmail/v1/users/me/messages/send";

fn scripted(path: &str, status: u16, body: serde_json::Value) -> Scripted {
    Scripted {
        path: path.into(),
        status,
        retry_after: None,
        body,
    }
}

#[tokio::test]
async fn new_mail_is_a_simple_upload_of_the_raw_message_filed_under_sent() {
    let f = Fake::start(ME);
    let b = backend(&f);
    let m = outgoing("a1@gmail.com", None);
    let id = b.send(&m).await.unwrap();
    let s = f.state();
    assert_eq!(s.uploads.len(), 1);
    assert_eq!(s.uploads[0].upload_type, "media");
    assert_eq!(s.uploads[0].metadata, None);
    assert_eq!(s.uploads[0].raw, m.raw, "the bytes go as they are, not as base64 JSON");
    assert_eq!(s.uploads[0].id, id);
    assert_eq!(s.labels_of(&id), vec!["SENT"]);
    assert_eq!(s.calls.iter().filter(|c| c.starts_with(SEND)).collect::<Vec<_>>(), [&format!("{SEND}?uploadType=media")]);
}

#[tokio::test]
async fn a_reply_is_a_multipart_upload_that_names_its_thread() {
    let f = Fake::start(ME);
    f.state().add(simple("m001", 1_800_000_000_000, &["INBOX"], "Lunch"));
    let b = backend(&f);
    // The message itself contains the first boundary the backend would
    // try; it must pick another.
    let m = outgoing("a2@gmail.com", Some("tm001"));
    let id = b.send(&m).await.unwrap();
    let s = f.state();
    assert_eq!(s.uploads[0].upload_type, "multipart");
    assert_eq!(s.uploads[0].metadata, Some(json!({"threadId": "tm001"})));
    assert_eq!(s.uploads[0].raw, m.raw);
    assert_eq!(s.message(&id).unwrap().thread_id, "tm001");
    assert_eq!(s.calls.iter().filter(|c| c.starts_with(SEND)).collect::<Vec<_>>(), [&format!("{SEND}?uploadType=multipart")]);
}

#[tokio::test]
async fn find_sent_looks_for_the_message_id_among_sent_mail_only() {
    let f = Fake::start(ME);
    let b = backend(&f);
    let id = b.send(&outgoing("a3@gmail.com", None)).await.unwrap();
    // A received copy with the same Message-ID is not "sent".
    let mut echo = simple("m002", 1_800_000_000_000, &["INBOX"], "Echo");
    echo.payload["headers"][3]["value"] = json!("<echo@gmail.com>");
    f.state().add(echo);
    assert_eq!(b.find_sent("a3@gmail.com").await.unwrap().as_deref(), Some(id.as_str()));
    assert_eq!(b.find_sent("<a3@gmail.com>").await.unwrap().as_deref(), Some(id.as_str()));
    assert_eq!(b.find_sent("echo@gmail.com").await.unwrap(), None);
    assert_eq!(b.find_sent("never@gmail.com").await.unwrap(), None);
    // Erased after sending: still sent.
    f.state().modify(&id, &["TRASH"], &[]);
    assert_eq!(b.find_sent("a3@gmail.com").await.unwrap().as_deref(), Some(id.as_str()));
    let call = f.state().calls.iter().find(|c| c.contains("rfc822msgid")).cloned().unwrap();
    assert!(call.starts_with("GET /gmail/v1/users/me/messages?q=rfc822msgid%3Aa3%40gmail.com&labelIds=SENT&includeSpamTrash=true"), "{call}");
    // A Message-ID a search could not match exactly is an error, never
    // "not sent", and makes no request.
    let before = f.state().calls.len();
    for bad in ["", "a b@x", "a\"b@x", "<>"] {
        assert!(matches!(b.find_sent(bad).await, Err(BackendError::Refused(_))), "{bad:?}");
    }
    assert_eq!(f.state().calls.len(), before);
}

#[tokio::test]
async fn find_sent_failing_is_an_error_not_nothing_found() {
    let f = Fake::start(ME);
    let b = backend(&f);
    f.state().scripted.push_back(scripted("/messages", 400, json!({"error": {"code": 400, "message": "Invalid query"}})));
    assert!(b.find_sent("a@gmail.com").await.is_err());
}

#[tokio::test]
async fn a_lost_answer_is_an_unknown_outcome_and_find_sent_then_finds_the_message() {
    let f = Fake::start(ME);
    let b = backend(&f);
    f.state().lose.push_back(("/messages/send".into(), Lose::Drop));
    let e = b.send(&outgoing("a4@gmail.com", None)).await.unwrap_err();
    assert!(matches!(e, BackendError::Network(_)), "{e:?}");
    assert_eq!(f.state().uploads.len(), 1, "sent once, never repeated");
    assert_eq!(f.count(SEND), 1);
    let found = b.find_sent("a4@gmail.com").await.unwrap();
    assert_eq!(found.as_deref(), Some(f.state().uploads[0].id.as_str()));
}

#[tokio::test]
async fn a_send_that_times_out_is_an_unknown_outcome() {
    let f = Fake::start(ME);
    let b = builder(&f).transfer_timeout(Duration::from_millis(300)).build().unwrap();
    f.state().lose.push_back(("/messages/send".into(), Lose::Stall(Duration::from_secs(3))));
    let e = b.send(&outgoing("a5@gmail.com", Some("t1"))).await.unwrap_err();
    assert!(matches!(e, BackendError::Network(_)), "{e:?}");
    assert_eq!(f.count(SEND), 1);
}

#[tokio::test]
async fn a_server_error_is_an_unknown_outcome_and_is_never_repeated() {
    for status in [500, 502, 503] {
        let f = Fake::start(ME);
        let b = backend(&f);
        f.state().scripted.push_back(scripted("/messages/send", status, json!({"error": {"code": status, "message": "Backend Error"}})));
        let e = b.send(&outgoing("a6@gmail.com", None)).await.unwrap_err();
        assert!(matches!(e, BackendError::Network(_)), "{status}: {e:?}");
        assert_eq!(f.count(SEND), 1, "{status}");
    }
}

#[tokio::test]
async fn an_answer_that_cannot_be_read_is_an_unknown_outcome() {
    let f = Fake::start(ME);
    let b = backend(&f);
    f.state().scripted.push_back(scripted("/messages/send", 200, json!({"threadId": "t9"})));
    assert!(matches!(b.send(&outgoing("a7@gmail.com", None)).await, Err(BackendError::Protocol(_))));
    f.state().scripted.push_back(scripted("/messages/send", 200, json!("not a message")));
    assert!(matches!(b.send(&outgoing("a7@gmail.com", None)).await, Err(BackendError::Protocol(_))));
}

#[tokio::test]
async fn refusals_say_nothing_was_sent() {
    let f = Fake::start(ME);
    let b = backend(&f);
    // The fake refuses a message without recipients, as Gmail does.
    let mut no_to = outgoing("a8@gmail.com", None);
    no_to.raw = b"From: me@gmail.com\r\nSubject: x\r\n\r\nhi\r\n".to_vec();
    assert!(matches!(b.send(&no_to).await, Err(BackendError::Refused(m)) if m.contains("Recipient address required")));
    for status in [400, 403, 404, 413] {
        f.state().scripted.push_back(scripted("/messages/send", status, json!({"error": {"code": status, "message": "no", "errors": [{"reason": "invalidArgument"}]}})));
        let e = b.send(&outgoing("a8@gmail.com", None)).await.unwrap_err();
        assert!(matches!(e, BackendError::Refused(_)), "{status}: {e:?}");
    }
    assert!(f.state().uploads.is_empty());
    // Too large or empty: refused before any request.
    let calls = f.count(SEND);
    let mut big = outgoing("a9@gmail.com", None);
    big.raw.resize(MAX_SEND + 1, b'x');
    assert!(matches!(b.send(&big).await, Err(BackendError::Refused(_))));
    big.raw.clear();
    assert!(matches!(b.send(&big).await, Err(BackendError::Refused(_))));
    assert_eq!(f.count(SEND), calls);
}

#[tokio::test]
async fn a_failure_before_the_request_was_written_is_not_sent() {
    // The access token cannot be refreshed: the token endpoint fails.
    let f = Fake::start(ME);
    let b = backend(&f);
    f.state().scripted.push_back(scripted("/token", 503, json!({"error": "temporarily_unavailable"})));
    let e = b.send(&outgoing("n1@gmail.com", None)).await.unwrap_err();
    assert!(matches!(e, BackendError::NotSent(_)), "{e:?}");
    assert_eq!(f.count(SEND), 0);
    // A refused sign-in still says so.
    let f = Fake::start(ME);
    f.state().refresh_tokens.clear();
    let e = backend(&f).send(&outgoing("n2@gmail.com", None)).await.unwrap_err();
    assert!(matches!(e, BackendError::Auth(_)), "{e:?}");
    // No connection to the API: refused at connect, nothing written.
    let f = Fake::start(ME);
    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap()
    };
    let b = builder(&f).api_base(format!("http://{closed}/")).build().unwrap();
    let e = b.send(&outgoing("n3@gmail.com", None)).await.unwrap_err();
    assert!(matches!(e, BackendError::NotSent(_)), "{e:?}");
    // A connection lost after the request went out stays unknown.
    let f = Fake::start(ME);
    f.state().lose.push_back(("/messages/send".into(), Lose::Drop));
    let e = backend(&f).send(&outgoing("n4@gmail.com", None)).await.unwrap_err();
    assert!(matches!(e, BackendError::Network(_)), "{e:?}");
}

#[tokio::test]
async fn answers_that_say_it_was_not_carried_out_are_retried_and_it_goes_once() {
    let f = Fake::start(ME);
    let b = backend(&f);
    // An expired access token: 401, refresh, once more.
    b.send(&outgoing("b1@gmail.com", None)).await.unwrap();
    f.state().expire_access_tokens();
    b.send(&outgoing("b2@gmail.com", None)).await.unwrap();
    // A rate refusal: waited out, then sent.
    f.state().scripted.push_back(Scripted {
        path: "/messages/send".into(),
        status: 429,
        retry_after: Some(0),
        body: json!({"error": {"code": 429, "message": "Too many requests"}}),
    });
    b.send(&outgoing("b3@gmail.com", None)).await.unwrap();
    let s = f.state();
    let ids: Vec<String> = s.uploads.iter().map(|u| String::from_utf8_lossy(&u.raw).into_owned()).collect();
    assert_eq!(s.uploads.len(), 3, "each message exactly once");
    assert!(ids[1].contains("<b2@gmail.com>") && ids[2].contains("<b3@gmail.com>"));
    assert_eq!(s.calls.iter().filter(|c| c.starts_with(SEND)).count(), 5);
}

#[tokio::test]
async fn identities_are_the_primary_and_accepted_aliases() {
    let f = Fake::start(ME);
    {
        let mut s = f.state();
        s.send_as[0]["displayName"] = json!("  ");
        s.send_as.push(json!({"sendAsEmail": "desk@shop.example", "displayName": "Shop desk", "isPrimary": false,
                              "verificationStatus": "accepted", "treatAsAlias": true}));
        s.send_as.push(json!({"sendAsEmail": "pending@shop.example", "displayName": "Later", "isPrimary": false,
                              "verificationStatus": "pending"}));
        s.send_as.push(json!({"sendAsEmail": "odd@shop.example", "isPrimary": false}));
    }
    let b = backend(&f);
    let ids = b.identities().await.unwrap();
    let got: Vec<(Option<&str>, &str, Option<&str>)> = ids
        .iter()
        .map(|i| (i.address.name.as_deref(), i.address.email.as_str(), i.remote_id.as_deref()))
        .collect();
    assert_eq!(
        got,
        [(None, ME, Some(ME)), (Some("Shop desk"), "desk@shop.example", Some("desk@shop.example"))]
    );
    assert_eq!(f.count("GET /gmail/v1/users/me/settings/sendAs"), 1);
}

/// The nested fixture's image: as many bytes as its part states (2048).
fn logo() -> Vec<u8> {
    let mut b = vec![0x89, b'P', b'N', b'G'];
    b.resize(2048, 0);
    b
}

/// The nested fixture, with the bytes of its files.
fn nested(f: &Fake) -> String {
    let v: serde_json::Value = serde_json::from_str(include_str!("fixtures/message-nested.json")).unwrap();
    let id = v["id"].as_str().unwrap().to_owned();
    let mut attachments = HashMap::new();
    attachments.insert("ANGjdJ8pdf".to_owned(), (0..15_000u32).map(|i| (i % 251) as u8).collect::<Vec<u8>>());
    attachments.insert("ANGjdJ8logo".to_owned(), logo());
    attachments.insert("ANGjdJ8html".to_owned(), include_bytes!("fixtures/html-body.bin").to_vec());
    f.state().add(fake::Msg {
        id: id.clone(),
        thread_id: v["threadId"].as_str().unwrap().into(),
        labels: v["labelIds"].as_array().unwrap().iter().map(|l| l.as_str().unwrap().to_owned()).collect(),
        internal_date: v["internalDate"].as_str().unwrap().parse().unwrap(),
        payload: v["payload"].clone(),
        size: v["sizeEstimate"].as_u64().unwrap(),
        attachments,
    });
    id
}

#[tokio::test]
async fn a_file_downloads_by_its_attachment_id() {
    let f = Fake::start(ME);
    let id = nested(&f);
    let b = backend(&f);
    let pdf = b.download(&id, "1:ANGjdJ8pdf").await.unwrap();
    assert_eq!(pdf, f.state().message(&id).unwrap().attachments["ANGjdJ8pdf"]);
    assert_eq!(b.download(&id, "0.1.1:ANGjdJ8logo").await.unwrap(), logo());
    assert_eq!(f.count(&format!("GET /gmail/v1/users/me/messages/{id}?")), 0, "no message read needed");
}

#[tokio::test]
async fn a_changed_attachment_id_is_found_again_by_the_part_id() {
    let f = Fake::start(ME);
    let id = nested(&f);
    let b = backend(&f);
    let want = f.state().message(&id).unwrap().attachments["ANGjdJ8pdf"].clone();
    f.state().rotate_attachment_id(&id, "ANGjdJ8pdf", "ANGjdJ8pdfNEW");
    assert_eq!(b.download(&id, "1:ANGjdJ8pdf").await.unwrap(), want);
    let ends = |tail: &str| f.state().calls.iter().filter(|c| c.ends_with(tail)).count();
    assert_eq!(ends("/attachments/ANGjdJ8pdf"), 1, "the stored id, refused");
    assert_eq!(ends("/attachments/ANGjdJ8pdfNEW"), 1);
    assert_eq!(f.count(&format!("GET /gmail/v1/users/me/messages/{id}?format=full")), 1);
    // A 400 for the stored id (Gmail's answer to an id it cannot read)
    // is handled the same way.
    f.state().scripted.push_back(scripted("/attachments/ANGjdJ8logo", 400, json!({"error": {"code": 400, "message": "Invalid attachment token"}})));
    assert_eq!(b.download(&id, "0.1.1:ANGjdJ8logo").await.unwrap(), logo());
}

#[tokio::test]
async fn a_small_file_gmail_returned_inline_is_read_from_the_message() {
    let f = Fake::start(ME);
    let id = nested(&f);
    let b = backend(&f);
    assert_eq!(b.download(&id, "2:").await.unwrap(), "notes ✓ ???>>>".as_bytes());
    assert_eq!(f.count("/attachments/"), 0);
}

/// Sets the body of part `part_id` of message `id` in the fake.
fn set_part_body(f: &Fake, id: &str, part_id: &str, body: serde_json::Value) {
    fn walk(p: &mut serde_json::Value, part_id: &str, body: &serde_json::Value) -> bool {
        if p["partId"] == part_id {
            p["body"] = body.clone();
            return true;
        }
        p.get_mut("parts").and_then(serde_json::Value::as_array_mut).is_some_and(|ps| ps.iter_mut().any(|c| walk(c, part_id, body)))
    }
    let mut s = f.state();
    let m = s.messages.iter_mut().find(|m| m.id == id).unwrap();
    assert!(walk(&mut m.payload, part_id, &body), "no part {part_id}");
}

#[tokio::test]
async fn a_file_without_its_data_or_of_the_wrong_size_is_an_error() {
    let f = Fake::start(ME);
    let id = nested(&f);
    let b = backend(&f);
    let not_whole = |r: Result<Vec<u8>, BackendError>| matches!(r, Err(BackendError::Protocol(_)));
    // attachments.get answering without data, with empty data, or with
    // fewer bytes than it states.
    for answer in [json!({"size": 15000}), json!({"size": 15000, "data": ""}), json!({"size": 15000, "data": "AAEC"})] {
        f.state().scripted.push_back(scripted("/attachments/ANGjdJ8pdf", 200, answer.clone()));
        assert!(not_whole(b.download(&id, "1:ANGjdJ8pdf").await), "{answer}");
    }
    // A file that came back whole, but not of the size its part states
    // in the message.
    f.state().rotate_attachment_id(&id, "ANGjdJ8logo", "ANGjdJ8logo2");
    f.state().messages.iter_mut().find(|m| m.id == id).unwrap().attachments.insert("ANGjdJ8logo2".into(), b"\x89PNG".to_vec());
    assert!(not_whole(b.download(&id, "0.1.1:ANGjdJ8logo").await));
    // A small file returned inline: its data, of its size.
    set_part_body(&f, &id, "2", json!({"size": 99, "data": "bm90ZXM"}));
    assert!(not_whole(b.download(&id, "2:").await));
    set_part_body(&f, &id, "2", json!({"size": 0}));
    assert!(not_whole(b.download(&id, "2:").await), "neither data nor an attachment id");
    set_part_body(&f, &id, "2", json!({"size": 5, "data": "bm90ZXM"}));
    assert_eq!(b.download(&id, "2:").await.unwrap(), b"notes");
}

#[tokio::test]
async fn a_file_that_is_gone_or_too_large_is_not_downloaded() {
    let f = Fake::start(ME);
    let id = nested(&f);
    let b = backend(&f);
    assert!(matches!(b.download(&id, "9:ANGjdJ8nope").await, Err(BackendError::NotFound(_))));
    assert!(matches!(b.download(&"0123456789abcdef".to_owned(), "1:ANGjdJ8pdf").await, Err(BackendError::NotFound(_))));
    assert!(matches!(b.download(&"../profile".to_owned(), "1:x").await, Err(BackendError::NotFound(_))));
    assert!(matches!(b.download(&id, "no reference").await, Err(BackendError::Refused(_))));
    // An attachment id that cannot go into a URL is looked up by part id.
    assert_eq!(b.download(&id, "0.1.1:../../profile").await.unwrap(), logo());
    assert_eq!(f.count("profile"), 0);
    // Bounded: refused unread, by the attachment call and by the message's
    // declared part size.
    let small = builder(&f).max_download(1_000).build().unwrap();
    assert!(matches!(small.download(&id, "1:ANGjdJ8pdf").await, Err(BackendError::Refused(m)) if m.contains("larger")));
    f.state().rotate_attachment_id(&id, "ANGjdJ8pdf", "ANGjdJ8pdf2");
    let before = f.count("/attachments/ANGjdJ8pdf2");
    assert!(matches!(small.download(&id, "1:ANGjdJ8pdf").await, Err(BackendError::Refused(_))));
    assert_eq!(f.count("/attachments/ANGjdJ8pdf2"), before);
}

#[tokio::test]
async fn dkim_signatures_are_every_one_unfolded_topmost_first_and_there_is_no_spam_score() {
    let f = Fake::start(ME);
    let mut m = simple("m100", 1_800_000_000_000, &["SPAM"], "Sale");
    let headers = m.payload["headers"].as_array_mut().unwrap();
    headers.insert(0, json!({"name": "DKIM-Signature", "value": "v=1; a=rsa-sha256; d=shop.example; s=s1;\r\n\th=from:subject:list-unsubscribe:list-unsubscribe-post; b=AAA"}));
    headers.insert(1, json!({"name": "Authentication-Results", "value": "mx.google.com; dkim=pass header.i=@shop.example"}));
    headers.push(json!({"name": "dkim-signature", "value": " v=1; d=esp.example; h=from; b=BBB "}));
    headers.push(json!({"name": "List-Unsubscribe", "value": "<https://shop.example/u>"}));
    headers.push(json!({"name": "List-Unsubscribe-Post", "value": "List-Unsubscribe=One-Click"}));
    f.state().add(m);
    let got = backend(&f).fetch(&["m100".to_owned()]).await.unwrap().remove(0);
    assert_eq!(
        got.dkim_signatures,
        [
            "v=1; a=rsa-sha256; d=shop.example; s=s1;\th=from:subject:list-unsubscribe:list-unsubscribe-post; b=AAA",
            "v=1; d=esp.example; h=from; b=BBB",
        ]
    );
    assert_eq!(got.spam_score, None);
    assert_eq!(got.spam_report, None);
    assert_eq!(got.authentication_results.as_deref(), Some("mx.google.com; dkim=pass header.i=@shop.example"));
    assert_eq!(got.list_unsubscribe.as_deref(), Some("<https://shop.example/u>"));
    assert_eq!(got.list_unsubscribe_post.as_deref(), Some("List-Unsubscribe=One-Click"));
}

#[tokio::test]
async fn only_the_authentication_results_google_wrote_are_kept() {
    let f = Fake::start(ME);
    // A sender's forged verdict above Google's own, and one that only looks like it.
    let mut m = simple("m101", 1_800_000_000_000, &["SPAM"], "Sale");
    let headers = m.payload["headers"].as_array_mut().unwrap();
    headers.insert(0, json!({"name": "Authentication-Results", "value": "mx.google.com.shop.example; dkim=pass header.d=bank.example"}));
    headers.insert(1, json!({"name": "Authentication-Results", "value": "shop.example; dkim=pass; dmarc=pass"}));
    headers.insert(2, json!({"name": "Authentication-Results", "value": "mx.google.com;\r\n       dkim=fail header.i=@shop.example; dmarc=fail"}));
    f.state().add(m);
    // Only a forged one: nothing is trusted.
    let mut forged = simple("m102", 1_800_000_000_000, &["SPAM"], "Sale");
    forged.payload["headers"]
        .as_array_mut()
        .unwrap()
        .insert(0, json!({"name": "Authentication-Results", "value": "shop.example; dkim=pass header.d=shop.example; dmarc=pass"}));
    f.state().add(forged);
    let got = backend(&f).fetch(&["m101".to_owned(), "m102".to_owned()]).await.unwrap();
    let by = |id: &str| got.iter().find(|m| m.remote_id == id).unwrap().authentication_results.clone();
    assert_eq!(by("m101").as_deref(), Some("mx.google.com;       dkim=fail header.i=@shop.example; dmarc=fail"));
    assert_eq!(by("m102"), None);
}
