//! The few CSS facts that decide whether text is visible: inline `style`
//! attributes, and class rules in `<style>` blocks that hide things.
//!
//! Mail hides text on purpose: the preheader (a preview line padded with
//! zero-width characters), mobile-only duplicates, `font-size:0` gaps between
//! columns. This module reads only what is needed to drop that text; it is
//! not a CSS engine.

use std::collections::HashSet;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) enum FontSize {
    /// Not set here; inherit.
    #[default]
    Inherit,
    /// Zero or below 2px: text inside cannot be read.
    Zero,
    /// An absolute readable size; text inside is visible again.
    Readable,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) enum WhiteSpace {
    #[default]
    Inherit,
    Normal,
    /// `pre`, `pre-wrap`, `break-spaces`: spaces and newlines kept.
    Pre,
    /// `pre-line`: newlines kept, spaces collapsed.
    PreLine,
}

/// An interpreted inline `style` attribute.
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Style {
    pub display_none: bool,
    /// Any `display` value other than `none` was given.
    pub display_set: bool,
    pub display_block: bool,
    pub visibility_hidden: bool,
    pub opacity_zero: bool,
    /// `height`, `max-height`, `width` or `max-width` is zero.
    pub zero_size: bool,
    pub overflow_hidden: bool,
    pub font_size: FontSize,
    pub white_space: WhiteSpace,
    pub align_right: bool,
    /// Top and bottom margins are zero (Outlook's `MsoNormal` style lines).
    pub margin_zero: bool,
    pub width_px: Option<f32>,
    pub height_px: Option<f32>,
}

impl Style {
    /// True when nothing inside can be seen.
    pub(crate) fn hides(&self) -> bool {
        self.display_none
            || self.visibility_hidden
            || self.opacity_zero
            || (self.zero_size && self.overflow_hidden)
    }
}

/// Parses a `style` attribute value.
pub(crate) fn parse_inline(s: &str) -> Style {
    let mut st = Style::default();
    let mut margin_top_zero = None;
    let mut margin_bottom_zero = None;
    for decl in s.split(';') {
        let Some((prop, value)) = decl.split_once(':') else {
            continue;
        };
        let prop = prop.trim();
        let value = value.trim();
        let value = value
            .strip_suffix("!important")
            .or_else(|| value.strip_suffix("! important"))
            .unwrap_or(value)
            .trim();
        let eq = |p: &str| prop.eq_ignore_ascii_case(p);
        let is = |v: &str| value.eq_ignore_ascii_case(v);
        if eq("display") {
            if is("none") {
                st.display_none = true;
            } else {
                st.display_none = false;
                st.display_set = true;
                st.display_block = !(is("inline") || is("inline-block") || is("contents"));
            }
        } else if eq("visibility") {
            st.visibility_hidden = is("hidden") || is("collapse");
        } else if eq("opacity") {
            st.opacity_zero = leading_number(value).is_some_and(|n| n == 0.0);
        } else if eq("max-height") || eq("height") || eq("max-width") || eq("width") {
            if is_zero_length(value) {
                st.zero_size = true;
            }
            if let Some(px) = px_length(value) {
                if eq("width") {
                    st.width_px = Some(px);
                } else if eq("height") {
                    st.height_px = Some(px);
                }
            }
        } else if eq("overflow") || eq("overflow-y") || eq("overflow-x") {
            st.overflow_hidden = is("hidden") || is("clip");
        } else if eq("font-size") {
            st.font_size = font_size(value);
        } else if eq("font") {
            let size = value
                .split_ascii_whitespace()
                .find(|t| t.starts_with(|c: char| c.is_ascii_digit() || c == '.'));
            if let Some(t) = size {
                st.font_size = font_size(t.split('/').next().unwrap_or(t));
            }
        } else if eq("white-space") {
            st.white_space = if is("pre") || is("pre-wrap") || is("break-spaces") {
                WhiteSpace::Pre
            } else if is("pre-line") {
                WhiteSpace::PreLine
            } else {
                WhiteSpace::Normal
            };
        } else if eq("text-align") {
            st.align_right = is("right") || is("end");
        } else if eq("margin") {
            let parts: Vec<&str> = value.split_ascii_whitespace().collect();
            let (top, bottom) = match parts.len() {
                1 => (parts[0], parts[0]),
                2 => (parts[0], parts[0]),
                3 | 4 => (parts[0], parts[2]),
                _ => continue,
            };
            margin_top_zero = Some(is_zero_length(top));
            margin_bottom_zero = Some(is_zero_length(bottom));
        } else if eq("margin-top") {
            margin_top_zero = Some(is_zero_length(value));
        } else if eq("margin-bottom") {
            margin_bottom_zero = Some(is_zero_length(value));
        }
    }
    st.margin_zero = margin_top_zero == Some(true) && margin_bottom_zero == Some(true);
    st
}

fn font_size(v: &str) -> FontSize {
    let v = v.trim();
    let Some(n) = leading_number(v) else {
        // Keywords (`small`, `medium`, ...) are all readable sizes.
        return if v.starts_with(|c: char| c.is_ascii_alphabetic()) && !v.eq_ignore_ascii_case("inherit") {
            FontSize::Readable
        } else {
            FontSize::Inherit
        };
    };
    if n == 0.0 {
        return FontSize::Zero;
    }
    match px_length(v) {
        Some(px) if px < 2.0 => FontSize::Zero,
        Some(_) => FontSize::Readable,
        // em, rem, %: relative to something we do not track.
        None => FontSize::Inherit,
    }
}

/// The leading decimal number of `s` (`"600"`, `"1px"`, `"0.5"`); `None` for
/// percentages and non-numbers.
pub(crate) fn leading_number(s: &str) -> Option<f32> {
    let s = s.trim();
    let end = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+'))
        .unwrap_or(s.len());
    if s[end..].starts_with('%') {
        return None;
    }
    s[..end].parse::<f32>().ok().filter(|n| n.is_finite())
}

fn is_zero_length(v: &str) -> bool {
    let v = v.trim();
    v.starts_with(['0', '.']) && leading_number(v.trim_end_matches('%')).is_some_and(|n| n == 0.0)
}

/// A length in CSS pixels when the unit is absolute (`px`, `pt`, or none).
fn px_length(v: &str) -> Option<f32> {
    let n = leading_number(v)?;
    let unit = v
        .trim()
        .trim_start_matches(|c: char| c.is_ascii_digit() || c == '.' || c == '-' || c == '+')
        .trim();
    if unit.is_empty() || unit.eq_ignore_ascii_case("px") {
        Some(n)
    } else if unit.eq_ignore_ascii_case("pt") {
        Some(n * 4.0 / 3.0)
    } else {
        None
    }
}

/// What the `<style>` blocks say about classes, as far as text visibility
/// goes.
#[derive(Default, Debug)]
pub(crate) struct Sheet {
    /// Classes a top-level rule hides, for selectors of the form `.name` or
    /// `tag.name`. Rules inside `@media` are ignored: they are the mobile
    /// layout, and the base rules are the desktop view a reader should get.
    pub hidden: HashSet<String>,
    /// Classes that some rule (at any level, any selector ending in the
    /// class) gives a readable font size. They undo an inherited
    /// `font-size:0`: senders zero the font on layout cells to remove gaps
    /// and restore it with a class.
    pub readable: HashSet<String>,
}

/// Style sheet bytes read per message; real mail carries a few tens of KiB.
pub(crate) const MAX_CSS: usize = 256 * 1024;
/// How deep `@media`/`@supports` blocks are followed. Real sheets nest one
/// or two levels.
const MAX_AT_DEPTH: u32 = 3;

pub(crate) fn sheet(css: &str) -> Sheet {
    let mut out = Sheet::default();
    let mut cut = css.len().min(MAX_CSS);
    while !css.is_char_boundary(cut) {
        cut -= 1;
    }
    let css = strip_comments(&css[..cut]);
    each_rule(&css, 0, &mut |selector, body, top| {
        let st = parse_inline(body);
        for sel in selector.split(',') {
            let sel = sel.trim().trim_start_matches("<!--").trim();
            if top
                && st.hides()
                && let Some(class) = simple_class(sel)
            {
                out.hidden.insert(class.to_owned());
            }
            if st.font_size == FontSize::Readable {
                let last = sel.rsplit([' ', '>', '+', '~']).next().unwrap_or("");
                for class in last.split('.').skip(1) {
                    let class = class
                        .split([':', '[', '#'])
                        .next()
                        .unwrap_or("")
                        .trim();
                    if !class.is_empty() {
                        out.readable.insert(class.to_owned());
                    }
                }
            }
        }
    });
    out
}

/// Calls `f(selector, declarations, is_top_level)` for every style rule,
/// descending into `@media` and other block at-rules up to
/// [`MAX_AT_DEPTH`]. Each level scans its text once, so the work is linear
/// in the sheet and the recursion depth is fixed.
fn each_rule(css: &str, depth: u32, f: &mut impl FnMut(&str, &str, bool)) {
    let b = css.as_bytes();
    let mut i = 0;
    while i < b.len() {
        // Selector (or at-rule prelude) up to `{` or `;`.
        let start = i;
        while i < b.len() && b[i] != b'{' && b[i] != b';' && b[i] != b'}' {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        if b[i] != b'{' {
            i += 1;
            continue;
        }
        let selector = css[start..i].trim();
        // Find the matching close brace.
        let body_start = i + 1;
        let mut open = 1;
        i += 1;
        while i < b.len() && open > 0 {
            match b[i] {
                b'{' => open += 1,
                b'}' => open -= 1,
                _ => {}
            }
            i += 1;
        }
        // An unclosed block runs to the end; `i` is then past the last byte,
        // which may be inside a multi-byte character.
        let body_end = if open == 0 { i - 1 } else { b.len() };
        let body = &css[body_start..body_end];
        if selector.starts_with('@') {
            if depth < MAX_AT_DEPTH
                && !selector.starts_with("@font-face")
                && !selector.starts_with("@page")
            {
                each_rule(body, depth + 1, f);
            }
            continue;
        }
        f(selector, body, depth == 0);
    }
}

/// `"span.preheader"` or `".preheader"` to `"preheader"`; anything with a
/// combinator, attribute, pseudo-class or second class is not simple.
fn simple_class(sel: &str) -> Option<&str> {
    let dot = sel.find('.')?;
    let (tag, class) = (&sel[..dot], &sel[dot + 1..]);
    let ok_tag = tag.bytes().all(|c| c.is_ascii_alphanumeric());
    let ok_class = !class.is_empty()
        && class
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_');
    (ok_tag && ok_class).then_some(class)
}

fn strip_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(i) = rest.find("/*") {
        out.push_str(&rest[..i]);
        match rest[i + 2..].find("*/") {
            Some(j) => rest = &rest[i + 2 + j + 2..],
            None => {
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preheader_styles_hide() {
        let s = parse_inline(
            "display:none;font-size:1px;color:#fff;line-height:1px;max-height:0px;max-width:0px;opacity:0;overflow:hidden;mso-hide:all",
        );
        assert!(s.hides());
        assert!(parse_inline("max-height:0; overflow:hidden").hides());
        assert!(!parse_inline("max-height:0").hides());
        assert!(!parse_inline("mso-hide:all").hides());
        assert!(parse_inline("DISPLAY: NONE !important").hides());
    }

    #[test]
    fn font_size_zero_and_reset() {
        assert_eq!(parse_inline("font-size:0").font_size, FontSize::Zero);
        assert_eq!(parse_inline("font-size:0px").font_size, FontSize::Zero);
        assert_eq!(parse_inline("font-size:1px").font_size, FontSize::Zero);
        assert_eq!(parse_inline("font-size:14px").font_size, FontSize::Readable);
        assert_eq!(parse_inline("font-size:120%").font_size, FontSize::Inherit);
        assert_eq!(parse_inline("font: bold 13px/20px Arial").font_size, FontSize::Readable);
    }

    #[test]
    fn margins() {
        assert!(parse_inline("margin:0").margin_zero);
        assert!(parse_inline("margin: 0cm 0cm 0pt").margin_zero);
        assert!(!parse_inline("margin: 0 0 16px").margin_zero);
        assert!(parse_inline("margin-top:0;margin-bottom:0px").margin_zero);
    }

    #[test]
    fn classes_from_style_sheet() {
        let css = r"
            /* base */
            .preheader { display: none !important; visibility: hidden; }
            span.hide, .x .y { display:none }
            .shown { color: red }
            @media only screen and (max-width: 600px) { .mobile { display: none } }
            @import url(foo.css);
        ";
        let c = sheet(css).hidden;
        assert!(c.contains("preheader"));
        assert!(c.contains("hide"));
        assert!(!c.contains("shown"));
        assert!(!c.contains("mobile"));
        assert!(!c.contains("y"));
    }

    #[test]
    fn readable_font_classes() {
        let css = ".a{font-size:0} .footer .socials{font-size:12px !important} @media (max-width:600px){ td.big:hover { font: 14px Arial } } p { font-size: 16px }";
        let r = sheet(css).readable;
        assert!(r.contains("socials"));
        assert!(r.contains("big"));
        assert!(!r.contains("a"));
        assert!(!r.contains("footer"));
    }

    #[test]
    fn hostile_sheets() {
        // Unclosed block ending in a multi-byte character.
        assert!(sheet(".a{color:é").hidden.is_empty());
        // Deep at-rule nesting: bounded depth, linear time.
        let deep = "@media x{".repeat(400_000) + ".h{display:none}";
        let t = std::time::Instant::now();
        assert!(sheet(&deep).hidden.is_empty());
        assert!(t.elapsed() < std::time::Duration::from_secs(2));
        // Rules nested within the limit still count.
        assert!(sheet("@media a{@supports b{.r{font-size:12px}}}").readable.contains("r"));
    }

    #[test]
    fn numbers() {
        assert_eq!(leading_number("600"), Some(600.0));
        assert_eq!(leading_number(" 1px"), Some(1.0));
        assert_eq!(leading_number("100%"), None);
        assert_eq!(leading_number("auto"), None);
    }
}
