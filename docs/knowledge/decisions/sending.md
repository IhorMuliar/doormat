---
type: Decision
title: Mail goes through a delayed outbox built at queue time, sent at most once, from the address the mail arrived at, by JMAP submission or the Gmail upload address
description: A send is built by doormat-mime when it is queued and kept beside the database, waits 10 s so it can be taken back, and is then sent by the sync side under rules that never send a message twice (Sending is committed before any request, an unclear outcome is resolved with find_sent by Message-ID before anything else, retries wait half the entry's age between 30 s and 5 min, a clear refusal fails it at once); a reply is from the address the mail was delivered to when the owner sends from it, else the first To or Cc address the owner sends from, to its Reply-To else From, with one "Re:" prefix; the sender choices are the accounts, the identities read daily and arrival addresses on the owner's domains, plus any name at a domain set with `doormat account domains`; JMAP uploads, imports into Sent with $seen and submits in one request, with the envelope from an identity at the same domain because Stalwart 0.16 checks only the envelope; Gmail posts the raw message to the upload address (multipart with threadId for a reply).
tags: [sending, outbox, compose, reply, mime, jmap, stalwart, gmail, exactly-once, decision]
status: stable
generated: { by: claude-code/opus-5-5, at: "2026-11-24T20:00:00+02:00" }
sources:
  - id: spec
    resource: docs/spec.md
    title: Doormat spec, Stated items 9 and 10 and "Search, writing and files" (one address per site; a reply goes from the address the mail was sent to)
  - id: proto
    resource: prototypes/ux-doormat.html
    title: The interaction prototype; its composer, send, cancelCompose and undo are the behaviour implemented
  - id: storeoutbox
    resource: crates/doormat-store/src/outbox.rs and crates/doormat-store/src/schema.rs (version 9, the outbox table)
    title: The outbox entries and their states
  - id: coreoutbox
    resource: crates/doormat-core/src/outbox.rs and crates/doormat-core/src/compose.rs
    title: Building and keeping a send, reply drafts and sender choices
  - id: step
    resource: crates/doormat-core/src/engine/send.rs and crates/doormat-core/src/engine.rs (AccountSync::pass)
    title: The outbox step of a pass and its never-twice rules
  - id: local
    resource: crates/doormat-core/src/local.rs (reply_draft, senders, queue_send, cancel_outgoing)
    title: The window's writing calls
  - id: outboxtests
    resource: crates/doormat-core/tests/outbox.rs and crates/doormat-core/tests/loop_outbox.rs
    title: The outbox against a fake server for every way a send can fail, and the loop's outbox
  - id: mime
    resource: crates/doormat-mime/src/lib.rs, tests/golden.rs, tests/roundtrip.rs, tests/robust.rs
    title: doormat-mime, its rules and its tests (exact bytes, read back by two parsers, random drafts)
  - id: jmapsend
    resource: crates/doormat-jmap/src/backend/send.rs
    title: JMAP sending, identities and find_sent, with the module's notes on Stalwart 0.16
  - id: jmaptests
    resource: crates/doormat-jmap/tests/sending.rs (local Stalwart 0.16) and crates/doormat-jmap/tests/send_failures.rs (fake JMAP server)
    title: JMAP sending tests
  - id: jmapcommit
    resource: "commit fd40aa2"
    title: "JMAP: sending, finding sent mail, downloads and identities"
  - id: rfc8621
    resource: https://www.rfc-editor.org/rfc/rfc8621.html
    title: RFC 8621, JMAP for Mail (sections 6, Identities, and 7, Email Submission)
  - id: gmailsend
    resource: crates/doormat-gmail/src/outgoing.rs, crates/doormat-gmail/src/quota.rs, crates/doormat-gmail/tests/sending.rs
    title: Gmail sending, find_sent, send-as addresses and quota costs
  - id: gmailcommit
    resource: "commit e63f536"
    title: "Gmail: sending through the upload address, finding sent mail, files by part id, send-as addresses and DKIM signatures"
  - id: uploads
    resource: https://developers.google.com/workspace/gmail/api/guides/uploads
    title: Gmail API, Uploading attachments (simple and multipart uploads)
  - id: threads
    resource: https://developers.google.com/workspace/gmail/api/guides/threads
    title: Gmail API, Managing threads (threadId on a reply)
  - id: discovery
    resource: https://gmail.googleapis.com/$discovery/rest?version=v1
    title: Gmail API discovery document (messages.send upload maxSize 36700160)
  - id: gquota
    resource: https://developers.google.com/workspace/gmail/api/reference/quota
    title: Gmail API, Usage limits (messages.send 100 units, messages.list 5, settings.sendAs.list 1)
  - id: window
    resource: apps/mac/Sources/DoormatKit/Compose/ComposeModel.swift, apps/mac/Sources/Doormat/Compose/, apps/mac/Tests/DoormatKitTests/ComposeModelTests.swift
    title: The composer's model, views and tests
  - id: maccommit
    resource: "commit c7d3576"
    title: "Mac: writing, a reply in place and new mail, with take-back of a send"
  - id: flow
    resource: apps/mac/test-flow.sh (with tools/server.py)
    title: The end-to-end check against the local Stalwart through the real core, 2026-11-24
  - id: measured
    resource: "Measurements on 2026-11-24 on an Apple M4, macOS 26, release test build, apps/mac/measure.sh --store on a copy of the owner's store (1,961 messages in 5 accounts, every account pointed at a closed port), medians with p95"
---

# Mail goes through a delayed outbox built at queue time, sent at most once, from the address the mail arrived at

Writing is rare, about half replies and half new mail. The owner gives each
site its own address on their domain, so a reply must go from the address
the mail was sent to, and a new email's sender is chosen each time.[^spec]
Mail must not be lost, and must not go twice.

## The outbox

| Question | Choice |
|---|---|
| What is queued | A send is built with `doormat-mime` when it is queued, files read once, and written to `<database>.outbox/<folder>/message.eml` before its entry is committed. The take-back window and every retry send exactly those bytes, with the same `Message-ID`; a file moved or changed after Send changes nothing[^coreoutbox] |
| The window | The window queues every send for 10 s (`ComposeModel.sendDelay`); the core rounds the window up to a whole second, never down. `cancel_outgoing` takes an entry back while it is still `Queued` and removes its folder; once it is `Sending` it can no longer be taken back[^window][^local] |
| States | `Queued` → `Sending` → `Sent`, or `Failed` (given up, with a sentence) or `Cancelled`. Finished entries are kept for a week[^storeoutbox][^local] |
| When it goes | In every pass and every flush, right after the queued actions and before the mailbox refresh and the pull, so the pull reads a server that already has the sent copy. The loop also wakes when the next entry's window ends[^step] |
| The sent copy | Stored at once after a send, so it is in the local store even after a flush with no pull[^step] |
| Refused before it is queued | No From the owner sends from ("Choose who this is from first."), no address to send to ("Add who it is to."), or files over 25 MB in all[^coreoutbox] |

## Never twice

- An entry is made `Sending`, committed to disk, before any request that
  could send it. After a crash, a timeout, a lost connection, a 5xx or an
  answer that cannot be read it stays `Sending`, and the next attempt first
  asks the server whether it has the message (`Backend::find_sent` by its
  `Message-ID`). Only "no" lets it be sent again; when the server cannot
  tell, the entry waits and asks again, never sending blind.[^step]
- A failure that says nothing left the Mac (no network, no DNS, no
  connection, a rate limit, a request turned away before it was read) puts
  the entry back to `Queued`. Credentials or set-up problems do the same and
  also report the account's error.[^step]
- A retry waits half the entry's age since it was queued, between 30 s and
  5 min, so an entry waiting a week still gets a try every five minutes; it
  is never given up on by count.[^step]
- A clear refusal (the server read the message and said no) fails the entry
  at once, with the reason as a sentence.[^step]
- A `Sending` entry older than 3 days whose message the server does not find
  is given up on, not sent: "It may not have been sent. Look in Sent before
  writing it again." When the server's header search finds nothing, JMAP's
  `find_sent` reads only the newest 256 messages in Sent, and the 5-minute
  cap keeps the question well inside that.[^step][^jmapsend]

The core's tests drive a fake server through every way a send can fail and
check that a message is delivered at most once and that nothing is given up
on while no clear answer came.[^outboxtests]

## Who it is from, and to

| Question | Choice |
|---|---|
| A reply's From | The address the mail was delivered to (`Delivered-To`), when the owner sends from it (`from_is_arrival`); else the first To or Cc address the owner sends from; else none, and the window opens the picker[^local] |
| A reply's To and subject | Its Reply-To, else its From. The subject gains "Re: " once: none is added when it already starts with one. `In-Reply-To` and `References` name the replied message; on the same account the reply keeps its thread id[^coreoutbox] |
| The choices (`senders`) | Every account's address, then the identities the provider lists (read by the sync at most once a day, a failure tried again an hour later), then the addresses on the owner's domains that mail arrived at (at most 200, read through the index `message_details_delivered`), no address twice[^local][^step] |
| Any name at a domain | A domain an account sends any name of: a JMAP wildcard identity (`*@domain`), or a domain set with `doormat account domains <id> <domain>…`. Gmail accounts send only from their verified addresses[^coreoutbox] |
| Which account sends | The one that lists the address, else the one whose domain it is at[^coreoutbox] |

## The message

`doormat-mime` turns a draft into RFC 5322 bytes with no I/O and no
randomness: the caller gives the date and the unique part of the
`Message-ID` (128 random bits from SQLite's generator, at the From
address's domain), so the same draft always builds the same bytes.[^mime][^coreoutbox]

- Headers: `Date`, `From`, `To`, `Subject`, `Message-ID`, `MIME-Version`,
  and for a reply `In-Reply-To` and `References` (the thread's first id and
  the newest, 20 in all, a malformed old id left out). Non-ASCII names and
  subjects are RFC 2047 encoded words (UTF-8, `B` or `Q`, whichever is
  shorter), folded under 78 characters; addresses are never encoded.
- Body: `text/plain; charset=utf-8`, quoted-printable, the owner's lines
  never hard-wrapped (soft breaks only).
- Files: `multipart/mixed`, text first, each file base64 with
  `Content-Disposition: attachment`; a name that is not short plain ASCII
  goes as RFC 2047 words in `name` and RFC 2231 `filename*`.
- No Cc, no Bcc header, no quote of the replied message. The whole message
  is 7-bit ASCII with CRLF line ends, every line under 998 octets.

Two drafts are checked byte for byte; built drafts are read back by a small
RFC reader and by mail-parser, which must both return the subject,
addresses, names, text and each file's name and bytes; random drafts never
panic, never write a bare CR, LF or 8-bit byte, and never add a header of
their own.[^mime]

## JMAP

One request after the upload: the blob is imported into the Sent mailbox
with `$seen`, and an `EmailSubmission` is created for it (RFC 8621 sections
6 and 7).[^jmapsend][^rfc8621] Nothing can have gone out before that
request, so every failure up to it is a refusal. From that request on, a
lost, cut-off or server-error answer is `Network` (outcome unknown); only an
answer in which the server says it did not submit is `Refused`, and then the
copy in Sent is destroyed so it is never taken for proof that the mail
went.[^jmapsend][^jmaptests]

What Stalwart 0.16 requires to send from any address on a domain:[^jmapsend][^jmaptests]

- A submission is accepted only when its envelope `mailFrom` equals the
  identity's email exactly; otherwise it is refused with `forbiddenFrom`,
  in the JMAP layer, whatever the MTA's `mustMatchSender` says. An identity
  can only be made for one of the account's own addresses.
- The `From` header is not checked.
- A wildcard identity (`*@domain`, listed for a `*` alias) is refused with
  `forbiddenFrom` when used with a concrete envelope.

So an address with an identity of its own goes with that identity and
envelope. Any other address (a name the catch-all receives) goes with the
`From` header as written and the envelope of an identity at the same
domain, preferring the account's own address, which keeps SPF and
Stalwart's DKIM signature (it signs for the envelope domain) aligned with
`From`. A wildcard identity is tried first with the address itself, as RFC
8621 servers that support wildcards expect, and on `forbiddenFrom` the
submission is made again from that fallback identity.[^jmapsend] On the
local Stalwart, mail from an alias went with its own envelope, mail from an
unconfigured name arrived with that `From` and the account's envelope, and
the wildcard identity was refused and fell back.[^jmaptests]

`find_sent` asks the server's header search first and then reads the newest
256 messages in Sent, because Stalwart 0.16 does not index headers for
search unless `indexEmailFields` lists `headers`, which it does not by
default.[^jmapsend][^jmapcommit]

## Gmail

- The message goes to the upload address
  `upload/gmail/v1/users/me/messages/send` as raw RFC 5322 bytes, never
  base64 in JSON. New mail is a simple upload (`uploadType=media`,
  `Content-Type: message/rfc822`). A reply must name its `threadId` in the
  Message resource to join the thread, and a simple upload carries no
  resource, so a reply is a multipart upload (`multipart/related`: the JSON
  `{"threadId": …}` first, then the message, with a boundary the message does
  not contain). Gmail files the sent copy under `SENT` itself.[^gmailsend][^uploads][^threads]
- At most 36,700,160 bytes, the method's upload `maxSize` in the discovery
  document; a larger message is refused before any request. One send may
  take up to 300 s, upload included.[^gmailsend][^discovery]
- A send is made once: a 4xx is `Refused`; a 5xx, a timeout, a lost
  connection or an unreadable answer leaves the outcome unknown and is never
  retried by the backend.[^gmailsend]
- `find_sent` is `messages.list` with `q=rfc822msgid:<id>`, label `SENT`,
  Spam and Trash included (a sent message the owner erased still counts);
  any failure is an error, so nothing is sent again until it can tell.[^gmailsend]
- The send-as addresses are the primary one and aliases whose
  `verificationStatus` is `accepted`; a pending one would have its From
  rewritten.[^gmailsend]
- Costs: 100 quota units a send, 5 a search, 1 a send-as listing, taken
  from the same per-user bucket as fetching.[^gquota][^gmailsend] The fake
  Gmail API tests cover all of it without a Google account.[^gmailsend][^gmailcommit]

## The window

`ComposeModel`: R opens the composer under the letter, From the address it
was sent to; w opens new mail with From still to choose and the picker
open. The picker offers the arrival address, the owner's addresses, then
any name at one of the domains. Files are added through the open panel, up
to 25 MB in all. ⌘Enter queues the send for 10 s and puts a replied mat
letter away; Z cancels it and brings back both the draft and the letter. A
refused or failed send reopens the draft as it was; a reply whose letter
leaves the screen moves to the new-mail sheet; a draft that comes back
while another is open waits for it. Nothing written is lost to a hide, a
sync or a banner click.[^window][^maccommit][^proto] Opening the composer costs
3.6 ms of main-thread CPU for w, inside the 4 ms budget for key work, and
5.1 ms for R, over it: R also opens the letter (3.1-3.8 ms on its own). They
had cost 13.2 and 15.6 ms while the composer made a button for every From
address on each open; see [the Mac window](/decisions/mac-window.md).[^measured]

## Checked end to end

Against the local Stalwart through the real core, on 2026-11-24:[^flow]

- A reply from the address the mail was delivered to ("the address it was
  sent to") reached the correspondent's account with `In-Reply-To` equal to
  the letter's `Message-ID`, and the letter was put away.
- A new email sent and taken back within 10 s: nothing reached the
  recipient, no copy in Sent, the entry "taken back, 0 attempts".
- A new email from a name typed at the domain reached the recipient with
  that From.

## What this gives up

- Every send waits at least 10 s before it leaves.
- An entry the server cannot vouch for after 3 days is given up on, and the
  owner looks in Sent; this trades a possible missing send for never a
  duplicate.
- No Cc or Bcc, and no quoted text in a reply.

[^spec]: Doormat spec, Stated items 9 and 10 and "Search, writing and files"
[^proto]: The interaction prototype
[^storeoutbox]: The outbox entries and their states
[^coreoutbox]: Building and keeping a send, reply drafts and sender choices
[^step]: The outbox step of a pass and its never-twice rules
[^local]: The window's writing calls
[^outboxtests]: The outbox against a fake server for every way a send can fail, and the loop's outbox
[^mime]: doormat-mime, its rules and its tests
[^jmapsend]: JMAP sending, identities and find_sent, with the module's notes on Stalwart 0.16
[^jmaptests]: JMAP sending tests
[^jmapcommit]: JMAP: sending, finding sent mail, downloads and identities
[^rfc8621]: RFC 8621, JMAP for Mail
[^gmailsend]: Gmail sending, find_sent, send-as addresses and quota costs
[^gmailcommit]: Gmail: sending through the upload address, finding sent mail, files by part id, send-as addresses and DKIM signatures
[^uploads]: Gmail API, Uploading attachments
[^threads]: Gmail API, Managing threads
[^discovery]: Gmail API discovery document
[^gquota]: Gmail API, Usage limits
[^window]: The composer's model, views and tests
[^maccommit]: Mac: writing, a reply in place and new mail, with take-back of a send
[^flow]: The end-to-end check against the local Stalwart through the real core, 2026-11-24
[^measured]: Measurements on 2026-11-24 on an Apple M4, release test build, copy of the owner's store
