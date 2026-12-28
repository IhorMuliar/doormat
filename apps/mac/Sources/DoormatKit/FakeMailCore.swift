import Foundation
import Synchronization

/// An in-memory `MailCore` with invented mail, so the window runs, is tested
/// and is measured without the Rust core or any real mailbox. It behaves like
/// the core where the window can tell: the same list order, all-or-nothing
/// actions that return at once, callbacks on a background thread.
///
/// Options (set by the app from the environment):
/// - `arrivalEvery`: new mail arrives on that interval, reported like the
///   core does after a pass: `onChange`, then `onArrival` with the new rows
///   (so banners and reload-keeps-selection can be seen on screen). Off by
///   default, so the idle app does no work at all.
/// - `arrivalBatch`: how many letters each arrival brings (1 by default; a
///   number above `BannerRules.batchThreshold` shows the summary banner).
/// - `syncError`: reported as the sync problem from the start, e.g. "offline".
///
/// The board, search, files, writing and unsubscribing are in the
/// `FakeMailCore+…` files beside this one, one per part of the window.
public final class FakeMailCore: MailCore {
    /// One stored message and its letter.
    struct Message: Sendable {
        var row: MailRow
        var to: [String]
        var deliveredTo: String?
        var text: String
        var links: [MailLink]
        var files: [MailFile]
        var needsOriginal: Bool
        var cc: [String] = []
        var replyTo: [String] = []
        var reasons: [String] = []
        var reasonSource: String?
    }

    public enum FakeError: Error, LocalizedError, Equatable {
        case noSuchMessage(Int64)
        case refused
        case unreadable
        /// What the real core says as `MailError.Invalid`: a sentence.
        case invalid(String)
        public var errorDescription: String? {
            switch self {
            case .noSuchMessage(let id): "No message \(id)"
            case .refused: "The store refused the change."
            case .unreadable: "The store could not be read."
            case .invalid(let why): why
            }
        }
    }

    /// One queued send or unsubscribe.
    struct Outgoing: Sendable {
        enum Kind: Sendable, Equatable { case send(Draft), unsubscribe(Int64) }
        var kind: Kind
        var due: Date
        var state: OutgoingState?
        /// The window has the draft of this failed or taken-back send back.
        var discarded = false
    }

    struct State: Sendable {
        var messages: [Int64: Message] = [:]
        var refuseNext = false
        var failReads = false
        var applied: [MailAction] = []
        var snapshots = 0
        var nextID: Int64 = 1
        var arrivals = 0
        var syncRequests = 0
        /// Arrived and not acknowledged: delivered again with every arrival.
        var unacknowledged: [Int64] = []
        var acknowledged: [Int64] = []
        var onChange: (@Sendable () -> Void)?
        var onState: (@Sendable (SyncState) -> Void)?
        var onArrival: (@Sendable ([MailRow]) -> Void)?
        var onFile: (@Sendable (Int64, FileOutcome) -> Void)?
        var onOutgoing: (@Sendable (Int64, OutgoingState) -> Void)?
        var timer: DispatchSourceTimer?
        /// The outbox, by id.
        var outbox: [Int64: Outgoing] = [:]
        var nextOutboxID: Int64 = 1
        /// Drafts sent, in order.
        var sent: [Draft] = []
        /// The window's saved draft.
        var saved: SavedDraft?
        /// The next `discardOutgoing` fails.
        var failNextDiscard = false
        /// The next `send` fails after its queue would have been written
        /// (the store refused it).
        var refuseNextSend = false
        /// Entries that fail as soon as they are queued (no callback: the
        /// test reports it), by id.
        var failOnQueue: [Int64: String] = [:]
        /// Junk unsubscribed from (the message id), in order.
        var unsubscribed: [Int64] = []
        /// Downloaded files, by attachment id.
        var cached: [Int64: URL] = [:]
        var fetches: [Int64] = []
        /// Calls that read files or write the outbox made on the main
        /// thread (there must be none).
        var mainThreadCalls: [String] = []
    }

    let state = Mutex(State())
    let queue = DispatchQueue(label: "doormat.fake-core")
    private let arrivalEvery: Duration?
    private let arrivalBatch: Int
    private let syncError: String?
    let store: String

    /// - Parameter sample: which invented mail to start with.
    public init(sample: Sample = .standard, now: Date = Date(), arrivalEvery: Duration? = nil, arrivalBatch: Int = 1,
                syncError: String? = nil, storeID: String = "fake-store") {
        self.store = storeID
        self.arrivalEvery = arrivalEvery
        self.arrivalBatch = max(1, arrivalBatch)
        self.syncError = syncError
        let messages = sample.messages(now: now)
        state.withLock { s in
            for m in messages { s.messages[m.row.id] = m }
            s.nextID = (messages.map(\.row.id).max() ?? 0) + 1
        }
    }

    // MARK: MailCore

    public func catchUp(limit: Int) throws -> [MailRow] {
        try catchUpSnapshot(limit: limit).rows
    }

    public func catchUpSnapshot(limit: Int) throws -> CatchUp {
        // One lock for both, as the core reads both in one transaction.
        try state.withLock { s in
            if s.failReads { throw FakeError.unreadable }
            s.snapshots += 1
            var rows = Self.list(s, limit: limit)
            // As the core: the link only on the mat's rows, and not beside a code.
            for i in rows.indices where rows[i].place == .inbox && rows[i].code == nil {
                rows[i].link = s.messages[rows[i].id].flatMap(Self.usefulLink)
            }
            return CatchUp(rows: rows, counts: Self.count(s))
        }
    }

    public func counts() throws -> Counts {
        state.withLock { Self.count($0) }
    }

    private static func list(_ s: State, limit: Int) -> [MailRow] {
        let all = s.messages.values.map(\.row)
        let inbox = all.filter { $0.place == .inbox }.sorted(by: newestFirst)
        let junk = all.filter { $0.place == .junk && !$0.seen }.sorted(by: newestFirst)
        return Array(inbox.prefix(limit)) + Array(junk.prefix(limit))
    }

    static func count(_ s: State) -> Counts {
        var c = Counts(inbox: 0, junkUnseen: 0)
        for m in s.messages.values {
            if m.row.place == .inbox { c.inbox += 1 }
            if m.row.place == .junk && !m.row.seen { c.junkUnseen += 1 }
        }
        return c
    }

    public func letter(id: Int64) throws -> Letter {
        try state.withLock { s in
            guard let m = s.messages[id] else { throw FakeError.noSuchMessage(id) }
            return Letter(row: m.row, to: m.to, deliveredTo: m.deliveredTo, text: m.text,
                          links: m.links, files: m.files, needsOriginal: m.needsOriginal, cc: m.cc,
                          replyTo: m.replyTo, reasons: m.reasons, reasonSource: m.reasonSource)
        }
    }

    /// Makes two messages copies of one mail (tests).
    func makeCopies(_ a: Int64, _ b: Int64) {
        state.withLock { s in
            for id in [a, b] { s.messages[id]?.row.copyKey = "copy-\(min(a, b))" }
        }
    }

    public func row(id: Int64) throws -> MailRow? {
        try state.withLock { s in
            if s.failReads { throw FakeError.unreadable }
            return s.messages[id]?.row
        }
    }

    public func putAwayIfWaiting(id: Int64) throws -> MailRow? {
        try state.withLock { s in
            if s.refuseNext {
                s.refuseNext = false
                throw FakeError.refused
            }
            guard let row = s.messages[id]?.row, row.place == .inbox else { return nil }
            s.messages[id]?.row.place = .archive
            s.applied.append(.putAway)
            return row
        }
    }

    public func acknowledgeArrivals(ids: [Int64]) {
        state.withLock { s in
            s.acknowledged += ids
            s.unacknowledged.removeAll { ids.contains($0) }
        }
    }

    public func storeID() -> String { store }

    public func apply(_ action: MailAction, to ids: [Int64]) throws {
        try state.withLock { s in
            if s.refuseNext {
                s.refuseNext = false
                throw FakeError.refused
            }
            if let missing = ids.first(where: { s.messages[$0] == nil }) {
                throw FakeError.noSuchMessage(missing)
            }
            for id in ids {
                switch action {
                case .putAway: s.messages[id]?.row.place = .archive
                case .erase: s.messages[id]?.row.place = .trash
                case .restore: s.messages[id]?.row.place = .inbox
                case .junk: s.messages[id]?.row.place = .junk
                case .setSeen(let seen): s.messages[id]?.row.seen = seen
                case .setFlagged(let flagged): s.messages[id]?.row.flagged = flagged
                case .pin:
                    s.messages[id]?.row.flagged = true
                    s.messages[id]?.row.place = .archive
                case .takeDown:
                    s.messages[id]?.row.flagged = false
                    s.messages[id]?.row.place = .archive
                }
            }
            s.applied.append(action)
        }
    }

    public func start(onChange: @escaping @Sendable () -> Void, onState: @escaping @Sendable (SyncState) -> Void,
                      onArrival: @escaping @Sendable ([MailRow]) -> Void, onFile: @escaping @Sendable (Int64, FileOutcome) -> Void,
                      onOutgoing: @escaping @Sendable (Int64, OutgoingState) -> Void) {
        let timer: DispatchSourceTimer? = arrivalEvery.map { every in
            let t = DispatchSource.makeTimerSource(queue: queue)
            let seconds = Double(every.components.seconds) + Double(every.components.attoseconds) / 1e18
            t.schedule(deadline: .now() + seconds, repeating: seconds, leeway: .milliseconds(100))
            t.setEventHandler { [weak self] in self?.arrive() }
            return t
        }
        state.withLock { s in
            s.onChange = onChange
            s.onState = onState
            s.onArrival = onArrival
            s.onFile = onFile
            s.onOutgoing = onOutgoing
            s.timer = timer
        }
        timer?.resume()
        let error = syncError
        queue.async {
            onState(SyncState(busy: false, lastSuccess: error == nil ? Date() : nil, error: error))
        }
    }

    /// A sync pass: reports busy, brings the next invented mail, reports
    /// done. Lets "Check for Mail Now" show an arrival with the fake.
    public func syncNow() {
        state.withLock { $0.syncRequests += 1 }
        queue.async { [weak self] in
            guard let self else { return }
            let onState = self.state.withLock { $0.onState }
            onState?(SyncState(busy: true, lastSuccess: nil, error: self.syncError))
            self.arrive()
            onState?(SyncState(busy: false, lastSuccess: Date(), error: self.syncError))
        }
    }

    public func stop() {
        let timer = state.withLock { s in
            s.onChange = nil
            s.onState = nil
            s.onArrival = nil
            s.onFile = nil
            s.onOutgoing = nil
            defer { s.timer = nil }
            return s.timer
        }
        timer?.cancel()
    }

    // MARK: For tests and the simulated sync

    /// The next `apply` fails, as a store that cannot be written would.
    var refuseNext: Bool {
        get { state.withLock { $0.refuseNext } }
        set { state.withLock { $0.refuseNext = newValue } }
    }

    /// Every action applied so far, in order (refused ones left out).
    var applied: [MailAction] { state.withLock { $0.applied } }

    /// Waits until the fake's own queue has run everything sent to it (the
    /// first state `start` reports there), so a test starts from rest.
    func settle() { queue.sync {} }

    /// Every id acknowledged so far, in order.
    var acknowledged: [Int64] { state.withLock { $0.acknowledged } }

    /// How many passes were asked for with `syncNow`.
    var syncRequests: Int { state.withLock { $0.syncRequests } }

    /// How many list snapshots have been read.
    var snapshots: Int { state.withLock { $0.snapshots } }

    /// Changes a message's text, as a reconvert would.
    func rewrite(_ id: Int64, text: String) {
        state.withLock { $0.messages[id]?.text = text }
    }

    /// `catchUp` fails while set.
    var failReads: Bool {
        get { state.withLock { $0.failReads } }
        set { state.withLock { $0.failReads = newValue } }
    }

    /// Where a message is and whether it is seen, or nil when it is gone.
    func snapshot(of id: Int64) -> (place: Place, seen: Bool)? {
        state.withLock { s in s.messages[id].map { ($0.row.place, $0.row.seen) } }
    }

    /// Adds a message as a sync would, without calling `onChange`.
    @discardableResult
    func deliver(_ template: Sample.Template, receivedAt: Date) -> Int64 {
        state.withLock { s in
            let id = s.nextID
            s.nextID += 1
            s.messages[id] = template.message(id: id, receivedAt: receivedAt)
            return id
        }
    }

    /// Deletes a message as if the server had removed it.
    func vanish(_ id: Int64) {
        _ = state.withLock { s in s.messages.removeValue(forKey: id) }
    }

    /// Changes a message's place or seen state as another device would,
    /// without calling `onChange` (the test calls it when it wants).
    func move(_ id: Int64, to place: Place? = nil, seen: Bool? = nil) {
        state.withLock { s in
            if let place { s.messages[id]?.row.place = place }
            if let seen { s.messages[id]?.row.seen = seen }
        }
    }

    /// New mail, as the core reports it after a pass: the rows are stored,
    /// `onChange` is called, then `onArrival` with them, newest first,
    /// followed by earlier arrivals not acknowledged yet and still waiting
    /// (unread in the inbox), as the core delivers them again.
    private func arrive() {
        let (onChange, onArrival, first) = state.withLock { s in
            defer { s.arrivals += arrivalBatch }
            return (s.onChange, s.onArrival, s.arrivals)
        }
        let incoming = Sample.incoming
        let now = Date()
        var rows: [MailRow] = []
        for k in 0..<arrivalBatch {
            // Oldest first, a second apart, so the newest is the last one.
            let id = deliver(incoming[(first + k) % incoming.count], receivedAt: now.addingTimeInterval(Double(k - arrivalBatch)))
            if let row = state.withLock({ $0.messages[id]?.row }) { rows.append(row) }
        }
        let again: [MailRow] = state.withLock { s in
            defer { s.unacknowledged = rows.map(\.id) + s.unacknowledged }
            return s.unacknowledged.compactMap { s.messages[$0]?.row }.filter { $0.place == .inbox && !$0.seen }
        }
        onChange?()
        onArrival?(rows.reversed() + again)
    }

    static func newestFirst(_ a: MailRow, _ b: MailRow) -> Bool {
        a.receivedAt != b.receivedAt ? a.receivedAt > b.receivedAt : a.id > b.id
    }
}
