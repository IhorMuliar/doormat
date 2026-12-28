import Foundation

// Builders for the MailCore value types, for code in other modules (the
// adapter of the generated core). The protocol file stays verbatim, and
// Swift's memberwise initialisers are internal; a public `init` with the
// same signature would redeclare them, so these are static functions.

extension MailRow {
    public static func make(
        id: Int64, ids: [Int64], account: String, senderName: String, senderEmail: String,
        subject: String, preview: String, receivedAt: Date, seen: Bool, flagged: Bool,
        hasAttachment: Bool, place: Place, code: String? = nil, until: Date? = nil, junkWhy: String? = nil,
        canUnsubscribe: Bool = false, accountID: Int64 = 1, fileName: String? = nil, link: LinkChip? = nil
    ) -> MailRow {
        MailRow(id: id, ids: ids, account: account, senderName: senderName, senderEmail: senderEmail,
                subject: subject, preview: preview, receivedAt: receivedAt, seen: seen, flagged: flagged,
                hasAttachment: hasAttachment, place: place, code: code, until: until, junkWhy: junkWhy,
                canUnsubscribe: canUnsubscribe, accountID: accountID, fileName: fileName, link: link)
    }
}

extension MailLink {
    public static func make(start: Int, end: Int, url: String) -> MailLink {
        MailLink(start: start, end: end, url: url)
    }
}

extension MailFile {
    public static func make(name: String, mimeType: String, size: Int64, id: Int64 = 0) -> MailFile {
        MailFile(name: name, mimeType: mimeType, size: size, id: id)
    }
}

extension Letter {
    public static func make(
        row: MailRow, to: [String], deliveredTo: String?, text: String, links: [MailLink],
        files: [MailFile], needsOriginal: Bool, cc: [String] = [], replyTo: [String] = [],
        reasons: [String] = [], reasonSource: String? = nil
    ) -> Letter {
        Letter(row: row, to: to, deliveredTo: deliveredTo, text: text, links: links, files: files,
               needsOriginal: needsOriginal, cc: cc, replyTo: replyTo, reasons: reasons, reasonSource: reasonSource)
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

extension Board {
    public static func make(dated: [MailRow], undated: [MailRow], counts: Counts, junk: Int) -> Board {
        Board(dated: dated, undated: undated, counts: counts, junk: junk)
    }
}

extension TextMark {
    public static func make(start: Int, end: Int) -> TextMark {
        TextMark(start: start, end: end)
    }
}

extension PageAfter {
    public static func make(receivedAt: Date, id: Int64) -> PageAfter {
        PageAfter(receivedAt: receivedAt, id: id)
    }
}

extension SearchHit {
    public static func make(row: MailRow, hit: String, hitMarks: [TextMark], subjectMarks: [TextMark],
                            senderMarks: [TextMark], link: LinkChip? = nil) -> SearchHit {
        SearchHit(row: row, hit: hit, hitMarks: hitMarks, subjectMarks: subjectMarks, senderMarks: senderMarks,
                  link: link)
    }
}

extension LinkChip {
    public static func make(label: String, url: String) -> LinkChip {
        LinkChip(label: label, url: url)
    }
}

extension FilePage {
    public static func make(files: [FileRow], senders: [SenderCount]) -> FilePage {
        FilePage(files: files, senders: senders)
    }
}

extension SenderCount {
    public static func make(name: String, email: String, count: Int) -> SenderCount {
        SenderCount(name: name, email: email, count: count)
    }
}

extension SearchPage {
    public static func make(hits: [SearchHit], senders: [SenderCount]) -> SearchPage {
        SearchPage(hits: hits, senders: senders)
    }
}

extension FileRow {
    public static func make(file: MailFile, row: MailRow, nameMarks: [TextMark], messageID: String? = nil) -> FileRow {
        FileRow(file: file, row: row, nameMarks: nameMarks, messageID: messageID)
    }
}

extension Draft {
    public static func make(replyTo: Int64?, from: String?, fromIsArrival: Bool, to: [String], subject: String,
                            text: String, files: [URL], account: String? = nil) -> Draft {
        Draft(replyTo: replyTo, from: from, fromIsArrival: fromIsArrival, to: to, subject: subject, text: text,
              files: files, account: account)
    }

    /// A new email: no sender yet, nobody to send it to.
    public static let new = Draft(replyTo: nil, from: nil, fromIsArrival: false, to: [], subject: "", text: "", files: [])
}

extension UnfinishedDraft {
    public static func make(id: Int64, draft: Draft, reason: String?) -> UnfinishedDraft {
        UnfinishedDraft(id: id, draft: draft, reason: reason)
    }
}

extension SavedDraft {
    public static func make(draft: Draft, entry: Int64?) -> SavedDraft {
        SavedDraft(draft: draft, entry: entry)
    }
}

extension SenderAddress {
    public static func make(address: String, account: String, kind: SenderKind, accountID: Int64 = 1) -> SenderAddress {
        SenderAddress(address: address, account: account, kind: kind, accountID: accountID)
    }
}

extension SenderChoices {
    public static func make(addresses: [SenderAddress], domains: [String]) -> SenderChoices {
        SenderChoices(addresses: addresses, domains: domains)
    }
}
