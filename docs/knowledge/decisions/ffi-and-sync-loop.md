---
type: Decision
title: The window and the sync each have their own half of the core, the sync loop runs in Rust, and Swift gets it as a local package with an XCFramework
description: doormat-core is split into Local (the window's half, its own SQLite connection, never the network or the sync lock) and Syncer (its own connection, the tokio runtime and the backends), and a SyncLoop thread in Rust owns the Syncer, syncing at once, on every push event (one account), every 60 s (5 min while every account's push stream is open), after a local action and on request, and also sending the delayed outbox, fetching files and taking down expired pins, at 0% CPU between jobs; doormat-ffi exports both to Swift with UniFFI 0.32.2 as a generated local SwiftPM package (a static-library XCFramework plus the bindings target), and through those bindings catchUp(50) takes 0.27 ms, letter 0.05 ms and apply 0.02 ms on the owner's real-sized store.
tags: [ffi, uniffi, swift, threading, sync, sqlite, measurement, decision]
status: stable
generated: { by: claude-code/opus, at: "2026-11-24T20:40:00+02:00" }
sources:
  - id: brief
    resource: "Owner's brief for the bridge to the Mac window, 2026-11-23: UI calls must never wait for the network or a sync pass, the sync loop lives in Rust for reuse by the iPhone app and the relay, measure through the Swift bindings"
  - id: core
    resource: crates/doormat-core/src/local.rs, crates/doormat-core/src/syncer.rs, crates/doormat-core/src/sync_loop.rs
    title: The two halves and the sync loop, with their module docs
  - id: looptest
    resource: crates/doormat-core/tests/sync_loop.rs
    title: Sync loop tests against a fake backend that holds its calls open
  - id: changes
    resource: crates/doormat-store/src/changes.rs
    title: Net list-change tracking on the syncing connection (TEMP triggers)
  - id: ffi
    resource: crates/doormat-ffi/src/lib.rs and crates/doormat-ffi/uniffi.toml
    title: The exported MailCore object and its Swift configuration
  - id: build
    resource: apps/mac/build-core.sh and crates/doormat-ffi/check/main.swift
    title: The package build and the Swift check program
  - id: uniffi
    resource: https://mozilla.github.io/uniffi-rs/latest/swift/overview.html
    title: UniFFI user guide, Swift bindings (Sendable and Swift 6 notes)
  - id: uniffibg
    resource: https://mozilla.github.io/uniffi-rs/latest/swift/uniffi-bindgen-swift.html
    title: UniFFI user guide, uniffi-bindgen-swift
  - id: async6
    resource: https://github.com/mozilla/uniffi-rs/issues/2448
    title: "uniffi-rs #2448: async Swift code does not conform to Sendable"
  - id: converter
    resource: /decisions/text-converter.md
    title: The text converter's image_only flag as the "show original" trigger
  - id: writelock
    resource: crates/doormat-core/tests/write_lock.rs
    title: Longest write lock and slowest window action during a 1,500-message first sync and a full reconvert
  - id: review
    resource: "Independent review of the threading code, 2026-11-23: UI writes behind sync transactions, start-up and stop races, foreign commits, mixed snapshots, swallowed pushes, honest success, shutdown on DNS"
  - id: loopjobs
    resource: crates/doormat-core/src/sync_loop.rs (module docs), crates/doormat-core/src/syncer.rs (finished_outgoing, take_down_expired), crates/doormat-core/tests/loop_outbox.rs
    title: The loop's outbox, file and board work, and how outbox endings are reported
  - id: measured
    resource: "Measurements on 2026-11-23 on an Apple M4: core-check --measure on local/ffi/real.db (a copy of the owner's 948-message store with its account made inert, plus the dev account on the local Stalwart), the CLI's bench on the same copy, and the release build of the sync loop test"
---

# The window and the sync each have their own half of the core, the sync loop runs in Rust, and Swift gets it as a local package with an XCFramework

## The decision

| Question | Choice |
|---|---|
| Who the window talks to | `Local`: one SQLite connection of its own behind a mutex only its own callers share. Lists, a message, counts, search and actions. It never touches the network, the runtime or the sync lock[^core] |
| Who talks to servers | `Syncer`: its own connection (opened on first use), the current-thread tokio runtime and the cached backends, owned by one thread with `&mut self` methods. It is generic over a `Connector` that makes backends, so tests can put a blocking backend behind the real loop[^core] |
| Where the sync loop lives | `SyncLoop` in doormat-core, one thread named `doormat-sync`, so the iPhone app and the relay reuse it unchanged[^brief]. A second thread, `doormat-push`, started with the loop, watches the network and keeps the push streams open (see [push and arrivals](/decisions/push-and-arrivals.md)) |
| When it syncs | A full pass at once (after reconverting stale text), then `interval` (60 s) after each full pass ends, or 5 min while every account's push stream is connected; a pass of one account when its stream connects or reports a change; `sync_now` for a full pass now (it also makes push streams check their connections); after a local action, `flush_soon` sends only the queued actions, with no pull behind them |
| New mail | After every pass, `arrived` with the arrivals still worth a notification and not acknowledged, newest first, in one call after `changed`, again after each pass until `acknowledgeArrivals(ids:)` (rules in [push and arrivals](/decisions/push-and-arrivals.md)) |
| How it waits | A condition variable with a deadline. No polling and no timer thread. While another process holds the sync lock, it retries every second and reports busy. Push news sets flags under the same mutex and signals it |
| Outbox, files and the board | Every pass and every flush sends the outbox entries that are due right after the queued actions; the loop also wakes when the next entry's take-back window ends, and looks again at an entry overdue because its account cannot sync 30 s later, doubling to 5 min. A file asked for with `fetchFile` ends a pull in progress after its page and is downloaded before the next pass, once. After every pass, and five seconds into each new UTC day even without one, pins whose day is over are taken down (`take_down_expired`) and the change is sent (see [sending](/decisions/sending.md), [search and files](/decisions/search-and-files.md), [the board](/decisions/board.md))[^loopjobs] |
| Errors | Shown in `SyncState.error` as a short caption (see State below), with the full reason in the [health record](/decisions/health-log.md)'s errors; each account's caption is kept as of its latest pass, full or push-asked. The next timed pass waits the interval doubled per failed full pass in a row, up to 15 min; a wake still runs at once, and a failed push-asked pass is followed by a full pass 2 s later. A reconvert that fails does not stop the pass from pushing. Nothing ends the thread except `stop` |
| Stopping | `stop` cancels the network wait in progress (a `Cancel` raced against every engine step and checked between reconvert batches) and joins the thread. Dropping a step mid-await is safe because the engine holds no transaction across an await |
| `changed()` | Called after a job that left a message row visibly different (`TEMP` triggers on the syncing connection keep each touched row's list columns as they were, compared afterwards), after a reconvert that rewrote text, and after another process's commit (`PRAGMA data_version`) when the catch-up list's fingerprint no longer matches what the window last read. Checked after every job, timer passes included. A version is taken as seen only after a fingerprint read after it was sampled has been compared, so a commit after the window's read is never lost[^changes][^review] |
| Window writes behind sync writes | A page commits with its cursor in one transaction, so the JMAP and Gmail pages are 25 messages. Reconvert transactions hold at most 25 messages or 32 KB of text, with a 2 ms gap between them. A write waiting for the lock retries every millisecond for up to 20 s, then fails as `MailError.Busy`. The window's connection leaves WAL checkpoints to the sync connection[^writelock] |
| Reads | Catch-up (both lists, both counts, the addresses), counts and a letter each read from one snapshot (one read transaction). `catchUpSnapshot(limit:)` returns `CatchUp { rows, counts }` from that one read, for the window's reload[^review] |
| Moves and the junk mark | Every JMAP move sets the junk mark: a put-away and a restore clear `$junk`, Junk sets it (and clears `$notjunk`), Trash leaves it. So a queued move replaces an earlier one, except Trash, which queues behind it. A deferred action holds back that message's later actions, in this push and in later ones while it waits for its retry, so they reach the server in order. An action the backend cannot carry out for one message (`BackendError::Refused`, such as no junk mailbox on the server) is deferred and the pass goes on, and dropped at its third refusal with the message fetched again; `Config` stops the pass only for account-level problems[^review] |
| Start and stop | `start` checks and publishes under one lock, so a wake right after it is never lost, and a second `start` while running does nothing. `stop` ends the push thread and waits for both threads to end (no callback starts after it returns), is safe twice and from several threads at once, and from inside a callback only asks. The runtime shuts down in the background, so a DNS lookup cannot hold up stopping[^review] |
| State | `error` is a caption: "Offline", "Password refused for <address>", "Sign in again for <address>" (a Google account's sign-in was revoked or expired), "No password saved for <address>", "Keychain not available", "Server busy, retrying later", "Server problem", "Check the account settings for <address>", "Local storage problem", "Sync problem", "No account yet", "1 action not sent yet" / "<n> actions not sent yet", and, for an hour after the last one, "1 action refused by the server" / "<n> actions refused by the server", distinct parts joined with " · ". The full reason goes to the health record's errors. `last_success` is a pass (full, or one account's) after which every account is in order as of its latest pass, nothing is left unsent and nothing was refused within the hour[^review] |
| Unseen junk | `ListKind::UnseenJunk` read through a partial index, `messages_junk_unseen ON messages(received_at) WHERE role = 1 AND seen = 0`, pinned with `INDEXED BY` because the planner picks `messages_role` when it has no statistics |
| `needs_original` | Computed when a message is converted (at sync and at reconvert) as `image_only` or `near_empty`, and stored in `message_details`, so `letter` parses nothing. Schema version 4 adds the column and forgets the converter version, so the next reconvert fills it in from the stored originals[^converter] |
| Build cache | The static library is built in `target/core/mac`, and no build of the workspace uses the `rustc-wrapper` (kache) set in `~/.cargo/config.toml` (`.cargo/config.toml` sets it to `""`). kache's cache key leaves out `MACOSX_DEPLOYMENT_TARGET`, `LIBSQLITE3_FLAGS` and the C archives bundled into rlibs, so it kept returning C objects built for the SDK's macOS (27.2), which every app link warned about, and a SQLite built with old flags (see [the build cache finding](/research/build-cache-and-sqlite-flags.md))[^build]. It is built with `cargo rustc --crate-type staticlib`: for a crate built as both `staticlib` and `lib` (the tests and the generator use the `lib`), Cargo leaves LTO off, so the release profile's LTO had never reached it; the profile is fat LTO, and `.cargo/config.toml` builds the bundled SQLite without the features Doormat does not use (see [the Mac window](/decisions/mac-window.md)) |
| Binding tool | UniFFI 0.32.2, proc macros, Swift through `uniffi-bindgen-swift` in library mode. The generator is its own crate (`doormat-bindgen`), so clap and askama never enter the static library[^uniffibg] |
| Swift package layout | A generated local package, `apps/mac/Generated/DoormatCore`: a `binaryTarget` with a static-library XCFramework (headers and module map in their own subfolder) and a Swift target with the bindings that links CoreFoundation, Security and SystemConfiguration. The app adds one `.package(path:)` line[^build] |
| Swift language mode | The bindings target compiles in Swift 6 mode (checked with Swift 6.4.2); code that imports it can use either mode. This holds only while no async function is exported[^uniffi][^async6] |

## Why

- **A shared lock would freeze the window.** One object with one lock
  around the window's connection and the sync side would make a dismiss
  wait behind a request with a 120 s timeout. With a connection on each
  side, WAL lets reads run during a commit, and a write waits at most for
  one page's commit. The engine already guaranteed that no transaction is
  open across a network wait. The test holds the fake server's
  `mailboxes` call open in the middle of a pass. While it is held, it runs
  20 rounds of list, unseen-junk list, count, message and dismiss: the
  slowest call took 0.21 ms in release, and no action reached the server
  until it was released. Then the queued flush sent all 20 at once.[^looptest]
- **Push without pull after an action.** A put-away should reach the server
  in one round trip. A full pass would add a mailbox refresh and a pull
  every time the owner deletes a row. On the fake server the action
  arrived 1.4 to 1.6 ms after `apply`, using exactly one backend
  call.[^looptest]
- **`changed()` comes from the rows, not the pass report.** Every pass
  rewrites each message the server mentions. An upsert of a message with a
  queued action writes the server's state and then puts the action back.
  Counting writes would therefore report a change after every pass. Triggers
  on the syncing connection alone never see the window's own actions. The
  temporary table rolls back with a dropped page. The tests cover each case:
  a row changed and changed back, a row added and removed, a rolled-back
  write, an action re-applied, and a flushed action the server now agrees
  with.[^changes][^looptest]
- **0% CPU is tested.** Over 2 s idle between passes the process used
  under 20 ms of CPU. Over 1.5 s waiting for a sync lock held elsewhere it
  used under 50 ms and made no server call.[^looptest]
- **The XCFramework needs the least machinery.** A `binaryTarget(path:)`
  needs no linker search paths and no `unsafeFlags`, and Xcode and
  `swift build` both accept it. A C module target with linker settings
  would need an `-L` flag pointing into `target/`.
- **Swift names follow the window's protocol.** `uniffi.toml` maps a
  `NativeInt` newtype to Swift `Int`, for `catchUp(limit:)`, `Counts` and
  link offsets. Tuple enum variants give `case setSeen(Bool)`.[^ffi]

## What differs from the window's draft protocol

UniFFI has no closure arguments, so `start(observer:interval:)` takes a
`MailObserver` protocol with `changed()`, `state(state:)`,
`arrived(rows:)`, `fileReady(attachmentId:path:error:)` and
`outgoing(id:state:)`. Arguments
keep their labels: `apply(action:ids:)`, not `apply(_:to:)`. The generated
class is `MailCore`; its protocol is `MailCoreProtocol: AnyObject,
Sendable`. Records are `Equatable, Hashable, Sendable` but not
`Identifiable`. Errors are `MailError` with capitalised cases
(`UnknownMessage(id:)`, `Store(message:)`, `Other(message:)`). The
constructors are `MailCore.open(path:)` and
`MailCore.openWithKeychain(path:keychain:)`; the second takes a test
keychain file. `MailCore.row(id:)` reads one row again (nil once the
message is gone), `putAwayIfWaiting(id:)` puts a message away only if it
is still in the inbox, `acknowledgeArrivals(ids:)` ends an arrival's
delivery, `storeId()` names the store, and `MailRow.code` carries the
one-time code found at sync.[^ffi]

The window's other parts have their own calls, all synchronous, returning
at once:[^ffi]

| Call | What it does |
|---|---|
| `board(limit:)` | The board's two groups and its counts, from one snapshot; `apply` takes `pin` and `takeDown` |
| `junk(limit:)` | Every junk message, seen or not ("Junk again") |
| `search(…)` | A page of results, Trash left out, an optional sender, continued after a position; the first page also carries the top 4 senders of every match |
| `searchFiles(…)`, `searchFilesPage(…)` | Files mode; the second adds the top 4 senders of every matching file on the first page |
| `setCacheDirectory(path:)` | The app's caches folder for downloaded files; called after opening, before `start` |
| `fetchFile(id:)`, `cachedFile(id:)` | Ask the sync thread for a file (answered by `fileReady`); the cached copy's path, if there is one |
| `replyDraft(id:)`, `senders()` | A reply's From, To and subject; the addresses and domains the owner can send from |
| `send(draft:delaySeconds:replacing:savedDraft:)`, `unsubscribe(id:delaySeconds:)`, `cancelOutgoing(id:)` | Queue a send (letting go, in the same transaction, of the kept draft it replaces and of the saved draft) or a junk message's unsubscribe for after the delay (an outbox id), and take one back while it still waits (an unsubscribe's message back in Junk with it) |
| `saveDraft(saved:)`, `savedDraft()` | The draft on the window's screen, kept so a quit or a crash never loses it |
| `unfinishedDrafts()`, `discardOutgoing(id:)`, `sendingAccount(from:preferred:)` | The drafts of sends that did not go out (failed, may not have been sent, taken back), kept until the window lets one go; the account that sends a From, a reply's own when it can (see [sending](/decisions/sending.md)) |

`outgoing(id:state:)` reports only `Sent` and `Failed` with its sentence,
once per entry; a cancelled entry is never reported, because whoever
cancelled it already knows from `cancelOutgoing`'s answer.[^loopjobs]

## Measurements

The measurements were taken on an Apple M4, on a copy of the owner's store
(948 real messages plus 27 on the local Stalwart). The copy's first sync
included a V4 migration and a reconvert of all 948 messages on the sync
thread, which marked exactly one message `needs_original`, the image-only
one the converter review found.[^measured][^converter]

| What | Result |
|---|---|
| `libdoormat_ffi.a`, release, arm64 | 53.8 MB (56,427,608 bytes) when measured; 18.2 MB since 2026-11-24, built as a static library alone with fat LTO (see Build cache) |
| `core-check`, the linked Swift program | 7.7 MB (8,125,496 bytes) |
| `catchUp(50)` through Swift (62 rows) | p50 0.27 ms, p99 0.34 ms. The Rust inbox list alone takes 0.02 ms; the rest is marshalling across the FFI |
| `letter` through Swift | p50 0.049 ms, p99 0.11 ms |
| `counts` through Swift | p50 0.003 ms |
| `apply` through Swift (one id) | p50 0.024 ms, p99 0.20 ms, with the sync thread flushing meanwhile |
| Open + first `catchUp` | 4.4 ms on a new store; 13.7 ms on the copy, including the V4 migration |
| Memory after open and one sync (with the reconvert) | 28.8 MB resident, 5.0 MB physical footprint; peaks of 32.9 MB resident and 13.4 MB footprint |
| `stop` | 0.2 to 1.8 ms |
| Longest sync write lock, 1,500-message first sync, page 200 → 25 | 139 ms → 32 ms (45 ms in a second run); slowest window action behind it 105 ms → 24 ms[^writelock] |
| Longest write lock, full reconvert, batches of 200 → 25 messages or 32 KB | 126 ms → 41 to 48 ms; slowest window action 122 ms → 46 to 49 ms. The largest single message's index rewrite alone takes about 37 to 45 ms, so this is the floor[^writelock] |

## What this gives up

The app holds two SQLite connections and two extra threads (the sync
loop's and the push thread). A local action
can still wait behind one sync transaction, about 50 ms at worst when the
largest message is being indexed. A first sync makes eight times as many
page round trips as it would with 200-message pages. `catchUp` spends most of its time copying records into Swift,
because UniFFI serialises every string. The release profile's
`panic = "abort"` means a Rust panic ends the app rather than becoming a
Swift error.

[^brief]: Owner's brief for the bridge to the Mac window, 2026-11-23
[^core]: The two halves and the sync loop, with their module docs
[^looptest]: Sync loop tests against a fake backend that holds its calls open
[^changes]: Net list-change tracking on the syncing connection (TEMP triggers)
[^ffi]: The exported MailCore object and its Swift configuration
[^build]: The package build and the Swift check program
[^uniffi]: UniFFI user guide, Swift bindings (Sendable and Swift 6 notes)
[^uniffibg]: UniFFI user guide, uniffi-bindgen-swift
[^async6]: uniffi-rs #2448: async Swift code does not conform to Sendable
[^converter]: The text converter's image_only flag as the "show original" trigger
[^writelock]: Longest write lock and slowest window action during a 1,500-message first sync and a full reconvert
[^review]: Independent review of the threading code, 2026-11-23
[^loopjobs]: The loop's outbox, file and board work, and how outbox endings are reported
[^measured]: Measurements on 2026-11-23 on an Apple M4
