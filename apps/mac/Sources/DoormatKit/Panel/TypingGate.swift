import Foundation

/// When Doormat makes itself the active app, so text input works with every
/// input method: the one rule for the search field and the composer alike.
///
/// The panel never activates the app to show itself: it borrows key focus
/// while the app it was called over stays frontmost. In that state AppKit
/// gives the panel no text input context, so plain layouts still type (the
/// key event arrives translated) but input methods, dead keys and the
/// accent menu have no client and fail (the mac-window decision; Ghostty
/// #14213). So the app is activated, and only then, when the owner starts
/// using a text field: the first key press that would be typed into one, or
/// a click into one, or a file panel opened from the panel. A field merely
/// taking the focus (the board focuses the search field, a reply focuses
/// its text) activates nothing.
///
/// Activation is asynchronous, and the key press that starts it must reach
/// the input method, which only exists once the app is active. So that key
/// press, and every key event after it until the activation has landed (or
/// `timeout` passed), is held and then handed back in order (`replay`).
/// Keys that are commands (Esc, the arrows) never activate, but while a
/// hold is on they wait in line too, so nothing overtakes what was typed.
/// Replayed keys go straight through. If the activation never lands (the
/// wait timed out), typing goes on without it until the panel hides: keys
/// are never held twice for an activation the system does not give.
@MainActor
public final class TypingGate<Event> {
    /// How long a hold waits for the activation before the held keys go
    /// through anyway.
    public static var timeout: TimeInterval { 0.3 }

    public enum Decision: Equatable { case deliver, hold }

    /// Asks the system to make Doormat the active app.
    private let activate: () -> Void
    /// Delivers held events again, oldest first.
    private let replay: ([Event]) -> Void
    private var held: [Event] = []
    /// Handing held keys back: they are delivered, not held again.
    private var replaying = false
    /// An activation timed out: not asked again until the panel hides.
    private var gaveUp = false

    /// An activation was asked for and has not landed yet.
    public private(set) var activating = false

    public init(activate: @escaping () -> Void, replay: @escaping ([Event]) -> Void) {
        self.activate = activate
        self.replay = replay
    }

    /// A key event for the panel. `typing`: it would be typed into a text
    /// field (no command took it, no ⌘ or ⌃ is held). `frontmost`: Doormat
    /// is the active app already.
    public func key(_ event: Event, typing: Bool, frontmost: Bool) -> Decision {
        if replaying { return .deliver }
        if activating {
            held.append(event)
            return .hold
        }
        guard typing, !frontmost, !gaveUp else { return .deliver }
        activating = true
        held = [event]
        activate()
        return .hold
    }

    /// A click into a text field, or a file panel about to open: activate
    /// now (nothing to hold; the owner's next key comes later).
    public func startUsingField(frontmost: Bool) {
        guard !frontmost, !activating else { return }
        activate()
    }

    /// The activation landed (`landed`), or the wait timed out: the held
    /// keys go on, in order.
    public func activationEnded(landed: Bool = true) {
        guard activating else { return }
        activating = false
        if !landed { gaveUp = true }
        let events = held
        held = []
        guard !events.isEmpty else { return }
        replaying = true
        replay(events)
        replaying = false
    }

    /// The panel hid: held keys have nowhere to go, and the next show may
    /// try again.
    public func reset() {
        activating = false
        gaveUp = false
        held = []
    }
}

/// Whether the panel hides when it stops being the key window.
///
/// It hides when the owner went elsewhere (a click into another app, a
/// link opening the browser), but not for a window of its own: a sheet on
/// the panel (attaching a file), an open or save panel it opened, or the
/// Quick Look panel showing one of its files. When that window goes, the
/// panel is key again or, if the owner went elsewhere meanwhile, hides.
public struct KeyLoss: Equatable, Sendable {
    /// A sheet is attached to the panel, or the new key window is one.
    public var sheetOnPanel: Bool
    /// An open or save panel is up (modal, or the key window).
    public var filePanel: Bool
    /// The Quick Look panel is up.
    public var quickLook: Bool

    public init(sheetOnPanel: Bool = false, filePanel: Bool = false, quickLook: Bool = false) {
        self.sheetOnPanel = sheetOnPanel
        self.filePanel = filePanel
        self.quickLook = quickLook
    }

    /// Focus went to a window of the panel's own.
    public var toOwnWindow: Bool { sheetOnPanel || filePanel || quickLook }

    /// The panel hides.
    public var hidesPanel: Bool { !toOwnWindow }
}
