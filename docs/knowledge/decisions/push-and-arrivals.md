---
type: Decision
title: New mail arrives by a JMAP EventSource stream on a push thread of its own, and each new message is announced at most once, from a table written with its page
description: A backend may offer a PushStream (JMAP has one, Gmail and Graph will get theirs through a relay); the sync loop keeps one per account on a doormat-push thread, syncs only that account when it connects or reports a change, reconnects with jittered backoff from 1 s to 5 min and at once on a network change (Darwin notify), and lets the safety-net timer wait 5 min while every stream is open; a message first stored by the change feed after the account caught up is recorded in an arrivals table in its page's transaction, and after each pass the arrivals still unseen in the inbox, not acted on here and received in the last 12 hours go to MailObserver.arrived in one call, newest first; on the local Stalwart this took 9.6 ms median and 16 ms worst from SMTP delivery to the callback.
tags: [push, notifications, jmap, eventsource, stalwart, sync, measurement, decision]
status: stable
generated: { by: claude-code/opus-5-5, at: "2026-11-23T19:20:00+02:00" }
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
| Where it runs | One `doormat-push` thread with a current-thread tokio runtime, started when the first account gets a stream. A task per account. It never touches the store or the sync lock; the loop hears from it through flags under the loop's own mutex, and relays its news to the observer on the loop's thread, so every callback stays on the sync thread[^code] |
| Which streams | After every pass, each account without a live stream gets one from the backend its last good pass used. Accounts that are gone, or whose address or server changed, get their stream replaced or ended. A stream that got a refused password is not retried until a pass of that account succeeds: Stalwart bans an address after 100 failed sign-ins a day. One that found no push on the server, or a set-up problem, is retried after 30 min |
| What an event does | `Connected` and `Changed` ask for a pass of that account alone. News arriving during a pass makes exactly one more pass after it. Stalwart already merges changes into at most one event per second per connection[^stpush][^es] |
| Reconnecting | After an error: 1 s, then doubling to 5 min, each wait drawn between half and all of the bound. A connection that lived 60 s or more starts again from 1 s. One that fails at once never spins |
| Network change, sleep and wake | The push thread registers `com.apple.system.config.network_change` with `notify_register_file_descriptor` and watches the descriptor on its runtime: no polling, no run loop.[^notify] On a post, a stream waiting to retry tries at once with its backoff reset, and an open connection older than 3 s is reopened. `MailCore.syncNow()` does the same, and the app should call it on `NSWorkspace.didWakeNotification`, since a wake on the same network may post nothing. Without either, a connection dead after sleep is noticed by the missed keep-alive within 95 s of waking |
| The timer | Still a full pass of every account. It runs every 60 s (`interval`), or every 5 min while every account has a stream connected. A stream that drops brings the 60 s back at once. A push-asked pass that fails is followed by a full pass 2 s later. This failure is typical right after a server restart, when a pooled API connection is stale. Without the retry, the longer timer would leave the mail waiting for minutes |
| Stopping | `stop` ends the push thread too (a notification it waits on, a runtime shut down without waiting for DNS lookups). With a stream open it took 0.22 ms in `core-check` |

## Announcing new mail

| Rule | How |
|---|---|
| What counts as new | A message the change feed (or the retry of an unfetched one) stores for the first time while the account is caught up: `accounts.caught_up`, set by the page that reaches the end of the feed, cleared by a relisting and set again when it ends. The first full sync, a relisting and a verify record nothing[^code] |
| Persisted | `arrivals(account_id, remote_id, received_at, state)`, written by `SyncBatch::note_arrival` in the same transaction as the message. A crash between storing and announcing loses nothing. `INSERT OR IGNORE` on the remote id, and rows outlive their message, so a message removed and listed again (relist, verify) is never recorded twice |
| Decided once | After every pass, `Store::take_arrivals` decides each pending row in one short transaction. It is announced (state 1) if its message is in the inbox (role Inbox, so not junk), unseen, has no queued local action and was received in the last 12 hours. Anything else is passed over for good (state 2): a message marked unread later never fires. Decided rows older than 24 h are pruned; the age rule alone keeps them from firing again |
| Delivered | `SyncObserver::arrived` / `MailObserver.arrived(rows:)`, once per pass, after that pass's `changed()`, newest first, with the code on each row. Never with an empty list. Rows recorded by another process (the CLI) are announced by the app's next pass |
| Closed app or asleep | The same rules on the first pass after launch or wake: what is still unseen in the inbox and at most 12 hours old comes as one batch. The window is `ANNOUNCE_WINDOW`: long enough for a night, short enough that a weekend away, or an import of old mail into the inbox, does not fire |
| Withdrawing | `MailCore.row(id:)` reads one row (nil once the message is gone), so the app can act on a banner and withdraw banners for mail handled elsewhere. Each push `Changed` is followed by a pass and a `changed()` |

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
  per-message record says "already announced". Writing it with the page
  gives exactly once across a crash.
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

Two threads while push runs, not one. A wake on an unchanged network is
noticed only through `syncNow` or the 95 s keep-alive. A second message
within a second of the first waits for Stalwart's throttle, up to 1 s.
Mail older than 12 hours when the app first sees it is never announced.
Mail a verify finds missing (a feed that lost it) is stored without an
announcement.

[^brief]: Owner's brief for push and arrivals, 2026-11-23
[^spec]: Doormat spec, "How mail actually reaches the owner"
[^rfc]: RFC 8620 section 7.3
[^es]: Stalwart v0.16.27 EventSource handler
[^stpush]: Stalwart JMAP push
[^notify]: notify(3) headers in the macOS SDK
[^code]: PushStream, JmapPush, PushHub, NetWatch, the loop and schema V5
[^tests]: Push and announce tests
[^measured]: Measurements on 2026-11-23 against the local Stalwart
