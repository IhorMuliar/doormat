//! The full-text tokenizer's rules, in Rust: which characters make tokens
//! and how they fold, exactly as the index's `unicode61 remove_diacritics 2
//! separators 'ʼ'` does it (see `schema::TOKENIZE`), so that highlights
//! land where the index matched.
//!
//! FTS5's tokenizer, for each character outside ASCII:
//!
//! - a token character (its general category is `L*`, `N*` or `Co`, minus
//!   the extra separators) starts or continues a token;
//! - one of 25 combining diacritics (U+0300 to U+0331) continues a token
//!   but never starts one, and is dropped;
//! - anything else ends the token.
//!
//! Inside a token each character is folded: lower case (SQLite's own
//! table, which is older than Rust's and differs for some scripts), then
//! Latin letters with diacritics to their ASCII letter. ASCII letters and
//! digits are the only ASCII token characters.
//!
//! The exceptions to "Rust's general categories, then identity" are
//! generated from the bundled SQLite (`fold_table.rs`), and a test compares
//! every code point with SQLite itself, so a SQLite or Unicode upgrade that
//! changes a rule fails the build's tests instead of misplacing marks.

#[path = "fold_table.rs"]
mod table;

/// A character that makes (starts or continues) a token.
pub(crate) fn is_token_char(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_alphanumeric();
    }
    let by_category = {
        use icu_properties::CodePointMapData;
        use icu_properties::props::{GeneralCategory, GeneralCategoryGroup};
        let gc = CodePointMapData::<GeneralCategory>::new().get(c);
        (GeneralCategoryGroup::Letter.contains(gc)
            || GeneralCategoryGroup::Number.contains(gc)
            || GeneralCategoryGroup::PrivateUse.contains(gc))
            && !crate::schema::SEPARATORS.contains(c)
    };
    by_category != in_ranges(table::TOKEN_FLIPS, c as u32)
}

/// Whether `x` is in one of `ranges` (inclusive, sorted, disjoint).
fn in_ranges(ranges: &[(u32, u32)], x: u32) -> bool {
    let i = ranges.partition_point(|&(start, _)| start <= x);
    i > 0 && x <= ranges[i - 1].1
}

/// A combining diacritic that continues a token without starting one.
fn is_diacritic(c: char) -> bool {
    table::DIACRITICS.binary_search(&(c as u32)).is_ok()
}

/// What a token character becomes in the index: `None` when it is dropped
/// (a combining diacritic).
fn fold(c: char) -> Option<char> {
    if c.is_ascii() {
        return Some(c.to_ascii_lowercase());
    }
    match table::FOLDS.binary_search_by_key(&(c as u32), |&(from, _)| from) {
        Ok(i) => match table::FOLDS[i].1 {
            0 => None,
            to => char::from_u32(to),
        },
        Err(_) => Some(c),
    }
}

/// One token of a text: where it is, and what the index holds for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Token {
    /// Byte range in the text.
    pub start: usize,
    pub end: usize,
    /// The folded characters.
    pub folded: Vec<char>,
    /// For each folded character, the byte offset in the text just after
    /// it (and after any dropped diacritics that follow it), so a prefix of
    /// the folded token maps back to a range of the text.
    pub ends: Vec<usize>,
}

/// The tokens of `text`, as the index's tokenizer splits and folds them.
pub(crate) fn tokens(text: &str) -> Vec<Token> {
    let mut out: Vec<Token> = Vec::new();
    let mut current: Option<Token> = None;
    for (at, c) in text.char_indices() {
        let next = at + c.len_utf8();
        let starts = is_token_char(c);
        if current.is_none() && !starts {
            continue;
        }
        if !starts && !is_diacritic(c) {
            out.extend(current.take());
            continue;
        }
        let t = current.get_or_insert_with(|| Token { start: at, end: at, folded: Vec::new(), ends: Vec::new() });
        t.end = next;
        match fold(c) {
            Some(f) => {
                t.folded.push(f);
                t.ends.push(next);
            }
            // A dropped character belongs to the one before it.
            None => {
                if let Some(last) = t.ends.last_mut() {
                    *last = next;
                }
            }
        }
    }
    out.extend(current);
    // A token whose every character was dropped is no token to the index.
    out.retain(|t| !t.folded.is_empty());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    /// What SQLite's tokenizer does with each probed code point: whether it
    /// is a token character, whether it continues a token, and its fold.
    struct Probe {
        token: bool,
        continues: bool,
        /// The folded text inside `q…q` (empty when dropped).
        folded: String,
    }

    /// Runs the index's tokenizer over every code point in `range`.
    fn probe(range: std::ops::RangeInclusive<u32>) -> Vec<(char, Probe)> {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(&format!(
            "CREATE VIRTUAL TABLE t USING fts5(a, b, tokenize = \"{}\");
             CREATE VIRTUAL TABLE v USING fts5vocab(t, instance);",
            crate::schema::TOKENIZE
        ))
        .unwrap();
        let chars: Vec<char> = range.filter_map(char::from_u32).collect();
        c.execute_batch("BEGIN").unwrap();
        {
            let mut st = c.prepare("INSERT INTO t (rowid, a, b) VALUES (?1, ?2, ?3)").unwrap();
            for ch in &chars {
                st.execute(rusqlite::params![*ch as u32, format!("q{ch}q"), ch.to_string()]).unwrap();
            }
        }
        c.execute_batch("COMMIT").unwrap();
        let mut terms: std::collections::HashMap<u32, (Vec<String>, Vec<String>)> = Default::default();
        let mut st = c.prepare("SELECT doc, col, term FROM v ORDER BY doc, col, offset").unwrap();
        let rows = st
            .query_map([], |r| Ok((r.get::<_, u32>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))
            .unwrap();
        for row in rows {
            let (doc, col, term) = row.unwrap();
            let e = terms.entry(doc).or_default();
            if col == "a" { e.0.push(term) } else { e.1.push(term) }
        }
        chars
            .into_iter()
            .map(|ch| {
                let (a, b) = terms.remove(&(ch as u32)).unwrap_or_default();
                let continues = a.len() == 1;
                let folded = if continues { a[0][1..a[0].len() - 1].to_owned() } else { String::new() };
                (ch, Probe { token: !b.is_empty(), continues, folded })
            })
            .collect()
    }

    fn mine(ch: char) -> Probe {
        let token = is_token_char(ch);
        let continues = token || is_diacritic(ch);
        let folded = if continues { fold(ch).map(String::from).unwrap_or_default() } else { String::new() };
        Probe { token, continues, folded }
    }

    fn compare(range: std::ops::RangeInclusive<u32>) {
        let mut wrong = Vec::new();
        for (ch, theirs) in probe(range) {
            let ours = mine(ch);
            if (ours.token, ours.continues, &ours.folded) != (theirs.token, theirs.continues, &theirs.folded) {
                wrong.push(format!(
                    "U+{:04X}: sqlite {}/{}/{:?}, ours {}/{}/{:?}",
                    ch as u32, theirs.token, theirs.continues, theirs.folded, ours.token, ours.continues, ours.folded
                ));
            }
        }
        assert!(wrong.is_empty(), "{} code points differ from SQLite:\n{}", wrong.len(), wrong[..wrong.len().min(40)].join("\n"));
    }

    /// Every code point of the Basic Multilingual Plane (every script the
    /// owner writes in, and most others) tokenizes and folds as in SQLite.
    #[test]
    fn every_bmp_code_point_folds_as_sqlite_does() {
        compare(0..=0xFFFF);
    }

    /// The other planes too (emoji, historic scripts, CJK extensions).
    /// Slow in a debug build.
    #[test]
    #[ignore]
    fn every_code_point_folds_as_sqlite_does() {
        compare(0x10000..=0x10FFFF);
    }

    /// Writes `fold_table.rs` from the bundled SQLite:
    /// `FOLD_TABLE_OUT=src/fold_table.rs cargo test -p doormat-store --lib generate_fold_table -- --ignored`.
    #[test]
    #[ignore]
    fn generate_fold_table() {
        let Ok(path) = std::env::var("FOLD_TABLE_OUT") else { return };
        let mut folds = Vec::new();
        let mut flips = Vec::new();
        let mut diacritics = Vec::new();
        for (ch, p) in probe(0x80..=0x10FFFF) {
            let by_category = {
                use icu_properties::CodePointMapData;
                use icu_properties::props::{GeneralCategory, GeneralCategoryGroup};
                let gc = CodePointMapData::<GeneralCategory>::new().get(ch);
                (GeneralCategoryGroup::Letter.contains(gc)
                    || GeneralCategoryGroup::Number.contains(gc)
                    || GeneralCategoryGroup::PrivateUse.contains(gc))
                    && !crate::schema::SEPARATORS.contains(ch)
            };
            if p.token != by_category {
                flips.push(ch as u32);
            }
            if p.continues && !p.token {
                diacritics.push(ch as u32);
            }
            if p.continues {
                let mut f = p.folded.chars();
                let to = match (f.next(), f.next()) {
                    (None, _) => 0,
                    (Some(x), None) => x as u32,
                    _ => panic!("U+{:04X} folds to more than one character", ch as u32),
                };
                if to != ch as u32 {
                    folds.push((ch as u32, to));
                }
            }
        }
        let mut s = String::from(
            "//! Generated by `fold::tests::generate_fold_table` from the bundled SQLite's\n\
             //! FTS5 `unicode61 remove_diacritics 2 separators 'ʼ'` tokenizer. Do not edit.\n\n\
             /// Code points (from U+0080) whose token-character status differs from\n\
             /// \"general category L*, N* or Co, minus the extra separators\" (SQLite's\n\
             /// tables are older: it counts code points unassigned then as letters).\n\
             /// Inclusive ranges, sorted.\n\
             pub(super) const TOKEN_FLIPS: &[(u32, u32)] = &[\n",
        );
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        for c in flips {
            match ranges.last_mut() {
                Some(last) if last.1 + 1 == c => last.1 = c,
                _ => ranges.push((c, c)),
            }
        }
        for chunk in ranges.chunks(6) {
            s.push_str("    ");
            s.push_str(&chunk.iter().map(|(a, b)| format!("(0x{a:04X}, 0x{b:04X}),")).collect::<Vec<_>>().join(" "));
            s.push('\n');
        }
        s.push_str("];\n\n/// Combining diacritics that continue a token (and are dropped) but\n/// never start one.\npub(super) const DIACRITICS: &[u32] = &[\n");
        for chunk in diacritics.chunks(10) {
            s.push_str("    ");
            s.push_str(&chunk.iter().map(|c| format!("0x{c:04X},")).collect::<Vec<_>>().join(" "));
            s.push('\n');
        }
        s.push_str("];\n\n/// Every token character (from U+0080) that folds to something else: `(from,\n/// to)`, `to` = 0 when it is dropped. Sorted by `from`.\npub(super) const FOLDS: &[(u32, u32)] = &[\n");
        for chunk in folds.chunks(6) {
            s.push_str("    ");
            s.push_str(&chunk.iter().map(|(a, b)| format!("(0x{a:04X}, 0x{b:04X}),")).collect::<Vec<_>>().join(" "));
            s.push('\n');
        }
        s.push_str("];\n");
        std::fs::write(path, s).unwrap();
    }

    #[test]
    fn tokens_map_folded_prefixes_back_to_the_text() {
        let t = tokens("Café cafe\u{301}s, ŠIAULIAI пʼять");
        let words: Vec<String> = t.iter().map(|t| t.folded.iter().collect()).collect();
        assert_eq!(words, ["cafe", "cafes", "siauliai", "п", "ять"]);
        // The decomposed accent belongs to the `e` before it.
        let cafes = &t[1];
        assert_eq!(&"Café cafe\u{301}s"[cafes.start..cafes.ends[3]], "cafe\u{301}");
    }
}
