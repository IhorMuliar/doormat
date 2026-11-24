import Foundation
import Observation

/// Writing: a reply in place under its letter, or a new email on its own
/// sheet; the From picker, files, sending through the delayed outbox and
/// taking it back. (Owned by the compose package; see
/// `docs/contract-prototype-rest.md`, S3.)
@MainActor
@Observable
public final class ComposeModel: PanelPart {
    @ObservationIgnored public let core: any MailCore
    @ObservationIgnored public let worker: any CoreWorker
    @ObservationIgnored public let list: CatchUpModel
    @ObservationIgnored public weak var panel: PanelModel?

    /// The draft being written, if any.
    public private(set) var draft: Draft?

    public init(core: any MailCore, worker: any CoreWorker, list: CatchUpModel) {
        self.core = core
        self.worker = worker
        self.list = list
    }

    /// A new email is being written: the panel shows the write sheet.
    public var isWritingNew: Bool { draft != nil && draft?.replyTo == nil }
    /// A reply is being written under its letter: only Esc and ⌘Enter act.
    public var isReplying: Bool { replyingTo != nil }
    /// The message a reply is being written to.
    public var replyingTo: Int64? { draft?.replyTo }

    /// `w` or the Write button.
    public func writeNew() {
        // CONTRACT STUB (compose): the picker opens, the focus goes to To.
        draft = .new
    }

    /// R on a letter (the list's selection, an opened letter, the letter a
    /// notification opened). False when it cannot be replied to.
    public func reply(to row: MailRow) -> Bool {
        // CONTRACT STUB (compose)
        _ = row
        return false
    }

    public func handle(_ command: PanelCommand) -> Bool {
        // CONTRACT STUB (compose): Esc cancels ("Draft closed."), ⌘Enter sends.
        switch command {
        case .escape:
            guard draft != nil else { return false }
            draft = nil
            return true
        default:
            return false
        }
    }

    public var actions: ActionSet { .none }

    public var caption: PanelCaption? { isWritingNew ? PanelCaption("New email", escape: "cancel") : nil }

    public var openLetter: OpenLetter? { nil }
}
