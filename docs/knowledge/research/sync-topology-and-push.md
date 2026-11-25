---
type: Finding
title: Real-time notifications need a server-side relay in every topology
description: Gmail's API delivers change events only to a public HTTPS endpoint or Pub/Sub, and Microsoft Graph's only to a public HTTPS endpoint or a paid Azure Event Hub or Event Grid (a running Mac can use IMAP IDLE instead for both), and a sleeping iPhone can only be woken through Apple push, so Doormat needs a small service on the VPS whether devices sync directly or through a home server; a relay can work while holding no mail credentials.
tags: [sync, push, apns, jmap, gmail, graph, architecture]
status: stable
generated: { by: claude-code/opus-5-5, at: "2026-11-25T07:40:00Z" }
stale_after: "2027-05-23T00:00:00Z"
sources:
  - id: stpush
    resource: https://stalw.art/docs/http/jmap/push
    title: Stalwart JMAP push
  - id: gpush
    resource: https://developers.google.com/workspace/gmail/api/guides/push
    title: Gmail API push notifications
  - id: pubsub
    resource: https://cloud.google.com/pubsub/pricing
    title: Cloud Pub/Sub pricing
  - id: graphsub
    resource: https://learn.microsoft.com/en-us/graph/change-notifications-overview
    title: Microsoft Graph change notifications
  - id: ehubs
    resource: https://learn.microsoft.com/en-us/graph/change-notifications-delivery-event-hubs
    title: Microsoft Graph, receive change notifications through Azure Event Hubs
  - id: msapi
    resource: /research/microsoft-graph-vs-imap.md
    title: Microsoft Graph versus IMAP and SMTP for an Exchange Online mailbox
  - id: mimepush
    resource: https://mimestream.com/trust/private-push
    title: Mimestream private push
  - id: tn2265
    resource: https://developer.apple.com/library/archive/technotes/tn2265/_index.html
    title: Apple TN2265 - troubleshooting push notifications
  - id: deltanse
    resource: https://github.com/deltachat/deltachat-ios/pull/2477
    title: Delta Chat iOS - fetching in the notification extension
  - id: spark
    resource: https://sparkmailapp.com/help/privacy-data/spark-email-privacy-everything-you-need-to-know
    title: Spark privacy
  - id: shortwave
    resource: https://dataengineeringpodcast.com/api/transcript/e044c64a-f01f-41ed-be5d-6a0e1d106141
    title: Shortwave CEO on server-side sync
  - id: mimux
    resource: https://docs.mimux.dev/how-it-works
    title: mimux - how it works
  - id: legacyproxy
    resource: https://github.com/bulwarkmail/legacy-proxy
    title: Bulwark legacy-proxy
  - id: consent
    resource: https://learn.microsoft.com/en-us/entra/identity/enterprise-apps/manage-app-consent-policies
    title: Microsoft Entra app consent policies
  - id: research
    resource: "glim research by one sonnet subagent, 2026-11-23, report reviewed in the main session; not independently re-fetched"
---

# Real-time notifications need a server-side relay in every topology

Two topologies were compared: each device syncing every provider itself, or
one sync service on the owner's VPS that the devices sync with.

## How each provider announces new mail

- Stalwart: a client can hold an EventSource or WebSocket connection, or
  register a push subscription that makes the server POST to a public HTTPS
  URL.[^stpush]
- Gmail: `users.watch` publishes to a Cloud Pub/Sub topic, which pushes to a
  webhook or is pulled. The payload is only an address and a history id, the
  watch must be renewed at least every 7 days, and personal volume stays
  inside the free 10 GiB a month.[^gpush][^pubsub]
- Microsoft Graph: webhook subscriptions to a notification URL, lasting at
  most 10,080 minutes for mail, with delta queries to catch missed
  events.[^graphsub] It can instead deliver to an Azure Event Hub, which a
  client reads without a public URL, at the price of an Azure subscription
  (Basic tier about $11 a month).[^ehubs][^msapi]

Through their APIs, only Stalwart can reach a running Mac directly. Gmail's
API push needs a public endpoint in between, Graph a public endpoint or a
paid Azure Event Hub, and a sleeping iPhone needs an Apple push from a server
for every provider.[^research][^ehubs] A running
Mac can still hear of Gmail mail at once over IMAP IDLE, which Doormat does
(see [push and arrivals](/decisions/push-and-arrivals.md)); Mimestream says
Google's IMAP IDLE has much higher latency than API push.[^mimepush]
Exchange Online offers IMAP IDLE with OAuth too.[^msapi]

## What the relay has to hold

Mimestream's relay stores an email address, the Apple push token and a device
id, and no mail credentials. Spark's stores OAuth tokens or
passwords.[^mimepush][^spark] Apple throttles silent pushes; a visible push
can instead start a Notification Service Extension that has about 30 seconds
to fetch the message, as Delta Chat does.[^tn2265][^deltanse]

## A full sync service on the server

- Shortwave's CEO calls two-way sync between a server store and Gmail "a ton
  of logic"; mimux describes its own as one-directional with
  write-back.[^shortwave][^mimux]
- Presenting Gmail as JMAP exists only as an experimental backend, and no
  Graph-to-JMAP proxy was found.[^legacyproxy][^research]
- Mail credentials then live on the server, and a work Microsoft tenant's
  default policy does not let users consent to mail scopes for unlisted
  apps.[^consent]
- The owner's university forbids redirecting its mailbox to a personal mail
  system, which a server-side mirror would be (personal knowledge bundle,
  `mail/third-party-client-access.md`).

[^stpush]: Stalwart JMAP push
[^gpush]: Gmail API push notifications
[^pubsub]: Cloud Pub/Sub pricing
[^graphsub]: Microsoft Graph change notifications
[^ehubs]: Microsoft Graph, change notifications through Azure Event Hubs
[^msapi]: Microsoft Graph versus IMAP and SMTP for an Exchange Online mailbox
[^mimepush]: Mimestream private push
[^tn2265]: Apple TN2265 - troubleshooting push notifications
[^deltanse]: Delta Chat iOS - fetching in the notification extension
[^spark]: Spark privacy
[^shortwave]: Shortwave CEO on server-side sync
[^mimux]: mimux - how it works
[^legacyproxy]: Bulwark legacy-proxy
[^consent]: Microsoft Entra app consent policies
[^research]: glim research by one sonnet subagent, 2026-11-23
