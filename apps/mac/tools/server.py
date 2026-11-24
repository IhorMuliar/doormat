"""What the window's flow test puts on the local Stalwart and reads back
from it, over JMAP, beside the second store (test-flow.sh).

  server.py account-add NAME      a fresh domain NAME.test with the account
                                  bob@NAME.test (a correspondent the flow
                                  replies and writes to); prints its address
  server.py account-remove NAME   deletes them again
  server.py import [options]      imports one message (prints its Message-ID):
      --subject S --from A --to A [--delivered-to A] [--word W]
      [--file PATH] [--junk] [--unsubscribe URL]
      --junk imports it into Junk; --unsubscribe gives it a one-click
      List-Unsubscribe to URL with the headers a trustworthy one needs,
      written as the server writes them when it receives mail over SMTP:
      on top a Received line by the server itself (mail.doormat.test), then
      its Authentication-Results passing DKIM, and a DKIM-Signature
      covering the List-Unsubscribe headers. The core believes a verdict
      only below a Received line of the server's own, so plain imported
      mail is never offered an unsubscribe. A real SMTP delivery cannot
      stand in: the server would check the signature, and no local DNS
      publishes a key for it.
  server.py find SUBJECT [--as ADDRESS]
                                  one line per message with that exact
                                  subject in ADDRESS's mail (alice's by
                                  default; every message is read, as the
                                  server's subject filter lags behind new
                                  mail): its mailboxes, flagged or not,
                                  From, In-Reply-To and Message-ID

Standard library only; the credentials are the dev server's throwaway ones
(dev/stalwart/provision.py), and bob's are made here."""
import base64, email.utils, json, os, sys, time, urllib.request
from email.message import EmailMessage

URL = "http://127.0.0.1:18080"
ALICE = ("alice@doormat.test", "doormat-dev-password")
ADMIN = ("admin", "doormat-dev-admin")
BOB_PASSWORD = "doormat-flow-password"
MAIL = ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"]
BLOB = MAIL + ["urn:ietf:params:jmap:blob"]
MGMT = ["urn:ietf:params:jmap:core", "urn:stalwart:jmap"]


def auth(creds):
    return "Basic " + base64.b64encode(f"{creds[0]}:{creds[1]}".encode()).decode()


def jmap(creds, using, calls):
    req = urllib.request.Request(f"{URL}/jmap/", data=json.dumps({"using": using, "methodCalls": calls}).encode(),
                                 method="POST")
    req.add_header("Authorization", auth(creds))
    req.add_header("Content-Type", "application/json")
    with urllib.request.urlopen(req, timeout=30) as r:
        out = {}
        for name, args, cid in json.load(r)["methodResponses"]:
            if name == "error":
                sys.exit(f"server.py: {cid}: {args}")
            out[cid] = args
        return out


def account_id(creds):
    req = urllib.request.Request(f"{URL}/jmap/session")
    req.add_header("Authorization", auth(creds))
    with urllib.request.urlopen(req, timeout=10) as r:
        return json.load(r)["primaryAccounts"]["urn:ietf:params:jmap:mail"]


def creds_of(address):
    return ALICE if address in (None, ALICE[0]) else (address, BOB_PASSWORD)


def account_add(name):
    domain = f"{name}.test"
    r = jmap(ADMIN, MGMT, [["x:Domain/set", {"create": {"d": {
        "name": domain, "certificateManagement": {"@type": "Manual"}, "dkimManagement": {"@type": "Manual"},
        "dnsManagement": {"@type": "Manual"}, "subAddressing": {"@type": "Enabled"}}}}, "d"]])
    domain_id = r["d"]["created"]["d"]["id"]
    jmap(ADMIN, MGMT, [["x:Account/set", {"create": {"u": {
        "@type": "User", "name": "bob", "domainId": domain_id,
        "credentials": {"0": {"@type": "Password", "secret": BOB_PASSWORD}},
        "roles": {"@type": "User"}, "permissions": {"@type": "Inherit"},
        "encryptionAtRest": {"@type": "Disabled"}}}}, "u"]])
    print(f"bob@{domain}")


def account_remove(name):
    domain = f"{name}.test"
    accounts = jmap(ADMIN, MGMT, [["x:Account/query", {}, "q"], ["x:Account/get", {
        "#ids": {"resultOf": "q", "name": "x:Account/query", "path": "/ids"}, "properties": ["name", "domainId"]}, "g"]])
    domains = jmap(ADMIN, MGMT, [["x:Domain/query", {}, "q"], ["x:Domain/get", {
        "#ids": {"resultOf": "q", "name": "x:Domain/query", "path": "/ids"}, "properties": ["name"]}, "g"]])
    domain_id = next((d["id"] for d in domains["g"]["list"] if d.get("name") == domain), None)
    if domain_id is None:
        return
    mine = [a["id"] for a in accounts["g"]["list"] if a.get("domainId") == domain_id]
    if mine:
        jmap(ADMIN, MGMT, [["x:Account/set", {"destroy": mine}, "a"]])
    jmap(ADMIN, MGMT, [["x:Domain/set", {"destroy": [domain_id]}, "d"]])


def value(args, name, default=None):
    return args[args.index(name) + 1] if name in args else default


def import_message(args):
    msg = EmailMessage()
    msg["From"] = value(args, "--from")
    msg["To"] = value(args, "--to")
    msg["Subject"] = value(args, "--subject")
    msg["Date"] = email.utils.formatdate(localtime=True)
    domain = msg["From"].rsplit("@", 1)[-1].rstrip(">")
    msg["Message-ID"] = email.utils.make_msgid(domain=domain)
    if value(args, "--delivered-to"):
        msg["Delivered-To"] = value(args, "--delivered-to")
    url = value(args, "--unsubscribe")
    received = b""
    if url:
        # Prepended below, topmost first, as the receiving server writes
        # them: its Received line, then its verdict.
        received = (f"Received: from mta.{domain} (mta.{domain} [192.0.2.25])\n"
                    f"\tby mail.doormat.test (Stalwart SMTP) with ESMTPS id flow{os.getpid()};\n"
                    f"\t{email.utils.formatdate(localtime=True)}\n"
                    f"Authentication-Results: mail.doormat.test; dkim=pass header.d={domain} header.s=s1;\n"
                    f"\tspf=pass smtp.mailfrom=bounce@{domain}; dmarc=pass header.from={domain}\n").encode()
        msg["DKIM-Signature"] = (f"v=1; a=rsa-sha256; c=relaxed/relaxed; d={domain}; s=s1; "
                                 "h=From:To:Subject:Date:List-Unsubscribe:List-Unsubscribe-Post:Message-ID; "
                                 "bh=abc=; b=AbCdEf12")
        msg["List-Unsubscribe"] = f"<{url}>"
        msg["List-Unsubscribe-Post"] = "List-Unsubscribe=One-Click"
    word = value(args, "--word", "")
    msg.set_content(f"A message for the window's flow test.\nIt mentions {word} once.\n" if word
                    else "A message for the window's flow test.\n")
    path = value(args, "--file")
    if path:
        with open(path, "rb") as f:
            msg.add_attachment(f.read(), maintype="application", subtype="octet-stream",
                               filename=os.path.basename(path))
    account = account_id(ALICE)
    boxes = jmap(ALICE, MAIL, [["Mailbox/get", {"accountId": account, "properties": ["role"]}, "m"]])["m"]["list"]
    role = "junk" if "--junk" in args else "inbox"
    box = next(m["id"] for m in boxes if m.get("role") == role)
    now = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
    raw = base64.b64encode(received + msg.as_bytes()).decode()
    keywords = {"$junk": True} if role == "junk" else {}
    r = jmap(ALICE, BLOB, [["Blob/upload", {"accountId": account, "create": {"b": {"data": [{"data:asBase64": raw}],
                                                                                 "type": "message/rfc822"}}}, "u"],
                           ["Email/import", {"accountId": account, "emails": {"e": {
                               "blobId": "#b", "mailboxIds": {box: True}, "keywords": keywords,
                               "receivedAt": now}}}, "i"]])
    if not (r.get("i") or {}).get("created"):
        sys.exit(f"server.py: import failed: {r}")
    print(msg["Message-ID"])


def find(subject, address):
    creds = creds_of(address)
    account = account_id(creds)
    boxes = jmap(creds, MAIL, [["Mailbox/get", {"accountId": account, "properties": ["role", "name"]}, "m"]])["m"]["list"]
    role = {m["id"]: (m.get("role") or m.get("name") or "?").lower() for m in boxes}
    # Every message, matched here: Stalwart's subject filter goes through
    # its search index, which new mail reaches only some seconds later.
    found, position = [], 0
    while True:
        r = jmap(creds, MAIL, [["Email/query", {"accountId": account, "position": position, "limit": 400,
                                                "calculateTotal": True}, "q"],
                               ["Email/get", {"accountId": account,
                                              "#ids": {"resultOf": "q", "name": "Email/query", "path": "/ids"},
                                              "properties": ["subject", "mailboxIds", "keywords", "from",
                                                             "inReplyTo", "messageId"]}, "g"]])
        found += [e for e in r["g"]["list"] if e.get("subject") == subject]
        position += len(r["q"]["ids"])
        if not r["q"]["ids"] or position >= r["q"].get("total", 0):
            break
    if not found:
        print("found=0")
    for e in found:
        print(" ".join([
            "found=1",
            "mailboxes=" + ",".join(sorted(role.get(b, "?") for b in e.get("mailboxIds", {}))),
            "flagged=" + ("yes" if (e.get("keywords") or {}).get("$flagged") else "no"),
            "from=" + ",".join(a.get("email", "") for a in e.get("from") or []),
            "in-reply-to=" + ",".join(e.get("inReplyTo") or []),
            "message-id=" + ",".join(e.get("messageId") or []),
        ]))


args = sys.argv[1:]
if not args:
    sys.exit(__doc__)
if args[0] == "account-add":
    account_add(args[1])
elif args[0] == "account-remove":
    account_remove(args[1])
elif args[0] == "import":
    import_message(args[1:])
elif args[0] == "find":
    find(args[1], value(args, "--as"))
else:
    sys.exit(__doc__)
