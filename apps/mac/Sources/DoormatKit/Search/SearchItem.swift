import Foundation

/// Text with the spans a search matched, as UTF-16 offsets (what AppKit's
/// attributed strings count in), worked out on the worker so a keystroke's
/// answer costs the main thread only its assignment.
public struct MarkedText: Equatable, Sendable {
    public var text: String
    public var marks: [Range<Int>]

    public init(_ text: String, marks: [Range<Int>] = []) {
        self.text = text
        self.marks = marks
    }

    /// The core's UTF-8 byte ranges as UTF-16 ranges of `text`. A range that
    /// is out of bounds or not on a character boundary is left out rather
    /// than guessed at.
    public init(_ text: String, bytes: [TextMark]) {
        self.text = text
        guard !bytes.isEmpty else {
            marks = []
            return
        }
        let utf8 = text.utf8
        var out: [Range<Int>] = []
        out.reserveCapacity(bytes.count)
        for mark in bytes where mark.start >= 0 && mark.start < mark.end && mark.end <= utf8.count {
            let lo = utf8.index(utf8.startIndex, offsetBy: mark.start)
            let hi = utf8.index(utf8.startIndex, offsetBy: mark.end)
            guard let start = lo.samePosition(in: text.utf16), let end = hi.samePosition(in: text.utf16) else { continue }
            let a = text.utf16.distance(from: text.utf16.startIndex, to: start)
            let b = text.utf16.distance(from: text.utf16.startIndex, to: end)
            if a < b { out.append(a..<b) }
        }
        marks = out
    }
}

/// One line of the results: a message (Found) or a file (Files), ready to
/// draw.
public struct SearchItem: Identifiable, Equatable, Sendable {
    /// The message's id, or the file's in Files mode.
    public var id: Int64
    /// The message (for a file, the message it came with).
    public var row: MailRow
    /// The file, in Files mode.
    public var file: MailFile?
    /// The `Message-ID` of the file's mail.
    public var messageID: String?
    /// The sender's name, marked.
    public var sender: MarkedText
    public var subject: MarkedText
    /// Messages: the first line with a match. Files: empty.
    public var hit: MarkedText
    /// Files: the file's name, marked.
    public var fileName: MarkedText?
    /// "On the mat", "On the board", "Put away", "Junk", "Erased".
    public var place: String
    /// Messages: the one useful link, as a chip ("Track parcel ↗").
    public var link: LinkChip?

    public var isFile: Bool { file != nil }

    public init(hit: SearchHit) {
        id = hit.row.id
        row = hit.row
        file = nil
        sender = MarkedText(hit.row.senderName, bytes: hit.senderMarks)
        subject = MarkedText(hit.row.subject, bytes: hit.subjectMarks)
        self.hit = MarkedText(hit.hit, bytes: hit.hitMarks)
        fileName = nil
        place = Self.place(of: hit.row)
        link = hit.link
    }

    public init(file: FileRow) {
        id = file.file.id
        row = file.row
        self.file = file.file
        messageID = file.messageID
        sender = MarkedText(file.row.senderName)
        subject = MarkedText(file.row.subject)
        hit = MarkedText("")
        fileName = MarkedText(file.file.name, bytes: file.nameMarks)
        place = Self.place(of: file.row)
        link = nil
    }

    /// Where a message is, as the result's tag says it.
    public static func place(of row: MailRow) -> String {
        switch row.place {
        case .inbox: "On the mat"
        case .junk: "Junk"
        case .trash: "Erased"
        case .archive, .sent, .other: row.flagged ? "On the board" : "Put away"
        }
    }

    /// Where the next page starts.
    var after: PageAfter { PageAfter(receivedAt: row.receivedAt, id: id) }
}
