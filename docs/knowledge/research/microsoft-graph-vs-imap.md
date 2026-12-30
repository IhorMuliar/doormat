---
type: Finding
title: Microsoft Graph versus IMAP and SMTP for an Exchange Online mailbox - change feed, instant mail, actions, reading, sending and limits
description: For a Microsoft 365 work or school mailbox, Graph gives a per-folder delta feed with immutable ids that survive moves, locale-free folder roles (archive, junkemail), a junk report API, the Outlook follow-up flag, and MIME sendMail that keeps the client's Message-ID (up to 4 MB), but its push needs a public webhook or a paid Azure Event Hub and arrives within up to 3 minutes; Exchange Online's IMAP has IDLE with XOAUTH2 (renew about every 10 minutes, session ends when the token expires) but no CONDSTORE, QRESYNC or \Archive attribute and a flag only loosely tied to Outlook's, and its SMTP replaces the Message-ID and is often disabled per tenant; neither sends from an alias unless the tenant turned SendFromAliasEnabled on, and never from a plus address.
tags: [microsoft, graph, exchange-online, imap, smtp, sync, push, delta, spam, sending, outlook]
status: stable
generated: { by: claude-code/opus-5-5, at: "2026-11-25T07:40:00Z" }
stale_after: "2027-05-25T00:00:00Z"
sources:
  - id: deltamsg
    resource: https://learn.microsoft.com/en-us/graph/delta-query-messages
    title: Microsoft Learn, Get incremental changes to messages in a folder (dated 2024-11-07)
  - id: msgdelta
    resource: https://learn.microsoft.com/en-us/graph/api/message-delta?view=graph-rest-1.0
    title: Microsoft Learn, message delta v1.0 (removed entries for moves, read-state events)
  - id: deltaover
    resource: https://learn.microsoft.com/en-us/graph/delta-query-overview
    title: Microsoft Learn, Use delta query to track changes (token duration, 410 Gone, replays)
  - id: immut
    resource: https://learn.microsoft.com/en-us/graph/outlook-immutable-id
    title: Microsoft Learn, Obtain immutable identifiers for Outlook resources (dated 2024-11-07)
  - id: mfdelta
    resource: https://learn.microsoft.com/en-us/graph/api/mailfolder-delta?view=graph-rest-1.0
    title: Microsoft Learn, mailFolder delta (dated 2024-06-21)
  - id: list
    resource: https://learn.microsoft.com/en-us/graph/api/user-list-messages?view=graph-rest-1.0
    title: Microsoft Learn, List messages (whole mailbox, $top up to 1000; dated 2024-06-21)
  - id: mbxapi
    resource: https://learn.microsoft.com/en-us/graph/api/resources/mailbox-import-export-api-overview?view=graph-rest-beta
    title: Microsoft Learn, mailbox import and export APIs, beta (primary, shared and archive mailboxes; dated 2024-12-06)
  - id: mbxdelta
    resource: https://learn.microsoft.com/en-us/graph/api/mailboxitem-delta?view=graph-rest-beta
    title: Microsoft Learn, mailboxItem delta, beta (per folder; not for personal accounts)
  - id: exomrm
    resource: https://learn.microsoft.com/en-us/exchange/security-and-compliance/messaging-records-management/default-retention-policy
    title: Microsoft Learn, Default Retention Policy in Exchange Online (fetched 2026-11-25)
  - id: recoverable
    resource: https://learn.microsoft.com/en-us/exchange/security-and-compliance/recoverable-items-folder/recoverable-items-folder
    title: Microsoft Learn, Recoverable Items folder in Exchange Online (dated 2026-09-25)
  - id: capmeasured
    resource: "openssl s_client to outlook.office365.com:993 (CAPABILITY before login) and smtp.office365.com:587 and smtp-mail.outlook.com:587 (EHLO after STARTTLS), run from the Mac on 2026-11-25, no sign-in"
    title: Capabilities read directly from Exchange Online, 2026-11-25
  - id: so2022
    resource: https://stackoverflow.com/questions/72930750/imap-office365-xoauth2-is-there-any-way-to-re-authenticate-a-new-accesstoke
    title: Stack Overflow, IMAP + Office365 + XOAUTH2 re-authentication (2022 transcript of post-login CAPABILITY and BYE Session invalidated - AccessTokenExpired)
  - id: swiftmail
    resource: https://github.com/Cocoanetics/SwiftMail
    title: SwiftMail README, IMAP capability table with Exchange captured 2026-03-05
  - id: davmail
    resource: https://sourceforge.net/p/davmail/feature-requests/118
    title: DavMail feature request 118 (2018 LIST transcript from outlook.office365.com with special-use attributes)
  - id: rebex
    resource: https://forum.rebex.net/6719/clearing-the-message-flag-from-outlook
    title: Rebex Q&A, Clearing the message flag from Outlook (2016, Exchange IMAP flags not fully linked to Outlook's)
  - id: cnover
    resource: https://learn.microsoft.com/en-us/graph/change-notifications-overview
    title: Microsoft Learn, change notifications overview (subscription lifetime, latency; dated 2024-12-27)
  - id: outlookcn
    resource: https://learn.microsoft.com/en-us/graph/outlook-change-notifications-overview
    title: Microsoft Learn, Change notifications for Outlook resources (fetched 2026-11-25)
  - id: webhooks
    resource: https://learn.microsoft.com/en-us/graph/change-notifications-delivery-webhooks
    title: Microsoft Learn, Receive change notifications through webhooks (fetched 2026-11-25)
  - id: eventhubs
    resource: https://learn.microsoft.com/en-us/graph/change-notifications-delivery-event-hubs
    title: Microsoft Learn, Receive change notifications through Azure Event Hubs (fetched 2026-11-25)
  - id: ehprice
    resource: https://azure.microsoft.com/en-in/pricing/details/event-hubs
    title: Azure Event Hubs pricing (Basic tier figures as shown 2026-11-25)
  - id: eventgrid
    resource: https://learn.microsoft.com/en-us/azure/event-grid/subscribe-to-graph-api-events
    title: Microsoft Learn, Receive Microsoft Graph API change events through Azure Event Grid (fetched 2026-11-25)
  - id: ehrust
    resource: https://github.com/Azure/azure-sdk-for-rust/tree/main/sdk/eventhubs
    title: Azure SDK for Rust, azure_messaging_eventhubs (main branch, 2026-11-25)
  - id: angus
    resource: https://github.com/eclipse-ee4j/angus-mail/issues/176
    title: Angus Mail issue 176, IMAP Idle Timeout (2025-09; Exchange Online stops pushing in IDLE, a 10-minute reissue works)
  - id: emailengine
    resource: https://github.com/postalsys/emailengine/commit/500e4d2b7714337c9bf35b6c3447035c0280dba0
    title: EmailEngine commit 500e4d2, replace Microsoft 365 IMAP sessions before their access token expires (2026-11-06)
  - id: qaconn
    resource: https://learn.microsoft.com/en-us/answers/questions/4532964/imap-is-not-working-correctly-on-outlook-office365
    title: Microsoft Q&A, IMAP "User is authenticated but not connected" (2019 report of IMAPMaxConcurrency about 15, no dead-connection detection)
  - id: idlebug
    resource: https://techcommunity.microsoft.com/discussions/outlookgeneral/outlook--office-365-imap-idle-is-broken/3616242
    title: Microsoft Tech Community, Outlook / Office 365 IMAP IDLE is broken (2022-09, fixed 2022-09-19)
  - id: imapoauth
    resource: https://learn.microsoft.com/en-us/exchange/client-developer/legacy-protocols/how-to-authenticate-an-imap-pop-smtp-application-by-using-oauth
    title: Microsoft Learn, Authenticate an IMAP, POP or SMTP connection using OAuth (dated 2021-09-21)
  - id: popimap
    resource: https://learn.microsoft.com/en-us/exchange/clients-and-mobile-in-exchange-online/pop3-and-imap4/pop3-and-imap4
    title: Microsoft Learn, POP3 and IMAP4 in Exchange Online (dated 2023-10-31)
  - id: mailfolder
    resource: https://learn.microsoft.com/en-us/graph/api/resources/mailfolder?view=graph-rest-1.0
    title: Microsoft Learn, mailFolder resource and well-known folder names (dated 2024-08-23)
  - id: move
    resource: https://learn.microsoft.com/en-us/graph/api/message-move?view=graph-rest-1.0
    title: Microsoft Learn, message move (dated 2024-04-04)
  - id: permdel
    resource: https://learn.microsoft.com/en-us/graph/api/message-permanentdelete?view=graph-rest-1.0
    title: Microsoft Learn, message permanentDelete (dated 2025-01-17)
  - id: report
    resource: https://learn.microsoft.com/en-us/graph/api/message-reportmessage?view=graph-rest-1.0
    title: Microsoft Learn, message reportMessage v1.0 (dated 2026-11-04)
  - id: markjunk
    resource: https://learn.microsoft.com/en-us/graph/api/message-markasjunk?view=graph-rest-beta
    title: Microsoft Learn, message markAsJunk, beta, deprecated (dated 2024-04-04)
  - id: reportbutton
    resource: https://learn.microsoft.com/en-us/defender-office-365/submissions-outlook-report-messages
    title: Microsoft Learn, Report phishing and suspicious emails in Outlook for admins (fetched 2026-11-25)
  - id: usersettings
    resource: https://learn.microsoft.com/en-us/defender-office-365/submissions-user-reported-messages-custom-mailbox
    title: Microsoft Learn, Configure user reported message settings (fetched 2026-11-25)
  - id: flag
    resource: https://learn.microsoft.com/en-us/graph/api/resources/followupflag?view=graph-rest-1.0
    title: Microsoft Learn, followupFlag resource (dated 2024-04-03)
  - id: message
    resource: https://learn.microsoft.com/en-us/graph/api/resources/message?view=graph-rest-1.0
    title: Microsoft Learn, message resource (dated 2024-08-23)
  - id: messageget
    resource: https://learn.microsoft.com/en-us/graph/api/message-get?view=graph-rest-1.0
    title: Microsoft Learn, Get message (Prefer outlook.body-content-type, $value; dated 2024-06-21)
  - id: getmime
    resource: https://learn.microsoft.com/en-us/graph/outlook-get-mime-message
    title: Microsoft Learn, Get MIME content of a message (dated 2024-11-07)
  - id: elowen
    resource: https://elowen.run/docs/email-developer-graph
    title: Elowen docs, Microsoft Graph adapter (internetMessageHeaders omitted from HTTP 200 responses, reproduced 2026-10-23)
  - id: sentheaders
    resource: https://github.com/microsoftgraph/msgraph-sdk-dotnet/issues/3025
    title: msgraph-sdk-dotnet issue 3025, internetMessageHeaders not returned for sent mail (opened 2025-11-03, labelled service issue, open)
  - id: missingheaders
    resource: https://stackoverflow.com/questions/60947499/get-message-using-graph-missing-some-internetmessageheaders
    title: Stack Overflow, Get message using Graph missing some InternetMessageHeaders (From, To, Cc absent)
  - id: aliasheaders
    resource: https://stackoverflow.com/questions/70886033/getting-all-email-headers-with-microsoft-graph-sdk-in-a-unified-list
    title: Stack Overflow, Getting all email headers with Microsoft Graph (the receiving alias is not among internetMessageHeaders)
  - id: attget
    resource: https://learn.microsoft.com/en-us/graph/api/attachment-get?view=graph-rest-1.0
    title: Microsoft Learn, Get attachment ($value, reference attachments; dated 2024-08-08)
  - id: fileatt
    resource: https://learn.microsoft.com/en-us/graph/api/resources/fileattachment?view=graph-rest-1.0
    title: Microsoft Learn, fileAttachment resource (dated 2024-09-23)
  - id: spamheaders
    resource: https://learn.microsoft.com/en-us/defender-office-365/message-headers-eop-mdo
    title: Microsoft Learn, Anti-spam message headers in Microsoft 365 (dated 2026-07-27)
  - id: exolimits
    resource: https://learn.microsoft.com/en-us/office365/servicedescriptions/exchange-online-service-description/exchange-online-limits
    title: Microsoft Learn, Exchange Online limits (dated 2026-11-11)
  - id: sendmail
    resource: https://learn.microsoft.com/en-us/graph/api/user-sendmail?view=graph-rest-1.0
    title: Microsoft Learn, user sendMail (dated 2024-06-21)
  - id: postmsg
    resource: https://learn.microsoft.com/en-us/graph/api/user-post-messages?view=graph-rest-1.0
    title: Microsoft Learn, Create message (MIME payloads limited to 4 MB, HTTP 413)
  - id: useapi
    resource: https://learn.microsoft.com/en-us/graph/use-the-api
    title: Microsoft Learn, Use the Microsoft Graph API (write requests limited to 4 MB)
  - id: largeatt
    resource: https://learn.microsoft.com/en-us/graph/outlook-large-attachments
    title: Microsoft Learn, Attach large files to Outlook messages (3 to 150 MB by upload session; dated 2024-11-07)
  - id: proxy
    resource: https://github.com/jasperchan/gmail-to-outlook-proxy
    title: gmail-to-outlook-proxy README, "Why Graph sendMail instead of SMTP" and Limitations (as of commit 7e8aa58, 2026-11-19)
  - id: gitsend
    resource: https://github.com/git/git/blob/master/Documentation/git-send-email.adoc
    title: git send-email documentation, --outlook-id-fix (and git-send-email.perl reading the Message-ID from the DATA reply)
  - id: findbyid
    resource: https://stackoverflow.com/questions/44556311/microsoft-graph-api-find-message-by-internetmessageid
    title: Stack Overflow, Microsoft Graph API find message by internetMessageId ($filter, URL-encoded)
  - id: smtpauth
    resource: https://learn.microsoft.com/en-us/exchange/clients-and-mobile-in-exchange-online/authenticated-client-smtp-submission
    title: Microsoft Learn, Enable or disable SMTP AUTH in Exchange Online (dated 2026-09-16)
  - id: aliasga
    resource: https://techcommunity.microsoft.com/blog/Exchange/sending-from-email-aliases-%E2%80%93-general-availability/4562543
    title: Exchange Team blog, Sending From Email Aliases - General Availability (2026-10-07)
  - id: aliasdefault
    resource: https://servolutions.com/guides/send-as-vs-send-on-behalf-vs-alias
    title: Servolutions, Send As vs Send on Behalf vs sending from an alias (2026-09-22; SendFromAliasEnabled defaults to false)
  - id: plus
    resource: https://learn.microsoft.com/en-us/exchange/recipients-in-exchange-online/plus-addressing-in-exchange-online
    title: Microsoft Learn, Plus addressing in Exchange Online (dated 2024-05-17)
  - id: throttlimits
    resource: https://learn.microsoft.com/en-us/graph/throttling-limits#outlook-service-limits
    title: Microsoft Learn, Microsoft Graph service-specific throttling limits, Outlook service limits (dated 2025-01-14)
  - id: throttling
    resource: https://learn.microsoft.com/en-us/graph/throttling
    title: Microsoft Learn, Microsoft Graph throttling guidance (429 and Retry-After; dated 2025-01-14)
  - id: batching
    resource: https://learn.microsoft.com/en-us/graph/json-batching
    title: Microsoft Learn, JSON batching (20 requests; dated 2025-02-21)
  - id: graphrs
    resource: https://github.com/sreeise/graph-rs-sdk/commits
    title: graph-rs-sdk commit history (last commit 2025-08-28, release 3.0.1 on 2025-04-20)
  - id: asyncimap
    resource: https://github.com/chatmail/async-imap
    title: async-imap (chatmail), last commit 2026-11-09
  - id: imapcodec
    resource: https://github.com/duesee/imap-codec
    title: imap-codec, last commit 2026-11-20
  - id: lettre
    resource: https://github.com/lettre/lettre/blob/master/src/transport/smtp/authentication.rs
    title: lettre SMTP authentication (Mechanism::Xoauth2; v0.11.24 prepared 2026-11-17)
  - id: gmailimap
    resource: crates/doormat-gmail/src/imap.rs and crates/doormat-gmail/src/push.rs
    title: Doormat's IMAP wire and Gmail IDLE stream
  - id: push
    resource: /decisions/push-and-arrivals.md
    title: Push and arrivals decision
  - id: engine
    resource: /decisions/sync-engine.md
    title: Sync engine decision
  - id: mapping
    resource: /research/server-state-mapping.md
    title: Mapping dismiss, keep-for-later and spam onto Gmail, Microsoft and Stalwart
  - id: fetchnote
    resource: "Pages fetched 2026-11-25 with glim and, to read each page's ms.date, with curl; a page's date is its Microsoft Learn ms.date where one is given, otherwise the fetch date"
---

# Microsoft Graph versus IMAP and SMTP for an Exchange Online mailbox

The mailbox is a university's Microsoft 365 (Exchange Online) mailbox, signed
in with OAuth. Sign-in and admin consent are researched separately. The two
candidate transports are the Graph mail API and IMAP plus SMTP with XOAUTH2 on
`outlook.office365.com`. Dates in the sources are each page's own date where
Microsoft Learn gives one.[^fetchnote]

## 1. Change feed

### Graph

- Delta is per folder. A whole mailbox is covered by tracking every folder
  separately (`/me/mailFolders/{id}/messages/delta`), with the folder list
  itself tracked by `mailFolders/delta`.[^deltamsg][^mfdelta]
- A message deleted from a folder or moved out of it appears in that
  folder's feed as `@removed` with reason `deleted`; read-state changes are
  emitted even when a filter would exclude them. The same item can appear
  more than once, in any order, and replays happen.[^msgdelta][^deltaover]
- Ids change when a message moves, unless every request carries
  `Prefer: IdType="ImmutableId"`. An immutable id stays the same across
  folders of the same mailbox and changes only when the item moves to the
  archive mailbox or is exported and re-imported. Delta links accept both id
  formats, so the header can be added without a resync.[^immut][^message]
- Token lifetime for messages and folders is not fixed: old tokens are
  evicted when an internal cache fills. An expired token returns a 4xx such
  as `syncStateNotFound`; separately, `410 Gone` with a `Location` header
  asks for a full resync.[^deltaover]
- Delta supports `$select`, `$top`, `$expand`; `$filter` only on
  `receivedDateTime` (and then at most 5,000 messages); no `$search`.[^deltamsg]
- `GET /me/messages` lists the whole mailbox, Deleted Items included, up to
  1,000 per page, so an id-only listing of a few thousand messages is a
  handful of requests.[^list]
- The beta mailbox import and export API (`mailboxItem` delta) is also per
  folder, and is the only Graph API that reads archive mailboxes; it is not
  available to personal accounts.[^mbxdelta][^mbxapi]

### IMAP on Exchange Online

- Read on 2026-11-25 before sign-in: `IMAP4 IMAP4rev1 AUTH=XOAUTH2
  LOGINDISABLED SASL-IR UIDPLUS MOVE ID UNSELECT CHILDREN IDLE NAMESPACE
  LITERAL+`. No CONDSTORE, QRESYNC, ENABLE, ESEARCH, SPECIAL-USE or
  OBJECTID.[^capmeasured] A 2022 transcript after sign-in adds only
  `CLIENTACCESSRULES CLIENTNETWORKPRESENCELOCATION BACKENDAUTHENTICATE`, and
  a table captured in March 2026 also lists no CONDSTORE or QRESYNC for
  Exchange.[^so2022][^swiftmail]
- Without CONDSTORE every pass must, per folder, check UIDVALIDITY and fetch
  `UID FLAGS` for all messages to see flag changes and expunges. A move is an
  expunge in one folder and a new UID in another, with no id linking the
  two.
- Folder roles: a 2018 `LIST` from `outlook.office365.com` marked Sent,
  Trash, Junk and Drafts with special-use attributes but gave the localized
  archive folder ("Архив") none, so the archive must be found by name.[^davmail]

### What "listed mail is never dropped" needs

Doormat removes local mail only after the server, asked by id, does not
return it.[^engine] With immutable ids, `GET /me/messages/{id}` finds a
message in whichever folder it moved to, so a removal in one folder's feed
followed by the addition in another can never lose it. IMAP has no
mailbox-wide id, so that check becomes "search every folder", by Message-ID.

Exchange Online applies the Default MRM Policy to new mailboxes; its default
tag moves items older than two years to the archive mailbox when the user has
one.[^exomrm] Such mail leaves `/me/messages` and IMAP alike and its
immutable id changes,[^immut] so a feed sees it as deleted. Whether the
university's mailboxes have an archive, and which policy they carry, is
not known.

## 2. Instant mail without a public server

### Graph

- Webhooks need a publicly reachable HTTPS endpoint that answers the
  validation within 10 s and each delivery within 3 s; failed deliveries are
  retried for up to 4 hours, and slow endpoints get notifications delayed or
  dropped.[^webhooks]
- One subscription on `/me/messages` covers the whole mailbox. Outlook
  subscriptions last at most 10,080 minutes (1,440 with resource data), at
  most 1,000 per mailbox. Message notifications arrive in under a minute on
  average and within 3 minutes at most.[^outlookcn][^cnover]
- Azure Event Hubs avoids the public URL: the client reads the hub with the
  Event Hubs SDK. It needs an Azure subscription, an event hub, and the
  "Microsoft Graph Change Tracking" service principal given the Data Sender
  role; the `notificationUrl` names the tenant of the Azure subscription that
  holds the hub.[^eventhubs] The Basic tier costs $0.015 an hour per
  throughput unit (about $11 a month) plus $0.028 per million events, with
  one day of retention.[^ehprice] Microsoft's Rust SDK has an Event Hubs
  crate.[^ehrust] Event Grid also needs an Azure subscription, and delivers
  to a handler configured on a partner topic.[^eventgrid]

### IMAP IDLE

- Exchange Online advertises IDLE and SASL-IR with XOAUTH2.[^capmeasured]
- It is reported to stop pushing during a long IDLE without sending `BYE`;
  reissuing IDLE every 10 minutes works (2025).[^angus] A 2022 fault delivered
  `EXISTS` only after `DONE`; it was fixed the same month.[^idlebug]
- It ends a session when the access token it signed in with expires
  (`BYE Session invalidated - AccessTokenExpired`). EmailEngine replaces its
  sessions 5 to 7 minutes before expiry (2026-11).[^so2022][^emailengine]
- Concurrent IMAP connections are not published; one user was told by support
  that IMAPMaxConcurrency was hit at about 15, and that the server does not
  detect dead connections, so half-open ones count against the limit for
  about 20 minutes (2019).[^qaconn]
- IMAP is on by default for all users, but off where security defaults are
  on, and can be turned off per mailbox. Its token is for
  `https://outlook.office.com/IMAP.AccessAsUser.All`, a different resource
  from Graph's, so it needs its own access token.[^popimap][^imapoauth]

### What carries over from Gmail

Doormat's Gmail stream writes only `CAPABILITY`, `AUTHENTICATE XOAUTH2`
(SASL-IR), `EXAMINE INBOX`, `IDLE` and `DONE`, renews every 8 minutes, and
replaces the session a minute before the token lapses.[^push][^gmailimap]
Every one of those commands exists on Exchange Online, and 8 minutes is
under the 10 that are reported to work. What differs: the host, the token
resource, the refusal texts (Google's base64 JSON challenge is Gmail's), and
the replacement lead, which on Exchange may need to be larger than a minute
so that no `DONE` lands after the token expires.

## 3. Mapping Doormat's actions

| Action | Graph | IMAP |
|---|---|---|
| Dismiss | `move` to well-known `archive`, the One-Click Archive folder (not the archive mailbox). Well-known names work in any mailbox language[^mailfolder] | `MOVE` to the archive folder, found by name[^davmail] |
| Trash | `move` to `deleteditems`[^mailfolder][^move] | `MOVE` to `\Trash` |
| True delete | `permanentDelete`: to the Purges folder, unreachable by the user, then removed unless a hold applies[^permdel] | `\Deleted` and `EXPUNGE` |
| Junk / not junk | `reportMessage` with `ReportAction` `junk`, `notJunk` or `phish` and `IsMessageMoveRequested`, in v1.0 since November 2026; the beta `markAsJunk` (which also blocked the sender) stopped returning data on 2025-12-30[^report][^markjunk] | `MOVE` to `\Junk` or out; no report |
| Flag | `flag.flagStatus`: `notFlagged`, `flagged`, `complete`; a due date needs a start date. This is Outlook's follow-up flag[^flag] | `\Flagged`; in 2016 a flag set in Outlook did not show over IMAP and one cleared in Outlook stayed `\Flagged`[^rebex] |
| Seen | `isRead`[^message] | `\Seen` |

- Reporting with Outlook's own Report button moves junk to Junk Email and
  adds the sender to Blocked Senders, and sends the report to Microsoft, to
  the organization's reporting mailbox (by default the global admin's), or
  both, as the admins chose.[^reportbutton][^usersettings] Whether Graph's
  `reportMessage` follows the same settings is not documented. A plain move
  is not documented as training the filter.[^mapping]
- Retention: the Default MRM Policy has no tag that empties Deleted Items, a
  Junk Email tag that deletes after 30 days, and the two-year move to the
  archive. Items deleted from Deleted Items stay in Recoverable Items for 14
  days by default, at most 30. Admins can change every tag, and Purview
  retention policies run alongside, so a university tenant can differ on all
  of these.[^exomrm][^recoverable]

## 4. Reading

- `body` is HTML unless the request sends
  `Prefer: outlook.body-content-type="text"`; `uniqueBody` is the part not
  quoted from earlier mail. `GET .../messages/{id}/$value` returns the
  message as MIME. Exchange does not store MIME, so this is generated from
  what it stores.[^messageget][^getmime]
- `internetMessageHeaders` needs `$select`.[^message] It is not always
  there: it has been seen missing from successful list and get responses
  (reproduced 2026-10-23), missing for sent mail (open service issue), and
  without From, To and Cc; the alias the mail was delivered to is not among
  them.[^elowen][^sentheaders][^missingheaders][^aliasheaders] The MIME from
  `$value` carries all headers, at one request per message.
- Exchange Online rejects mail whose headers exceed 256 KB in all or 32 KB
  each, which bounds any header fetch.[^exolimits]
- Attachments: `GET .../attachments` lists them; a `fileAttachment` has
  `isInline` and `contentId`; `/$value` gives the bytes, MIME for an attached
  message, and 405 for a reference (cloud link) attachment.
  `hasAttachments` ignores inline ones.[^attget][^fileatt][^message]
- Spam reasons, in plain words:[^spamheaders]
  - `X-Forefront-Antispam-Report`, `SFV`: the verdict. `SPM` spam, `NSPM`
    not spam, `BLK` the user's blocked senders, `SFE` the user's safe
    senders, `SKA`/`SKB` an admin allow or block list, `SKI` an allowed IP,
    `SKN` an admin rule skipped filtering, `SKS` an admin rule marked it
    spam, `SKQ` released from quarantine.
  - `CAT`: which protection decided. `SPM` spam, `HSPM` high-confidence
    spam, `BULK`, `PHSH` and `HPHSH` phishing, `SPOOF`, `MALW` malware,
    `DIMP`/`UIMP`/`GIMP`/`BIMP` impersonation (Defender only), `INTOS`
    phishing from inside the organization.
  - `SCL`: spam confidence level. In cloud tenants it does not decide the
    action. `SRV:BULK`: classed as bulk by its BCL. `SFTY`: phishing safety
    tips (9.19 domain impersonation, 9.20 user impersonation, 9.25 first
    contact). `CIP`, `CTRY`, `LANG`, `PTR`, `H`: the sending IP, its country,
    the message language, reverse DNS and HELO.
  - `X-Microsoft-Antispam`, `BCL`: bulk complaint level; higher means more
    recipients complain about this sender.
  - `Authentication-Results`: SPF, DKIM and DMARC results, and `compauth`,
    Microsoft's combined judgement of whether the From domain is genuine,
    with a reason code.
- `List-Unsubscribe` and `List-Unsubscribe-Post` are ordinary headers:
  present in the MIME, and in `internetMessageHeaders` when that is
  returned.

## 5. Sending

- `sendMail` takes the whole message as base64 MIME (`Content-Type:
  text/plain`), saves to Sent Items unless `saveToSentItems` is false, and
  answers `202 Accepted`, which means accepted, not sent.[^sendmail] MIME
  payloads are limited to 4 MB and fail with 413, so with base64 about 3 MB
  of message fits.[^postmsg][^useapi] Larger mail goes through a JSON draft
  with upload sessions for attachments from 3 to 150 MB, in pieces of at most
  4 MB.[^largeatt]
- A draft created with an immutable id keeps that id after sending, so the
  Sent Items copy can be fetched by it, once the send has completed.[^immut]
- Message-ID: Graph's MIME `sendMail` keeps `Message-ID`, `In-Reply-To` and
  `References`, but replaces custom `X-` headers, `Date` and the From
  display name. Outlook's SMTP replaces the Message-ID (the original
  survives as `X-Microsoft-Original-Message-ID`) and reports the new one in
  its reply to `DATA`, which git send-email reads for
  `smtp.office365.com`.[^proxy][^gitsend] If that reply is lost, the
  client does not know the id the sent copy carries.
- The sent copy can be found with
  `$filter=internetMessageId eq '<id>'`, URL-encoded.[^findbyid]
- SMTP AUTH has an organization switch and a per-mailbox override that wins;
  security defaults turn it off, and Microsoft recommends turning it off
  except for mailboxes that need it.[^smtpauth] It is off by default in
  tenants created since 2020, per a third-party project.[^proxy] Read on
  2026-11-25: port 587 offers `AUTH LOGIN XOAUTH2` and `SIZE 157286400`.[^capmeasured]
- Limits on a mailbox: 30 messages a minute, 10,000 recipients a day;
  messages up to 35 MB sent and 36 MB received by default, up to 150 MB if
  the admin raises it.[^exolimits]
- Aliases: sending from a proxy address needs `SendFromAliasEnabled`, which
  is off by default; while it is off, Exchange rewrites an alias in From to
  the primary address. It became generally available on 2026-10-07, and
  replies then go out from the alias they were sent to.[^aliasga][^aliasdefault]
  Plus addressing is on by default, but mail cannot be sent from a plus
  address.[^plus]

## 6. Limits

- Graph, per app and mailbox: 10,000 requests in 10 minutes, 4 concurrent
  requests, 150 MB uploaded in 5 minutes. A batch holds at most 20 requests,
  each counted against the limits, and Graph passes at most 4 of them to
  Outlook at a time. Throttling answers 429 with `Retry-After`.[^throttlimits][^batching][^throttling]
- IMAP throttling in Exchange Online is not published (see the 15 above).[^qaconn]
- First sync, estimated, not measured: listing is cheap (1,000 ids a page);
  if each message costs one request (for its headers or its MIME), the cap is
  1,000 messages a minute and 4 concurrent requests of a few hundred
  milliseconds give several hundred a minute, so a few thousand messages take
  a few minutes. Gmail's quota allows about 90 a minute.

## 7. Rust

- Graph: graph-rs-sdk's last commit was 2025-08-28.[^graphrs] A thin client
  on reqwest, like the Gmail backend, needs only JSON paging, the delta
  links, `Prefer` headers and `Retry-After`.
- IMAP and SMTP: async-imap (commits in November 2026) and imap-codec
  (November 2026) are maintained; lettre supports XOAUTH2 for
  SMTP.[^asyncimap][^imapcodec][^lettre]
- Doormat already has an IMAP response parser and an IDLE session in
  `doormat-gmail`. The parser and the command writing are not Gmail-specific;
  the endpoint, refusal classifier, renewal interval and token source are,
  and would become per-provider settings.[^gmailimap]

## 8. A personal outlook.com account

Graph mail, delta, subscriptions and `reportMessage` accept personal
accounts; the beta mailbox import and export API does not.[^msgdelta][^outlookcn][^report][^mbxdelta]
Its retention is the consumer one (Deleted Items 30 days, Junk 10 or 30).[^mapping]
Graph sends from the primary address only, and Outlook.com's SMTP also
replaces the Message-ID.[^proxy]

## Comparison

| Point | Graph | IMAP and SMTP (XOAUTH2) |
|---|---|---|
| Change feed | Delta per folder, removals and moves reported | Per folder, no CONDSTORE/QRESYNC: all UIDs and flags each pass |
| Id across moves | Immutable id, mailbox-wide | UID per folder only |
| Feed expiry | Unfixed lifetime, `syncStateNotFound` or `410` | UIDVALIDITY change |
| Instant mail | Webhook (public HTTPS) or paid Event Hub; up to 3 min | IDLE, renew about every 10 min, reconnect at token expiry |
| Folder roles | Locale-free well-known names, `archive` included | Special-use on Sent/Trash/Junk/Drafts, not on the archive |
| Junk | `reportMessage` (v1.0) | Move only |
| Flag | Outlook follow-up flag | `\Flagged`, loosely tied to Outlook's |
| Headers | `$select` (sometimes absent) or MIME by `$value` | Full header fetch |
| Message-ID on send | Kept (MIME, at most 4 MB) | Replaced by the server |
| Tenant switches | Admin consent | IMAP and SMTP AUTH can each be off |
| Rate | 10,000 requests / 10 min, 4 concurrent, per mailbox | Unpublished |

## What the built backend settled (2026-12-30)

Doormat's Microsoft backend is Graph (see
`/decisions/microsoft-backend.md`). Three facts from this document shaped it
and are worth keeping next to the reasons above:

- **Graph only, so no push.** The sign-in grants a Graph token, not an
  Exchange one, so no IMAP IDLE can be opened with it; a webhook would need a
  public address. The backend leaves `push()` empty and the timer drives the
  account, at the cost of latency only.
- **No aliases, no plus.** `identities()` returns the primary address alone:
  Graph has no verified send-as list for a delegated token, and the tenant
  switch that would allow alias sending is off by default.
- **Two API details Graph does not give the way this document assumed:** a
  message's `size` is not selectable on `/me/messages` (the request is refused
  with "Could not find a property named 'size'"), and `wellKnownName` is beta
  only, so folder roles come from asking for the six folders by their
  well-known names in the path (`/me/mailFolders/inbox` and so on), which works
  in every mailbox language.

## What this means for Doormat

- **Listed mail is never dropped:** Graph, because an immutable id can be
  asked for wherever the message moved. IMAP would need a search of every
  folder by Message-ID.
- **Instant mail on a running Mac:** IMAP IDLE, used only as a wake-up
  signal, as for Gmail; Graph push needs the VPS relay or an Azure bill, and
  Microsoft allows itself up to 3 minutes. IDLE latency on Exchange Online
  is not measured.
- **Dismiss, junk with training, a flag Outlook shows:** Graph.
- **Spam reasons and unsubscribe:** either; Graph through MIME when the
  header list is missing.
- **Never sent twice:** Graph's MIME `sendMail`, whose Message-ID is the one
  Doormat made; SMTP's is replaced. Mail over about 3 MB needs the draft path.
- **Reply from the address it arrived at:** neither unless the university
  turned on sending from aliases; plus addresses never.
- **Mail the tenant moves to the archive mailbox:** neither transport keeps
  it in view; the engine would see it as deleted.

[^deltamsg]: Microsoft Learn, Get incremental changes to messages in a folder (2024-11-07)
[^msgdelta]: Microsoft Learn, message delta v1.0
[^deltaover]: Microsoft Learn, Use delta query to track changes
[^immut]: Microsoft Learn, immutable identifiers for Outlook resources (2024-11-07)
[^mfdelta]: Microsoft Learn, mailFolder delta (2024-06-21)
[^list]: Microsoft Learn, List messages (2024-06-21)
[^mbxapi]: Microsoft Learn, mailbox import and export APIs, beta (2024-12-06)
[^mbxdelta]: Microsoft Learn, mailboxItem delta, beta
[^exomrm]: Microsoft Learn, Default Retention Policy in Exchange Online
[^recoverable]: Microsoft Learn, Recoverable Items folder (2026-09-25)
[^capmeasured]: Capabilities read directly from Exchange Online, 2026-11-25
[^so2022]: Stack Overflow, IMAP + Office365 + XOAUTH2 re-authentication (2022)
[^swiftmail]: SwiftMail README, capability table (Exchange captured 2026-03-05)
[^davmail]: DavMail feature request 118 (2018)
[^rebex]: Rebex Q&A, Clearing the message flag from Outlook (2016)
[^cnover]: Microsoft Learn, change notifications overview (2024-12-27)
[^outlookcn]: Microsoft Learn, Change notifications for Outlook resources
[^webhooks]: Microsoft Learn, Receive change notifications through webhooks
[^eventhubs]: Microsoft Learn, Receive change notifications through Azure Event Hubs
[^ehprice]: Azure Event Hubs pricing (2026-11-25)
[^eventgrid]: Microsoft Learn, Graph API change events through Azure Event Grid
[^ehrust]: Azure SDK for Rust, azure_messaging_eventhubs
[^angus]: Angus Mail issue 176 (2025-09)
[^emailengine]: EmailEngine commit 500e4d2 (2026-11-06)
[^qaconn]: Microsoft Q&A, "User is authenticated but not connected" (2019)
[^idlebug]: Microsoft Tech Community, Office 365 IMAP IDLE is broken (2022)
[^imapoauth]: Microsoft Learn, Authenticate an IMAP, POP or SMTP connection using OAuth (2021-09-21)
[^popimap]: Microsoft Learn, POP3 and IMAP4 in Exchange Online (2023-10-31)
[^mailfolder]: Microsoft Learn, mailFolder resource (2024-08-23)
[^move]: Microsoft Learn, message move (2024-04-04)
[^permdel]: Microsoft Learn, message permanentDelete (2025-01-17)
[^report]: Microsoft Learn, message reportMessage v1.0 (2026-11-04)
[^markjunk]: Microsoft Learn, message markAsJunk, beta, deprecated
[^reportbutton]: Microsoft Learn, Report phishing and suspicious emails in Outlook for admins
[^usersettings]: Microsoft Learn, Configure user reported message settings
[^flag]: Microsoft Learn, followupFlag resource (2024-04-03)
[^message]: Microsoft Learn, message resource (2024-08-23)
[^messageget]: Microsoft Learn, Get message (2024-06-21)
[^getmime]: Microsoft Learn, Get MIME content of a message (2024-11-07)
[^elowen]: Elowen docs, Microsoft Graph adapter (2026-10-23)
[^sentheaders]: msgraph-sdk-dotnet issue 3025 (2025-11)
[^missingheaders]: Stack Overflow, Graph missing some InternetMessageHeaders
[^aliasheaders]: Stack Overflow, Getting all email headers with Microsoft Graph
[^attget]: Microsoft Learn, Get attachment (2024-08-08)
[^fileatt]: Microsoft Learn, fileAttachment resource (2024-09-23)
[^spamheaders]: Microsoft Learn, Anti-spam message headers in Microsoft 365 (2026-07-27)
[^exolimits]: Microsoft Learn, Exchange Online limits (2026-11-11)
[^sendmail]: Microsoft Learn, user sendMail (2024-06-21)
[^postmsg]: Microsoft Learn, Create message (MIME 4 MB)
[^useapi]: Microsoft Learn, Use the Microsoft Graph API (4 MB writes)
[^largeatt]: Microsoft Learn, Attach large files to Outlook messages (2024-11-07)
[^proxy]: gmail-to-outlook-proxy README (2026-11-19)
[^gitsend]: git send-email documentation, --outlook-id-fix
[^findbyid]: Stack Overflow, find message by internetMessageId
[^smtpauth]: Microsoft Learn, Enable or disable SMTP AUTH in Exchange Online (2026-09-16)
[^aliasga]: Exchange Team blog, Sending From Email Aliases - General Availability (2026-10-07)
[^aliasdefault]: Servolutions, sending from an alias (2026-09-22)
[^plus]: Microsoft Learn, Plus addressing in Exchange Online (2024-05-17)
[^throttlimits]: Microsoft Learn, Outlook service limits (2025-01-14)
[^throttling]: Microsoft Learn, throttling guidance (2025-01-14)
[^batching]: Microsoft Learn, JSON batching (2025-02-21)
[^graphrs]: graph-rs-sdk commit history
[^asyncimap]: async-imap (chatmail)
[^imapcodec]: imap-codec
[^lettre]: lettre SMTP authentication
[^gmailimap]: Doormat's IMAP wire and Gmail IDLE stream
[^push]: Push and arrivals decision
[^engine]: Sync engine decision
[^mapping]: Mapping dismiss, keep-for-later and spam
[^fetchnote]: Pages fetched 2026-11-25 with glim and curl
