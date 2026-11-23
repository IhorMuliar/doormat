"""Sends one plain test message to the local Stalwart.

  smtp.py SUBJECT            delivered over SMTP. The server's spam checks
                             can take tens of seconds before it answers DATA,
                             and the dev server's filter scores mail from the
                             Docker bridge as spam, so it lands in Junk
  smtp.py SUBJECT --inbox    the same message imported straight into the
                             Inbox over JMAP (Email/import), as a delivery the
                             filter passed would arrive: new inbox mail, which
                             is what the app announces. (Moving an SMTP
                             delivery out of Junk afterwards is not the same:
                             the core's push hears of it in Junk first, and
                             mail that only later reaches the inbox is not new.)

Standard library only; the credentials are the dev server's throwaway ones
(dev/stalwart/provision.py)."""
import base64, email.utils, json, smtplib, sys, time, urllib.request
from email.message import EmailMessage

URL = "http://127.0.0.1:18080"
CREDS = ("alice@doormat.test", "doormat-dev-password")
USING = ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail", "urn:ietf:params:jmap:blob"]


def jmap(calls):
    req = urllib.request.Request(f"{URL}/jmap/", data=json.dumps({"using": USING, "methodCalls": calls}).encode(),
                                 method="POST")
    req.add_header("Authorization", "Basic " + base64.b64encode(f"{CREDS[0]}:{CREDS[1]}".encode()).decode())
    req.add_header("Content-Type", "application/json")
    with urllib.request.urlopen(req, timeout=30) as r:
        return {cid: args for _, args, cid in json.load(r)["methodResponses"]}


def import_to_inbox(raw):
    req = urllib.request.Request(f"{URL}/jmap/session")
    req.add_header("Authorization", "Basic " + base64.b64encode(f"{CREDS[0]}:{CREDS[1]}".encode()).decode())
    with urllib.request.urlopen(req, timeout=10) as r:
        account = json.load(r)["primaryAccounts"]["urn:ietf:params:jmap:mail"]
    boxes = jmap([["Mailbox/get", {"accountId": account, "properties": ["role"]}, "m"]])["m"]["list"]
    inbox = next(m["id"] for m in boxes if m.get("role") == "inbox")
    now = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
    r = jmap([["Blob/upload", {"accountId": account, "create": {"b": {"data": [{"data:asText": raw}],
                                                                      "type": "message/rfc822"}}}, "u"],
              ["Email/import", {"accountId": account, "emails": {"e": {"blobId": "#b", "mailboxIds": {inbox: True},
                                                                       "receivedAt": now}}}, "i"]])
    if not (r.get("i") or {}).get("created"):
        sys.exit(f"smtp.py: import failed: {r}")


msg = EmailMessage()
msg["From"] = "Window Test <tester@doormat.test>"
msg["To"] = "alice@doormat.test"
msg["Subject"] = sys.argv[1]
msg["Date"] = email.utils.formatdate(localtime=True)
msg["Message-ID"] = email.utils.make_msgid(domain="doormat.test")
msg.set_content("A message for the window's flow test.\nYour sign-in code is 314159.\n")
if "--inbox" in sys.argv[2:]:
    import_to_inbox(msg.as_string())
else:
    with smtplib.SMTP("127.0.0.1", 10025, local_hostname="client.doormat.test", timeout=120) as s:
        s.send_message(msg)
