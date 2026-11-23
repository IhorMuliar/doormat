---
type: Reference
title: Prior art for a personal mail client - triage, spam, notifications, codes and reference projects
description: Where existing mail clients put kept-for-later mail and how each pattern fails, what exists for visible spam, notification actions and one-time codes, which open projects are worth reading, and what solo builders say about order of work.
tags: [mail, client, ux, prior-art, notifications, spam]
status: stable
generated: { by: claude-code/fable-5-2, at: "2026-11-22T21:40:00Z" }
stale_after: "2027-05-22T00:00:00Z"
sources:
  - id: heyaside
    resource: https://hey.com/features/set-aside
    title: HEY - Set Aside
  - id: sparkaside
    resource: https://sparkmailapp.com/help/manage-your-inbox/set-aside-vs-pin-vs-snooze
    title: Spark - Set Aside vs Pin vs Snooze
  - id: swstars
    resource: https://shortwave.com/blog/todos-and-stars
    title: Shortwave - todos and stars
  - id: fmpin
    resource: https://fastmail.com/features/pin
    title: Fastmail - pin
  - id: stale
    resource: https://mariepoulin.kit.com/posts/digital-spring-cleaning
    title: User report of hundreds of set-aside and old pinned mail in Spark
  - id: heyreply
    resource: https://www.reddit.com/r/HeyEmail/comments/1kxlytc/how_do_you_use_reply_later_vs_bubble_up_now/
    title: r/HeyEmail - Reply Later versus Bubble Up
  - id: blackhole
    resource: https://news.ycombinator.com/item?id=23676521
    title: Hacker News - tabs as a black hole
  - id: sparkgate
    resource: https://sparkmailapp.com/help/manage-your-inbox/how-spam-is-handled-in-spark
    title: Spark - how spam is handled
  - id: heyscreener
    resource: https://hey.com/features/the-screener
    title: HEY - the Screener
  - id: applenotif
    resource: https://developer.apple.com/documentation/usernotifications/declaring-your-actionable-notification-types
    title: Apple - declaring actionable notification types
  - id: applemailnotif
    resource: https://support.apple.com/guide/mail/manage-notifications-mlhlc8ab2bf1/mac
    title: Apple Mail - manage notifications
  - id: canarypush
    resource: https://canarymail.io/help/why-does-canary-mail-offer-push-notifications
    title: Canary Mail - why a push server
  - id: rfc8620
    resource: https://jmap.io/spec/rfc8620
    title: RFC 8620 JMAP core (push)
  - id: gmailcode
    resource: https://9to5google.com/2026/09/19/gmail-copy-code
    title: 9to5Google - Gmail copy code
  - id: otpfail
    resource: https://zephbox.com/blog/why-otp-regex-keeps-breaking
    title: Why OTP regex keeps breaking
  - id: velo
    resource: https://github.com/avihaymenahem/velo
    title: Velo
  - id: meli
    resource: https://github.com/meli/meli
    title: meli
  - id: gofer
    resource: https://github.com/cristianadrielbraun/gofer
    title: gofer
  - id: brev
    resource: https://github.com/henrikogaard/brev
    title: Brev
  - id: k9
    resource: https://github.com/thunderbird/thunderbird-android
    title: Thunderbird for Android
  - id: emailee
    resource: https://notes.nicolasdeville.com/nicai/emailee
    title: Emailee build notes
  - id: spondr
    resource: https://spondr.co/blog/local-first-what-it-actually-means
    title: Spondr - local-first, what it actually means
  - id: marco
    resource: https://marcoapp.io/blog/offline-first-landscape
    title: Marco - the offline-first landscape
  - id: sh100
    resource: https://blog.superhuman.com/superhuman-is-built-for-speed
    title: Superhuman - built for speed
  - id: shkeys
    resource: https://download.superhuman.com/Superhuman%20Keyboard%20Shortcuts.pdf
    title: Superhuman keyboard shortcuts
  - id: heykeys
    resource: https://hey.com/keyboard-shortcuts
    title: HEY keyboard shortcuts
  - id: mimestreamtc
    resource: https://techcrunch.com/2023/05/23/former-apple-engineers-mimestream-app-is-a-nifty-gmail-client-for-mac
    title: TechCrunch - Mimestream 1.0
  - id: crabtree
    resource: https://people.cs.nott.ac.uk/pszaxc/work/PSDc7.pdf
    title: Crabtree, Hemmings, Rodden - The Social Construction of Displays (2003)
  - id: fridge
    resource: https://microsoft.com/en-us/research/wp-content/uploads/2016/02/swan_taylor_chi05.pdf
    title: Swan and Taylor - Notes on Fridge Surfaces (CHI 2005)
  - id: malone
    resource: https://dl.acm.org/doi/pdf/10.1145/357423.357430
    title: Malone - How do people organize their desks? (1983)
  - id: overload
    resource: https://chi1996.acm.org/proceedings/papers/Whittaker/sw_txt.html
    title: Whittaker and Sidner - Email overload (CHI 1996)
  - id: refind
    resource: https://dl.acm.org/doi/10.1145/1978942.1979457
    title: Whittaker et al. - Am I wasting my time organizing email? (CHI 2011)
  - id: arcletter
    resource: https://browsercompany.substack.com/p/letter-to-arc-members-2025
    title: The Browser Company - letter to Arc members (2025)
  - id: avec
    resource: https://tidbits.com/2026/07/16/taming-email-overload-avec-makes-iphone-email-triage-almost-fun
    title: TidBITS - Avec card-stack triage (2026)
  - id: pew
    resource: https://pewresearch.org/internet/2007/05/23/spam-2007
    title: Pew - Spam 2007
  - id: research
    resource: "glim research by five sonnet subagents, 2026-11-22, reports reviewed in the main session; not independently re-fetched"
---

# Prior art for a personal mail client

Companion to [server state mapping](/research/server-state-mapping.md) and
[local store versus server search](/research/local-store-vs-server-search.md).

## Where kept-for-later mail lives, and how each pattern fails

| Pattern | Who | Reported failure |
|---|---|---|
| Tray or pile at the bottom of the inbox | HEY Set Aside and Reply Later, Spark Set Aside[^heyaside][^sparkaside] | Piles go stale: "hundreds of set aside messages", "where I put all of the emails that I eventually forget to reply to"[^stale][^heyreply] |
| Pinned or starred section on top of the inbox | Google Inbox, Shortwave stars, Fastmail pins[^swstars][^fmpin] | Still inside the inbox; Fastmail users split over the space it takes[^research] |
| Snooze or remind | Superhuman, Apple Mail, Gmail | Mail returns to the inbox by design[^research] |
| Separate tab, split or view | Superhuman splits, Apple categories, Gmail multiple inboxes | Becomes a "black hole" unless reviewed[^blackhole] |
| Archive and search only | Fastmail's recommended method, Superhuman Done | Nothing resurfaces[^research] |

Spark separates Set Aside (to act on) from Pin (reference, such as
tickets).[^sparkaside]

## Spam shown without opening a folder

No client was found that shows provider spam inline. The nearest are Spark's
"New senders" section above the mail list and HEY's Screener queue, both for
unknown senders, not spam.[^sparkgate][^heyscreener][^research]

## Notifications

- macOS and iOS notifications can carry action buttons that run without
  opening the app; Apple Mail offers Reply, Mark as Read and Delete from the
  banner.[^applenotif][^applemailnotif]
- A third-party iOS app cannot hold a mail connection open in the background,
  so real-time notifications need a push server that watches the mailbox and
  sends APNs; the alternative is periodic fetch with delays of about 15
  minutes or more.[^canarypush]
- JMAP defines server push (PushSubscription) for this.[^rfc8620]

## One-time codes

Gmail added a "Copy code" pill on Android and iOS in September 2026; it is
not on the web and reportedly not in notifications.[^gmailcode] Detection by
digit runs near keywords misfires on order numbers, ZIP codes and quoted old
codes, and misses alphanumeric and split codes.[^otpfail]

## How paper mail was handled, and what it implies

- In 22 UK homes, where a letter was put carried its status: bills by the door
  or at the front of the table, tickets and invitations on a noticeboard, a
  pending pile at the back; junk was judged at a glance from the outside and
  binned.[^crabtree]
- A fridge door works as a holding place because it is passed constantly in
  routine use, so nobody needs a system to check it.[^fridge]
- About 67 percent of desk piles were to-do reminders; filing is costly
  because a category must be chosen.[^malone]
- Four of five people who tried a separate "action" folder for email abandoned
  it, because it had to be remembered, while the inbox reminded them "by
  tripping over" items.[^overload]
- Across 345 users and 85,000 refinding actions, elaborate folders did not
  improve retrieval over search and threading.[^refind]

## Unconventional models already tried

- Arc's makers concluded that it was "too different, with too many new things
  to learn, for too little reward"; 5.52 percent of daily users used more than
  one Space. Their lesson was "simplicity over novelty". Its silent tab
  auto-archive confused users.[^arcletter][^research]
- Card-stack mail exists (Triage since 2013, Avec in 2026); the reported
  complaint is losing the overview of what is waiting.[^avec]
- 46 percent of users almost never check their spam folder.[^pew]
- No shipped client was found that combines a single small panel instead of a
  list, junk shown at the end of the main flow, and kept items that expire on
  a date.[^research]

## Projects worth reading

| Project | What for |
|---|---|
| Velo (Tauri, Rust, React)[^velo] | Superhuman-style shortcuts, SQLite FTS5 schema, Gmail API and IMAP together; pushes stopped June 2026 |
| meli (Rust)[^meli] | IMAP, JMAP and notmuch backends in one codebase |
| gofer (Go)[^gofer] | JMAP, IMAP, Gmail and Outlook APIs behind one abstraction |
| Brev (SwiftUI)[^brev] | Pre-alpha local-first macOS and iOS client, closest in scope |
| Thunderbird for Android[^k9] | Mature IMAP code with design records under `docs/engineering` |

Shortcut references: Superhuman and HEY publish theirs.[^shkeys][^heykeys]

## What builders report

- Sync is the hard and costly part; build it resumable from the first commit
  because adding that later is a rewrite.[^research]
- Keep the server as the source of truth and the local database as a
  performance layer, which avoids conflict resolution.[^spondr]
- Emailee put the network in a daemon that writes SQLite and had the app only
  read it; a second-agent review of its spec caught 34 defects before any
  code.[^emailee]
- Marco nearly lost the project by committing to a sync library too
  early.[^marco]
- Superhuman holds every interaction under 100 ms with a 50 ms
  target.[^sh100]
- Mimestream took about four years to 1.0 as a general product; personal
  agent-assisted clients reached daily use in days to weeks.[^mimestreamtc][^research]

[^heyaside]: HEY - Set Aside
[^sparkaside]: Spark - Set Aside vs Pin vs Snooze
[^swstars]: Shortwave - todos and stars
[^fmpin]: Fastmail - pin
[^stale]: User report of hundreds of set-aside and old pinned mail in Spark
[^heyreply]: r/HeyEmail - Reply Later versus Bubble Up
[^blackhole]: Hacker News - tabs as a black hole
[^sparkgate]: Spark - how spam is handled
[^heyscreener]: HEY - the Screener
[^applenotif]: Apple - declaring actionable notification types
[^applemailnotif]: Apple Mail - manage notifications
[^canarypush]: Canary Mail - why a push server
[^rfc8620]: RFC 8620 JMAP core (push)
[^gmailcode]: 9to5Google - Gmail copy code
[^otpfail]: Why OTP regex keeps breaking
[^velo]: Velo
[^meli]: meli
[^gofer]: gofer
[^brev]: Brev
[^k9]: Thunderbird for Android
[^emailee]: Emailee build notes
[^spondr]: Spondr - local-first, what it actually means
[^marco]: Marco - the offline-first landscape
[^sh100]: Superhuman - built for speed
[^shkeys]: Superhuman keyboard shortcuts
[^heykeys]: HEY keyboard shortcuts
[^mimestreamtc]: TechCrunch - Mimestream 1.0
[^crabtree]: Crabtree, Hemmings, Rodden - The Social Construction of Displays (2003)
[^fridge]: Swan and Taylor - Notes on Fridge Surfaces (CHI 2005)
[^malone]: Malone - How do people organize their desks? (1983)
[^overload]: Whittaker and Sidner - Email overload (CHI 1996)
[^refind]: Whittaker et al. - Am I wasting my time organizing email? (CHI 2011)
[^arcletter]: The Browser Company - letter to Arc members (2025)
[^avec]: TidBITS - Avec card-stack triage (2026)
[^pew]: Pew - Spam 2007
[^research]: glim research by five sonnet subagents, 2026-11-22
