import Foundation
import Observation

/// The junk list's unsubscribe (U) and its take-back. The reasons are
/// drawn by the list's cells from `MailRow.junkWhy` and `Letter.reasons`.
/// (Owned by the junk package; see `docs/contract-prototype-rest.md`, S4.)
@MainActor
@Observable
public final class JunkModel {
    @ObservationIgnored public let core: any MailCore
    @ObservationIgnored public let worker: any CoreWorker
    @ObservationIgnored public let list: CatchUpModel
    @ObservationIgnored public weak var panel: PanelModel?

    public init(core: any MailCore, worker: any CoreWorker, list: CatchUpModel) {
        self.core = core
        self.worker = worker
        self.list = list
    }

    /// U on a junk row. False when there was nothing to do.
    public func unsubscribe(_ row: MailRow) -> Bool {
        // CONTRACT STUB (junk)
        _ = row
        return false
    }
}
