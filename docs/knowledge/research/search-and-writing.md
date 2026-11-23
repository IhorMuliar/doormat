---
type: Finding
title: Evidence for search, attachments and writing in a personal mail client
description: People search mail with one word and prefer newest-first results over relevance ranking, Gmail's 2025 relevance default was badly received, and no client guards against sending from the wrong address beyond replying from the address a message was sent to.
tags: [mail, client, ux, search, compose, aliases]
status: stable
generated: { by: claude-code/fable-5-2, at: "2026-11-23T09:30:00Z" }
stale_after: "2027-05-23T00:00:00Z"
sources:
  - id: sis
    resource: https://microsoft.com/en-us/research/wp-content/uploads/2003/01/siscore-sigir2003-final.pdf
    title: Dumais et al. - Stuff I've Seen (SIGIR 2003)
  - id: elsweiler08
    resource: https://dl.acm.org/doi/pdf/10.1145/1402256.1402260
    title: Elsweiler et al. - what people remember when re-finding email (2008)
  - id: tblogs
    resource: https://epub.uni-regensburg.de/22696/1/sigir2011_email_logs.pdf
    title: Elsweiler et al. - re-finding in Thunderbird interaction logs (SIGIR 2011)
  - id: yahoo
    resource: https://dl.acm.org/doi/pdf/10.1145/3038912.3052658
    title: Carmel et al. - Yahoo mail search logs (WWW 2017)
  - id: gmailrel
    resource: https://blog.google/products-and-platforms/products/gmail/gmail-search-update-relevant-emails
    title: Gmail - most relevant search results (2025)
  - id: gmailreddit
    resource: https://www.reddit.com/r/technology/comments/1jfz8xh/gmails_new_ai_search_now_sorts_emails_by/
    title: Reddit reaction to Gmail relevance sorting (2025)
  - id: heyfiles
    resource: https://help.hey.com/article/785-all-files
    title: HEY - All Files
  - id: applecompose
    resource: https://support.apple.com/guide/mail/change-composing-settings-cpmlprefcomp/mac
    title: Apple Mail composing settings
  - id: mimealias
    resource: https://mimestream.com/help/user-guide/aliases
    title: Mimestream - aliases
  - id: fmwild
    resource: https://fastmail.help/hc/en-us/articles/1500000277942-Catch-all-wildcard-aliases
    title: Fastmail - catch-all wildcard aliases
  - id: stauth
    resource: https://stalw.art/docs/mta/inbound/auth
    title: Stalwart - inbound authentication (mustMatchSender)
  - id: gundo
    resource: https://support.google.com/mail/answer/2819488?hl=en
    title: Gmail - undo send
  - id: plaintext
    resource: https://mathiasbynens.be/notes/gmail-plain-text
    title: Gmail plain-text line wrapping
  - id: research
    resource: "glim research by two sonnet subagents, 2026-11-23, reports reviewed in the main session; not independently re-fetched. The writing findings came from search excerpts only."
---

# Evidence for search, attachments and writing in a personal mail client

Companion to [prior art](/research/prior-art.md).

## Search

- Queries are short: 1.59 words on average in one study, 90.9 percent single
  words (often partial) in Thunderbird logs, about 70 percent one term at
  Yahoo. A person's or company's name is in 25 to 55 percent of
  queries.[^sis][^tblogs][^yahoo]
- People remember the topic (85 percent of tasks), the sender (77 percent),
  roughly when (58 percent), and that there was an attachment (13
  percent).[^elsweiler08]
- Given the choice, users sorted results by date in 5,037 of 8,254 queries
  and by rank in 2,038, whichever default they started with.[^sis]
- Gmail made "Most relevant" the default in March 2025; the top reaction was
  "Literally no one wants this". No praise was found for Apple Mail's Top
  Hits either.[^gmailrel][^gmailreddit][^research]
- 25.2 percent of Thunderbird queries returned nothing, so partial-word
  matching matters.[^tblogs]
- 48 percent of queries in one deployment used a filter, mostly file type and
  date; advanced syntax was rated 2.35 out of 5. A 300-character preview was
  rated 4.06 out of 5.[^sis]
- Most opened results are recent: 46 percent under a month old, 89 percent
  under a year.[^sis]

## Attachments

HEY's All Files lists attachments newest first, filterable by type and
sender, with the parent thread shown; no usage data exists for it. Gmail,
Fastmail and Shortwave find files with `filename:`.[^heyfiles][^research]

## Writing and sender identity

- Apple Mail and Mimestream reply from the address the message was sent to.
  This fails when that address is not in the headers (Bcc, forwarding) or
  when several of the user's addresses are on one message.[^applecompose][^mimealias][^research]
- No client was found with a guard against sending from the wrong address;
  the nearest is Mimestream flashing "Updated" when the From
  changes.[^mimealias][^research]
- Fastmail lets the user type any address on a wildcard domain as From while
  composing.[^fmwild] Gmail needs each address added and verified first, and
  ends send-as for third-party addresses in January 2027.[^research]
- Stalwart checks only the envelope sender against the account's addresses;
  sending as an arbitrary local address needs the `mustMatchSender`
  exception described in aliases and send-as (personal knowledge bundle, `mail/aliases-and-send-as.md`).[^stauth]
- Undo-send windows are 5 to 30 seconds (Gmail default 5, Apple Mail default
  10).[^gundo][^applecompose]
- Gmail hard-wraps outgoing plain text at 78 characters, which reads badly on
  narrow screens; `format=flowed` support is patchy.[^plaintext][^research]

[^sis]: Dumais et al. - Stuff I've Seen (SIGIR 2003)
[^elsweiler08]: Elsweiler et al. - what people remember when re-finding email (2008)
[^tblogs]: Elsweiler et al. - re-finding in Thunderbird interaction logs (SIGIR 2011)
[^yahoo]: Carmel et al. - Yahoo mail search logs (WWW 2017)
[^gmailrel]: Gmail - most relevant search results (2025)
[^gmailreddit]: Reddit reaction to Gmail relevance sorting (2025)
[^heyfiles]: HEY - All Files
[^applecompose]: Apple Mail composing settings
[^mimealias]: Mimestream - aliases
[^fmwild]: Fastmail - catch-all wildcard aliases
[^stauth]: Stalwart - inbound authentication (mustMatchSender)
[^gundo]: Gmail - undo send
[^plaintext]: Gmail plain-text line wrapping
[^research]: glim research by two sonnet subagents, 2026-11-23
