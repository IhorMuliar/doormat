import Foundation

// Builders for the MailCore value types, for code in other modules (the
// adapter of the generated core). The protocol file stays verbatim, and
// Swift's memberwise initialisers are internal; a public `init` with the
// same signature would redeclare them, so these are static functions.

extension MailRow {
    public static func make(
        id: Int64, ids: [Int64], account: String, senderName: String, senderEmail: String,
        subject: String, preview: String, receivedAt: Date, seen: Bool, flagged: Bool,
        hasAttachment: Bool, place: Place, code: String? = nil
    ) -> MailRow {
        MailRow(id: id, ids: ids, account: account, senderName: senderName, senderEmail: senderEmail,
                subject: subject, preview: preview, receivedAt: receivedAt, seen: seen, flagged: flagged,
                hasAttachment: hasAttachment, place: place, code: code)
    }
}

extension MailLink {
    public static func make(start: Int, end: Int, url: String) -> MailLink {
        MailLink(start: start, end: end, url: url)
    }
}

extension MailFile {
    public static func make(name: String, mimeType: String, size: Int64) -> MailFile {
        MailFile(name: name, mimeType: mimeType, size: size)
    }
}

extension Letter {
    public static func make(
        row: MailRow, to: [String], deliveredTo: String?, text: String, links: [MailLink],
        files: [MailFile], needsOriginal: Bool
    ) -> Letter {
        Letter(row: row, to: to, deliveredTo: deliveredTo, text: text, links: links, files: files,
               needsOriginal: needsOriginal)
    }
}

extension Counts {
    public static func make(inbox: Int, junkUnseen: Int) -> Counts {
        Counts(inbox: inbox, junkUnseen: junkUnseen)
    }
}

extension CatchUp {
    public static func make(rows: [MailRow], counts: Counts) -> CatchUp {
        CatchUp(rows: rows, counts: counts)
    }
}

extension SyncState {
    public static func make(busy: Bool, lastSuccess: Date?, error: String?) -> SyncState {
        SyncState(busy: busy, lastSuccess: lastSuccess, error: error)
    }
}
