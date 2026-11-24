//! Turning JMAP objects into the model's plain values.

use std::collections::HashMap;

use doormat_model::{
    Address, AttachmentMeta, BackendError, BackendResult, FetchedMessage, Mailbox, Role,
};

use crate::protocol::{AddressWire, BodyPartWire, EmailWire, MailboxWire};
use crate::time::parse_rfc3339;

/// Maps an RFC 8621 role (the IANA "IMAP Mailbox Name Attributes" registry,
/// lowercased) onto a model role. Roles Doormat has no use for, such as
/// `important` or `all`, are plain folders to it.
pub(crate) fn role(wire: Option<&str>) -> Role {
    match wire.map(str::to_ascii_lowercase).as_deref() {
        Some("inbox") => Role::Inbox,
        Some("archive") => Role::Archive,
        Some("junk") => Role::Junk,
        Some("trash") => Role::Trash,
        Some("sent") => Role::Sent,
        Some("drafts") => Role::Drafts,
        _ => Role::Other,
    }
}

/// Mailboxes with their full path (`Parent/Child`) as the name, so two
/// folders called `2025` under different parents stay distinguishable in a
/// filter list.
pub(crate) fn mailboxes(wire: &[MailboxWire]) -> Vec<Mailbox> {
    let by_id: HashMap<&str, &MailboxWire> = wire.iter().map(|m| (m.id.as_str(), m)).collect();
    wire.iter()
        .map(|m| {
            let mut path = vec![m.name.as_str()];
            let mut parent = m.parent_id.as_deref();
            // Bounded by the mailbox count, so a parent cycle cannot hang.
            while let Some(p) = parent.and_then(|id| by_id.get(id)) {
                if path.len() > wire.len() {
                    break;
                }
                path.push(p.name.as_str());
                parent = p.parent_id.as_deref();
            }
            path.reverse();
            Mailbox {
                remote_id: m.id.clone(),
                name: path.join("/"),
                role: role(m.role.as_deref()),
            }
        })
        .collect()
}

/// A fetched message. `account_address` is the session's username, used to
/// resolve [`delivered_to`]. A truncated body value is an error: the bodies
/// were asked for whole, and storing a cut-off one would hide the rest of
/// the message for good.
/// `server`: the name the server gives itself (`Session::server_name`).
pub(crate) fn message(wire: EmailWire, account_address: &str, server: Option<&str>) -> BackendResult<FetchedMessage> {
    if wire.body_values.values().any(|v| v.is_truncated) {
        return Err(BackendError::Protocol(format!(
            "message {} came back with a truncated body",
            wire.id
        )));
    }
    let to = addresses(wire.to.as_deref());
    let cc = addresses(wire.cc.as_deref());
    let delivered_header = wire
        .delivered_to
        .iter()
        .flatten()
        .flatten()
        .find_map(|a| a.email.clone());
    let delivered = delivered_to(delivered_header.as_deref(), &to, &cc, account_address);

    let text_plain = body_text(&wire.text_body, &wire, "text/plain");
    let html = body_text(&wire.html_body, &wire, "text/html");
    let attachments = wire
        .attachments
        .iter()
        .filter_map(|p| attachment(p, html.as_deref()))
        .collect();

    let mut mailbox_ids: Vec<String> = wire
        .mailbox_ids
        .iter()
        .filter(|(_, on)| **on)
        .map(|(id, _)| id.clone())
        .collect();
    mailbox_ids.sort();

    Ok(FetchedMessage {
        thread_id: wire.thread_id.clone(),
        mailbox_ids,
        seen: keyword(&wire.keywords, "$seen"),
        flagged: keyword(&wire.keywords, "$flagged"),
        received_at: parse_rfc3339(&wire.received_at).unwrap_or_default(),
        sent_at: wire.sent_at.as_deref().and_then(parse_rfc3339),
        size: wire.size,
        message_id: wire.message_id.as_ref().and_then(|v| v.first().cloned()),
        in_reply_to: wire.in_reply_to.clone().unwrap_or_default(),
        references: wire.references.clone().unwrap_or_default(),
        from: addresses(wire.from.as_deref()),
        to,
        cc,
        reply_to: addresses(wire.reply_to.as_deref()),
        delivered_to: delivered,
        subject: wire.subject.clone().unwrap_or_default(),
        text_plain,
        html,
        attachments,
        // Every instance, one per line: the junk list offers nothing when
        // either header appears more than once.
        list_unsubscribe: doormat_net::header_instances(wire.list_unsubscribe.iter().map(String::as_str)),
        list_unsubscribe_post: doormat_net::header_instances(wire.list_unsubscribe_post.iter().map(String::as_str)),
        authentication_results: receivers_verdict(&wire, server),
        spam_report: wire.spam_result.first().cloned(),
        spam_score: wire.spam_score.first().cloned(),
        dkim_signatures: wire.dkim_signatures.clone(),
        remote_id: wire.id,
    })
}

fn keyword(keywords: &HashMap<String, bool>, name: &str) -> bool {
    keywords
        .iter()
        .any(|(k, on)| *on && k.eq_ignore_ascii_case(name))
}

fn addresses(wire: Option<&[AddressWire]>) -> Vec<Address> {
    wire.unwrap_or_default()
        .iter()
        .filter_map(|a| {
            let email = a.email.clone().filter(|e| !e.is_empty())?;
            Some(Address {
                name: a.name.clone().filter(|n| !n.is_empty()),
                email,
            })
        })
        .collect()
}

/// Joins the body values of the parts of one MIME type. RFC 8621 fills
/// `textBody` with HTML parts when a message has no plain alternative, and
/// `htmlBody` with plain parts when it has no HTML; filtering by type keeps
/// each field to what its name says.
fn body_text(parts: &[BodyPartWire], wire: &EmailWire, mime: &str) -> Option<String> {
    let texts: Vec<&str> = parts
        .iter()
        .filter(|p| p.mime_type.eq_ignore_ascii_case(mime))
        .filter_map(|p| p.part_id.as_deref())
        .filter_map(|id| wire.body_values.get(id))
        .map(|v| v.value.as_str())
        .collect();
    (!texts.is_empty()).then(|| texts.join("\n"))
}

fn attachment(part: &BodyPartWire, html: Option<&str>) -> Option<AttachmentMeta> {
    let blob = part.blob_id.clone()?;
    // Inline means the HTML body actually shows it: a part with a Content-ID
    // that the markup references as `cid:`. A Content-ID nobody references
    // is an attachment like any other.
    let inline = match (&part.cid, html) {
        (Some(cid), Some(html)) => html
            .to_ascii_lowercase()
            .contains(&format!("cid:{}", cid.to_ascii_lowercase())),
        _ => false,
    };
    Some(AttachmentMeta {
        remote_ref: blob,
        name: part.name.clone(),
        mime_type: part.mime_type.clone(),
        size: part.size,
        inline,
    })
}

/// The address this copy was delivered to.
///
/// Stalwart 0.16 prepends `Delivered-To:` with the envelope recipient on
/// every local delivery, after alias resolution but before catch-all
/// resolution: mail to an alias carries the alias, while mail to an unknown
/// address caught by the domain's catch-all carries the catch-all target
/// (the account's own address) and the original recipient is lost. Stalwart
/// writes no `for` clause in `Received:` either. So:
///
/// 1. `Delivered-To` naming anything but the account's own address is exact
///    (an alias or a sub-address) and wins.
/// 2. `Delivered-To` naming the account's own address is either direct mail
///    or a catch-all hit. If the account's address is among To/Cc it was
///    direct; otherwise the first To/Cc recipient in the same domain is the
///    address the sender used, which is what a reply must come from.
/// 3. Without `Delivered-To` (mail imported or moved in over JMAP or IMAP,
///    not delivered over SMTP) the first To/Cc recipient in the account's
///    domain is the best guess.
///
/// Mail that reached a catch-all address only through Bcc keeps the
/// account's own address: nothing in the message records the original.
pub(crate) fn delivered_to(
    header: Option<&str>,
    to: &[Address],
    cc: &[Address],
    account_address: &str,
) -> Option<String> {
    let recipients = || to.iter().chain(cc).map(|a| a.email.as_str());
    let same_domain = |domain: &str| {
        recipients().find(|r| domain_of(r).is_some_and(|d| d.eq_ignore_ascii_case(domain)))
    };
    match header {
        Some(dt) if !dt.eq_ignore_ascii_case(account_address) => Some(dt.to_owned()),
        Some(dt) => {
            if recipients().any(|r| r.eq_ignore_ascii_case(dt)) {
                return Some(dt.to_owned());
            }
            Some(domain_of(dt).and_then(same_domain).unwrap_or(dt).to_owned())
        }
        None => domain_of(account_address)
            .and_then(same_domain)
            .map(str::to_owned),
    }
}

fn domain_of(address: &str) -> Option<&str> {
    address
        .rsplit_once('@')
        .map(|(_, d)| d)
        .filter(|d| !d.is_empty())
}

/// The Authentication-Results the receiving server wrote: the topmost
/// one, believed only when its authserv-id is the server's own name (the
/// host of the session's `apiUrl`, which Stalwart builds from the same
/// hostname it writes as its authserv-id) and the server itself received
/// the message: a `Received` line whose `by` host is that name stands above
/// it. Stalwart prepends its `Received` and then its verdict on every SMTP
/// delivery, and does not remove copies a sender put in under its name, so
/// anything below the topmost is the sender's. Mail imported (`Email/import`,
/// a migration, a script) gets no line of the server's on top, so whatever
/// verdict it carries, even under the server's name, is not believed, and
/// it is never offered an unsubscribe. Without a server name nothing is
/// believed.
fn receivers_verdict(wire: &EmailWire, server: Option<&str>) -> Option<String> {
    let server = server?.trim_end_matches('.');
    let topmost = wire.authentication_results.first()?;
    let verdict = doormat_net::trusted_authentication_results([topmost.as_str()], &[server])?;
    let received_by_server = wire
        .headers
        .iter()
        .take_while(|h| !h.name.eq_ignore_ascii_case("Authentication-Results"))
        .filter(|h| h.name.eq_ignore_ascii_case("Received"))
        .any(|h| doormat_net::received_by(&h.value).is_some_and(|by| by.eq_ignore_ascii_case(server)));
    received_by_server.then_some(verdict)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{EMAIL_PROPERTIES, GetResponse};

    const RECORDED: &str = include_str!("../tests/fixtures/email-get-stalwart.json");

    fn recorded() -> Vec<EmailWire> {
        let v: serde_json::Value = serde_json::from_str(RECORDED).unwrap();
        let get: GetResponse<EmailWire> =
            serde_json::from_value(v["methodResponses"][0][1].clone()).unwrap();
        get.list
    }

    fn addr(email: &str) -> Address {
        Address {
            name: None,
            email: email.into(),
        }
    }

    #[test]
    fn multipart_message_is_complete() {
        let m = message(recorded().remove(0), "alice@doormat.test", Some("mail.doormat.test")).unwrap();
        assert_eq!(m.remote_id, "qaaaaae");
        assert_eq!(m.thread_id.as_deref(), Some("e"));
        assert_eq!(m.mailbox_ids, vec!["a".to_string()]);
        assert!(!m.seen && m.flagged);
        assert_eq!(
            m.received_at,
            parse_rfc3339("2026-11-23T09:49:01Z").unwrap()
        );
        assert_eq!(m.sent_at, parse_rfc3339("2026-11-22T23:30:00Z"));
        assert_eq!(m.size, 1287);
        assert_eq!(m.message_id.as_deref(), Some("order-42@shop.example"));
        assert_eq!(m.in_reply_to, vec!["q-1@doormat.test"]);
        assert_eq!(m.references, vec!["q-0@doormat.test", "q-1@doormat.test"]);
        assert_eq!(
            m.from,
            vec![Address {
                name: Some("Shop, Inc.".into()),
                email: "orders@shop.example".into()
            }]
        );
        assert_eq!(m.to.len(), 2);
        assert_eq!(m.cc, vec![addr("carol@other.example")]);
        assert_eq!(m.reply_to, vec![addr("support@shop.example")]);
        assert_eq!(m.subject, "Your order \u{2713}");
        assert_eq!(
            m.text_plain.as_deref(),
            Some("Order 42 shipped. Track: https://track.example/42")
        );
        assert!(
            m.html
                .as_deref()
                .unwrap()
                .starts_with("<p>Order 42 shipped.")
        );
        // Imported, so no Delivered-To: the To recipient in the account's domain.
        assert_eq!(m.delivered_to.as_deref(), Some("alice@doormat.test"));
        assert_eq!(m.attachments.len(), 2);
        let logo = &m.attachments[0];
        assert_eq!(
            (logo.name.as_deref(), logo.mime_type.as_str(), logo.inline),
            (Some("logo.png"), "image/png", true)
        );
        let pdf = &m.attachments[1];
        assert_eq!(
            (
                pdf.name.as_deref(),
                pdf.mime_type.as_str(),
                pdf.size,
                pdf.inline
            ),
            (Some("invoice-42.pdf"), "application/pdf", 15, false)
        );
        assert!(pdf.remote_ref.starts_with('c'));
        // Imported: its topmost Authentication-Results names the server,
        // but no Received line of the server's stands above it, so the
        // server never judged it.
        assert_eq!(m.authentication_results, None);
        assert_eq!(m.spam_report, None);
        assert_eq!(m.list_unsubscribe, None);
    }

    #[test]
    fn smtp_delivered_junk_keeps_its_headers() {
        let m = message(recorded().remove(1), "alice@doormat.test", Some("mail.doormat.test")).unwrap();
        assert_eq!(m.text_plain.as_deref(), Some("Hello alias.\n"));
        // Plain-only: htmlBody repeats the text/plain part, which is not HTML.
        assert_eq!(m.html, None);
        assert_eq!(m.delivered_to.as_deref(), Some("shop@doormat.test"));
        assert_eq!(
            m.list_unsubscribe.as_deref(),
            Some("<https://example.com/u/1>, <mailto:u@example.com>")
        );
        assert!(
            m.spam_report
                .as_deref()
                .unwrap()
                .contains("DMARC_POLICY_REJECT (4.00)")
        );
        assert!(
            m.authentication_results
                .as_deref()
                .unwrap()
                .contains("dmarc=fail")
        );
        assert_eq!(m.in_reply_to, Vec::<String>::new());
    }

    #[test]
    fn spam_score_and_every_dkim_signature_are_kept() {
        let mut v: serde_json::Value = serde_json::from_str(RECORDED).unwrap();
        let m = &mut v["methodResponses"][0][1]["list"][1];
        m["header:X-Spam-Score:asText:all"] = serde_json::json!(["spam, score=13.20"]);
        m["header:DKIM-Signature:asText:all"] =
            serde_json::json!(["v=1; d=shop.example; h=From:List-Unsubscribe", "v=1; d=esp.example"]);
        let get: GetResponse<EmailWire> =
            serde_json::from_value(v["methodResponses"][0][1].clone()).unwrap();
        let mut list = get.list;
        let junk = message(list.remove(1), "alice@doormat.test", Some("mail.doormat.test")).unwrap();
        assert_eq!(junk.spam_score.as_deref(), Some("spam, score=13.20"));
        assert_eq!(
            junk.dkim_signatures,
            vec!["v=1; d=shop.example; h=From:List-Unsubscribe", "v=1; d=esp.example"]
        );
        // Neither header: nothing, not an error.
        let plain = message(list.remove(0), "alice@doormat.test", Some("mail.doormat.test")).unwrap();
        assert_eq!((plain.spam_score, plain.dkim_signatures), (None, Vec::new()));
    }

    #[test]
    fn a_truncated_body_is_an_error() {
        let mut v: serde_json::Value = serde_json::from_str(RECORDED).unwrap();
        v["methodResponses"][0][1]["list"][0]["bodyValues"]["3"]["isTruncated"] = true.into();
        let get: GetResponse<EmailWire> =
            serde_json::from_value(v["methodResponses"][0][1].clone()).unwrap();
        let mut list = get.list;
        assert!(matches!(
            message(list.remove(0), "alice@doormat.test", Some("mail.doormat.test")),
            Err(BackendError::Protocol(_))
        ));
        assert!(message(list.remove(0), "alice@doormat.test", Some("mail.doormat.test")).is_ok());
    }

    #[test]
    fn delivered_to_rules() {
        let me = "alice@doormat.test";
        // An alias is exact.
        assert_eq!(
            delivered_to(Some("shop@doormat.test"), &[], &[], me).as_deref(),
            Some("shop@doormat.test")
        );
        // Catch-all: the header names the account, To names the site address.
        assert_eq!(
            delivered_to(Some(me), &[addr("site-x@doormat.test")], &[], me).as_deref(),
            Some("site-x@doormat.test")
        );
        // Direct mail that also copies another address in the domain.
        assert_eq!(
            delivered_to(Some(me), &[addr("bob@doormat.test")], &[addr(me)], me).as_deref(),
            Some(me)
        );
        // Catch-all reached only through Bcc: nothing better than the header.
        assert_eq!(
            delivered_to(Some(me), &[addr("x@other.example")], &[], me).as_deref(),
            Some(me)
        );
        // No header: guess from To/Cc in the account's domain, or give up.
        assert_eq!(
            delivered_to(
                None,
                &[addr("x@other.example")],
                &[addr("Shop@Doormat.Test")],
                me
            )
            .as_deref(),
            Some("Shop@Doormat.Test")
        );
        assert_eq!(
            delivered_to(None, &[addr("x@other.example")], &[], me),
            None
        );
    }

    #[test]
    fn mailbox_paths_and_roles() {
        let wire: Vec<MailboxWire> = serde_json::from_str(
            r#"[{"id":"a","name":"Inbox","role":"inbox"},
                {"id":"h","name":"Archive","role":"archive"},
                {"id":"c","name":"Junk Mail","role":"junk"},
                {"id":"p","name":"Projects","parentId":null,"role":null},
                {"id":"q","name":"2025","parentId":"p","role":null},
                {"id":"x","name":"Loop","parentId":"y"},{"id":"y","name":"Back","parentId":"x"}]"#,
        )
        .unwrap();
        let m = mailboxes(&wire);
        assert_eq!((m[0].name.as_str(), m[0].role), ("Inbox", Role::Inbox));
        assert_eq!(m[1].role, Role::Archive);
        assert_eq!(m[2].role, Role::Junk);
        assert_eq!(
            (m[4].name.as_str(), m[4].role),
            ("Projects/2025", Role::Other)
        );
        assert!(m[5].name.ends_with("Loop"));
        assert_eq!(role(Some("Important")), Role::Other);
        assert_eq!(role(Some("TRASH")), Role::Trash);
    }

    fn header(name: &str, value: &str) -> crate::protocol::HeaderWire {
        crate::protocol::HeaderWire { name: name.into(), value: value.into() }
    }

    /// As Stalwart writes them on an SMTP delivery: its Received, then its
    /// verdict, above the sender's headers.
    fn delivered(mut w: EmailWire) -> EmailWire {
        w.headers = vec![
            header("Delivered-To", " alice@doormat.test"),
            header("Received", " from client.example (unknown [192.0.2.1])\r\n\tby mail.doormat.test (Stalwart SMTP) with ESMTP id 1;\r\n\tMon, 23 Nov 2026 09:47:06 +0000"),
            header("Authentication-Results", " mail.doormat.test; dkim=pass header.d=shop.example"),
            header("From", " orders@shop.example"),
        ];
        w
    }

    #[test]
    fn only_mail_the_server_received_has_its_verdict_believed() {
        let own = "mail.doormat.test; dkim=pass header.d=shop.example";
        let w = delivered(recorded().remove(0));
        let used = |w: &EmailWire| message(w.clone(), "alice@doormat.test", Some("mail.doormat.test")).unwrap().authentication_results;
        assert_eq!(used(&w).as_deref(), Some(own));
        // Imported: no headers of the server's on top.
        let mut imported = w.clone();
        imported.headers.retain(|h| h.name != "Received");
        assert_eq!(used(&imported), None);
        // The server's Received only below the verdict: the verdict came
        // with the message.
        let mut below = w.clone();
        below.headers.swap(1, 2);
        assert_eq!(used(&below), None);
        // Received by another host, or naming the server only in a comment
        // or in its from clause.
        for line in [
            " from x by relay.example with SMTP; date",
            " from mail.doormat.test by relay.example with SMTP; date",
            " from evil (helo by mail.doormat.test) by evil.example; date",
            " from evil by mail.doormat.test.evil.example; date",
        ] {
            let mut other = w.clone();
            other.headers[1] = header("Received", line);
            assert_eq!(used(&other), None, "{line}");
        }
        // Another server's Received above the server's own still counts:
        // the server's is above the verdict.
        let mut relayed = w.clone();
        relayed.headers.insert(1, header("Received", " by mx2.doormat.test with LMTP; date"));
        assert_eq!(used(&relayed).as_deref(), Some(own));
        // The JSON a server sends: the property, in order.
        let json = serde_json::json!({"id": "e", "receivedAt": "2026-11-23T09:47:06Z",
            "header:Authentication-Results:asText:all": [own],
            "headers": [{"name": "Received", "value": " by mail.doormat.test; d"}, {"name": "Authentication-Results", "value": own}]});
        let wire: EmailWire = serde_json::from_value(json).unwrap();
        assert_eq!(used(&wire).as_deref(), Some(own));
        assert!(EMAIL_PROPERTIES.contains(&"headers"));
    }

    #[test]
    fn several_unsubscribe_headers_are_all_passed_on() {
        let mut w = delivered(recorded().remove(1));
        w.list_unsubscribe = vec!["<https://example.com/u/1>".into(), "<https://example.com/u/2>".into()];
        w.list_unsubscribe_post = vec!["List-Unsubscribe=One-Click".into(), "List-Unsubscribe=One-Click".into()];
        let m = message(w, "alice@doormat.test", Some("mail.doormat.test")).unwrap();
        assert_eq!(m.list_unsubscribe.as_deref(), Some("<https://example.com/u/1>\n<https://example.com/u/2>"));
        assert_eq!(m.list_unsubscribe_post.as_deref(), Some("List-Unsubscribe=One-Click\nList-Unsubscribe=One-Click"));
    }

    #[test]
    fn only_the_receiving_servers_authentication_results_count() {
        let mut list = recorded();
        let mut w = delivered(list.remove(0));
        let own = "mail.doormat.test; dkim=pass header.d=shop.example";
        assert_eq!(w.authentication_results.first().map(String::as_str), Some(own));
        // The server's own, topmost: believed, whatever case its name is in.
        assert_eq!(
            message(w.clone(), "alice@doormat.test", Some("Mail.Doormat.Test.")).unwrap().authentication_results.as_deref(),
            Some(own)
        );
        // No server name: nothing is believed, not even the server's.
        assert_eq!(message(w.clone(), "alice@doormat.test", None).unwrap().authentication_results, None);
        // A sender's copy under the server's name, below the server's own
        // (Stalwart keeps it): the server's own is the one used.
        w.authentication_results.push("mail.doormat.test; dkim=pass header.d=bank.example; dmarc=pass".into());
        assert_eq!(
            message(w.clone(), "alice@doormat.test", Some("mail.doormat.test")).unwrap().authentication_results.as_deref(),
            Some(own)
        );
        // A topmost under any other name is the sender's: nothing, even with
        // the server's name further down.
        w.authentication_results.insert(0, "shop.example; dkim=pass; dmarc=pass".into());
        assert_eq!(message(w.clone(), "alice@doormat.test", Some("mail.doormat.test")).unwrap().authentication_results, None);
        // Names that only look like the server's.
        for forged in [
            "mail.doormat.test.evil.example; dkim=pass",
            "evil.mail.doormat.test; dkim=pass",
            "\"mail.doormat.test (forged)\"; dkim=pass",
            "mail.doormat.testx; dkim=pass",
            "(mail.doormat.test) evil.example; dkim=pass",
        ] {
            w.authentication_results = vec![forged.into()];
            assert_eq!(
                message(w.clone(), "alice@doormat.test", Some("mail.doormat.test")).unwrap().authentication_results,
                None,
                "{forged}"
            );
        }
        // A sender's verdict under its own name is never believed, whatever
        // its Received lines say.
        w.authentication_results = vec!["forged.example; dkim=pass header.d=bank.example".into()];
        assert_eq!(message(w, "alice@doormat.test", Some("mail.doormat.test")).unwrap().authentication_results, None);
    }
}
