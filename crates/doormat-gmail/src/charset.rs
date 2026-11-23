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
        .and_then(|l| {
            Encoding::for_label(l.as_bytes()).or_else(|| {
                // ISO-2022-JP-1/-2/-3 are supersets the table does not
                // name; their common part is ISO-2022-JP.
                l.to_ascii_lowercase().starts_with("iso-2022-jp").then_some(encoding_rs::ISO_2022_JP)
            })
        })
        .unwrap_or(UTF_8);
    // A UTF-8 byte order mark overrides the label, as in browsers.
    let (text, _, _) = encoding.decode(bytes);
    text.into_owned()
}

/// True when `label` names a charset of the ISO-2022 family that this
/// decoder can read (ISO-2022-JP and its `-1`/`-2`/`-3` variants, read as
/// ISO-2022-JP) and `bytes` carry one of its escape sequences (`ESC $` or
/// `ESC (`). Such text is 7-bit, so it is valid UTF-8 as it stands and only
/// the escapes give it away. ISO-2022-KR and -CN, which the WHATWG table
/// maps to its "replacement" decoder, are left as they are.
pub(crate) fn is_iso_2022(label: Option<&str>, bytes: &[u8]) -> bool {
    let Some(label) = label.map(|l| l.trim().to_ascii_lowercase()) else {
        return false;
    };
    label.starts_with("iso-2022-jp") && bytes.windows(2).any(|w| w[0] == 0x1B && matches!(w[1], b'$' | b'('))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_2022_jp_is_recognised_by_its_escapes_and_decoded() {
        // "日本" in ISO-2022-JP: ESC $ B, the JIS bytes, ESC ( B.
        let jp = b"\x1b$BF|K\\\x1b(B";
        assert!(std::str::from_utf8(jp).is_ok(), "valid UTF-8 as it stands");
        assert!(is_iso_2022(Some("ISO-2022-JP"), jp));
        assert!(is_iso_2022(Some(" iso-2022-jp-2 "), jp));
        assert_eq!(decode(jp, Some("iso-2022-jp")), "日本");
        assert_eq!(decode(jp, Some("ISO-2022-JP-2")), "日本");
        assert!(!is_iso_2022(Some("iso-2022-jp"), b"plain ascii"));
        assert!(!is_iso_2022(Some("utf-8"), jp));
        assert!(!is_iso_2022(None, jp));
        assert!(!is_iso_2022(Some("iso-2022-kr"), jp));
    }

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
