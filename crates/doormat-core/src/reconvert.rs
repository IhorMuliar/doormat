//! Rebuilding stored readable text with the current converter, without the
//! network.
//!
//! The text converter (`doormat-text`) keeps improving. Every message
//! synced while `keep_original_bodies` is on has its original parts stored,
//! so its readable text, preview, links and index rows can be made again in
//! place. The store records which converter version its text was made with
//! (`doormat_text::CONVERTER_VERSION`); when that differs from this build's,
//! the text is stale and [`reconvert`] brings it up to date.

use std::time::{Duration, Instant};

use doormat_model::Link;
use doormat_store::{Body, MessageId, Result as StoreResult, Store};

/// Messages read and converted per round, and the most rewritten in one
/// transaction: bounded, so the window's own writes wait for at most one
/// small transaction (see `TX_TEXT`).
pub const BATCH: usize = 25;

/// A transaction also ends once the text it rewrites passes this many
/// bytes: indexing text is what holds the write lock, and a few long
/// messages cost as much as many short ones. Measured on 1,500 public
/// messages: 25 messages or 32 KB keeps the longest lock near that of the
/// single largest message (tests/write_lock.rs).
pub const TX_TEXT: usize = 32 * 1024;

/// The pause between two back-to-back rewrite transactions.
const GAP: std::time::Duration = std::time::Duration::from_millis(2);

/// What a converter makes of a message's parts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Converted {
    pub text: String,
    pub preview: String,
    pub links: Vec<Link>,
    /// The text cannot stand in for the message (image-only mail; see
    /// `doormat_text::needs_original`): the reader offers the original.
    pub needs_original: bool,
}

/// A converter: the `text/plain` and `text/html` parts in, readable text out.
pub type Converter = dyn Fn(Option<&str>, Option<&str>) -> Converted;

/// This build's converter, `doormat_text::readable`. Sync and reconvert
/// both use it, so the two always agree.
pub fn current(text_plain: Option<&str>, html: Option<&str>) -> Converted {
    let r = doormat_text::readable(text_plain, html);
    let needs_original = doormat_text::needs_original(&r, html);
    Converted {
        needs_original,
        links: r
            .links
            .into_iter()
            .map(|l| Link {
                start: l.start,
                end: l.end,
                url: l.url,
            })
            .collect(),
        text: r.text,
        preview: r.preview,
    }
}

/// The one-time code of a message with this subject and readable text
/// (`doormat_text::find_code`). Sync and reconvert both use it, so a code
/// is always found the same way.
pub fn code(subject: &str, text: &str) -> Option<String> {
    doormat_text::find_code(subject, text)
}

/// What [`reconvert`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReconvertReport {
    /// Messages with stored originals that were converted again.
    pub examined: u64,
    /// Of those, how many were rewritten: the ones that came out
    /// different, or all of them with `all`.
    pub changed: u64,
    /// Messages without stored originals: their text can only be rebuilt
    /// by fetching them again.
    pub need_refetch: u64,
    /// The converter version now recorded.
    pub version: u32,
    /// Stopped between batches before the end (see [`reconvert_until`]);
    /// the old version is still recorded, so it runs again.
    pub interrupted: bool,
    pub duration: Duration,
}

/// Converts every message with stored originals again with `convert` and
/// rewrites what changed (text, preview, links, code, the
/// `needs_original` verdict, both index rows), `BATCH` messages per
/// transaction; finds the code again in the stored text of messages
/// without originals; then records `version` as the store's converter
/// version. With `all`, every such message and its index rows are
/// rewritten whether or not the text changed, which also repairs a damaged
/// search index. Ids, mailboxes, markers, attachments and queued
/// actions are untouched. Interrupted, it leaves the old version recorded,
/// so it runs again; rewriting is idempotent.
pub fn reconvert(store: &mut Store, convert: &Converter, version: u32, all: bool) -> StoreResult<ReconvertReport> {
    reconvert_until(store, convert, version, all, &|| false)
}

/// [`reconvert`] that asks `stop` before each batch and, when it says yes,
/// returns at once with [`ReconvertReport::interrupted`] set and the old
/// version still recorded. The sync loop uses it so that quitting the app
/// never waits for a whole store to be converted.
pub fn reconvert_until(
    store: &mut Store,
    convert: &Converter,
    version: u32,
    all: bool,
    stop: &dyn Fn() -> bool,
) -> StoreResult<ReconvertReport> {
    let started = Instant::now();
    let mut report = ReconvertReport {
        version,
        ..ReconvertReport::default()
    };
    let mut after: Option<MessageId> = None;
    loop {
        if stop() {
            report.interrupted = true;
            report.duration = started.elapsed();
            return Ok(report);
        }
        let page = store.originals_after(after, BATCH)?;
        let Some(last) = page.last() else {
            break;
        };
        after = Some(last.id);
        let converted: Vec<(MessageId, Converted, Option<String>)> = page
            .iter()
            .map(|o| {
                let c = convert(o.text_plain.as_deref(), o.html.as_deref());
                let found = code(&o.subject, &c.text);
                (o.id, c, found)
            })
            .collect();
        let rewrites: Vec<(MessageId, Body<'_>)> = converted
            .iter()
            .map(|(id, c, found)| {
                (
                    *id,
                    Body {
                        text: &c.text,
                        preview: Some(&c.preview),
                        links: &c.links,
                        html: None,
                        text_plain: None,
                        needs_original: c.needs_original,
                        code: found.as_deref(),
                    },
                )
            })
            .collect();
        report.examined += page.len() as u64;
        let mut start = 0;
        while start < rewrites.len() {
            let mut end = start;
            let mut bytes = 0;
            while end < rewrites.len() && (end == start || bytes + rewrites[end].1.text.len() <= TX_TEXT) {
                bytes += rewrites[end].1.text.len();
                end += 1;
            }
            report.changed += store.rewrite_texts(&rewrites[start..end], all)? as u64;
            start = end;
            // Leave the lock free for a moment between back-to-back
            // transactions: a waiting writer (the window, retrying every
            // millisecond) gets its turn instead of waiting for two.
            if start < rewrites.len() {
                std::thread::sleep(GAP);
            }
        }
    }
    // Without originals the text stays as it is, but its code is found
    // again, so a better code finder reaches old mail too.
    let mut after: Option<MessageId> = None;
    loop {
        if stop() {
            report.interrupted = true;
            report.duration = started.elapsed();
            return Ok(report);
        }
        let page = store.texts_without_originals_after(after, BATCH)?;
        let Some(last) = page.last() else {
            break;
        };
        after = Some(last.id);
        let found: Vec<(MessageId, Option<String>)> = page
            .iter()
            .filter_map(|t| {
                let c = code(&t.subject, &t.text);
                (c != t.code).then_some((t.id, c))
            })
            .collect();
        if !found.is_empty() {
            let codes: Vec<(MessageId, Option<&str>)> = found.iter().map(|(id, c)| (*id, c.as_deref())).collect();
            report.changed += store.set_codes(&codes)? as u64;
        }
    }
    report.need_refetch = store.count_without_originals()?;
    store.set_converter_version(version)?;
    report.duration = started.elapsed();
    Ok(report)
}
