---
type: Finding
title: Local mail store versus server search for a personal client
description: Ranked one-word search across Gmail, Microsoft and Stalwart is not achievable with server search because the three return incomparable or date-ordered results, while headers plus text for every message costs roughly 0.5 to 6 GB for 50k to 500k messages and a local full-text index answers in tens of milliseconds.
tags: [mail, client, search, storage, sqlite, fts]
status: stable
generated: { by: claude-code/fable-5-2, at: "2026-11-22T20:17:36Z" }
stale_after: "2027-05-22T00:00:00Z"
sources:
  - id: gmaillist
    resource: https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.messages/list
    title: Gmail API users.messages.list
  - id: graphsearch
    resource: https://learn.microsoft.com/en-us/graph/search-query-parameter
    title: Microsoft Graph $search query parameter
  - id: stfts
    resource: https://stalw.art/docs/storage/fts
    title: Stalwart full-text search
  - id: shsearch
    resource: https://softwareengineeringdaily.com/wp-content/uploads/2020/09/SED1132-Superhuman.pdf
    title: Software Engineering Daily - Superhuman transcript
  - id: shoffline
    resource: https://help.superhuman.com/hc/en-us/articles/46005499629325-Offline-Access
    title: Superhuman - offline access
  - id: shsyntax
    resource: https://syntax.fm/show/918/extreme-native-perf-on-the-web-with-superhuman/transcript
    title: Syntax 918 - extreme native perf on the web with Superhuman
  - id: fmoffline
    resource: https://fastmail.com/blog/offline-mail-storage
    title: Fastmail - offline mail storage
  - id: mailspringsync
    resource: https://github.com/Foundry376/Mailspring-Sync
    title: Mailspring-Sync
  - id: corpus
    resource: https://soc.sty.nu/2013/10/24/best-zfs-compression-algorithm-for-email-3
    title: Compression test on a 273k-message mail corpus
  - id: fts5bench
    resource: https://pilotbase.pro/articles/full-text-search-postgres-tsvector-mysql-fulltext-sqlite-fts5
    title: Full-text search benchmark including SQLite FTS5
  - id: tbindex
    resource: https://wiki.mozilla.org/Thunderbird:Testing:Memory_Usage_Problems
    title: Thunderbird global index size
  - id: tbdelete
    resource: https://bugzilla.mozilla.org/show_bug.cgi?id=2047704
    title: Thunderbird bug 2047704 - IMAP messages marked deleted
  - id: applemail
    resource: https://howtogeek.com/209517/how-to-stop-your-macs-mail-app-from-wasting-gigabytes-of-space
    title: Apple Mail disk use
  - id: mimux
    resource: https://docs.mimux.dev/architecture
    title: mimux architecture
  - id: iosbg
    resource: https://developer.apple.com/videos/play/wwdc2025/227
    title: WWDC 2025 session 227 - background tasks
  - id: research
    resource: "glim research by one sonnet subagent, 2026-11-22, report reviewed in the main session; not independently re-fetched"
---

# Local mail store versus server search for a personal client

Researched for a personal client whose search must cover every account at
once, including long-dismissed mail, and return the most relevant messages
for a single typed word.

## Server search cannot produce one ranked list

- Gmail API `messages.list` with `q` returns ids only, newest first, so every
  hit needs a second request; no relevance order was found.[^gmaillist][^research]
- Graph `$search` returns at most 1,000 results sorted by sent date and cannot
  be combined with `$filter` or `$orderby`.[^graphsearch]
- Stalwart indexes asynchronously and keeps relevance order only under
  specific conditions.[^stfts][^research]
- No source shows a cross-server relevance merge. Superhuman merges local and
  Gmail results and said that took "a year or two" to build; mimux searches a
  local index first and then fans out.[^shsearch][^mimux]

## What a local copy costs

- Without attachments, mail is small: one 273,273-message corpus had a mean
  of 8 KB and a median of 1.7 KB per message, and gzip shrank mail text about
  2.6 times.[^corpus]
- Estimate, not a sourced figure: at 6 KB of headers and text per message plus
  an index of 50 to 100 percent of that, 50k / 200k / 500k messages take about
  0.5 / 2 / 5 to 6 GB.[^research]
- The "tens of GB" complaints about Apple Mail come from attachments, which it
  downloads by default.[^applemail]
- SQLite FTS5 over 1M rows answered ranked top-10 queries in 7 to 64 ms on an
  M4 Mac mini.[^fts5bench] Thunderbird's global index is normally about 10
  percent of mail size.[^tbindex]

## What existing clients do

- Superhuman caches the last 30 days and fetches older mail from Gmail; its
  engineers attribute its speed to being offline-first, because the network
  is the main cause of slowness.[^shoffline][^shsyntax]
- Fastmail stores metadata for everything, bodies for pinned and recent mail,
  and all bodies on opt-in.[^fmoffline]
- Mailspring fetches bodies for three months and headers for the rest; users
  ask for more.[^mailspringsync][^research]

## Risk

A local store built as a cache can be deleted and rebuilt from the servers,
so it is not where mail gets lost. The recorded losses are sync bugs that
issued deletes to the server, for example Thunderbird marking 3,187 IMAP
messages deleted.[^tbdelete] On iPhone the first index build must be
resumable, because background time is granted in short, system-chosen
slices.[^iosbg][^research]

[^gmaillist]: Gmail API users.messages.list
[^graphsearch]: Microsoft Graph $search query parameter
[^stfts]: Stalwart full-text search
[^shsearch]: Software Engineering Daily - Superhuman transcript
[^shoffline]: Superhuman - offline access
[^shsyntax]: Syntax 918 - extreme native perf on the web with Superhuman
[^fmoffline]: Fastmail - offline mail storage
[^mailspringsync]: Mailspring-Sync
[^corpus]: Compression test on a 273k-message mail corpus
[^fts5bench]: Full-text search benchmark including SQLite FTS5
[^tbindex]: Thunderbird global index size
[^tbdelete]: Thunderbird bug 2047704 - IMAP messages marked deleted
[^applemail]: Apple Mail disk use
[^mimux]: mimux architecture
[^iosbg]: WWDC 2025 session 227 - background tasks
[^research]: glim research by one sonnet subagent, 2026-11-22
