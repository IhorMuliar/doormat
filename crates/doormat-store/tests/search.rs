//! Search with its options, the "Only from" counts, hit lines and marks,
//! and the arrival addresses for the From picker.

use doormat_model::{AccountKind, Address, AttachmentMeta, FetchedMessage, Mailbox, Role};
use doormat_store::{AccountId, ListPosition, Mark, MessageId, SearchOptions, Store, marks};

fn setup() -> (Store, AccountId) {
    let mut s = Store::open_in_memory().unwrap();
    let a = s.add_account(AccountKind::Jmap, "me@example.com", None).unwrap();
    let boxes: Vec<Mailbox> = [("in", Role::Inbox), ("arch", Role::Archive), ("junk", Role::Junk), ("trash", Role::Trash)]
        .into_iter()
        .map(|(id, role)| Mailbox { remote_id: id.into(), name: id.into(), role })
        .collect();
    s.set_mailboxes(a, &boxes).unwrap();
    (s, a)
}

fn msg(id: &str, at: i64, mailbox: &str, subject: &str, from: (&str, &str)) -> FetchedMessage {
    FetchedMessage {
        remote_id: id.into(),
        mailbox_ids: vec![mailbox.into()],
        received_at: at,
        subject: subject.into(),
        from: vec![Address { name: Some(from.0.into()), email: from.1.into() }],
        ..Default::default()
    }
}

/// What `marks` highlights in `text`, as the highlighted strings.
fn marked<'a>(text: &'a str, ms: &[Mark]) -> Vec<&'a str> {
    ms.iter().map(|m| &text[m.start as usize..m.end as usize]).collect()
}

fn hl(text: &str, query: &str) -> Vec<String> {
    marked(text, &marks(text, query)).into_iter().map(str::to_owned).collect()
}

fn opts(include_trash: bool, sender: Option<&str>) -> SearchOptions {
    SearchOptions { include_trash, sender: sender.map(str::to_owned) }
}

/// Every page of a search, `limit` at a time.
fn pages(s: &Store, q: &str, o: &SearchOptions, limit: usize) -> Vec<Vec<MessageId>> {
    let mut out = Vec::new();
    let mut before: Option<ListPosition> = None;
    loop {
        let page = s.search_with(q, o, limit, before).unwrap();
        if page.is_empty() {
            return out;
        }
        before = page.last().map(|r| r.position());
        out.push(page.iter().map(|r| r.id).collect());
    }
}

#[test]
fn trash_and_other_senders_are_filtered_in_the_query_so_pages_are_full() {
    let (mut s, a) = setup();
    let mut kept = Vec::new();
    let mut from_olena = Vec::new();
    for i in 0..40 {
        // Every third in Trash; every other one from Olena (in two spellings).
        let mailbox = if i % 3 == 0 { "trash" } else { "arch" };
        let from = if i % 2 == 0 { ("Olena", if i % 4 == 0 { "olena@x.ua" } else { "Olena@X.UA" }) } else { ("Shop", "s@shop.example") };
        let id = s.upsert_message(a, &msg(&format!("r{i}"), 1000 + i, mailbox, "Квиток до Києва", from), "text", None).unwrap();
        if mailbox != "trash" {
            kept.push(id);
            if i % 2 == 0 {
                from_olena.push(id);
            }
        }
    }
    kept.reverse();
    from_olena.reverse();

    let default = SearchOptions::default();
    let got = pages(&s, "києв", &default, 5);
    assert!(got[..got.len() - 1].iter().all(|p| p.len() == 5), "{got:?}");
    assert_eq!(got.concat(), kept);
    assert_eq!(pages(&s, "КИЄВ", &opts(true, None), 7).concat().len(), 40);

    let olena = opts(false, Some("OLENA@x.ua"));
    let got = pages(&s, "квит", &olena, 4);
    assert!(got[..got.len() - 1].iter().all(|p| p.len() == 4), "{got:?}");
    assert_eq!(got.concat(), from_olena);
    assert!(s.search_with("квит", &opts(true, Some("nobody@x.ua")), 10, None).unwrap().is_empty());
    assert!(s.search_with("  .. ", &default, 10, None).unwrap().is_empty());
    // Plain search still finds everything.
    assert_eq!(s.search("квит", 100, None).unwrap().len(), 40);
}

#[test]
fn files_are_filtered_the_same_way() {
    let (mut s, a) = setup();
    let file = |r: &str| AttachmentMeta {
        remote_ref: r.into(),
        name: Some(format!("ticket-{r}.pdf")),
        mime_type: "application/pdf".into(),
        size: 10,
        inline: false,
    };
    for i in 0..12 {
        let mailbox = if i % 2 == 0 { "trash" } else { "arch" };
        let from = if i % 3 == 0 { ("Rail", "rail@uz.ua") } else { ("Shop", "s@shop.example") };
        let mut m = msg(&format!("r{i}"), 100 + i, mailbox, "Your order", from);
        m.attachments = vec![file(&format!("{i}"))];
        s.upsert_message(a, &m, "text", None).unwrap();
    }
    let names = |rows: Vec<doormat_store::AttachmentRow>| -> Vec<String> { rows.into_iter().filter_map(|r| r.name).collect() };
    let o = SearchOptions::default();
    assert_eq!(
        names(s.search_files_with("ticket", &o, 3, None).unwrap()),
        ["ticket-11.pdf", "ticket-9.pdf", "ticket-7.pdf"]
    );
    assert_eq!(s.search_files_with("ticket", &o, 50, None).unwrap().len(), 6);
    assert_eq!(s.search_files_with("", &o, 50, None).unwrap().len(), 6);
    assert_eq!(s.search_files_with("", &opts(true, None), 50, None).unwrap().len(), 12);
    let rail = opts(false, Some("RAIL@uz.ua"));
    assert_eq!(names(s.search_files_with("", &rail, 50, None).unwrap()), ["ticket-9.pdf", "ticket-3.pdf"]);
    assert_eq!(names(s.search_files_with("tick", &rail, 1, None).unwrap()), ["ticket-9.pdf"]);
    let first = s.search_files_with("", &rail, 1, None).unwrap();
    let next = s.search_files_with("", &rail, 1, Some(first[0].position())).unwrap();
    assert_eq!(names(next), ["ticket-3.pdf"]);
    assert!(s.search_files_with("..", &o, 50, None).unwrap().is_empty());
}

#[test]
fn sender_counts_cover_every_match_not_one_page() {
    let (mut s, a) = setup();
    let mut n = 0;
    let mut add = |s: &mut Store, mailbox: &str, from: (&str, &str), subject: &str| {
        n += 1;
        s.upsert_message(a, &msg(&format!("r{n}"), 1000 + n, mailbox, subject, from), "text", None).unwrap();
    };
    for _ in 0..60 {
        add(&mut s, "arch", ("Shop", "s@shop.example"), "Order shipped");
    }
    for _ in 0..30 {
        add(&mut s, "arch", ("Olena K", "olena@x.ua"), "Order notes");
    }
    // The same count as Olena, newer: it ranks first of the two.
    for _ in 0..29 {
        add(&mut s, "arch", ("Rail", "rail@uz.ua"), "Order ticket");
    }
    add(&mut s, "in", ("Rail UZ", "RAIL@uz.ua"), "Order ticket");
    for _ in 0..90 {
        add(&mut s, "trash", ("Spam", "spam@x.example"), "Order now");
    }
    // Without an address there is nothing to filter by: not counted.
    add(&mut s, "arch", ("No address", ""), "Order");
    add(&mut s, "arch", ("Other", "o@x.example"), "Something else");

    let o = SearchOptions { include_trash: false, sender: Some("ignored@x".into()) };
    let got = s.search_senders("ord", &o, 4).unwrap();
    let flat: Vec<(Option<&str>, &str, u64)> = got.iter().map(|c| (c.name.as_deref(), c.email.as_str(), c.messages)).collect();
    // The address as its newest match spells it, with that match's name.
    assert_eq!(flat, [(Some("Shop"), "s@shop.example", 60), (Some("Rail UZ"), "RAIL@uz.ua", 30), (Some("Olena K"), "olena@x.ua", 30)]);
    let with_trash = s.search_senders("order", &opts(true, None), 1).unwrap();
    assert_eq!((with_trash[0].email.as_str(), with_trash[0].messages), ("spam@x.example", 90));
    assert!(s.search_senders("zzz", &o, 4).unwrap().is_empty());
    assert!(s.search_senders(" .. ", &o, 4).unwrap().is_empty());
    assert!(s.search_senders("order", &o, 0).unwrap().is_empty());
}

#[test]
fn hit_lines_take_the_first_matching_line_cut_around_the_match() {
    let (mut s, a) = setup();
    let body = "Dear customer,\n\n   Your   parcel\tis on its way.\nTrack it: novaposhta.ua/track\n";
    let parcel = s.upsert_message(a, &msg("p", 1, "in", "Parcel", ("N", "n@x")), body, None).unwrap();
    let long = format!("{} the Kyiv ticket is attached {}", "word ".repeat(80), "more ".repeat(80));
    let ticket = s.upsert_message(a, &msg("t", 2, "in", "Ticket", ("N", "n@x")), &format!("Hello\n{long}"), None).unwrap();
    let blank = s.upsert_message(a, &msg("b", 3, "in", "Blank", ("N", "n@x")), "\n  \n", None).unwrap();

    let lines = s.hit_lines(&[ticket, MessageId(999), parcel, blank], "parc novaposhta.ua/tr").unwrap();
    assert_eq!(lines.iter().map(|l| l.id).collect::<Vec<_>>(), [ticket, parcel, blank]);
    // No match in the ticket's text: its first line.
    assert_eq!((lines[0].line.as_str(), lines[0].marks.len()), ("Hello", 0));
    // The parcel's first matching line, whitespace collapsed.
    assert_eq!(lines[1].line, "Your parcel is on its way.");
    assert_eq!(marked(&lines[1].line, &lines[1].marks), ["parc"]);
    assert_eq!((lines[2].line.as_str(), lines[2].marks.len()), ("", 0));
    let lines = s.hit_lines(&[parcel], "track").unwrap();
    assert_eq!(marked(&lines[0].line, &lines[0].marks), ["Track", "track"]);

    // A long line: at most 200 characters, cut around the first match.
    let l = &s.hit_lines(&[ticket], "kyiv tick").unwrap()[0];
    assert!(l.line.chars().count() <= 200, "{}", l.line.chars().count());
    assert!(l.line.starts_with('…') && l.line.ends_with('…'), "{}", l.line);
    assert!(l.line.starts_with("…word "), "{}", l.line);
    assert_eq!(marked(&l.line, &l.marks), ["Kyiv", "tick"]);
    let pos = l.line.find("Kyiv").unwrap();
    assert!(l.line[..pos].chars().count() <= 32, "context before the match: {}", &l.line[..pos]);
    let l = &s.hit_lines(&[ticket], "attached").unwrap()[0];
    assert_eq!(marked(&l.line, &l.marks), ["attached"]);
    // A match near the end fills the window from before it.
    let end = s.upsert_message(a, &msg("e", 4, "in", "End", ("N", "n@x")), &format!("{}zebra", "x ".repeat(150)), None).unwrap();
    let l = &s.hit_lines(&[end], "zeb").unwrap()[0];
    // (Less a character or two, to start at a word.)
    assert!((197..=200).contains(&l.line.chars().count()), "{}", l.line.chars().count());
    assert!(l.line.starts_with("…x x") && l.line.ends_with("x zebra"), "{}", l.line);
    assert_eq!(marked(&l.line, &l.marks), ["zeb"]);
    // Without a match, the start of the line.
    let l = &s.hit_lines(&[ticket], "").unwrap()[0];
    assert_eq!(l.line, "Hello");
}

#[test]
fn a_long_first_line_without_a_match_is_cut_at_its_end() {
    let (mut s, a) = setup();
    let text = "ґанок ".repeat(60);
    let id = s.upsert_message(a, &msg("u", 1, "in", "Ґанок", ("N", "n@x")), &text, None).unwrap();
    let l = &s.hit_lines(&[id], "zzz").unwrap()[0];
    assert_eq!(l.line.chars().count(), 200);
    assert!(l.line.starts_with("ґанок ґанок") && l.line.ends_with('…'));
    assert!(l.marks.is_empty());
}

#[test]
fn marks_follow_the_index_on_ukrainian_input() {
    // Case folds in Cyrillic; й, ї and ґ are letters of their own.
    assert_eq!(hl("Квиток до КИЄВА, Київ", "києв"), ["КИЄВ"]);
    assert_eq!(hl("Квиток до КИЄВА, Київ", "київ кв"), ["Кв", "Київ"]);
    assert!(hl("ґанок і гаї", "ганок").is_empty());
    assert_eq!(hl("ґанок і гаї", "ґан гаї"), ["ґан", "гаї"]);
    // Every apostrophe splits the word the same way.
    for text in ["п'ять днів", "п’ять днів", "пʼять днів"] {
        assert_eq!(hl(text, "пʼять"), [&text[..text.find(' ').unwrap()]], "{text}");
        assert_eq!(hl(text, "п'ят"), [&text[..text.find('я').unwrap() + 'я'.len_utf8() + 'т'.len_utf8()]], "{text}");
        assert_eq!(hl(text, "ять"), ["ять"], "{text}");
    }
    // Only the start of a word.
    assert!(hl("відправлено", "правл").is_empty());
}

#[test]
fn marks_follow_the_index_on_lithuanian_and_latin_input() {
    assert_eq!(hl("Užsakymas išsiųstas į Šiaulius", "issius siaul"), ["išsiųs", "Šiaul"]);
    assert_eq!(hl("ĄŽUOLAS", "azuol"), ["ĄŽUOL"]);
    // Composed and decomposed, the accent goes with its letter.
    assert_eq!(hl("Café", "cafe"), ["Café"]);
    assert_eq!(hl("Cafe\u{301} au lait", "cafe"), ["Cafe\u{301}"]);
    assert!(hl("Café", "afe").is_empty());
    // `pen` finds `penstore`, not `opens`.
    assert_eq!(hl("opens penstore pen", "pen"), ["pen", "pen"]);
    assert_eq!(marks("opens penstore pen", "pen"), [Mark { start: 6, end: 9 }, Mark { start: 15, end: 18 }]);
}

#[test]
fn marks_cover_a_typed_phrase_and_merge() {
    // A word with inner punctuation marks the whole matched span.
    assert_eq!(hl("Order from Amazon.com today, amazon co", "amazon.co"), ["Amazon.co", "amazon co"]);
    assert_eq!(hl("www.amazon.com", "amazon.co"), ["amazon.co"]);
    assert!(hl("amazon and co", "amazon.co").is_empty());
    // Overlapping words merge into one range; ranges come in order.
    assert_eq!(hl("amazon basics", "amazon ama basics"), ["amazon", "basics"]);
    assert_eq!(hl("amazon basics", "basics ama"), ["ama", "basics"]);
    // Operators and quotes are just text, as in the query.
    assert_eq!(hl("say \"hi\" OR bye", "\"hi\" or"), ["hi", "OR"]);
    assert!(marks("anything", "").is_empty());
    assert!(marks("anything", " .. -- ").is_empty());
    assert!(marks("", "a").is_empty());
}

#[test]
fn arrival_addresses_are_the_delivered_to_values_at_the_domains() {
    let (mut s, a) = setup();
    let mut n = 0;
    let mut deliver = |s: &mut Store, to: Option<&str>, times: usize| {
        for _ in 0..times {
            n += 1;
            let mut m = msg(&format!("r{n}"), n, "in", "Hi", ("N", "n@x"));
            m.delivered_to = to.map(str::to_owned);
            s.upsert_message(a, &m, "text", None).unwrap();
        }
    };
    deliver(&mut s, Some("shop@me.example"), 3);
    deliver(&mut s, Some("SHOP@me.example"), 1);
    deliver(&mut s, Some("rail@Me.Example"), 2);
    deliver(&mut s, Some("bank@other.example"), 9);
    deliver(&mut s, Some("no-domain"), 1);
    deliver(&mut s, None, 4);
    deliver(&mut s, Some("zoo@me.example"), 2);

    let got = s.arrival_addresses(&["ME.example".into()], 10).unwrap();
    let counts: Vec<u64> = got.iter().map(|(_, n)| *n).collect();
    assert_eq!(counts, [4, 2, 2]);
    assert!(got[0].0.eq_ignore_ascii_case("shop@me.example"));
    assert_eq!((got[1].0.as_str(), got[2].0.as_str()), ("rail@Me.Example", "zoo@me.example"));
    assert_eq!(s.arrival_addresses(&["me.example".into(), "other.example".into()], 2).unwrap()[0], ("bank@other.example".into(), 9));
    assert!(s.arrival_addresses(&[], 10).unwrap().is_empty());
    assert!(s.arrival_addresses(&["nowhere.example".into()], 10).unwrap().is_empty());
}

/// The first page's walk counts senders for the call right after it; any
/// write since, by this connection or another, or other options, count
/// again.
#[test]
fn sender_counts_after_a_page_are_never_stale() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memo.db");
    let mut s = Store::open(&path).unwrap();
    let a = s.add_account(AccountKind::Jmap, "me@example.com", None).unwrap();
    let boxes: Vec<Mailbox> = [("in", Role::Inbox), ("trash", Role::Trash)]
        .into_iter()
        .map(|(id, role)| Mailbox { remote_id: id.into(), name: id.into(), role })
        .collect();
    s.set_mailboxes(a, &boxes).unwrap();
    for i in 0..3 {
        s.upsert_message(a, &msg(&format!("r{i}"), i, "in", "Order", ("Shop", "s@shop.example")), "t", None).unwrap();
    }
    s.upsert_message(a, &msg("t", 9, "trash", "Order", ("Bin", "bin@x.example")), "t", None).unwrap();
    let o = SearchOptions::default();
    let count = |s: &Store, o: &SearchOptions| -> Vec<(String, u64)> {
        s.search_senders("order", o, 5).unwrap().into_iter().map(|c| (c.email, c.messages)).collect()
    };

    assert_eq!(s.search_with("order", &o, 1, None).unwrap().len(), 1);
    assert_eq!(count(&s, &o), [("s@shop.example".to_owned(), 3)]);
    // Other options: counted again, with Trash.
    s.search_with("order", &o, 1, None).unwrap();
    assert_eq!(count(&s, &opts(true, None)).len(), 2);
    // A sender filter on the page does not narrow the counts.
    s.search_with("order", &opts(false, Some("nobody@x")), 1, None).unwrap();
    assert_eq!(count(&s, &o), [("s@shop.example".to_owned(), 3)]);

    // This connection writes.
    s.search_with("order", &o, 1, None).unwrap();
    s.upsert_message(a, &msg("r3", 3, "in", "Order", ("Shop", "s@shop.example")), "t", None).unwrap();
    assert_eq!(count(&s, &o), [("s@shop.example".to_owned(), 4)]);
    // Another one does.
    s.search_with("order", &o, 1, None).unwrap();
    let mut other = Store::open(&path).unwrap();
    other.upsert_message(a, &msg("r4", 4, "in", "Order", ("Olena", "o@x.ua")), "t", None).unwrap();
    assert_eq!(count(&s, &o), [("s@shop.example".to_owned(), 4), ("o@x.ua".to_owned(), 1)]);
    // Another query.
    s.search_with("ord", &o, 1, None).unwrap();
    assert!(s.search_senders("zzz", &o, 5).unwrap().is_empty());
}
