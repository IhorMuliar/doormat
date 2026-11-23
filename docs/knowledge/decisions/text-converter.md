---
type: Decision
title: Mail bodies are converted to text by our own walker on the html5gum tokenizer
description: doormat-text parses HTML with html5gum (a standards-compliant tokenizer with no dependencies) plus its own tree building, drops hidden content, reads tables row by row (short-cell rows become aligned lines, long cells become blocks) and keeps URLs out of the text in a separate link list; on 3,385 public HTML bodies it left 85 flagged unreadable against 100 to 3,112 for the existing crates, with no panics, and a hand review of 140 of the owner's real messages found plain text enough for all but image-only mail (under 1%).
tags: [text, html, reader, rendering, decision]
status: stable
stale_after: "2027-05-23T00:00:00Z"
generated: { by: claude-code/opus-5-5, at: "2026-11-23T12:07:08Z" }
sources:
  - id: bakeoff
    resource: "Bake-off and harness runs with crates/doormat-text/examples/eval.rs and a scratch comparison binary in local/, on the public corpus fetched by crates/doormat-text/corpus/fetch.sh, 2026-11-23"
    title: Measurements of this decision (speed, flags, panics, output size)
  - id: review
    resource: "Hand review of the owner's mailbox export (947 messages) with crates/doormat-text/examples/eval.rs, 2026-11-23; review sheets kept locally under local/, not in the repo"
    title: Hand review of the converter on real mail
  - id: spec
    resource: docs/spec.md
    title: Doormat spec, Stated item 8 ("text, codes, links") and design question 5 (reader rendering)
  - id: comparison
    resource: https://emschwartz.me/comparing-13-rust-crates-for-extracting-text-from-html
    title: Comparing 13 Rust crates for extracting text from HTML (Evan Schwartz, 2025)
  - id: html5gum
    resource: https://crates.io/crates/html5gum
    title: html5gum 0.9.2, WHATWG tokenizer, no dependencies (README read from the crate source)
  - id: html2text
    resource: https://docs.rs/html2text/latest/html2text
    title: html2text crate documentation
  - id: mailparser
    resource: https://docs.rs/mail-parser/latest/mail_parser/decoders/html/index.html
    title: mail-parser decoders::html (html_to_text)
  - id: aerc
    resource: https://git.jordan.im/aerc/file/filters/html.html
    title: aerc's html filter (w3m dump, network isolated)
  - id: citp
    resource: https://github.com/citp/email_tracking
    title: Princeton email-tracking study, mailbox data release (2016-17 sign-up mail)
  - id: phish
    resource: https://github.com/rf-peixoto/phishing_pot
    title: phishing_pot, real phishing samples (2022-26)
  - id: mpfix
    resource: https://github.com/stalwartlabs/mail-parser/tree/main/resources
    title: mail-parser test messages
  - id: templates
    resource: "https://github.com/ActiveCampaign/postmark-templates, https://github.com/mailgun/transactional-email-templates, https://github.com/sendwithus/templates, https://github.com/leemunroe/responsive-html-email-template, https://github.com/livingspec/html-email-samples"
    title: Transactional templates and client reply samples
  - id: subscribe
    resource: https://subscribe.ru/archive
    title: subscribe.ru newsletter archive (KOI8-R Russian newsletters)
---

# Mail bodies are converted to text by our own walker on the html5gum tokenizer

The reader shows text, codes and links, not styling.[^spec] This is how
`doormat-text` produces that text.

## Bake-off

Five converters ran on the same 3,385 HTML bodies and were judged by the
same unreadability flags (`doormat_text::assess_text`).[^bakeoff]

| Converter | p50 µs | p95 µs | Unreadable | Panics | Chars/msg |
|---|---|---|---|---|---|
| doormat-text (own walker) | 179 | 715 | 85 | 0 | 1,548 |
| html2text 0.17.4 | 497 | 2,596 | 100 | 2 | 17,261 |
| mail-parser 0.11.9 `html_to_text` | 53 | 252 | 540 | 0 | 8,464 |
| htmd 0.6.0 | 300 | 1,115 | 3,112 | 0 | 17,940 |
| nanohtml2text 0.3.0 | 70 | 294 | 2,419 | 0 | 12,340 |

Times are from one run on a loaded machine; compare them within the table.

What each existing crate got wrong:[^bakeoff]

- **html2text:** draws box-character borders around layout tables in
  1,608 of 3,385 messages, pads lines to the wrap width, splits link labels
  across lines, and panicked on 2 real mails (byte index out of bounds).[^html2text]
- **mail-parser:** strips tags without block structure, so 293 messages
  came out as one giant line. Version 1.0.2 requires rustc 1.98 and the
  workspace is on 1.91, so 0.11.9 was tested.[^mailparser]
- **htmd:** Markdown output that includes the `<style>` contents, flagged
  as leftover CSS in 2,553 messages.
- **nanohtml2text:** writes every URL inline; 1,871 messages carry ten or
  more inline URLs, against 5 for doormat-text.
- None of the four drops hidden preheaders or mobile-only duplicate
  content.

The same 2025 survey of 13 crates found widely varying output quality and
that most use html5ever with a test-only DOM.[^comparison] Terminal mail
clients such as aerc delegate to w3m instead.[^aerc]

## Why html5gum

- It tokenizes per the WHATWG spec and passes html5lib's tokenizer suite:
  entities, comments, attribute quoting, raw-text elements.[^html5gum]
- It has no dependencies and no unsafe code; html5ever needs about 17
  crates (string_cache, phf, parking_lot, ...).
- A stripped release binary grows by about 400 KB with the whole crate,
  html5gum included.[^bakeoff]
- Tree building for what matters to text (implied end tags for p, li,
  dt/dd and table parts; missing rows and cells; an unclosed head;
  skipped svg/select) is about 600 lines in `src/dom.rs`. Work is capped:
  4 MiB of input, 200k nodes, nesting depth 160, 512 KiB of text.

## Which part is used

The HTML part, unless the plain part is not flagged unreadable and the HTML
text has fewer than half its words or is itself flagged. An HTML part with
no text loses to any plain part with text. A plain part that is HTML source
is converted as HTML.

Why: plain parts beside HTML are often a stub ("view this email in your
browser"), stale, or generated with every tracking URL inline, while HTML is
what the sender designed. On the public corpus the plain part won in 32 of
2,202 messages that had both, and in 0 of 717 on the owner's mail.[^bakeoff][^review]

## Links

The text carries the link label. `Readable::links` holds
`{ start, end, url }`, with UTF-8 byte ranges into the text. A label or
bare URL longer than 60 characters is shown as `host/…`, and the link keeps
the full URL. Marketing URLs run to hundreds of characters and would bury
the sentence around them; a separate list lets the window make the label
clickable and copy the real target.

## What the flags find on public mail

The full harness run over all 3,547 messages flags 77 (2.2%), 34 of the
2,655 citp mails (1.3%); a message can carry more than one flag:[^bakeoff]

| Flag | Count | Cause |
|---|---|---|
| `image_only` | 28 | Two or more wide images without alt text and under 50 words of text; mostly image-only phishing |
| `near_empty` | 21 | Image-only mail with almost no text |
| `mojibake` | 23 | U+FFFD or mojibake from the sender or from decoding |
| `leftover_markup` | 11 | Sender double-escaped `<br />` or entities into visible text |
| `table_explosion`, `wall_of_text` | 3, 1 | False positives: footer menus and templates, one long single-paragraph newsletter |

A text converter cannot recover image-only mail; reading it needs the
original. Charset errors are fixed at MIME decoding, not here.

## Hand review on real mail

The owner's personal mailbox, 947 messages: 140 read against their HTML,
one per sender domain for the 120 domains with the most mail plus 20 at
random.[^review] Classes after the fixes below: 122 GOOD (everything a
reader needs, reading naturally), 17 USABLE (complete but awkward), 0 LOSSY,
1 UNREADABLE. Every one-time code, order or tracking number, amount and
action link in the sample is in the text.

Defect classes found and fixed, each reproduced by a synthetic fixture
(`tests/fixtures/promo_zero_font.html`, `order_layout.html`):

- Alt text of images in `font-size:0` cells was dropped, and so was text
  whose readable size comes back through a class rule; this lost a whole
  image-built FAQ and a button that was the mail's only action.
- Words were glued where an image or a zero-size space separated them.
- Indented source made short cells count as long, so label/value rows and
  order lines split into separate paragraphs.
- Decorative alt text ("… icon", "logo", file names, template placeholders)
  appeared as stray lines.
- A line repeating the line before it (image alt, then the same name as
  text) appeared twice.
- Bullet and number cells stood apart from their item; quantity and price
  cells sat on separate lines.

What remains: the 1 UNREADABLE is image-only mail without alt text, which
the `image_only` flag detects (the only message it flags among the 947).
Of the 17 USABLE, 9 are CI notifications from the code host, which read as
stacked lines with their facts complete; the rest are image-heavy promos, an
order line with prices below the product name, a code block the sender
double-spaced, and minor stray lines. Footer links whose size a tag rule
(`.x a {…}`) restores under `font-size:0` are still dropped, a deliberate
gap because only social links were affected.

Previews: about 125 of the 140 are useful (the sender's hidden preview text
or the first real sentence); "view in browser" lines never lead; about 8
stay weak (a menu or phone number first, a bare brand line, the image-only
mail).

For the spec's reader-rendering question:[^spec] plain text is enough for
this mailbox; a "show original" fallback is needed for under 1% of mail,
the image-only kind, and `image_only` is the trigger.

## Corpus

This is public mail, not the owner's.

| Source | Messages |
|---|---|
| Princeton email-tracking study, real commercial mail from 2016-17 sign-ups, at most 2 per sender[^citp] | 2,655 |
| phishing_pot, every 25th real phishing sample[^phish] | 514 |
| mail-parser test messages[^mpfix] | 188 |
| Postmark, Mailgun, Sendwithus and leemunroe templates, plus livingspec client replies[^templates] | 154 |
| subscribe.ru KOI8-R Russian newsletters[^subscribe] | 36 |

Of the 3,547 messages, 2,202 have both parts, 1,183 only HTML and 162 only
plain text, and 112 are Cyrillic.

## Not done

- format=flowed: the backend does not pass Content-Type parameters, and
  hard-wrapped plain text is not unwrapped.
- Column alignment assumes a monospace font; in a proportional font,
  table rows stay one line each with wide gaps but do not line up.

[^bakeoff]: Measurements of this decision (speed, flags, panics, output size)
[^review]: Hand review of the converter on real mail
[^spec]: Doormat spec, Stated item 8 and design question 5
[^comparison]: Comparing 13 Rust crates for extracting text from HTML
[^html5gum]: html5gum 0.9.2
[^html2text]: html2text crate documentation
[^mailparser]: mail-parser decoders::html
[^aerc]: aerc's html filter
[^citp]: Princeton email-tracking study, mailbox data release
[^phish]: phishing_pot
[^mpfix]: mail-parser test messages
[^templates]: Transactional templates and client reply samples
[^subscribe]: subscribe.ru newsletter archive
