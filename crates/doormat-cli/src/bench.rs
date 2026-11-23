//! The measurement commands: `stats`, `bench`, `export-eval`.

use std::collections::HashSet;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use doormat_core::measure::Term;
use doormat_core::{Doormat, MailList, MemorySecrets, UserAction};

use crate::out::size;
use crate::scratch::Scratch;
use crate::{Fail, Res};

pub fn stats(core: &Doormat) -> Res {
    let scratch = Scratch::new("stats")?;
    let s = core.stats(&scratch.copy())?;
    drop(scratch);
    println!("Messages: {}", s.messages);
    for a in &s.accounts {
        let parts: Vec<String> = a
            .by_location
            .iter()
            .map(|(l, n)| format!("{} {n}", crate::out::location(*l)))
            .collect();
        println!("  {}: {} ({}; flagged {})", crate::out::line(&a.address), a.messages, parts.join(", "), a.flagged);
    }
    println!();
    println!(
        "Database on disk: {} (of which write-ahead log {})",
        size(s.file_bytes),
        size(s.wal_bytes)
    );
    if let Some(b) = &s.breakdown {
        let rows = [
            ("message rows (list columns, indexes, mailbox membership)", b.message_rows),
            ("readable text", b.readable_text),
            ("stored original HTML", b.original_html),
            ("stored original text/plain", b.original_plain),
            ("headers, addresses, links", b.details_other),
            ("search index (both full-text tables)", b.search_index),
            ("attachment metadata", b.attachments),
            ("other tables", b.other),
            ("free pages", b.free),
        ];
        for (name, bytes) in rows {
            println!("  {:<58} {:>10}", name, size(bytes));
        }
        println!("  (text, HTML and plain parts share one table; split by their byte share)");
    }
    println!();
    println!(
        "Stored bodies: readable text {}, original HTML {} ({} messages), original text/plain {}",
        size(s.text_bytes),
        size(s.html_bytes),
        s.messages_with_html,
        size(s.plain_bytes)
    );
    let per = |bytes: u64| {
        if s.messages == 0 { "-".to_owned() } else { size(bytes / s.messages) }
    };
    println!(
        "Compacted copy: {} with originals ({} per message), {} without ({} per message)",
        size(s.compact_bytes),
        per(s.compact_bytes),
        size(s.compact_without_originals_bytes),
        per(s.compact_without_originals_bytes)
    );
    println!(
        "Attachments (metadata only): {} totalling {}; of those {} inline images totalling {}",
        s.attachments,
        size(s.attachment_bytes),
        s.inline_attachments,
        size(s.inline_attachment_bytes)
    );
    Ok(())
}

/// Latencies of one benchmark row, in milliseconds.
struct Row {
    name: String,
    samples: Vec<f64>,
    note: String,
}

fn pct(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// Search terms worth typing: start with a letter, at least two letters.
fn wordlike(t: &Term) -> bool {
    t.term.chars().next().is_some_and(char::is_alphabetic) && t.term.chars().filter(|c| c.is_alphabetic()).count() >= 2
}

fn prefix(term: &str, n: usize) -> String {
    term.chars().take(n).collect()
}

/// Up to `n` items of `v` spread evenly over it, deterministically.
fn spread<T: Clone>(v: &[T], n: usize) -> Vec<T> {
    if v.len() <= n {
        return v.to_vec();
    }
    (0..n).map(|i| v[i * v.len() / n].clone()).collect()
}

/// The benchmark queries: for each prefix length 1 to 8, prefixes of the
/// most common terms and of rare ones (the least common fifth), plus
/// two-word queries (a common word and a three-letter prefix of another).
/// `vocab` is most common first.
fn queries(vocab: &[Term]) -> Vec<(String, Vec<String>)> {
    const PER_ROW: usize = 10;
    let words: Vec<&Term> = vocab.iter().filter(|t| wordlike(t)).collect();
    let mut rows = Vec::new();
    for len in 1..=8 {
        let mut seen = HashSet::new();
        let common: Vec<String> = words
            .iter()
            .filter(|t| t.term.chars().count() >= len)
            .map(|t| prefix(&t.term, len))
            .filter(|p| seen.insert(p.clone()))
            .take(PER_ROW)
            .collect();
        rows.push((format!("search, common, {len} char"), common));
        // Rare: the least common fifth of the word-like vocabulary.
        let rare_terms: Vec<&Term> = words[words.len() - words.len().div_ceil(5)..]
            .iter()
            .filter(|t| t.term.chars().count() >= len.max(4))
            .copied()
            .collect();
        let mut seen = HashSet::new();
        let rare: Vec<String> = spread(&rare_terms, PER_ROW * 3)
            .into_iter()
            .map(|t| prefix(&t.term, len))
            .filter(|p| seen.insert(p.clone()))
            .take(PER_ROW)
            .collect();
        rows.push((format!("search, rare, {len} char"), rare));
    }
    let common: Vec<&Term> = words.iter().filter(|t| t.term.chars().count() >= 3).take(2 * PER_ROW).copied().collect();
    let pairs: Vec<String> = (0..common.len() / 2)
        .map(|i| format!("{} {}", common[i].term, prefix(&common[common.len() - 1 - i].term, 3)))
        .collect();
    rows.push(("search, two words".into(), pairs));
    rows.retain(|(_, q)| !q.is_empty());
    rows
}

pub fn bench(core: &Doormat, db: &Path, runs: usize) -> Res {
    let total = core.count(MailList::Inbox)?;
    let vocab = core.search_vocabulary()?;
    let mut rows: Vec<Row> = Vec::new();

    for (name, qs) in queries(&vocab) {
        let mut samples = Vec::new();
        let mut hits = 0usize;
        for q in &qs {
            core.search(q, 50, None)?; // warm
            for _ in 0..runs {
                let t = Instant::now();
                hits += core.search(q, 50, None)?.len();
                samples.push(ms(t.elapsed()));
            }
        }
        let shown: Vec<&str> = qs.iter().take(4).map(String::as_str).collect();
        rows.push(Row {
            note: format!(
                "{} queries, e.g. {}; {:.0} rows/query",
                qs.len(),
                shown.join(", "),
                hits as f64 / samples.len().max(1) as f64
            ),
            name,
            samples,
        });
    }

    let mut samples = Vec::new();
    for _ in 0..runs.max(20) {
        let t = Instant::now();
        core.list(MailList::Inbox, 50, None)?;
        samples.push(ms(t.elapsed()));
    }
    rows.push(Row {
        name: "inbox list, 50 rows".into(),
        samples,
        note: format!("inbox holds {total}"),
    });

    rows.push(dismiss_on_copy(core, runs)?);
    rows.extend(cold_start(db, runs.clamp(5, 20))?);

    println!(
        "Store: {} ({} terms in the search index)\n",
        db.display(),
        vocab.len()
    );
    println!("| Measurement | n | p50 ms | p95 ms | p99 ms | max ms | Notes |");
    println!("|---|---:|---:|---:|---:|---:|---|");
    for mut r in rows {
        r.samples.sort_by(f64::total_cmp);
        let s = &r.samples;
        println!(
            "| {} | {} | {:.3} | {:.3} | {:.3} | {:.3} | {} |",
            r.name,
            s.len(),
            pct(s, 50.0),
            pct(s, 95.0),
            pct(s, 99.0),
            s.last().copied().unwrap_or(0.0),
            crate::out::line(&r.note).replace('|', "\\|")
        );
    }
    Ok(())
}

/// Local dismiss latency, measured on a compacted copy of the store so the
/// real data never changes. Each sample is one `apply` (a write transaction
/// with the queue insert, committed to disk).
fn dismiss_on_copy(core: &Doormat, runs: usize) -> Res<Row> {
    let scratch = Scratch::new("bench")?;
    let copy = scratch.copy();
    let result = (|| -> Res<Row> {
        core.snapshot(&copy)?;
        let c = Doormat::open_with_secrets(&copy, Box::new(MemorySecrets::new()))?;
        let n = runs.max(20);
        let inbox: Vec<i64> = c.list(MailList::Inbox, n as u32, None)?.iter().map(|m| m.id).collect();
        // Distinct inbox messages are each dismissed once. Without inbox
        // mail, one message from another list is dismissed and restored in
        // turn (both are the same kind of write).
        let (ids, alternate) = if inbox.is_empty() {
            let other = c
                .list(MailList::Kept, 1, None)?
                .into_iter()
                .chain(c.list(MailList::Junk, 1, None)?)
                .next();
            match other {
                Some(m) => (vec![m.id; n], true),
                None => {
                    return Ok(Row {
                        name: "dismiss (local)".into(),
                        samples: Vec::new(),
                        note: "no message to dismiss".into(),
                    });
                }
            }
        } else {
            (inbox, false)
        };
        let mut note = "on a copy; real data untouched".to_owned();
        if alternate {
            note.push_str("; inbox empty, one message dismissed and restored in turn");
        }
        let mut samples = Vec::new();
        for (i, id) in ids.iter().enumerate() {
            let action = if alternate && i % 2 == 1 { UserAction::Restore } else { UserAction::Dismiss };
            let t = Instant::now();
            c.apply(*id, action)?;
            samples.push(ms(t.elapsed()));
        }
        Ok(Row {
            name: "dismiss (local)".into(),
            samples,
            note,
        })
    })();
    drop(scratch);
    result
}

/// Cold start in a fresh process each time: `doormat bench-cold` opens the
/// store and reads the first inbox page. Two numbers per run: the whole
/// process as the shell sees it (exec, dynamic loading, exit included) and
/// the part from `main` to the first page. The file system cache is warm
/// after the first run.
fn cold_start(db: &Path, runs: usize) -> Res<Vec<Row>> {
    let exe = std::env::current_exe()?;
    let mut wall = Vec::new();
    let mut inner = Vec::new();
    for _ in 0..runs {
        let t = Instant::now();
        let out = Command::new(&exe)
            .arg("--db")
            .arg(db)
            .arg("bench-cold")
            .stdin(Stdio::null())
            .stderr(Stdio::inherit())
            .output()?;
        wall.push(ms(t.elapsed()));
        if !out.status.success() {
            return Err(Fail::from("the cold-start child failed"));
        }
        let micros: f64 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap_or(0.0);
        inner.push(micros / 1000.0);
    }
    Ok(vec![
        Row {
            name: "cold start, whole process".into(),
            samples: wall,
            note: "fresh process: exec, open, first inbox page, exit".into(),
        },
        Row {
            name: "cold start, open + first list".into(),
            samples: inner,
            note: "measured inside the fresh process from main".into(),
        },
    ])
}

/// Every message's stored originals as JSON Lines in the schema
/// `crates/doormat-text/examples/eval.rs` reads: `id`, `subject`, `from`,
/// `text_plain`, `html`, and `source` (the account) for grouping.
pub fn export_eval(core: &Doormat, path: &Path) -> Res {
    let file = std::fs::File::create(path)?;
    let mut w = BufWriter::new(file);
    let (mut n, mut bare) = (0u64, 0u64);
    core.for_each_original(|m| {
        let from = match (&m.sender_name, &m.sender_email) {
            (Some(name), Some(email)) => format!("{name} <{email}>"),
            (None, Some(email)) => email.clone(),
            (Some(name), None) => name.clone(),
            (None, None) => String::new(),
        };
        if m.html.is_none() && m.text_plain.is_none() {
            bare += 1;
        }
        let line = serde_json::json!({
            "id": m.id.to_string(),
            "subject": m.subject,
            "from": from,
            "text_plain": m.text_plain,
            "html": m.html,
            "source": m.account,
        });
        serde_json::to_writer(&mut w, &line).map_err(|e| doormat_core::CoreError::Invalid(e.to_string()))?;
        w.write_all(b"\n").map_err(|e| doormat_core::CoreError::Invalid(e.to_string()))?;
        n += 1;
        Ok(())
    })?;
    w.flush()?;
    println!("wrote {n} messages to {}", path.display());
    if bare > 0 {
        println!("{bare} of them have no stored originals (synced with keep_original_bodies off, or empty)");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_use_nearest_rank() {
        let v: Vec<f64> = (1..=100).map(f64::from).collect();
        assert_eq!(pct(&v, 50.0), 50.0);
        assert_eq!(pct(&v, 99.0), 99.0);
        assert_eq!(pct(&[3.0], 95.0), 3.0);
    }

    #[test]
    fn queries_cover_every_prefix_length_and_pairs() {
        let vocab: Vec<Term> = ["delivery", "order", "parcel", "tracking", "invoice", "x1", "zebrafish", "quokkas"]
            .iter()
            .enumerate()
            .map(|(i, t)| Term { term: (*t).into(), messages: if i < 5 { 100 - i as u64 } else { 1 } })
            .collect();
        let q = queries(&vocab);
        assert!(q.iter().any(|(n, v)| n == "search, common, 1 char" && v.contains(&"d".to_owned())));
        assert!(q.iter().any(|(n, v)| n == "search, rare, 8 char" && v.contains(&"zebrafis".to_owned())));
        assert!(q.iter().any(|(n, v)| n == "search, two words" && !v.is_empty()));
        assert!(!q.iter().flat_map(|(_, v)| v).any(|s| s.starts_with('x')), "x1 is not word-like");
    }
}
