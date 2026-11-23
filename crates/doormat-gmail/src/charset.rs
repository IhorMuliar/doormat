//! Turning bytes in the sender's charset into text.
//!
//! Gmail hands over body parts with their transfer encoding removed and,
//! as observed on a live mailbox, already converted to UTF-8, and header
//! values with their encoded words decoded. This is the fallback for bytes
//! that are not UTF-8 after all, and for encoded words Gmail left in place:
//! the WHATWG Encoding Standard's label table (`encoding_rs`), the same
//! table browsers use for mail and web pages.

use encoding_rs::{Encoding, UTF_8};

/// Decodes `bytes` labelled `label` (`utf-8`, `windows-1251`, `koi8-r`...).
/// No label, or one the standard does not know, reads as UTF-8; a byte
/// sequence invalid in the charset becomes U+FFFD rather than an error, so
/// one bad byte never costs the whole message.
pub(crate) fn decode(bytes: &[u8], label: Option<&str>) -> String {
    let encoding = label
        .map(str::trim)
        .and_then(|l| Encoding::for_label(l.as_bytes()))
        .unwrap_or(UTF_8);
    // A UTF-8 byte order mark overrides the label, as in browsers.
    let (text, _, _) = encoding.decode(bytes);
    text.into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_and_fallbacks() {
        assert_eq!(decode(&[0xCF, 0xF0, 0xE8], Some("windows-1251")), "При");
        assert_eq!(decode(&[0xF0, 0xD2, 0xC9], Some("KOI8-R")), "При");
        assert_eq!(decode(&[0x63, 0x61, 0x66, 0xE9], Some(" ISO-8859-1 ")), "café");
        assert_eq!(decode("ok ✓".as_bytes(), None), "ok ✓");
        assert_eq!(decode("ok ✓".as_bytes(), Some("x-unknown")), "ok ✓");
        assert_eq!(decode(&[0x61, 0xFF], Some("utf-8")), "a\u{FFFD}");
        // Shift_JIS, for the spam that comes in it.
        assert_eq!(decode(&[0x93, 0xFA, 0x96, 0x7B], Some("shift_jis")), "日本");
    }
}
