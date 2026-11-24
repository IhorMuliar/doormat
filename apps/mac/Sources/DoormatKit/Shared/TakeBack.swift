import Foundation
import Synchronization

/// The panel's take-back stack (Z), shared by every part, so Z takes back
/// the newest action whichever view took it: a put-away on the list, a pin,
/// a sent reply, an unsubscribe.
///
/// The rules every part follows:
/// - Push an entry when the action is shown as done, with the
///   `ActionOutcome` its core call records on the worker.
/// - When the core call went through, call `trim()`: the stack keeps at
///   most `limit` entries, and a new action pushes the oldest one out only
///   once it has gone through.
/// - When the core refused it, `remove` its entry (nothing to take back).
/// - An entry's `undo` runs on Z: it puts the screen back at once and
///   queues the inverse, which should run only if the action went through
///   (`ActionOutcome.succeeded`); if the inverse is refused, `restore` the
///   entry so Z can try again.
@MainActor
public final class TakeBack {
    public static let limit = 10

    /// One undoable action.
    public final class Entry {
        public let token: Int
        /// Whether the action itself went through, written by the worker.
        public let outcome: ActionOutcome
        let undo: @MainActor (Entry) -> Bool

        init(token: Int, outcome: ActionOutcome, undo: @escaping @MainActor (Entry) -> Bool) {
            self.token = token
            self.outcome = outcome
            self.undo = undo
        }
    }

    private var stack: [Entry] = []
    private var tokens = 0

    public init() {}

    /// How many actions Z would take back now.
    public var depth: Int { stack.count }

    /// Pushes an entry for an action just shown as done. `undo` returns
    /// false when it had nothing to do.
    @discardableResult
    public func push(outcome: ActionOutcome, undo: @escaping @MainActor (Entry) -> Bool) -> Entry {
        tokens += 1
        let entry = Entry(token: tokens, outcome: outcome, undo: undo)
        stack.append(entry)
        return entry
    }

    /// An action went through: the stack is cut back to `limit`, oldest
    /// first.
    public func trim() {
        if stack.count > Self.limit { stack.removeFirst(stack.count - Self.limit) }
    }

    /// The action was refused: its entry goes.
    public func remove(_ entry: Entry) {
        stack.removeAll { $0.token == entry.token }
    }

    /// A take-back that was refused: the entry goes back on top.
    public func restore(_ entry: Entry) {
        stack.append(entry)
    }

    /// Z: takes back the newest action. False when there is none.
    @discardableResult
    public func takeBackLast() -> Bool {
        guard let entry = stack.popLast() else { return false }
        return entry.undo(entry)
    }
}

/// Whether a queued action went through, written on the worker thread when
/// it has run, so the inverse queued behind it can tell.
public final class ActionOutcome: Sendable {
    private let result = Mutex<Bool?>(nil)

    public init() {}

    public func record(_ succeeded: Bool) { result.withLock { $0 = succeeded } }

    /// Nil until the action has run.
    public var succeeded: Bool? { result.withLock { $0 } }
}
