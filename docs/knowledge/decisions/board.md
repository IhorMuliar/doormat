---
type: Decision
title: A pin is flagged mail out of the inbox, dated pins come down by themselves after their day, and the date is read from the mail by a precision-first rule
description: The board lists pins, which are messages flagged and out of the inbox (not in Junk or Trash), so pinning is SetFlagged(true) plus Dismiss in one transaction and taking down is SetFlagged(false) plus Dismiss, while mail flagged in the inbox stays on the mat; pins with an until date (doormat_text::find_until, English, Ukrainian and Russian, only a date the words say is an end, on or after the arrival day) are listed soonest first and the rest newest first; after every sync pass and at each new UTC day take_down_expired unflags the pins whose day ended since its last run, so a pin made after its day never comes down by itself; the window's BoardModel shows the two groups, "Junk again", and an opened pin's actions, each with a take-back.
tags: [board, pins, flag, until, dates, store, sync, mac, decision]
status: stable
generated: { by: claude-code/opus-5-5, at: "2026-11-24T20:00:00+02:00" }
sources:
  - id: spec
    resource: docs/spec.md
    title: Doormat spec, Stated items 4 and 12 (kept mail, two lists) and the design direction (a board shown whenever the list is empty)
  - id: proto
    resource: prototypes/ux-doormat.html
    title: The interaction prototype; its sheetBoard, act('pin') and sheetLetter for a pin are the behaviour implemented
  - id: store
    resource: crates/doormat-store/src/query.rs (ListKind::Board, BoardRows, Store::board) and crates/doormat-store/src/actions.rs (apply_action_list, take_down_expired)
    title: The board's list, its split and order, pins as one transaction, and expiry
  - id: schema
    resource: crates/doormat-store/src/schema.rs (version 9, messages.until)
    title: Store schema version 9
  - id: core
    resource: crates/doormat-core/src/api.rs (UserAction::Pin, UserAction::TakeDown), crates/doormat-core/src/local.rs (before_pinning), crates/doormat-core/src/sync_loop.rs (module docs, next_board_tick)
    title: Pins and take-downs as core actions, and when expiry runs
  - id: until
    resource: crates/doormat-text/src/until.rs
    title: find_until and its module documentation, with its tests
  - id: robust
    resource: crates/doormat-text/tests/until_junk_robust.rs
    title: Hostile and random input for find_until and the junk module
  - id: eval
    resource: crates/doormat-text/examples/eval.rs (--until, --misses)
    title: The review tool for until dates on a mail export
  - id: textcommit
    resource: "commit ed7938a"
    title: "Text: until dates, junk reasons and a trustworthy one-click unsubscribe"
  - id: looptest
    resource: crates/doormat-core/tests/loop_outbox.rs
    title: The sync loop's outbox, file and board work against a fake server
  - id: window
    resource: apps/mac/Sources/DoormatKit/Board/BoardModel.swift, apps/mac/Sources/Doormat/Board/, apps/mac/Tests/DoormatKitTests/BoardModelTests.swift
    title: The board's model, views and tests
  - id: flow
    resource: apps/mac/test-flow.sh (with tools/server.py)
    title: The end-to-end check against the local Stalwart through the real core
  - id: measured
    resource: "Measurements on 2026-11-24 on an Apple M4, macOS 26, release test build, apps/mac/measure.sh --store on a copy of the owner's store (1,961 messages in 5 accounts, every account pointed at a closed port), medians with p95"
---

# A pin is flagged mail out of the inbox, dated pins come down by themselves after their day, and the date is read from the mail by a precision-first rule

Kept mail must not sit in the inbox, and it has two lists: things kept until
a date and things kept until the owner is done with them.[^spec] The board is
those two lists; the prototype is its behaviour.[^proto]

## The decision

| Question | Choice |
|---|---|
| What a pin is | A message that is flagged and out of the inbox, and not in Junk or Trash (`ListKind::Board`, read through the partial index `messages_flagged`). Mail flagged while still in the inbox stays on the mat and is not on the board[^store] |
| Pinning | `UserAction::Pin` is `SetFlagged(true)` then `Dismiss`, applied in one transaction (`Store::apply_action_list`), so the board never shows a pin still on the mat. Taking down is `SetFlagged(false)` then `Dismiss`: unflagged and put away. Both are queued for the server like any action[^core][^store] |
| Order | "Until a date · comes down by itself": pins whose `until` is today or later, soonest first, ties newest first. "Until you take it down": pins with no `until`, or one already past, newest first. Both come from one snapshot (`Store::board`)[^store] |
| The date | `messages.until`, the day the message is good until as that date at 00:00 UTC, found by `doormat_text::find_until` when a message is converted (at sync and at reconvert); `NULL` when the mail names none[^schema][^until] |
| Expiry | `Store::take_down_expired` unflags every pin whose day ended after its last run and at or before now, as a queued `SetFlagged(false)`. The message stays where it is: put away and searchable. The time of each run is kept in the settings (`board_checked_at`) and never goes back, so a clock set back counts no day twice, and the first run ever takes nothing down[^store] |
| When expiry runs | After every sync pass, and five seconds into each new UTC day even without a pass; the change is then sent. Pinning runs it first, in the same handle, so a pin made after its day already lies before the mark and never comes down by itself[^core][^looptest] |

## How the date is found

`find_until(subject, text, received_at)` returns the departure of a ticket
(the last flight of a trip), a hotel's check-out, the end of a policy, a due
date or a "valid until". A wrong date takes a pin down early, which is worse
than no date, so the rule is precision first, like the one-time code
rule.[^until] In order:

- **Shapes.** A day and a month name in English, Ukrainian or Russian,
  either way round, with an optional year and weekday (`12 Dec`,
  `Friday, 12 December 2026`, `12 грудня 2026 р.`, `16 декабря`); dotted,
  ISO and slashed numbers. A day-and-month with dots and no year (`16.12`,
  often a time) is not read, and a date glued to other characters is not
  one. When day and month could be either way round, the reading on or
  after the arrival day is taken if only one is.
- **Ranges** (`12-16 Dec`, `з 12 по 16 грудня`, `12 Dec – 3 Jan 2027`) give
  their last day.
- **Words that say what the date is for.** The nearest deciding word before
  the date in its sentence, at most six words back, decides: an end word
  (until, valid, expires, due, check-out, departure, flight, ticket, event,
  до, дійсний, виліт, рейс, срок, вылет, …) counts it; a start word
  (check-in, arrival, заїзд, …) makes it a start; a word that makes it
  another date (sent, ordered, issued, delivery, renews, доставка, …) or
  only opens a period (from, starts, з, від, …) gives nothing. "until" and
  "до" decide only right before the date and lose to a word such as
  "delivery" just before them ("Доставка до 16 грудня").
- **Around the line.** A date at the start of its line takes the decision of
  a short label line above it (`Check-out` over `Tue 16 Dec`); in a calendar
  invitation's subject the date after the `@` is the event's day; in mail
  about a flight, an undecided date beside a clock time is a departure.
  When the subject is about an order or a delivery, only an end word counts.
- **On time.** Only dates from the arrival day up to five years later count.
  A date without a year is the next such date on or after the arrival day,
  and is dropped when that is more than 300 days away (it most likely just
  passed). A weekday that does not fall on the date drops it.
- **One answer.** The last end date counts (the last leg of a trip, the
  check-out after the check-in). A start more than a day after it, a start
  with no end, or more than 64 counted dates (a schedule) gives none.

Work is linear in the input; only lines with a digit are split into words,
and a quoted reply's lines are skipped.[^until]

### What was checked

No precision or recall figure on real mail is recorded. The rule was
reviewed on a mail export with `eval MAIL.jsonl --until --misses`, which
lists every date found with the lines holding its day, and the messages
without one that use an until word next to a digit.[^eval][^textcommit] The
wrong classes that review found (a card "ending in" its digits, a shop named
IKI read as Lithuanian "until", a message's own time stamp in mail about
support tickets, delivery windows in order mail, a report's period opened by
"from") are kept as synthetic tests, beside 23 other test functions covering
the prototype's examples, each shape, both languages, ranges, itineraries,
labels, invitations, swapped day and month, and schedules.[^until] Random
bytes, random pieces of dates and hostile sizes never panic and stay
fast.[^robust]

## The window

`BoardModel` shows the board in the list's place, in an AppKit table driven
by the model like the list, on Tab or whenever the mat is empty.[^window]

- Two groups with one selection over both; ↑ and ↓ move it, Enter or a click
  opens a pin on its own. ⌫ and ⇧⌫ do nothing on the board's list.
- An opened pin: ⌫ takes it down and puts it away, ⇧⌫ erases it, M puts it
  back on the mat, C copies its code, R replies. Taking back a take-down or
  an erase pins it again (never a restore onto the mat); taking back M takes
  it off the mat again.
- P pins a mat row, the letter a notification opened, or a put-away letter
  that search found; take-back returns it to where it was. Junk, erased mail
  and pins cannot be pinned.
- "Junk again · N" is offered when there is junk and none of it is unseen;
  it shows every junk message with the newest open.
- Nothing is read while the board is off screen: a core change only marks it
  stale. Hiding the panel closes an opened pin.

## Checked

On the local Stalwart through the real core, a pin left the mat at once,
showed on the board, and was flagged and out of the inbox on the server;
taking it down took it off the board, unflagged it, and left it in Archive
on the server.[^flow] The sync loop test takes down a pin whose day is over
after a pass.[^looptest] On a copy of the owner's store (1,961 messages)
the core reads the board in 0.14 ms; showing it by Tab costs 3.3 ms of
main-thread CPU and going back to the mat by Tab 1.4 ms, inside the
window's 4 ms budget for key work. Both had cost 19.5 ms and 13.4 ms while
the caption and action bar were SwiftUI and AppKit's AutoFill heuristic ran
whenever the search field took the focus; see
[the Mac window](/decisions/mac-window.md).[^measured]

## What this gives up

- Flagging in another client pins mail only once it leaves the inbox there;
  flagged inbox mail stays on the mat.
- A pin whose date was missed stays until the owner takes it down; a pin
  with a wrong date comes down early, which is why the rule gives nothing
  when unsure.
- A pin made after its day lists under "Until you take it down" for good.

[^spec]: Doormat spec, Stated items 4 and 12 and the design direction
[^proto]: The interaction prototype
[^store]: The board's list, its split and order, pins as one transaction, and expiry
[^schema]: Store schema version 9
[^core]: Pins and take-downs as core actions, and when expiry runs
[^until]: find_until and its module documentation, with its tests
[^robust]: Hostile and random input for find_until and the junk module
[^eval]: The review tool for until dates on a mail export
[^textcommit]: Text: until dates, junk reasons and a trustworthy one-click unsubscribe
[^looptest]: The sync loop's outbox, file and board work against a fake server
[^window]: The board's model, views and tests
[^flow]: The end-to-end check against the local Stalwart through the real core
[^measured]: Measurements on 2026-11-24 on an Apple M4, release test build, copy of the owner's store
