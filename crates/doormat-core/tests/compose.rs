//! Who the owner sends from, what a reply starts as, search's link chip
//! and file senders, and the board's pins, on a store filled by hand.

mod common;

use doormat_core::{Draft, Local, SearchOptions, SenderKind, UserAction};
use doormat_model::{Address, AccountKind, AttachmentMeta, FetchedMessage, Link};
use doormat_store::{AccountId, Body, Store};

const ME: &str = "me@doormat.test";

struct World {
    _dir: tempfile::TempDir,
    local: Local,
    store: Store,
    jmap: AccountId,
    gmail: AccountId,
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("doormat.db");
    let local = Local::open(&db).unwrap();
    let mut store = Store::open(&db).unwrap();
    let jmap = store.add_account(AccountKind::Jmap, ME, Some("http://127.0.0.1:1")).unwrap();
    let gmail = store.add_account(AccountKind::Gmail, "owner@gmail.example", None).unwrap();
    for a in [jmap, gmail] {
        store.set_mailboxes(a, &common::mailboxes()).unwrap();
    }
    World { _dir: dir, local, store, jmap, gmail }
}

fn addr(email: &str) -> Address {
    Address { name: None, email: email.into() }
}

impl World {
    fn put(&mut self, account: AccountId, m: FetchedMessage, body: Body<'_>) -> i64 {
        let mut b = self.store.begin_sync(account).unwrap();
        let up = b.upsert(&m, &body).unwrap();
        b.commit().unwrap();
        up.id.0
    }

    fn mail(&mut self, remote: &str, delivered: Option<&str>, to: &[&str]) -> i64 {
        let m = FetchedMessage {
            remote_id: remote.into(),
            thread_id: Some(format!("t-{remote}")),
            mailbox_ids: vec![common::INBOX.into()],
            received_at: 1_800_000_000,
            message_id: Some(format!("{remote}@shop.example")),
            references: vec!["root@shop.example".into()],
            from: vec![Address { name: Some("Pen Store".into()), email: "orders@penstore.example".into() }],
            to: to.iter().map(|t| addr(t)).collect(),
            delivered_to: delivered.map(str::to_owned),
            subject: "Order 58213 has shipped".into(),
            ..Default::default()
        };
        let account = self.jmap;
        self.put(account, m, Body::text("Your order has shipped."))
    }
}

#[test]
fn senders_are_accounts_then_identities_then_arrival_addresses_with_domains() {
    let mut w = world();
    w.local.set_send_domains(w.jmap.0, &["doormat.test".into(), "@Example.org.".into()]).unwrap();
    assert!(w.local.set_send_domains(w.gmail.0, &["gmail.example".into()]).is_err(), "Gmail sends only verified addresses");
    assert!(w.local.set_send_domains(w.jmap.0, &["not a domain".into()]).is_err());
    w.local.set_send_domains(w.jmap.0, &["doormat.test".into(), "example.org".into()]).unwrap();
    w.store
        .set_account_setting(
            w.jmap,
            "identities",
            Some(r#"[{"email":"me@doormat.test","name":"Me"},{"email":"hello@doormat.test","name":null},{"email":"*@wild.example","name":null}]"#),
        )
        .unwrap();
    w.store.set_account_setting(w.gmail, "identities", Some(r#"[{"email":"alias@gmail.example","name":"Owner"}]"#)).unwrap();
    w.mail("m1", Some("penstore@doormat.test"), &["penstore@doormat.test"]);
    w.mail("m2", Some("PENSTORE@doormat.test"), &["penstore@doormat.test"]);
    w.mail("m3", Some("someone@elsewhere.example"), &["someone@elsewhere.example"]);
    let c = w.local.senders().unwrap();
    let list: Vec<(&str, SenderKind, i64)> = c.addresses.iter().map(|a| (a.address.as_str(), a.kind, a.account_id)).collect();
    assert_eq!(
        list,
        [
            (ME, SenderKind::Account, w.jmap.0),
            ("owner@gmail.example", SenderKind::Account, w.gmail.0),
            ("hello@doormat.test", SenderKind::Identity, w.jmap.0),
            ("alias@gmail.example", SenderKind::Identity, w.gmail.0),
            ("penstore@doormat.test", SenderKind::Arrival, w.jmap.0),
        ]
    );
    let domains: Vec<&str> = c.domains.iter().map(|d| d.domain.as_str()).collect();
    assert_eq!(domains, ["wild.example", "doormat.test", "example.org"]);
}

#[test]
fn a_reply_goes_from_the_address_it_was_sent_to() {
    let mut w = world();
    w.local.set_send_domains(w.jmap.0, &["doormat.test".into()]).unwrap();
    // Delivered to an alias on the owner's domain.
    let id = w.mail("m1", Some("penstore@doormat.test"), &["penstore@doormat.test"]);
    let d = w.local.reply_draft(id).unwrap();
    assert_eq!(
        d,
        Draft {
            reply_to: Some(id),
            from: Some("penstore@doormat.test".into()),
            from_is_arrival: true,
            account: Some(w.jmap.0),
            to: vec!["orders@penstore.example".into()],
            subject: "Re: Order 58213 has shipped".into(),
            text: String::new(),
            files: vec![],
        }
    );
    // Delivered somewhere the owner does not send from (a list): the first
    // To address that is the owner's.
    let id = w.mail("m2", Some("list@lists.example"), &["list@lists.example", ME]);
    let d = w.local.reply_draft(id).unwrap();
    assert_eq!((d.from.as_deref(), d.from_is_arrival), (Some(ME), false));
    // Nothing of the owner's: no From, the picker opens.
    let id = w.mail("m3", None, &["stranger@else.example"]);
    assert_eq!(w.local.reply_draft(id).unwrap().from, None);
    assert!(matches!(w.local.reply_draft(9999), Err(doormat_core::CoreError::UnknownMessage(9999))));
}

#[test]
fn a_reply_goes_through_the_account_that_received_it_even_when_another_sends_the_address() {
    let mut w = world();
    // The JMAP account's own address is also a verified alias of the Gmail
    // account, which received the mail.
    w.store.set_account_setting(w.gmail, "identities", Some(r#"[{"email":"me@doormat.test","name":null}]"#)).unwrap();
    w.local.set_send_domains(w.jmap.0, &["doormat.test".into()]).unwrap();
    let m = FetchedMessage {
        remote_id: "g1".into(),
        thread_id: Some("gmail-thread".into()),
        mailbox_ids: vec![common::INBOX.into()],
        received_at: 1_800_000_000,
        message_id: Some("g1@shop.example".into()),
        from: vec![addr("orders@penstore.example")],
        to: vec![addr(ME)],
        delivered_to: Some(ME.into()),
        subject: "Your order".into(),
        ..Default::default()
    };
    let gmail = w.gmail;
    let id = w.put(gmail, m, Body::text("x"));
    let d = w.local.reply_draft(id).unwrap();
    assert_eq!((d.from.as_deref(), d.account), (Some(ME), Some(w.gmail.0)));
    let entry = w.local.queue_send(&d, std::time::Duration::from_secs(60)).unwrap();
    let e = w.local.outbox().unwrap().into_iter().find(|e| e.id.0 == entry).unwrap();
    let payload: serde_json::Value = serde_json::from_str(&e.payload).unwrap();
    assert_eq!(e.account, w.gmail, "the receiving account sends it");
    assert_eq!(payload["thread_id"], "gmail-thread", "so it stays in its thread");
    // Without an account named, a reply still prefers the receiving one.
    let entry = w.local.queue_send(&Draft { account: None, ..d.clone() }, std::time::Duration::from_secs(60)).unwrap();
    assert_eq!(w.local.outbox().unwrap().into_iter().find(|e| e.id.0 == entry).unwrap().account, w.gmail);

    // A From the receiving account cannot send as moves the reply to the
    // account that can; the window asks first, to say so.
    assert_eq!(w.local.sending_account(Some(w.gmail.0), "shop@doormat.test").unwrap(), Some(w.jmap.0));
    assert_eq!(w.local.sending_account(Some(w.gmail.0), ME).unwrap(), Some(w.gmail.0));
    assert_eq!(w.local.sending_account(None, ME).unwrap(), Some(w.jmap.0));
    assert_eq!(w.local.sending_account(Some(w.gmail.0), "x@nowhere.example").unwrap(), None);
    let moved = Draft { from: Some("shop@doormat.test".into()), from_is_arrival: false, ..d };
    let entry = w.local.queue_send(&moved, std::time::Duration::from_secs(60)).unwrap();
    let e = w.local.outbox().unwrap().into_iter().find(|e| e.id.0 == entry).unwrap();
    let payload: serde_json::Value = serde_json::from_str(&e.payload).unwrap();
    assert_eq!(e.account, w.jmap);
    assert!(payload["thread_id"].is_null(), "another account's thread id means nothing here");

    // Back to a From the receiving account sends, with the account the
    // window worked out for the From before (stale): the core decides from
    // the From and the receiving account, so it goes through Gmail again.
    let back = Draft { from: Some(ME.into()), account: Some(w.jmap.0), ..moved.clone() };
    let entry = w.local.queue_send(&back, std::time::Duration::from_secs(60)).unwrap();
    assert_eq!(w.local.outbox().unwrap().into_iter().find(|e| e.id.0 == entry).unwrap().account, w.gmail);

    // A reply that comes back (taken back) remembers the receiving account,
    // not the one its last attempt went through.
    let moved_entry = w.local.queue_send(&moved, std::time::Duration::from_secs(60)).unwrap();
    assert!(w.local.cancel_outgoing(moved_entry).unwrap());
    let u = w.local.unfinished_drafts().unwrap().into_iter().find(|u| u.id == moved_entry).unwrap();
    assert_eq!(w.local.outbox().unwrap().into_iter().find(|e| e.id.0 == moved_entry).unwrap().account, w.jmap);
    assert_eq!(u.draft.account, Some(w.gmail.0), "the receiving account");
}

#[test]
fn a_reply_goes_to_reply_to_with_one_re() {
    let mut w = world();
    let m = FetchedMessage {
        remote_id: "r".into(),
        mailbox_ids: vec![common::INBOX.into()],
        received_at: 1_800_000_000,
        from: vec![addr("noreply@shop.example")],
        reply_to: vec![addr("help@shop.example"), addr("desk@shop.example")],
        to: vec![addr(ME)],
        subject: "RE: your question".into(),
        ..Default::default()
    };
    let account = w.jmap;
    let id = w.put(account, m, Body::text("x"));
    let d = w.local.reply_draft(id).unwrap();
    assert_eq!(d.to, ["help@shop.example", "desk@shop.example"]);
    assert_eq!(d.subject, "RE: your question");
    assert_eq!(d.from.as_deref(), Some(ME));
}

#[test]
fn a_reply_is_threaded_with_its_headers() {
    let mut w = world();
    let id = w.mail("m1", Some(ME), &[ME]);
    let mut d = w.local.reply_draft(id).unwrap();
    d.text = "Thanks!".into();
    let entry = w.local.queue_send(&d, std::time::Duration::from_secs(60)).unwrap();
    let e = w.local.outbox().unwrap().into_iter().find(|e| e.id.0 == entry).unwrap();
    let payload: serde_json::Value = serde_json::from_str(&e.payload).unwrap();
    assert_eq!(payload["thread_id"], "t-m1");
    assert_eq!(payload["reply_to"], id);
    let raw = std::fs::read(
        w.local.outbox_dir().join(payload["folder"].as_str().unwrap()).join("message.eml"),
    )
    .unwrap();
    let raw = String::from_utf8(raw).unwrap();
    assert!(raw.contains("In-Reply-To: <m1@shop.example>\r\n"), "{raw}");
    assert!(raw.contains("References: <root@shop.example> <m1@shop.example>\r\n"), "{raw}");
    assert!(raw.contains("Subject: Re: Order 58213 has shipped\r\n"));
    assert!(raw.contains("From: me@doormat.test\r\n") || raw.contains("<me@doormat.test>"));
    // It does not put the replied letter away: the window does.
    assert_eq!(w.local.message(id).unwrap().unwrap().summary.location, doormat_core::Location::Inbox);
    assert!(w.local.cancel_outgoing(entry).unwrap());
}

#[test]
fn search_hits_carry_the_one_useful_link() {
    let mut w = world();
    let text = "Your parcel is on its way. Track parcel. Unsubscribe here. Privacy";
    let links = [
        Link { start: 27, end: 39, url: "https://post.example/track/2045".into() },
        Link { start: 41, end: 52, url: "https://post.example/u?x=1".into() },
        Link { start: 59, end: 66, url: "https://post.example/privacy".into() },
    ];
    let m = FetchedMessage {
        remote_id: "p".into(),
        mailbox_ids: vec![common::ARCHIVE.into()],
        received_at: 1_800_000_000,
        subject: "Parcel 2045 is at branch 14".into(),
        ..Default::default()
    };
    let account = w.jmap;
    w.put(account, m, Body { links: &links, ..Body::text(text) });
    let two = [
        Link { start: 0, end: 4, url: "https://a.example/1".into() },
        Link { start: 5, end: 9, url: "https://b.example/2".into() },
    ];
    let m = FetchedMessage {
        remote_id: "q".into(),
        mailbox_ids: vec![common::ARCHIVE.into()],
        received_at: 1_800_000_100,
        subject: "Parcel news".into(),
        ..Default::default()
    };
    w.put(account, m, Body { links: &two, ..Body::text("View this or that") });
    let page = w.local.search_page("parcel", &SearchOptions::default(), 10, None).unwrap();
    assert_eq!(page.hits.len(), 2);
    let link = |subject: &str| page.hits.iter().find(|h| h.summary.subject == subject).unwrap().link.clone();
    let one = link("Parcel 2045 is at branch 14").expect("one useful link");
    assert_eq!((one.label.as_str(), one.url.as_str()), ("Track parcel", "https://post.example/track/2045"));
    assert_eq!(link("Parcel news"), None, "two candidates: no chip");
}

#[test]
fn the_list_carries_the_file_name_and_the_link_but_never_a_junk_link() {
    let mut w = world();
    let links = [Link { start: 0, end: 12, url: "https://post.example/track/2045".into() }];
    let mut put = |remote: &str, mailbox: &str, code: Option<&str>| {
        let m = FetchedMessage {
            remote_id: remote.into(),
            mailbox_ids: vec![mailbox.into()],
            received_at: 1_800_000_000,
            subject: remote.into(),
            attachments: vec![
                AttachmentMeta {
                    remote_ref: "logo".into(),
                    name: Some("logo.png".into()),
                    mime_type: "image/png".into(),
                    size: 1,
                    inline: true,
                },
                AttachmentMeta {
                    remote_ref: "pdf".into(),
                    name: Some("ticket.pdf".into()),
                    mime_type: "application/pdf".into(),
                    size: 1,
                    inline: false,
                },
            ],
            ..Default::default()
        };
        let account = w.jmap;
        w.put(account, m, Body { links: &links, code, ..Body::text("Track parcel") })
    };
    let (plain, coded, junk) =
        (put("plain", common::INBOX, None), put("coded", common::INBOX, Some("482913")), put("junk", common::JUNK, None));
    let list = w.local.catch_up(10).unwrap();
    let row = |id: i64| list.inbox.iter().chain(&list.unseen_junk).find(|r| r.id == id).unwrap();
    assert_eq!(row(plain).link.as_ref().map(|l| l.label.as_str()), Some("Track parcel"));
    assert_eq!(row(plain).file_name.as_deref(), Some("ticket.pdf"), "not the inline image");
    assert_eq!(row(coded).link, None, "the code is its chip");
    assert_eq!(row(junk).link, None);
}

#[test]
fn only_a_whole_copy_of_a_mail_has_its_key_and_invites_are_not_listed() {
    let mut w = world();
    let mut put = |remote: &str, gmail: bool, mailbox: &str, text: &str, url: &str| {
        let file = |name: &str, mime: &str| AttachmentMeta {
            remote_ref: name.into(),
            name: Some(name.into()),
            mime_type: mime.into(),
            size: 10,
            inline: false,
        };
        let m = FetchedMessage {
            remote_id: remote.into(),
            mailbox_ids: vec![mailbox.into()],
            received_at: 1_800_000_000,
            message_id: Some("one@shop.example".into()),
            from: vec![addr("orders@shop.example")],
            subject: "Order".into(),
            attachments: vec![file("agenda.pdf", "application/pdf"), file("invite.ics", "text/calendar")],
            ..Default::default()
        };
        let links = [Link { start: 0, end: 4, url: url.into() }];
        let account = if gmail { w.gmail } else { w.jmap };
        w.put(account, m, Body { links: &links, ..Body::text(text) })
    };
    let original = put("a", true, common::INBOX, "Open it", "https://shop.example/1");
    let copy = put("b", false, common::INBOX, "Open it", "https://shop.example/1");
    let other_text = put("c", false, common::INBOX, "Open this", "https://shop.example/1");
    let other_link = put("d", false, common::INBOX, "Open it", "https://evil.example/1");
    let list = w.local.catch_up(10).unwrap();
    let key = |id: i64| list.inbox.iter().find(|r| r.id == id).unwrap().copy_key;
    assert!(key(original).is_some());
    assert_eq!(key(original), key(copy));
    assert_ne!(key(original), key(other_text), "the same Message-ID is not enough");
    assert_ne!(key(original), key(other_link), "nor the same text with another link");
    let names = |q: &str| -> Vec<_> {
        let page = w.local.file_page(q, &SearchOptions::default(), 20, None).unwrap();
        page.files.into_iter().filter_map(|f| f.file.name).collect()
    };
    assert_eq!(names(""), ["agenda.pdf"; 4], "the invite is left out, the file beside it is not");
    assert!(names("invite").contains(&"invite.ics".to_owned()), "typing finds it");
}

#[test]
fn file_search_counts_senders_and_filters_by_one() {
    let mut w = world();
    let file = |n: u32| AttachmentMeta {
        remote_ref: format!("blob{n}"),
        name: Some(format!("receipt-{n}.pdf")),
        mime_type: "application/pdf".into(),
        size: 100,
        inline: false,
    };
    for (i, sender) in ["orders@penstore.example", "orders@penstore.example", "Orders@PenStore.example", "bills@power.example"]
        .iter()
        .enumerate()
    {
        let m = FetchedMessage {
            remote_id: format!("f{i}"),
            mailbox_ids: vec![common::ARCHIVE.into()],
            received_at: 1_800_000_000 + i as i64,
            from: vec![addr(sender)],
            subject: "Receipt".into(),
            attachments: vec![file(i as u32)],
            ..Default::default()
        };
        let account = w.jmap;
        w.put(account, m, Body::text("x"));
    }
    let page = w.local.file_page("receipt", &SearchOptions::default(), 2, None).unwrap();
    assert_eq!(page.files.len(), 2, "a page");
    let counts: Vec<(String, u64)> = page.senders.iter().map(|s| (s.email.to_ascii_lowercase(), s.messages)).collect();
    assert_eq!(counts, [("orders@penstore.example".to_owned(), 3), ("bills@power.example".to_owned(), 1)]);
    let only = SearchOptions { sender: Some("bills@power.example".into()), ..SearchOptions::default() };
    let page = w.local.file_page("", &only, 10, None).unwrap();
    assert_eq!(page.files.len(), 1);
    assert_eq!(page.files[0].file.name.as_deref(), Some("receipt-3.pdf"));
}

#[test]
fn a_pin_whose_day_is_already_over_never_comes_down_by_itself() {
    let mut w = world();
    let day = 86_400;
    let now = doormat_core::engine::system_now();
    // The board was last checked a week ago (the app was closed since).
    w.store.take_down_expired(now - 7 * day).unwrap();
    let m = |remote: &str, until: i64| {
        (
            FetchedMessage {
                remote_id: remote.into(),
                mailbox_ids: vec![common::INBOX.into()],
                received_at: now - 10 * day,
                subject: remote.into(),
                ..Default::default()
            },
            until,
        )
    };
    let (past, until_past) = m("past", (now / day - 3) * day);
    let (soon, until_soon) = m("soon", (now / day + 3) * day);
    let account = w.jmap;
    let past = w.put(account, past, Body { until: Some(until_past), ..Body::text("x") });
    let soon = w.put(account, soon, Body { until: Some(until_soon), ..Body::text("x") });
    // Pinned now, three days after its day.
    w.local.apply(past, UserAction::Pin).unwrap();
    w.local.apply(soon, UserAction::Pin).unwrap();
    let b = w.local.board(10).unwrap();
    assert_eq!(b.dated.iter().map(|r| r.id).collect::<Vec<_>>(), [soon]);
    assert_eq!(b.undated.iter().map(|r| r.id).collect::<Vec<_>>(), [past], "an expired date counts as no date");
    // The next checks never take it down.
    assert_eq!(w.store.take_down_expired(now + 60).unwrap(), 0);
    assert!(w.local.message(past).unwrap().unwrap().summary.kept);
    // The one to come does, the day after its day, once.
    assert_eq!(w.store.take_down_expired(until_soon + day + 1).unwrap(), 1);
    assert_eq!(w.store.take_down_expired(until_soon + day + 2).unwrap(), 0);
    let s = w.local.message(soon).unwrap().unwrap().summary;
    assert!(!s.kept);
    assert_eq!(s.location, doormat_core::Location::Dismissed, "it stays put away and searchable");
    assert!(w.local.message(past).unwrap().unwrap().summary.kept);
}
