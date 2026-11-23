import AppKit
import DoormatKit

/// The menu-bar item: "Mail 3 + 2 junk", a click toggles the panel, a
/// right-click or ⌃-click opens a small menu (check now, quit). A sync
/// problem adds a warning symbol and says what it is in the tooltip, so it is
/// visible without opening the panel.
@MainActor
final class StatusItemController: NSObject {
    private let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
    private let menu = NSMenu()
    private let warning = NSImage(systemSymbolName: "exclamationmark.triangle", accessibilityDescription: "Sync problem")

    var onClick: ((_ eventTime: CFTimeInterval) -> Void)?
    var onCheckNow: (() -> Void)?

    override init() {
        super.init()
        if let button = item.button {
            button.title = "Mail"
            button.imagePosition = .imageLeading
            button.target = self
            button.action = #selector(clicked(_:))
            button.sendAction(on: [.leftMouseDown, .rightMouseDown])
        }
        let check = NSMenuItem(title: "Check for Mail Now", action: #selector(checkNow), keyEquivalent: "")
        check.target = self
        menu.addItem(check)
        menu.addItem(.separator())
        menu.addItem(NSMenuItem(title: "Quit Doormat", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q"))
    }

    /// The button's frame on screen, to open the panel under it.
    var buttonFrame: NSRect? {
        guard let button = item.button, let window = button.window else { return nil }
        return window.convertToScreen(button.convert(button.bounds, to: nil))
    }

    func update(counts: Counts?, problem: String?) {
        guard let button = item.button else { return }
        var title = "Mail"
        if let counts {
            title += " \(counts.inbox)"
            if counts.junkUnseen > 0 { title += " + \(counts.junkUnseen) junk" }
        }
        if button.title != title { button.title = title }
        let image = problem == nil ? nil : warning
        if button.image !== image { button.image = image }
        if button.toolTip != problem { button.toolTip = problem }
    }

    @objc private func clicked(_ sender: NSStatusBarButton) {
        let event = NSApp.currentEvent
        if event?.type == .rightMouseDown || event?.modifierFlags.contains(.control) == true {
            menu.popUp(positioning: nil, at: NSPoint(x: 0, y: sender.bounds.height + 4), in: sender)
        } else {
            onClick?(event?.timestamp ?? CACurrentMediaTime())
        }
    }

    @objc private func checkNow() { onCheckNow?() }
}
