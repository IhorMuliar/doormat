---
type: Decision
title: The local store is one SQLite file with a contentless-delete FTS5 index, 1-3 letter prefix indexes and newest-first by date
description: Headers and readable text of every account live in one SQLite file; search is a contentless-delete FTS5 index with prefix='1 2 3' and a diacritic-folding unicode61 tokenizer, results are ordered by received_at through a narrow (id, received_at) index rather than time-keyed rowids, default pragmas are kept, and queued local actions are re-applied over every sync upsert - each choice measured on a synthetic corpus of up to 250,000 messages.
tags: [store, search, sqlite, fts5, benchmark, decision]
status: stable
generated: { by: claude-code/opus-5-5, at: "2026-11-24T23:30:00+02:00" }
sources:
  - id: cdel
    resource: https://sqlite.org/fts5.html#contentless_delete_tables
    title: SQLite FTS5 - contentless-delete tables
  - id: detail
    resource: https://sqlite.org/fts5.html#the_detail_option
    title: SQLite FTS5 - the detail option
  - id: colsize
    resource: https://sqlite.org/fts5.html#the_columnsize_option
    title: SQLite FTS5 - the columnsize option
  - id: bench
    resource: "crates/doormat-store/examples/bench/ (main.rs, corpus.rs, experiments.rs), synthetic corpus, fixed seed, Apple M4 16 GB, release build, bundled SQLite 3.54.1 via rusqlite 0.43, 2026-11-23"
    title: Store benchmark and FTS5 layout experiments
  - id: tests
    resource: crates/doormat-store/tests/store.rs
    title: Store behaviour tests (search folding, hostile queries, actions and sync)
  - id: probe
    resource: "Probes run against bundled SQLite 3.54.1 while building crates/doormat-store, 2026-11-23"
    title: Tokenizer and table-option probes
  - id: schema
    resource: crates/doormat-store/src/schema.rs (versions 9 and 10)
    title: Store schema migrations
  - id: options
    resource: crates/doormat-store/src/query.rs (SearchOptions, Store::search_with, Store::search_files_with) and crates/doormat-cli/src/main.rs (search --trash --from)
    title: Search options and the CLI's search flags
---

# The local store is one SQLite file with a contentless-delete FTS5 index, 1-3 letter prefix indexes and newest-first by date

All numbers come from a synthetic corpus, not real mail, so real-mail
numbers may differ.[^bench] The corpus has a fixed seed and 4 accounts. Words
follow a Zipf distribution over English, Ukrainian and Lithuanian
vocabularies, mixed with order numbers, codes and URLs. Subjects are about
50 characters and text has a median of 2 KB, capped at 30 KB. About 15% of
messages have files. 2% of messages are in the inbox, 4% in Junk, 6% in
Trash and most are archived. Messages are inserted newest first per account,
with the accounts interleaved, as a first sync does.

## Layout

| Part | Choice |
|---|---|
| Files | One SQLite file for all accounts, WAL, `synchronous=NORMAL`, `foreign_keys=ON`, versioned by `PRAGMA user_version`, now schema version 12. Version 9 adds each message's until date, junk reason line and unsubscribe link, the spam score and DKIM signatures in its details, and the `outbox` table; version 10 adds the `messages_search` and `message_details_delivered` indexes; version 11 adds the outbox's `unsure_since`, `discarded` and `message_ref` (see [sending](/decisions/sending.md)); version 12 forgets every stored unsubscribe offer and changes nothing else (see [junk and unsubscribe](/decisions/junk-and-unsubscribe.md)). Each step but the last only adds[^schema] |
| List rows | `messages`: only what a row shows (sender, subject, 200-character preview, markers, list role) |
| Opened message | `message_details`: headers, readable text, HTML only when the caller passes it |
| Search | `message_fts` over subject, sender, recipients (including delivered-to), text and file names; `attachment_fts` over file name, sender and subject for Files mode, inline images excluded |
| Ids | Assigned in insertion order (`AUTOINCREMENT`), never reused |

## FTS5 layout: contentless-delete

At 50,000 messages:[^bench]

| Layout | FTS tables | Separate copy of the text |
|---|---:|---:|
| regular | 324.9 MB | (inside the FTS tables) |
| external content | 138.8 MB | 186.0 MB |
| contentless | 138.8 MB | none |
| contentless-delete | 139.0 MB | none |

Query speed was the same for all four. The store already keeps the text in
`message_details`, so a regular or external-content table pays for it twice
or must stay in step with it. A contentless-delete table can delete and
replace rows by rowid alone.[^cdel] `columnsize=0`, which drops the per-row size table,[^colsize] is refused
together with `contentless_delete=1`.[^probe] `detail=column` (99.2 MB) and `detail=none`
(75.4 MB) are smaller, but neither supports phrase queries,[^detail] which
typed words such as `amazon.com` need. `detail=none` was also slower: a
common 4-letter prefix took 4.69 ms instead of 1.02 ms.[^bench]

## Prefix index: '1 2 3'

Contentless-delete, ordered by rowid, at 250,000 messages, ms p50 / p95, with
the FTS size:[^bench]

| prefix= | FTS size | common 1 letter | common 2 | common 3 | common 4 |
|---|---:|---:|---:|---:|---:|
| none | 646.7 MB | 295.6 / 803.7 | 50.8 / 135.4 | 12.7 / 74.6 | 4.68 / 10.8 |
| '2 3' | 1408.2 MB | 109.0 / 199.2 | 0.040 / 0.045 | 0.041 / 0.046 | 4.90 / 10.8 |
| '1 2 3' | 1552.9 MB | 0.038 / 0.040 | 0.038 / 0.043 | 0.041 / 0.047 | 4.93 / 10.0 |
| '2 3 4' | 1908.2 MB | 106.8 / 196.3 | 0.038 / 0.043 | 0.040 / 0.044 | 0.039 / 0.044 |

`'1 2 3'` costs 10% more than `'2 3'`. In return the first typed letter takes
0.04 ms instead of 109 ms p50 (199 ms p95) with rowid ordering. `'2 3 4'`
costs another 23% and only speeds up common 4-letter prefixes, which are
already about 10 ms p95.

## Newest first: plain ids, sort by date, narrow index

Lists and search order by `(received_at, id)` and page with keyset
positions. Search orders its matches through a narrow index:
`messages_time(id, received_at)` when this was measured, and since schema
version 10 `messages_search(id, received_at, role, sender_email)`, which
also answers the Trash and sender filters without reading message
rows.[^schema]
At 250,000 messages, ordering through that index took 14.1 ms p50 for a
common 3-letter prefix; ordering through the full message rows took
29.6 ms.[^bench]

The alternative was built and measured: an FTS rowid derived from the time
(`received_at << 16 | n`), so that `ORDER BY rowid DESC LIMIT n` needs no
sort. Both versions used contentless-delete with `prefix='1 2 3'`, at
250,000 messages:[^bench]

| | FTS size | common 1-3 letters p50 | common 4 letters p95 | two common words p95 |
|---|---:|---:|---:|---:|
| time-keyed rowid | 1552.9 MB | 0.04 ms | 10.0 ms | 15.0 ms |
| insertion-order rowid, sort by date | 1053.7 MB | 9.5-11.7 ms | 18.1 ms | 18.6 ms |

Rejected for this cost:

- The time-keyed rowids make the index 47% larger, because wider rowid
  steps cost more bytes in every doclist entry.
- The id needs clamping and a per-second counter, and changes when
  `received_at` changes.
- Inserting newest first makes FTS5 flush its pending index on every row,
  unless each transaction is written in ascending rowid order: 18.9 s vs
  12.9 s to build 50,000 messages.

For that cost it only speeds up 1-3 letter prefixes. The slowest queries
take about as long either way: the merge of many terms or the intersection
of two lists dominates.

In the real store the date sort is slower than the experiment predicted:
at 250,000 messages a common 1-3 letter prefix takes 20-35 ms p50, against
about 11 ms in the experiment. Neither the paging filter nor the second sort
key explains the gap (each about 1 ms); its cause was not found. At 50,000
messages the slowest search is 8.6 ms p99. If short prefixes must be instant
at 250,000 messages, the time-keyed rowid is the lever, at +47% index size.

## Pragmas: defaults kept

On the 250,000-message store, `mmap_size` = 1 GB and `cache_size` = 64 MB
changed search and list times by no more than run-to-run noise (common
3-letter p50 16.2 ms default, 16.9 mmap, 14.9 cache).[^bench] 16 KB pages
gave the same size and speed as 4 KB pages at 50,000 messages (299.1 vs
299.5 MB).

## Tokenizer

`unicode61 remove_diacritics 2 separators 'ʼ'`, for both FTS tables and so
for every query. The tests confirm:[^tests][^probe]

- Case folds in Latin and Cyrillic: `КИЄВА` and `києв` find `Києва`.
- Lithuanian and other Latin diacritics fold: `issius` finds `išsiųstas`,
  `siaul` finds `Šiauliai`. `cafe` finds `Café`, whether the input is
  composed or decomposed.
- Ukrainian `й`, `ї`, `ґ` are not folded into `и`, `і`, `г`: `ганок` does not
  find `ґанок`.
- U+02BC (the Ukrainian apostrophe) is a separator. So `п'ять`, `п’ять` and
  `пʼять` give the same tokens; without it, only U+02BC kept the word whole.
- Matching is at the start of words only: `afe` does not find `Café`.

## Typed input to query

Each whitespace-separated word becomes `"word"*`, with inner `"` doubled, and
all words must match. At most 16 words are used. Inside quotes FTS5 treats
operators, brackets and colons as text. A word with inner punctuation becomes
a phrase whose last token is a prefix: `amazon.co` finds `amazon.com`. Words
with no letter or digit are dropped, because an empty phrase matches nothing
and would empty the whole result.[^probe] 40 hostile strings and 3,000
random strings never raised an error.[^tests]

## What search covers

Every account and every mailbox, Junk and dismissed (archived) mail
included, except that the window's search leaves Trash out unless
`include_trash` is set (the CLI's `search --trash`); an optional sender
address (the CLI's `--from`, the window's "Only from" chips) narrows it
inside the query, so pages stay full.[^options] Each row carries its list
role so the window can label it. A message in several mailboxes takes the
first of Trash, Junk, Inbox, Drafts, Sent, Archive, Other. How the window
searches is in [search and files](/decisions/search-and-files.md).

## Queued local actions survive a sync

An action changes the local copy and is queued in the same transaction.
Dismiss leaves only the Archive mailbox, Trash only Trash, Restore only the
Inbox. A newer action of the same kind (a move, the seen marker, or the flag)
replaces an older queued one, so a late retry cannot overtake it. Every sync
upsert writes the server's state, then re-applies the actions still queued
for that message. A sync that ran before the server saw the action therefore
cannot undo it on screen. Removing a message from the server drops its
queued actions.[^tests] The sync engine's side is in
[the sync engine decision](/decisions/sync-engine.md).

## Measurements

Store as built, ms p50 / p95 / p99:[^bench]

| Messages | Insert | DB file | Per message | FTS share | Inbox list, 50 rows | Dismiss (transaction + queue) | Open + first list, in process | Whole process, spawn to exit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 5,000 | 2,477 msg/s | 45.1 MB | 9.2 KB | 53% | 0.032 / 0.033 / 0.035 | 0.040 / 0.052 / 0.068 | 0.527 / 0.588 / 0.745 | 2.53 / 2.97 / 3.02 |
| 50,000 | 2,302 msg/s | 436.0 MB | 8.9 KB | 51% | 0.033 / 0.038 / 0.045 | 0.042 / 0.192 / 0.341 | 0.493 / 0.631 / 0.654 | 2.35 / 2.68 / 3.05 |
| 250,000 | 1,855 msg/s | 2145.4 MB | 8.8 KB | 50% | 0.034 / 0.038 / 0.046 | 0.040 / 0.174 / 0.473 | 0.485 / 0.578 / 1.02 | 2.30 / 2.46 / 3.67 |

Cold start ran in a fresh process with the operating system's file cache
warm. Storing a synthetic marketing-style HTML body added 4.5 KB per message
at 50,000 messages (436.0 to 653.9 MB); the HTML size is an assumption.

Search, limit 50, newest first, ms p50 / p95 / p99:[^bench]

| Query | 5,000 | 50,000 | 250,000 | Share matched |
|---|---:|---:|---:|---:|
| common, 1 letter | 0.683 / 0.746 / 0.764 | 6.85 / 7.69 / 7.82 | 35.0 / 46.0 / 60.6 | 75% |
| common, 3 letters | 0.350 / 0.678 / 0.691 | 3.31 / 7.01 / 7.12 | 23.0 / 47.0 / 58.5 | 52% |
| common, 4 letters | 0.407 / 0.710 / 0.737 | 3.54 / 6.69 / 6.98 | 18.6 / 36.1 / 39.2 | 41% |
| rare, 4 letters | 0.069 / 0.181 / 0.191 | 0.259 / 1.38 / 1.73 | 0.839 / 6.80 / 7.08 | 2% |
| rare, 8 letters | 0.050 / 0.054 / 0.057 | 0.110 / 0.162 / 0.197 | 0.229 / 0.298 / 0.344 | under 1% |
| two words, common + common | 0.427 / 0.550 / 0.593 | 3.14 / 4.83 / 4.91 | 16.4 / 23.7 / 25.0 | 11% |
| two words, common + rare | 0.089 / 0.160 / 0.171 | 0.220 / 0.770 / 0.843 | 0.703 / 3.62 / 3.78 | under 1% |

[^cdel]: SQLite FTS5 - contentless-delete tables
[^detail]: SQLite FTS5 - the detail option
[^colsize]: SQLite FTS5 - the columnsize option
[^bench]: Store benchmark and FTS5 layout experiments
[^tests]: Store behaviour tests (search folding, hostile queries, actions and sync)
[^probe]: Tokenizer and table-option probes
[^schema]: Store schema migrations
[^options]: Search options and the CLI's search flags
