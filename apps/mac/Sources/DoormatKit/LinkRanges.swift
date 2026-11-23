import Foundation

/// Converts the core's link ranges (UTF-8 byte offsets into `Letter.text`)
/// into the UTF-16 `NSRange`s AppKit text uses.
///
/// Why a function of its own: the two encodings differ for every non-ASCII
/// character before a link (Cyrillic is two UTF-8 bytes but one UTF-16 unit,
/// an emoji four bytes but two units), and a wrong range underlines the wrong
/// words. A range that is out of bounds, reversed or not on character
/// boundaries is dropped rather than guessed.
public enum LinkRanges {
    public static func nsRange(of link: MailLink, in text: String) -> NSRange? {
        let utf8 = text.utf8
        guard link.start >= 0, link.end > link.start, link.end <= utf8.count else { return nil }
        let lower = utf8.index(utf8.startIndex, offsetBy: link.start)
        let upper = utf8.index(utf8.startIndex, offsetBy: link.end)
        guard let lo = lower.samePosition(in: text.unicodeScalars),
              let hi = upper.samePosition(in: text.unicodeScalars) else { return nil }
        return NSRange(lo..<hi, in: text)
    }
}
