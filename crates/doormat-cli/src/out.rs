//! Terminal output: dates in local time, rows cut to the terminal width.

use std::io::IsTerminal;

use doormat_core::{FileHit, Location, MessageSummary, Person};

/// Whether text may keep its line breaks when printed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Lines {
    /// A message body: `\n` and `\t` stay.
    Keep,
    /// A header, name or list cell: line breaks and tabs become spaces.
    Single,
}

/// Text from a sender (subjects, names, addresses, file names, the spam
/// report, URLs, bodies, server messages) made safe for a terminal. Every
/// control character (C0 and C1, ESC and DEL included) and every
/// bidirectional formatting character is shown as a visible escape such as
/// `\x1b` or `\u{202e}` instead of being passed through, so mail cannot
/// move the cursor, recolour or retitle the terminal, or reorder what is
/// shown. Every print path of the CLI that shows such text goes through
/// this one function.
pub fn safe(s: &str, lines: Lines) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\n' | '\t' if lines == Lines::Keep => out.push(c),
            '\n' | '\t' | '\r' if lines == Lines::Single => out.push(' '),
            c if c.is_control() => {
                let n = u32::from(c);
                if n < 0x80 {
                    out.push_str(&format!("\\x{n:02x}"));
                } else {
                    out.push_str(&format!("\\u{{{n:x}}}"));
                }
            }
            '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            | '\u{2028}' | '\u{2029}' => out.push_str(&format!("\\u{{{:x}}}", u32::from(c))),
            c => out.push(c),
        }
    }
    out
}

/// [`safe`] for one line.
pub fn line(s: &str) -> String {
    safe(s, Lines::Single)
}

/// A broken-down local time.
pub struct Local {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    /// Seconds east of UTC.
    pub offset: i64,
}

/// `ts` in the system's time zone.
pub fn local(ts: i64) -> Local {
    let t = ts as libc::time_t;
    // SAFETY: `tm` is a plain C struct for which all-zero bytes are a valid
    // value; `localtime_r` only writes into it and reads `t`, both valid for
    // the call. It is the reentrant variant, so no shared static is touched.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let ok = unsafe { !libc::localtime_r(&t, &mut tm).is_null() };
    if !ok {
        return Local {
            year: 1970,
            month: 1,
            day: 1,
            hour: 0,
            minute: 0,
            offset: 0,
        };
    }
    Local {
        year: tm.tm_year + 1900,
        month: (tm.tm_mon + 1) as u32,
        day: tm.tm_mday as u32,
        hour: tm.tm_hour as u32,
        minute: tm.tm_min as u32,
        offset: tm.tm_gmtoff,
    }
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// A short date for a list row (at most 7 characters): the time today,
/// the day this year, else the month.
pub fn short_date(ts: i64, now: i64) -> String {
    let (t, n) = (local(ts), local(now));
    if (t.year, t.month, t.day) == (n.year, n.month, n.day) {
        format!("{:02}:{:02}", t.hour, t.minute)
    } else if t.year == n.year {
        format!("{} {:>2}", MONTHS[(t.month - 1) as usize], t.day)
    } else {
        format!("{}-{:02}", t.year, t.month)
    }
}

/// A full date with its UTC offset, for `show`.
pub fn long_date(ts: i64) -> String {
    let t = local(ts);
    let sign = if t.offset < 0 { '-' } else { '+' };
    let off = t.offset.abs();
    format!(
        "{}-{:02}-{:02} {:02}:{:02} {sign}{:02}:{:02}",
        t.year,
        t.month,
        t.day,
        t.hour,
        t.minute,
        off / 3600,
        off % 3600 / 60
    )
}

/// The terminal's width when stdout is a terminal; `None` when output goes
/// to a file or pipe, where lines are not cut.
pub fn width() -> Option<usize> {
    if !std::io::stdout().is_terminal() {
        return None;
    }
    if let Some(w) = std::env::var("COLUMNS").ok().and_then(|c| c.parse().ok()) {
        return Some(w);
    }
    // SAFETY: TIOCGWINSZ fills a `winsize`, which is valid zeroed; the
    // pointer is to a live local for the duration of the call.
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    let ok = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) } == 0;
    Some(if ok && ws.ws_col > 0 { usize::from(ws.ws_col) } else { 100 })
}

/// `s` cut to `n` characters, with an ellipsis when cut.
pub fn cut(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_owned();
    }
    if n == 0 {
        return String::new();
    }
    let mut out: String = s.chars().take(n - 1).collect();
    out.push('…');
    out
}

/// `s` padded or cut to exactly `n` characters.
pub fn fit(s: &str, n: usize) -> String {
    let c = cut(s, n);
    let len = c.chars().count();
    format!("{c}{}", " ".repeat(n.saturating_sub(len)))
}

/// The sender's name, else address, made safe to print.
pub fn sender(m: &MessageSummary) -> String {
    match (&m.sender_name, &m.sender_email) {
        (Some(n), _) if !n.trim().is_empty() => line(n.trim()),
        (_, Some(e)) => line(e),
        _ => "(no sender)".into(),
    }
}

/// `Name <address>`, made safe to print.
pub fn person(p: &Person) -> String {
    match &p.name {
        Some(n) if !n.trim().is_empty() => line(&format!("{} <{}>", n.trim(), p.email)),
        _ => line(&p.email),
    }
}

pub fn location(l: Location) -> &'static str {
    match l {
        Location::Inbox => "Inbox",
        Location::Dismissed => "Dismissed",
        Location::Junk => "Junk",
        Location::Trash => "Trash",
        Location::Sent => "Sent",
        Location::Drafts => "Drafts",
        Location::Folder => "Folder",
        Location::Nowhere => "No mailbox",
    }
}

pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

/// The width of the id column for these ids.
pub fn id_width(ids: impl Iterator<Item = i64>) -> usize {
    ids.map(|i| i.to_string().len()).max().unwrap_or(1)
}

/// One list or search row:
/// `  id  date    flags  sender  subject — preview  [location]`.
///
/// Flags: `*` unread, `K` kept, `+` has files.
pub fn row(m: &MessageSummary, idw: usize, now: i64, width: Option<usize>, show_location: bool) -> String {
    let flags = format!(
        "{}{}{}",
        if m.seen { ' ' } else { '*' },
        if m.kept { 'K' } else { ' ' },
        if m.has_files { '+' } else { ' ' }
    );
    let tag = if show_location && m.location != Location::Inbox {
        format!("  [{}]", location(m.location))
    } else {
        String::new()
    };
    let subject = if m.subject.trim().is_empty() { "(no subject)".to_owned() } else { line(m.subject.trim()) };
    let head = format!("{:>idw$}  {:<7}  {flags}  {}  ", m.id, short_date(m.received_at, now), fit(&sender(m), 20));
    let mut body = subject;
    if !m.preview.is_empty() {
        body.push_str(" — ");
        body.push_str(&line(&m.preview));
    }
    match width {
        Some(w) => {
            let room = w.saturating_sub(head.chars().count() + tag.chars().count());
            format!("{head}{}{tag}", cut(&body, room))
        }
        None => format!("{head}{body}{tag}"),
    }
}

/// One Files-mode row: message id, date, file name, size, sender, subject.
pub fn file_row(f: &FileHit, idw: usize, now: i64, width: Option<usize>) -> String {
    let name = f.file.name.as_deref().map_or_else(|| "(unnamed)".to_owned(), line);
    let head = format!(
        "{:>idw$}  {:<7}  {}  {:>9}  {}  ",
        f.message.id,
        short_date(f.message.received_at, now),
        fit(&name, 32),
        size(f.file.size),
        fit(&sender(&f.message), 18)
    );
    let subject = line(f.message.subject.trim());
    let subject = subject.as_str();
    match width {
        Some(w) => format!("{head}{}", cut(subject, w.saturating_sub(head.chars().count()))),
        None => format!("{head}{subject}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sender_text_cannot_drive_the_terminal() {
        let evil = "Hi \u{1b}]0;owned\u{7}\u{1b}[31mred\u{1b}[0m \u{9b}2J \u{202e}gpj.exe\r\nX";
        let one = line(evil);
        assert!(!one.chars().any(|c| c.is_control()), "{one:?}");
        assert!(!one.contains('\u{202e}'));
        assert_eq!(one, "Hi \\x1b]0;owned\\x07\\x1b[31mred\\x1b[0m \\u{9b}2J \\u{202e}gpj.exe  X");
        let body = safe("line one\n\tindented\r\u{1b}[2K", Lines::Keep);
        assert_eq!(body, "line one\n\tindented\\x0d\\x1b[2K");

        let m = MessageSummary {
            id: 1,
            account_id: 1,
            received_at: 0,
            sender_name: Some("\u{1b}[5mBank".into()),
            sender_email: None,
            subject: "Pay \u{1b}[31mnow\u{1b}[0m".into(),
            preview: "\u{1b}[2J".into(),
            seen: true,
            kept: false,
            has_files: false,
            file_name: None,
            link: None,
            copy_key: None,
            location: Location::Inbox,
            code: None,
            until: None,
            junk_why: None,
            can_unsubscribe: false,
        };
        let shown = row(&m, 1, 0, Some(200), true);
        assert!(!shown.contains('\u{1b}'), "{shown:?}");
        assert!(shown.contains("Pay \\x1b[31mnow"));
    }

    #[test]
    fn cutting_counts_characters() {
        assert_eq!(cut("Київ", 4), "Київ");
        assert_eq!(cut("Київщина", 4), "Киї…");
        assert_eq!(fit("ab", 4), "ab  ");
        assert_eq!(size(512), "512 B");
        assert_eq!(size(1536), "1.5 KB");
    }

    #[test]
    fn dates_shorten_with_distance() {
        let now = 1_795_420_800; // 2026-11-23 08:00 UTC
        assert_eq!(short_date(now - 60, now).len(), 5);
        assert!(short_date(now - 40 * 86_400, now).starts_with("Oct"));
        assert!(short_date(now - 400 * 86_400, now).starts_with("2025-"));
    }
}
