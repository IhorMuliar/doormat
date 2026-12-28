import Foundation
import Observation

/// The pinned board: dated pins, then undated ones; pinning from the list;
/// an opened pin with its own actions. See
/// `docs/knowledge/decisions/board.md`.
///
/// The prototype's `sheetBoard`, `act('pin')` and `sheetLetter` for a pin,
/// without the drawing:
///
/// - Two groups, "Until a date · comes down by itself" (`dated`, soonest
///   first) and "Until you take it down" (`undated`, newest first), one
///   selection by message id over both. ↑/↓ move it, Enter opens the pin on
///   its own (`openLetter`), a click selects and opens. ⌫ and ⇧⌫ do nothing
///   on the board's list.
/// - The opened pin (from the board, or a pin search found): ⌫ takes it
///   down and puts it away, ⇧⌫ erases it, M puts it back on the mat, C
///   copies its code, R replies (the router), Esc closes it. Each is on
///   the take-back stack; taking back a take-down or an erase pins it again
///   and shows the board, taking back M takes it off the mat again.
/// - `pin(_:)` pins a row from the mat (the list, the notification's
///   letter) or a put-away one (a search result).
///
/// As in the list, the screen changes first and the core call is queued on
/// the worker after; a read made before a later local change is thrown away
/// and asked again. Nothing is read while neither the board nor its count
/// is on screen (`isOnScreen`, `isCountOnScreen`): a core change then only
/// marks it stale.
@MainActor
@Observable
public final class BoardModel: PanelPart {
    @ObservationIgnored public let core: any MailCore
    @ObservationIgnored public let worker: any CoreWorker
    @ObservationIgnored public let list: CatchUpModel
    /// The router, set by `PanelModel` when it makes this part.
    @ObservationIgnored public weak var panel: PanelModel?

    /// The most pins of each group read from the core.
    public static let limit = 200

    // MARK: State the board's view draws

    /// Pins with a date still to come, soonest first.
    public private(set) var dated: [MailRow] = []
    /// Pins without one (or whose day is over), newest first.
    public private(set) var undated: [MailRow] = []
    /// Every junk message, seen or not ("Junk again · N").
    public private(set) var junk = 0
    public private(set) var selectedID: Int64?
    /// False until the first board has arrived.
    public private(set) var hasLoaded = false
    /// Reading the board failed: why.
    public private(set) var problem: String?
    /// The pin (or, after a take-back, the put-away letter) open on its own.
    private var opened: OpenLetter?

    /// The board's list is on screen in a visible panel; set by its view.
    /// While false a core change only marks the board stale, and it is read
    /// when it comes back.
    @ObservationIgnored public var isOnScreen = false {
        didSet { if isOnScreen, !oldValue, stale { refresh() } }
    }

    /// The board's tab, with how many pins there are, is on screen: over the
    /// list too, so the count is kept there.
    @ObservationIgnored public var isCountOnScreen = false {
        didSet { if isCountOnScreen, !oldValue, stale || !hasLoaded { refresh() } }
    }

    // MARK: Private

    private struct Snapshot: Sendable {
        var board: Board
        var firstJunk: Int64?
    }

    @ObservationIgnored private var stale = false
    /// The newest junk message, which "Junk again" shows.
    @ObservationIgnored private var firstJunkID: Int64?
    /// Bumped by every local change to the groups; a read made under an
    /// older version is stale.
    @ObservationIgnored private var version = 0
    @ObservationIgnored private var reading = false
    @ObservationIgnored private var readRequested = false
    @ObservationIgnored private var letters = LetterCache(capacity: 16)
    @ObservationIgnored private var lettersLoading: Set<Int64> = []
    @ObservationIgnored private var letterEpoch = 0

    public init(core: any MailCore, worker: any CoreWorker, list: CatchUpModel) {
        self.core = core
        self.worker = worker
        self.list = list
        list.feed.onChange { [weak self] in self?.coreChanged() }
    }

    // MARK: Derived

    /// Dated pins, then undated ones, as the board lists them.
    public var rows: [MailRow] { dated + undated }
    public var selectedRow: MailRow? { selectedID.flatMap(row(id:)) }

    public func row(id: Int64) -> MailRow? {
        dated.first { $0.id == id } ?? undated.first { $0.id == id }
    }

    /// What the board says in place of its groups when it has none.
    public var emptyText: String? {
        guard dated.isEmpty, undated.isEmpty else { return nil }
        if let problem { return problem }
        return hasLoaded ? "Nothing pinned." : nil
    }

    /// "Junk again · N" is offered: there is junk, and none of it unseen.
    public var offersJunkAgain: Bool { junk > 0 && list.counts.junkUnseen == 0 }

    /// A pin: flagged mail out of the inbox, not junk, not erased.
    public static func isPinned(_ row: MailRow) -> Bool {
        row.flagged && row.place != .inbox && row.place != .junk && row.place != .trash
    }

    // MARK: Life cycle

    /// The board was shown (Tab, or the mat emptied): read it. The selection
    /// starts at the top again and the list goes back to unseen junk only.
    public func reload() {
        if list.showsAllJunk { list.showsAllJunk = false }
        select(rows.first?.id)
        refresh()
    }

    /// The board's view came on screen (also after a letter it opened was
    /// closed): read it unless a read is already on its way; the selection
    /// stays.
    public func appeared() {
        if list.showsAllJunk { list.showsAllJunk = false }
        if !reading { refresh() }
    }

    /// The panel was hidden: a pin opened on its own is closed, so the next
    /// show is the board, and nothing is read until it is shown again.
    public func panelHidden() {
        isOnScreen = false
        isCountOnScreen = false
        close()
    }

    // MARK: Commands

    public func handle(_ command: PanelCommand) -> Bool {
        if let opened { return handleOpened(command, opened.row) }
        switch command {
        case .next: return move(by: 1)
        case .previous: return move(by: -1)
        case .open: return openSelected()
        case .junkAgain: return junkAgain()
        default: return false
        }
    }

    /// A pin opened from elsewhere (a search result): on its own, with the
    /// board's actions, as if opened here; Esc goes back to where it was.
    public func open(_ row: MailRow) {
        openAlone(row)
    }

    /// A click on a pin: selected and opened on its own.
    public func click(_ id: Int64) {
        guard opened == nil, let row = row(id: id) else { return }
        select(id)
        openAlone(row)
    }

    public var actions: ActionSet {
        if let opened { return Self.letterActions(for: opened.row) }
        var actions: [PanelAction] = []
        if offersJunkAgain { actions.append(PanelAction("Junk again · \(junk)", command: .junkAgain)) }
        if !list.rows.isEmpty { actions.append(PanelAction("Back to the mat", key: "Tab", command: .tab)) }
        return ActionSet(actions)
    }

    public var caption: PanelCaption? {
        guard let opened else { return nil }
        let row = opened.row
        guard Self.isPinned(row) else { return PanelCaption("Put away", escape: "back") }
        let until = row.until.map { " · until \(UntilLabel.string(for: $0))" } ?? ""
        return PanelCaption("On the board\(until)", escape: "back")
    }

    public var openLetter: OpenLetter? { opened }

    /// The opened letter's buttons: a pin's, or a put-away letter's.
    static func letterActions(for row: MailRow) -> ActionSet {
        guard isPinned(row) else {
            return ActionSet([PanelAction("Reply", key: "R", command: .reply),
                              PanelAction("Pin", key: "P", command: .pin),
                              PanelAction("Back on the mat", key: "M", command: .backOnMat)])
        }
        let note = row.until.map { "It comes down by itself after \(UntilLabel.string(for: $0))." }
            ?? "It stays until you take it down."
        return ActionSet([PanelAction("Take down and put away", key: "⌫", command: .putAway, prominent: true),
                          PanelAction("Reply", key: "R", command: .reply),
                          PanelAction("Erase", key: "⇧⌫", command: .erase)], note: note)
    }

    // MARK: Pinning

    /// P on a mat row (the list's selection, or the letter a notification
    /// opened) or on a put-away letter (a search result): pins it. False
    /// when it cannot be pinned (junk, erased mail, a pin already).
    public func pin(_ row: MailRow) -> Bool {
        guard row.place == .inbox || row.place == .archive, !Self.isPinned(row) else { return false }
        let fromSingle = list.single?.id == row.id
        let listed = list.takeOff(row.id)
        let onMat = row.place == .inbox
        let text = row.until.map { "Pinned until \(UntilLabel.string(for: $0)). It comes down by itself after that." }
            ?? "Pinned. It stays on the board until you take it down."
        perform([.pin], on: row.ids, toast: text) { [weak self] entry in
            guard let self else { return false }
            self.removeLocally(row.id)
            if onMat {
                // Back on the mat as it was, flag included.
                self.inverse((row.flagged ? [] : [.setFlagged(false)]) + [.restore], on: row.ids, entry)
                self.panel?.showList()
                self.list.putBack(listed ?? row)
            } else {
                self.inverse([.setFlagged(false), .putAway], on: row.ids, entry)
                self.panel?.showList()
                self.openAlone(row)
            }
            self.list.say("Taken back.", canTakeBack: false)
            self.changedLocally()
            return true
        }
        if fromSingle { list.finishSingleLetter() }
        changedLocally()
        return true
    }

    // MARK: The opened letter

    private func handleOpened(_ command: PanelCommand, _ row: MailRow) -> Bool {
        switch command {
        case .escape:
            close()
            return true
        case .putAway:
            guard Self.isPinned(row) else { return false }
            takeDown(row)
            return true
        case .erase:
            erase(row)
            return true
        case .backOnMat:
            backOnMat(row)
            return true
        case .pin:
            guard pin(row) else { return false }
            close()
            return true
        case .copyCode:
            // Copied only: a pin stays where it is (the prototype's copy on
            // a letter that is not on the mat).
            guard let code = row.code else { return false }
            list.copyCode(code)
            return true
        default:
            return false
        }
    }

    /// ⌫ on an opened pin: unflagged and put away in one go.
    private func takeDown(_ row: MailRow) {
        close()
        removeLocally(row.id)
        perform([.takeDown], on: row.ids, toast: "Taken down and put away.") { [weak self] entry in
            self?.pinAgain(row, entry) ?? false
        }
        changedLocally()
    }

    /// ⇧⌫: to Trash. Taking it back pins it again (never a restore onto the
    /// mat), or puts a put-away letter away again.
    private func erase(_ row: MailRow) {
        let pinned = Self.isPinned(row)
        close()
        removeLocally(row.id)
        perform([.erase], on: row.ids, toast: "Erased for good.") { [weak self] entry in
            guard let self else { return false }
            if pinned { return self.pinAgain(row, entry) }
            return self.awayAgain(row, entry)
        }
        changedLocally()
    }

    /// M: back on the mat, unflagged, and shown there.
    private func backOnMat(_ row: MailRow) {
        let pinned = Self.isPinned(row)
        close()
        removeLocally(row.id)
        perform((row.flagged ? [.setFlagged(false)] : []) + [.restore], on: row.ids,
                toast: "Back on the mat.") { [weak self] entry in
            guard let self else { return false }
            self.list.takeOff(row.id)
            if pinned { return self.pinAgain(row, entry) }
            return self.awayAgain(row, entry)
        }
        panel?.showList()
        list.show(row.id)
        changedLocally()
    }

    /// Takes back an action on a pin: pinned again, the board shown with it
    /// selected.
    private func pinAgain(_ row: MailRow, _ entry: TakeBack.Entry) -> Bool {
        inverse([.pin], on: row.ids, entry)
        panel?.showBoard()
        var pinned = row
        pinned.flagged = true
        pinned.place = .archive
        insertLocally(pinned)
        select(row.id)
        list.say("Taken back.", canTakeBack: false)
        return true
    }

    /// Takes back an action on a put-away letter: away again, open on its
    /// own as it was.
    private func awayAgain(_ row: MailRow, _ entry: TakeBack.Entry) -> Bool {
        inverse([.putAway], on: row.ids, entry)
        panel?.showList()
        openAlone(row)
        list.say("Taken back.", canTakeBack: false)
        return true
    }

    private func openSelected() -> Bool {
        guard let row = selectedRow else { return false }
        openAlone(row)
        return true
    }

    private func openAlone(_ row: MailRow) {
        if let cached = letters[row.id] {
            opened = OpenLetter(row: row, letter: .loaded(cached))
        } else {
            opened = OpenLetter(row: row, letter: .loading)
            loadLetter(row.id)
        }
    }

    private func close() {
        if opened != nil { opened = nil }
    }

    private func loadLetter(_ id: Int64) {
        guard lettersLoading.insert(id).inserted else { return }
        let core = self.core
        let epoch = letterEpoch
        worker.submit({ Result { try core.letter(id: id) } }) { [weak self] result in
            guard let self, epoch == self.letterEpoch else { return }
            self.lettersLoading.remove(id)
            switch result {
            case .success(let letter):
                self.letters[id] = letter
                if self.opened?.row.id == id, self.opened?.letter != .loaded(letter) { self.opened?.letter = .loaded(letter) }
            case .failure(let error):
                if self.opened?.row.id == id { self.opened?.letter = .failed(CatchUpModel.describe(error)) }
            }
        }
    }

    // MARK: "Junk again"

    /// Every junk message at the end of the list, the newest one open.
    private func junkAgain() -> Bool {
        guard offersJunkAgain else { return false }
        list.showsAllJunk = true
        panel?.showList()
        if let id = firstJunkID { list.show(id) }
        return true
    }

    // MARK: Selection

    private func move(by step: Int) -> Bool {
        let all = rows
        guard !all.isEmpty else { return false }
        let current = selectedID.flatMap { id in all.firstIndex { $0.id == id } }
        let target = current.map { min(max($0 + step, 0), all.count - 1) } ?? 0
        guard target != current else { return false }
        select(all[target].id)
        return true
    }

    private func select(_ id: Int64?) {
        if selectedID != id { selectedID = id }
        // Read ahead, so Enter shows the text in the same frame.
        if let id, letters[id] == nil { loadLetter(id) }
    }

    // MARK: Reading

    private func coreChanged() {
        letters = LetterCache(capacity: 16)
        lettersLoading = []
        letterEpoch += 1
        if let id = opened?.row.id { loadLetter(id) }
        if isOnScreen || isCountOnScreen { refresh() } else { stale = true }
    }

    /// After a local action: read again if on screen (the core's answer
    /// confirms what is shown), else when it is shown.
    private func changedLocally() {
        if isOnScreen || isCountOnScreen { refresh() } else { stale = true }
        // A pin opened from the results: they show its new place.
        panel?.search.refresh()
    }

    private func refresh() {
        stale = false
        if reading {
            readRequested = true
            return
        }
        reading = true
        readRequested = false
        let asked = version
        let core = self.core
        let limit = Self.limit
        worker.submit({ () -> Result<Snapshot, any Error> in
            Result {
                var board = try core.board(limit: limit)
                board.dated = MailRow.mergingCopies(board.dated)
                board.undated = MailRow.mergingCopies(board.undated)
                let first = board.junk > 0 ? try core.junk(limit: 1).first?.id : nil
                return Snapshot(board: board, firstJunk: first)
            }
        }) { [weak self] result in
            guard let self else { return }
            self.reading = false
            if self.readRequested || self.version != asked {
                self.refresh()
                return
            }
            switch result {
            case .success(let snapshot):
                self.apply(snapshot)
            case .failure(let error):
                let problem = CatchUpModel.describe(error)
                if self.problem != problem { self.problem = problem }
                if !self.hasLoaded { self.hasLoaded = true }
            }
        }
    }

    private func apply(_ snapshot: Snapshot) {
        let before = rows
        let oldIndex = selectedID.flatMap { id in before.firstIndex { $0.id == id } }
        if dated != snapshot.board.dated { dated = snapshot.board.dated }
        if undated != snapshot.board.undated { undated = snapshot.board.undated }
        if junk != snapshot.board.junk { junk = snapshot.board.junk }
        firstJunkID = snapshot.firstJunk
        if problem != nil { problem = nil }
        if !hasLoaded { hasLoaded = true }
        let all = rows
        if let id = selectedID, all.contains(where: { $0.id == id }) { return }
        select(all.isEmpty ? nil : all[min(oldIndex ?? 0, all.count - 1)].id)
    }

    // MARK: Local changes

    private func removeLocally(_ id: Int64) {
        let all = rows
        guard let i = all.firstIndex(where: { $0.id == id }) else { return }
        dated.removeAll { $0.id == id }
        undated.removeAll { $0.id == id }
        version += 1
        guard selectedID == id else { return }
        let rest = rows
        select(rest.isEmpty ? nil : rest[min(i, rest.count - 1)].id)
    }

    /// Puts a pin into its group at its place: dated soonest first, then
    /// newest first; undated newest first.
    private func insertLocally(_ row: MailRow) {
        dated.removeAll { $0.id == row.id }
        undated.removeAll { $0.id == row.id }
        let newer = { (a: MailRow, b: MailRow) in a.receivedAt != b.receivedAt ? a.receivedAt > b.receivedAt : a.id > b.id }
        if let until = row.until {
            let at = dated.firstIndex { other in
                guard let o = other.until else { return true }
                return o != until ? until < o : newer(row, other)
            } ?? dated.count
            dated.insert(row, at: at)
        } else {
            undated.insert(row, at: undated.firstIndex { newer(row, $0) } ?? undated.count)
        }
        version += 1
    }

    /// Queues an undoable action, as the list does: the take-back entry
    /// first, trimmed once the core took the action; refused, the entry
    /// goes, the toast says why and both lists are read again.
    private func perform(_ actions: [MailAction], on ids: [Int64], toast: String,
                         undo: @escaping @MainActor (TakeBack.Entry) -> Bool) {
        let entry = list.takeBack.push(outcome: ActionOutcome(), undo: undo)
        let outcome = entry.outcome
        let core = self.core
        worker.submit({ () -> String? in
            do {
                for action in actions { try core.apply(action, to: ids) }
                outcome.record(true)
                return nil
            } catch {
                outcome.record(false)
                return CatchUpModel.describe(error)
            }
        }) { [weak self] refused in
            guard let self else { return }
            guard let why = refused else {
                self.list.takeBack.trim()
                return
            }
            self.list.takeBack.remove(entry)
            self.list.say("Not done: \(why)", canTakeBack: false)
            self.list.reload()
            self.changedLocally()
        }
        list.say(toast, canTakeBack: true)
    }

    /// Queues the reverse of an entry's action, only if that action went
    /// through; refused, the entry goes back on the stack.
    private func inverse(_ actions: [MailAction], on ids: [Int64], _ entry: TakeBack.Entry) {
        guard !actions.isEmpty else { return }
        let prior = entry.outcome
        let core = self.core
        worker.submit({ () -> String? in
            guard prior.succeeded == true else { return nil }
            do {
                for action in actions { try core.apply(action, to: ids) }
                return nil
            } catch {
                return CatchUpModel.describe(error)
            }
        }) { [weak self] refused in
            guard let self, let why = refused else { return }
            self.list.takeBack.restore(entry)
            self.list.say("Not taken back: \(why)", canTakeBack: false)
            self.list.reload()
            self.changedLocally()
        }
    }
}
