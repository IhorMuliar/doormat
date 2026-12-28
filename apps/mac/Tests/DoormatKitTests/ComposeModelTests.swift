import Foundation
import Testing
@testable import DoormatKit

/// Writing against the fake core: a reply in place and new mail on the
/// sheet, the From picker, files, the delayed send and taking it back, a
/// send that fails later, Esc, and every sentence the prototype says.
@MainActor
struct ComposeModelTests {
    let now = Date()
    let core: FakeMailCore
    let worker = ManualWorker()
    let list: CatchUpModel
    let panel: PanelModel
    var compose: ComposeModel { panel.compose }

    init() {
        core = FakeMailCore(sample: .desk, now: now)
        list = CatchUpModel(core: core, worker: worker, toastDuration: .seconds(3600))
        panel = PanelModel(list: list)
        list.start()
        worker.drain()
        core.settle()
        worker.drain()
    }

    /// Selects a mat row by id.
    private func select(_ id: Int64) {
        while list.selectedID != id, list.handle(.previous) {}
        while list.selectedID != id, list.handle(.next) {}
        #expect(list.selectedID == id)
    }

    /// R on the Meta letter, sent to facebook@mydomain.example.
    private func replyToMeta() {
        select(4)
        #expect(panel.handle(.reply))
        worker.drain()
    }

    private var toast: String? { list.toast?.text }

    // MARK: Replying

    @Test func rOpensTheLetterWithTheReplyUnderItFromTheAddressItWasSentTo() {
        select(4)
        #expect(panel.handle(.reply))
        #expect(compose.isReplying, "in place at once")
        #expect(compose.replyingTo == 4)
        #expect(list.openID == 4, "the letter opens")
        #expect(compose.loading)
        #expect(compose.fromTitle == "…")
        worker.drain()
        #expect(!compose.loading)
        #expect(compose.from == "facebook@mydomain.example")
        #expect(compose.fromIsArrival, "marked: the address it was sent to")
        #expect(compose.fixedTo == "case@support.meta.example")
        #expect(compose.fixedSubject == "Re: About your ad account review")
        #expect(!compose.picking)
        #expect(!compose.needsFrom)
        #expect(compose.focusRequest?.field == .text)
        #expect(panel.view == .list)
        #expect(!compose.isWritingNew)
        #expect(panel.actions == .none, "the action bar is hidden")
        #expect(compose.caption == nil)
    }

    @Test func whileReplyingTheListKeysDoNothing() {
        replyToMeta()
        for command in [PanelCommand.next, .previous, .open, .putAway, .erase, .rescue, .copyCode, .tab, .search,
                        .write, .reply, .pin, .unsubscribe, .backOnMat, .toggleFiles, .save, .openMessage] {
            #expect(!panel.handle(command), "\(command)")
        }
        worker.drain()
        #expect(list.selectedID == 4)
        #expect(list.openID == 4)
        #expect(core.snapshot(of: 4)?.place == .inbox)
        #expect(panel.view == .list)
        #expect(compose.replyingTo == 4)
    }

    @Test func junkAndErasedMailAreNotRepliedTo() throws {
        let junk = try #require(list.rows.first { $0.place == .junk })
        #expect(!compose.reply(to: junk))
        let erased = try #require(try core.row(id: 23))
        #expect(erased.place == .trash)
        #expect(!compose.reply(to: erased))
        #expect(compose.draft == nil)
    }

    @Test func aReplyToMailSentToAnAccountComesFromThatAccount() {
        select(2)
        panel.handle(.reply)
        worker.drain()
        #expect(compose.from == "me@work.example")
        #expect(compose.fromIsArrival, "the address it was sent to is the account")
        #expect(compose.fixedSubject == "Re: Load test window on Thursday", "one Re:")
    }

    @Test func aReplyThatCannotBeReadSaysSoAndCloses() {
        select(4)
        panel.handle(.reply)
        core.vanish(4)
        worker.drain()
        #expect(compose.draft == nil)
        #expect(!compose.isReplying)
        #expect(toast == "Not done: No message 4")
    }

    @Test func aReplyThatCannotBeReadKeepsWhatWasTypedMeanwhile() {
        select(4)
        panel.handle(.reply)
        compose.setText("Typed while it loaded")
        core.vanish(4)
        worker.drain()
        #expect(toast == "Not done: No message 4")
        #expect(compose.draft?.text == "Typed while it loaded", "nothing typed is lost")
        #expect(compose.needsFrom)
        #expect(compose.picking)
    }

    @Test func sendWhileTheReplyIsStillLoadingWaits() {
        select(4)
        panel.handle(.reply)
        #expect(panel.handle(.send))
        #expect(toast == nil, "no From warning while From is on its way")
        #expect(core.sentDrafts.isEmpty)
    }

    // MARK: The From picker

    @Test func thePickerOffersTheArrivalAddressThenTheOwnersThenAnyName() {
        replyToMeta()
        #expect(compose.fromChoices.first == "facebook@mydomain.example")
        #expect(Array(compose.fromChoices[1...4]) == ["me@work.example", "me@gmail.example", "me@mydomain.example",
                                                      "me@university.example"])
        #expect(compose.fromChoices.count == Set(compose.fromChoices.map { $0.lowercased() }).count, "none twice")
        #expect(compose.domains == ["mydomain.example"])

        compose.togglePicker()
        #expect(compose.picking)
        #expect(compose.focusRequest?.field == .alias)
        compose.choose("me@work.example")
        #expect(compose.from == "me@work.example")
        #expect(!compose.fromIsArrival, "no longer the address it was sent to")
        #expect(!compose.picking)
        #expect(compose.focusRequest?.field == .text)
        compose.togglePicker()
        compose.choose("facebook@mydomain.example")
        #expect(compose.fromIsArrival)
        compose.togglePicker()
        compose.togglePicker()
        #expect(!compose.picking, "the From button closes it again")
    }

    @Test func fromOffersTheAccountsThenWhatIsTyped() {
        panel.handle(.write)
        worker.drain()
        #expect(compose.senderOptions.map(\.address) == ["me@work.example", "me@gmail.example", "me@mydomain.example", "me@university.example"])
        #expect(compose.senderOptions.map(\.accountID) == [1, 2, 3, 4])
        compose.setAlias("pens")
        #expect(compose.senderOptions == [SenderOption(address: "penstore@mydomain.example", accountID: nil, isNew: false),
                                          SenderOption(address: "pens@mydomain.example", accountID: nil, isNew: true)])
        compose.moveHighlight(by: -1)
        compose.chooseHighlighted()
        #expect(compose.from == "pens@mydomain.example", "a name made on the spot")
        #expect(!compose.picking && compose.alias.isEmpty)
        #expect(compose.focusRequest?.field == .to, "new mail with no To yet")
        compose.togglePicker()
        compose.setAlias("магазин")
        compose.chooseHighlighted()
        #expect(compose.from == "магазин@mydomain.example", "typed in any script")
        compose.togglePicker()
        compose.setAlias("two words")
        #expect(compose.senderOptions.isEmpty)
        compose.setAlias("shop@elsewhere.example")
        #expect(compose.senderOptions.isEmpty, "not a domain of the owner's")
    }

    @Test func escStepsOutOfTheAddressesBeforeItClosesTheDraft() {
        panel.handle(.write)
        worker.drain()
        compose.setAlias("pen")
        #expect(panel.handle(.escape))
        #expect(compose.alias.isEmpty && compose.picking)
        compose.choose("me@work.example")
        compose.togglePicker()
        #expect(panel.handle(.escape))
        #expect(!compose.picking && compose.from == "me@work.example" && compose.draft != nil)
        #expect(panel.handle(.escape))
        #expect(compose.draft == nil)
    }

    @Test func goingOnWithoutChoosingClosesTheAddresses() {
        panel.handle(.write)
        worker.drain()
        compose.leftSender()
        #expect(!compose.picking && compose.needsFrom && !compose.canSend)
        compose.setTo("friend@example.org")
        compose.choose("me@work.example")
        #expect(compose.canSend)
    }

    // MARK: New mail

    @Test func wStartsANewEmailWithFromToBeChosen() {
        #expect(panel.handle(.write))
        #expect(panel.view == .write)
        #expect(compose.isWritingNew)
        #expect(!compose.isReplying)
        #expect(panel.caption == PanelCaption("New email", escape: "cancel"))
        #expect(compose.needsFrom, "the warning style")
        #expect(compose.fromTitle == "Choose your address")
        #expect(compose.picking, "the picker is open")
        #expect(compose.focusRequest?.field == .alias)
        #expect(!compose.isReply)
        worker.drain()
        #expect(compose.fromChoices == (try? core.senders())?.addresses.map(\.address))
        #expect(!panel.handle(.next))
        #expect(!panel.handle(.putAway))
        #expect(list.selectedID == 1)
    }

    @Test func sendingAsksForFromThenToThenSends() throws {
        panel.handle(.write)
        worker.drain()
        compose.togglePicker()
        #expect(!compose.picking)
        compose.setTo("friend@example.org")
        #expect(panel.handle(.send))
        #expect(toast == "Choose who this is from first.")
        #expect(compose.picking, "the picker opens")
        #expect(compose.focusRequest?.field == .alias)
        compose.choose("me@mydomain.example")
        compose.setTo("friend")
        panel.handle(.send)
        #expect(toast == "Add who it is to.")
        #expect(compose.focusRequest?.field == .to)
        #expect(compose.draft != nil)
        compose.setTo("friend@example.org, other@example.org")
        compose.setSubject("Ключі від квартири")
        compose.setText("Привіт! Ключі в пані Галі, кв. 14.")
        #expect(panel.handle(.send))
        #expect(toast == "Sent from me@mydomain.example.")
        #expect(list.toast?.canTakeBack == true)
        #expect(compose.draft == nil)
        #expect(panel.view == .list)
        worker.drain()
        core.releaseOutgoing()
        worker.drain()
        let sent = try #require(core.sentDrafts.first)
        #expect(sent.from == "me@mydomain.example")
        #expect(sent.to == ["friend@example.org", "other@example.org"])
        #expect(sent.subject == "Ключі від квартири")
        #expect(sent.text == "Привіт! Ключі в пані Галі, кв. 14.")
        #expect(sent.replyTo == nil)
        #expect(core.sentDrafts.count == 1)
    }

    @Test func toIsSplitAtCommasSemicolonsAndSpaces() {
        #expect(ComposeModel.addresses(" a@b.example, c@d.example;e@f.example  g@h.example ")
                == ["a@b.example", "c@d.example", "e@f.example", "g@h.example"])
        #expect(ComposeModel.looksLikeAddress("x@y"))
        #expect(!ComposeModel.looksLikeAddress("x@"))
        #expect(!ComposeModel.looksLikeAddress("@y"))
        #expect(!ComposeModel.looksLikeAddress("x@y@z"))
        #expect(!ComposeModel.looksLikeAddress("xy"))
    }

    // MARK: Sending a reply and taking it back

    @Test func sendingAReplyPutsTheLetterAwayAndZBringsBothBack() throws {
        replyToMeta()
        compose.setText("The website is https://example.org.")
        #expect(panel.handle(.send))
        #expect(toast == "Sent from facebook@mydomain.example. Letter put away.")
        #expect(list.toast?.canTakeBack == true)
        #expect(list.row(id: 4) == nil, "off the mat at once")
        #expect(!compose.isReplying)
        #expect(compose.draft == nil)
        worker.drain()
        #expect(core.snapshot(of: 4)?.place == .archive)
        #expect(core.outgoingState(1) == nil, "waiting out its delay")

        #expect(panel.handle(.takeBack))
        worker.drain()
        #expect(toast == "Back in your draft. Nothing was sent.")
        #expect(core.outgoingState(1) == .cancelled)
        #expect(core.snapshot(of: 4)?.place == .inbox, "the letter is back on the mat")
        #expect(list.row(id: 4) != nil)
        #expect(list.openID == 4, "open again, with the draft under it")
        #expect(compose.replyingTo == 4)
        #expect(compose.text == "The website is https://example.org.")
        #expect(compose.from == "facebook@mydomain.example")
        #expect(compose.fromIsArrival)
        core.releaseOutgoing()
        #expect(core.sentDrafts.isEmpty, "nothing was sent")

        // Sent again, it goes once.
        panel.handle(.send)
        worker.drain()
        core.releaseOutgoing()
        worker.drain()
        #expect(core.sentDrafts.map(\.text) == ["The website is https://example.org."])
        #expect(core.sentDrafts.first?.replyTo == 4)
    }

    @Test func zAfterTheSendHasGoneSaysSo() {
        replyToMeta()
        compose.setText("Done.")
        panel.handle(.send)
        worker.drain()
        core.releaseOutgoing()
        worker.drain()
        #expect(panel.handle(.takeBack))
        worker.drain()
        #expect(toast == "Already sent: it cannot be taken back.")
        #expect(core.snapshot(of: 4)?.place == .archive, "the letter stays put away")
        #expect(compose.draft == nil)
        #expect(core.sentDrafts.count == 1)
    }

    @Test func zBeforeTheCoreHasQueuedItStillCancels() {
        replyToMeta()
        compose.setText("Quick.")
        panel.handle(.send)
        // Z in the same moment: the take-back waits behind the send.
        panel.handle(.takeBack)
        worker.drain()
        #expect(toast == "Back in your draft. Nothing was sent.")
        #expect(core.outgoingState(1) == .cancelled)
        #expect(core.snapshot(of: 4)?.place == .inbox)
        #expect(compose.text == "Quick.")
    }

    @Test func aReplyToALetterNotOnTheMatLeavesItWhereItIs() throws {
        let away = try #require(try core.row(id: 19))
        #expect(away.place == .archive)
        #expect(compose.reply(to: away))
        worker.drain()
        #expect(compose.fixedTo == "support@penstore.example", "its Reply-To")
        #expect(compose.from == "penstore@mydomain.example")
        // Not on screen in this test (search is another package): on the sheet.
        #expect(compose.isWritingNew)
        #expect(panel.caption == PanelCaption("Reply", escape: "cancel"))
        compose.setText("Is the nib replaceable?")
        panel.handle(.send)
        #expect(toast == "Sent from penstore@mydomain.example.")
        worker.drain()
        #expect(core.snapshot(of: 19)?.place == .archive)
    }

    // MARK: When a send does not go

    @Test func aSendTheCoreRefusesBringsTheDraftBack() {
        let id = core.deliver(Sample.Template(account: Sample.own, to: "shop@\(Sample.domain)", name: "Nobody", email: "",
                                              subject: "No address", text: "Reply to nobody."),
                              receivedAt: now.addingTimeInterval(-5))
        list.reload()
        worker.drain()
        select(id)
        panel.handle(.reply)
        worker.drain()
        compose.setText("Hello?")
        panel.handle(.send)
        #expect(list.row(id: id) == nil)
        worker.drain()
        #expect(toast == "Not sent: Add who it is to.")
        #expect(compose.text == "Hello?")
        #expect(compose.replyingTo == id, "back under its letter, which is back on the mat")
        #expect(list.row(id: id) != nil)
        #expect(core.snapshot(of: id)?.place == .inbox)
        #expect(list.undoDepth == 0, "nothing to take back")
    }

    @Test func aSendThatFailsLaterBringsTheDraftBack() {
        panel.handle(.write)
        worker.drain()
        compose.choose("me@gmail.example")
        compose.setTo("friend@example.org")
        compose.setSubject("Lunch")
        compose.setText("Friday?")
        panel.handle(.send)
        worker.drain()
        #expect(compose.draft == nil)
        list.feed.outgoing(1, .failed("The server refused the message."))
        #expect(toast == "Not sent: The server refused the message.")
        #expect(panel.view == .write)
        #expect(compose.from == "me@gmail.example")
        #expect(compose.to == "friend@example.org")
        #expect(compose.subject == "Lunch")
        #expect(compose.text == "Friday?")
        // Heard once: a second word on the same id changes nothing.
        list.say("Other.", canTakeBack: false)
        list.feed.outgoing(1, .failed("Again."))
        #expect(toast == "Other.")
    }

    @Test func aFailureHeardBeforeTheSendCameBackStillBringsTheDraftBack() {
        panel.handle(.write)
        compose.choose("me@gmail.example")
        compose.setTo("friend@example.org")
        compose.setText("Early")
        panel.handle(.send)
        #expect(compose.draft == nil)
        // The core reports the end of outbox entry 1 before the send's own
        // answer (which names that id) reaches the main thread.
        list.feed.outgoing(1, .failed("Refused at once."))
        worker.drain()
        #expect(toast == "Not sent: Refused at once.")
        #expect(compose.text == "Early")
        #expect(panel.view == .write)
        #expect(list.undoDepth == 0)
    }

    @Test func outcomesOfSendsThisPartDidNotQueueAreIgnored() {
        list.feed.outgoing(42, .failed("Unsubscribe failed."))
        list.feed.outgoing(43, .sent)
        #expect(toast == nil)
        #expect(compose.draft == nil)
        // A send that went is forgotten: a late failure for it is not ours.
        panel.handle(.write)
        compose.choose("me@gmail.example")
        compose.setTo("friend@example.org")
        panel.handle(.send)
        worker.drain()
        list.feed.outgoing(1, .sent)
        list.say("Quiet.", canTakeBack: false)
        list.feed.outgoing(1, .failed("Late."))
        #expect(toast == "Quiet.")
        #expect(compose.draft == nil)
    }

    @Test func aDraftThatComesBackWhileAnotherIsOpenWaitsForIt() {
        panel.handle(.write)
        compose.choose("me@gmail.example")
        compose.setTo("first@example.org")
        compose.setText("First.")
        panel.handle(.send)
        worker.drain()
        panel.handle(.write)
        compose.setText("Second, being written.")
        list.feed.outgoing(1, .failed("Offline."))
        #expect(toast == "Not sent: Offline.")
        #expect(compose.text == "Second, being written.", "the open draft is not replaced")
        panel.handle(.escape)
        #expect(toast == "Draft closed.")
        #expect(compose.text == "First.", "the failed one opens next")
        #expect(compose.to == "first@example.org")
    }

    // MARK: A draft is never lost

    @Test func aFailedSendsDraftIsLetGoOnlyOnceItIsSentAgain() throws {
        panel.handle(.write)
        compose.choose("me@gmail.example")
        compose.setTo("friend@example.org")
        compose.setText("Friday?")
        panel.handle(.send)
        worker.drain()
        core.failOutgoing(1, "It may not have been sent. Look in Sent before sending it again.")
        worker.drain()
        #expect(toast == "Not sent: It may not have been sent. Look in Sent before sending it again.")
        #expect(compose.text == "Friday?")
        #expect(!core.isDiscarded(1), "kept by the core while the draft is on screen")
        panel.handle(.send)
        worker.drain()
        #expect(core.isDiscarded(1), "sent again: let go")
        core.releaseOutgoing()
        #expect(core.sentDrafts.map(\.text) == ["Friday?"])
    }

    @Test func aSendTakenBackKeepsItsDraftUntilItIsSentAgain() {
        replyToMeta()
        compose.setText("Wait.")
        panel.handle(.send)
        worker.drain()
        panel.handle(.takeBack)
        worker.drain()
        #expect(core.outgoingState(1) == .cancelled)
        #expect(!core.isDiscarded(1))
        #expect(compose.text == "Wait.")
        panel.handle(.send)
        worker.drain()
        #expect(core.isDiscarded(1))
    }

    @Test func aSendQueuedBeforeTheAppStartedThatFailsNowComesBackAtOnce() throws {
        let draft = Draft(replyTo: nil, from: "me@gmail.example", fromIsArrival: false, to: ["friend@example.org"],
                          subject: "Lunch", text: "Friday?", files: [], account: "me@gmail.example")
        let id = try core.send(draft, delay: 3600)
        core.failOutgoing(id, "The server refused the message.")
        worker.drain()
        #expect(toast == "Not sent: The server refused the message.")
        #expect(panel.view == .write)
        #expect(compose.from == "me@gmail.example")
        #expect(compose.to == "friend@example.org")
        #expect(compose.subject == "Lunch")
        #expect(compose.text == "Friday?")
        // Heard twice: it comes back once.
        list.say("Other.", canTakeBack: false)
        list.feed.outgoing(id, .failed("Again."))
        worker.drain()
        #expect(toast == "Other.")
    }

    @Test func draftsLeftFromBeforeTheAppStartedWaitForThePanelThenTheNewestOpens() throws {
        let core = FakeMailCore(sample: .desk, now: now)
        let older = try core.send(Draft(replyTo: nil, from: "me@gmail.example", fromIsArrival: false,
                                        to: ["a@example.org"], subject: "Older", text: "One.", files: []), delay: 3600)
        let newer = try core.send(Draft(replyTo: nil, from: "me@work.example", fromIsArrival: false,
                                        to: ["b@example.org"], subject: "Newer", text: "Two.", files: []), delay: 3600)
        core.failOutgoing(older, "It may not have been sent. Look in Sent before sending it again.")
        _ = try core.cancelOutgoing(id: newer)
        let worker = ManualWorker()
        let list = CatchUpModel(core: core, worker: worker, toastDuration: .seconds(3600))
        let panel = PanelModel(list: list)
        list.start()
        worker.drain()
        #expect(panel.compose.draft == nil, "quiet until the panel is shown")
        #expect(panel.compose.leftOverCount == 2)
        panel.panelShown()
        #expect(panel.compose.text == "Two.", "the newest first")
        #expect(list.toast?.text == "Back in your draft. Nothing was sent.")
        #expect(panel.view == .write)
        panel.handle(.send)
        worker.drain()
        #expect(core.isDiscarded(newer))
        #expect(panel.compose.text == "One.", "then the next")
        #expect(list.toast?.text == "Not sent: It may not have been sent. Look in Sent before sending it again.")
        #expect(!core.isDiscarded(older))
        panel.panelShown()
        #expect(panel.compose.text == "One.", "shown again: nothing new opens")
    }

    @Test func aKeptDraftClosedIsLetGoOnlyAfterItsTakeBackWindow() async throws {
        let core = FakeMailCore(sample: .desk, now: now)
        let worker = ManualWorker()
        let list = CatchUpModel(core: core, worker: worker, toastDuration: .milliseconds(100))
        let panel = PanelModel(list: list)
        list.start()
        worker.drain()
        for id in [Int64(1), 2] {
            _ = try core.send(Draft(replyTo: nil, from: "me@gmail.example", fromIsArrival: false,
                                    to: ["a@example.org"], subject: "S\(id)", text: "", files: []), delay: 3600)
            core.failOutgoing(id, "Offline.")
            worker.drain()
        }
        #expect(panel.compose.subject == "S1")
        // Closed even with nothing written: it can be taken back.
        panel.handle(.escape)
        #expect(panel.compose.subject == "S2", "the next one opens")
        #expect(list.toast?.text == "Not sent: Offline.", "saying why it is back")
        panel.handle(.escape)
        #expect(panel.handle(.takeBack), "Z brings S2 back within its window")
        try await Task.sleep(for: .milliseconds(400))
        worker.drain()
        #expect(core.isDiscarded(1), "S1's window passed")
        #expect(!core.isDiscarded(2), "S2 was taken back")
        #expect(panel.compose.subject == "S2")
        panel.handle(.escape)
        let depth = list.undoDepth
        try await Task.sleep(for: .milliseconds(400))
        worker.drain()
        #expect(core.isDiscarded(2))
        #expect(list.undoDepth == depth - 1, "no longer offered by Z")
    }

    // MARK: The draft on screen survives a quit or a crash

    /// The app starting again on the same core: a new window, its list read.
    private func restart() -> (PanelModel, ManualWorker) {
        let worker = ManualWorker()
        let list = CatchUpModel(core: core, worker: worker, toastDuration: .seconds(3600))
        let panel = PanelModel(list: list)
        list.start()
        worker.drain()
        core.settle()
        worker.drain()
        return (panel, worker)
    }

    @Test func newMailOnScreenIsKeptAtQuitAndOpensWhenThePanelIsNextShown() {
        panel.handle(.write)
        compose.choose("me@gmail.example")
        compose.setTo("friend@example.org")
        compose.setSubject("Lunch")
        compose.setText("Friday at noon?")
        compose.saveForQuit()
        worker.runWithoutDelivering()
        #expect(core.saved?.draft.text == "Friday at noon?")
        let (again, _) = restart()
        #expect(again.compose.draft == nil, "quiet until the panel is shown")
        again.panelShown()
        #expect(again.view == .write)
        #expect(again.compose.from == "me@gmail.example")
        #expect(again.compose.to == "friend@example.org")
        #expect(again.compose.subject == "Lunch")
        #expect(again.compose.text == "Friday at noon?")
        #expect(again.list.toast?.text == "Back in your draft.")
    }

    @Test func theDraftIsWrittenShortlyAfterEachChangeSoACrashKeepsIt() async throws {
        compose.saveDelay = .milliseconds(20)
        replyToMeta()
        compose.setText("Thanks, I")
        compose.setText("Thanks, I will look.")
        #expect(core.saved == nil, "not on every key")
        try await Task.sleep(for: .milliseconds(200))
        worker.drain()
        let saved = try #require(core.saved)
        #expect(saved.draft.replyTo == 4)
        #expect(saved.draft.text == "Thanks, I will look.")
        #expect(saved.draft.account == Sample.own, "the account that received it")
        // No quit: the app is simply gone, and starts again.
        let (again, _) = restart()
        again.panelShown()
        #expect(again.compose.replyingTo == 4, "back under its letter")
        #expect(again.compose.text == "Thanks, I will look.")
    }

    @Test func aReopenedDraftWithItsEditsComesBackOnceAfterAQuit() {
        panel.handle(.write)
        compose.choose("me@gmail.example")
        compose.setTo("friend@example.org")
        compose.setText("Friday?")
        panel.handle(.send)
        worker.drain()
        core.failOutgoing(1, "Offline.")
        worker.drain()
        #expect(compose.text == "Friday?")
        compose.setText("Friday, or Monday?")
        compose.saveForQuit()
        worker.runWithoutDelivering()
        #expect(core.saved?.entry == 1)
        let (again, againWorker) = restart()
        #expect(again.compose.leftOverCount == 1, "the kept copy of entry 1 is the same draft, older")
        again.panelShown()
        #expect(again.compose.text == "Friday, or Monday?")
        // Sent: the kept copy is let go with it, and nothing else comes.
        again.handle(.send)
        againWorker.drain()
        #expect(core.isDiscarded(1))
        #expect(core.saved == nil)
        #expect(again.compose.draft == nil)
    }

    @Test func aQueueThatFailsJustBeforeQuitStillLeavesTheDraftToComeBack() {
        panel.handle(.write)
        compose.choose("me@gmail.example")
        compose.setTo("friend@example.org")
        compose.setText("Last words.")
        core.refuseNextSend()
        panel.handle(.send)
        #expect(compose.draft == nil)
        // Quit now: the send runs and fails, its answer never reaches the
        // main thread, and the quit's own save has no draft on screen.
        compose.saveForQuit()
        worker.runWithoutDelivering()
        #expect(core.outboxIDs.isEmpty)
        let (again, _) = restart()
        again.panelShown()
        #expect(again.compose.text == "Last words.")
        #expect(again.compose.to == "friend@example.org")
    }

    @Test func aQueuedSendTakesTheSavedDraftWithIt() {
        panel.handle(.write)
        compose.choose("me@gmail.example")
        compose.setTo("friend@example.org")
        compose.setText("Sent.")
        compose.saveForQuit()
        worker.drain()
        #expect(core.saved != nil)
        panel.handle(.send)
        worker.drain()
        #expect(core.saved == nil)
        let (again, _) = restart()
        again.panelShown()
        #expect(again.compose.draft == nil)
    }

    @Test func aClosedDraftIsKeptUntilItsTakeBackWindowHasPassed() async throws {
        let core = FakeMailCore(sample: .desk, now: now)
        let worker = ManualWorker()
        let list = CatchUpModel(core: core, worker: worker, toastDuration: .milliseconds(100))
        let panel = PanelModel(list: list)
        list.start()
        worker.drain()
        panel.handle(.write)
        panel.compose.setTo("friend@example.org")
        panel.compose.setText("Maybe.")
        panel.handle(.escape)
        worker.drain()
        #expect(core.saved?.draft.text == "Maybe.", "a quit within the window keeps it")
        #expect(panel.handle(.takeBack))
        #expect(panel.compose.text == "Maybe.")
        try await Task.sleep(for: .milliseconds(250))
        worker.drain()
        #expect(core.saved?.draft.text == "Maybe.", "taken back: its window no longer lets it go")
        panel.handle(.escape)
        worker.drain()
        try await Task.sleep(for: .milliseconds(300))
        worker.drain()
        #expect(core.saved == nil, "closed past its take-back")
        // An empty draft closed keeps nothing.
        panel.handle(.write)
        panel.compose.saveForQuit()
        worker.drain()
        #expect(core.saved != nil)
        panel.handle(.escape)
        worker.drain()
        #expect(core.saved == nil)
    }

    // MARK: Sending a kept draft again

    @Test func aDiscardTheCoreRefusesIsSaidAndTheDraftIsNotLost() async throws {
        let core = FakeMailCore(sample: .desk, now: now)
        let worker = ManualWorker()
        let list = CatchUpModel(core: core, worker: worker, toastDuration: .milliseconds(100))
        let panel = PanelModel(list: list)
        list.start()
        worker.drain()
        _ = try core.send(Draft(replyTo: nil, from: "me@gmail.example", fromIsArrival: false,
                                to: ["a@example.org"], subject: "Kept", text: "x", files: []), delay: 3600)
        core.failOutgoing(1, "Offline.")
        worker.drain()
        #expect(panel.compose.subject == "Kept")
        panel.handle(.escape)
        core.failNextDiscard()
        try await Task.sleep(for: .milliseconds(300))
        worker.drain()
        #expect(list.toast?.text == "The closed draft could not be let go: The store refused the change.")
        #expect(!core.isDiscarded(1), "still kept: it comes back next time")
    }

    @Test func aDraftSentAgainLetsItsKeptCopyGoInTheSameStep() {
        panel.handle(.write)
        compose.choose("me@gmail.example")
        compose.setTo("friend@example.org")
        compose.setText("Again.")
        panel.handle(.send)
        worker.drain()
        core.failOutgoing(1, "Offline.")
        worker.drain()
        panel.handle(.send)
        // The queue and the discard are one call into the core: there is
        // no moment with two copies, nor a discard whose failure is lost.
        worker.step()
        #expect(core.isDiscarded(1))
        #expect(core.outboxIDs.count == 2)
    }

    @Test func anEarlyFailureReopensTheDraftOnceWhateverTheOrder() {
        panel.handle(.write)
        compose.choose("me@gmail.example")
        compose.setTo("friend@example.org")
        compose.setText("Once.")
        panel.handle(.send)
        // The send runs and the core reports its failure before the send's
        // own answer reaches the main thread.
        core.failOutgoingWhenQueued(1, "Refused at once.")
        list.feed.outgoing(1, .failed("Refused at once."))
        worker.drain()
        #expect(compose.text == "Once.")
        #expect(toast == "Not sent: Refused at once.")
        panel.handle(.escape)
        #expect(compose.draft == nil, "it came back once, not twice")
        #expect(list.undoDepth == 1, "only the closed draft can be taken back")
    }

    // MARK: Which account sends a reply

    @Test func aReplyMovesToTheAccountThatCanSendItsFromAndSaysSo() throws {
        replyToMeta()
        #expect(compose.account == Sample.own, "the account that received it")
        compose.togglePicker()
        compose.choose("me@work.example")
        worker.drain()
        #expect(compose.account == "me@work.example")
        #expect(toast == "This reply goes through me@work.example: me@mydomain.example cannot send as me@work.example.")
        compose.togglePicker()
        compose.choose("facebook@mydomain.example")
        worker.drain()
        #expect(compose.account == Sample.own, "back to the receiving account, which can")
        compose.setText("Hi.")
        panel.handle(.send)
        worker.drain()
        core.releaseOutgoing()
        #expect(core.sentDrafts.first?.account == Sample.own)
    }

    @Test func aSendBeforeTheNewFromsAccountIsKnownGoesThroughTheRightOne() {
        replyToMeta()
        compose.togglePicker()
        compose.choose("me@work.example")
        worker.drain()
        #expect(compose.account == "me@work.example")
        // Back to an address the receiving account sends, and sent at once,
        // before the window has heard which account that is.
        compose.togglePicker()
        compose.choose("facebook@mydomain.example")
        compose.setText("Hi.")
        panel.handle(.send)
        worker.drain()
        core.releaseOutgoing()
        #expect(core.sentDrafts.first?.from == "facebook@mydomain.example")
        #expect(core.sentDrafts.first?.account == Sample.own, "never the earlier From's account")
    }

    // MARK: Esc

    @Test func escClosesAnEmptyDraftQuietly() {
        replyToMeta()
        #expect(panel.handle(.escape))
        #expect(compose.draft == nil)
        #expect(toast == nil, "nothing was written")
        #expect(list.openID == 4, "the letter stays open")
        #expect(panel.handle(.escape), "then Esc closes the letter")
        #expect(list.openID == nil)
        panel.handle(.write)
        #expect(panel.handle(.escape))
        #expect(toast == nil)
        #expect(panel.view == .list)
    }

    @Test func escOnADraftWithSomethingWrittenCanBeTakenBack() {
        replyToMeta()
        compose.togglePicker()
        compose.choose("me@work.example")
        compose.setText("Half a thought")
        let depth = list.undoDepth
        #expect(panel.handle(.escape))
        #expect(toast == "Draft closed.")
        #expect(list.toast?.canTakeBack == true)
        #expect(list.undoDepth == depth + 1)
        #expect(compose.draft == nil)
        let opened = compose.opened
        #expect(panel.handle(.takeBack))
        #expect(toast == "Back in your draft. Nothing was sent.")
        #expect(compose.opened == opened + 1, "the fields are filled again")
        #expect(compose.text == "Half a thought")
        #expect(compose.from == "me@work.example")
        #expect(compose.replyingTo == 4)
        #expect(list.openID == 4)
    }

    @Test func escOnNewMailWithOnlyToTypedCanBeTakenBack() {
        panel.handle(.write)
        compose.setTo("friend@example.org")
        panel.handle(.escape)
        #expect(toast == "Draft closed.")
        panel.handle(.takeBack)
        #expect(panel.view == .write)
        #expect(compose.to == "friend@example.org")
        #expect(compose.picking, "as it was")
    }

    @Test func zWhileADraftIsOnScreenTakesNothingBack() {
        // Something to take back: 1 put away.
        list.handle(.putAway)
        worker.drain()
        #expect(list.undoDepth == 1)
        // A reply in place: Z (the key or the toast's button) does nothing.
        replyToMeta()
        compose.setText("Hello")
        #expect(!panel.handle(.takeBack))
        worker.drain()
        #expect(list.undoDepth == 1)
        #expect(core.snapshot(of: 1)?.place == .archive)
        #expect(compose.replyingTo == 4 && compose.text == "Hello")
        // On the write sheet neither.
        core.move(4, to: .archive)
        list.reload()
        worker.drain()
        #expect(panel.view == .write)
        #expect(!panel.handle(.takeBack))
        #expect(list.undoDepth == 1)
        // With the draft closed, Z takes back the closing first, then the put-away.
        #expect(panel.handle(.escape))
        #expect(list.undoDepth == 2)
        #expect(panel.handle(.takeBack))
        #expect(compose.text == "Hello")
    }

    // MARK: Files

    @Test func filesAreAttachedUpTo25MBInAll() throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("compose-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        func file(_ name: String, megabytes: Int) throws -> URL {
            let url = folder.appendingPathComponent(name)
            FileManager.default.createFile(atPath: url.path, contents: nil)
            let handle = try FileHandle(forWritingTo: url)
            try handle.truncate(atOffset: UInt64(megabytes) * 1024 * 1024)
            try handle.close()
            return url
        }
        let small = try file("акт-жовтень.pdf", megabytes: 1)
        let half = try file("half.zip", megabytes: 13)
        let big = try file("big.mov", megabytes: 26)

        panel.handle(.write)
        compose.attach([big])
        #expect(toast == "Files over 25 MB cannot be sent.")
        #expect(compose.files.isEmpty)
        compose.attach([small, half])
        #expect(compose.files == [small, half])
        #expect(compose.focusRequest?.field == .text)
        compose.attach([small])
        #expect(compose.files == [small, half], "the same file once")
        let other = try file("other.zip", megabytes: 12)
        compose.attach([other])
        #expect(toast == "Files over 25 MB cannot be sent.", "together over 25 MB")
        #expect(compose.files == [small, half])

        compose.choose("me@gmail.example")
        compose.setTo("friend@example.org")
        panel.handle(.send)
        worker.drain()
        core.releaseOutgoing()
        #expect(core.sentDrafts.first?.files == [small, half])
    }

    // MARK: The letter a notification opened

    @Test func aReplyFromTheNotificationsLetterFinishesIt() {
        var finished = 0
        list.onSingleFinished = { finished += 1 }
        list.openFromNotification(4, listShowing: false) { _ in }
        worker.drain()
        #expect(list.single?.id == 4)
        #expect(panel.handle(.reply))
        worker.drain()
        #expect(compose.replyingTo == 4, "in place under the letter shown alone")
        #expect(panel.view == .single)
        #expect(panel.actions == .none)
        compose.setText("Thanks.")
        panel.handle(.send)
        #expect(toast == "Sent from facebook@mydomain.example. Letter put away.")
        #expect(finished == 1)
        #expect(list.single == nil)
        worker.drain()
        #expect(core.snapshot(of: 4)?.place == .archive)
        // Z on the list afterwards: the letter and the draft come back there.
        panel.handle(.takeBack)
        worker.drain()
        #expect(toast == "Back in your draft. Nothing was sent.")
        #expect(list.row(id: 4) != nil)
        #expect(compose.replyingTo == 4)
        #expect(panel.view == .list)
    }

    // MARK: A reply whose letter leaves the screen

    @Test func aReplyWhoseLetterLeavesTheMatMovesToTheSheet() {
        replyToMeta()
        compose.setText("Still here")
        core.move(4, to: .archive)
        list.reload()
        worker.drain()
        #expect(list.row(id: 4) == nil)
        #expect(!compose.isReplying)
        #expect(compose.isWritingNew)
        #expect(panel.view == .write)
        #expect(panel.caption == PanelCaption("Reply", escape: "cancel"))
        #expect(compose.text == "Still here")
        #expect(compose.fixedTo == "case@support.meta.example")
        panel.handle(.send)
        #expect(toast == "Sent from facebook@mydomain.example.", "nothing to put away")
        worker.drain()
        core.releaseOutgoing()
        #expect(core.sentDrafts.first?.replyTo == 4)
    }

    @Test func nothingButEscAndSendActsWithNoDraft() {
        #expect(!compose.handle(.send))
        #expect(!compose.handle(.escape))
        #expect(compose.actions == .none)
        #expect(compose.openLetter == nil)
    }
}
