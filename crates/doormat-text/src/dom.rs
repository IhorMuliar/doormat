//! A small arena DOM built from html5gum's tokens.
//!
//! html5gum gives a spec-exact token stream; this module does the part of
//! WHATWG tree construction that changes what text a reader sees: implied end
//! tags (`p`, `li`, `dt`/`dd`, `td`/`th`/`tr`), cells and rows that the markup
//! forgot, a `<head>` that is never closed, end tags that do not match. The
//! rest of tree construction (adoption agency for misnested `<b>`, foster
//! parenting order, namespaces) only moves inline formatting around and is
//! left out.
//!
//! Work is bounded: input past [`MAX_INPUT`] is not read, at most
//! [`MAX_NODES`] nodes are created, and nesting deeper than [`MAX_DEPTH`] is
//! flattened into the deepest element, so rendering can recurse safely.

use html5gum::Tokenizer;
use html5gum::emitters::callback::{CallbackEmitter, CallbackEvent};

use crate::css::{self, Style};

/// HTML bodies longer than this are cut (at a character boundary) before
/// parsing. Real mail bodies are far smaller unless they inline base64
/// images, which carry no text.
pub(crate) const MAX_INPUT: usize = 4 << 20;
/// Cap on DOM nodes; about 48 bytes each.
pub(crate) const MAX_NODES: usize = 200_000;
/// Elements nested deeper than this are not opened; their content goes to the
/// deepest open element. Keeps render recursion well inside a 256 KiB stack.
pub(crate) const MAX_DEPTH: usize = 160;

pub(crate) const NONE: u32 = u32::MAX;

/// The elements whose behaviour differs for text extraction. Everything else
/// is `Other`, carrying a hash of its name so end tags can be matched.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Tag {
    Root,
    Text,
    // Never shown.
    Head,
    Title,
    Style,
    Script,
    Template,
    Noscript,
    Skip, // select, svg, math, object, iframe, video, audio, canvas, map, ...
    // Structure that is not rendered as an element.
    Html,
    Body,
    // Tables.
    Table,
    TSection, // thead, tbody, tfoot
    Tr,
    Td,
    Th,
    Caption,
    Colgroup,
    // Blocks.
    P,
    Div, // div and the other plain block containers
    Heading,
    Ul,
    Ol,
    Li,
    Dl,
    Dt,
    Dd,
    Blockquote,
    Pre,
    Hr,
    Br,
    // Inline with behaviour.
    A,
    Img,
    Void, // input, wbr, meta, link, col, ...
    Other(u32),
}

impl Tag {
    fn from_name(name: &[u8]) -> Tag {
        match name {
            b"head" => Tag::Head,
            b"title" => Tag::Title,
            b"style" => Tag::Style,
            b"script" => Tag::Script,
            b"template" => Tag::Template,
            b"noscript" => Tag::Noscript,
            b"select" | b"svg" | b"math" | b"object" | b"iframe" | b"video" | b"audio"
            | b"canvas" | b"map" | b"datalist" | b"frameset" | b"noframes" | b"noembed"
            | b"applet" | b"xml" => Tag::Skip,
            b"html" => Tag::Html,
            b"body" => Tag::Body,
            b"table" => Tag::Table,
            b"thead" | b"tbody" | b"tfoot" => Tag::TSection,
            b"tr" => Tag::Tr,
            b"td" => Tag::Td,
            b"th" => Tag::Th,
            b"caption" => Tag::Caption,
            b"colgroup" => Tag::Colgroup,
            b"p" => Tag::P,
            b"div" | b"center" | b"address" | b"article" | b"aside" | b"section" | b"header"
            | b"footer" | b"nav" | b"main" | b"figure" | b"figcaption" | b"fieldset"
            | b"legend" | b"details" | b"summary" | b"form" | b"hgroup" | b"menu" | b"dir"
            | b"dialog" | b"search" => Tag::Div,
            b"h1" | b"h2" | b"h3" | b"h4" | b"h5" | b"h6" => Tag::Heading,
            b"ul" => Tag::Ul,
            b"ol" => Tag::Ol,
            b"li" => Tag::Li,
            b"dl" => Tag::Dl,
            b"dt" => Tag::Dt,
            b"dd" => Tag::Dd,
            b"blockquote" => Tag::Blockquote,
            b"pre" | b"listing" | b"xmp" | b"plaintext" => Tag::Pre,
            b"hr" => Tag::Hr,
            b"br" => Tag::Br,
            b"a" => Tag::A,
            b"img" | b"image" => Tag::Img,
            b"area" | b"base" | b"col" | b"embed" | b"input" | b"link" | b"meta" | b"param"
            | b"source" | b"track" | b"wbr" | b"keygen" | b"basefont" | b"bgsound"
            | b"frame" | b"menuitem" => Tag::Void,
            other => Tag::Other(fnv(other)),
        }
    }

    fn is_void(self) -> bool {
        matches!(self, Tag::Br | Tag::Hr | Tag::Img | Tag::Void)
    }

    /// Elements whose text content is raw (the tokenizer does not see tags
    /// inside), so they must always be opened to swallow that text.
    fn is_raw(self) -> bool {
        matches!(self, Tag::Title | Tag::Style | Tag::Script | Tag::Noscript)
    }

    /// Start tags that close an open `<p>` (WHATWG "in body" list, reduced).
    fn closes_p(self) -> bool {
        matches!(
            self,
            Tag::P
                | Tag::Div
                | Tag::Heading
                | Tag::Ul
                | Tag::Ol
                | Tag::Li
                | Tag::Dl
                | Tag::Dt
                | Tag::Dd
                | Tag::Blockquote
                | Tag::Pre
                | Tag::Hr
                | Tag::Table
        )
    }

    /// Elements allowed inside `<head>`; any other start tag closes it.
    fn in_head(self) -> bool {
        matches!(
            self,
            Tag::Title | Tag::Style | Tag::Script | Tag::Noscript | Tag::Template | Tag::Void
        )
    }

    /// Search boundaries for end tags and implied ends: nothing outside a
    /// cell is closed by markup inside it.
    fn is_scope_boundary(self) -> bool {
        matches!(self, Tag::Root | Tag::Table | Tag::Td | Tag::Th | Tag::Caption)
    }

    pub(crate) fn is_cell(self) -> bool {
        matches!(self, Tag::Td | Tag::Th)
    }
}

/// HTML start tags that end an unclosed `<svg>` or `<math>` (WHATWG
/// "parsing main inforeign", reduced to the elements that carry text).
fn breaks_out_of_foreign(tag: Tag) -> bool {
    matches!(
        tag,
        Tag::Body
            | Tag::Br
            | Tag::Blockquote
            | Tag::Div
            | Tag::Dl
            | Tag::Dt
            | Tag::Dd
            | Tag::Heading
            | Tag::Head
            | Tag::Hr
            | Tag::Img
            | Tag::Li
            | Tag::Ol
            | Tag::P
            | Tag::Pre
            | Tag::Table
            | Tag::Ul
    )
}

fn fnv(s: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for &b in s {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// A byte range in [`Dom::pool`].
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub(crate) fn is_empty(self) -> bool {
        self.end <= self.start
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Node {
    pub tag: Tag,
    pub parent: u32,
    pub first_child: u32,
    pub last_child: u32,
    pub next: u32,
    /// Text nodes: the text. Elements: unused.
    pub text: Span,
    /// Index into [`Dom::attrs`], or [`NONE`].
    pub attrs: u32,
}

/// The attributes that matter for text, already interpreted.
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Attrs {
    pub style: Style,
    pub class: Span,
    pub href: Span,
    pub alt: Span,
    pub has_alt: bool,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub hidden: bool,
    pub align_right: bool,
    pub colspan: u16,
    pub start: Option<i32>,
}

pub(crate) struct Dom {
    pub nodes: Vec<Node>,
    pub attrs: Vec<Attrs>,
    pub pool: String,
    /// Contents of every `<style>` element, for [`css::sheet`].
    pub css: String,
    /// True when a cap stopped parsing early.
    pub truncated: bool,
}

impl Dom {
    pub(crate) fn text(&self, s: Span) -> &str {
        self.pool.get(s.start as usize..s.end as usize).unwrap_or("")
    }

    pub(crate) fn attrs(&self, id: u32) -> Option<&Attrs> {
        let n = self.nodes.get(id as usize)?;
        self.attrs.get(n.attrs as usize)
    }

    pub(crate) fn children(&self, id: u32) -> Children<'_> {
        Children {
            dom: self,
            next: self.nodes[id as usize].first_child,
        }
    }
}

pub(crate) struct Children<'a> {
    dom: &'a Dom,
    next: u32,
}

impl Iterator for Children<'_> {
    type Item = u32;
    fn next(&mut self) -> Option<u32> {
        if self.next == NONE {
            return None;
        }
        let id = self.next;
        self.next = self.dom.nodes[id as usize].next;
        Some(id)
    }
}

/// Which attribute the tokenizer is currently reading.
#[derive(Clone, Copy, PartialEq)]
enum AttrName {
    Ignored,
    Style,
    Class,
    Href,
    Alt,
    Width,
    Height,
    Hidden,
    Align,
    Colspan,
    Start,
}

struct Builder {
    dom: Dom,
    stack: Vec<u32>,
    // The start tag being read.
    tag: Option<Tag>,
    is_end: bool,
    attr: AttrName,
    pending: Attrs,
    pending_used: bool,
    /// Hash of the start tag's name, for matching inside skipped subtrees.
    name_hash: u32,
    /// Inside an element whose content is never shown (`svg`, `select`,
    /// `template`, ...): its name hash and how many same-name elements are
    /// open inside it. Nothing is built until it closes.
    skip: Option<(u32, u32, bool)>,
    full: bool,
}

/// Parses `html` into a [`Dom`]. Never fails: malformed markup is repaired
/// the way the rules above describe, and caps truncate instead of erroring.
pub(crate) fn parse(html: &str) -> Dom {
    let mut input = html;
    let mut truncated = false;
    if input.len() > MAX_INPUT {
        let mut cut = MAX_INPUT;
        while !input.is_char_boundary(cut) {
            cut -= 1;
        }
        input = &input[..cut];
        truncated = true;
    }
    let mut b = Builder {
        dom: Dom {
            nodes: Vec::with_capacity(input.len() / 24 + 8),
            attrs: Vec::with_capacity(input.len() / 64 + 4),
            pool: String::with_capacity(input.len() / 3),
            css: String::new(),
            truncated,
        },
        stack: Vec::with_capacity(64),
        tag: None,
        is_end: false,
        attr: AttrName::Ignored,
        pending: Attrs::default(),
        pending_used: false,
        name_hash: 0,
        skip: None,
        full: false,
    };
    b.dom.nodes.push(Node {
        tag: Tag::Root,
        parent: NONE,
        first_child: NONE,
        last_child: NONE,
        next: NONE,
        text: Span::default(),
        attrs: NONE,
    });
    b.stack.push(0);

    {
        let mut emitter = CallbackEmitter::new(|ev: CallbackEvent<'_>, _span: html5gum::Span<()>| -> Option<()> {
            b.event(ev);
            if b.full { Some(()) } else { None }
        });
        emitter.naively_switch_states(true);
        // The iterator yields only when the callback asks to stop.
        if let Some(Ok(())) = Tokenizer::new_with_emitter(input, emitter).next() {
            // Stopped early by a cap; the rest of the input is not read.
        }
    }
    if b.full {
        b.dom.truncated = true;
    }
    b.dom
}

impl Builder {
    fn event(&mut self, ev: CallbackEvent<'_>) {
        if self.full {
            return;
        }
        match ev {
            CallbackEvent::OpenStartTag { name } => {
                self.name_hash = fnv(name);
                self.tag = Some(Tag::from_name(name));
                self.is_end = false;
                self.attr = AttrName::Ignored;
                self.pending = Attrs::default();
                self.pending_used = false;
            }
            CallbackEvent::AttributeName { name } => {
                if self.is_end {
                    self.attr = AttrName::Ignored;
                    return;
                }
                self.attr = match name {
                    b"style" => AttrName::Style,
                    b"class" => AttrName::Class,
                    b"href" => AttrName::Href,
                    b"alt" => AttrName::Alt,
                    b"width" => AttrName::Width,
                    b"height" => AttrName::Height,
                    b"hidden" => AttrName::Hidden,
                    b"align" => AttrName::Align,
                    b"colspan" => AttrName::Colspan,
                    b"start" => AttrName::Start,
                    _ => AttrName::Ignored,
                };
                match self.attr {
                    AttrName::Hidden => {
                        self.pending.hidden = true;
                        self.pending_used = true;
                    }
                    AttrName::Alt => {
                        self.pending.has_alt = true;
                        self.pending_used = true;
                    }
                    _ => {}
                }
            }
            CallbackEvent::AttributeValue { value } => self.attr_value(value),
            CallbackEvent::CloseStartTag { self_closing } => {
                if let Some(tag) = self.tag.take()
                    && !self.is_end
                    && !self.skipping_start(tag, self_closing)
                {
                    self.start_tag(tag);
                    if self.skip.is_some() && self_closing {
                        // `<svg/>` opens nothing.
                        self.leave_skip();
                    }
                }
            }
            CallbackEvent::EndTag { name } => {
                self.tag = None;
                self.is_end = true;
                self.pending_used = false;
                if self.skip.is_some() {
                    self.skipping_end(fnv(name));
                } else {
                    self.end_tag(Tag::from_name(name));
                }
            }
            CallbackEvent::String { value } => {
                if self.skip.is_none() {
                    self.string(value);
                }
            }
            CallbackEvent::Comment { .. }
            | CallbackEvent::Doctype { .. }
            | CallbackEvent::ProcessingInstruction { .. }
            | CallbackEvent::Error(_) => {}
        }
    }

    fn attr_value(&mut self, value: &[u8]) {
        let Ok(v) = std::str::from_utf8(value) else {
            return;
        };
        let p = &mut self.pending;
        match self.attr {
            AttrName::Ignored | AttrName::Hidden => return,
            AttrName::Style => p.style = css::parse_inline(v),
            AttrName::Class => p.class = push_pool(&mut self.dom.pool, v),
            AttrName::Href => p.href = push_pool(&mut self.dom.pool, v.trim()),
            AttrName::Alt => p.alt = push_pool(&mut self.dom.pool, v),
            AttrName::Width => p.width = css::leading_number(v).map(|f| f as u32),
            AttrName::Height => p.height = css::leading_number(v).map(|f| f as u32),
            AttrName::Align => p.align_right = v.trim().eq_ignore_ascii_case("right"),
            AttrName::Colspan => {
                p.colspan = css::leading_number(v).map_or(1, |f| (f as u16).clamp(1, 64));
            }
            AttrName::Start => p.start = v.trim().parse().ok(),
        }
        self.pending_used = true;
        // Only the first value of a repeated attribute counts.
        self.attr = AttrName::Ignored;
    }

    /// Handles a start tag inside a skipped subtree. Returns false when the
    /// tag ends the skip (an HTML element breaking out of `<svg>`/`<math>`)
    /// and must be processed normally.
    fn skipping_start(&mut self, tag: Tag, self_closing: bool) -> bool {
        let Some((hash, nest, foreign)) = self.skip.as_mut() else {
            return false;
        };
        if *foreign && breaks_out_of_foreign(tag) {
            *nest = 0;
            self.leave_skip();
            return false;
        }
        if *hash == self.name_hash && !self_closing {
            *nest += 1;
        }
        true
    }

    fn skipping_end(&mut self, hash: u32) {
        let Some((h, nest, _)) = self.skip.as_mut() else {
            return;
        };
        if *h == hash {
            *nest -= 1;
            if *nest == 0 {
                self.leave_skip();
            }
        }
    }

    fn leave_skip(&mut self) {
        self.skip = None;
        if matches!(self.top_tag(), Tag::Skip | Tag::Template) {
            self.stack.pop();
        }
    }

    fn top(&self) -> u32 {
        *self.stack.last().unwrap_or(&0)
    }

    fn top_tag(&self) -> Tag {
        self.dom.nodes[self.top() as usize].tag
    }

    fn tag_at(&self, depth: usize) -> Tag {
        self.dom.nodes[self.stack[depth] as usize].tag
    }

    /// Index in `stack` of the nearest open element matching `want`, not
    /// looking past a scope boundary (unless `want` accepts it first).
    fn find(&self, want: impl Fn(Tag) -> bool, boundary: impl Fn(Tag) -> bool) -> Option<usize> {
        for i in (1..self.stack.len()).rev() {
            let t = self.tag_at(i);
            if want(t) {
                return Some(i);
            }
            if boundary(t) {
                return None;
            }
        }
        None
    }

    fn pop_to(&mut self, depth: usize) {
        self.stack.truncate(depth.max(1));
    }

    fn nearest_table(&self) -> Option<usize> {
        (1..self.stack.len())
            .rev()
            .find(|&i| self.tag_at(i) == Tag::Table)
    }

    fn in_table_context(&self) -> bool {
        matches!(self.top_tag(), Tag::Table | Tag::Tr)
    }

    /// Content met directly inside `<table>` or `<tr>`: browsers move it
    /// out of the table; keeping it in a cell of its own keeps the order.
    fn synthesize_cell(&mut self) {
        if self.top_tag() == Tag::Table {
            self.push_element(Tag::Tr, true, false);
        }
        if self.top_tag() == Tag::Tr {
            self.push_element(Tag::Td, true, false);
        }
    }

    fn close_head(&mut self) {
        if let Some(i) = self.find(|t| t == Tag::Head, |_| false) {
            self.pop_to(i);
        }
    }

    fn head_open(&self) -> bool {
        self.stack.len() > 1 && self.tag_at(1) == Tag::Head
    }

    fn start_tag(&mut self, tag: Tag) {
        match tag {
            Tag::Html => return,
            Tag::Body => {
                self.close_head();
                return;
            }
            Tag::Head => {
                // Only a head before any content means anything.
                if self.stack.len() == 1 && self.dom.nodes[0].first_child == NONE {
                    self.push_element(Tag::Head, true, true);
                }
                return;
            }
            _ => {}
        }
        if self.head_open() && !tag.in_head() {
            self.close_head();
        }
        if tag.closes_p()
            && let Some(i) = self.find(|t| t == Tag::P, Tag::is_scope_boundary)
        {
            self.pop_to(i);
        }
        match tag {
            Tag::Li => {
                if let Some(i) = self.find(
                    |t| t == Tag::Li,
                    |t| t.is_scope_boundary() || matches!(t, Tag::Ul | Tag::Ol),
                ) {
                    self.pop_to(i);
                }
            }
            Tag::Dt | Tag::Dd => {
                if let Some(i) = self.find(
                    |t| matches!(t, Tag::Dt | Tag::Dd),
                    |t| t.is_scope_boundary() || t == Tag::Dl,
                ) {
                    self.pop_to(i);
                }
            }
            Tag::Heading => {
                if self.top_tag() == Tag::Heading {
                    self.stack.pop();
                }
            }
            Tag::A => {
                if let Some(i) = self.find(|t| t == Tag::A, Tag::is_scope_boundary) {
                    self.pop_to(i);
                }
            }
            // Table parts outside a table are ignored, as browsers do.
            Tag::Td | Tag::Th => match self.nearest_table() {
                None => return,
                Some(ti) => {
                    let row = ti + 1;
                    if row < self.stack.len() && self.tag_at(row) == Tag::Tr {
                        self.pop_to(row + 1);
                    } else {
                        self.pop_to(ti + 1);
                        self.push_element(Tag::Tr, true, false);
                    }
                }
            },
            Tag::Tr => match self.nearest_table() {
                None => return,
                Some(ti) => self.pop_to(ti + 1),
            },
            Tag::TSection | Tag::Colgroup => {
                if let Some(ti) = self.nearest_table() {
                    self.pop_to(ti + 1);
                }
                // Sections add nothing; rows attach to the table itself.
                if tag == Tag::TSection {
                    return;
                }
            }
            Tag::Caption => match self.nearest_table() {
                None => return,
                Some(ti) => self.pop_to(ti + 1),
            },
            _ => {
                if self.in_table_context()
                    && !matches!(tag, Tag::Style | Tag::Script | Tag::Template | Tag::Void)
                {
                    self.synthesize_cell();
                }
            }
        }
        let push = !tag.is_void();
        self.push_element(tag, push, true);
        if matches!(tag, Tag::Skip | Tag::Template) && self.top_tag() == tag {
            let foreign = self.name_hash == fnv(b"svg") || self.name_hash == fnv(b"math");
            self.skip = Some((self.name_hash, 1, foreign));
        }
    }

    fn end_tag(&mut self, tag: Tag) {
        match tag {
            Tag::Html | Tag::Body => {}
            Tag::Head => self.close_head(),
            Tag::Br => {
                // `</br>` is a `<br>` (WHATWG).
                self.start_tag(Tag::Br);
            }
            Tag::P => match self.find(|t| t == Tag::P, Tag::is_scope_boundary) {
                Some(i) => self.pop_to(i),
                // A stray `</p>` is an empty paragraph in browsers.
                None => self.push_element(Tag::P, false, false),
            },
            Tag::Td | Tag::Th => {
                if let Some(i) = self.find(Tag::is_cell, |t| t == Tag::Table) {
                    self.pop_to(i);
                }
            }
            Tag::Tr => {
                if let Some(i) = self.find(|t| t == Tag::Tr, |t| t == Tag::Table) {
                    self.pop_to(i);
                }
            }
            Tag::TSection => {
                if let Some(ti) = self.nearest_table() {
                    self.pop_to(ti + 1);
                }
            }
            Tag::Table => {
                if let Some(ti) = self.nearest_table() {
                    self.pop_to(ti);
                }
            }
            Tag::Heading => {
                if let Some(i) = self.find(|t| t == Tag::Heading, Tag::is_scope_boundary) {
                    self.pop_to(i);
                }
            }
            t if t.is_void() => {}
            t => {
                let boundary = |x: Tag| x.is_scope_boundary() && x != t;
                if let Some(i) = self.find(|x| x == t, boundary) {
                    self.pop_to(i);
                }
            }
        }
    }

    fn string(&mut self, value: &[u8]) {
        let top = self.top_tag();
        match top {
            Tag::Style => {
                if self.dom.css.len() < css::MAX_CSS
                    && let Ok(s) = std::str::from_utf8(value)
                {
                    self.dom.css.push_str(s);
                }
                return;
            }
            Tag::Title | Tag::Script | Tag::Noscript | Tag::Template | Tag::Skip => return,
            _ => {}
        }
        let blank = value.iter().all(|b| b.is_ascii_whitespace());
        if blank && self.stack.len() == 1 && self.dom.nodes[0].first_child == NONE {
            // Whitespace before `<html>`/`<head>` is nothing.
            return;
        }
        if self.head_open() {
            if blank {
                return;
            }
            self.close_head();
        }
        if self.in_table_context() {
            if blank {
                return;
            }
            self.synthesize_cell();
        }
        if self.full {
            return;
        }
        let s = String::from_utf8_lossy(value);
        let span = push_pool(&mut self.dom.pool, &s);
        self.append(Tag::Text, span, NONE);
    }

    fn push_element(&mut self, tag: Tag, open: bool, own_attrs: bool) {
        let attrs = if own_attrs && self.pending_used {
            self.pending_used = false;
            let mut a = std::mem::take(&mut self.pending);
            if a.colspan == 0 {
                a.colspan = 1;
            }
            self.dom.attrs.push(a);
            (self.dom.attrs.len() - 1) as u32
        } else {
            NONE
        };
        let Some(id) = self.append(tag, Span::default(), attrs) else {
            return;
        };
        let always = tag.is_raw() || matches!(tag, Tag::Skip | Tag::Template | Tag::Head);
        if open && (self.stack.len() < MAX_DEPTH || always) {
            self.stack.push(id);
        }
    }

    fn append(&mut self, tag: Tag, text: Span, attrs: u32) -> Option<u32> {
        if self.dom.nodes.len() >= MAX_NODES {
            self.full = true;
            return None;
        }
        let parent = self.top();
        let id = self.dom.nodes.len() as u32;
        self.dom.nodes.push(Node {
            tag,
            parent,
            first_child: NONE,
            last_child: NONE,
            next: NONE,
            text,
            attrs,
        });
        let p = &mut self.dom.nodes[parent as usize];
        let last = p.last_child;
        p.last_child = id;
        if last == NONE {
            p.first_child = id;
        } else {
            self.dom.nodes[last as usize].next = id;
        }
        Some(id)
    }
}

fn push_pool(pool: &mut String, s: &str) -> Span {
    let start = pool.len() as u32;
    pool.push_str(s);
    Span {
        start,
        end: pool.len() as u32,
    }
}
