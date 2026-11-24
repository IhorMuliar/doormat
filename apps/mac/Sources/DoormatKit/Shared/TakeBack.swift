import Foundation
import Synchronization

/// The panel's take-back stack (Z), shared by every part, so Z takes back
/// the newest action whichever view took it: a put-away on the list, a pin,
/// a sent reply, an unsubscribe.
///
/// Entries are ordered by when the owner acted, not by when the core
/// finished: Z takes back the action the owner took last. An action whose
/// entry can only be pushed once the core has answered (a banner's button,
/// which the core carries out only if the mail is still waiting) reserves
/// its place when the owner acts (`reserve`) and is pushed into it later.
/// An entry whose take-back was refused goes back to its own place.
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

    /// A place on the stack for an action the owner takes now, whose entry
    /// is pushed later (`push(outcome:at:undo:)`).
    public struct Place: Sendable {
        fileprivate let token: Int
    }

    /// Reserves the place of an action taken now.
    public func reserve() -> Place {
        tokens += 1
        return Place(token: tokens)
    }

    /// Pushes an entry for an action just shown as done. `undo` returns
    /// false when it had nothing to do.
    @discardableResult
    public func push(outcome: ActionOutcome, undo: @escaping @MainActor (Entry) -> Bool) -> Entry {
        push(outcome: outcome, at: reserve(), undo: undo)
    }

    /// Pushes an entry into the place reserved when the owner acted: after
    /// every action taken before it, before every action taken since.
    @discardableResult
    public func push(outcome: ActionOutcome, at place: Place, undo: @escaping @MainActor (Entry) -> Bool) -> Entry {
        let entry = Entry(token: place.token, outcome: outcome, undo: undo)
        insert(entry)
        return entry
    }

    private func insert(_ entry: Entry) {
        let at = stack.lastIndex { $0.token < entry.token }.map { $0 + 1 } ?? 0
        stack.insert(entry, at: at)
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

    /// A take-back that was refused: the entry goes back to its own place,
    /// by when its action was taken.
    public func restore(_ entry: Entry) {
        guard !stack.contains(where: { $0.token == entry.token }) else { return }
        insert(entry)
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
