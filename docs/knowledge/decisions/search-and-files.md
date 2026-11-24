---
type: Decision
title: The window's search leaves Trash out, filters by sender inside the query, marks hits with SQLite's own tokenizer rules, and fetches files into the app's caches folder
description: Each keystroke asks the core for one page of 50 results with no debounce, Trash left out and the "Only from" sender filter in the SQL so every page but the last is full, paged by keyset position, with the top 4 senders of every match on the first page (for messages and for Files); hit lines and highlights are computed in Rust from a fold table generated from the bundled SQLite and checked against it for every code point; a row's link chip is its only web link left after unsubscribe, settings, social and footer labels; schema version 10 adds a narrow messages_search index and a delivered-to index; a keystroke costs 0.84 ms in the core and 0.6 ms of main-thread work on a 1,961-message store; files are fetched on the sync thread into <caches>/files/<store id>/<attachment id>/<name> with the quarantine attribute, pruned past 30 days or 1 GB, shown with a QLPreviewView inside the panel and saved to Downloads without overwriting.
tags: [search, files, attachments, fts5, tokenizer, quick-look, cache, mac, measurement, decision]
status: stable
generated: { by: claude-code/opus-5-5, at: "2026-11-24T23:30:00+02:00" }
sources:
  - id: review2
    resource: "Second review, 2026-11-24: a page answer to an older question left paging stopped for good, and a page asked after a first page that a sync refresh then replaced could drop or repeat rows"
  - id: spec
    resource: docs/spec.md
    title: Doormat spec, Stated items 5 and 10 and "Search, writing and files"
  - id: proto
    resource: prototypes/ux-doormat.html
    title: The interaction prototype; its search, Files switch and openFound are the behaviour implemented
  - id: query
    resource: crates/doormat-store/src/query.rs (SearchOptions, search_with, search_files_with, search_senders, search_file_senders, hit_lines, marks, links_of)
    title: The store's search options, sender counts, hit lines, marks and links
  - id: fold
    resource: crates/doormat-store/src/fold.rs and crates/doormat-store/src/fold_table.rs
    title: The tokenizer's rules in Rust, the table generated from the bundled SQLite, and the tests that compare every code point
  - id: schema
    resource: crates/doormat-store/src/schema.rs (version 10)
    title: Store schema version 10
  - id: storecommit
    resource: "commit 6e8668f"
    title: "Store: the board, search options with sender counts, hit lines and marks, the outbox, and pin expiry"
  - id: local
    resource: crates/doormat-core/src/local.rs (search_page, file_page, useful_link, set_caches_dir, cached_file)
    title: The core's search pages, the link chip and the caches folder
  - id: files
    resource: crates/doormat-core/src/files.rs and crates/doormat-core/src/sync_loop.rs (module docs)
    title: The file cache, and when the sync thread downloads
  - id: ffi
    resource: crates/doormat-ffi/src/lib.rs (search, searchFiles, searchFilesPage, setCacheDirectory, fetchFile, cachedFile)
    title: The exported search and file calls
  - id: gmailfiles
    resource: crates/doormat-gmail/src/files.rs
    title: Gmail downloads by part id
  - id: window
    resource: apps/mac/Sources/DoormatKit/Search/ (SearchModel.swift, SearchItem.swift, Downloads.swift), apps/mac/Sources/Doormat/Search/ (FindView.swift, ResultCell.swift, SearchBarView.swift), apps/mac/Tests/DoormatKitTests/SearchModelTests.swift
    title: The search model, its views and tests
  - id: launch
    resource: apps/mac/Sources/Doormat/LaunchOptions.swift and apps/mac/Sources/CoreBridge/CoreAdapter.swift
    title: The app's caches folder and DOORMAT_CACHES
  - id: maccommit
    resource: "commit a4b65cf"
    title: "Mac: the caches folder before start, link chips in search, Only from in Files"
  - id: flow
    resource: apps/mac/test-flow.sh (with tools/server.py)
    title: The end-to-end check against the local Stalwart through the real core, 2026-11-24
  - id: bench
    resource: apps/mac/measure.sh and apps/mac/Sources/Doormat/Bench.swift (--bench=parts)
    title: The window's search, board and composer timings
  - id: measured
    resource: "Measurements on 2026-11-24 on an Apple M4, macOS 26, 60 Hz display, release test build, while the owner was using the Mac: apps/mac/measure.sh --store on a copy of the owner's store (1,961 messages in 5 accounts, migrated to schema 10 and reconverted with converter 4, every account pointed at a closed port), every prefix of 9 typed words (order, invoice, payment, meeting, password, delivery, github, рахунок, замовлення; 65 keystrokes), medians with p95"
  - id: sizecommit
    resource: "commit e3f091c"
    title: "Gmail, core: a file without its data or of another size than the mail states is an error, and never cached"
  - id: layout
    resource: /decisions/store-layout.md
    title: The local store's FTS5 layout, tokenizer and typed-input rules
---

# The window's search leaves Trash out, filters by sender inside the query, marks hits with SQLite's own tokenizer rules, and fetches files into the app's caches folder

Search always covers every account; the usual search is a past order or
delivery, to get its tracking link; filters are rare, by sender if any.
Files are remembered by sender, time, name or content, never by
extension.[^spec] The index, tokenizer and typed-input rules are in
[the store layout](/decisions/store-layout.md).[^layout]

## Search

| Question | Choice |
|---|---|
| What is searched | Every account and mailbox except Trash, unless `include_trash` is set (the CLI's `search --trash`). Junk, pins and put-away mail are included and carry their place[^query] |
| Sender filter | `SearchOptions.sender`, compared without case, inside the SQL query, so every page but the last is full[^query] |
| Paging | Keyset positions, newest first; the window asks for 50 at a time and for more when the selection or the scroll comes within 10 rows of the end. A further page belongs to the question whose first page is on screen (query, Files mode, sender filter, serial) and to the last row it was asked after: one asked before a refresh (a sync) replaced that first page, or answered after, is dropped, and no page is asked while a newer first page is on its way, so no row is dropped or shown twice. Every page answer, stale or not, ends its own loading[^query][^window][^review2] |
| "Only from" chips | The first page (and only it) carries the 4 senders with the most matches across every match, not one page, most first, ties by the newest match; addresses grouped without ASCII case. The first page's walk counts them in the same pass. Files mode has its own (`searchFilesPage`). The chips show when two or more senders match[^local][^query][^ffi][^window] |
| Hit line | The first line of the readable text that matches a typed word, else the first line; whitespace collapsed, at most 200 characters with 30 kept before the first match, `…` where cut. Subjects, senders and file names get their own marks[^query] |
| Link chip | The message's one useful link: the only `http(s)` link left once links whose URL holds "unsubscribe" or whose label names unsubscribe, privacy, terms, preferences, view in browser, a social network, help, support, contact or an app store are set aside. Its label is the text it covers, or the host when that text is a URL or longer than 40 characters. None when not exactly one is left. The chip opens in the browser and leaves the letter where it is[^local][^maccommit] |
| Asking | Every keystroke asks the core on the worker with no debounce. A question overtaken by a newer one is skipped before it reaches the core, an answer to anything but the newest is dropped, and the results on screen stay until the answer comes. The answer is turned into what the table draws on the worker, so the main thread only assigns it[^window] |
| Enter on a result | A mat or junk letter is shown in the list; a pin opens as the board opens it; anything else opens on its own with Reply, Pin and Back on the mat, each with a take-back. Esc goes back to the results. When a refresh moved the selection (the selected result left), Enter and ⌘O on an unseen mat letter, which they would mark seen, wait 0.4 s or until the owner moves, as the list's keys do[^window][^proto] |

## Highlights follow the index's own tokenizer

A highlight must land where the index matched, so the store tokenizes and
folds in Rust exactly as the index's `unicode61 remove_diacritics 2
separators 'ʼ'` does.[^fold][^storecommit] What that took:

- A token character is one whose general category is `L*`, `N*` or `Co`,
  minus the extra separators, with exceptions: 760 ranges of code points
  from U+0080 on whose status differs, because SQLite's tables are older
  and count code points unassigned in them as letters. Only ASCII letters
  and digits are ASCII token characters.
- 25 combining diacritics (U+0300 to U+0331) continue a token but never
  start one, and are dropped.
- Inside a token each character is lower-cased by SQLite's own table, which
  is older than Rust's and differs for some scripts, then Latin letters with
  diacritics fold to their ASCII letter. The table lists 1,273 non-ASCII
  token characters that fold to something else, the 25 dropped diacritics
  among them.
- The exceptions are not written by hand: `fold_table.rs` is generated from
  the bundled SQLite, and a test compares every code point of the Basic
  Multilingual Plane with SQLite itself (an ignored, slower test does the
  other planes), so a SQLite or Unicode upgrade that changes a rule fails the
  tests instead of misplacing marks.
- Each word marks the start of a word only (`pen` in `penstore`, not in
  `opens`), and a mark maps a folded prefix back to the original bytes,
  dropped diacritics included.

## Schema version 10

Two indexes, added without touching any row:[^schema]

- `messages_search(id, received_at, role, sender_email)`: search reads its
  matches through it. With Trash left out and the sender filter, every match
  needs both the role and the sender; this way search never reads the wide
  message rows, and counting matches by sender is a scan of the index.
- `message_details_delivered(delivered_to COLLATE NOCASE)` for rows with a
  delivered-to address, so the From picker lists the owner's per-site
  addresses from the index instead of reading every message's details.

## Measured

On a copy of the owner's store, 1,961 messages in 5 accounts, typing every
prefix of 9 words (65 keystrokes), medians with p95:[^measured][^bench]

| What | Time |
|---|---|
| The core alone, through the adapter and the FFI, per keystroke | 0.84 ms (2.92), max 6.86 ms |
| The same in Files mode | 0.13 ms (0.98) |
| The window's main-thread work per keystroke (the keystroke's pass plus the answer's) | 0.59 ms (p95 4.0-6.0 in three runs) |
| of which the keystroke / the answer | 0.44 ms / 0.17 ms |
| Keystroke to answer | 1.0 ms (11.1) |
| Keystroke to the frame showing it | 27.6 ms (37.1) |
| Results per answer | 19 median, 50 at most |

The core is far inside its 20 ms budget per keystroke, and the main
thread inside the 4 ms budget for key work and the 8.3 ms one at p95. The
answer had cost 3 ms of main-thread work while the "Only from" chips were
new buttons with every answer, and the keystroke's p95 8.7 ms while AppKit's
AutoFill heuristic ran as the field took the focus; both are fixed, see
[the Mac window](/decisions/mac-window.md). The main-thread rows were
measured again on 2026-11-24 evening.

## Files

| Question | Choice |
|---|---|
| Fetching | `fetchFile(id)` asks the sync thread; a pull in progress ends after its page, as the pull budget would, and the download runs before the next pass. Each file asked for is fetched once and reported with `MailObserver.fileReady`. A file over 100 MB is not downloaded. Gmail finds the file by its immutable part id when the stored attachment id has expired. An answer without its data, empty, or whose decoded length is not the size the message gives for that part (Gmail's `size`; the core checks every backend against the stored size, a decoded size for JMAP too) is an error, and nothing is cached[^files][^ffi][^gmailfiles][^sizecommit] |
| Where | `<caches>/files/<store id>/<attachment id>/<name>`. `<caches>` is the app's caches folder, given with `setCacheDirectory` after the store opens and before `start`: `~/Library/Caches/Doormat` for the owner's build, `~/Library/Caches/<bundle id>` for any other bundle, so the test build never shares the owner's; `DOORMAT_CACHES` overrides. A folder inside the database's own is refused: the cache is thrown away freely, the database never[^files][^launch][^maccommit] |
| Name and writing | The sender's file name made safe (no path separator, no leading dot, no control character, at most 255 bytes keeping the extension; `file-<id>` when nothing is left), written under a temporary name in the same folder and then renamed, so a half-written file never has the real name. Every file carries the `com.apple.quarantine` attribute from before it has its name[^files] |
| Bounded | After each download, files older than 30 days go, then the oldest until the cache is under 1 GB[^files] |
| Quick Look | Enter on a file shows it, once fetched, in a `QLPreviewView` inside the panel over the results. The shared Quick Look panel is not used: it becomes key when shown, and the panel hides whenever it stops being key; it also finds its controller through the key window's responder chain, which runs through the search field[^window] |
| Saving | ⌘S copies it to Downloads under its own name, never over a file already there ("receipt.pdf", then "receipt 2.pdf"), with the quarantine attribute (agent Doormat, type other download), so an app or script from a mail cannot be opened without the system's check. A copy that cannot be marked is removed and the save fails. ⌘O opens its letter[^window] |

## Checked end to end

Against the local Stalwart through the real core, on 2026-11-24: search
found a word by its first letters, marked, and a file by half its name; the
file fetched through Quick Look and saved with ⌘S had the server's bytes,
the cached copy sat in the run's caches folder, and the saved copy was
quarantined.[^flow]

## What this gives up

- Erased mail is found only by asking for Trash (the CLI's `--trash`); the
  window has no switch for it.
- A message with two useful-looking links gets no chip.
- Main-thread work per keystroke is over the p95 budget on this store.

[^review2]: Second review, 2026-11-24
[^spec]: Doormat spec, Stated items 5 and 10 and "Search, writing and files"
[^proto]: The interaction prototype
[^query]: The store's search options, sender counts, hit lines, marks and links
[^fold]: The tokenizer's rules in Rust, the table generated from the bundled SQLite, and the tests that compare every code point
[^schema]: Store schema version 10
[^storecommit]: Store: the board, search options with sender counts, hit lines and marks, the outbox, and pin expiry
[^local]: The core's search pages, the link chip and the caches folder
[^files]: The file cache, and when the sync thread downloads
[^ffi]: The exported search and file calls
[^gmailfiles]: Gmail downloads by part id
[^window]: The search model, its views and tests
[^launch]: The app's caches folder and DOORMAT_CACHES
[^maccommit]: Mac: the caches folder before start, link chips in search, Only from in Files
[^flow]: The end-to-end check against the local Stalwart through the real core, 2026-11-24
[^bench]: The window's search, board and composer timings
[^measured]: Measurements on 2026-11-24 on an Apple M4, release test build, copy of the owner's store
[^sizecommit]: Gmail, core: a file without its data or of another size than the mail states is an error, and never cached
[^layout]: The local store's FTS5 layout, tokenizer and typed-input rules
