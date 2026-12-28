---
type: Decision
title: Mail goes through a delayed outbox built at queue time, never sent twice and never lost, from the address the mail arrived at and through the account that received it, by JMAP submission from Drafts or the Gmail upload address
description: A send is built by doormat-mime when it is queued and kept, with its draft and files, in the outbox folder beside the database's canonical path, waits 10 s so it can be taken back, and is then sent by the sync side; once its outcome is unknown it is never sent again, only looked for with find_sent for 15 minutes (or, while the server cannot answer, for at most a day) and then ended as "may not have been sent"; only a failure certain to have sent nothing (NotSent, a rate limit, credentials) is retried, for as long as it takes; a failed, unsure or taken-back send keeps its draft until the window has it back, and a draft sent again replaces its kept copy in the transaction that queues it; the draft on screen is saved in the store shortly after each change and at quit, so a quit or a crash never loses it; a reply is from the address the mail was delivered to when the owner sends from it and goes through the account that received it unless that account cannot send as the chosen From, decided by the core when the send is queued; JMAP imports into Drafts with $draft and submits with onSuccessUpdateEmail moving it to Sent (Stalwart 0.16 applies it) in a request that follows no redirect, and find_sent counts only a copy in Sent or one with a submission; Gmail posts the raw message to the upload address.
tags: [sending, outbox, compose, reply, mime, jmap, stalwart, gmail, exactly-once, decision]
status: stable
generated: { by: claude-code/opus, at: "2026-11-24T20:40:00+02:00" }
sources:
  - id: live
    resource: "Sends on the owner's real accounts with the installed build, 2026-11-24, observed directly: the store migrated from schema 8 to 12 with message, queued-action and flag counts unchanged and integrity_check ok; self-sends through the production Stalwart and through Gmail; a From at the owner's domain that is no address on the server; a Ukrainian attachment file name, read at Gmail and at Stalwart"
  - id: review
    resource: "Review of the sending, files and unsubscribe code, 2026-11-24: a send whose sent copy was not found was sent again, a failure before the request could count as unknown, drafts were deleted before the window had them back, the JMAP copy was filed in Sent before submission, the outbox folder followed the path's spelling, and a reply could move to another account that also sends its address"
  - id: review2
    resource: "Second review, 2026-11-24: quitting lost the draft on screen; a draft sent again was queued and its kept copy let go in two steps, the second's error ignored; a JMAP submission followed redirects and a failure after the request was written could read as not sent; a send whose lookups kept failing kept its draft for ever; a reply could go through the previous From's account; an early failure could reopen a draft twice"
  - id: spec
    resource: docs/spec.md
    title: Doormat spec, Stated items 9 and 10 and "Search, writing and files" (one address per site; a reply goes from the address the mail was sent to)
  - id: proto
    resource: prototypes/ux-doormat.html
    title: The interaction prototype; its composer, send, cancelCompose and undo are the behaviour implemented
  - id: storeoutbox
    resource: crates/doormat-store/src/outbox.rs (queue_send_replacing) and crates/doormat-store/src/schema.rs (version 9, the outbox table; version 11, unsure_since, discarded, message_ref)
    title: The outbox entries and their states
  - id: coreoutbox
    resource: crates/doormat-core/src/outbox.rs and crates/doormat-core/src/compose.rs
    title: Building and keeping a send, reply drafts and sender choices
  - id: step
    resource: crates/doormat-core/src/engine/send.rs and crates/doormat-core/src/engine.rs (AccountSync::pass)
    title: The outbox step of a pass and its never-twice rules
  - id: local
    resource: crates/doormat-core/src/local.rs (reply_draft, senders, sending_account, queue_send, queue_send_replacing, save_draft, saved_draft, cancel_outgoing, unfinished_drafts, discard_outgoing, outbox_dir)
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
    resource: crates/doormat-jmap/tests/sending.rs (local Stalwart 0.16) and crates/doormat-jmap/tests/send_failures.rs (fake JMAP server, including a 307 to the same server and to a closed port on the same host)
    title: JMAP sending tests
  - id: jmapcommit
    resource: "commit fd40aa2"
    title: "JMAP: sending, finding sent mail, downloads and identities"
  - id: draftscommit
    resource: "commit c344f7b"
    title: "JMAP: send through Drafts, filed in Sent on submission; find_sent counts only Sent or a submission"
  - id: stalwartsuccess
    resource: "Check on 2026-11-24 against the local Stalwart 0.16 (crates/doormat-jmap/tests/sending.rs): a submission with onSuccessUpdateEmail came back created with undoStatus pending, with an implicit Email/set under the submission's call id whose updated named the email; afterwards it was in Sent only, $draft cleared, $seen set, and EmailSubmission/query by email id listed the submission"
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
    resource: apps/mac/Sources/DoormatKit/Compose/ComposeModel.swift, apps/mac/Sources/Doormat/Compose/, apps/mac/Tests/DoormatKitTests/ComposeModelTests.swift and PanelModelTests.swift (WorkerThreadTests)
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
| What is queued | A send is built with `doormat-mime` when it is queued, files read once, and written to `<database>.outbox/<folder>/message.eml` before its entry is committed. The take-back window and every send exactly those bytes, with the same `Message-ID`; a file moved or changed after Send changes nothing. `<database>` is the canonical path, so the app and the CLI opening one file through a symlink share one folder[^coreoutbox][^review] |
| The draft too | The entry's payload keeps the draft (From, To, subject, text, the replied message, from-arrival) and the folder keeps copies of its files (`files/<n>/<name>`), so a send that does not go out can be rebuilt whole (`Local::unfinished_drafts`)[^coreoutbox] |
| The window | The window queues every send for 10 s (`ComposeModel.sendDelay`); the core rounds the window up to a whole second, never down. `cancel_outgoing` takes an entry back while it is still `Queued`; once it is `Sending` it can no longer be taken back[^window][^local] |
| States | `Queued` → `Sending` → `Sent`, or `Failed` (given up, with a sentence) or `Cancelled`. Finished entries are kept for a week; a failed or taken-back send is kept, files and all, until the window says it has the draft back (`discard_outgoing`, the `discarded` column of schema version 11), and only then pruned. A sent entry's folder goes at once[^storeoutbox][^local] |
| Sent again | A kept draft sent again is queued with the id it replaces (`Local::queue_send_replacing`, `Store::queue_send_replacing`): the new entry and the old one's `discarded` are one durable transaction, so there is never a moment with two copies that could go; an old entry that is itself queued, on its way or sent is refused (`NOT_REPLACEABLE`) and nothing is queued; its folder goes after the commit, its files already copied into the new one[^storeoutbox][^review2] |
| The draft on screen | Kept in the store's settings as the saved draft (`Local::save_draft`, `saved_draft`; one at a time), with the outbox entry it came back from, if any. It goes in the transaction that queues its send (`Replaces::saved_draft`), or when the window removes it[^local][^review2] |
| When it goes | In every pass and every flush, right after the queued actions and before the mailbox refresh and the pull, so the pull reads a server that already has the sent copy. The loop also wakes when the next entry's window ends[^step] |
| The sent copy | Stored at once after a send, so it is in the local store even after a flush with no pull[^step] |
| Refused before it is queued | No From the owner sends from ("Choose who this is from first."), no address to send to ("Add who it is to."), or files over 25 MB in all[^coreoutbox] |

## Never twice, never lost

- An entry is made `Sending`, committed to disk, before any request that
  could send it. After a crash, a timeout, a lost connection, a 5xx or an
  answer that cannot be read it stays `Sending`: its outcome is unknown,
  and it is never sent again. A sent copy may just not be visible yet
  (Gmail) or lie beyond what the server reads (JMAP scans the newest 256 in
  Sent), so "not found" is no proof it did not go.[^step][^review]
- From then on the following passes only ask the server
  (`Backend::find_sent` by `Message-ID`), with the outbox's backoff counted
  from when it became unsure (`outbox.unsure_since`) and the last question
  exactly 15 minutes after (`UNSURE_FOR`). Found, it is sent. Still not
  found then, it ends `Failed` with "It may not have been sent. Look in
  Sent before sending it again." and its draft goes back to the window.
  While the server cannot answer at all, it keeps waiting and asking, for
  at most 24 hours after it became unsure (`UNSURE_GIVE_UP`), and then ends
  the same way, its draft given back.[^step][^review2]
- Only a failure certain to have sent nothing is retried by itself:
  `BackendError::NotSent` (the request that hands the message over was
  never written: the sign-in or token refresh failed, no DNS, no
  connection, a local rate-limit block), `RateLimited`, and refused
  credentials or settings (which also report the account's error). The
  entry goes back to `Queued`, and a retry waits half its age between 30 s
  and 5 min, for as long as it takes; it is never given up on.[^step][^gmailsend][^jmapsend]
- A clear refusal (the server read the message and said no) fails the entry
  at once, with the reason as a sentence, and the draft goes back to the
  window.[^step]
- A failed, unsure or taken-back send keeps its message, its draft and its
  files until the window has the draft back on screen and it was sent
  again, or closed by the owner and its take-back window passed.[^coreoutbox][^window]

The core's tests drive a fake server through every way a send can fail:
a message is delivered at most once, a copy that shows up only on the
fifth question is still found and never sent twice, one that never left
is retried days later, the draft of one never found comes back with its
files, and one whose every question fails comes back a day later.[^outboxtests]

## Who it is from, and to

| Question | Choice |
|---|---|
| A reply's From | The address the mail was delivered to (`Delivered-To`), when the owner sends from it (`from_is_arrival`); else the first To or Cc address the owner sends from; else none, and the window opens the picker[^local] |
| A reply's To and subject | Its Reply-To, else its From. The subject gains "Re: " once: none is added when it already starts with one. `In-Reply-To` and `References` name the replied message; on the same account the reply keeps its thread id[^coreoutbox] |
| The choices (`senders`) | Every account's address, then the identities the provider lists (read by the sync at most once a day, a failure tried again an hour later), then the addresses on the owner's domains that mail arrived at (at most 200, read through the index `message_details_delivered`), no address twice[^local][^step] |
| Any name at a domain | A domain an account sends any name of: a JMAP wildcard identity (`*@domain`), or a domain set with `doormat account domains <id> <domain>…`. Gmail accounts send only from their verified addresses[^coreoutbox] |
| Which account sends | Decided by the core when the send is queued, from the From and the receiving account, never from an account the window worked out for an earlier From (`Draft.account` is not read): for a reply, the account that received the message, so it stays in its thread even when another account also sends that address (its own address being an alias of the receiving Gmail account, say); a From the receiving account cannot send as moves the reply to the account that can (`Local::sending_account`), and the window says so in a toast. New mail: the account that lists the address, else the one whose domain it is at. A reply's kept draft remembers the receiving account (`receiving` in the payload), not the account its last attempt went through[^coreoutbox][^review][^review2] |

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

One request after the upload: the blob is imported into Drafts with
`$draft` and `$seen`, and an `EmailSubmission` is created for it whose
`onSuccessUpdateEmail` moves it from Drafts to Sent and clears `$draft`
(RFC 8621 sections 6 and 7). Stalwart 0.16 applies it within the same
request and answers with an implicit `Email/set` under the submission's
call id; when a server does not report the move, a second call makes
it.[^jmapsend][^rfc8621][^stalwartsuccess][^draftscommit] So a copy in Sent
is always one the server submitted.

- Nothing can have gone out before that request: a failure up to it (the
  session, the identities, the upload, no connection) is `NotSent`; a blob
  the server reads and will not take (a 4xx to the upload) is `Refused`.
- The requests that import and submit follow no redirect (a 307 or 308
  would write the submission a second time), on an HTTP client of their
  own (`Client::request_checked`); a redirect answer is `Network`.
- From that request on, a lost, cut-off or server-error answer is
  `Network` (outcome unknown); only a connection never made counts as
  never written. Only an answer in which the server says it
  did not submit is `Refused`; then the Drafts copy is destroyed and the
  answer to the destroy is checked, so a leftover is reported, never
  assumed gone.[^jmapsend][^jmaptests][^review2]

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
256 messages in Sent and the newest 64 in Drafts, because Stalwart 0.16
does not index headers for search unless `indexEmailFields` lists
`headers`, which it does not by default.[^jmapsend][^jmapcommit] It counts
a copy only when it is in Sent or has an `EmailSubmission`
(`EmailSubmission/query` by email id): a submitted copy still in Drafts is
moved to Sent and counted; a `$draft` copy with no submission is a leftover
of an attempt that never submitted, and is destroyed and not
counted.[^jmapsend][^draftscommit]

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
- A send is made once: a 4xx is `Refused`; a token refresh that failed, a
  local rate-limit block, or a connection never made is `NotSent`; a 5xx, a
  timeout, a lost connection or an unreadable answer leaves the outcome
  unknown and is never retried by the backend.[^gmailsend]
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
was sent to; w opens new mail with From still to choose and the keys there.
From offers only the accounts' own addresses (in a reply, the arrival
address first); typing finds any other by the start of a word, six at most,
and offers the typed name at each of the owner's domains as a new address
(`senderOptions`). Every address the owner ever got mail at used to be a
button on the page: 35 of them, which hid the fields and which the owner
could not use. Esc clears what is typed, then leaves a change of sender,
and only then closes the draft; the close button closes it at once. Files are added through the open panel, up
to 25 MB in all. ⌘Enter queues the send for 10 s and puts a replied mat
letter away; Z cancels it and brings back both the draft and the letter. A
refused or failed send reopens the draft as it was, its files then the
copies the core kept; a send queued before the app started that fails now
reopens at once; a failure heard before the queue's own answer reopens the
draft once, whichever comes first; drafts left from before the app started
wait quietly and the newest opens when the panel is next shown, saying why.
A kept draft sent again goes with the id it replaces; one closed with Esc
is let go (`discardOutgoing`) once its "Draft closed." take-back window
(the toast's 10 s) passed, and a discard the core refuses is said, the
draft then coming back at the next start. The draft on screen (new, a
reply, or one that came back, with its edits) is written to the core on
the worker half a second after the last change and at quit
(`saveForQuit`, before the quit's wait for queued calls), and opens when
the panel is first shown after a restart ("Back in your draft."), in
place of its older kept copy; a send writes it once more before queueing,
so a queue that fails just before a quit still leaves it; it goes with its
queued send, or when closed past its take-back window. A reply whose
letter leaves the screen moves to the new-mail sheet; a draft that comes
back while another is open waits for it. Nothing written is lost to a
hide, a sync, a banner click, a failed send, a quit or a crash. Every core call that reads files or writes the outbox runs on the
worker queue, never the main thread (checked by a test).[^window][^maccommit][^proto] Opening the composer costs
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

## Checked on the owner's accounts

With the installed build, on the owner's real store and accounts, on
2026-11-24. The store first migrated from schema version 8 to 12 with its
message, queued-action and flag counts unchanged and `integrity_check`
ok.[^live]

- A send to the owner's own address through the production Stalwart, and
  one through Gmail, each went on the first attempt and left a copy in Sent.
- A send through the production Stalwart with a From that is no address
  anywhere on the server (a made-up name at the owner's domain) was
  accepted and arrived at Gmail with SPF pass, so any name at a domain needs
  no setting on the server.
- A file whose name is Ukrainian (UTF-8) arrived with its name intact at
  Gmail and at Stalwart.

Not checked live yet:

- Whether Gmail keeps the client's `Message-ID`, and how soon
  `rfc822msgid:` finds a message just sent. The lookup after an unknown
  outcome depends on both.
- Everything on screen (the board, search, the composer, Quick Look,
  typing with input methods) has been exercised only by tests and the
  bench-driven flow, not looked at by the owner.

## What this gives up

- Every send waits at least 10 s before it leaves.
- A send whose outcome is unknown and whose copy the server does not show
  within 15 minutes (or that the server cannot look for within a day) is
  not sent again: its draft comes back and the owner looks in Sent. This
  trades a possible missing send for never a duplicate.
- One draft is saved at a time: a second draft opened while an older
  saved one has not been shown again (the panel not opened since the
  start) takes its place.
- A JMAP server whose API URL redirects cannot send.
- No Cc or Bcc, and no quoted text in a reply.

[^review]: Review of the sending, files and unsubscribe code, 2026-11-24
[^review2]: Second review, 2026-11-24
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
[^draftscommit]: JMAP: send through Drafts, filed in Sent on submission; find_sent counts only Sent or a submission
[^stalwartsuccess]: Check on 2026-11-24 against the local Stalwart 0.16: onSuccessUpdateEmail applied in the same request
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
[^live]: Sends on the owner's real accounts with the installed build, 2026-11-24
