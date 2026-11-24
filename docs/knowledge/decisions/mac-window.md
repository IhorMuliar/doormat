---
type: Decision
title: The Mac window is a non-activating panel with a Carbon hotkey, an AppKit list driven by the model, and small SwiftUI parts, on the real core through an adapter
description: Doormat's window is one NSPanel created at launch with .nonactivatingPanel in its init style mask and shown with makeKeyAndOrderFront without activating the app, toggled by a Carbon RegisterEventHotKey shortcut (default ⌃⌥M, no permission needed) and an NSStatusItem; the list is a view-based NSTableView driven straight from an @Observable model, with the caption, action bar, toast and empty state as separate small SwiftUI hosting views, because the same list in SwiftUI cost 4-6 ms of CPU per selection move and 10 ms per opened letter; the open letter is a TextKit 2 NSTextView, because TextKit 1 held about 60 MB of graphics memory after opening a tall letter; the Rust core is reached through a CoreBridge adapter that opens the store on the worker queue and turns every error into a sentence, a notification opens the same panel on one letter alone, which hides again after its action; typing into its fields activates the app only when the owner starts typing; on a copy of the owner's 1,961-message store the app launches in about 150 ms, idles at 23 MB and 0% CPU with the sync loop running, and is a 10.4 MiB ad-hoc-signed bundle, over its 10 MB budget, as are showing the board by Tab and opening the composer.
tags: [mac, appkit, swiftui, nspanel, hotkey, carbon, nstableview, swiftpm, measurement, decision]
status: stable
generated: { by: claude-code/opus-5-5, at: "2026-11-24T23:30:00+02:00" }
sources:
  - id: brief
    resource: "Owner's brief for the Mac window, 2026-11-23: menu-bar panel, global hotkey, the prototype's catch-up list, instant actions, measure everything; and the owner's note during testing that test runs must not take key focus or swallow their keys"
  - id: proto
    resource: prototypes/ux-doormat.html
    title: The interaction prototype; its list view is the behaviour implemented
  - id: stack
    resource: /decisions/stack.md
    title: Doormat is a Rust core with a native AppKit window on the Mac
  - id: ffi
    resource: /decisions/ffi-and-sync-loop.md
    title: The core's Swift package and its differences from the window's protocol
  - id: code
    resource: apps/mac/Sources/Doormat (DoormatPanel.swift, PanelController.swift, HotKey.swift, PanelContentView.swift, LaunchOptions.swift, StatusItemController.swift, List/), apps/mac/Sources/DoormatKit (MailCore.swift, CatchUpModel.swift, CoreWorker.swift, CoreEvents.swift), apps/mac/Sources/CoreBridge/CoreAdapter.swift
    title: The window's code and its doc comments
  - id: flow
    resource: apps/mac/test-flow.sh (with tools/proxy.py, tools/smtp.py and tools/server.py)
    title: The end-to-end check against the local Stalwart through the real core (rows for the board, search, files, writing and unsubscribe run on 2026-11-24)
  - id: bench
    resource: apps/mac/measure.sh and apps/mac/Sources/Doormat/Bench.swift (including --bench=parts), Measure.swift
    title: The in-app measurements and the script that runs them
  - id: tests
    resource: apps/mac/Tests/DoormatKitTests and apps/mac/Tests/CoreBridgeTests
    title: "`swift test` runs DoormatKitTests (the list, notification, board, search, composer, junk and panel models and their integration, against the fake core with a step-by-step worker and a hand-moved clock) and CoreBridgeTests (the adapter's mapping and error paths on a real throwaway store)"
  - id: review2
    resource: "Second review, 2026-11-24: P ignored the hold after a sync moved the selection, take-back entries were ordered by when the core finished, a refused take-back went back on top, and Return in the empty search field over the list opened the selected letter"
  - id: notify
    resource: /decisions/mac-notifications.md
    title: Banners, their buttons, withdrawal, the single letter and the login item
  - id: philz
    resource: https://philz.blog/nspanel-nonactivating-style-mask-flag
    title: The curious case of NSPanel's nonactivating style mask flag
  - id: multi
    resource: https://multi.app/blog/nailing-the-activation-behavior-of-a-spotlight-raycast-like-command-palette
    title: Nailing the activation behavior of a Spotlight / Raycast-like command palette
  - id: ghostty
    resource: https://github.com/ghostty-org/ghostty/discussions/14213
    title: "Ghostty #14213: no text input context in a non-activating panel while the app is not frontmost"
  - id: carbon
    resource: "MacOSX.sdk, HIToolbox.framework/Headers/CarbonEvents.h (RegisterEventHotKey, kEventHotKeyPressed), Xcode 27.2"
    title: The Carbon hot-key API as declared in the SDK
  - id: measured
    resource: "Measurements on 2026-11-23 on the owner's Apple M4, macOS 26.7.2, 60 Hz display, release build, while the owner was using the Mac: apps/mac/measure.sh on the fake core and with --store on a migrated copy of the owner's store (948 messages, its account pointed at a closed port, passwords from the development keychain), plus one 20-show burst with key focus"
  - id: measured2
    resource: "Measurements on 2026-11-24 on the owner's Apple M4, macOS 26, 60 Hz display, release test build (DoormatTest.app), while the owner was using the Mac: apps/mac/measure.sh --store on a copy of the owner's store (1,961 messages in 5 accounts, one JMAP and four Gmail, every account pointed at a closed port, passwords from the development keychain, migrated to schema 10 and reconverted with converter 4 beforehand), medians with p95"
  - id: typing
    resource: /decisions/text-input-in-panel.md
    title: The panel makes Doormat the active app only when the owner starts typing in a field
  - id: parts
    resource: "/decisions/board.md, /decisions/search-and-files.md, /decisions/sending.md, /decisions/junk-and-unsubscribe.md"
    title: The board, search and files, sending, and junk and unsubscribe
---

# The Mac window is a non-activating panel with a Carbon hotkey, an AppKit list driven by the model, and small SwiftUI parts

## The decision

| Part | Choice |
|---|---|
| App type | An agent (`LSUIElement`): no Dock icon, no menu bar. Activation policy `.prohibited` during launch, `.accessory` after, so launching never takes the active state from the front app[^multi] |
| Window | One `NSPanel` subclass, created at launch and kept; showing is positioning and ordering front, nothing is built or loaded at show time |
| Focus recipe | `.nonactivatingPanel` in the style mask **passed to init**, `canBecomeKey` true, shown with `makeKeyAndOrderFront` and never `NSApp.activate` to show it (the app activates only when the owner starts typing in a field, see [text input in the panel](/decisions/text-input-in-panel.md))[^typing]; `.titled` + `.fullSizeContentView` with the title bar hidden, for the system's corners, border and shadow; level `.statusBar`; all spaces, full-screen auxiliary, transient; `animationBehavior = .none`[^philz][^code] |
| Hiding | Esc (when no letter is open), the hotkey or the status item again, and `windowDidResignKey` (a click elsewhere, a link opening the browser), except when the new key window is the panel's own sheet, file panel or Quick Look (`KeyLoss`). Hiding closes letters the board or search opened and keeps queries, the open row and drafts. A status-item click within 0.3 s of a focus-loss hide does not reopen it. Hiding always leaves the single letter (after the window is off screen, so the list never shows behind it), and if Doormat is the active app (the system made it so for a banner click, or it activated for typing in a field), `NSApp.hide` gives the active state back to the app the owner was in |
| Single letter | A banner click opens the panel on that letter alone, once its row and text are read: the list's table with that one row open, caption "New mail", the prototype's `fromNotif` action bar. ⌫, ⇧⌫ and C act and finish it, Esc finishes it, and finishing hides the panel; Z takes the last action back and shows the list. If its mail is handled elsewhere meanwhile it finishes too. With the panel already open on the list, the click selects and opens the row there instead[^notify] |
| Keys | Return in the search field over the list, with nothing typed, opens nothing, as in the prototype (only results and the board open from the field); the arrows there still move the list. The panel's `sendEvent` offers every key-down to the list first; ⌘-shortcuts other than ⌘Z fall through to a hidden main menu, which is what makes ⌘C and ⌘A work in an agent app. Letters match by character on Latin layouts and by physical key otherwise, so j/k/i/z/c work on a Ukrainian layout; the key map (`KeyMap`) lives in DoormatKit, and while an input method composes in a field every key goes to the field. C copies the selected row's one-time code and puts a mat letter away with it (junk is only copied); the row shows the code, the open letter shows it large |
| Hotkey | Carbon `RegisterEventHotKey` on the application event target, default ⌃⌥M, read at launch from user defaults `HotKeyCode` (virtual key, 0-127) and `HotKeyModifiers` (Carbon mask of ⌘⇧⌥⌃, at least one) of `local.doormat`; any other value gives the default rather than stopping the launch[^carbon] |
| Status item | `NSStatusItem` titled "Mail 3 + 2 junk"; a sync problem adds a warning symbol and a tooltip. Its title follows the model 30 ms later, coalesced, off the key press's path. Right-click: Check for Mail Now, Open at Login (the login item's live state), Quit |
| List | A view-based `NSTableView` (inset style, native selection, reused cells laid out by hand) driven straight from the model: each change is applied as the smallest table change (select one, remove one, insert the letter row) in the same run-loop pass, through `withObservationTracking` and a run-loop block |
| Open letter | A row under the selected one holding a read-only TextKit 2 `NSTextView` (system selection and copy, links that open http, https and mailto only, text checking off). Opening an unseen mat letter marks it seen; junk is marked seen only by ⌫ |
| SwiftUI | The caption, the action bar, the toast and the empty state, each its own `NSHostingView` that reads only what it draws, laid out by an AppKit container with Auto Layout |
| Model | `CatchUpModel` in the `DoormatKit` library (no AppKit): rows, selection by message id, open row, counts, and the panel's shared toast (`Toaster`) and take-back stack of 10 (`TakeBack`), which every part of the panel pushes to, ordered by when the owner acted (a banner's button reserves its place when pressed, its entry pushed once the core answers) and a refused take-back put back in its own place; `PanelModel` routes keys between the list and the other parts. Every action changes the screen first, then queues the core call on one serial user-initiated queue; a reload reads rows and counts as one snapshot (`catchUpSnapshot`), and one read before a later local change is discarded and asked again. Take back reverses every action, including a junk rescue and a junk erase (the core's `junk` action), puts the row back with its seen state, and its core call runs only if the action it undoes went through; a refused take-back goes back on the stack, and a new action pushes the oldest entry out only once it has gone through |
| Selection moved by a sync | When a reload changes which letter is selected (the selected one was removed, or mail arrived in an empty list), every key that would change that letter does nothing for 400 ms and until the table has shown the new selection: ⌫, ⇧⌫, i, C on a mat letter, P, U, and Enter on an unseen letter (opening marks it seen); moving or clicking ends the wait at once. R, which changes nothing until the reply is sent under the letter, is not held. Search results hold Enter and ⌘O the same way after a refresh moved their selection. Every change is a deliberate look at that row[^review2] |
| Core boundary | The `MailCore` protocol (its own file; `MailAction` gained `junk`; `MailRow.code`, `row(id:)` and an arrivals callback on `start` serve notifications; the board, all junk, search pages, files with fetching and the cache, reply drafts, sender choices, the delayed outbox and unsubscribing mirror the FFI one to one, with `start`'s file and outbox callbacks). The real core is the default: `CoreBridge.CoreAdapter` over the UniFFI bindings, on `~/Library/Application Support/Doormat/doormat.db` (`DOORMAT_DB` overrides; `DOORMAT_KEYCHAIN` names a keychain file instead of the login keychain; `DOORMAT_SYNC_INTERVAL` the seconds between passes, 60 by default). The adapter gives the core the app's caches folder right after the store opens, before `start`: `~/Library/Caches/Doormat` for the owner's build, `~/Library/Caches/<bundle id>` for any other, `DOORMAT_CACHES` overriding; a folder the core refuses leaves its default (see [search and files](/decisions/search-and-files.md)). `--fake-core` runs the in-memory fake with invented mail, which can bring new mail on a timer through the arrivals callback[^ffi] |
| Core callbacks | `changed` and `state` arrive on the core's sync thread; `CoreEvents` hops to the main thread once per burst (a change already on its way absorbs the next; only the latest state is kept), and the reload keeps the selection on the same message. A change also drops the cached letters and reads the open one again, since a reconvert can change text and links |
| Quitting | The draft on screen is written to the core (see [sending](/decisions/sending.md)), then queued core calls get up to 1.5 s to reach the core, so an action shown as done is not lost; stopping the sync loop gets another 1.5 s on its own thread; then the app exits regardless (a stuck Keychain prompt or a store still opening never blocks quit) |
| Core errors | The adapter turns every error into a sentence (`CoreError`), and nothing traps. A list that cannot be read the first time is said in place of the list; once a list was shown, a failed read leaves it on screen and the caption says why. An action the core refuses comes back on screen (the list is read again), loses its take-back entry, and the toast says "Not done: …". A store that cannot be opened fails every call with the reason. A Rust panic aborts the process (the core is built with panic=abort) and cannot be caught |
| First run | With no account the core's sync state reads "No account yet"; the list then shows the `doormat account add` command, and the window picks the account up at the next pass (at most a minute) or at once when the panel is opened |
| Passes asked for | Each time the panel is shown, after `NSWorkspace.didWakeNotification`, and from Check for Mail Now, the model asks the core for a pass on its worker queue (`checkNow`); a pass also reconnects the core's push streams, which a wake on the same network may not otherwise trigger |
| Build | A SwiftPM package (`DoormatKit`, `CoreBridge`, the `Doormat` executable, two test targets) depending on the generated local package `Generated/DoormatCore`; `build-app.sh` runs `build-core.sh` first, then wraps the release executable into `build/Doormat.app` with an `Info.plist`, strips it and signs it ad hoc. `build-app.sh --test` makes `build/DoormatTest.app` (bundle `local.doormat.test`) instead, which never uses the system's notification centre or login item, the owner's hotkey or the default store; `measure.sh` and `test-flow.sh` run it. No Xcode project |

## Why

- **The init-time style mask.** AppKit sets the window server's
  "prevents activation" tag only when the panel is initialised with the
  non-activating bit; changing the mask later updates AppKit but not the
  server, and the panel then looks key but receives no keys.[^philz] With
  the recipe above, the panel took key focus while the front app kept both
  its frontmost place and the menu bar (checked in the app: front app
  unchanged, menu-bar owner unchanged). `NSApp.isActive` reads true
  meanwhile; that is AppKit's view of borrowed key focus, not an
  activation.[^measured][^ghostty]
- **Carbon for the hotkey.** It is the only system API that delivers one
  global key combination to a background app without the Accessibility or
  Input Monitoring permission, and it swallows the combination so the front
  app never also gets it. Its handler receives the event's own timestamp,
  so measurements include the window server's delivery.[^carbon]
- **AppKit for the list, after measuring SwiftUI.** With the list as a
  SwiftUI `LazyVStack`, a selection move cost 4-6 ms of main-thread CPU and
  opening a letter about 10 ms, the same with 14 rows as with 400.
  Profiling showed the cost was SwiftUI recomputing the whole panel's
  geometry (including asking the embedded views for `fittingSize`, which
  builds an Auto Layout engine) plus `ScrollViewReader.scrollTo` on every
  move, not the rows. Splitting SwiftUI into independently observing parts
  and driving the table from the model brought a move to 0.4 ms (14 rows)
  and 1.5 ms (400 rows), and an open to 3-4 ms.[^measured] A table also
  reuses cells, which is why the board and search results use the same kind
  of table.[^parts]
- **SwiftUI where it is cheap.** The caption, action bar, toast and empty
  state change rarely, and each redraws alone; they keep the contents in
  SwiftUI as the stack decision intends.[^stack]
- **TextKit 2 for the letter.** With TextKit 1, opening a letter taller
  than about the list's height made AppKit hold 55-60 MB of graphics memory
  ("owned unmapped (graphics)" in `vmmap`) for a second or two, then settle
  about 10 MB higher; hiding the text view or switching it to TextKit 2
  removed it, and scrolling, the scroller and responsive scrolling played
  no part. TextKit 2 costs about 5 ms more CPU per opened letter.[^measured]
- **The adapter in its own module.** Both modules name their types alike,
  so the adapter qualifies everything, and keeping it out of `DoormatKit`
  keeps the model's tests free of the 54 MB static library. It opens the
  store on first use, which is the model's first call on its worker queue,
  so opening and a schema migration never run on the main thread.[^code]
- **Model in its own library, core calls on one serial queue.** The list
  behaviour is the prototype's and is tested without a screen: the tests
  cover selection, put away and move on, take back restoring row and place
  (a rescue and a junk erase included), junk seen and rescue, reloads
  keeping the selection, a stale reload discarded, a refused action coming
  back without a take-back entry, a take-back never running after its
  action was refused, a refused take-back kept, a list read failing before
  and after it was shown, a burst of core callbacks becoming one
  main-thread hop, an open letter read again after a core change,
  every key that changes the selected letter held after a sync moved the
  selection, take-back in the order the owner acted, the hotkey
  preference checks, the bounded wait for queued calls, and the ten-action
  limit.[^tests][^proto]
  The serial queue guarantees an action reaches the core before any later
  reload reads the list.
- **SwiftPM, not an Xcode project.** Agents and scripts build it with
  `swift build`, `swift test` and one script; the generated core package
  joins with one `.package(path:)` line.[^ffi]

## Checked end to end against the local Stalwart

`test-flow.sh` runs the app on the real core with the development account
and checks the server through a second store between steps; all passed.[^flow]

| Behaviour | Result |
|---|---|
| The list shows the server's inbox | 25 rows and 5 unseen junk, the same as the server |
| Put away | Off the list in the same frame; gone from the server's inbox 3 s later |
| New mail, no key press | Already on screen when the flow looked, right after importing it into the inbox (the core's push), and 10 ms after `syncNow`; the selection stayed on the same letter. SMTP deliveries from the Docker bridge land in Junk on the dev server, so the flow imports its new mail over JMAP |
| Take back | Back in the same frame and in the server's inbox |
| New inbox mail announced, then "Put away" pressed on its banner (in-memory centre) | Banner with its button; the row off the list at once and off the server's inbox, the banner withdrawn, the panel hidden and the app inactive; Z brought it back on the server[^notify] |
| Rescue, take back; junk erase, take back | Each reached the server: inbox, Junk, Trash, Junk |
| Server unreachable (its port closed) | Caption "Offline"; keys meanwhile at 0.4 ms of CPU; recovered 30 ms after `syncNow` once it was back |
| An account added in the terminal while the app ran | Listed at the next timed pass, 7 s later |
| Pin, then take down (2026-11-24) | The pin off the mat at once, on the board, flagged and out of the inbox on the server; taken down: off the board, unflagged, in Archive on the server[^parts] |
| Search and files (2026-11-24) | A word found by its first letters, marked; a file found by half its name. The file fetched through Quick Look and saved with ⌘S had the server's bytes; the cached copy was in the run's caches folder, the saved copy quarantined[^parts] |
| Reply (2026-11-24) | From the address the mail was delivered to ("the address it was sent to"); reached the correspondent's account with `In-Reply-To` equal to the letter's `Message-ID`, and the letter was put away[^parts] |
| Send, then take back within 10 s (2026-11-24) | Nothing reached the recipient, no copy in Sent, the outbox entry "taken back, 0 attempts"[^parts] |
| New email from a name typed at the domain (2026-11-24) | Reached the recipient with that From[^parts] |
| Unsubscribe from junk with a trustworthy one-click link, then take back (2026-11-24) | Offered; erased at once and in Trash on the server; the request queued. Taken back within the delay: back in Junk, the entry "taken back, 0 attempts", still not sent past the delay. Checked only up to the queued request: the core sends one only to an HTTPS host on port 443 with a public address, which no local sink can be[^parts] |
| Activations (2026-11-24) | The flow acts through the panel's router, never by typing into a field; the app was never made active (0 activations)[^typing] |

## Measurements

Release build, Apple M4, 60 Hz display (one refresh is 16.7 ms), taken
while the owner was using the Mac. Inputs were injected into the app
(Carbon hot-key events into its own queue, key events handed to the panel,
search text set in its field), so the window server's delivery is not
included. `cpu` is main-thread CPU from the handler to the commit; `frame`
is the refresh after the first one following the commit, the latest the
change can reach the screen. "Real" is the release test build on the core
over a copy of the owner's store with 1,961 messages in 5 accounts (one
JMAP, four Gmail), measured on 2026-11-24; "fake" is the in-memory fake
core, measured on 2026-11-23.[^bench][^measured2][^measured]

| What | Real core, 1,961 messages | Fake core (14 / 400 rows) |
|---|---|---|
| Launch to first list applied | about 150 ms, median of 10 (141.5-166.5 ms after the first; the first after a build 196 ms; one outlier 257 ms) | 128 ms, median of 9 |
| Hotkey to panel, not key: cpu / window server reports visible (median, p95) | 0.58 ms / 30.4 ms, 38.2 ms | 1.5 ms / 22 ms, 32 ms |
| Hotkey to panel with key focus (20 shows): cpu / visible | — | 5.3 ms / 34 ms (p95 40 ms) |
| j/k cpu, median (p95) | 1.87 ms (5.06) | 1.0 / 1.2 ms (1.9 / 2.7) |
| ⌫ put away cpu, median (p95) | 1.41 ms (5.94) | 3.7 / 5.0 ms (25 / 13) |
| Z take back cpu, median | 2.39 ms | — |
| Enter open/close cpu, median (p95) | 4.83 ms (15.5) | 2.2 / 2.5 ms (5.8 / 8.1) |
| Key to the frame showing it, median | about 27 ms | 26-33 ms |
| Search, per keystroke, the core alone through the adapter (65 keystrokes over 9 typed words) | 0.84 ms (2.92), max 6.86 ms; Files mode 0.13 ms (0.98) | — |
| Search, per keystroke, main-thread work (the keystroke's pass plus the answer's) | 3.34 ms (11.84): keystroke 0.32 ms (8.72), answer 2.99 ms (4.77); keystroke to the frame showing it 27.6 ms (37.1) | — |
| Board: read by the core / shown by Tab, cpu and frame / back to the mat by Tab, cpu | 0.14 ms / 19.5 ms (22.1), 43 ms / 13.4 ms (14.9) | — |
| Composer opened: w (new mail) cpu and frame / R (reply under the letter) cpu | 13.2 ms (21.3), 38 ms / 15.6 ms (25.9) | — |
| Footprint: idle / panel shown / letter open / hidden again | 23.1 / 24.2 / 24.7 / 24.8 MB | 17.1 / 17.6 / 18.1 / 18.2 MB (with notifications) |
| Hidden 30 s with the sync loop running | 0.0% CPU, 1 idle wakeup, CPU time 0.27 s to 0.28 s | 0.0%, 2 wakeups (with notifications) |
| Bundle | 10.4 MiB (10,620 KiB on disk; executable 10,865,552 bytes) | same app |

About 45 ms of launch is AppKit before `applicationWillFinishLaunching`.
Opening a real letter costs more than a fake one because it is longer and
has links, drawn by TextKit 2. The list-only build of the window, before
the board, search, writing and unsubscribe, was an 8.1 MB bundle.[^measured]
Details of the search, board and composer numbers are in
[search and files](/decisions/search-and-files.md),
[the board](/decisions/board.md) and [sending](/decisions/sending.md).

## Budgets

| What | Budget | Holds on the 1,961-message store |
|---|---|---|
| Main-thread work per key press except opening a letter | median under 4 ms, p95 under 8.3 ms | yes for the list's keys and the search keystroke's median; **no** for showing the board by Tab (19.5 ms) and back (13.4 ms), opening the composer (13.2 ms for w, 15.6 ms for R) and the search keystroke's p95 (11.84 ms) |
| Search per keystroke in the core | 20 ms | yes, 0.84 ms (p95 2.92) |
| Opening a letter | median under 10 ms, p95 under 25 ms | yes |
| Key press to the frame showing it | two refreshes of the display | yes, except the board shown by Tab (43 ms) and new mail opened by w (38 ms) |
| Hotkey to panel on screen (window server) | under 50 ms at p95 | yes |
| Launch to ready, warm | 150 ms | at the budget, about 150 ms |
| Footprint, idle and with a letter open | 25 MB and 30 MB | yes, 23.1 MB and 24.7 MB |
| Hidden and idle, sync loop running | 0% CPU and no timer of the app's own | yes |
| Bundle with the core | 10 MB | **no**, 10.4 MiB |

## What this gives up, and what is open

- Two UI toolkits in one panel: the list's look is AppKit's and the parts
  around it SwiftUI's, kept consistent by using only system fonts and
  colours.
- Taking key focus costs about 5 ms of the app's time per show (the window
  server's focus hand-over and the key-state redraw), against 1-1.5 ms to
  show without it; showing is only instant-looking because nothing is built.
- TextKit 2 makes opening a letter several milliseconds dearer than
  TextKit 1, in exchange for not holding 60 MB of graphics memory.
- Typing into the panel's fields makes Doormat the active app, from the
  first typed key until the panel hides, because a non-activating panel
  has no text input context while its app is not frontmost; see
  [text input in the panel](/decisions/text-input-in-panel.md).[^ghostty][^typing]
- Showing the board, opening the composer and the bundle size are over
  their budgets on the owner's store.

[^brief]: Owner's brief for the Mac window, 2026-11-23
[^review2]: Second review, 2026-11-24
[^proto]: The interaction prototype; its list view is the behaviour implemented
[^stack]: Doormat is a Rust core with a native AppKit window on the Mac
[^ffi]: The core's Swift package and its differences from the window's protocol
[^code]: The window's code and its doc comments
[^bench]: The in-app measurements and the script that runs them
[^tests]: `swift test` runs DoormatKitTests and CoreBridgeTests
[^notify]: Banners, their buttons, withdrawal, the single letter and the login item
[^flow]: The end-to-end check against the local Stalwart through the real core
[^philz]: The curious case of NSPanel's nonactivating style mask flag
[^multi]: Nailing the activation behavior of a Spotlight / Raycast-like command palette
[^ghostty]: Ghostty #14213: no text input context in a non-activating panel while the app is not frontmost
[^carbon]: The Carbon hot-key API as declared in the SDK
[^measured]: Measurements on 2026-11-23 on the owner's Apple M4, macOS 26.7.2, 60 Hz display
[^measured2]: Measurements on 2026-11-24 on the owner's Apple M4, macOS 26, 60 Hz display, release test build, copy of the owner's store with 1,961 messages
[^typing]: The panel makes Doormat the active app only when the owner starts typing in a field
[^parts]: The board, search and files, sending, and junk and unsubscribe
