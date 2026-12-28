---
type: Decision
title: A mail one account forwards to another is one row that stands for both copies, matched by the whole mail and never by its headers alone; calendar invites are left out of the list of all files
description: The owner's Gmail forwards to another account and both keep the mail, so every such mail and file came twice. The core gives each row a copy key, a hash of Message-ID, sender, reply address, subject, readable text, links and files, and the window merges rows with the same key in different accounts and the same place into the oldest (the original, so a reply leaves from the address it was sent to), whose ids hold every copy, so putting away, pinning, erasing and taking back act on all. Junk has no key. Looser keys were tried and were wrong; sender, name and size hid 170 calendar invites, and a Message-ID can be reused by any recipient. A copy that arrives after the first was put away comes back as new mail.
tags: [mail, forwarding, duplicates, files, security, decision]
status: stable
generated: { by: claude-code/opus-5-6, at: "2026-12-28T12:00:00+02:00" }
sources:
  - id: owner
    resource: The owner's answers in the design session of 2026-12-28 (show forwarded mail once, both put away together; keep files that come with an invite)
    title: What the owner asked for
  - id: store
    resource: Counts on the owner's store on 2026-12-28, read-only (pairs of messages with one Message-ID in two accounts)
    title: How alike forwarded copies are
  - id: code
    resource: crates/doormat-store/src/query.rs (copy_keys, NOT_INVITE), apps/mac/Sources/DoormatKit/Shared/Copies.swift, apps/mac/Sources/DoormatKit/Search/SearchModel.swift (withoutCopies)
    title: The key and the merging
---

# Decision

One of the owner's accounts forwards to another and both keep the mail. Such
a mail is one row on the mat, the board and in results, and its files are
listed once.[^owner]

- **What a copy is.** The same `Message-ID`, sender, reply address, subject,
  readable text, links and files (name, type, size), in another account. In
  the owner's store 395 of the 396 pairs with one `Message-ID`, sender,
  subject, text and links agreed in the rest too,[^store] so asking for all
  of it loses nothing. The files' bytes are not compared: they are fetched
  only when opened. The original is the one shown, so a forged copy, which
  can only come later, hides nothing.
- **Why not less.** Everything in a header is the sender's to choose. A mail
  that only claims to be another must never hide it or be acted on in its
  place. Sender, file name and size also matched 170 calendar invites for
  different meetings.
- **Which one is shown.** The oldest: it is the original, and a reply goes
  from the address the mail was sent to. Its `ids` hold every copy, and
  every action and take-back is applied to all of them. A banner's button
  acts on each only while it still waits on the mat.[^code]
- **The same place only.** One copy put away and one on the mat are two
  states and stay two rows. Junk has no key.
- **Counts** on the tab and the menu bar count rows, not copies.

A copy that arrives after the first was already put away is new mail and is
shown (forwarding took up to a minute or two in most pairs, hours in a few).
Putting it away unseen would be the app removing mail the owner has not been
shown. Each copy also still has its own banner when it arrives.

# Calendar invites

The list of all files (nothing typed) leaves out `text/calendar`,
`application/ics` and names ending in `.ics`: 360 of 528 files outside
Trash.[^store] Other files of the same mail are listed, and typing finds the
invites as well.

[^owner]: The owner's answers in the design session of 2026-12-28
[^store]: Counts on the owner's store on 2026-12-28
[^code]: copy_keys, Copies.swift and withoutCopies
