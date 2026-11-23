---
type: Decision
title: The Mac window is a non-activating panel with a Carbon hotkey, an AppKit list driven by the model, and small SwiftUI parts
description: Doormat's window is one NSPanel created at launch with .nonactivatingPanel in its init style mask and shown with makeKeyAndOrderFront without activating the app, toggled by a Carbon RegisterEventHotKey shortcut (default ⌃⌥M, no permission needed) and an NSStatusItem; the list is a view-based NSTableView driven straight from an @Observable model, with the caption, action bar, toast and empty state as separate small SwiftUI hosting views, because the same list in SwiftUI cost 4-6 ms of CPU per selection move and 10 ms per opened letter against 0.4-1.5 ms and 3-4 ms now; it is built by SwiftPM plus a script into an ad-hoc-signed 560 KB app.
tags: [mac, appkit, swiftui, nspanel, hotkey, carbon, nstableview, swiftpm, measurement, decision]
status: stable
generated: { by: claude-code/opus-5-5, at: "2026-11-23T15:10:00Z" }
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
    resource: apps/mac/Sources/Doormat (DoormatPanel.swift, PanelController.swift, HotKey.swift, PanelContentView.swift, List/), apps/mac/Sources/DoormatKit (MailCore.swift, CatchUpModel.swift, CoreWorker.swift)
    title: The window's code and its doc comments
  - id: bench
    resource: apps/mac/measure.sh and apps/mac/Sources/Doormat/Bench.swift, Measure.swift
    title: The in-app measurements and the script that runs them
  - id: tests
    resource: apps/mac/Tests/DoormatKitTests/CatchUpModelTests.swift
    title: List model tests (27, against the fake core with a step-by-step worker)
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
    resource: "Measurements on 2026-11-23 on the owner's Apple M4, macOS 26.7.2, 60 Hz display, release build, fake core, while the owner was using the Mac; apps/mac/measure.sh plus one 20-show burst with key focus"
---

# The Mac window is a non-activating panel with a Carbon hotkey, an AppKit list driven by the model, and small SwiftUI parts

## The decision

| Part | Choice |
|---|---|
| App type | An agent (`LSUIElement`): no Dock icon, no menu bar. Activation policy `.prohibited` during launch, `.accessory` after, so launching never takes the active state from the front app[^multi] |
| Window | One `NSPanel` subclass, created at launch and kept; showing is positioning and ordering front, nothing is built or loaded at show time |
| Focus recipe | `.nonactivatingPanel` in the style mask **passed to init**, `canBecomeKey` true, shown with `makeKeyAndOrderFront` and never `NSApp.activate`; `.titled` + `.fullSizeContentView` with the title bar hidden, for the system's corners, border and shadow; level `.statusBar`; all spaces, full-screen auxiliary, transient; `animationBehavior = .none`[^philz][^code] |
| Hiding | Esc (when no letter is open), the hotkey or the status item again, and `windowDidResignKey` (a click elsewhere, a link opening the browser). A status-item click within 0.3 s of a focus-loss hide does not reopen it |
| Keys | The panel's `sendEvent` offers every key-down to the list first; ⌘-shortcuts other than ⌘Z fall through to a hidden main menu, which is what makes ⌘C and ⌘A work in an agent app. Letters match by character on Latin layouts and by physical key otherwise, so j/k/i/z work on a Ukrainian layout |
| Hotkey | Carbon `RegisterEventHotKey` on the application event target, default ⌃⌥M, read at launch from user defaults `HotKeyCode` (virtual key) and `HotKeyModifiers` (Carbon mask) of `local.doormat`[^carbon] |
| Status item | `NSStatusItem` titled "Mail 3 + 2 junk"; a sync problem adds a warning symbol and a tooltip. Its title follows the model 30 ms later, coalesced, off the key press's path. Right-click: Check for Mail Now, Quit |
| List | A view-based `NSTableView` (inset style, native selection, reused cells laid out by hand) driven straight from the model: each change is applied as the smallest table change (select one, remove one, insert the letter row) in the same run-loop pass, through `withObservationTracking` and a run-loop block |
| Open letter | A row under the selected one holding a read-only `NSTextView` (system selection and copy, links that open http, https and mailto only, text checking off), measured once on the text system that draws it |
| SwiftUI | The caption, the action bar, the toast and the empty state, each its own `NSHostingView` that reads only what it draws, laid out by an AppKit container with Auto Layout |
| Model | `CatchUpModel` in the `DoormatKit` library (no AppKit): rows, selection by message id, open row, take-back stack of 10, toast, counts. Every action changes the screen first, then queues the core call on one serial user-initiated queue; a reload read before a later local change is discarded and asked again |
| Core boundary | The `MailCore` protocol (verbatim, in its own file), an in-memory `FakeMailCore` with invented mail selected by `--fake-core` or `DOORMAT_CORE=fake`, and `NoCore`, which says so, for a launch without either |
| Build | A SwiftPM package (`DoormatKit` library, `Doormat` executable, tests) and `build-app.sh`, which wraps the release executable into `build/Doormat.app` with an `Info.plist`, strips it and signs it ad hoc. No Xcode project |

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
- **Model in its own library, core calls on one serial queue.** The list
  behaviour is the prototype's and is tested without a screen: 27 tests
  cover selection, put away and move on, take back restoring row and place,
  junk seen and rescue, reloads keeping the selection, a stale reload
  discarded, a refused action, and the ten-action limit.[^tests][^proto]
  The serial queue guarantees an action reaches the core before any later
  reload reads the list.
- **SwiftPM, not an Xcode project.** Agents and scripts build it with
  `swift build`, `swift test` and one script; the generated core package
  joins with one `.package(path:)` line.[^ffi]

## Measurements

Release build, fake core, Apple M4, 60 Hz display (one refresh is 16.7 ms),
taken while the owner was using the Mac. Inputs were injected into the app
(Carbon hot-key events into its own queue, key events handed to the panel),
so the window server's delivery is not included. `cpu` is main-thread CPU
from the handler to the commit; `frame` is the refresh after the first one
following the commit, the latest the change can reach the screen.[^bench][^measured]

| What | Median | p95 | Max |
|---|---|---|---|
| Hotkey to panel, not key (100 shows): handled / cpu / frame / window server reports visible | 1.0 / 1.1 / 27.7 / 21.9 ms | 2.3 / 2.1 / 34.1 / 29.0 ms | 24.8 / 22.3 / 61.0 / 49.2 ms |
| Hotkey to panel with key focus (20 shows, one burst): handled / cpu / frame / visible | 6.6 / 5.6 / 33.9 / 41.4 ms | 17.9 / 6.9 / 45.2 / 54.9 ms | 44.7 / 25.2 / 82.2 / 74.3 ms |
| j/k, 14 rows / 400 rows: cpu | 0.44 / 1.47 ms | 1.6 / 2.5 ms | 3.4 / 3.8 ms |
| ⌫ put away, 14 / 400 rows: cpu | 1.8 / 6.4 ms | 23.1 / 13.1 ms | 23.1 / 24.4 ms |
| ⌫ put away, 400 rows: frame without the row | 29.0 ms | 38.4 ms | 56.3 ms |
| Enter open/close, 14 / 400 rows: cpu | 3.3 / 4.4 ms | 8.1 / 8.8 ms | 25.2 / 25.8 ms |
| Z take back, 14 / 400 rows: cpu | 5.9 / 4.7 ms | 16.7 / 5.9 ms | 16.7 / 5.9 ms |
| Launch to first list applied (10 launches after the first) | 128 ms | 131 ms | 131 ms |

About 45 ms of launch is AppKit before `applicationWillFinishLaunching`, and
about 25 ms the first text drawn; the first launch after a new build takes
390-700 ms while the system scans the new binary. Memory (physical
footprint, Activity Monitor's figure): 17.1 MB idle after launch, 17.4 MB
with the panel shown, 18.1 MB after opening a letter and hiding; resident
size 84-92 MB, most of it shared system frameworks. Hidden and idle for 30 s:
0.0% CPU, no CPU time added, about 0.3 wakeups per second from system
threads; the app itself has no timer (the measuring display link exists
only while a measured panel is shown). Bundle 560 KB.

## Proposed budgets

| What | Budget |
|---|---|
| Main-thread work per key press (event to commit), up to 400 rows | median under 8.3 ms (one 120 Hz frame), every press under 16.7 ms except the first after launch |
| Key press to the frame showing it | two refreshes of the display |
| Hotkey to panel on screen (window server) | under 50 ms at p95 |
| Launch to ready, warm | 150 ms |
| Memory, idle, physical footprint | 25 MB without the core; the core's own measured footprint on top |
| Hidden and idle | 0% CPU and no timer of the app's own |
| Bundle without the core | 1 MB |

## What this gives up, and what is open

- Two UI toolkits in one panel: the list's look is AppKit's and the parts
  around it SwiftUI's, kept consistent by using only system fonts and
  colours.
- Taking key focus costs 5-6 ms of the app's time per show (the window
  server's focus hand-over and the key-state redraw), against 1 ms to show
  without it; showing is only instant-looking because nothing is built.
- When search arrives, typing into a field in this panel may need
  `NSApp.activate` while the field is focused: a non-activating panel that
  is key while its app is not frontmost has no text input context, so
  input methods (and so Ukrainian or other non-Latin input) can fail.[^ghostty]
- A rescued junk letter and an erased junk letter cannot be taken back:
  the core's actions return mail only to the inbox.

[^brief]: Owner's brief for the Mac window, 2026-11-23
[^proto]: The interaction prototype; its list view is the behaviour implemented
[^stack]: Doormat is a Rust core with a native AppKit window on the Mac
[^ffi]: The core's Swift package and its differences from the window's protocol
[^code]: The window's code and its doc comments
[^bench]: The in-app measurements and the script that runs them
[^tests]: List model tests (27, against the fake core with a step-by-step worker)
[^philz]: The curious case of NSPanel's nonactivating style mask flag
[^multi]: Nailing the activation behavior of a Spotlight / Raycast-like command palette
[^ghostty]: Ghostty #14213: no text input context in a non-activating panel while the app is not frontmost
[^carbon]: The Carbon hot-key API as declared in the SDK
[^measured]: Measurements on 2026-11-23 on the owner's Apple M4, macOS 26.7.2, 60 Hz display
