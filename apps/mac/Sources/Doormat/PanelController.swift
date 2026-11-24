import AppKit
import DoormatKit
import QuartzCore
import SwiftUI

/// Shows and hides the panel and routes its keys to the list.
///
/// Showing is only positioning and ordering front: the panel, its SwiftUI
/// tree and the list are built at launch and kept, and the list is kept
/// current while hidden, so nothing is loaded at show time. It hides on Esc,
/// on the hotkey or status item again, and whenever it stops being the key
/// window (a click into another app, a link opening the browser).
///
/// A banner click opens it on the one letter (the model's `single`), and the
/// letter's end hides it again. Hiding always leaves the single letter, so
/// the next show is the list and the list never shows behind a finished
/// letter, and gives the active state back if the system had made Doormat
/// the active app for the click, so focus returns to the app the owner was in.
@MainActor
final class PanelController: NSObject, NSWindowDelegate {
    static let size = NSSize(width: 520, height: 560)

    let panel: DoormatPanel
    private let host: PanelContentView
    private let model: CatchUpModel
    /// The router between the list, the board, search and writing.
    let router: PanelModel
    private let announcer: MailAnnouncer
    private let measure: Measure
    /// The status item's button, in screen coordinates; the panel opens under it.
    var anchor: () -> NSRect? = { nil }
    /// When focus loss last hid the panel: a click on the status item takes
    /// focus first and toggles second, and must not reopen what it just hid.
    private var hiddenByFocusLossAt: CFTimeInterval = -.infinity
    /// False only for bench runs on a Mac someone is using: the panel is
    /// then shown without becoming key, so measuring never takes their typing.
    var takesKeyFocus = true
    /// Called each time the panel is shown (after it is on screen).
    var onShow: (() -> Void)?

    init(model: CatchUpModel, announcer: MailAnnouncer, measure: Measure) {
        self.model = model
        self.announcer = announcer
        self.measure = measure
        router = PanelModel(list: model)
        panel = DoormatPanel(size: Self.size)
        host = PanelContentView(router: router, announcer: announcer)
        super.init()
        host.frame = NSRect(origin: .zero, size: Self.size)
        host.autoresizingMask = [.width, .height]
        panel.contentView = host
        panel.delegate = self
        panel.keyHandler = { [weak self] event in self?.handleKey(event) ?? false }
    }

    var isShown: Bool { panel.isVisible }

    /// The hotkey: show when hidden, hide when shown.
    func toggleFromHotKey(eventTime: CFTimeInterval) {
        if isShown { hide() } else { show(eventTime: eventTime) }
    }

    /// A click on the status item.
    func toggleFromStatusItem(eventTime: CFTimeInterval) {
        if isShown {
            hide()
        } else if CACurrentMediaTime() - hiddenByFocusLossAt > 0.3 {
            show(eventTime: eventTime)
        }
    }

    /// A letter banner was clicked. With the panel open on the list, the row
    /// is selected and opened there (the prototype); otherwise the panel
    /// opens on that letter alone, once its text has been read. Mail that has
    /// left the mat since opens the list, whose toast says where it went.
    func openFromNotification(_ id: Int64) {
        let listShowing = isShown && model.single == nil && router.view == .list
        let asked = CACurrentMediaTime()
        model.openFromNotification(id, listShowing: listShowing) { [weak self] how in
            guard let self else { return }
            if how != .inList, !self.isShown { self.show(eventTime: asked) }
        }
    }

    /// The summary banner was clicked: the list.
    func showList() {
        model.leaveSingle()
        if !isShown { show(eventTime: CACurrentMediaTime()) }
    }

    func show(eventTime: CFTimeInterval) {
        let entered = CACurrentMediaTime()
        let cpu = measure.enabled ? Measure.threadCPU() : 0
        let interval = Measure.signposter.beginInterval("show")
        // Hidden by the last hide that gave the active state back.
        if NSApp.isHidden { NSApp.unhideWithoutActivation() }
        position()
        if takesKeyFocus { panel.makeKeyAndOrderFront(nil) } else { panel.orderFrontRegardless() }
        Measure.signposter.endInterval("show", interval)
        onShow?()
        guard measure.enabled else { return }
        measure.attach(to: host)
        pendingShow = PendingShow(eventTime: eventTime)
        if panel.occlusionState.contains(.visible) { pendingShow?.visibleAt = CACurrentMediaTime() }
        measure.frame("show", since: eventTime, entered: entered, cpuAtEntry: cpu) { [weak self] sample in
            self?.pendingShow?.frame = sample
            self?.finishShowSample()
        }
    }

    /// A show being measured: the frame sample and the moment the window
    /// server reported the panel visible arrive separately.
    private struct PendingShow {
        let eventTime: CFTimeInterval
        var frame: Measure.Sample?
        var visibleAt: CFTimeInterval?
    }
    private var pendingShow: PendingShow?

    private func finishShowSample() {
        guard let pending = pendingShow, var sample = pending.frame, let visibleAt = pending.visibleAt else { return }
        pendingShow = nil
        sample.values.append(("visible", (visibleAt - pending.eventTime) * 1000))
        measure.sink(sample)
    }

    func windowDidChangeOcclusionState(_ notification: Notification) {
        guard pendingShow != nil, pendingShow?.visibleAt == nil, panel.occlusionState.contains(.visible) else { return }
        pendingShow?.visibleAt = CACurrentMediaTime()
        finishShowSample()
    }

    func hide() {
        guard isShown else {
            model.leaveSingle()
            return
        }
        panel.orderOut(nil)
        // After the window is off screen, so the list never shows behind it.
        model.leaveSingle()
        measure.detach()
        pendingShow = nil
        // The panel never activates the app, but the system may have, for
        // the banner click that opened it: give the active state back, so
        // the app the owner was in is in front again.
        if NSWorkspace.shared.frontmostApplication?.processIdentifier == ProcessInfo.processInfo.processIdentifier {
            NSApp.hide(nil)
        }
    }

    func windowDidResignKey(_ notification: Notification) {
        guard isShown else { return }
        hiddenByFocusLossAt = CACurrentMediaTime()
        hide()
    }

    private func handleKey(_ event: NSEvent) -> Bool {
        let focus = KeyRouter.focus(in: panel)
        guard let command = KeyRouter.command(for: event, focus: focus) else { return false }
        let entered = CACurrentMediaTime()
        let cpu = measure.enabled ? Measure.threadCPU() : 0
        let interval = Measure.signposter.beginInterval("key")
        if !router.handle(command), command == .escape {
            // Esc in an empty search field over the list leaves the field
            // (the prototype's blur); anywhere else it hides the panel.
            if focus == .search, router.view == .list { panel.makeFirstResponder(nil) } else { hide() }
        }
        Measure.signposter.endInterval("key", interval)
        measure.frame("key-\(command)", since: event.timestamp, entered: entered, cpuAtEntry: cpu)
        return true
    }

    /// Under the status item when it is on a screen, else at the top centre
    /// of the screen with the menu bar.
    private func position() {
        let size = panel.frame.size
        let anchorRect = anchor()
        let screen = anchorRect.flatMap { a in NSScreen.screens.first { $0.frame.intersects(a) } } ?? NSScreen.main
        guard let visible = screen?.visibleFrame else { return }
        let midX = anchorRect?.midX ?? visible.midX
        let x = min(max(midX - size.width / 2, visible.minX + 8), visible.maxX - size.width - 8)
        let origin = NSPoint(x: x.rounded(), y: visible.maxY - size.height - 6)
        if panel.frame.origin != origin { panel.setFrameOrigin(origin) }
    }
}
