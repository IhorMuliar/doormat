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
    public func junk(limit: Int) throws -> [MailRow] { throw Unavailable(reason: reason) }
    public func board(limit: Int) throws -> Board { throw Unavailable(reason: reason) }
    public func search(_ query: String, sender: String?, after: PageAfter?, limit: Int) throws -> SearchPage {
        throw Unavailable(reason: reason)
    }
    public func searchFilesPage(_ query: String, sender: String?, after: PageAfter?, limit: Int) throws -> FilePage {
        throw Unavailable(reason: reason)
    }
    /// Nothing to fetch from without a store.
    public func fetchFile(id: Int64) {}
    public func cachedFile(id: Int64) throws -> URL? { throw Unavailable(reason: reason) }
    public func replyDraft(id: Int64) throws -> Draft { throw Unavailable(reason: reason) }
    public func senders() throws -> SenderChoices { throw Unavailable(reason: reason) }
    public func send(_ draft: Draft, delay: TimeInterval, replacing: Int64?, clearsSavedDraft: Bool) throws -> Int64 {
        throw Unavailable(reason: reason)
    }
    public func saveDraft(_ saved: SavedDraft?) throws { throw Unavailable(reason: reason) }
    public func savedDraft() throws -> SavedDraft? { throw Unavailable(reason: reason) }
    public func unsubscribe(id: Int64, delay: TimeInterval) throws -> Int64 { throw Unavailable(reason: reason) }
    public func cancelOutgoing(id: Int64) throws -> Bool { throw Unavailable(reason: reason) }
    public func unfinishedDrafts() throws -> [UnfinishedDraft] { throw Unavailable(reason: reason) }
    public func discardOutgoing(id: Int64) throws -> Bool { throw Unavailable(reason: reason) }
    public func sendingAccount(from: String, preferring: String?) throws -> String? { throw Unavailable(reason: reason) }

    /// Nothing ever arrives without a store; only the state is reported.
    public func start(onChange: @escaping @Sendable () -> Void, onState: @escaping @Sendable (SyncState) -> Void,
                      onArrival: @escaping @Sendable ([MailRow]) -> Void, onFile: @escaping @Sendable (Int64, FileOutcome) -> Void,
                      onOutgoing: @escaping @Sendable (Int64, OutgoingState) -> Void) {
        let state = SyncState(busy: false, lastSuccess: nil, error: "No mail store")
        DispatchQueue.global().async { onState(state) }
    }

    /// Nothing to sync without a store.
    public func syncNow() {}
    /// Nothing was started.
    public func stop() {}
}
