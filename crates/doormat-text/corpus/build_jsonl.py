"""Turns the corpus fetched by fetch.sh into the JSON Lines file that the
doormat-text `eval` harness reads.

    python3 -I crates/doormat-text/corpus/build_jsonl.py local/corpus local/corpus.jsonl

One JSON object per line:

    {"id": str, "subject": str, "from": str,
     "text_plain": str | null, "html": str | null}

`text_plain` and `html` are the decoded bodies of the message's first
text/plain and text/html parts that are not attachments, already converted
from their MIME charset to Unicode. This is the same shape the core's CLI
exports from real mail. An extra "source" field names the sub-corpus; the
harness ignores unknown fields.

Only the standard library is used, so it runs with `python3 -I`.
"""

import email
import json
import os
import re
import sys
from email import policy

CITP_PER_SENDER = 2  # the citp corpus repeats senders; keep variety, not volume


def part_text(part):
    try:
        return part.get_content()
    except Exception:
        raw = part.get_payload(decode=True) or b""
        cs = part.get_content_charset() or "utf-8"
        try:
            return raw.decode(cs, errors="replace")
        except LookupError:
            return raw.decode("utf-8", errors="replace")


def bodies(msg):
    plain = html = None
    for part in msg.walk():
        if part.is_multipart():
            continue
        if part.get_content_disposition() == "attachment":
            continue
        ctype = part.get_content_type()
        if ctype == "text/plain" and plain is None:
            plain = part_text(part)
        elif ctype == "text/html" and html is None:
            html = part_text(part)
    return plain, html


def header(msg, name):
    try:
        v = msg.get(name)
        return str(v) if v is not None else ""
    except Exception:
        return ""


def eml_record(path, rid, source):
    with open(path, "rb") as f:
        try:
            msg = email.message_from_binary_file(f, policy=policy.default)
        except Exception:
            return None
    try:
        plain, html = bodies(msg)
    except Exception:
        return None
    if plain is None and html is None:
        return None
    return {
        "id": rid,
        "source": source,
        "subject": header(msg, "subject"),
        "from": header(msg, "from"),
        "text_plain": plain,
        "html": html,
    }


def html_record(path, rid, source, plain_path=None, subject=""):
    with open(path, "rb") as f:
        html = f.read().decode("utf-8", errors="replace")
    plain = None
    if plain_path and os.path.exists(plain_path):
        with open(plain_path, "rb") as f:
            plain = f.read().decode("utf-8", errors="replace")
    return {
        "id": rid,
        "source": source,
        "subject": subject or os.path.basename(os.path.dirname(path)) + "/" + os.path.basename(path),
        "from": source,
        "text_plain": plain,
        "html": html,
    }


def files(root, suffixes):
    out = []
    for d, dirs, names in os.walk(root):
        dirs[:] = sorted(x for x in dirs if x not in (".git", "node_modules"))
        for n in sorted(names):
            if n.endswith(suffixes):
                out.append(os.path.join(d, n))
    return out


def citp(root):
    seen = {}
    mail = os.path.join(root, "citp", "emails", "mail")
    for path in files(mail, ("",)):
        if os.path.basename(path).startswith("."):
            continue
        rec = eml_record(path, "citp/" + os.path.relpath(path, mail), "citp")
        if rec is None:
            continue
        key = rec["from"].lower()
        if seen.get(key, 0) >= CITP_PER_SENDER:
            continue
        seen[key] = seen.get(key, 0) + 1
        yield rec


def emls(root, sub, source):
    base = os.path.join(root, sub)
    for path in files(base, (".eml",)):
        rec = eml_record(path, source + "/" + os.path.relpath(path, base), source)
        if rec is not None:
            yield rec


def templates(root):
    pm = os.path.join(root, "ActiveCampaign_postmark-templates", "templates")
    for path in files(pm, ("content.html",)):
        rel = os.path.relpath(os.path.dirname(path), pm)
        yield html_record(path, "postmark/" + rel, "postmark",
                          plain_path=os.path.join(os.path.dirname(path), "content.txt"), subject=rel)
    for sub, source in (
        ("mailgun_transactional-email-templates/templates/inlined", "mailgun"),
        ("sendwithus_templates/templates", "sendwithus"),
        ("leemunroe_responsive-html-email-template", "leemunroe"),
        ("livingspec_html-email-samples", "livingspec"),
    ):
        base = os.path.join(root, sub)
        for path in files(base, (".html",)):
            if "/" + "src/" in path or "/.github/" in path:
                continue
            yield html_record(path, source + "/" + os.path.relpath(path, base), source)


CHARSET_RE = re.compile(rb'charset=["\']?([A-Za-z0-9_-]+)', re.I)


def subscribe_ru(root):
    base = os.path.join(root, "subscribe_ru")
    for path in files(base, (".html",)):
        raw = open(path, "rb").read()
        m = CHARSET_RE.search(raw)
        cs = m.group(1).decode() if m else "koi8-r"
        try:
            page = raw.decode(cs, errors="replace")
        except LookupError:
            page = raw.decode("koi8-r", errors="replace")
        start = page.find('<span id="hypercontext">')
        end = page.find("<!-- \" ' -->", start)
        if start < 0 or end < 0:
            continue
        body = page[start:end]
        title = re.search(r"<h2[^>]*>(.*?)</h2>", body, re.S)
        yield {
            "id": "subscribe_ru/" + os.path.basename(path),
            "source": "subscribe_ru",
            "subject": re.sub(r"<[^>]+>", "", title.group(1)).strip() if title else "",
            "from": "subscribe.ru",
            "text_plain": None,
            "html": "<html><body>" + body + "</body></html>",
        }


def main():
    root, out = sys.argv[1], sys.argv[2]
    counts = {}
    with open(out, "w", encoding="utf-8") as f:
        gens = [
            templates(root),
            emls(root, "livingspec_html-email-samples", "livingspec"),
            emls(root, "stalwartlabs_mail-parser/resources/eml", "mail-parser"),
            subscribe_ru(root),
            emls(root, "phishing_pot/email", "phishing_pot"),
            citp(root),
        ]
        for g in gens:
            for rec in g:
                counts[rec["source"]] = counts.get(rec["source"], 0) + 1
                f.write(json.dumps(rec, ensure_ascii=False) + "\n")
    for k, v in counts.items():
        print(f"{k:14} {v}")
    print(f"{'total':14} {sum(counts.values())}")


if __name__ == "__main__":
    main()
