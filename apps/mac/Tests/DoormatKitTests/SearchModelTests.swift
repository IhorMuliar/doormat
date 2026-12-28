import Foundation
import Synchronization
import Testing
@testable import DoormatKit

/// Search and Files against the fake core (`.desk`): each keystroke through
/// the worker, stale answers dropped, paging, chips, the keys, opening a
/// result, and files (Quick Look, saving, opening their letter).
///
/// In `.desk`, "pen" finds 9 (Nova Poshta, on the mat: its text names Pen
/// Store), 19 and 20 (Pen Store orders, put away); 23 (an erased Pen Store
/// newsletter) is left out.
@MainActor
struct SearchModelTests {
    let now = Date()
    let core: FakeMailCore
    let worker = ManualWorker()
    let list: CatchUpModel
    let panel: PanelModel
    var search: SearchModel { panel.search }
    let copied = CopyLog()
    let downloads: URL

    init() {
        core = FakeMailCore(sample: .desk, now: now, storeID: "search-\(UUID().uuidString)")
        let copied = self.copied
        list = CatchUpModel(core: core, worker: worker, toastDuration: .seconds(3600), copyText: { copied.add($0) })
        panel = PanelModel(list: list)
        downloads = FileManager.default.temporaryDirectory
            .appendingPathComponent("doormat-search-tests-\(UUID().uuidString)", isDirectory: true)
        panel.search.downloadsFolder = downloads
        list.start()
        worker.drain()
        core.settle()
        worker.drain()
    }

    /// Types `text` and lets the worker answer.
    private func type(_ text: String) {
        search.setQuery(text)
        worker.drain()
    }

    /// Runs the worker and the fake's own queue until both are quiet.
    private func settle() {
        for _ in 0..<4 {
            worker.drain()
            core.settle()
        }
        worker.drain()
    }

    // MARK: Asking

    @Test func eachKeystrokeAsksTheCoreAndTheCaptionCounts() {
        type("pen")
        #expect(panel.view == .find)
        #expect(search.items.map(\.id) == [9, 19, 20])
        #expect(search.selectedID == 9, "the first result is selected")
        #expect(search.caption == PanelCaption("Found · 3", escape: "clear"))
        #expect(search.emptyText == nil)
        type("pen ord")
        #expect(search.items.map(\.id) == [19, 20])
        #expect(search.caption?.title == "Found · 2")
    }

    @Test func aStaleAnswerIsDroppedAndNeverShown() {
        search.setQuery("hetzner")
        search.setQuery("pen")
        #expect(worker.pending == 2)
        // The first question is skipped: a newer one was asked.
        worker.step()
        #expect(search.items.isEmpty)
        #expect(!search.answered)
        worker.drain()
        #expect(search.items.map(\.id) == [9, 19, 20])
    }

    @Test func untilTheAnswerArrivesTheOldResultsStayAndNothingSaysNotFound() {
        type("pen")
        search.setQuery("penx")
        #expect(search.items.map(\.id) == [9, 19, 20])
        worker.drain()
        #expect(search.items.isEmpty)
        #expect(search.emptyText == "Nothing found for \"penx\". The start of a word is enough.")
        #expect(search.caption?.title == "Found · 0")
    }

    @Test func marksAreUTF16RangesOfWhatIsDrawn() throws {
        type("lamy")
        let hit = try #require(search.items.first { $0.id == 19 })
        let line = hit.hit.text as NSString
        #expect(hit.hit.marks.map { line.substring(with: NSRange(location: $0.lowerBound, length: $0.count)) } == ["Lamy"])
        // Cyrillic and an emoji before the match: bytes are not UTF-16 units.
        let text = "Замовлення 🎉 Lamy"
        let start = text.utf8.count - 4
        let marked = MarkedText(text, bytes: [TextMark(start: start, end: text.utf8.count), TextMark(start: 1, end: 2)])
        #expect(marked.marks.count == 1, "a range inside a character is left out")
        #expect((text as NSString).substring(with: NSRange(location: marked.marks[0].lowerBound, length: marked.marks[0].count)) == "Lamy")
    }

    @Test func placeTagsSayWhereEachResultIs() throws {
        type("pen")
        #expect(search.items.map(\.place) == ["On the mat", "Put away", "Put away"])
        type("booking")
        #expect(search.items.first { $0.id == 15 }?.place == "On the board")
        type("verify")
        #expect(search.items.first { $0.id == 11 }?.place == "Junk")
        var erased = try #require(try core.row(id: 23))
        erased.place = .trash
        #expect(SearchItem.place(of: erased) == "Erased")
    }

    @Test func aSearchThatFailsSaysWhy() {
        core.failReads = true
        type("pen")
        #expect(search.items.isEmpty)
        #expect(search.emptyText == CatchUpModel.describe(FakeMailCore.FakeError.unreadable))
        core.failReads = false
        type("pen ")
        #expect(search.emptyText == nil)
    }

    @Test func aCoreChangeAsksAgainAndKeepsTheSelection() throws {
        type("pen")
        search.handle(.next)
        #expect(search.selectedID == 19)
        try core.apply(.restore, to: [19])
        list.feed.changed()
        worker.drain()
        #expect(search.selectedID == 19)
        #expect(search.items.first { $0.id == 19 }?.place == "On the mat")
    }

    // MARK: Paging

    @Test func morePagesComeWhenTheEndIsNear() {
        let bulk = FakeMailCore(sample: .bulk(120), now: now)
        let bulkList = CatchUpModel(core: bulk, worker: worker)
        let bulkPanel = PanelModel(list: bulkList)
        let s = bulkPanel.search
        s.setQuery("order")
        worker.drain()
        #expect(s.items.count == 50)
        #expect(s.hasMore)
        #expect(s.caption?.title == "Found · 50+")
        s.reached(10)
        #expect(worker.pending == 0, "far from the end: nothing more asked")
        s.reached(41)
        worker.drain()
        #expect(s.items.count == 100)
        // Moving the selection near the end asks too.
        for _ in 0..<95 { s.handle(.next) }
        worker.drain()
        #expect(s.items.count == 120)
        #expect(!s.hasMore)
        #expect(s.caption?.title == "Found · 120")
        #expect(Set(s.items.map(\.id)).count == 120, "no row twice")
        let dates = s.items.map(\.row.receivedAt)
        #expect(dates == dates.sorted(by: >), "newest first across pages")
    }

    @Test func aPageForAnOldQueryIsDropped() {
        let bulk = FakeMailCore(sample: .bulk(120), now: now)
        let s = PanelModel(list: CatchUpModel(core: bulk, worker: worker)).search
        s.setQuery("order")
        worker.drain()
        s.reached(49)
        s.setQuery("order 58001")
        worker.drain()
        #expect(s.items.map(\.id) == [2])
    }

    @Test func aSyncRefreshWhilePagingNeitherDropsNorDuplicatesRows() {
        let bulk = FakeMailCore(sample: .bulk(120), now: now)
        let bulkList = CatchUpModel(core: bulk, worker: worker)
        let s = PanelModel(list: bulkList).search
        s.setQuery("order")
        worker.drain()
        let fiftieth = s.items[49].id
        // New mail that matches arrives, and the core says so, while a
        // page is on its way (asked after the old fiftieth row) and before
        // it (the refresh asked first).
        for pageFirst in [true, false] {
            _ = bulk.deliver(Sample.Template(account: Sample.own, to: Sample.own, name: "Shop", email: "s@shop.example",
                                             subject: "order 99\(pageFirst ? 1 : 2)", text: "x"),
                             receivedAt: now.addingTimeInterval(pageFirst ? 60 : 120))
            if pageFirst {
                s.reached(49)
                bulkList.feed.changed()
            } else {
                bulkList.feed.changed()
                s.reached(49)
            }
            worker.drain()
        }
        // Paging goes on to the end, every row once, none missing.
        for _ in 0..<5 {
            s.reached(s.items.count - 1)
            worker.drain()
        }
        let ids = s.items.map(\.id)
        #expect(ids.count == 122)
        #expect(Set(ids).count == ids.count, "no row twice")
        #expect(ids.contains(fiftieth), "no row dropped")
        #expect(!s.hasMore)
        let dates = s.items.map(\.row.receivedAt)
        #expect(dates == dates.sorted(by: >))
    }

    @Test func aStalePageStillEndsItsLoading() {
        let bulk = FakeMailCore(sample: .bulk(120), now: now)
        let bulkList = CatchUpModel(core: bulk, worker: worker)
        let s = PanelModel(list: bulkList).search
        s.setQuery("order")
        worker.drain()
        s.reached(49)
        bulkList.feed.changed()
        worker.drain()
        #expect(s.items.count == 50, "the stale page was dropped")
        s.reached(49)
        worker.drain()
        #expect(s.items.count == 100, "and paging was not stopped by it")
    }

    @Test func enterWaitsWhenARefreshMovedTheSelectionOntoAnUnseenLetter() throws {
        type("pen")
        search.handle(.next)
        #expect(search.selectedID == 19)
        core.vanish(19)
        list.feed.changed()
        settle()
        #expect(search.selectedID == 9)
        let nine = try #require(search.selected)
        #expect(nine.row.place == .inbox && !nine.row.seen)
        #expect(!search.handle(.open), "it would mark it seen, unlooked at")
        #expect(!search.handle(.openMessage))
        #expect(core.snapshot(of: 9)?.seen == false)
        search.handle(.next)
        search.handle(.previous)
        #expect(search.handle(.open), "the owner moved: it opens")
    }

    // MARK: Chips

    @Test func chipsShowForTwoOrMoreSendersAndFilter() {
        type("pen")
        #expect(search.chips.map(\.name) == ["Pen Store", "Nova Poshta"])
        #expect(search.chips.map(\.count) == [2, 1])
        search.toggleSender("orders@penstore.example")
        worker.drain()
        #expect(search.sender == "orders@penstore.example")
        #expect(search.items.map(\.id) == [19, 20])
        #expect(search.chips.count == 2, "the chips stay while one is on")
        search.toggleSender("orders@penstore.example")
        worker.drain()
        #expect(search.items.map(\.id) == [9, 19, 20])
        // Every keystroke turns the chip off.
        search.toggleSender("info@delivery.example")
        worker.drain()
        #expect(search.items.map(\.id) == [9])
        type("pen s")
        #expect(search.sender == nil)
        type("lamy")
        #expect(search.chips.isEmpty, "one sender: no chips")
    }

    // MARK: Keys

    @Test func arrowsMoveEscClearsAndEscOnNothingIsNotHandled() {
        type("pen")
        #expect(panel.handle(.next))
        #expect(search.selectedID == 19)
        panel.handle(.next)
        panel.handle(.next)
        #expect(search.selectedID == 20, "stays on the last")
        panel.handle(.previous)
        #expect(search.selectedID == 19)
        #expect(panel.handle(.escape))
        #expect(search.query.isEmpty)
        #expect(search.items.isEmpty)
        #expect(panel.view == .list)
        #expect(!search.handle(.escape))
    }

    @Test func tabFromTheResultsShowsTheBoardAndSlashAsksForTheField() {
        type("pen")
        let asked = panel.searchFocusRequests
        #expect(panel.handle(.search))
        #expect(panel.searchFocusRequests == asked + 1)
        #expect(panel.handle(.tab))
        #expect(panel.view == .board)
        #expect(!search.isActive)
    }

    @Test func enterOnAMatResultShowsItInTheList() {
        type("pen")
        #expect(panel.handle(.open))
        worker.drain()
        #expect(panel.view == .list)
        #expect(search.query.isEmpty)
        #expect(list.selectedID == 9)
        #expect(list.openID == 9)
    }

    @Test func enterOnSeenJunkShowsAllJunkAndSelectsIt() throws {
        try core.apply(.setSeen(true), to: [11])
        list.reload()
        worker.drain()
        #expect(list.row(id: 11) == nil)
        type("verify")
        #expect(search.selectedID == 11)
        panel.handle(.open)
        worker.drain()
        #expect(list.showsAllJunk)
        #expect(panel.view == .list)
        #expect(list.selectedID == 11)
        #expect(list.openID == 11)
    }

    @Test func enterOnUnseenJunkKeepsTheListAsItIs() {
        type("verify")
        panel.handle(.open)
        worker.drain()
        #expect(!list.showsAllJunk)
        #expect(list.selectedID == 11)
    }

    @Test func enterOnPutAwayMailOpensItAloneAndEscGoesBack() {
        type("pen")
        panel.handle(.next)
        #expect(panel.handle(.open))
        #expect(panel.view == .single)
        #expect(panel.partLetter?.row.id == 19)
        #expect(panel.partLetter?.letter == .loading)
        worker.drain()
        guard case .loaded(let letter) = panel.partLetter?.letter else {
            Issue.record("the letter was not read")
            return
        }
        #expect(letter.row.id == 19)
        #expect(panel.actions.actions.map(\.title) == ["Reply", "Pin", "Back on the mat"])
        #expect(panel.actions.actions.map(\.key) == ["R", "P", "M"])
        #expect(panel.caption == PanelCaption("Put away", escape: "back"))
        #expect(!panel.handle(.next), "the results' keys do not act on the letter")
        #expect(panel.handle(.escape))
        #expect(panel.view == .find)
        #expect(search.query == "pen")
        #expect(search.selectedID == 19)
    }

    @Test func aPinOpensAsTheBoardOpensIt() throws {
        type("booking")
        let pin = try #require(search.items.first { $0.id == 15 })
        while search.selectedID != pin.id { search.handle(.next) }
        panel.handle(.open)
        worker.drain()
        // The board's opened pin, with the board's actions and note.
        #expect(panel.board.openLetter?.row.id == 15)
        #expect(search.openLetter == nil)
        let until = try #require(pin.row.until)
        let label = UntilLabel.string(for: until)
        #expect(panel.actions.actions.map(\.title) == ["Take down and put away", "Reply", "Erase"])
        #expect(panel.actions.note == "It comes down by itself after \(label).")
        #expect(panel.caption == PanelCaption("On the board · until \(label)", escape: "back"))
        // Esc goes back to the results.
        #expect(panel.handle(.escape))
        #expect(panel.view == .find)
        #expect(search.query == "booking")
        // ⌫ on it takes it down, and the results follow.
        panel.handle(.open)
        worker.drain()
        #expect(panel.handle(.putAway))
        #expect(list.toast?.text == "Taken down and put away.")
        #expect(panel.view == .find)
        worker.drain()
        #expect(core.snapshot(of: 15)?.place == .archive)
        #expect(core.isFlagged(15) == false)
        #expect(search.items.first { $0.id == 15 }?.row.flagged == false, "the results read again")
    }

    @Test func anErasedLetterOffersOnlyBackOnTheMat() throws {
        var erased = try #require(try core.row(id: 23))
        erased.place = .trash
        #expect(SearchModel.letterActions(for: erased).actions.map(\.title) == ["Back on the mat"])
        #expect(SearchModel.letterCaption(for: erased) == PanelCaption("Erased", escape: "back"))
    }

    @Test func backOnTheMatRestoresAndZPutsItAwayAgain() throws {
        type("pen")
        panel.handle(.next)
        panel.handle(.open)
        worker.drain()
        #expect(panel.handle(.backOnMat))
        #expect(list.toast?.text == "Back on the mat.")
        #expect(list.toast?.canTakeBack == true)
        #expect(panel.view == .list)
        #expect(search.query.isEmpty)
        worker.drain()
        #expect(core.snapshot(of: 19)?.place == .inbox)
        #expect(list.selectedID == 19)
        #expect(list.openID == 19)
        #expect(panel.handle(.takeBack))
        #expect(list.toast?.text == "Taken back.")
        #expect(list.row(id: 19) == nil)
        #expect(panel.view == .single, "put-away mail opens on its own again")
        worker.drain()
        #expect(core.snapshot(of: 19)?.place == .archive)
    }

    @Test func backOnTheMatUnflagsAPinAndZPinsItAgain() throws {
        type("booking")
        while search.selectedID != 15 { search.handle(.next) }
        panel.handle(.open)
        worker.drain()
        panel.handle(.backOnMat)
        worker.drain()
        let back = try #require(try core.row(id: 15))
        #expect(back.place == .inbox && !back.flagged)
        panel.handle(.takeBack)
        worker.drain()
        let pinned = try #require(try core.row(id: 15))
        #expect(pinned.flagged && pinned.place == .archive)
        #expect(panel.view == .board)
    }

    @Test func aRefusedBackOnTheMatSaysSoAndLeavesNothingToTakeBack() {
        type("pen")
        panel.handle(.next)
        panel.handle(.open)
        worker.drain()
        let depth = list.undoDepth
        core.refuseNext = true
        panel.handle(.backOnMat)
        worker.drain()
        #expect(list.toast?.text.hasPrefix("Not done: ") == true)
        #expect(list.undoDepth == depth)
        #expect(core.snapshot(of: 19)?.place == .archive)
    }

    @Test func pinGoesToTheBoardForPutAwayMail() {
        type("pen")
        panel.handle(.next)
        panel.handle(.open)
        worker.drain()
        // The board's `pin` decides (its own package); when it pins, the
        // letter closes back onto the results.
        if panel.handle(.pin) {
            #expect(search.opened == nil)
            #expect(panel.view == .find)
        } else {
            #expect(search.opened?.row.id == 19)
        }
    }

    @Test func theCodeChipCopiesWithoutPuttingAway() {
        type("verification")
        #expect(search.items.first?.id == 1)
        search.copyCode(1)
        #expect(copied.values == ["482913"])
        #expect(list.toast?.text == "Copied 482913")
        #expect(list.toast?.canTakeBack == false)
        #expect(core.snapshot(of: 1)?.place == .inbox)
        #expect(panel.view == .find)
    }

    @Test func aClickOpensTheResult() {
        type("pen")
        search.click(20)
        #expect(search.opened?.row.id == 20)
    }

    @Test func theLinkChipOpensItsWebLinkOnly() {
        type("parcel")
        let parcel = search.items.first { $0.id == 9 }
        #expect(parcel?.link == .make(label: "Track parcel", url: "https://tracking.delivery.example/204500193381"))
        #expect(search.linkURL(9)?.absoluteString == "https://tracking.delivery.example/204500193381")
        #expect(core.snapshot(of: 9)?.place == .inbox, "the letter stays where it is")
        #expect(panel.view == .find)
        #expect(search.linkURL(999) == nil)
    }

    @Test func filesModeHasItsOwnOnlyFromChips() {
        panel.handle(.toggleFiles)
        worker.drain()
        let chips = search.chips
        #expect(chips.count >= 2, "files from several senders")
        let top = chips[0]
        search.toggleSender(top.email)
        worker.drain()
        #expect(search.sender == top.email)
        #expect(search.items.count == top.count)
        #expect(search.items.allSatisfy { $0.isFile && $0.row.senderEmail == top.email })
        #expect(search.chips == chips, "the chips stay while one is on")
        search.toggleSender(top.email)
        worker.drain()
        #expect(search.items.count == 7)
        search.toggleSender(top.email)
        worker.drain()
        search.toggleFiles()
        #expect(search.sender == nil, "Files off turns the chip off")
    }

    // MARK: Files

    @Test func filesModeListsEveryFileThenWhatIsTyped() {
        panel.handle(.toggleFiles)
        worker.drain()
        #expect(panel.view == .find)
        #expect(search.items.count == 7)
        #expect(search.items.allSatisfy { $0.isFile })
        #expect(search.caption == PanelCaption("All files · 7", escape: "clear"))
        type("rece")
        #expect(search.items.map { $0.file?.name } == ["receipt-58213.pdf"])
        #expect(search.items.first?.fileName?.marks == [0..<4])
        #expect(search.caption?.title == "Files · 1")
        #expect(search.chips.isEmpty, "one sender: no chips")
        #expect(panel.actions.actions.map(\.title) == ["Quick Look", "Save to Downloads", "Open its letter"])
        search.toggleFiles()
        worker.drain()
        #expect(search.items.contains { $0.id == 20 } && !search.items.contains { $0.isFile }, "Files off: the messages")
    }

    @Test func enterOnAFileFetchesItThenShowsQuickLook() throws {
        search.toggleFiles()
        type("rece")
        let id = try #require(search.selectedID)
        #expect(panel.handle(.open))
        worker.drain()
        #expect(search.fileStates[id] == .fetching)
        #expect(search.preview == nil)
        settle()
        #expect(core.fetches == [id])
        #expect(search.fileStates[id] == nil)
        let preview = try #require(search.preview)
        #expect(preview.name == "receipt-58213.pdf")
        #expect(FileManager.default.fileExists(atPath: preview.url.path))
        #expect(search.caption == PanelCaption("receipt-58213.pdf", escape: "close"))
        // Esc closes Quick Look first, then clears.
        #expect(panel.handle(.escape))
        #expect(search.preview == nil)
        #expect(search.files)
        // Fetched once: the next Enter comes from the cache.
        panel.handle(.open)
        worker.drain()
        #expect(search.preview != nil)
        #expect(core.fetches == [id])
    }

    @Test func aFileThatCannotBeFetchedSaysWhy() throws {
        search.toggleFiles()
        type("rece")
        let id = try #require(search.selectedID)
        panel.handle(.open)
        worker.drain()
        list.feed.file(id, .failed("The server refused the download."))
        #expect(search.fileStates[id] == .failed("The server refused the download."))
        #expect(list.toast?.text == "The server refused the download.")
        #expect(search.preview == nil)
        settle()
        #expect(search.fileStates[id] == .failed("The server refused the download."), "a late arrival changes nothing")
    }

    @Test func quickLookOnlyOpensWhileTheFileIsStillSelected() {
        search.toggleFiles()
        worker.drain()
        panel.handle(.open)
        worker.drain()
        panel.handle(.next)
        settle()
        #expect(search.preview == nil)
    }

    @Test func commandSSavesToDownloadsWithoutOverwriting() throws {
        search.toggleFiles()
        type("rece")
        #expect(panel.handle(.save))
        settle()
        let first = downloads.appendingPathComponent("receipt-58213.pdf")
        #expect(FileManager.default.fileExists(atPath: first.path))
        #expect(list.toast?.text == "Saved to Downloads as receipt-58213.pdf.")
        try Data("mine".utf8).write(to: first)
        panel.handle(.save)
        settle()
        #expect(try String(contentsOf: first, encoding: .utf8) == "mine", "an existing file is never replaced")
        #expect(FileManager.default.fileExists(atPath: downloads.appendingPathComponent("receipt-58213 2.pdf").path))
        #expect(list.toast?.text == "Saved to Downloads as receipt-58213 2.pdf.")
        #expect(search.preview == nil, "saving does not open Quick Look")
    }

    @Test func commandSOnAMessageDoesNothing() {
        type("pen")
        #expect(!panel.handle(.save))
    }

    @Test func commandOOpensTheFilesLetter() {
        search.toggleFiles()
        type("rece")
        #expect(panel.handle(.openMessage))
        worker.drain()
        #expect(search.opened?.row.id == 20)
        #expect(panel.view == .single)
        #expect(panel.handle(.escape))
        #expect(panel.view == .find)
        #expect(search.files)
    }

    @Test func commandOOnAMatFileShowsItInTheList() throws {
        search.toggleFiles()
        type("hetzner")
        let mat = try #require(search.items.first { $0.row.place == .inbox })
        while search.selectedID != mat.id { search.handle(.next) }
        panel.handle(.openMessage)
        worker.drain()
        #expect(panel.view == .list)
        #expect(list.selectedID == mat.row.id)
    }

    // MARK: Downloads names

    @Test func downloadNamesAreSafe() {
        #expect(Downloads.safeName("../../etc/passwd") == "-..-etc-passwd")
        #expect(Downloads.safeName(".hidden") == "hidden")
        #expect(Downloads.safeName("") == "file")
        #expect(Downloads.safeName("рахунок.pdf") == "рахунок.pdf")
        let long = String(repeating: "я", count: 300) + ".pdf"
        let safe = Downloads.safeName(long)
        #expect(safe.utf8.count <= 255)
        #expect(safe.hasSuffix(".pdf"))
    }

    // MARK: Budget

    /// The app's own main-thread work per keystroke (asking, then taking the
    /// answer), without the core's query, which runs on the worker. The
    /// table's apply is AppKit and is measured in the app.
    @Test func aKeystrokeCostsTheMainThreadLittle() {
        let bulk = FakeMailCore(sample: .bulk(500), now: now)
        let timed = TimedWorker()
        let s = PanelModel(list: CatchUpModel(core: bulk, worker: timed)).search
        var costs: [Double] = []
        let words = ["o", "or", "ord", "orde", "order", "order ", "order 5", "order 58", "order 580", "order 5800"]
        for _ in 0..<3 {
            for word in words {
                let start = DispatchTime.now().uptimeNanoseconds
                s.setQuery(word)
                let asked = Double(DispatchTime.now().uptimeNanoseconds - start) / 1e6
                timed.drain()
                costs.append(asked + timed.lastDelivery)
            }
            s.setQuery("")
            timed.drain()
        }
        let median = costs.sorted()[costs.count / 2]
        print("search keystroke main-thread cost: median \(median) ms, max \(costs.max() ?? 0) ms")
        #expect(median < 4, "median \(median) ms")
    }
}

/// Codes the search put on the pasteboard.
@MainActor
final class CopyLog {
    private(set) var values: [String] = []
    func add(_ value: String) { values.append(value) }
}

/// A worker that runs jobs when told and times only the main-thread part
/// (the delivery).
final class TimedWorker: CoreWorker {
    private let jobs = Mutex<[@Sendable () -> Void]>([])
    private let last = Box()

    private final class Box: Sendable {
        let value = Mutex<Double>(0)
    }

    var lastDelivery: Double { last.value.withLock { $0 } }

    func submit<T: Sendable>(_ job: @escaping @Sendable () -> T, deliver: @escaping @MainActor @Sendable (T) -> Void) {
        let last = self.last
        jobs.withLock {
            $0.append {
                let value = job()
                let start = DispatchTime.now().uptimeNanoseconds
                MainActor.assumeIsolated { deliver(value) }
                let ms = Double(DispatchTime.now().uptimeNanoseconds - start) / 1e6
                last.value.withLock { $0 = ms }
            }
        }
    }

    func toMain(_ body: @escaping @MainActor @Sendable () -> Void) {
        jobs.withLock { $0.append { MainActor.assumeIsolated { body() } } }
    }

    func waitUntilIdle(timeout: Duration) -> Bool { jobs.withLock { $0.isEmpty } }

    @MainActor
    func drain() {
        while let next = jobs.withLock({ $0.isEmpty ? nil : $0.removeFirst() }) { next() }
    }

    @Test func aFileIsHiddenOnlyAsTheForwardedCopyOfTheSameMail() {
        func item(_ id: Int64, account: Int64, mail: String?, name: String = "receipt.pdf", place: Place = .archive,
                  sender: String = "shop@example.org") -> SearchItem {
            let row = MailRow.make(id: id, ids: [id], account: "a\(account)", senderName: "Shop", senderEmail: sender,
                                   subject: "", preview: "", receivedAt: Date(timeIntervalSince1970: 0), seen: true, flagged: false,
                                   hasAttachment: true, place: place, accountID: account)
            return SearchItem(file: .make(file: .make(name: name, mimeType: "", size: 10, id: id), row: row, nameMarks: [], messageID: mail))
        }
        func shown(_ items: [SearchItem], after: [SearchItem] = []) -> [Int64] {
            SearchModel.withoutCopies(items, of: after).map(\.id)
        }
        let first = item(1, account: 1, mail: "m")
        #expect(shown([first, item(2, account: 2, mail: "m")]) == [1])
        #expect(shown([item(2, account: 2, mail: "m")], after: [first]) == [], "on the next page too")
        #expect(shown([first, item(2, account: 2, mail: "other")]) == [1, 2], "another mail that only looks the same")
        #expect(shown([first, item(2, account: 1, mail: "m")]) == [1, 2], "twice in one mail")
        #expect(shown([first, item(2, account: 2, mail: nil)]) == [1, 2])
        #expect(shown([item(3, account: 2, mail: "m", sender: "other@example.org"), first]) == [3, 1], "a reused Message-ID")
        #expect(shown([item(3, account: 2, mail: "m", place: .junk), first]) == [3, 1], "junk hides nothing")
    }
}
