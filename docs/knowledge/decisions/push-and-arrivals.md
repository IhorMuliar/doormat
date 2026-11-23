---
type: Decision
title: New mail arrives by a JMAP EventSource stream on a push thread of its own, and each new message is announced from a table written with it, until the app acknowledges it
description: A backend may offer a PushStream (JMAP has one, Gmail and Graph will get theirs through a relay); the sync loop keeps one per account on a doormat-push thread that starts with the loop, syncs only that account when it connects or reports a change, reconnects with jittered backoff from 1 s to 5 min and at once on a network change (Darwin notify), and lets the safety-net timer wait 5 min while every stream is open; every message is recorded as an arrival the first time it is stored, by any pass, in the same transaction, and after each pass the arrivals still unseen in the inbox, not acted on here and received in the last 12 hours go to MailObserver.arrived in one call, newest first, again after every pass until the app calls acknowledgeArrivals; on the local Stalwart this took 9.6 ms median and 16 ms worst from SMTP delivery to the callback.
tags: [push, notifications, jmap, eventsource, stalwart, sync, measurement, decision]
status: stable
generated: { by: claude-code/opus-5-5, at: "2026-11-23T20:45:00+02:00" }
sources:
  - id: brief
    resource: "Owner's brief for push and arrivals, 2026-11-23: announce new mail within seconds and exactly once, push as an optional backend capability, one stream per account, never during a first sync or relist, one callback per pass newest first, a cutoff for mail that came while the app was closed (12 hours suggested)"
  - id: spec
    resource: docs/spec.md
    title: Doormat spec, "How mail actually reaches the owner" (at the computer every email is handled at its notification)
  - id: rfc
    resource: https://www.rfc-editor.org/rfc/rfc8620#section-7.3
    title: RFC 8620 section 7.3, Event Source
  - id: es
    resource: https://github.com/stalwartlabs/stalwart/blob/v0.16.27/crates/jmap/src/api/event_source.rs
    title: Stalwart v0.16.27 EventSource handler (ping floor, throttle, no initial event)
  - id: stpush
    resource: https://stalw.art/docs/http/jmap/push
    title: Stalwart JMAP push (eventSourceThrottle, default 1 s)
  - id: notify
    resource: "<notify.h> and <notify_keys.h> in the macOS 26 SDK: notify_register_file_descriptor, kNotifySCNetworkChange = com.apple.system.config.network_change"
  - id: code
    resource: crates/doormat-model/src/lib.rs, crates/doormat-jmap/src/push.rs, crates/doormat-core/src/push.rs, crates/doormat-core/src/netwatch.rs, crates/doormat-core/src/sync_loop.rs, crates/doormat-store/src/schema.rs (V5)
    title: PushStream, JmapPush, PushHub, NetWatch, the loop, and the arrivals schema, with their module docs
  - id: tests
    resource: crates/doormat-core/tests/push.rs, crates/doormat-store/tests/store.rs, crates/doormat-jmap/tests/stalwart.rs (push_*)
    title: Fake-server tests of push and every announce rule; store tests of arrivals; EventSource tests on the local Stalwart
  - id: review
    resource: "Independent review of the notifications commit (5001511), Rust side, 2026-11-23: announcements lost to a crash or a refused banner, a banner acting on a moved message, banners from another store, holes in the per-pass eligibility rules, unfetched mail waiting for the timer, the network watcher starting late"
  - id: measured
    resource: "Measurements on 2026-11-23, Apple M4, release build of `doormat watch` on local/push/watch.db against the local Stalwart v0.16.27 (dev/stalwart/), SMTP to 127.0.0.1:10025 into an account whose Sieve script keeps test mail in the Inbox; idle cost with ps, top and footprint; restarts with dev/stalwart/up.sh --restart"
---

# New mail arrives by a JMAP EventSource stream on a push thread of its own, and each new message is announced at most once, from a table written with its page

At the computer the owner handles every email at its notification,[^spec] so
new mail must be announced within seconds, and exactly once.[^brief]

## Push

| Question | Choice |
|---|---|
| In the model | `Backend::push() -> Option<Box<dyn PushStream>>`, default `None`. A stream connects on its first `next()`, reports `Connected` or `Changed`, and returns an error when its connection is gone; `reset()` drops the connection. It never carries changes: the pass pulls them, so a lost or repeated event costs one pass, never mail[^code] |
| JMAP | `JmapPush`: the session's `eventSourceUrl` (URI template, expanded with percent-encoding, then moved onto the configured origin like `apiUrl`), `types=Email,Mailbox&closeafter=no&ping=60`. A `state` event that names the account's mail types is `Changed`. Silence for 1.5 ping intervals plus 5 s (95 s) is a dead connection. Own reqwest client: no overall timeout, HTTP/1.1 only, TCP keep-alive 30 s[^code][^rfc] |
| Where it runs | One `doormat-push` thread with a current-thread tokio runtime, started with the loop, so the network watcher works before any account has a stream (launched offline). A task per account. It never touches the store or the sync lock; the loop hears from it through flags under the loop's own mutex, and relays its news to the observer on the loop's thread, so every callback stays on the sync thread[^code] |
| Which streams | After every pass, each account without a live stream gets one from the backend its last good pass used. Accounts that are gone, or whose address or server changed, get their stream replaced or ended. A stream that got a refused password is not retried until a pass of that account succeeds: Stalwart bans an address after 100 failed sign-ins a day. One that found no push on the server, or a set-up problem, is retried after 30 min |
| What an event does | `Connected` and `Changed` ask for a pass of that account alone. News arriving during a pass makes exactly one more pass after it. Stalwart already merges changes into at most one event per second per connection[^stpush][^es] |
| Reconnecting | After an error: 1 s, then doubling to 5 min, each wait drawn between half and all of the bound. A connection that lived 60 s or more starts again from 1 s. One that fails at once never spins |
| Network change, sleep and wake | The push thread registers `com.apple.system.config.network_change` with `notify_register_file_descriptor` and watches the descriptor on its runtime: no polling, no run loop.[^notify] On a post, a stream waiting to retry tries at once with its backoff reset, and an open connection older than 3 s is reopened. `MailCore.syncNow()` does the same, and the app should call it on `NSWorkspace.didWakeNotification`, since a wake on the same network may post nothing. Without either, a connection dead after sleep is noticed by the missed keep-alive within 95 s of waking |
| The timer | Still a full pass of every account. It runs every 60 s (`interval`), or every 5 min while every account has a stream connected. A stream that drops brings the 60 s back at once. Sooner when needed: a push-asked pass that fails is followed by a full pass 2 s later (the typical cause is a pooled API connection a restarted server has closed). A pass that leaves messages it could not fetch is followed by one 5 s later, doubling to 5 min while that keeps happening. A pass that stopped at its pull budget (a long first sync) is followed at once, so its arrivals are announced between passes. Gmail accounts have no stream yet and rely on this timer After a failed pass, a network change syncs at once rather than waiting out the backoff[^review] |
| Stopping | `stop` ends the push thread too (a notification it waits on, a runtime shut down without waiting for DNS lookups). With a stream open it took 0.22 ms in `core-check` |

## Announcing new mail

| Rule | How |
|---|---|
| Recorded | Every message, the first time it is stored locally, by any kind of pass (first sync, incremental, retry of an unfetched message, relisting, verify): `SyncBatch::upsert` writes `arrivals(account_id, remote_id, received_at, recorded_at, state)` in the same transaction as the message. `INSERT OR IGNORE` on the remote id, so a message removed and listed again is never recorded twice. Whether it is new does not depend on the pass[^code][^review] |
| Worth a notification | At delivery time: in the inbox (role Inbox, so not junk), unseen, no local action queued, received in the last 12 hours (`ANNOUNCE_WINDOW`). Old mail, a first sync's included, is kept out by being seen or older than that; a first sync's recent unseen mail comes as one batch, which the app shows as its summary |
| Two phases | After every pass `Store::deliverable_arrivals` returns the waiting rows that qualify, newest first, without consuming them. The app calls `MailCore.acknowledgeArrivals(ids:)` once the system accepted the banner (or it showed a summary on purpose), and only then do they stop coming (state 1). Until then the same rows come after each pass and after a restart, so a crash, a quit or a refused banner loses nothing; the app de-duplicates by id. A waiting row that no longer qualifies (read, moved, acted on, too old) is dropped for good (state 2): marking it unread later never fires it |
| Pruned | By `recorded_at`, 24 h after recording (`ARRIVAL_MEMORY`), whatever the mail's dates: mail dated in the future, or a store synced only by the CLI (which never acknowledges), cannot make the table grow |
| Upgrade | Schema version 6 gives every message already stored a dropped row and drops version 5's waiting rows, so nothing stored before it is ever announced, a first sync interrupted before the upgrade included. Version 5's `accounts.caught_up` is removed |
| Delivered | `SyncObserver::arrived` / `MailObserver.arrived(rows:)`, once per pass, after that pass's `changed()`, newest first, with the code on each row; never with an empty list. `doormat watch` prints each one once and never acknowledges, so it cannot take an announcement from the app |
| Acting on a banner | `MailCore.putAwayIfWaiting(id:)` puts the message away only if it is in the inbox right now, deciding and writing in one transaction, and returns its row as it was just before (the code is copied from that row), or nil with nothing changed: a move made meanwhile is never overwritten. `MailCore.row(id:)` reads one row (nil once gone), for withdrawing banners of mail handled elsewhere |
| Which store | `MailCore.storeId()`: 128 random bits made with the store and kept in its settings. A banner carries it, and one from another store (a reset, another database) never acts on this one |

## Why

- **A thread of its own** rather than the sync thread's runtime. That
  runtime only runs inside a pass, so an idle loop could not read a stream.
  Making the loop async would have replaced its tested condition-variable
  design. A stream is also never stalled by a reconvert, a SQLite wait or a
  Swift callback, so it never misses its keep-alive because of them.
- **Its own HTTP client.** A reqwest connection belongs to the runtime that
  made it, and the two threads run separate runtimes. HTTP/1.1 means
  dropping a dead stream closes its socket. A shared HTTP/2 connection
  would stay in the pool for the next pass to hang on.
- **A table, not a high-water mark.** The feed can deliver mail out of
  `receivedAt` order: an unfetched message stored later, or mail moved in
  from elsewhere. A message can also be removed and listed again. Only a
  per-message record says "already announced". Writing it with the
  message, and consuming it only when the app acknowledges, means a
  message is shown once its banner is accepted and never lost before.
- **Eligibility by state, not by pass.** Guessing from the kind of pass
  left holes: a first sync interrupted before an upgrade, a fetch retried
  later, a message a verify stored first, mail delivered while a listing
  ran. Being unseen in the inbox and recent is what makes mail worth a
  banner, whoever stored it.[^review]
- **12 hours** is the owner's suggestion, kept.[^brief]

## Measurements

| What | Result |
|---|---|
| SMTP delivery (end of DATA) to `arrived`, 40 messages 1.2 s apart, release `doormat watch` | median 9.6 ms, 90th percentile 11.9 ms, worst 16.3 ms, best 3.2 ms[^measured] |
| A burst of 10 deliveries over 1.3 s | 3 callbacks: 1 message at 0.23 s, 8 at 1.24 s, 1 at 2.25 s (Stalwart's one-second throttle)[^measured] |
| Push event to `arrived`, fake server, debug build | median 5.3 ms, worst 7.5 ms over 10[^tests] |
| Idle with a stream open | 0.0% CPU and 0 idle wakeups in `top` over 120 s; 10 ms of CPU over 3 min (three keep-alives) |
| Memory | physical footprint 3.3 MB with a stream and 3.5 MB without, in two processes side by side: the stream's cost is under the noise between processes (well under 0.5 MB); `libdoormat_ffi.a` grew from 53.8 to 55.0 MB |
| Server restart (`up.sh --restart`, outage 1.9 to 2.5 s) | reconnected 0.15 s and 0.34 s after the server answered again; mail delivered during the outage was announced on reconnecting. Docker's restart itself posted real network-change notifications, which the watcher acted on[^measured] |
| Organic network-change notifications on this Mac | one in 51 minutes outside the restarts |

## What this gives up

Two threads, not one. A wake on an unchanged network is noticed only
through `syncNow` or the 95 s keep-alive. A second message within a second
of the first waits for Stalwart's throttle, up to 1 s. Mail older than 12
hours when the app first sees it is never announced. The app sees the same
rows after each pass until it acknowledges them, and must de-duplicate.

[^brief]: Owner's brief for push and arrivals, 2026-11-23
[^spec]: Doormat spec, "How mail actually reaches the owner"
[^rfc]: RFC 8620 section 7.3
[^es]: Stalwart v0.16.27 EventSource handler
[^stpush]: Stalwart JMAP push
[^notify]: notify(3) headers in the macOS SDK
[^code]: PushStream, JmapPush, PushHub, NetWatch, the loop and schema V5
[^tests]: Push and announce tests
[^review]: Independent review of the notifications commit, 2026-11-23
[^measured]: Measurements on 2026-11-23 against the local Stalwart
