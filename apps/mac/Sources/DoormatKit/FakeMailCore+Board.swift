import Foundation

// The board and every junk message, for the board's model and tests.
extension FakeMailCore {
    public func junk(limit: Int) throws -> [MailRow] {
        try state.withLock { s in
            if s.failReads { throw FakeError.unreadable }
            let all = s.messages.values.map(\.row).filter { $0.place == .junk }.sorted(by: Self.newestFirst)
            return Array(all.prefix(limit))
        }
    }

    /// Pins are flagged mail out of the inbox (not junk, not erased); dated
    /// ones (an `until` still to come) soonest first, then the others
    /// newest first, as the core reads them.
    public func board(limit: Int) throws -> Board {
        try state.withLock { s in
            if s.failReads { throw FakeError.unreadable }
            let pins = s.messages.values.map(\.row).filter {
                $0.flagged && $0.place != .inbox && $0.place != .junk && $0.place != .trash
            }
            let today = Date()
            let dated = pins.filter { ($0.until.map { $0.addingTimeInterval(86_400) > today }) == true }
                .sorted { a, b in a.until! != b.until! ? a.until! < b.until! : Self.newestFirst(a, b) }
            let undated = pins.filter { !dated.contains($0) }.sorted(by: Self.newestFirst)
            let junk = s.messages.values.filter { $0.row.place == .junk }.count
            return Board(dated: Array(dated.prefix(limit)), undated: Array(undated.prefix(limit)),
                         counts: Self.count(s), junk: junk)
        }
    }
}
