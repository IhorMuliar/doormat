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
/// removed by a sync), destructive keys are held for a moment and until the
/// list has shown the new selection: every delete is a look at that row.
@MainActor
@Observable
public final class CatchUpModel {
    /// What a key or a button asks the list to do. The key mapping lives in
    /// the app; the model only knows intents, so it is testable without
    /// AppKit and other views (search, the board) can map keys their own way.
    public enum Command: Equatable, Sendable {
        case next, previous, toggleOpen, putAway, erase, rescue, takeBack, escape
    }

    /// The short message at the bottom of the panel after an action.
    public struct Toast: Equatable, Sendable {
        public let serial: Int
        public let text: String
        /// Offer the "Take back" button. Z works whether or not it is offered.
        public let canTakeBack: Bool
    }

    /// The opened row's readable text, as far as it has arrived.
    public enum LetterState: Equatable, Sendable {
        case loading
        case loaded(Letter)
        case failed(String)
    }

    /// How many actions Z can take back, oldest dropped first.
    public static let undoLimit = 10
    /// How long ⌫, ⇧⌫ and i are held after a reload moved the selection.
    public static let selectionGrace: TimeInterval = 0.4

    // MARK: State the views draw

    /// Mat rows (newest first), then junk rows (newest first).
    public private(set) var rows: [MailRow] = []
    public private(set) var selectedID: Int64?
    /// The row opened in place under itself, if any.
    public private(set) var openID: Int64?
    public private(set) var letter: LetterState?
    public private(set) var toast: Toast?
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

    @ObservationIgnored public private(set) var syncState = SyncState(busy: false, lastSuccess: nil, error: nil)
    /// Called after `counts` or `syncState` changed, for the status item,
    /// which is AppKit and does not observe.
    @ObservationIgnored public var onStatusChange: (@MainActor (Counts, SyncState) -> Void)?
    /// Called after each list from the core has been applied (measurement).
    @ObservationIgnored public var onReloaded: (@MainActor () -> Void)?

    // MARK: Private

    /// What an entry on the take-back stack undoes; the entry keeps the row
    /// as it was before, place and seen state included, and the outcome of
    /// the action it undoes, which its inverse waits for.
    private enum UndoKind { case putAway, erase, junkSeen, rescue }
    private struct UndoEntry { let token: Int; let row: MailRow; let kind: UndoKind; let outcome: ActionOutcome }
    /// How a queued core call ended, as the model hears of it.
    private enum Sent: Sendable { case done, failed(String), skipped }

    private let core: any MailCore
    private let worker: any CoreWorker
    private let limit: Int
    private let toastDuration: Duration
    private let now: @Sendable () -> TimeInterval
    @ObservationIgnored private var undoStack: [UndoEntry] = []
    @ObservationIgnored private var undoTokens = 0
    /// True once a list has come from the core.
    @ObservationIgnored private var listedOnce = false
    /// Bumped by every local change to `rows`; a reload read under an older
    /// version is stale.
    @ObservationIgnored private var version = 0
    @ObservationIgnored private var reloading = false
    @ObservationIgnored private var reloadRequested = false
    @ObservationIgnored private var letters = LetterCache(capacity: 32)
    @ObservationIgnored private var lettersLoading: Set<Int64> = []
    @ObservationIgnored private var toastSerial = 0
    @ObservationIgnored private var toastTask: Task<Void, Never>?
    /// Destructive keys are held until this time (see `selectionGrace`).
    @ObservationIgnored private var heldUntil: TimeInterval = 0
    /// A selection a reload chose that the list has not shown yet.
    @ObservationIgnored private var selectionAwaitingDisplay: Int64?
    /// Bumped when the core says letters may have changed; a letter read
    /// under an older epoch is not cached.
    @ObservationIgnored private var letterEpoch = 0

    /// - Parameters:
    ///   - limit: the most rows asked of the core.
    ///   - toastDuration: how long the toast and its "Take back" stay.
    ///   - now: a monotonic clock in seconds (tests pass their own).
    public init(
        core: any MailCore, worker: any CoreWorker = SerialCoreWorker(),
        limit: Int = 500, toastDuration: Duration = .seconds(10),
        now: @escaping @Sendable () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }
    ) {
        self.core = core
        self.worker = worker
        self.limit = limit
        self.toastDuration = toastDuration
        self.now = now
    }

    // MARK: Derived

    /// Index of the first junk row; `rows.count` when there is none.
    public var junkStart: Int { rows.firstIndex { $0.place == .junk } ?? rows.count }
    public var selectedRow: MailRow? { selectedID.flatMap(row(id:)) }
    /// How many actions Z would take back now.
    public var undoDepth: Int { undoStack.count }
    /// ⌫, ⇧⌫ and i do nothing now: a reload just moved the selection.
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
    }

    public func row(id: Int64) -> MailRow? {
        rows.first { $0.id == id }
    }

    // MARK: Life cycle

    /// Starts the core's background sync and reads the first list. Both run
    /// on the worker, so opening the store never costs the main thread.
    public func start() {
        let core = self.core
        let events = CoreEvents(model: self, worker: worker)
        worker.submit({ core.start(onChange: events.changed, onState: events.state) }) { _ in }
        reload()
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
        worker.submit({ () -> Result<CatchUp, any Error> in
            Result { try core.catchUpSnapshot(limit: limit) }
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
        switch command {
        case .next: return moveSelection(by: 1)
        case .previous: return moveSelection(by: -1)
        case .toggleOpen: return toggleOpen()
        case .putAway: return !destructiveKeysHeld && putAwaySelected()
        case .erase: return !destructiveKeysHeld && eraseSelected()
        case .rescue: return !destructiveKeysHeld && rescueSelected()
        case .takeBack: return takeBack()
        case .escape:
            guard openID != nil else { return false }
            close()
            return true
        }
    }

    /// A click on a row: select it and open it, or close it when it is the
    /// open one (the prototype's behaviour).
    public func click(_ id: Int64) {
        guard row(id: id) != nil else { return }
        releaseHold()
        if openID == id {
            close()
        } else {
            selectedID = id
            open(id)
        }
    }

    public func dismissToast() {
        toastTask?.cancel()
        toast = nil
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

    private func toggleOpen() -> Bool {
        guard let id = selectedID else { return false }
        if openID == id { close() } else { open(id) }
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
        if let i = index(of: id), rows[i].place != .junk, !rows[i].seen {
            rows[i].seen = true
            version += 1
            send(.setSeen(true), rows[i].ids)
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
        if row.place == .junk {
            remove(row)
            counts.junkUnseen = max(0, counts.junkUnseen - 1)
            perform(.setSeen(true), on: row, undo: .junkSeen)
            showToast("Junk left to go by itself.", canTakeBack: true)
        } else {
            remove(row)
            counts.inbox = max(0, counts.inbox - 1)
            perform(.putAway, on: row, undo: .putAway)
            showToast("Put away. Search finds it.", canTakeBack: true)
        }
        statusChanged()
        return true
    }

    /// Erase moves the mail to Trash. Taking it back returns it where it
    /// was: the mat (restore) or Junk (`.junk`).
    private func eraseSelected() -> Bool {
        guard let row = selectedRow else { return false }
        remove(row)
        if row.place == .junk {
            counts.junkUnseen = max(0, counts.junkUnseen - 1)
        } else {
            counts.inbox = max(0, counts.inbox - 1)
        }
        perform(.erase, on: row, undo: .erase)
        showToast("Erased for good.", canTakeBack: true)
        statusChanged()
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
        showToast("Back on the mat.", canTakeBack: true)
        statusChanged()
        return true
    }

    /// Puts the row back as it was before the last action, in its section
    /// and with its seen state, and tells the core the reverse. The reverse
    /// runs only if the action itself went through (the worker is serial, so
    /// it knows by then); if the reverse is refused, the entry goes back on
    /// the stack.
    private func takeBack() -> Bool {
        guard let entry = undoStack.popLast() else { return false }
        let row = entry.row
        var seenNow = row.seen
        if let current = self.row(id: row.id) {
            // Still listed (a rescue on the mat): take it out of where it is now.
            seenNow = current.seen
            rows.removeAll { $0.id == row.id }
            if current.place == .junk { counts.junkUnseen = max(0, counts.junkUnseen - 1) } else { counts.inbox = max(0, counts.inbox - 1) }
        }
        insertSorted(row)
        version += 1
        if row.place == .junk { counts.junkUnseen += 1 } else { counts.inbox += 1 }
        close()
        select(row.id)
        let inverse: MailAction = switch entry.kind {
        case .putAway: .restore
        case .erase: row.place == .junk ? .junk : .restore
        case .junkSeen: .setSeen(false)
        case .rescue: .junk
        }
        send(inverse, row.ids, onlyIf: entry.outcome) { [weak self] sent in
            guard let self, case .failed(let why) = sent else { return }
            self.undoStack.append(entry)
            self.showToast("Not taken back: \(why)", canTakeBack: false)
            self.reload()
        }
        // Opened while it was away (a rescued letter read on the mat): it
        // goes back unseen too, or unseen junk would leave the list.
        if seenNow != row.seen, entry.kind != .junkSeen {
            send(.setSeen(row.seen), row.ids, onlyIf: entry.outcome) { _ in }
        }
        showToast("Taken back.", canTakeBack: false)
        statusChanged()
        return true
    }

    // MARK: Helpers

    private func index(of id: Int64) -> Int? {
        rows.firstIndex { $0.id == id }
    }

    /// Removes a row and moves the selection on to the row that takes its
    /// place, or to the one before when it was the last.
    private func remove(_ row: MailRow) {
        guard let i = index(of: row.id) else { return }
        rows.remove(at: i)
        version += 1
        close()
        select(rows.isEmpty ? nil : rows[min(i, rows.count - 1)].id)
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
    private func perform(_ action: MailAction, on row: MailRow, undo kind: UndoKind) {
        undoTokens += 1
        let entry = UndoEntry(token: undoTokens, row: row, kind: kind, outcome: ActionOutcome())
        undoStack.append(entry)
        send(action, row.ids, records: entry.outcome) { [weak self] sent in
            guard let self else { return }
            switch sent {
            case .done:
                if self.undoStack.count > Self.undoLimit {
                    self.undoStack.removeFirst(self.undoStack.count - Self.undoLimit)
                }
            case .failed(let why):
                self.undoStack.removeAll { $0.token == entry.token }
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
        let oldIndex = selectedID.flatMap(index(of:))
        if newRows != rows { rows = newRows }
        if loadProblem != nil { loadProblem = nil }
        if !hasLoaded { hasLoaded = true }
        if let id = selectedID, index(of: id) != nil {
            // The same letter stays selected wherever it moved.
        } else {
            select(rows.isEmpty ? nil : rows[min(oldIndex ?? 0, rows.count - 1)].id)
        }
        if let id = openID, index(of: id) == nil { close() }
        if selectedID != before, selectedID != nil, shownBefore {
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
        toastSerial += 1
        let serial = toastSerial
        toast = Toast(serial: serial, text: text, canTakeBack: canTakeBack)
        toastTask?.cancel()
        let duration = toastDuration
        toastTask = Task { [weak self] in
            try? await Task.sleep(for: duration)
            guard !Task.isCancelled, let self, self.toast?.serial == serial else { return }
            self.toast = nil
        }
    }

    nonisolated private static func describe(_ error: any Error) -> String {
        if let error = error as? LocalizedError, let text = error.errorDescription { return text }
        return String(describing: error)
    }
}

/// Whether a queued action went through, written on the worker thread when
/// it has run, so the inverse queued behind it can tell.
final class ActionOutcome: Sendable {
    private let result = Mutex<Bool?>(nil)

    func record(_ succeeded: Bool) { result.withLock { $0 = succeeded } }

    /// Nil until the action has run.
    var succeeded: Bool? { result.withLock { $0 } }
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
