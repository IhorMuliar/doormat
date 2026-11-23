//! Hostile and degenerate input: deep nesting, huge bodies, malformed
//! markup, random tag soup. None of it may panic, hang or overflow the
//! stack, and every result must keep its invariants.

use std::time::{Duration, Instant};

use doormat_text::{MAX_TEXT, Readable, Source, find_code, from_html, from_plain, readable};

/// Link ranges are ordered, non-empty, inside the text, on char boundaries.
fn valid(r: &Readable) {
    let mut last = 0;
    for l in &r.links {
        assert!(l.start < l.end && l.start >= last, "bad link order {l:?}");
        assert!((l.end as usize) <= r.text.len());
        assert!(r.text.is_char_boundary(l.start as usize));
        assert!(r.text.is_char_boundary(l.end as usize));
        last = l.end;
    }
    assert!(!r.text.contains("\n\n\n"), "more than one blank line");
    assert!(!r.preview.contains('\n'));
}

/// Runs `f` on a thread with a small stack, as an iPhone extension or a
/// worker thread would have.
fn small_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap()
}

#[test]
fn deep_divs() {
    let html = "<div>".repeat(100_000) + "deep" + &"</div>".repeat(100_000);
    let r = small_stack(move || from_html(&html));
    assert_eq!(r.text, "deep");
}

#[test]
fn deep_tables() {
    let html = "<table><tr><td>".repeat(30_000) + "cell";
    let r = small_stack(move || from_html(&html));
    assert_eq!(r.text, "cell");
    valid(&r);
}

#[test]
fn deep_quotes_and_lists() {
    let html = "<blockquote>".repeat(5_000) + "q" + &"<ul><li>".repeat(5_000) + "item";
    let r = small_stack(move || from_html(&html));
    valid(&r);
    assert!(r.text.contains('q') && r.text.contains("item"));
}

#[test]
fn deep_inline_with_stray_end_tags() {
    // Every end tag searches the open elements; depth is capped, so this
    // stays linear.
    let html = "<b>".repeat(10_000) + "x" + &"</i>".repeat(200_000);
    let t = Instant::now();
    let r = from_html(&html);
    assert_eq!(r.text, "x");
    assert!(t.elapsed() < Duration::from_secs(5));
}

#[test]
fn deep_style_sheet_nesting() {
    // Nested at-rules once recursed without limit: a stack overflow here,
    // quadratic time at smaller depths.
    let html = format!("<style>{}</style><p>ok</p>", "@media x{".repeat(400_000));
    let t = Instant::now();
    let r = small_stack(move || from_html(&html));
    assert_eq!(r.text, "ok");
    assert!(t.elapsed() < Duration::from_secs(5));
}

#[test]
fn unclosed_style_rule_with_multibyte_text() {
    let r = from_html("<style>.a{color:é</style><p>ok</p>");
    assert_eq!(r.text, "ok");
}

#[test]
fn many_unclosed_img_tags() {
    // Every `<img` once scanned to the end of the body for its `>`.
    let html = format!("<p>x</p>{}", "<img".repeat(1_000_000));
    let t = Instant::now();
    let r = readable(Some("a plain part with a few words in it"), Some(&html));
    let _ = doormat_text::assess(&from_html(&html), Some(&html));
    assert!(!r.text.is_empty());
    assert!(t.elapsed() < Duration::from_secs(5));
}

#[test]
fn wide_aligned_table() {
    // Many rows by many columns: column layout must stay linear.
    let row = format!("<tr>{}</tr>", "<td>12</td>".repeat(400));
    let html = format!("<table>{}</table>", row.repeat(400));
    let t = Instant::now();
    let r = from_html(&html);
    assert!(!r.text.is_empty());
    assert!(t.elapsed() < Duration::from_secs(5));
}

#[test]
fn many_hidden_elements_before_text() {
    let html = format!("{}<p>body</p>", "<div style=\"display:none\"><span></span>x</div>".repeat(60_000));
    let t = Instant::now();
    assert_eq!(from_html(&html).text, "body");
    assert!(t.elapsed() < Duration::from_secs(5));
}

#[test]
fn huge_input_is_cut() {
    let para = "<p>Lorem ipsum dolor sit amet, consectetur adipiscing elit.</p>\n";
    let html = para.repeat(100_000); // ~6.5 MB
    let r = from_html(&html);
    assert!(r.truncated);
    assert!(r.text.len() <= MAX_TEXT + 64);
    valid(&r);
}

#[test]
fn huge_plain_is_cut() {
    let text = "a line of plain text with https://example.com/link\n".repeat(200_000);
    let r = from_plain(&text);
    assert!(r.truncated);
    assert!(r.text.len() <= MAX_TEXT + 64);
    valid(&r);
}

#[test]
fn huge_attribute() {
    let html = format!(
        "<p>before</p><img alt=\"\" src=\"data:image/png;base64,{}\"><p>after</p>",
        "QUFB".repeat(1_000_000)
    );
    let r = from_html(&html);
    assert_eq!(r.text, "before\n\nafter");
}

#[test]
fn unterminated_constructs() {
    for html in [
        "<p>visible<!-- never closed",
        "<p>visible<script>never closed",
        "<p>visible<style>never closed",
        "<p>visible<title>never closed",
        "<p>visible<svg><text>never closed",
        "<p>visible<select><option>never closed",
        "<p>visible<a href=\"https://x.example/",
        "<p>visible<!",
    ] {
        let r = from_html(html);
        assert_eq!(r.text, "visible", "input {html:?}");
    }
    // A lone `<` or `&` at the end is text, as in browsers.
    for (html, text) in [("<p>visible<", "visible<"), ("<p>visible</", "visible</"), ("<p>visible&#", "visible&#")] {
        assert_eq!(from_html(html).text, text);
    }
    let r = from_html("<plaintext><b>shown as text</b>");
    assert_eq!(r.text, "<b>shown as text</b>");
}

#[test]
fn empty_inputs() {
    assert_eq!(readable(None, None), Readable::default());
    assert_eq!(readable(Some("  \n"), Some(" ")).source, Source::Empty);
    assert_eq!(from_html("").text, "");
    assert_eq!(from_html("<html><head><style>x{}</style></head></html>").text, "");
    assert_eq!(from_plain("\u{200B}\u{FEFF}").text, "");
}

/// Pseudo-random tag soup from a fixed seed: nothing may panic and every
/// result keeps its invariants.
#[test]
fn random_tag_soup() {
    const PIECES: &[&str] = &[
        "<table>", "</table>", "<tr>", "</tr>", "<td>", "</td>", "<th colspan=3>", "<p>", "</p>",
        "<div style=\"display:none\">", "<div>", "</div>", "<span style=\"font-size:0\">",
        "<span style='font-size:14px'>", "</span>", "<br>", "<hr>", "<ul>", "<ol start=7>",
        "<li>", "</ul>", "<blockquote>", "</blockquote>", "<a href=\"https://e.example/x\">",
        "<a href=\"javascript:x\">", "</a>", "<img alt=\"two words\">", "<img width=1 height=1>",
        "<pre>", "</pre>", "<head>", "</head>", "<body>", "<svg>", "</svg>", "<select>",
        "<!--", "-->", "<script>", "</script>", "<style>", "</style>", "text ", "Привет ",
        "123 ", "$9.99", " ", "\n", "&nbsp;", "&amp;", "&#x1F600;", "\u{200C}", "\u{200D}", "😀",
        "https://bare.example/path?q=1 ", "www.example.org ", "<", ">", "\"", "'", "&", "<!doctype html>",
        "<p class=MsoNormal>", "<o:p>", "</o:p>", "<caption>", "<tbody>", "<plaintext>",
    ];
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..3_000 {
        let len = (next() % 200) as usize;
        let mut html = String::new();
        for _ in 0..len {
            html.push_str(PIECES[(next() % PIECES.len() as u64) as usize]);
        }
        let r = from_html(&html);
        valid(&r);
        let p = from_plain(&html);
        valid(&p);
        valid(&readable(Some(&html), Some(&html)));
    }
}

#[test]
fn choice_prefers_html_over_stub_plain() {
    let stub = "View this email in your browser: https://weekly.example/issues/214";
    let html = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/newsletter.html")).unwrap();
    assert_eq!(readable(Some(stub), Some(&html)).source, Source::Html);
}

#[test]
fn choice_prefers_plain_when_html_is_images() {
    let plain = "Your order 4471 has shipped. Track it with code 1Z999AA10123456784 at the carrier site.";
    let html = format!(
        "<html><body><table><tr><td><img src=\"https://x.example/banner.png\"></td></tr></table>{}</body></html>",
        "<!-- padding -->".repeat(200)
    );
    let r = readable(Some(plain), Some(&html));
    assert_eq!(r.source, Source::Plain);
    assert!(r.text.contains("1Z999AA10123456784"));
}

#[test]
fn choice_equal_content_takes_html() {
    let plain = "Hi Bob,\n\nSee you at 10.\n\nAlice";
    let html = "<div>Hi Bob,</div><div><br></div><div>See you at 10.</div><div><br></div><div>Alice</div>";
    let r = readable(Some(plain), Some(html));
    assert_eq!(r.source, Source::Html);
    assert_eq!(r.text, plain);
}

#[test]
fn plain_part_holding_html_is_converted() {
    let plain = "<!DOCTYPE html><html><body><p>Hello <b>there</b></p><style>p{}</style></body></html>";
    let r = readable(Some(plain), None);
    assert_eq!(r.source, Source::Plain);
    assert_eq!(r.text, "Hello there");
}

#[test]
fn plain_bare_urls_become_links() {
    let r = from_plain("Go to https://example.com/a?b=c, then www.example.org.\n");
    assert_eq!(r.text, "Go to https://example.com/a?b=c, then www.example.org.");
    let urls: Vec<&str> = r.links.iter().map(|l| l.url.as_str()).collect();
    assert_eq!(urls, ["https://example.com/a?b=c", "http://www.example.org"]);
    assert_eq!(&r.text[r.links[0].start as usize..r.links[0].end as usize], "https://example.com/a?b=c");
}

#[test]
fn preview_skips_boilerplate_and_quotes() {
    let r = from_plain("View this email in your browser\n\nThe meeting moved to 3pm.\n\nOn Mon, Bob wrote:\n> old text");
    assert_eq!(r.preview, "The meeting moved to 3pm.");
    let r = from_plain("NVIDIA\n\nHi Ihor,\nYour order shipped.");
    assert_eq!(r.preview, "Hi Ihor, Your order shipped.");
    let r = from_plain("SHOES   BAGS   SALE   NEW\nThe winter sale starts today.");
    assert_eq!(r.preview, "The winter sale starts today.");
    let long = "word ".repeat(100);
    let r = from_plain(&long);
    assert!(r.preview.chars().count() <= doormat_text::PREVIEW_CHARS + 1);
    assert!(r.preview.ends_with('…'));
}

#[test]
fn hidden_content_dropped() {
    let html = r#"<style>.ph{display:none}</style>
        <span class="ph">Your order shipped today</span>
        <div style="max-height:0;overflow:hidden">mobile copy</div>
        <div style="opacity:0">ghost</div>
        <div hidden>attr hidden</div>
        <table><tr><td style="font-size:0">gap<span style="font-size:16px">kept</span></td></tr></table>
        <img src="https://t.example/p.gif" width="1" height="1" alt="tracking pixel here">
        <p>body</p>"#;
    let r = from_html(html);
    assert_eq!(r.text, "kept\n\nbody");
    // The first hidden text before anything visible is the sender's preview.
    assert_eq!(r.preview, "Your order shipped today");
}

#[test]
fn speed_typical_message() {
    // A 40 KB layout-table mail must convert in well under a millisecond in
    // release builds; in debug builds allow a generous bound.
    let row = r#"<tr><td style="padding:8px"><a href="https://shop.example/p/1?utm_source=x">Product name here</a></td><td align="right">$19.99</td></tr>"#;
    let html = format!("<table><tr><td><table>{}</table></td></tr></table>", row.repeat(300));
    let t = Instant::now();
    for _ in 0..10 {
        let r = from_html(&html);
        assert_eq!(r.links.len(), 300);
    }
    assert!(t.elapsed() < Duration::from_secs(2));
}

/// One-time code detection on hostile text: huge lines, endless numbers,
/// endless code words, many lines that each look like a code. Each must
/// finish fast (it runs on every message at sync) and give no code.
#[test]
fn find_code_hostile_input() {
    let max = MAX_TEXT;
    let cut = |s: String| s[..s.len().min(max)].to_owned();
    let cases = [
        // One line of code words and codes, all different.
        cut((0..200_000).map(|i| format!("code {:06} ", 100_000 + i % 900_000)).collect()),
        // Digits joined by single spaces, forever.
        cut("1 ".repeat(400_000)),
        cut("12 34 ".repeat(100_000)),
        // A code word on every line with a different code under each.
        cut((0..60_000).map(|i| format!("Your verification code\n{:06}\n", 100_000 + i)).collect()),
        // Code words and punctuation with no digits.
        cut("verification code: ".repeat(40_000)),
        // A single enormous word.
        cut("7".repeat(max)),
        cut("A1".repeat(max / 2)),
        // Hyphens and capitals that almost make a code.
        cut("K7-Q2-Z ".repeat(80_000)),
        // Multibyte text with digits.
        cut("Код підтвердження ﻿٤٨٢٩١٣ 😀1234😀 ".repeat(15_000)),
    ];
    for text in &cases {
        let t = Instant::now();
        let got = find_code("Your verification code", text);
        assert_eq!(got, None, "input starting {:?}", &text[..40.min(text.len())]);
        assert!(t.elapsed() < Duration::from_secs(2), "slow on input starting {:?}", &text[..40.min(text.len())]);
    }
    // A huge subject.
    let subject = "Your verification code is 482913 ".repeat(100_000);
    let t = Instant::now();
    let _ = find_code(&subject, &subject);
    assert!(t.elapsed() < Duration::from_secs(2));
}

/// Random pieces of code mail, glued at random: nothing may panic, and a
/// code, when found, is 4 to 10 ASCII letters and digits.
#[test]
fn find_code_random_pieces() {
    const PIECES: &[&str] = &[
        "code", "Code:", "код", "kodas", "PIN", "OTP", "verification", "sign", "in", "is", "your", "-", "—",
        "482913", "4829", "482", "913", "48291375", "2026", "G-482913", "K7Q2ZP", "A1B2-C3D4", "order",
        "zip", "promo", "off", "20%", "$9", "грн", "minutes", "#", "@acme.example", "#482913", "****",
        "•", "\n", "\n\n", " ", "  ", "\u{A0}", "\u{202F}", ".", ",", ":", "/", "(", ")", "«", "»",
        "підтвердження", "patvirtinimo", "одноразовий", "пароль", "one-time", "password", "😀", "\u{0}",
        "> ", "Ä", "ß", "İ", "\u{301}", "1", "2", "3",
    ];
    let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..10_000 {
        let mut subject = String::new();
        let mut text = String::new();
        for _ in 0..(next() % 8) {
            subject.push_str(PIECES[(next() % PIECES.len() as u64) as usize]);
            subject.push(' ');
        }
        for _ in 0..(next() % 120) {
            text.push_str(PIECES[(next() % PIECES.len() as u64) as usize]);
            if next() % 3 > 0 {
                text.push(' ');
            }
        }
        if let Some(c) = find_code(&subject, &text) {
            assert!((4..=10).contains(&c.len()), "{c:?} from {subject:?} / {text:?}");
            assert!(c.bytes().all(|b| b.is_ascii_alphanumeric()), "{c:?}");
        }
    }
}
