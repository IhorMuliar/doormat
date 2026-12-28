import Foundation
import Synchronization
import Testing
@testable import DoormatKit

/// A clock the tests move by hand.
final class TestClock: Sendable {
    private let seconds = Mutex<TimeInterval>(1000)
    var now: TimeInterval { seconds.withLock { $0 } }
    func advance(_ by: TimeInterval) { seconds.withLock { $0 += by } }
}

/// The list model against the fake core, with every core call run by hand.
///
/// Standard sample ids: the mat is 1...9 newest first (GitHub 19 min ago,
/// Oksana 30, Marko 48, Meta 66, Lufthansa 86, Hetzner 108, Monobank 135,
/// App Store 164, Nova Poshta yesterday); unseen junk is 10...14 (Rozetka 36
/// min ago, Mail Admin 54, Iryna 91, Crypto yesterday, DevTools yesterday).
@MainActor
struct CatchUpModelTests {
    let now = Date(timeIntervalSince1970: 1_800_000_000)
    let core: FakeMailCore
    let worker = ManualWorker()
    let clock = TestClock()
    let model: CatchUpModel

    init() {
        core = FakeMailCore(sample: .standard, now: now)
        let clock = self.clock
        model = CatchUpModel(core: core, worker: worker, toastDuration: .seconds(3600), now: { clock.now })
        model.start()
        worker.drain()
        // The fake reports its first state from its own queue: let it land
        // now, not in the middle of a test that counts the worker's jobs.
        core.settle()
        worker.drain()
    }

    private var ids: [Int64] { model.rows.map(\.id) }

    private func select(_ id: Int64) {
        while model.selectedID != id, model.handle(.next) {}
        #expect(model.selectedID == id)
    }

    // MARK: Loading and selection

    @Test func loadsMatThenUnseenJunkAndSelectsTheFirstRow() {
        #expect(ids == Array(1...14))
        #expect(model.junkStart == 9)
        #expect(model.selectedID == 1)
        #expect(model.counts == Counts(inbox: 9, junkUnseen: 5))
        #expect(model.hasLoaded)
    }

    @Test func selectionMovesAndStopsAtBothEnds() {
        #expect(model.handle(.next))
        #expect(model.handle(.next))
        #expect(model.selectedID == 3)
        #expect(model.handle(.previous))
        #expect(model.selectedID == 2)
        for _ in 0..<5 { model.handle(.previous) }
        #expect(model.selectedID == 1)
        #expect(!model.handle(.previous))
        for _ in 0..<30 { model.handle(.next) }
        #expect(model.selectedID == 14)
        #expect(!model.handle(.next))
    }

    @Test func movingTheSelectionClosesTheOpenLetter() {
        model.handle(.toggleOpen)
        #expect(model.openID == 1)
        model.handle(.next)
        #expect(model.openID == nil)
        #expect(model.letter == nil)
    }

    @Test func clickSelectsAndOpensThenClosesOnSecondClick() {
        model.click(4)
        #expect(model.selectedID == 4)
        #expect(model.openID == 4)
        model.click(4)
        #expect(model.openID == nil)
        #expect(model.selectedID == 4)
    }

    @Test func escapeClosesTheLetterFirstThenAsksToHide() {
        model.handle(.toggleOpen)
        #expect(model.handle(.escape))
        #expect(model.openID == nil)
        #expect(!model.handle(.escape))
    }

    // MARK: Copies

    /// The bank's code (7) also came to the first letter's account, so 7 and
    /// 1 are one mail in two accounts here.
    @Test func copiesInTwoAccountsAreOneRowAndGoTogether() {
        core.makeCopies(1, 7)
        model.reload()
        worker.drain()
        #expect(ids == [2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14], "the older one, the original")
        #expect(model.row(id: 1)?.id == 7 && model.row(id: 7)?.ids == [7, 1])
        #expect(model.counts.inbox == 8)
        select(7)
        model.handle(.putAway)
        worker.drain()
        #expect(core.snapshot(of: 1)?.place == .archive && core.snapshot(of: 7)?.place == .archive)
        model.handle(.takeBack)
        worker.drain()
        #expect(core.snapshot(of: 1)?.place == .inbox && core.snapshot(of: 7)?.place == .inbox)
        model.putAwayFromNotification(1, copying: false)
        worker.drain()
        #expect(core.snapshot(of: 1)?.place == .archive && core.snapshot(of: 7)?.place == .archive, "from a banner too")
        #expect(model.counts.inbox == 7)
    }

    // MARK: Opening

    @Test func openingShowsTheTextAndMarksMatMailSeen() {
        model.handle(.toggleOpen)
        #expect(model.row(id: 1)?.seen == true)
        worker.drain()
        guard case .loaded(let letter) = model.letter else {
            Issue.record("letter not loaded: \(String(describing: model.letter))")
            return
        }
        #expect(letter.text.hasPrefix("Your GitHub verification code"))
        #expect(core.snapshot(of: 1)?.seen == true)
    }

    @Test func openingJunkDoesNotMarkItSeen() {
        select(10)
        model.handle(.toggleOpen)
        worker.drain()
        #expect(model.openID == 10)
        #expect(core.snapshot(of: 10)?.seen == false)
        #expect(ids.contains(10))
    }

    @Test func selectingPrefetchesTheLetterSoOpeningIsImmediate() {
        model.handle(.next)
        worker.drain()
        model.handle(.toggleOpen)
        guard case .loaded(let letter) = model.letter else {
            Issue.record("expected the prefetched letter, got \(String(describing: model.letter))")
            return
        }
        #expect(letter.row.id == 2)
    }

    // MARK: Put away, erase, junk

    @Test func putAwayRemovesTheRowAndMovesOnToTheNext() {
        select(2)
        model.handle(.putAway)
        #expect(!ids.contains(2))
        #expect(model.selectedID == 3)
        #expect(model.counts.inbox == 8)
        #expect(model.toast?.canTakeBack == true)
        worker.drain()
        #expect(core.snapshot(of: 2)?.place == .archive)
        model.reload()
        worker.drain()
        #expect(!ids.contains(2))
        #expect(model.selectedID == 3)
    }

    @Test func puttingAwayTheLastRowSelectsTheOneBefore() {
        select(14)
        model.handle(.putAway)
        #expect(model.selectedID == 13)
    }

    @Test func eraseSendsToTrashAndTakeBackRestoresIt() {
        model.handle(.erase)
        #expect(!ids.contains(1))
        worker.drain()
        #expect(core.snapshot(of: 1)?.place == .trash)
        model.handle(.takeBack)
        #expect(ids.first == 1)
        worker.drain()
        #expect(core.snapshot(of: 1)?.place == .inbox)
    }

    @Test func junkBackspaceMarksItSeenSoItLeavesTheList() {
        select(10)
        model.handle(.putAway)
        #expect(!ids.contains(10))
        #expect(model.selectedID == 11)
        #expect(model.counts.junkUnseen == 4)
        worker.drain()
        #expect(core.snapshot(of: 10)?.place == .junk)
        #expect(core.snapshot(of: 10)?.seen == true)
        model.reload()
        worker.drain()
        #expect(!ids.contains(10))
    }

    @Test func rescueMovesJunkOntoTheMatByDateAndFollowsIt() {
        select(10)
        model.handle(.rescue)
        // Rozetka arrived 36 minutes ago: after Oksana (30), before Marko (48).
        #expect(Array(ids.prefix(4)) == [1, 2, 10, 3])
        #expect(model.row(id: 10)?.place == .inbox)
        #expect(model.selectedID == 10)
        #expect(model.counts == Counts(inbox: 10, junkUnseen: 4))
        worker.drain()
        #expect(core.snapshot(of: 10)?.place == .inbox)
    }

    @Test func takeBackOfARescueReturnsItToJunk() {
        select(10)
        model.handle(.rescue)
        worker.drain()
        #expect(model.handle(.takeBack))
        #expect(ids == Array(1...14))
        #expect(model.row(id: 10)?.place == .junk)
        #expect(model.selectedID == 10)
        #expect(model.counts == Counts(inbox: 9, junkUnseen: 5))
        worker.drain()
        #expect(core.snapshot(of: 10)?.place == .junk)
    }

    @Test func takeBackOfAJunkEraseReturnsItToJunk() {
        select(11)
        model.handle(.erase)
        #expect(!ids.contains(11))
        #expect(model.toast?.canTakeBack == true)
        worker.drain()
        #expect(core.snapshot(of: 11)?.place == .trash)
        model.handle(.takeBack)
        #expect(model.row(id: 11)?.place == .junk)
        #expect(ids == Array(1...14))
        worker.drain()
        #expect(core.snapshot(of: 11)?.place == .junk)
    }

    @Test func aListThatCannotBeReadAtAllIsSaidInsteadOfTheList() {
        let broken = CatchUpModel(core: UnavailableCore(reason: "The store is damaged."), worker: worker)
        broken.start()
        worker.drain()
        #expect(broken.loadProblem == "The store is damaged.")
        #expect(broken.rows.isEmpty)
        #expect(!broken.handle(.putAway))
    }

    @Test func rescueOnAMatRowDoesNothing() {
        #expect(!model.handle(.rescue))
        #expect(ids == Array(1...14))
    }

    // MARK: Take back

    @Test func takeBackRestoresTheRowAtItsPlaceAndSelectsIt() {
        select(5)
        model.handle(.putAway)
        #expect(model.selectedID == 6)
        model.handle(.putAway)
        #expect(Array(ids.prefix(5)) == [1, 2, 3, 4, 7])
        worker.drain()

        model.handle(.takeBack)
        #expect(Array(ids.prefix(6)) == [1, 2, 3, 4, 6, 7])
        #expect(model.selectedID == 6)
        #expect(model.toast?.text == "Taken back.")
        model.handle(.takeBack)
        #expect(Array(ids.prefix(6)) == [1, 2, 3, 4, 5, 6])
        #expect(model.selectedID == 5)
        #expect(model.counts.inbox == 9)
        worker.drain()
        #expect(core.snapshot(of: 5)?.place == .inbox)
        #expect(core.snapshot(of: 6)?.place == .inbox)
    }

    @Test func takeBackOfSeenJunkReturnsItToTheJunkSection() {
        select(12)
        model.handle(.putAway)
        worker.drain()
        model.handle(.takeBack)
        #expect(ids == Array(1...14))
        #expect(model.row(id: 12)?.place == .junk)
        #expect(model.selectedID == 12)
        worker.drain()
        #expect(core.snapshot(of: 12)?.seen == false)
    }

    @Test func takeBackRemembersTenActionsAtMost() {
        for _ in 0..<12 { model.handle(.putAway) }
        worker.drain()
        #expect(model.undoDepth == 10)
        for _ in 0..<10 { #expect(model.handle(.takeBack)) }
        #expect(!model.handle(.takeBack))
        // The two oldest (1 and 2) are beyond the limit and stay put away.
        #expect(ids == Array(3...14))
        worker.drain()
        #expect(core.snapshot(of: 1)?.place == .archive)
        #expect(core.snapshot(of: 3)?.place == .inbox)
    }

    @Test func takeBackWithNothingToTakeBackDoesNothing() {
        #expect(!model.handle(.takeBack))
        #expect(model.toast == nil)
    }

    // MARK: Reloads from the core

    @Test func reloadKeepsTheSelectionOnTheSameLetterWhenMailArrives() {
        select(3)
        let new = core.deliver(Sample.incoming[0], receivedAt: now)
        model.reload()
        worker.drain()
        #expect(ids.first == new)
        #expect(model.selectedID == 3)
        #expect(model.counts.inbox == 10)
    }

    @Test func reloadKeepsTheOpenLetterOpen() {
        select(3)
        model.handle(.toggleOpen)
        core.deliver(Sample.incoming[1], receivedAt: now)
        model.reload()
        worker.drain()
        #expect(model.openID == 3)
    }

    @Test func reloadMovesOnWhenTheSelectedLetterVanished() {
        select(3)
        core.vanish(3)
        model.reload()
        worker.drain()
        #expect(model.selectedID == 4)
    }

    // MARK: Review fixes (f0bdd5e)

    @Test func destructiveKeysWaitAfterASyncMovedTheSelection() {
        select(3)
        core.vanish(3)
        model.reload()
        worker.drain()
        #expect(model.selectedID == 4)
        // The owner never saw 4 highlighted: ⌫, ⇧⌫ and i do nothing yet.
        #expect(model.destructiveKeysHeld)
        #expect(!model.handle(.putAway))
        #expect(!model.handle(.erase))
        #expect(ids.contains(4))
        // Shown, but not for long enough.
        model.selectionShown(4)
        clock.advance(0.2)
        #expect(!model.handle(.putAway))
        clock.advance(0.3)
        #expect(model.handle(.putAway))
        #expect(!ids.contains(4))
    }

    @Test func destructiveKeysWaitUntilTheListHasShownTheSelection() {
        select(3)
        core.vanish(3)
        model.reload()
        worker.drain()
        clock.advance(5)
        #expect(!model.handle(.putAway), "the table has not shown 4 yet")
        model.selectionShown(4)
        #expect(model.handle(.putAway))
    }

    @Test func movingTheSelectionYourselfEndsTheWait() {
        select(3)
        core.vanish(3)
        model.reload()
        worker.drain()
        #expect(model.handle(.next))
        #expect(model.handle(.escape) == false)
        #expect(model.handle(.putAway))
    }

    @Test func newMailInAnEmptyListIsNotDeletedBlind() {
        for _ in 0..<14 { model.handle(.putAway) }
        worker.drain()
        #expect(model.rows.isEmpty)
        core.deliver(Sample.incoming[0], receivedAt: now)
        model.reload()
        worker.drain()
        #expect(model.rows.count == 1)
        #expect(!model.handle(.putAway))
    }

    @Test func theFirstListIsNotHeld() {
        #expect(!model.destructiveKeysHeld)
        #expect(model.handle(.putAway))
    }

    @Test func aTakeBackOfARefusedActionNeverRuns() {
        select(10)
        core.refuseNext = true
        model.handle(.rescue)            // refused by the core when it runs
        model.handle(.takeBack)          // queued before the refusal is known
        worker.drain()
        // The inverse (.junk) must not have run after the failed restore.
        #expect(!core.applied.contains(.junk))
        #expect(core.snapshot(of: 10)?.place == .junk)
        #expect(model.row(id: 10)?.place == .junk)
    }

    @Test func takingBackARescueThatWasReadRestoresItUnseen() {
        select(10)
        model.handle(.rescue)
        model.handle(.toggleOpen)        // read on the mat: marked seen
        worker.drain()
        #expect(core.snapshot(of: 10)?.seen == true)
        model.handle(.takeBack)
        worker.drain()
        #expect(core.snapshot(of: 10)?.place == .junk)
        #expect(core.snapshot(of: 10)?.seen == false)
        model.reload()
        worker.drain()
        #expect(ids.contains(10), "unseen junk stays in the list")
    }

    @Test func aRefusedTakeBackPutsItsEntryBack() {
        model.handle(.putAway)
        worker.drain()
        #expect(model.undoDepth == 1)
        core.refuseNext = true
        model.handle(.takeBack)
        #expect(model.undoDepth == 0)
        worker.drain()
        #expect(model.undoDepth == 1)
        #expect(model.toast?.text.hasPrefix("Not taken back") == true)
        #expect(!ids.contains(1), "the reload shows it is still put away")
        model.handle(.takeBack)
        worker.drain()
        #expect(core.snapshot(of: 1)?.place == .inbox)
    }

    @Test func aNewActionDoesNotPushOutTheOldestUntilItWentThrough() {
        for _ in 0..<10 { model.handle(.putAway) }
        worker.drain()
        #expect(model.undoDepth == 10)
        core.refuseNext = true
        model.handle(.putAway)           // row 11, refused
        worker.drain()
        #expect(model.undoDepth == 10)
        for _ in 0..<10 { model.handle(.takeBack) }
        worker.drain()
        // The oldest action (row 1 put away) was still there to take back.
        #expect(core.snapshot(of: 1)?.place == .inbox)
    }

    @Test func aCoreChangeRefreshesTheOpenLetter() {
        model.handle(.toggleOpen)
        worker.drain()
        core.rewrite(1, text: "Rewritten by a newer converter.")
        CoreEvents(model: model, worker: worker).changed()
        worker.drain()
        guard case .loaded(let letter) = model.letter else {
            Issue.record("no letter: \(String(describing: model.letter))")
            return
        }
        #expect(letter.text == "Rewritten by a newer converter.")
        #expect(model.openID == 1)
    }

    @Test func reloadsReadOneSnapshot() {
        let before = core.snapshots
        model.reload()
        worker.drain()
        #expect(core.snapshots == before + 1)
        #expect(model.counts == Counts(inbox: 9, junkUnseen: 5))
    }

    @Test func aReloadReadBeforeALocalActionIsDiscarded() {
        model.reload()                 // queued: reads the list with 1 still on the mat
        model.handle(.putAway)         // removes 1 on screen, queues the action after the read
        #expect(!ids.contains(1))
        while worker.step() {
            #expect(!ids.contains(1), "a stale list brought back the put-away row")
        }
        #expect(ids.first == 2)
        #expect(core.snapshot(of: 1)?.place == .archive)
    }

    @Test func coreChangeCallbackReloads() {
        select(2)
        core.syncNow()
        // syncNow runs on the fake core's own queue, and its onChange queues
        // the reload from there; run whatever has arrived until it shows.
        let deadline = Date().addingTimeInterval(2)
        while model.rows.count < 15, Date() < deadline {
            worker.drain()
            usleep(1000)
        }
        #expect(model.rows.count == 15)
        #expect(model.selectedID == 2)
    }

    @Test func aRefusedActionToastsAndReloadsTheTruth() {
        core.vanish(1)
        model.handle(.putAway)
        worker.drain()
        #expect(model.toast?.text.hasPrefix("Not done") == true)
        #expect(!ids.contains(1))
        #expect(model.counts.inbox == 8)
    }

    @Test func aRefusedActionComesBackOnScreenAndCannotBeTakenBack() {
        core.refuseNext = true
        model.handle(.putAway)
        #expect(!ids.contains(1))
        worker.drain()
        // The core refused it: the row is back, and Z has nothing to undo.
        #expect(ids.contains(1))
        #expect(model.undoDepth == 0)
        #expect(model.toast?.text.hasPrefix("Not done") == true)
        #expect(core.snapshot(of: 1)?.place == .inbox)
    }

    @Test func aListThatCannotBeReadAfterItWasShownStaysOnScreen() {
        core.failReads = true
        model.reload()
        worker.drain()
        #expect(ids == Array(1...14))
        #expect(model.listProblem != nil)
        #expect(model.loadProblem == nil)
        core.failReads = false
        model.reload()
        worker.drain()
        #expect(model.listProblem == nil)
    }

    @Test func aBurstOfCoreCallbacksBecomesOneReloadOnTheMainThread() {
        let events = CoreEvents(model: model, worker: worker)
        for _ in 0..<50 { events.changed() }
        for n in 0..<20 { events.state(SyncState(busy: n % 2 == 0, lastSuccess: nil, error: n == 19 ? "Offline" : nil)) }
        // One hop for the changes, one for the states.
        #expect(worker.pending == 2)
        worker.drain()
        #expect(model.syncProblem == "Offline")
    }

    @Test func noAccountIsTold() {
        CoreEvents(model: model, worker: worker).state(SyncState(busy: false, lastSuccess: nil, error: SyncState.noAccount))
        worker.drain()
        #expect(model.needsAccount)
    }

    @Test func emptyListHasNoSelection() {
        for _ in 0..<14 { model.handle(.putAway) }
        #expect(model.rows.isEmpty)
        #expect(model.selectedID == nil)
        #expect(!model.handle(.putAway))
        model.handle(.takeBack)
        #expect(model.rows.count == 1)
        #expect(model.selectedID == model.rows.first?.id)
    }
}

/// The quit-time wait for queued core calls.
struct SerialCoreWorkerTests {
    @Test func waitsForQueuedWorkAndGivesUpAtTheDeadline() {
        let worker = SerialCoreWorker()
        let done = Mutex(false)
        worker.submit({ Thread.sleep(forTimeInterval: 0.2); done.withLock { $0 = true } }, deliver: { _ in })
        #expect(worker.waitUntilIdle(timeout: .seconds(2)))
        #expect(done.withLock { $0 })
        worker.submit({ Thread.sleep(forTimeInterval: 2) }, deliver: { _ in })
        let started = Date()
        #expect(!worker.waitUntilIdle(timeout: .milliseconds(100)))
        #expect(Date().timeIntervalSince(started) < 1)
    }
}

/// The hotkey preference checks.
struct HotKeyPreferenceTests {
    @Test func missingValuesGiveTheDefault() {
        #expect(HotKeyPreference.from(keyCode: nil, modifiers: nil) == .standard)
    }

    @Test func badValuesGiveTheDefaultInsteadOfTrapping() {
        for (code, mods) in [(-1, 0x1800), (46, -4096), (500, 0x1800), (46, 0), (46, 0x10_0000), (Int.max, Int.min)] as [(Int, Int)] {
            #expect(HotKeyPreference.from(keyCode: code, modifiers: mods) == .standard, "\(code) \(mods)")
        }
        #expect(HotKeyPreference.from(keyCode: "M", modifiers: 0x1800) == .standard)
    }

    @Test func goodValuesAreKept() {
        #expect(HotKeyPreference.from(keyCode: 49, modifiers: 0x100 | 0x200) == HotKeyPreference(keyCode: 49, modifiers: 0x300))
        #expect(HotKeyPreference.from(keyCode: NSNumber(value: 0), modifiers: nil) == HotKeyPreference(keyCode: 0, modifiers: 0x1800))
    }
}

/// The UTF-8 to UTF-16 conversion of link ranges.
struct LinkRangesTests {
    @Test func convertsAcrossMultibyteText() {
        let text = "Привіт 👋 Track parcel here"
        let start = text.utf8.distance(from: text.startIndex, to: text.range(of: "Track parcel")!.lowerBound)
        let link = MailLink(start: start, end: start + "Track parcel".utf8.count, url: "https://x.example")
        let range = LinkRanges.nsRange(of: link, in: text)
        #expect(range.map { (text as NSString).substring(with: $0) } == "Track parcel")
    }

    @Test func dropsRangesThatAreOutOfBoundsOrSplitACharacter() {
        let text = "Привіт"
        #expect(LinkRanges.nsRange(of: MailLink(start: 0, end: 99, url: "u"), in: text) == nil)
        #expect(LinkRanges.nsRange(of: MailLink(start: 1, end: 4, url: "u"), in: text) == nil)
        #expect(LinkRanges.nsRange(of: MailLink(start: 4, end: 2, url: "u"), in: text) == nil)
        #expect(LinkRanges.nsRange(of: MailLink(start: 0, end: 4, url: "u"), in: text) == NSRange(location: 0, length: 2))
    }
}
