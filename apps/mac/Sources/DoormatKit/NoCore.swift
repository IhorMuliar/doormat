import Foundation

/// The core of a build that has none linked in yet: every read fails with a
/// message saying how to start on the fake, so a launch without
/// `--fake-core` can never be mistaken for real mail.
public final class NoCore: MailCore {
    public struct Missing: LocalizedError {
        public var errorDescription: String? { "This build has no mail core yet. Start it with --fake-core." }
    }

    public init() {}

    public func catchUp(limit: Int) throws -> [MailRow] { throw Missing() }
    public func counts() throws -> Counts { throw Missing() }
    public func letter(id: Int64) throws -> Letter { throw Missing() }
    public func apply(_ action: MailAction, to ids: [Int64]) throws { throw Missing() }

    public func start(onChange: @escaping @Sendable () -> Void, onState: @escaping @Sendable (SyncState) -> Void) {
        let state = SyncState(busy: false, lastSuccess: nil, error: "No mail core")
        DispatchQueue.global().async { onState(state) }
    }

    /// Nothing to sync without a core.
    public func syncNow() {}
    /// Nothing was started.
    public func stop() {}
}
