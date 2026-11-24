---
type: Decision
title: Junk rows say why from the receiving server's own verdict, and one-click unsubscribe is offered only for junk the server received itself whose single, signed headers prove the link is the sender's own and reaches only a public HTTPS host
description: Junk reasons come from the provider's verdict headers (Stalwart's X-Spam-Result rules with scores and X-Spam-Score, Gmail's SPF, DKIM and DMARC results, Microsoft's X-Forefront-Antispam-Report) and only the receiving server's own Authentication-Results is believed (Gmail the topmost with authserv-id exactly mx.google.com; JMAP the topmost only, only when its authserv-id is the host of the session's apiUrl, and only with a Received line by that host above it, so mail imported rather than received gets no verdict); an unsubscribe is offered only for junk with exactly one List-Unsubscribe and one List-Unsubscribe-Post (an empty extra instance counts as one), an https RFC 8058 one-click link to an ordinary public host name on port 443, an aligned DKIM pass whose signature covers both, and DMARC not failing, and schema version 12 forgot every offer stored under older rules; queueing it and moving the message to Trash are one transaction, refused unless the message is still in Junk with no unsubscribe queued, and taking it back or giving it up moves the message back to Junk in the transaction that ends it; doormat-net sends it only to public addresses, follows no redirect, and counts only a 2xx as done.
tags: [junk, spam, unsubscribe, dkim, dmarc, authentication-results, stalwart, gmail, security, decision]
status: stable
generated: { by: claude-code/opus-5-5, at: "2026-11-24T23:30:00+02:00" }
sources:
  - id: review
    resource: "Review of the sending, files and unsubscribe code, 2026-11-24: a repeated List-Unsubscribe header kept only the first, imported JMAP mail could carry its own trusted verdict, the unsubscribe and its erase were two transactions, and the request followed redirects"
  - id: review2
    resource: "Second review, 2026-11-24: an empty second List-Unsubscribe was dropped before counting, offers decided by older rules stayed queueable, and an unsubscribe that failed or was cancelled after a restart left its message in Trash"
  - id: migration
    resource: crates/doormat-store/src/schema.rs (version 12 and its test version_twelve_forgets_unsubscribe_offers_and_nothing_else)
    title: Schema version 12 forgets every stored unsubscribe offer
  - id: rulescommit
    resource: "commit fce6c67"
    title: "Junk: no unsubscribe when either List-Unsubscribe header appears twice, nor for mail the server did not receive itself"
  - id: spec
    resource: docs/spec.md
    title: Doormat spec, Stated item 6 and "Constraints found in research" (spam reasons per provider; unsubscribing tells the sender the address is live)
  - id: mapping
    resource: /research/server-state-mapping.md
    title: Server state mapping, spam reporting, reasons and unsubscribe
  - id: stalwartres
    resource: /research/stalwart-jmap-behaviour.md
    title: What Stalwart 0.16 does that a JMAP client must handle (spam headers, session URLs from its hostname)
  - id: junk
    resource: crates/doormat-text/src/junk.rs
    title: doormat_text::junk, reasons and unsubscribe, with its tests
  - id: robust
    resource: crates/doormat-text/tests/until_junk_robust.rs
    title: Hostile and random input for find_until and the junk module
  - id: textcommits
    resource: "commits ed7938a and a6bcfb5"
    title: "Text: until dates, junk reasons and a trustworthy one-click unsubscribe; Text: unsubscribe only when the signature that passed covers it, to a public host"
  - id: gmailar
    resource: crates/doormat-gmail/src/convert.rs (GOOGLE_AUTHSERV_ID) and crates/doormat-net/src/lib.rs (trusted_authentication_results)
    title: Gmail keeps the topmost Authentication-Results written by mx.google.com
  - id: jmapar
    resource: crates/doormat-jmap/src/convert.rs (receivers_verdict, test only_the_receiving_servers_authentication_results_count)
    title: JMAP believes only the topmost Authentication-Results, under the server's own name
  - id: forged
    resource: crates/doormat-jmap/tests/stalwart.rs (a_senders_forged_authentication_results_are_never_used)
    title: A forged Authentication-Results delivered to the local Stalwart is never used
  - id: arcommit
    resource: "commit b69d3aa"
    title: "JMAP: believe only the topmost Authentication-Results, under the server's own name"
  - id: checks
    resource: "Checks on 2026-11-24 while building the Authentication-Results rule: every stored Authentication-Results of the JMAP account in a copy of the owner's store (951 messages), the local Stalwart 0.16's session and the headers it writes, and a message carrying a forged Authentication-Results delivered to it over SMTP"
  - id: net
    resource: crates/doormat-net/src/unsubscribe.rs and crates/doormat-net/tests/unsubscribe.rs
    title: The one-click request, its limits, and its tests against a local sink
  - id: netcommit
    resource: "commit 379f3ec"
    title: "Net: a one-click unsubscribe that reaches only public HTTPS hosts"
  - id: compose
    resource: crates/doormat-core/src/compose.rs, crates/doormat-core/src/local.rs (queue_unsubscribe, cancel_outgoing) and crates/doormat-store/src/outbox.rs (Store::queue_unsubscribe)
    title: Queuing an unsubscribe with the erase, and taking it back
  - id: step
    resource: crates/doormat-core/src/engine/send.rs (unsubscribe_entry) and crates/doormat-core/tests/outbox.rs, loop_outbox.rs
    title: The outbox step's unsubscribe and its tests
  - id: rfc8058
    resource: https://www.rfc-editor.org/rfc/rfc8058.html
    title: RFC 8058, Signaling One-Click Functionality for List Email Headers
  - id: rfc8601
    resource: https://www.rfc-editor.org/rfc/rfc8601.html
    title: RFC 8601, Message Header Field for Indicating Message Authentication Status
  - id: window
    resource: apps/mac/Sources/DoormatKit/Junk/JunkModel.swift, apps/mac/Sources/DoormatKit/Junk/JunkText.swift, apps/mac/Tests/DoormatKitTests/JunkModelTests.swift
    title: The junk list's unsubscribe, its wording and tests
  - id: flow
    resource: apps/mac/test-flow.sh (with tools/server.py)
    title: The end-to-end check against the local Stalwart through the real core, 2026-11-24
---

# Junk rows say why from the receiving server's own verdict, and one-click unsubscribe is offered only when it is provably the sender's own link

Spam is seen all the time without opening it, and for each one the owner
wants to unsubscribe or to know why it was marked.[^spec] Unsubscribing tells
the sender the address is live, so it is right only for senders who are who
they claim to be.[^spec][^mapping]

## Why a message is junk

`doormat_text::junk::reasons` reads only stored headers, at sync and at
reconvert, into the row's reason line (`messages.junk_why`, "Gmail: SPF
pass") and the open letter's full list.[^junk]

| Provider | Reasons | Row line |
|---|---|---|
| JMAP (Stalwart) | The rules of `X-Spam-Result` with a positive score, highest first, at most 12, "NAME (3.50)", then "score 8.50" from `X-Spam-Score` | Stalwart: the top rule, else the score |
| Gmail | "Gmail does not say why", then SPF (the `smtp.mailfrom` check when there are several), DKIM (a pass first, with its domain) and DMARC; a method with no result reads "none" | Gmail: the first failing result, else the SPF line |
| Microsoft | "Category: BULK" and "Verdict: spam (SFV:SPM)" from `X-Forefront-Antispam-Report`, then "SPF pass, DKIM none" | Microsoft: the first of them |

Gmail gives no spam verdict header, only authentication results.[^spec][^junk]
Every header is parsed defensively (folding, nested comments, quoted
strings, several results per method, any size): work is capped, nothing
panics, and anything that does not parse cleanly counts as absent.[^junk][^robust]

## Which Authentication-Results is believed

A sender can put any `Authentication-Results` into its mail, and both the
reasons and the unsubscribe offer trust what it says, so only the receiving
server's own counts.[^arcommit][^rfc8601]

- **Gmail:** the topmost one whose authserv-id is `mx.google.com`.[^gmailar]
- **JMAP:** the topmost one only, only when its authserv-id is the
  server's own name as its session gives it, the host of the session's
  `apiUrl`, and only when a `Received` line whose `by` host is that name
  stands above it (comments and the `from` clause are skipped). Without
  that name nothing is believed. The converter fetches the ordered
  `headers` property for this.[^jmapar][^rulescommit]

What the JMAP rule rests on:[^checks][^arcommit]

- On a copy of the owner's store, every stored `Authentication-Results` of
  the JMAP account (951 messages) has one authserv-id, the server's
  configured host name.
- On the local Stalwart 0.16 the session's `apiUrl` host and the authserv-id
  it writes are the same name; Stalwart builds session URLs from its
  hostname.[^stalwartres]
- Stalwart prepends its own `Authentication-Results` on every SMTP delivery
  and keeps the ones the sender wrote, even under its own name, as a
  delivered message carrying a forged one showed. So only the topmost is
  believed.[^forged]
- Stalwart writes its `Received` line, then its verdict, on top of every
  SMTP delivery, as a real delivery showed; mail imported with JMAP
  `Email/import` gets neither. So imported mail, whose headers are all the
  message's own, gets no verdict from them and no unsubscribe offer; its
  Stalwart reasons (`X-Spam-Result`) do not read that header and still
  show.[^rulescommit]
- Only the `by` host of a `Received` line counts: its `from` clause is the
  sender's to word.

The convert test covers look-alike names, a copy under the server's name
below the server's own, a sender's verdict on top, and imported mail with
no `Received` of the server's above it; the Stalwart test delivers a forged
verdict and checks it is never used.[^jmapar][^forged][^rulescommit]

## When unsubscribe is offered

`doormat_text::junk::unsubscribe` gives the URL only when all of these
hold, and the core queues it only for a message in Junk:[^junk][^compose][^textcommits]

- `List-Unsubscribe` and `List-Unsubscribe-Post` each appear exactly once
  in the message. Both converters store every instance, unfolded, one per
  line, an empty instance as an empty line (`doormat_net::header_instances`),
  and a value holding more than one gets no offer: which one a page would
  act on is not certain. Nothing is trimmed before counting, so an empty
  first or last instance is a second header too.[^rulescommit][^review][^review2]
- `List-Unsubscribe` has an `https:` URL, the first one used, at most 2048
  characters. A `mailto:` one is never used and alone never counts; `http:`
  never.
- Its host is an ordinary public host name: letters, digits and inner
  hyphens, at least two labels, no trailing dot; never an IP literal in any
  spelling (`192.0.2.1`, `127.1`, `0177.0.0.1`, `0x7f.0.0.1`, `2130706433`,
  brackets); never `localhost` or a name under `.local`, `.internal`,
  `.lan`, `.localdomain` or `.arpa`; no user part; no port but `:443`.
- `List-Unsubscribe-Post` is exactly `List-Unsubscribe=One-Click` (RFC
  8058).[^rfc8058]
- The believed `Authentication-Results` has `dkim=pass` whose domain is
  aligned with the `From` domain (the same, or a parent of it: relaxed), and
  DMARC did not fail.
- The signature that passed covers both `List-Unsubscribe` and
  `List-Unsubscribe-Post` in its `h=` list. When the result names one stored
  signature of its domain uniquely (`header.s`, `header.b` of at least 8
  characters), that one must; otherwise every stored signature of that
  domain must; when it names none of them, nothing is offered.
- Every stored signature is readable, and at most 16 are stored: one that
  cannot be read might be the one that passed. No signatures, no offer.

The text converter's version covers this rule, so a change to it reworks
the stored offers (see [the text converter](/decisions/text-converter.md)).
Schema version 12 set every stored offer to none and changed nothing else:
the headers older rules stored cannot tell what they dropped, so no offer
they decided may be queued; a message gets its offer back when it is
fetched again.[^migration][^review2]

## The request

Unsubscribing goes through the outbox like a send: the message is erased at
once (queued for the server like any erase) and the one-click request waits
10 s. Queueing the request and the erase are one durable transaction
(`Store::queue_unsubscribe`), refused when the message is no longer in Junk
or already has an unsubscribe queued or on its way (`outbox.message_ref`,
schema version 11). Taking it back cancels the entry and moves the
message back to Junk in the same transaction. A refusal fails it at once;
an unanswered request is tried again with the outbox's backoff and given
up after a day; giving up moves the message back to Junk in the
transaction that ends the entry, and the same outbox step sends that move
to the server (a take-back's move goes with the flush `cancelOutgoing`
asks for). So the core itself puts it back, whether
or not a window is there to hear (a quit and a restart in between), and
leaves it where it is if the owner has moved it out of Trash
since.[^compose][^step][^review][^review2]

`doormat-net` makes the request so that a link in junk can never reach the
owner's own network or send what the owner did not mean:[^net][^netcommit]

- One HTTPS `POST` with the body `List-Unsubscribe=One-Click`
  (`application/x-www-form-urlencoded`) and the user agent: no cookies (the
  HTTP stack has no cookie store), no credentials, no `Referer`, no proxy.
- The host is resolved first, and if any address it resolves to is not
  public (loopback, private, link-local, carrier-grade NAT, documentation,
  multicast, reserved, or an IPv6 form of one), nothing connects. The
  connection uses exactly the addresses checked.
- No redirect is followed: RFC 8058 has the sender's own link take the
  request.
- 10 s for the whole request, at most 16 KiB of the answer read.
- A 2xx is done. Any other answer (a redirect, a 4xx, a 429, a 5xx) or a
  host that is not public is a failure that is not asked again: the page
  answered, and not with done. Only no answer at all (a timeout, no
  network) is tried again.[^net][^review]

The app always uses the strict policy. A test-only policy also allows plain
`http:` and loopback, never an IP literal, a private or a link-local
address; the net tests use it to reach a local sink and check that the
strict policy refuses that sink.[^net]

## The window

`JunkModel`: junk rows show the sender lighter, one reason line and the
"can unsubscribe" tag; the open junk letter lists every reason; the heading
reads "Junk · N · look once, then it goes by itself". U on junk without a
trustworthy unsubscribe only says why it is not offered. Otherwise the
message leaves the list at once; Z within the delay cancels the request and
puts it back in Junk, and if the request has already gone, Z still puts it
back and says so. A request that fails later is back in Junk already (the
core moved it); the window that queued it reads the list again and says
why.[^window]

## Checked end to end

Against the local Stalwart through the real core, on 2026-11-24, from a junk
mail with a trustworthy one-click link: offered, erased at once and in Trash
on the server, the request queued; taken back within the delay, back in
Junk, the entry "taken back, 0 attempts", and still not sent past the
delay.[^flow] The flow's junk mail is imported by `tools/server.py`, which
writes a `Received` line by the server's name and then the verdict on top,
as Stalwart does on delivery; a real SMTP delivery cannot stand in, since
Stalwart would check the made-up DKIM signature against DNS. The check stops at the queued request: the core sends a
one-click request only to an HTTPS host on port 443 with a public address,
so no local sink can receive it; the core's and the net crate's tests cover
the request itself against a local sink through the test-only
policy.[^flow][^net][^step]

## What this gives up

- Junk from honest senders who sign without covering the unsubscribe headers,
  repeat a header, or link to `http:` or a non-default port, gets no offer.
- Junk stored before schema version 12 has no offer until it is fetched
  again. A later change of the text converter would reconvert offers from
  the headers stored for it, which older converters may have stored
  without their extra instances or the `Received` lines.
- A JMAP server whose session host differs from the name it writes as
  authserv-id gets no reasons from authentication results and no offers.
- No backend reads Microsoft mail; the Microsoft rule is exercised only by
  its tests and `eval --junk`.

[^review]: Review of the sending, files and unsubscribe code, 2026-11-24
[^review2]: Second review, 2026-11-24
[^migration]: Schema version 12 forgets every stored unsubscribe offer
[^rulescommit]: Junk: no unsubscribe when either List-Unsubscribe header appears twice, nor for mail the server did not receive itself
[^spec]: Doormat spec, Stated item 6 and "Constraints found in research"
[^mapping]: Server state mapping, spam reporting, reasons and unsubscribe
[^stalwartres]: What Stalwart 0.16 does that a JMAP client must handle
[^junk]: doormat_text::junk, reasons and unsubscribe, with its tests
[^robust]: Hostile and random input for find_until and the junk module
[^textcommits]: Text: until dates, junk reasons and a trustworthy one-click unsubscribe; Text: unsubscribe only when the signature that passed covers it, to a public host
[^gmailar]: Gmail keeps the topmost Authentication-Results written by mx.google.com
[^jmapar]: JMAP believes only the topmost Authentication-Results, under the server's own name
[^forged]: A forged Authentication-Results delivered to the local Stalwart is never used
[^arcommit]: JMAP: believe only the topmost Authentication-Results, under the server's own name
[^checks]: Checks on 2026-11-24 while building the Authentication-Results rule
[^net]: The one-click request, its limits, and its tests against a local sink
[^netcommit]: Net: a one-click unsubscribe that reaches only public HTTPS hosts
[^compose]: Queuing an unsubscribe with the erase, and taking it back
[^step]: The outbox step's unsubscribe and its tests
[^rfc8058]: RFC 8058, Signaling One-Click Functionality for List Email Headers
[^rfc8601]: RFC 8601, Message Header Field for Indicating Message Authentication Status
[^window]: The junk list's unsubscribe, its wording and tests
[^flow]: The end-to-end check against the local Stalwart through the real core, 2026-11-24
