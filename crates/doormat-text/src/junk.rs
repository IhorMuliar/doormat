//! Why a message is junk, and whether it can be unsubscribed from safely.
//! Both read only stored headers, so they run at sync and at reconvert.
//!
//! Every header here comes from the sender or passed through servers the
//! owner does not run, so it is parsed defensively: folded lines, comments
//! (nested, with escapes), quoted strings, odd casing, several results for
//! one method, and hostile input of any size. Work is capped, nothing
//! panics, and anything that does not parse cleanly counts as absent.
//!
//! Unsubscribing tells the sender the address is live, so [`unsubscribe`]
//! offers a link only when the message provably comes from the domain it
//! claims and the link was signed by that domain: RFC 8058 one-click over
//! HTTPS, with a DKIM pass aligned with `From` whose signature covers the
//! `List-Unsubscribe` headers, and DMARC not failing.

/// Who filtered the message, which decides how its headers read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Provider {
    /// Only authentication results exist (Gmail says nothing else).
    Gmail,
    /// A JMAP server; Stalwart writes `X-Spam-Result` (every rule with its
    /// score) and `X-Spam-Score`.
    Jmap,
    /// Microsoft: `X-Forefront-Antispam-Report` and its category.
    Microsoft,
}

/// The reasons a message was judged junk, as the junk list shows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reasons {
    /// Who judged it, as the row names it: "Gmail", "Stalwart",
    /// "Microsoft".
    pub source: String,
    /// Every reason, in the order the opened letter lists them, e.g.
    /// "Gmail does not say why", "SPF pass", "DKIM pass (shop.example)",
    /// "DMARC pass"; or "PHISHING_SUBJECT (3.50)", ..., "score 8.50".
    pub lines: Vec<String>,
    /// The one reason the row shows after the source: for Gmail the first
    /// failing result, else "SPF pass"; otherwise the top rule
    /// ("PHISHING_SUBJECT (3.50)", "Category: BULK").
    pub summary: String,
}

impl Reasons {
    /// The row's reason line: "Gmail: SPF pass".
    pub fn row_line(&self) -> String {
        format!("{}: {}", self.source, self.summary)
    }
}

/// Header values longer than this (bytes) are read only this far.
const MAX_HEADER: usize = 16 * 1024;
/// At most this many results are read from one `Authentication-Results`.
const MAX_RESULTS: usize = 64;
/// At most this many rules are listed from a spam report.
const MAX_RULES: usize = 12;
/// At most this many DKIM signatures are read.
const MAX_SIGNATURES: usize = 16;
/// The longest unsubscribe URL offered.
const MAX_URL: usize = 2048;

/// Why the message was judged junk, from the provider's verdict headers
/// and the topmost `Authentication-Results`. `None` when they say nothing
/// usable.
///
/// - Gmail: "Gmail does not say why", then SPF (the `smtp.mailfrom`
///   check when there are several), DKIM (a pass first, with its
///   `header.d`) and DMARC; a method with no result reads "none". The
///   summary is the first failing one (fail, softfail, permerror,
///   temperror, policy), else the SPF line.
/// - JMAP (Stalwart): the rules of `X-Spam-Result` with a positive score,
///   highest first, "NAME (3.50)", then "score 8.50" from `X-Spam-Score`;
///   the summary is the top rule, else the score.
/// - Microsoft: "Category: BULK" (`CAT`), "Verdict: spam (SFV:SPM)"
///   (`SFV`) from `X-Forefront-Antispam-Report`, then "SPF pass, DKIM
///   none"; the summary is the first of them.
pub fn reasons(
    provider: Provider,
    spam_report: Option<&str>,
    spam_score: Option<&str>,
    authentication_results: Option<&str>,
) -> Option<Reasons> {
    let auth = authentication_results.map(auth_results).unwrap_or_default();
    match provider {
        Provider::Gmail => gmail(&auth),
        Provider::Jmap => stalwart(spam_report, spam_score),
        Provider::Microsoft => microsoft(spam_report, &auth),
    }
}

fn gmail(auth: &[AuthResult]) -> Option<Reasons> {
    if !auth.iter().any(|r| matches!(r.method.as_str(), "spf" | "dkim" | "dmarc")) {
        return None;
    }
    let checks = [spf_line(auth), dkim_line(auth), dmarc_line(auth)];
    let summary = checks.iter().find(|(_, failed)| *failed).unwrap_or(&checks[0]).0.clone();
    let mut lines = vec!["Gmail does not say why".to_owned()];
    lines.extend(checks.into_iter().map(|(l, _)| l));
    Some(Reasons { source: "Gmail".to_owned(), lines, summary })
}

fn stalwart(spam_report: Option<&str>, spam_score: Option<&str>) -> Option<Reasons> {
    let mut rules = spam_report.map(spam_rules).unwrap_or_default();
    rules.retain(|(_, s)| *s > 0.0);
    // Stable: equal scores keep the report's order.
    rules.sort_by(|a, b| b.1.total_cmp(&a.1));
    rules.truncate(MAX_RULES);
    let mut lines: Vec<String> = rules.iter().map(|(n, s)| format!("{n} ({s:.2})")).collect();
    if let Some(score) = spam_score.and_then(score_value) {
        lines.push(format!("score {score:.2}"));
    }
    let summary = lines.first()?.clone();
    Some(Reasons { source: "Stalwart".to_owned(), lines, summary })
}

fn microsoft(report: Option<&str>, auth: &[AuthResult]) -> Option<Reasons> {
    let mut lines = Vec::new();
    let fields = report.map(forefront).unwrap_or_default();
    let field = |k: &str| fields.iter().find(|(f, _)| f == k).map(|(_, v)| v.as_str()).filter(|v| !v.is_empty());
    if let Some(cat) = field("CAT") {
        lines.push(format!("Category: {cat}"));
    }
    if let Some(sfv) = field("SFV") {
        lines.push(match verdict(sfv) {
            Some(v) => format!("Verdict: {v} (SFV:{sfv})"),
            None => format!("Verdict: SFV:{sfv}"),
        });
    }
    if auth.iter().any(|r| matches!(r.method.as_str(), "spf" | "dkim")) {
        lines.push(format!("{}, {}", spf_line(auth).0, dkim_line(auth).0));
    }
    let summary = lines.first()?.clone();
    Some(Reasons { source: "Microsoft".to_owned(), lines, summary })
}

/// What Microsoft's spam filtering verdict codes mean.
fn verdict(sfv: &str) -> Option<&'static str> {
    Some(match sfv {
        "SPM" => "spam",
        "NSPM" => "not spam",
        "BLK" => "blocked sender",
        "SKS" => "spam before filtering",
        "SKB" => "blocked sender or domain",
        "SKN" => "not spam before filtering",
        "SKA" => "allowed sender",
        "SKQ" => "released from quarantine",
        "SKI" => "internal",
        "SFE" => "safe sender",
        _ => return None,
    })
}

// ------------------------------------------------------------ the lines

/// Results that count as failing for the summary.
fn failing(result: &str) -> bool {
    matches!(result, "fail" | "softfail" | "hardfail" | "permerror" | "temperror" | "policy")
}

/// "SPF pass": the `smtp.mailfrom` check when there are several (Stalwart
/// also checks the HELO name).
fn spf_line(auth: &[AuthResult]) -> (String, bool) {
    let spf = || auth.iter().filter(|r| r.method == "spf");
    let r = spf().find(|r| r.prop("smtp.mailfrom").is_some()).or_else(|| spf().next());
    check_line("SPF", r.map(|r| r.result.as_str()), None)
}

/// "DKIM pass (shop.example)": a passing signature first.
fn dkim_line(auth: &[AuthResult]) -> (String, bool) {
    let dkim = || auth.iter().filter(|r| r.method == "dkim");
    let r = dkim().find(|r| r.result == "pass").or_else(|| dkim().next());
    check_line("DKIM", r.map(|r| r.result.as_str()), r.and_then(AuthResult::dkim_domain))
}

fn dmarc_line(auth: &[AuthResult]) -> (String, bool) {
    let r = auth.iter().find(|r| r.method == "dmarc");
    check_line("DMARC", r.map(|r| r.result.as_str()), None)
}

fn check_line(name: &str, result: Option<&str>, domain: Option<String>) -> (String, bool) {
    let result = result.unwrap_or("none");
    let line = match domain {
        Some(d) if result != "none" => format!("{name} {result} ({d})"),
        _ => format!("{name} {result}"),
    };
    (line, failing(result))
}

// ------------------------------------------------- Authentication-Results

/// One `method=result` of an `Authentication-Results` header (RFC 8601).
#[derive(Debug, Clone, PartialEq, Eq)]
struct AuthResult {
    /// Lower case, without a version: `spf`, `dkim`, `dmarc`.
    method: String,
    /// Lower case: `pass`, `fail`, `none`, …
    result: String,
    /// `ptype.property` (lower case) and its value, comments removed.
    props: Vec<(String, String)>,
}

impl AuthResult {
    fn prop(&self, key: &str) -> Option<&str> {
        self.props.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    /// The signing domain of a DKIM result: `header.d`, else the domain of
    /// `header.i`.
    fn dkim_domain(&self) -> Option<String> {
        if let Some(d) = self.prop("header.d") {
            return domain(d);
        }
        let i = self.prop("header.i")?;
        domain(i.rsplit_once('@').map_or(i, |(_, d)| d))
    }
}

/// A domain name as a check names it, lower case, or `None` when it is not
/// one: letters, digits, hyphens and at least one inner dot.
fn domain(s: &str) -> Option<String> {
    let d = s.trim().trim_end_matches('.').to_ascii_lowercase();
    let ok = (3..=253).contains(&d.len())
        && d.contains('.')
        && d.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        });
    ok.then_some(d)
}

/// The first `n` bytes of `s`, on a character boundary.
fn head(s: &str, n: usize) -> &str {
    if s.len() <= n {
        return s;
    }
    let mut at = n;
    while !s.is_char_boundary(at) {
        at -= 1;
    }
    &s[..at]
}

/// Splits a structured header into `;`-separated parts with comments
/// dropped (nested, with `\` escapes) and quoted strings unquoted; the
/// whitespace around `=` is removed so `k = v` reads as `k=v`.
fn parts(header: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    let mut quoted = false;
    let mut chars = head(header, MAX_HEADER).chars();
    while let Some(c) = chars.next() {
        if quoted {
            match c {
                '\\' => {
                    if let Some(n) = chars.next() {
                        cur.push(n);
                    }
                }
                '"' => quoted = false,
                '\r' | '\n' => {}
                _ => cur.push(c),
            }
            continue;
        }
        if depth > 0 {
            match c {
                '\\' => {
                    chars.next();
                }
                '(' => depth = depth.saturating_add(1),
                ')' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                cur.push(' ');
            }
            continue;
        }
        match c {
            '(' => depth = 1,
            '"' => quoted = true,
            ';' => out.push(std::mem::take(&mut cur)),
            c if c.is_whitespace() => cur.push(' '),
            c => cur.push(c),
        }
    }
    out.push(cur);
    out.into_iter().map(|p| tighten(&p)).collect()
}

/// Collapses whitespace and removes it around `=`.
fn tighten(p: &str) -> String {
    let mut out = String::with_capacity(p.len());
    for w in p.split_whitespace() {
        if !out.is_empty() && !out.ends_with('=') && !w.starts_with('=') {
            out.push(' ');
        }
        out.push_str(w);
    }
    out
}

/// The results of one `Authentication-Results` header value. The first
/// part is the receiving server's id (Microsoft leaves it out, so a first
/// part that reads `method=result` is a result); a part that does not
/// start with `method=result` is dropped.
fn auth_results(header: &str) -> Vec<AuthResult> {
    let mut out = Vec::new();
    let parts = parts(header);
    let id = usize::from(parts.first().is_some_and(|p| !p.split(' ').next().unwrap_or("").contains('=')));
    for part in parts.iter().skip(id) {
        if out.len() >= MAX_RESULTS {
            break;
        }
        let mut words = part.split(' ');
        let Some((method, result)) = words.next().and_then(|w| w.split_once('=')) else { continue };
        let method = method.split('/').next().unwrap_or("").to_ascii_lowercase();
        let result = result.to_ascii_lowercase();
        let word = |s: &str| !s.is_empty() && s.len() <= 32 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !word(&method) || !word(&result) {
            continue;
        }
        let props = words
            .filter_map(|w| w.split_once('='))
            .filter(|(k, _)| k.len() <= 64)
            .map(|(k, v)| (k.to_ascii_lowercase(), v.to_owned()))
            .collect();
        out.push(AuthResult { method, result, props });
    }
    out
}

// ------------------------------------------------------- spam verdicts

/// The rules of a Stalwart `X-Spam-Result`: `NAME (score), …`. An item
/// that is not exactly that is skipped.
fn spam_rules(report: &str) -> Vec<(String, f64)> {
    let mut out = Vec::new();
    for item in head(report, MAX_HEADER).split(',') {
        if out.len() >= 4096 {
            break;
        }
        let item = item.trim();
        let Some((name, rest)) = item.split_once('(') else { continue };
        let name = name.trim();
        let Some(score) = rest.trim().strip_suffix(')') else { continue };
        let name_ok = (1..=64).contains(&name.len())
            && name.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
        if let (true, Some(s)) = (name_ok, number(score)) {
            out.push((name.to_owned(), s));
        }
    }
    out
}

/// The score of a Stalwart `X-Spam-Score` (`spam, score=8.50`) or a bare
/// number.
fn score_value(h: &str) -> Option<f64> {
    let h = head(h, 256);
    let lower = h.to_ascii_lowercase();
    match lower.find("score=") {
        Some(at) => {
            let v = &h[at + 6..];
            number(v.split([',', ';', ' ', '\t', '\r', '\n']).next().unwrap_or(""))
        }
        None => number(h.trim()),
    }
}

/// A plain decimal number of sane size.
fn number(s: &str) -> Option<f64> {
    let s = s.trim();
    let ok = !s.is_empty()
        && s.len() <= 16
        && s.bytes().all(|b| b.is_ascii_digit() || b == b'.' || b == b'-' || b == b'+');
    s.parse::<f64>().ok().filter(|v| ok && v.is_finite() && v.abs() < 100_000.0)
}

/// The fields of `X-Forefront-Antispam-Report`: `KEY:VALUE;…`, keys upper
/// case, values of letters, digits and `_` only.
fn forefront(report: &str) -> Vec<(String, String)> {
    head(report, MAX_HEADER)
        .split(';')
        .take(128)
        .filter_map(|f| f.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_uppercase(), v.trim().to_owned()))
        .filter(|(k, v)| {
            k.len() <= 16 && v.len() <= 16 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
        .collect()
}

// --------------------------------------------------------- unsubscribe

/// The one-click unsubscribe URL (RFC 8058) the junk list may use, or
/// `None` when unsubscribing would not be trustworthy. All must hold:
///
/// - `List-Unsubscribe` has an `https:` URL (a `mailto:` one is never
///   used, and alone never counts) to an ordinary public host name: not
///   an IP literal in any spelling, not `localhost` or a name under
///   `.local`, `.internal`, `.lan`, `.home.arpa`, with no user part and no
///   port but `:443`;
/// - `List-Unsubscribe-Post` is exactly `List-Unsubscribe=One-Click`;
/// - each of the two appears once: a value holding several (one per line,
///   as the converters store them) offers nothing;
/// - `Authentication-Results` has `dkim=pass` with a `header.d` (or
///   `header.i`) aligned with the `From` domain (the same domain or a
///   parent of it, relaxed alignment), and DMARC did not fail;
/// - the signature that passed covers both `List-Unsubscribe` and
///   `List-Unsubscribe-Post` in its `h=` tag. When the result names one
///   stored signature of its domain uniquely (`header.s` and/or
///   `header.b`), that one must; when it does not, every stored signature
///   of that domain must; when it names none of them, nothing is offered.
///
/// Every stored signature must be readable (a `d=` domain, at most 16 KiB),
/// and at most 16 may be stored:
/// one that cannot be read might be the one that passed. With no
/// signatures stored, nothing is offered. The first `https:` URL is the
/// one used, at most 2048 characters.
pub fn unsubscribe(
    list_unsubscribe: Option<&str>,
    list_unsubscribe_post: Option<&str>,
    authentication_results: Option<&str>,
    dkim_signatures: &[String],
    from: &str,
) -> Option<String> {
    let (list_unsubscribe, list_unsubscribe_post) = (list_unsubscribe?, list_unsubscribe_post?);
    // Two links, or two answers to whether one click is enough: which one
    // the sender's signature vouched for cannot be told.
    if instances(list_unsubscribe) != 1 || instances(list_unsubscribe_post) != 1 {
        return None;
    }
    let url = https_url(list_unsubscribe)?;
    if list_unsubscribe_post.trim() != "List-Unsubscribe=One-Click" {
        return None;
    }
    let from = from_domain(from)?;
    let auth = auth_results(authentication_results?);
    if auth.iter().any(|r| r.method == "dmarc" && r.result == "fail") {
        return None;
    }
    if dkim_signatures.len() > MAX_SIGNATURES {
        return None;
    }
    let sigs: Vec<Signature> = dkim_signatures.iter().map(|s| signature(s)).collect::<Option<_>>()?;
    let trusted = auth
        .iter()
        .filter(|r| r.method == "dkim" && r.result == "pass")
        .any(|r| passed_signature_covers(r, &sigs, &from));
    trusted.then_some(url)
}

/// How many headers a stored value holds. The converters keep every
/// instance of a header unfolded, one per line, an empty instance as an
/// empty line (`doormat_net::header_instances`), so nothing is trimmed
/// before counting: an empty first or last line is a header too. A value
/// with a CR in it was stored raw, before they did: there a line that
/// starts with white space continues the one before it (a fold).
fn instances(value: &str) -> usize {
    let value = if value.contains('\r') { value.trim() } else { value };
    1 + value
        .split('\n')
        .skip(1)
        .filter(|line| !line.starts_with([' ', '\t']))
        .count()
}

/// Whether the stored signature behind one `dkim=pass` result covers the
/// unsubscribe headers: the one the result names, if it names exactly one
/// of its domain, else every one of its domain.
fn passed_signature_covers(r: &AuthResult, sigs: &[Signature], from: &str) -> bool {
    let Some(d) = r.dkim_domain() else { return false };
    let by_d = r.prop("header.d").is_some();
    // `header.i` may name a subdomain of the signing domain.
    let of_domain: Vec<&Signature> = sigs
        .iter()
        .filter(|s| s.d == d || (!by_d && d.ends_with(&format!(".{}", s.d))))
        .filter(|s| aligned(&s.d, from))
        .collect();
    if of_domain.is_empty() {
        return false;
    }
    let selector = r.prop("header.s");
    // RFC 6008: fewer than 8 characters of `b=` identify nothing.
    let b = r.prop("header.b").filter(|b| b.len() >= 8);
    if selector.is_some() || b.is_some() {
        let mut named = of_domain.iter().filter(|s| {
            selector.is_none_or(|sel| sel.eq_ignore_ascii_case(&s.s)) && b.is_none_or(|b| s.b.starts_with(b))
        });
        match (named.next(), named.next()) {
            (None, _) => return false,
            (Some(s), None) => return s.covers_unsubscribe,
            _ => {}
        }
    }
    of_domain.iter().all(|s| s.covers_unsubscribe)
}

/// Relaxed alignment: the signing domain is the `From` domain or a parent
/// of it.
fn aligned(d: &str, from: &str) -> bool {
    from == d || from.strip_suffix(d).is_some_and(|rest| rest.ends_with('.'))
}

/// The domain of the sender's address (`a@b.example`, or `Name <a@b>`).
fn from_domain(from: &str) -> Option<String> {
    let from = head(from, 1024).trim();
    let addr = match (from.rfind('<'), from.rfind('>')) {
        (Some(a), Some(b)) if a < b => &from[a + 1..b],
        _ => from,
    };
    let (local, d) = addr.trim().rsplit_once('@')?;
    if local.is_empty() {
        return None;
    }
    domain(d)
}

/// The first `https:` URL of a `List-Unsubscribe` value
/// (`<mailto:…>, <https://…>`), folding whitespace inside the brackets
/// removed.
fn https_url(header: &str) -> Option<String> {
    let mut rest = head(header, MAX_HEADER);
    while let Some(open) = rest.find('<') {
        let after = &rest[open + 1..];
        let close = after.find('>')?;
        let uri: String = after[..close].chars().filter(|c| !c.is_whitespace()).collect();
        rest = &after[close + 1..];
        if let Some(rest) = uri.get(..8).filter(|s| s.eq_ignore_ascii_case("https://")).and(uri.get(8..)) {
            return valid_https(rest);
        }
    }
    None
}

/// `https://` and what follows, when it is a URL worth posting to: no user
/// part (`https://bank.example@evil.example/` hides its host), no port but
/// the default `:443`, and a [`public_host`].
fn valid_https(rest: &str) -> Option<String> {
    let safe = |b: u8| b.is_ascii_graphic() && !matches!(b, b'"' | b'<' | b'>' | b'\\' | b'`' | b'{' | b'}' | b'^' | b'|');
    if rest.len() + 8 > MAX_URL || !rest.bytes().all(safe) {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return None;
    }
    let host = match authority.split_once(':') {
        Some((h, "443")) => h,
        Some(_) => return None,
        None => authority,
    };
    public_host(host).then(|| format!("https://{rest}"))
}

/// Suffixes of names that resolve only inside a network (and `arpa`,
/// which is not for web hosts, `home.arpa` among it).
const PRIVATE_SUFFIXES: [&str; 6] = ["localhost", "local", "internal", "lan", "localdomain", "arpa"];

/// Whether a URL's host is an ordinary public host name: ASCII letters,
/// digits and inner hyphens in labels of 1 to 63 (punycode `xn--` labels
/// included), at least two labels, no trailing dot, at most 253
/// characters. Not an IP literal in any spelling: no brackets, and the
/// last label is not a number (all digits, or `0x` and hex digits), which
/// rules out `192.0.2.1`, `127.1`, `0177.0.0.1`, `0x7f.0.0.1` and
/// `2130706433`, as URL parsers read them all as IPv4. Not `localhost`, nor
/// under `.local`, `.internal`, `.lan`, `.localdomain`, `.arpa`. The
/// network layer checks the addresses it resolves to separately.
fn public_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    if h.len() > 253 || h.ends_with('.') {
        return false;
    }
    let label = |l: &str| {
        (1..=63).contains(&l.len())
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    if !h.contains('.') || !h.split('.').all(label) {
        return false;
    }
    let last = h.rsplit('.').next().unwrap_or("");
    let number = last.bytes().all(|b| b.is_ascii_digit())
        || last.strip_prefix("0x").is_some_and(|x| x.bytes().all(|b| b.is_ascii_hexdigit()));
    !number && !PRIVATE_SUFFIXES.iter().any(|s| h == *s || h.strip_suffix(s).is_some_and(|r| r.ends_with('.')))
}

/// What the unsubscribe check needs of a `DKIM-Signature`.
struct Signature {
    /// The signing domain, lower case.
    d: String,
    /// The selector.
    s: String,
    /// The signature, whitespace removed.
    b: String,
    /// A well-formed version 1 signature whose `h=` lists `From`,
    /// `List-Unsubscribe` and `List-Unsubscribe-Post`.
    covers_unsubscribe: bool,
}

/// Reads a `DKIM-Signature` value's tags (RFC 6376 tag list: `tag=value`
/// separated by `;`, folding whitespace around them, and inside `b=`).
/// `None` when it cannot be read: no `d=` domain, longer than
/// [`MAX_HEADER`], or more than 64 tags. A signature that reads but is not
/// well formed (a repeated tag, a part without `=`, a version other than 1,
/// no `h=`, or an `h=` that is not a list of header names) covers nothing.
fn signature(value: &str) -> Option<Signature> {
    if value.len() > MAX_HEADER {
        return None;
    }
    let mut seen: Vec<&str> = Vec::new();
    let mut well_formed = true;
    let (mut d, mut s, mut b, mut h, mut v) = (None, None, None, None, None);
    for (i, tag) in value.split(';').enumerate() {
        if i >= 64 {
            return None;
        }
        let Some((name, val)) = tag.split_once('=') else {
            // Only a trailing `;` may leave an empty part.
            well_formed &= tag.trim().is_empty();
            continue;
        };
        let name = name.trim();
        if seen.contains(&name) {
            well_formed = false;
            continue;
        }
        seen.push(name);
        let val = val.trim();
        match name {
            "d" => d = Some(val),
            "s" => s = Some(val),
            "b" => b = Some(val),
            "h" => h = Some(val),
            "v" => v = Some(val),
            _ => {}
        }
    }
    let covers = well_formed && v == Some("1") && h.is_some_and(covers_unsubscribe);
    Some(Signature {
        d: domain(d?)?,
        s: s.unwrap_or("").to_owned(),
        b: b.unwrap_or("").chars().filter(|c| !c.is_whitespace()).collect(),
        covers_unsubscribe: covers,
    })
}

/// Whether an `h=` value lists `From`, `List-Unsubscribe` and
/// `List-Unsubscribe-Post`: header names (printable ASCII but `:`)
/// separated by `:` with folding whitespace around them only, compared
/// without case. An empty or broken name makes the list mean nothing.
fn covers_unsubscribe(h: &str) -> bool {
    let mut has = [false; 3];
    for name in h.split(':') {
        let name = name.trim_matches(|c: char| c.is_ascii_whitespace());
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_graphic()) {
            return false;
        }
        for (i, want) in ["from", "list-unsubscribe", "list-unsubscribe-post"].into_iter().enumerate() {
            has[i] |= name.eq_ignore_ascii_case(want);
        }
    }
    has == [true; 3]
}

#[cfg(test)]
mod tests {
    //! Every header here is invented: no real sender, server or key.

    use super::*;

    const GMAIL_PASS: &str = "mx.google.com;\r\n       dkim=pass header.i=@shop.example header.s=s1 header.b=AbCdEf12;\r\n       spf=pass (google.com: domain of bounce@mail.shop.example designates 192.0.2.1 as permitted sender) smtp.mailfrom=bounce@mail.shop.example;\r\n       dmarc=pass (p=REJECT sp=REJECT dis=NONE) header.from=shop.example";

    const SIG: &str = "v=1; a=rsa-sha256; c=relaxed/relaxed; d=shop.example; s=s1;\r\n\th=From:To:Subject:Date:List-Unsubscribe:\r\n\t List-Unsubscribe-Post:Message-ID; bh=abc=;\r\n\tb=AbCdEf12 34567890==";

    fn lines(r: &Reasons) -> Vec<&str> {
        r.lines.iter().map(String::as_str).collect()
    }

    // ---------------------------------------------------------- reasons

    #[test]
    fn gmail_all_pass_as_the_prototype_shows() {
        let r = reasons(Provider::Gmail, None, None, Some(GMAIL_PASS)).unwrap();
        assert_eq!(r.source, "Gmail");
        assert_eq!(lines(&r), ["Gmail does not say why", "SPF pass", "DKIM pass (shop.example)", "DMARC pass"]);
        assert_eq!(r.row_line(), "Gmail: SPF pass");
    }

    #[test]
    fn gmail_failing_first() {
        let h = "mx.google.com; spf=fail (google.com: domain of x@signals.example does not designate 192.0.2.9) smtp.mailfrom=x@signals.example; dmarc=fail (p=NONE) header.from=signals.example";
        let r = reasons(Provider::Gmail, None, None, Some(h)).unwrap();
        assert_eq!(lines(&r), ["Gmail does not say why", "SPF fail", "DKIM none", "DMARC fail"]);
        assert_eq!(r.row_line(), "Gmail: SPF fail");
        // A failing DKIM after a passing SPF is the summary.
        let h = "mx.google.com; dkim=fail header.d=shop.example; spf=pass smtp.mailfrom=a@shop.example; dmarc=pass";
        let r = reasons(Provider::Gmail, None, None, Some(h)).unwrap();
        assert_eq!(r.summary, "DKIM fail (shop.example)");
        let h = "mx.google.com; spf=softfail smtp.mailfrom=a@b.example";
        assert_eq!(reasons(Provider::Gmail, None, None, Some(h)).unwrap().summary, "SPF softfail");
    }

    #[test]
    fn gmail_with_nothing_to_say() {
        assert_eq!(reasons(Provider::Gmail, None, None, None), None);
        assert_eq!(reasons(Provider::Gmail, None, None, Some("mx.google.com; none")), None);
        assert_eq!(reasons(Provider::Gmail, None, None, Some("")), None);
        assert_eq!(reasons(Provider::Gmail, None, None, Some("mx.google.com; iprev=pass")), None);
    }

    #[test]
    fn gmail_prefers_a_passing_dkim_and_the_mailfrom_spf() {
        let h = "mail.example.net; dkim=fail header.d=other.example; dkim=pass header.d=shop.example header.s=a; spf=none smtp.helo=mx.shop.example; spf=pass smtp.mailfrom=a@shop.example";
        let r = reasons(Provider::Gmail, None, None, Some(h)).unwrap();
        assert_eq!(lines(&r)[1..3], ["SPF pass", "DKIM pass (shop.example)"]);
    }

    #[test]
    fn auth_results_folded_commented_and_odd() {
        let h = "MX.Example.NET 1;\r\n DKIM=Pass (good (nested; with) \\) escape) Header.D=Shop.EXAMPLE;\n\tSPF = SoftFail smtp.mailfrom=\"a;b\"@shop.example; dmarc=pass";
        let a = auth_results(h);
        assert_eq!(a.len(), 3);
        assert_eq!((a[0].method.as_str(), a[0].result.as_str()), ("dkim", "pass"));
        assert_eq!(a[0].dkim_domain().as_deref(), Some("shop.example"));
        assert_eq!((a[1].method.as_str(), a[1].result.as_str()), ("spf", "softfail"));
        assert_eq!(a[1].prop("smtp.mailfrom"), Some("a;b@shop.example"));
        // A comment cannot carry a property.
        let a = auth_results("mx.example; dkim=pass (header.d=evil.example)");
        assert_eq!(a[0].dkim_domain(), None);
        // A version on the method.
        assert_eq!(auth_results("mx.example; dkim/1=pass header.d=a.example")[0].method, "dkim");
    }

    #[test]
    fn stalwart_rules_as_the_prototype_shows() {
        let report = "RBL_SPAMHAUS_CSS (2.00), DMARC_POLICY_REJECT (2.00),\r\n\tPHISHING_SUBJECT (3.50), DKIM_ALLOW (-0.20), ARC_NA (0.00)";
        let r = reasons(Provider::Jmap, Some(report), Some("spam, score=8.50"), None).unwrap();
        assert_eq!(r.source, "Stalwart");
        assert_eq!(
            lines(&r),
            ["PHISHING_SUBJECT (3.50)", "RBL_SPAMHAUS_CSS (2.00)", "DMARC_POLICY_REJECT (2.00)", "score 8.50"]
        );
        assert_eq!(r.row_line(), "Stalwart: PHISHING_SUBJECT (3.50)");
    }

    #[test]
    fn stalwart_score_only_and_nothing() {
        let ham = "DMARC_POLICY_ALLOW (-0.50), DKIM_ALLOW (-0.20), ARC_NA (0.00)";
        let r = reasons(Provider::Jmap, Some(ham), Some("ham, score=-0.70"), None).unwrap();
        assert_eq!(lines(&r), ["score -0.70"]);
        assert_eq!(reasons(Provider::Jmap, Some(ham), None, None), None);
        assert_eq!(reasons(Provider::Jmap, None, None, Some(GMAIL_PASS)), None);
        assert_eq!(reasons(Provider::Jmap, Some("not a report"), Some("whatever"), None), None);
        assert_eq!(reasons(Provider::Jmap, None, Some("13.69"), None).unwrap().summary, "score 13.69");
    }

    #[test]
    fn stalwart_odd_items_are_skipped() {
        let report = "GOOD_RULE (1.5), bad rule (9.00), <script> (5.00), NO_SCORE, HUGE (1e300), NAN_RULE (NaN), X (4)";
        let r = reasons(Provider::Jmap, Some(report), None, None).unwrap();
        assert_eq!(lines(&r), ["X (4.00)", "GOOD_RULE (1.50)"]);
        // Many rules are cut.
        let many: Vec<String> = (0..100).map(|i| format!("RULE_{i} ({}.00)", i + 1)).collect();
        let r = reasons(Provider::Jmap, Some(&many.join(", ")), None, None).unwrap();
        assert_eq!(r.lines.len(), MAX_RULES);
        assert_eq!(r.summary, "RULE_99 (100.00)");
    }

    #[test]
    fn microsoft_as_the_prototype_shows() {
        let report = "CIP:192.0.2.7;CTRY:UA;LANG:uk;SCL:5;SRV:BULK;IPV:NLI;SFV:SPM;H:mail.accounting.example;PTR:mail.accounting.example;CAT:BULK;SFTY:;SFS:(13230040)(4636009);DIR:INB;";
        let auth = "spf=pass (sender IP is 192.0.2.7) smtp.mailfrom=accounting.example; dkim=none (message not signed) header.d=none;dmarc=none action=none header.from=accounting.example;compauth=pass reason=102";
        // Microsoft's header has no server id first.
        let r = reasons(Provider::Microsoft, Some(report), None, Some(auth)).unwrap();
        assert_eq!(r.source, "Microsoft");
        assert_eq!(lines(&r), ["Category: BULK", "Verdict: spam (SFV:SPM)", "SPF pass, DKIM none"]);
        assert_eq!(r.row_line(), "Microsoft: Category: BULK");
        let r = reasons(Provider::Microsoft, Some("SFV:XYZ;CAT:<b>"), None, None).unwrap();
        assert_eq!(lines(&r), ["Verdict: SFV:XYZ"]);
        assert_eq!(reasons(Provider::Microsoft, None, None, None), None);
    }

    // ------------------------------------------------------ unsubscribe

    fn unsub(lu: &str, post: &str, auth: &str, sigs: &[&str], from: &str) -> Option<String> {
        let sigs: Vec<String> = sigs.iter().map(|s| (*s).to_owned()).collect();
        unsubscribe(Some(lu), Some(post), Some(auth), &sigs, from)
    }

    const LU: &str = "<mailto:unsub@shop.example?subject=unsubscribe>,\r\n <https://shop.example/u/abc123?l=1>";
    const POST: &str = "List-Unsubscribe=One-Click";

    #[test]
    fn trustworthy_one_click() {
        assert_eq!(unsub(LU, POST, GMAIL_PASS, &[SIG], "promo@shop.example").as_deref(), Some("https://shop.example/u/abc123?l=1"));
        // From a subdomain of the signing domain (relaxed alignment).
        assert!(unsub(LU, POST, GMAIL_PASS, &[SIG], "news@mail.shop.example").is_some());
        // Case and folding inside the URL's brackets.
        let lu = "<HTTPS://shop.example/u/\r\n abc>";
        assert_eq!(unsub(lu, POST, GMAIL_PASS, &[SIG], "Promo@Shop.Example").as_deref(), Some("https://shop.example/u/abc"));
        // The signature found by selector among several for the domain.
        let other = "v=1; d=shop.example; s=s2; h=From:To; b=zzzzzzzz";
        assert!(unsub(LU, POST, GMAIL_PASS, &[other, SIG], "promo@shop.example").is_some());
    }

    #[test]
    fn never_mailto_or_http() {
        assert_eq!(unsub("<mailto:unsub@shop.example>", POST, GMAIL_PASS, &[SIG], "promo@shop.example"), None);
        assert_eq!(unsub("<http://shop.example/u/abc>", POST, GMAIL_PASS, &[SIG], "promo@shop.example"), None);
        assert_eq!(unsub("https://shop.example/u/abc", POST, GMAIL_PASS, &[SIG], "promo@shop.example"), None);
        assert_eq!(unsub("<javascript:alert(1)>", POST, GMAIL_PASS, &[SIG], "promo@shop.example"), None);
    }

    #[test]
    fn nothing_when_either_header_appears_twice() {
        // As the converters store several: one per line.
        let two = "<https://shop.example/u/abc123?l=1>\n<https://shop.example/u/other>";
        assert_eq!(unsub(two, POST, GMAIL_PASS, &[SIG], "promo@shop.example"), None);
        let same_twice = "<https://shop.example/u/abc123?l=1>\n<https://shop.example/u/abc123?l=1>";
        assert_eq!(unsub(same_twice, POST, GMAIL_PASS, &[SIG], "promo@shop.example"), None);
        assert_eq!(unsub(LU, "List-Unsubscribe=One-Click\nList-Unsubscribe=One-Click", GMAIL_PASS, &[SIG], "promo@shop.example"), None);
        assert_eq!(unsub(LU, "List-Unsubscribe=One-Click\nx=1", GMAIL_PASS, &[SIG], "promo@shop.example"), None);
        // An empty second (or first) instance is still a second header.
        let one = "<https://shop.example/u/abc123?l=1>";
        assert!(unsub(one, POST, GMAIL_PASS, &[SIG], "promo@shop.example").is_some());
        assert_eq!(unsub(&format!("{one}\n"), POST, GMAIL_PASS, &[SIG], "promo@shop.example"), None);
        assert_eq!(unsub(&format!("\n{one}"), POST, GMAIL_PASS, &[SIG], "promo@shop.example"), None);
        assert_eq!(unsub(one, "List-Unsubscribe=One-Click\n", GMAIL_PASS, &[SIG], "promo@shop.example"), None);
        assert_eq!(unsub(one, "\nList-Unsubscribe=One-Click", GMAIL_PASS, &[SIG], "promo@shop.example"), None);
        // A fold (a line starting with white space) is one header.
        assert!(unsub("<mailto:u@shop.example>,\r\n <https://shop.example/u/abc123?l=1>", POST, GMAIL_PASS, &[SIG], "promo@shop.example").is_some());
        assert!(unsub(LU, POST, GMAIL_PASS, &[SIG], "promo@shop.example").is_some());
    }

    #[test]
    fn needs_the_one_click_post_header() {
        assert_eq!(unsub(LU, "", GMAIL_PASS, &[SIG], "promo@shop.example"), None);
        assert_eq!(unsub(LU, "List-Unsubscribe=One-Click; x=1", GMAIL_PASS, &[SIG], "promo@shop.example"), None);
        assert_eq!(unsubscribe(Some(LU), None, Some(GMAIL_PASS), &[SIG.to_owned()], "promo@shop.example"), None);
        assert!(unsub(LU, " List-Unsubscribe=One-Click\r\n", GMAIL_PASS, &[SIG], "promo@shop.example").is_some());
    }

    #[test]
    fn needs_an_aligned_dkim_pass() {
        // Another domain signed it (an ESP's own key).
        let esp = "mx.google.com; dkim=pass header.d=esp.example header.s=s1 header.b=AbCdEf12; dmarc=pass";
        let esp_sig = SIG.replace("d=shop.example", "d=esp.example");
        assert_eq!(unsub(LU, POST, esp, &[&esp_sig], "promo@shop.example"), None);
        // A look-alike domain is not a parent.
        let look = "mx.google.com; dkim=pass header.d=hop.example header.s=s1 header.b=AbCdEf12";
        let look_sig = SIG.replace("d=shop.example", "d=hop.example");
        assert_eq!(unsub(LU, POST, look, &[&look_sig], "promo@shop.example"), None);
        // The From domain is the parent of the signing domain: not aligned
        // by this rule.
        let sub = "mx.google.com; dkim=pass header.d=mail.shop.example header.s=s1 header.b=AbCdEf12";
        let sub_sig = SIG.replace("d=shop.example", "d=mail.shop.example");
        assert_eq!(unsub(LU, POST, sub, &[&sub_sig], "promo@shop.example"), None);
        // Failing, or no DKIM at all.
        let fail = GMAIL_PASS.replace("dkim=pass", "dkim=fail");
        assert_eq!(unsub(LU, POST, &fail, &[SIG], "promo@shop.example"), None);
        assert_eq!(unsub(LU, POST, "mx.google.com; spf=pass; dmarc=pass", &[SIG], "promo@shop.example"), None);
        // A pass only in a comment, or as the server id.
        assert_eq!(unsub(LU, POST, "mx.google.com; spf=pass (dkim=pass header.d=shop.example)", &[SIG], "promo@shop.example"), None);
        assert_eq!(unsub(LU, POST, "dkim pass header.d=shop.example", &[SIG], "promo@shop.example"), None);
        assert_eq!(unsubscribe(Some(LU), Some(POST), None, &[SIG.to_owned()], "promo@shop.example"), None);
    }

    #[test]
    fn dmarc_must_not_fail() {
        let h = GMAIL_PASS.replace("dmarc=pass", "dmarc=fail");
        assert_eq!(unsub(LU, POST, &h, &[SIG], "promo@shop.example"), None);
        let h = GMAIL_PASS.replace("dmarc=pass", "dmarc=none");
        assert!(unsub(LU, POST, &h, &[SIG], "promo@shop.example").is_some());
    }

    #[test]
    fn the_signature_must_cover_the_unsubscribe_headers() {
        assert_eq!(unsubscribe(Some(LU), Some(POST), Some(GMAIL_PASS), &[], "promo@shop.example"), None);
        let partial = SIG.replace("List-Unsubscribe-Post:", "");
        assert_eq!(unsub(LU, POST, GMAIL_PASS, &[&partial], "promo@shop.example"), None);
        // Only the signature the result names counts: a different selector
        // or signature that covers them proves nothing.
        let other_sel = SIG.replace("s=s1", "s=s9");
        assert_eq!(unsub(LU, POST, GMAIL_PASS, &[&other_sel], "promo@shop.example"), None);
        let other_b = SIG.replace("b=AbCdEf12", "b=ZZZZZZZZ");
        assert_eq!(unsub(LU, POST, GMAIL_PASS, &[&other_b], "promo@shop.example"), None);
        // Wrong version.
        let v2 = SIG.replace("v=1", "v=2");
        assert_eq!(unsub(LU, POST, GMAIL_PASS, &[&v2], "promo@shop.example"), None);
        // header.d without selector or b: every signature of that domain
        // must cover them.
        let bare = "mx.example; dkim=pass header.d=shop.example";
        assert!(unsub(LU, POST, bare, &[SIG], "promo@shop.example").is_some());
        let other = "v=1; d=shop.example; s=s2; h=From:To; b=zzzzzzzz";
        assert_eq!(unsub(LU, POST, bare, &[SIG, other], "promo@shop.example"), None);
    }

    #[test]
    fn hostile_urls_and_senders() {
        let cases = [
            "<https://shop.example@evil.example/u>",
            "<https://shop.example:99999/u>",
            "<https://shop.example:x/u>",
            "<https://[::1]/u>",
            "<https://localhost/u>",
            "<https:///u>",
            "<https://shop.example/u\"onclick>",
            "<https://shop.example/u\u{0}>",
            "<https://shop.еxample/u>",
        ];
        for lu in cases {
            assert_eq!(unsub(lu, POST, GMAIL_PASS, &[SIG], "promo@shop.example"), None, "{lu}");
        }
        let long = format!("<https://shop.example/{}>", "a".repeat(MAX_URL));
        assert_eq!(unsub(&long, POST, GMAIL_PASS, &[SIG], "promo@shop.example"), None);
        for from in ["", "promo", "@shop.example", "promo@", "promo@shop", "promo@shop..example", "promo@-shop.example"] {
            assert_eq!(unsub(LU, POST, GMAIL_PASS, &[SIG], from), None, "{from}");
        }
        // A display form still gives its domain.
        assert!(unsub(LU, POST, GMAIL_PASS, &[SIG], "Shop <promo@shop.example>").is_some());
        // Only the default port.
        assert!(unsub("<https://shop.example:443/u>", POST, GMAIL_PASS, &[SIG], "promo@shop.example").is_some());
        assert_eq!(unsub("<https://shop.example:8443/u>", POST, GMAIL_PASS, &[SIG], "promo@shop.example"), None);
    }

    #[test]
    fn url_hosts() {
        let cases: &[(&str, bool)] = &[
            // Ordinary host names.
            ("shop.example", true),
            ("SHOP.Example", true),
            ("mail.shop.example", true),
            ("123.shop.example", true),
            ("my-shop.example", true),
            ("xn--80ak6aa92e.example", true),
            ("mail.xn--p1ai", true),
            ("shop.example:443", true),
            // IPv4 in every spelling a URL parser reads.
            ("192.0.2.1", false),
            ("127.1", false),
            ("127.0.1", false),
            ("0177.0.0.1", false),
            ("0x7f.0.0.1", false),
            ("0x7F.1", false),
            ("127.0.0.0x1", false),
            ("127.0.0.0x", false),
            ("0x7f000001", false),
            ("2130706433", false),
            ("shop.example.123", false),
            // IPv6.
            ("[::1]", false),
            ("[2001:db8::1]", false),
            ("[::ffff:127.0.0.1]", false),
            ("::1", false),
            // Names only a local network resolves.
            ("localhost", false),
            ("LOCALHOST", false),
            ("app.localhost", false),
            ("printer.local", false),
            ("api.internal", false),
            ("nas.lan", false),
            ("router.home.arpa", false),
            ("1.0.0.127.in-addr.arpa", false),
            ("box.localdomain", false),
            ("intranet", false),
            // User parts and ports.
            ("user@shop.example", false),
            ("user:pass@shop.example", false),
            ("shop.example:8443", false),
            ("shop.example:80", false),
            ("shop.example:0443", false),
            ("shop.example:443:443", false),
            ("shop.example:", false),
            ("shop.example:x", false),
            // Characters outside a host name.
            ("shop_example.example", false),
            ("shop.example.", false),
            ("shop%2eexample", false),
            ("shop%2Eexample.example", false),
            ("-shop.example", false),
            ("shop-.example", false),
            ("shop..example", false),
            (".shop.example", false),
            ("shop.exam!ple", false),
            ("shop.example;x", false),
            ("shop.example,evil.example", false),
            ("shop.еxample", false),
            ("xn--", false),
            ("", false),
        ];
        for &(host, ok) in cases {
            let lu = format!("<https://{host}/u?x=1>");
            let got = unsub(&lu, POST, GMAIL_PASS, &[SIG], "promo@shop.example");
            assert_eq!(got.is_some(), ok, "{host}");
        }
        let long_label = format!("{}.example", "a".repeat(64));
        assert_eq!(unsub(&format!("<https://{long_label}/u>"), POST, GMAIL_PASS, &[SIG], "promo@shop.example"), None);
        let ok_label = format!("{}.example", "a".repeat(63));
        assert!(unsub(&format!("<https://{ok_label}/u>"), POST, GMAIL_PASS, &[SIG], "promo@shop.example").is_some());
    }

    #[test]
    fn the_signature_that_passed() {
        let covers = |s: &str| format!("v=1; d=shop.example; s={s}; h=From:List-Unsubscribe:List-Unsubscribe-Post; b={s}AAAAAAAAAA");
        let bare = |s: &str| format!("v=1; d=shop.example; s={s}; h=From:To:Subject; b={s}AAAAAAAAAA");
        let (c1, c2, n1, n2) = (covers("s1"), covers("s2"), bare("s1"), bare("s2"));
        let n1_other_b = n1.replace("b=s1", "b=zz");
        let esp_bare = "v=1; d=esp.example; s=s1; h=From; b=s1AAAAAAAAAA";
        let auth = |props: &str| format!("mx.example; dkim=pass {props}; dmarc=pass");
        let cases: &[(&str, &str, &[&str], bool)] = &[
            // The result names one stored signature: that one decides.
            ("named covers, sibling does not", "header.d=shop.example header.s=s1", &[&c1, &n2], true),
            ("named does not, sibling covers", "header.d=shop.example header.s=s2", &[&c1, &n2], false),
            ("named by b only", "header.d=shop.example header.b=s1AAAAAA", &[&c1, &n2], true),
            ("named by b only, does not cover", "header.d=shop.example header.b=s2AAAAAA", &[&c1, &n2], false),
            ("named by selector and b", "header.d=shop.example header.s=s1 header.b=s1AAAAAA", &[&c1, &n1_other_b], true),
            ("selector and b pick the bare one", "header.d=shop.example header.s=s1 header.b=zzAAAAAA", &[&c1, &n1_other_b], false),
            ("named by header.i and selector", "header.i=@shop.example header.s=s1", &[&c1, &n2], true),
            // It names none of them.
            ("named selector not stored", "header.d=shop.example header.s=s9", &[&c1, &c2], false),
            ("named b not stored", "header.d=shop.example header.b=s9AAAAAA", &[&c1, &c2], false),
            // It does not name one: every one of the domain must cover.
            ("domain only, all cover", "header.d=shop.example", &[&c1, &c2], true),
            ("domain only, one does not", "header.d=shop.example", &[&c1, &n2], false),
            ("selector shared, one does not", "header.d=shop.example header.s=s1", &[&c1, &n1_other_b], false),
            ("selector shared, both cover", "header.d=shop.example header.s=s1", &[&c1, &c1], true),
            ("short b names nothing", "header.d=shop.example header.b=s1", &[&c1, &n2], false),
            ("short b, all cover", "header.d=shop.example header.b=s1", &[&c1, &c2], true),
            // Signatures of another domain do not count either way.
            ("an ESP's bare signature", "header.d=shop.example", &[esp_bare, &c1], true),
            ("only an ESP's", "header.d=shop.example", &[esp_bare], false),
            // A second pass for another selector is enough when its own
            // signature covers them.
            ("two passes", "header.d=shop.example header.s=s2; dkim=pass header.d=shop.example header.s=s1", &[&c1, &n2], true),
            // Unreadable or too many stored signatures.
            ("unreadable sibling", "header.d=shop.example header.s=s1", &[&c1, "garbage"], false),
            ("sibling without d", "header.d=shop.example header.s=s1", &[&c1, "v=1; s=s2; h=From"], false),
        ];
        for &(name, props, sigs, ok) in cases {
            let got = unsub(LU, POST, &auth(props), sigs, "promo@shop.example");
            assert_eq!(got.is_some(), ok, "{name}");
        }
        let many: Vec<&str> = std::iter::repeat_n(c1.as_str(), MAX_SIGNATURES + 1).collect();
        assert_eq!(unsub(LU, POST, &auth("header.d=shop.example header.s=s1"), &many, "promo@shop.example"), None);
        let enough: Vec<&str> = std::iter::repeat_n(c1.as_str(), MAX_SIGNATURES).collect();
        assert!(unsub(LU, POST, &auth("header.d=shop.example header.s=s1"), &enough, "promo@shop.example").is_some());
    }

    #[test]
    fn what_h_covers() {
        let cases: &[(&str, bool)] = &[
            ("From:List-Unsubscribe:List-Unsubscribe-Post", true),
            ("from:list-unsubscribe:LIST-UNSUBSCRIBE-POST", true),
            ("List-Unsubscribe-Post:Subject:FROM:List-Unsubscribe", true),
            ("From :\r\n\t List-Unsubscribe\r\n : List-Unsubscribe-Post", true),
            ("From:From:List-Unsubscribe:List-Unsubscribe:List-Unsubscribe-Post", true),
            // Missing one.
            ("From:List-Unsubscribe", false),
            ("From:List-Unsubscribe-Post", false),
            ("List-Unsubscribe:List-Unsubscribe-Post", false),
            ("From:List-Unsubscribe:List-Unsubscribe-Post-X", false),
            ("From:X-List-Unsubscribe:List-Unsubscribe-Post", false),
            // Not a list of header names.
            ("From:List-\r\n Unsubscribe:List-Unsubscribe-Post", false),
            ("From:List Unsubscribe:List-Unsubscribe-Post", false),
            ("From::List-Unsubscribe:List-Unsubscribe-Post", false),
            ("From:List-Unsubscribe:List-Unsubscribe-Post:", false),
            ("From,List-Unsubscribe,List-Unsubscribe-Post", false),
            ("", false),
        ];
        for &(h, ok) in cases {
            let sig = format!("v=1; d=shop.example; s=s1; h={h}; b=AbCdEf12");
            assert_eq!(unsub(LU, POST, GMAIL_PASS, &[&sig], "promo@shop.example").is_some(), ok, "{h:?}");
        }
        // A signature that is not well formed covers nothing.
        let good = "v=1; d=shop.example; s=s1; h=From:List-Unsubscribe:List-Unsubscribe-Post; b=AbCdEf12";
        let bad = [
            good.replace("v=1; ", ""),
            good.replace("v=1", "v=2"),
            good.replace("h=From:", "h=From; h=From:"),
            format!("{good}; h=From"),
            good.replace("s=s1;", "s=s1; junk;"),
            good.replace("h=From:List-Unsubscribe:List-Unsubscribe-Post; ", ""),
            format!("{good}; x={}", "a".repeat(MAX_HEADER)),
            format!("{good}{}", (0..64).map(|i| format!("; x{i}=1")).collect::<String>()),
        ];
        assert!(unsub(LU, POST, GMAIL_PASS, &[good], "promo@shop.example").is_some());
        assert!(unsub(LU, POST, GMAIL_PASS, &[&format!("{good};")], "promo@shop.example").is_some());
        for sig in &bad {
            assert_eq!(unsub(LU, POST, GMAIL_PASS, &[sig], "promo@shop.example"), None, "{sig:.80}");
        }
    }

    #[test]
    fn stalwart_header_i_only() {
        // Stalwart names the signer by `header.i` for some senders.
        let h = "mail.example.net; dkim=pass header.i=@news.shop.example header.s=s1 header.b=AbCdEf12; spf=pass smtp.mailfrom=b@shop.example; dmarc=pass header.from=news.shop.example policy.dmarc=none";
        assert!(unsub(LU, POST, h, &[SIG], "a@news.shop.example").is_some());
    }

    #[test]
    fn prototype_examples() {
        // s1 and s5: Gmail, everything passes, a signed one-click link.
        let r = reasons(Provider::Gmail, None, None, Some(GMAIL_PASS)).unwrap();
        assert_eq!(r.row_line(), "Gmail: SPF pass");
        assert!(unsub(LU, POST, GMAIL_PASS, &[SIG], "promo@shop.example").is_some());
        // s4: nothing passes, nothing to unsubscribe from.
        let s4 = "mx.google.com; spf=fail smtp.mailfrom=vip@signals.example; dkim=none; dmarc=fail header.from=signals.example";
        let r = reasons(Provider::Gmail, None, None, Some(s4)).unwrap();
        assert_eq!(lines(&r), ["Gmail does not say why", "SPF fail", "DKIM none", "DMARC fail"]);
        assert_eq!(unsub("<https://signals.example/u>", POST, s4, &[], "vip@signals.example"), None);
    }
}
