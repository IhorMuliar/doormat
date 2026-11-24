---
type: Decision
title: The JMAP backend is a thin hand-written client, not the jmap-client crate
description: doormat-jmap talks JMAP through its own small layer over reqwest and serde_json, because Stalwart's jmap-client 0.4.4 builds a new HTTP client for every request, reduces HTTP failures to a status string, posts credentials to whatever apiUrl the session names, and brings chrono, ahash, parking_lot, maybe-async and a WebSocket stack; the cost is writing push, submission and blob transfer ourselves.
tags: [jmap, stalwart, rust, dependencies, http, decision]
status: stable
generated: { by: claude-code/opus-5-5, at: "2026-11-24T18:56:00+02:00" }
stale_after: "2027-11-23T00:00:00Z"
sources:
  - id: crate
    resource: https://crates.io/api/v1/crates/jmap-client
    title: jmap-client on crates.io (versions and features)
  - id: deps
    resource: https://crates.io/api/v1/crates/jmap-client/0.4.4/dependencies
    title: jmap-client 0.4.4 dependencies
  - id: client
    resource: https://github.com/stalwartlabs/jmap-client/blob/main/src/client.rs
    title: jmap-client src/client.rs
  - id: tree
    resource: https://github.com/stalwartlabs/jmap-client/tree/main/src
    title: jmap-client source tree
  - id: ours
    resource: crates/doormat-jmap/src/client.rs
    title: doormat-jmap's client layer
  - id: owner
    resource: "Owner's brief for doormat-jmap, 2026-11-23: lean towards a thin client, since the same HTTP stack will serve the Gmail API and Microsoft Graph"
---

# The JMAP backend is a thin hand-written client, not the jmap-client crate

## The decision

`doormat-jmap` sends JMAP method calls as `serde_json` values over one
shared `reqwest` client (rustls, HTTP/2) and decodes only the fields it
uses. Its only dependencies besides the model are reqwest, serde,
serde_json, tokio's sync and time parts, and `doormat-net`, the few
helpers it shares with the Gmail backend (client settings, transport-error
mapping, concurrency, calendar arithmetic).[^ours] The owner leaned this way
because the Gmail API and Microsoft Graph backends use the same HTTP stack;
the Gmail backend now does (see [the Gmail backend](/decisions/gmail-backend.md)).[^owner]

## Why not jmap-client

Checked at version 0.4.4, published 2026-11-23 by Stalwart Labs.[^crate] It
can express everything the backend needs: custom `header:` properties, body
value options, `Email/changes`, patch-style `Email/set`, and it has an
EventSource module.[^tree] It was set aside for what it does per request:

- **No connection reuse.** `send()` and `refresh_session()` each build a new
  `reqwest::Client`, so every request opens a new connection and TLS
  session; the default timeout is 10 seconds.[^client]
- **Error detail lost.** A failed response becomes `Error::Server` holding
  the status as text, unless the body is a problem document, so telling a
  refused password from a rate limit or a server fault means parsing a
  string.[^client]
- **Credentials follow the session.** Requests go to the session's `apiUrl`
  as written. Stalwart builds that URL from its configured hostname, so
  behind a proxy or on another port it can name a different origin, and the
  Authorization header goes there.[^client] Doormat's layer moves such URLs
  onto the configured origin instead.[^ours]
- **Added dependencies.** Beyond reqwest, serde and serde_json: ahash,
  chrono, encodify, maybe-async, parking_lot and rustls-pki-types, plus, in
  the default features, tokio-tungstenite, async-stream and
  futures-util.[^deps]

## What this gives up

Typed builders for every JMAP object, and ready-made push, email
submission, and blob upload and download: Doormat writes each itself.
EventSource push is in `doormat-jmap/src/push.rs` (see
[push and arrivals](/decisions/push-and-arrivals.md)); identities, upload,
import into Drafts and submission are in `doormat-jmap/src/backend/send.rs`
(see [sending](/decisions/sending.md)), downloads in `backend.rs` and
`client.rs`;
WebSocket push is not needed. Stalwart-specific extensions that
the vendor's crate would track are followed by hand.

[^crate]: jmap-client on crates.io (versions and features)
[^deps]: jmap-client 0.4.4 dependencies
[^client]: jmap-client src/client.rs
[^tree]: jmap-client source tree
[^ours]: doormat-jmap's client layer
[^owner]: Owner's brief for doormat-jmap, 2026-11-23
