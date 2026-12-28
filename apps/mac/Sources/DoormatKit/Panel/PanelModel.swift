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
/// goes to whichever part is on screen. While a draft is on screen (a reply
/// in place, or the write sheet) only the composer's keys act: Esc and
/// ⌘Enter. Otherwise Z takes back the newest action, whichever part took it
/// (`TakeBack`), after closing any letter a part opened on its own, and a
/// row it puts back on the list shows the list.
///
/// Esc, at each state: a draft is cancelled; a letter opened on its own
/// (the notification's, a pin, a search result) closes (the notification's
/// hides the panel); Quick Look closes; results are cleared; a row open in
/// the list closes; a board Tab asked for goes back to the mat; otherwise
/// the panel hides. In the search field over the list, Esc first leaves the
/// field (the controller's `leaveSearchField`).
///
/// Hiding the panel (`panelHidden`) ends the notification's letter and
/// closes letters the board or search opened, so the next show is the list,
/// the board or the results; a query stays typed, a row open in the list
/// stays open, and a draft stays as it is (a reply whose letter closed goes
/// to the write sheet). Nothing typed is lost.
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
    /// The panel is on screen (its controller says so on every show and
    /// hide).
    @ObservationIgnored public private(set) var isShown = false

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
        list.onRowReturned = { [weak self] in self?.showList() }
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

    /// The search field should have the keys: always on the board and the
    /// results, and over the list after `/`, a click into it or typing in
    /// it, until the search is cleared or the field is left: Esc, an arrow,
    /// a click anywhere else, or the panel hiding with nothing typed. When this turns false the field gives the
    /// keys up, so list keys are never typed into it (after Tab back to the
    /// mat, "Junk again", a search cleared).
    public var wantsSearchFocus: Bool {
        guard showsSearchField else { return false }
        return search.fieldWanted || view == .board || view == .find
    }

    /// A draft is on screen: a reply under its letter, or the write sheet.
    public var isWriting: Bool { compose.isReplying || view == .write }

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

    /// The mat and the board, side by side as tabs in the caption's place.
    public var showsTabs: Bool { view == .list || view == .board }

    /// The close button of a draft: the draft closes, whatever Esc would
    /// step out of first.
    public func closePage() {
        compose.close()
    }

    /// A click on the mat's tab, or the board's: what Tab does, unless it is
    /// already the one on screen (an empty mat shows the board).
    public func clickTab(board: Bool) {
        guard board ? view == .list : view == .board && !list.rows.isEmpty else { return }
        handle(.tab)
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
        if isWriting {
            // A draft on screen: only the composer's keys act (Z included).
            switch command {
            case .escape, .send: return compose.handle(command)
            default: return false
            }
        }
        if command == .takeBack { return takeBackNewest() }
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
        search.fieldFocused()
        searchFocusRequests += 1
    }

    /// Esc in the search field over the list, or a click outside the field:
    /// the field gives up the keys (the prototype's blur), nothing else
    /// happens. The view moves the focus.
    public func leaveSearchField() {
        search.fieldLeft()
    }

    // MARK: The panel on screen

    /// The panel was shown: the part on screen is told (the board reads
    /// itself again), on every show.
    public func panelShown() {
        isShown = true
        partShown()
        compose.panelShown()
    }

    /// The part on screen may have changed while the panel is shown (the
    /// view calls this when it switches parts), or the panel was shown.
    public func partShown() {
        let onBoard = isShown && view == .board
        if board.isOnScreen != onBoard { board.isOnScreen = onBoard }
        if onBoard { board.appeared() }
        let counted = isShown && showsTabs
        if board.isCountOnScreen != counted { board.isCountOnScreen = counted }
    }

    /// The panel was hidden: the notification's letter ends (without its
    /// "finished" callback), letters the board or search opened close, the
    /// board stops reading. Queries, the list's open row and drafts stay.
    public func panelHidden() {
        isShown = false
        list.leaveSingle()
        board.panelHidden()
        search.panelHidden()
    }

    /// A banner was clicked. With the panel on the list (and no draft on
    /// screen, which the letter would push to the write sheet) the row is
    /// selected and opened there; otherwise the letter opens on its own.
    public func openFromNotification(
        _ id: Int64, completion: @escaping @MainActor (CatchUpModel.NotificationOpening) -> Void
    ) {
        let listShowing = isShown && list.single == nil && view == .list && compose.draft == nil
        list.openFromNotification(id, listShowing: listShowing, completion: completion)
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

    /// Z: letters opened on their own close first, so what comes back is
    /// on screen (each part's take-back shows where it went back to).
    private func takeBackNewest() -> Bool {
        guard list.undoDepth > 0 else { return false }
        if list.single == nil {
            if board.openLetter != nil { _ = board.handle(.escape) }
            search.closeOpened()
        }
        return list.handle(.takeBack)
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
            // It takes the selected letter off the mat: held like ⌫ after a
            // sync moved the selection.
            guard let row = list.selectedRow, row.place == .inbox, !list.destructiveKeysHeld else { return false }
            return board.pin(row)
        case .unsubscribe:
            guard let row = list.selectedRow, row.place == .junk else { return false }
            return junk.unsubscribe(row)
        case .next, .previous:
            // An arrow in the empty search field goes into the list, and the
            // keys with it: Enter and ⌫ then act on the row it moved to.
            search.fieldLeft()
            return list.handle(command == .next ? .next : .previous)
        case .open where search.fieldWanted:
            // Return in the search field over the list, nothing typed: the
            // prototype opens nothing (only results and the board open).
            return false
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
        case .tab, .search, .write, .reply, .pin, .unsubscribe, .backOnMat, .send, .toggleFiles, .save, .openMessage,
             .junkAgain: nil
        }
    }
}
