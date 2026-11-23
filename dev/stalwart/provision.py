"""Provisions and seeds the local Doormat Stalwart. Called by up.sh.

  provision.py check   exit 0 when the test account can sign in
  provision.py plan    idempotent configuration through the management API
  provision.py seed    fixture mailbox for alice, once (skipped if it has mail)

Standard library only. Every value here is a throwaway for a server bound
to localhost.
"""

import base64
import json
import smtplib
import sys
import urllib.error
import urllib.request
from datetime import datetime, timedelta, timezone

URL = "http://127.0.0.1:18080"
SMTP = ("127.0.0.1", 10025)
ADMIN = ("admin", "doormat-dev-admin")
DOMAIN = "doormat.test"
USER = "alice"
ADDRESS = f"{USER}@{DOMAIN}"
PASSWORD = "doormat-dev-password"
ALIAS = "shop"

CORE = "urn:ietf:params:jmap:core"
MGMT = "urn:stalwart:jmap"
MAIL = "urn:ietf:params:jmap:mail"
BLOB = "urn:ietf:params:jmap:blob"


def jmap(creds, using, calls):
    body = json.dumps({"using": using, "methodCalls": calls}).encode()
    req = urllib.request.Request(f"{URL}/jmap/", data=body, method="POST")
    token = base64.b64encode(f"{creds[0]}:{creds[1]}".encode()).decode()
    req.add_header("Authorization", f"Basic {token}")
    req.add_header("Content-Type", "application/json")
    with urllib.request.urlopen(req, timeout=30) as r:
        out = json.load(r)["methodResponses"]
    for name, args, cid in out:
        if name == "error":
            sys.exit(f"{cid}: {args}")
    return {cid: args for _, args, cid in out}


def admin(calls):
    return jmap(ADMIN, [CORE, MGMT], calls)


def created_id(resp, cid, key):
    r = resp[cid]
    if key in (r.get("created") or {}):
        return r["created"][key]["id"]
    sys.exit(f"{cid}: not created: {r.get('notCreated')}")


def check():
    req = urllib.request.Request(f"{URL}/jmap/session")
    token = base64.b64encode(f"{ADDRESS}:{PASSWORD}".encode()).decode()
    req.add_header("Authorization", f"Basic {token}")
    try:
        with urllib.request.urlopen(req, timeout=10) as r:
            return MAIL in json.load(r).get("primaryAccounts", {})
    except urllib.error.HTTPError:
        return False


def plan():
    # Domain, found by its natural key.
    r = admin([["x:Domain/query", {"filter": {"name": DOMAIN}}, "q"]])
    if r["q"]["ids"]:
        domain = r["q"]["ids"][0]
    else:
        r = admin([["x:Domain/set", {"create": {"d": {
            "name": DOMAIN,
            "certificateManagement": {"@type": "Manual"},
            "dkimManagement": {"@type": "Manual"},
            "dnsManagement": {"@type": "Manual"},
            "subAddressing": {"@type": "Enabled"},
        }}}, "c"]])
        domain = created_id(r, "c", "d")

    admin([["x:SystemSettings/set", {"update": {"singleton": {
        "defaultHostname": f"mail.{DOMAIN}", "defaultDomainId": domain,
    }}}, "s"]])

    # Tests sign in with wrong passwords on purpose, and the container sees
    # every client at the Docker bridge address. Allowed networks are never
    # auto-banned; loopback alone is not enough here.
    r = admin([["x:AllowedIp/query", {}, "q"], ["x:AllowedIp/get", {"#ids": {
        "resultOf": "q", "name": "x:AllowedIp/query", "path": "/ids"}}, "g"]])
    have = {a.get("address") for a in r["g"]["list"]}
    want = [n for n in ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16") if n not in have]
    if want:
        admin([["x:AllowedIp/set", {"create": {
            f"n{i}": {"address": n, "reason": "Doormat dev: Docker networks"}
            for i, n in enumerate(want)}}, "a"]])

    r = admin([["x:Account/query", {"filter": {"name": USER}}, "q"]])
    if not r["q"]["ids"]:
        r = admin([["x:Account/set", {"create": {"u": {
            "@type": "User",
            "name": USER,
            "domainId": domain,
            "credentials": {"0": {"@type": "Password", "secret": PASSWORD}},
            "aliases": {"0": {"name": ALIAS, "domainId": domain}},
            "roles": {"@type": "User"},
            "permissions": {"@type": "Inherit"},
            "encryptionAtRest": {"@type": "Disabled"},
        }}}, "c"]])
        created_id(r, "c", "u")

    # Unknown recipients in the domain land with alice: one address per site.
    admin([["x:Domain/set", {"update": {domain: {"catchAllAddress": ADDRESS}}}, "u"]])
    print(f"provisioned {ADDRESS} (domain id {domain})")


def message(i, when, kind):
    date = when.strftime("%a, %d %b %Y %H:%M:%S +0000")
    head = (f"From: {kind['from']}\r\nTo: {kind.get('to', ADDRESS)}\r\n"
            f"Subject: {kind['subject']} #{i}\r\nDate: {date}\r\n"
            f"Message-ID: <fixture-{i}@doormat.test>\r\nMIME-Version: 1.0\r\n")
    for h in kind.get("headers", []):
        head += h + "\r\n"
    return head + kind["body"].replace("\n", "\r\n")


PLAIN = {
    "from": "Login <no-reply@bank.example>",
    "subject": "Your sign-in code",
    "body": "Content-Type: text/plain; charset=utf-8\n\nYour code is 482913.\n",
}
HTML = {
    "from": "Weekly <news@letters.example>",
    "subject": "This week",
    "headers": ["List-Unsubscribe: <https://letters.example/u/1>, <mailto:u@letters.example>",
                "List-Unsubscribe-Post: List-Unsubscribe=One-Click"],
    "body": "Content-Type: text/html; charset=utf-8\n\n<h1>This week</h1><p>Read <a href=\"https://letters.example/a\">more</a>.</p>\n",
}
ALTERNATIVE = {
    "from": "\"Shop, Inc.\" <orders@shop.example>",
    "to": f"{ALIAS}@{DOMAIN}",
    "subject": "Order shipped",
    "body": ("Content-Type: multipart/alternative; boundary=\"b\"\n\n--b\n"
             "Content-Type: text/plain; charset=utf-8\n\nShipped. Track: https://track.example/1\n--b\n"
             "Content-Type: text/html; charset=utf-8\n\n<p>Shipped. <a href=\"https://track.example/1\">Track</a></p>\n--b--\n"),
}
ATTACHMENT = {
    "from": "Billing <billing@shop.example>",
    "subject": "Invoice",
    "body": ("Content-Type: multipart/mixed; boundary=\"m\"\n\n--m\n"
             "Content-Type: text/plain; charset=utf-8\n\nInvoice attached.\n--m\n"
             "Content-Type: application/pdf; name=\"invoice.pdf\"\n"
             "Content-Disposition: attachment; filename=\"invoice.pdf\"\n"
             "Content-Transfer-Encoding: base64\n\nJVBERi0xLjQKJcfsj6IK\n--m--\n"),
}
INLINE_IMAGE = {
    "from": "Tickets <tickets@rail.example>",
    "subject": "Your ticket",
    "body": ("Content-Type: multipart/related; boundary=\"r\"\n\n--r\n"
             "Content-Type: text/html; charset=utf-8\n\n<p>Ticket <img src=\"cid:qr@rail\"></p>\n--r\n"
             "Content-Type: image/png\nContent-ID: <qr@rail>\nContent-Disposition: inline; filename=\"qr.png\"\n"
             "Content-Transfer-Encoding: base64\n\niVBORw0KGgo=\n--r--\n"),
}
KINDS = [PLAIN, HTML, ALTERNATIVE, ATTACHMENT, INLINE_IMAGE]


def seed():
    creds = (ADDRESS, PASSWORD)
    account = session_account(creds)
    r = jmap(creds, [CORE, MAIL], [
        ["Mailbox/get", {"accountId": account, "properties": ["role"]}, "m"],
        ["Email/query", {"accountId": account, "limit": 1, "calculateTotal": True}, "q"],
    ])
    if r["q"]["total"] > 0:
        print(f"fixtures already present ({r['q']['total']} messages)")
        return
    role = {m["role"]: m["id"] for m in r["m"]["list"] if m.get("role")}

    # 25 messages imported straight into the mailbox, one an hour back from
    # now, so paging and newest-first order are checkable.
    now = datetime.now(timezone.utc).replace(microsecond=0)
    uploads, imports = {}, {}
    for i in range(25):
        when = now - timedelta(hours=i + 1)
        kind = KINDS[i % len(KINDS)]
        mailbox = role["junk"] if i == 7 else role["inbox"]
        uploads[f"b{i}"] = {"data": [{"data:asText": message(i, when, kind)}],
                            "type": "message/rfc822"}
        keywords = {"$seen": True} if i % 3 == 0 else {}
        if i == 4:
            keywords["$flagged"] = True
        imports[f"e{i}"] = {"blobId": f"#b{i}", "mailboxIds": {mailbox: True},
                            "keywords": keywords,
                            "receivedAt": when.strftime("%Y-%m-%dT%H:%M:%SZ")}
    r = jmap(creds, [CORE, MAIL, BLOB], [
        ["Blob/upload", {"accountId": account, "create": uploads}, "u"],
        ["Email/import", {"accountId": account, "emails": imports}, "i"],
    ])
    if r["i"].get("notCreated"):
        sys.exit(f"import failed: {r['i']['notCreated']}")

    # Two real SMTP deliveries: to the alias, and to an unknown address that
    # the catch-all takes. They carry Delivered-To, Authentication-Results
    # and the spam filter's headers; the filter scores mail from a Docker
    # bridge address as spam, so both land in Junk.
    with smtplib.SMTP(*SMTP, local_hostname="client.doormat.test") as s:
        s.sendmail("orders@shop.example", [f"{ALIAS}@{DOMAIN}"],
                   message(100, now, dict(ALTERNATIVE, to=f"{ALIAS}@{DOMAIN}")))
        s.sendmail("hello@site.example", [f"site-x@{DOMAIN}"],
                   message(101, now, dict(PLAIN, to=f"site-x@{DOMAIN}")))
    print(f"seeded 25 imported + 2 delivered messages for {ADDRESS}")


def session_account(creds):
    req = urllib.request.Request(f"{URL}/jmap/session")
    token = base64.b64encode(f"{creds[0]}:{creds[1]}".encode()).decode()
    req.add_header("Authorization", f"Basic {token}")
    with urllib.request.urlopen(req, timeout=10) as r:
        return json.load(r)["primaryAccounts"][MAIL]


if __name__ == "__main__":
    cmd = sys.argv[1] if len(sys.argv) > 1 else ""
    if cmd == "check":
        sys.exit(0 if check() else 1)
    elif cmd == "plan":
        plan()
    elif cmd == "seed":
        seed()
    else:
        sys.exit(__doc__)
