import Foundation

// Unsubscribing: only junk with a trustworthy unsubscribe; the message is
// erased at once and the unsubscribe goes after the delay, unless
// cancelled (taking it back is `cancelOutgoing` and then `apply(.junk)`).
extension FakeMailCore {
    public func unsubscribe(id: Int64, delay: TimeInterval) throws -> Int64 {
        noteMainThread("unsubscribe")
        try state.withLock { s in
            if s.refuseNext {
                s.refuseNext = false
                throw FakeError.refused
            }
            guard let m = s.messages[id] else { throw FakeError.noSuchMessage(id) }
            guard m.row.place == .junk, m.row.canUnsubscribe else {
                throw FakeError.invalid("No trustworthy unsubscribe for this sender.")
            }
            s.messages[id]?.row.place = .trash
        }
        return queueOutgoing(.unsubscribe(id), delay: delay)
    }

    /// Junk unsubscribed from so far (message ids), in order.
    var unsubscribed: [Int64] { state.withLock { $0.unsubscribed } }
}
