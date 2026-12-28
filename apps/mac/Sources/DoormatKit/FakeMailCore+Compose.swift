import Foundation

// Writing: reply drafts, the From choices, and a delayed outbox that sends
// once its delay is over unless it was cancelled first, never twice.
extension FakeMailCore {
    /// The addresses the invented owner sends from: the accounts, then the
    /// per-site addresses on the owner's domain that mail arrived at.
    public func senders() throws -> SenderChoices {
        state.withLock { s in
            var out = Sample.accounts.enumerated().map { i, a in
                SenderAddress(address: a, account: a, kind: .account, accountID: Int64(i + 1))
            }
            let arrivals = s.messages.values.sorted { Self.newestFirst($0.row, $1.row) }.compactMap(\.deliveredTo)
            for a in arrivals where a.hasSuffix("@\(Sample.domain)") && !out.contains(where: { $0.address == a }) {
                out.append(SenderAddress(address: a, account: Sample.own, kind: .arrival))
            }
            return SenderChoices(addresses: out, domains: [Sample.domain])
        }
    }

    /// From is the address the message was sent to when it is the owner's
    /// (`fromIsArrival`), else the first of its To and Cc that is, else
    /// none; To is its Reply-To, else its sender; one "Re: ".
    public func replyDraft(id: Int64) throws -> Draft {
        try state.withLock { s in
            guard let m = s.messages[id] else { throw FakeError.noSuchMessage(id) }
            let owned = { (a: String) in Sample.accounts.contains(a) || a.hasSuffix("@\(Sample.domain)") }
            let arrival = m.deliveredTo.flatMap { owned($0) ? $0 : nil }
            let from = arrival ?? (m.to + m.cc).first(where: owned)
            let subject = m.row.subject.lowercased().hasPrefix("re:") ? m.row.subject : "Re: \(m.row.subject)"
            return Draft(replyTo: id, from: from, fromIsArrival: arrival != nil,
                         to: m.replyTo.isEmpty ? [m.row.senderEmail] : m.replyTo, subject: subject, text: "", files: [],
                         account: from.flatMap { Self.account(sending: $0, preferring: m.row.account) })
        }
    }

    /// The account that sends `address`: `preferring` when it can (its own
    /// address, or any name at the domain for the domain's account), else
    /// the account with that address, else the domain's account.
    static func account(sending address: String, preferring: String?) -> String? {
        let atDomain = address.hasSuffix("@\(Sample.domain)")
        if let p = preferring, p == address || (atDomain && p == Sample.own) { return p }
        if Sample.accounts.contains(address) { return address }
        return atDomain ? Sample.own : nil
    }

    public func sendingAccount(from: String, preferring: String?) throws -> String? {
        Self.account(sending: from, preferring: preferring)
    }

    /// Failed and taken-back sends whose draft is not discarded, oldest
    /// first.
    public func unfinishedDrafts() throws -> [UnfinishedDraft] {
        noteMainThread("unfinishedDrafts")
        return state.withLock { s in
            s.outbox.keys.sorted().compactMap { id in
                guard let e = s.outbox[id], !e.discarded, case .send(let draft) = e.kind else { return nil }
                switch e.state {
                case .failed(let why): return UnfinishedDraft(id: id, draft: draft, reason: why)
                case .cancelled: return UnfinishedDraft(id: id, draft: draft, reason: nil)
                default: return nil
                }
            }
        }
    }

    public func discardOutgoing(id: Int64) throws -> Bool {
        noteMainThread("discardOutgoing")
        return try state.withLock { s in
            if s.failNextDiscard {
                s.failNextDiscard = false
                throw FakeError.refused
            }
            guard let e = s.outbox[id], case .send = e.kind, !e.discarded else { return false }
            switch e.state {
            case .failed, .cancelled:
                s.outbox[id]?.discarded = true
                return true
            default: return false
            }
        }
    }

    func noteMainThread(_ call: String) {
        if Thread.isMainThread { state.withLock { $0.mainThreadCalls.append(call) } }
    }

    /// Queues the draft; it goes after `delay` (at once for 0). Refused
    /// like the core refuses it: no sender, or nobody to send it to, or a
    /// draft it replaces that is itself on its way. As the core, it picks
    /// the account itself: a reply's receiving account when that sends
    /// From, else the one that does (recorded as the sent draft's
    /// `account`). The entry it replaces is let go, and the saved draft
    /// cleared, at once with it.
    public func send(_ draft: Draft, delay: TimeInterval, replacing: Int64?, clearsSavedDraft: Bool) throws -> Int64 {
        noteMainThread("send")
        guard let from = draft.from, from.contains("@") else { throw FakeError.invalid("Choose who this is from first.") }
        guard !draft.to.isEmpty, draft.to.allSatisfy({ $0.contains("@") }) else { throw FakeError.invalid("Add who it is to.") }
        var sending = draft
        try state.withLock { s in
            if s.refuseNextSend {
                s.refuseNextSend = false
                throw FakeError.refused
            }
            if let old = replacing, let e = s.outbox[old] {
                switch e.state {
                case .failed?, .cancelled?: s.outbox[old]?.discarded = true
                default: throw FakeError.invalid("This draft is already on its way; it was not sent again.")
                }
            }
            if clearsSavedDraft { s.saved = nil }
            let receiving = draft.replyTo.flatMap { s.messages[$0]?.row.account }
            sending.account = Self.account(sending: from, preferring: receiving)
        }
        return queueOutgoing(.send(sending), delay: delay)
    }

    public func saveDraft(_ saved: SavedDraft?) throws {
        state.withLock { $0.saved = saved }
    }

    public func savedDraft() throws -> SavedDraft? {
        state.withLock { $0.saved }
    }

    /// An unsubscribe taken back puts its message back in Junk, as the
    /// core does in the same transaction.
    public func cancelOutgoing(id: Int64) throws -> Bool {
        state.withLock { s in
            guard let entry = s.outbox[id], entry.state == nil else { return false }
            s.outbox[id]?.state = .cancelled
            if case .unsubscribe(let m) = entry.kind, s.messages[m]?.row.place == .trash { s.messages[m]?.row.place = .junk }
            return true
        }
    }

    func queueOutgoing(_ kind: Outgoing.Kind, delay: TimeInterval) -> Int64 {
        let (id, failed) = state.withLock { s in
            defer { s.nextOutboxID += 1 }
            let id = s.nextOutboxID
            let failed = s.failOnQueue.removeValue(forKey: id)
            s.outbox[id] = Outgoing(kind: kind, due: Date().addingTimeInterval(max(0, delay)),
                                    state: failed.map { .failed($0) })
            return (id, failed != nil)
        }
        if failed { return id }
        queue.asyncAfter(deadline: .now() + max(0, delay)) { [weak self] in self?.deliverOutgoing(id) }
        return id
    }

    /// Sends one entry if it is still waiting.
    private func deliverOutgoing(_ id: Int64) {
        let onOutgoing: (@Sendable (Int64, OutgoingState) -> Void)? = state.withLock { s in
            guard let entry = s.outbox[id], entry.state == nil else { return nil }
            s.outbox[id]?.state = .sent
            switch entry.kind {
            case .send(let draft): s.sent.append(draft)
            case .unsubscribe(let message): s.unsubscribed.append(message)
            }
            return s.onOutgoing ?? { _, _ in }
        }
        onOutgoing?(id, .sent)
    }

    // MARK: For tests

    /// Sends every waiting entry now, as if its delay were over, and waits
    /// for the callbacks.
    func releaseOutgoing() {
        let waiting = state.withLock { s in s.outbox.filter { $0.value.state == nil }.keys.sorted() }
        queue.sync { for id in waiting { deliverOutgoing(id) } }
    }

    /// Drafts sent so far, in order.
    var sentDrafts: [Draft] { state.withLock { $0.sent } }

    /// How an outbox entry stands: nil while it waits.
    func outgoingState(_ id: Int64) -> OutgoingState? { state.withLock { $0.outbox[id]?.state } }

    /// A waiting send fails for good, as the core would report it; an
    /// unsubscribe's message goes back to Junk with it, as in the core.
    func failOutgoing(_ id: Int64, _ why: String) {
        let onOutgoing = state.withLock { s -> (@Sendable (Int64, OutgoingState) -> Void)? in
            guard let entry = s.outbox[id], entry.state == nil else { return nil }
            s.outbox[id]?.state = .failed(why)
            if case .unsubscribe(let m) = entry.kind, s.messages[m]?.row.place == .trash { s.messages[m]?.row.place = .junk }
            return s.onOutgoing
        }
        onOutgoing?(id, .failed(why))
    }

    /// The draft the window saved.
    var saved: SavedDraft? { state.withLock { $0.saved } }

    /// The next `discardOutgoing` fails.
    func failNextDiscard() { state.withLock { $0.failNextDiscard = true } }

    /// Entry `id` fails as soon as it is queued; the test reports it.
    func failOutgoingWhenQueued(_ id: Int64, _ why: String) { state.withLock { $0.failOnQueue[id] = why } }

    /// The next `send` is refused by the store.
    func refuseNextSend() { state.withLock { $0.refuseNextSend = true } }

    /// Whether the draft of outbox entry `id` was discarded.
    func isDiscarded(_ id: Int64) -> Bool { state.withLock { $0.outbox[id]?.discarded ?? false } }

    /// Calls that read files or write the outbox made on the main thread.
    var mainThreadCalls: [String] { state.withLock { $0.mainThreadCalls } }
}
