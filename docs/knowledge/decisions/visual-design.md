---
type: Decision
title: The panel's look is "Cards", an opaque panel where every mail is a card with its subject largest, each of the owner's addresses in its own colour and the selected card filled blue, drawn from one theme file
description: After two weeks with a translucent "Spotlight" look the owner could not tell mails apart or read an open one (a dark panel over a white window turned mid-grey, sender, address, subject and preview shared one tone, and the Graphite accent made the selection grey on grey); on 2026-12-28 they chose cards over coloured sender avatars (called stupid) and a one-line table, on a clickable prototype. Theme.swift is the only source of type, spacing, radii and colours, all opaque and independent of the system's accent, with contrast held by ThemeTests; CardContent and CardCell draw one card for the list, the board and the results, CardRowView is the card itself, and an open mail is one card made of its row, its letter and its reply, scrolled to the top.
tags: [design, theme, typography, colour, contrast, cards, appkit, mac, decision]
status: stable
generated: { by: claude-code/opus-5-6, at: "2026-12-28T08:30:00+02:00" }
sources:
  - id: spec
    resource: docs/spec.md
    title: Doormat spec, "Visual design" and the speed and size budgets
  - id: owner
    resource: The owner's words in the design session of 2026-12-28, with two screenshots of the panel over a white window
    title: What was wrong with the translucent look, and the choice of cards
  - id: options
    resource: prototypes/visual-clearer.html
    title: The three clearer looks shown (colour per sender, cards, table with a white letter)
  - id: prototype
    resource: prototypes/visual-cards.html
    title: The chosen look, clickable, with the real keys and wording; approved by the owner on 2026-12-28
  - id: code
    resource: apps/mac/Sources/Doormat/Theme.swift, apps/mac/Sources/Doormat/List/Card.swift
    title: The theme and the card
  - id: tests
    resource: apps/mac/Tests/DoormatTests/ThemeTests.swift, PanelLayoutTests.swift (DOORMAT_LAYOUT_PNG_DIR, DOORMAT_LAYOUT_APPEARANCE=light)
    title: Contrast tests, and offscreen renders of every part in light and dark
  - id: measure
    resource: The old and the new test build run alternately on the fake core with 60 rows, three rounds, on 2026-12-28 (--bench=speed, --bench=parts), and measure.sh
    title: Before and after measurements
---

# Decision

Every mail is a card of its own on an opaque panel. The owner's two
complaints about the look before it were that mails were hard to tell apart
and that an open one was hard to read[^owner]; each part of this look answers
one of them.

- **Where a mail ends** is the card's edge, not a line or a gap in a tone.
- **What it is** is its subject, the largest thing on the card. Sender,
  subject and preview are three different sizes or tones, never one.
- **Which inbox it came to** is a label in that account's own colour.
- **Which one is selected** is a blue card with white text.
- **An open mail** is one card: the blue heading with the whole subject, the
  letter in 15 points on 23, and the reply under a hairline. It is scrolled
  to the top of the list, so the letter has all the room there is.

## The panel is opaque, and ignores the system's accent

On a translucent material a dark panel over a white window turns mid-grey,
and light text on it loses its contrast; offscreen renders do not show this,
because nothing is behind them. The owner's accent is Graphite, which made
the selection grey as well.[^owner] So no colour depends on what is behind
the panel or on the accent: every colour is a fixed pair, one for dark and
one for light. `ThemeTests` holds text at 4.5 to 1 on everything it is drawn
on, and 7 for the letter and for a card's main text.[^tests]

## Values

| | Value | Why |
|---|---|---|
| Panel, card (dark / light) | #141414, #262626 / #E8E9EC, #FFFFFF | The card's edge has to be seen without a line |
| Selection, Send | #0B5CD5 in both | White text on it is 5.9 to 1 |
| Type | 21 search; 17 an open mail's subject; 15 subject and letter; 13 sender and preview; 11 meta; 30 a one-time code | SF Pro; SF Mono only for codes and junk reasons |
| Weight | Subject semibold; sender semibold when unseen, regular when seen | Nearly all mail on the mat is unseen, so a dot would sit on every card |
| Card | 81 tall (10, 18, 3, 21, 18, 11), 8 apart, 10 in from the panel, text 14 in, corners 12; a junk reason adds 18 | Five to six fit |
| Letter | An empty line is 12 points, not 23 | Machine-sent mail has one after nearly every line |
| Bars | Search 54, caption or tabs 38 | The caption is never less than 32, see below |

- **Address colours** go by the account's id (`MailRow.accountID`), so
  accounts added one after another differ and a colour never changes; six,
  then they repeat.
- **Junk** is an outline without a fill, its subject quieter, its reason in
  orange. It stands back from real mail and is still read at a glance.
- **On the preview line** a card has one button: the one-time code ("Copy",
  which does what C does), else the mail's one useful link, else the name of
  its file. A file beside a code or a link is a paperclip. Junk never has a
  link button, so a link in it is never one click away; the core does not
  look for one there.
- **A chip or Files when on** is inverted (text colour as fill), so blue
  stays the selection's and Send's.

## The mat and the board are two tabs

Under the search line are "On the mat 31" and "Board 3", each with its
number, the current one on a capsule; a click or Tab switches. Before, the
board was only behind Tab, with nothing on screen saying it was there or
that anything was on it, and the owner could not find what they had pinned.
Chosen on 2026-12-28 over a Board button beside Files and over a line above
the mail when a pin's date is near (`prototypes/visual-pinned.html`). The
board is therefore read while the mat is on screen too
(`BoardModel.isCountOnScreen`), and still never while the panel is hidden.
Where neither is on screen (results, a letter on its own, new mail) the
place holds a plain caption.

## Writing

A new email is From, To and Subject, a 42-point line each with a hairline
under it, and the text in all the room below, without a box; a reply in
place is the same without the subject. The owner's address is chosen in the
From line from a short list under it and then is one label in its account's
colour. Send is grey until From and To are filled in (pressed anyway, it
says what is missing). Everything else is an icon: the paperclip, the close
button, and the pencil on the search line that starts a new email, which was
a "Write" button. Approved by the owner on 2026-12-28 on a clickable
prototype (`prototypes/visual-write.html`).

## Files and results

Files is a folder on the search line, beside the pencil, inverted while on.
Under the caption is only a chip per sender, without the words "Only from"
and "newest first", which the owner had removed on 2026-12-28 (a sort, if
one is wanted, has to be a real one). Two senders of one name show their
addresses. A file's name is cut in its middle, because a service's names
often differ only at the end, and its card says where the mail is only when
that is not simply put away. A forwarded copy is not shown: the owner's
Gmail forwards to another account and both keep the mail, which made 53 of
658 files second copies. A copy has the same `Message-ID`, sender and subject in
another account, with a file of the same name and size, and is never junk
(`SearchModel.withoutCopies`). Sender, name and size alone are not enough:
that rule hid 170 calendar invites, each an "invite.ics" of one size for a
different meeting, and would let a forged mail hide a real file.

## No bar of buttons, no key hints

The owner had the action bar at the bottom ("Put away ⌫", "Open Enter", …)
and the caption's "Esc hide" removed on 2026-12-28: they know the keys, and
the room goes to mail. Every key works as before. The bar appears only for
an action no key does, which is the board's "Junk again".

## How it is drawn

- `CardContent` is what a card says; the list, the board, the results and the
  files each fill one in, and `CardCell` draws it. One view, so the parts
  cannot drift apart. A file's card has the file's name as its subject.
- `CardRowView` is the card: a layer's background colour, which costs no
  bitmap. A row that continues into the next (heading, letter, reply) draws
  its card past its own edge and clips it, so the corners there are square.
  Per-corner rounding (`maskedCorners`) is not used: the offscreen renders
  ignore it.
- A changed row height is noted inside an animation group of duration 0; a
  view-based table otherwise animates it, and the heading is seen at its old
  height.

## The caption is never under 32 points

With no search bar (the letter a notification opened, new mail) the caption
is the top of the panel, in the hidden title bar's 32-point strip. A list
reaching into that strip gets macOS 26's scroll edge effect, a blur over its
first rows.[^tests]

## Cost

Run alternately with the look before it, key work is the same or less for
moving, putting away, Tab and w. Opening a mail costs 6.8 ms against 4.0
(budget 10), and R 8 ms against 19. Memory after use is 25.0 MB against
27.2.[^measure]

## Rejected by the owner

- **A coloured square with the sender's first letter** ("so stupid").
- **The translucent panel.**

A one-line table with a white letter was shown and not chosen.[^options]

[^owner]: The owner's words in the design session of 2026-12-28
[^options]: The three clearer looks shown (prototypes/visual-clearer.html)
[^tests]: Contrast tests and offscreen renders
[^measure]: Old and new test builds run alternately, 2026-12-28
