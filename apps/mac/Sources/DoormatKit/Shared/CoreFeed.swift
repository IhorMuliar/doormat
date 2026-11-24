import Foundation

/// The core's news that is not about the list (a downloaded file, a queued
/// send or unsubscribe that ended), handed on the main actor to every part
/// that listens. Each part subscribes once, at its creation, with a weak
/// reference to itself.
@MainActor
public final class CoreFeed {
    private var changes: [@MainActor () -> Void] = []
    private var files: [@MainActor (Int64, FileOutcome) -> Void] = []
    private var outgoing: [@MainActor (Int64, OutgoingState) -> Void] = []
    /// The latest outbox ends, newest last (see `ended(_:)`).
    private var recentEnds: [(id: Int64, state: OutgoingState)] = []
    private static let recentLimit = 64

    public init() {}

    /// Hears every change the core reports (after the list was asked to
    /// read itself again): the board and the results read theirs too.
    public func onChange(_ handler: @escaping @MainActor () -> Void) {
        changes.append(handler)
    }

    /// The core reported a change (called by the list model, and by tests).
    public func changed() {
        for f in changes { f() }
    }

    /// Hears every `fetchFile` result: the attachment id and the outcome.
    public func onFile(_ handler: @escaping @MainActor (Int64, FileOutcome) -> Void) {
        files.append(handler)
    }

    /// Hears every outbox entry that ended: its id and how.
    public func onOutgoing(_ handler: @escaping @MainActor (Int64, OutgoingState) -> Void) {
        outgoing.append(handler)
    }

    /// The core reported a file (called by `CoreEvents`, and by tests).
    public func file(_ id: Int64, _ outcome: FileOutcome) {
        for f in files { f(id, outcome) }
    }

    /// The core reported an outbox entry's end.
    public func outgoing(_ id: Int64, _ state: OutgoingState) {
        recentEnds.append((id, state))
        if recentEnds.count > Self.recentLimit { recentEnds.removeFirst(recentEnds.count - Self.recentLimit) }
        for f in outgoing { f(id, state) }
    }

    /// How an outbox entry ended, if the core said so lately. A part learns
    /// its entry's id only when the call that queued it comes back, and the
    /// core may report the end (a send refused at once) before that: the
    /// part asks here when it learns the id, so no end is missed.
    public func ended(_ id: Int64) -> OutgoingState? {
        recentEnds.last { $0.id == id }?.state
    }
}
