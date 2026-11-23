//! One-time codes: the sign-in or confirmation code a machine-sent email
//! exists to deliver.
//!
//! The owner's commonest use of mail at the computer is "read the code, type
//! it, delete the email", so the core finds the code once at sync and the
//! window offers it on the notification itself.
//!
//! The button copies blind, so the rule is built for precision; a code it
//! misses is typed by hand, a wrong one is pasted. In order:
//!
//! 1. **Shapes.** 4 to 8 digits (`482913`); digits in equal groups joined by
//!    single spaces or hyphens (`482 913`, `48-29-13`, `4 8 2 9 1 3`); one
//!    capital and a hyphen before 4 to 8 digits (`G-482913`, given as the
//!    digits, which is what code fields take); 6 to 10 capitals and digits
//!    with at least one of each, optionally in equal hyphenated groups
//!    (`K7Q2ZP`, `A1B2-C3D4`). A candidate glued to anything else is not
//!    one, which rules out dates, times, decimals, versions, URLs, e-mail
//!    addresses, masked numbers (`****1234`), `#12345`, `+380…`, `$12`.
//! 2. **Not a number of another kind.** The word before it is not a label
//!    (order, invoice, tracking, account, ticket, phone, card, total, and
//!    the same in the other languages), a currency or a mask, and the word
//!    after it is not a unit or currency (`1440 minutes`, `2500 грн`). A year
//!    (1900 to 2099) counts only right after "code:" or "code is".
//! 3. **Named as a code.** A code noun (code, passcode, OTP, PIN, код,
//!    kodas, Code, código, …; "password" only as "one-time password",
//!    "temporary password", "одноразовий пароль", …) names it: right before
//!    it with at most small words between (`Your code is 482913`, `Код:
//!    482913`), right after it (`482913 is your Acme code`), earlier in the
//!    same sentence, or, for a code alone on its line, as the deciding word
//!    of the line above or below. On every path the nearest deciding word
//!    wins: a label (`Order number`) closer than the code noun breaks the
//!    link. A code noun with a modifier beside it that makes it another kind
//!    of code (zip, postal, promo, coupon, gift, tracking, booking, error,
//!    pickup, registration, authorization, поштовий, знижки, отримання,
//!    pašto, nuolaidos, atsiėmimo, …) names nothing. The last line of the
//!    origin-bound format (`@example.com #482913`) names a code by itself.
//! 4. **For signing in.** Unless the code noun is right next to a digit
//!    code, a word saying what the code is for (verification, sign-in,
//!    login, security, one-time, confirm, two-factor, підтвердження, входу,
//!    patvirtinimo, prisijungimo, …) must stand within a few words of the
//!    code, on the lines around it, or in the subject. Letter-and-digit
//!    codes always need it.
//! 5. **Not a promotion, a parcel, a booking or a meeting.** Discount and
//!    promo words (off, discount, coupon, checkout, знижка, промокод,
//!    nuolaida, `20%`), parcel-delivery words (courier, parcel locker,
//!    посилка, siunta, paštomatas), travel-booking words (booking,
//!    itinerary, flight) or meeting words (meeting, webinar, Zoom) around
//!    the code or in the subject veto it: those are promo codes, pickup
//!    PINs, booking references and meeting passcodes, which this button
//!    must not offer. A value the message anywhere calls something else
//!    (`Use promotion code K7Q2ZP`) is never offered, and a line with more
//!    than three candidates is a list of numbers, not a code.
//! 6. **One answer.** A candidate's strength is 4 for an origin-bound line,
//!    2 when named right next to it, 1 when named in its sentence or around
//!    its line, plus 1 when the subject and the body carry the same value.
//!    The strongest value wins; two different values at the top strength
//!    give `None`.
//!
//! Work is linear in the input. Only lines with an ASCII digit are split
//! into words, keywords are looked up only on lines that have a candidate,
//! and every look around a candidate is capped at a few words or a few
//! hundred bytes.

use std::collections::HashMap;
use std::sync::OnceLock;

/// The one-time code in a message, if it has exactly one worth offering.
///
/// `subject` is the message's subject; `text` is the readable text this
/// crate produced for the body. The result is the code as it should be
/// pasted: no spaces or separators the sender added for readability.
///
/// Returns `None` when the message has no code or when two candidates are
/// equally plausible: a wrong code on a "copy" button is worse than none.
pub fn find_code(subject: &str, text: &str) -> Option<String> {
    let mut found = Found::default();
    let subject = head(first_line(subject), WINDOW * 2);
    let mut words = Vec::new();
    split_words(subject, &mut words);
    classify_all(&mut words);
    let subject_info = Around {
        qual: words.iter().any(|w| has(w, QUAL)),
        veto: words.iter().any(|w| has(w, VETO)),
    };
    scan_line(&words, &subject_info, Place::Subject, &mut found);

    // The converter never produces more than `MAX_TEXT`; a caller that
    // passes more (raw text from elsewhere) still gets bounded work.
    let text = head(text, crate::MAX_TEXT);
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let mut cands = Vec::new();
    for (i, &l) in lines.iter().enumerate() {
        if found.overflow {
            break;
        }
        // A quoted reply holds old codes, not this message's.
        if l.starts_with('>') || !l.bytes().any(|b| b.is_ascii_digit()) {
            continue;
        }
        split_words(l, &mut words);
        candidates(&words, &mut cands);
        if cands.is_empty() && origin_bound(&words).is_none() {
            continue;
        }
        classify_all(&mut words);
        let near = |j: Option<usize>| match j.and_then(|j| lines.get(j)) {
            Some(n) if !n.starts_with('>') => *n,
            _ => "",
        };
        let neighbours = Neighbours {
            above: [tail(near(i.checked_sub(2)), WINDOW), tail(near(i.checked_sub(1)), WINDOW)],
            below: head(near(Some(i + 1)), WINDOW),
        };
        scan_body_line(&words, &cands, &neighbours, &subject_info, &mut found);
    }
    found.best()
}

/// How much of a neighbouring line is read, in bytes.
const WINDOW: usize = 240;
/// How many words on each side of a candidate are read on its own line.
const REACH: usize = 12;
/// Distinct candidates kept per message; past this the message is a list
/// of numbers (or hostile) and gives no answer.
const MAX_CANDIDATES: usize = 16;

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

// ---------------------------------------------------------------- words

/// A whitespace-separated word of a line.
#[derive(Clone, Copy)]
struct Word<'a> {
    /// The word without the punctuation around it.
    core: &'a str,
    /// Punctuation was cut from the start / the end.
    lead: bool,
    trail: bool,
    /// A colon follows it (`Code:`).
    colon: bool,
    /// A sentence ends after it (`.`, `!` or `?` follows it).
    stop: bool,
    /// One space-like character separates it from the word before.
    tight: bool,
    /// Keyword classes, filled by [`classify_all`].
    class: u16,
}

fn has(w: &Word, class: u16) -> bool {
    w.class & class != 0
}

fn is_lead_punct(c: char) -> bool {
    matches!(c, '(' | '[' | '{' | '"' | '\'' | '«' | '“' | '‘' | '„' | '<' | '¿' | '¡')
}

fn is_trail_punct(c: char) -> bool {
    matches!(
        c,
        ')' | ']' | '}' | '"' | '\'' | '»' | '”' | '’' | '>' | '.' | ',' | ':' | ';' | '!' | '?' | '…'
    )
}

fn split_words<'a>(line: &'a str, out: &mut Vec<Word<'a>>) {
    out.clear();
    let mut gap = 0usize;
    let mut start = None;
    let push = |s: &'a str, gap: usize, out: &mut Vec<Word<'a>>| {
        let core0 = s.trim_start_matches(is_lead_punct);
        let core = core0.trim_end_matches(is_trail_punct);
        let cut = &core0[core.len()..];
        out.push(Word {
            core,
            lead: core0.len() != s.len(),
            trail: !cut.is_empty(),
            colon: cut.contains(':'),
            stop: cut.contains(['.', '!', '?']),
            tight: gap == 1,
            class: 0,
        });
    };
    for (i, c) in line.char_indices() {
        if c.is_whitespace() {
            if let Some(s) = start.take() {
                push(&line[s..i], gap, out);
                gap = 0;
            }
            gap += 1;
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        push(&line[s..], gap, out);
    }
}

/// Splits and classifies a neighbouring line.
fn words_of(line: &str) -> Vec<Word<'_>> {
    let mut ws = Vec::new();
    split_words(line, &mut ws);
    classify_all(&mut ws);
    ws
}

// ------------------------------------------------------------- keywords

/// Names a code: code, код, kodas, PIN.
const ANCHOR: u16 = 1;
/// Says what a code is for: verification, sign-in, підтвердження.
const QUAL: u16 = 2;
/// Makes a code noun beside it another kind of code: zip, promo.
const NEG_MOD: u16 = 4;
/// Labels a number as something else: order, invoice, phone.
const NEG_LABEL: u16 = 8;
/// Small words between a code noun and its code: is, це, yra.
const FILLER: u16 = 16;
/// A unit or currency after a number: minutes, грн, km.
const UNIT: u16 = 32;
/// Masks the start of an account number: ****, XXXX, ••••.
const MASK: u16 = 64;
/// A password noun, a code noun only after "one-time" or "temporary".
const PASSWORD: u16 = 128;
/// "one-time", "temporary": turns a password noun into a code noun.
const ONE_TIME: u16 = 256;
/// Promotion, parcel-delivery, travel-booking and meeting words.
const VETO: u16 = 512;
/// "sign", "log": a qualifier when "in", "up" or "on" follows.
const SIGN: u16 = 1024;

/// Code nouns, lower case, in the inflections that occur in mail.
const ANCHORS: &[&str] = &[
    // English
    "code", "codes", "passcode", "otp", "pin",
    // Ukrainian, Russian
    "код", "коду", "кодом", "коді", "кода",
    // Lithuanian
    "kodas", "kodą", "kodo", "kodu", "kode", "kodai", "kodų",
    // German, French, Spanish, Portuguese, Italian, Polish, Dutch, Czech
    "bestätigungscode", "sicherheitscode", "anmeldecode", "verifizierungscode", "einmalcode", "tan", "código",
    "codigo", "codice", "kod", "kodem", "verificatiecode", "beveiligingscode", "kód",
];

const PASSWORDS: &[&str] = &[
    "password", "пароль", "пароля", "паролем", "slaptažodis", "slaptažodį", "slaptažodžio", "passwort",
    "kennwort", "hasło", "contraseña", "senha",
];

const ONE_TIMES: &[&str] = &[
    "one-time", "onetime", "temporary", "single-use", "одноразовий", "одноразового", "одноразовый",
    "одноразового", "тимчасовий", "временный", "vienkartinis", "vienkartinį", "laikinas", "laikinąjį",
    "einmal", "einmaliges", "temporaire", "temporal", "jednorazowe",
];

/// Words that say a code is for signing in or confirming, lower case.
const QUALS: &[&str] = &[
    // English
    "verification", "verify", "verifying", "confirm", "confirmation", "confirming", "security", "sign-in",
    "signin", "sign-up", "signup", "login", "log-in", "authentication", "authenticate", "authenticator",
    "2fa", "two-factor", "two-step", "2-step", "2-factor", "mfa", "one-time", "onetime", "single-use",
    "activation", "activate", "identity", "passcode", "otp", "registration", "temporary", "verified",
    // Ukrainian
    "підтвердження", "підтвердити", "підтвердіть", "верифікації", "верифікаційний", "перевірки",
    "входу", "вхід", "увійти", "одноразовий", "одноразового", "безпеки", "автентифікації",
    "двофакторної", "двоетапної", "активації", "реєстрації", "відновлення",
    // Russian
    "подтверждения", "подтвердить", "подтвердите", "входа", "вход", "войти", "одноразовый",
    "безопасности", "проверки", "верификации", "активации", "регистрации", "восстановления",
    "аутентификации",
    // Lithuanian
    "patvirtinimo", "patvirtinti", "patvirtinkite", "prisijungimo", "prisijungti", "prisijungimui",
    "vienkartinis", "vienkartinį", "vienkartinio", "saugos", "tapatybės", "patikrinimo", "aktyvavimo",
    "autentifikavimo", "registracijos", "atkūrimo",
    // German, French, Spanish, Portuguese, Italian, Polish, Dutch
    "bestätigungscode", "sicherheitscode", "anmeldecode", "verifizierungscode", "einmalcode",
    "bestätigung", "anmeldung", "verifizierung", "anmelden", "vérification", "sécurité", "connexion",
    "verificación", "seguridad", "confirmación", "verificação", "segurança", "verifica", "sicurezza",
    "accesso", "weryfikacyjny", "weryfikacji", "logowania", "jednorazowy", "verificatiecode",
    "beveiligingscode", "inloggen", "verificatie",
];

/// Modifiers that make a code noun beside them some other code.
const NEG_MODS: &[&str] = &[
    // English
    "zip", "postal", "post", "postcode", "promo", "promotional", "coupon", "discount", "voucher", "gift",
    "referral", "invite", "invitation", "bonus", "offer", "sale", "tracking", "track", "order", "booking",
    "reservation", "reference", "ref", "error", "status", "source", "qr", "bar", "country", "area", "dial",
    "sort", "swift", "bic", "bank", "tax", "product", "item", "article", "pickup", "pick-up", "collection",
    "locker", "parcel", "redemption", "reward", "rewards", "savings", "door", "gate", "course", "class",
    "colour", "color", "style", "airport", "flight", "seat", "fare", "promotion", "member", "customer",
    "lock", "meeting", "conference", "company", "short", "fi", "reg", "donation", "store", "online",
    "membership", "anti-phishing", "antiphishing", "phishing", "authorization", "authorisation",
    "approval", "sample", "samples", "example", "examples", "unique", "special", "personal", "routing",
    "branch", "fiscal", "dress", "access", "event", "ticket", "shopping", "partner", "affiliate", "card",
    "giftcard", "cvv", "cvc",
    // Ukrainian, Russian
    "поштовий", "почтовый", "промо", "знижки", "знижку", "скидки", "скидку", "купона", "купону",
    "подарунковий", "подарочный", "отримання", "получения", "посилки", "посылки", "відстеження",
    "отслеживания", "замовлення", "заказа", "єдрпоу", "едрпоу", "іпн", "инн", "країни", "страны",
    "товару", "товара", "помилки", "ошибки", "акції", "акции", "бонусний", "реферальний", "реферальный",
    "домофона", "авторизації", "авторизации", "уктзед", "отримувача", "получателя", "платника",
    "плательщика", "фіскальний", "фискальный", "чека", "спеціальні", "специальные", "qr-код",
    "банку", "банка", "мфо", "картки", "карти", "карты",
    // Lithuanian
    "pašto", "nuolaidos", "kupono", "akcijos", "dovanų", "siuntos", "atsiėmimo", "užsakymo", "sekimo",
    "prekės", "šalies", "pvm", "įmonės", "asmens", "banko", "klaidos", "nuolaidų", "paštomato",
    "mokėtojo", "gavėjo", "kortelės",
    // German, French, Spanish, Polish
    "gutschein", "gutscheincode", "rabatt", "rabattcode", "aktionscode", "postleitzahl", "promotionnel",
    "réduction", "descuento", "cupón", "promocional", "pocztowy", "rabatowy", "kupon",
];

/// Labels that make a number next to them something other than a code.
const NEG_LABELS: &[&str] = &[
    // English
    "order", "invoice", "tracking", "ticket", "account", "acct", "booking", "reservation", "reference",
    "ref", "customer", "member", "membership", "client", "case", "phone", "tel", "telephone", "mobile",
    "fax", "transaction", "receipt", "card", "ending", "amount", "total", "price", "item", "qty",
    "quantity", "sku", "model", "serial", "flight", "seat", "gate", "room", "apt", "suite", "unit",
    "street", "box", "zip", "postcode", "id", "#", "iban", "contract", "policy", "parcel", "shipment",
    "package", "issue", "pr", "build", "run", "version", "meeting", "webinar", "dial-in", "extension",
    "ext", "year", "since", "copyright", "©", "vat", "loyalty", "points", "balance", "registration",
    "reg", "license", "licence", "inn", "kpp", "ogrn",
    // Ukrainian, Russian
    "замовлення", "замовленням", "рахунок", "рахунку", "накладна", "накладної", "ттн", "квитанція",
    "картка", "картки", "карткою", "телефон", "телефону", "тел", "номер", "сума", "разом", "ціна",
    "заказ", "заказа", "счет", "счёт", "сумма", "карта", "карты", "посилка", "посилки", "відправлення",
    "договір", "договору", "договор", "заявка", "заявки", "№", "рік", "год", "реєстраційний",
    "регистрационный", "єдрпоу", "едрпоу",
    // Lithuanian
    "užsakymas", "užsakymo", "užsakymą", "sąskaita", "sąskaitos", "telefonas", "telefono", "kortelė",
    "kortelės", "suma", "kaina", "siunta", "siuntos", "sutartis", "sutarties", "numeris", "metai",
    // German, French, Spanish, Polish
    "bestellung", "bestellnummer", "rechnung", "konto", "kundennummer", "commande", "facture", "pedido",
    "factura", "zamówienie", "zamówienia", "faktura", "konta",
];

const FILLERS: &[&str] = &[
    "is", "are", "was", "-", "–", "—", ":", "=", "here", "here's", "below", "your", "the", "a", "this",
    "это", "це", "є", "ваш", "вашого", "ваш:", "yra", "jūsų", "šis", "ist", "lautet", "est", "es", "é",
    "è", "jest", "wynosi", "to", "number", "nr", "no", "#", "will", "be", "as", "use", "enter",
];

const UNITS: &[&str] = &[
    "minutes", "minute", "min", "mins", "hours", "hour", "hrs", "h", "seconds", "second", "sec", "secs",
    "days", "day", "weeks", "months", "years", "хвилин", "хвилини", "хв", "годин", "години", "секунд",
    "днів", "дні", "минут", "минуты", "мин", "часов", "часа", "дней", "minučių", "valandų", "valandos",
    "sekundžių", "dienų", "dienos", "minuten", "stunden", "km", "kg", "g", "m", "cm", "mm", "mb", "gb",
    "kb", "tb", "pcs", "шт", "vnt", "items", "points", "балів", "баллов", "taškų", "%", "грн", "uah",
    "eur", "usd", "gbp", "pln", "zł", "rub", "руб", "₴", "€", "$", "£", "kr", "chf", "euro", "euros",
    "dollars", "гривень", "гривні", "eurų", "people", "users", "members", "steps", "orders", "followers",
    "views", "likes", "kcal", "ml", "l", "px", "pt", "x", "usdt", "btc", "eth",
];

/// Promotion, parcel-delivery, travel-booking and meeting words.
const VETOES: &[&str] = &[
    // Promotions
    "off", "discount", "discounts", "coupon", "coupons", "checkout", "purchase", "sale", "deal", "deals",
    "voucher", "cashback", "promo", "promocode", "промокод", "промокоду", "промокодом", "знижка", "знижки",
    "знижку", "знижкою", "скидка", "скидки", "скидку", "nuolaida", "nuolaidos", "nuolaidą", "kuponas",
    "kupono", "gutschein", "rabatt", "descuento", "réduction",
    // Parcels and couriers
    "courier", "parcel", "locker", "lockers", "parcels", "siunta", "siuntą", "siuntos", "siuntinys",
    "paštomatą", "paštomatas", "paštomate", "paštomato", "paštomatų", "kurjeris", "kurjeriui", "kurjeriu",
    "pristatyta", "pristatymo", "pristatyti", "pristatysime", "посилка", "посилку", "посилки",
    "поштомат", "поштомату", "поштоматі", "кур'єр", "кур'єру", "курʼєр", "курьер", "курьеру", "посылка",
    "посылку", "постамат", "постамата", "paczka", "paczkomat", "paket", "packstation",
    // Travel bookings: a booking reference looks like a letter code
    "itinerary", "booking", "reservation", "flight", "boarding", "pnr", "бронювання", "бронирования",
    "рейс", "рейсу", "квиток", "билет", "rezervacija", "rezervacijos", "skrydis", "skrydžio",
    // Meeting invitations: "Meeting ID … Passcode: 482913"
    "meeting", "webinar", "zoom", "dial-in", "зустріч", "зустрічі", "встреча", "встречи", "конференції",
    "конференции", "susitikimas", "susitikimo",
];

fn table() -> &'static HashMap<&'static str, u16> {
    static TABLE: OnceLock<HashMap<&'static str, u16>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t: HashMap<&'static str, u16> = HashMap::new();
        for (list, class) in [
            (ANCHORS, ANCHOR),
            (PASSWORDS, PASSWORD),
            (ONE_TIMES, ONE_TIME),
            (QUALS, QUAL),
            (NEG_MODS, NEG_MOD),
            (NEG_LABELS, NEG_LABEL),
            (FILLERS, FILLER),
            (UNITS, UNIT),
            (VETOES, VETO),
            (&["sign", "signing", "log", "logging"][..], SIGN),
        ] {
            for w in list {
                *t.entry(w).or_default() |= class;
            }
        }
        t
    })
}

fn classify(core: &str) -> u16 {
    if core.is_empty() || core.len() > 40 {
        return 0;
    }
    if core.chars().count() >= 2 && core.chars().all(|c| matches!(c, '*' | '•' | '·' | 'x' | 'X' | '●' | '∗' | '…')) {
        return MASK;
    }
    let mut class = 0;
    if core.starts_with(['$', '€', '£', '₴', '¥', '₽']) || core.ends_with(['$', '€', '£', '₴', '¥', '₽']) {
        class |= UNIT;
    }
    if core.ends_with('%') && core.len() > 1 {
        class |= VETO;
    }
    if core.contains('/') {
        // Zip/Postal, Code/Код: each part counts, and "Pin/Zip" is no code
        // noun.
        let c = core.split('/').fold(class, |c, p| c | classify(p));
        return if c & (NEG_MOD | NEG_LABEL) != 0 { c & !ANCHOR } else { c };
    }
    let mut buf = [0u8; 64];
    let mut n = 0;
    for c in core.chars().flat_map(char::to_lowercase) {
        let c = if c == '’' { '\'' } else { c };
        let mut b = [0u8; 4];
        let s = c.encode_utf8(&mut b);
        if n + s.len() > buf.len() {
            return class;
        }
        buf[n..n + s.len()].copy_from_slice(s.as_bytes());
        n += s.len();
    }
    let Ok(w) = std::str::from_utf8(&buf[..n]) else {
        return class;
    };
    class | table().get(w).copied().unwrap_or(0)
}

/// Classifies every word, then the pairs: "sign in" and "log in" say what a
/// code is for; "one-time password" is a code noun.
fn classify_all(words: &mut [Word]) {
    for w in words.iter_mut() {
        w.class = classify(w.core);
    }
    for k in 0..words.len() {
        let next = words.get(k + 1).map(|w| w.core.to_ascii_lowercase());
        if has(&words[k], SIGN) && matches!(next.as_deref(), Some("in" | "into" | "up" | "on")) {
            words[k].class |= QUAL;
        }
        if has(&words[k], PASSWORD) && k > 0 && has(&words[k - 1], ONE_TIME) {
            words[k].class |= ANCHOR;
        }
    }
}

// ----------------------------------------------------------- candidates

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    Digits,
    /// Letters and digits.
    Mixed,
}

struct Candidate {
    value: String,
    shape: Shape,
    /// Index of the first word and one past the last.
    first: usize,
    end: usize,
}

/// Most candidates one line may hold; a line with more is a list of
/// numbers, not a code.
const MAX_PER_LINE: usize = 3;

/// Finds the candidates of one line, in order, stopping after one more
/// than [`MAX_PER_LINE`].
fn candidates(words: &[Word], out: &mut Vec<Candidate>) {
    out.clear();
    let digits = |s: &str| !s.is_empty() && s.len() <= 8 && s.bytes().all(|b| b.is_ascii_digit());
    let mut i = 0;
    while i < words.len() && out.len() <= MAX_PER_LINE {
        let w = &words[i];
        // A run of digit words joined by single spaces: 482 913, 4 8 2 9 1 3.
        if digits(w.core) {
            let mut j = i + 1;
            while j < words.len() {
                let n = &words[j];
                let joined = n.tight && !words[j - 1].trail && !n.lead;
                if !joined || !digits(n.core) {
                    break;
                }
                j += 1;
            }
            let run = &words[i..j];
            let total: usize = run.iter().map(|w| w.core.len()).sum();
            let equal = run.iter().all(|r| r.core.len() == w.core.len());
            if (4..=8).contains(&total) && (run.len() == 1 || (equal && w.core.len() <= 4)) {
                let mut value = String::with_capacity(total);
                run.iter().for_each(|r| value.push_str(r.core));
                out.push(Candidate { value, shape: Shape::Digits, first: i, end: j });
            }
            i = j;
            continue;
        }
        if let Some((value, shape)) = one_word(w.core) {
            out.push(Candidate { value, shape, first: i, end: i + 1 });
        }
        i += 1;
    }
}

/// A single word that is a code with hyphens or letters: 482-913,
/// G-482913, K7Q2ZP, A1B2-C3D4.
fn one_word(core: &str) -> Option<(String, Shape)> {
    let b = core.as_bytes();
    if b.len() < 5 || b.len() > 14 || !b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-') {
        return None;
    }
    // G-482913: a one-letter prefix, pasted without it.
    if b[0].is_ascii_uppercase() && b[1] == b'-' && b[2..].iter().all(u8::is_ascii_digit) {
        return (4..=8).contains(&(b.len() - 2)).then(|| (core[2..].to_owned(), Shape::Digits));
    }
    let mut groups = core.split('-');
    let len = groups.next().map_or(0, str::len);
    let mut count = 1;
    for g in groups {
        if g.len() != len {
            return None;
        }
        count += 1;
    }
    if len == 0 || count > 3 {
        return None;
    }
    let value: String = core.split('-').collect();
    let digit_count = value.bytes().filter(u8::is_ascii_digit).count();
    if digit_count == value.len() {
        // 482-913, 48-29-13; a lone number is a digit run, not this.
        return (count > 1 && (4..=8).contains(&value.len()) && len <= 4).then_some((value, Shape::Digits));
    }
    let upper = value.bytes().all(|c| c.is_ascii_digit() || c.is_ascii_uppercase());
    (upper && digit_count > 0 && (6..=10).contains(&value.len())).then_some((value, Shape::Mixed))
}

/// The last line of the origin-bound format: `@example.com #482913`.
fn origin_bound(words: &[Word]) -> Option<String> {
    let [host, code] = words else { return None };
    let host = host.core.strip_prefix('@')?;
    let code = code.core.strip_prefix('#')?;
    let ok_host = host.contains('.') && host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    let ok_code = (4..=10).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_alphanumeric());
    (ok_host && ok_code).then(|| code.to_owned())
}

// ------------------------------------------------------------- judging

/// The lines with text around a body line: two above (their ends), one
/// below (its start).
struct Neighbours<'a> {
    above: [&'a str; 2],
    below: &'a str,
}

/// What the subject says.
struct Around {
    qual: bool,
    veto: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    Subject,
    Body,
}

/// Strengths: named in its sentence or around its line; named right next
/// to it; the origin-bound line.
const NAMED: u8 = 1;
const NEXT_TO: u8 = 2;
const ORIGIN_BOUND: u8 = 4;

/// A value seen as a candidate.
struct Item {
    value: String,
    /// Best strength; 0 when never named as a code.
    strength: u8,
    subject: bool,
    body: bool,
    /// Somewhere the message calls it something else (a promotion code, an
    /// order number): it is never offered.
    other: bool,
}

#[derive(Default)]
struct Found {
    items: Vec<Item>,
    overflow: bool,
}

impl Found {
    fn add(&mut self, value: &str, verdict: Verdict, place: Place) {
        let it = match self.items.iter().position(|it| it.value == value) {
            Some(i) => &mut self.items[i],
            None if self.items.len() < MAX_CANDIDATES => {
                self.items.push(Item { value: value.to_owned(), strength: 0, subject: false, body: false, other: false });
                self.items.last_mut().expect("just pushed")
            }
            None => {
                self.overflow = true;
                return;
            }
        };
        match verdict {
            Verdict::Code(s) => {
                it.strength = it.strength.max(s);
                it.subject |= place == Place::Subject;
                it.body |= place == Place::Body;
            }
            Verdict::Other => it.other = true,
            Verdict::Unknown => {}
        }
    }

    fn best(self) -> Option<String> {
        if self.overflow {
            return None;
        }
        let score = |it: &Item| it.strength + u8::from(it.subject && it.body);
        let named = || self.items.iter().filter(|it| it.strength > 0 && !it.other);
        let top = named().map(score).max()?;
        let mut best = named().filter(|it| score(it) == top);
        let first = best.next()?;
        best.next().is_none().then(|| first.value.clone())
    }
}

/// What the words around a candidate make of it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Verdict {
    /// Named as a code, with this strength.
    Code(u8),
    /// Named as something else, or in a promotion or parcel notice.
    Other,
    /// Neither.
    Unknown,
}

fn scan_line(words: &[Word], subject: &Around, place: Place, found: &mut Found) {
    let mut cands = Vec::new();
    candidates(words, &mut cands);
    let none = Neighbours { above: ["", ""], below: "" };
    judge_all(words, &cands, &none, subject, place, found);
}

fn scan_body_line(words: &[Word], cands: &[Candidate], near: &Neighbours, subject: &Around, found: &mut Found) {
    if let Some(code) = origin_bound(words) {
        found.add(&code, Verdict::Code(ORIGIN_BOUND), Place::Body);
        return;
    }
    judge_all(words, cands, near, subject, Place::Body, found);
}

fn judge_all(words: &[Word], cands: &[Candidate], near: &Neighbours, subject: &Around, place: Place, found: &mut Found) {
    if cands.is_empty() || cands.len() > MAX_PER_LINE {
        return;
    }
    let lines: [Vec<Word>; 3] = [words_of(near.above[0]), words_of(near.above[1]), words_of(near.below)];
    let around_qual = lines.iter().flatten().any(|w| has(w, QUAL));
    let around_veto = lines.iter().flatten().any(|w| has(w, VETO));
    for c in cands {
        let lo = c.first.saturating_sub(REACH);
        let hi = (c.end + REACH).min(words.len());
        let window = &words[lo..hi];
        let verdict = if subject.veto || around_veto || window.iter().any(|w| has(w, VETO)) {
            Verdict::Other
        } else {
            let near_qual = around_qual || window.iter().any(|w| has(w, QUAL));
            judge(c, words, &lines, place, near_qual, subject.qual)
        };
        found.add(&c.value, verdict, place);
    }
}

/// Whether the code noun at `k` is made another kind of code by a word
/// beside it.
fn negated(words: &[Word], k: usize) -> bool {
    let before = k.checked_sub(1).map(|p| &words[p]);
    let after = words.get(k + 1);
    before.is_some_and(|w| has(w, NEG_MOD)) || after.is_some_and(|w| has(w, NEG_MOD))
}

/// What a word decides about a number near it: names it as a code (true),
/// labels it as something else (false), or neither.
fn decides(words: &[Word], k: usize) -> Option<bool> {
    let w = &words[k];
    if has(w, ANCHOR) {
        return Some(!negated(words, k));
    }
    has(w, NEG_LABEL).then_some(false)
}

/// The last deciding word of a line (for a code on the line below it).
fn last_decision(words: &[Word]) -> Option<bool> {
    (0..words.len()).rev().find_map(|k| decides(words, k))
}

/// The first deciding word of a line (for a code on the line above it).
fn first_decision(words: &[Word]) -> Option<bool> {
    (0..words.len()).find_map(|k| decides(words, k))
}

fn judge(c: &Candidate, words: &[Word], lines: &[Vec<Word>; 3], place: Place, near_qual: bool, subject_qual: bool) -> Verdict {
    let before = c.first.checked_sub(1).map(|p| &words[p]);
    let after = words.get(c.end);
    // A price, an amount of time, a masked account number.
    if before.is_some_and(|w| has(w, MASK | UNIT)) || after.is_some_and(|w| has(w, UNIT | MASK)) {
        return Verdict::Other;
    }
    let year = c.shape == Shape::Digits && c.value.len() == 4 && matches!(&c.value[..2], "19" | "20");

    // Back through the sentence: the nearest deciding word.
    let mut named = None;
    let mut fillers = 0;
    let mut k = c.first;
    while k > 0 && c.first - k < REACH {
        k -= 1;
        let w = &words[k];
        if w.stop {
            break;
        }
        if let Some(yes) = decides(words, k) {
            let adjacent = fillers == c.first - k - 1 && fillers <= 4;
            if !yes {
                return Verdict::Other;
            }
            let colon = w.colon || fillers > 0;
            named = Some(if adjacent && (!year || colon) { NEXT_TO } else { NAMED });
            break;
        }
        // "код підтвердження: 482913" is as close as "код: 482913".
        if has(w, FILLER | QUAL) {
            fillers += 1;
        }
    }
    // Forward: "482913 is your Acme code", "482913 — ваш код".
    if named.is_none()
        && !year
        && after.is_some_and(|a| has(a, FILLER))
        && !words[c.end - 1].stop
    {
        for k in c.end..words.len().min(c.end + 7) {
            match decides(words, k) {
                Some(true) => {
                    named = Some(NEXT_TO);
                    break;
                }
                Some(false) => return Verdict::Other,
                None => {}
            }
            if words[k].stop {
                break;
            }
        }
    }
    // Alone on its line: the line above decides, else the line below.
    if named.is_none() && place == Place::Body && c.first == 0 && c.end == words.len() {
        let up = last_decision(&lines[1]).or_else(|| last_decision(&lines[0]));
        match up.or_else(|| first_decision(&lines[2])) {
            Some(true) => named = Some(NAMED),
            Some(false) => return Verdict::Other,
            None => {}
        }
    }
    let Some(strength) = named else { return Verdict::Unknown };
    if year && strength != NEXT_TO {
        return Verdict::Unknown;
    }
    // Unless named right next to a digit code, it must say what it is for;
    // a letter code, near it and not only in the subject.
    let qual = match c.shape {
        Shape::Digits => strength == NEXT_TO || near_qual || subject_qual,
        Shape::Mixed => near_qual,
    };
    if qual { Verdict::Code(strength) } else { Verdict::Unknown }
}

#[cfg(test)]
mod tests {
    //! Every fixture here is invented: no real sender, address or code.

    use super::find_code;

    fn code(subject: &str, text: &str) -> Option<String> {
        find_code(subject, text)
    }

    fn some(s: &str) -> Option<String> {
        Some(s.to_owned())
    }

    // ------------------------------------------------------------ found

    #[test]
    fn named_before_on_the_line() {
        assert_eq!(code("Your Acme code", "Your verification code is 482913."), some("482913"));
        assert_eq!(code("", "Verification code: 482913"), some("482913"));
        assert_eq!(code("Sign in to Acme", "Your code: 482913"), some("482913"));
        assert_eq!(code("", "YOUR CODE IS 482913"), some("482913"));
        assert_eq!(code("", "Use 482913 as your verification code."), some("482913"));
        assert_eq!(code("Sign in", "Enter the 6-digit code below on the verification page: 482913"), some("482913"));
    }

    #[test]
    fn named_after() {
        assert_eq!(code("", "482913 is your Acme verification code."), some("482913"));
        assert_eq!(code("", "482913 — ваш код для входу в Acme"), some("482913"));
        assert_eq!(code("", "482913 yra jūsų Acme patvirtinimo kodas"), some("482913"));
    }

    #[test]
    fn code_alone_under_its_label() {
        let text = "Confirm your sign-in\n\nEnter this code in the Acme app to finish signing in. It expires in 10 minutes.\n\n481907\n\nIf you didn't try to sign in, reset your password.";
        assert_eq!(code("Confirm your sign-in", text), some("481907"));
        let text = "To finish setting up your Acme account, verify your account with the code below:\n\n305917\n\nThis code will expire in 5 days.";
        assert_eq!(code("Your verification code for Acme", text), some("305917"));
        // The label under the code.
        let text = "Sign in to Acme Console\n\nK7Q2ZP\n\nEnter this code to sign in as someone@example.com";
        assert_eq!(code("Sign in to Acme Console", text), some("K7Q2ZP"));
        let text = "Verification code\n\n620384\n\n(This code expires 10 minutes after it was sent.)";
        assert_eq!(code("Verify your identity", text), some("620384"));
    }

    #[test]
    fn subject_only() {
        assert_eq!(code("482913 is your Acme code", "Welcome back. Happy reading!"), some("482913"));
        assert_eq!(code("Your Acme verification code is 482913", ""), some("482913"));
        assert_eq!(code("Acme sign-in code: 4829", "Someone is signing in."), some("4829"));
    }

    #[test]
    fn subject_and_body_agree() {
        let text = "Your verification code is\n\n482913\n\nIt expires in 10 minutes.";
        assert_eq!(code("482913 is your Acme verification code", text), some("482913"));
    }

    #[test]
    fn spaced_and_hyphenated_digits() {
        assert_eq!(code("", "Your security code:\n\n482 913"), some("482913"));
        assert_eq!(code("", "Your security code is 482-913."), some("482913"));
        assert_eq!(code("", "Verification code: 48-29-13"), some("482913"));
        assert_eq!(code("Sign in", "Your code:\n\n4 8 2 9 1 3"), some("482913"));
        assert_eq!(code("", "Your login code is 4829 1375"), some("48291375"));
        // Narrow and no-break spaces are spaces.
        assert_eq!(code("", "Your login code is 482\u{202F}913"), some("482913"));
        assert_eq!(code("", "Your login code is 482\u{A0}913"), some("482913"));
    }

    #[test]
    fn lengths() {
        assert_eq!(code("", "Your one-time PIN is 4829."), some("4829"));
        assert_eq!(code("", "Your sign-in code is 48291."), some("48291"));
        assert_eq!(code("", "Device verification code: 48291375"), some("48291375"));
        // Nine digits and three are not codes.
        assert_eq!(code("", "Device verification code: 482913750"), None);
        assert_eq!(code("", "Device verification code: 482"), None);
    }

    #[test]
    fn letter_codes() {
        assert_eq!(code("", "Your verification code is A1B2-C3D4"), some("A1B2C3D4"));
        assert_eq!(code("Sign in to Acme", "Login code: K7Q2ZP"), some("K7Q2ZP"));
        assert_eq!(code("", "Your confirmation code is XKF-3PQ. Enter it to sign in."), some("XKF3PQ"));
        // A one-letter prefix is a label: the code field takes the digits.
        assert_eq!(code("", "Your verification code is G-482913"), some("482913"));
        // Letters keep their case, and lower case is not a code shape.
        assert_eq!(code("", "Your verification code is k7q2zp"), None);
    }

    #[test]
    fn one_time_password() {
        assert_eq!(code("", "Your one-time password is 48291375."), some("48291375"));
        assert_eq!(code("", "Temporary password: 48291375"), some("48291375"));
        assert_eq!(code("", "Ваш одноразовий пароль: 482913"), some("482913"));
        assert_eq!(code("", "Jūsų vienkartinis slaptažodis: 482913"), some("482913"));
    }

    #[test]
    fn ukrainian() {
        assert_eq!(code("Підтвердження входу", "Ваш код підтвердження: 482913"), some("482913"));
        let text = "Щоб підтвердити адресу, введіть цей код у застосунку:\n\n751062\n\nПідтвердити адресу";
        assert_eq!(code("Підтвердження адреси", text), some("751062"));
        assert_eq!(code("", "Код для входу: 482 913. Нікому його не повідомляйте."), some("482913"));
    }

    #[test]
    fn russian() {
        assert_eq!(code("", "Код подтверждения: 482913"), some("482913"));
        let text = "Для входа в интернет-банк введите код:\n\n734 912\n\nКод действует 5 минут.";
        assert_eq!(code("Код подтверждения", text), some("734912"));
    }

    #[test]
    fn lithuanian() {
        assert_eq!(code("", "Jūsų patvirtinimo kodas: 482913"), some("482913"));
        assert_eq!(code("Prisijungimas", "Prisijungimo kodas\n\n482913\n\nKodas galioja 10 minučių."), some("482913"));
        assert_eq!(code("", "Jūsų vienkartinis kodas yra 4829"), some("4829"));
    }

    #[test]
    fn other_languages() {
        assert_eq!(code("", "Ihr Bestätigungscode lautet 482913"), some("482913"));
        assert_eq!(code("", "Tu código de verificación es 482913"), some("482913"));
        assert_eq!(code("", "Votre code de vérification : 482913"), some("482913"));
        assert_eq!(code("", "Il tuo codice di verifica è 482913"), some("482913"));
        assert_eq!(code("", "Twój kod weryfikacyjny: 482913"), some("482913"));
    }

    #[test]
    fn origin_bound_line() {
        let text = "Your Acme code is 482913.\n\n@acme.example #482913";
        assert_eq!(code("", text), some("482913"));
        // It outranks another number named as a code.
        let text = "Your old code 111111 no longer works.\n\n@acme.example #482913";
        assert_eq!(code("", text), some("482913"));
    }

    #[test]
    fn year_only_right_after_code_is() {
        assert_eq!(code("", "Your verification code is 2024."), some("2024"));
        assert_eq!(code("", "Verification code: 1987"), some("1987"));
        assert_eq!(code("", "Coders Who Code 2017 is coming. Verify your seat!"), None);
        assert_eq!(code("Verify", "Install the Code of Conduct 2017 edition"), None);
    }

    #[test]
    fn repeated_code_is_one_code() {
        let text = "Your verification code is 482913.\n\nEnter 482913 on the sign-in page.\n\nCode: 482913";
        assert_eq!(code("482913 is your code", text), some("482913"));
    }

    // ------------------------------------------------------- two codes

    #[test]
    fn two_codes_give_none() {
        let text = "Your verification code is 482913.\n\nYour verification code is 913482.";
        assert_eq!(code("", text), None);
        assert_eq!(code("Your code is 111222", "Your verification code is 482913."), None);
    }

    #[test]
    fn the_stronger_of_two_wins() {
        // Named right next to it beats named further along the sentence.
        let text = "Verification code for your account on 1 device 4829 here.\n\nYour code: 482913";
        assert_eq!(code("Sign in", text), some("482913"));
    }

    // --------------------------------------------- not codes, by class

    #[test]
    fn not_years_or_dates_or_times() {
        assert_eq!(code("Sign in", "Your code was requested on 2026-11-23 at 14:30 from Kyiv."), None);
        assert_eq!(code("Sign in", "Verification requested 23.11.2026"), None);
        assert_eq!(code("Your code", "© 2026 Acme Inc. All rights reserved."), None);
        assert_eq!(code("", "Verification code sent on Nov 23, 2026"), None);
    }

    #[test]
    fn not_order_numbers() {
        assert_eq!(code("Order confirmation", "Order 48291375 confirmed. Thanks for shopping."), None);
        assert_eq!(code("Confirm your order", "Order number:\n\n4829137\n\nWe will email you when it ships."), None);
        assert_eq!(code("", "Your confirmation code for order 482913 is below."), None);
        assert_eq!(code("Підтвердження замовлення", "Номер замовлення 4111816555. Код: див. нижче"), None);
        assert_eq!(code("Užsakymas patvirtintas", "Užsakymo numeris: 482913"), None);
    }

    #[test]
    fn not_prices_or_amounts() {
        assert_eq!(code("Verify your payment", "Verification fee: $4829"), None);
        assert_eq!(code("Підтвердження оплати", "Код підтвердження оплати: 4829 грн"), None);
        assert_eq!(code("", "Your verification code is 4829 EUR"), None);
        assert_eq!(code("Verify", "Total 1,250.00 verification 4829.50"), None);
    }

    #[test]
    fn not_phone_numbers() {
        assert_eq!(code("Verify", "Didn't request a code? Call +380 44 123 4567."), None);
        assert_eq!(code("Verify", "Didn't request a code? Phone: 0441234567"), None);
        assert_eq!(code("Verify", "Questions about your code? Tel. 044 123 45 67"), None);
        assert_eq!(code("Verify", "Text STOP to short code 40404 to unsubscribe."), None);
    }

    #[test]
    fn not_postcodes_or_addresses() {
        assert_eq!(code("Verify your address", "Zip code: 94110"), None);
        assert_eq!(code("Verify", "Example Town, Pin/Zip - 560034, India"), None);
        assert_eq!(code("Verify", "• Zip/Postal Code: 12345"), None);
        assert_eq!(code("Patvirtinkite adresą", "Pašto kodas: 12345"), None);
        assert_eq!(code("Підтвердіть адресу", "Поштовий код: 01001"), None);
        assert_eq!(code("Sign in", "Acme Inc, 1601 Willow Rd, Menlo Park, CA 94025"), None);
    }

    #[test]
    fn not_tracking_or_account_or_ticket_numbers() {
        assert_eq!(code("Verify delivery", "Tracking code 48291375"), None);
        assert_eq!(code("Verify", "Tracking number: 1Z999AA10123456784"), None);
        assert_eq!(code("Security code", "Card ending in 4829 was charged."), None);
        assert_eq!(code("Security alert", "Account •••• 4829 was signed in."), None);
        assert_eq!(code("Security alert", "Card **** 4829 verification"), None);
        assert_eq!(code("Verify", "Your support ticket #48291 has been updated. Case 482913."), None);
        assert_eq!(code("Verify", "Reference code: 482913"), None);
        assert_eq!(code("Verify", "IBAN: LT00 1234 5678 9012 3456\nBIC / SWIFT code: ACMELT21"), None);
    }

    #[test]
    fn not_registration_or_legal_codes() {
        assert_eq!(code("Verify your account", "Acme Ltd, Example City. Reg. code 10293847"), None);
        assert_eq!(code("Verify your account", "Acme Bank is a bank. Company code 501928374, FI code 40400."), None);
        assert_eq!(code("Підтвердження", "Код ЄДРПОУ 12345678"), None);
        assert_eq!(code("Підтвердження", "Код УКТЗЕД: 1234567890"), None);
        assert_eq!(code("Patvirtinimas", "Įmonės kodas 501928374"), None);
    }

    #[test]
    fn not_promo_codes() {
        assert_eq!(code("Welcome!", "Use code 1616 at checkout for 20% off."), None);
        assert_eq!(code("Thanks for signing up!", "Use code: SAVE20X\n\nFree shipping on orders over $75."), None);
        assert_eq!(code("Thanks for signing up", "Use code SAVE2026 for 15% off"), None);
        assert_eq!(code("Даруємо знижку", "Вкажіть промокод: SHOP300"), None);
        assert_eq!(code("Sveiki", "Nuolaidos kodas: 482913"), None);
        assert_eq!(code("Welcome", "Store Code: 217866"), None);
        assert_eq!(code("Welcome", "Gift card code: 4829-1375"), None);
        // The same value called a promotion code elsewhere is never offered.
        let text = "Welcome to Acme!\n\nUse code: EM345AWC\n\n…\n\nUse promotion code EM345AWC on your first purchase.";
        assert_eq!(code("Thanks for signing up!", text), None);
    }

    #[test]
    fn not_parcel_pickup_codes() {
        assert_eq!(code("Your parcel is in the locker", "PIN code: 482913"), None);
        assert_eq!(code("Jūsų siunta pristatyta į paštomatą", "PIN kodas: 482913"), None);
        assert_eq!(code("Siunta pakeliui", "Kurjeriui pasakykite PIN 4829."), None);
        assert_eq!(code("Посилка прибула", "Код отримання: 482913"), None);
        assert_eq!(code("Informacija apie siuntą", "Atsiėmimo kodas: 590316."), None);
    }

    #[test]
    fn not_payment_authorization_codes() {
        assert_eq!(code("Повідомлення про успішну оплату", "Код авторизації:   318264"), None);
        assert_eq!(code("Payment receipt", "Authorization code: 318264"), None);
    }

    #[test]
    fn not_booking_references_or_meetings() {
        assert_eq!(code("Your flight", "Your booking confirmation code is K7Q2XD"), None);
        let text = "Join Zoom Meeting\n\nMeeting ID: 482 913 7755\nPasscode: 482913";
        assert_eq!(code("Invitation: weekly sync", text), None);
    }

    #[test]
    fn not_times_or_counts() {
        assert_eq!(code("Verify", "This verification code expires in 1440 minutes."), None);
        assert_eq!(code("Verify", "Код дійсний 1440 хвилин"), None);
        assert_eq!(code("Verify", "Code valid for 4829 users"), None);
    }

    #[test]
    fn not_passwords_hashes_or_commits() {
        assert_eq!(code("Welcome!", "Your Password: QW3RT7Y9UP"), None);
        assert_eq!(code("Server created", "Password XyzAbc123DefGhi"), None);
        assert_eq!(code("Verify", "Validation code: 0a1b2c3d4e5f6a7b"), None);
        assert_eq!(code("Run failed: verify", "Run failed: verify / verify - main (1a2b3c4)"), None);
        assert_eq!(code("Verify", "Your Anti-Phishing Code: K7Q2ZP"), None);
    }

    #[test]
    fn not_without_a_code_noun() {
        assert_eq!(code("Verify your email", "Please verify your email by 23 November.\n\n482913"), None);
        assert_eq!(code("Sign in", "Someone signed in from 192.168.1.20 with device 4829."), None);
        // A code noun with nothing about signing in, for a letter code.
        assert_eq!(code("", "Priority Code: QZX4821"), None);
        assert_eq!(code("Hello", "Note your transfer code is QPLM4K8R2T"), None);
    }

    #[test]
    fn not_a_list_of_numbers() {
        let text = "1029384 5647382 9182736 Verification Code To verify your account, enter this code: 1122334455 66778899 13572468";
        assert_eq!(code("Verify", text), None);
    }

    #[test]
    fn not_from_a_quoted_reply() {
        assert_eq!(code("Re: help", "Thanks, it works now.\n\n> Your verification code is 482913."), None);
    }

    #[test]
    fn glued_numbers_are_not_codes() {
        for t in [
            "Your code: #482913",
            "Your code: 482913%",
            "Your code: +482913",
            "Your code: 4829.13",
            "Your code: 4829,13",
            "Your code: 48:29:13",
            "Your code: 4829/13",
            "Your code: user482913@example.com",
            "Your code: acme.example/482913",
            "Your code: №482913",
            "Your code: 482913грн",
        ] {
            assert_eq!(code("Sign in", t), None, "{t}");
        }
    }

    #[test]
    fn empty_and_odd_input() {
        assert_eq!(code("", ""), None);
        assert_eq!(code("\n\n", " \t "), None);
        assert_eq!(code("Code", "code code code"), None);
        assert_eq!(code("", "Your verification code is\u{0}482913"), None);
        assert_eq!(code("Код", "Код: 😀482913"), None);
    }
}
