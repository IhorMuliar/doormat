---
type: Finding
title: What Stalwart 0.16 does that a JMAP client must handle
description: Stalwart 0.16 indexes receivedAt asynchronously so sorted and filtered queries are wrong for a moment after new mail, records the catch-all target rather than the original recipient in Delivered-To, writes X-Spam-Result/X-Spam-Score/X-Spam-Status and $junk, creates no archive mailbox by default, builds session URLs from its hostname, accepts app passwords over HTTP Basic, and bans by the address it sees, which behind a proxy is the proxy's.
tags: [stalwart, jmap, mail, sync, spam, auth, proxy]
status: stable
generated: { by: claude-code/opus-5-5, at: "2026-11-23T11:20:22Z" }
stale_after: "2027-05-23T00:00:00Z"
sources:
  - id: tests
    resource: "Integration tests in crates/doormat-jmap/tests/stalwart.rs against stalwartlabs/stalwart:v0.16 (Stalwart Server v0.16.27, local Docker, dev/stalwart/), 2026-11-23"
    title: doormat-jmap integration tests
  - id: probes
    resource: "Manual JMAP and SMTP probes (curl, Rust probe tests since removed) against the same local v0.16.27 server, 2026-11-23"
    title: Manual probes of the local Stalwart
  - id: envvars
    resource: https://stalw.art/docs/configuration/environment-variables
    title: Stalwart environment variables - Public URLs
  - id: folders
    resource: https://stalw.art/docs/email/settings/imap
    title: Stalwart IMAP and POP3 settings - Default folders
  - id: apppw
    resource: https://stalw.art/docs/auth/authentication/app-password
    title: Stalwart app passwords
  - id: twofa
    resource: https://stalw.art/docs/auth/authentication/2fa
    title: Stalwart two-factor authentication
  - id: autoban
    resource: https://stalw.art/docs/server/auto-ban
    title: Stalwart auto-ban
---

# What Stalwart 0.16 does that a JMAP client must handle

Observed on Stalwart Server v0.16.27 unless a documentation page is cited.

## The receivedAt index lags behind new mail

For a short time after a batch of messages is created, the index behind
`receivedAt` sorting and filtering does not contain them yet:[^probes]

| Case | Sorted `Email/query` | Filtered (`before`) query | Correct after |
|---|---|---|---|
| 23 messages, first mail of a new account | Every id, in id order, not by date | 0 of 13 matching | under 260 ms |
| 60 messages into an existing account | Every id, wrong order | 38 of 51 | under 121 ms |
| 3 + 2 messages into an existing account | Correct | Correct | at once |

A query with neither sort nor filter returns every id at once. A paged
newest-first listing that starts inside the lag can therefore skip messages
that existed before it began; the full-listing test lost messages that way
until the listing waited for the counts with and without the index to
agree.[^tests] Separately, `limit: 0` returns every id rather than none.[^probes]

## Delivered-To and the envelope recipient

Stalwart prepends `Delivered-To:` on local delivery:[^tests]

| Delivered to | `Delivered-To` holds |
|---|---|
| The account's own address | That address |
| An alias of the account | The alias |
| An unknown address taken by the domain's catch-all | The catch-all target (the account's address); the original recipient is not recorded |

Its `Received:` header has no `for` clause, so for catch-all mail the
original address is only in To/Cc, and is lost when it came by Bcc.[^tests]

## Spam verdict

Inbound mail gets `X-Spam-Status: Yes|No`, `X-Spam-Result` listing every
matched rule with its score (`DMARC_POLICY_REJECT (4.00), ...`) and
`X-Spam-Score: spam, score=13.69`. Mail filed in Junk also gets the `$junk`
keyword. `Authentication-Results` from Stalwart is the topmost instance.
Mail from a Docker bridge address with no reverse DNS and failing SPF scores
above 13 and lands in Junk.[^tests]

## No archive mailbox by default

- A new account gets Inbox, Junk Mail, Deleted Items, Drafts and Sent Items,
  and no mailbox with role `archive`.[^tests] One is created for new accounts
  only if the `defaultFolders` setting lists it.[^folders]
- Creating a mailbox whose name a sibling already has fails with
  `alreadyExists` and that sibling's `existingId`.[^probes]
- Giving a second mailbox the `archive` role is refused with
  `invalidProperties` ("A mailbox with role 'archive' already exists").[^probes]
  Two concurrent creates were not tested; clients treat a duplicate archive as
  possible.

## Changes and states

`Email/changes` from a malformed state answers `invalidArguments`; from a
well-formed state the server cannot replay (e.g. `szzzzz`) it answers
`cannotCalculateChanges`. `maxChanges` is honoured with `hasMoreChanges`.[^probes]

## Session URLs behind a reverse proxy

`apiUrl`, `downloadUrl`, `uploadUrl` and `eventSourceUrl` are absolute and
built from `STALWART_PUBLIC_URL`, else `https://<defaultHostname>`.[^envvars]
A server reached at `http://127.0.0.1:18080` with hostname
`mail.doormat.test` advertises `https://mail.doormat.test/jmap/`, so a client
must either trust that or move it onto the origin it connected to.[^tests]
An unauthenticated `GET /jmap/session` answers 200 with no accounts.[^probes]

## Sign-in

- HTTP Basic accepts the account's address or its bare name, with the
  password or an app password.[^probes] App passwords (`app_...`, shown once
  at creation, revocable, optionally IP-limited or expiring) work on every
  password protocol including JMAP Basic.[^apppw]
- On an account with two-factor authentication, Basic with the main password
  always fails; only app passwords work there.[^twofa]
- Failed sign-ins ban the client address after 100 a day, permanently by
  default. Behind a reverse proxy that address is the proxy's unless the
  client IP is taken from a forwarding header, so one client retrying a wrong
  password can lock out every user.[^autoban]

[^tests]: doormat-jmap integration tests
[^probes]: Manual probes of the local Stalwart
[^envvars]: Stalwart environment variables - Public URLs
[^folders]: Stalwart IMAP and POP3 settings - Default folders
[^apppw]: Stalwart app passwords
[^twofa]: Stalwart two-factor authentication
[^autoban]: Stalwart auto-ban
