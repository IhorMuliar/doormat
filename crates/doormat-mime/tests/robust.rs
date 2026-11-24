//! What the builder refuses, and random drafts: building never panics,
//! never writes a bare CR or LF or an 8-bit byte, and nothing in a draft
//! adds a header of its own.

mod support;

use doormat_mime::{MAX_ATTACHMENTS, MimeAttachment, MimeDraft, MimeError, build};
use mail_parser::MimeHeaders;
use support::*;

fn invalid(d: &MimeDraft) -> bool {
    matches!(build(d), Err(MimeError::Invalid(_)))
}

#[test]
fn no_recipient() {
    let mut d = draft();
    d.to.clear();
    assert_eq!(build(&d), Err(MimeError::NoRecipient));
}

#[test]
fn too_large() {
    let mut d = draft();
    let half = (MAX_ATTACHMENTS / 2) as usize;
    d.attachments = vec![file("a.bin", &vec![0; half]), file("b.bin", &vec![0; half])];
    assert!(build(&d).is_ok());
    d.attachments.push(file("c.bin", b"x"));
    assert_eq!(
        build(&d),
        Err(MimeError::TooLarge {
            bytes: MAX_ATTACHMENTS + 1,
            limit: MAX_ATTACHMENTS
        })
    );
}

#[test]
fn line_breaks_anywhere_in_a_header_are_refused() {
    for evil in [
        "\r\nBcc: eve@evil.example",
        "\nBcc: eve@evil.example",
        "\rX: y",
        "a\r\n b",
        "\u{85}",
    ] {
        let mut d = draft();
        d.subject = format!("Hi{evil}");
        assert!(invalid(&d), "subject {evil:?}");

        let mut d = draft();
        d.from.name = Some(format!("Ihor{evil}"));
        assert!(invalid(&d), "from name");
        let mut d = draft();
        d.from.email = format!("ihor@muliar.dev{evil}");
        assert!(invalid(&d), "from address");
        let mut d = draft();
        d.to.push(addr(Some(&format!("x{evil}")), "x@y.z"));
        assert!(invalid(&d), "to name");
        let mut d = draft();
        d.to.push(addr(None, &format!("x@y.z{evil}")));
        assert!(invalid(&d), "to address");

        let mut d = draft();
        d.attachments = vec![file(&format!("a{evil}.pdf"), b"x")];
        assert!(invalid(&d), "file name");
        let mut d = draft();
        d.attachments = vec![MimeAttachment {
            name: "a".into(),
            bytes: vec![],
            content_type: Some(format!("text/plain{evil}")),
        }];
        assert!(invalid(&d), "file type");

        let mut d = draft();
        d.unique = format!("abc{evil}");
        assert!(invalid(&d), "unique");
        let mut d = draft();
        d.message_id_domain = format!("muliar.dev{evil}");
        assert!(invalid(&d), "domain");
    }
    for evil in ["\r\nBcc: eve@evil.example", "\nX: y", "a\rb"] {
        let mut d = draft();
        d.in_reply_to = Some(format!("id@x{evil}"));
        assert!(invalid(&d), "in-reply-to");
        let mut d = draft();
        d.references = vec!["ok@x".into(), format!("id@x{evil}")];
        assert!(invalid(&d), "references");
    }
}

#[test]
fn addresses_that_do_not_parse_are_refused() {
    for bad in [
        "",
        "anna",
        "anna@",
        "@example.com",
        "Anna <anna@example.com>",
        "anna@example.com, eve@evil",
        "anna@exa mple.com",
        "an\"na@example.com",
        "anna@example..com",
        "анна@example.com",
    ] {
        let mut d = draft();
        d.to = vec![addr(None, bad)];
        assert!(invalid(&d), "to {bad:?}");
        let mut d = draft();
        d.from = addr(Some("Ihor"), bad);
        assert!(invalid(&d), "from {bad:?}");
    }
}

#[test]
fn ids_and_dates_that_do_not_fit_are_refused() {
    for (unique, domain) in [
        ("", "x.y"),
        ("a b", "x.y"),
        ("a@b", "x.y"),
        ("<a>", "x.y"),
        ("abc", ""),
        ("abc", "x y"),
    ] {
        let mut d = draft();
        d.unique = unique.into();
        d.message_id_domain = domain.into();
        assert!(invalid(&d), "{unique:?} {domain:?}");
    }
    let mut d = draft();
    d.in_reply_to = Some("has space@x".into());
    assert!(invalid(&d));
    // A malformed old reference is left out rather than failing the reply.
    let mut d = draft();
    d.in_reply_to = Some("<parent@x>".into());
    d.references = vec!["weird id".into(), "root@x".into()];
    let raw = String::from_utf8(build(&d).unwrap().raw).unwrap();
    assert!(raw.contains("In-Reply-To: <parent@x>\r\nReferences: <root@x> <parent@x>\r\n"));

    let mut d = draft();
    d.date = i64::MAX;
    assert!(invalid(&d));
    let mut d = draft();
    d.utc_offset_minutes = 24 * 60;
    assert!(invalid(&d));
}

/// xorshift64*, so failures reproduce.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn string(&mut self, max: usize) -> String {
        const PIECES: &[&str] = &[
            "a",
            "Z",
            "0",
            " ",
            "  ",
            "\t",
            ".",
            "@",
            "\"",
            "\\",
            ",",
            ";",
            "<",
            ">",
            "(",
            ")",
            "=",
            "?",
            "=?",
            "?=",
            "_",
            "From ",
            "-",
            "--",
            "=_doormat_",
            "ї",
            "Ґ",
            "й",
            "€",
            "😀",
            "👨‍👩‍👧‍👦",
            "\u{200b}",
            "\u{2028}",
            "é",
            "中",
            "%",
            "*",
            "'",
            "/",
        ];
        const HOSTILE: &[&str] = &["\r", "\n", "\r\n", "\0", "\u{7f}", "\u{85}", "\u{1b}"];
        let len = self.below(max + 1);
        let mut s = String::new();
        for _ in 0..len {
            if self.chance(3) {
                s.push_str(&"x".repeat(self.below(200)));
            } else if self.chance(1) {
                s.push_str(HOSTILE[self.below(HOSTILE.len())]);
            } else {
                s.push_str(PIECES[self.below(PIECES.len())]);
            }
        }
        s
    }

    fn email(&mut self) -> String {
        match self.below(4) {
            0 => self.string(6),
            1 => format!("{}@{}", self.string(3), self.string(3)),
            _ => format!("u{}@ex{}.com", self.below(1000), self.below(10)),
        }
    }

    fn address(&mut self) -> doormat_model::Address {
        let name = if self.chance(60) {
            Some(self.string(12))
        } else {
            None
        };
        let email = self.email();
        doormat_model::Address { name, email }
    }

    fn id(&mut self) -> String {
        if self.chance(80) {
            format!("m{}@ex.com", self.next())
        } else {
            self.string(5)
        }
    }

    fn draft(&mut self) -> MimeDraft {
        let to = (0..self.below(4)).map(|_| self.address()).collect();
        let attachments = (0..self.below(4))
            .map(|_| MimeAttachment {
                name: self.string(10),
                bytes: (0..self.below(300)).map(|_| self.next() as u8).collect(),
                content_type: match self.below(4) {
                    0 => Some(self.string(4)),
                    1 => Some("image/png".into()),
                    _ => None,
                },
            })
            .collect();
        MimeDraft {
            from: self.address(),
            to,
            subject: self.string(30),
            text: self.string(60),
            in_reply_to: if self.chance(40) {
                Some(self.id())
            } else {
                None
            },
            references: (0..self.below(5)).map(|_| self.id()).collect(),
            attachments,
            date: if self.chance(90) {
                (self.next() % 4_000_000_000) as i64
            } else {
                self.next() as i64
            },
            utc_offset_minutes: self.below(1800) as i32 - 900,
            message_id_domain: if self.chance(90) {
                "ex.com".into()
            } else {
                self.string(3)
            },
            unique: if self.chance(90) {
                format!("{:032x}", self.next())
            } else {
                self.string(3)
            },
        }
    }
}

const ALLOWED: &[&str] = &[
    "date",
    "from",
    "to",
    "subject",
    "message-id",
    "in-reply-to",
    "references",
    "mime-version",
    "content-type",
    "content-transfer-encoding",
];

fn breaks(s: &str) -> bool {
    s.contains(['\r', '\n'])
}

fn has_break(d: &MimeDraft) -> bool {
    let names = std::iter::once(&d.from).chain(&d.to);
    names
        .clone()
        .any(|a| breaks(&a.email) || a.name.as_deref().is_some_and(breaks))
        || breaks(&d.subject)
        || breaks(&d.unique)
        || breaks(&d.message_id_domain)
        || d.in_reply_to.as_deref().is_some_and(breaks)
        || d.references.iter().any(|r| breaks(r))
        || d.attachments
            .iter()
            .any(|a| breaks(&a.name) || a.content_type.as_deref().is_some_and(breaks))
}

#[test]
fn random_drafts() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut built = 0;
    for round in 0..20_000 {
        let mut d = rng.draft();
        // Most rounds get a usable frame, so the bodies are exercised too.
        if rng.chance(70) {
            d.from.email = "me@ex.com".into();
            for a in &mut d.to {
                if rng.chance(80) {
                    a.email = format!("u{round}@ex.com");
                }
            }
            if !rng.chance(10) {
                d.to.push(rng.address());
                let last = d.to.len() - 1;
                d.to[last].email = "you@ex.com".into();
            }
        }
        let result = build(&d);
        if has_break(&d) {
            assert!(
                result.is_err(),
                "round {round}: a line break got through: {d:?}"
            );
        }
        let Ok(b) = result else { continue };
        built += 1;
        assert_wire_safe(&b.raw);
        let m = parse(&b.raw);
        for (name, _) in &m.headers {
            assert!(
                ALLOWED.contains(&name.as_str()),
                "round {round}: header {name:?}"
            );
            assert_eq!(m.count(name), 1, "round {round}: {name} twice");
        }
        assert_eq!(
            m.header("message-id").unwrap(),
            format!("<{}>", b.message_id)
        );
        if !d.attachments.is_empty() {
            let parts = parts(&m);
            assert_eq!(parts.len(), d.attachments.len() + 1, "round {round}");
            for (part, a) in parts.iter().skip(1).zip(&d.attachments) {
                for (name, _) in &part.headers {
                    assert!(
                        name.starts_with("content-"),
                        "round {round}: part header {name:?}"
                    );
                }
                assert_eq!(unbase64(std::str::from_utf8(&part.body).unwrap()), a.bytes);
            }
        }
        let parsed = mail_parser::MessageParser::default()
            .parse(&b.raw)
            .expect("mail-parser reads it");
        let subject = d.subject.replace('\t', " ");
        assert_eq!(
            words(m.header("subject").unwrap()),
            subject.trim_matches(' '),
            "round {round}"
        );
        assert_eq!(
            parsed.subject().unwrap_or(""),
            subject.trim_matches(' '),
            "round {round}"
        );
        let want = d
            .text
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace('\n', "\r\n");
        let text = parsed.body_text(0).unwrap_or_default();
        let text = if d.attachments.is_empty() {
            text.strip_suffix("\r\n").unwrap_or(&text).to_owned()
        } else {
            text.into_owned()
        };
        assert_eq!(text, want, "round {round}");
        let shown = |a: &doormat_model::Address| {
            let name = a
                .name
                .as_deref()
                .map(|n| n.replace('\t', " ").trim_matches(' ').to_owned());
            (
                name.filter(|n| !n.is_empty()),
                a.email.trim_matches([' ', '\t']).to_owned(),
            )
        };
        let want: Vec<_> = d.to.iter().map(shown).collect();
        assert_eq!(mailboxes(m.header("to").unwrap()), want, "round {round}");
        let to: Vec<_> = parsed
            .to()
            .unwrap()
            .iter()
            .map(|a| {
                (
                    a.name().map(String::from),
                    a.address().unwrap_or("").to_owned(),
                )
            })
            .collect();
        assert_eq!(to, want, "round {round}");
        let names: Vec<_> = parsed
            .attachments()
            .map(|p| p.attachment_name().unwrap_or("").to_owned())
            .collect();
        let want: Vec<_> = d
            .attachments
            .iter()
            .map(|a| match a.name.replace('\t', " ").trim_matches(' ') {
                "" => "file".to_owned(),
                n => n.to_owned(),
            })
            .collect();
        assert_eq!(names, want, "round {round}");
    }
    assert!(built > 2_000, "only {built} drafts built");
}
