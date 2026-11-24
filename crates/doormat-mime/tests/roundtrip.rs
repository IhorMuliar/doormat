//! Builds drafts and reads them back twice: with the small reader in
//! `support` (written from the RFCs for these tests) and with mail-parser
//! (Stalwart's parser, an implementation that has met real mail). Both
//! must give back the subject, the addresses and names, the text, and each
//! file's name and bytes.

mod support;

use doormat_mime::{MimeAttachment, MimeDraft, build};
use mail_parser::{MessageParser, MimeHeaders};
use support::*;

/// The owner's text as it reads back: CRLF line ends.
fn wire_text(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', "\r\n")
}

/// What a reader should see for a display name.
fn shown(name: &Option<String>) -> Option<String> {
    name.as_ref()
        .map(|n| n.replace('\t', " ").trim().to_owned())
        .filter(|n| !n.is_empty())
}

fn round_trip(d: &MimeDraft) {
    let built = build(d).unwrap();
    let raw = &built.raw;
    assert_wire_safe(raw);
    check_own_reader(d, raw);
    check_mail_parser(d, raw, &built.message_id);
}

fn check_own_reader(d: &MimeDraft, raw: &[u8]) {
    let m = parse(raw);
    for (name, value) in &m.headers {
        if !name.starts_with("content-") {
            // Folded header lines stay inside 78 columns here (no address
            // or id in these drafts is that long).
            assert!(value.len() < 2000, "{name}");
        }
    }
    for line in std::str::from_utf8(raw)
        .unwrap()
        .split("\r\n\r\n")
        .next()
        .unwrap()
        .split("\r\n")
    {
        assert!(line.len() <= 78, "header line {line:?}");
    }
    for name in [
        "date",
        "from",
        "to",
        "subject",
        "message-id",
        "mime-version",
        "content-type",
    ] {
        assert_eq!(m.count(name), 1, "{name}");
    }
    assert_eq!(m.count("cc") + m.count("bcc"), 0);
    let subject = d.subject.replace('\t', " ");
    assert_eq!(
        words(m.header("subject").unwrap()),
        subject.trim_matches(' ')
    );

    let from = mailboxes(m.header("from").unwrap());
    assert_eq!(
        from,
        [(shown(&d.from.name), d.from.email.trim().to_owned())]
    );
    let to = mailboxes(m.header("to").unwrap());
    let want: Vec<_> =
        d.to.iter()
            .map(|a| (shown(&a.name), a.email.trim().to_owned()))
            .collect();
    assert_eq!(to, want);

    let (text_part, files) = if d.attachments.is_empty() {
        let mut body = m.body.clone();
        // The message's last CRLF ends the last line.
        assert!(body.ends_with(b"\r\n"));
        body.truncate(body.len() - 2);
        (
            Part {
                headers: m.headers.clone(),
                body,
            },
            vec![],
        )
    } else {
        assert!(
            m.header("content-type")
                .unwrap()
                .starts_with("multipart/mixed;")
        );
        let mut parts = parts(&m);
        let text = parts.remove(0);
        (text, parts)
    };
    assert_eq!(
        text_part.header("content-type"),
        Some("text/plain; charset=utf-8")
    );
    assert_eq!(
        text_part.header("content-transfer-encoding"),
        Some("quoted-printable")
    );
    let text = String::from_utf8(unqp(&text_part.body)).unwrap();
    assert_eq!(text, wire_text(&d.text));

    assert_eq!(files.len(), d.attachments.len());
    for (part, a) in files.iter().zip(&d.attachments) {
        let want = expected_name(a);
        let cd = part.header("content-disposition").unwrap();
        assert!(cd.starts_with("attachment;"));
        assert_eq!(disposition_name(cd).unwrap(), want);
        let ct = part.header("content-type").unwrap();
        assert_eq!(words(&param(ct, "name").unwrap()), want);
        assert_eq!(part.header("content-transfer-encoding"), Some("base64"));
        let body = std::str::from_utf8(&part.body).unwrap();
        assert!(body.split("\r\n").all(|l| l.len() <= 76));
        assert_eq!(unbase64(body), a.bytes);
    }
}

fn expected_name(a: &MimeAttachment) -> String {
    match a.name.replace('\t', " ").trim_matches(' ') {
        "" => "file".into(),
        n => n.to_owned(),
    }
}

fn check_mail_parser(d: &MimeDraft, raw: &[u8], message_id: &str) {
    let m = MessageParser::default()
        .parse(raw)
        .expect("mail-parser reads it");
    let subject = d.subject.replace('\t', " ");
    assert_eq!(m.subject().unwrap_or(""), subject.trim_matches(' '));
    let from = m.from().unwrap().first().unwrap();
    assert_eq!(from.address(), Some(d.from.email.trim()));
    assert_eq!(from.name().map(String::from), shown(&d.from.name));
    let to: Vec<_> = m
        .to()
        .unwrap()
        .iter()
        .map(|a| (a.name().map(String::from), a.address().unwrap().to_owned()))
        .collect();
    let want: Vec<_> =
        d.to.iter()
            .map(|a| (shown(&a.name), a.email.trim().to_owned()))
            .collect();
    assert_eq!(to, want);
    assert_eq!(m.message_id(), Some(message_id));
    if let Some(parent) = &d.in_reply_to {
        assert_eq!(m.in_reply_to().as_text(), Some(parent.as_str()));
        let refs = m.references();
        let refs: Vec<&str> = match refs.as_text_list() {
            Some(list) => list.iter().map(|s| s.as_ref()).collect(),
            None => refs.as_text().into_iter().collect(),
        };
        assert_eq!(refs.last(), Some(&parent.as_str()));
    }
    let date = m.date().unwrap();
    assert_eq!((date.year, date.month, date.day), (2026, 11, 24));

    let text = m.body_text(0).unwrap_or_default();
    let want = wire_text(&d.text);
    if d.attachments.is_empty() {
        // A single-part body ends with the message's last line end.
        assert_eq!(text.strip_suffix("\r\n").unwrap_or(&text), want);
    } else {
        assert_eq!(text, want);
    }

    let files: Vec<_> = m.attachments().collect();
    assert_eq!(files.len(), d.attachments.len());
    for (part, a) in files.iter().zip(&d.attachments) {
        assert_eq!(part.attachment_name(), Some(expected_name(a).as_str()));
        assert_eq!(part.contents(), a.bytes.as_slice());
    }
}

/// Bytes that look like nothing in particular.
fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

#[test]
fn ascii() {
    let mut d = draft();
    d.subject =
        "Lunch on Friday? We could try the place near the station, or the one by the river".into();
    d.text =
        "Hi Anna,\n\nFriday works. = signs, trailing spaces   \nand tabs\t\n.\nFrom here on.\n"
            .into();
    d.to = vec![
        addr(Some("Anna"), "anna@example.com"),
        addr(
            Some("Smith, John \"JJ\" \\o/"),
            "john.smith+mail@sub.example.co.uk",
        ),
        addr(Some(""), "bare@example.com"),
    ];
    round_trip(&d);
}

#[test]
fn ukrainian() {
    let mut d = draft();
    d.from = addr(Some("Ігор Муляр"), "ihor@muliar.dev");
    d.to = vec![addr(
        Some("Олена Іванівна Коваленко-Шевченко"),
        "olena@example.com",
    )];
    d.subject = "Re: Квитки до Львова на 12 грудня — підтвердження бронювання № 4471".into();
    d.text = "Добрий день!\n\nЇжак з'їв ґудзик. Є, ї, і, ґ.\n".into();
    d.in_reply_to = Some("CAOrig.1234@mail.gmail.com".into());
    d.references = vec![
        "first@example.com".into(),
        "CAOrig.1234@mail.gmail.com".into(),
    ];
    d.attachments = vec![
        file("Квитки.pdf", b"%PDF-1.4\n..."),
        file(
            "Посадковий талон — Ігор Муляр, рейс PS 101, 12 грудня 2026 року.pdf",
            &noise(5000, 7),
        ),
    ];
    round_trip(&d);
}

#[test]
fn emoji_and_mixed_scripts() {
    let mut d = draft();
    d.from = addr(Some("Ihor 🚀 Muliar"), "ihor@muliar.dev");
    d.subject = "👋🏽 Hello, 世界, привіт, مرحبا, 🇺🇦🇺🇦🇺🇦🇺🇦🇺🇦🇺🇦🇺🇦🇺🇦🇺🇦🇺🇦 👨‍👩‍👧‍👦".into();
    d.text = "👨‍👩‍👧‍👦".repeat(40);
    d.attachments = vec![file("🙂 smile 😀.png", &noise(300, 3))];
    round_trip(&d);
}

#[test]
fn long_lines() {
    let mut d = draft();
    d.text = format!(
        "{}\n{}\n{}\n{} \n",
        "x".repeat(5000),
        "word ".repeat(400),
        "ї".repeat(2000),
        "=".repeat(500)
    );
    d.subject = format!("{} {}", "a".repeat(200), "b ".repeat(100).trim_end());
    round_trip(&d);
}

#[test]
fn empty_text_and_subject() {
    let mut d = draft();
    d.text = String::new();
    d.subject = String::new();
    round_trip(&d);
    d.attachments = vec![file("", b"")];
    round_trip(&d);
}

#[test]
fn many_attachments() {
    let mut d = draft();
    d.subject = "Фото з поїздки".into();
    d.attachments = (0..40)
        .map(|i| {
            let name = match i % 4 {
                0 => format!("IMG_{i:04}.JPG"),
                1 => format!("Фото {i} — Карпати.heic"),
                2 => format!("file \"{i}\"; name=x.bin"),
                _ => format!("{}{i}.txt", "дуже довга назва ".repeat(6)),
            };
            // Text files hold text: a reader may decode them by charset.
            let bytes = if i % 4 == 3 {
                "рядок\n".repeat(i).into_bytes()
            } else {
                noise(i * 97, i as u64)
            };
            MimeAttachment {
                name,
                bytes,
                content_type: None,
            }
        })
        .collect();
    let built = build(&d).unwrap();
    let raw = String::from_utf8(built.raw).unwrap();
    assert!(raw.contains("Content-Type: image/jpeg; name=\"IMG_0000.JPG\""));
    assert!(raw.contains("Content-Type: image/heic;"));
    round_trip(&d);
}

#[test]
fn crlf_and_cr_in_text() {
    let mut d = draft();
    d.text = "one\r\ntwo\rthree\n\n".into();
    round_trip(&d);
}

#[test]
fn given_types() {
    let mut d = draft();
    d.attachments = vec![
        MimeAttachment {
            name: "a".into(),
            bytes: b"x".to_vec(),
            content_type: Some("Application/X-Thing".into()),
        },
        MimeAttachment {
            name: "b.eml".into(),
            bytes: b"y".to_vec(),
            content_type: Some("message/rfc822".into()),
        },
    ];
    let raw = String::from_utf8(build(&d).unwrap().raw).unwrap();
    assert!(raw.contains("Content-Type: application/x-thing; name=\"a\""));
    assert!(raw.contains("Content-Type: application/octet-stream; name=\"b.eml\""));
    round_trip(&d);
}

#[test]
fn long_reference_chain() {
    let mut d = draft();
    d.references = (0..60)
        .map(|i| format!("message-{i:03}.{}@example.com", "x".repeat(30)))
        .collect();
    d.in_reply_to = Some("parent@example.com".into());
    let built = build(&d).unwrap();
    let m = parse(&built.raw);
    let refs: Vec<&str> = m.header("references").unwrap().split(' ').collect();
    assert_eq!(refs.len(), 20);
    assert!(refs[0].starts_with("<message-000."));
    assert!(refs[1].starts_with("<message-042."));
    assert_eq!(refs[19], "<parent@example.com>");
    round_trip(&d);
}
