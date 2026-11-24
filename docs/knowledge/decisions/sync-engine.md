---
type: Decision
title: One syncer per database, one page per transaction, and no listed mail or local action ever dropped
description: Every operation that writes server state (sync, flush, verify, reconvert, account changes) holds an exclusive lock file beside the database, so the app and the CLI never sync at once; a pass sends queued actions (a message's strictly in order) and the outbox entries that are due, refreshes mailboxes, pulls the change feed one page per SQLite transaction (committed only if the stored cursor and the account's write generation are unchanged), checks every finished full listing against an id-only one at once, then retries unfetched mail; local mail is removed only after the server, asked by id, does not return it.
tags: [sync, store, crash-safety, sqlite, tokio, locking, decision]
status: stable
generated: { by: claude-code/opus-5-5, at: "2026-11-24T17:40:00+02:00" }
sources:
  - id: spec
    resource: docs/spec.md
    title: Doormat spec, stated item 11 ("Mail must not be lost") and the daily flow
  - id: engine
    resource: crates/doormat-core/src/engine.rs
    title: The sync engine and its module docs
  - id: facade
    resource: crates/doormat-core/src/syncer.rs and crates/doormat-core/src/facade.rs
    title: The sync lock (SyncLock, sync_lock_path) in the sync half, and the facade's two-facade test
  - id: tests
    resource: crates/doormat-core/tests/engine.rs and crates/doormat-core/tests/stalwart.rs
    title: Failure-path tests (fake backend) and end-to-end tests (local Stalwart)
  - id: owner
    resource: "Owner's brief for the core crates, 2026-11-23: push first, one transaction per page, relist on an expired cursor, a separate verify pass"
  - id: review
    resource: "Independent review of the core crates, 2026-11-23: two concurrent syncs on one database can commit a stale page or mailbox list over a newer one, resend an action already superseded, or let verify write an old snapshot"
  - id: gmailreview
    resource: "Independent review of the Gmail support, 2026-11-23: a listing can skip mail deleted while it pages; a later action for a message could overtake an earlier one in backoff; an action the server always refuses was retried forever while shown as done"
---

# One syncer per database, one page per transaction, and no listed mail or local action ever dropped

## The decision

| Question | Choice |
|---|---|
| Who may sync | One syncer per database file: an exclusive advisory lock on `<db>.sync-lock`, held for the whole of a sync, flush, verify, reconvert or account change, in whichever process runs it. A second caller gets "busy" at once (the CLI and the app's sync loop wait and retry). Reads and local actions never take it.[^facade] |
| Order of a pass | Send queued actions, then the outbox entries whose take-back window is over (see [sending](/decisions/sending.md)), so the pull reads a server that already has them; refresh mailboxes; pull changes until the server has no more or the pull has run 60 s (`SyncOptions::pull_budget`; the report says `more` and the sync loop and the CLI start the next pass at once); retry earlier unfetched messages; read the account's identities again when a day has passed since the last read[^owner][^engine] |
| Unit of commit | One store transaction per page of changes: its upserts, its removals and the cursor after it, committed only if the stored cursor and the account's write generation are what they were when the page was pulled[^engine] |
| Where the store lives | The engine borrows its own SQLite connection for the pass; the window reads and writes through another one on the same file (WAL) |
| Runtime | One current-thread tokio runtime, started on the first network call |
| Listed, not changed | A backend may name a listing's messages as `Changes::listed` rather than `upserted` (Gmail does, so it can read a page twice without fetching twice). The engine fetches those it does not hold; in a relisting it fetches them all, since a held copy may be older than the listing[^engine] |
| A listed message that cannot be fetched | Recorded with its page and retried at the end of every pass until stored or gone; its failure never fails the pass |
| Order of a message's actions | Strictly the order they were taken: the store never offers an action while an earlier one for the same message is still queued, whether it waits for its retry time or was left behind earlier in the same push. So a Trash taken while a Junk is in backoff goes only after the Junk[^gmailreview] |
| An action the server does not answer | Retried with backoff (30 s doubling to 1 h, counted from the failure), never given up; its effect stays on screen. Other messages' actions still go; two unanswered in a row end the push |
| An action the server refuses | `Refused` (it answered, and said no to this action for this message): retried with the same backoff, the refusals counted (`pending_ops.refusals`, schema version 8). At the third the action is dropped and the message fetched again, so the screen shows the server's state; the pass reports `actions_refused` and the window "1 action refused by the server" for an hour[^gmailreview] |
| `NotFound` for an action | The message is fetched by id; if nothing comes back it is removed locally with its queued actions |
| Expired cursor | Relist from scratch, recording listed ids with each page; then remove only what the server, asked by id, no longer returns, and never a message with a queued action. A failed confirmation is kept and retried, not counted as checked |
| A finished full listing | Checked at once: when the first sync's listing or a relisting reaches the end of the feed, the same pass lists ids again from scratch (the verify comparison, no mailbox refresh) and fetches what the store lacks, so mail the listing skipped because the server deleted mail while it paged is fetched. `accounts.verify_due` (schema version 8) is set with the listing's first page and cleared only when the check has run to the end, so a crash or an error makes the next pass run it. Ids already in the retry list are left to the retry[^engine][^gmailreview] |
| Safety net | A separate verify pass refreshes mailboxes, diffs a full id listing with the store and repairs both ways without touching the stored cursor |
| New mail | Every message the store holds for the first time, whatever step stores it, is recorded in `arrivals` in the same transaction (`SyncBatch::upsert`). The engine does not decide what is new; announcing reads that table (see [push and arrivals](/decisions/push-and-arrivals.md)) |
| The code on the row | `doormat_text::find_code(subject, text)` runs when a message is converted, at sync and at reconvert, into `messages.code`; a reconvert also finds it again in the stored text of messages without originals. Schema version 5 adds the column and forgets the converter version, so the next reconvert fills it in. A pass that leaves messages unfetched is followed by another within seconds (see [push and arrivals](/decisions/push-and-arrivals.md)) |

## Why

- **One syncer, because two corrupt state, not just repeat work.** Two
  passes on one file (the CLI while the app syncs) can commit a page or a
  mailbox list older than one already stored, send an action that was
  superseded and cleared, or let verify write a snapshot older than the
  feed's.[^review] A lock file serialises them across processes; the
  system releases it when a process ends, however it ends. Inside the
  lock, the cursor and generation checks are a second line: a snapshot is
  never written over state stored after it was fetched.
- **Mail must not be lost**[^spec]: every place where a message could fall
  between two states commits together. A crash before a page's commit
  re-reads that page; a crash after never re-reads it. The tests drop a
  pass mid-page, and after the server confirmed an action, and check that
  the next pass does exactly the rest.[^tests]
- **No transaction is held across a network wait.** A page is fetched and
  converted in memory first, so a dismiss in the window waits at most for
  one commit, never for the network.
- **A bad message must not stall the feed.** Skipping it silently would hide
  mail; stopping would stop all new mail. Keeping it in a retry list,
  retried after new mail is in, does neither, and the CLI shows the count.
- **Removing local mail needs proof.** A listing can be incomplete (index
  lag, a server quirk); a fetch by id that returns nothing cannot.
- **Adding needs a second look.** A listing paged by offset-like tokens
  skips a message whenever one above it is deleted mid-listing, and no
  amount of stepping back covers the last page. Ids are cheap, so the
  listing is compared once with a fresh one, generically, instead of
  trusting each backend's paging.[^gmailreview]
- **An action that cannot happen must not look done.** Retrying a
  permanent refusal forever leaves the screen wrong for good; dropping it
  at the first refusal would lose actions to passing ones (a mailbox not
  created yet). Three refusals, then the server's state.
- **One thread is enough** for a pass: a sequence of requests with SQLite
  writes in between; the app's menu-bar process should not carry a thread
  pool for it. (Push streams have a thread of their own, which never
  writes the store.)
- **An arrival commits with its message**, so a crash between storing new
  mail and announcing it loses no announcement, and a page dropped as
  stale records none.

## What this gives up

While one process syncs, another's sync waits or is refused instead of
running at once. Every full listing costs a second listing of ids, and the
pass running it does not stop at its pull budget until it is done. A page's bodies are held in memory until its commit,
bounded by the page size the core sets for JMAP and Gmail (25, chosen so
that a page's commit holds the write lock about 30 ms; see
[the FFI decision](/decisions/ffi-and-sync-loop.md)). A first sync that
outlasts the pull budget is spread over several passes (see
[the Gmail backend](/decisions/gmail-backend.md)).

[^spec]: Doormat spec, stated item 11
[^engine]: The sync engine and its module docs
[^facade]: The sync lock and the facade's two-facade test
[^tests]: Failure-path and end-to-end tests
[^owner]: Owner's brief for the core crates, 2026-11-23
[^review]: Independent review of the core crates, 2026-11-23
[^gmailreview]: Independent review of the Gmail support, 2026-11-23
