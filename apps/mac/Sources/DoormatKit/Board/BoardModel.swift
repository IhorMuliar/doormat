import Foundation
import Observation

/// The pinned board: dated pins, then undated ones; pinning from the list;
/// an opened pin with its own actions. (Owned by the board's package; see
/// `docs/contract-prototype-rest.md`, S1.)
@MainActor
@Observable
public final class BoardModel: PanelPart {
    @ObservationIgnored public let core: any MailCore
    @ObservationIgnored public let worker: any CoreWorker
    @ObservationIgnored public let list: CatchUpModel
    /// The router, set by `PanelModel` when it makes this part.
    @ObservationIgnored public weak var panel: PanelModel?

    public init(core: any MailCore, worker: any CoreWorker, list: CatchUpModel) {
        self.core = core
        self.worker = worker
        self.list = list
    }

    /// The board was shown (Tab, or the mat emptied): read it.
    public func reload() {
        // CONTRACT STUB (board)
    }

    /// P on a mat row (the list's selection, or the letter a notification
    /// opened): pins it. False when it cannot be pinned.
    public func pin(_ row: MailRow) -> Bool {
        // CONTRACT STUB (board)
        _ = row
        return false
    }

    public func handle(_ command: PanelCommand) -> Bool {
        // CONTRACT STUB (board)
        _ = command
        return false
    }

    public var actions: ActionSet {
        // CONTRACT STUB (board)
        .none
    }

    public var caption: PanelCaption? { nil }

    public var openLetter: OpenLetter? {
        // CONTRACT STUB (board)
        nil
    }
}
