//! How `send` and `find_sent` report failures, against a small fake JMAP
//! server on loopback that answers, refuses or drops each request as a test
//! asks. The point: once the request that submits has gone out, only an
//! answer saying the server did not submit is `Refused`; anything else is
//! `Network`, so the caller looks before sending again.

use std::sync::{Arc, Mutex};

use doormat_jmap::{Credentials, JmapBackend};
use doormat_model::{Backend, BackendError, Outgoing};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

/// What the fake does with the request that imports and submits.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Submit {
    /// Imported and submitted.
    Ok,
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

#[derive(Clone)]
struct Fake {
    submit: Submit,
    /// The upload's connection closes before any answer.
    drop_upload: bool,
    /// The header search is refused, as by a server without it.
    no_header_search: bool,
    /// Every method called, in order, and every upload as `upload`.
    log: Arc<Mutex<Vec<String>>>,
}

impl Fake {
    fn new(submit: Submit) -> Self {
        Fake {
            submit,
            drop_upload: false,
            no_header_search: false,
            log: Arc::default(),
        }
    }

    fn calls(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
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
            return ok(json!({ "accountId": "A", "blobId": "B1", "type": "message/rfc822", "size": body.len() }));
        }
        assert_eq!(path, "/jmap/", "unexpected {method} {path}");
        let request: Value = serde_json::from_slice(body).unwrap();
        let calls = request["methodCalls"].as_array().unwrap();
        let names: Vec<&str> = calls.iter().map(|c| c[0].as_str().unwrap()).collect();
        self.log
            .lock()
            .unwrap()
            .extend(names.iter().map(|n| n.to_string()));
        if names.contains(&"Email/import") || names.contains(&"EmailSubmission/set") {
            match self.submit {
                Submit::Drop => return None,
                Submit::Unavailable => return Some(("503 Service Unavailable", "{}".into())),
                Submit::BadRequest => return Some(("400 Bad Request", "{}".into())),
                _ => {}
            }
        }
        let responses: Vec<Value> = calls
            .iter()
            .map(|c| {
                let (name, args, id) = (c[0].as_str().unwrap(), &c[1], &c[2]);
                let (name, result) = self.method(name, args);
                json!([name, result, id])
            })
            .collect();
        ok(json!({ "methodResponses": responses, "sessionState": "s1" }))
    }

    fn method(&self, name: &str, args: &Value) -> (&'static str, Value) {
        let error = |kind: &str| ("error", json!({ "type": kind }));
        match name {
            "Identity/get" => (
                "Identity/get",
                json!({ "state": "i", "list": [{ "id": "I1", "name": "", "email": "me@home.example" }] }),
            ),
            "Mailbox/get" => (
                "Mailbox/get",
                json!({ "state": "m", "list": [
                    { "id": "in", "name": "Inbox", "role": "inbox" },
                    { "id": "ar", "name": "Archive", "role": "archive" },
                    { "id": "tr", "name": "Trash", "role": "trash" },
                    { "id": "se", "name": "Sent", "role": "sent" },
                ] }),
            ),
            "Email/import" => {
                assert_eq!(args["emails"]["e"]["mailboxIds"], json!({ "se": true }));
                assert_eq!(args["emails"]["e"]["keywords"], json!({ "$seen": true }));
                if self.submit == Submit::NotImported {
                    ("Email/import", json!({ "notCreated": { "e": { "type": "overQuota" } } }))
                } else {
                    ("Email/import", json!({ "created": { "e": { "id": "M1" } } }))
                }
            }
            "EmailSubmission/set" => {
                let s = &args["create"]["s"];
                assert_eq!(s["identityId"], "I1");
                assert_eq!(s["envelope"]["mailFrom"]["email"], "me@home.example");
                match self.submit {
                    Submit::ServerFail => error("serverFail"),
                    Submit::Refused => (
                        "EmailSubmission/set",
                        json!({ "notCreated": { "s": { "type": "forbiddenToSend", "description": "rate" } } }),
                    ),
                    Submit::NotImported => (
                        "EmailSubmission/set",
                        json!({ "notCreated": { "s": { "type": "invalidProperties" } } }),
                    ),
                    _ => (
                        "EmailSubmission/set",
                        json!({ "created": { "s": { "id": "S1", "undoStatus": "pending" } } }),
                    ),
                }
            }
            "Email/set" => {
                assert_eq!(args["destroy"], json!(["M1"]));
                ("Email/set", json!({ "destroyed": ["M1"] }))
            }
            "Email/query" if args["filter"]["header"].is_array() => {
                if self.no_header_search {
                    error("unsupportedFilter")
                } else {
                    ("Email/query", json!({ "ids": [] }))
                }
            }
            "Email/query" => {
                assert_eq!(args["filter"]["inMailbox"], "se");
                ("Email/query", json!({ "ids": ["M0", "M1"] }))
            }
            "Email/get" if args["#ids"]["resultOf"] == "h" => {
                ("Email/get", json!({ "state": "e", "list": [] }))
            }
            "Email/get" => (
                "Email/get",
                json!({ "state": "e", "list": [
                    { "id": "M0", "messageId": ["older@home.example"] },
                    { "id": "M1", "messageId": ["one@home.example"] },
                ] }),
            ),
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

async fn send(fake: &Fake) -> Result<String, BackendError> {
    let base = fake.start().await;
    let b = JmapBackend::builder(base, Credentials::basic("me@home.example", "pw"))
        .build()
        .unwrap();
    b.send(&message()).await
}

#[tokio::test]
async fn a_send_answered_in_full_returns_the_sent_copy() {
    let fake = Fake::new(Submit::Ok);
    assert_eq!(send(&fake).await.unwrap(), "M1");
    let calls = fake.calls();
    let i = calls.iter().position(|c| c == "Email/import").unwrap();
    assert_eq!(calls[i + 1], "EmailSubmission/set", "one request: {calls:?}");
    assert!(calls[..i].contains(&"upload".to_string()));
}

#[tokio::test]
async fn a_lost_or_failed_answer_after_the_submission_went_out_is_unknown() {
    for submit in [Submit::Drop, Submit::Unavailable, Submit::ServerFail] {
        let fake = Fake::new(submit);
        let err = send(&fake).await.unwrap_err();
        assert!(matches!(err, BackendError::Network(_)), "{submit:?}: {err:?}");
        // The copy is kept: it is what find_sent will find.
        assert!(!fake.calls().contains(&"Email/set".to_string()), "{submit:?}");
    }
}

#[tokio::test]
async fn an_answer_that_nothing_was_submitted_is_refused() {
    // Submission refused: the copy in Sent is destroyed.
    let fake = Fake::new(Submit::Refused);
    let err = send(&fake).await.unwrap_err();
    assert!(matches!(&err, BackendError::Refused(m) if m.contains("forbiddenToSend")), "{err:?}");
    assert!(fake.calls().contains(&"Email/set".to_string()));
    // Not imported: nothing to destroy.
    let fake = Fake::new(Submit::NotImported);
    assert!(matches!(send(&fake).await, Err(BackendError::Refused(_))));
    assert!(!fake.calls().contains(&"Email/set".to_string()));
    // The whole request turned away (a 4xx): never run.
    let fake = Fake::new(Submit::BadRequest);
    assert!(matches!(send(&fake).await, Err(BackendError::Refused(_))));
}

#[tokio::test]
async fn a_failure_before_the_import_is_refused() {
    let mut fake = Fake::new(Submit::Ok);
    fake.drop_upload = true;
    let err = send(&fake).await.unwrap_err();
    assert!(matches!(err, BackendError::Refused(_)), "{err:?}");
    assert!(!fake.calls().contains(&"Email/import".to_string()));
}

#[tokio::test]
async fn find_sent_scans_sent_when_the_header_search_is_missing() {
    for no_header_search in [false, true] {
        let mut fake = Fake::new(Submit::Ok);
        fake.no_header_search = no_header_search;
        let base = fake.start().await;
        let b = JmapBackend::builder(base, Credentials::basic("me@home.example", "pw"))
            .build()
            .unwrap();
        assert_eq!(b.find_sent("one@home.example").await.unwrap().as_deref(), Some("M1"));
        assert_eq!(b.find_sent("<older@home.example>").await.unwrap().as_deref(), Some("M0"));
        assert_eq!(b.find_sent("never@home.example").await.unwrap(), None);
    }
}
