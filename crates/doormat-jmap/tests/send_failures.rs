//! How `send` and `find_sent` report failures, against a small fake JMAP
//! server on loopback that answers, refuses or drops each request as a test
//! asks. The point: before the request that submits is written, a failure
//! is `NotSent`; once it has gone out, only an answer saying the server did
//! not submit is `Refused`; anything else is `Network`, so the caller looks
//! instead of sending again. And `find_sent` counts only a copy in Sent or
//! one with a submission, never a leftover in Drafts.

use std::sync::{Arc, Mutex};

use doormat_jmap::{Credentials, JmapBackend};
use doormat_model::{Backend, BackendError, Outgoing};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

/// What the fake does with the request that imports and submits.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Submit {
    /// Imported and submitted, and filed in Sent by `onSuccessUpdateEmail`.
    Ok,
    /// Imported and submitted, but `onSuccessUpdateEmail` is ignored.
    OkNotFiled,
    /// The connection closes before any answer.
    Drop,
    /// `503 Service Unavailable`.
    Unavailable,
    /// `400 Bad Request` (the request refused as a whole).
    BadRequest,
    /// Imported; the submission fails with `serverFail`.
    ServerFail,
    /// Imported; the submission is refused (`forbiddenToSend`).
    Refused,
    /// The import is refused.
    NotImported,
}

/// One message the fake holds, for `find_sent`.
#[derive(Clone, Debug)]
struct Mail {
    id: &'static str,
    message_id: &'static str,
    mailbox: &'static str,
    draft: bool,
    submitted: bool,
}

#[derive(Clone)]
struct Fake {
    submit: Submit,
    /// The upload's connection closes before any answer.
    drop_upload: bool,
    /// The upload is answered `413 Payload Too Large`.
    upload_too_large: bool,
    /// A destroy is answered `notDestroyed`.
    keep_on_destroy: bool,
    /// The header search is refused, as by a server without it.
    no_header_search: bool,
    /// The request that imports and submits is answered with a 307 to
    /// this location.
    redirect_submit: Option<String>,
    mail: Arc<Mutex<Vec<Mail>>>,
    /// Every method called, in order, every upload as `upload`, and every
    /// `Email/set` as `destroy <id>` or `update <id>`.
    log: Arc<Mutex<Vec<String>>>,
}

impl Fake {
    fn new(submit: Submit) -> Self {
        Fake {
            submit,
            drop_upload: false,
            upload_too_large: false,
            keep_on_destroy: false,
            no_header_search: false,
            redirect_submit: None,
            mail: Arc::default(),
            log: Arc::default(),
        }
    }

    fn holding(mail: &[Mail]) -> Self {
        let fake = Fake::new(Submit::Ok);
        *fake.mail.lock().unwrap() = mail.to_vec();
        fake
    }

    fn calls(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    fn called(&self, what: &str) -> bool {
        self.calls().iter().any(|c| c == what)
    }

    /// Starts the server; returns its base URL.
    async fn start(&self) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let fake = self.clone();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else { return };
                let fake = fake.clone();
                tokio::spawn(async move { fake.serve(stream).await });
            }
        });
        base
    }

    async fn serve(&self, stream: tokio::net::TcpStream) {
        let (read, mut write) = stream.into_split();
        let mut read = BufReader::new(read);
        loop {
            let mut line = String::new();
            if read.read_line(&mut line).await.unwrap_or(0) == 0 {
                return;
            }
            let mut parts = line.split_whitespace();
            let method = parts.next().unwrap_or_default().to_owned();
            let path = parts.next().unwrap_or_default().to_owned();
            let mut length = 0;
            loop {
                let mut h = String::new();
                if read.read_line(&mut h).await.unwrap_or(0) == 0 {
                    return;
                }
                if h == "\r\n" {
                    break;
                }
                if let Some((k, v)) = h.split_once(':')
                    && k.eq_ignore_ascii_case("content-length")
                {
                    length = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            read.read_exact(&mut body).await.unwrap();
            let Some((status, answer)) = self.answer(&method, &path, &body) else {
                return; // drop the connection unanswered
            };
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{answer}",
                answer.len()
            );
            if write.write_all(reply.as_bytes()).await.is_err() {
                return;
            }
        }
    }

    fn answer(&self, method: &str, path: &str, body: &[u8]) -> Option<(&'static str, String)> {
        let ok = |v: Value| Some(("200 OK", v.to_string()));
        if method == "GET" && path == "/.well-known/jmap" {
            // URLs on another origin, as Stalwart behind a proxy writes
            // them: they must be moved onto this one.
            return ok(json!({
                "capabilities": {
                    "urn:ietf:params:jmap:core": {},
                    "urn:ietf:params:jmap:mail": {},
                    "urn:ietf:params:jmap:submission": {},
                },
                "primaryAccounts": { "urn:ietf:params:jmap:mail": "A" },
                "username": "me@home.example",
                "apiUrl": "https://mail.home.example/jmap/",
                "uploadUrl": "https://mail.home.example/upload/{accountId}/",
                "downloadUrl": "https://mail.home.example/download/{accountId}/{blobId}/{name}?type={type}",
                "state": "s1",
            }));
        }
        if path.starts_with("/upload/A/") {
            self.log.lock().unwrap().push("upload".into());
            if self.drop_upload {
                return None;
            }
            if self.upload_too_large {
                return Some(("413 Payload Too Large", "{}".into()));
            }
            return ok(json!({ "accountId": "A", "blobId": "B1", "type": "message/rfc822", "size": body.len() }));
        }
        if path != "/jmap/" {
            // Only a followed redirect comes here.
            self.log.lock().unwrap().push(format!("followed {method} {path}"));
            return None;
        }
        let request: Value = serde_json::from_slice(body).unwrap();
        let calls = request["methodCalls"].as_array().unwrap();
        let names: Vec<&str> = calls.iter().map(|c| c[0].as_str().unwrap()).collect();
        self.log
            .lock()
            .unwrap()
            .extend(names.iter().map(|n| n.to_string()));
        if names.contains(&"Email/import") || names.contains(&"EmailSubmission/set") {
            if let Some(to) = &self.redirect_submit {
                let status: &'static str = Box::leak(format!("307 Temporary Redirect\r\nLocation: {to}").into_boxed_str());
                return Some((status, "{}".into()));
            }
            match self.submit {
                Submit::Drop => return None,
                Submit::Unavailable => return Some(("503 Service Unavailable", "{}".into())),
                Submit::BadRequest => return Some(("400 Bad Request", "{}".into())),
                _ => {}
            }
        }
        let mut responses: Vec<Value> = Vec::new();
        for c in calls {
            let (name, args, id) = (c[0].as_str().unwrap(), &c[1], &c[2]);
            for (name, result) in self.method(name, args) {
                responses.push(json!([name, result, id]));
            }
        }
        ok(json!({ "methodResponses": responses, "sessionState": "s1" }))
    }

    fn method(&self, name: &str, args: &Value) -> Vec<(&'static str, Value)> {
        let error = |kind: &str| vec![("error", json!({ "type": kind }))];
        let one = |name: &'static str, v: Value| vec![(name, v)];
        let mail = self.mail.lock().unwrap().clone();
        let found = |m: &Mail| {
            json!({
                "id": m.id,
                "messageId": [m.message_id],
                "mailboxIds": { m.mailbox: true },
                "keywords": if m.draft { json!({ "$draft": true }) } else { json!({ "$seen": true }) },
            })
        };
        match name {
            "Identity/get" => one(
                "Identity/get",
                json!({ "state": "i", "list": [{ "id": "I1", "name": "", "email": "me@home.example" }] }),
            ),
            "Mailbox/get" => one(
                "Mailbox/get",
                json!({ "state": "m", "list": [
                    { "id": "in", "name": "Inbox", "role": "inbox" },
                    { "id": "ar", "name": "Archive", "role": "archive" },
                    { "id": "tr", "name": "Trash", "role": "trash" },
                    { "id": "se", "name": "Sent", "role": "sent" },
                    { "id": "dr", "name": "Drafts", "role": "drafts" },
                ] }),
            ),
            "Email/import" => {
                // Into Drafts, as a draft; never straight into Sent.
                assert_eq!(args["emails"]["e"]["mailboxIds"], json!({ "dr": true }));
                assert_eq!(args["emails"]["e"]["keywords"], json!({ "$draft": true, "$seen": true }));
                if self.submit == Submit::NotImported {
                    one("Email/import", json!({ "notCreated": { "e": { "type": "overQuota" } } }))
                } else {
                    one("Email/import", json!({ "created": { "e": { "id": "M1" } } }))
                }
            }
            "EmailSubmission/set" => {
                let s = &args["create"]["s"];
                assert_eq!(s["identityId"], "I1");
                assert_eq!(s["envelope"]["mailFrom"]["email"], "me@home.example");
                assert_eq!(
                    args["onSuccessUpdateEmail"]["#s"],
                    json!({ "mailboxIds/dr": null, "mailboxIds/se": true, "keywords/$draft": null, "keywords/$seen": true })
                );
                match self.submit {
                    Submit::ServerFail => error("serverFail"),
                    Submit::Refused => one(
                        "EmailSubmission/set",
                        json!({ "notCreated": { "s": { "type": "forbiddenToSend", "description": "rate" } } }),
                    ),
                    Submit::NotImported => one(
                        "EmailSubmission/set",
                        json!({ "notCreated": { "s": { "type": "invalidProperties" } } }),
                    ),
                    Submit::OkNotFiled => one(
                        "EmailSubmission/set",
                        json!({ "created": { "s": { "id": "S1", "undoStatus": "pending" } } }),
                    ),
                    _ => vec![
                        (
                            "EmailSubmission/set",
                            json!({ "created": { "s": { "id": "S1", "undoStatus": "pending" } } }),
                        ),
                        ("Email/set", json!({ "updated": { "M1": null } })),
                    ],
                }
            }
            "Email/set" => {
                if let Some(ids) = args["destroy"].as_array() {
                    let id = ids[0].as_str().unwrap().to_owned();
                    self.log.lock().unwrap().push(format!("destroy {id}"));
                    if self.keep_on_destroy {
                        return one("Email/set", json!({ "notDestroyed": { id: { "type": "forbidden" } } }));
                    }
                    return one("Email/set", json!({ "destroyed": [id] }));
                }
                let update = args["update"].as_object().unwrap();
                let (id, patch) = update.iter().next().unwrap();
                assert_eq!(
                    patch,
                    &json!({ "mailboxIds/dr": null, "mailboxIds/se": true, "keywords/$draft": null, "keywords/$seen": true })
                );
                self.log.lock().unwrap().push(format!("update {id}"));
                one("Email/set", json!({ "updated": { id.clone(): null } }))
            }
            "Email/query" if args["filter"]["header"].is_array() => {
                if self.no_header_search {
                    error("unsupportedFilter")
                } else {
                    let want = args["filter"]["header"][1].as_str().unwrap().to_owned();
                    let ids: Vec<&str> = mail
                        .iter()
                        .filter(|m| format!("<{}>", m.message_id) == want)
                        .map(|m| m.id)
                        .collect();
                    one("Email/query", json!({ "ids": ids }))
                }
            }
            "Email/query" => {
                let mailbox = args["filter"]["inMailbox"].as_str().unwrap().to_owned();
                assert!(mailbox == "se" || mailbox == "dr", "{mailbox}");
                let ids: Vec<&str> = mail.iter().filter(|m| m.mailbox == mailbox).map(|m| m.id).collect();
                one("Email/query", json!({ "ids": ids }))
            }
            "Email/get" => {
                // The ids come from the query by reference; answer for
                // every message the query named.
                let query = args["#ids"]["resultOf"].as_str().unwrap();
                let list: Vec<Value> = mail
                    .iter()
                    .filter(|m| match query {
                        "n" => m.mailbox == "se",
                        "d" => m.mailbox == "dr",
                        _ => !self.no_header_search,
                    })
                    .map(found)
                    .collect();
                one("Email/get", json!({ "state": "e", "list": list }))
            }
            "EmailSubmission/query" => {
                let wanted: Vec<&str> = args["filter"]["emailIds"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap())
                    .collect();
                let ids: Vec<String> = mail
                    .iter()
                    .filter(|m| m.submitted && wanted.contains(&m.id))
                    .map(|m| format!("S-{}", m.id))
                    .collect();
                one("EmailSubmission/query", json!({ "ids": ids }))
            }
            "EmailSubmission/get" => {
                let list: Vec<Value> = mail
                    .iter()
                    .filter(|m| m.submitted)
                    .map(|m| json!({ "id": format!("S-{}", m.id), "emailId": m.id }))
                    .collect();
                one("EmailSubmission/get", json!({ "state": "x", "list": list }))
            }
            other => panic!("unexpected method {other}"),
        }
    }
}

fn message() -> Outgoing {
    Outgoing {
        raw: b"From: me@home.example\r\nTo: you@else.example\r\nSubject: x\r\n\r\nhi\r\n".to_vec(),
        mail_from: "me@home.example".into(),
        rcpt_to: vec!["you@else.example".into()],
        message_id: "one@home.example".into(),
        thread_id: None,
    }
}

fn backend(base: String) -> JmapBackend {
    JmapBackend::builder(base, Credentials::basic("me@home.example", "pw"))
        .build()
        .unwrap()
}

async fn send(fake: &Fake) -> Result<String, BackendError> {
    let base = fake.start().await;
    backend(base).send(&message()).await
}

#[tokio::test]
async fn a_send_answered_in_full_returns_the_copy_the_server_filed_in_sent() {
    let fake = Fake::new(Submit::Ok);
    assert_eq!(send(&fake).await.unwrap(), "M1");
    let calls = fake.calls();
    let i = calls.iter().position(|c| c == "Email/import").unwrap();
    assert_eq!(calls[i + 1], "EmailSubmission/set", "one request: {calls:?}");
    assert!(calls[..i].contains(&"upload".to_string()));
    assert!(!fake.called("Email/set"), "onSuccessUpdateEmail filed it: {calls:?}");
}

#[tokio::test]
async fn a_submitted_copy_the_server_did_not_file_is_moved_to_sent() {
    let fake = Fake::new(Submit::OkNotFiled);
    assert_eq!(send(&fake).await.unwrap(), "M1");
    assert!(fake.called("update M1"), "{:?}", fake.calls());
}

#[tokio::test]
async fn a_lost_or_failed_answer_after_the_submission_went_out_is_unknown() {
    for submit in [Submit::Drop, Submit::Unavailable, Submit::ServerFail] {
        let fake = Fake::new(submit);
        let err = send(&fake).await.unwrap_err();
        assert!(matches!(err, BackendError::Network(_)), "{submit:?}: {err:?}");
        // Nothing is destroyed: whether it went is for find_sent to say.
        assert!(!fake.called("Email/set"), "{submit:?}");
    }
}

#[tokio::test]
async fn a_redirect_to_the_submission_is_never_followed_and_its_outcome_is_unknown() {
    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap()
    };
    // The same server again, and the same host on a port nothing listens
    // on: following either would write the submission a second time, or
    // read a refused connection as "nothing was sent".
    for to in ["/jmap/again".to_owned(), format!("http://{closed}/jmap/")] {
        let mut fake = Fake::new(Submit::Ok);
        fake.redirect_submit = Some(to.clone());
        let err = send(&fake).await.unwrap_err();
        assert!(matches!(err, BackendError::Network(_)), "{to}: {err:?}");
        let calls = fake.calls();
        assert_eq!(calls.iter().filter(|c| *c == "Email/import").count(), 1, "{to}: {calls:?}");
        assert!(!calls.iter().any(|c| c.starts_with("followed")), "{to}: {calls:?}");
        assert!(!fake.called("Email/set"), "nothing destroyed: whether it went is for find_sent: {calls:?}");
    }
}

#[tokio::test]
async fn an_answer_that_nothing_was_submitted_is_refused_and_the_draft_destroyed() {
    // Submission refused: the Drafts copy is destroyed, and the server
    // said so.
    let fake = Fake::new(Submit::Refused);
    let err = send(&fake).await.unwrap_err();
    assert!(
        matches!(&err, BackendError::Refused(m) if m.contains("forbiddenToSend") && !m.contains("left")),
        "{err:?}"
    );
    assert!(fake.called("destroy M1"));
    // A destroy the server does not confirm is reported, never assumed.
    let mut fake = Fake::new(Submit::Refused);
    fake.keep_on_destroy = true;
    let err = send(&fake).await.unwrap_err();
    assert!(
        matches!(&err, BackendError::Refused(m) if m.contains("its copy in Drafts is left")),
        "{err:?}"
    );
    // Not imported: nothing to destroy.
    let fake = Fake::new(Submit::NotImported);
    assert!(matches!(send(&fake).await, Err(BackendError::Refused(_))));
    assert!(!fake.called("Email/set"));
    // The whole request turned away (a 4xx): never run, refused.
    let fake = Fake::new(Submit::BadRequest);
    assert!(matches!(send(&fake).await, Err(BackendError::Refused(_))));
}

#[tokio::test]
async fn a_failure_before_the_import_is_not_sent() {
    // The upload's answer is lost: no submission was ever written.
    let mut fake = Fake::new(Submit::Ok);
    fake.drop_upload = true;
    let err = send(&fake).await.unwrap_err();
    assert!(matches!(err, BackendError::NotSent(_)), "{err:?}");
    assert!(!fake.called("Email/import"));
    // No server at all: no connection, nothing sent.
    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap()
    };
    let err = backend(format!("http://{closed}")).send(&message()).await.unwrap_err();
    assert!(matches!(err, BackendError::NotSent(_)), "{err:?}");
    // The server read the blob and will not take it: a refusal.
    let mut fake = Fake::new(Submit::Ok);
    fake.upload_too_large = true;
    let err = send(&fake).await.unwrap_err();
    assert!(matches!(&err, BackendError::Refused(m) if m.contains("413")), "{err:?}");
    assert!(!fake.called("Email/import"));
}

fn mail(id: &'static str, mailbox: &'static str, draft: bool, submitted: bool) -> Mail {
    Mail {
        id,
        message_id: "one@home.example",
        mailbox,
        draft,
        submitted,
    }
}

#[tokio::test]
async fn find_sent_scans_sent_when_the_header_search_is_missing() {
    for no_header_search in [false, true] {
        let mut fake = Fake::holding(&[
            Mail { message_id: "older@home.example", ..mail("M0", "se", false, true) },
            mail("M1", "se", false, true),
        ]);
        fake.no_header_search = no_header_search;
        let b = backend(fake.start().await);
        assert_eq!(b.find_sent("one@home.example").await.unwrap().as_deref(), Some("M1"));
        assert_eq!(b.find_sent("<older@home.example>").await.unwrap().as_deref(), Some("M0"));
        assert_eq!(b.find_sent("never@home.example").await.unwrap(), None);
    }
}

#[tokio::test]
async fn a_drafts_copy_without_a_submission_is_never_sent_and_is_cleaned_up() {
    let fake = Fake::holding(&[mail("M1", "dr", true, false)]);
    let b = backend(fake.start().await);
    assert_eq!(b.find_sent("one@home.example").await.unwrap(), None);
    assert!(fake.called("EmailSubmission/query"));
    assert!(fake.called("destroy M1"), "{:?}", fake.calls());
}

#[tokio::test]
async fn a_submitted_copy_left_in_drafts_is_sent_and_filed() {
    let fake = Fake::holding(&[mail("M1", "dr", true, true)]);
    let b = backend(fake.start().await);
    assert_eq!(b.find_sent("one@home.example").await.unwrap().as_deref(), Some("M1"));
    assert!(fake.called("update M1"), "{:?}", fake.calls());
    assert!(!fake.called("destroy M1"));
}

#[tokio::test]
async fn an_arrival_with_the_same_id_is_neither_sent_nor_destroyed() {
    // Mail sent to oneself arrives with the same Message-ID; only its
    // submission could make it count, and it is never cleaned up.
    let fake = Fake::holding(&[mail("M2", "in", false, false)]);
    let b = backend(fake.start().await);
    assert_eq!(b.find_sent("one@home.example").await.unwrap(), None);
    assert!(!fake.called("Email/set"), "{:?}", fake.calls());
}
