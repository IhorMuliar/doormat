//! Golden tests: every `tests/fixtures/NAME.html` (and `NAME.txt`) is
//! converted and compared with `NAME.expected`, which holds the text, the
//! links as `[label] url`, and the preview.
//!
//! The fixtures were written for this crate, modelled on real mail of each
//! kind. After an intended change in output, regenerate with
//! `UPDATE_GOLDEN=1 cargo test -p doormat-text --test golden` and review the
//! diff.

use std::path::{Path, PathBuf};

use doormat_text::{Readable, find_code, readable};

fn render(r: &Readable) -> String {
    let mut s = String::new();
    s.push_str(&r.text);
    s.push_str("\n==== links ====\n");
    for l in &r.links {
        let label = &r.text[l.start as usize..l.end as usize];
        s.push_str(&format!("[{label}] {}\n", l.url));
    }
    s.push_str("==== preview ====\n");
    s.push_str(&r.preview);
    s.push('\n');
    s
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn check(name: &str, r: &Readable) {
    let got = render(r);
    let path = fixtures().join(format!("{name}.expected"));
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, &got).unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("{} missing; run with UPDATE_GOLDEN=1", path.display()));
    assert!(
        got == want,
        "{name}: output differs from {}\n--- got ---\n{got}\n--- want ---\n{want}",
        path.display()
    );
}

fn read(name: &str) -> String {
    std::fs::read_to_string(fixtures().join(name)).unwrap()
}

macro_rules! golden_html {
    ($($name:ident),* $(,)?) => {$(
        #[test]
        fn $name() {
            let html = read(concat!(stringify!($name), ".html"));
            check(stringify!($name), &readable(None, Some(&html)));
        }
    )*};
}

golden_html!(
    receipt_nested,
    shipping,
    login_code,
    cyrillic_code,
    cyrillic_receipt,
    newsletter,
    reply_gmail,
    reply_outlook,
    malformed,
    promo_zero_font,
    order_layout,
);

#[test]
fn plain_reply() {
    let txt = read("plain_reply.txt");
    check("plain_reply", &readable(Some(&txt), None));
}

/// Links point at the label text, on character boundaries.
#[test]
fn link_ranges_are_labels() {
    for name in ["receipt_nested.html", "shipping.html", "newsletter.html", "reply_gmail.html"] {
        let r = readable(None, Some(&read(name)));
        let mut last = 0;
        for l in &r.links {
            assert!(l.start < l.end, "{name}: empty link");
            assert!(l.start >= last, "{name}: links out of order or overlapping");
            assert!(r.text.is_char_boundary(l.start as usize));
            assert!(r.text.is_char_boundary(l.end as usize));
            last = l.end;
        }
    }
}

/// One-time codes in the fixtures: the two code mails give their code (as
/// pasted, without the space), every other kind of mail gives none.
#[test]
fn codes_in_fixtures() {
    let cases = [
        ("login_code.html", "Your sign-in code", Some("481907")),
        ("cyrillic_code.html", "Код подтверждения", Some("734912")),
        ("receipt_nested.html", "Your receipt", None),
        ("shipping.html", "Your order has shipped", None),
        ("cyrillic_receipt.html", "Ваш чек", None),
        ("newsletter.html", "This week", None),
        ("reply_gmail.html", "Re: plans", None),
        ("reply_outlook.html", "RE: plans", None),
        ("malformed.html", "", None),
        ("promo_zero_font.html", "Sale", None),
        ("order_layout.html", "Your order", None),
    ];
    for (name, subject, want) in cases {
        let r = readable(None, Some(&read(name)));
        assert_eq!(find_code(subject, &r.text).as_deref(), want, "{name}");
    }
    let plain = readable(Some(&read("plain_reply.txt")), None);
    assert_eq!(find_code("Re: the plan", &plain.text), None);
}
