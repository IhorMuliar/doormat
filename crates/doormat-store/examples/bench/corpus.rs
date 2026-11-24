//! A synthetic mail corpus with a fixed seed.
//!
//! Shape (from the brief and the research notes): four accounts; subjects
//! about 50 characters; readable text with a median of about 2 KB and a long
//! tail capped at 30 KB; about 15% of messages with files; 2% in the inbox,
//! most archived, some junk and trash. Words follow a Zipf law per language
//! (English, Ukrainian, Lithuanian), with order numbers, tracking codes and
//! URLs mixed in, since those are what inflate a real index's vocabulary.

use doormat_model::{Address, AttachmentMeta, FetchedMessage, Mailbox, Role};

/// SplitMix64: small, fast, and the same on every machine.
#[derive(Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed)
    }
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    pub fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    pub fn chance(&mut self, p: f64) -> bool {
        self.unit() < p
    }
    /// Standard normal by Box-Muller.
    pub fn normal(&mut self) -> f64 {
        let u = self.unit().max(1e-12);
        let v = self.unit();
        (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos()
    }
}

/// Words of one language with Zipf frequencies (rank 0 is the most common).
pub struct Vocab {
    pub words: Vec<String>,
    cdf: Vec<f64>,
}

impl Vocab {
    fn new(rng: &mut Rng, size: usize, consonants: &[&str], vowels: &[&str], exponent: f64) -> Self {
        let mut seen = std::collections::HashSet::new();
        let mut words = Vec::with_capacity(size);
        while words.len() < size {
            // Frequent words are short, as in real languages.
            let rank = words.len();
            let syllables = if rank < 50 {
                1 + rng.below(2)
            } else if rank < 2000 {
                2 + rng.below(2)
            } else {
                2 + rng.below(4)
            };
            let mut w = String::new();
            for _ in 0..syllables {
                w.push_str(consonants[rng.below(consonants.len())]);
                w.push_str(vowels[rng.below(vowels.len())]);
                if rng.chance(0.25) {
                    w.push_str(consonants[rng.below(consonants.len())]);
                }
            }
            if seen.insert(w.clone()) {
                words.push(w);
            }
        }
        let mut cdf = Vec::with_capacity(size);
        let mut total = 0.0;
        for r in 0..size {
            total += 1.0 / ((r + 1) as f64).powf(exponent);
            cdf.push(total);
        }
        for c in &mut cdf {
            *c /= total;
        }
        Vocab { words, cdf }
    }

    pub fn sample(&self, rng: &mut Rng) -> &str {
        let u = rng.unit();
        let i = self.cdf.partition_point(|c| *c < u).min(self.words.len() - 1);
        &self.words[i]
    }
}

#[derive(Clone, Copy)]
pub enum Lang {
    En,
    Uk,
    Lt,
}

pub struct Sender {
    pub name: String,
    pub email: String,
    lang: Lang,
}

/// One message's place in the corpus, decided up front so the insertion
/// order can be planned; the content is generated from its own seed.
#[derive(Clone, Copy)]
pub struct Slot {
    pub index: usize,
    pub account: usize,
    pub received_at: i64,
}

pub const ACCOUNTS: usize = 4;
/// "Now" for the corpus: mail spans the eight years before it.
pub const NOW: i64 = 1_790_000_000;
const SPAN: i64 = 8 * 365 * 86_400;

pub struct Corpus {
    seed: u64,
    pub en: Vocab,
    pub uk: Vocab,
    pub lt: Vocab,
    senders: Vec<Sender>,
    sender_cdf: Vec<f64>,
    aliases: Vec<Vec<String>>,
}

pub fn mailboxes() -> Vec<Mailbox> {
    [
        ("inbox", Role::Inbox),
        ("archive", Role::Archive),
        ("junk", Role::Junk),
        ("trash", Role::Trash),
        ("sent", Role::Sent),
        ("drafts", Role::Drafts),
        ("orders", Role::Other),
        ("travel", Role::Other),
    ]
    .into_iter()
    .map(|(id, role)| Mailbox { remote_id: id.into(), name: id.into(), role })
    .collect()
}

fn capitalize(w: &str) -> String {
    let mut c = w.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

impl Corpus {
    pub fn new(seed: u64) -> Self {
        let mut rng = Rng::new(seed);
        let en = Vocab::new(
            &mut rng,
            40_000,
            &["b", "c", "d", "f", "g", "h", "k", "l", "m", "n", "p", "r", "s", "t", "v", "w", "st", "tr", "ch", "sh", "th"],
            &["a", "e", "i", "o", "u", "ea", "ou", "y"],
            1.0,
        );
        let uk = Vocab::new(
            &mut rng,
            40_000,
            &["б", "в", "г", "ґ", "д", "ж", "з", "к", "л", "м", "н", "п", "р", "с", "т", "ф", "х", "ц", "ч", "ш", "щ", "й", "пр", "ст"],
            &["а", "е", "є", "и", "і", "ї", "о", "у", "ю", "я", "ь", "'"],
            1.0,
        );
        let lt = Vocab::new(
            &mut rng,
            30_000,
            &["b", "č", "d", "g", "j", "k", "l", "m", "n", "p", "r", "s", "š", "t", "v", "ž", "dž"],
            &["a", "ą", "e", "ę", "ė", "i", "į", "y", "o", "u", "ų", "ū", "ie", "uo"],
            1.0,
        );
        let mut senders = Vec::new();
        for i in 0..3000 {
            let lang = match i % 20 {
                0..=9 => Lang::En,
                10..=16 => Lang::Uk,
                _ => Lang::Lt,
            };
            let v = match lang {
                Lang::En => &en,
                Lang::Uk => &uk,
                Lang::Lt => &lt,
            };
            let name = format!("{} {}", capitalize(v.sample(&mut rng)), capitalize(v.sample(&mut rng)));
            let tld = ["com", "ua", "lt", "co.uk", "io"][rng.below(5)];
            let email = format!("{}@{}.{tld}", en.sample(&mut rng), en.words[rng.below(20_000)]);
            senders.push(Sender { name, email, lang });
        }
        let mut sender_cdf = Vec::new();
        let mut total = 0.0;
        for r in 0..senders.len() {
            total += 1.0 / ((r + 1) as f64).powf(1.1);
            sender_cdf.push(total);
        }
        for c in &mut sender_cdf {
            *c /= total;
        }
        // Account 0 is the owner's domain with one address per site.
        let mut aliases = vec![Vec::new(); ACCOUNTS];
        for i in 0..300 {
            aliases[0].push(format!("{}{i}@owner.example", en.words[100 + i]));
        }
        aliases[1].push("owner@gmail.example".into());
        aliases[2].push("owner@work.example".into());
        aliases[3].push("owner@outlook.example".into());
        Corpus { seed, en, uk, lt, senders, sender_cdf, aliases }
    }

    /// Every message's account and time, in the order a first sync of four
    /// accounts would insert them: each account newest first, the accounts
    /// interleaved in pages of 200, so older mail of one account keeps
    /// arriving after newer mail of another.
    pub fn plan(&self, count: usize) -> Vec<Slot> {
        let mut rng = Rng::new(self.seed ^ 0x51_07);
        let mut per: Vec<Vec<Slot>> = vec![Vec::new(); ACCOUNTS];
        for index in 0..count {
            let u = rng.unit();
            let account = if u < 0.4 { 0 } else if u < 0.7 { 1 } else if u < 0.9 { 2 } else { 3 };
            let received_at = NOW - (rng.unit() * SPAN as f64) as i64;
            per[account].push(Slot { index, account, received_at });
        }
        for p in &mut per {
            p.sort_by(|a, b| b.received_at.cmp(&a.received_at));
        }
        let mut out = Vec::with_capacity(count);
        let mut pos = [0; ACCOUNTS];
        while out.len() < count {
            for a in 0..ACCOUNTS {
                let end = (pos[a] + 200).min(per[a].len());
                out.extend_from_slice(&per[a][pos[a]..end]);
                pos[a] = end;
            }
        }
        out
    }

    fn vocab(&self, lang: Lang) -> &Vocab {
        match lang {
            Lang::En => &self.en,
            Lang::Uk => &self.uk,
            Lang::Lt => &self.lt,
        }
    }

    fn word(&self, rng: &mut Rng, lang: Lang) -> String {
        let r = rng.unit();
        if r < 0.015 {
            // Order numbers and tracking codes.
            if rng.chance(0.5) {
                format!("{}", 100_000 + rng.below(900_000_000))
            } else {
                let chars: Vec<u8> = (0..12).map(|_| b"ABCDEFGHJKLMNPRSTUVWXYZ0123456789"[rng.below(33)]).collect();
                String::from_utf8(chars).expect("ascii")
            }
        } else if r < 0.02 {
            format!(
                "https://www.{}.com/{}/{}?id={}",
                self.en.sample(rng),
                self.en.sample(rng),
                self.en.sample(rng),
                rng.below(10_000_000)
            )
        } else if r < 0.10 {
            // Brand names and English loanwords in every language.
            self.en.sample(rng).to_string()
        } else {
            self.vocab(lang).sample(rng).to_string()
        }
    }

    fn text(&self, rng: &mut Rng, lang: Lang, target: usize) -> String {
        let mut s = String::with_capacity(target + 32);
        let mut sentence = 0;
        while s.len() < target {
            let w = self.word(rng, lang);
            if sentence == 0 {
                s.push_str(&capitalize(&w));
            } else {
                s.push_str(&w);
            }
            sentence += 1;
            if sentence > 6 && rng.chance(0.12) {
                s.push_str(if rng.chance(0.2) { ".\n\n" } else { ". " });
                sentence = 0;
            } else if rng.chance(0.05) {
                s.push_str(", ");
            } else {
                s.push(' ');
            }
        }
        s
    }

    /// Message `slot`: the fetched message and its readable text.
    pub fn message(&self, slot: Slot) -> (FetchedMessage, String) {
        let mut rng = Rng::new(self.seed ^ (slot.index as u64).wrapping_mul(0x2545_f491_4f6c_dd1d));
        let si = self.sender_cdf.partition_point(|c| *c < rng.unit()).min(self.senders.len() - 1);
        let sender = &self.senders[si];
        let lang = sender.lang;

        let subject_len = (50.0 + 15.0 * rng.normal()).clamp(12.0, 120.0) as usize;
        let mut subject = self.text(&mut rng, lang, subject_len);
        subject.truncate(subject.trim_end().len());
        let body_len = (2048.0 * (0.9 * rng.normal()).exp()).clamp(80.0, 30_000.0) as usize;
        let body = self.text(&mut rng, lang, body_len);

        let u = rng.unit();
        let (mailbox, seen) = if u < 0.02 {
            ("inbox", rng.chance(0.5))
        } else if u < 0.06 {
            ("junk", rng.chance(0.3))
        } else if u < 0.12 {
            ("trash", true)
        } else if u < 0.15 {
            ("sent", true)
        } else {
            ("archive", rng.chance(0.99))
        };
        let mut mailbox_ids = vec![mailbox.to_string()];
        if rng.chance(0.1) {
            mailbox_ids.push(if rng.chance(0.5) { "orders" } else { "travel" }.into());
        }

        let aliases = &self.aliases[slot.account];
        let delivered = aliases[rng.below(aliases.len())].clone();
        let mut to = vec![Address { name: Some("Owner".into()), email: delivered.clone() }];
        if rng.chance(0.2) {
            let o = &self.senders[rng.below(self.senders.len())];
            to.push(Address { name: Some(o.name.clone()), email: o.email.clone() });
        }
        let cc = if rng.chance(0.1) {
            let o = &self.senders[rng.below(self.senders.len())];
            vec![Address { name: Some(o.name.clone()), email: o.email.clone() }]
        } else {
            Vec::new()
        };

        let mut attachments = Vec::new();
        if rng.chance(0.15) {
            for _ in 0..1 + rng.below(3) {
                let name = match rng.below(4) {
                    0 => format!("{}_{}.pdf", capitalize(self.vocab(lang).sample(&mut rng)), rng.below(100_000)),
                    1 => format!("IMG_{:04}.jpg", rng.below(10_000)),
                    2 => format!(
                        "{} {} {}.docx",
                        capitalize(self.vocab(lang).sample(&mut rng)),
                        self.vocab(lang).sample(&mut rng),
                        2018 + rng.below(9)
                    ),
                    _ => format!("{}-{}.xlsx", self.en.sample(&mut rng), rng.below(1000)),
                };
                attachments.push(AttachmentMeta {
                    remote_ref: format!("blob{}-{}", slot.index, attachments.len()),
                    name: Some(name),
                    mime_type: "application/octet-stream".into(),
                    size: 20_000 + rng.below(2_000_000) as u64,
                    inline: false,
                });
            }
        }
        if rng.chance(0.2) {
            attachments.push(AttachmentMeta {
                remote_ref: format!("blob{}-i", slot.index),
                name: Some("image001.png".into()),
                mime_type: "image/png".into(),
                size: 4_000,
                inline: true,
            });
        }

        let m = FetchedMessage {
            remote_id: format!("m{}", slot.index),
            thread_id: Some(format!("t{}", slot.index / 3)),
            mailbox_ids,
            seen,
            flagged: rng.chance(0.015),
            received_at: slot.received_at,
            sent_at: Some(slot.received_at - rng.below(600) as i64),
            size: (body.len() * 3) as u64 + attachments.iter().map(|a| a.size).sum::<u64>(),
            message_id: Some(format!("{}.{}@{}", slot.index, rng.next() % 1_000_000, "mail.example")),
            in_reply_to: Vec::new(),
            references: Vec::new(),
            from: vec![Address { name: Some(sender.name.clone()), email: sender.email.clone() }],
            to,
            cc,
            reply_to: Vec::new(),
            delivered_to: Some(delivered),
            subject,
            text_plain: None,
            html: None,
            attachments,
            list_unsubscribe: rng.chance(0.4).then(|| format!("<https://{}/unsub>", sender.email)),
            list_unsubscribe_post: None,
            authentication_results: Some("mx.example; spf=pass; dkim=pass; dmarc=pass".into()),
            spam_report: None,
            spam_score: None,
            dkim_signatures: Vec::new(),
        };
        (m, body)
    }
}

/// HTML for a text, shaped like a marketing template: a table layout with
/// inline styles around each paragraph. The ratio to text is an assumption.
pub fn html_for(text: &str) -> String {
    let mut s = String::with_capacity(text.len() * 3 + 2500);
    s.push_str("<!DOCTYPE html><html><head><meta charset=\"utf-8\"><style>body{margin:0;padding:0}table{border-collapse:collapse}.btn{display:inline-block;padding:12px 24px;background:#0a66c2;color:#ffffff;border-radius:4px}</style></head><body><table role=\"presentation\" width=\"100%\" cellpadding=\"0\" cellspacing=\"0\" style=\"background:#f4f4f4\"><tr><td align=\"center\"><table role=\"presentation\" width=\"600\" cellpadding=\"0\" cellspacing=\"0\" style=\"background:#ffffff;font-family:Arial,Helvetica,sans-serif\">");
    for para in text.split("\n\n") {
        s.push_str("<tr><td style=\"padding:0 24px 16px 24px;font-size:15px;line-height:22px;color:#333333\">");
        s.push_str(para);
        s.push_str("</td></tr>");
    }
    s.push_str("<tr><td style=\"padding:24px;font-size:12px;color:#999999\">You received this email because you signed up. <a href=\"https://example.com/unsubscribe?u=1234567890abcdef\" style=\"color:#999999\">Unsubscribe</a> | <a href=\"https://example.com/preferences?u=1234567890abcdef\" style=\"color:#999999\">Preferences</a></td></tr></table></td></tr></table></body></html>");
    s
}
