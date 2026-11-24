//! Why a message is junk, and whether it can be unsubscribed from safely.
//! Both read only stored headers, so they run at sync and at reconvert.

/// Who filtered the message, which decides how its headers read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Provider {
    /// Only authentication results exist (Gmail says nothing else).
    Gmail,
    /// A JMAP server; Stalwart writes `X-Spam-Result` (every rule with its
    /// score) and `X-Spam-Score`.
    Jmap,
    /// Microsoft: `X-Forefront-Antispam-Report` and its category.
    Microsoft,
}

/// The reasons a message was judged junk, as the junk list shows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reasons {
    /// Who judged it, as the row names it: "Gmail", "Stalwart",
    /// "Microsoft".
    pub source: String,
    /// Every reason, in the order the opened letter lists them, e.g.
    /// "Gmail does not say why", "SPF pass", "DKIM pass (shop.example)",
    /// "DMARC pass"; or "PHISHING_SUBJECT (3.50)", ..., "score 8.50".
    pub lines: Vec<String>,
    /// The one reason the row shows after the source: for Gmail the first
    /// failing result, else "SPF pass"; otherwise the top rule
    /// ("PHISHING_SUBJECT (3.50)", "Category: BULK").
    pub summary: String,
}

impl Reasons {
    /// The row's reason line: "Gmail: SPF pass".
    pub fn row_line(&self) -> String {
        format!("{}: {}", self.source, self.summary)
    }
}

/// Why the message was judged junk, from the provider's verdict headers
/// and the topmost `Authentication-Results`. `None` when they say nothing
/// usable.
pub fn reasons(
    provider: Provider,
    spam_report: Option<&str>,
    spam_score: Option<&str>,
    authentication_results: Option<&str>,
) -> Option<Reasons> {
    // CONTRACT STUB (text)
    let _ = (provider, spam_report, spam_score, authentication_results);
    None
}

/// The one-click unsubscribe URL (RFC 8058) the junk list may use, or
/// `None` when unsubscribing would not be trustworthy. All must hold:
///
/// - `List-Unsubscribe` has an `https:` URL (a `mailto:` one is never
///   used, and alone never counts);
/// - `List-Unsubscribe-Post` is exactly `List-Unsubscribe=One-Click`;
/// - `Authentication-Results` has `dkim=pass` with a `header.d` aligned
///   with the `From` domain (the same domain or a parent of it, relaxed
///   alignment), and DMARC did not fail;
/// - one of `dkim_signatures` with that `d=` lists `List-Unsubscribe` and
///   `List-Unsubscribe-Post` in its `h=` tag (with no signatures stored,
///   nothing is offered).
pub fn unsubscribe(
    list_unsubscribe: Option<&str>,
    list_unsubscribe_post: Option<&str>,
    authentication_results: Option<&str>,
    dkim_signatures: &[String],
    from: &str,
) -> Option<String> {
    // CONTRACT STUB (text)
    let _ = (list_unsubscribe, list_unsubscribe_post, authentication_results, dkim_signatures, from);
    None
}
