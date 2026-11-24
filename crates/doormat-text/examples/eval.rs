//! Runs doormat-text over a mail export and reports how often the text is
//! probably unreadable, how fast conversion is, and a side-by-side HTML
//! report for a human to judge.
//!
//! ```text
//! cargo run --release -p doormat-text --example eval -- MAIL.jsonl \
//!     [--report report.html] [--report-limit 300] [--worst 25] \
//!     [--repeat 3] [--show ID] [--part html|plain]
//! ```
//!
//! Input: JSON Lines, one message per line:
//!
//! ```json
//! {"id": "…", "subject": "…", "from": "…", "text_plain": "…" | null, "html": "…" | null}
//! ```
//!
//! `text_plain` and `html` are the decoded bodies (Unicode, transfer
//! encoding and charset already undone) of the message's first `text/plain`
//! and `text/html` parts that are not attachments; either may be null. Only
//! `id` is required. An optional `"source"` string groups messages in the
//! summary; other fields are ignored.
//!
//! Output A, on stdout: conversion time per message (p50/p95/max), which
//! part was used, text length, link count, how many messages carry each
//! [`doormat_text::Flags`] flag, and the worst offenders.
//!
//! Output B, with `--report`: one self-contained HTML file. Each message
//! shows its original HTML in a sandboxed iframe (`sandbox=""`: no scripts,
//! forms, popups or navigation of the page; the page's Content-Security-
//! Policy, which the frames inherit, allows only inline styles and `data:`
//! images, so trackers and remote images do not load) next to the converted
//! text. Flagged messages come first. Open it from disk; no server needed.
//!
//! `--show ID` prints one message's converted text and links instead.
//! `--part html|plain` converts only that part, bypassing the choice.
//!
//! `--codes` reviews one-time code detection ([`doormat_text::find_code`])
//! instead: how many messages carry a code, how long detection takes, and
//! one line per code found (id, code, subject, the line it came from) for a
//! human to check. `--misses` adds the messages without a code whose subject
//! or text uses a code word (code, OTP, PIN, password, verification, код,
//! пароль, kodas, …), with the line that uses it, to look for codes missed.
//!
//! `--until` reviews until dates ([`doormat_text::find_until`]) the same
//! way, for messages with a `received_at` (Unix seconds): one line per date
//! found with the lines that hold its day, and with `--misses` the
//! messages without one whose text uses an until word next to a digit.
//!
//! `--junk` reviews junk reasons and unsubscribe links
//! ([`doormat_text::junk`]) for messages with a `provider` (`gmail`,
//! `jmap`, `microsoft`): the row line and whether (and to which host) one
//! click would unsubscribe. Its optional fields are the stored headers:
//! `list_unsubscribe`, `list_unsubscribe_post`, `authentication_results`,
//! `spam_report`, `spam_score`, `dkim_signatures` (a list), `sender_email`.
//!
//! A message may carry `text`, text already converted (as a store holds
//! it); it is then used as is instead of converting the parts.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Write as _};
use std::time::Instant;

use doormat_text::junk::{Provider, reasons, unsubscribe};
use doormat_text::{DAY, Flags, Readable, Source, assess, find_code, find_until, readable};

#[derive(serde::Deserialize)]
struct Msg {
    id: String,
    #[serde(default)]
    subject: Option<String>,
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    text_plain: Option<String>,
    #[serde(default)]
    html: Option<String>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    received_at: Option<i64>,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    list_unsubscribe: Option<String>,
    #[serde(default)]
    list_unsubscribe_post: Option<String>,
    #[serde(default)]
    authentication_results: Option<String>,
    #[serde(default)]
    spam_report: Option<String>,
    #[serde(default)]
    spam_score: Option<String>,
    #[serde(default)]
    dkim_signatures: Vec<String>,
    #[serde(default)]
    sender_email: Option<String>,
}

struct Result {
    msg: Msg,
    out: Readable,
    flags: Flags,
    micros: f64,
}

struct Args {
    input: String,
    report: Option<String>,
    report_limit: usize,
    worst: usize,
    repeat: usize,
    show: Option<String>,
    part: Option<Source>,
    codes: bool,
    until: bool,
    junk: bool,
    misses: bool,
}

fn parse_args() -> std::result::Result<Args, String> {
    let mut it = std::env::args().skip(1);
    let mut a = Args {
        input: String::new(),
        report: None,
        report_limit: 300,
        worst: 25,
        repeat: 1,
        show: None,
        part: None,
        codes: false,
        until: false,
        junk: false,
        misses: false,
    };
    let num = |v: Option<String>, name: &str| -> std::result::Result<usize, String> {
        v.and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("{name} needs a number"))
    };
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--report" => a.report = Some(it.next().ok_or("--report needs a path")?),
            "--report-limit" => a.report_limit = num(it.next(), "--report-limit")?,
            "--worst" => a.worst = num(it.next(), "--worst")?,
            "--repeat" => a.repeat = num(it.next(), "--repeat")?.max(1),
            "--show" => a.show = Some(it.next().ok_or("--show needs an id")?),
            "--part" => {
                a.part = match it.next().as_deref() {
                    Some("html") => Some(Source::Html),
                    Some("plain") => Some(Source::Plain),
                    _ => return Err("--part needs html or plain".into()),
                }
            }
            "--codes" => a.codes = true,
            "--until" => a.until = true,
            "--junk" => a.junk = true,
            "--misses" => a.misses = true,
            "-h" | "--help" => return Err(String::new()),
            s if s.starts_with("--") => return Err(format!("unknown option {s}")),
            s => a.input = s.to_owned(),
        }
    }
    if a.input.is_empty() {
        return Err("missing input file".into());
    }
    Ok(a)
}

fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            if !e.is_empty() {
                eprintln!("error: {e}");
            }
            eprintln!(
                "usage: eval MAIL.jsonl [--report out.html] [--report-limit N] [--worst N] [--repeat N] [--show ID] [--part html|plain] [--codes|--until [--misses]] [--junk]"
            );
            std::process::exit(2);
        }
    };
    let file = match std::fs::File::open(&args.input) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("error: {}: {e}", args.input);
            std::process::exit(1);
        }
    };
    let mut results = Vec::new();
    let mut bad_lines = 0usize;
    let mut input_bytes = 0usize;
    for (n, line) in BufReader::new(file).lines().enumerate() {
        let Ok(line) = line else {
            bad_lines += 1;
            continue;
        };
        if line.trim().is_empty() {
            continue;
        }
        let msg: Msg = match serde_json::from_str(&line) {
            Ok(m) => m,
            Err(e) => {
                bad_lines += 1;
                if bad_lines <= 5 {
                    eprintln!("line {}: {e}", n + 1);
                }
                continue;
            }
        };
        if let Some(id) = &args.show
            && &msg.id != id
        {
            continue;
        }
        input_bytes += msg.html.as_deref().map_or(0, str::len)
            + msg.text_plain.as_deref().map_or(0, str::len);
        let mut best = f64::MAX;
        let mut out = Readable::default();
        if let Some(text) = &msg.text {
            out.text.clone_from(text);
            best = 0.0;
        }
        for _ in 0..if msg.text.is_some() { 0 } else { args.repeat } {
            let t = Instant::now();
            out = match args.part {
                None | Some(Source::Empty) => readable(msg.text_plain.as_deref(), msg.html.as_deref()),
                Some(Source::Html) => readable(None, msg.html.as_deref()),
                Some(Source::Plain) => readable(msg.text_plain.as_deref(), None),
            };
            best = best.min(t.elapsed().as_secs_f64() * 1e6);
        }
        let flags = assess(&out, msg.html.as_deref());
        results.push(Result {
            msg,
            out,
            flags,
            micros: best,
        });
    }

    if args.show.is_some() {
        for r in &results {
            show(r);
        }
        if results.is_empty() {
            eprintln!("no message with that id");
            std::process::exit(1);
        }
        return;
    }

    if args.codes {
        codes(&results, args.repeat, args.misses);
        return;
    }
    if args.until {
        until(&results, args.repeat, args.misses);
        return;
    }
    if args.junk {
        junk(&results);
        return;
    }
    summary(&results, bad_lines, input_bytes, args.worst);
    if let Some(path) = &args.report {
        let html = report(&results, args.report_limit);
        match std::fs::File::create(path).and_then(|mut f| f.write_all(html.as_bytes())) {
            Ok(()) => println!("\nreport: {path}"),
            Err(e) => {
                eprintln!("error: {path}: {e}");
                std::process::exit(1);
            }
        }
    }
}

fn show(r: &Result) {
    println!("id:      {}", r.msg.id);
    println!("subject: {}", r.msg.subject.as_deref().unwrap_or(""));
    println!("source:  {:?}   flags: {:?}   {:.0} µs", r.out.source, r.flags.names(), r.micros);
    println!("preview: {}", r.out.preview);
    println!("----------------------------------------------------------------");
    println!("{}", r.out.text);
    println!("----------------------------------------------------------------");
    for l in &r.out.links {
        let label = &r.out.text[l.start as usize..l.end as usize];
        println!("[{label}] {}", l.url);
    }
}

fn pct(n: usize, of: usize) -> f64 {
    if of == 0 { 0.0 } else { n as f64 * 100.0 / of as f64 }
}

fn quantiles(mut v: Vec<f64>) -> (f64, f64, f64, f64, f64) {
    if v.is_empty() {
        return (0.0, 0.0, 0.0, 0.0, 0.0);
    }
    v.sort_by(f64::total_cmp);
    let q = |p: f64| v[((v.len() - 1) as f64 * p).round() as usize];
    let mean = v.iter().sum::<f64>() / v.len() as f64;
    (q(0.5), q(0.95), q(0.99), v[v.len() - 1], mean)
}

fn summary(results: &[Result], bad_lines: usize, input_bytes: usize, worst: usize) {
    let n = results.len();
    let has = |r: &Result| (r.msg.text_plain.is_some(), r.msg.html.is_some());
    let both = results.iter().filter(|r| has(r) == (true, true)).count();
    let html_only = results.iter().filter(|r| has(r) == (false, true)).count();
    let plain_only = results.iter().filter(|r| has(r) == (true, false)).count();
    println!("messages        {n}   (skipped lines: {bad_lines})");
    println!(
        "parts           both {both}, html only {html_only}, plain only {plain_only}, none {}",
        n - both - html_only - plain_only
    );
    let used = |s: Source| results.iter().filter(|r| r.out.source == s).count();
    println!(
        "part used       html {}, plain {}, empty {}   (plain chosen over html in {} of {both} with both)",
        used(Source::Html),
        used(Source::Plain),
        used(Source::Empty),
        results
            .iter()
            .filter(|r| has(r) == (true, true) && r.out.source == Source::Plain)
            .count()
    );
    let (p50, p95, p99, max, mean) = quantiles(results.iter().map(|r| r.micros).collect());
    let total: f64 = results.iter().map(|r| r.micros).sum();
    println!(
        "time µs/msg     p50 {p50:.0}   p95 {p95:.0}   p99 {p99:.0}   max {max:.0}   mean {mean:.0}   (total {:.0} ms, {:.0} MB/s of input)",
        total / 1000.0,
        input_bytes as f64 / total.max(1.0)
    );
    let (c50, c95, _, cmax, _) =
        quantiles(results.iter().map(|r| r.out.text.chars().count() as f64).collect());
    println!("text chars      p50 {c50:.0}   p95 {c95:.0}   max {cmax:.0}");
    let (l50, l95, _, lmax, _) = quantiles(results.iter().map(|r| r.out.links.len() as f64).collect());
    println!("links/msg       p50 {l50:.0}   p95 {l95:.0}   max {lmax:.0}");

    println!("\nflag               count      %");
    let names = [
        "leftover_markup",
        "table_explosion",
        "wall_of_text",
        "near_empty",
        "image_only",
        "url_dominated",
        "mojibake",
        "truncated",
    ];
    for name in names {
        let c = results.iter().filter(|r| r.flags.names().contains(&name)).count();
        println!("{name:<18} {c:>5}  {:>5.1}", pct(c, n));
    }
    let bad = results.iter().filter(|r| r.flags.unreadable()).count();
    println!("{:<18} {bad:>5}  {:>5.1}", "UNREADABLE (any)", pct(bad, n));

    let mut by_source: BTreeMap<&str, (usize, usize, Vec<f64>)> = BTreeMap::new();
    for r in results {
        let e = by_source
            .entry(r.msg.source.as_deref().unwrap_or("-"))
            .or_default();
        e.0 += 1;
        e.1 += usize::from(r.flags.unreadable());
        e.2.push(r.micros);
    }
    if by_source.len() > 1 {
        println!("\nsource          msgs  unreadable    p50 µs   p95 µs");
        for (s, (count, bad, times)) in by_source {
            let (p50, p95, ..) = quantiles(times);
            println!(
                "{s:<14} {count:>5}  {bad:>4} {:>5.1}%  {p50:>7.0}  {p95:>7.0}",
                pct(bad, count)
            );
        }
    }

    let mut ranked: Vec<&Result> = results.iter().filter(|r| r.flags.unreadable()).collect();
    ranked.sort_by_key(|r| std::cmp::Reverse(r.flags.names().len()));
    if !ranked.is_empty() {
        println!("\nworst offenders");
        for r in ranked.iter().take(worst) {
            let subject: String = r.msg.subject.as_deref().unwrap_or("").chars().take(50).collect();
            println!("  {:<60} {:<50} {}", r.msg.id, subject, r.flags.names().join(","));
        }
    }
    let mut slow: Vec<&Result> = results.iter().collect();
    slow.sort_by(|a, b| b.micros.total_cmp(&a.micros));
    println!("\nslowest");
    for r in slow.iter().take(5) {
        let size = r.msg.html.as_deref().map_or(0, str::len) + r.msg.text_plain.as_deref().map_or(0, str::len);
        println!("  {:>7.0} µs  {:>8} bytes  {}", r.micros, size, r.msg.id);
    }
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + s.len() / 8);
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            c => o.push(c),
        }
    }
    o
}

/// A JSON string literal that is safe inside `<script>`.
fn js_string(s: &str) -> String {
    let j = serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into());
    j.replace('<', "\\u003c").replace('>', "\\u003e").replace('&', "\\u0026")
}

/// Mail HTML for the frame: our own CSP and no DNS prefetch first, and
/// meta refresh disarmed.
fn frame_doc(html: &str) -> String {
    const HEAD: &str = "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; img-src data:\"><meta http-equiv=\"x-dns-prefetch-control\" content=\"off\"><base target=\"_blank\">";
    let mut cut = html.len().min(3 << 20);
    while !html.is_char_boundary(cut) {
        cut -= 1;
    }
    let body = &html[..cut];
    let lower = body.to_ascii_lowercase();
    let mut out = String::with_capacity(body.len() + HEAD.len());
    out.push_str(HEAD);
    // Neutralize http-equiv on any meta the mail carries (refresh, CSP
    // overrides, cookies).
    let mut last = 0;
    for (i, _) in lower.match_indices("http-equiv") {
        out.push_str(&body[last..i]);
        out.push_str("data-equiv");
        last = i + "http-equiv".len();
    }
    out.push_str(&body[last..]);
    out
}

fn text_with_links(r: &Readable) -> String {
    let mut o = String::new();
    let mut at = 0usize;
    for l in &r.links {
        let (s, e) = (l.start as usize, l.end as usize);
        if s < at || e > r.text.len() {
            continue;
        }
        o.push_str(&esc(&r.text[at..s]));
        let _ = write!(o, "<span class=l title=\"{}\">{}</span>", esc(&l.url), esc(&r.text[s..e]));
        at = e;
    }
    o.push_str(&esc(&r.text[at..]));
    o
}

fn report(results: &[Result], limit: usize) -> String {
    let mut order: Vec<&Result> = results.iter().collect();
    // Flagged first (most flags first), then everything else in file order.
    order.sort_by_key(|r| std::cmp::Reverse(usize::from(r.flags.unreadable()) * (1 + r.flags.names().len())));
    let flagged = results.iter().filter(|r| r.flags.unreadable()).count();
    let shown = order.len().min(limit);

    let mut h = String::new();
    h.push_str(r#"<!doctype html><html lang="en"><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src data:; script-src 'unsafe-inline'; frame-src 'self' about: data:">
<meta http-equiv="x-dns-prefetch-control" content="off">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>doormat-text report</title>
<style>
:root{--bg:#f6f6f4;--card:#fff;--ink:#1d1d1b;--mute:#6b6b66;--line:#e2e2dc;--flag:#b3261e;--ok:#2e7d32;--link:#1a56b5}
@media (prefers-color-scheme:dark){:root{--bg:#161615;--card:#1f1f1d;--ink:#ececE8;--mute:#9a9a93;--line:#33332f;--flag:#ff8a80;--ok:#81c784;--link:#8ab4f8}}
*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--ink);font:14px/1.45 -apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif}
header{position:sticky;top:0;z-index:2;background:var(--bg);border-bottom:1px solid var(--line);padding:10px 16px;display:flex;gap:12px;align-items:center;flex-wrap:wrap}
header h1{font-size:15px;margin:0 8px 0 0}header button{font:inherit;border:1px solid var(--line);background:var(--card);color:var(--ink);border-radius:6px;padding:3px 10px;cursor:pointer}
header button.on{border-color:var(--ink)}
.m{background:var(--card);border:1px solid var(--line);border-radius:8px;margin:14px 16px;overflow:hidden}
.h{padding:8px 12px;border-bottom:1px solid var(--line);display:flex;flex-wrap:wrap;gap:4px 14px;align-items:baseline}
.h b{font-size:14px}.h .meta{color:var(--mute);font-size:12px}
.f{color:var(--flag);font-size:12px;font-weight:600}.good{color:var(--ok);font-size:12px}
.p{display:grid;grid-template-columns:1fr 1fr;min-height:420px}
@media (max-width:900px){.p{grid-template-columns:1fr}}
.orig{border-right:1px solid var(--line);background:#fff;min-height:420px}
.orig iframe{width:100%;height:640px;border:0;display:block;background:#fff}
.orig pre,.txt pre{margin:0;padding:12px;white-space:pre-wrap;word-break:break-word;font:12.5px/1.5 ui-monospace,SFMono-Regular,Menlo,monospace}
.orig pre{color:#222}
.txt{max-height:640px;overflow:auto}
.l{color:var(--link);text-decoration:underline;text-decoration-style:dotted}
.pv{padding:6px 12px;border-top:1px solid var(--line);color:var(--mute);font-size:12px}
.hide{display:none}
</style></head><body>
"#);
    let _ = writeln!(
        h,
        "<header><h1>doormat-text</h1><span>{} messages, {flagged} flagged ({:.1}%), showing {shown}</span>\
         <button data-f=all class=on>all</button><button data-f=flagged>flagged</button><button data-f=ok>not flagged</button>\
         <span class=meta>Left: original HTML, sandboxed, remote content blocked. Right: converted text; dotted = link (hover for URL).</span></header>",
        results.len(),
        pct(flagged, results.len())
    );
    for (i, r) in order.iter().take(limit).enumerate() {
        let flags = r.flags.names();
        let flag_html = if r.flags.unreadable() {
            format!("<span class=f>{}</span>", esc(&flags.join(" · ")))
        } else if flags.is_empty() {
            "<span class=good>ok</span>".into()
        } else {
            format!("<span class=meta>{}</span>", esc(&flags.join(" · ")))
        };
        let _ = write!(
            h,
            "<section class=m data-bad={}><div class=h><b>{}</b><span class=meta>{}</span>{flag_html}\
             <span class=meta>{} · from {:?} · {} chars · {} links · {:.0} µs</span></div><div class=p><div class=orig id=o{i}>",
            u8::from(r.flags.unreadable()),
            esc(r.msg.subject.as_deref().unwrap_or("(no subject)")),
            esc(r.msg.from.as_deref().unwrap_or("")),
            esc(&r.msg.id),
            r.out.source,
            r.out.text.chars().count(),
            r.out.links.len(),
            r.micros,
        );
        match (&r.msg.html, &r.msg.text_plain) {
            (Some(html), _) => {
                let _ = write!(
                    h,
                    "<script type=application/json id=d{i}>{}</script>",
                    js_string(&frame_doc(html))
                );
            }
            (None, Some(p)) => {
                let _ = write!(h, "<pre>{}</pre>", esc(p));
            }
            (None, None) => h.push_str("<pre>(no body)</pre>"),
        }
        let _ = writeln!(
            h,
            "</div><div class=txt><pre>{}</pre></div></div><div class=pv>preview: {}</div></section>",
            text_with_links(&r.out),
            esc(&r.out.preview)
        );
    }
    h.push_str(
        r#"<script>
// Frames are created only when scrolled near, so hundreds of mails stay light.
const io = new IntersectionObserver((entries) => {
  for (const e of entries) {
    if (!e.isIntersecting) continue;
    const box = e.target; io.unobserve(box);
    const data = document.getElementById('d' + box.id.slice(1));
    if (!data) continue;
    const f = document.createElement('iframe');
    f.setAttribute('sandbox', '');
    f.setAttribute('referrerpolicy', 'no-referrer');
    f.srcdoc = JSON.parse(data.textContent);
    box.appendChild(f);
  }
}, {rootMargin: '800px'});
document.querySelectorAll('.orig').forEach((b) => io.observe(b));
document.querySelectorAll('header button').forEach((btn) => btn.addEventListener('click', () => {
  document.querySelectorAll('header button').forEach((b) => b.classList.toggle('on', b === btn));
  const f = btn.dataset.f;
  document.querySelectorAll('section.m').forEach((s) => {
    const bad = s.dataset.bad === '1';
    s.classList.toggle('hide', (f === 'flagged' && !bad) || (f === 'ok' && bad));
  });
}));
</script></body></html>
"#,
    );
    h
}

/// One line of `text`, trimmed and cut, for a review listing.
fn excerpt(line: &str) -> String {
    let l = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if l.chars().count() > 110 { format!("{}…", l.chars().take(110).collect::<String>()) } else { l }
}

/// The first line of `text` holding `code`, also when the sender spaced or
/// hyphenated it.
fn code_line<'a>(text: &'a str, code: &str) -> Option<&'a str> {
    text.lines().find(|l| {
        let squeezed: String = l.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        squeezed.contains(code)
    })
}

/// Words that suggest a message carries a code.
fn code_word(s: &str) -> bool {
    let l = s.to_lowercase();
    const WORDS: &[&str] = &[
        "code", "otp", "passcode", "pin ", "pin:", "password", "verification", "verify", "one-time",
        "код", "пароль", "підтвердж", "подтвержд", "kodas", "kodą", "kodo", "slaptažod", "patvirtin",
        "código", "codice", "kod ", "kod:", "tan ",
    ];
    WORDS.iter().any(|w| l.contains(w))
}

fn codes(results: &[Result], repeat: usize, misses: bool) {
    let mut times = Vec::with_capacity(results.len());
    let mut hits = Vec::new();
    for r in results {
        let subject = r.msg.subject.as_deref().unwrap_or("");
        let mut best = f64::MAX;
        let mut code = None;
        for _ in 0..repeat {
            let t = Instant::now();
            code = find_code(subject, &r.out.text);
            best = best.min(t.elapsed().as_secs_f64() * 1e6);
        }
        times.push(best);
        hits.push(code);
    }
    let n = results.len();
    let with = hits.iter().filter(|h| h.is_some()).count();
    let (p50, p95, p99, max, mean) = quantiles(times);
    println!("messages        {n}");
    println!("with a code     {with}   ({:.1}%)", pct(with, n));
    println!("find_code µs    p50 {p50:.1}   p95 {p95:.1}   p99 {p99:.1}   max {max:.1}   mean {mean:.1}");
    println!("\ncodes found (id, code, subject, where)");
    for (r, h) in results.iter().zip(&hits) {
        let Some(code) = h else { continue };
        let subject = r.msg.subject.as_deref().unwrap_or("");
        let at = code_line(&r.out.text, code).map_or_else(|| "(subject only)".to_owned(), excerpt);
        println!("  {}\t{code}\t{}\t{at}", r.msg.id, excerpt(subject));
    }
    if !misses {
        return;
    }
    println!("\nno code, but a code word near a code-like token (id, subject, then the lines)");
    for (r, h) in results.iter().zip(&hits) {
        let subject = r.msg.subject.as_deref().unwrap_or("");
        if h.is_some() || !(code_word(subject) || code_word(&r.out.text)) {
            continue;
        }
        let lines: Vec<&str> = r.out.text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        let mut shown = Vec::new();
        for (i, l) in lines.iter().enumerate() {
            let near = code_word(subject)
                || lines[i.saturating_sub(1)..(i + 2).min(lines.len())].iter().any(|n| code_word(n));
            if near && code_like(l) && !l.starts_with('>') {
                shown.push(excerpt(l));
            }
            if shown.len() == 3 {
                break;
            }
        }
        if shown.is_empty() {
            continue;
        }
        println!("  {}\t{}", r.msg.id, excerpt(subject));
        for l in shown {
            println!("      {l}");
        }
    }
}

/// Whether a line holds a token that could be a code: 4 or more letters
/// and digits with at least one digit, not glued to `.,:/` (dates, prices).
fn code_like(line: &str) -> bool {
    line.split_whitespace().any(|w| {
        let w = w.trim_matches(|c: char| !c.is_alphanumeric());
        w.chars().filter(char::is_ascii_alphanumeric).count() >= 4
            && w.chars().any(|c| c.is_ascii_digit())
            && w.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    })
}

/// A day as `YYYY-MM-DD`, from Unix seconds.
fn ymd(t: i64) -> String {
    let z = t.div_euclid(DAY) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Words that suggest a message names an until date.
fn until_word(s: &str) -> bool {
    let l = s.to_lowercase();
    const WORDS: &[&str] = &[
        "until", "valid", "expire", "check-out", "check out", "checkout", "departure", "flight", "due",
        "deadline", "до ", "дійсн", "діє", "термін", "виліт", "рейс", "виїзд", "срок", "действ", "вылет",
        "выезд", "iki ",
    ];
    WORDS.iter().any(|w| l.contains(w))
}

fn until(results: &[Result], repeat: usize, misses: bool) {
    let mut times = Vec::new();
    let mut hits = Vec::new();
    for r in results {
        let Some(at) = r.msg.received_at else { continue };
        let subject = r.msg.subject.as_deref().unwrap_or("");
        let mut best = f64::MAX;
        let mut got = None;
        for _ in 0..repeat {
            let t = Instant::now();
            got = find_until(subject, &r.out.text, at);
            best = best.min(t.elapsed().as_secs_f64() * 1e6);
        }
        times.push(best);
        hits.push((r, at, got));
    }
    let n = hits.len();
    let with = hits.iter().filter(|h| h.2.is_some()).count();
    let (p50, p95, p99, max, mean) = quantiles(times);
    println!("messages with received_at  {n}");
    println!("with an until date         {with}   ({:.1}%)", pct(with, n));
    println!("find_until µs              p50 {p50:.1}   p95 {p95:.1}   p99 {p99:.1}   max {max:.1}   mean {mean:.1}");
    println!("\nuntil dates found (id, until, received, subject, then the lines with its day)");
    for (r, at, got) in &hits {
        let Some(u) = got else { continue };
        let subject = r.msg.subject.as_deref().unwrap_or("");
        println!("  {}\t{}\t{}\t{}", r.msg.id, ymd(*u), ymd(*at), excerpt(subject));
        let day = ymd(*u)[8..].trim_start_matches('0').to_owned();
        let has_day = |l: &str| l.split(|c: char| !c.is_ascii_digit()).any(|w| w.trim_start_matches('0') == day);
        for l in r.out.text.lines().filter(|l| has_day(l) && !l.trim_start().starts_with('>')).take(3) {
            println!("      {}", excerpt(l));
        }
    }
    if !misses {
        return;
    }
    println!("\nno until date, but an until word on a line with a digit (id, received, subject, then the lines)");
    for (r, at, got) in &hits {
        if got.is_some() {
            continue;
        }
        let shown: Vec<String> = r
            .out
            .text
            .lines()
            .filter(|l| !l.trim_start().starts_with('>') && l.bytes().any(|b| b.is_ascii_digit()) && until_word(l))
            .take(3)
            .map(excerpt)
            .collect();
        if shown.is_empty() {
            continue;
        }
        println!("  {}\t{}\t{}", r.msg.id, ymd(*at), excerpt(r.msg.subject.as_deref().unwrap_or("")));
        for l in shown {
            println!("      {l}");
        }
    }
}

fn junk(results: &[Result]) {
    let mut n = 0;
    let mut with_reasons = 0;
    let mut offered = 0;
    let mut one_click = 0;
    println!("id\tprovider\treason line\tunsubscribe host");
    for r in results {
        let m = &r.msg;
        let provider = match m.provider.as_deref() {
            Some("gmail") => Provider::Gmail,
            Some("jmap") => Provider::Jmap,
            Some("microsoft" | "graph") => Provider::Microsoft,
            _ => continue,
        };
        n += 1;
        let why = reasons(provider, m.spam_report.as_deref(), m.spam_score.as_deref(), m.authentication_results.as_deref());
        let url = unsubscribe(
            m.list_unsubscribe.as_deref(),
            m.list_unsubscribe_post.as_deref(),
            m.authentication_results.as_deref(),
            &m.dkim_signatures,
            m.sender_email.as_deref().unwrap_or(""),
        );
        with_reasons += usize::from(why.is_some());
        offered += usize::from(url.is_some());
        one_click += usize::from(m.list_unsubscribe_post.as_deref().is_some_and(|p| p.contains("One-Click")));
        let host = url.as_deref().map_or("-", |u| u[8..].split(['/', '?', '#']).next().unwrap_or(""));
        println!("  {}\t{:?}\t{}\t{host}", m.id, provider, why.map_or_else(|| "-".to_owned(), |w| w.row_line()));
    }
    println!("\nmessages {n}   with reasons {with_reasons}   one-click header {one_click}   unsubscribe offered {offered}");
}
