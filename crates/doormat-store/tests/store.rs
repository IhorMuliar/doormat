use doormat_model::{AccountKind, Action, Address, AttachmentMeta, Cursor, FetchedMessage, Mailbox, Role};
use doormat_store::{AccountId, Body, ListKind, MessageId, Store, StoreError, fts_query};

fn mailboxes() -> Vec<Mailbox> {
    [
        ("in", Role::Inbox),
        ("arch", Role::Archive),
        ("junk", Role::Junk),
        ("trash", Role::Trash),
        ("label", Role::Other),
    ]
    .into_iter()
    .map(|(id, role)| Mailbox { remote_id: id.into(), name: id.into(), role })
    .collect()
}

fn setup() -> (Store, AccountId) {
    let mut s = Store::open_in_memory().unwrap();
    let a = s.add_account(AccountKind::Jmap, "me@example.com", None).unwrap();
    s.set_mailboxes(a, &mailboxes()).unwrap();
    (s, a)
}

fn msg(id: &str, at: i64, mailbox: &str, subject: &str) -> FetchedMessage {
    FetchedMessage {
        remote_id: id.into(),
        mailbox_ids: vec![mailbox.into()],
        received_at: at,
        subject: subject.into(),
        from: vec![Address { name: Some("Nova Poshta".into()), email: "info@novaposhta.ua".into() }],
        to: vec![Address { name: None, email: "me@example.com".into() }],
        ..Default::default()
    }
}

fn subjects(rows: &[doormat_store::MessageRow]) -> Vec<&str> {
    rows.iter().map(|r| r.subject.as_str()).collect()
}

#[test]
fn upsert_is_idempotent_and_reindexes_changes() {
    let (mut s, a) = setup();
    let m = msg("r1", 1_700_000_000, "in", "Your order shipped");
    let id1 = s.upsert_message(a, &m, "tracking link inside", None).unwrap();
    let id2 = s.upsert_message(a, &m, "tracking link inside", None).unwrap();
    assert_eq!(id1, id2);
    assert_eq!(s.count(ListKind::Inbox).unwrap(), 1);
    assert_eq!(s.search("track", 10, None).unwrap().len(), 1);

    let mut changed = m.clone();
    changed.subject = "Parcel delivered".into();
    s.upsert_message(a, &changed, "signed by neighbour", None).unwrap();
    assert!(s.search("track", 10, None).unwrap().is_empty());
    assert!(s.search("shipped", 10, None).unwrap().is_empty());
    assert_eq!(subjects(&s.search("neighb", 10, None).unwrap()), ["Parcel delivered"]);
    let fts_rows: i64 = s
        .connection()
        .query_row("SELECT count(*) FROM message_fts_docsize", [], |r| r.get(0))
        .unwrap();
    assert_eq!(fts_rows, 1);
}

#[test]
fn changed_received_at_reorders_and_keeps_the_id() {
    let (mut s, a) = setup();
    let id1 = s.upsert_message(a, &msg("r1", 1000, "in", "one"), "alpha", None).unwrap();
    s.upsert_message(a, &msg("r2", 2000, "in", "two"), "alpha", None).unwrap();
    assert_eq!(subjects(&s.search("alpha", 10, None).unwrap()), ["two", "one"]);
    let id3 = s.upsert_message(a, &msg("r1", 3000, "in", "one"), "alpha", None).unwrap();
    assert_eq!(id1, id3);
    assert_eq!(subjects(&s.list(ListKind::Inbox, 10, None).unwrap()), ["one", "two"]);
    assert_eq!(subjects(&s.search("alpha", 10, None).unwrap()), ["one", "two"]);
}

#[test]
fn newest_first_with_out_of_order_inserts_and_paging() {
    let (mut s, a) = setup();
    // Inserted in scrambled order, with ties on the same second.
    let times = [500, 100, 900, 300, 900, 700, 100, 50, 1000, 600];
    for (i, t) in times.iter().enumerate() {
        let m = msg(&format!("r{i}"), *t, "in", &format!("s{i}"));
        s.upsert_message(a, &m, "common word", None).unwrap();
    }
    let all = s.list(ListKind::Inbox, 100, None).unwrap();
    let got: Vec<i64> = all.iter().map(|r| r.received_at).collect();
    let mut want = times.to_vec();
    want.sort_unstable_by(|x, y| y.cmp(x));
    assert_eq!(got, want);

    let hits = s.search("comm", 100, None).unwrap();
    assert_eq!(hits.iter().map(|r| r.received_at).collect::<Vec<_>>(), want);

    let first = s.search("comm", 4, None).unwrap();
    let second = s.search("comm", 4, Some(first.last().unwrap().position())).unwrap();
    let third = s.search("comm", 4, Some(second.last().unwrap().position())).unwrap();
    let paged: Vec<i64> = first.iter().chain(&second).chain(&third).map(|r| r.received_at).collect();
    assert_eq!(paged, want);
    let page = s.list(ListKind::Inbox, 3, Some(all[2].position())).unwrap();
    assert_eq!(page, all[3..6].to_vec());
}

#[test]
fn order_holds_across_accounts_and_extreme_times() {
    let (mut s, a) = setup();
    let b = s.add_account(AccountKind::Gmail, "me@gmail.com", None).unwrap();
    s.set_mailboxes(b, &mailboxes()).unwrap();
    s.upsert_message(a, &msg("x", -5, "in", "negative"), "w", None).unwrap();
    s.upsert_message(b, &msg("x", 1 << 40, "in", "far future"), "w", None).unwrap();
    s.upsert_message(b, &msg("y", 10, "in", "ten"), "w", None).unwrap();
    s.upsert_message(a, &msg("y", 10, "in", "ten again"), "w", None).unwrap();
    let rows = s.list(ListKind::Inbox, 10, None).unwrap();
    assert_eq!(subjects(&rows), ["far future", "ten again", "ten", "negative"]);
}

#[test]
fn prefix_search_folds_case_and_diacritics_in_latin_and_cyrillic() {
    let (mut s, a) = setup();
    let docs = [
        ("u1", "Доставка до Києва", "Ваша посилка прибула у відділення"),
        ("u2", "ҐАНОК і ЇЖАК", "пʼять товарів"),
        ("l1", "Užsakymas išsiųstas", "Ąžuolų gatvė Šiauliai"),
        ("e1", "Café receipt", "Thanks for visiting"),
    ];
    for (i, (id, subject, body)) in docs.iter().enumerate() {
        s.upsert_message(a, &msg(id, 1000 + i as i64, "arch", subject), body, None).unwrap();
    }
    let one = |q: &str| subjects(&s.search(q, 10, None).unwrap()).into_iter().map(String::from).collect::<Vec<_>>();
    assert_eq!(one("києв"), ["Доставка до Києва"]);
    assert_eq!(one("КИЄВА"), ["Доставка до Києва"]);
    assert_eq!(one("посил"), ["Доставка до Києва"]);
    assert_eq!(one("ґанок"), ["ҐАНОК і ЇЖАК"]);
    assert_eq!(one("їжа"), ["ҐАНОК і ЇЖАК"]);
    // Ukrainian letters are not folded into others.
    assert!(one("ганок").is_empty());
    // Every apostrophe spelling finds the U+02BC one.
    assert_eq!(one("п'ять"), ["ҐАНОК і ЇЖАК"]);
    assert_eq!(one("п’ять"), ["ҐАНОК і ЇЖАК"]);
    assert_eq!(one("issius"), ["Užsakymas išsiųstas"]);
    assert_eq!(one("ąžuo"), ["Užsakymas išsiųstas"]);
    assert_eq!(one("siaul"), ["Užsakymas išsiųstas"]);
    assert_eq!(one("cafe"), ["Café receipt"]);
    // Decomposed input matches composed text.
    assert_eq!(one("cafe\u{301}"), ["Café receipt"]);
    // Prefix of the start of words only.
    assert!(one("afe").is_empty());
    // Two terms must both match, in any columns.
    assert_eq!(one("доставка прибула"), ["Доставка до Києва"]);
    assert!(one("доставка thanks").is_empty());
}

#[test]
fn search_covers_sender_recipients_and_file_names_and_labels_roles() {
    let (mut s, a) = setup();
    let mut m = msg("r1", 10, "trash", "Invoice");
    m.delivered_to = Some("rozetka@owner.example".into());
    m.cc = vec![Address { name: Some("Olena Kovalenko".into()), email: "olena@work.example".into() }];
    m.attachments = vec![
        AttachmentMeta { remote_ref: "b1".into(), name: Some("Рахунок_2024.pdf".into()), mime_type: "application/pdf".into(), size: 1234, inline: false },
        AttachmentMeta { remote_ref: "b2".into(), name: Some("logo.png".into()), mime_type: "image/png".into(), size: 10, inline: true },
    ];
    s.upsert_message(a, &m, "body", None).unwrap();
    s.upsert_message(a, &msg("r2", 20, "junk", "Cheap pills"), "buy now", None).unwrap();

    for q in ["novap", "Nova", "novaposhta.ua", "info@novap", "rozetka", "kovalen", "olena@work", "рахун", "2024"] {
        let hits = s.search(q, 10, None).unwrap();
        assert!(hits.iter().any(|h| h.subject == "Invoice"), "query {q}");
    }
    assert!(s.search("logo", 10, None).unwrap().is_empty(), "inline images are not files");
    let hit = &s.search("invoice", 10, None).unwrap()[0];
    assert_eq!(hit.role, Some(Role::Trash));
    assert!(hit.has_attachments);
    assert_eq!(s.search("pills", 10, None).unwrap()[0].role, Some(Role::Junk));

    let files = s.search_files("рахунок", 10, None).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].name.as_deref(), Some("Рахунок_2024.pdf"));
    assert_eq!(files[0].message.subject, "Invoice");
    let msg_id = files[0].message.id;
    assert_eq!(s.message(msg_id).unwrap().unwrap().attachments[0].0, files[0].id);
    assert_eq!(s.search_files("nova", 10, None).unwrap().len(), 1, "files by sender");
    assert!(s.search_files("logo", 10, None).unwrap().is_empty());
    assert_eq!(s.search_files("", 10, None).unwrap().len(), 1, "empty query lists every file");
    assert!(s.search_files("...", 10, None).unwrap().is_empty());
}

#[test]
fn hostile_queries_never_fail() {
    let (mut s, a) = setup();
    s.upsert_message(a, &msg("r1", 10, "in", "AND OR NOT NEAR"), "text \"quoted\" col:value", None).unwrap();
    let nasty = [
        "\"", "\"\"", "\"unterminated", "a\"b", "*", "**", "a*b", "^start", "NEAR(a b)", "a OR", "AND",
        "NOT", "(", ")", "((a)", "col:value", "subject:x", "-x", "+", "{a b}", ":", "'", "''", "\\",
        "%", "_", "a:b:c", "🙂", "\u{0}", "\u{301}", "ʼ", "😀 NEAR/3", "SELECT * FROM messages;", ";--",
        "\u{200b}", "a\u{2028}b", &"x".repeat(10_000), &"a ".repeat(500),
    ];
    for q in nasty {
        s.search(q, 10, None).unwrap_or_else(|e| panic!("search {q:?}: {e}"));
        s.search_files(q, 10, None).unwrap_or_else(|e| panic!("files {q:?}: {e}"));
    }
    // Pseudo-random strings over ASCII punctuation, letters and a few
    // multi-byte characters.
    let alphabet: Vec<char> = "\"'*^():{}[]-+.,;!?/\\ aZ9йЇąé\u{301}ʼ’🙂\t".chars().collect();
    let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
    for _ in 0..3000 {
        let mut q = String::new();
        for _ in 0..(x % 12) {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            q.push(alphabet[(x % alphabet.len() as u64) as usize]);
        }
        x = x.wrapping_add(1);
        s.search(&q, 5, None).unwrap_or_else(|e| panic!("search {q:?}: {e}"));
    }
    // Operator words are searched as words.
    assert_eq!(s.search("near", 10, None).unwrap().len(), 1);
    // An embedded NUL or other control character separates words instead
    // of breaking the query, and a term that tokenizes to nothing (a lone
    // Ukrainian apostrophe) is dropped instead of matching nothing.
    for q in ["near\u{0}quoted", "near\u{0}", "\u{0}near", "near\u{1b}", "near ʼ", "ʼ near", "near ʼʼ '", "near \u{345}", "\u{301}\u{345} near"] {
        assert_eq!(s.search(q, 10, None).unwrap().len(), 1, "{q:?}");
    }
    assert!(fts_query("ʼ").is_none());
    assert!(fts_query("\u{345}").is_none());
    // Letters with combining marks are still words.
    assert_eq!(fts_query("cafe\u{301}").as_deref(), Some("\"cafe\u{301}\"*"));
    assert_eq!(s.search("\"quoted", 10, None).unwrap().len(), 1);
    assert_eq!(s.search("col:value", 10, None).unwrap().len(), 1);
}

#[test]
fn action_changes_membership_and_queues_atomically() {
    let (mut s, a) = setup();
    let mut m = msg("r1", 10, "in", "hello");
    m.mailbox_ids.push("label".into());
    let id = s.upsert_message(a, &m, "x", None).unwrap();

    s.apply_action(id, &Action::Dismiss).unwrap();
    assert_eq!(s.count(ListKind::Inbox).unwrap(), 0);
    let full = s.message(id).unwrap().unwrap();
    assert_eq!(full.mailboxes, [("arch".to_string(), Role::Archive)]);
    assert_eq!(full.role, Some(Role::Archive));
    assert_eq!(s.pending_operation_count().unwrap(), 1);

    s.apply_action(id, &Action::Trash).unwrap();
    assert_eq!(s.message(id).unwrap().unwrap().mailboxes, [("trash".to_string(), Role::Trash)]);
    s.apply_action(id, &Action::SetFlagged(true)).unwrap();
    assert_eq!(s.count(ListKind::Flagged).unwrap(), 0, "flagged trash is not kept");
    s.apply_action(id, &Action::Restore).unwrap();
    assert_eq!(s.message(id).unwrap().unwrap().mailboxes, [("in".to_string(), Role::Inbox)]);
    assert_eq!(s.count(ListKind::Flagged).unwrap(), 1);
    s.apply_action(id, &Action::SetSeen(true)).unwrap();
    assert!(s.list(ListKind::Inbox, 1, None).unwrap()[0].seen);

    // Moves superseded each other; one move, one flag, one seen remain.
    let mut queued = Vec::new();
    while let Some(op) = s.next_operation(i64::MAX).unwrap() {
        queued.push(op.action.clone());
        s.complete_operation(op.id).unwrap();
    }
    assert_eq!(queued, [Action::SetFlagged(true), Action::Restore, Action::SetSeen(true)]);

    // A failing action changes nothing and queues nothing.
    let mut t = Store::open_in_memory().unwrap();
    let b = t.add_account(AccountKind::Jmap, "x@y", None).unwrap();
    let only_inbox = vec![Mailbox { remote_id: "in".into(), name: "Inbox".into(), role: Role::Inbox }];
    t.set_mailboxes(b, &only_inbox).unwrap();
    let id = t.upsert_message(b, &msg("r1", 10, "in", "hello"), "x", None).unwrap();
    assert!(matches!(t.apply_action(id, &Action::Dismiss), Err(StoreError::MissingMailbox { role: Role::Archive, .. })));
    assert_eq!(t.count(ListKind::Inbox).unwrap(), 1);
    assert_eq!(t.pending_operation_count().unwrap(), 0);
    assert!(matches!(t.apply_action(MessageId(42), &Action::Dismiss), Err(StoreError::UnknownMessage(_))));
}

#[test]
fn pending_action_survives_a_sync_until_confirmed() {
    let (mut s, a) = setup();
    let m = msg("r1", 10, "in", "hello");
    let id = s.upsert_message(a, &m, "x", None).unwrap();
    s.apply_action(id, &Action::Dismiss).unwrap();
    s.apply_action(id, &Action::SetSeen(true)).unwrap();

    // The server has not seen the actions yet and reports the old state.
    let mut batch = s.begin_sync(a).unwrap();
    batch.upsert(&m, &Body::text("x")).unwrap();
    batch.set_cursor(Some(&Cursor("c1".into()))).unwrap();
    batch.commit().unwrap();
    assert_eq!(s.count(ListKind::Inbox).unwrap(), 0);
    let full = s.message(id).unwrap().unwrap();
    assert_eq!(full.role, Some(Role::Archive));
    assert!(full.seen);
    assert_eq!(s.account(a).unwrap().unwrap().cursor, Some(Cursor("c1".into())));

    // Confirmed; the server's state is the truth again.
    while let Some(op) = s.next_operation(i64::MAX).unwrap() {
        s.complete_operation(op.id).unwrap();
    }
    s.upsert_message(a, &m, "x", None).unwrap();
    assert_eq!(s.count(ListKind::Inbox).unwrap(), 1);
}

#[test]
fn queue_retries_and_gives_up() {
    let (mut s, a) = setup();
    let id = s.upsert_message(a, &msg("r1", 10, "in", "a"), "x", None).unwrap();
    let id2 = s.upsert_message(a, &msg("r2", 11, "in", "b"), "x", None).unwrap();
    let op1 = s.apply_action(id, &Action::Dismiss).unwrap();
    let op2 = s.apply_action(id2, &Action::Trash).unwrap();

    let next = s.next_operation(100).unwrap().unwrap();
    assert_eq!((next.id, next.remote_id.as_str(), next.attempts), (op1, "r1", 0));
    assert_eq!(s.fail_operation(op1, "network down", Some(200)).unwrap(), 1);
    // Waiting for its retry, op1 does not block op2.
    assert_eq!(s.next_operation(100).unwrap().unwrap().id, op2);
    s.complete_operation(op2).unwrap();
    assert!(s.next_operation(150).unwrap().is_none());
    let again = s.next_operation(200).unwrap().unwrap();
    assert_eq!((again.id, again.attempts, again.last_error.as_deref()), (op1, 1, Some("network down")));
    assert_eq!(s.fail_operation(op1, "still down", Some(300)).unwrap(), 2);
    assert_eq!(s.fail_operation(op1, "not found", None).unwrap(), 3);
    assert_eq!(s.pending_operation_count().unwrap(), 0);
    // Completing an operation that no longer exists is harmless.
    s.complete_operation(op1).unwrap();
}

#[test]
fn removal_and_account_deletion_clean_the_index() {
    let (mut s, a) = setup();
    let mut m = msg("r1", 10, "in", "unique subject");
    m.attachments = vec![AttachmentMeta { remote_ref: "b".into(), name: Some("ticket.pdf".into()), mime_type: "application/pdf".into(), size: 1, inline: false }];
    let id = s.upsert_message(a, &m, "x", None).unwrap();
    s.apply_action(id, &Action::Dismiss).unwrap();
    let mut batch = s.begin_sync(a).unwrap();
    batch.remove(&["r1".to_string(), "unknown".to_string()]).unwrap();
    batch.commit().unwrap();
    assert!(s.search("unique", 10, None).unwrap().is_empty());
    assert!(s.search_files("ticket", 10, None).unwrap().is_empty());
    assert_eq!(s.pending_operation_count().unwrap(), 0);

    let again = s.upsert_message(a, &m, "x", None).unwrap();
    assert!(again > id, "ids are never reused");
    s.remove_account(a).unwrap();
    assert!(s.search("unique", 10, None).unwrap().is_empty());
    assert!(s.search_files("", 10, None).unwrap().is_empty());
    let leftovers: i64 = s
        .connection()
        .query_row(
            "SELECT (SELECT count(*) FROM message_details) + (SELECT count(*) FROM attachments)
             + (SELECT count(*) FROM message_fts_docsize) + (SELECT count(*) FROM attachment_fts_docsize)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(leftovers, 0);
}

#[test]
fn mailbox_changes_move_messages_between_lists() {
    let (mut s, a) = setup();
    // A mailbox the store has not heard of yet gets a placeholder.
    s.upsert_message(a, &msg("r1", 10, "new-inbox", "hi"), "x", None).unwrap();
    assert_eq!(s.count(ListKind::Inbox).unwrap(), 0);
    let mut boxes = mailboxes();
    boxes[0].role = Role::Other;
    boxes.push(Mailbox { remote_id: "new-inbox".into(), name: "Inbox".into(), role: Role::Inbox });
    s.set_mailboxes(a, &boxes).unwrap();
    assert_eq!(s.count(ListKind::Inbox).unwrap(), 1);
    // Removing the mailbox removes the membership and the role with it.
    boxes.pop();
    s.set_mailboxes(a, &boxes).unwrap();
    assert_eq!(s.count(ListKind::Inbox).unwrap(), 0);
    assert_eq!(s.list(ListKind::Junk, 10, None).unwrap().len(), 0);
}

#[test]
fn message_round_trips() {
    let (mut s, a) = setup();
    let mut m = msg("r1", 10, "in", "Тема");
    m.thread_id = Some("t".into());
    m.sent_at = Some(9);
    m.size = 4321;
    m.message_id = Some("abc@x".into());
    m.in_reply_to = vec!["p@x".into()];
    m.references = vec!["q@x".into(), "p@x".into()];
    m.reply_to = vec![Address { name: Some("Ім'я \"з\" лапками".into()), email: "r@x".into() }];
    m.delivered_to = Some("me+shop@example.com".into());
    m.list_unsubscribe = Some("<mailto:u@x>".into());
    m.list_unsubscribe_post = Some("List-Unsubscribe=One-Click".into());
    m.authentication_results = Some("spf=pass".into());
    m.spam_report = Some("score=1".into());
    m.flagged = true;
    m.attachments = vec![AttachmentMeta { remote_ref: "b".into(), name: None, mime_type: "text/calendar".into(), size: 5, inline: false }];
    let id = s.upsert_message(a, &m, "Текст листа", Some("<p>Текст листа</p>")).unwrap();
    let got = s.message(id).unwrap().unwrap();
    assert_eq!(got.account, a);
    assert_eq!((got.thread_id.as_deref(), got.sent_at, got.size), (Some("t"), Some(9), 4321));
    assert_eq!(got.message_id.as_deref(), Some("abc@x"));
    assert_eq!(got.references, m.references);
    assert_eq!(got.in_reply_to, m.in_reply_to);
    assert_eq!((got.from.clone(), got.to.clone(), got.reply_to.clone()), (m.from.clone(), m.to.clone(), m.reply_to.clone()));
    assert!(got.cc.is_empty());
    assert_eq!(got.delivered_to, m.delivered_to);
    assert_eq!(got.text, "Текст листа");
    assert_eq!(got.html.as_deref(), Some("<p>Текст листа</p>"));
    assert_eq!(got.attachments.len(), 1);
    assert_eq!(got.attachments[0].1, m.attachments[0]);
    assert_eq!((got.list_unsubscribe, got.spam_report), (m.list_unsubscribe, m.spam_report));
    assert!(got.flagged && !got.seen);
    let row = &s.list(ListKind::Inbox, 1, None).unwrap()[0];
    assert_eq!(row.preview, "Текст листа");
    assert_eq!(row.sender_name.as_deref(), Some("Nova Poshta"));
    assert!(row.has_attachments, "an unnamed attachment is still a file");
}

#[test]
fn reopening_keeps_data_and_refuses_newer_schema() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.db");
    {
        let mut s = Store::open(&path).unwrap();
        let a = s.add_account(AccountKind::Graph, "me@work.example", None).unwrap();
        s.set_mailboxes(a, &mailboxes()).unwrap();
        s.upsert_message(a, &msg("r1", 10, "in", "persisted"), "x", None).unwrap();
    }
    let s = Store::open(&path).unwrap();
    assert_eq!(s.accounts().unwrap()[0].kind, AccountKind::Graph);
    assert_eq!(s.search("persist", 10, None).unwrap().len(), 1);
    s.connection().pragma_update(None, "user_version", 99).unwrap();
    drop(s);
    assert!(matches!(Store::open(&path), Err(StoreError::TooNew { found: 99, .. })));
}

#[test]
fn one_batch_with_repeats_removals_and_rekeys_indexes_only_the_end_state() {
    let (mut s, a) = setup();
    let mut batch = s.begin_sync(a).unwrap();
    batch.upsert(&msg("r1", 300, "in", "first"), &Body::text("apple")).unwrap();
    batch.upsert(&msg("r1", 300, "in", "first"), &Body::text("banana")).unwrap();
    batch.upsert(&msg("r2", 100, "in", "second"), &Body::text("cherry")).unwrap();
    batch.upsert(&msg("r3", 200, "in", "third"), &Body::text("damson")).unwrap();
    batch.remove(&["r3".to_string()]).unwrap();
    // Moved in time inside the batch.
    batch.upsert(&msg("r2", 400, "in", "second"), &Body::text("cherry")).unwrap();
    batch.upsert(&msg("r4", 100, "in", "fourth"), &Body::text("elder")).unwrap();
    batch.commit().unwrap();

    assert!(s.search("apple", 10, None).unwrap().is_empty());
    assert_eq!(subjects(&s.search("banana", 10, None).unwrap()), ["first"]);
    assert_eq!(subjects(&s.search("cherry", 10, None).unwrap()), ["second"]);
    assert!(s.search("damson", 10, None).unwrap().is_empty());
    assert_eq!(subjects(&s.search("elder", 10, None).unwrap()), ["fourth"]);
    assert_eq!(subjects(&s.list(ListKind::Inbox, 10, None).unwrap()), ["second", "first", "fourth"]);

    // A batch dropped without commit leaves nothing behind.
    {
        let mut batch = s.begin_sync(a).unwrap();
        batch.upsert(&msg("r9", 500, "in", "ghost"), &Body::text("phantom")).unwrap();
    }
    assert!(s.search("phantom", 10, None).unwrap().is_empty());
    assert_eq!(s.count(ListKind::Inbox).unwrap(), 3);
}

#[test]
fn links_preview_and_originals_round_trip() {
    let (mut s, a) = setup();
    let links = [doormat_model::Link { start: 6, end: 10, url: "https://t.example/1".into() }];
    let mut batch = s.begin_sync(a).unwrap();
    let up = batch
        .upsert(
            &msg("r1", 10, "in", "Shipped"),
            &Body {
                text: "Track here please",
                preview: Some("Your parcel is on its way"),
                links: &links,
                html: Some("<p>Track <a href=x>here</a></p>"),
                text_plain: Some("Track here: https://t.example/1"),
                needs_original: true,
                code: Some("482913"),
                ..Body::default()
            },
        )
        .unwrap();
    batch.commit().unwrap();
    assert!(up.created);
    let m = s.message(up.id).unwrap().unwrap();
    assert_eq!(m.links, links);
    assert_eq!(m.text_plain.as_deref(), Some("Track here: https://t.example/1"));
    assert!(m.html.is_some() && m.has_original_html && m.needs_original);
    // The reader's read leaves the originals out and says they exist.
    let r = s.message_for_reading(up.id).unwrap().unwrap();
    assert!(r.html.is_none() && r.text_plain.is_none());
    assert!(r.has_original_html && r.needs_original);
    assert_eq!((r.text.as_str(), &r.links), (m.text.as_str(), &m.links));
    assert_eq!(s.list(ListKind::Inbox, 1, None).unwrap()[0].preview, "Your parcel is on its way");

    let mut batch = s.begin_sync(a).unwrap();
    assert!(!batch.upsert(&msg("r1", 10, "in", "Shipped"), &Body::text("x")).unwrap().created);
    batch.commit().unwrap();
    let m = s.message(up.id).unwrap().unwrap();
    assert!(m.links.is_empty() && m.html.is_none() && m.text_plain.is_none());
    assert!(!m.has_original_html && !m.needs_original);
}

#[test]
fn keeping_original_bodies_is_on_until_turned_off() {
    let (mut s, _) = setup();
    assert!(s.keep_original_bodies().unwrap());
    s.set_keep_original_bodies(false).unwrap();
    assert!(!s.keep_original_bodies().unwrap());
    s.set_keep_original_bodies(true).unwrap();
    assert!(s.keep_original_bodies().unwrap());
}

#[test]
fn relisting_marks_what_was_listed_and_spares_queued_actions() {
    let (mut s, a) = setup();
    for (id, at) in [("r1", 10), ("r2", 20), ("r3", 30)] {
        s.upsert_message(a, &msg(id, at, "in", id), "x", None).unwrap();
    }
    s.set_cursor(a, Some(&Cursor("c9".into()))).unwrap();
    let r3 = s.find_message(a, "r3").unwrap().unwrap();
    s.apply_action(r3, &Action::Dismiss).unwrap();

    s.begin_relist(a).unwrap();
    let acc = s.account(a).unwrap().unwrap();
    assert!(acc.relisting);
    assert_eq!(acc.cursor, None);
    let mut batch = s.begin_sync(a).unwrap();
    batch.mark_listed(&["r1".to_owned(), "gone-meanwhile".to_owned()]).unwrap();
    batch.commit().unwrap();
    assert_eq!(s.relist_unseen(a).unwrap(), ["r2"]);

    // A second relisting starts from scratch.
    s.begin_relist(a).unwrap();
    assert_eq!(s.relist_unseen(a).unwrap(), ["r1", "r2"]);

    let mut batch = s.begin_sync(a).unwrap();
    batch.finish_relist().unwrap();
    batch.commit().unwrap();
    assert!(!s.account(a).unwrap().unwrap().relisting);
}

#[test]
fn unfetched_messages_are_counted_and_cleared_by_upsert_forget_or_remove() {
    let (mut s, a) = setup();
    let mut batch = s.begin_sync(a).unwrap();
    batch.note_unfetched("r1", "truncated").unwrap();
    batch.note_unfetched("r1", "truncated again").unwrap();
    batch.note_unfetched("r2", "bad").unwrap();
    batch.note_unfetched("r3", "bad").unwrap();
    batch.commit().unwrap();
    assert_eq!(
        s.unfetched(a).unwrap()[0],
        ("r1".to_owned(), "truncated again".to_owned(), 2)
    );

    let mut batch = s.begin_sync(a).unwrap();
    batch.upsert(&msg("r1", 10, "in", "now fine"), &Body::text("x")).unwrap();
    batch.forget_unfetched(&["r2".to_owned()]).unwrap();
    assert_eq!(batch.remove(&["r3".to_owned()]).unwrap(), 0);
    batch.commit().unwrap();
    assert!(s.unfetched(a).unwrap().is_empty());
}

#[test]
fn the_queue_is_served_per_account() {
    let (mut s, a) = setup();
    let b = s.add_account(AccountKind::Jmap, "other@example.com", Some("https://jmap.example")).unwrap();
    s.set_mailboxes(b, &mailboxes()).unwrap();
    assert_eq!(s.account(b).unwrap().unwrap().server_url.as_deref(), Some("https://jmap.example"));
    let ma = s.upsert_message(a, &msg("r1", 10, "in", "a"), "x", None).unwrap();
    let mb = s.upsert_message(b, &msg("r1", 10, "in", "b"), "x", None).unwrap();
    s.apply_action(ma, &Action::Dismiss).unwrap();
    let op_b = s.apply_action(mb, &Action::Trash).unwrap();
    assert_eq!(s.next_operation_for(b, 0, None).unwrap().unwrap().id, op_b);
    assert_eq!(s.next_operation_for(a, 0, None).unwrap().unwrap().account, a);
    assert_eq!(s.pending_operations().unwrap().len(), 2);
    assert_eq!(s.pending_remote_ids(b).unwrap().len(), 1);
    assert_eq!(s.remote_ids(a).unwrap(), ["r1"]);
}

fn file(name: Option<&str>, r: &str) -> AttachmentMeta {
    AttachmentMeta { remote_ref: r.into(), name: name.map(Into::into), mime_type: "application/pdf".into(), size: 10, inline: false }
}

#[test]
fn files_keep_their_ids_and_page_positions_across_a_flag_only_sync() {
    let (mut s, a) = setup();
    for i in 0..4 {
        let mut m = msg(&format!("r{i}"), 100 + i, "in", "Invoice");
        m.attachments = vec![file(Some(&format!("invoice-{i}.pdf")), &format!("b{i}"))];
        s.upsert_message(a, &m, "x", None).unwrap();
    }
    let first = s.search_files("invoice", 2, None).unwrap();
    let pos = first[1].position();
    let ids_before: Vec<_> = s.search_files("", 10, None).unwrap().iter().map(|f| f.id).collect();

    // Every message is synced again with only its flag changed.
    for i in 0..4 {
        let mut m = msg(&format!("r{i}"), 100 + i, "in", "Invoice");
        m.flagged = true;
        m.attachments = vec![file(Some(&format!("invoice-{i}.pdf")), &format!("b{i}"))];
        s.upsert_message(a, &m, "x", None).unwrap();
    }
    let ids_after: Vec<_> = s.search_files("", 10, None).unwrap().iter().map(|f| f.id).collect();
    assert_eq!(ids_before, ids_after);
    let second = s.search_files("invoice", 2, Some(pos)).unwrap();
    let names: Vec<_> = first.iter().chain(&second).map(|f| f.name.clone().unwrap()).collect();
    assert_eq!(names, ["invoice-3.pdf", "invoice-2.pdf", "invoice-1.pdf", "invoice-0.pdf"]);

    // A changed subject keeps the ids and re-indexes the files under it.
    let mut m = msg("r0", 100, "in", "Receipt");
    m.attachments = vec![file(Some("invoice-0.pdf"), "b0")];
    s.upsert_message(a, &m, "x", None).unwrap();
    let hits = s.search_files("receipt", 10, None).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, ids_before[3]);
    // A changed list replaces the rows.
    m.attachments = vec![file(Some("other.pdf"), "b9")];
    s.upsert_message(a, &m, "x", None).unwrap();
    assert!(s.search_files("invoice-0", 10, None).unwrap().is_empty());
    assert_eq!(s.search_files("other", 10, None).unwrap().len(), 1);
}

#[test]
fn an_unnamed_attachment_is_found_by_sender_and_subject() {
    let (mut s, a) = setup();
    let mut m = msg("r1", 10, "in", "Scanned document");
    m.attachments = vec![file(None, "b1")];
    s.upsert_message(a, &m, "x", None).unwrap();
    assert_eq!(s.search_files("scanned", 10, None).unwrap().len(), 1);
    assert_eq!(s.search_files("poshta", 10, None).unwrap().len(), 1);
    assert_eq!(s.search_files("", 10, None).unwrap().len(), 1);
}

fn fts_ok(s: &Store) {
    for table in ["message_fts", "attachment_fts"] {
        s.connection()
            .execute(&format!("INSERT INTO {table}({table}) VALUES ('integrity-check')"), [])
            .unwrap_or_else(|e| panic!("{table}: {e}"));
    }
}

#[test]
fn rolled_back_updates_and_deletes_leave_the_index_as_it_was() {
    let (mut s, a) = setup();
    let mut m1 = msg("r1", 10, "in", "first");
    m1.attachments = vec![file(Some("alpha.pdf"), "b1")];
    s.upsert_message(a, &m1, "apple", None).unwrap();
    s.upsert_message(a, &msg("r2", 20, "in", "second"), "banana", None).unwrap();
    {
        let mut batch = s.begin_sync(a).unwrap();
        let mut changed = msg("r1", 10, "in", "renamed");
        changed.attachments = vec![file(Some("omega.pdf"), "b2")];
        batch.upsert(&changed, &Body::text("cherry")).unwrap();
        assert_eq!(batch.remove(&["r2".to_owned()]).unwrap(), 1);
        // dropped: rolled back
    }
    fts_ok(&s);
    assert_eq!(s.search("apple", 10, None).unwrap().len(), 1);
    assert_eq!(s.search("first", 10, None).unwrap().len(), 1);
    assert_eq!(s.search("banana", 10, None).unwrap().len(), 1);
    assert!(s.search("cherry", 10, None).unwrap().is_empty());
    assert!(s.search("renamed", 10, None).unwrap().is_empty());
    assert_eq!(s.search_files("alpha", 10, None).unwrap().len(), 1);
    assert!(s.search_files("omega", 10, None).unwrap().is_empty());

    // The same changes committed are reflected exactly.
    let mut batch = s.begin_sync(a).unwrap();
    let mut changed = msg("r1", 10, "in", "renamed");
    changed.attachments = vec![file(Some("omega.pdf"), "b2")];
    batch.upsert(&changed, &Body::text("cherry")).unwrap();
    batch.remove(&["r2".to_owned()]).unwrap();
    batch.commit().unwrap();
    fts_ok(&s);
    assert!(s.search("apple", 10, None).unwrap().is_empty());
    assert!(s.search("banana", 10, None).unwrap().is_empty());
    assert_eq!(s.search("cherry", 10, None).unwrap().len(), 1);
    assert!(s.search_files("alpha", 10, None).unwrap().is_empty());
    assert_eq!(s.search_files("omega", 10, None).unwrap().len(), 1);
}

#[test]
fn actions_on_several_messages_apply_all_or_none() {
    let (mut s, a) = setup();
    let m1 = s.upsert_message(a, &msg("r1", 10, "in", "a"), "x", None).unwrap();
    let m2 = s.upsert_message(a, &msg("r2", 20, "in", "b"), "x", None).unwrap();
    assert!(matches!(
        s.apply_actions(&[m1, MessageId(999), m2], &Action::Trash),
        Err(StoreError::UnknownMessage(MessageId(999)))
    ));
    assert_eq!(s.count(ListKind::Inbox).unwrap(), 2);
    assert_eq!(s.pending_operation_count().unwrap(), 0);
    assert_eq!(s.apply_actions(&[m1, m2], &Action::Trash).unwrap().len(), 2);
    assert_eq!(s.count(ListKind::Inbox).unwrap(), 0);
}

#[test]
fn account_ids_are_never_reused() {
    let mut s = Store::open_in_memory().unwrap();
    let a = s.add_account(AccountKind::Jmap, "a@x", None).unwrap();
    let b = s.add_account(AccountKind::Jmap, "b@x", None).unwrap();
    s.remove_account(b).unwrap();
    let c = s.add_account(AccountKind::Jmap, "c@x", None).unwrap();
    assert!(c.0 > b.0 && b.0 > a.0);
}

#[test]
fn the_queue_walk_skips_what_it_left_behind_and_sees_what_was_added() {
    let (mut s, a) = setup();
    let m1 = s.upsert_message(a, &msg("r1", 10, "in", "a"), "x", None).unwrap();
    let m2 = s.upsert_message(a, &msg("r2", 20, "in", "b"), "x", None).unwrap();
    let op1 = s.apply_action(m1, &Action::Dismiss).unwrap();
    let op2 = s.apply_action(m2, &Action::Dismiss).unwrap();
    assert_eq!(s.next_operation_for(a, 0, None).unwrap().unwrap().id, op1);
    assert_eq!(s.next_operation_for(a, 0, Some(op1)).unwrap().unwrap().id, op2);
    // Superseded while being walked: the old one is gone, the new one comes.
    let op3 = s.apply_action(m2, &Action::Junk).unwrap();
    assert_eq!(s.next_operation_for(a, 0, Some(op1)).unwrap().unwrap().id, op3);
    assert!(s.next_operation_for(a, 0, Some(op3)).unwrap().is_none());
    // Completing the sent one leaves a newer one for the same message.
    let op4 = s.apply_action(m1, &Action::Restore).unwrap();
    s.complete_operation(op1).unwrap();
    assert_eq!(s.next_operation_for(a, 0, None).unwrap().unwrap().id, op3);
    assert_eq!(s.next_operation_for(a, 0, Some(op3)).unwrap().unwrap().id, op4);
}

/// Junk then Trash on one message: while the Junk waits for its retry,
/// the Trash is never offered, so it can never land before the Junk.
/// Another message's action is not held back.
#[test]
fn an_action_waits_while_an_earlier_one_for_its_message_is_in_backoff() {
    let (mut s, a) = setup();
    let m1 = s.upsert_message(a, &msg("r1", 10, "in", "a"), "x", None).unwrap();
    let m2 = s.upsert_message(a, &msg("r2", 20, "in", "b"), "x", None).unwrap();
    let junk = s.apply_action(m1, &Action::Junk).unwrap();
    let trash = s.apply_action(m1, &Action::Trash).unwrap();
    let other = s.apply_action(m2, &Action::Dismiss).unwrap();
    assert_eq!(s.next_operation_for(a, 100, None).unwrap().unwrap().id, junk);
    s.fail_operation(junk, "timeout", Some(200)).unwrap();
    // A new walk at 150: the Junk is not due, so neither is the Trash.
    assert_eq!(s.next_operation_for(a, 150, None).unwrap().unwrap().id, other);
    assert!(s.next_operation_for(a, 150, Some(other)).unwrap().is_none());
    assert_eq!(s.next_operation(150).unwrap().unwrap().id, other);
    s.complete_operation(other).unwrap();
    assert!(s.next_operation(150).unwrap().is_none());
    // Due again: the Junk first, and the Trash only once it is done.
    assert_eq!(s.next_operation_for(a, 200, None).unwrap().unwrap().id, junk);
    assert!(s.next_operation_for(a, 200, Some(junk)).unwrap().is_none());
    s.complete_operation(junk).unwrap();
    assert_eq!(s.next_operation_for(a, 200, Some(junk)).unwrap().unwrap().id, trash);
    // Refusals are counted apart from other failures.
    assert_eq!(s.refuse_operation(trash, "refused: no", 300).unwrap(), 1);
    s.fail_operation(trash, "timeout", Some(400)).unwrap();
    assert_eq!(s.refuse_operation(trash, "refused: no", 500).unwrap(), 2);
    let op = s.next_operation(500).unwrap().unwrap();
    assert_eq!((op.attempts, op.refusals), (3, 2));
}

#[test]
fn sync_writes_advance_the_generation_and_local_actions_do_not() {
    let (mut s, a) = setup();
    let g0 = s.sync_generation(a).unwrap();
    let id = s.upsert_message(a, &msg("r1", 10, "in", "a"), "x", None).unwrap();
    let g1 = s.sync_generation(a).unwrap();
    assert!(g1 > g0);
    s.apply_action(id, &Action::Dismiss).unwrap();
    assert_eq!(s.sync_generation(a).unwrap(), g1);
    s.set_mailboxes(a, &mailboxes()).unwrap();
    let g2 = s.sync_generation(a).unwrap();
    assert!(g2 > g1);
    let batch = s.begin_sync(a).unwrap();
    assert_eq!(batch.generation().unwrap(), g2);
    assert_eq!(batch.cursor().unwrap(), None);
    drop(batch);
    assert_eq!(s.sync_generation(a).unwrap(), g2, "a rolled-back batch changes nothing");
    s.begin_relist(a).unwrap();
    assert!(s.sync_generation(a).unwrap() > g2);
}

#[test]
fn unseen_junk_is_its_own_list_newest_first_through_its_index() {
    let (mut s, a) = setup();
    let mut seen = msg("j1", 30, "junk", "seen spam");
    seen.seen = true;
    s.upsert_message(a, &seen, "x", None).unwrap();
    s.upsert_message(a, &msg("j2", 10, "junk", "older spam"), "x", None).unwrap();
    let newer = s.upsert_message(a, &msg("j3", 20, "junk", "newer spam"), "x", None).unwrap();
    s.upsert_message(a, &msg("i1", 40, "in", "not spam"), "x", None).unwrap();

    assert_eq!(subjects(&s.list(ListKind::UnseenJunk, 10, None).unwrap()), ["newer spam", "older spam"]);
    assert_eq!(s.count(ListKind::UnseenJunk).unwrap(), 2);
    assert_eq!(s.count(ListKind::Junk).unwrap(), 3);
    let first = s.list(ListKind::UnseenJunk, 1, None).unwrap();
    assert_eq!(subjects(&s.list(ListKind::UnseenJunk, 5, Some(first[0].position())).unwrap()), ["older spam"]);

    // Reading it leaves the list; so does a move out of junk.
    s.apply_action(newer, &Action::SetSeen(true)).unwrap();
    assert_eq!(subjects(&s.list(ListKind::UnseenJunk, 10, None).unwrap()), ["older spam"]);

    for sql in [
        "EXPLAIN QUERY PLAN SELECT m.id FROM messages m INDEXED BY messages_junk_unseen
         WHERE m.role = 1 AND m.seen = 0 AND (m.received_at, m.id) < (?1, ?2)
         ORDER BY m.received_at DESC, m.id DESC LIMIT 50",
        "EXPLAIN QUERY PLAN SELECT count(*) FROM messages INDEXED BY messages_junk_unseen
         WHERE role = 1 AND seen = 0 AND ?1 = ?2",
    ] {
        let plan: Vec<String> = s
            .connection()
            .prepare(sql)
            .unwrap()
            .query_map([i64::MAX, i64::MAX], |r| r.get(3))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let plan = plan.join(" | ");
        assert!(plan.contains("messages_junk_unseen"), "{plan}");
        assert!(!plan.contains("TEMP B-TREE"), "no sort step: {plan}");
    }
}

#[test]
fn list_changes_are_net_changes_made_through_the_tracking_connection() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("d.db");
    let mut sync = Store::open(&path).unwrap();
    let a = sync.add_account(AccountKind::Jmap, "me@example.com", None).unwrap();
    sync.set_mailboxes(a, &mailboxes()).unwrap();
    assert!(!sync.take_list_changes().unwrap(), "not tracking yet");
    sync.track_list_changes().unwrap();
    sync.track_list_changes().unwrap();

    let m = msg("r1", 10, "in", "Hello");
    let id = sync.upsert_message(a, &m, "body", None).unwrap();
    assert!(sync.take_list_changes().unwrap(), "a new message");
    assert!(!sync.take_list_changes().unwrap(), "taken");

    // The same state written again is no change; neither is a change undone
    // within the same batch, nor a rolled-back one.
    sync.upsert_message(a, &m, "body", None).unwrap();
    assert!(!sync.take_list_changes().unwrap());
    let mut batch = sync.begin_sync(a).unwrap();
    batch.upsert(&msg("r1", 10, "in", "Changed"), &Body::text("body")).unwrap();
    batch.upsert(&m, &Body::text("body")).unwrap();
    batch.upsert(&msg("r2", 11, "in", "Brief"), &Body::text("x")).unwrap();
    batch.remove(&["r2".into()]).unwrap();
    batch.commit().unwrap();
    assert!(!sync.take_list_changes().unwrap(), "changed back, and added then removed");
    let mut batch = sync.begin_sync(a).unwrap();
    batch.upsert(&msg("r1", 10, "in", "Rolled back"), &Body::text("body")).unwrap();
    drop(batch);
    assert!(!sync.take_list_changes().unwrap());

    // The window's own action, on its own connection, is not the sync's.
    let mut window = Store::open(&path).unwrap();
    window.apply_action(id, &Action::SetFlagged(true)).unwrap();
    assert!(!sync.take_list_changes().unwrap());
    // A sync upsert with that action still queued re-applies it: no change.
    sync.upsert_message(a, &m, "body", None).unwrap();
    assert!(!sync.take_list_changes().unwrap());

    // A real change from the server: seen elsewhere; then a move, a
    // removal.
    let mut read = m.clone();
    read.seen = true;
    sync.upsert_message(a, &read, "body", None).unwrap();
    assert!(sync.take_list_changes().unwrap());
    let mut moved = read.clone();
    moved.mailbox_ids = vec!["label".into()];
    sync.upsert_message(a, &moved, "body", None).unwrap();
    assert!(sync.take_list_changes().unwrap());
    let mut batch = sync.begin_sync(a).unwrap();
    batch.remove(&["r1".into()]).unwrap();
    batch.commit().unwrap();
    assert!(sync.take_list_changes().unwrap());
}

#[test]
fn junk_moves_back_to_junk_and_replaces_a_queued_move() {
    let (mut s, a) = setup();
    let id = s.upsert_message(a, &msg("j1", 10, "junk", "spam"), "x", None).unwrap();
    s.apply_action(id, &Action::Restore).unwrap();
    assert_eq!(s.count(ListKind::Inbox).unwrap(), 1);
    s.apply_action(id, &Action::Junk).unwrap();
    assert_eq!(s.count(ListKind::Inbox).unwrap(), 0);
    assert_eq!(subjects(&s.list(ListKind::UnseenJunk, 10, None).unwrap()), ["spam"]);
    let m = s.message(id).unwrap().unwrap();
    assert_eq!((m.role, m.mailboxes.len()), (Some(Role::Junk), 1));
    // One move queued: Junk replaced the Restore it undoes.
    let queued: Vec<Action> = s.pending_operations().unwrap().into_iter().map(|o| o.action).collect();
    assert_eq!(queued, [Action::Junk]);
    // Erased, then taken back to Junk.
    s.apply_action(id, &Action::Trash).unwrap();
    s.apply_action(id, &Action::Junk).unwrap();
    assert_eq!(s.message(id).unwrap().unwrap().role, Some(Role::Junk));
    assert_eq!(s.pending_operations().unwrap().len(), 1);
    // A sync before the server saw it does not undo it on screen.
    s.upsert_message(a, &msg("j1", 10, "trash", "spam"), "x", None).unwrap();
    assert_eq!(s.message(id).unwrap().unwrap().role, Some(Role::Junk));
}

/// A write that meets another connection's write lock waits for it instead
/// of failing; one that cannot get it at all is the distinct `Busy` error.
#[test]
fn a_write_waits_for_the_lock_and_busy_is_its_own_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("d.db");
    let mut s = Store::open(&path).unwrap();
    let a = s.add_account(AccountKind::Jmap, "me@example.com", None).unwrap();
    s.set_mailboxes(a, &mailboxes()).unwrap();
    let id = s.upsert_message(a, &msg("r1", 1, "in", "x"), "x", None).unwrap();

    // Another writer holds the lock for 300 ms: the action waits it out.
    let holder = std::thread::spawn({
        let path = path.clone();
        move || {
            let c = rusqlite::Connection::open(&path).unwrap();
            c.execute_batch("BEGIN IMMEDIATE; UPDATE settings SET value = value WHERE 0;").unwrap();
            std::thread::sleep(std::time::Duration::from_millis(300));
            c.execute_batch("COMMIT").unwrap();
        }
    });
    std::thread::sleep(std::time::Duration::from_millis(50));
    let t = std::time::Instant::now();
    s.apply_action(id, &Action::SetSeen(true)).unwrap();
    let waited = t.elapsed();
    holder.join().unwrap();
    assert!(waited >= std::time::Duration::from_millis(200), "it waited: {waited:?}");
    assert!(waited < std::time::Duration::from_millis(400), "and went at once after: {waited:?}");

    // SQLite's busy error itself maps to `StoreError::Busy`.
    let c = rusqlite::Connection::open(&path).unwrap();
    c.execute_batch("BEGIN IMMEDIATE").unwrap();
    let other = rusqlite::Connection::open(&path).unwrap();
    other.busy_timeout(std::time::Duration::ZERO).unwrap();
    let e = other.execute_batch("BEGIN IMMEDIATE").unwrap_err();
    assert!(matches!(StoreError::from(e), StoreError::Busy));
}

/// Reads inside one snapshot see one state of the file, whatever another
/// connection commits meanwhile.
#[test]
fn a_snapshot_reads_one_state() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("d.db");
    let mut s = Store::open(&path).unwrap();
    let a = s.add_account(AccountKind::Jmap, "me@example.com", None).unwrap();
    s.set_mailboxes(a, &mailboxes()).unwrap();
    s.upsert_message(a, &msg("r1", 1, "in", "one"), "x", None).unwrap();
    let mut other = Store::open(&path).unwrap();
    let (before, during) = s
        .snapshot(|s| {
            let before = s.count(ListKind::Inbox)?;
            other.upsert_message(a, &msg("r2", 2, "in", "two"), "x", None).unwrap();
            Ok((before, s.list(ListKind::Inbox, 10, None)?.len() as u64))
        })
        .unwrap();
    assert_eq!((before, during), (1, 1), "the commit is not seen inside the snapshot");
    assert_eq!(s.count(ListKind::Inbox).unwrap(), 2, "and is seen after it");
    let c = s.catch_up(10).unwrap();
    assert_eq!((c.inbox.len(), c.inbox_count), (2, 2));
    let same = s.catch_up(10).unwrap();
    assert_eq!(c.fingerprint, same.fingerprint);
    other.apply_action(c.inbox[0].id, &Action::SetSeen(true)).unwrap();
    assert_ne!(s.catch_up(10).unwrap().fingerprint, c.fingerprint, "a visible change moves it");
}

/// Coalescing never changes the junk mark the server ends with: every move
/// but Trash decides it (and replaces an earlier queued move); Trash queues
/// behind an earlier move so that move's mark is still sent.
#[test]
fn coalesced_moves_end_as_the_moves_one_by_one() {
    let (mut s, a) = setup();
    let id = s.upsert_message(a, &msg("j1", 10, "junk", "spam"), "x", None).unwrap();
    let queue = |s: &Store| -> Vec<Action> { s.pending_operations().unwrap().into_iter().map(|o| o.action).collect() };
    // Rescue, then put away: the put-away alone says "not junk" too.
    s.apply_action(id, &Action::Restore).unwrap();
    s.apply_action(id, &Action::Dismiss).unwrap();
    assert_eq!(queue(&s), [Action::Dismiss]);
    // Back to Junk, then erase: both go, so the junk mark is sent.
    s.apply_action(id, &Action::Junk).unwrap();
    s.apply_action(id, &Action::Trash).unwrap();
    assert_eq!(queue(&s), [Action::Junk, Action::Trash]);
    assert_eq!(s.message(id).unwrap().unwrap().role, Some(Role::Trash));
    // A later deciding move replaces both.
    s.apply_action(id, &Action::Restore).unwrap();
    assert_eq!(queue(&s), [Action::Restore]);
}

/// Stores messages in one sync batch; each one stored for the first time
/// is recorded as an arrival by the store itself.
fn arrive(s: &mut Store, a: AccountId, messages: &[FetchedMessage]) {
    let mut batch = s.begin_sync(a).unwrap();
    for m in messages {
        batch.upsert(m, &Body { code: Some("4821"), ..Body::text("x") }).unwrap();
    }
    batch.commit().unwrap();
}

/// Only unseen inbox mail with nothing done to it, received since the
/// cutoff, is delivered; newest first; the same rows come again until
/// acknowledged; a row no longer worth a notification is dropped for good;
/// a message removed and stored again is never recorded twice.
#[test]
fn arrivals_are_delivered_until_acknowledged_and_while_still_worth_it() {
    let (mut s, a) = setup();
    // Arrivals are recorded with the real clock.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let (cutoff, forget) = (now - 12 * 3600, now - 36 * 3600);
    let mut seen = msg("seen", now - 10, "in", "read elsewhere");
    seen.seen = true;
    arrive(
        &mut s,
        a,
        &[
            msg("old", now - 3600 * 13, "in", "too old"),
            msg("new1", now - 60, "in", "first"),
            msg("new2", now - 30, "in", "second"),
            msg("junk", now - 20, "junk", "spam"),
            seen,
            msg("acted", now - 5, "in", "flagged here"),
        ],
    );
    let acted = s.find_message(a, "acted").unwrap().unwrap();
    s.apply_action(acted, &Action::SetFlagged(true)).unwrap();
    assert_eq!(s.waiting_arrivals().unwrap(), 6);

    let got = s.deliverable_arrivals(cutoff, forget).unwrap();
    assert_eq!(subjects(&got), ["second", "first"], "newest first");
    assert_eq!(got[0].code.as_deref(), Some("4821"));
    assert_eq!(s.waiting_arrivals().unwrap(), 2, "the rest dropped, these two still waiting");
    assert_eq!(subjects(&s.deliverable_arrivals(cutoff, forget).unwrap()), ["second", "first"], "delivered again");

    // Acknowledged: never again.
    let first = s.find_message(a, "new1").unwrap().unwrap();
    assert_eq!(s.acknowledge_arrivals(&[first, MessageId(999)]).unwrap(), 1);
    assert_eq!(subjects(&s.deliverable_arrivals(cutoff, forget).unwrap()), ["second"]);

    // Read on another device, then unread again: dropped for good.
    let mut second = msg("new2", now - 30, "in", "second");
    second.seen = true;
    s.upsert_message(a, &second, "x", None).unwrap();
    assert!(s.deliverable_arrivals(cutoff, forget).unwrap().is_empty());
    second.seen = false;
    s.upsert_message(a, &second, "x", None).unwrap();
    assert!(s.deliverable_arrivals(cutoff, forget).unwrap().is_empty());

    // Removed and stored again (a relisting, a verify): not recorded again.
    let mut batch = s.begin_sync(a).unwrap();
    batch.remove(&["new1".to_owned()]).unwrap();
    batch.commit().unwrap();
    arrive(&mut s, a, &[msg("new1", now - 60, "in", "first"), msg("new3", now, "in", "third")]);
    assert_ne!(s.find_message(a, "new1").unwrap().unwrap(), first, "stored anew");
    assert_eq!(subjects(&s.deliverable_arrivals(cutoff, forget).unwrap()), ["third"]);

    // Pruned by when they were recorded, whatever the mail's dates.
    let far = i64::MAX / 2;
    s.deliverable_arrivals(cutoff, far).unwrap();
    let left: i64 = s.connection().query_row("SELECT count(*) FROM arrivals", [], |r| r.get(0)).unwrap();
    assert_eq!(left, 0);
}

/// A banner's put-away acts only on mail in the inbox, deciding and writing
/// at once, and hands back the row as it was.
#[test]
fn put_away_if_in_inbox_checks_and_writes_together() {
    let (mut s, a) = setup();
    arrive(&mut s, a, &[msg("r1", 10, "in", "Sign in"), msg("j1", 11, "junk", "spam")]);
    let r1 = s.find_message(a, "r1").unwrap().unwrap();
    let before = s.put_away_if_in_inbox(r1).unwrap().unwrap();
    assert_eq!((before.role, before.code.as_deref()), (Some(Role::Inbox), Some("4821")));
    assert_eq!(s.row(r1).unwrap().unwrap().role, Some(Role::Archive));
    assert_eq!(s.pending_operations().unwrap().len(), 1, "queued like any put-away");
    assert!(s.put_away_if_in_inbox(r1).unwrap().is_none(), "not in the inbox any more");
    let j1 = s.find_message(a, "j1").unwrap().unwrap();
    assert!(s.put_away_if_in_inbox(j1).unwrap().is_none());
    assert_eq!(s.row(j1).unwrap().unwrap().role, Some(Role::Junk), "untouched");
    assert!(s.put_away_if_in_inbox(MessageId(999)).unwrap().is_none());
    assert_eq!(s.pending_operations().unwrap().len(), 1);
}

/// Every store has its own identity, kept across opens.
#[test]
fn a_store_keeps_its_own_identity() {
    let dir = tempfile::tempdir().unwrap();
    let (p1, p2) = (dir.path().join("a.db"), dir.path().join("b.db"));
    let id = Store::open(&p1).unwrap().store_id().unwrap();
    assert_eq!(id.len(), 32);
    assert_eq!(Store::open(&p1).unwrap().store_id().unwrap(), id);
    assert_ne!(Store::open(&p2).unwrap().store_id().unwrap(), id);
}

/// One row by id, with its code; `None` once the message is gone.
#[test]
fn a_row_by_id_carries_the_code() {
    let (mut s, a) = setup();
    let mut batch = s.begin_sync(a).unwrap();
    let up = batch
        .upsert(&msg("r1", 10, "in", "Sign in"), &Body { code: Some("482913"), ..Body::text("Your code is 482913") })
        .unwrap();
    batch.commit().unwrap();
    let row = s.row(up.id).unwrap().unwrap();
    assert_eq!((row.subject.as_str(), row.code.as_deref()), ("Sign in", Some("482913")));
    assert_eq!(s.list(ListKind::Inbox, 10, None).unwrap()[0].code.as_deref(), Some("482913"));
    assert_eq!(s.message(up.id).unwrap().unwrap().code.as_deref(), Some("482913"));
    let changed = s.set_codes(&[(up.id, None), (MessageId(999), Some("1"))]).unwrap();
    assert_eq!(changed, 1);
    assert_eq!(s.row(up.id).unwrap().unwrap().code, None);
    let mut batch = s.begin_sync(a).unwrap();
    batch.remove(&["r1".to_owned()]).unwrap();
    batch.commit().unwrap();
    assert_eq!(s.row(up.id).unwrap(), None);
}
