//! Walks the DOM and writes readable text.
//!
//! The rules that matter for mail:
//! - Hidden content is dropped: `<head>`, `<style>`, `<script>`, elements
//!   hidden by inline style or by a hiding class rule, tracking pixels, and
//!   text under `font-size:0` until a descendant sets a readable size.
//! - Tables are read row by row. A row whose cells are all short single
//!   lines is written as one line; consecutive such rows are aligned in
//!   columns (receipts, order lines, label/value pairs). A row with any long
//!   or multi-line cell is layout, and its cells become blocks in order.
//!   This is what keeps nested layout tables from turning into one word per
//!   line or one endless line.
//! - Links keep their label in the text and their URL in the link list.
//! - Images contribute their alt text only inside a link (the link's label)
//!   or when it is a phrase rather than a single word or file name.

use std::collections::HashSet;

use crate::css::{self, FontSize, WhiteSpace};
use crate::dom::{Dom, NONE, Tag};
use crate::text::{Out, Ws, clean_inline};

/// Table cells with at most this much text (bytes) are candidates for a
/// one-line row.
const SHORT_CELL: u32 = 80;
/// Rows wider than this (characters) are not padded into columns.
const MAX_ALIGNED_WIDTH: usize = 110;
/// Gap between table columns.
const GAP: usize = 3;
/// One-column table rows longer than this (characters) are separated by a
/// blank line, like paragraphs.
const PARAGRAPH_LINE: usize = 50;
/// Tables nested deeper than this are read as plain blocks.
const MAX_TABLE_DEPTH: u8 = 24;

pub(crate) struct Rendered {
    pub out: Out,
    /// Text of the first hidden element before any visible text: the
    /// sender's intended preview line.
    pub preheader: Option<String>,
}

#[derive(Clone, Copy)]
struct Ctx {
    zero: bool,
    ws: Ws,
    in_link: bool,
    list: u8,
    tables: u8,
}

impl Ctx {
    /// Inherited style: unreadable font size and white-space handling.
    fn apply(&mut self, style: &css::Style) {
        match style.font_size {
            FontSize::Zero => self.zero = true,
            FontSize::Readable => self.zero = false,
            FontSize::Inherit => {}
        }
        match style.white_space {
            WhiteSpace::Pre => self.ws = Ws::Pre,
            WhiteSpace::PreLine => self.ws = Ws::PreLine,
            WhiteSpace::Normal => self.ws = Ws::Collapse,
            WhiteSpace::Inherit => {}
        }
    }
}

struct R<'a> {
    dom: &'a Dom,
    hidden: Vec<bool>,
    /// Visible text length (bytes, approximate) under each node.
    len: Vec<u32>,
    preheader: Option<String>,
    visible_seen: bool,
    /// The sender escaped entities twice (`&amp;#58;`), so the text shows
    /// `&#58;`; decode them once more.
    double_escaped: bool,
    limit: usize,
}

pub(crate) fn render(dom: &Dom, limit: usize) -> Rendered {
    let classes = css::hidden_classes(&dom.css);
    let hidden = compute_hidden(dom, &classes);
    let len = compute_len(dom, &hidden);
    let entities: usize = dom
        .nodes
        .iter()
        .filter(|n| n.tag == Tag::Text)
        .map(|n| crate::assess::count_entities(dom.text(n.text)))
        .sum();
    let mut r = R {
        dom,
        hidden,
        len,
        preheader: None,
        visible_seen: false,
        double_escaped: entities >= 3,
        limit,
    };
    let mut out = Out::new(limit);
    let ctx = Ctx {
        zero: false,
        ws: Ws::Collapse,
        in_link: false,
        list: 0,
        tables: 0,
    };
    r.children(&mut out, 0, ctx);
    Rendered {
        out,
        preheader: r.preheader,
    }
}

fn compute_hidden(dom: &Dom, classes: &HashSet<String>) -> Vec<bool> {
    dom.nodes
        .iter()
        .map(|n| {
            if matches!(
                n.tag,
                Tag::Head
                    | Tag::Title
                    | Tag::Style
                    | Tag::Script
                    | Tag::Template
                    | Tag::Noscript
                    | Tag::Skip
                    | Tag::Colgroup
                    | Tag::Void
            ) {
                return true;
            }
            let Some(a) = dom.attrs.get(n.attrs as usize) else {
                return false;
            };
            if a.hidden || a.style.hides() {
                return true;
            }
            if n.tag == Tag::Img {
                let w = a.width.map(|w| w as f32).or(a.style.width_px);
                let h = a.height.map(|h| h as f32).or(a.style.height_px);
                if w.is_some_and(|w| w <= 2.0) || h.is_some_and(|h| h <= 2.0) {
                    return true;
                }
            }
            if !classes.is_empty() && !a.class.is_empty() && !a.style.display_set {
                return dom
                    .text(a.class)
                    .split_ascii_whitespace()
                    .any(|c| classes.contains(c));
            }
            false
        })
        .collect()
}

fn compute_len(dom: &Dom, hidden: &[bool]) -> Vec<u32> {
    let mut len = vec![0u32; dom.nodes.len()];
    // Children always come after their parent in the arena.
    for i in (1..dom.nodes.len()).rev() {
        if hidden[i] {
            continue;
        }
        let n = &dom.nodes[i];
        let own = match n.tag {
            Tag::Text => dom.text(n.text).trim().len() as u32,
            Tag::Img => dom.attrs(i as u32).map_or(0, |a| a.alt.end - a.alt.start),
            _ => 0,
        };
        let total = len[i].saturating_add(own);
        len[i] = total;
        if n.parent != NONE {
            let p = &mut len[n.parent as usize];
            *p = p.saturating_add(total);
        }
    }
    len
}

impl R<'_> {
    fn children(&mut self, out: &mut Out, id: u32, ctx: Ctx) {
        let mut c = self.dom.nodes[id as usize].first_child;
        while c != NONE {
            self.node(out, c, ctx);
            c = self.dom.nodes[c as usize].next;
        }
    }

    fn node(&mut self, out: &mut Out, id: u32, ctx: Ctx) {
        if out.truncated {
            return;
        }
        let n = self.dom.nodes[id as usize];
        if self.hidden[id as usize] {
            self.maybe_preheader(id);
            return;
        }
        match n.tag {
            Tag::Text => {
                if ctx.zero {
                    return;
                }
                let t = self.dom.text(n.text);
                if !self.visible_seen && !t.trim().is_empty() {
                    self.visible_seen = true;
                }
                if self.double_escaped {
                    out.text(&crate::text::decode_entities(t), ctx.ws, !ctx.in_link);
                } else {
                    out.text(t, ctx.ws, !ctx.in_link);
                }
            }
            Tag::Br => out.line_break(),
            Tag::Hr => {
                out.block(2);
                out.raw("———");
                out.block(2);
            }
            Tag::Img => self.img(out, id, ctx),
            Tag::A => self.link(out, id, ctx),
            Tag::Table => self.table(out, id, ctx),
            _ => self.element(out, id, ctx),
        }
    }

    fn element(&mut self, out: &mut Out, id: u32, mut ctx: Ctx) {
        let n = self.dom.nodes[id as usize];
        let attrs = self.dom.attrs(id).copied();
        let style = attrs.map(|a| a.style).unwrap_or_default();
        ctx.apply(&style);
        // Blank lines around (2), a line of its own (1), or inline (0).
        let gap = match n.tag {
            Tag::P => {
                let mso = attrs.is_some_and(|a| {
                    let c = self.dom.text(a.class);
                    c.len() >= 3 && c[..3].eq_ignore_ascii_case("mso")
                });
                if style.margin_zero || mso { 1 } else { 2 }
            }
            Tag::Heading | Tag::Blockquote | Tag::Pre | Tag::Dl => 2,
            Tag::Ul | Tag::Ol => {
                if ctx.list == 0 {
                    2
                } else {
                    1
                }
            }
            Tag::Div | Tag::Li | Tag::Dt | Tag::Dd | Tag::Tr | Tag::Td | Tag::Th | Tag::Caption => {
                1
            }
            _ => u8::from(style.display_block && style.display_set),
        };
        if n.tag == Tag::Pre {
            ctx.ws = Ws::Pre;
        }
        if gap > 0 {
            out.block(gap);
        }
        let before = out.buf.len();
        match n.tag {
            Tag::Blockquote => {
                out.quote = out.quote.saturating_add(1);
                self.children(out, id, ctx);
                out.block(2);
                out.quote = out.quote.saturating_sub(1);
            }
            Tag::Ul | Tag::Ol => self.list(out, id, ctx, n.tag == Tag::Ol),
            Tag::Li => self.item(out, id, ctx, "• ".to_owned()),
            _ => self.children(out, id, ctx),
        }
        if gap > 0 {
            out.block(gap);
        }
        // An empty Outlook paragraph is its way of writing a blank line.
        if n.tag == Tag::P && gap == 1 && out.buf.len() == before && !out.is_empty() {
            out.block(2);
        }
    }

    fn list(&mut self, out: &mut Out, id: u32, ctx: Ctx, ordered: bool) {
        let inner = Ctx {
            list: ctx.list.saturating_add(1),
            ..ctx
        };
        let indent = "  ".repeat(usize::from(ctx.list.min(8)));
        let mut n: i64 = self
            .dom
            .attrs(id)
            .and_then(|a| a.start)
            .map_or(1, i64::from);
        let mut c = self.dom.nodes[id as usize].first_child;
        while c != NONE {
            if self.dom.nodes[c as usize].tag == Tag::Li && !self.hidden[c as usize] {
                let marker = if ordered {
                    format!("{indent}{n}. ")
                } else {
                    format!("{indent}• ")
                };
                n += 1;
                self.item(out, c, inner, marker);
            } else {
                self.node(out, c, inner);
            }
            c = self.dom.nodes[c as usize].next;
        }
    }

    fn item(&mut self, out: &mut Out, id: u32, ctx: Ctx, marker: String) {
        out.block(1);
        out.set_marker(marker);
        self.children(out, id, ctx);
        out.clear_marker();
        out.block(1);
    }

    fn img(&mut self, out: &mut Out, id: u32, ctx: Ctx) {
        let Some(a) = self.dom.attrs(id) else {
            return;
        };
        if a.alt.is_empty() || ctx.zero {
            return;
        }
        let alt = clean_inline(self.dom.text(a.alt));
        if alt.is_empty() || !(ctx.in_link || meaningful_alt(&alt)) {
            return;
        }
        self.visible_seen = true;
        out.soft_space();
        out.text(&alt, Ws::Collapse, false);
        out.soft_space();
    }

    fn link(&mut self, out: &mut Out, id: u32, ctx: Ctx) {
        let href = self.dom.attrs(id).map(|a| self.dom.text(a.href)).unwrap_or("");
        match clean_href(href) {
            Some(url) if !ctx.in_link => {
                out.link_start(url);
                self.element(out, id, Ctx { in_link: true, ..ctx });
                out.link_end();
            }
            _ => self.element(out, id, ctx),
        }
    }

    /// Records the first hidden element's text, if it comes before anything
    /// visible: mail senders put the list-row preview there.
    fn maybe_preheader(&mut self, id: u32) {
        if self.visible_seen || self.preheader.is_some() {
            return;
        }
        let tag = self.dom.nodes[id as usize].tag;
        if !matches!(tag, Tag::Div | Tag::Other(_) | Tag::P | Tag::Td | Tag::Table | Tag::Tr) {
            return;
        }
        let mut s = String::new();
        let mut stack = vec![id];
        while let Some(n) = stack.pop() {
            if s.len() > 600 {
                break;
            }
            let node = &self.dom.nodes[n as usize];
            if node.tag == Tag::Text {
                s.push_str(self.dom.text(node.text));
                s.push(' ');
            } else if !matches!(node.tag, Tag::Style | Tag::Script | Tag::Title | Tag::Head) {
                let kids: Vec<u32> = self.dom.children(n).collect();
                stack.extend(kids.into_iter().rev());
            }
        }
        let clean = clean_inline(&s);
        let words = crate::words(&clean);
        if words >= 2 && words * 2 >= clean.split_whitespace().count() && clean.len() >= 10 {
            self.preheader = Some(clean);
        }
    }

    fn table(&mut self, out: &mut Out, id: u32, ctx: Ctx) {
        if ctx.tables >= MAX_TABLE_DEPTH {
            self.element(out, id, ctx);
            return;
        }
        let mut inner = Ctx {
            tables: ctx.tables + 1,
            list: 0,
            ..ctx
        };
        if let Some(a) = self.dom.attrs(id) {
            inner.apply(&a.style);
        }
        let mut run: Vec<Vec<Cell>> = Vec::new();
        let mut c = self.dom.nodes[id as usize].first_child;
        while c != NONE && !out.truncated {
            let node = self.dom.nodes[c as usize];
            let next = node.next;
            if self.hidden[c as usize] {
                self.maybe_preheader(c);
            } else if node.tag == Tag::Tr {
                self.row(out, c, inner, &mut run);
            } else if node.tag == Tag::Text && self.dom.text(node.text).trim().is_empty() {
            } else {
                flush_run(out, &mut run);
                self.node(out, c, inner);
            }
            c = next;
        }
        flush_run(out, &mut run);
    }

    fn row(&mut self, out: &mut Out, id: u32, ctx: Ctx, run: &mut Vec<Vec<Cell>>) {
        let mut ctx = ctx;
        if let Some(a) = self.dom.attrs(id) {
            ctx.apply(&a.style);
        }
        let mut cells: Vec<Cell> = Vec::new();
        let mut col: u16 = 0;
        let mut block = false;
        for c in self.dom.children(id).collect::<Vec<_>>() {
            if self.hidden[c as usize] {
                self.maybe_preheader(c);
                continue;
            }
            let node = self.dom.nodes[c as usize];
            let attrs = self.dom.attrs(c).copied();
            let span = attrs.map_or(1, |a| a.colspan.max(1));
            let this_col = col;
            col = col.saturating_add(span);
            if node.tag == Tag::Text && self.dom.text(node.text).trim().is_empty() {
                col = this_col;
                continue;
            }
            let len = self.len[c as usize];
            if len == 0 {
                continue;
            }
            let right = attrs.is_some_and(|a| a.align_right || a.style.align_right);
            if len <= SHORT_CELL {
                let mut sub = Out::new(self.limit);
                self.node(&mut sub, c, ctx);
                let (text, links, _) = sub.finish();
                if text.is_empty() {
                    continue;
                }
                if text.contains('\n') {
                    block = true;
                }
                cells.push(Cell {
                    col: this_col,
                    span,
                    right,
                    numeric: numeric(&text),
                    width: text.chars().count(),
                    kind: CellKind::Short(text, links),
                });
            } else {
                block = true;
                cells.push(Cell {
                    col: this_col,
                    span,
                    right,
                    numeric: false,
                    width: 0,
                    kind: CellKind::Long(c),
                });
            }
        }
        if cells.is_empty() {
            return;
        }
        if !block {
            run.push(cells);
            return;
        }
        flush_run(out, run);
        for cell in cells {
            out.block(2);
            match cell.kind {
                CellKind::Short(text, links) => out.append(&text, &links),
                CellKind::Long(c) => self.node(out, c, ctx),
            }
            out.block(2);
        }
    }
}

struct Cell {
    col: u16,
    span: u16,
    /// The sender aligned it right.
    right: bool,
    /// Looks like a number, price or quantity.
    numeric: bool,
    width: usize,
    kind: CellKind,
}

enum CellKind {
    Short(String, Vec<crate::Link>),
    Long(u32),
}

/// Writes a run of one-line rows, padded into columns when that fits.
fn flush_run(out: &mut Out, run: &mut Vec<Vec<Cell>>) {
    if run.is_empty() {
        return;
    }
    let rows = std::mem::take(run);
    let single = rows.len() == 1 && rows[0].len() == 1;
    out.block(if single { 1 } else { 2 });

    // Columns that hold something, in order.
    let mut cols: Vec<u16> = rows.iter().flatten().map(|c| c.col).collect();
    cols.sort_unstable();
    cols.dedup();
    let pos = |col: u16| cols.binary_search(&col).unwrap_or(0);
    let mut widths = vec![0usize; cols.len()];
    for cell in rows.iter().flatten() {
        if cell.span <= 1 || cell_end(&cols, cell) == pos(cell.col) {
            let p = pos(cell.col);
            widths[p] = widths[p].max(cell.width);
        }
    }
    // Cells spanning several columns widen the last one they cover.
    for cell in rows.iter().flatten() {
        let (a, b) = (pos(cell.col), cell_end(&cols, cell));
        if b > a {
            let have: usize = widths[a..=b].iter().sum::<usize>() + GAP * (b - a);
            if cell.width > have {
                widths[b] += cell.width - have;
            }
        }
    }
    let total: usize = widths.iter().sum::<usize>() + GAP * widths.len().saturating_sub(1);
    let aligned = rows.len() >= 2 && cols.len() >= 2 && total <= MAX_ALIGNED_WIDTH;
    // A column of numbers (below a possible header row) is right-aligned.
    let numeric_col: Vec<bool> = (0..cols.len())
        .map(|p| {
            let mut cells = rows
                .iter()
                .skip(1)
                .flatten()
                .filter(|c| c.span <= 1 && pos(c.col) == p)
                .peekable();
            cells.peek().is_some() && cells.all(|c| c.numeric)
        })
        .collect();

    let mut prev_chars = 0usize;
    for row in &rows {
        let mut line = String::new();
        let mut links = Vec::new();
        let mut line_chars = 0usize;
        // A code written one character per cell is one word.
        let code = row.len() >= 4
            && row.iter().all(|c| c.width == 1)
            && !aligned;
        for (i, cell) in row.iter().enumerate() {
            let CellKind::Short(text, cell_links) = &cell.kind else {
                continue;
            };
            let p = pos(cell.col);
            if aligned {
                let start: usize = widths[..p].iter().sum::<usize>() + GAP * p;
                let end = cell_end(&cols, cell);
                let room: usize = widths[p..=end].iter().sum::<usize>() + GAP * (end - p);
                let mut target = start;
                let right = cell.right || (cell.span <= 1 && numeric_col[p] && (cell.numeric || i > 0));
                if right && room > cell.width {
                    target += room - cell.width;
                }
                let pad = target.saturating_sub(line_chars).max(usize::from(i > 0));
                line.extend(std::iter::repeat_n(' ', pad));
                line_chars += pad;
            } else if i > 0 && !code {
                line.extend(std::iter::repeat_n(' ', GAP));
                line_chars += GAP;
            }
            let off = line.len() as u32;
            links.extend(cell_links.iter().map(|l| crate::Link {
                start: l.start + off,
                end: l.end + off,
                url: l.url.clone(),
            }));
            line.push_str(text);
            line_chars += cell.width;
        }
        // Stacked one-cell rows holding sentences are paragraphs; short
        // ones (an address, a list of labels) are lines.
        let long = line_chars > PARAGRAPH_LINE || prev_chars > PARAGRAPH_LINE;
        out.block(if cols.len() == 1 && long { 2 } else { 1 });
        prev_chars = line_chars;
        out.line(&line, &links);
    }
    out.block(if single { 1 } else { 2 });
}

fn cell_end(cols: &[u16], cell: &Cell) -> usize {
    let last = cell.col.saturating_add(cell.span.saturating_sub(1));
    match cols.binary_search(&last) {
        Ok(i) => i,
        Err(i) => i.saturating_sub(1).max(cols.binary_search(&cell.col).unwrap_or(0)),
    }
}

/// Prices, quantities, totals: right-aligned in a column.
fn numeric(s: &str) -> bool {
    let mut digits = 0;
    let mut letters = 0;
    for c in s.chars() {
        if c.is_ascii_digit() {
            digits += 1;
        } else if c.is_alphabetic() {
            letters += 1;
        } else if !(c.is_whitespace()
            || matches!(c, '.' | ',' | '\'' | '-' | '+' | '(' | ')' | '%' | '×' | '*' | '/')
            || is_currency(c))
        {
            return false;
        }
    }
    digits > 0 && letters <= 4
}

fn is_currency(c: char) -> bool {
    matches!(c, '$' | '€' | '£' | '¥' | '₽' | '₴' | '₸' | '₹' | '₩' | '¢' | '₺' | '₪' | '₫')
}

/// Alt text worth reading outside a link: a phrase, not a lone word or a
/// file name (`"logo"`, `"spacer.gif"`).
fn meaningful_alt(alt: &str) -> bool {
    let words = alt.split_whitespace().count();
    if words < 2 {
        return false;
    }
    let lower = alt.to_ascii_lowercase();
    !(lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".gif")
        || lower.starts_with("image of")
        || lower.starts_with("logo")
        || lower.ends_with(" logo"))
}

/// A link target the reader can open: web, mail and phone links. Fragment,
/// relative and script URLs are dropped (the label stays as text).
pub(crate) fn clean_href(raw: &str) -> Option<String> {
    let s: String = raw.chars().filter(|c| !c.is_control()).collect();
    let s = s.trim();
    let lower = |n: usize| s.get(..n).map(str::to_ascii_lowercase);
    if lower(7).as_deref() == Some("http://")
        || lower(8).as_deref() == Some("https://")
        || lower(7).as_deref() == Some("mailto:")
        || lower(4).as_deref() == Some("tel:")
    {
        let rest = s.split_once(':').map_or("", |(_, r)| r).trim_start_matches('/');
        return (!rest.is_empty()).then(|| s.to_owned());
    }
    if lower(4).as_deref() == Some("www.") {
        return Some(format!("http://{s}"));
    }
    if s.starts_with("//") && s.len() > 3 {
        return Some(format!("https:{s}"));
    }
    None
}
