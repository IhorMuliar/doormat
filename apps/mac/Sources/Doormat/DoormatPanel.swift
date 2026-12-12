import AppKit

/// The one window: a non-activating panel that takes key focus for typing
/// while the app it was called over stays the active app.
///
/// The recipe, and why each part is there:
/// - `NSPanel` with `.nonactivatingPanel` in the style mask **at init**. Only
///   then does AppKit tag the window server's window with "prevents
///   activation"; setting the bit later updates AppKit but not the server's
///   tag, and the panel then looks key but receives no keys.
/// - `canBecomeKey` true and `makeKeyAndOrderFront` without `NSApp.activate`:
///   the panel becomes the key window and borrows key focus ("key focus
///   theft") while the front app keeps the menu bar and its active state;
///   ordering out gives focus straight back, with no app switch either way.
/// - `.titled` + `.fullSizeContentView` with the title bar hidden: the system
///   draws the window's rounded corners, border and shadow, so nothing custom
///   is needed for a native look in light and dark.
/// - `level = .statusBar`, all spaces, full-screen auxiliary, transient:
///   it appears over full-screen apps and on the current space, never in
///   Mission Control or the window cycle.
/// - `animationBehavior = .none`: showing is ordering front, with no fade.
/// - Created once at launch and only ordered in and out (`defer: false`, so
///   its window-server window and backing exist before the first show).
///
/// Key events (down, up, modifier changes) are offered to `keyHandler`
/// before the responder chain sees them, so list keys work wherever focus
/// is (even after a click into a letter's text), while ⌘-shortcuts fall
/// through to the menu (⌘C, ⌘A); a key the app is waiting to activate for
/// is held there too (`TypingActivation`). A click is offered to
/// `mouseDownHandler` first, which only looks.
final class DoormatPanel: NSPanel {
    /// Returns true when it handled (or held) the key event.
    var keyHandler: ((NSEvent) -> Bool)?
    /// Sees every left click before it is handled.
    var mouseDownHandler: ((NSEvent) -> Void)?
    /// Makes the app active for text input and file panels.
    var typing: TypingActivation?

    init(size: NSSize) {
        super.init(
            contentRect: NSRect(origin: .zero, size: size),
            styleMask: [.nonactivatingPanel, .titled, .fullSizeContentView],
            backing: .buffered, defer: false)
        isFloatingPanel = true
        level = .statusBar
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient, .ignoresCycle]
        hidesOnDeactivate = false
        becomesKeyOnlyIfNeeded = false
        isReleasedWhenClosed = false
        isMovable = false
        animationBehavior = .none
        titleVisibility = .hidden
        titlebarAppearsTransparent = true
        // The content draws the material (`Theme.material`); the system still
        // draws the rounded corners and the shadow.
        isOpaque = false
        backgroundColor = .clear
        for button in [NSWindow.ButtonType.closeButton, .miniaturizeButton, .zoomButton] {
            standardWindowButton(button)?.isHidden = true
        }
    }

    override var canBecomeKey: Bool { true }
    override var canBecomeMain: Bool { false }

    override func sendEvent(_ event: NSEvent) {
        switch event.type {
        case .keyDown, .keyUp, .flagsChanged:
            if keyHandler?(event) == true { return }
        case .leftMouseDown:
            mouseDownHandler?(event)
        default:
            break
        }
        super.sendEvent(event)
    }

    /// Esc reaches the key handler first; this only stops AppKit's own
    /// cancel handling from closing the panel behind the controller's back.
    override func cancelOperation(_ sender: Any?) {}
}
