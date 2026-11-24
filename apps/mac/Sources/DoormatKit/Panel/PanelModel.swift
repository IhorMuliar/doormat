import Foundation
import Observation

/// Which part of the panel is on screen, and where each key goes: the
/// prototype's `view()` and its key handler, without the drawing.
///
/// - `single`: one letter on its own: the one a notification opened (the
///   list's `single`), or one the board or search opened.
/// - `write`: a new email.
/// - `find`: search results (something typed, or Files on).
/// - `board`: Tab asked for it, or the list is empty.
/// - `list`: the mat and its unseen junk.
///
/// The router owns Esc, Tab, `/` and `w`, and sends R, P and U to the part
/// that carries them out (writing, the board, junk). Every other command
/// goes to whichever part is on screen. While a reply is being written in
/// place, only Esc and ⌘Enter act. Z always takes back the newest action,
/// whichever part took it (`TakeBack`).
@MainActor
@Observable
public final class PanelModel {
    public enum View: Equatable, Sendable { case list, board, find, write, single }

    public let list: CatchUpModel
    public let board: BoardModel
    public let search: SearchModel
    public let compose: ComposeModel
    public let junk: JunkModel

    /// Tab asked for the board (as opposed to the list being empty).
    public private(set) var boardForced = false
    /// Counts `/` presses: the search field takes focus at each change.
    public private(set) var searchFocusRequests = 0

    public var toaster: Toaster { list.toaster }
    public var takeBack: TakeBack { list.takeBack }
    public var feed: CoreFeed { list.feed }

    public init(list: CatchUpModel) {
        self.list = list
        board = BoardModel(core: list.core, worker: list.worker, list: list)
        search = SearchModel(core: list.core, worker: list.worker, list: list)
        compose = ComposeModel(core: list.core, worker: list.worker, list: list)
        junk = JunkModel(core: list.core, worker: list.worker, list: list)
        board.panel = self
        search.panel = self
        compose.panel = self
        junk.panel = self
    }

    // MARK: What is on screen

    public var view: View {
        if list.single != nil || partLetter != nil { return .single }
        if compose.isWritingNew { return .write }
        if search.isActive { return .find }
        if boardForced || listIsEmpty { return .board }
        return .list
    }

    /// A letter the board or search opened on its own.
    public var partLetter: OpenLetter? { board.openLetter ?? search.openLetter }

    /// The search field shows above the list, the board and the results.
    public var showsSearchField: Bool { [.list, .board, .find].contains(view) }

    /// The action bar's buttons for what is on screen.
    public var actions: ActionSet {
        if compose.isReplying { return .none }
        switch view {
        case .list: return ListActions.set(for: list.selectedRow, single: false)
        case .single:
            if let single = list.single { return ListActions.set(for: list.row(id: single.id) ?? single, single: true) }
            return owner?.actions ?? .none
        case .board: return board.actions
        case .find: return search.actions
        case .write: return compose.actions
        }
    }

    /// The caption for parts other than the list (the list draws its own):
    /// nil on the list and the notification's letter.
    public var caption: PanelCaption? {
        switch view {
        case .list: return nil
        case .single: return list.single != nil ? nil : owner?.caption
        case .board:
            return board.caption ?? (listIsEmpty
                ? PanelCaption("Nothing on the mat · the board", escape: "hide")
                : PanelCaption("The board", escape: "back"))
        case .find: return search.caption
        case .write: return compose.caption
        }
    }

    // MARK: Commands

    /// Carries out a command. False when nothing acted; for Esc that means
    /// the panel should hide.
    @discardableResult
    public func handle(_ command: PanelCommand) -> Bool {
        if command == .takeBack { return list.handle(.takeBack) }
        if compose.isReplying {
            // Writing in place: the list's keys do nothing.
            switch command {
            case .escape, .send: return compose.handle(command)
            default: return false
            }
        }
        switch view {
        case .single: return handleSingle(command)
        case .write: return compose.handle(command)
        case .find: return handleFind(command)
        case .board: return handleBoard(command)
        case .list: return handleList(command)
        }
    }

    /// Back to the mat: the board no longer forced, search cleared.
    public func showList() {
        search.clear()
        boardForced = false
    }

    /// The board, as Tab shows it.
    public func showBoard() {
        search.clear()
        list.handle(.escape)
        boardForced = true
        board.reload()
    }

    /// The search field asks for focus (`/`).
    public func focusSearch() {
        searchFocusRequests += 1
    }

    // MARK: Private

    private var listIsEmpty: Bool {
        list.hasLoaded && list.rows.isEmpty && list.loadProblem == nil && !list.needsAccount
    }

    /// The part whose letter is open on its own.
    private var owner: (any PanelPart)? {
        if board.openLetter != nil { return board }
        if search.openLetter != nil { return search }
        return nil
    }

    private func toggleBoard() -> Bool {
        if view == .board { showList() } else { showBoard() }
        return true
    }

    /// The panel-wide keys, in the views that have them.
    private func common(_ command: PanelCommand) -> Bool? {
        switch command {
        case .tab: return toggleBoard()
        case .search:
            focusSearch()
            return true
        case .write:
            compose.writeNew()
            return true
        case .toggleFiles:
            search.toggleFiles()
            return true
        default: return nil
        }
    }

    private func handleList(_ command: PanelCommand) -> Bool {
        if let done = common(command) { return done }
        switch command {
        case .reply:
            guard let row = list.selectedRow, row.place != .junk else { return false }
            return compose.reply(to: row)
        case .pin:
            guard let row = list.selectedRow, row.place == .inbox else { return false }
            return board.pin(row)
        case .unsubscribe:
            guard let row = list.selectedRow, row.place == .junk else { return false }
            return junk.unsubscribe(row)
        default:
            guard let mapped = Self.listCommand(command) else { return false }
            return list.handle(mapped)
        }
    }

    private func handleBoard(_ command: PanelCommand) -> Bool {
        if command == .escape {
            if board.handle(.escape) { return true }
            guard boardForced else { return false }
            showList()
            return true
        }
        if let done = common(command) { return done }
        return board.handle(command)
    }

    private func handleFind(_ command: PanelCommand) -> Bool {
        if command == .escape {
            if search.handle(.escape) { return true }
            search.clear()
            return true
        }
        if let done = common(command) { return done }
        return search.handle(command)
    }

    private func handleSingle(_ command: PanelCommand) -> Bool {
        if let single = list.single {
            let row = list.row(id: single.id) ?? single
            switch command {
            case .reply: return row.place != .junk && compose.reply(to: row)
            case .pin: return row.place == .inbox && board.pin(row)
            case .unsubscribe: return row.place == .junk && junk.unsubscribe(row)
            default:
                guard let mapped = Self.listCommand(command) else { return false }
                return list.handle(mapped)
            }
        }
        guard let owner else { return false }
        if command == .reply, let letter = partLetter {
            return letter.row.place != .junk && compose.reply(to: letter.row)
        }
        return owner.handle(command)
    }

    /// A panel command as one of the list's own, if it is one.
    static func listCommand(_ command: PanelCommand) -> CatchUpModel.Command? {
        switch command {
        case .next: .next
        case .previous: .previous
        case .open: .toggleOpen
        case .putAway: .putAway
        case .erase: .erase
        case .rescue: .rescue
        case .takeBack: .takeBack
        case .escape: .escape
        case .copyCode: .copyCode
        case .tab, .search, .write, .reply, .pin, .unsubscribe, .backOnMat, .send, .toggleFiles, .save, .openMessage: nil
        }
    }
}
