---
type: Finding
title: Signing a self-registered client in to a Microsoft 365 work or school mailbox needs an admin in a default tenant
description: Since late 2025 the default ("Microsoft-managed") user consent policy of a Microsoft 365 tenant stops users consenting to Mail.Read, Mail.ReadWrite, IMAP.AccessAsUser.All and EWS for any app except six allow-listed mail clients (Thunderbird, Apple Mail, Spark, eM Client, two Android mail apps), and risk-based step-up already stops users consenting to an unverified multitenant app beyond sign-in, so a self-registered Doormat client reaches a work mailbox only with admin consent; six Microsoft-owned client ids, however, are pre-authorised against Graph, so the Teams or Office client id reads and writes the whole mailbox with no consent screen and no grant at all (confirmed on one work tenant), which no user consent policy can block but also leaves the user with nothing to revoke and the tenant nothing to see; publisher verification needs a registered company and would not lift the mail exclusion; basic auth for IMAP is gone, SMTP basic auth goes off by default at the end of December 2026, EWS is being switched off until it is gone on 1 April 2027, external auto-forwarding is off by default, and borrowing Thunderbird's client id works technically against Mozilla's explicit request and Microsoft's terms; one sign-in through a throwaway registration, rung by rung, shows which rule a tenant applies.
tags: [microsoft, outlook, entra, oauth, consent, graph, imap, smtp, sign-in, research]
status: stable
generated: { by: deepseek-v4-1-flash-1017-uncensored, at: "2026-12-30T10:40:00Z" }
stale_after: "2027-04-01T00:00:00Z"
sources:
  - id: consentpol
    resource: https://learn.microsoft.com/en-us/entra/identity/enterprise-apps/manage-app-consent-policies
    title: Microsoft Learn, Manage app consent policies (Microsoft-managed policy's excluded permissions, mail client policy with six app ids); last changed 2026-11-19, mail rules added 2026-01-23 and revised 2026-06-01
  - id: usercons
    resource: https://learn.microsoft.com/en-us/entra/identity/enterprise-apps/configure-user-consent
    title: Microsoft Learn, Configure how users consent to applications (built-in policies microsoft-user-default-low and -legacy; user assignment forces admin consent); fetched 2026-11-25
  - id: waves
    resource: https://accesslens.co.uk/blog/microsoft-oauth-consent-defaults-2026
    title: AccessLens, How Microsoft is quietly locking down OAuth app consent (three waves MC1097272 July 2025, MC1163922 October to November 2025, MC1304287 June to July 2026); vendor blog, 2026-07-29
  - id: mc1097272
    resource: https://portal.changepilot.cloud/mc1097272
    title: Message center MC1097272 as mirrored by ChangePilot (tenants on the open default moved to the Microsoft-managed policy, July to August 2025)
  - id: stepup
    resource: https://learn.microsoft.com/en-us/entra/identity/enterprise-apps/configure-risk-based-step-up-consent
    title: Microsoft Learn, Configure risk-based step-up consent (on by default; AADSTS90094 and the "Risky application detected" audit); last changed 2026-06-15
  - id: pubver
    resource: https://learn.microsoft.com/en-us/entra/identity-platform/publisher-verification-overview
    title: Microsoft Learn, Publisher verification (November 2020 rule, requirements, no charge); last content change 2025-08-27
  - id: pubind
    resource: https://learn.microsoft.com/en-us/answers/questions/6040864/can-an-individual-developer-without-a-registered-b
    title: Microsoft Q&A, Can an individual developer without a registered business obtain publisher verification (AI-generated answer citing the requirements); 2026-10-17, low trust
  - id: pcverify
    resource: https://learn.microsoft.com/en-us/partner-center/enroll/understand-the-verification-process
    title: Microsoft Learn, Understand the verification process in Partner Center (business must be legally registered and active); fetched 2026-11-25
  - id: consenterr
    resource: https://learn.microsoft.com/en-us/entra/identity/enterprise-apps/application-sign-in-unexpected-user-consent-error
    title: Microsoft Learn, Unexpected error when performing consent (AADSTS90093, 90094, 900941, 900981, 65004); last changed 2026-06-15
  - id: errcodes
    resource: https://learn.microsoft.com/en-us/entra/identity-platform/reference-error-codes
    title: Microsoft Learn, Microsoft Entra authentication and authorization error codes (AADSTS90095, 53003, 50076, 50079, 50020, 700016, 50194, 700082, 70043, 50173); fetched 2026-11-25
  - id: acwf
    resource: https://learn.microsoft.com/en-us/entra/identity/enterprise-apps/admin-consent-workflow-overview
    title: Microsoft Learn, Overview of the admin consent workflow (what the user sees, reviewers, email notifications); fetched 2026-11-25
  - id: acreview
    resource: https://learn.microsoft.com/en-us/entra/identity/enterprise-apps/review-admin-consent-requests
    title: Microsoft Learn, Review and take action on admin consent requests (approval is tenant-wide unless user assignment restricts it); fetched 2026-11-25
  - id: singleuser
    resource: https://learn.microsoft.com/en-us/entra/identity/enterprise-apps/grant-consent-single-user
    title: Microsoft Learn, Grant consent on behalf of a single user (consentType Principal; My Apps shows and revokes it); fetched 2026-11-25
  - id: adminurl
    resource: https://learn.microsoft.com/en-us/entra/identity/enterprise-apps/grant-admin-consent
    title: Microsoft Learn, Grant tenant-wide admin consent (the adminconsent URL); fetched 2026-11-25
  - id: graphperm
    resource: https://learn.microsoft.com/en-us/graph/permissions-reference
    title: Microsoft Graph permissions reference (Mail.ReadWrite and Mail.Send delegated, AdminConsentRequired No); fetched 2026-11-25
  - id: imapoauth
    resource: https://learn.microsoft.com/en-us/exchange/client-developer/legacy-protocols/how-to-authenticate-an-imap-pop-smtp-application-by-using-oauth
    title: Microsoft Learn, Authenticate an IMAP, POP or SMTP connection using OAuth (scope strings, offline_access, auth code and device code flows); fetched 2026-11-25
  - id: basicauth
    resource: https://learn.microsoft.com/en-us/exchange/clients-and-mobile-in-exchange-online/deprecation-of-basic-authentication-exchange-online
    title: Microsoft Learn, Deprecation of Basic authentication in Exchange Online (disabled in all tenants, cannot be re-enabled; app passwords; SMTP AUTH disabled where unused); fetched 2026-11-25
  - id: smtpbasic
    resource: https://techcommunity.microsoft.com/blog/exchange/updated-exchange-online-smtp-auth-basic-authentication-deprecation-timeline/4489835
    title: Exchange Team blog, Updated SMTP AUTH Basic Authentication deprecation timeline, 2026-01-27, with Microsoft replies of 2026-11-19 (no opt-out planned)
  - id: ews
    resource: https://techcommunity.microsoft.com/blog/exchange/exchange-online-ews-your-time-is-almost-up/4492361
    title: Exchange Team blog, Exchange Online EWS, your time is almost up, 2026-02-05, updated 2026-10-27
  - id: ewsnov
    resource: https://techcommunity.microsoft.com/blog/microsoftmissioncriticalblog/coffee-corner-november-2026-%E2%80%93-ews-countdown-teams-versions-and-guest-invitation-/4574377
    title: Microsoft Mission Critical blog, Coffee Corner November 2026 (MC1485116; tenants switched off in waves; 1 April 2027 permanent), 2026-11-18
  - id: dcfca
    resource: https://learn.microsoft.com/en-us/entra/identity/conditional-access/concept-authentication-flows
    title: Microsoft Learn, Authentication flows as a condition in Conditional Access (device code flow high risk, protocol tracking, AADSTS530036); fetched 2026-11-25
  - id: mmp
    resource: https://learn.microsoft.com/en-us/entra/identity/conditional-access/managed-policies
    title: Microsoft Learn, Microsoft-managed Conditional Access policies (Block device code flow; P2 or Business Premium); last changed 2026-11-04
  - id: mmpblog
    resource: https://techcommunity.microsoft.com/blog/microsoft-entra-blog/new-microsoft-managed-policies-to-raise-your-identity-security-posture/4286758
    title: Microsoft Entra blog, New Microsoft-managed policies (block device code flow for tenants without use in 25 days), 2025-02-20
  - id: appreg
    resource: https://learn.microsoft.com/en-us/entra/identity/role-based-access-control/delegate-app-roles
    title: Microsoft Learn, Delegate application management permissions ("Users can register applications" defaults to yes; the access-denied message); fetched 2026-11-25
  - id: edu
    resource: https://learn.microsoft.com/en-us/microsoft-365/education/guide/1-reference/design-tenant-configurations
    title: Microsoft Learn, M365 Education, design tenant configuration (all users can register apps by default); fetched 2026-11-25
  - id: breaking
    resource: https://learn.microsoft.com/en-us/entra/identity-platform/reference-breaking-changes
    title: Microsoft Learn, Updates and breaking changes (June 2024, applications must be registered in a directory); fetched 2026-11-25
  - id: solodev
    resource: https://learn.microsoft.com/en-us/answers/questions/6042112/no-path-for-a-solo-developer-to-get-an-entra-clien
    title: Microsoft Q&A, No path for a solo developer to get an Entra client ID (personal account, Developer Program and Business trial routes all refused or card-gated), 2026-10-19
  - id: preauth
    resource: "authorize request with the Microsoft Teams client id against the owner's tenant on 2026-12-30: no consent screen, code returned, /me and /me/messages read, refresh token exchanged, nothing in My Apps"
    title: Direct test, 2026-12-30
  - id: preauthphish
    resource: https://plerion.com/cloud-knowledge-base/entra-id-first-party-client-ids-bound-oauth-phish-their-pre-consented-graph-permissions
    title: Plerion, Entra ID first-party client ids bound OAuth phish to their pre-consented Graph permissions (no consent prompt, no grant object, `.default` gives no refresh token), 2026-10-30
  - id: gpc
    resource: https://github.com/zh54321/GraphPreConsentExplorer/blob/main/GraphPreConsent.yaml
    title: GraphPreConsentExplorer dataset (per-client pre-consented Graph scopes and working reply addresses, collected by trying ~1600 first-party clients), read 2026-12-30
  - id: cloudpeass
    resource: https://github.com/peass-ng/CloudPEASS/blob/main/src/azure/definitions.py
    title: CloudPEASS definitions (EMAIL_FOCI_APPS map of which first-party client can obtain which mail scope), main branch 2026-12
  - id: disable
    resource: https://learn.microsoft.com/en-us/entra/identity/enterprise-apps/disable-user-sign-in-portal
    title: Microsoft Learn, Disable user sign-in for application (no tokens are issued once done), last changed 2026-10-15
  - id: forward
    resource: https://learn.microsoft.com/en-us/defender-office-365/outbound-spam-policies-external-email-forwarding
    title: Microsoft Learn, Control automatic external email forwarding (off by default since 2021; NDR 5.7.520); fetched 2026-11-25
  - id: tbsrc
    resource: https://github.com/mozilla/releases-comm-central/blob/73f5adaa2ff1ae963ea893409c170d046153eda7/mailnews/base/src/OAuth2Providers.sys.mjs
    title: Thunderbird source, OAuth2Providers.sys.mjs (Microsoft client id, scopes, "Don't copy these values for your own application - register one for yourself!"); main branch as of 2026-11
  - id: tbredirect
    resource: https://github.com/mozilla/releases-comm-central/blob/73f5adaa2ff1ae963ea893409c170d046153eda7/mailnews/base/src/OAuth2.sys.mjs
    title: Thunderbird source, OAuth2.sys.mjs (default redirect http://127.0.0.1)
  - id: proxy
    resource: https://github.com/simonrob/email-oauth2-proxy
    title: email-oauth2-proxy README (reusing another client's id "with care and restraint"); pushed 2026-11-19
  - id: mutt
    resource: https://github.com/neomutt/neomutt/blob/main/contrib/oauth2/README.md
    title: NeoMutt mutt_oauth2.py README (reusing an approved client's id is "a temporary punt for end-user experimentation")
  - id: davmail
    resource: https://github.com/mguessan/davmail/issues/273
    title: DavMail issue 273 (maintainer suggests the Outlook desktop client id d3590ed6-...; "may or may not work depending on tenant security policies"), 2023 to 2026-09-27
  - id: tou
    resource: https://learn.microsoft.com/en-us/legal/microsoft-identity-platform/terms-of-use
    title: Microsoft identity platform for developers Terms of Use (sections 1.2.7, 1.2.16, 3.2)
  - id: refresh
    resource: https://learn.microsoft.com/en-us/entra/identity-platform/refresh-tokens
    title: Microsoft Learn, Refresh tokens (90 days, 24 h for SPA, rotation, revocation table, bound to user and client); last content change 2025-11-06
  - id: cae
    resource: https://learn.microsoft.com/en-us/entra/identity-platform/app-resilience-continuous-access-evaluation
    title: Microsoft Learn, How to use CAE-enabled APIs (cp1 client capability, 401 insufficient_claims, tokens up to 28 h); fetched 2026-11-25
  - id: caeevents
    resource: https://learn.microsoft.com/en-us/entra/identity/conditional-access/concept-continuous-access-evaluation
    title: Microsoft Learn, Continuous access evaluation, critical events; fetched 2026-11-25
  - id: authcode
    resource: https://learn.microsoft.com/en-us/entra/identity-platform/v2-oauth2-auth-code-flow
    title: Microsoft Learn, OAuth 2.0 authorization code flow (tenant values, scopes across resources, PKCE, error responses); fetched 2026-11-25
  - id: oidc
    resource: https://learn.microsoft.com/en-us/entra/identity-platform/v2-protocols-oidc
    title: Microsoft Learn, OpenID Connect (authority values; the configuration document accepts a tenant domain); fetched 2026-11-25
  - id: replyurl
    resource: https://learn.microsoft.com/en-us/entra/identity-platform/reply-url
    title: Microsoft Learn, Redirect URI restrictions (localhost port ignored, prefer 127.0.0.1, manifest edit for http 127.0.0.1, no [::1]); fetched 2026-11-25
  - id: reddit
    resource: https://www.reddit.com/r/Office365/comments/1xea61c/microsoft_365_admin_approval_required_who_can_see/
    title: r/Office365, "Admin approval required - who can see the request?" (admins describe how requests are handled), 2026-10-24
  - id: personal
    resource: /mail/third-party-client-access.md (personal knowledge bundle)
    title: What a self-built mail client needs to reach Gmail, Outlook and Stalwart (the owner's university mailbox, its tenant and the university's own e-mail rules)
---

# Signing a self-registered client in to a Microsoft 365 work or school mailbox

Researched on 2026-11-25 for the owner's university mailbox, a Microsoft 365
work or school account. What is recorded about that account and the
university's own e-mail rules is in the personal bundle;[^personal] this
concept holds only what is true of Microsoft 365 tenants in general. The
API, sync and push side is researched separately. Sources are Microsoft
Learn unless named; each source's date is in its title.

## 1. What a self-registered public client needs

The app is a public client (no secret), registered as "multiple Entra ID
tenants", signing in with authorization code plus PKCE on a loopback
redirect.[^authcode]

| To | Scope | Resource |
|---|---|---|
| read, move, flag | `Mail.ReadWrite` | Microsoft Graph |
| send | `Mail.Send` | Microsoft Graph |
| read over IMAP | `https://outlook.office.com/IMAP.AccessAsUser.All` | Exchange Online |
| send over SMTP | `https://outlook.office.com/SMTP.Send` | Exchange Online |
| refresh tokens | `offline_access` | identity platform |

- Graph marks `Mail.ReadWrite` and `Mail.Send` "AdminConsentRequired: No"
  for delegated use; both are consentable on personal accounts, and
  `Mail.Send` saves to Sent Items without `Mail.ReadWrite`.[^graphperm] The
  IMAP and SMTP scopes are requested with their full resource URLs, and
  `offline_access` yields refresh tokens.[^imapoauth]
- So none of these is admin-only by itself. Whether a user may consent is
  decided by the tenant's consent policy, below. Microsoft's own wording of
  the old default: "by default, a user can consent to allow an app to access
  their mailbox."[^usercons]
- One `/authorize` request may name scopes of several resources, so one
  sign-in can cover Graph and IMAP/SMTP; the refresh token is bound to the
  user and client, not to a resource, and obtains access tokens for each
  resource separately.[^authcode][^refresh]
- Registering needs a directory: since June 2024 a personal Microsoft
  account can no longer hold app registrations outside one.[^breaking] A
  directory comes from an Azure sign-up or the Microsoft 365 Developer
  Program; in October 2026 a solo developer reported the personal-account
  route looping, the Developer Program refusing a sandbox, and a Business
  trial tenant locked until a payment card was entered.[^solodev]

## 2. The rules that block user consent

Three mechanisms apply in order; any one sends the user to an admin.

**The tenant's user consent setting.** Three choices:[^usercons][^consentpol]

- *Let Microsoft manage your consent settings* (policy
  `microsoft-user-default-recommended`), the default for new tenants. Users
  may consent to any user-consentable delegated permission **except** a
  Microsoft-maintained list that now includes, for Graph, `Mail.Read`,
  `Mail.ReadWrite`, `Mail.ReadBasic`, the `.Shared` mail scopes,
  `MailboxFolder.*`, `MailboxSettings.*`, `Calendars.*`, `Contacts.*`,
  `Tasks.*`, `Files.*.All`, `Sites.*.All`, `Chat.*`, `People.Read`, and for
  Exchange Online `EAS.`, `EWS.`, `IMAP.` and `POP.AccessAsUser.All`.
  `Mail.Send` and `SMTP.Send` are not on the list.[^consentpol]
- *Verified publishers, selected permissions* (`microsoft-user-default-low`):
  only apps from verified publishers or registered in the tenant, and only
  permissions an admin classified as low impact.[^usercons]
- *Do not allow user consent*: everything needs an admin.

Tenants left on the old open setting were moved to the Microsoft-managed
policy in July and August 2025 (MC1097272, files and sites); mail, calendar
and the legacy-protocol scopes joined its exclusions in October and November
2025 (MC1163922), contacts and tasks in June and July 2026
(MC1304287).[^mc1097272][^waves] Tenants that had chosen a setting
themselves were not changed, and consents granted earlier keep
working.[^waves] Next to it, the **mail client policy**
(`microsoft-user-default-allow-consent-apps`, on by default) lets users
consent to exactly the excluded mail scopes for six apps: Apple Mail
(`f8d98a96-0999-43f5-8af3-69971c7bb423`), Spark, eM Client, two Android mail
apps, and Thunderbird (`9e5f94bc-e8a4-4e73-b8be-63364c29d753`).[^consentpol]

**Risk-based step-up for unverified multitenant apps (the November 2020
change).** For multitenant apps registered after 8 November 2020 that are
not publisher verified, ask for more than sign-in and basic profile, and are
used from a tenant other than their own, user consent is treated as risky
and stepped up to admin consent. It is on by default and matters only where
user consent is otherwise allowed.[^pubver][^stepup] An app registered inside
the user's own tenant is outside this rule.

**User assignment.** An app that requires users to be assigned always needs
admin consent.[^usercons]

**What the user sees and how a request reaches an admin.** Without the admin
consent workflow the prompt says approval is needed and offers nothing more.
With it, the prompt has a justification box and "Request approval"; the
request queues in the Entra admin center for designated reviewers, who are
e-mailed, and the requester is e-mailed on submission, approval, denial or
expiry.[^acwf] After submitting, "Back to app" returns `AADSTS65004` to the
redirect URI, which is expected; the user signs in again after
approval.[^consenterr] Approving grants consent for every user in the
tenant unless user assignment restricts it.[^acreview] An admin can instead
grant consent for one user only (an `oauth2PermissionGrant` with
`consentType` `Principal`, needing at least Cloud Application
Administrator), and the user then sees and can revoke it in My
Apps.[^singleuser] Tenant-wide consent can also be given by an admin opening
`https://login.microsoftonline.com/{tenant}/adminconsent?client_id={client-id}`.[^adminurl]
Admins in r/Office365 describe ignoring button requests
that do not come with a ticket and a reason.[^reddit]

**Reading the error.** The code is on Microsoft's error page and in the
redirect's `error_description`:[^consenterr][^errcodes]

| Code | Meaning |
|---|---|
| `AADSTS90093` "set a policy that prevents you from granting" | user consent turned off |
| `AADSTS90093` "permissions that you aren't authorized to grant" | the permission needs an admin under this tenant's policy |
| `AADSTS90094` | admin-only permission, a risky request (audit reason "Risky application detected"), or user assignment required |
| `AADSTS900941` | risky app (often no verified publisher), workflow off |
| `AADSTS900981` | risky app, workflow on |
| `AADSTS90095` | the admin consent workflow's "ask your admin" interrupt |
| `AADSTS65004` | user declined, or returned after submitting a request |
| `AADSTS53003` | blocked by Conditional Access, not consent |
| `AADSTS50076`, `50079` | MFA required or MFA registration required |
| `AADSTS50020`, `700016` | account not in the app's tenant, or app not found in the tenant: wrong audience or authority |

Microsoft documents no user-facing way to read which consent policy a tenant
uses: the policy lives in the tenant's `authorizationPolicy`, which needs
`Policy.Read.All`.[^usercons][^waves]

**Publisher verification.** Free and needs no license, but it requires a
verified Microsoft AI Cloud Partner Program account that is the partner
global account of the developer's organization, an app registered with a
work account in a tenant tied to that account, a publisher domain that is
not `*.onmicrosoft.com` and matches the Partner Center e-mail domain or a
DNS-verified domain of the tenant, the right roles in both places, and
MFA.[^pubver] Partner Center verification confirms a legally registered,
active business; an AI-generated Microsoft Q&A answer of October 2026 reads
the rules as leaving no route for an individual without one.[^pcverify][^pubind]
For one person it is realistic only through a registered company with its
own domain. It lifts the risky-app step-up, but it does **not** lift the
Microsoft-managed exclusion of mail-reading scopes, which applies to
verified and unverified apps alike outside the six mail
clients.[^consentpol]

## 2a. The one route that needs no consent at all: a Microsoft client id

Microsoft pre-authorises its **own** client applications against Microsoft
Graph, so those apps need no consent screen and leave no consent record — the
mechanism is the resource's `preAuthorizedApplications`, the same one consent
phishing borrows.[^preauth][^preauthphish] It is not a permission the tenant
can switch off, so the Microsoft-managed exclusion of mail scopes does not
apply: the Office, Teams and Office 365 Management clients carry
`Mail.ReadWrite`, `Mail.Send` and `EWS.AccessAsUser.All` already.

- Confirmed on 2026-12-30 against the owner's work tenant: an authorize
  request with the Teams client id and the scopes below returned a code with
  no consent screen, `GET /me` and `/me/messages` returned the real mailbox,
  and the refresh token exchanged. Nothing appeared in My Apps.
- Client ids carrying `Mail.ReadWrite` and `Mail.Send`: Microsoft Teams
  `1fec8e78-bce4-4aaf-ab1b-5451cc387264`, Microsoft Office
  `d3590ed6-52b3-4102-aeff-aad2292ab01c`, Microsoft Whiteboard Client
  `57336123-6e14-4acc-8dcf-287b6088aa28`; the first two also work for
  `Mail.Send` and are the practical pair.[^gpc][^cloudpeass]
- Neither has a loopback redirect. Teams' reply addresses are
  `https://login.microsoftonline.com/common/oauth2/nativeclient` and the
  broker scheme; Office' are `urn:ietf:wg:oauth:2.0:oob` and the broker
  scheme.[^gpc] So a client either watches a page and takes the code off the
  URL, or lets the user paste the address bar back. The `urn:` one stalls
  some browsers on an "open xdg-open?" prompt; the https one does not.
- Ask for the delegated scopes by name. `offline_access` plus `Mail.ReadWrite`
  and `Mail.Send` yields a working refresh token; a bare `.default` does not
  (it is a pre-authorised-application request, and the token comes back
  without one).[^preauthphish]
- **What it costs:** the tenant's sign-in log names Microsoft Teams, not the
  real client; no `oauth2PermissionGrant` exists, so the user cannot see or
  revoke it in My Apps; an admin who disables that enterprise application
  stops it at once (tokens included, continuous access evaluation acts in
  minutes);[^disable] and Microsoft can narrow the pre-authorisation without
  notice. The identity platform terms make a registrant's credentials
  non-transferable and forbid hiding the source of queries, which the scheme
  is arguably in tension with.[^tou]

## 3. Ways around a tenant that will not consent

- **Register the app inside the university tenant.** By default every member
  can register applications ("Users can register applications"), the
  education tenant guidance says the same, and a tenant that turned it off
  shows "You don't have permission to register applications in the
  <directory> directory."[^appreg][^edu] An in-tenant app escapes the
  risky-app step-up but not the Microsoft-managed exclusion, so reading mail
  still needs an admin unless the tenant uses the open legacy setting;
  `Mail.Send` and `SMTP.Send` alone could be self-consented.[^consentpol][^stepup]
  Its registration and service principal are objects in the employer's
  directory, visible to its admins. Works today where allowed; NeoMutt's
  README names it as the way an institution may prefer.[^mutt]
- **Device code flow.** Supported for IMAP/SMTP tokens,[^imapoauth] but
  consent is the same as for any flow, so it solves nothing here. Microsoft
  calls it high risk and recommends blocking it; a Microsoft-managed
  Conditional Access policy, rolled out from February 2025 to tenants with
  no device code use in 25 days and needing P2 or Business Premium, blocks
  it, and protocol tracking then also blocks the refresh token
  (`AADSTS530036`).[^dcfca][^mmp][^mmpblog]
- **Basic auth or app passwords.** IMAP and POP basic auth are disabled in
  every tenant and cannot be re-enabled, which also ends app passwords for
  them; SMTP AUTH was disabled in tenants not using it.[^basicauth] SMTP AUTH
  basic auth keeps working until the end of December 2026, is then disabled
  by default in existing tenants (an admin may turn it back on; Microsoft
  said on 2026-11-19 no opt-out is planned), and its final removal date is
  to be announced in the second half of 2027.[^smtpbasic] At most it sends,
  for weeks.
- **A well-known client already allowed.** Under the default policies,
  Thunderbird's client id is one of six for which users may consent to mail
  scopes,[^consentpol] and Thunderbird's source uses it as a public client
  with PKCE, the system browser and redirect `http://127.0.0.1`, asking for
  the IMAP/SMTP scopes and, behind a preference, Graph `Mail.ReadWrite` and
  `Mail.Send`.[^tbsrc][^tbredirect] So Doormat's existing loopback sign-in
  would technically be accepted with that id (not tested). The projects
  say: Thunderbird, "Don't copy these values for your own application -
  register one for yourself!", and the registration may disappear when it
  moves to dynamic client registration;[^tbsrc] email-oauth2-proxy, reuse
  "with care and restraint as access through reused tokens will be
  associated with the token owner";[^proxy] NeoMutt, "a temporary punt for
  end-user experimentation, but not an approach for configuring systems to
  be used by other people";[^mutt] DavMail's maintainer suggests the Outlook
  desktop client id (`d3590ed6-52b3-4102-aeff-aad2292ab01c`), which "may or
  may not work depending on tenant security policies".[^davmail] Microsoft's
  terms make a registrant's access credentials non-transferable and forbid
  attempts "to circumvent the limitations Microsoft sets" and obscuring "the
  source of queries coming from an Application".[^tou] The risks: the
  tenant's sign-in logs and My Apps show Thunderbird, not Doormat; Mozilla
  or Microsoft can change the registration or the allow-list at any time;
  an admin can block that app for everyone.
- **Forward to a mailbox Doormat already reads.** Automatic external
  forwarding (inbox rules and mailbox forwarding) has been off by default
  since 2021 for new organizations and those not already using it, and is
  refused with NDR `5.7.520`.[^forward] Forwarding is one-way: put-aways,
  flags and sent mail never reach the university mailbox, and replies would
  not come from its address. The university's own rules on redirecting mail
  are recorded in the personal bundle.[^personal]
- **EWS.** Being switched off tenant by tenant since 1 October 2026 (a tenant
  admin can still re-enable it or keep an allow-list) and permanently off on
  1 April 2027, with no exceptions.[^ews][^ewsnov] `EWS.AccessAsUser.All` is
  also on the managed exclusion list.[^consentpol] Not a route.

## 4. Token facts that shape the design

- **Refresh tokens** last 90 days by default (24 hours if the redirect is
  registered as a single-page app), replace themselves on every use without
  revoking the old one, and expire unused (`AADSTS700082`).[^refresh][^errcodes]
- **Revocation** of a public client's token: a password change or reset by
  the user revokes tokens from password sign-ins; an admin reset from the
  Entra or M365 admin center revokes them all; so does "revoke all refresh
  tokens".[^refresh] A revoked grant reads `AADSTS50173`; a Conditional
  Access sign-in frequency limit reads `AADSTS70043`; MFA demanded later
  reads `AADSTS50076`; each needs an interactive sign-in, which maps onto
  Doormat's existing "Sign in again for <address>".[^errcodes]
- **Continuous access evaluation**: Exchange Online acts within minutes on
  account disable, password change, MFA enabled, token revocation and high
  user risk.[^caeevents] A client that declares capability `cp1` gets access
  tokens of up to 28 hours and must handle 401 with `WWW-Authenticate:
  ... error="insufficient_claims", claims="..."` by requesting a new token
  with those claims; a client that does not declare it keeps ordinary
  lifetimes.[^cae]
- **Authority**: `{tenant}` may be `common`, `organizations`, `consumers`,
  the tenant GUID, or a verified domain.[^authcode][^oidc] A single-tenant
  app cannot use `/common` (`AADSTS50194`), so an app registered in the
  university tenant must use that tenant; a multitenant app works with
  `organizations` or the tenant.[^errcodes] Naming the tenant keeps the
  account picker to that directory and is required for guest
  accounts.[^authcode]
- **Loopback redirect**: the port is ignored for loopback redirect URIs, so
  one registered `http://localhost` covers any port; Microsoft prefers
  `127.0.0.1`, which for the `http` scheme can only be added through the
  manifest; `[::1]` is not supported.[^replyurl]
- **Conditional Access** may also demand a compliant or registered device;
  such blocks read `AADSTS53003` or `AADSTS50131` and are outside an app's
  control.[^errcodes]

## 5. Finding out cheaply whether the tenant allows it

1. **Tenant id, no sign-in.** Open
   `https://login.microsoftonline.com/<university domain>/v2.0/.well-known/openid-configuration`;
   the GUID in `issuer` is the tenant.[^oidc]
2. **Can the owner register apps there?** Signed in with the university
   account, open the Entra admin center, App registrations, New
   registration. The form means yes; the "don't have permission to register
   applications" message means no.[^appreg] Stopping at the form creates
   nothing.
3. **Consent ladder with a throwaway registration** (a public client,
   redirect `http://localhost`, no secret; multitenant in a directory the
   owner controls, or single-tenant inside the university tenant if step 2
   allowed it). Open, in a private window, once per rung:

   ```
   https://login.microsoftonline.com/<tenant>/oauth2/v2.0/authorize?client_id=<id>
     &response_type=code&redirect_uri=http%3A%2F%2Flocalhost&response_mode=query
     &state=t&prompt=consent&code_challenge_method=S256&code_challenge=<any 43 chars>
     &scope=<rung>
   ```

   Rungs (URL-encode the spaces): A `openid profile offline_access User.Read`;
   B A plus `https://graph.microsoft.com/Mail.Send`; C A plus
   `https://graph.microsoft.com/Mail.ReadWrite`; D
   `offline_access https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send`.
   A consent screen listing the permissions means that rung is
   self-consentable; press Cancel to grant nothing (the browser lands on an
   unreachable `localhost` page whose address carries
   `error=access_denied`). A screen with "Request approval" means the admin
   consent workflow is on (do not submit until there is something to ask
   for). Any other refusal names a code from the table in
   section 2.[^authcode][^consenterr][^acwf] How to read the pattern:
   A refused: user consent off. A passes, B refused with a risky-app code
   (multitenant app): the November 2020 step-up, which publisher
   verification would lift. B passes, C and D refused: the Microsoft-managed
   policy, which only an admin lifts. All pass: the open legacy setting.
   Accepting rung A creates the throwaway app's service principal in the
   university tenant, visible to its admins.[^singleuser]
4. **Allow-listed client check.** Adding the account to Thunderbird with
   OAuth2 shows whether the mail client policy is on and whether the
   mailbox accepts IMAP and SMTP AUTH: success means yes; "Need admin
   approval" means user consent is off entirely, so no self-registered app
   will get it either.[^consentpol] Revoke the grant in My Apps afterwards.

## What this means for Doormat

In order of preference, with costs; nothing here is decided.

1. **A Microsoft client id that is already pre-authorised** (Teams' or Office'),
   signing in on Graph with `Mail.ReadWrite` and `Mail.Send`. Section 2a.
   Cost: nothing at all, and it works today — confirmed on this tenant. Risk:
   the grant is Microsoft's, not ours, so the tenant logs the wrong client
   and the user cannot revoke it in My Apps; the app can be switched off at
   any time.
2. **Admin consent for Doormat's own registration**, asked for one user
   (`Principal` grant) through the university's IT service desk, or through
   "Request approval" if the workflow is on. Cost: a registration in a
   directory the owner controls (which may need a payment card or a
   qualifying program) or in the university tenant, a written request,
   and waiting on someone else; the answer may be no. Risk: none beyond a
   refusal; it is the sanctioned route.
3. **Registration inside the university tenant**, if members may register
   apps, plus the same admin consent for the mail-reading scopes. Cost: no
   external tenant; the app is an object in the employer's directory.
   Risk: it may breach the university's acceptable-use rules.
4. **Thunderbird's client id** with Doormat's existing PKCE loopback sign-in.
   Cost: none technically; it likely works in a default tenant today. Risk:
   against Mozilla's stated wish and arguably Microsoft's terms;
   misattributed in the tenant's logs; can stop working without notice;
   misrepresents the client to the university's IT.
5. **Publisher verification.** Cost: a registered company with its own
   domain enrolled in Partner Center. Gain: only the risky-app step-up; mail
   reading still needs an admin in a default tenant. Not worth it for one
   person's mailbox.
6. **Forwarding, basic SMTP, EWS, device code flow.** Forwarding is
   one-way and off by default; basic SMTP only sends and is going off at
   the end of December 2026; EWS is ending; device code changes nothing
   about consent. None reaches the goal.

[^consentpol]: Microsoft Learn, Manage app consent policies
[^usercons]: Microsoft Learn, Configure how users consent to applications
[^waves]: AccessLens, How Microsoft is quietly locking down OAuth app consent
[^mc1097272]: Message center MC1097272 (ChangePilot mirror)
[^stepup]: Microsoft Learn, Configure risk-based step-up consent
[^pubver]: Microsoft Learn, Publisher verification
[^pubind]: Microsoft Q&A, publisher verification for an individual developer
[^pcverify]: Microsoft Learn, Partner Center verification process
[^consenterr]: Microsoft Learn, Unexpected error when performing consent
[^errcodes]: Microsoft Learn, Microsoft Entra error codes
[^acwf]: Microsoft Learn, Overview of the admin consent workflow
[^acreview]: Microsoft Learn, Review admin consent requests
[^singleuser]: Microsoft Learn, Grant consent on behalf of a single user
[^adminurl]: Microsoft Learn, Grant tenant-wide admin consent
[^graphperm]: Microsoft Graph permissions reference
[^imapoauth]: Microsoft Learn, Authenticate IMAP, POP or SMTP using OAuth
[^basicauth]: Microsoft Learn, Deprecation of Basic authentication in Exchange Online
[^smtpbasic]: Exchange Team blog, Updated SMTP AUTH Basic Authentication deprecation timeline
[^ews]: Exchange Team blog, Exchange Online EWS, your time is almost up
[^ewsnov]: Microsoft Mission Critical blog, Coffee Corner November 2026
[^dcfca]: Microsoft Learn, Authentication flows in Conditional Access
[^mmp]: Microsoft Learn, Microsoft-managed Conditional Access policies
[^mmpblog]: Microsoft Entra blog, New Microsoft-managed policies
[^appreg]: Microsoft Learn, Delegate application management permissions
[^edu]: Microsoft Learn, M365 Education tenant configuration
[^breaking]: Microsoft Learn, Updates and breaking changes
[^solodev]: Microsoft Q&A, No path for a solo developer to get an Entra client ID
[^forward]: Microsoft Learn, Control automatic external email forwarding
[^preauth]: Direct test, 2026-12-30
[^preauthphish]: Plerion, pre-consented first-party client ids
[^gpc]: GraphPreConsentExplorer dataset
[^cloudpeass]: CloudPEASS definitions
[^disable]: Microsoft Learn, Disable user sign-in for application
[^tbsrc]: Thunderbird source, OAuth2Providers.sys.mjs
[^tbredirect]: Thunderbird source, OAuth2.sys.mjs
[^proxy]: email-oauth2-proxy README
[^mutt]: NeoMutt mutt_oauth2.py README
[^davmail]: DavMail issue 273
[^tou]: Microsoft identity platform for developers Terms of Use
[^refresh]: Microsoft Learn, Refresh tokens
[^cae]: Microsoft Learn, How to use CAE-enabled APIs
[^caeevents]: Microsoft Learn, Continuous access evaluation
[^authcode]: Microsoft Learn, OAuth 2.0 authorization code flow
[^oidc]: Microsoft Learn, OpenID Connect
[^replyurl]: Microsoft Learn, Redirect URI restrictions
[^reddit]: r/Office365, Admin approval required - who can see the request?
[^personal]: What a self-built mail client needs to reach Gmail, Outlook and Stalwart (personal bundle)
