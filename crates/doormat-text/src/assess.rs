//! Heuristics for "this conversion is probably unreadable".
//!
//! They exist to answer the product question of whether plain text is
//! enough or a "show original" fallback is needed: run them over real mail
//! (the `eval` example) and count. The same flags can later decide when the
//! app offers the original.

use crate::{Readable, Source};

/// What looks wrong with a converted text. Each flag is a cheap heuristic,
/// tuned to have few false positives on the development corpus.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Flags {
    /// Tags, CSS rules or escaped entities survived into the text.
    pub leftover_markup: bool,
    /// Most lines hold one or two words: table cells came out one per line.
    pub table_explosion: bool,
    /// Very long text with almost no line breaks.
    pub wall_of_text: bool,
    /// A substantial HTML body produced almost no text (an image-only mail,
    /// or content the converter dropped).
    pub near_empty: bool,
    /// Little text next to several images without alt text: the message
    /// is in the pictures, and only the original shows it.
    pub image_only: bool,
    /// URLs make up a large share of the text.
    pub url_dominated: bool,
    /// Text decoded with the wrong charset (`Ã©`, `Ð¿`, `â€™`, U+FFFD).
    pub mojibake: bool,
    /// The text hit a size cap and was cut.
    pub truncated: bool,
}

impl Flags {
    /// True when any flag other than `truncated` is set: the reader would
    /// probably want the original.
    pub fn unreadable(&self) -> bool {
        self.leftover_markup
            || self.table_explosion
            || self.wall_of_text
            || self.near_empty
            || self.image_only
            || self.url_dominated
            || self.mojibake
    }

    /// The names of the flags that are set, for reports.
    pub fn names(&self) -> Vec<&'static str> {
        let all = [
            (self.leftover_markup, "leftover_markup"),
            (self.table_explosion, "table_explosion"),
            (self.wall_of_text, "wall_of_text"),
            (self.near_empty, "near_empty"),
            (self.image_only, "image_only"),
            (self.url_dominated, "url_dominated"),
            (self.mojibake, "mojibake"),
            (self.truncated, "truncated"),
        ];
        all.into_iter().filter(|(on, _)| *on).map(|(_, n)| n).collect()
    }
}

/// Judges a conversion. `html` is the HTML source when `r` came from it;
/// it is used only to tell an empty result from an empty source.
pub fn assess(r: &Readable, html: Option<&str>) -> Flags {
    let html = if r.source == Source::Html { html } else { None };
    let mut f = assess_text(&r.text, html, r.truncated);
    // Long URLs are shown shortened (`host/…`), which the text scan cannot
    // recognise; count link labels that are URLs instead.
    if !f.url_dominated && r.text.len() >= 200 {
        let url_bytes: usize = r
            .links
            .iter()
            .filter_map(|l| r.text.get(l.start as usize..l.end as usize))
            .filter(|label| !label.contains(' ') && (label.ends_with('…') || crate::text::looks_like_url(label)))
            .map(str::len)
            .sum();
        f.url_dominated = url_bytes * 100 > r.text.len() * 35;
    }
    f
}

/// Whether the reader should offer the original instead of trusting the
/// text: the message is in its pictures (`image_only`, or `near_empty`, a
/// substantial HTML body that gave almost no text). These are the cases a
/// text converter cannot recover; the other flags mark text that is awkward
/// but still carries the content, and stay out of it. `html` is the HTML
/// source `r` was made from, as for [`assess`].
pub fn needs_original(r: &Readable, html: Option<&str>) -> bool {
    let f = assess(r, html);
    f.image_only || f.near_empty
}

/// [`assess`] for text from any converter (used to compare candidates).
pub fn assess_text(text: &str, html: Option<&str>, truncated: bool) -> Flags {
    Flags {
        leftover_markup: leftover_markup(text),
        table_explosion: table_explosion(text),
        wall_of_text: wall_of_text(text),
        near_empty: html.is_some_and(|h| near_empty(text, h)),
        image_only: html.is_some_and(|h| image_only(text, h)),
        url_dominated: url_dominated(text),
        mojibake: mojibake(text),
        truncated,
    }
}

fn leftover_markup(t: &str) -> bool {
    let b = t.as_bytes();
    let mut tags = 0;
    let mut i = 0;
    while i + 1 < b.len() {
        if b[i] == b'<' && (b[i + 1].is_ascii_alphabetic() || b[i + 1] == b'/' || b[i + 1] == b'!') {
            // A tag ends with `>` soon, before another `<` or a newline.
            let tail = &b[i + 1..b.len().min(i + 160)];
            if let Some(j) = tail.iter().position(|&c| c == b'>' || c == b'<' || c == b'\n')
                && tail[j] == b'>'
            {
                let inner = &tail[..j];
                let name_end = inner
                    .iter()
                    .position(|c| !(c.is_ascii_alphanumeric() || *c == b'/' || *c == b'!'))
                    .unwrap_or(inner.len());
                // `<https://…>` and `<a@b.c>` are how plain text writes links;
                // `<image002.png>` is how mail clients quote an inline image.
                if name_end > 0
                    && !inner.contains(&b'@')
                    && !inner.starts_with(b"http")
                    && !inner.contains(&b'.')
                {
                    tags += 1;
                }
            }
        }
        i += 1;
    }
    let css_markers = [
        "!important",
        "font-family:",
        "font-size:",
        "mso-",
        "@media",
        "{ display",
        "{display",
        "-webkit-",
        "border-collapse",
    ];
    let css: usize = css_markers.iter().map(|m| t.matches(m).count()).sum();
    let entities = count_entities(t);
    tags >= 3 || css >= 3 || entities >= 3
}

/// `&nbsp;`, `&amp;`, `&#160;`, `&#x27;` written out literally.
pub(crate) fn count_entities(t: &str) -> usize {
    let b = t.as_bytes();
    let mut n = 0;
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'&' {
            let tail = &b[i + 1..b.len().min(i + 12)];
            if let Some(j) = tail.iter().position(|&c| c == b';') {
                let body = &tail[..j];
                let named = j >= 2 && body.iter().all(u8::is_ascii_alphabetic);
                let numeric = j >= 2
                    && body[0] == b'#'
                    && body[1..].iter().all(|c| c.is_ascii_hexdigit() || *c == b'x');
                if named && matches!(body, b"nbsp" | b"amp" | b"lt" | b"gt" | b"quot" | b"zwnj" | b"rsquo" | b"copy" | b"mdash" | b"ndash" | b"hellip" | b"laquo" | b"raquo")
                    || numeric
                {
                    n += 1;
                }
            }
        }
        i += 1;
    }
    n
}

fn table_explosion(t: &str) -> bool {
    // Words stranded on lines of one or two words, as a share of all words.
    // Short lines that are table rows (cells separated by a wide gap) and
    // menus of a few short lines do not move it much; text split into one
    // cell per word does.
    let mut lines = 0usize;
    let mut short = 0usize;
    let mut words = 0usize;
    let mut short_words = 0usize;
    for l in t.lines() {
        let l = l.trim_start_matches(['>', ' ']).trim();
        if l.is_empty() {
            continue;
        }
        lines += 1;
        let w = l.split_whitespace().count();
        words += w;
        // Scripts without spaces (CJK) count by length instead.
        if w <= 2 && l.chars().count() <= 24 && !l.contains("   ") {
            short += 1;
            short_words += w;
        }
    }
    lines >= 20 && short >= 15 && short_words * 2 >= words
}

fn wall_of_text(t: &str) -> bool {
    let chars = t.chars().count();
    let longest = t.lines().map(|l| l.chars().count()).max().unwrap_or(0);
    let newlines = t.matches('\n').count();
    longest > 2500 || (chars > 3000 && newlines * 1200 < chars)
}

fn near_empty(t: &str, html: &str) -> bool {
    html.len() > 2000 && t.split_whitespace().count() < 8
}

/// Bytes of a tag looked at, and `<img` tags examined, per message: the
/// check reads tags one bounded slice at a time, so its cost is linear.
const MAX_TAG: usize = 2048;
const MAX_IMAGES: usize = 2000;

fn image_only(t: &str, html: &str) -> bool {
    let words = t.split_whitespace().count();
    if words >= 50 {
        return false;
    }
    // Images that are not pixels and carry no alt text, in the same prefix
    // of the body that the converter reads.
    let mut cut = html.len().min(crate::dom::MAX_INPUT);
    while !html.is_char_boundary(cut) {
        cut -= 1;
    }
    let lower = html[..cut].to_ascii_lowercase();
    let mut silent = 0;
    for (i, _) in lower.match_indices("<img").take(MAX_IMAGES) {
        let window = &lower.as_bytes()[i..lower.len().min(i + MAX_TAG)];
        let end = window.iter().position(|&c| c == b'>').unwrap_or(window.len());
        // `<img` and `>` are ASCII, but the window may end inside a
        // character; fall back to the nearest boundary.
        let mut e = i + end;
        while !lower.is_char_boundary(e) {
            e -= 1;
        }
        let tag = &lower[i..e];
        let tiny = ["width=\"1\"", "height=\"1\"", "width=1 ", "height=1 ", "width:1px", "display:none", "display: none"]
            .iter()
            .any(|p| tag.contains(p));
        let alt = tag
            .find("alt=")
            .map(|a| &tag[a + 4..])
            .map(|v| v.trim_start_matches(['"', '\'']))
            .is_some_and(|v| !(v.starts_with('"') || v.starts_with('\'') || v.starts_with(' ') || v.is_empty()));
        if !tiny && !alt && wide(tag) {
            silent += 1;
        }
    }
    silent >= 2
}

/// An image at least 300 px or full width: content, not a logo or icon.
fn wide(tag: &str) -> bool {
    if tag.contains("width=\"100%\"") || tag.contains("width:100%") || tag.contains("width: 100%") {
        return true;
    }
    for key in ["width=\"", "width=", "width:", "width: "] {
        let mut rest = tag;
        while let Some(i) = rest.find(key) {
            let v = &rest[i + key.len()..];
            let digits: String = v.chars().take_while(char::is_ascii_digit).collect();
            if digits.parse::<u32>().is_ok_and(|n| n >= 300) && !v[digits.len()..].starts_with('%') {
                return true;
            }
            rest = &rest[i + key.len()..];
        }
    }
    false
}

fn url_dominated(t: &str) -> bool {
    let total = t.len();
    if total < 200 {
        return false;
    }
    let mut url_bytes = 0;
    let mut rest = t;
    while let Some((a, b)) = crate::text::find_url(rest) {
        url_bytes += b - a;
        rest = &rest[b..];
    }
    url_bytes * 100 > total * 35
}

fn mojibake(t: &str) -> bool {
    let mut n = t.matches('\u{FFFD}').count();
    let mut prev = '\0';
    for c in t.chars() {
        if matches!(prev, 'Ã' | 'Â' | 'Ð' | 'Ñ' | 'â')
            && matches!(c, '\u{0080}'..='\u{00BF}' | '€' | '™' | '‚' | '„' | '…' | '†' | '‡' | 'ˆ' | '‰' | 'Š' | '‹' | 'Œ' | 'Ž' | '‘' | '’' | '“' | '”' | '•' | '–' | '—' | '˜' | 'š' | '›' | 'œ' | 'ž' | 'Ÿ')
        {
            n += 1;
        }
        prev = c;
    }
    n >= 3
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_detected() {
        assert!(leftover_markup("<td>a</td><td>b</td> <br>"));
        assert!(leftover_markup("body { font-family: Arial; } td { font-size: 12px; mso-line: 1 }"));
        assert!(leftover_markup("a&nbsp;b&nbsp;c&amp;d"));
        assert!(!leftover_markup("Reply to <bob@example.com> or see <https://x.io> 3 < 4 > 2"));
    }

    #[test]
    fn image_only_detected() {
        let html = r#"<img src="a.jpg" width="600"><img src="b.jpg" alt="" style="width: 800px"><img src="p.gif" width="1" height="1"><img src="logo.png" width="120"><p>View online</p>"#;
        assert!(image_only("View online · Unsubscribe", html));
        let with_alt = r#"<img src="a.jpg" alt="Winter sale: 30% off coats"><img src="b.jpg" alt="Free returns">"#;
        assert!(!image_only("View online", with_alt));
        let logos = r#"<img src="logo.png" width="120"><img src="icon.png" style="width:24px">"#;
        assert!(!image_only("Your code is 123456", logos));
        assert!(!leftover_markup("> <image002.png>\n> <logo.jpg>\n> <image003.png>"));
    }

    #[test]
    fn only_mail_in_its_pictures_needs_the_original() {
        let pictures = r#"<html><body><img src="a.jpg" width="600"><img src="b.jpg" width="600"><p>View online</p></body></html>"#;
        assert!(needs_original(&crate::readable(None, Some(pictures)), Some(pictures)));
        let words = "<p>Your code is 123456. It expires in ten minutes.</p>";
        assert!(!needs_original(&crate::readable(None, Some(words)), Some(words)));
        // A readable plain part wins over the pictures: its text stands in.
        let plain = "Our winter sale has started: thirty percent off every coat, scarf and pair of gloves \
                     in the shop until Sunday, with free returns on every order.";
        let r = crate::readable(Some(plain), Some(pictures));
        assert_eq!(r.source, crate::Source::Plain);
        assert!(!needs_original(&r, Some(pictures)));
    }

    #[test]
    fn image_check_is_linear() {
        // Many `<img` and no `>`: each tag slice is bounded.
        let html = "<img".repeat(1_000_000);
        let t = std::time::Instant::now();
        let _ = image_only("", &html);
        assert!(t.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn explosion_detected() {
        let exploded = (0..30).map(|i| format!("word{i}")).collect::<Vec<_>>().join("\n");
        assert!(table_explosion(&exploded));
        let prose = (0..30).map(|_| "a normal line of text here").collect::<Vec<_>>().join("\n");
        assert!(!table_explosion(&prose));
    }

    #[test]
    fn mojibake_detected() {
        assert!(mojibake("ÐŸÑ€Ð¸Ð²ÐµÑ‚"));
        assert!(mojibake("Itâ€™s cafÃ© time Ã©"));
        assert!(!mojibake("Привет, café"));
    }
}
