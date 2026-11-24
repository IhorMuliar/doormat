import Carbon.HIToolbox
import CoreServices
import Foundation
import Testing
@testable import DoormatKit

extension FakeMailCore {
    /// Gives a message a one-time code, as the converter would.
    func setCode(_ id: Int64, _ code: String?) {
        state.withLock { $0.messages[id]?.row.code = code }
    }
}

/// How the four parts (list and board, search, writing, junk) work
/// together through the router, against the fake core (`.desk`): the
/// commands each part answers, one pasteboard writer, the panel telling the
/// part on screen when it shows and hides, the key map, the typing gate,
/// the panel's own windows, Z while writing, the action bar's wording,
/// downloads in quarantine, and drafts that are never lost.
@MainActor
struct IntegrationTests {
    let now = Date()
    let core: FakeMailCore
    let worker = ManualWorker()
    let list: CatchUpModel
    let panel: PanelModel
    let copied = CopyLog()
    var board: BoardModel { panel.board }
    var search: SearchModel { panel.search }
    var compose: ComposeModel { panel.compose }
    var toast: String? { list.toast?.text }

    init() {
        core = FakeMailCore(sample: .desk, now: now)
        let copied = self.copied
        list = CatchUpModel(core: core, worker: worker, toastDuration: .seconds(3600), copyText: { copied.add($0) })
        panel = PanelModel(list: list)
        list.start()
        worker.drain()
        core.settle()
        worker.drain()
        panel.panelShown()
    }

    private func select(_ id: Int64) {
        while list.selectedID != id, list.handle(.previous) {}
        while list.selectedID != id, list.handle(.next) {}
        #expect(list.selectedID == id)
    }

    private func type(_ text: String) {
        search.setQuery(text)
        worker.drain()
    }

    private func tabToBoard() {
        #expect(panel.handle(.tab))
        panel.partShown()
        worker.drain()
    }

    // MARK: 1. "Junk again" is a command of its own; I does nothing on the board

    @Test func junkAgainIsItsOwnCommandAndIDoesNothingOnTheBoard() throws {
        for id in Int64(10)...14 { core.move(id, seen: true) }
        list.coreChanged()
        worker.drain()
        tabToBoard()
        let junkAgain = try #require(panel.actions.actions.first)
        #expect(junkAgain.title == "Junk again · 5")
        #expect(junkAgain.key == nil, "a button with no key")
        #expect(junkAgain.command == .junkAgain)
        #expect(!panel.handle(.rescue), "I on the board does nothing")
        #expect(panel.view == .board)
        #expect(!list.showsAllJunk)
        #expect(panel.handle(.junkAgain))
        #expect(panel.view == .list)
        #expect(list.showsAllJunk)
        // On the list, `.junkAgain` is nobody's.
        #expect(PanelModel.listCommand(.junkAgain) == nil)
        #expect(!panel.handle(.junkAgain))
    }

    // MARK: 2. One pasteboard writer; C on an opened pin copies

    @Test func cOnAnOpenedPinCopiesTheCodeAndLeavesItPinned() {
        core.setCode(17, "905114")
        tabToBoard()
        while board.selectedID != 17, panel.handle(.next) {}
        #expect(panel.handle(.open))
        worker.drain()
        #expect(board.openLetter?.row.code == "905114")
        #expect(panel.handle(.copyCode))
        #expect(copied.values == ["905114"])
        #expect(toast == "Copied 905114")
        #expect(list.toast?.canTakeBack == false)
        #expect(board.openLetter?.row.id == 17, "still open, still pinned")
        worker.drain()
        #expect(core.isFlagged(17) == true)
        #expect(list.undoDepth == 0)
    }

    @Test func everyPartCopiesThroughTheListsOneWriterWithTheSameToast() {
        // Search's code chip.
        type("cloudflare")
        #expect(search.items.first?.id == 21)
        search.copyCode(21)
        #expect(copied.values == ["X7Q29K"])
        #expect(toast == "Copied X7Q29K")
        // Search's put-away letter opened on its own: C copies only.
        #expect(panel.handle(.open))
        worker.drain()
        #expect(search.openLetter?.row.id == 21)
        #expect(panel.handle(.copyCode))
        #expect(copied.values == ["X7Q29K", "X7Q29K"])
        #expect(toast == "Copied X7Q29K")
        #expect(core.snapshot(of: 21)?.place == .archive)
        // Junk in the list: copied only, same words.
        panel.handle(.escape)
        search.clear()
        core.setCode(10, "1234")
        list.coreChanged()
        worker.drain()
        select(10)
        #expect(panel.handle(.copyCode))
        #expect(copied.values.last == "1234")
        #expect(toast == "Copied 1234")
        // A mat letter: copied and put away.
        select(1)
        #expect(panel.handle(.copyCode))
        #expect(toast == "Copied 482913 and put away.")
    }

    // MARK: 3. The panel tells the part on screen on every show and hide

    @Test func everyShowTellsTheBoardAndEveryHideClosesWhatPartsOpened() {
        tabToBoard()
        #expect(board.isOnScreen)
        #expect(panel.wantsSearchFocus, "on the board the search field has the keys")
        while board.selectedID != 17, panel.handle(.next) {}
        panel.handle(.open)
        worker.drain()
        #expect(board.openLetter != nil)
        #expect(!panel.wantsSearchFocus, "a letter opened on its own takes the keys from the field")

        panel.panelHidden()
        #expect(!board.isOnScreen)
        #expect(board.openLetter == nil, "the next show is the board")
        #expect(panel.view == .board)
        // Changed while hidden: read when shown again, not before.
        try? core.apply(.takeDown, to: [18])
        list.feed.changed()
        worker.drain()
        #expect(board.undated.map(\.id) == [17, 18])
        panel.panelShown()
        #expect(board.isOnScreen)
        worker.drain()
        #expect(board.undated.map(\.id) == [17])
        #expect(panel.wantsSearchFocus)
        // Every show reads it again, even with nothing reported.
        try? core.apply(.takeDown, to: [17])
        panel.panelHidden()
        panel.panelShown()
        worker.drain()
        #expect(board.undated.isEmpty)
    }

    @Test func aBoardShownWhileThePanelIsHiddenIsNotOnScreen() {
        panel.panelHidden()
        #expect(panel.handle(.tab))
        panel.partShown()
        #expect(panel.view == .board)
        #expect(!board.isOnScreen)
        panel.panelShown()
        #expect(board.isOnScreen)
    }

    @Test func hidingKeepsTheQueryTheOpenRowAndTheDraftAndClosesSearchLetters() {
        type("pen")
        panel.handle(.next)
        panel.handle(.open)
        worker.drain()
        #expect(search.openLetter?.row.id == 19)
        panel.panelHidden()
        #expect(search.openLetter == nil)
        #expect(search.query == "pen")
        #expect(panel.view == .find)
        search.clear()
        // The list's open row stays open.
        select(2)
        panel.handle(.open)
        panel.panelHidden()
        panel.panelShown()
        #expect(list.openID == 2)
        // A reply under the notification's letter goes to the sheet.
        list.openFromNotification(4, listShowing: false) { _ in }
        worker.drain()
        #expect(panel.handle(.reply))
        worker.drain()
        compose.setText("Draft")
        panel.panelHidden()
        #expect(list.single == nil)
        #expect(compose.text == "Draft")
        #expect(panel.view == .write)
    }

    // MARK: 4. Keys: input methods composing; activation only when typing starts

    @Test func whileAnInputMethodComposesEveryKeyGoesToTheField() {
        let keys: [KeyPress] = [
            KeyPress(keyCode: kVK_Return), KeyPress(keyCode: kVK_ANSI_KeypadEnter), KeyPress(keyCode: kVK_Escape),
            KeyPress(keyCode: kVK_DownArrow), KeyPress(keyCode: kVK_UpArrow), KeyPress(keyCode: kVK_Tab),
            KeyPress(keyCode: kVK_Return, command: true), KeyPress(keyCode: kVK_ANSI_S, command: true, characters: "s"),
        ]
        for focus in [FieldFocus.search, .compose] {
            for key in keys {
                #expect(KeyMap.command(for: key, focus: focus, composing: true) == nil, "\(key) in \(focus)")
            }
        }
        // Not composing: the same keys are commands again.
        #expect(KeyMap.command(for: KeyPress(keyCode: kVK_Return), focus: .search) == .open)
        #expect(KeyMap.command(for: KeyPress(keyCode: kVK_Escape), focus: .compose) == .escape)
        #expect(KeyMap.command(for: KeyPress(keyCode: kVK_Return, command: true), focus: .compose) == .send)
        #expect(KeyMap.command(for: KeyPress(keyCode: kVK_Tab), focus: .search) == .tab)
    }

    @Test func theKeyMapReadsKeysAsBefore() {
        // Letters by character, and by physical key on other layouts.
        #expect(KeyMap.command(for: KeyPress(keyCode: kVK_ANSI_J, characters: "j")) == .next)
        #expect(KeyMap.command(for: KeyPress(keyCode: kVK_ANSI_J, characters: "о")) == .next, "Ukrainian")
        #expect(KeyMap.command(for: KeyPress(keyCode: kVK_ANSI_I, characters: "i")) == .rescue)
        #expect(KeyMap.command(for: KeyPress(keyCode: kVK_Delete, shift: true)) == .erase)
        #expect(KeyMap.command(for: KeyPress(keyCode: kVK_ANSI_Z, command: true, characters: "z")) == .takeBack)
        #expect(KeyMap.command(for: KeyPress(keyCode: kVK_ANSI_Z, command: true, characters: "z"), focus: .search) == nil)
        #expect(KeyMap.command(for: KeyPress(keyCode: kVK_ANSI_C, command: true, characters: "c")) == nil, "⌘C is the menu's")
        #expect(KeyMap.command(for: KeyPress(keyCode: kVK_ANSI_J, control: true, characters: "j")) == nil)
        #expect(KeyMap.command(for: KeyPress(keyCode: kVK_ANSI_J, characters: "j"), focus: .search) == nil, "typing")
        #expect(KeyMap.command(for: KeyPress(keyCode: kVK_Tab, shift: true)) == nil)
        // The codes the map names are Carbon's.
        typealias C = KeyPress.Code
        let pairs: [(Int, Int)] = [
            (C.returnKey, kVK_Return), (C.keypadEnter, kVK_ANSI_KeypadEnter), (C.escape, kVK_Escape), (C.tab, kVK_Tab),
            (C.delete, kVK_Delete), (C.forwardDelete, kVK_ForwardDelete), (C.downArrow, kVK_DownArrow),
            (C.upArrow, kVK_UpArrow), (C.slash, kVK_ANSI_Slash), (C.j, kVK_ANSI_J), (C.k, kVK_ANSI_K),
            (C.i, kVK_ANSI_I), (C.z, kVK_ANSI_Z), (C.c, kVK_ANSI_C), (C.w, kVK_ANSI_W), (C.r, kVK_ANSI_R),
            (C.p, kVK_ANSI_P), (C.u, kVK_ANSI_U), (C.m, kVK_ANSI_M), (C.s, kVK_ANSI_S), (C.o, kVK_ANSI_O),
        ]
        for (mine, carbon) in pairs { #expect(mine == carbon) }
    }

    @Test func focusAloneNeverActivatesTypingDoesAndTheFirstKeysWait() {
        var activations = 0
        var replayed: [String] = []
        let gate = TypingGate<String>(activate: { activations += 1 }, replay: { replayed += $0 })
        // The board focused the field: nothing happens until a key comes.
        #expect(activations == 0)
        // Commands (Esc, arrows) are delivered without activating.
        #expect(gate.key("↓", typing: false, frontmost: false) == .deliver)
        #expect(activations == 0)
        // The first typed key activates and waits, and so does what follows.
        #expect(gate.key("п", typing: true, frontmost: false) == .hold)
        #expect(activations == 1)
        #expect(gate.key("е", typing: true, frontmost: false) == .hold)
        #expect(gate.key("Esc", typing: false, frontmost: false) == .hold, "in line behind what was typed")
        #expect(activations == 1)
        gate.activationEnded()
        #expect(replayed == ["п", "е", "Esc"])
        // Active now: keys go straight through.
        #expect(gate.key("н", typing: true, frontmost: true) == .deliver)
        #expect(activations == 1)
        // A click into a field activates at once, holding nothing.
        gate.startUsingField(frontmost: false)
        #expect(activations == 2)
        gate.startUsingField(frontmost: true)
        #expect(activations == 2)
        // A hide drops what is held.
        #expect(gate.key("x", typing: true, frontmost: false) == .hold)
        gate.reset()
        gate.activationEnded()
        #expect(replayed == ["п", "е", "Esc"])
        #expect(!gate.activating)
    }

    @Test func replayedKeysAreDeliveredAndATimedOutActivationIsNotRetried() {
        var activations = 0
        var delivered: [String] = []
        var gate: TypingGate<String>!
        gate = TypingGate<String>(activate: { activations += 1 }, replay: { events in
            // Replayed through the panel again, as the app does.
            for e in events where gate.key(e, typing: true, frontmost: false) == .deliver { delivered.append(e) }
        })
        #expect(gate.key("a", typing: true, frontmost: false) == .hold)
        #expect(gate.key("b", typing: true, frontmost: false) == .hold)
        gate.activationEnded(landed: false)
        #expect(delivered == ["a", "b"], "handed back once, not held again")
        // The system did not activate: typing goes on without holding.
        #expect(gate.key("c", typing: true, frontmost: false) == .deliver)
        #expect(activations == 1)
        // The next show tries again.
        gate.reset()
        #expect(gate.key("d", typing: true, frontmost: false) == .hold)
        #expect(activations == 2)
    }

    // MARK: 5. The panel's own windows do not hide it

    @Test func onlyAWindowThatIsNotThePanelsOwnHidesIt() {
        #expect(KeyLoss().hidesPanel, "another app, the browser")
        #expect(!KeyLoss(sheetOnPanel: true).hidesPanel, "attaching a file")
        #expect(!KeyLoss(filePanel: true).hidesPanel, "an open or save panel")
        #expect(!KeyLoss(quickLook: true).hidesPanel, "Quick Look")
    }

    // MARK: 6. While a draft is on screen, list keys and Z do nothing
    // (ComposeModelTests.zWhileADraftIsOnScreenTakesNothingBack)

    @Test func whileWritingNewMailListKeysDoNothing() {
        select(1)
        list.handle(.putAway)
        worker.drain()
        panel.handle(.write)
        for command in [PanelCommand.next, .previous, .open, .putAway, .erase, .rescue, .copyCode, .tab, .search,
                        .write, .reply, .pin, .unsubscribe, .backOnMat, .toggleFiles, .takeBack, .junkAgain] {
            #expect(!panel.handle(command), "\(command)")
        }
        #expect(list.undoDepth == 1)
        #expect(panel.view == .write)
    }

    // MARK: 7. The action bar's words and keys are the prototype's

    @Test func everyActionLabelAndKeyIsThePrototypes() throws {
        func bar(_ set: ActionSet) -> [String] {
            set.actions.map { action in action.key.map { "\(action.title) \($0)" } ?? action.title }
        }
        // The list: a mat letter with a code (1), without (2).
        #expect(bar(panel.actions) == ["Put away ⌫", "Open Enter", "Reply R", "Pin P", "Copy code C", "Erase ⇧⌫"])
        select(2)
        #expect(bar(panel.actions) == ["Put away ⌫", "Open Enter", "Reply R", "Pin P", "Erase ⇧⌫"])
        // Junk with and without a trustworthy unsubscribe.
        select(10)
        #expect(bar(panel.actions) == ["Seen ⌫", "Not junk I", "Unsubscribe U", "Open Enter"])
        select(11)
        #expect(bar(panel.actions) == ["Seen ⌫", "Not junk I", "Open Enter"])
        // The notification's letter with a code.
        let coded = try #require(list.row(id: 1))
        #expect(bar(ListActions.set(for: coded, single: true))
            == ["Copy code and put away C", "Put away ⌫", "Reply R", "Pin P", "Erase ⇧⌫"])
        // The board, and an opened pin.
        tabToBoard()
        #expect(bar(panel.actions) == ["Back to the mat Tab"])
        panel.handle(.open)
        worker.drain()
        #expect(bar(panel.actions) == ["Take down and put away ⌫", "Reply R", "Erase ⇧⌫"])
        panel.handle(.escape)
        // Put-away and erased letters opened from search.
        panel.showList()
        type("pen")
        panel.handle(.next)
        panel.handle(.open)
        worker.drain()
        #expect(bar(panel.actions) == ["Reply R", "Pin P", "Back on the mat M"])
        var erased = try #require(try core.row(id: 23))
        erased.place = .trash
        #expect(bar(SearchModel.letterActions(for: erased)) == ["Back on the mat M"])
        // Files: the key hints the panel writes everywhere else.
        panel.handle(.escape)
        search.clear()
        search.toggleFiles()
        worker.drain()
        #expect(bar(panel.actions) == ["Quick Look Enter", "Save to Downloads ⌘S", "Open its letter ⌘O"])
    }

    @Test func notJunkSaysWhatThePrototypeSays() {
        select(10)
        #expect(panel.handle(.rescue))
        #expect(toast == "Back on the mat, and reported as not junk.")
    }

    // MARK: 8. Saved files are in quarantine and never overwrite

    @Test func aSavedFileCarriesTheQuarantineAttributeAndNeverOverwrites() throws {
        let fm = FileManager.default
        let root = fm.temporaryDirectory.appendingPathComponent("doormat-quarantine-\(UUID().uuidString)", isDirectory: true)
        defer { try? fm.removeItem(at: root) }
        let cache = root.appendingPathComponent("cache", isDirectory: true)
        let downloads = root.appendingPathComponent("Downloads", isDirectory: true)
        try fm.createDirectory(at: cache, withIntermediateDirectories: true)
        let source = cache.appendingPathComponent("2001")
        try Data("%PDF-1.4 receipt".utf8).write(to: source)
        try fm.createDirectory(at: downloads, withIntermediateDirectories: true)
        let existing = downloads.appendingPathComponent("receipt.pdf")
        try Data("mine".utf8).write(to: existing)

        let saved = try Downloads.save(source, named: "receipt.pdf", into: downloads)
        #expect(saved.lastPathComponent == "receipt 2.pdf")
        #expect(try Data(contentsOf: existing) == Data("mine".utf8), "the file already there is untouched")
        #expect(try Data(contentsOf: saved) == Data("%PDF-1.4 receipt".utf8))
        let properties = try #require(try saved.resourceValues(forKeys: [.quarantinePropertiesKey]).quarantineProperties)
        #expect(properties[kLSQuarantineAgentNameKey as String] as? String == "Doormat")
        #expect(properties[kLSQuarantineTypeKey as String] as? String == kLSQuarantineTypeOtherDownload as String)
        // The source in the cache is not marked.
        #expect(try source.resourceValues(forKeys: [.quarantinePropertiesKey]).quarantineProperties == nil)
        let again = try Downloads.save(source, named: "receipt.pdf", into: downloads)
        #expect(again.lastPathComponent == "receipt 3.pdf")
        #expect(try again.resourceValues(forKeys: [.quarantinePropertiesKey]).quarantineProperties != nil)
    }

    // MARK: 9. The parts agree

    @Test func zClosesALetterOpenedOnItsOwnAndShowsWhatCameBack() {
        // Put away on the list, then open a pin on the board: Z shows the list.
        select(2)
        panel.handle(.putAway)
        worker.drain()
        tabToBoard()
        panel.handle(.open)
        worker.drain()
        #expect(panel.view == .single)
        #expect(panel.handle(.takeBack))
        #expect(board.openLetter == nil)
        #expect(panel.view == .list, "the letter put back is on screen")
        #expect(list.selectedID == 2)
        // A search open: the junk take-back shows the list too.
        select(10)
        #expect(panel.handle(.unsubscribe))
        worker.drain()
        type("pen")
        #expect(panel.view == .find)
        #expect(panel.handle(.takeBack))
        #expect(panel.view == .list)
        #expect(list.selectedID == 10)
    }

    @Test func actionsFromDifferentPartsComeBackNewestFirst() {
        // List ⌫ on 1, board pin of 2, search M on 19, unsubscribe 10.
        select(1)
        panel.handle(.putAway)
        select(2)
        #expect(panel.handle(.pin))
        type("pen")
        panel.handle(.next)
        panel.handle(.open)
        worker.drain()
        #expect(panel.handle(.backOnMat))
        worker.drain()
        select(10)
        #expect(panel.handle(.unsubscribe))
        worker.drain()
        #expect(list.undoDepth == 4)
        #expect(core.snapshot(of: 1)?.place == .archive)
        #expect(core.isFlagged(2) == true)
        #expect(core.snapshot(of: 19)?.place == .inbox)
        #expect(core.snapshot(of: 10)?.place == .trash)

        #expect(panel.handle(.takeBack))
        worker.drain()
        #expect(core.snapshot(of: 10)?.place == .junk)
        #expect(core.snapshot(of: 19)?.place == .inbox, "the older ones not yet")
        #expect(panel.handle(.takeBack))
        worker.drain()
        #expect(core.snapshot(of: 19)?.place == .archive)
        #expect(core.isFlagged(2) == true)
        // That take-back opened 19 alone again; Z closes it and goes on.
        #expect(panel.handle(.takeBack))
        worker.drain()
        #expect(core.isFlagged(2) == false)
        #expect(core.snapshot(of: 2)?.place == .inbox)
        #expect(panel.handle(.takeBack))
        worker.drain()
        #expect(core.snapshot(of: 1)?.place == .inbox)
        #expect(!panel.handle(.takeBack))
    }

    @Test func outboxEndsReachOnlyThePartThatQueuedThem() {
        // An unsubscribe (outbox 1) and a send (outbox 2).
        select(10)
        panel.handle(.unsubscribe)
        worker.drain()
        panel.handle(.write)
        compose.choose("me@gmail.example")
        compose.setTo("friend@example.org")
        compose.setText("Hi")
        panel.handle(.send)
        worker.drain()
        #expect(panel.junk.waiting == 1)
        // The send fails: the draft comes back, junk is untouched.
        list.feed.outgoing(2, .failed("Mailbox full."))
        #expect(toast == "Not sent: Mailbox full.")
        #expect(compose.text == "Hi")
        #expect(panel.junk.waiting == 1)
        // The unsubscribe fails: only junk speaks, the draft stays as it is.
        list.feed.outgoing(1, .failed("Timed out."))
        #expect(toast == JunkText.failed("Timed out."))
        #expect(panel.junk.waiting == 0)
        #expect(compose.text == "Hi")
        #expect(panel.view == .write)
    }

    @Test func anUnsubscribeFailureHeardBeforeItsAnswerIsStillHeard() {
        select(10)
        #expect(panel.handle(.unsubscribe))
        list.feed.outgoing(1, .failed("Refused at once."))
        worker.drain()
        #expect(toast == JunkText.failed("Refused at once."))
        #expect(panel.junk.waiting == 0)
        worker.drain()
        #expect(!core.applied.contains(.junk), "the core puts it back with the failure, not the window")
    }

    @Test func aBannerClickWhileReplyingInPlaceShowsTheLetterAloneAndKeepsTheDraft() {
        select(4)
        panel.handle(.reply)
        worker.drain()
        compose.setText("Half a reply")
        #expect(panel.view == .list)
        var how: CatchUpModel.NotificationOpening?
        panel.openFromNotification(2) { how = $0 }
        worker.drain()
        #expect(how == .single, "not opened in the list, under the draft")
        #expect(panel.view == .single)
        #expect(list.single?.id == 2)
        #expect(compose.text == "Half a reply")
        // Done with the letter: the draft is still there.
        #expect(panel.handle(.escape))
        #expect(compose.draft?.text == "Half a reply")
        #expect(panel.view == .write)
    }

    @Test func aSyncAndAHideNeverLoseAReplysText() {
        select(4)
        panel.handle(.reply)
        worker.drain()
        compose.setText("Keep me")
        // Put away elsewhere while writing.
        core.move(4, to: .archive)
        list.coreChanged()
        worker.drain()
        #expect(compose.text == "Keep me")
        #expect(panel.view == .write)
        panel.panelHidden()
        panel.panelShown()
        #expect(compose.text == "Keep me")
        #expect(panel.view == .write)
    }

    // MARK: Search field focus (the prototype's focusQ)

    @Test func theSearchFieldGivesUpTheKeysWhenTheBoardOrTheResultsGo() {
        #expect(!panel.wantsSearchFocus, "the list has the keys")
        tabToBoard()
        #expect(panel.wantsSearchFocus)
        panel.handle(.tab)
        #expect(panel.view == .list)
        #expect(!panel.wantsSearchFocus, "Tab back to the mat: list keys act on the list")
        // `/` over the list, typing, deleting it all: the field keeps them.
        panel.handle(.search)
        #expect(panel.wantsSearchFocus)
        type("pen")
        type("")
        #expect(panel.view == .list)
        #expect(panel.wantsSearchFocus)
        // Esc there leaves the field.
        panel.leaveSearchField()
        #expect(!panel.wantsSearchFocus)
        // Esc clearing results gives the keys back to the list.
        type("pen")
        #expect(panel.handle(.escape))
        #expect(panel.view == .list)
        #expect(!panel.wantsSearchFocus)
        // "Junk again" from the board: the list's keys act on the junk.
        for id in Int64(10)...14 { core.move(id, seen: true) }
        list.coreChanged()
        worker.drain()
        tabToBoard()
        panel.handle(.junkAgain)
        #expect(!panel.wantsSearchFocus)
        // Closing a result opened on its own gives the field back the keys.
        type("pen")
        panel.handle(.next)
        panel.handle(.open)
        worker.drain()
        #expect(!panel.wantsSearchFocus)
        panel.handle(.escape)
        #expect(panel.view == .find)
        #expect(panel.wantsSearchFocus)
    }
}
