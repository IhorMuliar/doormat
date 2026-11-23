---
type: Decision
title: Mail bodies are converted to text by our own walker on the html5gum tokenizer
description: doormat-text parses HTML with html5gum (a standards-compliant tokenizer with no dependencies) plus its own tree building, drops hidden content, reads tables row by row (short-cell rows become aligned lines, long cells become blocks) and keeps URLs out of the text in a separate link list; on 3,385 public HTML bodies it left 62 unreadable against 93 to 3,111 for the existing crates, with no panics.
tags: [text, html, reader, rendering, decision]
status: stable
stale_after: "2027-05-23T00:00:00Z"
generated: { by: claude-code/opus-5-5, at: "2026-11-23T11:20:35Z" }
sources:
  - id: bakeoff
    resource: "Bake-off and harness runs with crates/doormat-text/examples/eval.rs and a scratch comparison binary in local/, on the public corpus fetched by crates/doormat-text/corpus/fetch.sh, 2026-11-23"
    title: Measurements of this decision (speed, flags, panics, output size)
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
| doormat-text (own walker) | 158 | 614 | 62 | 0 | 1,561 |
| html2text 0.17.4 | 457 | 2,479 | 93 | 2 | 17,261 |
| mail-parser 0.11.9 `html_to_text` | 49 | 217 | 518 | 0 | 8,464 |
| htmd 0.6.0 | 265 | 1,011 | 3,111 | 0 | 17,940 |
| nanohtml2text 0.3.0 | 64 | 302 | 2,419 | 0 | 12,340 |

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
what the sender designed. On the corpus the plain part won in 31 of 2,202
messages that had both.[^bakeoff]

## Links

The text carries the link label. `Readable::links` holds
`{ start, end, url }`, with UTF-8 byte ranges into the text. A label or
bare URL longer than 60 characters is shown as `host/…`, and the link keeps
the full URL. Marketing URLs run to hundreds of characters and would bury
the sentence around them; a separate list lets the window make the label
clickable and copy the real target.

## What remains unreadable

The full harness run over all 3,547 messages flagged 60 (1.7%), 23 of the
2,655 citp mails (0.9%):[^bakeoff]

| Class | Count | Cause |
|---|---|---|
| Near-empty | 22 | Image-only mail with no alt text |
| Wrong charset | 23 | U+FFFD or mojibake from the sender or from decoding |
| Leftover markup | 11 | Sender double-escaped `<br />` or entities into visible text |
| False positives | 4 | 3 one-word-per-line flags (footer menus, templates), 1 long single-paragraph newsletter |

A text converter cannot recover image-only mail; reading those needs the
original, so the "show original" question in the spec is not settled by
text alone. Charset errors are fixed at MIME decoding, not here.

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
- Speed and the flags have not yet been measured on the owner's mail.

[^bakeoff]: Measurements of this decision (speed, flags, panics, output size)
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
