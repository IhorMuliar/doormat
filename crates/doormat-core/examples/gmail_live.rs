//! A probe of a real Gmail account, for checking the Gmail backend's
//! assumptions against Google: it signs in with the refresh token saved for
//! an address in the Keychain (`doormat account add --gmail`) and prints
//! structure and metadata only, never message text or any token.
//!
//! ```text
//! cargo run --release -p doormat-core --example gmail_live -- <address> <command> [args]
//!   profile                      address, totals, history id
//!   counts                       messages per system label
//!   pages <n> <size>             the first n listing pages: their tokens and ids
//!   token-test                   are page tokens offsets? (inserts one test message)
//!   insert <subject>             a test message into INBOX, unread; prints its id
//!   labels <id>                  a message's label ids
//!   modify <id> [+L|-L ...]      add or remove labels
//!   untrash <id>                 untrash, printing the status and the labels after
//!   shape <id>                   the MIME tree and header names of a message
//!   raw-check <id>               are header values in `full` format decoded?
//!   scan <n>                     shapes of the n newest messages, summarised
//!   history <start>              history records after a history id
//!   label-create <name> / label-delete <id> / label-find <name>
//! ```
//!
//! Writes (insert, modify, untrash, labels) are meant for test messages and
//! labels the prober made itself. `DOORMAT_KEYCHAIN` names another keychain.

use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use doormat_core::{KeychainSecrets, SecretStore};
use serde_json::{Value, json};

type Res<T> = Result<T, String>;

struct Gmail {
    http: reqwest::Client,
    token: String,
}

impl Gmail {
    async fn new(address: &str) -> Res<Self> {
        let secrets = match std::env::var_os("DOORMAT_KEYCHAIN").filter(|p| !p.is_empty()) {
            Some(file) => KeychainSecrets::with("doormat", Some(file.into())),
            None => KeychainSecrets::new(),
        };
        // The client named in the account's sign-in, else the only one; the
        // item of an earlier build is read where it is, never moved here.
        let item = secrets.get(address).map_err(|e| e.to_string())?;
        let named = item
            .as_ref()
            .and_then(|i| serde_json::from_str::<Value>(i.expose()).ok())
            .and_then(|v| v["client"].as_str().map(str::to_owned));
        let client = match secrets.get(doormat_core::google::LEGACY_CLIENT_ITEM).map_err(|e| e.to_string())? {
            Some(old) if named.is_none() => doormat_gmail::GoogleClient::from_google_json(old.expose())?,
            _ => doormat_core::google::choose_client(&secrets, named.as_deref()).map_err(|e| e.to_string())?.client,
        };
        let item = secrets
            .get(address)
            .map_err(|e| e.to_string())?
            .ok_or("no sign-in saved for that address")?;
        let v: Value = serde_json::from_str(item.expose()).map_err(|_| "the saved item is not a Google sign-in")?;
        let refresh = v["refresh_token"].as_str().ok_or("the saved item has no refresh token")?;
        let http = reqwest::Client::new();
        let mut form = vec![
            ("grant_type", "refresh_token".to_owned()),
            ("refresh_token", refresh.to_owned()),
            ("client_id", client.client_id.clone()),
        ];
        if let Some(s) = &client.client_secret {
            form.push(("client_secret", s.clone()));
        }
        let body: String = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(&form).finish();
        let r = http
            .post(&client.token_uri)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = r.status();
        let v: Value = r.json().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(format!("refresh failed: {status} {}", v["error"]));
        }
        eprintln!(
            "refresh: ok, access token for {} s, scope {}, new refresh token issued: {}",
            v["expires_in"],
            v["scope"],
            v.get("refresh_token").is_some()
        );
        Ok(Gmail {
            http,
            token: v["access_token"].as_str().ok_or("no access token")?.to_owned(),
        })
    }

    async fn call(&self, method: reqwest::Method, path: &str, query: &[(&str, String)], body: Option<Value>) -> (u16, Value, Option<String>) {
        let mut url = reqwest::Url::parse(&format!("https://gmail.googleapis.com/gmail/v1/users/me/{path}")).unwrap();
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let mut req = self.http.request(method, url).bearer_auth(&self.token);
        if let Some(b) = body {
            req = req.json(&b);
        } else {
            req = req.header("content-length", "0");
        }
        match req.send().await {
            Ok(r) => {
                let status = r.status().as_u16();
                let retry = r.headers().get("retry-after").and_then(|v| v.to_str().ok()).map(str::to_owned);
                let text = r.text().await.unwrap_or_default();
                (status, serde_json::from_str(&text).unwrap_or(Value::Null), retry)
            }
            Err(e) => (0, json!({ "transport": e.to_string() }), None),
        }
    }

    async fn get(&self, path: &str, query: &[(&str, String)]) -> Res<Value> {
        let (s, v, retry) = self.call(reqwest::Method::GET, path, query, None).await;
        if s == 200 {
            Ok(v)
        } else {
            Err(format!("GET {path}: {s} reason={} status={} {} retry-after={retry:?}", v["error"]["errors"][0]["reason"], v["error"]["status"], v["error"]["message"]))
        }
    }

    async fn post(&self, path: &str, body: Option<Value>) -> Res<Value> {
        let (s, v, retry) = self.call(reqwest::Method::POST, path, &[], body).await;
        if s == 200 || s == 204 {
            Ok(v)
        } else {
            Err(format!("POST {path}: {s} {} retry-after={retry:?}", v["error"]["message"]))
        }
    }

    async fn page(&self, size: usize, token: Option<&str>) -> Res<(Vec<String>, Option<String>)> {
        let mut q = vec![("maxResults", size.to_string()), ("includeSpamTrash", "true".into())];
        if let Some(t) = token {
            q.push(("pageToken", t.to_owned()));
        }
        let v = self.get("messages", &q).await?;
        let ids = v["messages"].as_array().map(|a| a.iter().filter_map(|m| m["id"].as_str().map(str::to_owned)).collect()).unwrap_or_default();
        Ok((ids, v["nextPageToken"].as_str().map(str::to_owned)))
    }

    async fn labels(&self, id: &str) -> Res<Vec<String>> {
        let v = self.get(&format!("messages/{id}"), &[("format", "minimal".into())]).await?;
        Ok(v["labelIds"].as_array().map(|a| a.iter().filter_map(|l| l.as_str().map(str::to_owned)).collect()).unwrap_or_default())
    }

    async fn insert(&self, subject: &str) -> Res<String> {
        let raw = format!(
            "From: Doormat test <doormat-test@example.invalid>\r\nTo: me\r\nSubject: {subject}\r\n\
             Message-ID: <{}@doormat.invalid>\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n\
             A test message inserted by Doormat's live probe. Safe to delete.\r\n",
            subject.replace(' ', "-")
        );
        let v = self
            .post(
                "messages?internalDateSource=receivedTime",
                Some(json!({ "raw": URL_SAFE_NO_PAD.encode(raw), "labelIds": ["INBOX", "UNREAD"] })),
            )
            .await?;
        Ok(v["id"].as_str().unwrap_or_default().to_owned())
    }
}

/// The MIME tree as structure only.
fn shape(part: &Value, depth: usize, out: &mut Vec<String>) {
    let headers = part["headers"].as_array().cloned().unwrap_or_default();
    let h = |n: &str| headers.iter().find(|x| x["name"].as_str().is_some_and(|k| k.eq_ignore_ascii_case(n))).and_then(|x| x["value"].as_str()).unwrap_or("");
    let ct = h("Content-Type");
    let charset = ct.split(';').find_map(|p| p.trim().strip_prefix("charset=")).unwrap_or("-").trim_matches('"').to_ascii_lowercase();
    let disp = h("Content-Disposition").split(';').next().unwrap_or("").trim().to_owned();
    out.push(format!(
        "{}{} part={} charset={} disp={} filename={} cid={} data={} attachmentId={} size={} cte={}",
        "  ".repeat(depth),
        part["mimeType"].as_str().unwrap_or("?"),
        part["partId"].as_str().unwrap_or("?"),
        charset,
        if disp.is_empty() { "-" } else { &disp },
        part["filename"].as_str().is_some_and(|f| !f.is_empty()),
        !h("Content-ID").is_empty(),
        part["body"]["data"].as_str().map_or(0, str::len),
        part["body"]["attachmentId"].is_string(),
        part["body"]["size"],
        h("Content-Transfer-Encoding"),
    ));
    for c in part["parts"].as_array().into_iter().flatten() {
        shape(c, depth + 1, out);
    }
}

fn walk_parts<'a>(part: &'a Value, out: &mut Vec<&'a Value>) {
    out.push(part);
    for c in part["parts"].as_array().into_iter().flatten() {
        walk_parts(c, out);
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(e) = run().await {
        eprintln!("gmail_live: {e}");
        std::process::exit(1);
    }
}

async fn run() -> Res<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (address, command) = (args.first().ok_or("address?")?, args.get(1).ok_or("command?")?);
    let arg = |i: usize| args.get(i).cloned().ok_or_else(|| format!("{command} needs more arguments"));
    let g = Gmail::new(address).await?;
    match command.as_str() {
        "profile" => {
            let v = g.get("profile", &[]).await?;
            println!("email={} messagesTotal={} threadsTotal={} historyId={}", v["emailAddress"], v["messagesTotal"], v["threadsTotal"], v["historyId"]);
        }
        "counts" => {
            for l in ["INBOX", "UNREAD", "STARRED", "SPAM", "TRASH", "SENT", "DRAFT", "CHAT", "IMPORTANT"] {
                match g.get(&format!("labels/{l}"), &[]).await {
                    Ok(v) => println!("{l}: total={} unread={}", v["messagesTotal"], v["messagesUnread"]),
                    Err(e) => println!("{l}: {e}"),
                }
            }
            let v = g.get("labels", &[]).await?;
            let user = v["labels"].as_array().map_or(0, |a| a.iter().filter(|l| l["type"] == "user").count());
            println!("user labels: {user}");
        }
        "pages" => {
            let (n, size): (usize, usize) = (arg(2)?.parse().map_err(|_| "n")?, arg(3)?.parse().map_err(|_| "size")?);
            let mut token: Option<String> = None;
            for i in 0..n {
                let (ids, next) = g.page(size, token.as_deref()).await?;
                println!("page {i}: token-in={:?} ids={} first={:?} last={:?} next={:?}", token, ids.len(), ids.first(), ids.last(), next);
                token = next;
                if token.is_none() {
                    break;
                }
            }
        }
        "token-test" => {
            let (p1, t1) = g.page(5, None).await?;
            let t1 = t1.ok_or("one page only")?;
            let (p2, _) = g.page(5, Some(&t1)).await?;
            let id = g.insert(&format!("Doormat live test token {}", std::process::id())).await?;
            let (p1b, _) = g.page(5, None).await?;
            let (p2b, _) = g.page(5, Some(&t1)).await?;
            println!("inserted {id}; new top is it: {}", p1b.first() == Some(&id));
            println!("page2 before: {p2:?}");
            println!("page2 after:  {p2b:?}");
            println!("page1 last before: {:?}", p1.last());
            println!(
                "verdict: {}",
                if p2b == p2 {
                    "the token holds its place (keyset): an insertion above it shifts nothing"
                } else if p2b.first() == p1.last() {
                    "the token is an offset: the insertion pushed page 1's last message onto page 2"
                } else {
                    "something else (mail arrived meanwhile?)"
                }
            );
        }
        "insert" => println!("{}", g.insert(&arg(2)?).await?),
        "labels" => println!("{:?}", g.labels(&arg(2)?).await?),
        "modify" => {
            let id = arg(2)?;
            let (mut add, mut remove) = (Vec::new(), Vec::new());
            for a in &args[3..] {
                match a.split_at(1) {
                    ("+", l) => add.push(l.to_owned()),
                    ("-", l) => remove.push(l.to_owned()),
                    _ => return Err(format!("{a}: +LABEL or -LABEL")),
                }
            }
            g.post(&format!("messages/{id}/modify"), Some(json!({ "addLabelIds": add, "removeLabelIds": remove }))).await?;
            println!("{:?}", g.labels(&id).await?);
        }
        "untrash" | "trash" => {
            let id = arg(2)?;
            let (s, v, _) = g.call(reqwest::Method::POST, &format!("messages/{id}/{command}"), &[], None).await;
            println!("status={s} labels-in-response={} error={}", v["labelIds"], v["error"]["message"]);
            println!("labels now: {:?}", g.labels(&id).await?);
        }
        "shape" => {
            let v = g.get(&format!("messages/{}", arg(2)?), &[("format", "full".into())]).await?;
            println!("labels={} sizeEstimate={} internalDate={}", v["labelIds"], v["sizeEstimate"], v["internalDate"].is_string());
            let mut lines = Vec::new();
            shape(&v["payload"], 0, &mut lines);
            for l in lines {
                println!("{l}");
            }
            let mut names: BTreeMap<String, usize> = BTreeMap::new();
            for h in v["payload"]["headers"].as_array().into_iter().flatten() {
                *names.entry(h["name"].as_str().unwrap_or("?").to_owned()).or_default() += 1;
            }
            println!("headers: {names:?}");
        }
        "raw-check" => {
            let id = arg(2)?;
            let full = g.get(&format!("messages/{id}"), &[("format", "full".into())]).await?;
            let raw = g.get(&format!("messages/{id}"), &[("format", "raw".into())]).await?;
            let bytes = base64::engine::general_purpose::URL_SAFE.decode(raw["raw"].as_str().unwrap_or_default()).map_err(|e| e.to_string())?;
            let head_end = bytes.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(bytes.len().min(20_000));
            let head = String::from_utf8_lossy(&bytes[..head_end]).to_string();
            let unfolded = head.replace("\r\n ", " ").replace("\r\n\t", " ");
            for name in ["Subject", "From", "To"] {
                let raw_v = unfolded.lines().find(|l| l.to_ascii_lowercase().starts_with(&format!("{}:", name.to_ascii_lowercase()))).unwrap_or("");
                let full_v = full["payload"]["headers"].as_array().into_iter().flatten()
                    .find(|h| h["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name)))
                    .and_then(|h| h["value"].as_str()).unwrap_or("");
                println!(
                    "{name}: raw has encoded words={} raw non-ascii={} | full has encoded words={} full non-ascii={} full==raw value: {}",
                    raw_v.contains("=?"), !raw_v.is_ascii(), full_v.contains("=?"), !full_v.is_ascii(),
                    raw_v.split_once(':').map(|(_, r)| r.trim()) == Some(full_v.trim())
                );
            }
            // Body bytes: does `full` return them in the part's charset?
            let mut parts = Vec::new();
            walk_parts(&full["payload"], &mut parts);
            for p in parts {
                let ct = p["headers"].as_array().into_iter().flatten().find(|h| h["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case("Content-Type"))).and_then(|h| h["value"].as_str()).unwrap_or("");
                if let Some(d) = p["body"]["data"].as_str() {
                    let b = URL_SAFE_NO_PAD.decode(d.trim_end_matches('=')).unwrap_or_default();
                    println!("part {} {}: {} bytes, valid utf-8: {}, content-type charset: {}", p["partId"], p["mimeType"], b.len(), std::str::from_utf8(&b).is_ok(),
                        ct.split(';').find_map(|x| x.trim().strip_prefix("charset=")).unwrap_or("-"));
                }
            }
        }
        "scan" => {
            let n: usize = arg(2)?.parse().map_err(|_| "n")?;
            let mut token: Option<String> = None;
            let mut ids = Vec::new();
            while ids.len() < n {
                let (page, next) = g.page((n - ids.len()).min(100), token.as_deref()).await?;
                ids.extend(page);
                token = next;
                if token.is_none() {
                    break;
                }
            }
            let mut charsets: BTreeMap<String, usize> = BTreeMap::new();
            let mut types: BTreeMap<String, usize> = BTreeMap::new();
            let (mut fetched_bodies, mut encoded_subject, mut delivered, mut multi_delivered, mut files, mut inline_cid) = (Vec::new(), Vec::new(), 0, Vec::new(), Vec::new(), 0);
            for id in &ids {
                // About 90 full reads a minute: inside the per-user quota.
                tokio::time::sleep(std::time::Duration::from_millis(670)).await;
                let v = g.get(&format!("messages/{id}"), &[("format", "full".into())]).await?;
                let mut parts = Vec::new();
                walk_parts(&v["payload"], &mut parts);
                *types.entry(v["payload"]["mimeType"].as_str().unwrap_or("?").to_owned()).or_default() += 1;
                for p in &parts {
                    let mime = p["mimeType"].as_str().unwrap_or("");
                    let hs = p["headers"].as_array().cloned().unwrap_or_default();
                    let h = |n: &str| hs.iter().find(|x| x["name"].as_str().is_some_and(|k| k.eq_ignore_ascii_case(n))).and_then(|x| x["value"].as_str()).unwrap_or("").to_owned();
                    let has_name = p["filename"].as_str().is_some_and(|f| !f.is_empty());
                    if mime.starts_with("text/") && !has_name {
                        let cs = h("Content-Type").split(';').find_map(|x| x.trim().strip_prefix("charset=").map(|c| c.trim_matches('"').to_ascii_lowercase())).unwrap_or("-".into());
                        *charsets.entry(cs).or_default() += 1;
                        if p["body"]["attachmentId"].is_string() {
                            fetched_bodies.push((id.clone(), mime.to_owned(), p["body"]["size"].clone()));
                        }
                    }
                    if has_name {
                        files.push(id.clone());
                    }
                    if !h("Content-ID").is_empty() {
                        inline_cid += 1;
                    }
                }
                let top = v["payload"]["headers"].as_array().cloned().unwrap_or_default();
                let count = |n: &str| top.iter().filter(|x| x["name"].as_str().is_some_and(|k| k.eq_ignore_ascii_case(n))).count();
                if top.iter().any(|x| x["name"] == "Subject" && x["value"].as_str().is_some_and(|s| s.contains("=?"))) {
                    encoded_subject.push(id.clone());
                }
                if count("Delivered-To") > 0 {
                    delivered += 1;
                }
                if count("Delivered-To") > 1 {
                    multi_delivered.push(id.clone());
                }
            }
            files.dedup();
            println!("scanned {} messages; top-level types {types:?}", ids.len());
            println!("text body charsets: {charsets:?}");
            println!("text bodies delivered by attachment id: {} {:?}", fetched_bodies.len(), fetched_bodies.iter().take(5).collect::<Vec<_>>());
            println!("subjects still holding encoded words in full format: {} {:?}", encoded_subject.len(), encoded_subject.iter().take(5).collect::<Vec<_>>());
            println!("with Delivered-To: {delivered}; with several: {} {:?}", multi_delivered.len(), multi_delivered.iter().take(5).collect::<Vec<_>>());
            println!("with named files: {} {:?}; parts with Content-ID: {inline_cid}", files.len(), files.iter().take(5).collect::<Vec<_>>());
        }
        "charsets" => {
            // Which messages have body parts in a charset other than UTF-8
            // or ASCII, and are their bytes still in that charset?
            let n: usize = arg(2)?.parse().map_err(|_| "n")?;
            let mut token: Option<String> = None;
            let mut seen = 0;
            while seen < n {
                let (page, next) = g.page(100, token.as_deref()).await?;
                for id in &page {
                    seen += 1;
                    tokio::time::sleep(std::time::Duration::from_millis(670)).await;
                    let v = g.get(&format!("messages/{id}"), &[("format", "full".into())]).await?;
                    let mut parts = Vec::new();
                    walk_parts(&v["payload"], &mut parts);
                    for p in parts {
                        let ct = p["headers"].as_array().into_iter().flatten()
                            .find(|h| h["name"].as_str().is_some_and(|k| k.eq_ignore_ascii_case("Content-Type")))
                            .and_then(|h| h["value"].as_str()).unwrap_or("").to_ascii_lowercase();
                        let cs = ct.split(';').find_map(|x| x.trim().strip_prefix("charset=").map(|c| c.trim_matches('"').to_owned())).unwrap_or_default();
                        if cs.is_empty() || cs.contains("utf-8") || cs.contains("ascii") {
                            continue;
                        }
                        let b = p["body"]["data"].as_str().map(|d| URL_SAFE_NO_PAD.decode(d.trim_end_matches('=')).unwrap_or_default()).unwrap_or_default();
                        println!("{id} part {} {} charset={cs}: {} bytes, valid utf-8: {}, high bytes: {}", p["partId"], p["mimeType"], b.len(), std::str::from_utf8(&b).is_ok(), b.iter().filter(|c| **c >= 0x80).count());
                    }
                }
                token = next;
                if token.is_none() {
                    break;
                }
            }
        }
        "history" => {
            let mut q = vec![("startHistoryId", arg(2)?), ("maxResults", "500".into())];
            if let Ok(t) = arg(3) {
                q.push(("pageToken", t));
            }
            let v = g.get("history", &q).await?;
            println!("historyId={} next={:?}", v["historyId"], v["nextPageToken"].as_str());
            for r in v["history"].as_array().into_iter().flatten() {
                let ids = |k: &str| r[k].as_array().map(|a| a.iter().map(|x| format!("{}{}", x["message"]["id"].as_str().unwrap_or(""), if x["labelIds"].is_array() { format!("{}", x["labelIds"]) } else { String::new() })).collect::<Vec<_>>()).unwrap_or_default();
                let keys: Vec<&str> = r.as_object().map(|o| o.keys().map(String::as_str).collect()).unwrap_or_default();
                println!(
                    "{} keys={keys:?} messages={} added={:?} deleted={:?} labelsAdded={:?} labelsRemoved={:?}",
                    r["id"], r["messages"].as_array().map_or(0, Vec::len),
                    ids("messagesAdded"), ids("messagesDeleted"), ids("labelsAdded"), ids("labelsRemoved")
                );
            }
        }
        "label-create" => {
            let v = g.post("labels", Some(json!({ "name": arg(2)?, "labelListVisibility": "labelShow", "messageListVisibility": "show" }))).await?;
            println!("{}", v["id"]);
        }
        "label-find" => {
            let v = g.get("labels", &[]).await?;
            let name = arg(2)?;
            for l in v["labels"].as_array().into_iter().flatten().filter(|l| l["name"] == name.as_str()) {
                println!("{}", l["id"]);
            }
        }
        "label-delete" => {
            let (s, v, _) = g.call(reqwest::Method::DELETE, &format!("labels/{}", arg(2)?), &[], None).await;
            println!("status={s} {}", v["error"]["message"]);
        }
        other => return Err(format!("unknown command {other}")),
    }
    Ok(())
}
