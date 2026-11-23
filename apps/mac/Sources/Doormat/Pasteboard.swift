import AppKit

/// Puts a one-time code on the general pasteboard.
///
/// The code is also marked with the `org.nspasteboard.ConcealedType` and
/// `TransientType` conventions (nspasteboard.org), which clipboard managers
/// honour by not keeping it in their history: a login code is a secret for
/// the minutes it is valid.
@MainActor
enum Pasteboard {
    private static let concealed = NSPasteboard.PasteboardType("org.nspasteboard.ConcealedType")
    private static let transient = NSPasteboard.PasteboardType("org.nspasteboard.TransientType")

    static func copyCode(_ code: String) {
        let board = NSPasteboard.general
        board.clearContents()
        board.declareTypes([.string, concealed, transient], owner: nil)
        board.setString(code, forType: .string)
        board.setString("", forType: concealed)
        board.setString("", forType: transient)
    }
}
