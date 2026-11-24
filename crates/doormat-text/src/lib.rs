//! Turns a mail body into clean readable text.
//!
//! Doormat shows mail as text (spec, Stated item 8: "content, not styling:
//! text, codes, links"). Most mail is HTML built from nested layout tables,
//! so this crate parses the HTML and writes what a reader needs: paragraphs,
//! lists, quoted replies, order lines aligned in columns, and link labels,
//! with every URL kept out of the text in [`Readable::links`] so a
//! 300-character tracking link does not bury the sentence around it.
//!
//! Entry point: [`readable`], which also picks between the `text/plain` and
//! `text/html` parts. [`assess`] flags results that are probably unreadable;
//! [`find_code`] picks the one-time code out of the subject and the text;
//! [`find_until`] the date a kept message is good until; [`junk`] says why
//! a message is junk and whether it can be unsubscribed from;
//! the `eval` example runs them over a JSON Lines export of real mail.
//!
//! Everything here is plain data with no I/O, safe on any input (malformed,
//! huge, deeply nested): work is capped and nothing panics or loops.

mod assess;
mod code;
mod css;
mod dom;
pub mod junk;
mod render;
mod text;
mod until;

pub use assess::{Flags, assess, assess_text, needs_original};
pub use code::find_code;
pub use until::{DAY, find_until};

/// Text longer than this (bytes) is cut and [`Readable::truncated`] set.
pub const MAX_TEXT: usize = 512 * 1024;
/// Preview lines are cut to this many characters.
pub const PREVIEW_CHARS: usize = 200;

/// The version of the conversion rules. Raise it with every change that
/// alters what [`readable`], [`find_code`], [`find_until`] or [`junk`]
/// produces for some input: a store records the version its text (and what
/// was found in it) was made with, and what an older version made is
/// rebuilt from the stored originals.
///
/// 2: one-time codes ([`find_code`]).
/// 3: until dates ([`find_until`]) and junk reasons and unsubscribe links
/// ([`junk`]).
/// 4: stricter unsubscribe links: the signature that passed must cover the
/// unsubscribe headers, and the URL host must be a public host name.
pub const CONVERTER_VERSION: u32 = 4;

/// A message body as readable text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Readable {
    /// The text. Lines end with `\n`; at most one blank line in a row;
    /// quoted replies start with `> `; list items with `• ` or `1. `.
    pub text: String,
    /// Clickable ranges of `text`, in order, not overlapping.
    pub links: Vec<Link>,
    /// One line for a list row: the sender's hidden preheader when the HTML
    /// has one, otherwise the start of the text without quotes and "view in
    /// browser" lines.
    pub preview: String,
    /// Which part the text came from.
    pub source: Source,
    /// True when a size cap cut the input or the text.
    pub truncated: bool,
}

/// A link: the bytes `start..end` of [`Readable::text`] are its label.
///
/// Offsets are UTF-8 byte offsets and always fall on character boundaries.
/// A label that is itself a long URL is shown shortened (`host/…`); `url`
/// is always the full target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub start: u32,
    pub end: u32,
    /// `http(s)://`, `mailto:` or `tel:`. Relative, fragment and script
    /// links are not kept.
    pub url: String,
}

/// The part a [`Readable`] was made from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Source {
    /// Neither part had any text.
    #[default]
    Empty,
    Plain,
    Html,
}

/// Converts a message's body, choosing between its parts.
///
/// The rule: use the HTML part, unless the plain part reads well
/// ([`Flags::unreadable`] is false for it) and the HTML text has fewer than
/// half its words or is itself flagged unreadable. An HTML part with no text
/// at all always loses to a plain part with some. HTML is the default because it is what
/// the sender actually designed and checked; plain parts next to it are
/// often a stub ("view this email in your browser"), stale, or generated
/// with every tracking URL written inline, while the HTML conversion keeps
/// URLs in [`Readable::links`]. The plain part wins when the HTML is mostly
/// images or the conversion failed.
pub fn readable(text_plain: Option<&str>, html: Option<&str>) -> Readable {
    let plain = text_plain.filter(|s| !s.trim().is_empty());
    let html = html.filter(|s| !s.trim().is_empty());
    match (plain, html) {
        (None, None) => Readable::default(),
        (Some(p), None) => plain_part(p),
        (None, Some(h)) => from_html(h),
        (Some(p), Some(h)) => {
            let from_h = from_html(h);
            let from_p = plain_part(p);
            if prefer_plain(&from_p, &from_h, h) {
                from_p
            } else {
                from_h
            }
        }
    }
}

/// A `text/plain` part, converted as HTML when the sender put markup in it
/// (it happens, mostly in bulk mail).
fn plain_part(p: &str) -> Readable {
    if looks_like_html(p) {
        Readable {
            source: Source::Plain,
            ..from_html(p)
        }
    } else {
        from_plain(p)
    }
}

fn looks_like_html(s: &str) -> bool {
    let head = s.trim_start();
    let mut cut = head.len().min(512);
    while !head.is_char_boundary(cut) {
        cut -= 1;
    }
    let head = head[..cut].to_ascii_lowercase();
    ["<!doctype html", "<html", "<head", "<body", "<table", "<div", "<meta", "<style", "<p>", "<p "]
        .iter()
        .any(|t| head.starts_with(t))
}

fn prefer_plain(plain: &Readable, html: &Readable, html_src: &str) -> bool {
    let pw = words(&plain.text);
    let hw = words(&html.text);
    if pw == 0 {
        return false;
    }
    if hw == 0 {
        return true;
    }
    if assess(plain, None).unreadable() {
        return false;
    }
    hw * 2 < pw || assess(html, Some(html_src)).unreadable()
}

/// Words that carry text: tokens with a letter or digit, at most 30
/// characters (so URLs and random filler strings do not count).
pub(crate) fn words(t: &str) -> usize {
    t.split_whitespace()
        .filter(|w| w.chars().any(char::is_alphanumeric) && w.chars().count() <= 30)
        .count()
}

/// Converts an HTML body. See the crate docs for what is kept and dropped.
pub fn from_html(html: &str) -> Readable {
    let dom = dom::parse(html);
    let rendered = render::render(&dom, MAX_TEXT);
    let preheader = rendered.preheader;
    let (text, links, cut) = rendered.out.finish();
    let (text, links) = text::dedupe_lines(text, links);
    let preview = match preheader {
        Some(p) => cut_preview(&p),
        None => preview(&text),
    };
    Readable {
        text,
        links,
        preview,
        source: Source::Html,
        truncated: cut || dom.truncated,
    }
}

/// Converts a `text/plain` body: line breaks and indentation kept, runs of
/// blank lines reduced to one, invisible characters dropped, bare URLs made
/// into links (and shortened when long).
pub fn from_plain(plain: &str) -> Readable {
    let mut input = plain;
    let mut cut_input = false;
    if input.len() > dom::MAX_INPUT {
        let mut cut = dom::MAX_INPUT;
        while !input.is_char_boundary(cut) {
            cut -= 1;
        }
        input = &input[..cut];
        cut_input = true;
    }
    let mut out = text::Out::new(MAX_TEXT);
    out.text(input, text::Ws::Pre, true);
    let (text, links, cut) = out.finish();
    Readable {
        preview: preview(&text),
        text,
        links,
        source: Source::Plain,
        truncated: cut || cut_input,
    }
}

/// A one-line preview of converted text: quoted lines, separators, "view
/// this email in your browser" lines, a leading logo word and a leading
/// menu row skipped, whitespace collapsed, cut at [`PREVIEW_CHARS`] on a
/// word boundary.
pub fn preview(text: &str) -> String {
    let mut s = String::new();
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty()).peekable();
    while let Some(l) = lines.next() {
        if quote_starts(l) {
            break;
        }
        if l.starts_with('>') || boilerplate(l) || !l.chars().any(char::is_alphanumeric) {
            continue;
        }
        if s.is_empty() && lines.peek().is_some() && (brand_line(l) || menu_line(l)) {
            continue;
        }
        if !s.is_empty() {
            s.push(' ');
        }
        s.push_str(l);
        if s.chars().count() > PREVIEW_CHARS {
            break;
        }
    }
    cut_preview(&s)
}

fn cut_preview(s: &str) -> String {
    let s: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= PREVIEW_CHARS {
        return s;
    }
    let cut: String = s.chars().take(PREVIEW_CHARS).collect();
    let at = cut.rfind(' ').filter(|&i| i > PREVIEW_CHARS / 2).unwrap_or(cut.len());
    format!("{}…", cut[..at].trim_end())
}

/// Where the new text of a reply ends: the attribution line before a quote,
/// an Outlook header block, a forwarded-message banner, a signature.
fn quote_starts(l: &str) -> bool {
    if l == "--" || l == "-- " || l.starts_with("-----Original Message") || l.starts_with("---------- Forwarded") {
        return true;
    }
    if l.starts_with("From: ") || l.starts_with("От: ") || l.starts_with("Від: ") {
        return true;
    }
    let tail: &[&str] = &["wrote:", "написал:", "написала:", "написал(а):", "пише:", "написав:", "написала(а):", "schrieb:", "a écrit :", "a écrit:", "escribió:", "ha scritto:"];
    l.chars().count() < 200 && tail.iter().any(|t| l.ends_with(t))
}

/// A lone word at the top, as a logo's alt text or the sender's name:
/// `NVIDIA`, `citrus.ua`. A greeting carries punctuation and is kept.
fn brand_line(l: &str) -> bool {
    !l.contains(char::is_whitespace)
        && l.chars().count() <= 20
        && l.chars().all(|c| c.is_alphabetic() || c == '.' || c == '-')
}

/// A navigation row: three or more short link cells side by side
/// (`MEN   WOMEN   KIDS`).
fn menu_line(l: &str) -> bool {
    let cells: Vec<&str> = l.split("   ").map(str::trim).filter(|c| !c.is_empty()).collect();
    cells.len() >= 3
        && cells
            .iter()
            .all(|c| c.split_whitespace().count() <= 4 && !c.contains(|ch: char| ch.is_ascii_digit()))
}

/// Lines that are about the mail rather than in it.
fn boilerplate(line: &str) -> bool {
    if line.chars().count() > 120 {
        return false;
    }
    let l = line.to_lowercase();
    const PHRASES: &[&str] = &[
        "view in browser",
        "view in your browser",
        "view this email",
        "view this e-mail",
        "view it in your browser",
        "view online",
        "view as a web page",
        "view as webpage",
        "web version",
        "online version",
        "trouble viewing",
        "unable to view",
        "click here to view",
        "не відображається",
        "не отображается",
        "can't see this email",
        "cannot see this email",
        "email not displaying",
        "open in browser",
        "открыть в браузере",
        "веб-версия",
        "веб версия",
        "смотреть в браузере",
        "отображается некорректно",
        "посмотреть в браузере",
        "переглянути в браузері",
        "відкрити в браузері",
    ];
    PHRASES.iter().any(|p| l.contains(p))
}
