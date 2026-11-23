---
type: Finding
title: Technology options for Doormat measured against its requirements
description: A Rust core has maintained libraries for every mail backend and runs inside an iOS notification extension in production elsewhere, the Swift ecosystem lacks usable JMAP, IMAP and Graph libraries, cross-platform UI frameworks each fail the panel or notification-action requirement on macOS, and Rust-native UI has no production iOS support.
tags: [stack, rust, swift, tauri, gpui, notifications]
status: stable
generated: { by: claude-code/fable-5-2, at: "2026-11-23T11:30:00Z" }
stale_after: "2027-03-23T00:00:00Z"
sources:
  - id: jmapclient
    resource: https://github.com/stalwartlabs/jmap-client/commits
    title: stalwartlabs/jmap-client
  - id: mailparser
    resource: https://github.com/stalwartlabs/mail-parser/commits
    title: stalwartlabs/mail-parser
  - id: ioemail
    resource: https://github.com/pimalaya/io-email/commits
    title: Pimalaya io-email
  - id: graphrs
    resource: https://github.com/sreeise/graph-rs-sdk/commits
    title: graph-rs-sdk
  - id: elementnse
    resource: https://github.com/matrix-org/matrix-rust-sdk/issues/4801
    title: matrix-rust-sdk - memory of the client inside the iOS notification extension
  - id: elementstart
    resource: https://github.com/element-hq/element-x-android/issues/6501
    title: Element X Android startup profile
  - id: uniffi
    resource: https://crates.io/crates/uniffi
    title: UniFFI
  - id: fivetimes
    resource: https://dev.to/daniboybye/i-built-the-same-ios-android-app-five-times-to-measure-what-sharing-code-really-costs-4dkl
    title: The same app built five times to measure shared-code cost
  - id: appgroup
    resource: https://mjtsai.com/blog/2025/05/15/sqlite-databases-in-app-group-containers-dont
    title: SQLite databases in App Group containers
  - id: discord
    resource: https://infoq.com/news/2026/11/discord-rust-rewrite-gpui-zed
    title: InfoQ - Discord's Rust core with GPUI on desktop
  - id: spoolbench
    resource: https://joedesigns.com/spool/benchmarks
    title: Spool benchmarks (author's own)
  - id: gpuiios
    resource: https://github.com/zed-industries/zed/issues/43206
    title: gpui iOS support issue
  - id: guisurvey
    resource: https://blog.wybxc.cc/blog/rust-gui-survey-2026
    title: Rust GUI survey 2026
  - id: slint
    resource: https://slint.dev/blog/slint-1.19-released
    title: Slint 1.19
  - id: menubar
    resource: https://sumonos.rohi-lab.org/docs/research/2026-10-18-mac-gui-design/03-menubar-and-window-mechanics
    title: macOS menu-bar and window mechanics (third-party research page)
  - id: raycast
    resource: https://raycast.com/blog/a-technical-deep-dive-into-the-new-raycast
    title: Raycast - technical deep dive
  - id: applenotif
    resource: https://developer.apple.com/documentation/usernotifications/handling-notifications-and-notification-related-actions
    title: Apple - handling notification actions
  - id: swiftjmap
    resource: https://github.com/thunderbird/thunderbird-ios/issues/51
    title: Thunderbird for iOS - no suitable JMAP library
  - id: nioimap
    resource: https://github.com/apple/swift-nio-imap
    title: apple/swift-nio-imap
  - id: msgraphios
    resource: https://github.com/microsoftgraph/msgraph-sdk-ios
    title: Microsoft Graph iOS SDK (archived)
  - id: rammenubar
    resource: https://medium.com/@simonsruggi/i-built-a-ram-monitor-for-the-mac-menu-bar-the-hard-part-was-making-it-not-use-ram-35f1cc966647
    title: Memory of an AppKit menu-bar panel app
  - id: wolinski
    resource: https://wolinski.com/blog/tauri-vs-electron-ipc-memory.html
    title: Tauri versus Electron benchmark
  - id: taurinotif
    resource: https://v2.tauri.app/reference/javascript/notification
    title: Tauri notification reference
  - id: rnmacos
    resource: https://expo.dev/changelog/sdk-58
    title: Expo SDK 58 changelog
  - id: flutternotif
    resource: https://github.com/MaikuB/flutter_local_notifications/issues/2771
    title: flutter_local_notifications - macOS actions on the main isolate only
  - id: composetray
    resource: https://kotlinlang.org/docs/multiplatform/compose-desktop-tray.html
    title: Compose Multiplatform tray and notifications
  - id: applefree
    resource: https://developer.apple.com/help/account/basics/about-your-developer-account
    title: Apple developer account capabilities
  - id: research
    resource: "glim research by three sonnet subagents, 2026-11-23, reports reviewed in the main session; not independently re-fetched"
---

# Technology options for Doormat measured against its requirements

The requirements are in `docs/spec.md`: a panel window that shows and hides
instantly, notifications with action buttons, a process that keeps syncing
while hidden, a local full-text store shared by Mac and iPhone, very low
start time and memory, and JMAP, Gmail API and Microsoft Graph backends.

## A Rust core

- Stalwart, the owner's server vendor, maintains the Rust JMAP client and a
  mail parser with HTML-to-text.[^jmapclient][^mailparser]
- Pimalaya's io-email covers IMAP, JMAP, Gmail API and Microsoft Graph in one
  library; the standalone graph-rs-sdk has been quiet since August
  2025.[^ioemail][^graphrs]
- Element X runs its Rust SDK inside the iOS Notification Service Extension,
  where it cut the client from about 20 MiB to 6 MiB with low-memory SQLite
  settings.[^elementnse]
- Costs seen in production: UniFFI is pre-1.0; generated Swift does not meet
  Swift 6 strict concurrency; records are copied at every crossing; on
  Android the JNA layer cost Element X about 600 ms at
  startup.[^uniffi][^fivetimes][^elementstart]
- A SQLite file shared between an app and its extension can crash the process
  if it is suspended while holding a lock.[^appgroup]

## The Mac window

- SwiftUI's `MenuBarExtra` cannot be opened from a hotkey. The working recipe
  is an AppKit `NSStatusItem` plus a non-activating `NSPanel`; Raycast's first
  version was AppKit with almost no SwiftUI for the same
  reason.[^menubar][^raycast]
- An action button on a notification runs in the app without bringing it to
  the front.[^applenotif]
- AppKit panel apps report about 13 MB at launch and 27 to 35 MB in
  use.[^rammenubar]

## A fully Swift client

Swift has no usable open JMAP library (Thunderbird for iOS wrote its own and
moved full JMAP to 2027), Apple's IMAP library says it is not ready for
production, and Microsoft's Graph SDK for iOS is archived.[^swiftjmap][^nioimap][^msgraphios]

## Rust-native rendering

- gpui renders through its own GPU pipeline. The Spool mail client reports
  0.28 s from launch to a usable inbox and 144 MB at 50,000 messages (the
  author's own numbers); Discord is rebuilding on a Rust core with gpui on
  desktop and native views on mobile.[^spoolbench][^discord]
- gpui has no built-in text input and its iOS issue was closed as not
  planned; a 2026 survey found input-method and accessibility gaps in gpui,
  Iced and Xilem. Slint is the only Rust toolkit with documented iOS
  support.[^guisurvey][^gpuiios][^slint]
- The panel, the hotkey and notifications still need native macOS calls from
  Rust.[^research]

## Cross-platform UI frameworks

| Framework | Where it fails the requirements |
|---|---|
| Tauri 2 | Web view: 59.5 MiB idle, and WebKit drew no frame for up to 80 s in 4 of 50 launches of a hidden page; macOS shows two or more notification actions under an "Options" menu; no push on mobile without community plugins[^wolinski][^taurinotif][^research] |
| React Native | The macOS fork trails upstream and Expo SDK 58 does not support macOS; notification actions on macOS need a native Swift module[^rnmacos][^research] |
| Flutter | Notification actions on macOS run only on the main isolate; the iOS notification extension must be written in Swift[^flutternotif][^research] |
| Compose Multiplatform | Desktop runs on the JVM; desktop notifications have no actions; no documented panel or global hotkey[^composetray] |

## Apple account

Push notifications, notarization and TestFlight need the paid developer
programme; on a free account iOS builds expire after 7 days.[^applefree][^research]

[^jmapclient]: stalwartlabs/jmap-client
[^mailparser]: stalwartlabs/mail-parser
[^ioemail]: Pimalaya io-email
[^graphrs]: graph-rs-sdk
[^elementnse]: matrix-rust-sdk - memory of the client inside the iOS notification extension
[^elementstart]: Element X Android startup profile
[^uniffi]: UniFFI
[^fivetimes]: The same app built five times to measure shared-code cost
[^appgroup]: SQLite databases in App Group containers
[^discord]: InfoQ - Discord's Rust core with GPUI on desktop
[^spoolbench]: Spool benchmarks (author's own)
[^gpuiios]: gpui iOS support issue
[^guisurvey]: Rust GUI survey 2026
[^slint]: Slint 1.19
[^menubar]: macOS menu-bar and window mechanics (third-party research page)
[^raycast]: Raycast - technical deep dive
[^applenotif]: Apple - handling notification actions
[^swiftjmap]: Thunderbird for iOS - no suitable JMAP library
[^nioimap]: apple/swift-nio-imap
[^msgraphios]: Microsoft Graph iOS SDK (archived)
[^rammenubar]: Memory of an AppKit menu-bar panel app
[^wolinski]: Tauri versus Electron benchmark
[^taurinotif]: Tauri notification reference
[^rnmacos]: Expo SDK 58 changelog
[^flutternotif]: flutter_local_notifications - macOS actions on the main isolate only
[^composetray]: Compose Multiplatform tray and notifications
[^applefree]: Apple developer account capabilities
[^research]: glim research by three sonnet subagents, 2026-11-23
