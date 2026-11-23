---
type: Decision
title: The window and the sync each have their own half of the core, the sync loop runs in Rust, and Swift gets it as a local package with an XCFramework
description: doormat-core is split into Local (the window's half, its own SQLite connection, never the network or the sync lock) and Syncer (its own connection, the tokio runtime and the backends), and a SyncLoop thread in Rust owns the Syncer, syncing at once, every 60 s, after a local action and on request, at 0% CPU between jobs; doormat-ffi exports both to Swift with UniFFI 0.32.2 as a generated local SwiftPM package (a static-library XCFramework plus the bindings target), and through those bindings catchUp(50) takes 0.27 ms, letter 0.05 ms and apply 0.02 ms on the owner's real-sized store.
tags: [ffi, uniffi, swift, threading, sync, sqlite, measurement, decision]
status: stable
generated: { by: claude-code/opus-5-5, at: "2026-11-23T16:30:00+02:00" }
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
  - id: measured
    resource: "Measurements on 2026-11-23 on an Apple M4: core-check --measure on local/ffi/real.db (a copy of the owner's 948-message store with its account made inert, plus the dev account on the local Stalwart), the CLI's bench on the same copy, and the release build of the sync loop test"
---

# The window and the sync each have their own half of the core, the sync loop runs in Rust, and Swift gets it as a local package with an XCFramework

## The decision

| Question | Choice |
|---|---|
| Who the window talks to | `Local`: one SQLite connection of its own behind a mutex only its own callers share. Lists, a message, counts, search and actions. It never touches the network, the runtime or the sync lock[^core] |
| Who talks to servers | `Syncer`: its own connection (opened on first use), the current-thread tokio runtime and the cached backends, owned by one thread with `&mut self` methods. It is generic over a `Connector` that makes backends, so tests can put a blocking backend behind the real loop[^core] |
| Where the sync loop lives | `SyncLoop` in doormat-core, one thread named `doormat-sync`, so the iPhone app and the relay reuse it unchanged[^brief] |
| When it syncs | A full pass at once (after reconverting stale text), then `interval` (60 s) after each pass ends; `sync_now` for a pass now; after a local action, `flush_soon` sends only the queued actions, with no pull behind them |
| How it waits | A condition variable with a deadline. No polling and no timer thread. While another process holds the sync lock, it retries every second and reports busy |
| Errors | Recorded in `SyncState.error` as `address: reason` per account. The next timed pass waits the interval doubled per failure in a row, up to 15 min; a wake still runs at once. Nothing ends the thread except `stop` |
| Stopping | `stop` cancels the network wait in progress (a `Cancel` raced against every engine step and checked between reconvert batches) and joins the thread. Dropping a step mid-await is safe because the engine holds no transaction across an await |
| `changed()` | Called only when the job left a message row visibly different. The syncing connection installs `TEMP` triggers that copy a row's list columns the first time the job touches it, then compares the copies with the rows afterwards[^changes] |
| Unseen junk | `ListKind::UnseenJunk` read through a partial index, `messages_junk_unseen ON messages(received_at) WHERE role = 1 AND seen = 0`, pinned with `INDEXED BY` because the planner picks `messages_role` when it has no statistics |
| `needs_original` | Computed when a message is converted (at sync and at reconvert) as `image_only` or `near_empty`, and stored in `message_details`, so `letter` parses nothing. Schema version 4 adds the column and forgets the converter version, so the next reconvert fills it in from the stored originals[^converter] |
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
`MailObserver` protocol with `changed()` and `state(state:)`. Arguments
keep their labels: `apply(action:ids:)`, not `apply(_:to:)`. The generated
class is `MailCore`; its protocol is `MailCoreProtocol: AnyObject,
Sendable`. Records are `Equatable, Hashable, Sendable` but not
`Identifiable`. Errors are `MailError` with capitalised cases
(`UnknownMessage(id:)`, `Store(message:)`, `Other(message:)`). The
constructors are `MailCore.open(path:)` and
`MailCore.openWithKeychain(path:keychain:)`; the second takes a test
keychain file.[^ffi]

## Measurements

The measurements were taken on an Apple M4, on a copy of the owner's store
(948 real messages plus 27 on the local Stalwart). The copy's first sync
included a V4 migration and a reconvert of all 948 messages on the sync
thread, which marked exactly one message `needs_original`, the image-only
one the converter review found.[^measured][^converter]

| What | Result |
|---|---|
| `libdoormat_ffi.a`, release, arm64 | 53.8 MB (56,427,608 bytes) |
| `core-check`, the linked Swift program | 7.7 MB (8,125,496 bytes) |
| `catchUp(50)` through Swift (62 rows) | p50 0.27 ms, p99 0.34 ms. The Rust inbox list alone takes 0.02 ms; the rest is marshalling across the FFI |
| `letter` through Swift | p50 0.049 ms, p99 0.11 ms |
| `counts` through Swift | p50 0.003 ms |
| `apply` through Swift (one id) | p50 0.024 ms, p99 0.20 ms, with the sync thread flushing meanwhile |
| Open + first `catchUp` | 4.4 ms on a new store; 13.7 ms on the copy, including the V4 migration |
| Memory after open and one sync (with the reconvert) | 28.8 MB resident, 5.0 MB physical footprint; peaks of 32.9 MB resident and 13.4 MB footprint |
| `stop` | 0.2 to 1.8 ms |

## What this gives up

The app holds two SQLite connections and one extra thread. A local action
can still wait up to one page's commit (200 messages) on SQLite's write
lock. `catchUp` spends most of its time copying records into Swift,
because UniFFI serialises every string. The release profile's
`panic = "abort"` means a Rust panic ends the app rather than becoming a
Swift error.
