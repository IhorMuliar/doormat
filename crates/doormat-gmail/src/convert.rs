//! A Gmail message (`messages.get`, `format=full`) as the model's
//! [`FetchedMessage`].

use std::collections::HashMap;

use doormat_model::{Address, AttachmentMeta, FetchedMessage};

use crate::charset;
use crate::headers::{addresses, decode_words, message_ids, parse_date};
use crate::labels;
use crate::mime::{self, BodyPart, Content, FilePart, header, headers_named};
use crate::wire::Message;

/// Builds the model's message. `fetched` holds the bytes of body parts
/// Gmail delivered by attachment id, keyed by that id; `account` is the
/// account's own address, for [`delivered_to`]. Fails, saying why, when a
/// body part cannot be read (its base64 is malformed, or its fetched bytes
/// are missing): the letter would otherwise be stored with its text
/// silently missing.
pub(crate) fn message(m: Message, fetched: &HashMap<String, Vec<u8>>, account: &str) -> Result<FetchedMessage, String> {
    let payload = m.payload.clone().unwrap_or_default();
    let h = &payload.headers;
    let layout = mime::layout(&payload);
    let text_plain = body(&layout.text, fetched)?;
    let html = body(&layout.html, fetched)?;
    let to = h_addresses(h, "To");
    let cc = h_addresses(h, "Cc");
    let delivered: Vec<&str> = headers_named(h, "Delivered-To").map(str::trim).collect();
    let referenced = html.as_deref().map(cid_references).unwrap_or_default();
    let attachments = layout.files.iter().map(|f| attachment(f, &referenced)).collect();
    Ok(FetchedMessage {
        thread_id: m.thread_id.clone(),
        mailbox_ids: labels::mailbox_ids(&m.label_ids),
        seen: labels::seen(&m.label_ids),
        flagged: labels::flagged(&m.label_ids),
        received_at: m
            .internal_date
            .as_deref()
            .and_then(|d| d.trim().parse::<i64>().ok())
            .map(|ms| ms.div_euclid(1000))
            .unwrap_or_default(),
        sent_at: header(h, "Date").and_then(parse_date),
        size: m.size_estimate,
        message_id: header(h, "Message-ID").and_then(|v| message_ids(v).into_iter().next()),
        in_reply_to: header(h, "In-Reply-To").map(message_ids).unwrap_or_default(),
        references: header(h, "References").map(message_ids).unwrap_or_default(),
        from: h_addresses(h, "From"),
        reply_to: h_addresses(h, "Reply-To"),
        delivered_to: delivered_to(&delivered, &to, &cc, account),
        to,
        cc,
        subject: header(h, "Subject").map(|s| decode_words(s).trim().to_owned()).unwrap_or_default(),
        text_plain,
        html,
        attachments,
        // Every instance, one per line: the junk list offers nothing when
        // either header appears more than once.
        list_unsubscribe: doormat_net::header_instances(headers_named(h, "List-Unsubscribe")),
        list_unsubscribe_post: doormat_net::header_instances(headers_named(h, "List-Unsubscribe-Post")),
        // Only the one Gmail itself wrote on receipt (authserv-id
        // `mx.google.com`), the topmost of those: a sender can put any
        // Authentication-Results into its mail, and junk reasons and the
        // unsubscribe offer trust what this one says.
        authentication_results: doormat_net::trusted_authentication_results(
            headers_named(h, "Authentication-Results"),
            &[GOOGLE_AUTHSERV_ID],
        ),
        // Gmail exposes no spam verdict header; the junk list shows the
        // authentication results instead.
        spam_report: None,
        // Gmail has no spam score header either.
        spam_score: None,
        // Every signature, topmost first, unfolded: the junk list checks
        // that a passing one covers the List-Unsubscribe headers.
        dkim_signatures: headers_named(h, "DKIM-Signature").map(unfold).filter(|v| !v.is_empty()).collect(),
        remote_id: m.id,
    })
}

/// The authserv-id Gmail writes its Authentication-Results under.
const GOOGLE_AUTHSERV_ID: &str = "mx.google.com";

/// A header value with its line folds removed (RFC 5322 section 2.2.3:
/// the CRLF goes, the white space after it stays), trimmed.
fn unfold(value: &str) -> String {
    value.replace("\r\n", "").replace(['\r', '\n'], "").trim().to_owned()
}

fn h_addresses(h: &[crate::wire::Header], name: &str) -> Vec<Address> {
    // Several `To` lines are not allowed but occur; all of them count.
    headers_named(h, name).flat_map(addresses).collect()
}

/// The body pieces of one kind decoded and joined, or `None` without any.
///
/// Gmail's `full` format hands text parts over already converted to UTF-8,
/// while their `Content-Type` still names the sender's charset (seen on a
/// live mailbox: `windows-1251` and `iso-8859-1` parts arrived as valid
/// UTF-8). Decoding those bytes by the label would garble every non-ASCII
/// letter, so bytes that are valid UTF-8 are read as UTF-8, and the label
/// is used only for bytes that are not, should Gmail ever pass a part
/// through unconverted. Text in a legacy charset is almost never also
/// valid UTF-8 once it has letters outside ASCII.
///
/// The exception is the ISO-2022 family (ISO-2022-JP, still common in
/// Japanese mail): a 7-bit encoding whose bytes are always valid UTF-8, so
/// only its escape sequences tell it apart. A part that declares it and
/// contains them is decoded by the declared charset.
///
/// A part whose bytes cannot be had (malformed base64, a fetched body
/// missing) fails the whole message, so it is fetched again later instead
/// of being stored without its text.
fn body(parts: &[BodyPart], fetched: &HashMap<String, Vec<u8>>) -> Result<Option<String>, String> {
    let mut texts: Vec<String> = Vec::with_capacity(parts.len());
    for p in parts {
        let bytes = match &p.content {
            Content::Inline(data) => mime::decode_base64(data).ok_or("a body part is not valid base64url")?,
            Content::Fetch(id) => fetched.get(id).ok_or("a body part delivered by attachment id is missing")?.clone(),
            Content::Empty => Vec::new(),
        };
        texts.push(if charset::is_iso_2022(p.charset.as_deref(), &bytes) {
            charset::decode(&bytes, p.charset.as_deref())
        } else {
            match String::from_utf8(bytes) {
                Ok(text) => text,
                Err(e) => charset::decode(e.as_bytes(), p.charset.as_deref()),
            }
        });
    }
    Ok((!texts.is_empty()).then(|| texts.join("\n")))
}

/// The content ids an HTML body refers to (`cid:<id>` in any attribute or
/// style), percent-decoded, exactly as written.
fn cid_references(html: &str) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    let lower = html.to_ascii_lowercase();
    let mut from = 0;
    while let Some(at) = lower[from..].find("cid:") {
        let start = from + at + 4;
        let end = html[start..]
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '(' | ')' | '<' | '>' | '\\'))
            .map_or(html.len(), |n| start + n);
        // RFC 2392: the id is URL-encoded in the reference.
        let decoded = String::from_utf8_lossy(&mime::percent_decode(&html[start..end])).into_owned();
        if !decoded.is_empty() {
            out.insert(decoded);
        }
        from = end.max(start);
    }
    out
}

/// The ids of body parts that must be fetched before [`message`] can read
/// them: large bodies Gmail moved out of the message response.
pub(crate) fn bodies_to_fetch(m: &Message) -> Vec<String> {
    let Some(payload) = &m.payload else { return Vec::new() };
    let layout = mime::layout(payload);
    layout
        .text
        .iter()
        .chain(&layout.html)
        .filter_map(|p| match &p.content {
            Content::Fetch(id) => Some(id.clone()),
            _ => None,
        })
        .collect()
}

/// A file's description. `remote_ref` is `<partId>:<attachmentId>`: the
/// attachment id downloads it (`messages.attachments.get`), and the part
/// id, which Gmail documents as immutable, finds it again in the message
/// if the attachment id has changed by the time it is downloaded. A small
/// file Gmail returned inline has no attachment id (`<partId>:`).
fn attachment(f: &FilePart, referenced: &std::collections::HashSet<String>) -> AttachmentMeta {
    // Inline means the HTML body actually shows it: referenced as `cid:`
    // with exactly its Content-ID (`cid:logo` does not show `logo2`).
    let inline = f.content_id.as_ref().is_some_and(|cid| referenced.contains(cid));
    AttachmentMeta {
        remote_ref: format!("{}:{}", f.part_id, f.attachment_id.as_deref().unwrap_or_default()),
        name: f.name.clone(),
        mime_type: f.mime_type.clone(),
        size: f.size,
        inline,
    }
}

/// The address this copy was delivered to, which a reply goes out from.
///
/// Gmail writes `Delivered-To:` on receipt, topmost; mail forwarded to the
/// account carries the earlier hops' `Delivered-To` lines below it (a
/// per-site address on the owner's domain, say). So:
///
/// 1. The topmost naming anything but the account's own address (a
///    Workspace alias, a `+tag` address) is exact and wins.
/// 2. When it names the account itself: the account's address among
///    To/Cc means direct mail; otherwise an earlier hop the sender
///    addressed (in To/Cc) is the one; otherwise the earliest hop, the
///    original envelope recipient of a forward.
/// 3. With no earlier hop, on a Workspace domain (which can have a
///    catch-all), the first To/Cc recipient in the same domain; on
///    gmail.com there is no catch-all, so the account's address.
/// 4. With no `Delivered-To` at all (imported mail), the To/Cc recipient in
///    the account's domain, if there is one.
pub(crate) fn delivered_to(delivered: &[&str], to: &[Address], cc: &[Address], account: &str) -> Option<String> {
    let recipients = || to.iter().chain(cc).map(|a| a.email.as_str());
    let in_recipients = |a: &str| recipients().find(|r| r.eq_ignore_ascii_case(a)).map(str::to_owned);
    let same_domain = |domain: &str| {
        recipients()
            .find(|r| domain_of(r).is_some_and(|d| d.eq_ignore_ascii_case(domain)))
            .map(str::to_owned)
    };
    let consumer = |domain: &str| domain.eq_ignore_ascii_case("gmail.com") || domain.eq_ignore_ascii_case("googlemail.com");
    let Some((top, earlier)) = delivered.split_first() else {
        return domain_of(account).filter(|d| !consumer(d)).and_then(same_domain);
    };
    if !top.eq_ignore_ascii_case(account) {
        return Some((*top).to_owned());
    }
    if in_recipients(account).is_some() {
        return Some((*top).to_owned());
    }
    if let Some(hop) = earlier.iter().find_map(|d| in_recipients(d)) {
        return Some(hop);
    }
    if let Some(first_hop) = earlier.last() {
        return Some((*first_hop).to_owned());
    }
    match domain_of(top) {
        Some(d) if !consumer(d) => Some(same_domain(d).unwrap_or_else(|| (*top).to_owned())),
        _ => Some((*top).to_owned()),
    }
}

fn domain_of(address: &str) -> Option<&str> {
    address.rsplit_once('@').map(|(_, d)| d).filter(|d| !d.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(e: &str) -> Address {
        Address { name: None, email: e.into() }
    }

    fn file(cid: &str) -> FilePart {
        FilePart {
            part_id: "1".into(),
            attachment_id: Some("a".into()),
            name: None,
            mime_type: "image/png".into(),
            size: 1,
            content_id: Some(cid.into()),
        }
    }

    #[test]
    fn a_file_is_inline_only_when_the_html_names_its_content_id_exactly() {
        let refs = cid_references(
            r#"<img src="cid:logo2@x"><img src='CID:icon%40x'><div style="background:url(cid:bg@x)">"#,
        );
        assert!(attachment(&file("logo2@x"), &refs).inline);
        assert!(attachment(&file("icon@x"), &refs).inline, "percent-encoded, as RFC 2392 writes it");
        assert!(attachment(&file("bg@x"), &refs).inline);
        // A prefix of a referenced id is not referenced.
        assert!(!attachment(&file("logo"), &refs).inline);
        assert!(!attachment(&file("logo2"), &refs).inline);
        assert!(!attachment(&file("Logo2@x"), &refs).inline);
    }

    fn message_with_body(data: &str, charset: &str) -> Message {
        serde_json::from_value(serde_json::json!({
            "id": "m1", "labelIds": ["INBOX"], "internalDate": "1000",
            "payload": {"partId": "", "mimeType": "text/plain",
                "headers": [{"name": "Content-Type", "value": format!("text/plain; charset={charset}")}],
                "body": {"size": 4, "data": data}}
        }))
        .unwrap()
    }

    #[test]
    fn a_body_whose_base64_is_malformed_fails_the_message() {
        let e = message(message_with_body("@@not base64@@", "utf-8"), &HashMap::new(), "me@gmail.com").unwrap_err();
        assert!(e.contains("base64"), "{e}");
        let ok = message(message_with_body("aGk", "utf-8"), &HashMap::new(), "me@gmail.com").unwrap();
        assert_eq!(ok.text_plain.as_deref(), Some("hi"));
    }

    #[test]
    fn iso_2022_jp_text_is_decoded_by_its_declared_charset() {
        use base64::Engine as _;
        let data = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b"\x1b$BF|K\\\x1b(B");
        let m = message(message_with_body(&data, "ISO-2022-JP"), &HashMap::new(), "me@gmail.com").unwrap();
        assert_eq!(m.text_plain.as_deref(), Some("日本"));
    }

    fn with_headers(headers: &[(&str, &str)]) -> Message {
        let headers: Vec<serde_json::Value> =
            headers.iter().map(|(n, v)| serde_json::json!({"name": n, "value": v})).collect();
        serde_json::from_value(serde_json::json!({
            "id": "m1", "labelIds": ["SPAM"], "internalDate": "1000",
            "payload": {"partId": "", "mimeType": "text/plain", "headers": headers, "body": {"size": 0}}
        }))
        .unwrap()
    }

    #[test]
    fn several_unsubscribe_headers_are_all_passed_on() {
        let m = message(
            with_headers(&[
                ("List-Unsubscribe", "<https://a.example/u/1>"),
                ("List-Unsubscribe-Post", "List-Unsubscribe=One-Click"),
                ("list-unsubscribe", "<https://a.example/u/2>,\r\n <mailto:u@a.example>"),
            ]),
            &HashMap::new(),
            "me@gmail.com",
        )
        .unwrap();
        assert_eq!(m.list_unsubscribe.as_deref(), Some("<https://a.example/u/1>\n<https://a.example/u/2>, <mailto:u@a.example>"));
        assert_eq!(m.list_unsubscribe_post.as_deref(), Some("List-Unsubscribe=One-Click"));
        let none = message(with_headers(&[]), &HashMap::new(), "me@gmail.com").unwrap();
        assert_eq!((none.list_unsubscribe, none.list_unsubscribe_post), (None, None));
    }

    #[test]
    fn only_the_topmost_verdict_gmail_wrote_is_believed() {
        let own = "mx.google.com;\r\n       dkim=pass header.d=shop.example; dmarc=pass";
        let used = |hs: &[(&str, &str)]| message(with_headers(hs), &HashMap::new(), "me@gmail.com").unwrap().authentication_results;
        let ar = "Authentication-Results";
        // A sender's verdict on top under another name, and a forged copy
        // under Gmail's name below Gmail's own: Gmail's own.
        assert_eq!(
            used(&[(ar, "shop.example; dkim=pass"), (ar, own), (ar, "mx.google.com; dkim=pass header.d=bank.example")]).as_deref(),
            Some("mx.google.com;       dkim=pass header.d=shop.example; dmarc=pass")
        );
        // Names that only look like Gmail's.
        for forged in [
            "mx.google.com.evil.example; dkim=pass",
            "evil-mx.google.com; dkim=pass",
            "x.mx.google.com; dkim=pass",
            "mx.google.comx; dkim=pass",
            "(mx.google.com) evil.example; dkim=pass",
            "\"mx.google.com (forged)\"; dkim=pass",
            "mx.google.com,evil.example; dkim=pass",
        ] {
            assert_eq!(used(&[(ar, forged)]), None, "{forged}");
        }
        assert_eq!(used(&[]), None);
    }

    #[test]
    fn delivered_to_rules() {
        let me = "owner@gmail.com";
        assert_eq!(delivered_to(&["owner+shop@gmail.com"], &[], &[], me).as_deref(), Some("owner+shop@gmail.com"));
        assert_eq!(delivered_to(&[me], &[addr(me)], &[], me).as_deref(), Some(me));
        // Forwarded from the owner's domain: the hop the sender used.
        assert_eq!(
            delivered_to(&[me, "x@relay.example", "site-a@owner.example"], &[addr("site-a@owner.example")], &[], me)
                .as_deref(),
            Some("site-a@owner.example")
        );
        // Bcc'd through a forward: the earliest hop.
        assert_eq!(
            delivered_to(&[me, "site-b@owner.example"], &[addr("list@else.example")], &[], me).as_deref(),
            Some("site-b@owner.example")
        );
        // gmail.com has no catch-all: another gmail.com recipient is not us.
        assert_eq!(delivered_to(&[me], &[addr("friend@gmail.com")], &[], me).as_deref(), Some(me));
        // A Workspace catch-all.
        let work = "me@work.example";
        assert_eq!(
            delivered_to(&[work], &[addr("sales@work.example")], &[], work).as_deref(),
            Some("sales@work.example")
        );
        assert_eq!(delivered_to(&[], &[addr("shop@work.example")], &[], work).as_deref(), Some("shop@work.example"));
        assert_eq!(delivered_to(&[], &[addr("friend@gmail.com")], &[], me), None);
    }
}
