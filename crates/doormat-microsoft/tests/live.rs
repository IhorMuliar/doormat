//! The real Graph API, for a manual run against a live mailbox:
//!
//! ```sh
//! DOORMAT_MS_TENANT=<guid> DOORMAT_MS_REFRESH=<refresh token> \
//!   cargo test -p doormat-microsoft --test live -- --ignored --nocapture
//! ```
//!
//! Nothing here writes to the mailbox except the two tests marked so; they
//! put things back.

use doormat_microsoft::{MsBackend, MsClient};
use doormat_model::Backend;

fn backend() -> Option<MsBackend> {
    let tenant = std::env::var("DOORMAT_MS_TENANT").ok()?;
    let refresh = std::env::var("DOORMAT_MS_REFRESH").ok()?;
    let client = MsClient::new(tenant).unwrap();
    Some(MsBackend::builder(client, refresh).build().unwrap())
}

#[tokio::test]
#[ignore]
async fn the_mailbox_lists_and_reads() {
    let Some(b) = backend() else { return };
    let who = b.account_address().await.unwrap();
    println!("account: {who:?}");
    let boxes = b.mailboxes().await.unwrap();
    for m in &boxes {
        println!("{:?} {} {}", m.role, m.remote_id, m.name);
    }
    assert!(boxes.iter().any(|m| m.role == doormat_model::Role::Inbox));
    assert!(boxes.iter().any(|m| m.role == doormat_model::Role::Archive));

    let mut cursor = None;
    let mut seen = 0;
    for _ in 0..40 {
        let c = b.changes(cursor.as_ref()).await.unwrap();
        seen += c.upserted.len();
        cursor = Some(c.cursor.clone());
        if !c.has_more {
            break;
        }
    }
    println!("listed {seen} messages");
    assert!(seen > 0, "the mailbox should have mail");

    let c = b.changes(cursor.as_ref()).await.unwrap();
    assert!(c.upserted.len() < 50, "a replayed feed should be quiet");

    let first: Vec<String> = b
        .changes(None)
        .await
        .unwrap()
        .upserted
        .into_iter()
        .take(3)
        .collect();
    for m in b.fetch(&first).await.unwrap() {
        println!("{:?} {:?} {:?} {:?} {:?}", m.received_at, m.subject, m.from, m.delivered_to, m.size);
    }
}

#[tokio::test]
#[ignore]
async fn a_message_can_be_flagged_seen_and_put_away() {
    use doormat_model::Action;
    let Some(b) = backend() else { return };
    let id = b
        .changes(None)
        .await
        .unwrap()
        .upserted
        .into_iter()
        .next()
        .expect("a message to act on");
    b.apply(&id, &Action::SetSeen(false)).await.unwrap();
    b.apply(&id, &Action::SetFlagged(true)).await.unwrap();
    let after = b.fetch(&[id.clone()]).await.unwrap();
    println!("seen={} flagged={}", after[0].seen, after[0].flagged);
    assert!(after[0].flagged && !after[0].seen);
    b.apply(&id, &Action::SetSeen(true)).await.unwrap();
    b.apply(&id, &Action::SetFlagged(false)).await.unwrap();
}

#[tokio::test]
#[ignore]
async fn identities_name_the_account() {
    let Some(b) = backend() else { return };
    let ids = b.identities().await.unwrap();
    println!("{ids:?}");
    assert_eq!(ids.len(), 1);
}

#[tokio::test]
#[ignore]
async fn one_message_in_full() {
    let Some(_b) = backend() else { return };
    let http = reqwest::Client::new();
    let at = std::env::var("DOORMAT_MS_ACCESS").unwrap();
    let id = std::env::var("DOORMAT_MS_ID").unwrap();
    let url = format!("https://graph.microsoft.com/v1.0/me/messages/{id}?$select=id,from,toRecipients,subject,body,size,internetMessageId");
    let r = http
        .get(url)
        .header("Prefer", "outlook.body-content-type=\"text\"")
        .bearer_auth(at)
        .send()
        .await
        .unwrap();
    println!("{}", r.text().await.unwrap());
}

#[tokio::test]
#[ignore]
async fn the_feed_runs_to_the_end() {
    let Some(b) = backend() else { return };
    let mut cursor = None;
    let mut total = 0usize;
    let mut calls = 0;
    loop {
        let c = b.changes(cursor.as_ref()).await.unwrap();
        calls += 1;
        total += c.upserted.len();
        cursor = Some(c.cursor.clone());
        println!("call {calls}: +{} has_more={}", c.upserted.len(), c.has_more);
        if !c.has_more || calls > 40 {
            break;
        }
    }
    println!("total {total} in {calls} calls");
}
