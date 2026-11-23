import Foundation

/// The core the window runs on when the real one could not be opened (a
/// damaged or newer store, a path that cannot be created): every read fails
/// with the reason, and the sync state says it, so the panel shows why
/// instead of an empty list that looks like no mail.
public final class UnavailableCore: MailCore {
    public struct Unavailable: LocalizedError {
        public let reason: String
        public var errorDescription: String? { reason }
    }

    private let reason: String

    public init(reason: String) {
        self.reason = reason
    }

    public func catchUp(limit: Int) throws -> [MailRow] { throw Unavailable(reason: reason) }
    public func counts() throws -> Counts { throw Unavailable(reason: reason) }
    public func catchUpSnapshot(limit: Int) throws -> CatchUp { throw Unavailable(reason: reason) }
    public func letter(id: Int64) throws -> Letter { throw Unavailable(reason: reason) }
    public func row(id: Int64) throws -> MailRow? { throw Unavailable(reason: reason) }
    public func apply(_ action: MailAction, to ids: [Int64]) throws { throw Unavailable(reason: reason) }
    public func putAwayIfWaiting(id: Int64) throws -> MailRow? { throw Unavailable(reason: reason) }
    /// Nothing arrives without a store, so nothing is acknowledged.
    public func acknowledgeArrivals(ids: [Int64]) {}
    /// No store: no notification can belong to it.
    public func storeID() -> String { "" }

    /// Nothing ever arrives without a store; only the state is reported.
    public func start(onChange: @escaping @Sendable () -> Void, onState: @escaping @Sendable (SyncState) -> Void,
                      onArrival: @escaping @Sendable ([MailRow]) -> Void) {
        let state = SyncState(busy: false, lastSuccess: nil, error: "No mail store")
        DispatchQueue.global().async { onState(state) }
    }

    /// Nothing to sync without a store.
    public func syncNow() {}
    /// Nothing was started.
    public func stop() {}
}
