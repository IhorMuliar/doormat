---
type: Decision
title: New mail is announced with local UNUserNotificationCenter banners whose one button runs the list's own put-away in the background, one summary for more than three, withdrawn as soon as the mail stops waiting
description: Doormat announces each message the core reports as arrived with one local notification (sender, subject, first line, a one-time code first in the body) carrying exactly one button, "Copy & put away" when there is a code and "Put away" otherwise (two or more would hide under Options), run in the background as one atomic put-away-if-still-in-the-inbox that enters the take-back history; an arrivals call with more than three messages gets one summary that opens the list; arrivals are acknowledged only after the system accepted them, so none is lost and none is shown twice; responses act once and only for this store; every banner is withdrawn once its mail is put away, erased, junked, read or gone, here or elsewhere; a click opens the panel on that letter alone; the app opens at login through SMAppService.mainApp; all of it works for an ad-hoc-signed, non-notarized app, and test builds use a separate bundle identifier with an in-memory centre so no test ever prompts or posts.
tags: [mac, notifications, usernotifications, login-item, smappservice, ad-hoc-signing, decision]
status: stable
stale_after: "2027-11-23T00:00:00Z"
generated: { by: claude-code/opus-5-5, at: "2026-11-23T21:00:00+02:00" }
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
    title: 56 tests of banner content, repeat deliveries, acknowledgement, permission denied then granted, double and foreign responses, the batch rule, buttons, clicks, withdrawal, the single letter, C and permission, against the in-memory centre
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

# New mail is announced with local banners whose one button runs the list's own put-away

## The decision

| Part | Choice |
|---|---|
| Source of announcements | The core's `MailObserver.arrived(rows:)`: after a pass, inbox mail that is unseen, not acted on and at most 12 hours old, newest first, a whole pass in one call; an account's first sync reports its recent unread inbox mail as one batch (so it becomes a summary). The core delivers an arrival again after every pass until the app acknowledges it (`acknowledgeArrivals`). The app re-checks place and seen before announcing[^code] |
| At least once, exactly once | Arrivals are acknowledged only once the system has accepted their banner, or the summary they went into. While notifications are off or not yet allowed nothing is posted or acknowledged, so the mail is announced when permission comes (a pass is asked for then), as long as it is still eligible; a banner the system refuses is not acknowledged either. So a crash, a quit or a refusal loses nothing. Mail already in a banner or summary in this run is never posted again and never counted toward the batch threshold[^code][^tests] |
| One message | One banner: title the sender (the address when there is no name), subtitle the subject, body the first line of the preview. With a code the body starts `Code 482913 · `, so the code is readable without touching anything[^code][^proto] |
| Buttons | Exactly one per banner, so the main action is always one press: "Copy & put away" for mail with a code, "Put away" for any other. Nothing else goes on the banner; every other key is in the letter a click opens. The reason is the system's layout: two or more actions collapse under "Options" (see below)[^hover][^alerter]. No `.foreground` option. A button's title comes from its category, so each code has its own category (`mail.code:<code>`), registered (and read back, since registering is asynchronous) before the banner is added, and kept while a banner of it is on screen[^code][^setcat][^expo] |
| What a button does | One atomic call, `putAwayIfWaiting(id:)`: the core puts the message away only if it is in the inbox at that instant and returns the row as it was. Only then is the code copied (from that row), the row taken off the list, the take-back entry (Z) and toast made; nil means nothing was done, the clipboard is untouched and the banner just goes. Nothing comes forward and no focus changes[^code][^brief] |
| Responses | Each acts once: a second delivery of the same response, a second press, or a response to a banner already withdrawn does nothing. Every notification carries the store's identity (`storeId()`) in its user info; a response from another store is ignored and its banner removed, and leftover banners of another store (or with none) are withdrawn at launch. Responses are listened for only after the banners from before a restart are taken over, so the click that launched the app finds its banner[^code][^tests] |
| A batch | An arrivals call with more than `BannerRules.batchThreshold` (3) messages gets one summary, "7 new messages", from the first three senders "and N others". It has no buttons, because clearing several at once is rejected in the spec; a click opens the list[^spec][^code] |
| While the panel is open | Announced anyway, as the prototype's `notify()` does; clicking the banner then selects and opens the row in the list instead of the single letter. A row the capped list does not hold (past its length, or not read in yet) is shown as the single letter instead, so the keys never stay on the previously selected row[^proto] |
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
dropdown.[^alerter] So one press reaches the main action only when it is the
only action, which is why every banner carries exactly one: on hover for a
banner, at once on an alert. Not checked on a real screen yet.

## Measurements

Release test build, Apple M4, macOS 26.7.2, the owner using the Mac.[^measured]

| What | Result |
|---|---|
| Arrivals callback to the request handed to the centre (in-memory), one message | median 0.05-0.10 ms, p95 0.09-0.70 ms; the first after launch up to 57 ms |
| The same through the real core and the local Stalwart | 0.06-0.14 ms; 79 ms for a first sync's 14 recent unread mails as one summary, the announcer's start included |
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

- Putting away a code mail without copying, or erasing from a banner, takes
  a click into the letter first.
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

## Seen on the owner's screen (2026-11-23)

The first real banner, for a test message with a code: the code led the
text as designed, the single button appeared on hover without an "Options"
menu, and pressing it copied the code and put the message away on the
server without bringing the app forward. The banner cuts a button title off
at about twenty characters ("Copy 482913 and put a…"), so the title is
"Copy & put away" and the code is read from the banner's text. The app has
no icon yet, so the banner shows the system's placeholder.

Also confirmed by the owner on the same day, with three test messages: a
message without a code shows the single button "Put away"; a click on the
banner's body opens the panel on just that letter and it hides again after
acting; Z in the panel brings back a message a banner button put away; and
the notification permission survived a reinstall of a rebuilt, ad-hoc
signed bundle. Mail reached the store within one to three seconds of the
server receiving it, through the Caddy-fronted server. Not yet observed: a
banner withdrawn because the mail was handled on another device, and the
summary banner after sleep.
