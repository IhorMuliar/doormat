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
    assess_text(&r.text, html, r.truncated)
}

/// [`assess`] for text from any converter (used to compare candidates).
pub fn assess_text(text: &str, html: Option<&str>, truncated: bool) -> Flags {
    Flags {
        leftover_markup: leftover_markup(text),
        table_explosion: table_explosion(text),
        wall_of_text: wall_of_text(text),
        near_empty: html.is_some_and(|h| near_empty(text, h)),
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
                // `<https://…>` and `<a@b.c>` are how plain text writes links.
                if name_end > 0 && !inner.contains(&b'@') && !inner.starts_with(b"http") {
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
