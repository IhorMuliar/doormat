//! The text writer both converters share: whitespace collapsing, blank-line
//! limits, quote prefixes, list markers, invisible characters, link ranges,
//! and bare-URL detection.
//!
//! Writes are lazy: a block boundary or a space is remembered and only
//! written when visible text follows, so trailing spaces and runs of blank
//! lines never reach the buffer.

use crate::Link;

/// How whitespace in incoming text is treated.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Ws {
    /// HTML's default: every run of whitespace is one space.
    Collapse,
    /// `<pre>` and text/plain: spaces and newlines are kept.
    Pre,
    /// `white-space: pre-line`: newlines kept, spaces collapsed.
    PreLine,
}

/// URLs whose text is longer than this are shown shortened (host and an
/// ellipsis); the link keeps the full URL.
const URL_SHOWN_MAX: usize = 60;

pub(crate) struct Out {
    pub buf: String,
    pub links: Vec<Link>,
    pub truncated: bool,
    limit: usize,
    /// Newlines wanted before the next visible text: 1 ends the line, 2
    /// leaves one blank line. Never more.
    pending_nl: u8,
    pending_space: bool,
    /// Pre mode: spaces and tabs seen since the last visible character.
    pending_ws: String,
    at_line_start: bool,
    /// Quote depth for text written from now on.
    pub quote: u8,
    /// Quote depth of the line last written.
    line_quote: u8,
    /// A list marker to write at the start of the next line.
    marker: Option<String>,
    /// An open link: its URL and where its label starts, once known.
    link: Option<(String, Option<usize>)>,
}

impl Out {
    pub(crate) fn new(limit: usize) -> Out {
        Out {
            buf: String::new(),
            links: Vec::new(),
            truncated: false,
            limit,
            pending_nl: 0,
            pending_space: false,
            pending_ws: String::new(),
            at_line_start: true,
            quote: 0,
            line_quote: 0,
            marker: None,
            link: None,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// A block boundary: `n` = 1 for a new line, 2 for a blank line.
    pub(crate) fn block(&mut self, n: u8) {
        self.pending_nl = self.pending_nl.max(n.min(2));
        self.pending_space = false;
        self.pending_ws.clear();
    }

    /// `<br>`: ends the line; a second one in a row leaves a blank line.
    pub(crate) fn line_break(&mut self) {
        if self.buf.is_empty() {
            return;
        }
        self.pending_nl = (self.pending_nl + 1).min(2);
        self.pending_space = false;
        self.pending_ws.clear();
    }

    /// A space that only appears if text follows on the same line.
    pub(crate) fn soft_space(&mut self) {
        self.pending_space = true;
    }

    pub(crate) fn set_marker(&mut self, marker: String) {
        self.marker = Some(marker);
    }

    pub(crate) fn clear_marker(&mut self) {
        self.marker = None;
    }

    fn full(&mut self) -> bool {
        if self.buf.len() >= self.limit {
            self.truncated = true;
            true
        } else {
            false
        }
    }

    /// Writes whatever is pending (newlines, quote prefix, marker, space)
    /// before visible text.
    fn flush(&mut self) {
        if self.buf.is_empty() {
            self.pending_nl = 0;
            self.pending_space = false;
            if !self.at_line_start {
                self.at_line_start = true;
            }
        }
        if self.pending_nl > 0 {
            self.trim_line_end();
            for k in 0..self.pending_nl {
                self.buf.push('\n');
                if k + 1 < self.pending_nl {
                    // A blank line inside a quote keeps its `>`.
                    let q = self.line_quote.min(self.quote);
                    for _ in 0..q {
                        self.buf.push('>');
                    }
                }
            }
            self.pending_nl = 0;
            self.at_line_start = true;
            self.pending_space = false;
        }
        if self.at_line_start {
            for _ in 0..self.quote {
                self.buf.push_str("> ");
            }
            self.line_quote = self.quote;
            if let Some(m) = self.marker.take() {
                self.buf.push_str(&m);
            }
            self.at_line_start = false;
            self.pending_space = false;
        } else if self.pending_space {
            self.buf.push(' ');
        }
        self.pending_space = false;
        if !self.pending_ws.is_empty() {
            self.buf.push_str(&self.pending_ws);
            self.pending_ws.clear();
        }
        if let Some((_, start @ None)) = &mut self.link {
            *start = Some(self.buf.len());
        }
    }

    fn trim_line_end(&mut self) {
        let t = self.buf.trim_end_matches([' ', '\t']).len();
        self.buf.truncate(t);
    }

    /// Writes text, collapsing or keeping whitespace per `ws`. With `urls`,
    /// bare URLs become links.
    pub(crate) fn text(&mut self, s: &str, ws: Ws, urls: bool) {
        if !urls || self.link.is_some() {
            self.chars(s, ws);
            return;
        }
        let mut rest = s;
        while let Some((start, end)) = find_url(rest) {
            self.chars(&rest[..start], ws);
            let url = &rest[start..end];
            let href = if url.len() >= 4 && url[..4].eq_ignore_ascii_case("www.") {
                format!("http://{url}")
            } else {
                url.to_owned()
            };
            self.link_start(href);
            self.chars(&shown_url(url), Ws::Collapse);
            self.link_end();
            rest = &rest[end..];
        }
        self.chars(rest, ws);
    }

    fn chars(&mut self, s: &str, ws: Ws) {
        if self.truncated {
            return;
        }
        let mut it = s.chars().peekable();
        while let Some(c) = it.next() {
            let c = match classify(c) {
                Class::Drop => continue,
                Class::Joiner => {
                    // Keep a zero-width joiner only inside a sequence
                    // (emoji), never as padding.
                    let prev_visible = !self.at_line_start
                        && !self.pending_space
                        && self.pending_ws.is_empty()
                        && self.pending_nl == 0
                        && self.buf.chars().next_back().is_some_and(|p| !p.is_whitespace());
                    let next_visible = it
                        .peek()
                        .is_some_and(|&n| matches!(classify(n), Class::Char(_)));
                    if !(prev_visible && next_visible) {
                        continue;
                    }
                    '\u{200D}'
                }
                Class::Newline => {
                    match ws {
                        Ws::Collapse => self.soft_space(),
                        Ws::Pre | Ws::PreLine => {
                            if !self.buf.is_empty() {
                                self.pending_nl = (self.pending_nl + 1).min(2);
                            }
                            self.pending_ws.clear();
                            self.pending_space = false;
                        }
                    }
                    continue;
                }
                Class::Space(raw) => {
                    match ws {
                        Ws::Pre => {
                            if self.pending_ws.len() < 256 {
                                self.pending_ws.push(if raw == '\t' { '\t' } else { ' ' });
                            }
                        }
                        Ws::Collapse | Ws::PreLine => self.soft_space(),
                    }
                    continue;
                }
                Class::Char(c) => c,
            };
            if self.full() {
                return;
            }
            self.flush();
            self.buf.push(c);
        }
    }

    /// Writes `s` as it is (already clean, one line) on the current line.
    pub(crate) fn raw(&mut self, s: &str) {
        if s.is_empty() || self.full() {
            return;
        }
        self.flush();
        self.buf.push_str(s);
    }

    pub(crate) fn link_start(&mut self, url: String) {
        self.link = Some((url, None));
    }

    pub(crate) fn link_end(&mut self) {
        let Some((url, start)) = self.link.take() else {
            return;
        };
        let Some(start) = start else {
            return;
        };
        let end = self.buf.len();
        if end <= start {
            return;
        }
        // A label that is itself a long URL is shortened like a bare one.
        let label = &self.buf[start..end];
        if label.chars().count() > URL_SHOWN_MAX && looks_like_url(label) {
            let short = shown_url(label).into_owned();
            self.buf.truncate(start);
            self.buf.push_str(&short);
        }
        self.links.push(Link {
            start: start as u32,
            end: self.buf.len() as u32,
            url,
        });
    }

    /// Appends finished text (from another writer) as block content: line
    /// by line, so this writer's quote prefix applies, with links moved.
    pub(crate) fn append(&mut self, text: &str, links: &[Link]) {
        let mut link_i = 0;
        let mut offset = 0usize;
        for line in text.split('\n') {
            let line_start = offset;
            offset += line.len() + 1;
            if line.is_empty() {
                self.block(2);
                continue;
            }
            if self.full() {
                return;
            }
            self.flush();
            let dest = self.buf.len();
            self.buf.push_str(line);
            while link_i < links.len() && (links[link_i].start as usize) < offset {
                let l = &links[link_i];
                let s = l.start as usize;
                let e = (l.end as usize).min(line_start + line.len());
                if s >= line_start && e > s {
                    self.links.push(Link {
                        start: (dest + s - line_start) as u32,
                        end: (dest + e - line_start) as u32,
                        url: l.url.clone(),
                    });
                }
                link_i += 1;
            }
            self.block(1);
        }
    }

    /// Writes one prepared line (a table row) with links relative to it.
    pub(crate) fn line(&mut self, text: &str, links: &[Link]) {
        if text.is_empty() || self.full() {
            return;
        }
        self.flush();
        let dest = self.buf.len() as u32;
        self.buf.push_str(text);
        self.links.extend(links.iter().map(|l| Link {
            start: dest + l.start,
            end: dest + l.end,
            url: l.url.clone(),
        }));
    }

    /// The finished text: trailing whitespace removed, links kept in range.
    pub(crate) fn finish(mut self) -> (String, Vec<Link>, bool) {
        self.link_end();
        let t = self.buf.trim_end().len();
        self.buf.truncate(t);
        let len = self.buf.len() as u32;
        self.links.retain(|l| l.start < len);
        for l in &mut self.links {
            l.end = l.end.min(len);
        }
        (self.buf, self.links, self.truncated)
    }
}

/// Drops a line that repeats the line just before it (ignoring one blank
/// line between), unless it is a table row. In HTML mail this is an image's alt text followed by the
/// same words as text, or a logo next to the sender's name. Links inside a
/// dropped line go with it; later links move up.
pub(crate) fn dedupe_lines(text: String, links: Vec<Link>) -> (String, Vec<Link>) {
    let mut keep: Vec<(usize, usize)> = Vec::new(); // byte ranges kept
    let mut prev: Option<&str> = None;
    let mut blank_run = 0;
    let mut start = 0;
    let mut dropped = false;
    let mut pending_blank: Option<(usize, usize)> = None;
    for line in text.split_inclusive('\n') {
        let end = start + line.len();
        let content = line.trim();
        if content.is_empty() {
            blank_run += 1;
            pending_blank = Some((start, end));
        } else if prev == Some(content)
            && blank_run <= 1
            && content.chars().any(char::is_alphanumeric)
            // Table rows may repeat for real (two identical order lines).
            && !content.contains("   ")
        {
            dropped = true;
            pending_blank = None;
        } else {
            if let Some(b) = pending_blank.take() {
                keep.push(b);
            }
            keep.push((start, end));
            prev = Some(content);
            blank_run = 0;
        }
        if !content.is_empty() {
            blank_run = 0;
        }
        start = end;
    }
    if !dropped {
        return (text, links);
    }
    let mut out = String::with_capacity(text.len());
    let mut new_links = Vec::with_capacity(links.len());
    let mut li = 0;
    for (a, b) in keep {
        let shift = out.len() as i64 - a as i64;
        while li < links.len() && (links[li].start as usize) < b {
            let l = &links[li];
            if l.start as usize >= a && l.end as usize <= b {
                new_links.push(Link {
                    start: (l.start as i64 + shift) as u32,
                    end: (l.end as i64 + shift) as u32,
                    url: l.url.clone(),
                });
            }
            li += 1;
        }
        out.push_str(&text[a..b]);
    }
    let t = out.trim_end().len();
    out.truncate(t);
    new_links.retain(|l| (l.end as usize) <= out.len());
    (out, new_links)
}

enum Class {
    Char(char),
    Space(char),
    Newline,
    Joiner,
    Drop,
}

fn classify(c: char) -> Class {
    match c {
        '\n' | '\u{2028}' | '\u{2029}' => Class::Newline,
        '\r' => Class::Drop,
        '\u{200D}' => Class::Joiner,
        // Invisible characters used as preheader padding or soft hyphens.
        '\u{200B}' | '\u{200C}' | '\u{2060}'..='\u{2064}' | '\u{FEFF}' | '\u{00AD}'
        | '\u{034F}' | '\u{180E}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}'
        | '\u{3164}' | '\u{FFA0}' => Class::Drop,
        '\u{2800}' => Class::Space(' '),
        c if c.is_whitespace() => Class::Space(c),
        // C1 controls are Windows-1252 text decoded as Latin-1.
        '\u{0080}'..='\u{009F}' => match cp1252(c) {
            Some(m) => Class::Char(m),
            None => Class::Drop,
        },
        c if c.is_control() => Class::Drop,
        c => Class::Char(c),
    }
}

fn cp1252(c: char) -> Option<char> {
    Some(match c as u32 {
        0x80 => '€',
        0x82 => '‚',
        0x83 => 'ƒ',
        0x84 => '„',
        0x85 => '…',
        0x86 => '†',
        0x87 => '‡',
        0x88 => 'ˆ',
        0x89 => '‰',
        0x8A => 'Š',
        0x8B => '‹',
        0x8C => 'Œ',
        0x8E => 'Ž',
        0x91 => '‘',
        0x92 => '’',
        0x93 => '“',
        0x94 => '”',
        0x95 => '•',
        0x96 => '–',
        0x97 => '—',
        0x98 => '˜',
        0x99 => '™',
        0x9A => 'š',
        0x9B => '›',
        0x9C => 'œ',
        0x9E => 'ž',
        0x9F => 'Ÿ',
        _ => return None,
    })
}

/// Collapses whitespace and drops invisible characters in a short string
/// (alt text, preheaders).
pub(crate) fn clean_inline(s: &str) -> String {
    let mut o = Out::new(4096);
    o.chars(s, Ws::Collapse);
    o.finish().0
}

/// Decodes the entities a double-escaping sender leaves visible: numeric
/// references and the common named ones.
pub(crate) fn decode_entities(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.contains('&') {
        return s.into();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest[1..].find(';').map(|j| j + 1).filter(|&j| j <= 10);
        let decoded = end.and_then(|j| {
            let body = &rest[1..j];
            let c = if let Some(num) = body.strip_prefix('#') {
                let n = match num.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                    None => num.parse().ok()?,
                };
                char::from_u32(n)?
            } else {
                match body {
                    "amp" => '&',
                    "lt" => '<',
                    "gt" => '>',
                    "quot" => '"',
                    "apos" => '\'',
                    "nbsp" => '\u{A0}',
                    _ => return None,
                }
            };
            Some((c, j + 1))
        });
        match decoded {
            Some((c, len)) => {
                out.push(c);
                rest = &rest[len..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out.into()
}

pub(crate) fn looks_like_url(s: &str) -> bool {
    let l = s.as_bytes();
    let starts = |p: &[u8]| l.len() > p.len() && l[..p.len()].eq_ignore_ascii_case(p);
    (starts(b"http://") || starts(b"https://") || starts(b"www.")) && !s.contains(char::is_whitespace)
}

/// How a URL is shown in the text: as written when short, otherwise its host
/// followed by an ellipsis.
pub(crate) fn shown_url(url: &str) -> std::borrow::Cow<'_, str> {
    if url.chars().count() <= URL_SHOWN_MAX {
        return url.into();
    }
    let rest = url
        .split_once("://")
        .map_or(url, |(scheme, r)| if scheme.len() <= 8 { r } else { url });
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host: String = rest[..host_end].chars().take(50).collect();
    format!("{host}/…").into()
}

/// The next bare URL in `s` as a byte range: `http://`, `https://` or
/// `www.` at a word boundary, up to whitespace or a delimiter, without
/// trailing punctuation.
pub(crate) fn find_url(s: &str) -> Option<(usize, usize)> {
    let b = s.as_bytes();
    let mut i = 0;
    while i + 4 <= b.len() {
        let rest = &b[i..];
        let scheme_len = if rest.len() >= 8 && rest[..8].eq_ignore_ascii_case(b"https://") {
            8
        } else if rest.len() >= 7 && rest[..7].eq_ignore_ascii_case(b"http://") {
            7
        } else if rest[..4].eq_ignore_ascii_case(b"www.") {
            4
        } else {
            0
        };
        let boundary = i == 0 || {
            let p = b[i - 1];
            !(p.is_ascii_alphanumeric() || matches!(p, b'@' | b'/' | b'.' | b'-' | b'_' | b':'))
        };
        if scheme_len > 0 && boundary {
            let start = i;
            let base = start + scheme_len;
            let end = s[base..]
                .char_indices()
                .find(|&(_, c)| {
                    c.is_whitespace()
                        || c.is_control()
                        || matches!(c, '<' | '>' | '"' | '`' | '«' | '»' | '“' | '”' | '‘' | '’' | '|')
                })
                .map_or(s.len(), |(off, _)| base + off);
            let end = trim_url_end(&s[start..end]) + start;
            let host = &s[start + scheme_len..end];
            if host.len() >= 3 && (host.contains('.') || host.starts_with("localhost")) {
                return Some((start, end));
            }
            i = end.max(i + 1);
            continue;
        }
        i += 1;
        while i < b.len() && !s.is_char_boundary(i) {
            i += 1;
        }
    }
    None
}

fn trim_url_end(u: &str) -> usize {
    let mut end = u.len();
    loop {
        let t = &u[..end];
        let Some(c) = t.chars().next_back() else {
            return end;
        };
        let drop = match c {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' | ']' | '}' => true,
            ')' => t.matches('(').count() < t.matches(')').count(),
            _ => false,
        };
        if !drop {
            return end;
        }
        end -= c.len_utf8();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collapse(s: &str) -> String {
        let mut o = Out::new(1 << 20);
        o.text(s, Ws::Collapse, true);
        o.finish().0
    }

    #[test]
    fn whitespace_and_invisibles() {
        assert_eq!(collapse("  a \n\t b\u{00A0}\u{00A0}c  "), "a b c");
        assert_eq!(collapse("Hi\u{200C}\u{00A0}\u{200C}\u{00A0}\u{034F} there"), "Hi there");
        // Emoji ZWJ sequence survives, padding ZWJ does not.
        assert_eq!(collapse("👨\u{200D}👩 \u{200D} x"), "👨\u{200D}👩 x");
        assert_eq!(collapse("it\u{0092}s"), "it’s");
    }

    #[test]
    fn urls_found_and_trimmed() {
        let s = "see https://example.com/a(b). and www.test.org, or (http://x.io/y)";
        let mut found = vec![];
        let mut rest = s;
        while let Some((a, b)) = find_url(rest) {
            found.push(rest[a..b].to_owned());
            rest = &rest[b..];
        }
        assert_eq!(found, ["https://example.com/a(b)", "www.test.org", "http://x.io/y"]);
        assert!(find_url("mail me at foo@www.example.com").is_none());
        assert!(find_url("http://").is_none());
    }

    #[test]
    fn long_urls_shortened() {
        let long = format!("https://click.example.com/track?u={}", "a".repeat(80));
        assert_eq!(shown_url(&long), "click.example.com/…");
        assert_eq!(shown_url("https://example.com/x"), "https://example.com/x");
    }

    #[test]
    fn repeated_lines_dropped_with_their_links() {
        let text = "Shop\nPhone X 256GB\nPhone X 256GB\n\nPhone X 256GB\nBuy\n\nBuy".to_owned();
        let links = vec![
            Link { start: 5, end: 18, url: "a".into() },
            Link { start: 19, end: 32, url: "b".into() },
            Link { start: 48, end: 51, url: "c".into() },
        ];
        let (t, l) = dedupe_lines(text, links);
        assert_eq!(t, "Shop\nPhone X 256GB\nBuy");
        assert_eq!(l.len(), 2);
        assert_eq!(&t[l[0].start as usize..l[0].end as usize], "Phone X 256GB");
        assert_eq!(&t[l[1].start as usize..l[1].end as usize], "Buy");
    }

    #[test]
    fn pre_keeps_indent_drops_trailing_space() {
        let mut o = Out::new(1 << 20);
        o.text("a  \n    b\n\n\n\nc ", Ws::Pre, false);
        assert_eq!(o.finish().0, "a\n    b\n\nc");
    }
}
