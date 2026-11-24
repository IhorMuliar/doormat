//! The date a kept message is good until: what puts a pin on the board's
//! "Until a date" list and takes it down by itself the day after.
//!
//! A wrong date takes a pin down early, which is worse than no date (the
//! pin then stays until the owner takes it down), so the rule is built for
//! precision, like [`crate::find_code`]. In order:
//!
//! 1. **Shapes.** A day and a month name in English, Ukrainian or Russian,
//!    either way round, with an optional year and weekday (`12 Dec`,
//!    `Dec 12, 2026`, `Friday, 12 December 2026`, `12th of December`,
//!    `Wed, 02 Dec 26`, `12 грудня 2026 р.`, `16 декабря`); numbers with
//!    dots (`12.12.2026`, `12.12.26`, day first), ISO (`2026-12-12`), and
//!    slashes or hyphens (`25/12/2026`, `12/25/2026`). When day and month
//!    could be either way round (`05/12/2026`), the reading on or after the
//!    arrival day is taken if only one is. A date glued to other characters
//!    (`1.2.3.4`, `07:35Dec`, `A12 Dec`) is not one, and a day-and-month
//!    without a year written with dots (`16.12`, often a time) is not read.
//! 2. **Ranges.** `12-16 Dec`, `12 – 16 грудня`, `з 12 по 16 грудня`,
//!    `Dec 12-16`, `12 Dec – 3 Jan 2027`, `12 Dec 15:00 – 16 Dec 11:00`
//!    give their last day.
//! 3. **Said what it is for.** The nearest deciding word before the date in
//!    its sentence (at most six words back, not past another date)
//!    decides: an end word (until, valid, expires, due, deadline,
//!    check-out, departure, flight, ticket, event, appointment, до, по,
//!    дійсний, термін, виліт, рейс, виїзд, срок, вылет, iki, galioja, …)
//!    makes it count; a start word (check-in, arrival, заїзд, заезд, …)
//!    makes it a start; a word that makes it some other date (sent,
//!    ordered, issued, delivery, renews, terminated, weekly, born, доставка,
//!    видано, оформлен, …) or that only opens a period (from, starts,
//!    effective, з, від, …) stops the search with nothing. "until", "до",
//!    "from" and "з" decide only right before the date ("Квиток до Львова
//!    12 грудня" is a ticket to Lviv), and "until" and "до" are weak: a word
//!    such as "delivery" just before them still wins ("Доставка до 16
//!    грудня"). Before a range, "from" and "з" are passed over and a period
//!    word (stay, booking, policy, trip, проживання, поліс, …) or a start
//!    word also counts.
//! 4. **Around the line.** A date at the start of its line takes the
//!    decision of a short label line above it (`Check-out` over `Tue 16
//!    Dec`; a header row over a row of as many dates pairs them in order),
//!    without its weak words (a shop called IKI); a label that makes it
//!    another date (`Дата доставки:`) also overrides an opening or weak
//!    word. A date in the subject with nothing before it takes the end words
//!    after it ("12 Dec: your flight"). In a calendar invitation's subject
//!    (`Invitation: … @ Thu 3 Dec 2026 14:00`) the date after the `@` is the
//!    event's day.
//! 5. **Travel lines.** In a message about a flight or a ticket (the word in
//!    the subject or on the lines just above), an undecided date on a line
//!    with a clock time (`12 Dec  WAW 07:35 -> LIS 11:05`), or alone on its
//!    line over a short line with one (`Departure time - 22:20`), is a
//!    departure, unless it is the arrival day itself (a message's own time
//!    stamp). When the subject is about an order or a delivery, only an end
//!    word counts: not clock times, period words or start words.
//! 6. **On time.** Only dates from the day the message arrived on up to
//!    five years later count. A date without a year is the next such date
//!    on or after the arrival day, and is dropped when that is more than
//!    300 days away (it most likely just passed: "on 25 Oct" in mail of 26
//!    Oct). A weekday written before a date that does not fall on it drops
//!    the date.
//! 7. **One answer.** The last end date counts (the last leg of a trip, the
//!    check-out after the check-in). A start after it (more than a day: an
//!    overnight flight lands the next day) means the end was not found:
//!    `None`. So does a start with no end, and a message with more than
//!    [`MAX_DATES`] counted dates (a schedule, not a booking).
//!
//! Work is linear in the input: only lines with an ASCII digit are split
//! into tokens, and every look around a date is capped at a few words or a
//! few hundred bytes.

use std::collections::HashMap;
use std::sync::OnceLock;

/// Seconds in a day.
pub const DAY: i64 = 86_400;

/// Counted dates past which a message is a list of dates and gives `None`.
pub const MAX_DATES: usize = 64;

/// Words looked back from a date for the one that decides it.
const REACH: usize = 6;
/// Tokens (words and punctuation) looked back from a date.
const REACH_TOKENS: usize = 40;
/// How far after the arrival day a date may lie, in days.
const HORIZON: i64 = 5 * 366;
/// How far ahead a date without a year may lie, in days: one further on
/// is most likely a day that has just passed ("on 25 Oct" in mail of 26
/// Oct), not next year's.
const NO_YEAR_AHEAD: i64 = 300;
/// A label line above a date: at most this many bytes and words.
const LABEL_BYTES: usize = 160;
const LABEL_WORDS: usize = 8;
/// How much of a line above is read for travel words, in bytes.
const WINDOW: usize = 240;

/// The last day a message is worth keeping at hand for, when it names
/// one: the departure of a ticket (the last flight of a trip), a hotel's
/// check-out, the end of a policy, a due date, a "valid until". Returned as
/// that civil date at 00:00 UTC (`days since the epoch * DAY`); the window
/// shows it as a date ("until 16 Dec", formatted in UTC) and the board takes
/// the pin down once that day is over.
///
/// Conservative, precision first: `None` unless the text says what the
/// date is for (flight, check-in/check-out, departure, valid until, due,
/// expires...), and only a date on or after the day `received_at` falls
/// on. A date with no year is the next such date on or after
/// `received_at`. Every language the converter's tests cover counts
/// (English, Ukrainian, Russian at least). The full rule is in this
/// module's documentation.
pub fn find_until(subject: &str, text: &str, received_at: i64) -> Option<i64> {
    let today = received_at.div_euclid(DAY);
    let (year, _, _) = civil_from_days(today);
    if !(1971..=9000).contains(&year) {
        return None;
    }
    let when = When { today, year };
    let mut found = Found::default();

    let subject = head(first_line(subject), 1024);
    let subject_toks = tokens(subject);
    let subject_travel = subject_toks.iter().any(|t| t.class & TRAVEL != 0);
    let subject_neg = subject_toks.iter().any(|t| t.class & NEG != 0 && t.class & WEAK == 0);
    let invite = subject_toks.iter().any(|t| t.class & INVITE != 0);
    scan_line(
        &subject_toks,
        &Context { above: None, below: None, travel: subject_travel, subject: true, subject_neg, invite },
        &when,
        &mut found,
    );

    // The converter never produces more than `MAX_TEXT`; a caller that
    // passes more still gets bounded work.
    let text = head(text, crate::MAX_TEXT);
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    for (i, &l) in lines.iter().enumerate() {
        if found.overflow {
            break;
        }
        // A quoted reply holds old dates, not this message's.
        if l.starts_with('>') || !l.bytes().any(|b| b.is_ascii_digit()) {
            continue;
        }
        let toks = tokens(l);
        let near = |j: Option<usize>| match j.and_then(|j| lines.get(j)) {
            Some(n) if !n.starts_with('>') => Some(*n),
            _ => None,
        };
        let above = near(i.checked_sub(1));
        let travel = subject_travel
            || toks.iter().any(|t| t.class & TRAVEL != 0)
            || [above, near(i.checked_sub(2))]
                .into_iter()
                .flatten()
                .any(|n| tokens(tail(n, WINDOW)).iter().any(|t| t.class & TRAVEL != 0));
        let below = near(Some(i + 1));
        scan_line(&toks, &Context { above, below, travel, subject: false, subject_neg, invite: false }, &when, &mut found);
    }
    found.result().map(|d| d * DAY)
}

// ------------------------------------------------------------- calendar

/// The arrival day and its year.
struct When {
    today: i64,
    year: i64,
}

/// Days since 1970-01-01 of a civil date (proleptic Gregorian).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The civil date of a day since 1970-01-01.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The day of a valid civil date.
fn day_of(y: i64, m: u32, d: u32) -> Option<i64> {
    ((1..=12).contains(&m) && d >= 1 && d <= days_in_month(y, m)).then(|| days_from_civil(y, m, d))
}

/// 1 = Sunday … 7 = Saturday, as [`Tok::wday`].
fn weekday(day: i64) -> u8 {
    // 1970-01-01 was a Thursday.
    ((day + 4).rem_euclid(7) + 1) as u8
}

/// A date as written: the year may be missing.
#[derive(Clone, Copy, Debug)]
struct Raw {
    y: Option<i64>,
    m: u32,
    d: u32,
    /// Written with slashes or hyphens with both parts 12 or under
    /// (`05/12/2026`): day and month may be the other way round.
    swap: bool,
}

impl Raw {
    fn new(y: Option<i64>, m: u32, d: u32) -> Raw {
        Raw { y, m, d, swap: false }
    }

    /// With a year, that day; without, the next one on or after `from`.
    /// Of a date whose day and month may be swapped, the one reading on or
    /// after `from`, when only one is.
    fn resolve(self, from: i64, from_year: i64) -> Option<i64> {
        match self.y {
            Some(y) if self.swap => {
                let a = day_of(y, self.m, self.d).filter(|&d| d >= from);
                let b = day_of(y, self.d, self.m).filter(|&d| d >= from);
                match (a, b) {
                    (Some(a), Some(b)) => (a == b).then_some(a),
                    (a, b) => a.or(b),
                }
            }
            Some(y) => day_of(y, self.m, self.d),
            // Up to eight years on, for 29 February.
            None => (from_year..from_year + 9)
                .find_map(|y| day_of(y, self.m, self.d).filter(|&d| d >= from))
                .filter(|&d| d - from <= NO_YEAR_AHEAD || (self.m == 2 && self.d == 29 && d - from <= 366)),
        }
    }
}

/// The last day of a range, when its first day is not after it.
fn resolve_range(a: Raw, b: Raw, when: &When) -> Option<i64> {
    let end = match (a.y, b.y) {
        (_, Some(_)) => b.resolve(when.today, when.year)?,
        (Some(y), None) => {
            let start = a.resolve(i64::MIN, 0)?;
            b.resolve(start, y)?
        }
        (None, None) => b.resolve(when.today, when.year)?,
    };
    let (end_year, _, _) = civil_from_days(end);
    let start = match a.y {
        Some(_) => a.resolve(i64::MIN, 0)?,
        // The latest such day on or before the end.
        None => (end_year - 8..=end_year).rev().find_map(|y| day_of(y, a.m, a.d).filter(|&d| d <= end))?,
    };
    (start <= end).then_some(end)
}

// --------------------------------------------------------------- tokens

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Num,
    Word,
    Punct,
}

/// A word, a run of ASCII digits or one punctuation character of a line.
#[derive(Clone, Copy, Debug)]
struct Tok<'a> {
    kind: Kind,
    text: &'a str,
    /// Whitespace (or the start of the line) comes before it.
    space: bool,
    /// For a number of at most four digits, its value.
    val: Option<u32>,
    /// Keyword classes of a word.
    class: u16,
    /// 1..=12 for a month name.
    month: u8,
    /// 1..=7 (Sunday first) for a weekday name.
    wday: u8,
}

impl Tok<'_> {
    fn is(&self, s: &str) -> bool {
        self.kind == Kind::Punct && self.text == s
    }

    fn digits(&self) -> usize {
        if self.kind == Kind::Num { self.text.len() } else { 0 }
    }
}

/// Characters that join two letters into one word: `check-out`, `e-ticket`,
/// `пʼятниця`.
fn joins(c: char) -> bool {
    matches!(c, '-' | '\u{2010}' | '\u{2011}' | '\'' | '’' | 'ʼ')
}

fn tokens(line: &str) -> Vec<Tok<'_>> {
    let mut out = Vec::new();
    let mut space = true;
    let mut it = line.char_indices().peekable();
    while let Some((s, c)) = it.next() {
        if c.is_whitespace() {
            space = true;
            continue;
        }
        let mut e = s + c.len_utf8();
        let kind = if c.is_ascii_digit() {
            while let Some(&(i, n)) = it.peek() {
                if !n.is_ascii_digit() {
                    break;
                }
                e = i + 1;
                it.next();
            }
            Kind::Num
        } else if c.is_alphabetic() {
            loop {
                match it.peek() {
                    Some(&(i, n)) if n.is_alphabetic() => {
                        e = i + n.len_utf8();
                        it.next();
                    }
                    Some(&(i, n)) if joins(n) && line[i + n.len_utf8()..].chars().next().is_some_and(char::is_alphabetic) => {
                        e = i + n.len_utf8();
                        it.next();
                    }
                    _ => break,
                }
            }
            Kind::Word
        } else {
            Kind::Punct
        };
        let text = &line[s..e];
        let mut t = Tok { kind, text, space, val: None, class: 0, month: 0, wday: 0 };
        match kind {
            Kind::Num if text.len() <= 4 => t.val = text.parse().ok(),
            Kind::Word => classify(&mut t),
            _ => {}
        }
        out.push(t);
        space = false;
    }
    // "check in", "check out" as two words.
    for k in 1..out.len() {
        if out[k - 1].class & CHECK != 0 && out[k].kind == Kind::Word {
            match out[k].text.to_ascii_lowercase().as_str() {
                "in" => out[k].class |= START,
                "out" => out[k].class |= END,
                _ => {}
            }
        }
    }
    out
}

// ------------------------------------------------------------- keywords

/// The date is the end of what the message is about: until, due, check-out.
const END: u16 = 1;
/// The date is a start that needs an end: check-in, arrival.
const START: u16 = 2;
/// The date opens something of unknown length: from, starts.
const OPEN: u16 = 4;
/// A period a range belongs to: stay, policy, booking.
const PERIOD: u16 = 8;
/// The date is some other date: sent, ordered, delivery.
const NEG: u16 = 16;
/// A flight or a ticket: also an end word, and makes timed lines count.
const TRAVEL: u16 = 32;
/// Joins the two ends of a range: to, till, по, до.
const SEP: u16 = 64;
/// A weak end word: a word that makes another date just before it wins.
const WEAK: u16 = 128;
/// An ordinal ending: st, nd, rd, th, го.
const ORD: u16 = 256;
/// After a year: р., року, г., года, m.
const YEAR_MARK: u16 = 512;
/// "check", for "check in" and "check out".
const CHECK: u16 = 1024;
/// "of", in "12th of December".
const OF: u16 = 2048;
/// Small words that do not count as distance: the, on, at, is, на, в.
const FILL: u16 = 4096;
/// A calendar invitation: invitation, запрошення, приглашение.
const INVITE: u16 = 8192;

const INVITES: &[&str] = &[
    "invitation", "invite", "запрошення", "приглашение", "kvietimas", "einladung",
];

const FILLS: &[&str] = &[
    "the", "on", "at", "by", "is", "are", "will", "be", "of", "your", "date", "day", "time", "на", "в", "у",
    "о", "об", "дата", "дати", "не", "no", "than",
];

const ENDS: &[&str] = &[
    // English
    "until", "till", "til", "through", "thru", "before", "valid", "validity", "expires", "expire", "expiry",
    "expiring", "expiration", "exp", "due", "deadline", "ends", "end", "check-out", "checkout",
    "active", "event", "events", "concert", "conference", "festival", "webinar", "appointment", "exam",
    "interview", "performance", "later",
    // Ukrainian
    "до", "по", "дійсний", "дійсна", "дійсне", "дійсні", "дійсна", "діє", "діють", "чинний", "чинна",
    "термін", "терміном", "строк", "срок", "сплатити", "оплатити", "сплатіть", "оплатіть", "виїзд", "виїзду",
    "виселення", "виселитися", "подія", "події", "концерт", "конференція", "конференції", "вебінар", "іспит",
    "запис", "закінчується", "спливає", "пізніше",
    // Russian
    "действителен", "действительна", "действительно", "действует", "действуют", "срока", "оплатить",
    "оплатите", "выезд", "выезда", "выселение", "мероприятие", "событие", "конференция", "вебинар",
    "экзамен", "заканчивается", "истекает", "позднее", "позже",
    // Lithuanian
    "iki", "galioja", "galiojimo", "terminas", "apmokėti", "išvykimas", "išvykimo",
];

const STARTS: &[&str] = &[
    "check-in", "checkin", "arrival", "arrive", "arrives", "arriving", "заїзд", "заїзду", "заселення",
    "прибуття", "заезд", "заезда", "заселение", "прибытие", "atvykimas", "atvykimo",
];

const OPENS: &[&str] = &[
    "from", "starts", "start", "starting", "begins", "begin", "beginning", "effective", "opens", "open",
    "з", "із", "від", "починаючи", "с", "со", "от", "начиная", "nuo",
];

const PERIODS: &[&str] = &[
    "stay", "booking", "reservation", "trip", "travel", "rental", "hire", "policy", "cover", "coverage",
    "insurance", "period", "dates", "nights", "subscription", "membership", "проживання", "бронювання",
    "бронь", "поліс", "страхування", "оренда", "поїздка", "період", "проживание", "бронирование", "полис",
    "страхование", "аренда", "поездка", "период", "rezervacija", "kelionė", "draudimas", "laikotarpis",
];

const NEGS: &[&str] = &[
    // English
    "sent", "received", "ordered", "order", "placed", "purchased", "bought", "paid", "payment", "issued",
    "issue", "created", "generated", "updated", "posted", "published", "joined", "registered", "signed",
    "booked", "shipped", "dispatched", "delivered", "delivery", "deliver", "renews", "renewal", "renew",
    "billed", "billing", "charged", "charge", "born", "birth", "birthday", "dob", "since", "dated",
    "statement", "invoice", "announced", "requested", "submitted", "modified", "written", "terminated",
    "cancelled", "canceled", "closed", "completed", "approved", "expired", "receipt", "weekly", "daily",
    "monthly", "every", "recurring",
    // Ukrainian
    "відправлено", "надіслано", "отримано", "оплачено", "оформлено", "створено", "замовлено",
    "замовлення", "доставка", "доставки", "доставку", "доставлено", "доставимо", "доставлення",
    "народження", "видачі", "видано", "оновлено", "зареєстровано", "списання", "продовження", "щотижня",
    "щодня", "щомісяця", "скасовано",
    // Russian
    "отправлено", "отправлен", "получено", "получен", "оплачено", "оплачен", "оформлен", "оформлено",
    "создан", "создано", "заказ", "заказа", "доставка", "доставки", "доставку", "доставлен", "доставим",
    "рождения", "выдачи", "выдан", "выдано", "обновлено", "списание", "продление", "еженедельно",
    "ежедневно", "ежемесячно", "отменено",
    // Lithuanian
    "išsiųsta", "gauta", "apmokėta", "užsakyta", "užsakymo", "pristatymas", "pristatymo", "išduota",
];

const TRAVELS: &[&str] = &[
    "flight", "flights", "e-ticket", "eticket", "ticket", "tickets", "boarding", "itinerary", "departure",
    "departs", "depart", "departing", "return", "outbound", "inbound", "рейс", "рейсу", "виліт", "вильоту",
    "квиток", "квитки", "квитка", "посадковий", "вылет", "вылета", "билет", "билеты", "посадочный",
    "skrydis", "skrydžio", "bilietas",
];

const SEPS: &[&str] = &["to", "till", "until", "through", "thru", "по", "до", "iki"];
const WEAKS: &[&str] = &["until", "till", "til", "до", "по", "iki", "before"];
const ORDS: &[&str] = &["st", "nd", "rd", "th", "го", "е", "ого"];
const YEAR_MARKS: &[&str] = &["р", "року", "рік", "г", "года", "год", "m", "metų"];

const MONTHS: &[(&str, u8)] = &[
    ("jan", 1), ("january", 1), ("feb", 2), ("february", 2), ("mar", 3), ("march", 3), ("apr", 4),
    ("april", 4), ("may", 5), ("jun", 6), ("june", 6), ("jul", 7), ("july", 7), ("aug", 8), ("august", 8),
    ("sep", 9), ("sept", 9), ("september", 9), ("oct", 10), ("october", 10), ("nov", 11),
    ("november", 11), ("dec", 12), ("december", 12),
    // Ukrainian, genitive and short
    ("січня", 1), ("лютого", 2), ("березня", 3), ("квітня", 4), ("травня", 5), ("червня", 6),
    ("липня", 7), ("серпня", 8), ("вересня", 9), ("жовтня", 10), ("листопада", 11), ("грудня", 12),
    ("січ", 1), ("лют", 2), ("бер", 3), ("квіт", 4), ("трав", 5), ("черв", 6), ("лип", 7), ("серп", 8),
    ("вер", 9), ("жовт", 10), ("лист", 11), ("груд", 12),
    // Russian, genitive and short
    ("января", 1), ("февраля", 2), ("марта", 3), ("апреля", 4), ("мая", 5), ("июня", 6), ("июля", 7),
    ("августа", 8), ("сентября", 9), ("октября", 10), ("ноября", 11), ("декабря", 12), ("янв", 1),
    ("фев", 2), ("февр", 2), ("мар", 3), ("апр", 4), ("июн", 6), ("июл", 7), ("авг", 8), ("сен", 9),
    ("сент", 9), ("окт", 10), ("ноя", 11), ("нояб", 11), ("дек", 12),
];

const WEEKDAYS: &[(&str, u8)] = &[
    ("sun", 1), ("sunday", 1), ("mon", 2), ("monday", 2), ("tue", 3), ("tues", 3), ("tuesday", 3),
    ("wed", 4), ("wednesday", 4), ("thu", 5), ("thur", 5), ("thurs", 5), ("thursday", 5), ("fri", 6),
    ("friday", 6), ("sat", 7), ("saturday", 7),
    ("неділя", 1), ("нд", 1), ("понеділок", 2), ("пн", 2), ("вівторок", 3), ("вт", 3), ("середа", 4),
    ("ср", 4), ("четвер", 5), ("чт", 5), ("п'ятниця", 6), ("пятниця", 6), ("пт", 6), ("субота", 7),
    ("сб", 7), ("воскресенье", 1), ("вс", 1), ("понедельник", 2), ("вторник", 3), ("среда", 4),
    ("четверг", 5), ("пятница", 6), ("суббота", 7),
];

struct Table {
    class: HashMap<&'static str, u16>,
    month: HashMap<&'static str, u8>,
    wday: HashMap<&'static str, u8>,
}

fn table() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut class: HashMap<&'static str, u16> = HashMap::new();
        for (list, c) in [
            (ENDS, END),
            (STARTS, START),
            (OPENS, OPEN),
            (PERIODS, PERIOD),
            (NEGS, NEG),
            (TRAVELS, TRAVEL),
            (SEPS, SEP),
            (WEAKS, WEAK),
            (ORDS, ORD),
            (YEAR_MARKS, YEAR_MARK),
            (FILLS, FILL),
            (INVITES, INVITE),
            (&["check"][..], CHECK),
            (&["of"][..], OF),
        ] {
            for w in list {
                *class.entry(w).or_default() |= c;
            }
        }
        Table {
            class,
            month: MONTHS.iter().copied().collect(),
            wday: WEEKDAYS.iter().copied().collect(),
        }
    })
}

fn classify(t: &mut Tok) {
    if t.text.len() > 48 {
        return;
    }
    let w: String = t
        .text
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            '’' | 'ʼ' => '\'',
            '\u{2010}' | '\u{2011}' => '-',
            c => c,
        })
        .collect();
    let tb = table();
    t.class = tb.class.get(w.as_str()).copied().unwrap_or(0);
    t.month = tb.month.get(w.as_str()).copied().unwrap_or(0);
    t.wday = tb.wday.get(w.as_str()).copied().unwrap_or(0);
}

// ---------------------------------------------------------------- dates

/// A date found on a line: tokens `first..end`, and for a range its first
/// day.
#[derive(Debug)]
struct Cand {
    first: usize,
    end: usize,
    date: Raw,
    from: Option<Raw>,
}

/// Glued to what comes before: `A12 Dec`, `07:35Dec`, `1.2.2026` inside
/// `1.1.2.2026`, `😀12 Dec`. Opening brackets and quotes may touch a date,
/// and so may a colon after a word (`Check-out:16 Dec`).
fn glued_before(t: &[Tok], i: usize) -> bool {
    if i == 0 || t[i].space {
        return false;
    }
    let p = &t[i - 1];
    match p.kind {
        Kind::Num | Kind::Word => true,
        Kind::Punct if p.text == ":" => !(i >= 2 && t[i - 2].kind == Kind::Word),
        Kind::Punct => !matches!(p.text, "(" | "[" | "«" | "\"" | "'" | "“" | "‘" | "„" | "‹" | "<" | "*"),
    }
}

/// Glued to what comes after the token before `j`: `12 Dec2`, `2026.5`.
fn glued_after(t: &[Tok], j: usize) -> bool {
    let Some(n) = t.get(j) else { return false };
    if n.space {
        return false;
    }
    match n.kind {
        Kind::Num => true,
        Kind::Word => n.class & YEAR_MARK == 0,
        Kind::Punct => {
            matches!(n.text, "." | "/" | ":" | "-" | "," | "@" | "_")
                && t.get(j + 1).is_some_and(|m| !m.space && m.kind != Kind::Punct)
                || matches!(n.text, "%" | "@" | "_")
        }
    }
}

/// A day number: one or two digits, 1 to 31.
fn day_num(t: &Tok) -> Option<u32> {
    (t.digits() <= 2).then_some(t.val?).filter(|d| (1..=31).contains(d))
}

/// A four-digit year from 1900 to 2199.
fn year_num(t: &Tok) -> Option<i64> {
    (t.digits() == 4).then_some(t.val?).filter(|y| (1900..=2199).contains(y)).map(i64::from)
}

/// Skips a year mark (`р.`, `року`, `г.`) after index `j`.
fn skip_year_mark(t: &[Tok], mut j: usize) -> usize {
    if t.get(j).is_some_and(|w| w.class & YEAR_MARK != 0) {
        j += 1;
        if t.get(j).is_some_and(|p| p.is(".") && !p.space) {
            j += 1;
        }
    }
    j
}

/// An optional year after a month name at `j`: `, 2026`, ` 2026 р.`; with
/// `short`, also two digits (`Wed, 02 Dec 26`).
fn year_after(t: &[Tok], j: usize, short: bool) -> (Option<i64>, usize) {
    let k = if t.get(j).is_some_and(|p| p.is(",")) { j + 1 } else { j };
    match t.get(k) {
        Some(y) if y.space && !glued_after(t, k + 1) => {
            let two = (short && y.digits() == 2 && k == j).then_some(y.val).flatten().map(|v| 2000 + i64::from(v));
            match year_num(y).or(two) {
                Some(y) => (Some(y), skip_year_mark(t, k + 1)),
                None => (None, j),
            }
        }
        _ => (None, j),
    }
}

/// An ordinal ending glued to the day at `j-1`: `12th`, `12-го`.
fn skip_ordinal(t: &[Tok], mut j: usize) -> usize {
    if t.get(j).is_some_and(|p| p.is("-") && !p.space) && t.get(j + 1).is_some_and(|w| !w.space && w.class & ORD != 0) {
        return j + 2;
    }
    if t.get(j).is_some_and(|w| !w.space && w.kind == Kind::Word && w.class & ORD != 0) {
        j += 1;
    }
    j
}

/// A month name at `j`, with an optional dot after it.
fn month_at(t: &[Tok], j: usize) -> Option<(u32, usize)> {
    let m = t.get(j).filter(|w| w.month > 0)?;
    let mut e = j + 1;
    if t.get(e).is_some_and(|p| p.is(".") && !p.space) {
        e += 1;
    }
    Some((u32::from(m.month), e))
}

/// `12.12.2026`, `2026-12-12`, `25/12/2026` at `i`.
fn numeric(t: &[Tok], i: usize) -> Option<(Raw, usize)> {
    let a = t.get(i)?;
    let p = t.get(i + 1).filter(|p| !p.space && p.kind == Kind::Punct)?;
    let sep = p.text;
    if !matches!(sep, "." | "/" | "-") {
        return None;
    }
    let b = t.get(i + 2).filter(|b| !b.space && b.kind == Kind::Num)?;
    t.get(i + 3).filter(|q| !q.space && q.is(sep))?;
    let c = t.get(i + 4).filter(|c| !c.space && c.kind == Kind::Num)?;
    let end = skip_year_mark(t, i + 5);
    let (av, bv, cv) = (a.val?, b.val?, c.val?);
    let raw = if a.digits() == 4 {
        // Year first: ISO and its dotted and slashed forms.
        if b.digits() > 2 || c.digits() > 2 {
            return None;
        }
        Raw::new(year_num(a), bv, cv)
    } else {
        if a.digits() > 2 || b.digits() > 2 {
            return None;
        }
        let y = match c.digits() {
            4 => year_num(c)?,
            // A two-digit year only with two-digit day and month, and not
            // after hyphens: `01.12.26`, never `1.2.26` (a version).
            2 if sep != "-" && a.digits() == 2 && b.digits() == 2 => 2000 + i64::from(cv),
            _ => return None,
        };
        let (d, m, swap) = if sep == "." || av == bv || (av > 12 && bv <= 12) {
            (av, bv, false)
        } else if bv > 12 && av <= 12 {
            (bv, av, false)
        } else {
            // 05/12/2026: 5 December or May 12; settled by which of them
            // lies ahead, if only one does.
            (av, bv, true)
        };
        Raw { y: Some(y), m, d, swap }
    };
    raw.y?;
    Some((raw, end))
}

/// One date at `i` (no range): a day and a month name either way round, or
/// a numeric date.
fn single(t: &[Tok], i: usize) -> Option<(Raw, usize)> {
    let tok = &t[i];
    if tok.kind == Kind::Num {
        if let Some(r) = numeric(t, i) {
            return Some(r);
        }
        let d = day_num(tok)?;
        let mut j = skip_ordinal(t, i + 1);
        if t.get(j).is_some_and(|w| w.class & OF != 0) {
            j += 1;
        }
        let (m, e) = month_at(t, j)?;
        let (y, e) = year_after(t, e, true);
        return Some((Raw::new(y, m, d), e));
    }
    let (m, j) = month_at(t, i)?;
    let d = day_num(t.get(j)?)?;
    let e = skip_ordinal(t, j + 1);
    let (y, e) = year_after(t, e, false);
    Some((Raw::new(y, m, d), e))
}

/// A range separator at `j`: a dash or to, till, по, до.
fn sep_at(t: &[Tok], j: usize) -> bool {
    t.get(j)
        .is_some_and(|s| matches!(s.text, "-" | "–" | "—" | "−") || (s.kind == Kind::Word && s.class & SEP != 0))
}

/// A clock time at `j`: `07:35`, `7:35`.
fn time_at(t: &[Tok], j: usize) -> Option<usize> {
    t.get(j).filter(|h| h.kind == Kind::Num && h.digits() <= 2 && h.val.is_some_and(|v| v <= 23))?;
    t.get(j + 1).filter(|c| c.is(":") && !c.space)?;
    t.get(j + 2).filter(|m| !m.space && m.digits() == 2 && m.val.is_some_and(|v| v <= 59))?;
    Some(j + 3)
}

/// The date or range starting at `i`, if one does.
fn date_at(t: &[Tok], i: usize) -> Option<Cand> {
    if glued_before(t, i) {
        return None;
    }
    let tok = &t[i];
    let range = |a: u32, b: u32, y, m, e| {
        (a < b && !glued_after(t, e)).then(|| Cand { first: i, end: e, date: Raw::new(y, m, b), from: Some(Raw::new(y, m, a)) })
    };
    // 12-16 Dec, з 12 по 16 грудня.
    if let Some(a) = day_num(tok)
        && sep_at(t, i + 1)
        && let Some(b) = t.get(i + 2).and_then(day_num)
        && let Some((m, e)) = month_at(t, i + 3)
    {
        let (y, e) = year_after(t, e, true);
        return range(a, b, y, m, e);
    }
    // Dec 12-16, 2026.
    if tok.month > 0
        && let Some((m, j)) = month_at(t, i)
        && let Some(a) = t.get(j).and_then(day_num)
        && sep_at(t, j + 1)
        && let Some(b) = t.get(j + 2).and_then(day_num)
        && t.get(j + 3).is_none_or(|n| n.month == 0)
    {
        let (y, e) = year_after(t, j + 3, false);
        return range(a, b, y, m, e);
    }
    let (a, e) = single(t, i)?;
    // 12 Dec – 16 Dec, 12 Dec 15:00 – 16 Dec 11:00, 12.12.2026 to 16.12.2026.
    let j = time_at(t, e).unwrap_or(e);
    if sep_at(t, j)
        && j + 1 < t.len()
        && let Some((b, e2)) = single(t, j + 1)
        && !glued_after(t, e2)
    {
        return Some(Cand { first: i, end: e2, date: b, from: Some(a) });
    }
    if glued_after(t, e) {
        return None;
    }
    Some(Cand { first: i, end: e, date: a, from: None })
}

/// Every date on a line, in order.
fn line_dates(t: &[Tok]) -> Vec<Cand> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < t.len() && out.len() <= MAX_DATES {
        if (t[i].kind == Kind::Num || t[i].month > 0)
            && let Some(c) = date_at(t, i)
        {
            i = c.end.max(i + 1);
            out.push(c);
            continue;
        }
        i += 1;
    }
    out
}

// ------------------------------------------------------------- deciding

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Says {
    End,
    /// An end said only by a weak word ("до 16 грудня").
    WeakEnd,
    Start,
    Open,
    Period,
    Neg,
}

fn says(class: u16) -> Option<Says> {
    Some(if class & NEG != 0 {
        Says::Neg
    } else if class & START != 0 {
        Says::Start
    } else if class & (END | TRAVEL) != 0 {
        Says::End
    } else if class & OPEN != 0 {
        Says::Open
    } else if class & PERIOD != 0 {
        Says::Period
    } else {
        return None;
    })
}

/// The nearest deciding word before token `first`, not before `floor`, in
/// the same sentence. Before a range, the words that only open one
/// ("from", "з") are passed over: what the period is decides.
fn look_back(t: &[Tok], first: usize, floor: usize, range: bool) -> Option<Says> {
    let mut words = 0;
    let mut weak: Option<Says> = None;
    let mut after_weak = 0;
    let mut k = first;
    while k > floor && first - k < REACH_TOKENS {
        k -= 1;
        let w = &t[k];
        match w.kind {
            Kind::Punct => {
                // A sentence ends, unless the dot ends an abbreviation
                // (`Tue. 16 Dec`).
                let abbrev = w.text == "." && k > 0 && (t[k - 1].wday > 0 || t[k - 1].month > 0);
                if matches!(w.text, "." | "!" | "?" | ";" | "|" | "•") && t[k + 1].space && !abbrev {
                    break;
                }
                continue;
            }
            Kind::Num => {}
            Kind::Word => {
                // "until", "до" and "from", "з" decide only right before the
                // date ("Квиток до Львова 12 грудня" is a ticket to Lviv).
                let near_only = w.class & (WEAK | OPEN) != 0;
                let said = says(w.class);
                if range && said == Some(Says::Open) {
                    continue;
                }
                if let Some(s) = said.filter(|_| !near_only || words == 0) {
                    if weak.is_some() {
                        // "Delivery until 16 Dec": the other date wins.
                        return if s == Says::Neg { Some(s) } else { weak.map(weaken) };
                    }
                    if w.class & WEAK != 0 {
                        weak = Some(s);
                        continue;
                    }
                    return Some(s);
                }
                if w.wday > 0 || w.class & FILL != 0 {
                    continue;
                }
            }
        }
        words += 1;
        if weak.is_some() {
            after_weak += 1;
            if after_weak >= 2 {
                return weak.map(weaken);
            }
        }
        if words >= REACH {
            break;
        }
    }
    weak.map(weaken)
}

/// What a weak word says: an end becomes a weak end.
fn weaken(s: Says) -> Says {
    if s == Says::End { Says::WeakEnd } else { s }
}

/// Only punctuation, weekdays, clock times and the small words that open
/// or join a period (`з`, `до`) between `from` and `to`.
fn bare(t: &[Tok], from: usize, to: usize) -> bool {
    let mut k = from;
    while k < to {
        if let Some(e) = time_at(t, k) {
            k = e;
            continue;
        }
        let w = &t[k];
        if !(w.kind == Kind::Punct || w.wday > 0 || (w.class & (OPEN | WEAK) != 0 && w.class & NEG == 0)) {
            return false;
        }
        k += 1;
    }
    true
}

/// What the words after a date in the subject say ("12 Dec: your flight
/// to Lisbon"): an end for an end word, unless a word makes it another
/// date; a period (which counts for a range only) for a start, open or
/// period word. Weak words ("until", "до") say nothing here.
fn after_says(t: &[Tok]) -> Option<Says> {
    let all = t.iter().filter(|w| w.class & WEAK == 0).fold(0, |c, w| c | w.class);
    if all & NEG != 0 {
        Some(Says::Neg)
    } else if all & (END | TRAVEL) != 0 {
        Some(Says::End)
    } else if all & (START | OPEN | PERIOD) != 0 {
        Some(Says::Period)
    } else {
        None
    }
}

/// The decisions of a short label line above a row of dates, in order.
fn label(line: &str) -> Option<Vec<Says>> {
    if line.len() > LABEL_BYTES {
        return None;
    }
    let t = tokens(line);
    if t.iter().filter(|w| w.kind != Kind::Punct).count() > LABEL_WORDS || !line_dates(&t).is_empty() {
        return None;
    }
    // Weak words are left out: a shop called IKI is no "until".
    let s: Vec<Says> = t
        .iter()
        .filter(|w| w.class & WEAK == 0)
        .filter_map(|w| says(w.class))
        .filter(|s| matches!(s, Says::End | Says::Start | Says::Neg))
        .collect();
    (!s.is_empty()).then_some(s)
}

struct Context<'a> {
    /// The line above, for a label.
    above: Option<&'a str>,
    /// The line below, for a clock time.
    below: Option<&'a str>,
    /// The message is about a flight or a ticket.
    travel: bool,
    /// The line is the subject.
    subject: bool,
    /// The subject makes dates something else (an order, a delivery): only
    /// a date an end word names counts.
    subject_neg: bool,
    /// The line is a calendar invitation's subject ("Invitation: Review @
    /// Thu 12 Dec 2026 14:00").
    invite: bool,
}

#[derive(Default)]
struct Found {
    ends: Vec<i64>,
    starts: Vec<i64>,
    overflow: bool,
}

impl Found {
    fn add(&mut self, day: i64, end: bool) {
        let v = if end { &mut self.ends } else { &mut self.starts };
        if v.len() >= MAX_DATES {
            self.overflow = true;
        } else {
            v.push(day);
        }
    }

    fn result(&self) -> Option<i64> {
        if self.overflow {
            return None;
        }
        let end = self.ends.iter().copied().max()?;
        (!self.starts.iter().any(|&s| s > end + 1)).then_some(end)
    }
}

fn scan_line(t: &[Tok], cx: &Context, when: &When, found: &mut Found) {
    let dates = line_dates(t);
    if dates.is_empty() {
        return;
    }
    if dates.len() > MAX_DATES {
        found.overflow = true;
        return;
    }
    let has_time = |t: &[Tok]| (0..t.len()).any(|k| time_at(t, k).is_some());
    // A date alone on its line takes the clock time of a short line below
    // ("Wed, 02 Dec 26" over "Departure time - 22:20").
    let alone = dates.len() == 1 && bare(t, 0, dates[0].first) && bare(t, dates[0].end, t.len());
    let timed = has_time(t)
        || (alone && cx.below.is_some_and(|b| b.len() <= LABEL_BYTES && has_time(&tokens(b))));
    let all_bare = dates.iter().enumerate().all(|(n, c)| bare(t, if n == 0 { 0 } else { dates[n - 1].end }, c.first));
    let labels = if bare(t, 0, dates[0].first) { cx.above.and_then(label) } else { None };
    for (n, c) in dates.iter().enumerate() {
        let floor = if n == 0 { 0 } else { dates[n - 1].end };
        let mut said = look_back(t, c.first, floor, c.from.is_some());
        let label = labels.as_ref().and_then(|l| {
            if all_bare && l.len() == dates.len() {
                Some(l[n])
            } else {
                (n == 0).then(|| l.last().copied()).flatten()
            }
        });
        match (said, label) {
            // "Дата доставки:" over "з 04.11.2026 до 06.11.2026".
            (None | Some(Says::Open | Says::Period | Says::WeakEnd), Some(Says::Neg)) => said = label,
            (None, _) => said = label,
            _ => {}
        }
        if said.is_none() && cx.subject {
            let next = dates.get(n + 1).map_or(t.len(), |d| d.first);
            said = after_says(&t[c.end..next]);
        }
        // The event's day in an invitation's subject, after its "@".
        if cx.invite && !cx.subject_neg && n == 0 && said != Some(Says::Neg) && after_at(t, c.first) {
            said = Some(Says::End);
        }
        // Weak reasons count only when the subject is not about an order
        // or a delivery.
        let weak_ok = !cx.subject_neg;
        if said == Some(Says::WeakEnd) {
            said = Some(Says::End);
        }
        let by_time = weak_ok && cx.travel && timed && !matches!(said, Some(Says::Neg | Says::Start | Says::End));
        match c.from {
            Some(a) => {
                let counts = match said {
                    Some(Says::End | Says::WeakEnd) => true,
                    Some(Says::Start | Says::Open | Says::Period) => weak_ok,
                    Some(Says::Neg) => false,
                    None => by_time,
                };
                if !counts {
                    continue;
                }
                let Some(end) = resolve_range(a, c.date, when) else { continue };
                // A range counted for its clock times alone must lie ahead.
                if in_reach(end, when) && (said.is_some() || end > when.today) {
                    found.add(end, true);
                }
            }
            None => {
                let end = match said {
                    Some(Says::End) => true,
                    Some(Says::Start) => false,
                    _ if by_time => true,
                    _ => continue,
                };
                let Some(day) = c.date.resolve(when.today, when.year) else { continue };
                if !in_reach(day, when) || !weekday_agrees(t, c.first, day) {
                    continue;
                }
                // A clock time alone does not make the arrival day's own
                // stamp ("Nov 13, 2026, 4:36 PM") a departure.
                if said != Some(Says::End) && end && day == when.today {
                    continue;
                }
                found.add(day, end);
            }
        }
        if found.overflow {
            return;
        }
    }
}

/// Only a weekday and punctuation stand between an `@` and token `first`.
fn after_at(t: &[Tok], first: usize) -> bool {
    let mut k = first;
    while k > 0 {
        k -= 1;
        let w = &t[k];
        if w.is("@") {
            return true;
        }
        if !(w.wday > 0 || w.is(",")) {
            return false;
        }
    }
    false
}

fn in_reach(day: i64, when: &When) -> bool {
    day >= when.today && day <= when.today + HORIZON
}

/// A weekday written just before the date falls on it.
fn weekday_agrees(t: &[Tok], first: usize, day: i64) -> bool {
    let mut k = first;
    while k > 0 {
        k -= 1;
        let w = &t[k];
        if w.is(",") || w.is(".") {
            continue;
        }
        return w.wday == 0 || w.wday == weekday(day);
    }
    true
}

// ---------------------------------------------------------------- slices

fn first_line(s: &str) -> &str {
    s.split(['\n', '\r']).next().unwrap_or("")
}

/// The last `n` bytes of `s`, on a character boundary.
fn tail(s: &str, n: usize) -> &str {
    if s.len() <= n {
        return s;
    }
    let mut at = s.len() - n;
    while !s.is_char_boundary(at) {
        at += 1;
    }
    &s[at..]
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

#[cfg(test)]
mod tests {
    //! Every fixture here is invented: no real sender, booking or address.

    use super::*;

    /// 00:00 UTC of a civil date.
    fn on(y: i64, m: u32, d: u32) -> i64 {
        days_from_civil(y, m, d) * DAY
    }

    /// The arrival time used unless a test says otherwise: 24 Nov 2026,
    /// 10:00 UTC.
    const NOV24: i64 = 1_795_514_400;

    fn until(subject: &str, text: &str) -> Option<i64> {
        find_until(subject, text, NOV24)
    }

    #[test]
    fn calendar_round_trips() {
        assert_eq!(on(2026, 11, 24) + 10 * 3600, NOV24);
        for day in [-800_000, -1, 0, 1, 59, 60, 11_016, 20_000, 2_932_896] {
            let (y, m, d) = civil_from_days(day);
            assert_eq!(days_from_civil(y, m, d), day);
        }
        assert_eq!(weekday(days_from_civil(2026, 12, 16)), 4, "a Wednesday");
        assert_eq!(day_of(2027, 2, 29), None);
        assert!(day_of(2028, 2, 29).is_some());
    }

    // ------------------------------------------------- the prototype

    #[test]
    fn prototype_ticket() {
        let text = "Booking reference: LH7K2Q\n\n12 Dec  WAW 07:35 -> LIS 11:05  LH 1172\nSeat 14C. One cabin bag.\n\nOnline check-in opens 23 hours before departure. Your e-ticket is attached.";
        assert_eq!(until("Your e-ticket: Kyiv-Warsaw-Lisbon, 12 Dec", text), Some(on(2026, 12, 12)));
        // The body alone: a flight line with clock times in a ticket mail.
        assert_eq!(until("Your e-ticket", text), Some(on(2026, 12, 12)));
    }

    #[test]
    fn prototype_gate_change() {
        let text = "Your flight LH 1172 on 12 Dec now departs from gate B14. Departure time is unchanged.";
        assert_eq!(until("Gate change: LH 1172 now departs from B14", text), Some(on(2026, 12, 12)));
    }

    #[test]
    fn prototype_hotel() {
        let text = "Casa do Bairro, Lisbon\nCheck-in 12 Dec from 15:00, check-out 16 Dec until 11:00\nConfirmation number 4471.203.118";
        let nov18 = on(2026, 11, 18) + 18 * 3600;
        assert_eq!(find_until("Confirmation: Lisbon, 12-16 Dec", text, nov18), Some(on(2026, 12, 16)));
        assert_eq!(find_until("Your booking: Lisbon, 12-16 Dec", "", nov18), Some(on(2026, 12, 16)));
    }

    #[test]
    fn prototype_policy_and_due_date() {
        let text = "Your travel policy TR-88120 is active 11-17 Dec. Emergency line: +00 000 000 000.";
        assert_eq!(until("Travel policy TR-88120", text), Some(on(2026, 12, 17)));
        let text = "Your quarterly declaration is due by 9 December. File it in the online cabinet.";
        assert_eq!(until("Quarterly declaration due 9 Dec", text), Some(on(2026, 12, 9)));
    }

    #[test]
    fn prototype_mail_without_a_date() {
        assert_eq!(until("Re: Load test window on Thursday", "Thursday 14:00 works. I will keep the generator box up until you confirm the run finished."), None);
        let nov9 = on(2026, 11, 9);
        assert_eq!(find_until("Order 771204 is on its way: USB-C hub", "Your order 771204 has been handed to the carrier.\n1 x USB-C hub, 7 ports\nExpected delivery: 11 Nov", nov9), None);
        assert_eq!(until("Order 765018 delivered: mechanical keyboard", "Your order 765018 was delivered on 2 Oct."), None);
        assert_eq!(until("Invoice R0048213 for November", "Total: EUR 8.21\nPaid by: card ending 4410"), None);
    }

    // ------------------------------------------------------ shapes

    #[test]
    fn english_shapes() {
        let dec12 = Some(on(2026, 12, 12));
        for t in [
            "Valid until 12 Dec",
            "Valid until 12 December 2026",
            "Valid until Dec 12, 2026",
            "Valid until December 12th",
            "Valid until the 12th of December",
            "Valid until Sat, 12 Dec 2026",
            "Valid until 12.12.2026",
            "Valid until 12.12.26",
            "Valid until 2026-12-12",
            "Valid until 12/12/2026",
            "Valid until 12 Dec.",
            "Valid until (12 Dec)",
            "Offer expires 12 Dec at midnight",
            "Expiry date: 12 Dec 2026",
            "Deadline: 12 December",
            "Pay before 12 Dec",
            "Your appointment is on 12 Dec at 10:00",
            "The event takes place on December 12th",
        ] {
            assert_eq!(until("", t), dec12, "{t}");
        }
        assert_eq!(until("", "Valid until 25/12/2026"), Some(on(2026, 12, 25)));
        assert_eq!(until("", "Valid until 12/25/2026"), Some(on(2026, 12, 25)));
        assert_eq!(until("", "Check-out: Wed. 16 Dec 2026"), Some(on(2026, 12, 16)));
        assert_eq!(until("", "Check out 16 Dec"), Some(on(2026, 12, 16)));
    }

    #[test]
    fn ukrainian_and_russian() {
        let dec16 = Some(on(2026, 12, 16));
        for t in [
            "Дійсний до 16 грудня",
            "Пропозиція діє до 16.12.2026",
            "Термін дії: 16 грудня 2026 р.",
            "Оплатіть рахунок до 16 грудня",
            "Заїзд 12 грудня, виїзд 16 грудня",
            "Проживання з 12 по 16 грудня",
            "Виліт 16 грудня 2026 року о 07:35",
            "Квиток до Львова 16 грудня",
            "Посилка зберігається до 16 груд.",
            "Действителен до 16 декабря",
            "до 16 декабря",
            "Срок оплаты до 16.12.2026",
            "Вылет 16 декабря в 07:35",
            "Заезд 12 дек, выезд 16 дек",
            "Galioja iki 2026-12-16",
        ] {
            assert_eq!(until("", t), dec16, "{t}");
        }
        assert_eq!(until("", "Доставка до 16 грудня"), None);
        assert_eq!(until("", "Доставка до 16 декабря"), None);
        assert_eq!(until("", "Замовлення оформлено 16 грудня"), None);
        assert_eq!(until("", "Лист від 16 грудня"), None);
    }

    #[test]
    fn ranges_give_their_last_day() {
        assert_eq!(until("", "Stay: Dec 12-16, 2026"), Some(on(2026, 12, 16)));
        assert_eq!(until("", "Booking: 12 Dec – 16 Dec"), Some(on(2026, 12, 16)));
        assert_eq!(until("", "Rental 12 Dec 10:00 - 16 Dec 18:00"), Some(on(2026, 12, 16)));
        assert_eq!(until("", "Policy valid from 12.12.2026 to 16.01.2027"), Some(on(2027, 1, 16)));
        let dec20 = on(2026, 12, 20);
        assert_eq!(find_until("", "Your stay: 28 Dec – 3 Jan", dec20), Some(on(2027, 1, 3)));
        assert_eq!(find_until("", "Your stay: 28 Dec – 3 Jan 2027", dec20), Some(on(2027, 1, 3)));
        // A range that ended before the message arrived.
        assert_eq!(until("", "Your stay: 1-3 Nov 2026"), None);
        // A range without a word for it, or a delivery window.
        assert_eq!(until("", "Lisbon, 12-16 Dec"), None);
        assert_eq!(until("Order shipped", "Delivery 2-4 Dec"), None);
    }

    #[test]
    fn itinerary_layouts() {
        // Departure and arrival columns, day first with slashes: only one
        // reading lies ahead.
        let text = "GOING OUT          Flight Number: W6 1914\nDeparts from:          Arrives to:\nBarcelona (BCN)        Vilnius (VNO)\n05/12/2026 20:05       06/12/2026 00:45\nPayment date   Status\n22/11/2026   confirmed   89.99 EUR";
        assert_eq!(until("Your travel itinerary: JSPDKK", text), Some(on(2026, 12, 6)));
        // A two-digit year, the clock time on the line below.
        let text = "Your flight information\nTo Barcelona FR 847\nMilan (Bergamo) - Barcelona\nWed, 02 Dec 26\nDeparture time - 22:20\nArrival time - 23:55";
        assert_eq!(until("Ryanair Travel Itinerary", text), Some(on(2026, 12, 2)));
        // Not without a flight word, and not a date that is not alone.
        assert_eq!(until("Your order", "Wed, 02 Dec 26\nDelivery time - 22:20"), None);
        assert_eq!(until("Ryanair Travel Itinerary", "Booked Wed, 02 Dec 26\nDeparture time - 22:20"), None);
    }

    #[test]
    fn swapped_day_and_month() {
        // 05/12/2026 read as 12 May lies behind 24 Nov 2026: it is 5 Dec.
        assert_eq!(until("", "Valid until 05/12/2026"), Some(on(2026, 12, 5)));
        // Both readings ahead: unsure.
        let jan = on(2026, 1, 10);
        assert_eq!(find_until("", "Valid until 05/12/2026", jan), None);
        // Both behind: nothing.
        assert_eq!(until("", "Valid until 05/11/2026"), None);
    }

    #[test]
    fn the_last_end_wins() {
        let text = "Your e-ticket\n\n12 Dec  WAW 07:35 -> LIS 11:05  LH 1172\n19 Dec  LIS 12:00 -> WAW 17:20  LH 1173";
        assert_eq!(until("Your e-ticket", text), Some(on(2026, 12, 19)));
        let text = "Free cancellation until 5 Dec.\nCheck-in: 12 Dec 2026\nCheck-out: 16 Dec 2026";
        assert_eq!(until("Booking confirmed", text), Some(on(2026, 12, 16)));
        // An overnight flight lands the day after its departure.
        assert_eq!(until("", "Departure 12 Dec 22:10, arrival 13 Dec 06:05"), Some(on(2026, 12, 12)));
    }

    #[test]
    fn labels_above_dates() {
        assert_eq!(until("", "Check-out\nWed 16 Dec 2026"), Some(on(2026, 12, 16)));
        assert_eq!(until("", "Check-in      Check-out\n12 Dec 2026   16 Dec 2026"), Some(on(2026, 12, 16)));
        assert_eq!(until("", "Due date:\n9 December 2026"), Some(on(2026, 12, 9)));
        assert_eq!(until("", "Order date\n9 December 2026"), None);
        // A long line above is a sentence, not a label.
        let above = "We are glad to have you with us and hope you enjoy the stay, the check-out is easy";
        assert_eq!(until("", &format!("{above}\n16 Dec 2026")), None);
    }

    #[test]
    fn calendar_invitations() {
        let nov24 = NOV24;
        let s = "Invitation: Design review @ Thu 3 Dec 2026 14:00 - 15:00 (GMT)";
        assert_eq!(find_until(s, "", nov24), Some(on(2026, 12, 3)));
        let s = "Accepted: Оновлене запрошення: Interview | Team <> Me @ чт 3 груд. 2026 6пп - 7пп (GMT+2)";
        assert_eq!(find_until(s, "", nov24), Some(on(2026, 12, 3)));
        let s = "Invitation: Design review @ Fri Dec 4, 2026 2pm - 3pm (GMT)";
        assert_eq!(find_until(s, "", nov24), Some(on(2026, 12, 4)));
        // Not an invitation, or a cancelled one, or a weekday that does
        // not fit.
        assert_eq!(find_until("Lunch @ Thu 3 Dec 2026", "", nov24), None);
        assert_eq!(find_until("Canceled: Invitation: Design review @ Thu 3 Dec 2026", "", nov24), None);
        assert_eq!(find_until("Invitation: Design review @ Fri 3 Dec 2026", "", nov24), None);
        assert_eq!(find_until("Invitation: Daily sync @ Weekly from 9am on weekdays from Thu 3 Dec 2026", "", nov24), None);
    }

    #[test]
    fn subject_words_after_the_date() {
        assert_eq!(until("12 Dec: your flight to Lisbon", ""), Some(on(2026, 12, 12)));
        assert_eq!(until("12 Dec: your order has shipped", ""), None);
        assert_eq!(until("12 Dec: see you there", ""), None);
    }

    // ------------------------------------------------- not until dates

    #[test]
    fn a_start_without_its_end() {
        assert_eq!(until("", "Check-in 12 Dec"), None);
        assert_eq!(until("", "Arrival: 12 Dec 2026"), None);
        assert_eq!(until("", "Valid until 1 Dec. Check-in 12 Dec."), None);
        assert_eq!(until("", "Valid from 12 Dec"), None);
    }

    #[test]
    fn other_dates_are_not_until_dates() {
        for t in [
            "Ordered on 12 Dec",
            "Sent: Saturday, 12 December 2026 10:00",
            "Date: 12 Dec 2026",
            "Your subscription renews on 12 Dec",
            "See you on 12 Dec!",
            "Invoice date 12.12.2026",
            "Expected delivery: 12 Dec",
            "Version 12.12.26 is out",
            "Meet me on 12 Dec",
            "Born 12 December 1990",
        ] {
            assert_eq!(until("", t), None, "{t}");
        }
    }

    #[test]
    fn unsure_shapes_are_not_read() {
        for t in [
            "Valid until 16.12",
            "Valid until 1.2.3.4",
            "Valid until 12.12.2026.5",
            "Valid until A12 Dec",
            "Valid until 07:35Dec",
            "Valid until 1.12.26",
            "Valid until 12-12-26",
            "Valid until 32 Dec",
            "Valid until 31 Nov 2026",
            "Valid until 12 Foo 2026",
            "Valid until 0 Dec",
        ] {
            assert_eq!(until("", t), None, "{t}");
        }
    }

    #[test]
    fn only_dates_from_the_arrival_day_on() {
        assert_eq!(until("", "Valid until 12 Nov 2026"), None);
        assert_eq!(until("", "Valid until 24 Nov 2026"), Some(on(2026, 11, 24)));
        // Without a year: the next one on or after the arrival day, unless
        // that is most of a year away (the day has most likely just
        // passed).
        assert_eq!(until("", "Valid until 24 Nov"), Some(on(2026, 11, 24)));
        assert_eq!(until("", "Valid until 12 Jan"), Some(on(2027, 1, 12)));
        assert_eq!(until("", "Valid until 20 Sep"), Some(on(2027, 9, 20)));
        assert_eq!(until("", "Valid until 23 Nov"), None);
        assert_eq!(until("", "Valid until 1 Oct"), None);
        let mar1 = on(2027, 3, 1);
        assert_eq!(find_until("", "Valid until 29 Feb", mar1), Some(on(2028, 2, 29)));
        // Too far ahead.
        assert_eq!(until("", "Valid until 12 Dec 2040"), None);
        assert_eq!(until("", "Valid until 12 Nov 2031"), Some(on(2031, 11, 12)));
    }

    #[test]
    fn a_weekday_that_disagrees_drops_the_date() {
        assert_eq!(until("", "Check-out: Wed 16 Dec 2026"), Some(on(2026, 12, 16)));
        assert_eq!(until("", "Check-out: Tue 16 Dec 2026"), None);
        assert_eq!(until("", "Check-out: Tuesday, 16 Dec"), None);
        assert_eq!(until("", "Виїзд: середа, 16 грудня"), Some(on(2026, 12, 16)));
    }

    #[test]
    fn quoted_replies_and_odd_arrival_times() {
        assert_eq!(until("Re: trip", "Sounds good.\n\n> Valid until 16 Dec"), None);
        for t in [i64::MIN, i64::MAX, -1, 0, 253_402_300_799 + 1] {
            let _ = find_until("Valid until 16 Dec", "Valid until 16 Dec 2026", t);
        }
        assert_eq!(find_until("", "Valid until 16 Dec 2026", 0), None);
    }

    /// Classes of wrong dates once found on real mail, each made up anew.
    #[test]
    fn wrong_classes_seen_on_real_mail() {
        // A card "ending in" its digits.
        assert_eq!(until("", "Your card ending in 4410 was terminated on 27/11/2026."), None);
        // A weak word anywhere in the subject does not name a later date.
        assert_eq!(until("CI run failed: fix the parser before release; 15 December copies", ""), None);
        // A shop called IKI (Lithuanian "until") as a label.
        assert_eq!(until("Purchase receipt", "IKI (Taikos)\nNovember 26, 2026, 19:25\nTickets: 2"), None);
        // A message's own time stamp on the day it arrived, in a mail that
        // mentions tickets.
        assert_eq!(until("New comment", "Nov 24, 2026, 4:36 PM · Support tickets"), None);
        // A delivery window under its label, and a range in an order mail.
        assert_eq!(until("Відправлено - Замовлення №123", "Дата доставки:\nз 26.11.2026 до 28.11.2026"), None);
        assert_eq!(until("Order 123 shipped", "Arrives: 26 Nov – 28 Nov"), None);
        // A report's period opened by "from" alone.
        assert_eq!(until("Incident report", "The file covers 80 fixings from 7 to 26 Dec against the index."), None);
        // But an end word still counts in an order mail.
        assert_eq!(until("Замовлення №123 прибуло", "Посилка зберігається до 28.11.2026"), Some(on(2026, 11, 28)));
    }

    #[test]
    fn a_schedule_gives_none() {
        let text: String = (0..80).map(|i| format!("Event {} Jan 2027\n", 1 + i % 28)).collect();
        assert_eq!(until("Events this season", &text), None);
        let text: String = (0..20).map(|i| format!("Event {} Jan 2027\n", 1 + i)).collect();
        assert_eq!(until("Events this season", &text), Some(on(2027, 1, 20)));
    }

    #[test]
    fn empty_and_odd_input() {
        assert_eq!(until("", ""), None);
        assert_eq!(until("until", "until until 12"), None);
        assert_eq!(until("Valid until", "Valid until\u{0}12 Dec"), None);
        assert_eq!(until("", "Valid until 😀12 Dec"), None);
        assert_eq!(until("", "Valid until 12\u{A0}Dec"), Some(on(2026, 12, 12)));
    }
}
