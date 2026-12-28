import Foundation
import Testing
@testable import DoormatKit

/// What goes on a banner, as a pure function.
struct BannerRulesTests {
    let when = Date(timeIntervalSince1970: 1_800_000_000)

    private func row(_ id: Int64, name: String = "DigitalOcean", email: String = "support@do.example",
                     subject: String = "Your sign-in code", preview: String = "Use 905 114 to finish signing in.",
                     code: String? = nil) -> MailRow {
        MailRow(id: id, ids: [id], account: "me@work.example", senderName: name, senderEmail: email,
                subject: subject, preview: preview, receivedAt: when, seen: false, flagged: false,
                hasAttachment: false, place: .inbox, code: code)
    }

    @Test func aLetterShowsSenderSubjectAndFirstLine() {
        let banner = BannerRules.letter(row(7, name: "Instagram", subject: "Is this your new phone number?",
                                            preview: "Someone added a phone number.\nIf this was not you, reply."))
        #expect(banner == Banner(id: "mail-7", title: "Instagram", subtitle: "Is this your new phone number?",
                                 body: "Someone added a phone number.", categoryID: "mail"))
        let actions = BannerRules.categories(for: [banner.categoryID]).first { $0.id == banner.categoryID }?.actions
        #expect(actions == [BannerAction(id: "put-away", title: "Put away")])
    }

    @Test func aCodeLeadsTheBodyAndItsButtonComesFirst() {
        let banner = BannerRules.letter(row(8, code: "905114"))
        #expect(banner.title == "DigitalOcean")
        #expect(banner.subtitle == "Your sign-in code")
        #expect(banner.body == "Code 905114 · Use 905 114 to finish signing in.")
        #expect(banner.categoryID == "mail.code:905114")
        let actions = BannerRules.categories(for: [banner.categoryID]).first { $0.id == banner.categoryID }?.actions
        // One button only: two or more would hide under "Options".
        #expect(actions?.map(\.title) == ["Copy & put away"])
        #expect(actions.map { $0.map { BannerRules.meaning(ofAction: $0.id)?.copying } } == ["905114"])
    }

    @Test func aSenderWithoutANameIsItsAddressAndAnEmptySubjectSaysSo() {
        let banner = BannerRules.letter(row(9, name: "", subject: "", preview: ""))
        #expect(banner.title == "support@do.example")
        #expect(banner.subtitle == "(no subject)")
        #expect(banner.body == "")
        #expect(BannerRules.letter(row(9, preview: "", code: "7710")).body == "Code 7710")
    }

    @Test func theSummaryCountsAndNamesTheFirstSendersOnce() {
        let rows = [row(5, name: "GitHub"), row(4, name: "Hetzner"), row(3, name: "GitHub"),
                    row(2, name: "Lufthansa"), row(1, name: "Monobank"), row(0, name: "Nova Poshta")]
        let banner = BannerRules.batch(rows)
        #expect(banner.title == "6 new messages")
        #expect(banner.body == "From GitHub, Hetzner, Lufthansa and 2 others")
        #expect(banner.categoryID == "batch")
        #expect(BannerRules.messageIDs(ofBatch: banner.id) == [5, 4, 3, 2, 1, 0])
        #expect(BannerRules.categories(for: []).first { $0.id == "batch" }?.actions == [])
        #expect(BannerRules.batch(Array(rows.prefix(4))).body == "From GitHub, Hetzner, Lufthansa")
        #expect(BannerRules.batch(Array(rows.prefix(5))).body == "From GitHub, Hetzner, Lufthansa and 1 other")
    }

    @Test func identifiersRoundTrip() {
        #expect(BannerRules.messageID(ofLetter: BannerRules.letterID(42)) == 42)
        #expect(BannerRules.messageID(ofLetter: "batch-1-2") == nil)
        #expect(BannerRules.code(ofCategory: "mail.code:X7Q-29K") == "X7Q-29K")
        #expect(BannerRules.code(ofCategory: "mail") == nil)
        #expect(BannerRules.meaning(ofAction: "put-away")?.copying == nil)
        #expect(BannerRules.meaning(ofAction: "put-away:7710") == nil)
        #expect(BannerRules.meaning(ofAction: "something-else") == nil)
    }
}

/// The announcer and the model's notification paths, against the fake core,
/// the step-by-step worker and the in-memory centre: arrivals to banners,
/// buttons, clicks, withdrawal, the single letter, C, and permission.
///
/// Standard sample ids: the mat is 1...9 (GitHub 482913 is 1, Monobank 7710
/// is 7), unseen junk 10...14; `deliver` adds 15 and up.
@MainActor
struct NotificationTests {
    let now = Date(timeIntervalSince1970: 1_800_000_000)
    let core: FakeMailCore
    let worker = ManualWorker()
    let clock = TestClock()
    let model: CatchUpModel
    let center: InMemoryBannerCenter
    let announcer: MailAnnouncer
    let copied = Box<[String]>([])
    let opened = Box<[Int64]>([])
    let listOpened = Box(0)
    let finished = Box(0)

    init() async {
        core = FakeMailCore(sample: .standard, now: now)
        let clock = self.clock
        let copied = self.copied
        model = CatchUpModel(core: core, worker: worker, toastDuration: .seconds(3600), now: { clock.now },
                             copyText: { copied.value.append($0) })
        center = InMemoryBannerCenter()
        announcer = MailAnnouncer(model: model, center: center)
        let opened = self.opened, listOpened = self.listOpened, finished = self.finished
        announcer.onOpenLetter = { opened.value.append($0) }
        announcer.onOpenList = { listOpened.value += 1 }
        model.onSingleFinished = { finished.value += 1 }
        model.start()
        announcer.start()
        worker.drain()
        core.settle()
        await settle()
    }

    /// Runs the worker and the announcer's queue until both are idle.
    private func settle() async {
        await pump(announcer)
    }

    /// Steps the worker and lets the announcer's queued work run until both
    /// are idle (the announcer's work can wait on the worker, so neither may
    /// be awaited alone).
    private func pump(_ a: MailAnnouncer) async {
        for _ in 0..<500 {
            worker.drain()
            if a.isIdle, worker.pending == 0 { return }
            await Task.yield()
        }
        Issue.record("the announcer or the worker never went idle")
    }

    /// New mail, as the core reports it: stored, then announced.
    @discardableResult
    private func arrive(_ n: Int) async -> [Int64] {
        var ids: [Int64] = []
        for k in 0..<n {
            ids.append(core.deliver(Sample.incoming[k % Sample.incoming.count], receivedAt: now.addingTimeInterval(Double(k))))
        }
        let rows = ids.reversed().compactMap { try? core.row(id: $0) }
        model.arrived(rows, heardAt: clock.now)
        await settle()
        return ids
    }

    private func select(_ id: Int64) {
        while model.handle(.previous) {}
        while model.selectedID != id, model.handle(.next) {}
        #expect(model.selectedID == id)
    }

    // MARK: Arrivals

    @Test func eachArrivalGetsItsBannerWithTheRightButtons() async {
        let ids = await arrive(2)   // DigitalOcean (code 905114), Instagram
        #expect(center.added.map(\.id) == ["mail-\(ids[0])", "mail-\(ids[1])"])
        #expect(center.added[0].body.hasPrefix("Code 905114"))
        #expect(center.actions(of: "mail-\(ids[0])").map(\.title) == ["Copy & put away"])
        #expect(center.actions(of: "mail-\(ids[1])").map(\.title) == ["Put away"])
        #expect(announcer.bannersTracked == 2)
        // The arrival also reads the list, so the rows are there.
        #expect(model.row(id: ids[1]) != nil)
    }

    @Test func everyBannerCarriesExactlyOneButton() async {
        await arrive(3)
        #expect(center.added.allSatisfy { center.actions(of: $0.id).count == 1 })
        #expect(center.categories.allSatisfy { $0.id == BannerRules.batchCategory || $0.actions.count == 1 })
    }

    @Test func theThresholdIsAnnouncedOneByOneAndOneMoreBecomesASummary() async {
        await arrive(BannerRules.batchThreshold)
        #expect(center.added.count == BannerRules.batchThreshold)
        #expect(center.added.allSatisfy { $0.id.hasPrefix("mail-") })
        let ids = await arrive(BannerRules.batchThreshold + 1)
        #expect(center.added.count == BannerRules.batchThreshold + 1)
        let summary = center.added.last!
        #expect(summary.title == "\(ids.count) new messages")
        #expect(BannerRules.messageIDs(ofBatch: summary.id) == ids.reversed())
        #expect(center.actions(of: summary.id).isEmpty)
    }

    @Test func clickingTheSummaryOpensTheList() async {
        await arrive(5)
        let summary = center.added.last!.id
        center.respond(BannerResponse(bannerID: summary, kind: .open))
        await settle()
        #expect(listOpened.value == 1)
        #expect(opened.value.isEmpty)
    }

    @Test func mailAlreadyReadOrNotOnTheMatIsNotAnnounced() async {
        let id = core.deliver(Sample.incoming[1], receivedAt: now)
        var row = try! core.row(id: id)!
        row.seen = true
        model.arrived([row], heardAt: clock.now)
        await settle()
        #expect(center.added.isEmpty)
    }

    // MARK: Buttons

    @Test func putAwayOnTheBannerIsTheSamePutAwayAsBackspace() async {
        let id = await arrive(2)[1]
        let depth = model.undoDepth
        center.respond(BannerResponse(bannerID: "mail-\(id)", kind: .action("put-away")))
        await settle()
        #expect(core.snapshot(of: id)?.place == .archive)
        #expect(model.row(id: id) == nil)
        #expect(model.undoDepth == depth + 1)
        #expect(model.toast?.text == "Put away. Search finds it.")
        #expect(center.shown["mail-\(id)"] == nil)
        #expect(announcer.bannersTracked == 1)
        #expect(finished.value == 0)
        // Z in the list takes it back.
        model.handle(.takeBack)
        await settle()
        #expect(core.snapshot(of: id)?.place == .inbox)
        #expect(model.selectedID == id)
    }

    @Test func copyAndPutAwayCopiesTheCodeTheBannerShowed() async {
        let id = await arrive(1)[0]
        center.respond(BannerResponse(bannerID: "mail-\(id)", kind: .action("copy:905114")))
        await settle()
        #expect(copied.value == ["905114"])
        #expect(core.snapshot(of: id)?.place == .archive)
        #expect(model.toast?.text == "Copied 905114 and put away.")
    }

    @Test func aButtonOnMailAlreadyHandledElsewhereLeavesItAlone() async {
        let id = await arrive(1)[0]
        // Erased on another device; the list has not been read again yet.
        core.move(id, to: .trash)
        #expect(model.row(id: id)?.place == .inbox)
        center.respond(BannerResponse(bannerID: "mail-\(id)", kind: .action("copy:905114")))
        await settle()
        // putAwayIfWaiting found it out of the inbox: nothing done, nothing
        // copied, no history; the list is read again and the banner goes.
        #expect(core.snapshot(of: id)?.place == .trash)
        #expect(copied.value.isEmpty)
        #expect(model.undoDepth == 0)
        #expect(model.row(id: id) == nil)
        #expect(center.shown["mail-\(id)"] == nil)
    }

    @Test func aButtonCopiesTheCodeOfTheRowTheCorePutAway() async {
        let id = await arrive(1)[0]
        core.refuseNext = true
        center.respond(BannerResponse(bannerID: "mail-\(id)", kind: .action("copy:905114")))
        await settle()
        // The core refused: nothing copied.
        #expect(copied.value.isEmpty)
        #expect(model.toast?.text.hasPrefix("Not done") == true)
    }

    @Test func aButtonOnMailPastTheListIsCheckedWithTheCore() async {
        let short = CatchUpModel(core: core, worker: worker, limit: 2, toastDuration: .seconds(3600))
        short.start()
        worker.drain()
        #expect(short.row(id: 5) == nil)
        short.putAwayFromNotification(5, copying: false)
        worker.drain()
        #expect(core.snapshot(of: 5)?.place == .archive)
        #expect(short.undoDepth == 1)
        #expect(short.counts.inbox == 8)
    }

    @Test func aButtonOnTheSelectedRowHoldsTheKeysForTheNextOne() async {
        let id = await arrive(1)[0]
        select(id)
        center.respond(BannerResponse(bannerID: "mail-\(id)", kind: .action("put-away")))
        await settle()
        #expect(model.selectedID != id)
        #expect(model.destructiveKeysHeld)
        let next = model.selectedID
        #expect(!model.handle(.putAway))
        #expect(model.selectedID == next)
    }

    @Test func aButtonOnAnotherRowLeavesTheSelectionAlone() async {
        let id = await arrive(1)[0]
        select(3)
        center.respond(BannerResponse(bannerID: "mail-\(id)", kind: .action("put-away")))
        await settle()
        #expect(model.selectedID == 3)
        #expect(!model.destructiveKeysHeld)
    }

    @Test func dismissingABannerForgetsItAndActsOnNothing() async {
        let id = await arrive(1)[0]
        center.respond(BannerResponse(bannerID: "mail-\(id)", kind: .dismiss))
        await settle()
        #expect(announcer.bannersTracked == 0)
        #expect(core.snapshot(of: id)?.place == .inbox)
        #expect(opened.value.isEmpty)
    }

    @Test func clickingALetterBannerAsksToOpenIt() async {
        let id = await arrive(1)[0]
        center.respond(BannerResponse(bannerID: "mail-\(id)", kind: .open))
        await settle()
        #expect(opened.value == [id])
    }

    // MARK: Withdrawal

    @Test func aBannerGoesWhenItsMailIsPutAwayInTheList() async {
        let id = await arrive(1)[0]
        select(id)
        model.handle(.putAway)
        await settle()
        #expect(center.removed == ["mail-\(id)"])
    }

    @Test func aBannerGoesWhenItsMailIsErasedInTheList() async {
        let id = await arrive(1)[0]
        select(id)
        model.handle(.erase)
        await settle()
        #expect(center.removed == ["mail-\(id)"])
    }

    @Test func aBannerGoesWhenItsMailIsReadInTheList() async {
        let id = await arrive(1)[0]
        select(id)
        model.handle(.toggleOpen)
        await settle()
        #expect(center.removed == ["mail-\(id)"])
    }

    @Test func aBannerGoesWhenAnotherDeviceHandlesTheMail() async {
        let ids = await arrive(3)
        core.move(ids[0], to: .archive)   // put away elsewhere
        core.move(ids[1], seen: true)      // read elsewhere
        core.vanish(ids[2])                // gone from the server
        model.coreChanged()
        await settle()
        #expect(Set(center.removed) == Set(ids.map { "mail-\($0)" }))
        #expect(announcer.bannersTracked == 0)
    }

    @Test func aBannerGoesWhenItsMailIsJunkedElsewhere() async {
        let id = await arrive(1)[0]
        core.move(id, to: .junk)
        model.coreChanged()
        await settle()
        #expect(center.removed == ["mail-\(id)"])
    }

    @Test func aSummaryStaysUntilAllItsMailIsHandled() async {
        let ids = await arrive(4)
        let summary = center.added.last!.id
        for id in ids.dropLast() {
            select(id)
            model.handle(.putAway)
            clock.advance(1)
        }
        await settle()
        #expect(center.shown[summary] != nil)
        select(ids.last!)
        model.handle(.putAway)
        await settle()
        #expect(center.removed == [summary])
    }

    @Test func bannersLeftFromBeforeARestartAreStillWithdrawn() async {
        let center = InMemoryBannerCenter()
        var letter = BannerRules.letter(model.row(id: 7)!)
        letter.storeID = "fake-store"
        center.keep(letter)
        center.keep(Banner(id: BannerRules.batchID([2, 3]), title: "2", subtitle: "", body: "", categoryID: "batch",
                           storeID: "fake-store"))
        let announcer = MailAnnouncer(model: model, center: center)
        announcer.start()
        await pump(announcer)
        #expect(announcer.bannersTracked == 2)
        #expect(center.categories.contains { $0.id == "mail.code:7710" })
        select(7)
        model.handle(.putAway)
        select(2); model.handle(.putAway)
        select(3); model.handle(.putAway)
        worker.drain()
        await pump(announcer)
        #expect(Set(center.removed) == ["mail-7", "batch-2-3"])
    }

    @Test func categoriesForCodesNoLongerShownAreDroppedWhenANewOneIsNeeded() async {
        let first = await arrive(1)[0]          // 905114
        center.respond(BannerResponse(bannerID: "mail-\(first)", kind: .action("copy:905114")))
        await settle()
        let id = core.deliver(Sample.Template(account: "a", to: "a", name: "Cloudflare", email: "c@cf.example",
                                              subject: "Confirm", text: "Enter X7Q-29K", code: "X7Q-29K"),
                              receivedAt: now)
        model.arrived([try! core.row(id: id)!], heardAt: clock.now)
        await settle()
        let ids = Set(center.categories.map(\.id))
        #expect(ids.contains("mail.code:X7Q-29K"))
        #expect(!ids.contains("mail.code:905114"))
    }

    // MARK: The single letter

    @Test func aClickWithThePanelHiddenShowsTheLetterAlone() async {
        let id = await arrive(1)[0]
        var how: CatchUpModel.NotificationOpening?
        model.openFromNotification(id, listShowing: false) { how = $0 }
        await settle()
        #expect(how == .single)
        #expect(model.single?.id == id)
        #expect(model.openID == id)
        guard case .loaded(let letter) = model.letter else { Issue.record("no letter"); return }
        #expect(letter.text.contains("905 114"))
        #expect(core.snapshot(of: id)?.seen == true)
    }

    @Test func eachKeyOnTheSingleLetterActsThenFinishesIt() async {
        for (command, place) in [(CatchUpModel.Command.putAway, Place.archive), (.erase, .trash), (.copyCode, .archive)] {
            let id = await arrive(1)[0]
            model.openFromNotification(id, listShowing: false) { _ in }
            await settle()
            let before = finished.value
            #expect(model.handle(command))
            await settle()
            #expect(core.snapshot(of: id)?.place == place)
            #expect(model.single == nil)
            #expect(model.openID == nil)
            #expect(finished.value == before + 1)
        }
        #expect(copied.value == ["905114"])
        #expect(model.toast?.text == "Copied 905114 and put away.")
    }

    @Test func escOnTheSingleLetterFinishesItWithoutActing() async {
        let id = await arrive(1)[0]
        model.openFromNotification(id, listShowing: false) { _ in }
        await settle()
        let depth = model.undoDepth
        #expect(model.handle(.escape))
        #expect(model.single == nil)
        #expect(finished.value == 1)
        #expect(model.undoDepth == depth)
        #expect(core.snapshot(of: id)?.place == .inbox)
        // Listing keys do nothing on it.
        model.openFromNotification(id, listShowing: false) { _ in }
        await settle()
        #expect(!model.handle(.next))
        #expect(!model.handle(.toggleOpen))
        #expect(model.single?.id == id)
    }

    @Test func zOnTheSingleLetterTakesBackAndShowsTheList() async {
        let ids = await arrive(2)
        center.respond(BannerResponse(bannerID: "mail-\(ids[0])", kind: .action("put-away")))
        await settle()
        model.openFromNotification(ids[1], listShowing: false) { _ in }
        await settle()
        #expect(model.handle(.takeBack))
        await settle()
        #expect(model.single == nil)
        #expect(finished.value == 0)
        #expect(model.selectedID == ids[0])
        #expect(core.snapshot(of: ids[0])?.place == .inbox)
    }

    @Test func aClickWithTheListOpenSelectsAndOpensTheRowThere() async {
        let id = await arrive(1)[0]
        var how: CatchUpModel.NotificationOpening?
        model.openFromNotification(id, listShowing: true) { how = $0 }
        #expect(how == .inList)
        #expect(model.single == nil)
        #expect(model.selectedID == id)
        #expect(model.openID == id)
    }

    @Test func aClickWithTheListOpenOnMailNotListedShowsItAlone() async {
        // Past the capped list (or not read into it yet): the keys must not
        // stay on the row that was selected.
        let short = CatchUpModel(core: core, worker: worker, limit: 2, toastDuration: .seconds(3600))
        short.start()
        worker.drain()
        #expect(short.row(id: 5) == nil)
        var how: CatchUpModel.NotificationOpening?
        short.openFromNotification(5, listShowing: true) { how = $0 }
        worker.drain()
        #expect(how == .single)
        #expect(short.single?.id == 5)
        #expect(short.handle(.putAway))
        worker.drain()
        #expect(core.snapshot(of: 5)?.place == .archive)
        #expect(short.single == nil)
    }

    @Test func aClickOnMailThatLeftTheMatSaysWhereItWent() async {
        let id = await arrive(1)[0]
        core.move(id, to: .archive)
        var how: CatchUpModel.NotificationOpening?
        model.openFromNotification(id, listShowing: false) { how = $0 }
        await settle()
        #expect(how == .notThere)
        #expect(model.single == nil)
        #expect(model.toast?.text == "Already put away.")
        core.vanish(id)
        model.openFromNotification(id, listShowing: false) { how = $0 }
        await settle()
        #expect(model.toast?.text == "That letter is no longer there.")
    }

    @Test func theSingleLetterFinishesWhenItsMailIsHandledElsewhere() async {
        let id = await arrive(1)[0]
        model.openFromNotification(id, listShowing: false) { _ in }
        await settle()
        core.move(id, to: .archive)
        model.coreChanged()
        await settle()
        #expect(model.single == nil)
        #expect(finished.value == 1)
    }

    @Test func aBannerPutAwayOfTheLetterShownAloneFinishesIt() async {
        // Opening it withdrew its banner, so a later press on it is ignored;
        // this is a put-away that was already on its way.
        let ids = await arrive(2)
        model.openFromNotification(ids[1], listShowing: false) { _ in }
        await settle()
        model.putAwayFromNotification(ids[1], copying: false)
        await settle()
        #expect(model.single == nil)
        #expect(finished.value == 1)
    }

    @Test func leavingTheSingleLetterQuietlyShowsTheListNextTime() async {
        let id = await arrive(1)[0]
        model.openFromNotification(id, listShowing: false) { _ in }
        await settle()
        model.leaveSingle()
        #expect(model.single == nil)
        #expect(model.openID == nil)
        #expect(finished.value == 0)
    }

    // MARK: C in the list

    @Test func cCopiesTheSelectedCodeAndPutsTheLetterAway() {
        #expect(model.selectedID == 1)
        #expect(model.handle(.copyCode))
        #expect(copied.value == ["482913"])
        #expect(model.row(id: 1) == nil)
        #expect(model.toast?.text == "Copied 482913 and put away.")
        #expect(model.toast?.canTakeBack == true)
        worker.drain()
        #expect(core.snapshot(of: 1)?.place == .archive)
        model.handle(.takeBack)
        worker.drain()
        #expect(core.snapshot(of: 1)?.place == .inbox)
    }

    @Test func cOnTheOpenLetterDoesTheSame() {
        select(7)
        model.handle(.toggleOpen)
        #expect(model.handle(.copyCode))
        #expect(copied.value == ["7710"])
        #expect(model.openID == nil)
        #expect(model.row(id: 7) == nil)
    }

    @Test func clickingTheCodeOnAnotherRowIsCOnThatRow() {
        model.handle(.toggleOpen)
        model.clickCode(7)
        #expect(copied.value == ["7710"])
        #expect(model.openID == nil)
        #expect(model.row(id: 7) == nil)
        #expect(model.row(id: 1) != nil, "the row that was selected stays")
        model.clickCode(2)
        #expect(copied.value == ["7710"], "a row without a code does nothing")
    }

    @Test func cOnALetterWithoutACodeDoesNothing() {
        select(2)
        #expect(!model.handle(.copyCode))
        #expect(copied.value.isEmpty)
        #expect(model.row(id: 2) != nil)
    }

    @Test func cWaitsOutTheHoldAfterASyncMovedTheSelection() {
        select(6)
        core.vanish(6)
        model.reload()
        worker.drain()
        #expect(model.selectedID == 7)   // Monobank, code 7710, chosen by the sync
        #expect(!model.handle(.copyCode))
        #expect(copied.value.isEmpty)
        clock.advance(1)
        model.selectionShown(7)
        #expect(model.handle(.copyCode))
        #expect(copied.value == ["7710"])
    }

    // MARK: Wake and show

    @Test func checkNowAsksTheCoreForAPassOffTheMainThread() {
        let before = core.syncRequests
        model.checkNow()
        #expect(core.syncRequests == before)   // queued on the worker, not run in place
        worker.drain()
        #expect(core.syncRequests == before + 1)
        model.checkNow()
        model.checkNow()
        worker.drain()
        #expect(core.syncRequests == before + 3)
    }

    // MARK: Permission

    @Test func permissionIsAskedAtFirstLaunchOnly() async {
        let fresh = InMemoryBannerCenter(permission: .notDetermined, answer: .allowed)
        let a = MailAnnouncer(model: model, center: fresh)
        a.start()
        await pump(a)
        #expect(fresh.requests == 1)
        #expect(a.permission == .allowed)
        #expect(center.requests == 0)   // the default centre was already allowed
    }

    @Test func refusedPermissionMakesTheAppSilentAndSaysSo() async {
        let denied = InMemoryBannerCenter(permission: .notDetermined, answer: .denied)
        let a = MailAnnouncer(model: model, center: denied)
        a.start()
        await pump(a)
        #expect(a.permission == .denied)
        #expect(a.permission.silent)
        let id = core.deliver(Sample.incoming[1], receivedAt: now)
        a.arrived([try! core.row(id: id)!], heardAt: 0)
        await pump(a)
        #expect(denied.added.isEmpty)
        #expect(denied.refused.isEmpty)
    }

    @Test func notificationsTurnedOffLaterAreNoticedAndOnAgainToo() async {
        center.permissionValue = .bannersOff
        announcer.refreshPermission()
        await settle()
        #expect(announcer.permission == .bannersOff)
        #expect(announcer.permission.silent)
        center.permissionValue = .allowed
        let id = await arrive(1)[0]
        #expect(announcer.permission == .allowed)
        #expect(center.added.map(\.id) == ["mail-\(id)"])
    }

    @Test func buttonsComeBackWhenNotificationsAreTurnedOnLater() async {
        let off = InMemoryBannerCenter(permission: .denied)
        let a = MailAnnouncer(model: model, center: off)
        a.start()
        await pump(a)
        #expect(off.categories.isEmpty)   // the system keeps none while it may not notify
        off.permissionValue = .allowed
        a.refreshPermission()
        await pump(a)
        #expect(off.categories.contains { $0.id == BannerRules.letterCategory })
        let id = core.deliver(Sample.incoming[0], receivedAt: now)
        a.arrived([try! core.row(id: id)!], heardAt: 0)
        await pump(a)
        #expect(off.actions(of: "mail-\(id)").map(\.title) == ["Copy & put away"])
    }

    @Test func turnedOffBehindTheAppsBackTheRefusedBannerIsNotAcknowledged() async {
        // The setting is not read before each arrival (a round trip to the
        // system); the system refuses the banner, nothing is acknowledged,
        // and the setting is read again.
        center.permissionValue = .denied
        await arrive(1)
        #expect(center.added.isEmpty)
        #expect(center.refused.count == 1)
        #expect(core.acknowledged.isEmpty)
        #expect(announcer.bannersTracked == 0)
        #expect(announcer.permission == .denied)
    }

    @Test func aBannerTheSystemRefusesIsNotAcknowledgedAndPostedWhenDeliveredAgain() async {
        center.refuseAdds = true
        let ids = await arrive(1)
        #expect(center.refused.count == 1)
        #expect(core.acknowledged.isEmpty)
        #expect(announcer.bannersTracked == 0)
        center.refuseAdds = false
        model.arrived(ids.compactMap { try? core.row(id: $0) }, heardAt: 0)
        await settle()
        #expect(center.added.map(\.id) == ["mail-\(ids[0])"])
        #expect(core.acknowledged == ids)
    }

    // MARK: At least once, exactly once

    @Test func arrivalsAreAcknowledgedOnlyOnceTheSystemAcceptedThem() async {
        let ids = await arrive(2)
        #expect(Set(core.acknowledged) == Set(ids))
        let batch = await arrive(5)
        #expect(Set(core.acknowledged) == Set(ids + batch))
    }

    @Test func theSameArrivalsDeliveredAgainGetNoSecondBanner() async {
        let ids = await arrive(2)
        let rows = ids.reversed().compactMap { try? core.row(id: $0) }
        for _ in 0..<3 { model.arrived(rows, heardAt: 0) }
        await settle()
        #expect(center.added.count == 2)
        #expect(core.acknowledged.count == 2)
        // Two old and two new: two banners, not a summary of four.
        let new = [core.deliver(Sample.incoming[2], receivedAt: now.addingTimeInterval(100)),
                   core.deliver(Sample.incoming[1], receivedAt: now.addingTimeInterval(101))]
        model.arrived(new.reversed().compactMap { try? core.row(id: $0) } + rows, heardAt: 0)
        await settle()
        #expect(center.added.count == 4)
        #expect(center.added.allSatisfy { $0.id.hasPrefix("mail-") })
    }

    @Test func aSummaryIsNotPostedAgainAndItsMailNotAgainOneByOne() async {
        let ids = await arrive(5)
        let rows = ids.reversed().compactMap { try? core.row(id: $0) }
        model.arrived(rows, heardAt: 0)
        model.arrived(Array(rows.prefix(2)), heardAt: 0)
        await settle()
        #expect(center.added.count == 1)
    }

    @Test func mailThatWaitedForPermissionIsAnnouncedWhenItComes() async {
        center.permissionValue = .denied
        announcer.refreshPermission()
        await settle()
        let ids = await arrive(2)
        #expect(center.added.isEmpty)
        #expect(core.acknowledged.isEmpty)
        let passes = core.syncRequests
        center.permissionValue = .allowed
        announcer.refreshPermission()
        await settle()
        #expect(core.syncRequests == passes + 1)   // a pass, so the core delivers them again
        model.arrived(ids.reversed().compactMap { try? core.row(id: $0) }, heardAt: 0)
        await settle()
        // (The fake's pass also brought one new letter of its own.)
        #expect(Set(center.added.map(\.id)).isSuperset(of: ids.map { "mail-\($0)" }))
        #expect(Set(core.acknowledged).isSuperset(of: ids))
    }

    // MARK: Each response once, this store only

    @Test func aResponseDeliveredTwiceActsOnce() async {
        let id = await arrive(2)[1]
        let response = BannerResponse(bannerID: "mail-\(id)", kind: .action("put-away"))
        center.respond(response)
        center.respond(response)
        await settle()
        #expect(core.applied.filter { $0 == .putAway }.count == 1)
        #expect(model.undoDepth == 1)
    }

    @Test func aResponseToAWithdrawnBannerDoesNothing() async {
        let id = await arrive(2)[1]
        core.move(id, seen: true)          // read on another device
        model.coreChanged()
        await settle()
        #expect(center.removed == ["mail-\(id)"])
        center.respond(BannerResponse(bannerID: "mail-\(id)", kind: .action("put-away")))
        center.respond(BannerResponse(bannerID: "mail-\(id)", kind: .open))
        await settle()
        #expect(core.snapshot(of: id)?.place == .inbox)
        #expect(opened.value.isEmpty)
    }

    @Test func eachBannerCarriesTheStoreAndAnotherStoresResponsesAreIgnored() async {
        let id = await arrive(1)[0]
        #expect(center.added[0].storeID == "fake-store")
        center.respond(BannerResponse(bannerID: "mail-\(id)", kind: .action("copy:905114"), storeID: "another-store"))
        center.respond(BannerResponse(bannerID: "mail-\(id)", kind: .open, storeID: ""))
        await settle()
        #expect(core.snapshot(of: id)?.place == .inbox)
        #expect(copied.value.isEmpty)
        #expect(opened.value.isEmpty)
    }

    @Test func anotherStoresLeftoverBannersAreWithdrawnAtLaunch() async {
        let center = InMemoryBannerCenter()
        var mine = BannerRules.letter(model.row(id: 7)!)
        mine.storeID = "fake-store"
        var theirs = BannerRules.letter(model.row(id: 2)!)
        theirs.storeID = "another-store"
        var unmarked = BannerRules.letter(model.row(id: 3)!)
        unmarked.storeID = ""
        for banner in [mine, theirs, unmarked] { center.keep(banner) }
        let announcer = MailAnnouncer(model: model, center: center)
        announcer.start()
        worker.drain()
        await pump(announcer)
        #expect(Set(center.removed) == ["mail-2", "mail-3"])
        #expect(announcer.bannersTracked == 1)
    }
}

/// A reference cell for test callbacks.
@MainActor
final class Box<T> {
    var value: T
    init(_ value: T) { self.value = value }
}
