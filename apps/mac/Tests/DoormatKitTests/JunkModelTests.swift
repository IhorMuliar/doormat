import Foundation
import Testing
@testable import DoormatKit

extension FakeMailCore {
    /// Every outbox id queued so far, oldest first.
    var outboxIDs: [Int64] { state.withLock { $0.outbox.keys.sorted() } }

    /// When an outbox entry is due.
    func due(_ id: Int64) -> Date? { state.withLock { $0.outbox[id]?.due } }
}

/// Junk reasons and unsubscribe (U) against the fake core, as the
/// prototype has them: the heading, the row's tag and reason line, the open
/// letter's reasons, the action bar, U with and without a trustworthy
/// unsubscribe, its take-back and the outbox's outcome.
///
/// `.desk` sample: the mat is 1...9, unseen junk 10...14. 10 (Rozetka) and
/// 14 (DevTools Weekly) can be unsubscribed from; 11 (Mail Admin) cannot.
@MainActor
struct JunkModelTests {
    let now = Date()
    let core: FakeMailCore
    let worker = ManualWorker()
    let clock = TestClock()
    let list: CatchUpModel
    let panel: PanelModel

    init() {
        core = FakeMailCore(sample: .desk, now: now)
        let clock = self.clock
        list = CatchUpModel(core: core, worker: worker, toastDuration: .seconds(3600), now: { clock.now })
        panel = PanelModel(list: list)
        list.start()
        worker.drain()
        core.settle()
        worker.drain()
    }

    private var junk: JunkModel { panel.junk }
    private var ids: [Int64] { list.rows.map(\.id) }

    private func select(_ id: Int64) {
        while list.selectedID != id, list.handle(.next) {}
        #expect(list.selectedID == id)
    }

    /// U on `id`, its core call run: the outbox id it queued.
    private func unsubscribe(_ id: Int64) -> Int64? {
        select(id)
        #expect(panel.handle(.unsubscribe))
        worker.drain()
        return core.outboxIDs.last
    }

    // MARK: What the list shows

    @Test func theJunkHeadingSaysLookOnceThenItGoesByItself() {
        let heading = JunkText.heading(count: list.rows.count - list.junkStart)
        #expect(heading.title == "Junk · 5")
        #expect(heading.title + heading.note == "Junk · 5 · look once, then it goes by itself")
    }

    @Test func aJunkRowHasItsTagAndOneReasonLine() throws {
        let rozetka = try #require(list.row(id: 10))
        #expect(JunkText.tag(for: rozetka) == "can unsubscribe")
        #expect(JunkText.reasonLine(for: rozetka) == "Gmail: SPF pass")
        let admin = try #require(list.row(id: 11))
        #expect(JunkText.tag(for: admin) == nil, "no trustworthy unsubscribe, no tag")
        #expect(JunkText.reasonLine(for: admin) == "Stalwart: PHISHING_SUBJECT (3.50)")
        #expect(JunkText.reasonLine(for: try #require(list.row(id: 12))) == "Microsoft: Category: BULK")
        #expect(JunkText.reasonLine(for: try #require(list.row(id: 13))) == "Gmail: SPF fail")
    }

    @Test func onlyJunkRowsWithSomethingToSayGetTheLineAndTheTag() throws {
        var mat = try #require(list.row(id: 1))
        mat.junkWhy = "Gmail: SPF pass"
        mat.canUnsubscribe = true
        #expect(JunkText.reasonLine(for: mat) == nil)
        #expect(JunkText.tag(for: mat) == nil)
        var silent = try #require(list.row(id: 10))
        silent.junkWhy = nil
        #expect(JunkText.reasonLine(for: silent) == nil)
        silent.junkWhy = "  "
        #expect(JunkText.reasonLine(for: silent) == nil)
    }

    @Test func theOpenJunkLetterSaysWhereItWasSentAndEveryReason() throws {
        select(11)
        #expect(panel.handle(.open))
        worker.drain()
        guard case .loaded(let letter)? = list.letter else { Issue.record("not loaded"); return }
        #expect(letter.deliveredTo == "admin@mydomain.example")
        #expect(letter.text.hasPrefix("Your mailbox is almost full."))
        let row = try #require(list.row(id: 11))
        #expect(JunkText.reasons(for: row, in: letter)
            == ["PHISHING_SUBJECT (3.50)", "RBL_SPAMHAUS_CSS (2.00)", "DMARC_POLICY_REJECT (2.00)", "score 8.50"])
        // Opening junk does not make it seen: only ⌫ does.
        #expect(core.snapshot(of: 11)?.seen == false)
        // The same letter, once it is not junk, lists no reasons.
        var rescued = row
        rescued.place = .inbox
        #expect(JunkText.reasons(for: rescued, in: letter).isEmpty)
    }

    @Test func theActionBarOffersUnsubscribeOnlyWhenThereIsATrustworthyOne() {
        select(10)
        let offered = panel.actions
        #expect(offered.actions.map { "\($0.title) \($0.key ?? "")" } == ["Seen ⌫", "Not junk I", "Unsubscribe U", "Open Enter"])
        #expect(offered.actions.first?.prominent == true)
        #expect(offered.note == "Seen junk leaves the list and is removed by itself within about 30 days.")
        select(11)
        let none = panel.actions
        #expect(none.actions.map(\.title) == ["Seen", "Not junk", "Open"])
        #expect(none.note == "Seen junk leaves the list and is removed by itself within about 30 days."
            + " No trustworthy unsubscribe for this sender.")
    }

    // MARK: U

    @Test func uWithoutATrustworthyUnsubscribeOnlySaysWhy() {
        select(11)
        worker.drain()  // the selection's letter prefetch
        #expect(panel.handle(.unsubscribe))
        #expect(list.toast?.text == "No trustworthy unsubscribe for this sender. Unsubscribing would confirm your address.")
        #expect(list.toast?.canTakeBack == false)
        #expect(ids.contains(11))
        #expect(list.selectedID == 11)
        #expect(list.undoDepth == 0)
        #expect(worker.pending == 0, "nothing asked of the core")
        #expect(core.snapshot(of: 11)?.place == .junk)
        #expect(core.outboxIDs.isEmpty)
    }

    @Test func uErasesAtOnceAndQueuesTheRequestForTenSeconds() throws {
        select(10)
        let before = Date()
        #expect(panel.handle(.unsubscribe))
        // On screen before the core is asked.
        #expect(!ids.contains(10))
        #expect(list.selectedID == 11, "the selection moves on as after ⌫")
        #expect(list.counts.junkUnseen == 4)
        #expect(list.toast?.text == "Unsubscribed from Rozetka. Message erased.")
        #expect(list.toast?.canTakeBack == true)
        #expect(list.undoDepth == 1)
        worker.drain()
        #expect(core.snapshot(of: 10)?.place == .trash)
        let id = try #require(core.outboxIDs.last)
        #expect(core.outgoingState(id) == nil, "waiting out its delay")
        let wait = try #require(core.due(id)).timeIntervalSince(before)
        #expect(wait >= 9.5 && wait <= 11)
        #expect(junk.waiting == 1)
        #expect(core.unsubscribed.isEmpty)
        #expect(!ids.contains(10), "the reload after it does not bring it back")
    }

    @Test func uIsOnlyForJunk() throws {
        #expect(!panel.handle(.unsubscribe), "a mat letter is selected")
        var mat = try #require(list.row(id: 1))
        mat.canUnsubscribe = true
        #expect(!junk.unsubscribe(mat))
        #expect(list.toast == nil)
        #expect(core.outboxIDs.isEmpty)
    }

    @Test func uWaitsLikeDeleteAfterASyncMovedTheSelection() {
        select(9)
        core.vanish(9)
        list.reload()
        worker.drain()
        #expect(list.selectedID == 10)
        #expect(!panel.handle(.unsubscribe), "never erased blind")
        #expect(ids.contains(10))
        list.selectionShown(10)
        clock.advance(0.5)
        #expect(panel.handle(.unsubscribe))
        #expect(!ids.contains(10))
    }

    // MARK: Taking it back

    @Test func zWithinTheDelayCancelsTheRequestAndPutsItBackInJunk() throws {
        let id = try #require(unsubscribe(10))
        #expect(panel.handle(.takeBack))
        #expect(ids.contains(10))
        #expect(list.selectedID == 10)
        #expect(list.counts.junkUnseen == 5)
        #expect(list.toast?.text == "Taken back.")
        worker.drain()
        #expect(core.outgoingState(id) == .cancelled)
        #expect(junk.waiting == 0, "a cancelled request has no outcome to wait for")
        #expect(core.snapshot(of: 10)?.place == .junk)
        #expect(core.snapshot(of: 10)?.seen == false)
        core.releaseOutgoing()
        #expect(core.unsubscribed.isEmpty, "never sent")
        #expect(list.toast?.text == "Taken back.")
        #expect(list.undoDepth == 0)
    }

    @Test func zBeforeTheCoreWasEvenAskedStillCancels() throws {
        select(10)
        #expect(panel.handle(.unsubscribe))
        #expect(panel.handle(.takeBack))
        #expect(ids.contains(10))
        worker.drain()
        let id = try #require(core.outboxIDs.last)
        #expect(core.outgoingState(id) == .cancelled)
        #expect(core.snapshot(of: 10)?.place == .junk)
        #expect(ids.contains(10))
    }

    @Test func zAfterTheRequestWentStillPutsItBackAndSaysSo() throws {
        let id = try #require(unsubscribe(14))
        core.releaseOutgoing()
        worker.drain()
        #expect(core.unsubscribed == [14])
        #expect(core.outgoingState(id) == .sent)
        #expect(junk.waiting == 0)
        #expect(list.toast?.text == "Unsubscribed from DevTools Weekly. Message erased.", "a sent request says nothing")
        #expect(panel.handle(.takeBack))
        #expect(ids.contains(14))
        worker.drain()
        #expect(list.toast?.text == "Back in Junk. The unsubscribe was already sent.")
        #expect(list.toast?.canTakeBack == false)
        #expect(core.snapshot(of: 14)?.place == .junk)
        #expect(ids.contains(14))
    }

    @Test func aRefusedTakeBackCanBeTriedAgainWithoutAskingTwice() throws {
        let id = try #require(unsubscribe(10))
        // On its way already: Z moves it back itself, and the store refuses.
        core.state.withLock { $0.outbox[id]?.state = .sent }
        #expect(panel.handle(.takeBack))
        core.refuseNext = true
        worker.drain()
        #expect(list.toast?.text == "Not taken back: The store refused the change.")
        #expect(list.undoDepth == 1)
        #expect(!ids.contains(10), "read again: it is still erased")
        #expect(panel.handle(.takeBack))
        worker.drain()
        #expect(core.snapshot(of: 10)?.place == .junk)
        #expect(list.toast?.text == "Back in Junk. The unsubscribe was already sent.", "what the cancel answered is kept")
        #expect(ids.contains(10))
    }

    @Test func aCancelledUnsubscribeIsBackInJunkByTheCoreItself() throws {
        let id = try #require(unsubscribe(10))
        #expect(panel.handle(.takeBack))
        worker.drain()
        #expect(core.outgoingState(id) == .cancelled)
        #expect(core.snapshot(of: 10)?.place == .junk)
        #expect(!core.applied.contains(.junk), "the cancel moved it, in the same transaction")
        #expect(ids.contains(10))
    }

    // MARK: When the core refuses or the request fails

    @Test func aRefusedUnsubscribeComesBackWithNothingToTakeBack() {
        select(10)
        core.refuseNext = true
        #expect(panel.handle(.unsubscribe))
        #expect(!ids.contains(10))
        worker.drain()
        #expect(list.toast?.text == "Not done: The store refused the change.")
        #expect(list.toast?.canTakeBack == false)
        #expect(list.undoDepth == 0)
        #expect(ids.contains(10))
        #expect(core.snapshot(of: 10)?.place == .junk)
        #expect(core.outboxIDs.isEmpty)
        #expect(junk.waiting == 0)
    }

    @Test func aFailedRequestSaysSoAndTheCoreHasPutTheMessageBackInJunk() throws {
        let id = try #require(unsubscribe(10))
        select(12)
        core.failOutgoing(id, "The server answered 500.")
        #expect(core.snapshot(of: 10)?.place == .junk, "the core moved it with the failure")
        worker.drain()
        #expect(list.toast?.text == "Unsubscribe failed: The server answered 500.")
        #expect(list.toast?.canTakeBack == false)
        #expect(list.undoDepth == 0, "nothing left to take back")
        #expect(junk.waiting == 0)
        #expect(!core.applied.contains(.junk), "the window moves nothing")
        #expect(ids.contains(10))
        #expect(list.selectedID == 12, "the selection stays where the owner left it")
        #expect(!panel.handle(.takeBack))
    }

    @Test func aFailureWithNoWindowToHearItStillLeavesTheMessageInJunk() throws {
        // Queued before a restart: this window never queued it.
        let id = try core.unsubscribe(id: 10, delay: 3600)
        worker.drain()
        core.failOutgoing(id, "The server answered 500.")
        worker.drain()
        #expect(core.snapshot(of: 10)?.place == .junk)
        #expect(list.toast?.text != JunkText.failed("The server answered 500."), "not this window's to say")
    }

    @Test func aFailureAfterATakeBackDoesNotMoveItAgain() throws {
        let id = try #require(unsubscribe(10))
        // On its way when Z comes (no longer cancellable, no outcome yet).
        core.state.withLock { $0.outbox[id]?.state = .sent }
        #expect(panel.handle(.takeBack))
        worker.drain()
        #expect(list.toast?.text == "Back in Junk. The unsubscribe was already sent.")
        let applied = core.applied.count
        // It then fails: said, and the message, already back, stays put.
        list.feed.outgoing(id, .failed("Timed out."))
        #expect(list.toast?.text == "Unsubscribe failed: Timed out.")
        worker.drain()
        #expect(core.applied.count == applied)
        #expect(core.snapshot(of: 10)?.place == .junk)
        #expect(ids.filter { $0 == 10 }.count == 1)
    }

    @Test func outcomesForOtherIdsAreNotOurs() throws {
        let id = try #require(unsubscribe(10))
        let toast = list.toast
        // A reply's outbox entry, and an id nobody queued.
        var draft = Draft.new
        draft.from = "shop@mydomain.example"
        draft.to = ["friend@example.org"]
        let sent = try core.send(draft, delay: 3600)
        list.feed.outgoing(sent, .failed("Refused by the server."))
        list.feed.outgoing(999, .failed("Nope."))
        #expect(list.toast == toast)
        #expect(junk.waiting == 1)
        #expect(list.undoDepth == 1)
        // Ours, sent: nothing to say, nothing to wait for.
        list.feed.outgoing(id, .sent)
        #expect(list.toast == toast)
        #expect(junk.waiting == 0)
        // Heard once: a second word about it is ignored.
        list.feed.outgoing(id, .failed("Late."))
        #expect(list.toast == toast)
        worker.drain()
        #expect(core.snapshot(of: 10)?.place == .trash)
    }

    @Test func twoUnsubscribesAreTakenBackNewestFirst() throws {
        let first = try #require(unsubscribe(10))
        let second = try #require(unsubscribe(14))
        #expect(list.toast?.text == "Unsubscribed from DevTools Weekly. Message erased.")
        #expect(panel.handle(.takeBack))
        worker.drain()
        #expect(core.outgoingState(second) == .cancelled)
        #expect(core.outgoingState(first) == nil)
        #expect(ids.contains(14) && !ids.contains(10))
        core.releaseOutgoing()
        worker.drain()
        #expect(core.unsubscribed == [10])
        #expect(junk.waiting == 0)
    }
}
