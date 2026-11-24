//! Test harness for the local Stalwart from `dev/stalwart/`.
//!
//! Every test gets its own domain and account, created through the
//! management API with the dev server's recovery administrator, so tests
//! run in parallel and never see each other's mail. The domain's catch-all
//! points at the account, which also has the alias `shop@`.

#![allow(dead_code)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use doormat_jmap::{Credentials, JmapBackend};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

pub const ALIAS: &str = "shop";
const PASSWORD: &str = "doormat-test-password";

fn url() -> String {
    std::env::var("DOORMAT_STALWART_URL").unwrap_or_else(|_| "http://127.0.0.1:18080".into())
}
fn smtp_addr() -> String {
    std::env::var("DOORMAT_STALWART_SMTP").unwrap_or_else(|_| "127.0.0.1:10025".into())
}
fn admin_creds() -> (String, String) {
    let raw = std::env::var("DOORMAT_STALWART_ADMIN")
        .unwrap_or_else(|_| "admin:doormat-dev-admin".into());
    let (u, p) = raw
        .split_once(':')
        .expect("DOORMAT_STALWART_ADMIN is user:password");
    (u.into(), p.into())
}

/// Connection to the dev server, or `None` (with a message) when it is not
/// running, so `cargo test` stays green offline.
pub async fn server() -> Option<Server> {
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap();
    match http.get(format!("{}/healthz/live", url())).send().await {
        Ok(r) if r.status().is_success() => Some(Server { http }),
        _ => {
            eprintln!(
                "SKIPPED: no local Stalwart at {} - start it with dev/stalwart/up.sh",
                url()
            );
            None
        }
    }
}

/// Skips the calling test when the dev server is not running.
#[macro_export]
macro_rules! server_or_skip {
    () => {
        match support::server().await {
            Some(s) => s,
            None => return,
        }
    };
}

pub struct Server {
    http: reqwest::Client,
}

pub struct Account {
    pub address: String,
    pub domain: String,
    pub password: String,
    /// The account's JMAP mail account id.
    pub account_id: String,
    admin_account: String,
    admin_domain: String,
    http: reqwest::Client,
}

async fn post(
    http: &reqwest::Client,
    user: &str,
    pass: &str,
    using: &[&str],
    calls: Value,
) -> Value {
    let body = json!({ "using": using, "methodCalls": calls });
    let r = http
        .post(format!("{}/jmap/", url()))
        .basic_auth(user, Some(pass))
        .json(&body)
        .send()
        .await
        .expect("POST /jmap/");
    assert!(r.status().is_success(), "HTTP {}", r.status());
    let v: Value = r.json().await.unwrap();
    for resp in v["methodResponses"].as_array().unwrap() {
        assert_ne!(resp[0], "error", "method error: {resp}");
    }
    v
}

/// The arguments of the response with call id `id`.
pub fn resp<'a>(v: &'a Value, id: &str) -> &'a Value {
    v["methodResponses"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r[2] == id)
        .map(|r| &r[1])
        .unwrap_or_else(|| panic!("no response {id} in {v}"))
}

fn unique(hint: &str) -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_micros()
        % 10_000_000_000;
    let n = N.fetch_add(1, Ordering::Relaxed);
    let hint: String = hint
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(10)
        .collect();
    format!("{hint}{t}{}x{n}", std::process::id() % 1000)
}

const MGMT: &[&str] = &["urn:ietf:params:jmap:core", "urn:stalwart:jmap"];
pub const MAIL: &[&str] = &["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"];
pub const SUBMISSION: &[&str] = &[
    "urn:ietf:params:jmap:core",
    "urn:ietf:params:jmap:mail",
    "urn:ietf:params:jmap:submission",
];
const BLOB: &[&str] = &[
    "urn:ietf:params:jmap:core",
    "urn:ietf:params:jmap:mail",
    "urn:ietf:params:jmap:blob",
];

impl Server {
    async fn admin(&self, calls: Value) -> Value {
        let (u, p) = admin_creds();
        post(&self.http, &u, &p, MGMT, calls).await
    }

    /// A fresh domain `<name>.test` with one account `<name>@<name>.test`,
    /// the alias `shop@`, and a catch-all onto the account.
    pub async fn account(&self, hint: &str) -> Account {
        let name = unique(hint).to_lowercase();
        let domain = format!("{name}.test");
        let v = self
            .admin(json!([["x:Domain/set", { "create": { "d": {
                "name": domain,
                "certificateManagement": { "@type": "Manual" },
                "dkimManagement": { "@type": "Manual" },
                "dnsManagement": { "@type": "Manual" },
                "subAddressing": { "@type": "Enabled" },
            }}}, "d"]]))
            .await;
        let domain_id = resp(&v, "d")["created"]["d"]["id"]
            .as_str()
            .expect("domain")
            .to_owned();
        let v = self
            .admin(json!([["x:Account/set", { "create": { "u": {
                "@type": "User",
                "name": name,
                "domainId": domain_id,
                "credentials": { "0": { "@type": "Password", "secret": PASSWORD } },
                "aliases": { "0": { "name": ALIAS, "domainId": domain_id } },
                "roles": { "@type": "User" },
                "permissions": { "@type": "Inherit" },
                "encryptionAtRest": { "@type": "Disabled" },
            }}}, "u"]]))
            .await;
        let admin_account = resp(&v, "u")["created"]["u"]["id"]
            .as_str()
            .expect("account")
            .to_owned();
        let address = format!("{name}@{domain}");
        self.admin(json!([["x:Domain/set", { "update": { domain_id.clone(): { "catchAllAddress": address } } }, "c"]]))
            .await;

        let session: Value = self
            .http
            .get(format!("{}/jmap/session", url()))
            .basic_auth(&address, Some(PASSWORD))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let account_id = session["primaryAccounts"]["urn:ietf:params:jmap:mail"]
            .as_str()
            .expect("mail account")
            .to_owned();
        Account {
            address,
            domain,
            password: PASSWORD.into(),
            account_id,
            admin_account,
            admin_domain: domain_id,
            http: self.http.clone(),
        }
    }

    /// Points the account's domain catch-all at `target`, or removes it, so
    /// mail to an unknown address there is refused.
    pub async fn set_catch_all(&self, a: &Account, target: Option<&str>) {
        self.admin(json!([["x:Domain/set", { "update": { a.admin_domain.clone(): { "catchAllAddress": target } } }, "c"]]))
            .await;
    }

    /// Gives the account another alias at its domain. `*` makes it take
    /// every address there, and Stalwart then lists an identity `*@domain`.
    pub async fn add_alias(&self, a: &Account, name: &str) {
        let v = self
            .admin(json!([["x:Account/get", { "ids": [a.admin_account], "properties": ["aliases"] }, "g"]]))
            .await;
        let next = resp(&v, "g")["list"][0]["aliases"]
            .as_object()
            .map_or(0, |m| m.len());
        self.admin(json!([["x:Account/set", { "update": { a.admin_account.clone(): {
            format!("aliases/{next}"): { "name": name, "domainId": a.admin_domain },
        } } }, "a"]]))
            .await;
    }

    /// Deletes a test account and its domain. Left behind when a test fails,
    /// for inspection.
    pub async fn remove(&self, a: Account) {
        self.admin(json!([["x:Account/set", { "destroy": [a.admin_account] }, "a"]]))
            .await;
        self.admin(json!([["x:Domain/set", { "destroy": [a.admin_domain] }, "d"]]))
            .await;
    }
}

/// A raw RFC 5322 message with CRLF line ends.
pub fn rfc822(from: &str, to: &str, subject: &str, extra_headers: &str, body: &str) -> String {
    let mut m = format!(
        "From: {from}\r\nTo: {to}\r\nSubject: {subject}\r\nDate: Mon, 23 Nov 2026 10:00:00 +0000\r\n\
         Message-ID: <{}@doormat.test>\r\nMIME-Version: 1.0\r\n",
        unique("m")
    );
    for h in extra_headers.lines().filter(|l| !l.is_empty()) {
        m.push_str(h);
        m.push_str("\r\n");
    }
    m.push_str("Content-Type: text/plain; charset=utf-8\r\n\r\n");
    m.push_str(&body.replace('\n', "\r\n"));
    m
}

impl Account {
    pub fn backend(&self, page_size: usize) -> JmapBackend {
        JmapBackend::builder(url(), Credentials::basic(&self.address, &self.password))
            .page_size(page_size)
            .build()
            .unwrap()
    }

    pub async fn jmap(&self, calls: Value) -> Value {
        post(&self.http, &self.address, &self.password, MAIL, calls).await
    }

    /// Like [`jmap`](Account::jmap), with the submission capability too
    /// (`Identity`, `EmailSubmission`).
    pub async fn jmap_submission(&self, calls: Value) -> Value {
        post(&self.http, &self.address, &self.password, SUBMISSION, calls).await
    }

    /// Mailbox id by role (`inbox`, `junk`, `trash`, `archive`, ...).
    pub async fn mailbox(&self, role: &str) -> Option<String> {
        let v = self
            .jmap(json!([["Mailbox/get", { "accountId": self.account_id, "properties": ["role"] }, "m"]]))
            .await;
        resp(&v, "m")["list"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == role)
            .map(|m| m["id"].as_str().unwrap().to_owned())
    }

    /// Imports messages straight into a mailbox, each with its own
    /// `receivedAt` (Unix seconds). Returns the new ids in input order.
    pub async fn import(&self, mailbox: &str, messages: &[(String, i64)]) -> Vec<String> {
        let mut uploads = serde_json::Map::new();
        let mut imports = serde_json::Map::new();
        for (i, (raw, at)) in messages.iter().enumerate() {
            uploads.insert(
                format!("b{i}"),
                json!({ "data": [{ "data:asText": raw }], "type": "message/rfc822" }),
            );
            imports.insert(
                format!("e{i}"),
                json!({ "blobId": format!("#b{i}"), "mailboxIds": { mailbox: true }, "receivedAt": utc(*at) }),
            );
        }
        let body = json!({ "using": BLOB, "methodCalls": [
            ["Blob/upload", { "accountId": self.account_id, "create": uploads }, "u"],
            ["Email/import", { "accountId": self.account_id, "emails": imports }, "i"],
        ]});
        let v: Value = self
            .http
            .post(format!("{}/jmap/", url()))
            .basic_auth(&self.address, Some(&self.password))
            .json(&body)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let created = &resp(&v, "i")["created"];
        (0..messages.len())
            .map(|i| {
                created[format!("e{i}")]["id"]
                    .as_str()
                    .unwrap_or_else(|| panic!("import: {v}"))
                    .to_owned()
            })
            .collect()
    }

    /// Imports `n` plain messages into the inbox, received one minute apart,
    /// the newest at `newest`. Returns ids newest first.
    pub async fn import_many(&self, n: usize, newest: i64) -> Vec<String> {
        let inbox = self.mailbox("inbox").await.unwrap();
        let msgs: Vec<(String, i64)> = (0..n)
            .map(|i| {
                let raw = rfc822(
                    "a@sender.example",
                    &self.address,
                    &format!("msg {i}"),
                    "",
                    "body\n",
                );
                (raw, newest - 60 * i as i64)
            })
            .collect();
        self.import(&inbox, &msgs).await
    }

    /// Every message id in the account, as the server sees it now.
    pub async fn all_ids(&self) -> Vec<String> {
        let v = self
            .jmap(json!([["Email/query", { "accountId": self.account_id }, "q"]]))
            .await;
        let mut ids: Vec<String> = resp(&v, "q")["ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i.as_str().unwrap().to_owned())
            .collect();
        ids.sort();
        ids
    }

    pub async fn set(&self, args: Value) -> Value {
        let mut args = args;
        args["accountId"] = json!(self.account_id);
        let v = self.jmap(json!([["Email/set", args, "s"]])).await;
        resp(&v, "s").clone()
    }

    /// Waits until the account holds `n` messages (SMTP delivery is queued).
    pub async fn wait_for(&self, n: usize) -> Vec<String> {
        for _ in 0..100 {
            let ids = self.all_ids().await;
            if ids.len() >= n {
                return ids;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("mail did not arrive");
    }
}

/// Uploads `raw` (ASCII) as a blob of the account; its id.
pub async fn upload(a: &Account, raw: &[u8]) -> String {
    let text = std::str::from_utf8(raw).expect("ASCII message");
    let v = post(
        &a.http,
        &a.address,
        &a.password,
        BLOB,
        json!([["Blob/upload", { "accountId": a.account_id, "create": {
            "b": { "data": [{ "data:asText": text }], "type": "message/rfc822" },
        } }, "u"]]),
    )
    .await;
    resp(&v, "u")["created"]["b"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("upload: {v}"))
        .to_owned()
}

pub fn utc(ts: i64) -> String {
    // Test-side formatting of whole seconds, independent of the crate's own.
    let days = ts.div_euclid(86_400);
    let secs = ts.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

/// Delivers messages over SMTP to the dev server, as an outside sender
/// would: one session, one transaction per `(mail from, recipients, raw)`.
/// A session closed before the greeting (Stalwart's inbound connection rate
/// limit) is retried.
pub async fn smtp_send(messages: &[(&str, &[&str], &str)]) {
    for attempt in 1..=10 {
        if smtp_session(messages).await {
            return;
        }
        assert!(attempt < 10, "SMTP server keeps closing the connection");
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

type Reader = BufReader<tokio::net::tcp::OwnedReadHalf>;

/// Reads one (possibly multi-line) reply; `None` when the server hung up.
async fn reply(read: &mut Reader) -> Option<String> {
    let mut line = String::new();
    loop {
        line.clear();
        if read.read_line(&mut line).await.ok()? == 0 {
            return None;
        }
        // "250-" continues a multi-line reply, "250 " ends it.
        if line.as_bytes().get(3) != Some(&b'-') {
            return Some(line);
        }
    }
}

async fn command(
    read: &mut Reader,
    write: &mut tokio::net::tcp::OwnedWriteHalf,
    cmd: &str,
    want: &str,
) {
    write.write_all(cmd.as_bytes()).await.unwrap();
    let got = reply(read).await.unwrap_or_default();
    assert!(
        got.starts_with(want),
        "SMTP {cmd:?}: expected {want}, got {got:?}"
    );
}

async fn smtp_session(messages: &[(&str, &[&str], &str)]) -> bool {
    let stream = TcpStream::connect(smtp_addr()).await.expect("SMTP connect");
    let (read, mut write) = stream.into_split();
    let mut read = BufReader::new(read);
    match reply(&mut read).await {
        Some(greeting) if greeting.starts_with("220") => {}
        _ => return false,
    }
    command(&mut read, &mut write, "EHLO client.doormat.test\r\n", "250").await;
    for (from, rcpts, raw) in messages {
        command(
            &mut read,
            &mut write,
            &format!("MAIL FROM:<{from}>\r\n"),
            "250",
        )
        .await;
        for r in *rcpts {
            command(&mut read, &mut write, &format!("RCPT TO:<{r}>\r\n"), "250").await;
        }
        command(&mut read, &mut write, "DATA\r\n", "354").await;
        let mut data = String::new();
        for line in raw.split("\r\n") {
            if line.starts_with('.') {
                data.push('.');
            }
            data.push_str(line);
            data.push_str("\r\n");
        }
        data.push_str(".\r\n");
        command(&mut read, &mut write, &data, "250").await;
    }
    command(&mut read, &mut write, "QUIT\r\n", "221").await;
    true
}
