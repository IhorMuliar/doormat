import AppKit
import DoormatKit
import Quartz
import QuartzCore
import SwiftUI

/// Shows and hides the panel and routes its keys to the list.
///
/// Showing is only positioning and ordering front: the panel, its SwiftUI
/// tree and the list are built at launch and kept, and the list is kept
/// current while hidden, so nothing is loaded at show time. Every show and
/// hide is told to the part on screen (`PanelContentView.panelShown`). It
/// hides on Esc, on the hotkey or status item again, and whenever it stops
/// being the key window for a window that is not its own (a click into
/// another app, a link opening the browser; not a sheet, a file panel or
/// Quick Look it opened, see `KeyLoss`).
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
    /// Makes the app active when the owner starts typing in a field.
    private let typing: TypingActivation

    /// `app`: whether Doormat is active and making it so, for typing in the
    /// panel's fields (the window tests pass a stand-in).
    init(model: CatchUpModel, announcer: MailAnnouncer, measure: Measure, app: TypingActivation.App = .system) {
        self.model = model
        self.announcer = announcer
        self.measure = measure
        router = PanelModel(list: model)
        panel = DoormatPanel(size: Self.size)
        host = PanelContentView(router: router, announcer: announcer)
        typing = TypingActivation(panel: panel, app: app)
        super.init()
        assert(KeyRouter.codesMatchCarbon, "KeyPress.Code must hold Carbon's virtual key codes")
        host.frame = NSRect(origin: .zero, size: Self.size)
        host.autoresizingMask = [.width, .height]
        panel.contentView = host
        panel.delegate = self
        panel.typing = typing
        panel.keyHandler = { [weak self] event in self?.handleKey(event) ?? false }
        panel.mouseDownHandler = { [weak self] event in self?.clicked(event) }
        NotificationCenter.default.addObserver(self, selector: #selector(sheetEnded(_:)),
                                               name: NSWindow.didEndSheetNotification, object: panel)
    }

    var isShown: Bool { panel.isVisible }

    /// After launch, on idle: views made on first use otherwise.
    func prepareForFirstUse() {
        host.prepareForFirstUse()
    }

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
        let asked = CACurrentMediaTime()
        router.openFromNotification(id) { [weak self] how in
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
        panelOrderedIn()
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

    /// The panel has just been ordered in: the part on screen is told, and
    /// the keys go where the model says (AppKit, ordering in a window with
    /// no first responder, has just picked one of its own). The window
    /// tests call this after AppKit's ordering-in step, offscreen.
    func panelOrderedIn() {
        host.panelShown()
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
        typing.reset()
        guard isShown else {
            host.panelHidden()
            return
        }
        panel.orderOut(nil)
        // After the window is off screen, so the list never shows behind it.
        host.panelHidden()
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
        // Decided once AppKit has settled which window is key: a sheet is
        // attached, and key, by then.
        DispatchQueue.main.async { [weak self] in self?.keyWentElsewhere() }
    }

    /// The panel is shown but not key: it hides unless the key window is
    /// one of its own (a sheet, a file panel, Quick Look).
    private func keyWentElsewhere() {
        guard isShown, !panel.isKeyWindow, keyLoss.hidesPanel else { return }
        hiddenByFocusLossAt = CACurrentMediaTime()
        hide()
    }

    /// Where the key went when the panel lost it.
    private var keyLoss: KeyLoss {
        let key = NSApp.keyWindow
        let sheet = panel.attachedSheet != nil || (key.map { $0.sheetParent === panel } ?? false)
        let filePanel = NSApp.modalWindow is NSSavePanel || key is NSSavePanel
        let quickLook = QLPreviewPanel.sharedPreviewPanelExists() && QLPreviewPanel.shared().isVisible
        return KeyLoss(sheetOnPanel: sheet, filePanel: filePanel, quickLook: quickLook)
    }

    /// A sheet on the panel ended: the panel is key again, or, if the owner
    /// went to another app meanwhile, it hides now.
    @objc private func sheetEnded(_ notification: Notification) {
        DispatchQueue.main.async { [weak self] in self?.keyWentElsewhere() }
    }

    /// A click into one of the panel's text fields starts typing there; one
    /// anywhere but the search field takes the keys from it, so they act on
    /// the mail clicked.
    private func clicked(_ event: NSEvent) {
        guard let content = panel.contentView else { return }
        var view = content.superview?.hitTest(event.locationInWindow)
        while let v = view, v !== content {
            if let text = v as? NSTextView, text.isEditable { return typing.startUsingField() }
            if let field = v as? NSTextField, field.isEditable { return typing.startUsingField() }
            view = v.superview
        }
        router.leaveSearchField()
    }

    private func handleKey(_ event: NSEvent) -> Bool {
        let focus = KeyRouter.focus(in: panel)
        let isDown = event.type == .keyDown
        let command = isDown ? KeyRouter.command(for: event, focus: focus, composing: KeyRouter.composing(in: panel)) : nil
        let mods = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
        let typed = isDown && command == nil && focus != .none && !mods.contains(.command) && !mods.contains(.control)
        if typing.hold(event, typing: typed) { return true }
        guard isDown, let command else { return false }
        let entered = CACurrentMediaTime()
        let cpu = measure.enabled ? Measure.threadCPU() : 0
        let interval = Measure.signposter.beginInterval("key")
        if command == .escape, focus == .search, router.view == .list {
            // Esc in the search field over the list leaves the field (the
            // prototype's blur); nothing else happens.
            router.leaveSearchField()
            panel.makeFirstResponder(nil)
        } else if !router.handle(command), command == .escape {
            hide()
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
