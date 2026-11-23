---
type: Decision
title: The sync engine commits one page per transaction and never drops listed mail or a local action
description: A sync pass sends queued actions, refreshes mailboxes, then pulls the change feed one page per SQLite transaction (upserts, removals and cursor together) on its own connection in a current-thread runtime; unfetchable messages and relisting progress are stored with their page, and local messages are removed by a relisting or verify only after the server, asked by id, does not return them.
tags: [sync, store, crash-safety, sqlite, tokio, decision]
status: stable
generated: { by: claude-code/opus-5-5, at: "2026-11-23T13:30:00+02:00" }
sources:
  - id: spec
    resource: docs/spec.md
    title: Doormat spec, stated item 11 ("Mail must not be lost") and the daily flow
  - id: engine
    resource: crates/doormat-core/src/engine.rs
    title: The sync engine and its module docs
  - id: tests
    resource: crates/doormat-core/tests/engine.rs and crates/doormat-core/tests/stalwart.rs
    title: Failure-path tests (fake backend) and end-to-end tests (local Stalwart)
  - id: owner
    resource: "Owner's brief for the core crates, 2026-11-23: push first, one transaction per page, relist on an expired cursor, a separate verify pass"
---

# The sync engine commits one page per transaction and never drops listed mail or a local action

## The decision

| Question | Choice |
|---|---|
| Order of a pass | Send queued actions, refresh mailboxes, pull changes until the server has no more[^owner] |
| Unit of commit | One store transaction per page of changes: its upserts, its removals and the cursor after it[^engine] |
| Where the store lives | The engine borrows its own SQLite connection for the pass; the window reads and writes through another one on the same file (WAL) |
| Runtime | One current-thread tokio runtime, started on the first network call |
| A listed message that cannot be fetched | Recorded with its page and retried every pass until stored or gone |
| An action the server refuses | Retried with backoff (30 s doubling to 1 h), never given up; its effect stays on screen |
| Expired cursor | Relist from scratch, recording listed ids with each page; then remove only what the server, asked by id, no longer returns, and never a message with a queued action |
| Safety net | A separate verify pass diffs a full id listing with the store and repairs both ways without touching the stored cursor |

## Why

- **Mail must not be lost**[^spec]: every place where a message could fall
  between two states commits together. A crash before a page's commit
  re-reads that page; a crash after never re-reads it. The tests drop a
  pass mid-page and check that the next one fetches exactly the rest.[^tests]
- **No transaction is held across a network wait.** A page is fetched and
  converted in memory first, so a dismiss in the window waits at most for
  one commit, never for the network.
- **A bad message must not stall the feed.** Skipping it silently would hide
  mail; stopping would stop all new mail. Keeping it in a retry list does
  neither, and the CLI shows the count.
- **Removing local mail needs proof.** A listing can be incomplete (index
  lag, a concurrent writer); a fetch by id that returns nothing cannot. The
  extra fetch costs nothing for ids that are really gone.
- **One thread is enough.** A pass is a sequence of requests with SQLite
  writes in between; the app's menu-bar process should not carry a thread
  pool for it.

## What this gives up

Two processes syncing the same file at once (the CLI next to the app) are
not prevented; they only repeat work, since upserts are idempotent and a
cursor going back re-reads pages. A page's bodies are held in memory until
its commit, bounded by the JMAP page size the core sets (200).

[^spec]: Doormat spec, stated item 11
[^engine]: The sync engine and its module docs
[^tests]: Failure-path and end-to-end tests
[^owner]: Owner's brief for the core crates, 2026-11-23
