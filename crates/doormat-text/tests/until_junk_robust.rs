//! Hostile and random input for `find_until` and the `junk` module: none of
//! it may panic or take long, and every answer keeps its invariants.

use std::time::{Duration, Instant};

use doormat_text::junk::{Provider, reasons, unsubscribe};
use doormat_text::{DAY, MAX_TEXT, find_until};

/// 24 Nov 2026, 10:00 UTC.
const NOV24: i64 = 1_795_514_400;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }

    fn pieces(&mut self, from: &[&str], n: usize) -> String {
        let mut s = String::new();
        for _ in 0..n {
            s.push_str(from[self.below(from.len())]);
            if self.below(3) > 0 {
                s.push(' ');
            }
        }
        s
    }
}

fn check_until(subject: &str, text: &str, received_at: i64) {
    if let Some(u) = find_until(subject, text, received_at) {
        assert_eq!(u.rem_euclid(DAY), 0, "{u} is not a day");
        let today = received_at.div_euclid(DAY) * DAY;
        assert!(u >= today, "{u} before the arrival day, from {subject:?} / {text:?}");
        assert!(u <= today + 5 * 366 * DAY, "{u} too far ahead");
    }
}

fn check_junk(provider: Provider, a: &str, b: &str, c: &str, sigs: &[String], from: &str) {
    if let Some(r) = reasons(provider, Some(a), Some(b), Some(c)) {
        assert!(!r.lines.is_empty() && !r.summary.is_empty() && !r.source.is_empty());
        assert!(r.lines.iter().all(|l| !l.contains(['\n', '\r'])), "{r:?}");
    }
    if let Some(u) = unsubscribe(Some(a), Some(b), Some(c), sigs, from) {
        assert!(u.starts_with("https://") && !u.contains(char::is_whitespace), "{u:?}");
    }
}

/// Random bytes, read as UTF-8 with replacement characters.
#[test]
fn random_bytes() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let providers = [Provider::Gmail, Provider::Jmap, Provider::Microsoft];
    for i in 0..3_000 {
        let s: Vec<String> = (0..6).map(|_| {
            let n = rng.below(400);
            String::from_utf8_lossy(&rng.bytes(n)).into_owned()
        }).collect();
        let received = match i % 4 {
            0 => NOV24,
            1 => rng.next() as i64,
            2 => -(rng.below(1 << 30) as i64),
            _ => i64::MAX - rng.below(1000) as i64,
        };
        check_until(&s[0], &s[1], received);
        check_junk(providers[i % 3], &s[2], &s[3], &s[4], &[s[5].clone()], &s[0]);
    }
}

/// Random pieces of dated mail and of headers, glued at random.
#[test]
fn random_pieces() {
    const DATES: &[&str] = &[
        "12", "16", "31", "29", "0", "2026", "2027", "26", "Dec", "December", "Feb", "грудня", "декабря", "груд.",
        "until", "valid", "check-in", "check-out", "check", "out", "до", "по", "з", "from", "to", "flight",
        "e-ticket", "delivery", "доставка", "stay", "Wed", "Tue", "середа", "-", "–", ".", "/", ":", ",", "(",
        ")", "07:35", "12.12.2026", "2026-12-16", "12/25/2026", "12-16", "th", "of", "\n", "\n\n", "> ", "😀",
        "\u{0}", "\u{A0}", "р.", "року",
    ];
    const HEADERS: &[&str] = &[
        "mx.example;", "dkim=pass", "dkim=fail", "spf=pass", "dmarc=fail", "dmarc=pass", "header.d=shop.example",
        "header.i=@shop.example", "header.s=s1", "header.b=AbCdEf12", "smtp.mailfrom=a@shop.example", "(", ")",
        "\"", "\\", ";", "=", "\r\n\t", "<https://shop.example/u>", "<mailto:u@shop.example>", "<", ">", ",",
        "List-Unsubscribe=One-Click", "RULE_A (3.50)", "B (-1)", "score=8.50", "CAT:BULK", "SFV:SPM", "v=1",
        "d=shop.example", "s=s1", "b=AbCdEf12", "h=From:List-Unsubscribe:List-Unsubscribe-Post", "😀",
    ];
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    let providers = [Provider::Gmail, Provider::Jmap, Provider::Microsoft];
    for i in 0..10_000 {
        let n = rng.below(10);
        let subject = rng.pieces(DATES, n);
        let n = rng.below(120);
        let text = rng.pieces(DATES, n);
        check_until(&subject, &text, NOV24 + (rng.below(800) as i64 - 400) * DAY);
        let h: Vec<String> = (0..4).map(|_| {
            let n = rng.below(30);
            rng.pieces(HEADERS, n)
        }).collect();
        check_junk(providers[i % 3], &h[0], &h[1], &h[2], &[h[3].clone()], "a@shop.example");
    }
}

/// Inputs built to be slow: each must finish well inside a second.
#[test]
fn hostile_sizes() {
    let cut = |s: String| s[..s.len().min(MAX_TEXT)].to_owned();
    let texts = [
        cut("Valid until 12 Dec ".repeat(60_000)),
        cut("12-".repeat(300_000)),
        cut("1.".repeat(400_000)),
        cut("until ".repeat(150_000) + "12 Dec"),
        cut(".".repeat(MAX_TEXT - 6) + "12 Dec"),
        cut("Check-in\n12 Dec 2026\n".repeat(30_000)),
        cut("Дійсний до 16 грудня 😀 ".repeat(20_000)),
        cut((0..100_000).map(|i| format!("Event {} Jan 2027\n", 1 + i % 28)).collect()),
        cut("7".repeat(MAX_TEXT)),
    ];
    for text in &texts {
        let t = Instant::now();
        check_until("Your flight", text, NOV24);
        assert!(t.elapsed() < Duration::from_secs(2), "slow on input starting {:?}", &text[..40.min(text.len())]);
    }
    let subject = "Valid until 12 Dec ".repeat(100_000);
    let t = Instant::now();
    check_until(&subject, &subject, NOV24);
    assert!(t.elapsed() < Duration::from_secs(2));

    let big = |s: &str, n: usize| s.repeat(n);
    let headers = [
        big("(", 500_000),
        big("\"", 500_000),
        big("mx.example; dkim=pass header.d=shop.example; ", 50_000),
        big("RULE_A (3.50), ", 100_000),
        big("<https://shop.example/u>, ", 50_000),
        big("h=List-Unsubscribe:", 100_000),
        big("\\", 500_000),
    ];
    let sigs: Vec<String> = headers.to_vec();
    for h in &headers {
        let t = Instant::now();
        check_junk(Provider::Gmail, h, h, h, &sigs, "a@shop.example");
        check_junk(Provider::Jmap, h, h, h, &sigs, h);
        check_junk(Provider::Microsoft, h, h, h, &sigs, h);
        assert!(t.elapsed() < Duration::from_secs(2), "slow on header starting {:?}", &h[..20]);
    }
}
