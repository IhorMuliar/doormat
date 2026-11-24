---
type: Decision
title: Doormat is a Rust core with a native AppKit window on the Mac
description: Sync, storage and search live in one Rust core shared by every device and the relay; the Mac window is a native AppKit panel whose list, caption and action bar are AppKit, with small SwiftUI views for the toast and the empty state, not a GPU renderer of our own, because custom drawing gains no visible speed for this window and costs memory, text handling and the iPhone.
tags: [stack, rust, appkit, swiftui, sqlite, decision]
status: stable
generated: { by: claude-code/opus-5-5, at: "2026-11-24T20:00:00+02:00" }
sources:
  - id: options
    resource: /research/stack-options.md
    title: Technology options for Doormat measured against its requirements
  - id: topology
    resource: /research/sync-topology-and-push.md
    title: Real-time notifications need a server-side relay in every topology
  - id: spoolbench
    resource: https://joedesigns.com/spool/benchmarks
    title: Spool benchmarks (author's own)
  - id: spoolwhy
    resource: https://joedesigns.com/blog/why-i-built-spool
    title: Why I built Spool
  - id: rammenubar
    resource: https://medium.com/@simonsruggi/i-built-a-ram-monitor-for-the-mac-menu-bar-the-hard-part-was-making-it-not-use-ram-35f1cc966647
    title: Memory of an AppKit menu-bar panel app
  - id: guisurvey
    resource: https://blog.wybxc.cc/blog/rust-gui-survey-2026
    title: Rust GUI survey 2026
  - id: gpuiios
    resource: https://github.com/zed-industries/zed/issues/43206
    title: gpui iOS support issue
  - id: push
    resource: /decisions/push-and-arrivals.md
    title: Push and arrivals - how new mail reaches the app and is announced once
  - id: macwindow
    resource: /decisions/mac-window.md
    title: The Mac window - panel, hotkey and list structure, with measurements
  - id: owner
    resource: "Owner's instruction in the design session of 2026-11-23: decide between a Rust-drawn and a native Mac window, with arguments, without a bake-off"
---

# Doormat is a Rust core with a native AppKit window on the Mac

## The decision

| Part | Choice |
|---|---|
| Sync, storage, search, mail protocols | One Rust core, shared by the Mac app, the later iPhone app and the relay |
| Mac window | Native: AppKit owns the panel, the global hotkey, notifications and the list (an `NSTableView`); SwiftUI draws the small views around the list |
| Bridge between the two | UniFFI |
| Local store and search | SQLite with FTS5, one file |
| Topology | Each device syncs with the mail providers directly. The Mac holds its own push connections (JMAP EventSource for Stalwart, IMAP IDLE for Gmail), so it needs no server; a small relay on the owner's VPS is needed only to wake the iPhone |

The owner asked for this to be decided on arguments rather than by building
both windows.[^owner]

## Why the window is native and not drawn by our own renderer

1. **No visible speed to gain.** A 120 Hz display allows 8.3 ms per frame.
   The gpui mail client reports 0.085 ms per frame, far below what the eye
   can tell apart from any renderer that also fits the budget, and this
   window shows about ten rows of text.[^spoolwhy]
2. **Weight.** The same gpui client reports 144 MB; native panel apps report
   about 13 MB at launch and 27 to 35 MB in use. The spec asks for a very
   light client.[^spoolbench][^rammenubar]
3. **Text.** Selecting and copying text and typing a reply come with the
   system. gpui has no built-in text input, and a 2026 survey found
   input-method and accessibility gaps in it.[^guisurvey]
4. **The Mac-specific parts are native either way.** The panel, the hotkey
   and notification buttons are AppKit calls even from a Rust-drawn app, so
   a single language was never on offer.[^options]
5. **The iPhone.** gpui's iPhone support was closed as not planned; a native
   window per device over one core extends to the iPhone unchanged.[^gpuiios]

## Within native: the list is AppKit, not SwiftUI

The same catch-up list built in SwiftUI cost 4 to 6 ms of CPU per selection
move and about 10 ms per opened letter with 14 rows, because SwiftUI laid
the whole panel out again on every change; as an `NSTableView` driven from
the model a selection move costs 0.4 ms. The caption and the action bar,
which change with every switch of part, went the same way (about 10 ms per
Tab in SwiftUI); SwiftUI stays for the toast and the empty state.[^macwindow]

## What this gives up

One window codebase for Mac, Linux and Windows, and full control over every
drawn pixel. Linux and Windows are "maybe" and "later" in the spec, and the
window is the small part: the core carries over to any platform as it is.
Reversing this decision later replaces only the window.

## Why the rest

- Rust core: maintained libraries exist for every backend, it runs inside
  an iPhone notification extension in production elsewhere, and the Swift
  ecosystem lacks usable JMAP, IMAP and Graph libraries.[^options]
- SQLite with FTS5: one file, ranked search in about 15 ms over 250,000
  messages in a comparable client.[^options]
- No relay for the Mac: Gmail's own push needs Cloud Pub/Sub, which needs
  billing enabled on every Google project, so the Mac wakes on an IMAP IDLE
  connection instead.[^push]
- Direct sync with a relay: a full sync server means two-way reconciliation
  with each provider, mail credentials on the server, and a mirror of the
  university mailbox that its policy forbids.[^topology]

[^options]: Technology options for Doormat measured against its requirements
[^topology]: Real-time notifications need a server-side relay in every topology
[^spoolbench]: Spool benchmarks (author's own)
[^spoolwhy]: Why I built Spool
[^rammenubar]: Memory of an AppKit menu-bar panel app
[^guisurvey]: Rust GUI survey 2026
[^gpuiios]: gpui iOS support issue
[^push]: Push and arrivals - how new mail reaches the app and is announced once
[^macwindow]: The Mac window - panel, hotkey and list structure, with measurements
[^owner]: Owner's instruction in the design session of 2026-11-23
