# Doormat spec

Source: ten handwritten notes on the daily flow, the owner's answers on
2026-11-22, and a research sweep the same day (saved in the knowledge base
under `docs/knowledge/research/`).

Items under "Stated" come from the owner. The design questions at the end
are not decided unless marked answered; the technical questions were answered
by measurement on 2026-11-23.

## What it is

A personal triage client for one person's own mailboxes: read, dismiss,
search, and occasionally reply. Being very light and very fast matters more
than any feature.

## Platforms

- First: macOS, then iOS. The iPhone version starts only when the desktop
  app is fully ready (stated 2026-11-25); how it gets its notifications and
  the relay stay open until then.
- Maybe: Linux, Android.
- Later: Windows.
- Web: almost certainly not.

## Accounts

- Personal Gmail.
- Work Gmail (DOGES Workspace).
- Stalwart (self-hosted).
- Outlook (added last; a work tenant that needs admin consent).

## Stated

1. **Unified inbox is home.** Mail from every account in one list, nearly
   always open. No account sidebar.
2. **The inbox stays as clean as possible.** The usual sequence is read, then
   dismiss at once. Dismissed mail disappears from the main lists.
3. **Dismissed mail stays searchable later.**
4. **Some mail is kept at hand** (read later, a flight ticket). It must not
   sit in the inbox; it lives in another tab, section or column.
5. **Search** runs across all accounts. One typed word returns the most
   relevant messages; filters are secondary.
6. **Spam is seen all the time without opening it.** A badge is not enough.
   For each spam message: unsubscribe, or find out why it was marked spam.
7. **Notifications matter on macOS and on iOS.** Clicking one opens just that
   message; after delete or another action the view closes.
8. **Reading needs content, not styling:** text, codes, links.
9. **Compose is rare** but must offer which account or alias to send from.
10. **Attachments:** view and save, search by file name, one list of all
    attachments across mail, and attaching files when composing. May grow.
11. **Mail must not be lost, and the Mac must not fill up with junk.**
12. **Kept mail has two lists:** things to act on later, and reference mail
    such as tickets. How they look is a design question.
13. **There is a true delete** besides dismiss, for mail never wanted again.
14. **Mailbox size is small:** about 2,000 messages in Trash today; spam
    count unknown.

## Stated about the technology (2026-11-23)

- The client must be blazingly fast, easy to use and clean.
- Build effort is not a constraint. Nothing is ruled out for being hard or
  for not existing yet, including writing a rendering engine.
- Desktop comes first; the iPhone version comes later.
- The owner will have a paid Apple developer account (stated 2026-11-25,
  replacing the earlier "none will be bought"). Apple push is therefore
  available for real-time notifications on the iPhone, iPhone builds do not
  expire after 7 days, and the Mac app can be signed and notarized. Until
  the account exists the Mac app stays as built: ad-hoc signed, run
  locally, getting new mail over its own connection.
- The technology is decided: a Rust core with a native Mac window. See
  `docs/knowledge/decisions/stack.md`.

## Constraints found in research

- Trash and Spam are purged after about 30 days on Gmail, Outlook.com and
  Stalwart (default). Dismiss therefore has to be an archive on the server.
- The flag or star is the only keep-for-later marker that exists on every
  backend and shows in the providers' own apps.
- Server search cannot give one relevance-ranked list across the three
  providers. Stated item 5 needs a local index.
- Real-time notifications on iOS need a small push server; on macOS they
  need a process that keeps running in the background.
- Only Stalwart and Microsoft expose why a message was judged spam. For Gmail
  only SPF, DKIM and DMARC results are available.
- Unsubscribing tells the sender the address is live, so it is right for
  known senders and wrong for real spam.

## Rejected

- **Columns side by side (kanban style).** Tried in the first prototype and
  rejected by the owner. Do not propose it again.

## How mail actually reaches the owner (stated 2026-11-23)

- **At the computer:** every email is handled at its notification. Click it,
  then read, copy the code, delete or keep. It never reaches a list.
- **After being away** (morning, after the gym): a batch of about ten. The
  owner goes down the list deleting row by row and opens one or none.
- **Deleting each row is the check.** Pressing delete on every message is how
  the owner makes sure nothing important is missed.
- The app is opened on purpose only to search or to look at kept mail.

## Search, writing and files (stated 2026-11-23)

- **Search always covers every account.** The failure today is searching
  inside one mailbox by mistake and finding nothing. There is no scope to
  choose.
- **Typical searches are past orders and deliveries**, to get a tracking link
  or an earlier order.
- **Filters are rarely used.** If any, by sender or sender's domain, or by
  mailbox.
- **Writing is rare, about half replies and half new emails.**
- **One address per site on the owner's own domain** (for example a separate
  address given to each service). A reply must go out from the address the
  message was sent to. For a new email the sender depends on the context
  (work, a shop, and so on) and is chosen each time.
- **Files are remembered by** who sent them, roughly when, the file name, or
  what is inside the file; never by extension.

## Rejected (continued)

- **One letter at a time with no list.** It forces a full look at mail that is
  decided from the row alone.
- **Clearing the rest in one action.** Not safe; see above.
- **Hiding or auto-removing expired mail** such as old login codes. Not
  wanted; it is deleted by hand like the rest.

## Design direction under test

Concept under test ("Doormat", `ux-doormat.html`): a small window, not a
full app. A notification opens one letter, which closes after acting. Opened
on purpose, it shows a short list for catching up, with one key to put away
the selected row and move on; a row opens in place. Junk rows come at the end
of the same list. Pinned items live on a board that is shown whenever the
list is empty. A search box sits on top of both and always searches
everything, newest first, matching the start of words; a Files switch turns
results into attachments. A reply is written in place from the address the
message was sent to; a new email requires choosing the sender first, with
any address on the owner's domain typed on the spot. The one useful thing in
a machine-sent email (code, tracking link, file) is shown on its row.

Built in the Mac window (2026-11-24), all of the concept except the visual
design:

- the catch-up list, the notification letter and junk at the end of the
  list;
- the board, with pins kept until a date read from the mail coming down by
  themselves (`docs/knowledge/decisions/board.md`);
- search across everything with the Files switch, "Only from" chips, Quick
  Look and saving (`docs/knowledge/decisions/search-and-files.md`);
- a reply in place from the address the mail arrived at, and a new email
  with the sender chosen first and any address on the domain typed on the
  spot, each taken back within 10 seconds of sending
  (`docs/knowledge/decisions/sending.md`);
- junk reasons on each row and a one-click unsubscribe offered only when it
  is trustworthy (`docs/knowledge/decisions/junk-and-unsubscribe.md`);
- the one useful thing on the row: the one-time code on list rows, a link
  chip on search results, and files as rows of their own in Files mode.

Still under test: the owner has not judged any of it on screen.

## Visual design (look and icon chosen; motion not done yet)

The requirement is "clean". The interaction prototype
(`prototypes/ux-doormat.html`) stays the behaviour spec; its fonts, colours
and spacing were placeholders.

The look is "Cards", chosen by the owner on 2026-12-28 on a clickable
prototype (`prototypes/visual-cards.html`), after two weeks with a
translucent one in which mails were hard to tell apart and hard to read:

- Every mail is a card on an opaque panel, its subject the largest thing on
  it. An open mail is one card with its letter and its reply.
- Each of the owner's addresses has its own colour, so the inbox a mail came
  to is seen at once.
- The mat and the board are two tabs under the search line, each with its
  number, so what is pinned is always in sight.
- The selected card is blue, whatever the system's accent colour.
- No avatars, and nothing translucent: the owner rejected both.

Every value lives in one theme file, `apps/mac/Sources/Doormat/Theme.swift`.
The values and their reasons are in
`docs/knowledge/decisions/visual-design.md`.

The app icon is the letter slot, chosen by the owner out of five concepts on
2026-12-28: a green front door whose brass letter plate and two screws make a
face, with a letter coming out like a tongue. The menu-bar item is the same
face as a one-colour glyph with the counts after it ("3 + 2 junk"), and a
warning symbol between them when sync has a problem. The letter is out while
there is mail in the list and goes in when there is none, so a clean mat shows
at a glance; junk alone does not bring it out. Both follow the system's
light, dark and tinted appearances. How they are drawn and built is in
`docs/knowledge/decisions/app-icon.md`.

Still to do: motion (rows leaving, a letter opening and closing, the panel
appearing, toasts; short and quiet, and nothing moves under Reduce Motion).

## Design questions (answered by testing prototypes)

1. **Layout for inbox, the two kept lists and spam.** Columns side by side,
   sections in one list, or tabs. The fixed requirement is that spam is
   visible without navigating.
2. **Threads:** one row per conversation, or one row per message.
3. **Spam outcomes on screen:** unsubscribe (known sender), not spam with the
   reason, or real spam left to expire.
4. **The notification view:** built, not yet judged by the owner on screen.
   A banner carries one button, because macOS folds two or more under an
   "Options" menu: "Copy & put away" when the mail has a one-time
   code, "Put away" otherwise. A click opens just that letter, which closes
   after acting. More than three arrivals in one pass show one summary
   banner that opens the list. See
   `docs/knowledge/decisions/mac-notifications.md`.
5. **Reader rendering:** answered on real mail. Plain text is the reader.
   A "show original" fallback is needed only for mail made of images with no
   text, under 1% of the owner's mailbox, and the converter detects that
   case itself. See `docs/knowledge/decisions/text-converter.md`.

## Technical answers (measured 2026-11-23)

Measured on the owner's own mailbox (947 messages, Apple M4) and on a
synthetic corpus for scale. Details and method:
`docs/knowledge/decisions/store-layout.md`.

1. **Local store.** Headers and readable text of all mail are kept locally;
   attachments are fetched on demand. Real size is 7.4 KB per message
   (6.9 MB for the mailbox), search index included. Keeping each message's
   original HTML as well raises that to 34 KB per message.
2. **Speed budgets for the core.** The window adds its own time on top.

   | Action | Budget | Measured on real mail | Synthetic, 50,000 messages |
   |---|---|---|---|
   | Cold start to first inbox rows, whole process | 10 ms | 5.0 ms | 3.1 ms |
   | Put a message away (local) | 2 ms | 0.2 ms | 0.3 ms |
   | Search, per keystroke | 20 ms | 0.6 ms | 8.6 ms |

   Measured values are the 99th percentile; for search, of the slowest
   kind of query.

3. **Speed budgets for the Mac window** (measured 2026-11-24 on a copy of
   the owner's store, 1,961 messages in 5 accounts; details in
   `docs/knowledge/decisions/mac-window.md`). Key work is the app's own CPU
   time per key press; the display adds up to one frame.

   | What | Budget | Measured |
   |---|---|---|
   | Hotkey to panel on screen | 50 ms | 31 ms |
   | Move the selection, put away | 4 ms | 1.6 ms, 1.4 ms |
   | Open a letter | 10 ms | 3.7 ms |
   | Search, per keystroke, in the core (through the app) | 20 ms | 0.8 ms |
   | Search, per keystroke, key work | 4 ms | 0.6 ms (95th percentile 4-6 ms, under 8.3 ms) |
   | Show the board (Tab), key work | 4 ms | 3.3 ms |
   | Open the composer: new mail (w) / reply (R), key work | 4 ms | 3.6 ms / **5.1 ms, over** (R opens the letter too, 3.7 ms of it) |
   | Launch to ready | 150 ms | 120 ms |
   | Memory, idle / with a letter open | 25 MB / 30 MB | 18 MB / 19 MB |
   | CPU while hidden | 0% | 0% |
   | App bundle, core and icon included | 10 MB, as `du` counts it (MiB) | 9.8 MiB (10.3 MB), measured 2026-12-28 |

   Measured values are medians; each is inside its budget in all three
   runs of `measure.sh`, except R. The owner accepts R as it is (stated
   2026-12-28).

## Open technical question

- **Original HTML on disk.** It is kept for now, so stored text can be
  rebuilt when the converter changes. Since "show original" is needed for
  under 1% of mail, the lighter choice is to drop it and fetch an original
  on demand once the converter has settled. Not decided.
