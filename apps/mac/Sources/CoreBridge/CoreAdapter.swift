import DoormatCore
import DoormatKit
import Foundation
import Synchronization

/// The real mail core (the Rust core through its generated UniFFI bindings)
/// behind the window's `MailCore` protocol.
///
/// Both modules name their types alike (`MailCore`, `MailRow`, `Counts`, …),
/// so everything here is qualified: `DoormatKit.` is the window's side,
/// `DoormatCore.` the generated one.
///
/// The store is opened on first use, which is the list model's first call
/// on its worker queue, so opening (and a schema migration) never runs on
/// the main thread. If opening fails, every call fails with the reason and
/// the sync state says it; the window shows that instead of an empty list.
///
/// Every error is turned into a short sentence (`CoreError`); nothing here
/// traps. A Rust panic is the one failure that cannot be caught: release
/// builds of the core abort on panic.
public final class CoreAdapter: DoormatKit.MailCore {
    private enum Opened {
        case closed
        case open(DoormatCore.MailCore)
        case failed(String)
    }

    private let path: String
    private let keychain: String?
    private let interval: Double
    private let opened = Mutex(Opened.closed)

    /// - Parameters:
    ///   - path: the store file; created with its folder if missing.
    ///   - keychain: a keychain file for the passwords instead of the login
    ///     keychain (development and tests).
    ///   - interval: seconds between timed sync passes.
    public init(path: String, keychain: String? = nil, interval: Double = 60) {
        self.path = path
        self.keychain = keychain
        self.interval = interval
    }

    // MARK: MailCore

    public func catchUp(limit: Int) throws -> [DoormatKit.MailRow] {
        try call { try $0.catchUp(limit: limit).map(Convert.row) }
    }

    public func counts() throws -> DoormatKit.Counts {
        try call { Convert.counts(try $0.counts()) }
    }

    public func catchUpSnapshot(limit: Int) throws -> DoormatKit.CatchUp {
        try call { Convert.catchUp(try $0.catchUpSnapshot(limit: limit)) }
    }

    public func letter(id: Int64) throws -> DoormatKit.Letter {
        try call { Convert.letter(try $0.letter(id: id)) }
    }

    public func row(id: Int64) throws -> DoormatKit.MailRow? {
        try call { try $0.row(id: id).map(Convert.row) }
    }

    public func putAwayIfWaiting(id: Int64) throws -> DoormatKit.MailRow? {
        try call { try $0.putAwayIfWaiting(id: id).map(Convert.row) }
    }

    /// Nothing if the store is not open; the arrivals then come again.
    public func acknowledgeArrivals(ids: [Int64]) {
        (try? core())?.acknowledgeArrivals(ids: ids)
    }

    /// Empty when the store cannot be opened: no notification belongs to it.
    public func storeID() -> String {
        (try? core())?.storeId() ?? ""
    }

    public func apply(_ action: DoormatKit.MailAction, to ids: [Int64]) throws {
        try call { try $0.apply(action: Convert.action(action), ids: ids) }
    }

    public func start(onChange: @escaping @Sendable () -> Void, onState: @escaping @Sendable (DoormatKit.SyncState) -> Void,
                      onArrival: @escaping @Sendable ([DoormatKit.MailRow]) -> Void) {
        do {
            let core = try core()
            core.start(observer: Observer(onChange: onChange, onState: onState, onArrival: onArrival), interval: interval)
        } catch {
            onState(.make(busy: false, lastSuccess: nil, error: Convert.describe(error)))
        }
    }

    /// A pass now; nothing if the store is not open (yet).
    public func syncNow() {
        if case .open(let core) = opened.withLock({ $0 }) { core.syncNow() }
    }

    /// Stops the sync loop and waits for it (milliseconds).
    public func stop() {
        if case .open(let core) = opened.withLock({ $0 }) { core.stop() }
    }

    // MARK: Private

    private func core() throws -> DoormatCore.MailCore {
        try opened.withLock { state in
            switch state {
            case .open(let core):
                return core
            case .failed(let reason):
                throw CoreError(message: reason)
            case .closed:
                do {
                    let core = try keychain.map { try DoormatCore.MailCore.openWithKeychain(path: path, keychain: $0) }
                        ?? DoormatCore.MailCore.open(path: path)
                    state = .open(core)
                    return core
                } catch {
                    let reason = "The mail store at \(path) could not be opened: \(Convert.describe(error))"
                    state = .failed(reason)
                    throw CoreError(message: reason)
                }
            }
        }
    }

    /// Runs a core call, turning any error into a `CoreError`.
    private func call<T>(_ body: (DoormatCore.MailCore) throws -> T) throws -> T {
        let core = try core()
        do {
            return try body(core)
        } catch {
            throw CoreError(message: Convert.describe(error), unknownMessage: Convert.isUnknownMessage(error))
        }
    }
}

/// A core call that failed, said in a sentence the panel can show.
public struct CoreError: LocalizedError, Equatable {
    public let message: String
    /// The message is gone (a sync removed it since the list was read).
    public var unknownMessage: Bool

    public init(message: String, unknownMessage: Bool = false) {
        self.message = message
        self.unknownMessage = unknownMessage
    }

    public var errorDescription: String? { message }
}

/// Hears from the core's sync thread and passes it on as is; `CoreEvents`
/// in the list model hops to the main thread (and coalesces changes; each
/// arrivals call is one batch and is passed on whole).
final class Observer: DoormatCore.MailObserver {
    private let onChange: @Sendable () -> Void
    private let onState: @Sendable (DoormatKit.SyncState) -> Void
    private let onArrival: @Sendable ([DoormatKit.MailRow]) -> Void

    init(onChange: @escaping @Sendable () -> Void, onState: @escaping @Sendable (DoormatKit.SyncState) -> Void,
         onArrival: @escaping @Sendable ([DoormatKit.MailRow]) -> Void) {
        self.onChange = onChange
        self.onState = onState
        self.onArrival = onArrival
    }

    func changed() { onChange() }

    func state(state: DoormatCore.SyncState) { onState(Convert.state(state)) }

    func arrived(rows: [DoormatCore.MailRow]) { onArrival(rows.map(Convert.row)) }
}

/// The one-to-one mapping between the generated values and the window's.
public enum Convert {
    public static func place(_ p: DoormatCore.Place) -> DoormatKit.Place {
        switch p {
        case .inbox: .inbox
        case .junk: .junk
        case .archive: .archive
        case .trash: .trash
        case .sent: .sent
        case .other: .other
        }
    }

    public static func row(_ r: DoormatCore.MailRow) -> DoormatKit.MailRow {
        .make(id: r.id, ids: r.ids, account: r.account, senderName: r.senderName, senderEmail: r.senderEmail,
              subject: r.subject, preview: r.preview, receivedAt: r.receivedAt, seen: r.seen, flagged: r.flagged,
              hasAttachment: r.hasAttachment, place: place(r.place), code: r.code)
    }

    public static func letter(_ l: DoormatCore.Letter) -> DoormatKit.Letter {
        .make(row: row(l.row), to: l.to, deliveredTo: l.deliveredTo, text: l.text,
              links: l.links.map { .make(start: $0.start, end: $0.end, url: $0.url) },
              files: l.files.map { .make(name: $0.name, mimeType: $0.mimeType, size: $0.size) },
              needsOriginal: l.needsOriginal)
    }

    public static func catchUp(_ c: DoormatCore.CatchUp) -> DoormatKit.CatchUp {
        .make(rows: c.rows.map(row), counts: counts(c.counts))
    }

    public static func counts(_ c: DoormatCore.Counts) -> DoormatKit.Counts {
        .make(inbox: c.inbox, junkUnseen: c.junkUnseen)
    }

    public static func state(_ s: DoormatCore.SyncState) -> DoormatKit.SyncState {
        .make(busy: s.busy, lastSuccess: s.lastSuccess, error: s.error)
    }

    public static func action(_ a: DoormatKit.MailAction) -> DoormatCore.MailAction {
        switch a {
        case .putAway: .putAway
        case .erase: .erase
        case .restore: .restore
        case .junk: .junk
        case .setSeen(let seen): .setSeen(seen)
        case .setFlagged(let flagged): .setFlagged(flagged)
        }
    }

    /// A core error as a sentence for the panel.
    public static func describe(_ error: any Error) -> String {
        if let error = error as? MailError {
            switch error {
            case .UnknownMessage: return "That message is no longer there."
            case .Busy: return "The mail store is busy. Try again."
            case .Store(let message): return "The mail store failed: \(message)"
            case .Other(let message): return message
            }
        }
        if let error = error as? CoreError { return error.message }
        return "The mail core failed: \(error.localizedDescription)"
    }

    static func isUnknownMessage(_ error: any Error) -> Bool {
        if case .UnknownMessage? = error as? MailError { return true }
        return false
    }
}
