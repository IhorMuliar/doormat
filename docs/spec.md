# Doormat spec

Source: ten handwritten notes on the daily flow, the owner's answers on
2026-11-22, and a research sweep the same day (saved in the knowledge base
under `docs/knowledge/research/`).

Items under "Stated" come from the owner. The design and technical questions
at the end are not decided.

## What it is

A personal triage client for one person's own mailboxes: read, dismiss,
search, and occasionally reply. Being very light and very fast matters more
than any feature.

## Platforms

- First: macOS, iOS.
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
- No paid Apple developer account, and none will be bought. Consequences:
  the Mac app is built and run locally without notarization and gets new
  mail over its own connection; Apple push is unavailable, so real-time
  notifications on the iPhone need another route, to be researched when the
  iPhone version starts; a free account's iPhone builds expire after 7 days.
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

## Visual design (not done yet)

Only the interaction model has been designed. The prototype is a wireframe
on purpose: its fonts, colours and spacing are placeholders, not the look.
The visual design (type, spacing, colour, motion, the app icon) is a
separate pass, done on the real Mac window with real mail once the list
works, and before the client becomes the daily driver. The requirement for
it is "clean".

## Design questions (answered by testing prototypes)

1. **Layout for inbox, the two kept lists and spam.** Columns side by side,
   sections in one list, or tabs. The fixed requirement is that spam is
   visible without navigating.
2. **Threads:** one row per conversation, or one row per message.
3. **Spam outcomes on screen:** unsubscribe (known sender), not spam with the
   reason, or real spam left to expire.
4. **The notification view:** what the single-message window looks like and
   which buttons the banner itself carries (delete, dismiss, copy code).
5. **Reader rendering:** plain text, stripped HTML, or text with the original
   on demand. Needs real mail to judge.

## Technical questions (answered by measuring)

1. **Local store.** Working assumption: headers and text of all mail kept
   locally, attachments fetched on demand. At a few thousand to a few tens
   of thousands of messages this is well under 1 GB (estimate). Confirm the
   real size and search speed at first sync.
2. **Speed budgets:** targets for launch, dismiss and search.
