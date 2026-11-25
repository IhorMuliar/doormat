---
type: Finding
title: Mapping dismiss, keep-for-later and spam onto Gmail, Microsoft and Stalwart
description: Trash and Junk are purged after about 30 days on Gmail, Outlook.com and Stalwart, so a client's "out of the inbox but searchable forever" action must be an archive; the flag or star is the only keep-for-later marker on all backends, and only Stalwart and Microsoft expose why a message was judged spam.
tags: [mail, client, gmail, outlook, stalwart, jmap, spam, retention]
status: stable
generated: { by: claude-code/opus-5-5, at: "2026-11-25T07:40:00Z" }
stale_after: "2027-05-22T00:00:00Z"
sources:
  - id: gtrash
    resource: https://support.google.com/mail/answer/7401?hl=en
    title: Gmail help - delete or recover deleted messages
  - id: garchive
    resource: https://support.google.com/mail/answer/6576?hl=en
    title: Gmail help - archive or mute messages
  - id: glabels
    resource: https://developers.google.com/gmail/api/guides/labels
    title: Gmail API labels guide
  - id: gimap
    resource: https://developers.google.com/workspace/gmail/imap/imap-extensions
    title: Gmail IMAP extensions
  - id: msdeleted
    resource: https://support.microsoft.com/en-us/outlook/mail/recover-and-restore-deleted-items-in-outlook
    title: Outlook - recover and restore deleted items
  - id: msstorage
    resource: https://support.microsoft.com/en-us/outlook/storage-limits-in-outlook-com
    title: Outlook.com storage limits
  - id: exomrm
    resource: https://learn.microsoft.com/en-us/exchange/security-and-compliance/messaging-records-management/default-retention-policy
    title: Exchange Online default retention policy
  - id: graphfolder
    resource: https://learn.microsoft.com/en-us/graph/api/resources/mailfolder?view=graph-rest-1.0
    title: Microsoft Graph mailFolder resource
  - id: graphmbx
    resource: https://learn.microsoft.com/en-us/graph/api/resources/mailbox-import-export-api-overview?view=graph-rest-beta
    title: Microsoft Graph mailbox import and export APIs, beta (primary, shared and archive mailboxes)
  - id: graphreport
    resource: https://learn.microsoft.com/en-us/graph/api/message-reportmessage?view=graph-rest-beta
    title: Microsoft Graph message reportMessage
  - id: msheaders
    resource: https://learn.microsoft.com/en-us/defender-office-365/message-headers-eop-mdo
    title: Anti-spam message headers in Microsoft 365
  - id: stmaint
    resource: https://stalw.art/docs/email/settings/maintenance
    title: Stalwart maintenance settings
  - id: starchive
    resource: https://github.com/stalwartlabs/stalwart/discussions/2712
    title: Stalwart discussion 2712 - archive folder on existing accounts
  - id: stjmap
    resource: /research/stalwart-jmap-behaviour.md
    title: What Stalwart 0.16 does that a JMAP client must handle
  - id: sttrain
    resource: https://stalw.art/docs/spamfilter/classifier/training
    title: Stalwart spam classifier training
  - id: stspam
    resource: https://stalw.art/docs/spamfilter/settings/general
    title: Stalwart spam filter settings
  - id: rfc8621
    resource: https://www.rfc-editor.org/rfc/rfc8621.html
    title: RFC 8621 JMAP for Mail
  - id: rfc8058
    resource: https://rfc-editor.org/info/rfc8058
    title: RFC 8058 one-click unsubscribe
  - id: gspamwhy
    resource: https://spamresource.com/2025/10/gmail-nine-reasons-your-mail-went-to.html
    title: Gmail - nine reasons your mail went to spam
  - id: shdone
    resource: https://help.superhuman.com/hc/en-us/articles/47439134613773-Mark-Done
    title: Superhuman - Mark Done
  - id: mssnooze
    resource: https://mimestream.com/help/user-guide/snoozing
    title: Mimestream - snoozing
  - id: research
    resource: "glim research by two sonnet subagents, 2026-11-22, reports reviewed in the main session; not independently re-fetched"
---

# Mapping dismiss, keep-for-later and spam onto Gmail, Microsoft and Stalwart

Researched for a personal mail client whose main action is "read, then get it
out of the inbox, but keep it searchable for years". Access and OAuth are in
third-party client access (personal knowledge bundle, `mail/third-party-client-access.md`).

## Trash is not a place to keep mail

| Provider | Trash / Deleted Items | Spam / Junk |
|---|---|---|
| Gmail, Workspace | Purged after 30 days, fixed[^gtrash] | 30 days (no first-party page found)[^research] |
| Outlook.com | Purged after 30 days[^msdeleted] | 30 or 10 days; Microsoft's pages disagree[^msdeleted][^msstorage] |
| Exchange Online | Admin policy; none by default[^exomrm] | Junk tag deletes after 30 days[^exomrm] |
| Stalwart | `expungeTrashAfter`, default 30 days, `null` disables[^stmaint] | Same setting[^stmaint] |

A "delete" habit that relies on searching Trash later loses mail after about a
month on every one of the user's providers except a Stalwart reconfigured to
never expunge.

## Dismiss means archive

- Gmail API: remove the `INBOX` label; the message stays in All Mail. A reply
  brings the thread back to the inbox.[^garchive][^glabels]
- Microsoft Graph: move to the `archive` well-known folder. This is the
  one-click Archive folder, not the Exchange Online Archive mailbox, which
  Graph's mail API cannot reach; only the beta mailbox import and export API
  reads archive mailboxes.[^graphfolder][^graphmbx]
- JMAP on Stalwart: move to the mailbox with role `archive`. Stalwart 0.16
  creates no such mailbox, not even for new accounts, unless its
  `defaultFolders` setting lists one, so a client creates it before the first
  dismiss; a user reported archived mail vanishing without
  it.[^rfc8621][^stjmap][^starchive]
- Superhuman, Spark, Thunderbird and Mailspring all map their single
  Done/Archive action this way.[^shdone][^research]

## Keep-for-later marker

The flag is the only marker present on all backends: Gmail `STARRED`, Graph
`flag`, JMAP `$flagged`. It shows in each provider's own apps and is
searchable server-side.[^gimap][^rfc8621][^research] Anything finer needs a
per-provider equivalent: a Gmail user label, an Outlook category or folder, a
JMAP keyword or mailbox on Stalwart.[^research] Snooze is not exposed by the
Gmail API, so clients keep it locally.[^mssnooze]

## Spam: reporting, reasons and unsubscribe

- Not-spam: Gmail, remove the `SPAM` label and add `INBOX`; Graph,
  `reportMessage` with `notJunk` (a plain move is not documented as training
  the filter); Stalwart, set `$notjunk` or move out of Junk, which trains the
  classifier (it needs 100 spam and 100 ham samples and retrains every 12
  hours).[^glabels][^graphreport][^sttrain]
- Why it was marked spam: Stalwart writes `X-Spam-Result` with every matched
  rule and score; Microsoft writes `X-Forefront-Antispam-Report` with category
  and verdict; Gmail shows a reason banner in its web UI and no source shows
  the API exposing it, so for Gmail a client can show only SPF, DKIM and DMARC
  results.[^stspam][^msheaders][^gspamwhy][^research]
- One-click unsubscribe (RFC 8058) is an HTTPS POST allowed only when a valid
  DKIM signature covers the headers, and it tells the sender the address is
  live. Consumer-protection advice is to unsubscribe only from senders you
  recognise.[^rfc8058][^research]

[^gtrash]: Gmail help - delete or recover deleted messages
[^garchive]: Gmail help - archive or mute messages
[^glabels]: Gmail API labels guide
[^gimap]: Gmail IMAP extensions
[^msdeleted]: Outlook - recover and restore deleted items
[^msstorage]: Outlook.com storage limits
[^exomrm]: Exchange Online default retention policy
[^graphfolder]: Microsoft Graph mailFolder resource
[^graphmbx]: Microsoft Graph mailbox import and export APIs, beta
[^graphreport]: Microsoft Graph message reportMessage
[^msheaders]: Anti-spam message headers in Microsoft 365
[^stmaint]: Stalwart maintenance settings
[^stjmap]: What Stalwart 0.16 does that a JMAP client must handle
[^starchive]: Stalwart discussion 2712 - archive folder on existing accounts
[^sttrain]: Stalwart spam classifier training
[^stspam]: Stalwart spam filter settings
[^rfc8621]: RFC 8621 JMAP for Mail
[^rfc8058]: RFC 8058 one-click unsubscribe
[^gspamwhy]: Gmail - nine reasons your mail went to spam
[^shdone]: Superhuman - Mark Done
[^mssnooze]: Mimestream - snoozing
[^research]: glim research by two sonnet subagents, 2026-11-22
