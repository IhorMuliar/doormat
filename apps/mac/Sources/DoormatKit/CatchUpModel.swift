import Foundation
import Observation
import Synchronization

/// The catch-up list: mail on the mat newest first, then unseen junk, with one
/// selected row, at most one row opened in place, the take-back stack and the
/// toast. It is the behaviour of the prototype's list view
/// (`prototypes/ux-doormat.html`), without any of its drawing.
///
/// Every action changes what is on screen first and only then queues the call
/// into the core on the `CoreWorker`, so a key press never waits for the core
/// and never for the network. Reloads go through the same serial worker; a
/// reload whose answer was read before a later local change is thrown away and
/// asked again, so the list never shows a row the owner has just put away.
///
/// Selection is held by message id, never by position, so a background reload
/// that inserts new mail above keeps the same letter under the next key press.
/// When a reload does change which letter is selected (the selected one was
/// removed by a sync), every key that would change that letter is held for
/// a moment and until the list has shown the new selection (⌫, ⇧⌫, i, C on
/// the mat, P, U, and Enter on an unseen letter, which marks it seen): every
/// change is a look at that row.
///
/// A notification opens one letter on its own (`single`, the prototype's
/// `fromNotif`): the panel shows just that letter with the keys of an opened
/// row, and after an action or Esc the letter is finished and the panel
/// hides (`onSingleFinished`). Actions taken on a banner go through the same
/// paths as the keys, so they are on the take-back stack too.
@MainActor
@Observable
public final class CatchUpModel {
    /// What a key or a button asks the list to do. The key mapping lives in
    /// the app; the model only knows intents, so it is testable without
    /// AppKit and other views (search, the board) can map keys their own way.
    public enum Command: Equatable, Sendable {
        case next, previous, toggleOpen, putAway, erase, rescue, takeBack, escape
        /// C: copy the row's one-time code; a letter on the mat is put away too.
        case copyCode
    }

    /// What clicking a banner led to (see `openFromNotification`).
    public enum NotificationOpening: Equatable, Sendable {
        /// The panel was open on the list: the row is selected and open there.
        case inList
        /// The letter is shown on its own.
        case single
        /// The message has left the mat since the banner was posted; the
        /// toast says where it went.
        case notThere
    }

    /// The short message at the bottom of the panel (now shared by every
    /// part, see `Toaster`).
    public typealias Toast = DoormatKit.Toast

    /// The opened row's readable text, as far as it has arrived.
    public enum LetterState: Equatable, Sendable {
        case loading
        case loaded(Letter)
        case failed(String)
    }

    /// How many actions Z can take back, oldest dropped first.
    public static let undoLimit = TakeBack.limit
    /// How long the keys that change the selected letter are held after a
    /// reload moved the selection.
    public static let selectionGrace: TimeInterval = 0.4

    // MARK: State the views draw

    /// Mat rows (newest first), then junk rows (newest first).
    public private(set) var rows: [MailRow] = []
    public private(set) var selectedID: Int64?
    /// The row opened in place under itself, if any.
    public private(set) var openID: Int64?
    public private(set) var letter: LetterState?
    /// The panel's toast, shared with the other parts.
    public var toast: Toast? { toaster.toast }
    /// The numbers for the status item and the section captions. Taken from
    /// the core with every reload and adjusted at once by local actions.
    public private(set) var counts = Counts(inbox: 0, junkUnseen: 0)
    /// A sync problem worth showing ("offline", "password refused"); nil while
    /// syncing works. Kept apart from `syncState` so busy/idle changes, which
    /// happen on every sync, do not redraw anything.
    public private(set) var syncProblem: String?
    /// The list has never been read: why; shown in place of the list.
    public private(set) var loadProblem: String?
    /// Reading the list failed after it had been shown: the list stays as it
    /// was (nothing is yanked away) and the caption says why.
    public private(set) var listProblem: String?
    /// False until the first list has arrived; the empty state waits for it.
    public private(set) var hasLoaded = false
    /// The letter a notification opened, shown on its own; nil for the list.
    public private(set) var single: MailRow?
    /// The end of the list holds every junk message, seen or not, instead
    /// of only the unseen ones (the board's "Junk again"). Set and cleared
    /// by the board; each change reads the list again.
    public var showsAllJunk = false {
        didSet { if showsAllJunk != oldValue { version += 1; reload() } }
    }

    /// The toast, the take-back stack and the core's other news, shared
    /// with the panel's other parts (see `PanelModel`).
    @ObservationIgnored public let toaster: Toaster
    @ObservationIgnored public let takeBack: TakeBack
    @ObservationIgnored public let feed: CoreFeed

    @ObservationIgnored public private(set) var syncState = SyncState(busy: false, lastSuccess: nil, error: nil)
    /// Called after `counts` or `syncState` changed, for the status item,
    /// which is AppKit and does not observe.
    @ObservationIgnored public var onStatusChange: (@MainActor (Counts, SyncState) -> Void)?
    /// Called after each list from the core has been applied (measurement).
    @ObservationIgnored public var onReloaded: (@MainActor () -> Void)?
    /// The single letter is done with (acted on, Esc, or gone): the panel
    /// hides and focus goes back to the app the owner was in.
    @ObservationIgnored public var onSingleFinished: (@MainActor () -> Void)?
    /// A take-back or another part put a row back on the list: the panel
    /// shows the list, so the owner sees it come back (the prototype's
    /// undo shows where the mail went back to).
    @ObservationIgnored public var onRowReturned: (@MainActor () -> Void)?
    /// Mail the core says just arrived, and when its callback was heard.
    @ObservationIgnored public var onArrivals: (@MainActor ([MailRow], TimeInterval) -> Void)?
    /// Called after anything that can change whether a message is still
    /// waiting (on the mat, unread): a reload, a local action, an opened
    /// letter. The announcer checks its banners then.
    @ObservationIgnored public var onMailChanged: (@MainActor () -> Void)?

    // MARK: Private

    /// What an entry on the take-back stack undoes; the entry keeps the row
    /// as it was before, place and seen state included, and the outcome of
    /// the action it undoes, which its inverse waits for.
    private enum UndoKind { case putAway, erase, junkSeen, rescue }
    /// How a queued core call ended, as the model hears of it.
    private enum Sent: Sendable { case done, failed(String), skipped }

    /// The core and the worker, shared with the panel's other parts.
    public let core: any MailCore
    public let worker: any CoreWorker
    private let limit: Int
    /// The model's monotonic clock, which other parts' holds share.
    let now: @Sendable () -> TimeInterval
    private let copyText: @MainActor (String) -> Void
    /// True once a list has come from the core.
    @ObservationIgnored private var listedOnce = false
    /// Bumped by every local change to `rows`; a reload read under an older
    /// version is stale.
    @ObservationIgnored private var version = 0
    @ObservationIgnored private var reloading = false
    @ObservationIgnored private var reloadRequested = false
    @ObservationIgnored private var letters = LetterCache(capacity: 32)
    @ObservationIgnored private var lettersLoading: Set<Int64> = []
    /// Destructive keys are held until this time (see `selectionGrace`).
    @ObservationIgnored private var heldUntil: TimeInterval = 0
    /// A selection a reload chose that the list has not shown yet.
    @ObservationIgnored private var selectionAwaitingDisplay: Int64?
    /// A message `show` was asked for before a read listed it.
    @ObservationIgnored private var pendingShow: Int64?
    /// Bumped when the core says letters may have changed; a letter read
    /// under an older epoch is not cached.
    @ObservationIgnored private var letterEpoch = 0

    /// - Parameters:
    ///   - limit: the most rows asked of the core.
    ///   - toastDuration: how long the toast and its "Take back" stay.
    ///   - now: a monotonic clock in seconds (tests pass their own).
    ///   - copyText: puts a one-time code on the pasteboard (the app's
    ///     pasteboard writer; tests record it).
    ///   - toaster, takeBack, feed: the panel's shared ones; made here
    ///     when not given (`toastDuration` is then the toasts' duration).
    public init(
        core: any MailCore, worker: any CoreWorker = SerialCoreWorker(),
        limit: Int = 500, toastDuration: Duration = .seconds(10),
        now: @escaping @Sendable () -> TimeInterval = { ProcessInfo.processInfo.systemUptime },
        copyText: @escaping @MainActor (String) -> Void = { _ in },
        toaster: Toaster? = nil, takeBack: TakeBack? = nil, feed: CoreFeed? = nil
    ) {
        self.core = core
        self.worker = worker
        self.limit = limit
        self.now = now
        self.copyText = copyText
        self.toaster = toaster ?? Toaster(duration: toastDuration)
        self.takeBack = takeBack ?? TakeBack()
        self.feed = feed ?? CoreFeed()
    }

    // MARK: Derived

    /// Index of the first junk row; `rows.count` when there is none.
    public var junkStart: Int { rows.firstIndex { $0.place == .junk } ?? rows.count }
    public var selectedRow: MailRow? { selectedID.flatMap(row(id:)) }
    /// How many actions Z would take back now (any part's).
    public var undoDepth: Int { takeBack.depth }
    /// The keys that change the selected letter do nothing now (⌫, ⇧⌫, i,
    /// C on the mat, P, U, Enter on an unseen letter): a reload just moved
    /// the selection. Other parts acting on the selection ask this too.
    public var destructiveKeysHeld: Bool { selectionAwaitingDisplay != nil || now() < heldUntil }

    /// The list has shown `id` as the selection (called by the table after
    /// applying it, in the same pass that commits the frame).
    public func selectionShown(_ id: Int64?) {
        if selectionAwaitingDisplay == id { selectionAwaitingDisplay = nil }
    }

    /// Waits, at most `timeout`, until every queued core call has run, so an
    /// action already shown as done reaches the core before the app quits.
    /// Returns false if the time ran out.
    public func finishPendingWork(timeout: Duration) -> Bool {
        worker.waitUntilIdle(timeout: timeout)
    }

    /// The core changed something the window shows: a reconvert can change
    /// a letter's text or links, so cached letters are dropped and the open
    /// one is read again (it stays on screen until the new one arrives).
    func coreChanged() {
        letters = LetterCache(capacity: 32)
        lettersLoading = []
        letterEpoch += 1
        if let id = openID { loadLetter(id) }
        if let id = selectedID, id != openID { loadLetter(id) }
        reload()
        feed.changed()
    }

    public func row(id: Int64) -> MailRow? {
        rows.first { $0.id == id } ?? rows.first { $0.ids.contains(id) }
    }

    // MARK: Life cycle

    /// Starts the core's background sync and reads the first list. Both run
    /// on the worker, so opening the store never costs the main thread.
    public func start() {
        let core = self.core
        let events = CoreEvents(model: self, worker: worker)
        worker.submit({
            core.start(onChange: events.changed, onState: events.state, onArrival: events.arrived,
                       onFile: events.file, onOutgoing: events.outgoing)
        }) { _ in }
        reload()
    }

    /// New mail from the core: listed by the next read, announced by whoever
    /// listens (`onArrivals`).
    func arrived(_ rows: [MailRow], heardAt: TimeInterval) {
        reload()
        onArrivals?(rows, heardAt)
    }

    /// Asks the core for a pass now, which also makes its push streams
    /// reconnect: after the Mac wakes (a wake on the same network may bring
    /// no network-change event, so a dead stream would otherwise wait for
    /// the next timed pass), each time the panel is shown, and from "Check
    /// for Mail Now". Through the worker, because the first call may wait
    /// for the store to open; the core only wakes its own thread.
    public func checkNow() {
        let core = self.core
        worker.submit({ core.syncNow() }) { _ in }
    }

    /// True when the core says it has no account to sync: the empty list
    /// then explains how to add one instead of saying the mat is clear.
    public var needsAccount: Bool { syncProblem == SyncState.noAccount }

    /// Reads the list again, keeping the selection on the same message.
    /// Calls made while one is in flight collapse into one more read.
    public func reload() {
        if reloading {
            reloadRequested = true
            return
        }
        reloading = true
        reloadRequested = false
        let asked = version
        let core = self.core
        let limit = self.limit
        let allJunk = showsAllJunk
        worker.submit({ () -> Result<CatchUp, any Error> in
            Result {
                let snapshot = try core.catchUpSnapshot(limit: limit).mergingCopies()
                guard allJunk else { return snapshot }
                // The mat as read, then every junk message.
                let mat = snapshot.rows.filter { $0.place != .junk }
                return CatchUp(rows: mat + (try core.junk(limit: limit)), counts: snapshot.counts)
            }
        }) { [weak self] result in
            guard let self else { return }
            self.reloading = false
            if self.reloadRequested || self.version != asked {
                self.reload()
                return
            }
            switch result {
            case .success(let snapshot):
                self.listedOnce = true
                if self.listProblem != nil { self.listProblem = nil }
                self.applyList(snapshot.rows, counts: snapshot.counts)
            case .failure(let error):
                let problem = Self.describe(error)
                if self.listedOnce {
                    if self.listProblem != problem { self.listProblem = problem }
                } else {
                    if self.loadProblem != problem { self.loadProblem = problem }
                }
                if !self.hasLoaded { self.hasLoaded = true }
            }
            self.onReloaded?()
        }
    }

    // MARK: Commands

    /// Carries out a command. Returns false when it had nothing to act on;
    /// for `.escape` that means the panel itself should hide.
    @discardableResult
    public func handle(_ command: Command) -> Bool {
        if let single { return handleSingle(command, single) }
        switch command {
        case .next: return moveSelection(by: 1)
        case .previous: return moveSelection(by: -1)
        case .toggleOpen: return toggleOpen()
        case .putAway: return !destructiveKeysHeld && putAwaySelected()
        case .erase: return !destructiveKeysHeld && eraseSelected()
        case .rescue: return !destructiveKeysHeld && rescueSelected()
        case .takeBack: return takeBackNewest()
        case .copyCode: return copyCodeSelected()
        case .escape:
            guard openID != nil else { return false }
            close()
            return true
        }
    }

    /// A click on a row: select it and open it, or close it when it is the
    /// open one (the prototype's behaviour).
    public func click(_ id: Int64) {
        guard single == nil, row(id: id) != nil else { return }
        releaseHold()
        if openID == id {
            close()
        } else {
            selectedID = id
            open(id)
        }
    }

    /// The code on a row's card was clicked: what C does, on that row. Like
    /// any click it is a deliberate look at the row, so it waits for no hold.
    public func clickCode(_ id: Int64) {
        guard single == nil, row(id: id)?.code != nil else { return }
        releaseHold()
        if openID != id { close() }
        select(id)
        _ = copyCodeSelected()
    }

    public func dismissToast() {
        toaster.dismiss()
    }

    // MARK: For the panel's other parts

    /// Takes a listed row off the list because another part acted on it (a
    /// pin, an unsubscribe, the put-away of a letter just replied to): the
    /// counts follow and the selection moves on as after ⌫. The caller
    /// queues its own core call and take-back entry. Returns the row as it
    /// was, or nil when it is not listed (the single letter included).
    @discardableResult
    public func takeOff(_ id: Int64) -> MailRow? {
        guard let row = row(id: id) else { return nil }
        remove(row)
        if row.place == .junk {
            if !row.seen { counts.junkUnseen = max(0, counts.junkUnseen - 1) }
        } else {
            counts.inbox = max(0, counts.inbox - 1)
        }
        statusChanged()
        mailChanged()
        return row
    }

    /// Puts a row back into its section at its place by date, selected:
    /// another part's take-back (a pin taken back puts the letter back on
    /// the mat). Its counts follow.
    public func putBack(_ row: MailRow) {
        if let current = self.row(id: row.id) {
            rows.removeAll { $0.id == current.id }
            if current.place == .junk { counts.junkUnseen = max(0, counts.junkUnseen - 1) } else { counts.inbox = max(0, counts.inbox - 1) }
        }
        insertSorted(row)
        version += 1
        if row.place == .junk { counts.junkUnseen += 1 } else { counts.inbox += 1 }
        close()
        select(row.id)
        statusChanged()
        mailChanged()
        onRowReturned?()
    }

    /// Selects and opens a message in the list, as a click would: a search
    /// result on the mat or in Junk. When it is not listed yet (a seen junk
    /// message just brought back with `showsAllJunk`, a list still being
    /// read) it is shown as soon as a read lists it. False when there is a
    /// single letter on screen.
    @discardableResult
    public func show(_ id: Int64) -> Bool {
        guard single == nil else { return false }
        if row(id: id) != nil {
            pendingShow = nil
            reveal(id)
        } else {
            pendingShow = id
            reload()
        }
        return true
    }

    /// Ends the letter a notification opened as its own actions do (the
    /// panel hides): another part acted on it (pinned it, replied to it).
    public func finishSingleLetter() {
        guard single != nil else { return }
        finishSingle()
    }

    /// C on a letter that stays where it is (junk, an opened pin, a search
    /// result): the code goes to the pasteboard through the app's one
    /// writer, and the toast says so. Every part copies through here.
    public func copyCode(_ code: String) {
        copyText(code)
        showToast("Copied \(code)", canTakeBack: false)
    }

    /// Shows a toast as the list's own actions do (a part with no toaster
    /// of its own uses the shared one directly; this is the same).
    public func say(_ text: String, canTakeBack: Bool) {
        showToast(text, canTakeBack: canTakeBack)
    }

    // MARK: Selection and opening

    private func moveSelection(by step: Int) -> Bool {
        guard !rows.isEmpty else { return false }
        let current = selectedID.flatMap(index(of:))
        let target = current.map { min(max($0 + step, 0), rows.count - 1) } ?? 0
        close()
        guard target != current else { return false }
        releaseHold()
        select(rows[target].id)
        return true
    }

    /// The owner chose the selection themselves: nothing to hold.
    private func releaseHold() {
        heldUntil = 0
        selectionAwaitingDisplay = nil
    }

    /// Enter. Opening an unseen mat letter marks it seen, so it waits out
    /// the hold like the other keys that change the letter.
    private func toggleOpen() -> Bool {
        guard let id = selectedID else { return false }
        if openID == id {
            close()
            return true
        }
        if let row = row(id: id), row.place != .junk, !row.seen, destructiveKeysHeld { return false }
        open(id)
        return true
    }

    private func select(_ id: Int64?) {
        if selectedID != id { selectedID = id }
        if let id { prefetch(id) }
    }

    /// Opens a row in place and marks it seen. Junk is not marked seen on
    /// opening: for junk, seen means "leaves the list", which only ⌫ does.
    private func open(_ id: Int64) {
        openID = id
        if let cached = letters[id] {
            letter = .loaded(cached)
        } else {
            letter = .loading
            loadLetter(id)
        }
        var marked: [Int64]?
        if let i = index(of: id), rows[i].place != .junk, !rows[i].seen {
            rows[i].seen = true
            version += 1
            marked = rows[i].ids
        }
        if var shown = single, shown.id == id, shown.place != .junk, !shown.seen {
            shown.seen = true
            single = shown
            marked = marked ?? shown.ids
        }
        if let marked {
            send(.setSeen(true), marked)
            mailChanged()
        }
    }

    private func close() {
        if openID != nil { openID = nil }
        if letter != nil { letter = nil }
    }

    private func prefetch(_ id: Int64) {
        if letters[id] == nil { loadLetter(id) }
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
                if self.openID == id, self.letter != .loaded(letter) { self.letter = .loaded(letter) }
            case .failure(let error):
                if self.openID == id { self.letter = .failed(Self.describe(error)) }
            }
        }
    }

    // MARK: Actions

    private func putAwaySelected() -> Bool {
        guard let row = selectedRow else { return false }
        if row.place == .junk { leaveJunk(row) } else { putAway(row) }
        return true
    }

    /// ⌫ on a mat letter, wherever it is shown (the list, the single letter,
    /// a banner): off the screen at once, the core told, the take-back stack.
    private func putAway(_ row: MailRow, toast: String = "Put away. Search finds it.", byOwner: Bool = true) {
        remove(row, byOwner: byOwner)
        counts.inbox = max(0, counts.inbox - 1)
        perform(.putAway, on: row, undo: .putAway)
        showToast(toast, canTakeBack: true)
        statusChanged()
        mailChanged()
    }

    /// ⌫ on junk: seen, so it leaves the list and expires on the server.
    private func leaveJunk(_ row: MailRow) {
        remove(row)
        counts.junkUnseen = max(0, counts.junkUnseen - 1)
        perform(.setSeen(true), on: row, undo: .junkSeen)
        showToast("Junk left to go by itself.", canTakeBack: true)
        statusChanged()
        mailChanged()
    }

    private func eraseSelected() -> Bool {
        guard let row = selectedRow else { return false }
        erase(row)
        return true
    }

    /// Erase moves the mail to Trash. Taking it back returns it where it
    /// was: the mat (restore) or Junk (`.junk`).
    private func erase(_ row: MailRow) {
        remove(row)
        if row.place == .junk {
            counts.junkUnseen = max(0, counts.junkUnseen - 1)
        } else {
            counts.inbox = max(0, counts.inbox - 1)
        }
        perform(.erase, on: row, undo: .erase)
        showToast("Erased for good.", canTakeBack: true)
        statusChanged()
        mailChanged()
    }

    /// C in the list: the code goes to the pasteboard; a letter on the mat is
    /// put away with it (the prototype's "Copy code and put away"), junk only
    /// copied. Putting away waits out the hold after a sync moved the
    /// selection, like ⌫; copying junk does not change the list, so it does
    /// not wait.
    private func copyCodeSelected() -> Bool {
        guard let row = selectedRow, let code = row.code else { return false }
        if row.place == .junk {
            copyCode(code)
            return true
        }
        guard !destructiveKeysHeld else { return false }
        copyText(code)
        putAway(row, toast: "Copied \(code) and put away.")
        return true
    }

    /// Junk that is not junk goes onto the mat at its place by date, and the
    /// selection follows it. The core's restore also tells the server it is
    /// not junk; taking it back moves it to Junk again.
    private func rescueSelected() -> Bool {
        guard let junk = selectedRow, junk.place == .junk else { return false }
        var row = junk
        rows.removeAll { $0.id == row.id }
        row.place = .inbox
        insertSorted(row)
        version += 1
        counts.junkUnseen = max(0, counts.junkUnseen - 1)
        counts.inbox += 1
        close()
        select(row.id)
        perform(.restore, on: junk, undo: .rescue)
        showToast("Back on the mat, and reported as not junk.", canTakeBack: true)
        statusChanged()
        mailChanged()
        return true
    }

    /// Puts the row back as it was before the last action, in its section
    /// and with its seen state, and tells the core the reverse. The reverse
    /// runs only if the action itself went through (the worker is serial, so
    /// it knows by then); if the reverse is refused, the entry goes back on
    /// the stack.
    private func takeBackNewest() -> Bool {
        takeBack.takeBackLast()
    }

    /// Undoes one of the list's own entries: the row back as it was, then
    /// the inverse queued.
    private func undo(_ kind: UndoKind, _ row: MailRow, _ entry: TakeBack.Entry) -> Bool {
        var seenNow = row.seen
        if let current = self.row(id: row.id) {
            // Still listed (a rescue on the mat): take it out of where it is now.
            seenNow = current.seen
            rows.removeAll { $0.id == current.id }
            if current.place == .junk { counts.junkUnseen = max(0, counts.junkUnseen - 1) } else { counts.inbox = max(0, counts.inbox - 1) }
        }
        insertSorted(row)
        version += 1
        if row.place == .junk { counts.junkUnseen += 1 } else { counts.inbox += 1 }
        close()
        select(row.id)
        let inverse: MailAction = switch kind {
        case .putAway: .restore
        case .erase: row.place == .junk ? .junk : .restore
        case .junkSeen: .setSeen(false)
        case .rescue: .junk
        }
        send(inverse, row.ids, onlyIf: entry.outcome) { [weak self] sent in
            guard let self, case .failed(let why) = sent else { return }
            self.takeBack.restore(entry)
            self.showToast("Not taken back: \(why)", canTakeBack: false)
            self.reload()
        }
        // Opened while it was away (a rescued letter read on the mat): it
        // goes back unseen too, or unseen junk would leave the list.
        if seenNow != row.seen, kind != .junkSeen {
            send(.setSeen(row.seen), row.ids, onlyIf: entry.outcome) { _ in }
        }
        showToast("Taken back.", canTakeBack: false)
        statusChanged()
        mailChanged()
        onRowReturned?()
        return true
    }

    // MARK: The letter a notification opened

    /// The keys of an opened row, on the letter shown alone. Every action
    /// finishes it (the panel hides); Z takes back the last action and shows
    /// the list with the row back in place, as the prototype does.
    private func handleSingle(_ command: Command, _ shown: MailRow) -> Bool {
        let current = row(id: shown.id) ?? shown
        switch command {
        case .escape:
            finishSingle()
            return true
        case .putAway:
            if current.place == .junk { leaveJunk(current) } else { putAway(current) }
            finishSingle()
            return true
        case .erase:
            erase(current)
            finishSingle()
            return true
        case .copyCode:
            guard let code = current.code else { return false }
            guard current.place == .inbox else {
                copyCode(code)
                return true
            }
            copyText(code)
            putAway(current, toast: "Copied \(code) and put away.")
            finishSingle()
            return true
        case .takeBack:
            guard undoDepth > 0 else { return false }
            leaveSingle()
            return takeBackNewest()
        case .next, .previous, .toggleOpen, .rescue:
            return false
        }
    }

    /// A banner was clicked. With the panel open on the list (`listShowing`)
    /// and the row in it, the row is selected and opened there; otherwise
    /// (the panel hidden, or the row not listed) the letter is shown alone,
    /// once its text is read, so the panel opens on the finished view. A message that has left the mat since is not shown: the toast
    /// says where it went (`.notThere`).
    public func openFromNotification(
        _ id: Int64, listShowing: Bool, completion: @escaping @MainActor (NotificationOpening) -> Void
    ) {
        let inList = listShowing && single == nil
        if inList, row(id: id) != nil {
            reveal(id)
            return completion(.inList)
        }
        let core = self.core
        let epoch = letterEpoch
        worker.submit({ () -> (Result<MailRow?, any Error>, Result<Letter, any Error>?) in
            let row = Result { try core.row(id: id) }
            guard case .success(let found?) = row, found.place == .inbox else { return (row, nil) }
            return (row, Result { try core.letter(id: id) })
        }) { [weak self] row, letter in
            guard let self else { return }
            guard case .success(let found?) = row, found.place == .inbox else {
                let place: Place?? = try? row.get().map(\.place)
                self.showToast(Self.whereabouts(place ?? nil), canTakeBack: false)
                return completion(.notThere)
            }
            if case .success(let text)? = letter, epoch == self.letterEpoch { self.letters[id] = text }
            if inList, self.row(id: id) != nil {
                self.reveal(id)
                return completion(.inList)
            }
            // Not in the list (past its length, or its read is still on the
            // way): shown alone, so the keys never stay on another row.
            self.enterSingle(self.row(id: id) ?? found)
            completion(.single)
        }
    }

    /// Back to the list without the "finished" callback: the panel hid by
    /// itself (focus moved away, the hotkey). The next show is the list.
    public func leaveSingle() {
        guard single != nil else { return }
        single = nil
        close()
    }

    private func enterSingle(_ row: MailRow) {
        close()
        single = row
        open(row.id)
    }

    private func finishSingle() {
        leaveSingle()
        onSingleFinished?()
    }

    /// Selects and opens a listed row, as a click would.
    private func reveal(_ id: Int64) {
        releaseHold()
        // A copy's row is the original's.
        let id = row(id: id)?.id ?? id
        select(id)
        if openID != id { open(id) }
    }

    /// After a core change: the letter shown alone is finished if it has
    /// left the mat meanwhile (put away on another device, erased), so its
    /// keys never act on a message in another state than shown.
    private func checkSingleStillWaiting() {
        guard let shown = single else { return }
        if let listed = row(id: shown.id) {
            if listed.place != .inbox {
                finishSingle()
            } else if listed.id == shown.id {
                if listed != shown { single = listed }
            } else if shown.ids != listed.ids {
                // Shown as itself, but acted on with its copies.
                single?.ids = listed.ids
            }
            return
        }
        let core = self.core
        worker.submit({ Result { try core.row(id: shown.id) } }) { [weak self] result in
            guard let self, self.single?.id == shown.id else { return }
            switch result {
            case .success(let row?) where row.place == .inbox: break
            case .success: self.finishSingle()
            case .failure: break  // unreadable for now: leave it to the next change
            }
        }
    }

    static func whereabouts(_ place: Place?) -> String {
        switch place {
        case nil: "That letter is no longer there."
        case .archive?: "Already put away."
        case .trash?: "Already erased."
        case .junk?: "It was moved to Junk."
        case .inbox?, .sent?, .other?: "It is no longer on the mat."
        }
    }

    // MARK: Banner actions

    /// A banner's "Put away" or "Copy & put away", run without the
    /// panel. The core puts the message away only if it is in the inbox at
    /// that instant (`putAwayIfWaiting`), so a button never acts on mail
    /// handled elsewhere since, even a moment before. When it did, the list
    /// follows as for ⌫ (toast, take-back entry, the row off the list), and
    /// the code copied is the one of the row the core put away, copied only
    /// then; when it did nothing, nothing changes here and the list is read
    /// again. If it was the selected row of the open list, the keys that act
    /// on the selection wait as after a sync, since the owner did not choose
    /// the next row.
    ///
    /// Its take-back entry takes the place of when the button was pressed,
    /// not of when the core answered: a key pressed meanwhile is newer.
    public func putAwayFromNotification(_ id: Int64, copying: Bool) {
        let core = self.core
        let place = takeBack.reserve()
        // Its copies in the other accounts go with it, each on the same
        // condition: only while it still waits.
        let copies = (row(id: id) ?? single.flatMap { $0.id == id ? $0 : nil })?.ids.filter { $0 != id } ?? []
        worker.submit({ () -> Result<(row: MailRow, ids: [Int64])?, any Error> in
            Result {
                guard let row = try core.putAwayIfWaiting(id: id) else { return nil }
                return (row, [id] + copies.filter { (try? core.putAwayIfWaiting(id: $0)) ?? nil != nil })
            }
        }) { [weak self] result in
            guard let self else { return }
            switch result {
            case .success(let (row, done)?):
                let code = copying ? row.code : nil
                if let code { self.copyText(code) }
                var shown = self.row(id: id) ?? self.single.flatMap { $0.id == id ? $0 : nil } ?? row
                self.remove(shown, byOwner: false)
                self.counts.inbox = max(0, self.counts.inbox - 1)
                // Taking it back brings back what was put away, no more.
                shown.ids = done
                self.recordDone(.putAway, row: shown, at: place)
                self.showToast(code.map { "Copied \($0) and put away." } ?? "Put away. Search finds it.", canTakeBack: true)
                self.statusChanged()
                self.mailChanged()
                if self.single?.id == id { self.finishSingle() }
            case .success(nil):
                self.reload()
            case .failure(let error):
                self.showToast("Not done: \(Self.describe(error))", canTakeBack: false)
            }
        }
    }

    /// Tells the core these arrivals were announced (a banner or a summary
    /// the system accepted), so it stops delivering them again.
    public func acknowledgeArrivals(_ ids: [Int64]) {
        guard !ids.isEmpty else { return }
        let core = self.core
        worker.submit({ core.acknowledgeArrivals(ids: ids) }) { _ in }
    }

    /// The store's identity, read on the worker (the store may still be
    /// opening).
    public func storeID(_ completion: @escaping @MainActor (String) -> Void) {
        let core = self.core
        worker.submit({ core.storeID() }, deliver: completion)
    }

    /// Whether each message is still waiting for the owner: on the mat and
    /// unread. Listed rows answer at once (with the local actions already
    /// applied); the others are read from the core on the worker, so a
    /// put-away still queued is seen as done. A message the core cannot read
    /// now is left out (unknown, not gone).
    public func waiting(_ ids: [Int64], completion: @escaping @MainActor ([Int64: Bool]) -> Void) {
        var answer: [Int64: Bool] = [:]
        var ask: [Int64] = []
        for id in ids {
            if let r = row(id: id) ?? single.flatMap({ $0.id == id ? $0 : nil }) {
                answer[id] = r.place == .inbox && !r.seen
            } else {
                ask.append(id)
            }
        }
        guard !ask.isEmpty else { return completion(answer) }
        let core = self.core
        let unknown = ask
        worker.submit({ unknown.map { id in (id, Result { try core.row(id: id) }) } }) { pairs in
            for (id, result) in pairs {
                if case .success(let row) = result { answer[id] = row.map { $0.place == .inbox && !$0.seen } ?? false }
            }
            completion(answer)
        }
    }

    // MARK: Helpers

    private func index(of id: Int64) -> Int? {
        rows.firstIndex { $0.id == id } ?? rows.firstIndex { $0.ids.contains(id) }
    }

    /// Removes a row. When it was the selected one, the selection moves on
    /// to the row that takes its place, or to the one before when it was
    /// the last; another row's removal (a banner action) leaves the
    /// selection alone. `byOwner` false: the owner did not choose the next
    /// row, so the destructive keys are held as after a sync.
    private func remove(_ row: MailRow, byOwner: Bool = true) {
        guard let i = index(of: row.id) else { return }
        rows.remove(at: i)
        version += 1
        if openID == row.id { close() }
        guard selectedID == row.id else { return }
        close()
        select(rows.isEmpty ? nil : rows[min(i, rows.count - 1)].id)
        if !byOwner, selectedID != nil {
            heldUntil = now() + Self.selectionGrace
            selectionAwaitingDisplay = selectedID
        }
    }

    /// Puts a row into its section (mat or junk) at its place by date,
    /// newest first, ties broken by the higher id first.
    private func insertSorted(_ row: MailRow) {
        let isJunk = row.place == .junk
        let start = isJunk ? junkStart : 0
        let end = isJunk ? rows.count : junkStart
        var at = end
        for i in start..<end {
            let other = rows[i]
            if other.receivedAt < row.receivedAt
                || (other.receivedAt == row.receivedAt && other.id < row.id) {
                at = i
                break
            }
        }
        rows.insert(row, at: at)
    }

    /// Queues an undoable action: remembers how to take it back, and once
    /// the core has taken it, trims the stack to its limit (a new action
    /// never pushes out an older one before it has gone through). If the
    /// core refuses it, its entry is dropped, the list is read again (which
    /// puts the row back where it really is) and the toast says why.
    /// A take-back entry for an action the core has already carried out.
    private func recordDone(_ kind: UndoKind, row: MailRow, at place: TakeBack.Place) {
        let outcome = ActionOutcome()
        outcome.record(true)
        takeBack.push(outcome: outcome, at: place) { [weak self] entry in self?.undo(kind, row, entry) ?? false }
        takeBack.trim()
    }

    private func perform(_ action: MailAction, on row: MailRow, undo kind: UndoKind) {
        let entry = takeBack.push(outcome: ActionOutcome()) { [weak self] entry in self?.undo(kind, row, entry) ?? false }
        send(action, row.ids, records: entry.outcome) { [weak self] sent in
            guard let self else { return }
            switch sent {
            case .done:
                self.takeBack.trim()
            case .failed(let why):
                self.takeBack.remove(entry)
                self.showToast("Not done: \(why)", canTakeBack: false)
                self.reload()
            case .skipped:
                break
            }
        }
    }

    private func applyList(_ newRows: [MailRow], counts newCounts: Counts) {
        let before = selectedID
        let shownBefore = hasLoaded
        var sameMail = false
        let oldIndex = selectedID.flatMap(index(of:))
        if newRows != rows { rows = newRows }
        if loadProblem != nil { loadProblem = nil }
        if !hasLoaded { hasLoaded = true }
        if let id = selectedID, let i = index(of: id) {
            // The same letter stays selected wherever it moved, and when it
            // turned out to be a copy, as the row that now stands for it.
            let now = rows[i].id
            if now != id {
                sameMail = true
                if openID == id {
                    letters[now] = letters[id]
                    openID = now
                }
                select(now)
            }
        } else {
            select(rows.isEmpty ? nil : rows[min(oldIndex ?? 0, rows.count - 1)].id)
        }
        if let id = openID, index(of: id) == nil, single?.id != id { close() }

        if selectedID != before, selectedID != nil, shownBefore, !sameMail {
            // The sync moved the selection, not the owner (or put one into a
            // list that was empty): hold the keys that act on it until it has
            // been on screen for a moment. Not on the very first list.
            heldUntil = now() + Self.selectionGrace
            selectionAwaitingDisplay = selectedID
        }
        if newCounts != counts {
            counts = newCounts
            statusChanged()
        }
        if let id = pendingShow, index(of: id) != nil, single == nil {
            pendingShow = nil
            reveal(id)
            releaseHold()
        }
        checkSingleStillWaiting()
        mailChanged()
    }

    func setSyncState(_ state: SyncState) {
        guard state != syncState else { return }
        syncState = state
        if state.error != syncProblem { syncProblem = state.error }
        statusChanged()
    }

    private func statusChanged() {
        onStatusChange?(counts, syncState)
    }

    private func mailChanged() {
        onMailChanged?()
    }

    /// Queues a core call. `records` is told how it ended; with `onlyIf`
    /// it runs only if that earlier action went through. Without a
    /// `completion`, a refusal reads the list again and says so.
    private func send(
        _ action: MailAction, _ ids: [Int64], records outcome: ActionOutcome? = nil,
        onlyIf prior: ActionOutcome? = nil, completion: (@MainActor @Sendable (Sent) -> Void)? = nil
    ) {
        let core = self.core
        let defaultCompletion: @MainActor @Sendable (Sent) -> Void = { [weak self] sent in
            guard let self, case .failed(let why) = sent else { return }
            self.showToast("Not done: \(why)", canTakeBack: false)
            self.reload()
        }
        worker.submit({ () -> Sent in
            if let prior, prior.succeeded != true {
                outcome?.record(false)
                return .skipped
            }
            do {
                try core.apply(action, to: ids)
                outcome?.record(true)
                return .done
            } catch {
                outcome?.record(false)
                return .failed(Self.describe(error))
            }
        }, deliver: completion ?? defaultCompletion)
    }

    private func showToast(_ text: String, canTakeBack: Bool) {
        toaster.show(text, canTakeBack: canTakeBack)
    }

    /// A core error as the toast says it.
    nonisolated public static func describe(_ error: any Error) -> String {
        if let error = error as? LocalizedError, let text = error.errorDescription { return text }
        return String(describing: error)
    }
}

/// The last few letters read from the core, so opening the selected row
/// shows its text in the same frame (the selection prefetches it).
struct LetterCache {
    private var byID: [Int64: Letter] = [:]
    private var order: [Int64] = []
    let capacity: Int

    init(capacity: Int) { self.capacity = capacity }

    subscript(id: Int64) -> Letter? {
        get { byID[id] }
        set {
            guard let newValue else {
                byID[id] = nil
                order.removeAll { $0 == id }
                return
            }
            if byID.updateValue(newValue, forKey: id) == nil {
                order.append(id)
                if order.count > capacity { byID[order.removeFirst()] = nil }
            }
        }
    }
}
