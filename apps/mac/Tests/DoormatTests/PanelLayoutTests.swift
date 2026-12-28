import AppKit
import Foundation
import SwiftUI
import Testing
@testable import Doormat
@testable import DoormatKit

/// The panel's layout, every part, at the panel's size, offscreen: the
/// panel is made as the app makes it but never ordered in, so nothing shows
/// and no focus moves. For each part the body fills the space between the
/// caption and the action bar, the action bar sits at the panel's bottom,
/// the part on screen fills the body and nothing is ambiguous; in both
/// orders of the views made after launch (`prepareForFirstUse`) and the
/// first show.
///
/// `DOORMAT_LAYOUT_PNG_DIR=path swift test --filter PanelLayoutTests` also
/// draws each part into a PNG there, to look at.
@MainActor
struct PanelLayoutTests {
    enum Part: String, CaseIterable, CustomTestStringConvertible {
        case list, emptyMat, noAccount, board, search, files, openLetter, junk, reply, write, single, toast
        var testDescription: String { rawValue }
    }

    /// When the views left out of launch are made: before the first show,
    /// after it (the part already on screen), or never (the second after
    /// launch has not come yet).
    enum Prepared: String, CaseIterable, CustomTestStringConvertible {
        case beforeShow, afterShow, never
        var testDescription: String { rawValue }
    }

    @Test(arguments: Part.allCases, Prepared.allCases)
    func thePartFillsTheSpaceBetweenTheBars(part: Part, prepared: Prepared) throws {
        let panel = TestPanel(noAccount: part == .noAccount)
        if prepared == .beforeShow { panel.prepare() }
        panel.content.panelShown()
        panel.settle()
        try panel.go(to: part)
        if prepared == .afterShow { panel.prepare() }
        panel.settle()
        try panel.checkLayout(part)
        panel.render("\(part.rawValue)-\(prepared.rawValue)")
    }

    /// Every part in turn on one panel, and back to the list: switching
    /// leaves no part behind with a size of its own.
    @Test func switchingThroughEveryPartAndBack() throws {
        let panel = TestPanel()
        panel.content.panelShown()
        panel.settle()
        for part in [Part.board, .search, .files, .openLetter, .reply, .write, .toast] {
            try panel.go(to: part)
            panel.settle()
            try panel.checkLayout(part)
            panel.backToList()
            try panel.checkLayout(.list)
            if part == .board { panel.prepare() }
        }
    }
}

/// A panel as the app makes it, on the fake core, never on screen.
@MainActor
final class TestPanel {
    let core: FakeMailCore
    let worker = ManualWorker()
    let list: CatchUpModel
    let controller: PanelController
    var router: PanelModel { controller.router }
    var content: PanelContentView { controller.panel.contentView as! PanelContentView }

    /// The list's clock (the hold after a sync moved the selection).
    let clock = TestClock()
    /// Times the panel asked to make the app active. The app is said to be
    /// active already, so typing is never held for an activation and the
    /// test process is never made active.
    var activations: Int { activationCount.value }
    private let activationCount = Count()

    init(noAccount: Bool = false, sample: Sample = .desk) {
        _ = NSApplication.shared
        core = FakeMailCore(sample: sample, now: Date(), syncError: noAccount ? SyncState.noAccount : nil,
                            storeID: "layout-\(UUID().uuidString)")
        let clock = self.clock
        list = CatchUpModel(core: core, worker: worker, toastDuration: .seconds(3600), now: { clock.now })
        let announcer = MailAnnouncer(model: list, center: InMemoryBannerCenter())
        let count = activationCount
        controller = PanelController(model: list, announcer: announcer, measure: Measure(enabled: false),
                                     app: TypingActivation.App(isFrontmost: { true }, activate: { count.value += 1 }))
        // Dark, or light with DOORMAT_LAYOUT_APPEARANCE=light (to look at both).
        let light = ProcessInfo.processInfo.environment["DOORMAT_LAYOUT_APPEARANCE"] == "light"
        controller.panel.appearance = NSAppearance(named: light ? .aqua : .darkAqua)
        // As the app wires it: the notification's letter hides the panel
        // after its action.
        list.onSingleFinished = { [weak controller] in controller?.hide() }
        list.start()
        settle()
    }

    func prepare() {
        controller.prepareForFirstUse()
        settle()
    }

    /// The worker, the fake's queue and the run loop's queued model
    /// observers, until quiet.
    func settle() {
        for _ in 0..<4 {
            worker.drain()
            core.settle()
            worker.drain()
            RunLoop.main.run(until: Date().addingTimeInterval(0.002))
        }
        content.layoutSubtreeIfNeeded()
    }

    func go(to part: PanelLayoutTests.Part) throws {
        switch part {
        case .list:
            break
        case .emptyMat, .noAccount:
            while list.handle(.putAway) { settle() }
        case .board:
            router.handle(.tab)
        case .search:
            router.search.setQuery("pen")
        case .files:
            router.handle(.toggleFiles)
        case .openLetter:
            // The e-ticket: empty lines, a link and a file.
            router.list.click(try #require(list.rows.first { $0.senderName == "Lufthansa" }).id)
        case .junk:
            router.list.click(try #require(list.rows.last { $0.place == .junk }).id)
        case .reply:
            router.handle(.open)
            settle()
            router.handle(.reply)
        case .write:
            router.handle(.write)
        case .single:
            content.panelHidden()
            let id = try #require(list.rows.first { $0.place == .inbox }).id
            router.openFromNotification(id) { _ in }
            settle()
            content.panelShown()
        case .toast:
            router.handle(.putAway)
        }
        settle()
        let wanted: PanelModel.View = switch part {
        case .list, .openLetter, .junk, .reply, .toast, .noAccount: .list
        case .emptyMat, .board: .board
        case .search, .files: .find
        case .write: .write
        case .single: .single
        }
        try #require(router.view == wanted, "\(part) shows \(router.view)")
    }

    func backToList() {
        while router.view != .list || list.openID != nil || router.compose.draft != nil {
            guard router.handle(.escape) else { break }
            settle()
        }
        if router.toaster.toast != nil { router.toaster.dismiss() }
        settle()
    }

    /// The frames, in the content view's coordinates (not flipped: y up).
    func checkLayout(_ part: PanelLayoutTests.Part) throws {
        let view = content
        view.layoutSubtreeIfNeeded()
        let size = PanelController.size
        #expect(view.frame.size == size)
        let parts = view.layoutParts
        func frame(_ v: NSView) -> NSRect { view.convert(v.alignmentRect(forFrame: v.frame), from: v.superview) }

        // The bars: the search field on top with the rule under it (both
        // only when shown), the caption, and the action bar at the very
        // bottom.
        let search = frame(parts.searchBar), caption = frame(parts.caption), rule = frame(parts.rule)
        let actions = frame(parts.actions), body = frame(parts.body)
        let showsSearch = router.showsSearchField
        #expect(parts.searchBar.isHidden == !showsSearch)
        var top = size.height
        if showsSearch {
            #expect(search.maxY == top, "\(part): the search field at the top")
            #expect(search.height == SearchBarView.height)
            #expect(rule.maxY == search.minY && rule.height == 1, "\(part): the rule under the search field")
            top = rule.minY
        } else {
            #expect(parts.rule.isHidden, "\(part): no rule without the search field")
        }
        #expect(caption.maxY == top, "\(part): the caption under the search field")
        #expect(caption.height == CaptionView.height)
        var bottom: CGFloat = 0
        if !parts.actions.isHidden {
            #expect(actions.minY == 0, "\(part): the action bar at the panel's bottom, not at \(actions.minY)")
            #expect(actions.height == parts.actions.intrinsicContentSize.height && actions.height > 0,
                    "\(part): the action bar its own height")
            bottom = actions.maxY
        }
        // The body: everything between.
        #expect(body.maxY == caption.minY, "\(part): the body under the caption")
        #expect(body.minY == bottom, "\(part): the body down to the action bar")
        #expect(body.height == top - CaptionView.height - bottom, "\(part): the body \(body.height) high")
        #expect(body.height > 300, "\(part): the body \(body.height) high")
        #expect(body.width == size.width)

        // Exactly one part in the body, filling it.
        let shown = parts.body.subviews.filter { !$0.isHidden }
        #expect(shown.count == 1, "\(part): \(shown.map { type(of: $0) }) in the body")
        for v in shown { #expect(v.frame == parts.body.bounds, "\(part): \(type(of: v)) is \(v.frame)") }
        let expected: AnyClass = switch router.view {
        case .list, .single: list.rows.isEmpty && router.view == .list ? NSHostingView<EmptyStateHost>.self : NSScrollView.self
        case .board: BoardView.self
        case .find: FindView.self
        case .write: WriteView.self
        }
        #expect(shown.first.map { $0.isKind(of: expected) } == true, "\(part): \(shown.map { type(of: $0) })")
        if router.view == .list || router.view == .single, !list.rows.isEmpty || router.view == .single {
            let scroll = view.list.scrollView
            #expect(scroll.frame.height == body.height, "\(part): the list \(scroll.frame.height) high")
            #expect(scroll.contentView.frame.height == body.height)
        }

        // The toast over the bottom of the body, while there is one.
        if router.toaster.toast != nil {
            let toast = try #require(parts.toast, "\(part): a toast with no view")
            let t = frame(toast)
            #expect(!toast.isHidden && t.width > 40 && t.height > 10, "\(part): the toast is \(t)")
            #expect(t.minY == body.minY + 10, "\(part): the toast 10 points over the body's bottom, at \(t.minY)")
            #expect(t.minX >= 16 && t.maxX <= size.width - 16)
        }

        // Nothing ambiguous, on screen or kept hidden for later.
        var ambiguous: [String] = []
        func walk(_ v: NSView) {
            // TextKit's own views inside a field being edited (frames set
            // by TextKit, not constraints) are not the panel's.
            if NSStringFromClass(type(of: v)).hasPrefix("_NSText") { return }
            if v.hasAmbiguousLayout { ambiguous.append("\(type(of: v)) \(v.frame)") }
            if v is NSTableView { return }
            v.subviews.forEach(walk)
        }
        walk(view)
        #expect(ambiguous.isEmpty, "\(part): ambiguous \(ambiguous)")
    }

    /// Draws the panel's views into a PNG (when asked for a folder).
    func render(_ name: String) {
        guard let dir = ProcessInfo.processInfo.environment["DOORMAT_LAYOUT_PNG_DIR"] else { return }
        let view = content
        view.layoutSubtreeIfNeeded()
        view.displayIfNeeded()
        guard let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { return }
        view.cacheDisplay(in: view.bounds, to: rep)
        let image = NSImage(size: view.bounds.size)
        image.addRepresentation(rep)
        let appearance = controller.panel.effectiveAppearance
        let composed = NSImage(size: view.bounds.size, flipped: false) { rect in
            appearance.performAsCurrentDrawingAppearance {
                Theme.Color.panel.setFill()
                rect.fill()
            }
            image.draw(in: rect)
            return true
        }
        guard let tiff = composed.tiffRepresentation, let bitmap = NSBitmapImageRep(data: tiff),
              let data = bitmap.representation(using: .png, properties: [:]) else { return }
        try? data.write(to: URL(fileURLWithPath: dir).appendingPathComponent("panel-\(name).png"))
    }
}

final class Count { var value = 0 }

/// A clock a test moves by hand.
final class TestClock: @unchecked Sendable {
    private let lock = NSLock()
    private var value: TimeInterval = 1000
    var now: TimeInterval { lock.withLock { value } }
    func advance(_ seconds: TimeInterval) { lock.withLock { value += seconds } }
}
