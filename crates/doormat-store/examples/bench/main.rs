//! Measures the store on a synthetic corpus and prints markdown tables.
//!
//! ```text
//! CARGO_TARGET_DIR=target/store cargo run --release -p doormat-store --example bench -- \
//!     [--sizes 5000,50000,250000] [--experiments 50000,250000] [--html 50000] [--dir PATH]
//!     [--variants 0,3,5]   (experiment variants by position; all by default)
//! ```
//!
//! Sections: the real store at each size (insert rate, file size with the
//! FTS share, search, a whole search keystroke as the window makes it, list,
//! board, arrival addresses, dismiss and cold-start latency, pragmas), then
//! FTS layout experiments on FTS-only files built from the same corpus.

mod corpus;
mod experiments;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use corpus::{ACCOUNTS, Corpus};
use doormat_model::Action;
use doormat_model::AccountKind;
use doormat_store::{Body, ListKind, MessageId, SearchOptions, Store};

pub const SEED: u64 = 0x00d0_0a11;
const BATCH: usize = 1000;
pub const LIMIT: usize = 50;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--cold") {
        cold_child(Path::new(&args[2]));
        return;
    }
    let mut sizes = vec![5_000, 50_000, 250_000];
    let mut exp_sizes = vec![50_000];
    let mut html_sizes = vec![50_000];
    let mut dir = PathBuf::from("target/store/bench-data");
    let mut only = Vec::new();
    let mut i = 1;
    while i < args.len() {
        let list = |s: &str| -> Vec<usize> {
            s.split(',').filter(|x| !x.is_empty()).map(|x| x.parse().expect("number")).collect()
        };
        match args[i].as_str() {
            "--sizes" => sizes = list(&args[i + 1]),
            "--experiments" => exp_sizes = list(&args[i + 1]),
            "--html" => html_sizes = list(&args[i + 1]),
            "--dir" => dir = PathBuf::from(&args[i + 1]),
            "--variants" => only = list(&args[i + 1]),
            other => panic!("unknown argument {other}"),
        }
        i += 2;
    }
    std::fs::create_dir_all(&dir).expect("bench dir");

    let t = Instant::now();
    let corpus = Corpus::new(SEED);
    eprintln!("vocabulary built in {:?}", t.elapsed());
    let sets = query_sets(&corpus);

    let mut results = Vec::new();
    for &n in &sizes {
        results.push(bench_store(&corpus, &sets, &dir, n, false));
    }
    print_store_tables(&results, &sets);

    if !html_sizes.is_empty() {
        println!("\n## Storing the original HTML (synthetic template, an assumption)\n");
        println!("| Messages | DB without HTML | DB with HTML | HTML adds per message |");
        println!("|---:|---:|---:|---:|");
        for &n in &html_sizes {
            let without = results
                .iter()
                .find(|r| r.n == n)
                .map(|r| r.file_bytes)
                .unwrap_or_else(|| bench_store(&corpus, &sets, &dir, n, false).file_bytes);
            let with = bench_store(&corpus, &sets, &dir, n, true).file_bytes;
            println!(
                "| {n} | {} | {} | {:.1} KB |",
                mb(without),
                mb(with),
                (with as f64 - without as f64) / n as f64 / 1024.0
            );
        }
    }

    if let Some(largest) = results.iter().max_by_key(|r| r.n) {
        pragma_table(&largest.path, &sets);
        order_index_table(&largest.path, &sets);
    }
    for r in &results {
        let _ = std::fs::remove_file(&r.path);
        let _ = std::fs::remove_file(r.path.with_extension("db-wal"));
        let _ = std::fs::remove_file(r.path.with_extension("db-shm"));
    }

    for &n in &exp_sizes {
        experiments::run(&corpus, &sets, &dir, n, &only);
    }
}

/// A named group of queries measured together.
pub struct QuerySet {
    pub name: String,
    pub queries: Vec<String>,
}

/// Prefixes of `len` characters taken from words at or after `rank`, mixed
/// across the three languages.
fn prefixes(c: &Corpus, len: usize, rank: usize, n: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let vocabs = [&c.en, &c.uk, &c.lt];
    let mut r = rank;
    while out.len() < n && r < rank + 5000 {
        for v in vocabs {
            let w = &v.words[r];
            if w.chars().count() >= len && !w.contains('\'') {
                let p: String = w.chars().take(len).collect();
                if !out.contains(&p) && out.len() < n {
                    out.push(p);
                }
            }
        }
        r += 1;
    }
    out
}

fn query_sets(c: &Corpus) -> Vec<QuerySet> {
    let mut sets = Vec::new();
    for len in [1, 2, 3, 4, 6, 8] {
        sets.push(QuerySet { name: format!("common, {len} ch"), queries: prefixes(c, len, 0, 9) });
    }
    for len in [1, 2, 3, 4, 6, 8] {
        sets.push(QuerySet { name: format!("rare, {len} ch"), queries: prefixes(c, len, 20_000, 9) });
    }
    let common4 = prefixes(c, 4, 0, 10);
    let common3 = prefixes(c, 3, 0, 10);
    let rare5 = prefixes(c, 5, 20_000, 10);
    let rare_b = prefixes(c, 5, 25_000, 10);
    sets.push(QuerySet {
        name: "two terms, common+common".into(),
        queries: (0..9).map(|i| format!("{} {}", common4[i], common4[(i + 1) % 10])).collect(),
    });
    sets.push(QuerySet {
        name: "two terms, common+rare".into(),
        queries: (0..9).map(|i| format!("{} {}", common3[i], rare5[i])).collect(),
    });
    sets.push(QuerySet {
        name: "two terms, rare+rare".into(),
        queries: (0..9).map(|i| format!("{} {}", rare5[i], rare_b[i])).collect(),
    });
    sets
}

/// p50, p95 and p99 of `samples`, in milliseconds.
pub fn percentiles(samples: &mut [Duration]) -> (f64, f64, f64) {
    samples.sort_unstable();
    let at = |q: f64| {
        let i = ((samples.len() as f64 - 1.0) * q).round() as usize;
        samples[i].as_secs_f64() * 1000.0
    };
    (at(0.50), at(0.95), at(0.99))
}

pub fn fmt3((a, b, c): (f64, f64, f64)) -> String {
    format!("{} / {} / {}", ms(a), ms(b), ms(c))
}

pub fn ms(v: f64) -> String {
    if v < 1.0 { format!("{v:.3}") } else if v < 10.0 { format!("{v:.2}") } else { format!("{v:.1}") }
}

pub fn mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_048_576.0)
}

/// Bytes per object as dbstat reports them, grouped by what they belong to.
pub fn space(conn: &rusqlite::Connection) -> Vec<(String, u64)> {
    let mut stmt = conn
        .prepare(
            "SELECT coalesce(s.tbl_name, d.name), sum(d.pgsize) FROM dbstat d
             LEFT JOIN sqlite_schema s ON s.name = d.name GROUP BY 1",
        )
        .expect("dbstat");
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64)))
        .expect("dbstat rows");
    rows.map(|r| r.expect("row")).collect()
}

struct StoreResult {
    n: usize,
    path: PathBuf,
    insert_rate: f64,
    text_bytes: u64,
    file_bytes: u64,
    space: Vec<(String, u64)>,
    search: Vec<((f64, f64, f64), f64)>,
    /// What one keystroke in the search field costs (see `keystroke`), and
    /// its parts: the filtered page, the hit lines, the sender counts.
    keystroke: Vec<[(f64, f64, f64); 4]>,
    /// The From picker's arrival addresses, and the board.
    arrivals: (f64, f64, f64),
    board: (f64, f64, f64),
    list: (f64, f64, f64),
    dismiss: (f64, f64, f64),
    cold_inner: (f64, f64, f64),
    cold_process: (f64, f64, f64),
}

fn bench_store(corpus: &Corpus, sets: &[QuerySet], dir: &Path, n: usize, html: bool) -> StoreResult {
    let path = dir.join(format!("store-{n}{}.db", if html { "-html" } else { "" }));
    for ext in ["db", "db-wal", "db-shm"] {
        let _ = std::fs::remove_file(path.with_extension(ext));
    }
    let mut store = Store::open(&path).expect("open");
    let mut accounts = Vec::new();
    for a in 0..ACCOUNTS {
        let kind = [AccountKind::Jmap, AccountKind::Gmail, AccountKind::Gmail, AccountKind::Graph][a];
        let id = store.add_account(kind, &format!("owner{a}@example.com"), None).expect("account");
        store.set_mailboxes(id, &corpus::mailboxes()).expect("mailboxes");
        accounts.push(id);
    }

    eprintln!("store {n}{}: inserting", if html { " (html)" } else { "" });
    let plan = corpus.plan(n);
    let mut spent = Duration::ZERO;
    let mut text_bytes = 0u64;
    for chunk in plan.chunks(BATCH) {
        // A batch per account run, as a sync would commit.
        let mut start = 0;
        while start < chunk.len() {
            let account = chunk[start].account;
            let end = chunk[start..].iter().position(|s| s.account != account).map_or(chunk.len(), |p| start + p);
            let messages: Vec<_> = chunk[start..end]
                .iter()
                .map(|s| {
                    let (m, text) = corpus.message(*s);
                    let h = html.then(|| corpus::html_for(&text));
                    (m, text, h)
                })
                .collect();
            let t = Instant::now();
            let mut batch = store.begin_sync(accounts[account]).expect("batch");
            for (m, text, h) in &messages {
                batch.upsert(m, &Body { html: h.as_deref(), ..Body::text(text) }).expect("upsert");
            }
            batch.commit().expect("commit");
            spent += t.elapsed();
            text_bytes += messages.iter().map(|(_, t, _)| t.len() as u64).sum::<u64>();
            start = end;
        }
    }
    let insert_rate = n as f64 / spent.as_secs_f64();
    store
        .connection()
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .expect("checkpoint");
    let file_bytes = std::fs::metadata(&path).expect("size").len();
    let space = space(store.connection());
    eprintln!("store {n}: {:.0} msg/s, {}", insert_rate, mb(file_bytes));
    if html {
        drop(store);
        for ext in ["db", "db-wal", "db-shm"] {
            let _ = std::fs::remove_file(path.with_extension(ext));
        }
        return StoreResult {
            n,
            path,
            insert_rate,
            text_bytes,
            file_bytes,
            space,
            search: Vec::new(),
            keystroke: Vec::new(),
            arrivals: (0.0, 0.0, 0.0),
            board: (0.0, 0.0, 0.0),
            list: (0.0, 0.0, 0.0),
            dismiss: (0.0, 0.0, 0.0),
            cold_inner: (0.0, 0.0, 0.0),
            cold_process: (0.0, 0.0, 0.0),
        };
    }

    // Search.
    let mut search = Vec::new();
    for set in sets {
        let mut samples = Vec::new();
        for q in &set.queries {
            store.search(q, LIMIT, None).expect("warm");
        }
        for _ in 0..20 {
            for q in &set.queries {
                let t = Instant::now();
                let rows = store.search(q, LIMIT, None).expect("search");
                samples.push(t.elapsed());
                std::hint::black_box(rows);
            }
        }
        let matches: f64 = set
            .queries
            .iter()
            .map(|q| {
                let fts = doormat_store::fts_query(q).expect("query");
                store
                    .connection()
                    .query_row("SELECT count(*) FROM message_fts WHERE message_fts MATCH ?1", [fts], |r| r.get::<_, i64>(0))
                    .expect("count") as f64
            })
            .sum::<f64>()
            / set.queries.len() as f64;
        search.push((percentiles(&mut samples), matches));
    }

    // A keystroke in the search field, as the core's `search_page` makes
    // it: one page with Trash left out, its hit lines, the top senders of
    // every match, and the marks of each row's subject and sender.
    let mut keystroke = Vec::new();
    for set in sets {
        for q in &set.queries {
            keystroke_once(&store, q);
        }
        let mut parts: [Vec<Duration>; 4] = Default::default();
        for _ in 0..20 {
            for q in &set.queries {
                for (all, part) in parts.iter_mut().zip(keystroke_once(&store, q)) {
                    all.push(part);
                }
            }
        }
        keystroke.push(parts.map(|mut p| percentiles(&mut p)));
    }

    let domains: Vec<String> = ["owner.example", "gmail.example", "work.example", "other.example"].map(String::from).to_vec();
    let mut samples = Vec::new();
    for _ in 0..50 {
        let t = Instant::now();
        std::hint::black_box(store.arrival_addresses(&domains, 20).expect("arrivals"));
        samples.push(t.elapsed());
    }
    let arrivals = percentiles(&mut samples);
    let mut samples = Vec::new();
    for _ in 0..200 {
        let t = Instant::now();
        std::hint::black_box(store.board(1_800_000_000, LIMIT).expect("board"));
        samples.push(t.elapsed());
    }
    let board = percentiles(&mut samples);

    // Inbox list.
    let mut samples = Vec::new();
    for _ in 0..1000 {
        let t = Instant::now();
        let rows = store.list(ListKind::Inbox, LIMIT, None).expect("list");
        samples.push(t.elapsed());
        std::hint::black_box(rows);
    }
    let list = percentiles(&mut samples);

    // Dismiss: the local transaction including the queue insert.
    let inbox: Vec<MessageId> = store.list(ListKind::Inbox, 200, None).expect("inbox").iter().map(|r| r.id).collect();
    let mut samples = Vec::new();
    for id in &inbox {
        let t = Instant::now();
        store.apply_action(*id, &Action::Dismiss).expect("dismiss");
        samples.push(t.elapsed());
    }
    let dismiss = percentiles(&mut samples);
    for id in &inbox {
        store.apply_action(*id, &Action::Restore).expect("restore");
    }
    while let Some(op) = store.next_operation(i64::MAX).expect("next") {
        store.complete_operation(op.id).expect("done");
    }
    drop(store);

    // Cold start in a fresh process (the OS file cache stays warm).
    let exe = std::env::current_exe().expect("exe");
    let mut inner = Vec::new();
    let mut process = Vec::new();
    for _ in 0..15 {
        let t = Instant::now();
        let out = Command::new(&exe).arg("--cold").arg(&path).output().expect("spawn");
        process.push(t.elapsed());
        let us: u64 = String::from_utf8_lossy(&out.stdout).trim().parse().expect("child output");
        inner.push(Duration::from_micros(us));
    }

    StoreResult {
        n,
        path,
        insert_rate,
        text_bytes,
        file_bytes,
        space,
        search,
        keystroke,
        arrivals,
        board,
        list,
        dismiss,
        cold_inner: percentiles(&mut inner),
        cold_process: percentiles(&mut process),
    }
}

/// One search keystroke: (whole, page, hit lines, senders).
fn keystroke_once(store: &Store, q: &str) -> [Duration; 4] {
    let options = SearchOptions::default();
    let start = Instant::now();
    let (page, lines, senders) = store
        .snapshot(|s| {
            let t = Instant::now();
            let rows = s.search_with(q, &options, LIMIT, None)?;
            let page = t.elapsed();
            let t = Instant::now();
            let ids: Vec<MessageId> = rows.iter().map(|r| r.id).collect();
            std::hint::black_box(s.hit_lines(&ids, q)?);
            let lines = t.elapsed();
            let t = Instant::now();
            std::hint::black_box(s.search_senders(q, &options, 4)?);
            let senders = t.elapsed();
            for r in &rows {
                std::hint::black_box(doormat_store::marks(&r.subject, q));
                std::hint::black_box(doormat_store::marks(r.sender_name.as_deref().unwrap_or(""), q));
            }
            Ok((page, lines, senders))
        })
        .expect("keystroke");
    [start.elapsed(), page, lines, senders]
}

/// The child of the cold-start measurement: open, list the inbox, report.
fn cold_child(path: &Path) {
    let t = Instant::now();
    let store = Store::open(path).expect("open");
    let rows = store.list(ListKind::Inbox, LIMIT, None).expect("list");
    let us = t.elapsed().as_micros();
    assert!(!rows.is_empty());
    println!("{us}");
}

fn print_store_tables(results: &[StoreResult], sets: &[QuerySet]) {
    println!("## Store size and insert rate\n");
    println!("| Messages | Insert | Text stored | DB file | Per message | FTS (share) | Details + bodies | Message rows + indexes | Rest |");
    println!("|---:|---:|---:|---:|---:|---:|---:|---:|---:|");
    for r in results {
        let get = |pred: &dyn Fn(&str) -> bool| r.space.iter().filter(|(k, _)| pred(k)).map(|(_, v)| v).sum::<u64>();
        let fts = get(&|k| k.starts_with("message_fts") || k.starts_with("attachment_fts"));
        let details = get(&|k| k == "message_details");
        let rows = get(&|k| k == "messages");
        let rest = r.file_bytes.saturating_sub(fts + details + rows);
        println!(
            "| {} | {:.0} msg/s | {} | {} | {:.1} KB | {} ({:.0}%) | {} | {} | {} |",
            r.n,
            r.insert_rate,
            mb(r.text_bytes),
            mb(r.file_bytes),
            r.file_bytes as f64 / r.n as f64 / 1024.0,
            mb(fts),
            100.0 * fts as f64 / r.file_bytes as f64,
            mb(details),
            mb(rows),
            mb(rest)
        );
    }

    println!("\n## Search latency, ms p50 / p95 / p99 (limit {LIMIT}, newest first; matches = mean hits per query)\n");
    print!("| Query |");
    for r in results {
        print!(" {} msgs | matches |", r.n);
    }
    println!();
    print!("|---|");
    for _ in results {
        print!("---:|---:|");
    }
    println!();
    for (i, set) in sets.iter().enumerate() {
        print!("| {} |", set.name);
        for r in results {
            let (p, m) = r.search[i];
            print!(" {} | {:.0} ({:.0}%) |", fmt3(p), m, 100.0 * m / r.n as f64);
        }
        println!();
    }

    println!("\n## Search keystroke (page without Trash + hit lines + top 4 senders over every match + marks), ms p50 / p95 / p99\n");
    for r in results {
        println!("### {} messages\n", r.n);
        println!("| Query | Keystroke | Page | Hit lines | Senders |");
        println!("|---|---:|---:|---:|---:|");
        for (set, k) in sets.iter().zip(&r.keystroke) {
            println!("| {} | {} | {} | {} | {} |", set.name, fmt3(k[0]), fmt3(k[1]), fmt3(k[2]), fmt3(k[3]));
        }
        println!();
    }

    println!("\n## Lists, dismiss and cold start, ms p50 / p95 / p99\n");
    print!("| Operation |");
    for r in results {
        print!(" {} msgs |", r.n);
    }
    println!();
    print!("|---|");
    for _ in results {
        print!("---:|");
    }
    println!();
    let line = |name: &str, f: &dyn Fn(&StoreResult) -> (f64, f64, f64)| {
        print!("| {name} |");
        for r in results {
            print!(" {} |", fmt3(f(r)));
        }
        println!();
    };
    line(&format!("Inbox list, {LIMIT} rows"), &|r| r.list);
    line(&format!("Board, {LIMIT} rows a list"), &|r| r.board);
    line("Arrival addresses (From picker), 4 domains", &|r| r.arrivals);
    line("Dismiss (local txn + queue insert)", &|r| r.dismiss);
    line("Cold start: open + first inbox list, in process", &|r| r.cold_inner);
    line("Cold start: whole child process, spawn to exit", &|r| r.cold_process);
}

fn pragma_table(path: &Path, sets: &[QuerySet]) {
    let variants: [(&str, &str); 3] = [
        ("defaults (4 KB pages, 2 MB cache, no mmap)", ""),
        ("mmap_size = 1 GB", "PRAGMA mmap_size = 1073741824;"),
        ("cache_size = 64 MB", "PRAGMA cache_size = -65536;"),
    ];
    let picked: Vec<usize> = sets
        .iter()
        .enumerate()
        .filter(|(_, s)| ["common, 2 ch", "common, 3 ch", "rare, 4 ch", "two terms, common+common"].contains(&s.name.as_str()))
        .map(|(i, _)| i)
        .collect();
    println!("\n## Pragmas on the largest store, ms p50 / p95 / p99\n");
    print!("| Pragmas |");
    for &i in &picked {
        print!(" {} |", sets[i].name);
    }
    println!(" Inbox list |");
    print!("|---|");
    for _ in 0..=picked.len() {
        print!("---:|");
    }
    println!();
    for (name, sql) in variants {
        let store = Store::open(path).expect("open");
        store.connection().execute_batch(sql).expect("pragma");
        print!("| {name} |");
        for &i in &picked {
            for q in &sets[i].queries {
                store.search(q, LIMIT, None).expect("warm");
            }
            let mut samples = Vec::new();
            for _ in 0..20 {
                for q in &sets[i].queries {
                    let t = Instant::now();
                    std::hint::black_box(store.search(q, LIMIT, None).expect("search"));
                    samples.push(t.elapsed());
                }
            }
            print!(" {} |", fmt3(percentiles(&mut samples)));
        }
        let mut samples = Vec::new();
        for _ in 0..500 {
            let t = Instant::now();
            std::hint::black_box(store.list(ListKind::Inbox, LIMIT, None).expect("list"));
            samples.push(t.elapsed());
        }
        println!(" {} |", fmt3(percentiles(&mut samples)));
    }
}

/// Ordering all matches by date: through the narrow `messages_time` index
/// (what the store does) or through the wide message rows.
fn order_index_table(path: &Path, sets: &[QuerySet]) {
    let conn = rusqlite::Connection::open(path).expect("open");
    let via = |index: &str| {
        format!(
            "SELECT s.id FROM message_fts JOIN messages s {index} ON s.id = message_fts.rowid
             WHERE message_fts MATCH ?1 ORDER BY s.received_at DESC, s.id DESC LIMIT {LIMIT}"
        )
    };
    let variants = [
        ("narrow index messages_time (store)", via("INDEXED BY messages_time")),
        ("message rows (NOT INDEXED)", via("NOT INDEXED")),
        (
            "narrow index, keyset filter as in the store",
            format!(
                "SELECT s.id FROM message_fts JOIN messages s INDEXED BY messages_time ON s.id = message_fts.rowid
                 WHERE message_fts MATCH ?1 AND (s.received_at, s.id) < (9223372036854775807, 9223372036854775807)
                 ORDER BY s.received_at DESC, s.id DESC LIMIT {LIMIT}"
            ),
        ),
        (
            "narrow index, sort on received_at only",
            format!(
                "SELECT s.id FROM message_fts JOIN messages s INDEXED BY messages_time ON s.id = message_fts.rowid
                 WHERE message_fts MATCH ?1 ORDER BY s.received_at DESC LIMIT {LIMIT}"
            ),
        ),
    ];
    let picked = ["common, 1 ch", "common, 3 ch", "common, 4 ch", "rare, 4 ch", "two terms, common+common"];
    println!("\n## Ordering matches by date on the largest store, ms p50 / p95 / p99\n");
    print!("| Lookup |");
    for p in picked {
        print!(" {p} |");
    }
    println!();
    print!("|---|");
    for _ in picked {
        print!("---:|");
    }
    println!();
    for (name, sql) in &variants {
        print!("| {name} |");
        for p in picked {
            let set = sets.iter().find(|s| s.name == p).expect("set");
            let queries: Vec<String> = set.queries.iter().map(|q| doormat_store::fts_query(q).expect("q")).collect();
            let run = |q: &str| -> Vec<i64> {
                conn.prepare_cached(sql)
                    .expect("prep")
                    .query_map([q], |r| r.get(0))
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
            print!(" {} |", fmt3(percentiles(&mut samples)));
        }
        println!();
    }
}
