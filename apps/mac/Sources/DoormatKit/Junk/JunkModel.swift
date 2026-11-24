import Foundation
import Observation
import Synchronization

/// The junk list's unsubscribe (U) and its take-back. The reasons are
/// drawn by the list's cells from `MailRow.junkWhy` and `Letter.reasons`
/// (worded by `JunkText`). See `docs/knowledge/decisions/junk-and-unsubscribe.md`.
///
/// U, as the prototype has it: junk whose sender has no trustworthy
/// one-click unsubscribe only gets a toast saying why it is not offered.
/// Otherwise the message leaves the list at once and the core erases it and
/// queues the request for after `delay`; Z within that time cancels the
/// request, and the core puts the message back in Junk in the same
/// transaction. If the request has already gone, Z still puts the message
/// back and says so. A request that fails later, or is cancelled, is put
/// back in Junk by the core itself, in the transaction that ends it, so it
/// never stays in Trash for want of a window (one quit meanwhile); this
/// model only reads the list again and says why, when it is there to.
@MainActor
@Observable
public final class JunkModel {
    /// How long the request waits in the core's outbox, so Z can stop it.
    public static let delay: TimeInterval = 10

    @ObservationIgnored public let core: any MailCore
    @ObservationIgnored public let worker: any CoreWorker
    @ObservationIgnored public let list: CatchUpModel
    @ObservationIgnored public weak var panel: PanelModel?

    /// The unsubscribes this part queued, by outbox id, until the core
    /// says how they ended. Other ids (a sent reply) are not ours.
    @ObservationIgnored private var queued: [Int64: Request] = [:]

    public init(core: any MailCore, worker: any CoreWorker, list: CatchUpModel) {
        self.core = core
        self.worker = worker
        self.list = list
        list.feed.onOutgoing { [weak self] id, state in self?.ended(id, state) }
    }

    /// How many unsubscribes are waiting for their outcome (for tests).
    public var waiting: Int { queued.count }

    /// U on a junk row. False when there was nothing to do.
    public func unsubscribe(_ row: MailRow) -> Bool {
        let row = list.row(id: row.id) ?? row
        guard row.place == .junk else { return false }
        guard row.canUnsubscribe else {
            list.say(JunkText.noTrustworthyUnsubscribe, canTakeBack: false)
            return true
        }
        // It erases the selected row: held like ⌫ after a sync moved the
        // selection, so it is never done blind.
        if list.selectedID == row.id, list.destructiveKeysHeld { return false }

        let shown = list.takeOff(row.id) ?? row
        let request = Request(row: shown)
        let outcome = ActionOutcome()
        let entry = list.takeBack.push(outcome: outcome) { [weak self] entry in
            self?.takeBack(request, entry) ?? false
        }
        request.entry = entry
        let core = self.core
        let id = row.id
        let delay = Self.delay
        let progress = request.progress
        worker.submit({ () -> Result<Int64, any Error> in
            do {
                let outboxID = try core.unsubscribe(id: id, delay: delay)
                progress.outboxID = outboxID
                outcome.record(true)
                return .success(outboxID)
            } catch {
                outcome.record(false)
                return .failure(error)
            }
        }) { [weak self] result in
            guard let self else { return }
            switch result {
            case .success(let outboxID):
                self.queued[outboxID] = request
                self.list.takeBack.trim()
                // Ended before this answer came back: heard now.
                if let state = self.list.feed.ended(outboxID) { self.ended(outboxID, state) }
            case .failure(let error):
                self.list.takeBack.remove(entry)
                self.list.say("Not done: \(CatchUpModel.describe(error))", canTakeBack: false)
                self.list.reload()
            }
        }
        list.say(JunkText.unsubscribed(from: shown.senderName), canTakeBack: true)
        list.finishSingleLetter()
        return true
    }

    // MARK: Private

    /// One queued unsubscribe: the row as it was listed, and what the
    /// worker has learnt about it (shared with the jobs queued behind it).
    private final class Request {
        let row: MailRow
        let progress = Progress()
        weak var entry: TakeBack.Entry?
        /// Back in Junk already (taken back, or failed): nothing to move.
        var backInJunk = false

        init(row: MailRow) { self.row = row }
    }

    /// Written and read on the worker, in job order.
    private final class Progress: Sendable {
        struct State: Sendable {
            var outboxID: Int64?
            /// What cancelling the request answered, once asked: a retried
            /// take-back must not ask again.
            var cancelled: Bool?
        }

        private let state = Mutex(State())

        var outboxID: Int64? {
            get { state.withLock { $0.outboxID } }
            set { state.withLock { $0.outboxID = newValue } }
        }

        var cancelled: Bool? {
            get { state.withLock { $0.cancelled } }
            set { state.withLock { $0.cancelled = newValue } }
        }
    }

    private enum Undone: Sendable { case cancelled, alreadySent, skipped, failed(String) }

    /// Z: the row back at once, then (only if the unsubscribe went through)
    /// the request cancelled and the message moved back to Junk.
    private func takeBack(_ request: Request, _ entry: TakeBack.Entry) -> Bool {
        request.backInJunk = true
        list.putBack(request.row)
        list.say("Taken back.", canTakeBack: false)
        let core = self.core
        let progress = request.progress
        let ids = request.row.ids
        let outcome = entry.outcome
        worker.submit({ () -> Undone in
            guard outcome.succeeded == true, let outboxID = progress.outboxID else { return .skipped }
            do {
                var cancelled = progress.cancelled
                if cancelled == nil {
                    let answer = try core.cancelOutgoing(id: outboxID)
                    progress.cancelled = answer
                    cancelled = answer
                }
                // Cancelled, the core put it back in Junk itself; gone
                // already, it is moved back here.
                if cancelled == true { return .cancelled }
                try core.apply(.junk, to: ids)
                return .alreadySent
            } catch {
                return .failed(CatchUpModel.describe(error))
            }
        }) { [weak self] undone in
            guard let self else { return }
            switch undone {
            case .cancelled:
                // It will never go: no outcome to wait for.
                if let outboxID = request.progress.outboxID { self.queued[outboxID] = nil }
            case .skipped:
                break
            case .alreadySent:
                self.list.say(JunkText.alreadySent, canTakeBack: false)
            case .failed(let why):
                request.backInJunk = false
                self.list.takeBack.restore(entry)
                self.list.say("Not taken back: \(why)", canTakeBack: false)
                self.list.reload()
            }
        }
        return true
    }

    /// The core says how a queued request ended. Only ours count. A failed
    /// one is back in Junk already (the core moved it with the failure):
    /// the list is read, and the toast says why.
    private func ended(_ id: Int64, _ state: OutgoingState) {
        guard let request = queued.removeValue(forKey: id) else { return }
        guard case .failed(let why) = state else { return }
        if !request.backInJunk {
            request.backInJunk = true
            // Nothing left to take back.
            if let entry = request.entry { list.takeBack.remove(entry) }
            // Read, not put back by hand: a reload keeps the selection
            // where the owner left it, ten seconds or more ago.
            list.reload()
        }
        list.say(JunkText.failed(why), canTakeBack: false)
    }
}
