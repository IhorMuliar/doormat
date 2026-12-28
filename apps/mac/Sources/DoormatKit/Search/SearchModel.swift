import Foundation
import Observation
import Synchronization

/// Search across everything and the Files switch: the query, its results,
/// the "Only from" chips, and a result opened on its own. See
/// `docs/knowledge/decisions/search-and-files.md`.
///
/// Every keystroke asks the core through the worker, with no debounce (the
/// core answers a keystroke within its 20 ms budget). Each question carries
/// a serial number: a question overtaken by a newer one is skipped on the
/// worker before it reaches the core, and an answer to anything but the
/// newest question is dropped. Until the answer arrives the results on
/// screen stay (no flash of "nothing found"). The answer is turned into
/// what the table draws (`SearchItem`, marks as UTF-16 ranges) on the
/// worker too, so the main thread only assigns it.
///
/// A further page belongs to the question whose first page is on screen
/// (its query, Files mode, sender filter and serial) and to the last row
/// of that page it was asked after: an answer to anything else, a refresh
/// after a sync among them, is dropped (it would leave a gap or a row
/// twice), and every answer, stale or not, ends its own loading, so paging
/// never stops for good.
///
/// When a refresh moves the selection (the selected result left the
/// results), Enter and ⌘O, which mark an unseen mat letter seen as they
/// show it, wait as the list's keys do (`CatchUpModel.selectionGrace`).
///
/// Enter on a result, as the prototype's `openFound`: a letter on the mat
/// or in Junk is shown in the list (search cleared); a pin opens as the
/// board opens it (its actions are the board's); anything else opens on
/// its own here (`openLetter`) with its own actions. Esc goes back to the
/// results. On a file, Enter shows it in Quick Look once the core has
/// it (`preview`), ⌘S saves it to Downloads, ⌘O opens its letter.
@MainActor
@Observable
public final class SearchModel: PanelPart {
    @ObservationIgnored public let core: any MailCore
    @ObservationIgnored public let worker: any CoreWorker
    @ObservationIgnored public let list: CatchUpModel
    @ObservationIgnored public weak var panel: PanelModel?

    /// Results asked for at a time.
    public static let pageSize = 50
    /// Scrolling or moving within this many rows of the end asks for more.
    public static let pageAhead = 10

    /// What a file being fetched for Quick Look or saving is doing.
    public enum FileState: Equatable, Sendable {
        case fetching
        case failed(String)
    }

    /// A file shown in Quick Look.
    public struct Preview: Equatable, Sendable {
        public var id: Int64
        public var name: String
        public var url: URL
    }

    /// What is typed in the search field.
    public private(set) var query = ""
    /// Files mode is on.
    public private(set) var files = false
    /// The "Only from" chip that is on: that sender's address.
    public private(set) var sender: String?
    /// The results on screen, newest first.
    public private(set) var items: [SearchItem] = []
    /// The selected result's id.
    public private(set) var selectedID: Int64?
    /// The senders with the most matches (messages or files), for the chips.
    public private(set) var senders: [SenderCount] = []
    /// The results on screen answer what is typed now (until then, the
    /// empty sentence is not shown).
    public private(set) var answered = false
    /// More results may follow the last one.
    public private(set) var hasMore = false
    /// Search itself failed: why, in place of the results.
    public private(set) var problem: String?
    /// Files being fetched, or that could not be fetched.
    public private(set) var fileStates: [Int64: FileState] = [:]
    /// The file shown in Quick Look.
    public private(set) var preview: Preview?
    /// A result opened on its own.
    public private(set) var opened: OpenLetter?
    /// The search field should keep the keys over the list: `/`, a click
    /// into it, typing or the Files switch asked for it, and nothing has
    /// cleared the search or left the field since (see
    /// `PanelModel.wantsSearchFocus`).
    public private(set) var fieldWanted = false
    /// Where ⌘S saves (tests use a folder of their own).
    @ObservationIgnored public var downloadsFolder: URL = Downloads.folder

    /// The serial of the newest question, read on the worker to skip
    /// questions already overtaken.
    @ObservationIgnored private let newest = Newest()
    @ObservationIgnored private var serial = 0
    /// The serial whose first page is on screen.
    @ObservationIgnored private var shownSerial = 0
    /// The page request on its way, if any (its own number).
    @ObservationIgnored private var loadingPage: Int?
    @ObservationIgnored private var pageNumber = 0
    /// Enter and ⌘O wait until then (a refresh moved the selection).
    @ObservationIgnored private var heldUntil: TimeInterval = 0
    @ObservationIgnored private var letterSerial = 0
    /// What to do with a file once the core has fetched it.
    @ObservationIgnored private var wanted: [Int64: Set<FileIntent>] = [:]

    private enum FileIntent: Hashable { case preview, save }

    public init(core: any MailCore, worker: any CoreWorker, list: CatchUpModel) {
        self.core = core
        self.worker = worker
        self.list = list
        list.feed.onChange { [weak self] in self?.coreChanged() }
        list.feed.onFile { [weak self] id, outcome in self?.fileArrived(id, outcome) }
    }

    /// The results are on screen: something is typed, or Files is on.
    public var isActive: Bool { !query.trimmingCharacters(in: .whitespaces).isEmpty || files }

    /// The selected result.
    public var selected: SearchItem? {
        guard let selectedID else { return nil }
        return items.first { $0.id == selectedID }
    }

    /// The chips: shown when two or more senders match.
    public var chips: [SenderCount] { senders.count > 1 ? Array(senders.prefix(4)) : [] }

    /// The sentence in place of the results, if any.
    public var emptyText: String? {
        if let problem { return problem }
        guard answered, items.isEmpty else { return nil }
        return "Nothing found for \"\(query)\". The start of a word is enough."
    }

    /// The search field's text changed: the results for it, the chip
    /// filter off, the first result selected.
    public func setQuery(_ text: String) {
        guard text != query else { return }
        if !fieldWanted { fieldWanted = true }
        query = text
        sender = nil
        restart()
    }

    public func toggleFiles() {
        if !fieldWanted { fieldWanted = true }
        files.toggle()
        sender = nil
        restart()
    }

    /// A chip: only that sender's results, or all again.
    public func toggleSender(_ email: String) {
        sender = sender?.caseInsensitiveCompare(email) == .orderedSame ? nil : email
        restart()
    }

    /// Esc, Tab or going elsewhere: the query and Files are cleared, and
    /// with them the chips, Quick Look and a result opened on its own.
    public func clear() {
        query = ""
        files = false
        sender = nil
        if fieldWanted { fieldWanted = false }
        closeLetter()
        restart()
    }

    /// The field took the keys (a click into it, `/`).
    public func fieldFocused() {
        if !fieldWanted { fieldWanted = true }
    }

    /// The field gave the keys up (Esc or an arrow over the list, a click
    /// anywhere else).
    public func fieldLeft() {
        if fieldWanted { fieldWanted = false }
    }

    /// The panel hid: a result opened on its own and Quick Look close, so
    /// the next show is the results; what is typed stays. With nothing
    /// typed the field gives the keys up, so the next show on the list has
    /// its keys.
    public func panelHidden() {
        if !isActive { fieldLeft() }
        closeLetter()
        if preview != nil { preview = nil }
    }

    /// Closes a result opened on its own, if one is (before a take-back).
    public func closeOpened() {
        closeLetter()
    }

    /// Something was done elsewhere to mail the results may show (the
    /// board took down a pin opened from them): the same question again.
    public func refresh() {
        guard isActive else { return }
        ask(limit: max(Self.pageSize, given), keep: selectedID)
    }

    // MARK: Keys

    @discardableResult
    public func handle(_ command: PanelCommand) -> Bool {
        if opened != nil { return handleLetter(command) }
        if preview != nil, command == .escape || command == .open {
            preview = nil
            return true
        }
        switch command {
        case .escape:
            guard isActive else { return false }
            clear()
            return true
        case .next: return move(by: 1)
        case .previous: return move(by: -1)
        case .open:
            guard let item = selected else { return false }
            if item.isFile { showFile(item) } else {
                guard !held(item.row) else { return false }
                open(item.row)
            }
            return true
        case .openMessage:
            guard let item = selected, !held(item.row) else { return false }
            open(item.row)
            return true
        case .save:
            guard let item = selected, item.isFile else { return false }
            want(.save, item)
            return true
        case .copyCode:
            guard let item = selected, item.row.code != nil else { return false }
            copyCode(item.id)
            return true
        default:
            return false
        }
    }

    /// A click on a result: selected and opened, as Enter does.
    public func click(_ id: Int64) {
        guard items.contains(where: { $0.id == id }) else { return }
        heldUntil = 0
        select(id)
        _ = handle(.open)
    }

    /// Opening `row` would mark an unseen mat letter seen, and a refresh
    /// has just moved the selection onto it.
    private func held(_ row: MailRow) -> Bool {
        row.place == .inbox && !row.seen && list.now() < heldUntil
    }

    /// The table shows the row at `index`: near the end, more are asked for.
    public func reached(_ index: Int) {
        if index >= items.count - Self.pageAhead { loadMore() }
    }

    /// The link chip: the URL to open in the browser (http and https only,
    /// as links in a letter); the letter stays where it is.
    public func linkURL(_ id: Int64) -> URL? {
        guard let chip = items.first(where: { $0.id == id })?.link, let url = URL(string: chip.url),
              let scheme = url.scheme?.lowercased(), scheme == "https" || scheme == "http" else { return nil }
        return url
    }

    /// The code chip: the code goes to the pasteboard; the letter stays
    /// where it is.
    public func copyCode(_ id: Int64) {
        guard let code = items.first(where: { $0.id == id })?.row.code else { return }
        list.copyCode(code)
    }

    public var actions: ActionSet {
        if let opened { return Self.letterActions(for: opened.row) }
        guard let item = selected, item.isFile else { return .none }
        return ActionSet([PanelAction("Quick Look", key: "Enter", command: .open, prominent: true),
                          PanelAction("Save to Downloads", key: "⌘S", command: .save),
                          PanelAction("Open its letter", key: "⌘O", command: .openMessage)])
    }

    public var caption: PanelCaption? {
        if let opened { return Self.letterCaption(for: opened.row) }
        guard isActive else { return nil }
        if let preview { return PanelCaption(preview.name, escape: "close") }
        let n = "\(items.count)\(hasMore ? "+" : "")"
        let typed = !query.trimmingCharacters(in: .whitespaces).isEmpty
        let title = files ? (typed ? "Files · \(n)" : (hasMore ? "All files" : "All files · \(n)")) : "Found · \(n)"
        return PanelCaption(title, escape: "clear")
    }

    public var openLetter: OpenLetter? { opened }

    // MARK: Asking the core

    /// Where the next page starts, and how many rows the core has given:
    /// not `items`' own, from which second copies of a file are left out.
    @ObservationIgnored private var cursor: PageAfter?
    @ObservationIgnored private var given = 0

    /// The files without second copies: one of the owner's accounts forwards
    /// to another and both keep the mail, so its files come twice. A copy is
    /// the same mail (its `Message-ID`, sender and subject, all of which
    /// forwarding keeps) in another account, with a file of the same name
    /// and size; the newest is shown. The `Message-ID` alone is the sender's
    /// to choose, so another recipient could reuse it. Name, size and sender
    /// alone are not enough: every calendar invite is an "invite.ics" of one
    /// size, and anyone can send a file that looks like another. Junk never
    /// hides a file and is never hidden.
    nonisolated static func withoutCopies(_ items: [SearchItem], of shown: [SearchItem] = []) -> [SearchItem] {
        struct Key: Hashable { var mail: String, sender: String, subject: String, name: String, size: Int64 }
        func key(_ item: SearchItem) -> Key? {
            guard let file = item.file, let mail = item.messageID, item.row.place != .junk else { return nil }
            return Key(mail: mail, sender: item.row.senderEmail.lowercased(), subject: item.row.subject,
                       name: file.name, size: file.size)
        }
        var account: [Key: Int64] = [:]
        for item in shown { if let k = key(item), account[k] == nil { account[k] = item.row.accountID } }
        return items.filter { item in
            guard let k = key(item) else { return true }
            guard let first = account[k] else {
                account[k] = item.row.accountID
                return true
            }
            return first == item.row.accountID
        }
    }

    /// A new question: the first page of what is typed now.
    private func restart() {
        preview = nil
        loadingPage = nil
        guard isActive else {
            serial += 1
            newest.set(serial)
            if !items.isEmpty { items = [] }
            if !senders.isEmpty { senders = [] }
            selectedID = nil
            answered = false
            hasMore = false
            problem = nil
            return
        }
        ask(limit: Self.pageSize, keep: nil)
    }

    /// The core changed something: the same question again, as many rows
    /// as are loaded, keeping the selection; an opened letter read again.
    private func coreChanged() {
        if let opened { readLetter(opened.row, keepShown: true) }
        guard isActive else { return }
        ask(limit: max(Self.pageSize, given), keep: selectedID)
    }

    private struct Answer: Sendable {
        var items: [SearchItem]
        var senders: [SenderCount]?
        var full: Bool
    }

    private enum Reply: Sendable {
        case answer(Answer)
        case failed(String)
        case skipped
    }

    /// Asks for the first page. `keep`: the selection to keep if it is
    /// still there (a refresh); nil selects the first result.
    private func ask(limit: Int, keep: Int64?) {
        serial += 1
        let mine = serial
        newest.set(mine)
        // A page on its way belongs to the first page being replaced.
        loadingPage = nil
        let job = question(after: nil, limit: limit, mine: mine)
        worker.submit(job) { [weak self] reply in
            guard let self, self.serial == mine else { return }
            switch reply {
            case .skipped:
                return
            case .failed(let why):
                self.items = []
                self.senders = []
                self.selectedID = nil
                self.hasMore = false
                self.problem = why
                self.answered = true
            case .answer(var answer):
                self.cursor = answer.items.last?.after
                self.given = answer.items.count
                answer.items = Self.withoutCopies(answer.items)
                if self.problem != nil { self.problem = nil }
                if self.items != answer.items { self.items = answer.items }
                if let senders = answer.senders, self.senders != senders { self.senders = senders }
                self.hasMore = answer.full
                self.answered = true
                self.shownSerial = mine
                let keepID = keep.flatMap { id in answer.items.contains { $0.id == id } ? id : nil }
                let chosen = keepID ?? answer.items.first?.id
                if keep != nil, keepID == nil, chosen != nil, chosen != self.selectedID {
                    // A refresh moved the selection, not the owner.
                    self.heldUntil = self.list.now() + CatchUpModel.selectionGrace
                }
                self.selectedID = chosen
                if let preview = self.preview, !answer.items.contains(where: { $0.id == preview.id }) { self.preview = nil }
            }
        }
    }

    /// The next page, after the last result of the first page on screen
    /// (only once the newest question's first page is there).
    private func loadMore() {
        guard hasMore, loadingPage == nil, answered, shownSerial == serial, let cursor else { return }
        pageNumber += 1
        let page = pageNumber
        loadingPage = page
        let mine = serial
        let job = question(after: cursor, limit: Self.pageSize, mine: mine)
        worker.submit(job) { [weak self] reply in
            guard let self else { return }
            // Every answer ends its own loading, stale or not.
            if self.loadingPage == page { self.loadingPage = nil }
            // Only for the question and the rows it was asked after.
            guard self.serial == mine, self.shownSerial == mine, self.cursor == cursor else { return }
            guard case .answer(let answer) = reply else {
                self.hasMore = false
                return
            }
            let known = Set(self.items.map(\.id))
            let fresh = Self.withoutCopies(answer.items.filter { !known.contains($0.id) }, of: self.items)
            if !fresh.isEmpty { self.items.append(contentsOf: fresh) }
            self.hasMore = answer.full && answer.items.last?.after != cursor
            self.cursor = answer.items.last?.after ?? cursor
            self.given += answer.items.count
            // A page of nothing but copies moves no row, so nothing would
            // ask for the one after it.
            if fresh.isEmpty { self.loadMore() }
        }
    }

    /// The worker's half of a question, skipped when a newer one was asked.
    private func question(after: PageAfter?, limit: Int, mine: Int) -> @Sendable () -> Reply {
        let core = self.core
        let newest = self.newest
        let q = query
        let files = self.files
        let sender = self.sender
        return {
            guard newest.get() == mine else { return .skipped }
            do {
                if files {
                    let page = try core.searchFilesPage(q, sender: sender, after: after, limit: limit)
                    return .answer(Answer(items: page.files.map(SearchItem.init(file:)),
                                          senders: after == nil ? page.senders : nil, full: page.files.count >= limit))
                }
                let page = try core.search(q, sender: sender, after: after, limit: limit)
                return .answer(Answer(items: page.hits.map(SearchItem.init(hit:)),
                                      senders: after == nil ? page.senders : nil, full: page.hits.count >= limit))
            } catch {
                return .failed(CatchUpModel.describe(error))
            }
        }
    }

    // MARK: Moving and opening

    private func select(_ id: Int64?) {
        if selectedID != id { selectedID = id }
    }

    private func move(by step: Int) -> Bool {
        guard !items.isEmpty else { return false }
        heldUntil = 0
        preview = nil
        let current = selectedID.flatMap { id in items.firstIndex { $0.id == id } }
        let target = current.map { min(max($0 + step, 0), items.count - 1) } ?? 0
        select(items[target].id)
        reached(target)
        return true
    }

    /// A message as Enter opens it: on the mat or in Junk, in the list;
    /// anything else, on its own.
    private func open(_ row: MailRow) {
        if row.place == .inbox || row.place == .junk {
            clear()
            panel?.showList()
            if row.place == .junk, row.seen { list.showsAllJunk = true }
            list.show(row.id)
        } else if BoardModel.isPinned(row), let board = panel?.board {
            // A pin is the board's, wherever it is opened from.
            preview = nil
            closeLetter()
            board.open(row)
        } else {
            preview = nil
            readLetter(row, keepShown: false)
        }
    }

    /// Reads a letter opened on its own; `keepShown` leaves the one on
    /// screen until the new text arrives (a refresh).
    private func readLetter(_ row: MailRow, keepShown: Bool) {
        letterSerial += 1
        let mine = letterSerial
        if !keepShown { opened = OpenLetter(row: row, letter: .loading) }
        let core = self.core
        let id = row.id
        worker.submit({ () -> Result<Letter, any Error> in Result { try core.letter(id: id) } }) { [weak self] result in
            guard let self, self.letterSerial == mine, var open = self.opened, open.row.id == id else { return }
            switch result {
            case .success(let letter):
                open.row = letter.row
                open.letter = .loaded(letter)
            case .failure(let error):
                if keepShown { return }
                open.letter = .failed(CatchUpModel.describe(error))
            }
            if self.opened != open { self.opened = open }
        }
    }

    private func closeLetter() {
        letterSerial += 1
        if opened != nil { opened = nil }
    }

    // MARK: A result opened on its own

    /// The prototype's `sheetLetter` for a letter that is not on the mat.
    static func letterActions(for row: MailRow) -> ActionSet {
        let back = PanelAction("Back on the mat", key: "M", command: .backOnMat)
        switch kind(of: row) {
        case .erased: return ActionSet([back])
        case .pinned: return ActionSet([PanelAction("Reply", key: "R", command: .reply), back])
        case .putAway:
            return ActionSet([PanelAction("Reply", key: "R", command: .reply), PanelAction("Pin", key: "P", command: .pin), back])
        }
    }

    static func letterCaption(for row: MailRow) -> PanelCaption {
        let title: String
        switch kind(of: row) {
        case .erased: title = "Erased"
        case .pinned: title = "On the board" + (row.until.map { " · until \(UntilLabel.string(for: $0))" } ?? "")
        case .putAway: title = row.place == .junk ? "Junk" : row.place == .inbox ? "On the mat" : "Put away"
        }
        return PanelCaption(title, escape: "back")
    }

    private enum Kind { case putAway, pinned, erased }
    private enum Undone: Sendable { case done, skipped, failed(String) }

    private static func kind(of row: MailRow) -> Kind {
        if row.place == .trash { return .erased }
        if row.flagged, row.place != .inbox { return .pinned }
        return .putAway
    }

    private func handleLetter(_ command: PanelCommand) -> Bool {
        guard let open = opened else { return false }
        switch command {
        case .escape:
            closeLetter()
            return true
        case .copyCode:
            guard let code = open.row.code else { return false }
            list.copyCode(code)
            return true
        case .backOnMat:
            guard open.row.place != .inbox, open.row.place != .junk else { return false }
            backOnMat(open.row)
            return true
        case .pin:
            guard Self.kind(of: open.row) == .putAway, open.row.place != .inbox, open.row.place != .junk,
                  let board = panel?.board, board.pin(open.row) else { return false }
            closeLetter()
            if isActive { ask(limit: max(Self.pageSize, given), keep: selectedID) }
            return true
        default:
            return false
        }
    }

    /// M: the letter goes back on the mat (a pin is unflagged first), the
    /// list shows it, and Z puts it back where it was.
    private func backOnMat(_ row: MailRow) {
        let kind = Self.kind(of: row)
        let ids = row.ids
        let core = self.core
        let outcome = ActionOutcome()
        let entry = list.takeBack.push(outcome: outcome) { [weak self] entry in
            self?.undoBackOnMat(row, kind, entry) ?? false
        }
        closeLetter()
        clear()
        panel?.showList()
        list.say("Back on the mat.", canTakeBack: true)
        worker.submit({ () -> String? in
            do {
                if kind == .pinned { try core.apply(.setFlagged(false), to: ids) }
                try core.apply(.restore, to: ids)
                outcome.record(true)
                return nil
            } catch {
                outcome.record(false)
                return CatchUpModel.describe(error)
            }
        }) { [weak self] why in
            guard let self else { return }
            if let why {
                self.list.takeBack.remove(entry)
                self.list.say("Not done: \(why)", canTakeBack: false)
                self.list.reload()
            } else {
                self.list.takeBack.trim()
            }
        }
        list.show(row.id)
    }

    /// Z after M: off the mat again, back where it was (a pin back on the
    /// board, shown; put-away or erased mail opened on its own again).
    private func undoBackOnMat(_ row: MailRow, _ kind: Kind, _ entry: TakeBack.Entry) -> Bool {
        list.takeOff(row.id)
        let ids = row.ids
        let core = self.core
        let outcome = entry.outcome
        let inverse: MailAction = switch kind {
        case .erased: .erase
        case .pinned: .pin
        case .putAway: .putAway
        }
        worker.submit({ () -> Undone in
            // Only if going back on the mat went through.
            guard outcome.succeeded == true else { return .skipped }
            do {
                try core.apply(inverse, to: ids)
                return .done
            } catch {
                return .failed(CatchUpModel.describe(error))
            }
        }) { [weak self] result in
            guard let self, case .failed(let why) = result else { return }
            self.list.takeBack.restore(entry)
            self.list.say("Not done: \(why)", canTakeBack: false)
            self.list.reload()
        }
        list.say("Taken back.", canTakeBack: false)
        if kind == .pinned {
            panel?.showBoard()
        } else {
            readLetter(row, keepShown: false)
        }
        return true
    }

    // MARK: Files

    /// Enter on a file: Quick Look, once the core has the file.
    private func showFile(_ item: SearchItem) {
        want(.preview, item)
    }

    /// Asks for a file for Quick Look or saving: from the cache at once,
    /// else fetched (the row says "Fetching…" meanwhile).
    private func want(_ intent: FileIntent, _ item: SearchItem) {
        guard let file = item.file else { return }
        let id = file.id
        wanted[id, default: []].insert(intent)
        if fileStates[id] == .fetching { return }
        let core = self.core
        worker.submit({ () -> Result<URL?, any Error> in Result { try core.cachedFile(id: id) } }) { [weak self] result in
            guard let self else { return }
            switch result {
            case .success(let url?):
                self.fileArrived(id, .ready(url))
            case .success(nil):
                self.fileStates[id] = .fetching
                self.worker.submit({ core.fetchFile(id: id) }) { _ in }
            case .failure(let error):
                self.fileArrived(id, .failed(CatchUpModel.describe(error)))
            }
        }
    }

    /// The core fetched a file (or could not): what was asked of it is done.
    private func fileArrived(_ id: Int64, _ outcome: FileOutcome) {
        guard let intents = wanted.removeValue(forKey: id) else {
            if fileStates[id] == .fetching { fileStates[id] = nil }
            return
        }
        switch outcome {
        case .failed(let why):
            fileStates[id] = .failed(why)
            list.say(why, canTakeBack: false)
        case .ready(let url):
            if fileStates[id] != nil { fileStates[id] = nil }
            let name = items.first { $0.id == id }?.file?.name ?? url.lastPathComponent
            if intents.contains(.save) { save(url, named: name) }
            // Quick Look only while the owner is still on that file.
            if intents.contains(.preview), files, opened == nil, selectedID == id {
                preview = Preview(id: id, name: name, url: url)
            }
        }
    }

    private func save(_ url: URL, named name: String) {
        let folder = downloadsFolder
        worker.submit({ () -> Result<URL, any Error> in Result { try Downloads.save(url, named: name, into: folder) } }) { [weak self] result in
            guard let self else { return }
            switch result {
            case .success(let saved): self.list.say("Saved to Downloads as \(saved.lastPathComponent).", canTakeBack: false)
            case .failure(let error): self.list.say("Not saved: \(CatchUpModel.describe(error))", canTakeBack: false)
            }
        }
    }
}

/// The newest question's serial, shared with the worker.
private final class Newest: Sendable {
    private let value = Mutex(0)
    func set(_ v: Int) { value.withLock { $0 = v } }
    func get() -> Int { value.withLock { $0 } }
}
