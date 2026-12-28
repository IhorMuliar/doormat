import AppKit
import DoormatKit

/// The menu-bar item: the glyph and "3 + 2 junk", a click toggles the panel,
/// a right-click or ⌃-click opens a small menu (check now, open at login,
/// quit). A sync problem adds a warning symbol after the glyph and says what
/// it is in the tooltip, so it is visible without opening the panel.
///
/// "Open at Login" shows the login item's live state, read each time the
/// menu opens (the owner can change it in System Settings too); while macOS
/// waits for approval it says so and opens Login Items instead.
@MainActor
final class StatusItemController: NSObject, NSMenuDelegate {
    private let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
    private let menu = NSMenu()

    private let loginItem: any LoginItem
    private let loginMenuItem = NSMenuItem(title: "Open at Login", action: #selector(toggleLogin), keyEquivalent: "")

    var onClick: ((_ eventTime: CFTimeInterval) -> Void)?
    var onCheckNow: (() -> Void)?

    init(loginItem: any LoginItem) {
        self.loginItem = loginItem
        super.init()
        if let button = item.button {
            button.image = MenuBarGlyph.image(letter: false, warning: false)
            button.imagePosition = .imageLeading
            button.setAccessibilityLabel(Self.spoken(title: "", problem: nil))
            button.target = self
            button.action = #selector(clicked(_:))
            button.sendAction(on: [.leftMouseDown, .rightMouseDown])
        }
        let check = NSMenuItem(title: "Check for Mail Now", action: #selector(checkNow), keyEquivalent: "")
        check.target = self
        menu.addItem(check)
        loginMenuItem.target = self
        menu.addItem(loginMenuItem)
        menu.addItem(.separator())
        menu.delegate = self
        menu.addItem(NSMenuItem(title: "Quit Doormat", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q"))
    }

    /// The button's frame on screen, to open the panel under it.
    var buttonFrame: NSRect? {
        guard let button = item.button, let window = button.window else { return nil }
        return window.convertToScreen(button.convert(button.bounds, to: nil))
    }

    func update(counts: Counts?, problem: String?) {
        guard let button = item.button else { return }
        let title = Self.title(for: counts)
        let image = MenuBarGlyph.image(letter: Self.hasMail(counts), warning: problem != nil)
        guard button.title != title || button.image !== image || button.toolTip != problem else { return }
        if button.title != title { button.title = title }
        if button.image !== image { button.image = image }
        button.toolTip = problem
        button.setAccessibilityLabel(Self.spoken(title: title, problem: problem))
    }

    /// Whether the glyph's letter is out. Junk alone leaves it in: junk has
    /// its own number, and would otherwise keep the letter out for good.
    static func hasMail(_ counts: Counts?) -> Bool { (counts?.inbox ?? 0) > 0 }

    /// "3 + 2 junk": junk is named, never only counted.
    static func title(for counts: Counts?) -> String {
        guard let counts else { return "" }
        return counts.junkUnseen > 0 ? "\(counts.inbox) + \(counts.junkUnseen) junk" : "\(counts.inbox)"
    }

    /// The glyph has no name of its own, so VoiceOver is told what it is.
    static func spoken(title: String, problem: String?) -> String {
        let mail = title.isEmpty ? "Mail" : "Mail \(title)"
        return problem.map { "\(mail), \($0)" } ?? mail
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

    func menuNeedsUpdate(_ menu: NSMenu) {
        switch loginItem.state {
        case .on:
            loginMenuItem.title = "Open at Login"
            loginMenuItem.state = .on
        case .off:
            loginMenuItem.title = "Open at Login"
            loginMenuItem.state = .off
        case .needsApproval:
            loginMenuItem.title = "Open at Login: Allow in System Settings…"
            loginMenuItem.state = .mixed
        }
    }

    @objc private func toggleLogin() {
        switch loginItem.state {
        case .needsApproval:
            loginItem.openSettings()
        case .on, .off:
            do {
                try loginItem.setEnabled(loginItem.state != .on)
            } catch {
                NSApp.activate()
                let alert = NSAlert()
                alert.messageText = "Open at Login could not be changed"
                alert.informativeText = error.localizedDescription
                alert.runModal()
            }
        }
    }
}
