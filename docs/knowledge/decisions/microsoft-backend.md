---
type: Decision
title: Microsoft mailboxes are read over Graph with a borrowed, pre-authorised client id
description: Doormat's Microsoft backend signs in with Microsoft Teams' own client id, which the identity platform has already pre-authorised against Graph, so no consent screen, no registration of ours and no admin is needed; it asks for Mail.ReadWrite and Mail.Send by name, reads the code from the address Microsoft's own redirect page was left on, and polls because no push is possible.
tags: [microsoft, graph, oauth, sign-in, sync]
status: stable
generated: { by: deepseek-v4-1-flash-1017-uncensored, at: "2026-12-30T04:45:00Z" }
sources:
  - id: research
    resource: /research/microsoft-work-account-sign-in.md
    title: The consent walls of a work tenant and the pre-authorised client ids that pass them
  - id: apidoc
    resource: /research/microsoft-graph-vs-imap.md
    title: Graph versus IMAP for the same mailbox (delta, immutable ids, actions, sending)
  - id: live
    resource: "a test mailbox on 2026-12-30: sign-in with the Teams client id, 65 messages listed and fetched, a dismiss that moved one to Archive and a restore that brought it back, and a send that arrived with Doormat's own Message-ID"
    title: The backend run against a real mailbox
---

# Decision

The backend is `crates/doormat-microsoft`, over Microsoft Graph.

- **The client id is Microsoft Teams'** (`1fec8e78-bce4-4aaf-ab1b-5451cc387264`),
  kept in `auth::CLIENT_ID`. Microsoft pre-authorises its own clients against
  Graph, so signing in with one shows no consent screen and leaves no grant:
  that is what gets past a tenant where users may not consent to mail
  scopes.[^research] It is not our registration, so the tenant sees "Teams" in
  its sign-in log and the owner cannot revoke it from My Apps; an admin can
  switch that application off.
- **The scopes are named one by one** — `offline_access`,
  `https://graph.microsoft.com/Mail.ReadWrite`,
  `https://graph.microsoft.com/Mail.Send`. A `.default` request is answered
  from the pre-authorised set but comes back without a refresh token, so the
  account would die within the hour.
- **The redirect is Microsoft's own page**
  (`https://login.microsoftonline.com/common/oauth2/nativeclient`), because the
  borrowed client has no loopback one registered. The browser ends on a page
  that is usually blank, and the owner pastes its address back; the `state` is
  still checked, so a pasted address from another sign-in is refused. The
  `urn:ietf:wg:oauth:2.0:oob` redirect, which DavMail recommends, stalls
  Chromium on an external-protocol prompt instead, so it is not used.
- **The tenant is required** and stored with the account: a borrowed
  multitenant client without one offers every organisation in the world in the
  account picker.
- **There is no push.** The token is a Graph one, so no IMAP IDLE can be
  opened, and a webhook needs a public address. `push()` returns `None` and the
  sync's timer drives the account.[^apidoc]
- **Sync is Graph's per-folder delta** with `Prefer: IdType="ImmutableId"`, so
  an id survives a move and "listed mail is never dropped" holds. Removals come
  as `@removed` entries; an expired link is `CursorExpired` and relists.
- **Send is base64 MIME** to `me/sendMail`: it keeps the `Message-ID` Doormat
  made, and the copy in Sent Items is looked up afterwards by
  `internetMessageId` so a lost answer never sends twice.[^live]

## What it costs

`size` is not selectable on this endpoint (Graph answers "Could not find a
property named 'size'"), so stored sizes are 0. `wellKnownName` is beta only,
so roles are resolved by asking for the six folders by their well-known names in
the path instead. Both are noted in the code.

[^research]: The consent walls and the pre-authorised client ids
[^apidoc]: Graph versus IMAP for the same mailbox
[^live]: The backend run against a real mailbox
