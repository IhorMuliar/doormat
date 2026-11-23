---
type: Decision
title: New mail is announced with local UNUserNotificationCenter banners whose buttons run the list's own put-away in the background, one summary for more than three, withdrawn as soon as the mail stops waiting
description: Doormat announces each message the core reports as arrived with one local notification (sender, subject, first line, a one-time code first in the body) carrying "Put away" and, for a code, "Copy <code> and put away" first, run in the background through the same put-away as ⌫; an arrivals call with more than three messages gets one summary that opens the list; every banner is withdrawn once its mail is put away, erased, junked, read or gone, here or elsewhere; a click opens the panel on that letter alone; the app opens at login through SMAppService.mainApp; all of it works for an ad-hoc-signed, non-notarized app, and test builds use a separate bundle identifier with an in-memory centre so no test ever prompts or posts.
tags: [mac, notifications, usernotifications, login-item, smappservice, ad-hoc-signing, decision]
status: stable
stale_after: "2027-11-23T00:00:00Z"
generated: { by: claude-code/opus-5-5, at: "2026-11-23T19:30:00+02:00" }
sources:
  - id: brief
    resource: "Owner's brief for notifications, 2026-11-23: every email is handled at its notification at the computer; banners with Put away and Copy <code> and put away running in the background; a click opens the single letter; a summary for a batch; withdraw banners that no longer apply; start at login; ask permission at first launch; no prompt or banner on the owner's screen during testing"
  - id: spec
    resource: docs/spec.md
    title: Stated item 7, "How mail actually reaches the owner", design question 4, and Rejected (clearing the rest in one action)
  - id: proto
    resource: prototypes/ux-doormat.html
    title: The prototype's notify(), banner, fromNotif, done() and act('copy') behaviour
  - id: window
    resource: /decisions/mac-window.md
    title: The panel, its focus recipe and the list model
  - id: code
    resource: apps/mac/Sources/DoormatKit (Banners.swift, MailAnnouncer.swift, CatchUpModel.swift), apps/mac/Sources/Doormat (SystemBannerCenter.swift, LoginItem.swift, PanelController.swift, LaunchOptions.swift)
    title: The notification code and its doc comments
  - id: tests
    resource: apps/mac/Tests/DoormatKitTests/NotificationTests.swift
    title: 44 tests of banner content, the batch rule, buttons, clicks, withdrawal, the single letter, C and permission, against the in-memory centre
  - id: measured
    resource: "Measurements on 2026-11-23 on the owner's Apple M4, macOS 26.7.2, while the owner used the Mac: apps/mac/measure.sh --notify and test-flow.sh on the test build (bundle local.doormat.test, --fake-notifications), and a read-only probe bundle (local.doormat.probe) that read the notification settings and set and read back categories without asking permission or adding a request"
  - id: gomacos
    resource: https://github.com/go-macos/usernotifications
    title: "go-macos/usernotifications: the bundle, signature and Launch Services conditions, measured"
  - id: tic
    resource: https://github.com/kasvith/tic/blob/main/CLAUDE.md
    title: "Tic: ad-hoc bundle outside /Applications refused notification authorization"
  - id: hover
    resource: https://stackoverflow.com/questions/70897550/how-to-show-2-buttons-with-unnotification-macos
    title: "Since macOS 11 actions show on hover, two or more under an Options button"
  - id: alerter
    resource: https://github.com/vjeantet/alerter
    title: "alerter (26.x): one action is a button on an alert, more than one become a dropdown"
  - id: style
    resource: https://stackoverflow.com/questions/69782010/is-it-possible-to-set-default-alert-style-for-macos-unnotification
    title: "Apple engineer: apps cannot set alert style as default with UNUserNotificationCenter"
  - id: seeding
    resource: https://joshmorony.com/workflows/handoff-claude-code-tmux-status-indicator
    title: "NSUserNotificationAlertStyle seeds the style only on a bundle id's first registration"
  - id: handling
    resource: https://developer.apple.com/documentation/usernotifications/handling-notifications-and-notification-related-actions
    title: "Apple: an action button forwards the action without bringing the app to the foreground"
  - id: setcat
    resource: https://developer.apple.com/documentation/usernotifications/unusernotificationcenter/setnotificationcategories(_:)
    title: "Apple: setNotificationCategories replaces every category"
  - id: expo
    resource: https://github.com/expo/expo/pull/39306
    title: "expo #39306: setNotificationCategories is not synchronous"
  - id: lsuielement
    resource: https://github.com/777genius/agent-notifications/issues/82
    title: "agent-notifications #82: with LSUIElement, click callbacks did not arrive in one project's cold-launch helper"
  - id: settingsurl
    resource: https://github.com/sigo/macos-settings-urls
    title: "Settings URL schemes for macOS 26: Notifications > app is ...Notifications-Settings.extension?id=<bundle id>"
  - id: dully
    resource: https://dullylabs.com/notes/launch-at-login-ad-hoc-signed-macos-apps
    title: "Launch at login for ad-hoc-signed apps, tested on macOS 26.6.2 VMs"
  - id: tn3127
    resource: https://nosleeplab.com/notes/axisprocesstrusted-false-after-rebuild-ad-hoc-signing
    title: "An ad-hoc designated requirement is the build's cdhash (TN3127, quoted)"
---

# New mail is announced with local banners whose buttons run the list's own put-away

## The decision

| Part | Choice |
|---|---|
| Source of announcements | The core's `MailObserver.arrived(rows:)`: after a pass, inbox mail that is unseen, not acted on and at most 12 hours old, each message once ever, newest first, a whole batch in one call. The app re-checks place and seen before announcing[^code] |
| One message | One banner: title the sender (the address when there is no name), subtitle the subject, body the first line of the preview. With a code the body starts `Code 482913 · `, so the code is readable without touching anything[^code][^proto] |
| Buttons | "Put away"; with a code, "Copy 482913 and put away" first, then "Put away". No `.foreground` option. A button's title comes from its category, so each code has its own category (`mail.code:<code>`), registered (and read back, since registering is asynchronous) before the banner is added, and kept while a banner of it is on screen[^code][^setcat][^expo] |
| What a button does | The list model's put-away (the ⌫ path), after reading the message's state from the core: it acts only if the message is still on the mat, so a button never acts on mail handled elsewhere. It is on the take-back stack (Z), shows the toast, withdraws the banner, and changes no window and no focus[^code][^brief] |
| A batch | An arrivals call with more than `BannerRules.batchThreshold` (3) messages gets one summary, "7 new messages", from the first three senders "and N others". It has no buttons, because clearing several at once is rejected in the spec; a click opens the list[^spec][^code] |
| While the panel is open | Announced anyway, as the prototype's `notify()` does; clicking the banner then selects and opens the row in the list instead of the single letter[^proto] |
| Withdrawal | After every local action, every reload and every arrival, the model answers which of the messages behind banners still wait (inbox and unseen; listed rows at once, the rest read from the core on the worker queue). A letter's banner is removed when its message no longer waits (put away, erased, junked, read, gone, here or on another device); a summary when none of its messages wait. Banners left from before a restart are taken over from `deliveredNotifications`; a summary's id lists its messages for that reason[^code][^tests] |
| A click | The panel opens on that one letter (the prototype's `fromNotif`): its text, links, files, a large code, the keys ⌫ ⇧⌫ C Z Esc; after an action or Esc the panel hides and the next show is the list. If the message has left the mat since, the list opens with a toast saying where it went[^window][^proto] |
| C | Copies the selected or open row's code; a mat letter is put away with it ("Copied 482913 and put away."), junk only copied. The pasteboard entry is marked `org.nspasteboard.ConcealedType` and `TransientType`[^code] |
| Presentation | `willPresent` returns banner, list and sound. `Info.plist` sets `NSUserNotificationAlertStyle` to `alert`, which may or may not take (see below)[^style][^seeding] |
| Permission | Asked at the first launch. While denied, set to None, or refused, the panel's caption says "New mail is silent" with a Settings… link to `x-apple.systempreferences:com.apple.Notifications-Settings.extension?id=local.doormat`; the setting is read again at every panel show and before announcing[^settingsurl][^code] |
| Start at login | `SMAppService.mainApp`, registered once at the first launch from `/Applications` or `~/Applications`, remembered in the `LoginItemSetUp` default and never redone on its own; "Open at Login" in the status item's menu shows the live state[^dully] |
| Testing | Only bundle `local.doormat` without `--fake-notifications` and without a bench uses the system's centre and login item. The test build (`./build-app.sh --test`, bundle `local.doormat.test`) runs on `InMemoryBannerCenter` and an in-memory login item, the test hotkey and never the default store[^code] |

## What an ad-hoc-signed, non-notarized app can do

- **Local notifications work without a developer account.** They need an
  app bundle with an identifier (a bare executable crashes in
  `currentNotificationCenter`), a signature (ad hoc is enough; unsigned gets
  "Notifications are not allowed for this application") and Launch
  Services registration; a bundle under `/var/folders` was refused.[^gomacos]
  One project saw the refusal for an ad-hoc bundle outside `/Applications`
  and found it stuck to the bundle identifier.[^tic] On this machine the
  centre answered an ad-hoc LSUIElement probe bundle without crashing
  (status "not determined"); permission itself could not be tested.[^measured]
- **Before permission the system keeps no categories.** The probe set
  categories and read back none, with and without Launch Services
  registration, while the round trip took 0.15 ms. So the announcer
  registers its categories after permission is answered and again whenever
  it becomes allowed.[^measured]
- **Buttons run without the app coming forward**: the action is handed to
  the running app in the background.[^handling] In the app's own handling
  (in-memory centre, 20 button presses) the app never became active or
  frontmost and the panel never showed.[^measured] One project found click
  callbacks missing for an LSUIElement helper that was launched by the
  click; Doormat is running when banners are clicked, which that report
  does not cover.[^lsuielement]
- **Permission is kept per bundle identifier**, in `com.apple.ncprefs`,
  each entry with the app's path and a stored designated requirement. An
  ad-hoc requirement is the build's cdhash, so every build has a new one.[^tn3127]
  Whether the notification permission survives a rebuild at the same path
  is not established; privileges kept by TCC do not survive it.
- **Alert style cannot be set by the app** with `UNUserNotificationCenter`
  (an Apple engineer, 2021),[^style] although a 2026 report says
  `NSUserNotificationAlertStyle` seeds it on a bundle identifier's first
  registration.[^seeding] The owner chooses Banners or Alerts in System Settings.

## How buttons present on macOS 26

Since macOS 11 a banner shows its actions only on hover, and two or more
actions collapse under an "Options" button that must be clicked first.[^hover]
An alert shows a single action as a button next to Close, and several as a
dropdown.[^alerter] So one press reaches the main action only when there is
one action: "Put away" on a mail without a code is one press (on hover for a
banner, at once on an alert), while a code mail's two buttons need Options,
then the button. Not checked on a real screen yet.

## Measurements

Release test build, Apple M4, macOS 26.7.2, the owner using the Mac.[^measured]

| What | Result |
|---|---|
| Arrivals callback to the request handed to the centre (in-memory), one message | median 0.05-0.10 ms, p95 0.09-0.70 ms; the first after launch up to 57 ms |
| The same through the real core and the local Stalwart | 0.06-0.14 ms; 21 ms for three left pending at launch, start included |
| A banner button, main-thread CPU to the row off the list | median 0.17-0.28 ms, p95 under 1.2 ms |
| A banner button: app activated / frontmost / panel shown | 0 / 0 / 0 of 20 |
| Banner click to the single letter on screen (not key) | median 8.6-12 ms, p95 20-45 ms; Esc left it open 0 of 10 times |
| Hidden 30 s with the sync loop running | 0.0% CPU, 2 wakeups |
| Footprint idle / letter open (fake core) | 17.1 / 18.1 MB |

End to end on the local Stalwart (`test-flow.sh`): new inbox mail got its
banner with its button; the button's put-away removed the row at once,
reached the server and withdrew the banner with the panel hidden and the app
inactive; Z brought it back on the server. The dev server's spam filter puts
every SMTP delivery from the Docker bridge in Junk, which the core does not
announce, so the flow imports its new mail into the Inbox over JMAP.

## What this gives up, and what is open

- A code mail's main action is two clicks away on the system's UI.
- Each code costs a category; categories of banners still on screen are kept,
  the rest are dropped at the next registration.
- Nothing here has been seen on a real screen: the prompt, the banners, the
  buttons, a click activating the app, the login item, and permission across
  a rebuild are the owner's first-run checks.

[^brief]: Owner's brief for notifications, 2026-11-23
[^spec]: Stated item 7, "How mail actually reaches the owner", design question 4, and Rejected
[^proto]: The prototype's notify(), banner, fromNotif, done() and act('copy') behaviour
[^window]: The panel, its focus recipe and the list model
[^code]: The notification code and its doc comments
[^tests]: Tests of banner content, the batch rule, buttons, clicks, withdrawal, the single letter, C and permission
[^measured]: Measurements on 2026-11-23 on the owner's Apple M4, macOS 26.7.2
[^gomacos]: go-macos/usernotifications: the bundle, signature and Launch Services conditions
[^tic]: Tic: ad-hoc bundle outside /Applications refused notification authorization
[^hover]: Since macOS 11 actions show on hover, two or more under an Options button
[^alerter]: alerter (26.x): one action is a button on an alert, more than one become a dropdown
[^style]: Apple engineer: apps cannot set alert style as default with UNUserNotificationCenter
[^seeding]: NSUserNotificationAlertStyle seeds the style only on a bundle id's first registration
[^handling]: Apple: an action button forwards the action without bringing the app to the foreground
[^setcat]: Apple: setNotificationCategories replaces every category
[^expo]: expo #39306: setNotificationCategories is not synchronous
[^lsuielement]: agent-notifications #82: LSUIElement and click callbacks
[^settingsurl]: Settings URL schemes for macOS 26
[^dully]: Launch at login for ad-hoc-signed apps, tested on macOS 26.6.2 VMs
[^tn3127]: An ad-hoc designated requirement is the build's cdhash (TN3127, quoted)
