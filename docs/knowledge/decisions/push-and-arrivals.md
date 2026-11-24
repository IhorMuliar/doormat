---
type: Decision
title: New mail arrives by a push stream per account (JMAP EventSource, Gmail IMAP IDLE) on a push thread of its own, and each new message is announced from a table written with it, until the app acknowledges it
description: A backend may offer a PushStream (JMAP an EventSource stream; Gmail an IMAP connection in IDLE on the inbox, used only as a wake-up signal, for accounts granted https://mail.google.com/, renewed every 8 minutes, since Gmail's own push needs Cloud Pub/Sub with billing on every project); the sync loop keeps one per account on a doormat-push thread that starts with the loop, syncs only that account when it connects or reports a change, reconnects with jittered backoff from 1 s to 5 min and at once on a network change (Darwin notify), and lets the safety-net timer wait 5 min while every stream is open; every message is recorded as an arrival the first time it is stored, by any pass, in the same transaction, and after each pass the arrivals still unseen in the inbox, not acted on here and received in the last 12 hours go to MailObserver.arrived in one call, newest first, again after every pass until the app calls acknowledgeArrivals; on the local Stalwart this took 9.6 ms median and 16 ms worst from SMTP delivery to the callback.
tags: [push, notifications, jmap, eventsource, stalwart, gmail, imap, idle, sync, measurement, decision]
status: stable
generated: { by: claude-code/opus-5-5, at: "2026-11-24T21:00:00+02:00" }
stale_after: "2027-05-24T00:00:00Z"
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
    resource: crates/doormat-model/src/lib.rs, crates/doormat-jmap/src/push.rs, crates/doormat-gmail/src/push.rs, crates/doormat-gmail/src/imap.rs, crates/doormat-core/src/push.rs, crates/doormat-core/src/netwatch.rs, crates/doormat-core/src/sync_loop.rs, crates/doormat-store/src/schema.rs (V5)
    title: PushStream, JmapPush, GmailPush and its IMAP wire, PushHub, NetWatch, the loop, and the arrivals schema, with their module docs
  - id: tests
    resource: crates/doormat-core/tests/push.rs, crates/doormat-core/tests/gmail_push.rs, crates/doormat-gmail/tests/imap.rs (with tests/fake/imap.rs), crates/doormat-store/tests/store.rs, crates/doormat-jmap/tests/stalwart.rs (push_*)
    title: Fake-server tests of push and every announce rule, of the Gmail IMAP connection against a scripted fake IMAP server, and of Gmail push through the loop; store tests of arrivals; EventSource tests on the local Stalwart
  - id: gbrief
    resource: "Owner's brief for instant Gmail mail, 2026-11-24: Pub/Sub declined (it needs a billing account with a payment card on every project); IMAP IDLE as a wake-up signal only, reading and writing stay on the API; a banner within seconds at 0% CPU idle; mail.google.com for new sign-ins; old-scope accounts keep polling and are told to re-sign in; refused logins never become an error loop or the account's sync state"
  - id: xoauth2
    resource: https://developers.google.com/workspace/gmail/imap/xoauth2-protocol
    title: Gmail, OAuth 2.0 mechanism (XOAUTH2 initial response, the error challenge answered with an empty line, scope https://mail.google.com/)
  - id: imapsmtp
    resource: https://developers.google.com/workspace/gmail/imap/imap-smtp
    title: Gmail, IMAP, POP and SMTP (imap.gmail.com:993 implicit TLS; an OAuth session lasts about as long as its access token)
  - id: rfc2177
    resource: https://www.rfc-editor.org/rfc/rfc2177.txt
    title: RFC 2177, IMAP4 IDLE (re-issue at least every 29 minutes)
  - id: mailkit
    resource: https://github.com/jstedfast/MailKit/blob/master/Documentation/Examples/ImapIdleExample.cs
    title: MailKit's IDLE example ("GMail seems to drop idle connections after about 10 minutes, so we'll only idle for 9 minutes")
  - id: idle10
    resource: https://stackoverflow.com/questions/4155412/keeping-imapfolder-idle-alive
    title: Stack Overflow, Keeping IMAPFolder.idle() alive (Gmail stops sending updates after about 10 minutes of IDLE)
  - id: disabled
    resource: https://bbs.archlinux.org/viewtopic.php?id=238727
    title: Arch Linux forums, mbsync with OAuth2 (a Workspace transcript - the error challenge, then NO [ALERT] IMAP access is disabled for your domain; and NO [AUTHENTICATIONFAILED] Invalid credentials)
  - id: toomany
    resource: https://github.com/jstedfast/MailKit/issues/377
    title: MailKit issue 377 (transcript - XOAUTH2, the error challenge, then NO [ALERT] Too many simultaneous connections. (Failure))
  - id: limit15
    resource: https://support.google.com/mail/answer/7126229
    title: Gmail Help, Add Gmail to another email client (15 simultaneous clients; IMAP always on for personal accounts since June 2024)
  - id: watch
    resource: https://developers.google.com/workspace/gmail/api/reference/rest/v1/users/watch
    title: Gmail API, users.watch (the Pub/Sub topic's project must exactly match the project making the call)
  - id: pubsuberr
    resource: https://docs.cloud.google.com/pubsub/docs/reference/error-codes
    title: Pub/Sub error codes (FAILED_PRECONDITION when billing is not enabled for the Cloud project)
  - id: mimepush
    resource: https://mimestream.com/trust/private-push
    title: Mimestream private push (says Google's IMAP IDLE has much higher latency than API push)
  - id: review
    resource: "Independent review of the notifications commit (5001511), Rust side, 2026-11-23: announcements lost to a crash or a refused banner, a banner acting on a moved message, banners from another store, holes in the per-pass eligibility rules, unfetched mail waiting for the timer, the network watcher starting late"
  - id: measured
    resource: "Measurements on 2026-11-23, Apple M4, release build of `doormat watch` on local/push/watch.db against the local Stalwart v0.16.27 (dev/stalwart/), SMTP to 127.0.0.1:10025 into an account whose Sieve script keeps test mail in the Inbox; idle cost with ps, top and footprint; restarts with dev/stalwart/up.sh --restart"
---

# New mail arrives by a push stream per account on a push thread of its own, and each new message is announced at most once, from a table written with its page

At the computer the owner handles every email at its notification,[^spec] so
new mail must be announced within seconds, and exactly once.[^brief]

## Push

| Question | Choice |
|---|---|
| In the model | `Backend::push() -> Option<Box<dyn PushStream>>`, default `None`. JMAP and Gmail offer one (see below). A stream connects on its first `next()`, reports `Connected` or `Changed`, and returns an error when its connection is gone; `reset()` drops the connection. It never carries changes: the pass pulls them, so a lost or repeated event costs one pass, never mail[^code] |
| JMAP | `JmapPush`: the session's `eventSourceUrl` (URI template, expanded with percent-encoding, then moved onto the configured origin like `apiUrl`), `types=Email,Mailbox&closeafter=no&ping=60`. A `state` event that names the account's mail types is `Changed`. Silence for 1.5 ping intervals plus 5 s (95 s) is a dead connection. Own reqwest client: no overall timeout, HTTP/1.1 only, TCP keep-alive 30 s[^code][^rfc] |
| Where it runs | One `doormat-push` thread with a current-thread tokio runtime, started with the loop, so the network watcher works before any account has a stream (launched offline). A task per account. It never touches the store or the sync lock; the loop hears from it through flags under the loop's own mutex, and relays its news to the observer on the loop's thread, so every callback stays on the sync thread[^code] |
| Which streams | After every pass, each account without a live stream gets one from the backend its last good pass used. Accounts that are gone, or whose address, server or sign-in changed, get their stream replaced or ended. A stream is labelled with the sign-in of the backend that made it, read in the same look; when that backend is older than the account (a sign-in made elsewhere after the last pass), the old stream ends and the account is synced at once, which makes a current backend; when the current backend cannot push (a new sign-in without the IMAP scope), the old stream ends and stops counting as connected. A stream that got a refused password is not retried until a pass of that account succeeds: Stalwart bans an address after 100 failed sign-ins a day. One that ended for another reason (no push on the server, a set-up problem, Gmail refusing the IMAP sign-in) is retried after 30 min, doubling for each end in a row up to 8 h, and reset by a connection. Neither a network change nor `syncNow` revives an ended stream, so a refusal never becomes a reconnect storm |
| What an event does | `Connected` and `Changed` ask for a pass of that account alone. News arriving during a pass makes exactly one more pass after it. Notices waiting to be relayed are coalesced (one pending `Changed`, `Kicked` or `NetworkChanged` per account) and bounded at 64, the oldest `Changed` dropped first, and after a relay any ready pass runs before the next relay, so a stream reporting faster than passes run neither grows memory nor starves passes or the timer. Stalwart already merges changes into at most one event per second per connection[^stpush][^es] |
| Reconnecting | After an error: 1 s, then doubling to 5 min, each wait drawn between half and all of the bound. A connection that lived 60 s or more starts again from 1 s. One that fails at once never spins |
| Network change, sleep and wake | The push thread registers `com.apple.system.config.network_change` with `notify_register_file_descriptor` and watches the descriptor on its runtime: no polling, no run loop.[^notify] On a post, a stream waiting to retry tries at once with its backoff reset, and an open connection older than 3 s is reopened. `MailCore.syncNow()` does the same, and the app should call it on `NSWorkspace.didWakeNotification`, since a wake on the same network may post nothing. Without either, a connection dead after sleep is noticed by the missed keep-alive within 95 s of waking |
| The timer | Still a full pass of every account. It runs every 60 s (`interval`), or every 5 min while every account has a stream connected. A stream that drops brings the 60 s back at once. Sooner when needed: a push-asked pass that fails is followed by a full pass 2 s later (the typical cause is a pooled API connection a restarted server has closed). A pass that leaves messages it could not fetch is followed by one 5 s later, doubling to 5 min while that keeps happening. A pass that stopped at its pull budget (a long first sync) is followed at once, so its arrivals are announced between passes. One account without a connected stream (a Gmail account without the IMAP scope, a stream reconnecting or ended) keeps the 60 s timer for all. After a failed pass, a network change syncs at once rather than waiting out the backoff[^review] |
| Reported | The loop records each account's push state (connected, connecting, waiting, ended, none) with its process id in the store's settings (`account:<id>:push`), one short write when it changes, never for a change of mail; `doormat account list` reads it, and a record whose process is gone reads as "not running" |
| Stopping | `stop` ends the push thread too (a notification it waits on, a runtime shut down without waiting for DNS lookups). With a stream open it took 0.22 ms in `core-check` |

## Gmail: IMAP IDLE as a wake-up signal

Gmail's own push (`users.watch`) publishes to a Cloud Pub/Sub topic. That
topic must belong to the same Cloud project as the OAuth client making the
call,[^watch] and Pub/Sub refuses calls with `FAILED_PRECONDITION` while
billing is not enabled on the project,[^pubsuberr] so each per-account
"Personal" project would need a billing account with a payment card, which
the owner declined.[^gbrief] Instead `GmailPush` holds an IMAP connection
to Gmail in IDLE on the inbox and uses it only to wake the pass; reading
and writing stay on the API.[^code]

| Question | Choice |
|---|---|
| Where | `imap.gmail.com:993`, implicit TLS with the system's certificate verification (rustls, platform verifier), nothing else; only for an account whose API address is Google's. The access token is written only after the handshake. A debug build's tests reach a routed loopback fake in plain TCP, and an account with a loopback API and no route gets no stream at all[^imapsmtp][^code] |
| What it writes | `CAPABILITY`; `AUTHENTICATE XOAUTH2` with the initial response `user=<address>^Aauth=Bearer <token>^A^A` in base64 on the same line (SASL-IR), or after the server's `+` without it; `EXAMINE INBOX` (read-only); `IDLE` and `DONE`. Nothing else, ever[^xoauth2][^code] |
| A change | An untagged `EXISTS`, `EXPUNGE` or `FETCH` while idling is `Changed`; what one read brought counts once, and `* OK`, `RECENT`, `FLAGS` are ignored. One more `Changed` follows 4 s later (no network), in case the API's history lags IMAP's view of the inbox; a renewal due meanwhile waits for it, at most one echo interval. A change seen just before the connection fails (between `DONE` and an `IDLE` that fails, say) is reported first, the failure on the next call |
| The IDLE cycle | `DONE` and a new `IDLE` every 8 min. RFC 2177 allows 29 minutes,[^rfc2177] but Gmail is commonly observed to stop reporting or drop IDLE after about 10;[^mailkit][^idle10] 8 leaves two minutes |
| Dead connection | Each exchange (the greeting; each command with its writes and every response to it, untagged ones included; the `+` of an IDLE; the `OK` after `DONE`) has one 20 s deadline that nothing restarts, so a server trickling untagged lines cannot hold a command open, and the renewal is a probe every 8 min. A tagged completion of an IDLE no `DONE` asked for is a protocol error that drops the connection into the usual backoff. TCP keep-alive (probes after 60 s of silence, every 15 s) lets the kernel end a connection a sleep or a NAT broke within about 3 min without waking the process. `* BYE`, wherever it comes (greeting, sign-in, IDLE), is the server closing: a network error, retried with the usual backoff |
| Its token | Gmail ends an OAuth session when its access token expires (about an hour).[^imapsmtp] A connection takes a token valid for at least 10 more minutes (refreshing it if not) and is replaced, with a fresh one, a minute before it lapses, reporting `Connected` again (one catch-up pass). The token state is shared with the account's API backend through runtime-free locks; the stream refreshes it through an HTTP client of its own, on the push thread |
| Refusals | Only a tagged `NO` to `AUTHENTICATE` is a refusal (an untagged line before the `+` is tolerated). Gmail answers a refused XOAUTH2 response with a `+` challenge carrying base64 JSON (`{"status":"400",...}`), which is answered with an empty line, then the tagged `NO`.[^xoauth2] `NO [ALERT] IMAP access is disabled for your domain...` (a Workspace admin turned IMAP off; personal accounts have IMAP always on since June 2024)[^disabled][^limit15] and `NO [ALERT] Too many simultaneous connections. (Failure)` (over Gmail's 15 per account)[^toomany][^limit15] are refusals at once; `NO [AUTHENTICATIONFAILED] Invalid credentials (Failure)` or any other `NO` is retried once on a new connection with a freshly refreshed token, then a refusal. A refusal ends the stream (`Refused`): the account is polled, the stream retried after 30 min doubling to 8 h, and it never reaches the sync state. A certificate that does not verify is a refusal too; an unreachable host (a network blocking 993) is a network error with the usual backoff to 5 min |
| Hostile data | A response is one line unless it ends in a literal announcement (`{N}`, `{N+}`, `~{N}`) where the grammar has room for one: untagged data responses (`* n FETCH`, `LIST`, `LSUB`, `STATUS`, `NAMESPACE`, `ID`), never a status line's free text (`* OK text {0}`), a tagged line or a continuation. Literal bytes are counted and skipped unread, so a `d4 OK` inside one is never a completion. Lines at most 16 KiB, a literal at most 1 MiB, a response at most 2 MiB (counted before an unfinished one buffers more), at most 256 capabilities; reads are 8 KiB and parsed at once. More than 8 unasked-for `+` lines, or a second challenge in a sign-in, end the connection |
| The scope | The stream exists only when the grant covers `https://mail.google.com/` (see [the Gmail backend](/decisions/gmail-backend.md)); an account granted only `gmail.modify` is polled, which is not an error. A new sign-in, in any process, changes the account's sign-in mark, so a running loop makes its backend and stream anew and instant mail starts without a restart |
| What it covers | Mail arriving in the inbox, and changes elsewhere to mail in the inbox (read, archived, deleted). Not mail that lands straight in Spam or skips the inbox by a filter, nor label changes to mail outside the inbox: those wait for the timer, 60 s, or 5 min while every account's stream is connected |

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
| IMAP `EXISTS` to `arrived`, fake Gmail API and fake IMAP server, debug build | 8 to 10 ms in single runs; no live Gmail measurement yet[^tests] |
| Idle with a stream open | 0.0% CPU and 0 idle wakeups in `top` over 120 s; 10 ms of CPU over 3 min (three keep-alives) |
| Memory | physical footprint 3.3 MB with a stream and 3.5 MB without, in two processes side by side: the stream's cost is under the noise between processes (well under 0.5 MB); `libdoormat_ffi.a` grew from 53.8 to 55.0 MB |
| Server restart (`up.sh --restart`, outage 1.9 to 2.5 s) | reconnected 0.15 s and 0.34 s after the server answered again; mail delivered during the outage was announced on reconnecting. Docker's restart itself posted real network-change notifications, which the watcher acted on[^measured] |
| Organic network-change notifications on this Mac | one in 51 minutes outside the restarts |

## What this gives up

Two threads, not one. A wake on an unchanged network is noticed only
through `syncNow` or the 95 s keep-alive (a Gmail connection: the kernel's
keep-alive within about 3 min, or the 8 min renewal). A second message within a second
of the first waits for Stalwart's throttle, up to 1 s. Mail older than 12
hours when the app first sees it is never announced. The app sees the same
rows after each pass until it acknowledges them, and must de-duplicate.
Gmail's instant mail needs the full-mail scope, so its accounts must sign
in again once; it covers the inbox only, and costs one connection of the
15 Gmail allows. Mimestream says Gmail's IMAP IDLE has much higher latency
than its API push;[^mimepush] on real mail that is not measured yet. A
Gmail session is replaced about once an hour, each time with a catch-up
pass.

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
[^gbrief]: Owner's brief for instant Gmail mail, 2026-11-24
[^xoauth2]: Gmail, OAuth 2.0 mechanism
[^imapsmtp]: Gmail, IMAP, POP and SMTP
[^rfc2177]: RFC 2177, IMAP4 IDLE
[^mailkit]: MailKit's IDLE example
[^idle10]: Stack Overflow, Keeping IMAPFolder.idle() alive
[^disabled]: Arch Linux forums transcript with IMAP disabled for the domain
[^toomany]: MailKit issue 377 transcript
[^limit15]: Gmail Help, Add Gmail to another email client
[^watch]: Gmail API, users.watch
[^pubsuberr]: Pub/Sub error codes
[^mimepush]: Mimestream private push
