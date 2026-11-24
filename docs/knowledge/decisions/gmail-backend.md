---
type: Decision
title: The Gmail backend maps labels onto roles with a synthetic archive, lists while it replays history, fetches at Google's quota pace, signs in with PKCE on a loopback redirect through a named client per account, and wakes on an IMAP IDLE connection
description: doormat-gmail is a hand-written Gmail API v1 client on the shared reqwest stack that talks to Google over HTTPS only; INBOX, SPAM, TRASH, SENT and DRAFT are roles, user labels are Other, and a synthetic DOORMAT_ARCHIVE holds whatever is in none of INBOX, SPAM, TRASH; moves change only those place labels, so the owner's labels survive; changes(None) reads the history id before the first page and every listing call first catches up with the history, stepping back after deletions, and the engine checks every finished listing against an id-only one, so mail deleted while the listing pages cannot cost another message; full fetches cost 60 quota units against 6,000 per user per minute, and no minute spends more than 5,700, so a first sync runs at about 90 messages a minute (10,000 in about 1 h 50 min, 50,000 in about 9 h 15 min) in passes of about 60 s; a pause Google asks for holds the account across passes; text parts arrive already converted to UTF-8 and headers decoded; OAuth clients are stored by name, one per Google account, each account records its own, and a token is only refreshed through the client that issued it; a sign-in is checked against users.getProfile before anything is stored; refresh tokens live in the Keychain under the address, wrapped as a Google sign-in naming its client and the scopes granted, and a refused one reads "Sign in again for <address>"; sign-ins ask for https://mail.google.com/, which Gmail's IMAP needs for the instant-mail IDLE connection to imap.gmail.com:993, and an account granted only gmail.modify by an earlier build is polled until `doormat account reauth`.
tags: [gmail, google, oauth, pkce, sync, quota, labels, imap, push, decision]
status: stable
generated: { by: claude-code/opus-5-5, at: "2026-11-24T21:00:00+02:00" }
stale_after: "2027-05-23T00:00:00Z"
sources:
  - id: brief
    resource: "Owner's brief for the Gmail backend, 2026-11-23: unified inbox across Gmail, Workspace and JMAP accounts; labels to roles with a synthetic archive, keeping user labels; capture the history id before listing; 404 is an expired cursor; full-format fetch within quota; PKCE loopback sign-in in three modes; refresh token in the Keychain; no live Google calls in this step"
  - id: sync
    resource: https://developers.google.com/workspace/gmail/api/guides/sync
    title: Gmail API, Synchronize clients with Gmail (full sync, history, 404 means full sync)
  - id: history
    resource: https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.history/list
    title: Gmail API, users.history.list (records after startHistoryId, chronological; valid at least a week, rarely only hours)
  - id: list
    resource: https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.messages/list
    title: Gmail API, users.messages.list (maxResults up to 500, opaque pageToken, includeSpamTrash)
  - id: listguide
    resource: https://developers.google.com/workspace/gmail/api/guides/list-messages
    title: Gmail API, List Gmail messages (reverse chronological order)
  - id: filtering
    resource: https://developers.google.com/workspace/gmail/api/guides/filtering
    title: Gmail API, Search and filter messages (no documented exact-time query form)
  - id: nylas
    resource: https://developer.nylas.com/docs/cookbook/email/gmail-api-pagination-sync
    title: Nylas cookbook, Gmail pagination and sync (Google does not document page tokens under concurrent change)
  - id: message
    resource: https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.messages
    title: Gmail API, Message and MessagePart resources (internalDate, immutable partId, attachmentId)
  - id: labels
    resource: https://developers.google.com/workspace/gmail/api/guides/labels
    title: Gmail API, Manage labels (system labels and which can be applied by clients)
  - id: trash
    resource: https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.messages/trash
    title: Gmail API, users.messages.trash
  - id: quota
    resource: https://developers.google.com/workspace/gmail/api/reference/quota
    title: Gmail API, Usage limits (6,000 units per user per minute; messages.get full 60, list 5, history 2, modify 5, trash 20, untrash 5, attachments.get 20)
  - id: batch
    resource: https://developers.google.com/workspace/gmail/api/guides/batch
    title: Gmail API, Batch requests (n requests count as n; at most 50 recommended)
  - id: errors
    resource: https://developers.google.com/workspace/gmail/api/guides/handle-errors
    title: Gmail API, Resolve errors (401 refresh, 403 reasons, 429, 5xx, exponential backoff)
  - id: native
    resource: https://developers.google.com/identity/protocols/oauth2/native-app
    title: Google, OAuth 2.0 for Desktop Apps (PKCE S256, loopback redirect, token endpoint, invalid_grant, refresh tokens always returned)
  - id: access
    resource: /mail/third-party-client-access.md (personal knowledge bundle)
    title: What a self-built mail client needs to reach Gmail (gmail.modify is restricted; publish the app unverified for lasting tokens)
  - id: code
    resource: crates/doormat-gmail/src/ (labels.rs, backend.rs, client.rs, quota.rs, auth.rs, oauth.rs, endpoints.rs, push.rs, imap.rs, mime.rs, convert.rs, charset.rs), crates/doormat-net/src/lib.rs, crates/doormat-core/src/google.rs, crates/doormat-core/src/syncer.rs, crates/doormat-core/src/engine.rs, crates/doormat-store/src/actions.rs
    title: The backend, the shared HTTP crate, the core's Google module and connector, the store's label-keeping moves
  - id: tests
    resource: crates/doormat-gmail/tests/ (fake/mod.rs, fake/imap.rs, backend.rs, oauth.rs, imap.rs), crates/doormat-core/tests/gmail.rs, crates/doormat-core/tests/gmail_push.rs, crates/doormat-core/tests/engine.rs
    title: Tests against an in-process fake Gmail API and token endpoint (as strict as the live run recorded Gmail to be); no Google account
  - id: review
    resource: "Independent review of the Gmail support, 2026-11-23: a sign-in for the wrong account could store a renewed token under another address; a deletion during the last listing page could skip mail; a rejected page token, a body part's 404 and a refused action could wedge or mislead; pacing could exceed the per-minute quota; endpoints, the OAuth callback and client names were not held to Google"
  - id: xoauth2
    resource: https://developers.google.com/workspace/gmail/imap/xoauth2-protocol
    title: Gmail, OAuth 2.0 mechanism (IMAP, POP and SMTP need https://mail.google.com/)
  - id: imapsmtp
    resource: https://developers.google.com/workspace/gmail/imap/imap-smtp
    title: Gmail, IMAP, POP and SMTP (imap.gmail.com, port 993, implicit TLS)
  - id: watch
    resource: https://developers.google.com/workspace/gmail/api/reference/rest/v1/users/watch
    title: Gmail API, users.watch (the topic's project must match the calling project)
  - id: pubsuberr
    resource: https://docs.cloud.google.com/pubsub/docs/reference/error-codes
    title: Pub/Sub error codes (billing not enabled is FAILED_PRECONDITION)
  - id: gbrief
    resource: "Owner's brief for instant Gmail mail, 2026-11-24: no Pub/Sub (billing with a payment card on every project declined); IMAP IDLE as a wake-up signal; mail.google.com for new sign-ins and re-sign-ins; the granted scope stored with each token; old-scope accounts polled, not an error"
  - id: live
    resource: "Live verification on 2026-11-23 against one personal Gmail account (about 475 messages including Spam and Trash), signed in through an External client in Testing status, with the release `doormat` CLI on a scratch database and the probe crates/doormat-core/examples/gmail_live.rs; writes only on two test messages inserted by the probe and one test label, all since trashed or deleted. One account, one evening: shapes it did not contain (bodies delivered by attachment id, several Delivered-To lines) remain unobserved"
    title: Live run on a real Gmail account
---

# The Gmail backend

Gmail and Google Workspace mailboxes join the unified inbox through
`doormat-gmail`, a hand-written client of the Gmail REST API v1 (`users/me`)
on the same reqwest, rustls and serde_json stack as the JMAP backend, with
the pieces both use in `doormat-net`.[^brief][^code] New mail wakes the
sync through an IMAP connection to Gmail held in IDLE on the inbox, a
wake-up signal only; everything read and written goes through the API (see
[push and arrivals](/decisions/push-and-arrivals.md)). Gmail's own push,
`users.watch`, was not used: its Pub/Sub topic must live in the same Cloud
project as the OAuth client,[^watch] and Pub/Sub needs billing enabled on
that project,[^pubsuberr] which with a project per account means a payment
card on each; the owner declined.[^gbrief]

## Labels, roles and what each action does

| Label | Mailbox | Role |
|---|---|---|
| `INBOX` | Inbox | Inbox |
| `SPAM` | Spam | Junk |
| `TRASH` | Trash | Trash |
| `SENT` | Sent | Sent |
| `DRAFT` | Drafts | Drafts |
| none of `INBOX`, `SPAM`, `TRASH` | `DOORMAT_ARCHIVE`, synthetic | Archive |
| user labels (`Label_<n>`) | their full name | Other |
| `UNREAD`, `STARRED` | not mailboxes | seen (inverted), flagged |
| `IMPORTANT`, `CHAT`, `CATEGORY_*` | not shown | |

Live, the listing with `includeSpamTrash` also names old Hangouts chats
(label `CHAT`); they are stored as archived mail and are searchable.[^live]

Gmail has no archive folder: archived mail is mail outside the inbox, spam
and trash, still in All Mail. The contract promises an archive mailbox, so
the backend presents one and computes its membership; no label is created
on the server. A message's `mailbox_ids` are its place and user labels plus
the archive when it qualifies, so a sent message put away reads as Sent
(the store ranks Sent above Archive) and is also in the archive.[^code]

| Action | Calls | Units |
|---|---|---|
| Dismiss | `modify` −`INBOX` −`SPAM` −`TRASH` | 5 |
| Trash | `trash` | 20 |
| Restore | `untrash`, then `modify` +`INBOX` −`SPAM` −`TRASH` | 10 |
| Junk | `untrash`, then `modify` +`SPAM` −`INBOX` −`TRASH` | 10 |
| SetSeen / SetFlagged | `modify` ∓`UNREAD` / ±`STARRED` | 5 |

- **User labels, `SENT` and the markers are never touched by a move.** The
  JMAP rule, "membership becomes exactly the target", would erase the
  owner's labels on every put-away. The store mirrors this locally for
  Gmail accounts: a move replaces only the inbox, archive, junk and trash
  memberships.[^code]
- **Trash and out of Trash use the API's own calls** where it matters:
  Trash is `messages.trash`; Restore and Junk (which undoes an erase of a
  junk message) `untrash` first. Dismiss, taken many times a day, is one
  `modify` that also drops `TRASH`, a label the labels guide lists as one
  clients may set and clear.[^labels][^trash]
- Every call is idempotent, so a queued action sent twice ends the same.
  Live, `untrash` on a message not in Trash answers 200 and changes
  nothing (a refusal would be ignored too), and `messages.trash` leaves
  only `TRASH` of the place labels: it removes `INBOX`, and `SPAM` from
  junk. Every action, run through the CLI and the engine on a test message
  carrying a user label, left Gmail's labels and the store's mailboxes
  equal after the flush and after a re-sync, the user label included.[^live] 404 is `NotFound`; a 400 or
  403 for one message's call (labels on a draft) is `Refused`, a refusal
  of that action, never the account's sign-in failing. The engine retries
  a refused action with backoff and drops it at the third refusal: the
  message is fetched again, so the screen shows Gmail's state, and the
  window says "1 action refused by the server".[^errors][^tests][^review]

## From the listing to the history, without a gap

1. `changes(None)` reads the history id from `users.getProfile` **before**
   the first `messages.list` page (`includeSpamTrash=true`, 25 ids, newest
   first). Everything changed after that id is in the history.[^sync][^listguide]
2. Every later listing call first reads the history since the previous call
   until it is caught up, then the next listing page. So mail that arrives
   during a first sync of hours shows up within a page, and the history id
   the feed stands on is never older than one page: Google keeps history
   "at least a week" but sometimes only hours.[^history] A call stops
   reading history once it holds a page's worth of ids (or after 20 pages)
   and hands those back alone; the listing waits for the next call, and
   the deletions seen meanwhile are carried in the cursor, so the step back
   below still counts them. One call so hands back about two pages at most,
   which fits a pass's pull budget at quota pace.
3. Listing ids come as `Changes::listed`, history ids as `upserted`. The
   engine fetches listed ids only when it does not hold them (all of them
   in a relisting after an expired cursor, whose copies may be old).
4. Google does not document whether a page token is a position or an
   offset.[^list][^nylas] If it is an offset, a message deleted above it
   moves every later message up one and the next page skips one. So when
   the history reports `d` deletions since the last page, the listing steps
   back `ceil(d / 25) + 1` pages (one more for a deletion between the
   history read and the page read) and reads them again; past 10 remembered
   pages it starts again from the top. Pages read twice cost a list call (5
   units), never a fetch. The fake server in the tests uses offset tokens.[^tests]
   Live, tokens are 20-digit numbers that hold their place: a message
   inserted above a token's page did not shift the page, so they behave as
   positions, and the step back only costs a few list calls.[^live]
   No step back can follow the last page, so a deletion while it is read
   (Gmail empties Trash and Spam daily) could still shift a message past
   it. The engine closes that for every backend: when a full listing ends
   it lists ids again at once and fetches what the store lacks (see
   [the sync engine](/decisions/sync-engine.md)). For 50,000 messages that
   listing is about 2,000 list calls, some 2 minutes at quota pace.[^review]
5. When the listing ends, the feed follows `history.list` alone. Live,
   every label change is a record of its own (one `modify` that adds
   INBOX and removes SPAM makes two), and many records carry only
   `messages` with no typed list, so those ids are fetched again too.[^live]
   A history record is reduced with deletion final (ids are never reused): a message
   deleted anywhere on a page is removed even if added or relabelled on the
   same page; every other id is fetched again, and one gone by then is simply
   not returned.

A start id outside the kept history is HTTP 404, which is
`CursorExpired`: the engine relists.[^sync][^history] So is a page token
Gmail rejects (400 or 404, on `messages.list` or `history.list`), and the
fake rejects malformed and other listings' tokens: retrying the same token
would wedge the account.[^review] A time-keyed listing
(`q=before:<seconds>`) was set aside: the filtering guide no longer
documents an exact-time form.[^filtering]

## Fetching within the quota

| Call | Units |
|---|---|
| `messages.get`, `format=full` | 60 |
| `messages.attachments.get` (a body Gmail moved out of the message) | 20 |
| `messages.list` (25 ids) | 5 |
| `history.list` | 2 |
| per user per minute | 6,000 |

[^quota]

- **The quota, not the network, bounds the speed.** Each message costs
  about 60.3 units (its fetch plus its share of listing and history). The
  backend spends at most 5,700 units (95% of the limit) in any minute,
  the first included: a token bucket holding 285 units (a twentieth),
  full at the start, refilling at 5,415 a minute, since a bucket hands out
  at most its burst plus a minute's refill in any 60 s. That is about **90
  messages a minute**: a first sync of **10,000 messages takes about 1 h
  50 min, and 50,000 about 9 h 15 min**; at the full 6,000 it would be 100
  and 500 minutes. The per-user quota can be raised for the owner's own
  project in the Cloud console.[^quota] Measured live with an earlier
  bucket (a 1,140-unit burst on top of 5,700 a minute, which could spend
  6,840 in the first minute): 94.5 messages a minute and 475 messages in
  291 s, matching the 60.3 units a message, with no quota refusal.[^live][^review]
- **Bounded concurrency, not the batch endpoint.** A batch of `n` calls
  counts as `n` against the quota and Google advises at most 50, so it
  saves round trips, not quota; and the quota allows under two fetches a
  second. Four requests in flight over one HTTP/2 connection keep the
  bucket busy, need no multipart parsing, and keep each message's errors
  its own.[^batch]
- The engine's small-batch rule holds: 25 messages a page, committed with
  the cursor. A pass pulls for at most 60 s (`SyncOptions::pull_budget`)
  and the next follows at once, so during an hours-long first sync new mail
  is announced and put-aways go out between passes.
- A batch that fails because of one unreadable message keeps the messages
  already read, and the engine's one-by-one retry gets them from memory.
- Bodies: `text/plain` and `text/html` leaves not marked as attachments,
  decoded from base64url. Gmail converts them to UTF-8 before handing them
  over while their `Content-Type` keeps the sender's charset (live:
  `windows-1251` and `iso-8859-1` parts were valid UTF-8; decoding them by
  the label garbled them, which a first build did). So valid UTF-8 is read
  as UTF-8 and the label (encoding_rs, the WHATWG table) is only a fallback.
  Header values come decoded as well: subjects written as encoded words in
  the raw message arrive as UTF-8.[^live] The exception is the ISO-2022
  family (ISO-2022-JP): 7-bit, so always valid UTF-8 as it stands; a part
  that declares it and carries its escape sequences is decoded by its
  label. A large body Gmail delivers as an attachment id is fetched and
  read as the body (none of 475 live messages had one); a 404 for it after
  `messages.get` answered, or a body whose base64 is malformed, fails that
  message's fetch (kept and retried), never reads as the message being
  gone or as an empty letter. Other leaves are files, described with
  `<partId>:<attachmentId>` (the part id is immutable, in case the
  attachment id changes before a download), inline when the HTML refers to
  exactly their `Content-ID` (`cid:logo` does not show `logo2`). A part
  whose disposition is `attachment` is one file even when it is multipart
  or `message/rfc822`: its text is never read into the letter.
  `received_at` is `internalDate`.[^message][^review]
- `delivered_to`: the topmost `Delivered-To` unless it is the account's own
  address; then an earlier hop the sender addressed, else the earliest hop
  (mail forwarded from a per-site address on the owner's domain); on a
  Workspace domain a same-domain To/Cc recipient (catch-all).
- A `Date` header with a year outside 1000-9999 is no date, never an
  overflow.

Errors: 401 refreshes the access token and repeats once, a second 401 is
`Auth`; 429 and 403 with a rate-limit reason or status `RESOURCE_EXHAUSTED`
wait out `Retry-After` (or 1, 2, 4 s) up to three times when each wait is at
most 30 s, else `RateLimited`, and the account pauses until `Retry-After`
has passed, or for a minute when Google named no time (the quota is per
minute). The core keeps that time beyond the backend, which is dropped after
a failure, and runs no step for the account before it, whatever asks (the
timer, another account's pages, `doormat sync` looping, `--verify`, a
flush); the account reads "Server busy, retrying later" meanwhile. 403
`domainPolicy` is `Config`; another 403 is `Auth` on an account-wide call
and `Refused` on one message's; 5xx and transport failures are retried
twice, then `Network`.[^errors][^review] Live, an unpaced probe
over the per-minute quota got 403 "Quota exceeded for quota metric 'Total
Query Cost'" with no `Retry-After`.[^live]

## Signing in

- **Flow**: authorization code with PKCE (S256, a 43-character verifier),
  `state`, scope `https://mail.google.com/`, `access_type=offline` and
  `prompt=consent`, redirect `http://127.0.0.1:<random port>`; the code is
  exchanged at the client's `token_uri`. A sign-in granting neither that
  scope nor `gmail.modify`, or without a refresh token, fails.[^native][^access]
- **Why full mail access**: XOAUTH2 to Gmail's IMAP accepts only
  `https://mail.google.com/`,[^xoauth2] and the instant-mail connection
  needs IMAP. It is a superset of `gmail.modify` for every API call the
  backend makes. Earlier builds asked for `gmail.modify`; their accounts
  keep syncing exactly as before, by polling, and `doormat account list`
  says "needs `doormat account reauth <id>` to enable instant mail", never
  an error or "Sign in again".
- **Google only.** The API address, and a client file's `auth_uri` and
  `token_uri`, must each be the exact `https` address Google serves for
  that purpose, host and path (`gmail.googleapis.com/`;
  `accounts.google.com/o/oauth2/auth` or `/v2/auth`;
  `oauth2.googleapis.com/token`, `www.googleapis.com/oauth2/v4/token` or
  `/v3/token`, `accounts.google.com/o/oauth2/token`), with the default
  port and no query. A host list is not enough: `googleapis.com`
  subdomains serve customer content such as storage buckets, and
  `www.googleapis.com` serves other APIs that store what is posted to
  them. A client file naming anything else is refused at import and when
  read, and a backend for another API address is not built, so tokens
  never go elsewhere. The CLI has no `--url` for Gmail.
  Tests point at the in-process fake after
  `endpoints::allow_loopback_for_tests`, which takes effect in debug builds
  only and lets loopback addresses alone through; a debug CLI does the same
  for `DOORMAT_TEST_GMAIL_API`.[^code][^review]
- **IMAP the same way**: the instant-mail connection goes to
  `imap.gmail.com`, port 993, implicit TLS with the system's certificate
  verification,[^imapsmtp] and only for an account whose API address is
  Google's; the access token is written only after the handshake. The one
  override is a debug build's test route from a loopback API to a loopback
  fake IMAP server (`push::route_for_tests`); a loopback API without a
  route has no IMAP connection at all.[^code]
- **Three modes** (`doormat account add --gmail`): the system browser
  (`/usr/bin/open`, injected in tests) with the loopback listener;
  `--no-browser`, which prints the address and still listens; `--paste`,
  which prints it and reads back the address the browser ended on, or the
  bare code, for a browser on another machine, without echoing it. Codes
  and tokens are never printed. The listener takes only `GET /?...` with
  this sign-in's `state`; any other request, a missing or wrong `state`
  included, gets a failure page (400 or 404) and the listener keeps
  waiting. A pasted address must carry the `state`; only a bare code, and
  Google's own error page, are taken without it.[^review]
- **Clients by name, one per Google account.** A client of Google's
  "Personal" user type can only be authorised by the account that created
  its project, with no unverified-app screen and no 7-day expiry, so each
  Google account gets its own; another account is refused with
  `client_user_mismatch` (`org_internal` for an Internal client), which
  the sign-in reports as "this Google client only works for the account
  that created it". Each client is a Keychain item (service `doormat`,
  account `google-client:<name>`, Google's client JSON), the names listed
  in `google-oauth-clients`; `doormat google-client import <file> [--name
  NAME] [--replace]` (default name: the file's `project_id`), `google-client list`
  (names, client ids, accounts using each, never secrets) and
  `google-client remove NAME` (refused while an account uses it). A name
  keeps its client: importing another client id under a stored name is
  refused, and `import --replace` replaces it only while no account uses
  it (the same client id again just updates it). An
  account records its client (`accounts.oauth_client`, schema version 7);
  `account add --gmail --client NAME` chooses it (needed when several are
  stored) and `account reauth <id> --client NAME` moves an account to
  another client, keeping its mail. The single item of the first build,
  `google-oauth-client`, moves to the named scheme the first time clients
  are read, under its project id or `default` (live: it held no project id
  and became `default`), and an account that recorded no client records
  the one it resolved to. That client's name is kept in the item
  `google-oauth-legacy-client`: a token an earlier build stored names no
  client and is always that one's, however many clients are imported
  before its account first syncs.[^code][^live][^review]
- **Storage**: each account's refresh token is stored under its address,
  as `{"type":"google-oauth-refresh-token","client":<name>,"refresh_token":...,"scope":...}`,
  so it is never taken for a password and a sign-in through another client
  replaces it whole. `scope` is what the token response of the sign-in's
  check refresh said the grant covers (Google returns it with each token);
  an item without one was stored by an earlier build and counts as
  `gmail.modify`. A renewed token keeps its item's scope, and is stored
  only while the item still holds the token it renews for the same
  client: a refresh of the old grant finishing after a new sign-in (in
  this process or another) never overwrites it. The backend also
  learns the scope from every refresh, so instant mail follows the grant
  as Google reports it. A token is only ever refreshed through the client it
  names: when the account records another, it reads "Sign in again" with
  no refresh tried. A move to another client stores the new token with the
  old pairing beside it (`"previous": {client, refresh_token}`), then
  records the new client, then drops `previous`, so an interrupted move
  leaves the old pairing or the new one working. Access tokens stay in
  memory, refreshed a minute before expiry and once on a 401; a refresh
  token Google renews is stored at once, except during a sign-in's check
  (below).[^code][^review]
- **The address** is the one `users.getProfile` names, whatever the login
  hint said; a second account for an address already set up is refused.
  Until that check passes (for `reauth`: the account's own address; for
  `add`: no account has it yet) the tokens stay in memory, a token Google
  renews during the check's first refresh included; only then is anything
  written, so a sign-in for the wrong account in Google's chooser leaves
  nothing behind.[^review]
- **Live**: the sign-in through an External client in Testing status
  showed Google's "hasn't verified this app" warning, then one consent
  screen for "Read, compose, and send emails"; `--paste` received the
  loopback address the browser could not load, the exchange returned a
  refresh token, and later refreshes worked without a new one being
  issued.[^live]
- **Re-sign-in**: `invalid_grant` (revoked, expired, an app left in Testing
  after 7 days), `invalid_client` at a refresh (a client deleted or reset)
  and a missing sign-in are `CoreError::SignIn`, captioned
  "Sign in again for <address>"; the other accounts go on syncing. `doormat
  account reauth <id>` replaces the token after checking it signs in to the
  same address. It also changes the account's sign-in mark in the store
  (`account:<id>:sign-in`): a sync loop running in another process (the
  app) makes its backend and its push stream anew from the new token at
  its next pass, so instant mail starts without restarting the app.[^native][^access][^tests]

## What this gives up

- A first sync of a large mailbox takes hours, and an expired history
  (offline for over a week) costs a full refetch at the same pace.
- A label change made in Gmail costs a 60-unit refetch per message: a bulk
  archive of 1,000 messages in the web app takes about ten minutes to
  reach Doormat. A metadata-only update (20 units) needs a contract change.
- Page tokens held their place under an insertion; how they behave under a
  deletion was not observed (this scope cannot delete), so the step back
  stays, and every finished listing costs a second, id-only listing (list
  calls only, about 2 minutes for 50,000 messages, during which that pass
  does not yield to its budget).
- An action Gmail keeps refusing is given up after three refusals, its
  effect undone on screen.
- Instant mail needs the full-mail scope, a broader grant than the API
  needs, and one IMAP connection per account (of the 15 Gmail allows). It
  covers the inbox only: mail filtered past the inbox or into Spam waits
  for the timer.

[^brief]: Owner's brief for the Gmail backend, 2026-11-23
[^sync]: Gmail API, Synchronize clients with Gmail
[^history]: Gmail API, users.history.list
[^list]: Gmail API, users.messages.list
[^listguide]: Gmail API, List Gmail messages
[^filtering]: Gmail API, Search and filter messages
[^nylas]: Nylas cookbook, Gmail pagination and sync
[^message]: Gmail API, Message and MessagePart resources
[^labels]: Gmail API, Manage labels
[^trash]: Gmail API, users.messages.trash
[^quota]: Gmail API, Usage limits
[^batch]: Gmail API, Batch requests
[^errors]: Gmail API, Resolve errors
[^native]: Google, OAuth 2.0 for Desktop Apps
[^access]: What a self-built mail client needs to reach Gmail (personal bundle)
[^code]: The backend, the shared HTTP crate, the core's Google module and the store's moves
[^tests]: Tests against the fake Gmail API and token endpoint
[^live]: Live run on a real Gmail account, 2026-11-23
[^review]: Independent review of the Gmail support, 2026-11-23
[^xoauth2]: Gmail, OAuth 2.0 mechanism
[^imapsmtp]: Gmail, IMAP, POP and SMTP
[^watch]: Gmail API, users.watch
[^pubsuberr]: Pub/Sub error codes
[^gbrief]: Owner's brief for instant Gmail mail, 2026-11-24
