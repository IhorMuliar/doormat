//! FTS5 layout experiments: FTS-only files built from the same corpus, one
//! per variant, measured for size and query speed.

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::{Connection, params};

use crate::corpus::Corpus;
use crate::{LIMIT, QuerySet, fmt3, mb, percentiles, space};

const TOKENIZE: &str = "unicode61 remove_diacritics 2 separators 'ʼ'";

/// How rows are keyed and results ordered.
#[derive(Clone, Copy, PartialEq)]
enum Order {
    /// rowid = received_at << shift | n; `ORDER BY rowid DESC LIMIT n`.
    /// `sorted`: each 1,000-row transaction is written in ascending rowid
    /// order (FTS5 flushes its pending index whenever a rowid is not larger
    /// than the previous one, and a newest-first sync is all descending).
    TimeKey { shift: u32, sorted: bool },
    /// rowid = insertion order; join the documents and `ORDER BY received_at DESC`.
    SortByDate,
}

struct Variant {
    name: &'static str,
    options: &'static str,
    external: bool,
    order: Order,
    page_size: Option<u32>,
}

const fn v(name: &'static str, options: &'static str) -> Variant {
    Variant { name, options, external: false, order: Order::TimeKey { shift: 16, sorted: true }, page_size: None }
}

fn variants() -> Vec<Variant> {
    vec![
        v("regular (stores a copy of the text)", ""),
        Variant { external: true, ..v("external content", "content='content', content_rowid='id'") },
        v("contentless", "content=''"),
        v("contentless-delete", "content='', contentless_delete=1"),
        v("contentless-delete, prefix='2'", "content='', contentless_delete=1, prefix='2'"),
        v("contentless-delete, prefix='2 3'", "content='', contentless_delete=1, prefix='2 3'"),
        v("contentless-delete, prefix='1 2 3'", "content='', contentless_delete=1, prefix='1 2 3'"),
        v("contentless-delete, prefix='2 3 4'", "content='', contentless_delete=1, prefix='2 3 4'"),
        v("contentless-delete, detail=column", "content='', contentless_delete=1, detail=column"),
        v("contentless-delete, detail=none", "content='', contentless_delete=1, detail=none"),
        Variant { page_size: Some(16384), ..v("contentless-delete, prefix='2 3', 16 KB pages", "content='', contentless_delete=1, prefix='2 3'") },
        Variant { order: Order::TimeKey { shift: 16, sorted: false }, ..v("contentless-delete, prefix='2 3', unsorted batches", "content='', contentless_delete=1, prefix='2 3'") },
        Variant { order: Order::TimeKey { shift: 8, sorted: true }, ..v("contentless-delete, prefix='2 3', key shift 8", "content='', contentless_delete=1, prefix='2 3'") },
        Variant { order: Order::SortByDate, ..v("contentless-delete, no prefix, ORDER BY date", "content='', contentless_delete=1") },
        Variant { order: Order::SortByDate, ..v("contentless-delete, prefix='2 3', ORDER BY date", "content='', contentless_delete=1, prefix='2 3'") },
        Variant { order: Order::SortByDate, ..v("contentless-delete, prefix='1 2 3', ORDER BY date", "content='', contentless_delete=1, prefix='1 2 3'") },
    ]
}

/// The five indexed columns, built as the store builds them.
fn columns(m: &doormat_model::FetchedMessage) -> (String, String, String) {
    let addrs = |list: &[doormat_model::Address]| {
        let mut s = String::new();
        for a in list {
            if let Some(n) = &a.name {
                s.push_str(n);
                s.push(' ');
            }
            s.push_str(&a.email);
            s.push(' ');
        }
        s
    };
    let sender = addrs(&m.from);
    let mut recipients = addrs(&m.to);
    recipients.push_str(&addrs(&m.cc));
    if let Some(d) = &m.delivered_to {
        recipients.push_str(d);
    }
    let files: Vec<&str> = m.attachments.iter().filter(|a| !a.inline).filter_map(|a| a.name.as_deref()).collect();
    (sender, recipients, files.join(" "))
}

struct Measured {
    name: &'static str,
    build: Duration,
    fts_bytes: u64,
    content_bytes: u64,
    file_bytes: u64,
    latency: Vec<(f64, f64, f64)>,
}

/// Runs the variants whose positions are in `only` (all when empty).
pub fn run(corpus: &Corpus, sets: &[QuerySet], dir: &Path, n: usize, only: &[usize]) {
    let plan = corpus.plan(n);
    let mut results = Vec::new();
    for (index, variant) in variants().into_iter().enumerate() {
        if !only.is_empty() && !only.contains(&index) {
            continue;
        }
        eprintln!("experiment {n}: {}", variant.name);
        let path = dir.join(format!("exp-{n}.db"));
        for ext in ["db", "db-wal", "db-shm"] {
            let _ = std::fs::remove_file(path.with_extension(ext));
        }
        let conn = Connection::open(&path).expect("open");
        if let Some(p) = variant.page_size {
            conn.execute_batch(&format!("PRAGMA page_size = {p};")).expect("page size");
        }
        conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(())).expect("wal");
        conn.execute_batch("PRAGMA synchronous = NORMAL;").expect("sync");
        conn.execute_batch(
            "CREATE TABLE docs (id INTEGER PRIMARY KEY, received_at INTEGER NOT NULL);
             CREATE INDEX docs_received ON docs(received_at);
             CREATE TABLE content (id INTEGER PRIMARY KEY, subject, sender, recipients, body, attachments);",
        )
        .expect("tables");
        let options = if variant.options.is_empty() { String::new() } else { format!(", {}", variant.options) };
        conn.execute_batch(&format!(
            "CREATE VIRTUAL TABLE fts USING fts5(subject, sender, recipients, body, attachments{options}, tokenize = \"{TOKENIZE}\");"
        ))
        .expect("fts");

        let mut seconds: HashMap<i64, i64> = HashMap::new();
        let mut spent = Duration::ZERO;
        for (seq, chunk) in plan.chunks(1000).enumerate() {
            let mut rows: Vec<_> = chunk
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let (m, body) = corpus.message(*s);
                    let id = match variant.order {
                        Order::TimeKey { shift, .. } => {
                            let k = seconds.entry(m.received_at).or_insert(0);
                            *k += 1;
                            assert!(*k <= 1 << shift, "second full");
                            (m.received_at << shift) | (*k - 1)
                        }
                        Order::SortByDate => (seq * 1000 + i + 1) as i64,
                    };
                    (id, m, body)
                })
                .collect();
            if let Order::TimeKey { sorted: true, .. } = variant.order {
                rows.sort_by_key(|r| r.0);
            }
            let t = Instant::now();
            conn.execute_batch("BEGIN").expect("begin");
            for (id, m, body) in &rows {
                let id = *id;
                let (sender, recipients, files) = columns(m);
                conn.prepare_cached("INSERT INTO docs (id, received_at) VALUES (?1, ?2)")
                    .expect("prep")
                    .execute(params![id, m.received_at])
                    .expect("doc");
                if variant.external {
                    conn.prepare_cached("INSERT INTO content VALUES (?1, ?2, ?3, ?4, ?5, ?6)")
                        .expect("prep")
                        .execute(params![id, m.subject, sender, recipients, body, files])
                        .expect("content");
                }
                conn.prepare_cached("INSERT INTO fts (rowid, subject, sender, recipients, body, attachments) VALUES (?1, ?2, ?3, ?4, ?5, ?6)")
                    .expect("prep")
                    .execute(params![id, m.subject, sender, recipients, body, files])
                    .expect("fts row");
            }
            conn.execute_batch("COMMIT").expect("commit");
            spent += t.elapsed();
        }
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())).expect("checkpoint");
        let sp = space(&conn);
        let fts_bytes = sp.iter().filter(|(k, _)| k.starts_with("fts")).map(|(_, v)| v).sum();
        let content_bytes = sp.iter().filter(|(k, _)| k == "content").map(|(_, v)| v).sum();
        let file_bytes = std::fs::metadata(&path).expect("size").len();

        let sql = match variant.order {
            Order::TimeKey { .. } => "SELECT rowid FROM fts WHERE fts MATCH ?1 ORDER BY rowid DESC LIMIT ?2",
            Order::SortByDate => {
                "SELECT d.id FROM fts JOIN docs d ON d.id = fts.rowid WHERE fts MATCH ?1 ORDER BY d.received_at DESC LIMIT ?2"
            }
        };
        let mut latency = Vec::new();
        for set in sets {
            let queries: Vec<String> = set.queries.iter().map(|q| doormat_store::fts_query(q).expect("query")).collect();
            let run = |q: &str| -> Vec<i64> {
                conn.prepare_cached(sql)
                    .expect("prep")
                    .query_map(params![q, LIMIT as i64], |r| r.get(0))
                    .expect("query")
                    .collect::<rusqlite::Result<_>>()
                    .expect("rows")
            };
            for q in &queries {
                run(q);
            }
            let mut samples = Vec::new();
            for _ in 0..10 {
                for q in &queries {
                    let t = Instant::now();
                    std::hint::black_box(run(q));
                    samples.push(t.elapsed());
                }
            }
            latency.push(percentiles(&mut samples));
        }
        drop(conn);
        for ext in ["db", "db-wal", "db-shm"] {
            let _ = std::fs::remove_file(path.with_extension(ext));
        }
        results.push(Measured { name: variant.name, build: spent, fts_bytes, content_bytes, file_bytes, latency });
    }

    println!("\n## FTS layout experiments at {n} messages: size\n");
    println!("| Variant | Build | FTS tables | External content table | File |");
    println!("|---|---:|---:|---:|---:|");
    for r in &results {
        println!(
            "| {} | {:.1} s | {} | {} | {} |",
            r.name,
            r.build.as_secs_f64(),
            mb(r.fts_bytes),
            if r.content_bytes > 0 { mb(r.content_bytes) } else { "-".into() },
            mb(r.file_bytes)
        );
    }
    println!("\n## FTS layout experiments at {n} messages: query ms p50 / p95 / p99 (limit {LIMIT})\n");
    print!("| Query |");
    for r in &results {
        print!(" {} |", r.name);
    }
    println!();
    print!("|---|");
    for _ in &results {
        print!("---:|");
    }
    println!();
    for (i, set) in sets.iter().enumerate() {
        print!("| {} |", set.name);
        for r in &results {
            print!(" {} |", fmt3(r.latency[i]));
        }
        println!();
    }
}
