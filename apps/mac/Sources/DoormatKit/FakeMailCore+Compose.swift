import Foundation

// Writing: reply drafts, the From choices, and a delayed outbox that sends
// once its delay is over unless it was cancelled first, never twice.
extension FakeMailCore {
    /// The addresses the invented owner sends from: the accounts, then the
    /// per-site addresses on the owner's domain that mail arrived at.
    public func senders() throws -> SenderChoices {
        state.withLock { s in
            var out = Sample.accounts.map { SenderAddress(address: $0, account: $0, kind: .account) }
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
                         to: m.replyTo.isEmpty ? [m.row.senderEmail] : m.replyTo, subject: subject, text: "", files: [])
        }
    }

    /// Queues the draft; it goes after `delay` (at once for 0). Refused
    /// like the core refuses it: no sender, or nobody to send it to.
    public func send(_ draft: Draft, delay: TimeInterval) throws -> Int64 {
        guard let from = draft.from, from.contains("@") else { throw FakeError.invalid("Choose who this is from first.") }
        guard !draft.to.isEmpty, draft.to.allSatisfy({ $0.contains("@") }) else { throw FakeError.invalid("Add who it is to.") }
        return queueOutgoing(.send(draft), delay: delay)
    }

    public func cancelOutgoing(id: Int64) throws -> Bool {
        state.withLock { s in
            guard let entry = s.outbox[id], entry.state == nil else { return false }
            s.outbox[id]?.state = .cancelled
            return true
        }
    }

    func queueOutgoing(_ kind: Outgoing.Kind, delay: TimeInterval) -> Int64 {
        let id = state.withLock { s in
            defer { s.nextOutboxID += 1 }
            s.outbox[s.nextOutboxID] = Outgoing(kind: kind, due: Date().addingTimeInterval(max(0, delay)), state: nil)
            return s.nextOutboxID
        }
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
}
