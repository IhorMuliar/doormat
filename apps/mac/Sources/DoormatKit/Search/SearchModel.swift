import Foundation
import Observation

/// Search across everything and the Files switch: the query, its results,
/// the "Only from" chips, and a result opened on its own. (Owned by the
/// search package; see `docs/contract-prototype-rest.md`, S2.)
@MainActor
@Observable
public final class SearchModel: PanelPart {
    @ObservationIgnored public let core: any MailCore
    @ObservationIgnored public let worker: any CoreWorker
    @ObservationIgnored public let list: CatchUpModel
    @ObservationIgnored public weak var panel: PanelModel?

    /// What is typed in the search field.
    public private(set) var query = ""
    /// Files mode is on.
    public private(set) var files = false

    public init(core: any MailCore, worker: any CoreWorker, list: CatchUpModel) {
        self.core = core
        self.worker = worker
        self.list = list
    }

    /// The results are on screen: something is typed, or Files is on.
    public var isActive: Bool { !query.trimmingCharacters(in: .whitespaces).isEmpty || files }

    /// The search field's text changed.
    public func setQuery(_ text: String) {
        query = text
        // CONTRACT STUB (search): read the results.
    }

    public func toggleFiles() {
        files.toggle()
        // CONTRACT STUB (search): read the results.
    }

    /// Esc, Tab or going elsewhere: the query and Files are cleared.
    public func clear() {
        query = ""
        files = false
    }

    public func handle(_ command: PanelCommand) -> Bool {
        // CONTRACT STUB (search): the keys of the results.
        switch command {
        case .escape:
            guard isActive else { return false }
            clear()
            return true
        default:
            return false
        }
    }

    public var actions: ActionSet { .none }

    public var caption: PanelCaption? {
        // CONTRACT STUB (search): "Found · N", "Files · N", "All files · N".
        isActive ? PanelCaption(files ? "Files" : "Found", escape: "clear") : nil
    }

    public var openLetter: OpenLetter? {
        // CONTRACT STUB (search)
        nil
    }
}
