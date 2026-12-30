//! A Graph message as the model's [`FetchedMessage`].
//!
//! The body is asked for as text (`Prefer: outlook.body-content-type="text"`),
//! so `body.content` is already the readable form and `doormat-text` polishes
//! it. A message that has an HTML part keeps it only when the text part is
//! missing, since Graph converts one from the other anyway.
//!
//! Headers are not reliable over Graph: `internetMessageHeaders` is missing
//! from many responses, and never carries `From`, `To` or `Cc`. So the
//! envelope comes from the typed fields, and only the junk list's headers are
//! read from the header list when it is there (`$select`ed, or absent).

use doormat_model::{Address, AttachmentMeta, FetchedMessage, Timestamp};
use serde_json::Value;

/// A Graph id has letters, digits, `-`, `_` and `=` (URL-safe base64).
pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() < 1024 && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '='))
}

fn string(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(|x| x.as_str()).map(str::to_owned).filter(|s| !s.is_empty())
}

/// A timestamp Graph writes as ISO 8601 with a zone
/// (`2026-12-27T05:58:44Z`), read as seconds since the epoch.
pub(crate) fn iso8601(s: &str) -> Option<Timestamp> {
    let s = s.trim();
    let (date, rest) = s.split_once('T')?;
    let mut d = date.split('-');
    let y: i64 = d.next()?.parse().ok()?;
    let mo: i64 = d.next()?.parse().ok()?;
    let da: i64 = d.next()?.parse().ok()?;
    let zone_split = rest.find(['Z', '+']).or_else(|| rest.rfind('-'))?;
    let time = &rest[..zone_split];
    let mut t = time.split(':');
    let h: i64 = t.next()?.parse().ok()?;
    let mi: i64 = t.next()?.parse().ok()?;
    let sec: i64 = t.next().unwrap_or("0").split('.').next()?.parse().ok()?;
    let offset = match &rest[zone_split..] {
        z if z.starts_with('Z') => 0,
        z => {
            let sign = if z.starts_with('-') { -1 } else { 1 };
            let (oh, om) = z[1..].split_once(':')?;
            sign * (oh.parse::<i64>().ok()? * 3600 + om.parse::<i64>().ok()? * 60)
        }
    };
    let days = doormat_net::civil::days_from_civil(y, mo, da);
    Some(days * 86_400 + h * 3600 + mi * 60 + sec - offset)
}

/// The single address of an object property (`from`), which Graph writes as
/// one recipient rather than a list.
fn address(v: &Value, key: &str) -> Vec<Address> {
    v.get(key)
        .and_then(|r| r.get("emailAddress"))
        .map(|a| Address {
            name: string(a, "name"),
            email: string(a, "address").unwrap_or_default(),
        })
        .filter(|a| !a.email.is_empty())
        .into_iter()
        .collect()
}

fn addresses(v: &Value, key: &str) -> Vec<Address> {
    v.get(key)
        .and_then(|a| a.as_array())
        .into_iter()
        .flatten()
        .filter_map(|r| r.get("emailAddress"))
        .map(|a| Address {
            name: string(a, "name"),
            email: string(a, "address").unwrap_or_default(),
        })
        .filter(|a| !a.email.is_empty())
        .collect()
}

fn headers<'a>(v: &'a Value, name: &str) -> Vec<&'a str> {
    v.get("internetMessageHeaders")
        .and_then(|h| h.as_array())
        .into_iter()
        .flatten()
        .filter(|h| h.get("name").and_then(|n| n.as_str()).is_some_and(|n| n.eq_ignore_ascii_case(name)))
        .filter_map(|h| h.get("value").and_then(|x| x.as_str()))
        .collect()
}

/// A `Message-ID` without its angle brackets.
fn message_id(v: Option<&str>) -> Option<String> {
    let v = v?.trim();
    Some(v.trim_start_matches('<').trim_end_matches('>').to_owned()).filter(|s| !s.is_empty())
}

/// Ids in an `In-Reply-To`/`References` value, without the brackets.
fn message_ids(v: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for c in v.chars() {
        match c {
            '<' => current.clear(),
            '>' if !current.trim().is_empty() => out.push(current.trim().to_owned()),
            '>' => current.clear(),
            c if c.is_whitespace() && current.trim().is_empty() => {}
            c => current.push(c),
        }
    }
    if !current.trim().is_empty() && out.is_empty() {
        out.push(current.trim().to_owned());
    }
    out
}

/// Builds the message. `account` is the account's own address, used for the
/// envelope recipient when a `Delivered-To` header is present (Graph does
/// not record it as a field).
pub(crate) fn message(v: &Value, account: &str) -> Result<FetchedMessage, String> {
    let id = string(v, "id").ok_or("the message has no id")?;
    let to = addresses(v, "toRecipients");
    let cc = addresses(v, "ccRecipients");
    let delivered = headers(v, "Delivered-To")
        .into_iter()
        .chain(headers(v, "X-Original-To"))
        .map(str::trim)
        .find(|d| !d.is_empty())
        .and_then(|d| message_id(Some(d)))
        .or_else(|| {
            let own = account.trim();
            (!own.is_empty())
                .then(|| to.iter().chain(cc.iter()).find(|a| a.email.eq_ignore_ascii_case(own)))
                .flatten()
                .map(|a| a.email.clone())
        });
    let body = v.get("body");
    let text = body.and_then(|b| string(b, "content"));
    let html = match body.and_then(|b| b.get("contentType")).and_then(|c| c.as_str()) {
        Some(t) if t.eq_ignore_ascii_case("html") => text.clone(),
        _ => None,
    };
    let text_plain = if html.is_some() { None } else { text };
    let attachments: Vec<AttachmentMeta> = v
        .get("attachments")
        .and_then(|a| a.as_array())
        .into_iter()
        .flatten()
        .filter_map(|a| {
            Some(AttachmentMeta {
                remote_ref: string(a, "id")?,
                name: string(a, "name"),
                mime_type: string(a, "contentType").unwrap_or_else(|| "application/octet-stream".into()),
                size: a.get("size").and_then(|s| s.as_u64()).unwrap_or(0),
                inline: a.get("isInline").and_then(|i| i.as_bool()).unwrap_or(false),
            })
        })
        .collect();
    Ok(FetchedMessage {
        remote_id: id,
        thread_id: string(v, "conversationId"),
        mailbox_ids: string(v, "parentFolderId").into_iter().collect(),
        seen: v.get("isRead").and_then(|b| b.as_bool()).unwrap_or(false),
        flagged: v
            .get("flag")
            .and_then(|f| f.get("flagStatus"))
            .and_then(|s| s.as_str())
            .is_some_and(|s| s != "notFlagged"),
        received_at: string(v, "receivedDateTime").as_deref().and_then(iso8601).unwrap_or_default(),
        sent_at: string(v, "sentDateTime").as_deref().and_then(iso8601),
        size: v.get("size").and_then(|s| s.as_u64()).unwrap_or(0),
        message_id: message_id(string(v, "internetMessageId").as_deref()),
        in_reply_to: headers(v, "In-Reply-To").into_iter().flat_map(message_ids).collect(),
        references: headers(v, "References").into_iter().flat_map(message_ids).collect(),
        from: address(v, "from"),
        reply_to: addresses(v, "replyTo"),
        delivered_to: delivered,
        to,
        cc,
        subject: string(v, "subject").unwrap_or_default(),
        text_plain,
        html,
        attachments,
        list_unsubscribe: doormat_net::header_instances(headers(v, "List-Unsubscribe").into_iter()),
        list_unsubscribe_post: doormat_net::header_instances(headers(v, "List-Unsubscribe-Post").into_iter()),
        authentication_results: headers(v, "Authentication-Results").first().map(|s| (*s).to_owned()),
        spam_report: headers(v, "X-Forefront-Antispam-Report").first().map(|s| (*s).to_owned()),
        spam_score: headers(v, "X-Microsoft-Antispam").first().map(|s| (*s).to_owned()),
        dkim_signatures: headers(v, "DKIM-Signature").into_iter().map(str::to_owned).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_message_with_moves_and_markers() {
        let json = serde_json::json!({
            "id": "AAMkAD=", "conversationId": "c1", "parentFolderId": "f1",
            "isRead": true, "flag": {"flagStatus": "flagged"},
            "receivedDateTime": "2026-12-27T05:58:44Z", "sentDateTime": "2026-12-27T05:58:00Z",
            "size": 2000, "internetMessageId": "<abc@ktu.lt>", "subject": "Sąskaita",
            "from": {"emailAddress": {"name": "D", "address": "d@ktu.lt"}},
            "toRecipients": [{"emailAddress": {"address": "ihor.muliar@ktu.lt"}}],
            "body": {"contentType": "text", "content": "labas"},
            "attachments": [{"id": "at1", "name": "f.pdf", "contentType": "application/pdf", "size": 10, "isInline": false}],
            "internetMessageHeaders": [
                {"name": "List-Unsubscribe", "value": "<https://x/u>"},
                {"name": "X-Forefront-Antispam-Report", "value": "SFV:SPM"}
            ]
        });
        let m = message(&json, "ihor.muliar@ktu.lt").unwrap();
        assert_eq!(m.remote_id, "AAMkAD=");
        assert!(m.seen && m.flagged);
        assert_eq!(m.mailbox_ids, vec!["f1".to_owned()]);
        assert_eq!(m.message_id.as_deref(), Some("abc@ktu.lt"));
        assert_eq!(m.received_at, 1_798_351_124);
        assert_eq!(m.text_plain.as_deref(), Some("labas"));
        assert_eq!(m.delivered_to.as_deref(), Some("ihor.muliar@ktu.lt"));
        assert_eq!(m.attachments.len(), 1);
        assert_eq!(m.list_unsubscribe.as_deref(), Some("<https://x/u>"));
        assert_eq!(m.spam_report.as_deref(), Some("SFV:SPM"));
        // `from` is one recipient, not a list: Graph writes it as an object.
        assert_eq!(m.from.len(), 1);
        assert_eq!(m.from[0].email, "d@ktu.lt");
    }

    #[test]
    fn an_html_body_is_kept_as_html_only() {
        let json = serde_json::json!({
            "id": "x", "body": {"contentType": "html", "content": "<p>hi</p>"}
        });
        let m = message(&json, "").unwrap();
        assert_eq!(m.html.as_deref(), Some("<p>hi</p>"));
        assert_eq!(m.text_plain, None);
        assert_eq!(m.delivered_to, None);
    }

    #[test]
    fn timestamps_are_read_as_utc_seconds() {
        assert_eq!(iso8601("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(iso8601("2026-12-27T05:58:44Z"), Some(1_798_351_124));
        assert_eq!(iso8601("2026-12-27T07:58:44+02:00"), Some(1_798_351_124));
        assert_eq!(iso8601("nonsense"), None);
    }

    #[test]
    fn ids_are_checked_before_they_go_into_a_path() {
        assert!(valid_id("AAMkAD9hAAA="));
        assert!(valid_id("AAMkAD-9_h"));
        assert!(!valid_id(""));
        assert!(!valid_id("a/b"));
    }

    #[test]
    fn message_ids_lose_their_brackets() {
        assert_eq!(message_ids("<a@x> <b@x>"), vec!["a@x".to_owned(), "b@x".to_owned()]);
        assert_eq!(message_ids("<only@x>"), vec!["only@x".to_owned()]);
    }
}
