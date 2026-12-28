import AppKit
import Carbon.HIToolbox
import Foundation
import Testing
@testable import Doormat
@testable import DoormatKit

/// Where the keys go in the real panel, in every state: which view is the
/// window's first responder, and what a key press handed to the window
/// does, through the panel's own `sendEvent` (the entry point AppKit calls
/// for a key the window server delivers), with the router, the views and
/// the fake core as the app has them.
///
/// The panel is never ordered in: each show runs AppKit's own ordering-in
/// step (the one that picks a first responder for a window that has none)
/// and then what `PanelController.show` does after it. Key events are made
/// in the process and handed to the window object, never posted to the
/// system, so nothing reaches the owner's apps and no key focus moves.
/// The app is said to be active already, so typing is never held for an
/// activation and the test process is never made active.
///
/// The model tests passed while every show on the list put the caret in the
/// search field and the list's keys were typed into it: these test the
/// window's routing itself.
@MainActor
struct PanelFocusTests {
    // MARK: Showing

    @Test(arguments: [false, true])
    func shownOnTheListTheListHasTheKeys(prepared: Bool) throws {
        let panel = TestPanel()
        if prepared { panel.prepare() }
        panel.show()
        #expect(panel.router.view == .list)
        #expect(panel.holder == .list, "the first responder is \(panel.holder)")
        #expect(!panel.router.search.fieldWanted, "AppKit's focus is not the owner's")
        try panel.expectListKeysWork()
        panel.hide()
        panel.show()
        #expect(panel.holder == .list)
        try panel.expectListKeysWork()
    }

    @Test func typingOnTheListNeverLandsInTheSearchField() throws {
        let panel = TestPanel()
        panel.show()
        let first = try #require(panel.list.selectedID)
        panel.typeKeys("j")
        #expect(panel.list.selectedID != first, "j moves the selection")
        panel.typeKeys("k")
        #expect(panel.list.selectedID == first)
        #expect(panel.searchText.isEmpty)
        #expect(panel.router.search.query.isEmpty)
        #expect(panel.holder == .list)
    }

    @Test(arguments: [false, true])
    func shownOnTheEmptyBoardTypingSearchesAtOnce(prepared: Bool) throws {
        let panel = TestPanel()
        panel.emptyTheMat()
        if prepared { panel.prepare() }
        panel.show()
        #expect(panel.router.view == .board)
        #expect(panel.holder == .search)
        panel.typeKeys("pen")
        #expect(panel.router.search.query == "pen")
        #expect(panel.router.view == .find)
        #expect(panel.holder == .search)
        panel.press(kVK_Escape)
        #expect(panel.router.view == .board, "Esc clears the search")
        #expect(panel.holder == .search, "the board keeps the field")
        panel.hide()
        panel.show()
        #expect(panel.holder == .search)
        #expect(panel.activations == 0)
    }

    @Test func theViewsMadeAfterLaunchMoveNoKeys() throws {
        let onList = TestPanel()
        onList.show()
        onList.prepare()
        #expect(onList.holder == .list)
        try onList.expectListKeysWork()

        let onBoard = TestPanel()
        onBoard.show()
        onBoard.press(kVK_Tab)
        onBoard.prepare()
        #expect(onBoard.holder == .search)
        onBoard.typeKeys("pen")
        #expect(onBoard.router.search.query == "pen")
    }

    // MARK: The board

    @Test func tabToTheBoardAndBack() throws {
        let panel = TestPanel()
        panel.show()
        panel.press(kVK_Tab)
        #expect(panel.router.view == .board)
        #expect(panel.holder == .search)
        panel.press(kVK_DownArrow)
        panel.press(kVK_Tab)
        #expect(panel.router.view == .list)
        #expect(panel.holder == .list)
        try panel.expectListKeysWork()

        panel.press(kVK_Tab)
        panel.hide()
        panel.show()
        #expect(panel.router.view == .board, "Tab's board stays across a hide")
        #expect(panel.holder == .search)
        panel.press(kVK_Escape)
        #expect(panel.router.view == .list, "Esc on Tab's board is the mat")
        #expect(panel.holder == .list)
        try panel.expectListKeysWork()
    }

    @Test func aBoardLetterOpenedAndClosed() throws {
        let panel = TestPanel()
        panel.show()
        // A pin, so the board has a letter.
        panel.typeKeys("p")
        #expect(panel.core.applied.contains(.pin))
        panel.press(kVK_Tab)
        #expect(panel.router.view == .board)
        panel.press(kVK_Return)
        #expect(panel.router.view == .single, "Enter in the field on the board opens the pin")
        #expect(panel.holder == .list)
        panel.press(kVK_Escape)
        #expect(panel.router.view == .board)
        #expect(panel.holder == .search)
    }

    // MARK: Search

    @Test func slashThenEscGivesTheKeysBack() throws {
        let panel = TestPanel()
        panel.show()
        panel.typeKeys("/")
        #expect(panel.holder == .search)
        #expect(panel.searchText.isEmpty, "/ is not typed")
        panel.typeKeys("pe")
        #expect(panel.router.search.query == "pe")
        panel.press(kVK_Delete)
        panel.press(kVK_Delete)
        #expect(panel.router.search.query.isEmpty)
        #expect(panel.router.view == .list)
        #expect(panel.holder == .search, "the field keeps the keys with nothing typed")
        let selected = panel.list.selectedID
        panel.press(kVK_Return)
        #expect(panel.list.openID == nil, "Return in the empty field over the list opens nothing")
        panel.press(kVK_DownArrow)
        #expect(panel.list.selectedID != selected, "the arrows still move the list")
        #expect(panel.holder == .list, "and give it the keys")
        try panel.expectListKeysWork(after: "an arrow in the empty field")

        panel.typeKeys("/")
        panel.press(kVK_Escape)
        #expect(panel.holder == .list)
        #expect(panel.router.isShown, "the first Esc only leaves the field")
        try panel.expectListKeysWork()
    }

    /// The empty field never keeps the list's keys for the next show.
    @Test func hidingWithNothingTypedGivesTheKeysBack() throws {
        let panel = TestPanel()
        panel.show()
        panel.typeKeys("/")
        #expect(panel.holder == .search)
        panel.hide()
        panel.show()
        #expect(panel.holder == .list, "\(panel.holder) has the keys")
        try panel.expectListKeysWork(after: "a hide with the field focused")
    }

    /// A click anywhere but the field takes the keys from it (the
    /// prototype's click handler), so Enter and ⌫ act on the mail clicked.
    @Test func aClickOnAMailTakesTheKeysFromTheSearchField() throws {
        let panel = TestPanel()
        panel.show()
        let bar = try #require(panel.content.layoutParts.searchBar as? SearchBarView)
        panel.typeKeys("/")
        panel.click(bar.field)
        #expect(panel.holder == .search, "a click into the field leaves it the keys")
        let table = panel.content.list.table
        panel.click(table, at: NSPoint(x: 40, y: table.rect(ofRow: 1).midY))
        #expect(panel.list.openID != nil, "the click opens the mail")
        #expect(panel.holder == .list, "\(panel.holder) has the keys")
        panel.press(kVK_Return)
        #expect(panel.list.openID == nil, "Enter closes it")
        try panel.expectListKeysWork(after: "a click on a mail")
    }

    @Test func resultsThenEscTwice() throws {
        let panel = TestPanel()
        panel.show()
        panel.typeKeys("/pen")
        #expect(panel.router.view == .find)
        #expect(panel.holder == .search)
        panel.hide()
        panel.show()
        #expect(panel.router.view == .find)
        #expect(panel.holder == .search)
        panel.press(kVK_Escape)
        #expect(panel.router.view == .list)
        #expect(panel.router.search.query.isEmpty)
        #expect(panel.searchText.isEmpty)
        #expect(panel.holder == .list, "clearing the search gives the keys to the list")
        #expect(panel.router.isShown)
        panel.press(kVK_Escape)
        #expect(!panel.router.isShown, "the second Esc hides")
        panel.show()
        #expect(panel.holder == .list)
        try panel.expectListKeysWork()
    }

    @Test func aResultPutAwayOpenedAndClosed() throws {
        let panel = TestPanel()
        panel.show()
        panel.typeKeys("/cloudflare")
        let result = try #require(panel.router.search.selected, "a result for cloudflare")
        try #require(result.row.place == .archive)
        panel.press(kVK_Return)
        #expect(panel.router.view == .single, "put-away mail opens on its own")
        #expect(panel.holder == .list, "a letter on its own: nobody types, not \(panel.holder)")
        panel.hide()
        panel.show()
        #expect(panel.router.view == .find, "hiding closes it; the results stay")
        #expect(panel.holder == .search)
        panel.press(kVK_Return)
        panel.press(kVK_Escape)
        #expect(panel.router.view == .find)
        #expect(panel.holder == .search)
        panel.typeKeys("x")
        #expect(panel.router.search.query == "cloudflarex")
    }

    @Test func aResultOnTheMatOpensInTheList() throws {
        let panel = TestPanel()
        panel.show()
        panel.typeKeys("/pen")
        let result = try #require(panel.router.search.selected, "a result for pen")
        try #require(result.row.place == .inbox)
        panel.press(kVK_Return)
        #expect(panel.router.view == .list)
        #expect(panel.list.openID == result.row.id)
        #expect(panel.holder == .list, "the list, with the letter open, has the keys, not \(panel.holder)")
        #expect(panel.searchText.isEmpty)
        panel.press(kVK_Escape)
        #expect(panel.list.openID == nil)
        try panel.expectListKeysWork()
    }

    // MARK: Letters and writing

    @Test func aLetterOpenedInTheListAndClosed() throws {
        let panel = TestPanel()
        panel.show()
        panel.press(kVK_Return)
        #expect(panel.list.openID != nil)
        #expect(panel.holder == .list)
        panel.hide()
        panel.show()
        #expect(panel.list.openID != nil, "the open row stays open")
        #expect(panel.holder == .list)
        panel.press(kVK_Escape)
        #expect(panel.list.openID == nil)
        #expect(panel.holder == .list)
        try panel.expectListKeysWork()
    }

    @Test func aReplyInPlaceCancelled() throws {
        let panel = TestPanel()
        panel.prepare()
        panel.show()
        panel.typeKeys("r")
        #expect(panel.router.compose.isReplying)
        #expect(panel.holder == .field("Message"), "the reply's text has the keys, not \(panel.holder)")
        panel.typeKeys("hi")
        #expect(panel.router.compose.text == "hi")
        panel.hide()
        panel.show()
        #expect(panel.holder == .field("Message"))
        panel.typeKeys("!")
        #expect(panel.router.compose.text == "hi!")
        panel.press(kVK_Escape)
        #expect(!panel.router.compose.isReplying)
        #expect(panel.holder == .list)
        try panel.expectListKeysWork()
    }

    @Test func aReplyInPlaceSentAndTakenBack() throws {
        let panel = TestPanel()
        panel.prepare()
        panel.show()
        panel.typeKeys("r")
        panel.typeKeys("thanks")
        panel.press(kVK_Return, .command)
        #expect(panel.router.compose.draft == nil)
        #expect(panel.list.toast != nil)
        #expect(panel.holder == .list)
        try panel.expectListKeysWork(after: "sending")
        // The send, then the ⌫ the check made: take back the ⌫ first.
        panel.typeKeys("z")
        panel.typeKeys("z")
        #expect(panel.router.compose.draft != nil, "the draft is back")
        #expect(panel.holder.isField, "the draft that came back has the keys, not \(panel.holder)")
        panel.press(kVK_Escape)
        #expect(panel.holder == .list)
    }

    @Test func newMailOpenedAndCancelled() throws {
        let panel = TestPanel()
        panel.show()
        panel.typeKeys("w")
        #expect(panel.router.view == .write)
        #expect(panel.holder == .field("To"))
        panel.typeKeys("bob")
        panel.hide()
        panel.show()
        #expect(panel.holder == .field("To"))
        panel.press(kVK_Escape)
        #expect(panel.router.view == .list)
        #expect(panel.holder == .list)
        try panel.expectListKeysWork()

        // On the board w is typed into the field: the Write button.
        panel.press(kVK_Tab)
        panel.typeKeys("w")
        #expect(panel.router.search.query == "w")
        panel.press(kVK_Escape)
        panel.router.handle(.write)
        panel.settle()
        #expect(panel.holder == .field("To"))
        panel.press(kVK_Escape)
        #expect(panel.router.view == .board)
        #expect(panel.holder == .search, "back on the board, the field has the keys")
    }

    // MARK: The notification's letter

    @Test func theNotificationsLetterClosedWithEsc() throws {
        let panel = TestPanel()
        let id = try #require(panel.list.rows.first { $0.place == .inbox }).id
        panel.router.openFromNotification(id) { _ in }
        panel.settle()
        panel.show()
        #expect(panel.router.view == .single)
        #expect(panel.holder == .list)
        panel.press(kVK_Escape)
        #expect(!panel.router.isShown, "Esc closes the letter and hides")
        panel.show()
        #expect(panel.router.view == .list)
        #expect(panel.holder == .list)
        try panel.expectListKeysWork()
    }

    @Test(arguments: [false, true])
    func theNotificationsLetterAndAfterItsAction(fromBoard: Bool) throws {
        let panel = TestPanel()
        panel.show()
        if fromBoard { panel.press(kVK_Tab) }
        panel.hide()
        let id = try #require(panel.list.rows.first { $0.place == .inbox }).id
        panel.router.openFromNotification(id) { _ in }
        panel.settle()
        panel.show()
        #expect(panel.router.view == .single)
        #expect(panel.holder == .list, "the letter alone: nobody types, not \(panel.holder)")
        panel.press(kVK_Delete)
        #expect(panel.list.row(id: id) == nil, "⌫ puts the letter away")
        #expect(!panel.router.isShown, "and the panel hides")
        panel.show()
        #expect(panel.router.view == (fromBoard ? .board : .list))
        #expect(panel.holder == (fromBoard ? .search : .list))
        if !fromBoard { try panel.expectListKeysWork() }
    }

    // MARK: Take-back and syncs

    @Test func afterATakeBack() throws {
        let panel = TestPanel()
        panel.show()
        let first = try #require(panel.list.selectedID)
        panel.press(kVK_Delete)
        panel.typeKeys("z")
        #expect(panel.list.row(id: first) != nil)
        #expect(panel.holder == .list)
        try panel.expectListKeysWork()

        // Pinned from the list, taken back from the board: the list again.
        panel.typeKeys("p")
        panel.press(kVK_Tab)
        #expect(panel.holder == .search)
        panel.press(kVK_Escape)
        panel.press(kVK_Tab)
        panel.router.handle(.takeBack)
        panel.settle()
        #expect(panel.router.view == .list)
        #expect(panel.holder == .list)
    }

    @Test func aSyncWhileShown() throws {
        let panel = TestPanel()
        panel.show()
        panel.core.syncNow()
        panel.settle()
        #expect(panel.holder == .list)
        panel.clock.advance(5)
        try panel.expectListKeysWork(after: "a sync")

        // While typing a search over the list, and a reply.
        panel.typeKeys("/pe")
        panel.core.syncNow()
        panel.settle()
        #expect(panel.holder == .search)
        panel.typeKeys("n")
        #expect(panel.router.search.query == "pen")
        panel.press(kVK_Escape)
        panel.prepare()
        panel.typeKeys("r")
        panel.core.syncNow()
        panel.settle()
        #expect(panel.holder == .field("Message"))
        panel.typeKeys("ok")
        #expect(panel.router.compose.text == "ok")
        panel.press(kVK_Escape)
        #expect(panel.holder == .list)
    }

    @Test func aSyncThatFillsAndEmptiesTheMat() throws {
        let panel = TestPanel()
        panel.emptyTheMat()
        panel.show()
        #expect(panel.holder == .search)
        panel.core.syncNow()
        panel.settle()
        #expect(panel.router.view == .list, "mail arrived")
        #expect(panel.holder == .list, "the list has the keys, not \(panel.holder)")
        panel.clock.advance(5)
        panel.press(kVK_Delete)
        #expect(panel.router.view == .board)
        #expect(panel.holder == .search, "the board again: the field has the keys")
        panel.typeKeys("pen")
        #expect(panel.router.search.query == "pen")
    }
}

// MARK: The panel's keys, for the tests

extension TestPanel {
    /// Who has the keys.
    enum Holder: Equatable, CustomStringConvertible {
        /// No text field: the panel's keys are the list's (or the part's).
        case list
        case search
        /// A composer field, by its accessibility label ("To", "Message").
        case field(String)

        var isField: Bool { if case .field = self { true } else { false } }
        var description: String {
            switch self {
            case .list: "the list"
            case .search: "the search field"
            case .field(let name): "the \(name) field"
            }
        }
    }

    var window: DoormatPanel { controller.panel }

    var holder: Holder {
        switch KeyRouter.focus(in: window) {
        case .none: return .list
        case .search: return .search
        case .compose:
            let text = window.firstResponder as? NSTextView
            let field = text?.isFieldEditor == true ? text?.delegate as? NSTextField : nil
            return .field((field?.accessibilityLabel() ?? text?.accessibilityLabel()) ?? "?")
        }
    }

    /// What the search field shows.
    var searchText: String { content.layoutParts.searchBar.subviews.compactMap { $0 as? NSTextField }.first?.stringValue ?? "" }

    /// The hotkey's show, offscreen: AppKit's ordering-in step (it picks a
    /// first responder when the window has none), then the controller's.
    func show() {
        let setUp = NSSelectorFromString("_setUpFirstResponderBeforeBecomingVisible")
        #expect(window.responds(to: setUp), "AppKit's ordering-in step is not there: the show is not what the app's is")
        if window.responds(to: setUp) { window.perform(setUp) }
        controller.panelOrderedIn()
        settle()
    }

    /// The hotkey's hide (the panel is not on screen, so only the model is told).
    func hide() {
        controller.hide()
        settle()
    }

    /// A key press handed to the panel as AppKit hands it one.
    func press(_ keyCode: Int, _ modifiers: NSEvent.ModifierFlags = [], characters: String? = nil) {
        let chars = characters ?? Self.characters[keyCode] ?? ""
        for type in [NSEvent.EventType.keyDown, .keyUp] {
            guard let event = NSEvent.keyEvent(
                with: type, location: .zero, modifierFlags: modifiers, timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: window.windowNumber, context: nil, characters: chars,
                charactersIgnoringModifiers: chars, isARepeat: false, keyCode: UInt16(keyCode)) else { continue }
            window.sendEvent(event)
        }
        settle()
    }

    /// A left click handed to the panel's own click handler, then to the view
    /// AppKit would find under it (the panel is not on screen to route it).
    /// A field is only told, not clicked: its mouse tracking waits for the
    /// real mouse button.
    func click(_ view: NSView, at point: NSPoint? = nil) {
        let point = point ?? NSPoint(x: view.bounds.midX, y: view.bounds.midY)
        guard let event = NSEvent.mouseEvent(
            with: .leftMouseDown, location: view.convert(point, to: nil), modifierFlags: [],
            timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber, context: nil,
            eventNumber: 0, clickCount: 1, pressure: 1) else { return }
        window.mouseDownHandler?(event)
        if !(view is NSTextField) { view.mouseDown(with: event) }
        settle()
    }

    /// Types `text`, a key press a character (lowercase Latin and `/`).
    func typeKeys(_ text: String) {
        for c in text {
            let s = String(c)
            press(Self.letterCodes[s] ?? 0, characters: s)
        }
    }

    /// Puts every row away, so the board shows.
    func emptyTheMat() {
        while list.handle(.putAway) { settle() }
    }

    /// ⌫ puts the selected row away, Enter opens it and Esc closes it, P
    /// pins and R starts a reply, all from the list.
    func expectListKeysWork(after: String = "", sourceLocation: SourceLocation = #_sourceLocation) throws {
        let note = after.isEmpty ? "" : " after \(after)"
        #expect(router.view == .list, sourceLocation: sourceLocation)
        let id = try #require(list.selectedRow { $0.place == .inbox }, "an inbox row\(note)", sourceLocation: sourceLocation).id
        let applied = core.applied.filter { $0 == .putAway }.count
        press(kVK_Delete)
        #expect(list.row(id: id) == nil, "⌫ puts the selected row away\(note)", sourceLocation: sourceLocation)
        #expect(core.applied.filter { $0 == .putAway }.count == applied + 1, sourceLocation: sourceLocation)
        #expect(searchText.isEmpty, "nothing typed into the search field\(note)", sourceLocation: sourceLocation)
        press(kVK_Return)
        #expect(list.openID != nil, "Enter opens\(note)", sourceLocation: sourceLocation)
        press(kVK_Escape)
        #expect(list.openID == nil, "Esc closes\(note)", sourceLocation: sourceLocation)
        #expect(holder == .list, "\(holder) has the keys\(note)", sourceLocation: sourceLocation)
    }

    private static let characters: [Int: String] = [
        kVK_Return: "\r", kVK_Escape: "\u{1b}", kVK_Tab: "\t", kVK_Delete: "\u{7f}",
        kVK_DownArrow: String(UnicodeScalar(UInt16(NSDownArrowFunctionKey))!),
        kVK_UpArrow: String(UnicodeScalar(UInt16(NSUpArrowFunctionKey))!),
    ]

    private static let letterCodes: [String: Int] = [
        "a": kVK_ANSI_A, "b": kVK_ANSI_B, "c": kVK_ANSI_C, "d": kVK_ANSI_D, "e": kVK_ANSI_E, "f": kVK_ANSI_F,
        "g": kVK_ANSI_G, "h": kVK_ANSI_H, "i": kVK_ANSI_I, "j": kVK_ANSI_J, "k": kVK_ANSI_K, "l": kVK_ANSI_L,
        "m": kVK_ANSI_M, "n": kVK_ANSI_N, "o": kVK_ANSI_O, "p": kVK_ANSI_P, "q": kVK_ANSI_Q, "r": kVK_ANSI_R,
        "s": kVK_ANSI_S, "t": kVK_ANSI_T, "u": kVK_ANSI_U, "v": kVK_ANSI_V, "w": kVK_ANSI_W, "x": kVK_ANSI_X,
        "y": kVK_ANSI_Y, "z": kVK_ANSI_Z, "/": kVK_ANSI_Slash, "!": kVK_ANSI_1,
    ]
}

private extension CatchUpModel {
    /// The selected row, if it passes `test`.
    func selectedRow(_ test: (MailRow) -> Bool) -> MailRow? {
        selectedRow.flatMap { test($0) ? $0 : nil }
    }
}
