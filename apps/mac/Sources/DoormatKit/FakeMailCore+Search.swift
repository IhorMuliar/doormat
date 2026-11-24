import Foundation

// Search and Files mode, matched the way the core matches: every typed
// word must match the start of a word, case and Latin diacritics ignored;
// erased mail left out; newest first.
extension FakeMailCore {
    public func search(_ query: String, sender: String?, after: PageAfter?, limit: Int) throws -> SearchPage {
        try state.withLock { s in
            if s.failReads { throw FakeError.unreadable }
            let words = TextMatch.words(query)
            guard !words.isEmpty else { return SearchPage(hits: [], senders: []) }
            let matches = s.messages.values
                .filter { $0.row.place != .trash && TextMatch.all(words, in: Self.haystack($0)) }
                .sorted { Self.newestFirst($0.row, $1.row) }
            var senders: [SenderCount] = []
            if after == nil {
                var byEmail: [String: SenderCount] = [:]
                var order: [String] = []
                for m in matches {
                    let key = m.row.senderEmail.lowercased()
                    if byEmail[key] == nil {
                        order.append(key)
                        byEmail[key] = SenderCount(name: m.row.senderName, email: m.row.senderEmail, count: 0)
                    }
                    byEmail[key]?.count += 1
                }
                senders = order.compactMap { byEmail[$0] }.enumerated()
                    .sorted { $0.element.count != $1.element.count ? $0.element.count > $1.element.count : $0.offset < $1.offset }
                    .prefix(4).map(\.element)
            }
            let page = matches
                .filter { m in sender.map { m.row.senderEmail.caseInsensitiveCompare($0) == .orderedSame } ?? true }
                .filter { Self.isAfter($0.row, after) }
                .prefix(limit)
                .map { m in
                    let line = Self.hitLine(m.text, words)
                    return SearchHit(row: m.row, hit: line.text, hitMarks: line.marks,
                                     subjectMarks: TextMatch.marks(words, in: m.row.subject),
                                     senderMarks: TextMatch.marks(words, in: m.row.senderName))
                }
            return SearchPage(hits: Array(page), senders: senders)
        }
    }

    /// Files whose name, sender or subject match; every file for an empty
    /// query. Inline images are not files here either.
    public func searchFiles(_ query: String, after: PageAfter?, limit: Int) throws -> [FileRow] {
        try state.withLock { s in
            if s.failReads { throw FakeError.unreadable }
            let words = TextMatch.words(query)
            var rows: [FileRow] = []
            for m in s.messages.values where m.row.place != .trash {
                for f in m.files {
                    let hay = [f.name, m.row.senderName, m.row.senderEmail, m.row.subject].joined(separator: "\n")
                    guard words.isEmpty || TextMatch.all(words, in: hay) else { continue }
                    rows.append(FileRow(file: f, row: m.row, nameMarks: TextMatch.marks(words, in: f.name)))
                }
            }
            return Array(rows
                .sorted { a, b in a.row.receivedAt != b.row.receivedAt ? a.row.receivedAt > b.row.receivedAt : a.file.id > b.file.id }
                .filter { r in after.map { r.row.receivedAt < $0.receivedAt || (r.row.receivedAt == $0.receivedAt && r.file.id < $0.id) } ?? true }
                .prefix(limit))
        }
    }

    /// What a message is found by: subject, sender, recipients, text, file names.
    static func haystack(_ m: Message) -> String {
        ([m.row.subject, m.row.senderName, m.row.senderEmail, m.deliveredTo ?? "", m.text]
            + m.to + m.cc + m.files.map(\.name)).joined(separator: "\n")
    }

    static func isAfter(_ row: MailRow, _ after: PageAfter?) -> Bool {
        guard let after else { return true }
        return row.receivedAt < after.receivedAt || (row.receivedAt == after.receivedAt && row.id < after.id)
    }

    /// The first non-empty line with a match, marked; else the first line.
    static func hitLine(_ text: String, _ words: [String]) -> (text: String, marks: [TextMark]) {
        let lines = text.split(separator: "\n").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
        for line in lines {
            let marks = TextMatch.marks(words, in: line)
            if !marks.isEmpty { return (line, marks) }
        }
        return (lines.first ?? "", [])
    }
}

/// Start-of-word matching with the core's folding, for the fake.
enum TextMatch {
    /// The typed words, lowercased and folded.
    static func words(_ query: String) -> [String] {
        query.split(whereSeparator: { $0.isWhitespace }).map { String(fold($0)) }.filter { word in
            word.contains { $0.isLetter || $0.isNumber }
        }
    }

    static func all(_ words: [String], in text: String) -> Bool {
        words.allSatisfy { !ranges(of: $0, in: text).isEmpty }
    }

    /// Every match of every word, as UTF-8 byte ranges, in order, merged.
    static func marks(_ words: [String], in text: String) -> [TextMark] {
        let found = words.flatMap { ranges(of: $0, in: text) }.sorted { $0.start < $1.start }
        var out: [TextMark] = []
        for m in found {
            if let last = out.last, m.start <= last.end {
                out[out.count - 1].end = max(last.end, m.end)
            } else {
                out.append(m)
            }
        }
        return out
    }

    /// Where `word` (already folded) starts a word of `text`.
    private static func ranges(of word: String, in text: String) -> [TextMark] {
        let chars = Array(text)
        let target = Array(word)
        guard !target.isEmpty, chars.count >= target.count else { return [] }
        var offsets: [Int] = []
        var at = 0
        for c in chars {
            offsets.append(at)
            at += String(c).utf8.count
        }
        offsets.append(at)
        var out: [TextMark] = []
        for i in 0...(chars.count - target.count) {
            if i > 0, chars[i - 1].isLetter || chars[i - 1].isNumber, chars[i - 1] != "\u{02BC}" { continue }
            var ok = true
            for k in 0..<target.count where fold(chars[i + k]) != target[k] {
                ok = false
                break
            }
            if ok { out.append(TextMark(start: offsets[i], end: offsets[i + target.count])) }
        }
        return out
    }

    /// Lowercase, Latin diacritics dropped (`é` is `e`); other scripts kept
    /// as they are (`й` stays `й`).
    static func fold(_ c: Character) -> Character {
        let lower = Character(String(c).lowercased().first.map(String.init) ?? String(c))
        let base = String(lower).decomposedStringWithCanonicalMapping.unicodeScalars.first
        if let base, base.isASCII, Character(base).isLetter { return Character(base) }
        return lower
    }

    static func fold<S: StringProtocol>(_ s: S) -> String {
        String(s.map { fold($0) })
    }
}
