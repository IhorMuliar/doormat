"""Sends one plain test message to the local Stalwart's SMTP port. The
server's spam checks can take tens of seconds before it answers DATA."""
import smtplib, sys
from email.message import EmailMessage
msg = EmailMessage()
msg["From"] = "Window Test <tester@doormat.test>"
msg["To"] = "alice@doormat.test"
msg["Subject"] = sys.argv[1]
msg.set_content("A message for the window's flow test.\n")
with smtplib.SMTP("127.0.0.1", 10025, local_hostname="client.doormat.test", timeout=120) as s:
    s.send_message(msg)
