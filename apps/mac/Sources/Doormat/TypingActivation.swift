import AppKit
import DoormatKit

/// The one place Doormat makes itself the active app: for text input in the
/// panel's fields (the search field, the composer) and for file panels it
/// opens. The rule is `TypingGate`'s: never because a field took the focus
/// (showing the board focuses the search field, a reply focuses its text),
/// only when the owner starts typing in a field, clicks into one, or opens
/// a file panel. The key press that starts it waits until the activation
/// has landed, so it reaches the input method.
///
/// The active state goes back when the panel hides (`PanelController.hide`
/// hides the app when it is frontmost), not when a field loses focus: giving
/// it away would make another app's window key, and the panel hides when it
/// stops being key.
@MainActor
final class TypingActivation {
    private weak var panel: NSWindow?
    private var gate: TypingGate<NSEvent>!
    private var observer: NSObjectProtocol?
    private var timeoutSerial = 0
    private let app: App

    /// Whether Doormat is the active app, and making it so: the system's,
    /// except in the window tests, which must never activate the test
    /// process (nor take the owner's keys).
    struct App {
        var isFrontmost: @MainActor () -> Bool
        var activate: @MainActor () -> Void
        static let system = App(isFrontmost: { TypingActivation.isFrontmost }, activate: { NSApp.activate() })
    }

    init(panel: NSWindow, app: App = .system) {
        self.panel = panel
        self.app = app
        gate = TypingGate(activate: { [weak self] in self?.activate() },
                          replay: { [weak self] events in self?.replay(events) })
        observer = NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.didActivateApplicationNotification, object: nil, queue: .main
        ) { [weak self] note in
            let app = note.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication
            let mine = app?.processIdentifier == ProcessInfo.processInfo.processIdentifier
            MainActor.assumeIsolated { if mine { self?.gate.activationEnded() } }
        }
    }

    /// Doormat is the active app (not only the key window's owner: AppKit's
    /// `isActive` already reads true while the panel borrows key focus).
    static var isFrontmost: Bool {
        NSWorkspace.shared.frontmostApplication?.processIdentifier == ProcessInfo.processInfo.processIdentifier
    }

    /// A key event in the panel (down, up or a modifier change). True when
    /// it is held: the panel must not handle it now (it comes back through
    /// `sendEvent` once the activation has landed). `typing`: a key-down no
    /// command took, going to a text field.
    func hold(_ event: NSEvent, typing: Bool) -> Bool {
        gate.key(event, typing: typing, frontmost: app.isFrontmost()) == .hold
    }

    /// A click into a text field of the panel, or a file panel about to
    /// open from it.
    func startUsingField() {
        gate.startUsingField(frontmost: app.isFrontmost())
    }

    /// The panel hid.
    func reset() {
        gate.reset()
    }

    private func activate() {
        app.activate()
        // Never hold the owner's keys for long if the system does not say.
        timeoutSerial += 1
        let serial = timeoutSerial
        DispatchQueue.main.asyncAfter(deadline: .now() + TypingGate<NSEvent>.timeout) { [weak self] in
            MainActor.assumeIsolated {
                guard let self, self.timeoutSerial == serial else { return }
                self.gate.activationEnded(landed: self.app.isFrontmost())
            }
        }
    }

    private func replay(_ events: [NSEvent]) {
        guard let panel, panel.isVisible else { return }
        for event in events { panel.sendEvent(event) }
    }
}
