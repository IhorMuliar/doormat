import Foundation

/// What the window writes about junk, as the prototype words it: the
/// group heading, the row's tag and reason line, the open letter's reason
/// list, and the unsubscribe's toasts. Kept here, apart from the cells, so
/// the wording is tested without a screen.
public enum JunkText {
    /// The group heading over the junk rows: "Junk · 2", then its note.
    public static func heading(count: Int) -> (title: String, note: String) {
        ("Junk · \(count)", " · look once, then it goes by itself")
    }

    /// The tag on a junk row whose sender has a trustworthy unsubscribe.
    public static let canUnsubscribe = "can unsubscribe"

    /// The row's tag, or nil when it has none.
    public static func tag(for row: MailRow) -> String? {
        row.place == .junk && row.canUnsubscribe ? canUnsubscribe : nil
    }

    /// The reason line under a junk row's subject ("Gmail: SPF pass"), or
    /// nil when the row is not junk or the core has nothing to say. Asked
    /// for every row's height, so it allocates nothing.
    public static func reasonLine(for row: MailRow) -> String? {
        guard row.place == .junk, let why = row.junkWhy, why.contains(where: { !$0.isWhitespace }) else { return nil }
        return why
    }

    /// Every reason, in order, for the open letter of a junk row; empty
    /// for anything else.
    public static func reasons(for row: MailRow, in letter: Letter) -> [String] {
        guard row.place == .junk else { return [] }
        return letter.reasons.filter { !$0.trimmingCharacters(in: .whitespaces).isEmpty }
    }

    /// U on junk whose sender has no trustworthy unsubscribe.
    public static let noTrustworthyUnsubscribe =
        "No trustworthy unsubscribe for this sender. Unsubscribing would confirm your address."

    /// U done: the message is erased at once, the request goes later.
    public static func unsubscribed(from sender: String) -> String {
        "Unsubscribed from \(sender). Message erased."
    }

    /// A take-back that came too late to stop the request.
    public static let alreadySent = "Back in Junk. The unsubscribe was already sent."

    /// The queued request failed (the message is back in Junk).
    public static func failed(_ why: String) -> String {
        "Unsubscribe failed: \(why)"
    }
}
