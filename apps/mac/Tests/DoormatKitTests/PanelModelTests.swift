import Foundation
import Testing
@testable import DoormatKit

/// The panel's router against the fake core: which part is on screen, and
/// where Esc, Tab, `/`, `w`, R, P, U and Z go.
@MainActor
struct PanelModelTests {
    let now = Date()
    let core: FakeMailCore
    let worker = ManualWorker()
    let list: CatchUpModel
    let panel: PanelModel

    init() {
        core = FakeMailCore(sample: .desk, now: now)
        list = CatchUpModel(core: core, worker: worker, toastDuration: .seconds(3600))
        panel = PanelModel(list: list)
        list.start()
        worker.drain()
        core.settle()
        worker.drain()
    }

    @Test func theListShowsUntilTabSwapsInTheBoard() {
        #expect(panel.view == .list)
        #expect(panel.caption == nil, "the list draws its own caption")
        #expect(panel.handle(.tab))
        #expect(panel.view == .board)
        #expect(panel.boardForced)
        #expect(panel.caption == PanelCaption("The board", escape: "back"))
        #expect(panel.handle(.tab))
        #expect(panel.view == .list)
        // Esc on a board Tab asked for goes back to the mat.
        panel.handle(.tab)
        #expect(panel.handle(.escape))
        #expect(panel.view == .list)
    }

    @Test func anEmptyMatShowsTheBoardAndEscHidesIt() {
        for id in Array(1...14) { _ = id; list.handle(.putAway) }
        worker.drain()
        #expect(list.rows.isEmpty)
        #expect(panel.view == .board)
        #expect(!panel.boardForced)
        #expect(panel.caption == PanelCaption("Nothing on the mat · the board", escape: "hide"))
        #expect(!panel.handle(.escape), "the panel hides")
    }

    // MARK: Second review

    /// Selects 3, then a sync removes it: the selection moves to 4 without
    /// the owner choosing it.
    private func syncMovesTheSelectionOntoFour() {
        while list.selectedID != 3, list.handle(.next) {}
        core.vanish(3)
        list.reload()
        worker.drain()
        #expect(list.selectedID == 4)
        #expect(list.destructiveKeysHeld)
    }

    @Test func pIsHeldLikeDeleteAfterASyncMovedTheSelection() {
        syncMovesTheSelectionOntoFour()
        #expect(!panel.handle(.pin))
        worker.drain()
        #expect(core.snapshot(of: 4)?.place == .inbox, "not pinned blind")
        #expect(list.row(id: 4) != nil)
        list.selectionShown(4)
        #expect(!panel.handle(.pin), "still the moment after it was shown")
        #expect(panel.handle(.next) && panel.handle(.previous), "the owner moves: the wait ends")
        #expect(panel.handle(.pin))
        worker.drain()
        #expect(core.snapshot(of: 4)?.place != .inbox, "pinned")
    }

    @Test func everyKeyThatChangesTheMovedSelectionIsHeld() throws {
        syncMovesTheSelectionOntoFour()
        let four = try #require(list.row(id: 4))
        #expect(!four.seen)
        for command in [PanelCommand.putAway, .erase, .pin, .open] {
            #expect(!panel.handle(command), "\(command)")
        }
        worker.drain()
        #expect(core.snapshot(of: 4)?.seen == false, "Enter would have marked it seen")
        #expect(core.snapshot(of: 4)?.place == .inbox)
        #expect(list.openID == nil)
        // Keys that change nothing still work.
        #expect(panel.handle(.reply))
        #expect(panel.compose.replyingTo == 4)
    }

    @Test func returnInTheEmptySearchFieldOverTheListOpensNothing() {
        panel.focusSearch()
        #expect(panel.view == .list)
        #expect(panel.wantsSearchFocus)
        #expect(!panel.handle(.open), "the prototype opens nothing here")
        #expect(list.openID == nil)
        #expect(panel.handle(.next), "the arrows still move the list")
        #expect(list.selectedID == 2)
        #expect(!panel.wantsSearchFocus, "and take the keys with them")
        #expect(panel.handle(.open))
        #expect(list.openID == 2)
    }

    @Test func zTakesBackTheOwnersLastActionNotTheOneTheCoreFinishedLast() {
        // A banner's Put away, then ⌫ on the list before the core answered
        // the banner: Z takes back the ⌫ first.
        list.putAwayFromNotification(5, copying: false)
        #expect(list.selectedID == 1)
        #expect(panel.handle(.putAway))
        worker.drain()
        #expect(core.snapshot(of: 5)?.place == .archive)
        #expect(core.snapshot(of: 1)?.place == .archive)
        #expect(panel.handle(.takeBack))
        worker.drain()
        #expect(core.snapshot(of: 1)?.place == .inbox, "the newest of the owner's actions")
        #expect(core.snapshot(of: 5)?.place == .archive)
        #expect(panel.handle(.takeBack))
        worker.drain()
        #expect(core.snapshot(of: 5)?.place == .inbox)
    }

    @Test func listKeysStillGoToTheList() {
        #expect(panel.handle(.next))
        #expect(list.selectedID == 2)
        #expect(panel.handle(.open))
        #expect(list.openID == 2)
        #expect(panel.handle(.escape), "closes the letter first")
        #expect(list.openID == nil)
        #expect(!panel.handle(.escape), "then hides")
        #expect(panel.handle(.putAway))
        worker.drain()
        #expect(core.snapshot(of: 2)?.place == .archive)
        #expect(panel.handle(.takeBack))
        worker.drain()
        #expect(core.snapshot(of: 2)?.place == .inbox)
    }

    @Test func slashAsksForTheSearchFieldAndTypingShowsResults() {
        #expect(panel.showsSearchField)
        let before = panel.searchFocusRequests
        #expect(panel.handle(.search))
        #expect(panel.searchFocusRequests == before + 1)
        #expect(panel.view == .list)
        panel.search.setQuery("pen")
        #expect(panel.view == .find)
        #expect(panel.showsSearchField)
        #expect(panel.handle(.escape), "clears the search")
        #expect(panel.search.query.isEmpty)
        #expect(panel.view == .list)
        // Tab from the results goes to the board and clears them.
        panel.search.setQuery("pen")
        panel.handle(.tab)
        #expect(panel.view == .board)
        #expect(panel.search.query.isEmpty)
        panel.handle(.toggleFiles)
        #expect(panel.view == .find)
    }

    @Test func wWritesANewEmailOverEverythingButASingleLetter() {
        #expect(panel.handle(.write))
        #expect(panel.view == .write)
        #expect(!panel.showsSearchField)
        #expect(panel.caption == PanelCaption("New email", escape: "cancel"))
        #expect(!panel.handle(.next), "list keys do nothing while writing")
        #expect(list.selectedID == 1)
        #expect(panel.handle(.escape))
        #expect(panel.view == .list)
    }

    @Test func replyPinAndUnsubscribeGoOnlyToRowsTheyFit() {
        // Junk is never pinned or replied to; mat mail is never unsubscribed from.
        #expect(!panel.handle(.unsubscribe))
        while list.selectedRow?.place != .junk { list.handle(.next) }
        #expect(!panel.handle(.pin))
        #expect(!panel.handle(.reply))
        #expect(list.selectedID == 10)
    }

    @Test func theActionBarFollowsThePrototype() {
        let mat = panel.actions.actions.map(\.title)
        #expect(mat == ["Put away", "Open", "Reply", "Pin", "Copy code", "Erase"])
        var pinnable = list.selectedRow!
        pinnable.until = Sample.day(now, plus: 3)
        pinnable.code = nil
        let label = ListActions.set(for: pinnable, single: false).actions.map(\.title)
        #expect(label.contains("Pin until \(UntilLabel.string(for: pinnable.until!))"))
        #expect(!label.contains("Copy code"))
        while list.selectedRow?.place != .junk { list.handle(.next) }
        let junk = panel.actions
        #expect(junk.actions.map(\.title) == ["Seen", "Not junk", "Unsubscribe", "Open"])
        #expect(junk.note == "Seen junk leaves the list and is removed by itself within about 30 days.")
        list.handle(.next)
        #expect(panel.actions.note?.hasSuffix(" No trustworthy unsubscribe for this sender.") == true)
        #expect(!panel.actions.actions.contains { $0.command == .unsubscribe })
    }

    @Test func untilDatesAreWrittenInUTC() {
        let date = Date(timeIntervalSince1970: 1_765_843_200)  // 16 Dec 2025, 00:00 UTC
        #expect(UntilLabel.string(for: date) == "16 Dec")
    }

    @Test func listCommandsMapOneToOne() {
        let pairs: [(PanelCommand, CatchUpModel.Command)] = [
            (.next, .next), (.previous, .previous), (.open, .toggleOpen), (.putAway, .putAway), (.erase, .erase),
            (.rescue, .rescue), (.takeBack, .takeBack), (.escape, .escape), (.copyCode, .copyCode),
        ]
        for (from, to) in pairs { #expect(PanelModel.listCommand(from) == to) }
        for other in [PanelCommand.tab, .search, .write, .reply, .pin, .unsubscribe, .backOnMat, .send, .toggleFiles] {
            #expect(PanelModel.listCommand(other) == nil)
        }
    }
}

/// The take-back stack and the toast every part shares, and the list's
/// hooks for the other parts.
@MainActor
struct SharedTakeBackTests {
    let core = FakeMailCore(sample: .desk, now: Date())
    let worker = ManualWorker()
    let list: CatchUpModel

    init() {
        list = CatchUpModel(core: core, worker: worker, toastDuration: .seconds(3600))
        list.start()
        worker.drain()
        core.settle()
        worker.drain()
    }

    @Test func zTakesBackTheNewestActionWhicheverPartTookIt() {
        list.handle(.putAway)  // the list's own: 1 put away
        worker.drain()
        var undone: [String] = []
        let outcome = ActionOutcome()
        outcome.record(true)
        list.takeBack.push(outcome: outcome) { _ in undone.append("pin"); return true }
        list.takeBack.trim()
        #expect(list.undoDepth == 2)
        #expect(list.handle(.takeBack))
        #expect(undone == ["pin"])
        #expect(list.handle(.takeBack))
        worker.drain()
        #expect(core.snapshot(of: 1)?.place == .inbox)
        #expect(!list.handle(.takeBack))
    }

    @Test func theStackKeepsTenAndARefusedTakeBackIsRestored() {
        let stack = TakeBack()
        for _ in 0..<12 { stack.push(outcome: ActionOutcome()) { _ in true } }
        #expect(stack.depth == 12, "nothing is pushed out before it went through")
        stack.trim()
        #expect(stack.depth == 10)
        let entry = stack.push(outcome: ActionOutcome()) { _ in false }
        stack.remove(entry)
        #expect(stack.depth == 10)
        var tries = 0
        stack.push(outcome: ActionOutcome()) { e in tries += 1; stack.restore(e); return true }
        #expect(stack.takeBackLast())
        #expect(stack.depth == 11)
        #expect(stack.takeBackLast())
        #expect(tries == 2)
    }

    @Test func theToastIsShared() {
        let toaster = Toaster(duration: .seconds(3600))
        let shared = CatchUpModel(core: core, worker: worker, toaster: toaster)
        toaster.show("Pinned.", canTakeBack: true)
        #expect(shared.toast?.text == "Pinned.")
        shared.dismissToast()
        #expect(toaster.toast == nil)
    }

    @Test func anotherPartTakesARowOffAndPutsItBack() {
        list.handle(.next)  // select 2
        let row = list.takeOff(2)
        #expect(row?.id == 2)
        #expect(list.row(id: 2) == nil)
        #expect(list.selectedID == 3)
        #expect(list.counts.inbox == 8)
        #expect(list.takeOff(2) == nil)
        list.putBack(row!)
        #expect(list.rows.map(\.id).prefix(3) == [1, 2, 3])
        #expect(list.selectedID == 2)
        #expect(list.counts.inbox == 9)
    }

    @Test func junkAgainShowsSeenJunkAtTheEnd() {
        while list.selectedRow?.id != 10 { list.handle(.next) }
        list.handle(.putAway)  // seen: leaves the list
        worker.drain()
        #expect(!list.rows.contains { $0.id == 10 })
        list.showsAllJunk = true
        worker.drain()
        #expect(list.rows.map(\.id).suffix(5) == [10, 11, 12, 13, 14])
        list.showsAllJunk = false
        worker.drain()
        #expect(!list.rows.contains { $0.id == 10 })
    }

    @Test func fileAndOutboxNewsReachEveryListener() {
        var files: [Int64] = []
        var sent: [Int64] = []
        list.feed.onFile { id, _ in files.append(id) }
        list.feed.onFile { id, _ in files.append(-id) }
        list.feed.onOutgoing { id, state in if state == .sent { sent.append(id) } }
        let id = try? core.unsubscribe(id: 10, delay: 0)
        core.releaseOutgoing()
        core.fetchFile(id: 2001)
        core.settle()
        worker.drain()
        #expect(files == [2001, -2001])
        #expect(sent == [id!])
    }
}

/// The core's file and outbox callbacks come on its own thread; with the
/// app's worker they reach the search, writing and junk models on the main
/// thread.
@MainActor
struct CallbackThreadTests {
    @Test func filesAndTheOutboxReachTheModelsOnTheMainThread() async throws {
        let core = FakeMailCore(sample: .desk, now: Date(), storeID: "threads-\(UUID().uuidString)")
        let worker = SerialCoreWorker()
        let list = CatchUpModel(core: core, worker: worker, toastDuration: .seconds(3600))
        let panel = PanelModel(list: list)
        var heard: [String] = []
        list.feed.onFile { id, _ in heard.append("file \(id) main=\(Thread.isMainThread)") }
        list.feed.onOutgoing { id, _ in heard.append("outgoing \(id) main=\(Thread.isMainThread)") }
        list.start()
        #expect(worker.waitUntilIdle(timeout: .seconds(5)), "the core started on the worker")
        let unsubscribe = try core.unsubscribe(id: 10, delay: 0)
        DispatchQueue.global().async {
            core.releaseOutgoing()
            core.fetchFile(id: 2001)
        }
        let deadline = Date().addingTimeInterval(5)
        while heard.count < 2, Date() < deadline { try await Task.sleep(for: .milliseconds(10)) }
        #expect(Set(heard) == ["file 2001 main=true", "outgoing \(unsubscribe) main=true"])
        #expect(panel.search.fileStates[2001] == nil, "a file nobody asked for leaves no state")
        core.stop()
    }
}

/// Every call that reads files or writes the outbox goes through the app's
/// worker, never the main thread.
@MainActor
struct WorkerThreadTests {
    @Test func sendingDraftsAndFilesNeverTouchTheCoreFromTheMainThread() async throws {
        let core = FakeMailCore(sample: .desk, now: Date(), storeID: "worker-\(UUID().uuidString)")
        let worker = SerialCoreWorker()
        let list = CatchUpModel(core: core, worker: worker, toastDuration: .seconds(3600))
        let panel = PanelModel(list: list)
        list.start()
        #expect(worker.waitUntilIdle(timeout: .seconds(5)))
        panel.handle(.write)
        panel.compose.choose("me@gmail.example")
        panel.compose.setTo("friend@example.org")
        panel.compose.setText("Hello")
        panel.handle(.send)
        try await wait { core.outgoingState(1) == nil && worker.waitUntilIdle(timeout: .seconds(1)) }
        DispatchQueue.global().async { core.failOutgoing(1, "Offline.") }
        try await wait { panel.compose.text == "Hello" }
        panel.handle(.send)
        try await wait { core.isDiscarded(1) }
        #expect(core.isDiscarded(1))
        #expect(core.mainThreadCalls.isEmpty, "\(core.mainThreadCalls)")
        core.stop()
    }

    private func wait(_ done: @MainActor () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(5)
        while !done(), Date() < deadline { try await Task.sleep(for: .milliseconds(10)) }
    }
}

/// The list's hooks that other parts call to show a row or end the
/// notification's letter.
@MainActor
struct ListHookTests {
    let core = FakeMailCore(sample: .desk, now: Date())
    let worker = ManualWorker()
    let list: CatchUpModel

    init() {
        list = CatchUpModel(core: core, worker: worker, toastDuration: .seconds(3600))
        list.start()
        worker.drain()
        core.settle()
        worker.drain()
    }

    @Test func showOpensAListedRowAndWaitsForOneNotListedYet() {
        #expect(list.show(5))
        #expect(list.selectedID == 5 && list.openID == 5)
        worker.drain()
        // Seen junk comes back with "Junk again" and is then shown.
        try? core.apply(.setSeen(true), to: [12])
        list.coreChanged()
        worker.drain()
        #expect(list.row(id: 12) == nil)
        list.showsAllJunk = true
        #expect(list.show(12))
        worker.drain()
        #expect(list.selectedID == 12 && list.openID == 12)
        #expect(!list.destructiveKeysHeld, "the owner asked for it")
    }

    @Test func aCoreChangeReachesTheOtherParts() {
        var heard = 0
        list.feed.onChange { heard += 1 }
        list.coreChanged()
        #expect(heard == 1)
    }

    @Test func anotherPartCanEndTheNotificationsLetter() {
        var finished = 0
        list.onSingleFinished = { finished += 1 }
        list.finishSingleLetter()
        #expect(finished == 0, "nothing to end")
        list.openFromNotification(3, listShowing: false) { _ in }
        worker.drain()
        #expect(list.single?.id == 3)
        #expect(!list.show(4), "not while a letter is alone")
        list.finishSingleLetter()
        #expect(list.single == nil && finished == 1)
    }
}

/// The take-back stack's order.
@MainActor
struct TakeBackOrderTests {
    @Test func entriesKeepTheOrderTheOwnerActedInAndARefusedOneGoesBackToItsPlace() {
        let stack = TakeBack()
        var undone: [String] = []
        let refuse = ActionOutcome()
        func entry(_ name: String) -> @MainActor (TakeBack.Entry) -> Bool { { _ in undone.append(name); return true } }
        stack.push(outcome: ActionOutcome(), undo: entry("a"))
        let banner = stack.reserve()
        stack.push(outcome: ActionOutcome(), undo: entry("b"))
        // The banner's action was taken before b; its entry comes later.
        stack.push(outcome: ActionOutcome(), at: banner, undo: entry("banner"))
        var refused: TakeBack.Entry?
        refused = stack.push(outcome: refuse) { e in undone.append("c"); refused = e; return true }
        #expect(stack.takeBackLast())
        // c's inverse is refused after d was done: c goes back under d.
        stack.push(outcome: ActionOutcome(), undo: entry("d"))
        if let refused { stack.restore(refused) }
        while stack.takeBackLast() {}
        #expect(undone == ["c", "d", "c", "b", "banner", "a"])
    }
}
