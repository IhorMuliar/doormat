---
type: Decision
title: The Mac window is a non-activating panel with a Carbon hotkey, an AppKit list driven by the model, and small SwiftUI parts, on the real core through an adapter
description: Doormat's window is one NSPanel created at launch with .nonactivatingPanel in its init style mask and shown with makeKeyAndOrderFront without activating the app, toggled by a Carbon RegisterEventHotKey shortcut (default ⌃⌥M, no permission needed) and an NSStatusItem; the list is a view-based NSTableView driven straight from an @Observable model, with the caption, action bar, toast and empty state as separate small SwiftUI hosting views, because the same list in SwiftUI cost 4-6 ms of CPU per selection move and 10 ms per opened letter; the open letter is a TextKit 2 NSTextView, because TextKit 1 held about 60 MB of graphics memory after opening a tall letter; the Rust core is reached through a CoreBridge adapter that opens the store on the worker queue and turns every error into a sentence, a notification opens the same panel on one letter alone, which hides again after its action; on a real 948-message store the app launches in about 120 ms, idles at 19 MB and 0% CPU with the sync loop running, and is an 8.1 MB ad-hoc-signed bundle.
tags: [mac, appkit, swiftui, nspanel, hotkey, carbon, nstableview, swiftpm, measurement, decision]
status: stable
generated: { by: claude-code/opus-5-5, at: "2026-11-24T13:30:00Z" }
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
    resource: apps/mac/test-flow.sh (with tools/proxy.py and tools/smtp.py)
    title: The end-to-end check against the local Stalwart through the real core
  - id: bench
    resource: apps/mac/measure.sh and apps/mac/Sources/Doormat/Bench.swift, Measure.swift
    title: The in-app measurements and the script that runs them
  - id: tests
    resource: apps/mac/Tests/DoormatKitTests/CatchUpModelTests.swift and apps/mac/Tests/CoreBridgeTests/CoreAdapterTests.swift
    title: List model tests (93 with the notification tests, against the fake core with a step-by-step worker and a hand-moved clock) and adapter tests (13, mapping and error paths on a real throwaway store)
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
---

# The Mac window is a non-activating panel with a Carbon hotkey, an AppKit list driven by the model, and small SwiftUI parts

## The decision

| Part | Choice |
|---|---|
| App type | An agent (`LSUIElement`): no Dock icon, no menu bar. Activation policy `.prohibited` during launch, `.accessory` after, so launching never takes the active state from the front app[^multi] |
| Window | One `NSPanel` subclass, created at launch and kept; showing is positioning and ordering front, nothing is built or loaded at show time |
| Focus recipe | `.nonactivatingPanel` in the style mask **passed to init**, `canBecomeKey` true, shown with `makeKeyAndOrderFront` and never `NSApp.activate`; `.titled` + `.fullSizeContentView` with the title bar hidden, for the system's corners, border and shadow; level `.statusBar`; all spaces, full-screen auxiliary, transient; `animationBehavior = .none`[^philz][^code] |
| Hiding | Esc (when no letter is open), the hotkey or the status item again, and `windowDidResignKey` (a click elsewhere, a link opening the browser). A status-item click within 0.3 s of a focus-loss hide does not reopen it. Hiding always leaves the single letter (after the window is off screen, so the list never shows behind it), and if the system had made Doormat the active app for a banner click, `NSApp.hide` gives the active state back to the app the owner was in |
| Single letter | A banner click opens the panel on that letter alone, once its row and text are read: the list's table with that one row open, caption "New mail", the prototype's `fromNotif` action bar. ⌫, ⇧⌫ and C act and finish it, Esc finishes it, and finishing hides the panel; Z takes the last action back and shows the list. If its mail is handled elsewhere meanwhile it finishes too. With the panel already open on the list, the click selects and opens the row there instead[^notify] |
| Keys | The panel's `sendEvent` offers every key-down to the list first; ⌘-shortcuts other than ⌘Z fall through to a hidden main menu, which is what makes ⌘C and ⌘A work in an agent app. Letters match by character on Latin layouts and by physical key otherwise, so j/k/i/z/c work on a Ukrainian layout. C copies the selected row's one-time code and puts a mat letter away with it (junk is only copied); the row shows the code, the open letter shows it large |
| Hotkey | Carbon `RegisterEventHotKey` on the application event target, default ⌃⌥M, read at launch from user defaults `HotKeyCode` (virtual key, 0-127) and `HotKeyModifiers` (Carbon mask of ⌘⇧⌥⌃, at least one) of `local.doormat`; any other value gives the default rather than stopping the launch[^carbon] |
| Status item | `NSStatusItem` titled "Mail 3 + 2 junk"; a sync problem adds a warning symbol and a tooltip. Its title follows the model 30 ms later, coalesced, off the key press's path. Right-click: Check for Mail Now, Open at Login (the login item's live state), Quit |
| List | A view-based `NSTableView` (inset style, native selection, reused cells laid out by hand) driven straight from the model: each change is applied as the smallest table change (select one, remove one, insert the letter row) in the same run-loop pass, through `withObservationTracking` and a run-loop block |
| Open letter | A row under the selected one holding a read-only TextKit 2 `NSTextView` (system selection and copy, links that open http, https and mailto only, text checking off). Opening an unseen mat letter marks it seen; junk is marked seen only by ⌫ |
| SwiftUI | The caption, the action bar, the toast and the empty state, each its own `NSHostingView` that reads only what it draws, laid out by an AppKit container with Auto Layout |
| Model | `CatchUpModel` in the `DoormatKit` library (no AppKit): rows, selection by message id, open row, counts, and the panel's shared toast (`Toaster`) and take-back stack of 10 (`TakeBack`), which every part of the panel pushes to; `PanelModel` routes keys between the list and the other parts. Every action changes the screen first, then queues the core call on one serial user-initiated queue; a reload reads rows and counts as one snapshot (`catchUpSnapshot`), and one read before a later local change is discarded and asked again. Take back reverses every action, including a junk rescue and a junk erase (the core's `junk` action), puts the row back with its seen state, and its core call runs only if the action it undoes went through; a refused take-back goes back on the stack, and a new action pushes the oldest entry out only once it has gone through |
| Selection moved by a sync | When a reload changes which letter is selected (the selected one was removed, or mail arrived in an empty list), ⌫, ⇧⌫ and i do nothing for 400 ms and until the table has shown the new selection; moving or clicking ends the wait at once. Every delete is a deliberate look at that row |
| Core boundary | The `MailCore` protocol (its own file; `MailAction` gained `junk`; `MailRow.code`, `row(id:)` and an arrivals callback on `start` serve notifications). The real core is the default: `CoreBridge.CoreAdapter` over the UniFFI bindings, on `~/Library/Application Support/Doormat/doormat.db` (`DOORMAT_DB` overrides; `DOORMAT_KEYCHAIN` names a keychain file instead of the login keychain; `DOORMAT_SYNC_INTERVAL` the seconds between passes, 60 by default). `--fake-core` runs the in-memory fake with invented mail, which can bring new mail on a timer through the arrivals callback[^ffi] |
| Core callbacks | `changed` and `state` arrive on the core's sync thread; `CoreEvents` hops to the main thread once per burst (a change already on its way absorbs the next; only the latest state is kept), and the reload keeps the selection on the same message. A change also drops the cached letters and reads the open one again, since a reconvert can change text and links |
| Quitting | Queued core calls get up to 1.5 s to reach the core, so an action shown as done is not lost; stopping the sync loop gets another 1.5 s on its own thread; then the app exits regardless (a stuck Keychain prompt or a store still opening never blocks quit) |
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
  reuses cells, which is what search results in the hundreds will need.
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
  destructive keys held after a sync moved the selection, the hotkey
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

## Measurements

Release build, Apple M4, 60 Hz display (one refresh is 16.7 ms), taken
while the owner was using the Mac. Inputs were injected into the app
(Carbon hot-key events into its own queue, key events handed to the panel),
so the window server's delivery is not included. `cpu` is main-thread CPU
from the handler to the commit; `frame` is the refresh after the first one
following the commit, the latest the change can reach the screen. "Real"
is the core on a copy of the owner's store: 948 messages, 1 on the mat and
34 unseen junk.[^bench][^measured]

| What | Real core | Fake core (14 / 400 rows) |
|---|---|---|
| Launch to first list applied, median of 9 | 119 ms | 128 ms |
| Hotkey to panel, not key: cpu / window server reports visible (median, p95) | 0.9 ms / 21 ms, 30 ms | 1.5 ms / 22 ms, 32 ms |
| Hotkey to panel with key focus (20 shows): cpu / visible | — | 5.3 ms / 34 ms (p95 40 ms) |
| j/k cpu, median (p95) | 0.9-1.1 ms (1.8) | 1.0 / 1.2 ms (1.9 / 2.7) |
| ⌫ put away cpu, median (p95) | 2.2 ms (6.7) | 3.7 / 5.0 ms (25 / 13) |
| Enter open/close cpu, median (p95) | 7-9 ms (24) | 2.2 / 2.5 ms (5.8 / 8.1) |
| Key to the frame showing it, median | 25-32 ms | 26-33 ms |
| Footprint: idle / panel shown / letter open / hidden again | 18.7 / 19.2 / 20.3 / 19.9 MB | 17.1 / 17.6 / 18.1 / 18.2 MB (with notifications) |
| Hidden 30 s with the sync loop running | 0.0% CPU, no CPU time added, 0 wakeups | 0.0%, 2 wakeups (with notifications) |
| Bundle | 8.1 MB (the core with push linked in) | same app |

About 45 ms of launch is AppKit before `applicationWillFinishLaunching`;
the first launch after a new build takes 390-700 ms while the system scans
the new binary. Opening a real letter costs more than a fake one because it
is longer and has links, drawn by TextKit 2.

## Budgets

| What | Budget | Holds today |
|---|---|---|
| Main-thread work per key press except opening a letter | median under 4 ms, p95 under 8.3 ms | yes on the real store |
| Opening a letter | median under 10 ms, p95 under 25 ms | yes, narrowly |
| Key press to the frame showing it | two refreshes of the display | yes |
| Hotkey to panel on screen (window server) | under 50 ms at p95 | yes |
| Launch to ready, warm | 150 ms | yes |
| Footprint, idle and with a letter open | 25 MB and 30 MB | yes |
| Hidden and idle, sync loop running | 0% CPU and no timer of the app's own | yes |
| Bundle with the core | 10 MB | yes |

## What this gives up, and what is open

- Two UI toolkits in one panel: the list's look is AppKit's and the parts
  around it SwiftUI's, kept consistent by using only system fonts and
  colours.
- Taking key focus costs about 5 ms of the app's time per show (the window
  server's focus hand-over and the key-state redraw), against 1-1.5 ms to
  show without it; showing is only instant-looking because nothing is built.
- TextKit 2 makes opening a letter several milliseconds dearer than
  TextKit 1, in exchange for not holding 60 MB of graphics memory.
- When search arrives, typing into a field in this panel may need
  `NSApp.activate` while the field is focused: a non-activating panel that
  is key while its app is not frontmost has no text input context, so
  input methods (and so Ukrainian or other non-Latin input) can fail.[^ghostty]

[^brief]: Owner's brief for the Mac window, 2026-11-23
[^proto]: The interaction prototype; its list view is the behaviour implemented
[^stack]: Doormat is a Rust core with a native AppKit window on the Mac
[^ffi]: The core's Swift package and its differences from the window's protocol
[^code]: The window's code and its doc comments
[^bench]: The in-app measurements and the script that runs them
[^tests]: List model tests and adapter tests
[^notify]: Banners, their buttons, withdrawal, the single letter and the login item
[^flow]: The end-to-end check against the local Stalwart through the real core
[^philz]: The curious case of NSPanel's nonactivating style mask flag
[^multi]: Nailing the activation behavior of a Spotlight / Raycast-like command palette
[^ghostty]: Ghostty #14213: no text input context in a non-activating panel while the app is not frontmost
[^carbon]: The Carbon hot-key API as declared in the SDK
[^measured]: Measurements on 2026-11-23 on the owner's Apple M4, macOS 26.7.2, 60 Hz display
