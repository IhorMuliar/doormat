import Foundation
import Testing
@testable import DoormatKit

// Test-only helpers for the fake (its state is internal).
extension FakeMailCore {
    /// Gives a message an until date (or takes it away), as a reconvert would.
    func setUntil(_ id: Int64, _ date: Date?) {
        state.withLock { $0.messages[id]?.row.until = date }
    }

    func isFlagged(_ id: Int64) -> Bool? {
        state.withLock { $0.messages[id]?.row.flagged }
    }
}

/// The board against the fake core (the `.desk` sample: mat 1...9, unseen
/// junk 10...14, dated pins 15 and 16, undated pins 17 and 18, put away
/// 19...22, erased 23): its groups, keys, the opened pin, pinning, "Junk
/// again", and taking each action back.
@MainActor
struct BoardModelTests {
    let now = Date()
    let core: FakeMailCore
    let worker = ManualWorker()
    let list: CatchUpModel
    let panel: PanelModel
    var board: BoardModel { panel.board }

    init() {
        core = FakeMailCore(sample: .desk, now: now)
        list = CatchUpModel(core: core, worker: worker, toastDuration: .seconds(3600))
        panel = PanelModel(list: list)
        list.start()
        worker.drain()
        core.settle()
        worker.drain()
    }

    /// Tab, and the board's view coming on screen.
    func tabToBoard() {
        #expect(panel.handle(.tab))
        board.isOnScreen = true
        board.appeared()
        worker.drain()
    }

    /// Selects a pin on the board and opens it (Enter).
    func open(_ id: Int64) {
        while board.selectedID != id, panel.handle(.next) {}
        #expect(board.selectedID == id)
        #expect(panel.handle(.open))
        worker.drain()
    }

    func label(_ days: Int) -> String { UntilLabel.string(for: Sample.day(now, plus: days)) }

    // MARK: The board

    @Test func tabShowsDatedPinsSoonestFirstThenTheOthersNewestFirst() {
        tabToBoard()
        #expect(panel.view == .board)
        #expect(board.dated.map(\.id) == [15, 16])
        #expect(board.undated.map(\.id) == [17, 18])
        #expect(board.selectedID == 15)
        #expect(board.emptyText == nil)
        #expect(board.caption == nil, "the router's caption")
        #expect(panel.caption == PanelCaption("The board", escape: "back"))
        // Junk is still unseen: no "Junk again".
        let actions = panel.actions.actions
        #expect(actions.map(\.title) == ["Back to the mat"])
        #expect(actions.first?.key == "Tab" && actions.first?.command == .tab)
        #expect(panel.handle(.tab), "Back to the mat")
        #expect(panel.view == .list)
    }

    @Test func showingTheBoardAsksForTheSearchFieldAndStartsAtTheTop() {
        tabToBoard()
        panel.handle(.next)
        panel.handle(.next)
        #expect(board.selectedID == 17)
        panel.handle(.tab)
        panel.handle(.tab)
        worker.drain()
        #expect(board.selectedID == 15, "Tab starts at the top again")
    }

    @Test func arrowsMoveOverBothGroupsAndStopAtTheEnds() {
        tabToBoard()
        #expect(!panel.handle(.previous))
        #expect(panel.handle(.next) && board.selectedID == 16)
        #expect(panel.handle(.next) && board.selectedID == 17, "into the second group")
        #expect(panel.handle(.next) && board.selectedID == 18)
        #expect(!panel.handle(.next))
        #expect(board.selectedID == 18)
        #expect(panel.handle(.previous) && board.selectedID == 17)
    }

    @Test func deleteKeysPAndRDoNothingOnTheBoardsList() {
        tabToBoard()
        let applied = core.applied.count
        for command in [PanelCommand.putAway, .erase, .pin, .reply, .backOnMat, .copyCode, .unsubscribe] {
            #expect(!panel.handle(command), "\(command)")
        }
        worker.drain()
        #expect(core.applied.count == applied)
        #expect(list.undoDepth == 0)
        #expect(panel.view == .board)
    }

    @Test func anEmptyMatEndsOnTheBoardWithJunkAgainAndNoWayBackToTheMat() {
        for _ in 1...14 { list.handle(.putAway) }
        worker.drain()
        #expect(panel.view == .board)
        board.isOnScreen = true
        board.appeared()
        worker.drain()
        #expect(panel.caption == PanelCaption("Nothing on the mat · the board", escape: "hide"))
        #expect(panel.actions.actions.map(\.title) == ["Junk again · 5"])
        #expect(!panel.handle(.escape), "the panel hides")
    }

    @Test func nothingPinnedWhenTheBoardIsEmpty() throws {
        tabToBoard()
        try core.apply(.takeDown, to: [15, 16, 17, 18])
        list.feed.changed()
        worker.drain()
        #expect(board.rows.isEmpty)
        #expect(board.selectedID == nil)
        #expect(board.emptyText == "Nothing pinned.")
        #expect(!panel.handle(.open))
    }

    @Test func aCoreChangeIsReadOnlyWhileTheBoardIsOnScreen() throws {
        tabToBoard()
        board.isOnScreen = false
        try core.apply(.takeDown, to: [17])
        list.feed.changed()
        worker.drain()
        #expect(board.undated.map(\.id) == [17, 18], "nothing read while off screen")
        board.isOnScreen = true
        worker.drain()
        #expect(board.undated.map(\.id) == [18])
    }

    @Test func aFailedReadIsSaidInPlaceOfTheBoard() {
        core.failReads = true
        tabToBoard()
        #expect(board.emptyText == FakeMailCore.FakeError.unreadable.errorDescription)
        core.failReads = false
        board.appeared()
        worker.drain()
        #expect(board.emptyText == nil)
        #expect(board.dated.map(\.id) == [15, 16])
    }

    // MARK: Junk again

    @Test func junkAgainShowsEveryJunkMessageWithTheNewestOpen() {
        for id in Int64(10)...14 { core.move(id, seen: true) }
        list.coreChanged()
        worker.drain()
        #expect(list.counts.junkUnseen == 0)
        tabToBoard()
        #expect(panel.actions.actions.map(\.title) == ["Junk again · 5", "Back to the mat"])
        let junkAgain = panel.actions.actions[0]
        #expect(panel.handle(junkAgain.command))
        #expect(list.showsAllJunk)
        #expect(panel.view == .list)
        worker.drain()
        #expect(list.rows.suffix(5).map(\.id) == [10, 11, 12, 13, 14])
        #expect(list.selectedID == 10 && list.openID == 10)
        // The board shown again: unseen junk only.
        tabToBoard()
        #expect(!list.showsAllJunk)
        worker.drain()
        #expect(!list.rows.contains { $0.id == 10 })
    }

    // MARK: The opened pin

    @Test func enterOpensAnUndatedPinOnItsOwn() {
        tabToBoard()
        open(17)
        #expect(panel.view == .single)
        #expect(panel.partLetter?.row.id == 17)
        if case .loaded(let letter)? = panel.partLetter?.letter {
            #expect(letter.row.id == 17)
        } else {
            Issue.record("the letter's text is read")
        }
        #expect(panel.caption == PanelCaption("On the board", escape: "back"))
        let actions = panel.actions
        #expect(actions.actions.map(\.title) == ["Take down and put away", "Reply", "Erase"])
        #expect(actions.actions.map(\.key) == ["⌫", "R", "⇧⌫"])
        #expect(actions.actions.first?.prominent == true)
        #expect(actions.note == "It stays until you take it down.")
        #expect(!panel.showsSearchField)
    }

    @Test func aDatedPinSaysWhenItComesDown() {
        tabToBoard()
        open(15)
        #expect(panel.caption == PanelCaption("On the board · until \(label(22))", escape: "back"))
        #expect(panel.actions.note == "It comes down by itself after \(label(22)).")
    }

    @Test func escClosesThePinThenLeavesTheBoard() {
        tabToBoard()
        open(16)
        #expect(panel.handle(.escape))
        #expect(panel.view == .board)
        #expect(board.openLetter == nil)
        #expect(board.selectedID == 16, "the selection stays")
        #expect(panel.handle(.escape))
        #expect(panel.view == .list)
    }

    @Test func aClickSelectsAndOpensAPin() {
        tabToBoard()
        board.click(18)
        #expect(board.selectedID == 18)
        #expect(board.openLetter?.row.id == 18)
        #expect(panel.view == .single)
    }

    @Test func hidingThePanelClosesAnOpenedPin() {
        tabToBoard()
        open(17)
        board.panelHidden()
        #expect(board.openLetter == nil)
        #expect(!board.isOnScreen)
        #expect(panel.view == .board)
    }

    @Test func keysThatDoNotFitAnOpenedPinDoNothing() {
        tabToBoard()
        open(17)
        let applied = core.applied.count
        for command in [PanelCommand.next, .previous, .open, .pin, .copyCode, .rescue, .unsubscribe] {
            #expect(!panel.handle(command), "\(command)")
        }
        #expect(core.applied.count == applied)
        #expect(panel.partLetter?.row.id == 17)
    }

    @Test func takeDownPutsThePinAwayAndTakeBackPinsItAgain() {
        tabToBoard()
        open(15)
        #expect(panel.handle(.putAway))
        #expect(list.toast?.text == "Taken down and put away.")
        #expect(list.toast?.canTakeBack == true)
        #expect(board.openLetter == nil)
        #expect(panel.view == .board)
        #expect(board.dated.map(\.id) == [16], "off the board at once")
        #expect(board.selectedID == 16)
        worker.drain()
        #expect(core.snapshot(of: 15)?.place == .archive)
        #expect(core.isFlagged(15) == false)
        #expect(core.applied.last == .takeDown)

        #expect(panel.handle(.takeBack))
        #expect(list.toast?.text == "Taken back.")
        #expect(panel.view == .board && panel.boardForced)
        #expect(board.dated.map(\.id) == [15, 16], "back at once")
        #expect(board.selectedID == 15)
        worker.drain()
        #expect(core.isFlagged(15) == true)
        #expect(core.snapshot(of: 15)?.place == .archive)
        #expect(core.applied.last == .pin)
        #expect(board.dated.map(\.id) == [15, 16])
        #expect(board.selectedID == 15)
        #expect(list.undoDepth == 0)
    }

    @Test func erasingAPinIsTakenBackByPinningItNeverByARestore() {
        tabToBoard()
        open(17)
        #expect(panel.handle(.erase))
        #expect(list.toast?.text == "Erased for good.")
        #expect(board.undated.map(\.id) == [18])
        worker.drain()
        #expect(core.snapshot(of: 17)?.place == .trash)
        #expect(panel.handle(.takeBack))
        worker.drain()
        #expect(Array(core.applied.suffix(2)) == [.erase, .pin])
        #expect(!core.applied.contains(.restore))
        #expect(core.snapshot(of: 17)?.place == .archive)
        #expect(core.isFlagged(17) == true)
        #expect(panel.view == .board)
        #expect(board.undated.map(\.id) == [17, 18])
        #expect(board.selectedID == 17)
    }

    @Test func mPutsAPinBackOnTheMatAndTakeBackPinsItAgain() {
        tabToBoard()
        open(17)
        #expect(panel.handle(.backOnMat))
        #expect(list.toast?.text == "Back on the mat.")
        #expect(panel.view == .list)
        #expect(!panel.boardForced)
        worker.drain()
        // Unflagged, then restored (the list then marks the opened letter seen).
        #expect(Array(core.applied.drop { $0 != .setFlagged(false) }.prefix(2)) == [.setFlagged(false), .restore])
        #expect(core.snapshot(of: 17)?.place == .inbox)
        #expect(core.isFlagged(17) == false)
        #expect(list.selectedID == 17 && list.openID == 17, "shown on the mat")
        let inbox = list.counts.inbox

        #expect(panel.handle(.takeBack))
        #expect(list.row(id: 17) == nil)
        #expect(list.counts.inbox == inbox - 1)
        #expect(panel.view == .board)
        #expect(board.undated.map(\.id) == [17, 18])
        worker.drain()
        #expect(core.applied.last == .pin)
        #expect(core.snapshot(of: 17)?.place == .archive)
        #expect(core.isFlagged(17) == true)
        #expect(list.row(id: 17) == nil)
    }

    @Test func aRefusedTakeDownComesBackWithoutATakeBack() {
        tabToBoard()
        open(15)
        core.refuseNext = true
        panel.handle(.putAway)
        worker.drain()
        #expect(list.toast?.text == "Not done: The store refused the change.")
        #expect(list.undoDepth == 0)
        #expect(board.dated.map(\.id) == [15, 16], "read again: still pinned")
        #expect(core.isFlagged(15) == true)
    }

    // MARK: Pinning

    @Test func pFromTheListPinsAndTakeBackPutsItBackOnTheMat() {
        for _ in 1..<5 { list.handle(.next) }
        #expect(list.selectedID == 5)
        let inbox = list.counts.inbox
        #expect(panel.handle(.pin))
        #expect(list.toast?.text == "Pinned. It stays on the board until you take it down.")
        #expect(list.toast?.canTakeBack == true)
        #expect(list.row(id: 5) == nil, "off the mat at once")
        #expect(list.selectedID == 6)
        #expect(list.counts.inbox == inbox - 1)
        worker.drain()
        #expect(core.applied.last == .pin)
        #expect(core.snapshot(of: 5)?.place == .archive)
        #expect(core.isFlagged(5) == true)

        tabToBoard()
        #expect(board.undated.map(\.id) == [5, 17, 18], "the newest undated pin")
        panel.handle(.tab)

        #expect(panel.handle(.takeBack))
        #expect(list.toast?.text == "Taken back.")
        #expect(panel.view == .list)
        #expect(list.row(id: 5) != nil && list.selectedID == 5)
        #expect(list.counts.inbox == inbox)
        worker.drain()
        #expect(Array(core.applied.suffix(3)) == [.pin, .setFlagged(false), .restore])
        #expect(core.snapshot(of: 5)?.place == .inbox)
        #expect(core.isFlagged(5) == false)
        #expect(list.row(id: 5) != nil)
    }

    @Test func aRowWithAnUntilDateIsPinnedUntilThatDay() {
        core.setUntil(5, Sample.day(now, plus: 3))
        list.coreChanged()
        worker.drain()
        for _ in 1..<5 { list.handle(.next) }
        #expect(panel.actions.actions.contains { $0.title == "Pin until \(label(3))" })
        #expect(panel.handle(.pin))
        #expect(list.toast?.text == "Pinned until \(label(3)). It comes down by itself after that.")
        worker.drain()
        tabToBoard()
        #expect(board.dated.map(\.id) == [5, 15, 16], "soonest first")
    }

    @Test func aFlaggedMatLetterKeepsItsFlagWhenItsPinIsTakenBack() throws {
        try core.apply(.setFlagged(true), to: [2])
        list.coreChanged()
        worker.drain()
        list.handle(.next)
        #expect(list.selectedRow?.flagged == true)
        #expect(panel.handle(.pin))
        worker.drain()
        panel.handle(.takeBack)
        worker.drain()
        #expect(Array(core.applied.suffix(2)) == [.pin, .restore])
        #expect(core.snapshot(of: 2)?.place == .inbox)
        #expect(core.isFlagged(2) == true)
    }

    @Test func junkErasedMailAndPinsAreNotPinned() throws {
        let junk = try #require(try core.row(id: 10))
        let erased = try #require(try core.row(id: 23))
        let pinned = try #require(try core.row(id: 15))
        for row in [junk, erased, pinned] { #expect(!board.pin(row), "\(row.id)") }
        worker.drain()
        #expect(core.applied.isEmpty)
        #expect(list.undoDepth == 0)
        #expect(list.toast == nil)
    }

    @Test func aPutAwayLetterIsPinnedAndTakeBackPutsItAwayOpenOnItsOwn() throws {
        let away = try #require(try core.row(id: 19))
        #expect(board.pin(away))
        #expect(list.toast?.text == "Pinned. It stays on the board until you take it down.")
        worker.drain()
        #expect(core.isFlagged(19) == true)
        #expect(core.snapshot(of: 19)?.place == .archive)

        #expect(panel.handle(.takeBack))
        #expect(panel.view == .single)
        #expect(panel.partLetter?.row.id == 19)
        #expect(panel.caption == PanelCaption("Put away", escape: "back"))
        #expect(panel.actions.actions.map(\.title) == ["Reply", "Pin", "Back on the mat"])
        worker.drain()
        #expect(Array(core.applied.suffix(3)) == [.pin, .setFlagged(false), .putAway])
        #expect(core.isFlagged(19) == false)

        // P on it pins it again and closes it; M would put it on the mat.
        #expect(panel.handle(.pin))
        #expect(board.openLetter == nil)
        worker.drain()
        #expect(core.isFlagged(19) == true)
    }

    @Test func mOnAPutAwayLetterPutsItOnTheMatAndTakeBackPutsItAwayAgain() throws {
        let away = try #require(try core.row(id: 20))
        #expect(board.pin(away))
        worker.drain()
        panel.handle(.takeBack)
        worker.drain()
        #expect(panel.partLetter?.row.id == 20)
        #expect(panel.handle(.backOnMat))
        #expect(list.toast?.text == "Back on the mat.")
        worker.drain()
        #expect(core.applied.last == .restore)
        #expect(core.snapshot(of: 20)?.place == .inbox)
        #expect(list.selectedID == 20)
        panel.handle(.takeBack)
        worker.drain()
        #expect(core.applied.last == .putAway)
        #expect(core.snapshot(of: 20)?.place == .archive)
        #expect(panel.partLetter?.row.id == 20)
        #expect(list.row(id: 20) == nil)
    }

    @Test func aRefusedPinComesBackOnTheMatWithoutATakeBack() {
        core.refuseNext = true
        #expect(panel.handle(.pin))
        #expect(list.row(id: 1) == nil)
        worker.drain()
        #expect(list.toast?.text == "Not done: The store refused the change.")
        #expect(list.undoDepth == 0)
        #expect(list.row(id: 1) != nil, "read again: still on the mat")
        #expect(core.isFlagged(1) == false)
    }

    @Test func aRefusedTakeBackOfAPinStaysOnTheStack() {
        panel.handle(.pin)
        worker.drain()
        core.refuseNext = true
        #expect(panel.handle(.takeBack))
        worker.drain()
        #expect(list.toast?.text == "Not taken back: The store refused the change.")
        #expect(list.undoDepth == 1)
        #expect(core.isFlagged(1) == true)
        #expect(panel.handle(.takeBack))
        worker.drain()
        #expect(core.isFlagged(1) == false)
        #expect(core.snapshot(of: 1)?.place == .inbox)
    }

    @Test func takeBackBeforeAPinWentThroughNeverReversesARefusedPin() {
        core.refuseNext = true
        panel.handle(.pin)
        // Z before the pin reached the core: its reverse waits for it.
        #expect(panel.handle(.takeBack))
        worker.drain()
        #expect(core.applied.isEmpty, "the pin was refused, so nothing is reversed")
        #expect(core.snapshot(of: 1)?.place == .inbox)
    }

    @Test func pOnTheNotificationsLetterPinsItAndEndsIt() {
        var finished = 0
        list.onSingleFinished = { finished += 1 }
        list.openFromNotification(3, listShowing: false) { _ in }
        worker.drain()
        #expect(panel.view == .single)
        #expect(panel.handle(.pin))
        #expect(finished == 1)
        #expect(list.single == nil)
        #expect(list.toast?.text == "Pinned. It stays on the board until you take it down.")
        worker.drain()
        #expect(core.isFlagged(3) == true)
        #expect(core.snapshot(of: 3)?.place == .archive)
    }

    // MARK: Speed

    @Test func movingTheSelectionOverAFullBoardIsCheap() throws {
        let bulk = FakeMailCore(sample: .bulk(BoardModel.limit), now: now)
        let worker = ManualWorker()
        let list = CatchUpModel(core: bulk, worker: worker, toastDuration: .seconds(3600))
        let panel = PanelModel(list: list)
        try bulk.apply(.pin, to: (1...BoardModel.limit).map { Int64($0) })
        list.start()
        worker.drain()
        bulk.settle()
        worker.drain()
        panel.board.isOnScreen = true
        panel.board.reload()
        worker.drain()
        #expect(panel.board.rows.count == BoardModel.limit)
        let clock = ContinuousClock()
        let took = clock.measure {
            for _ in 1..<BoardModel.limit { panel.handle(.next) }
        }
        #expect(panel.board.selectedID == panel.board.rows.last?.id)
        // A move is far inside the 4 ms budget (the table's part is a select).
        #expect(took < .milliseconds(BoardModel.limit), "\(took) for \(BoardModel.limit - 1) moves")
    }
}
