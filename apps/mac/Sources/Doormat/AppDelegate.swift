import AppKit
import Carbon.HIToolbox
import DoormatKit
import QuartzCore

/// Builds the app at launch: the core, the list model, the panel (once, kept
/// for the life of the process), the status item and the hotkey.
///
/// The app is an agent (`LSUIElement`): no Dock icon, no menu bar of its
/// own. During launch the activation policy is `.prohibited` and becomes
/// `.accessory` when launching is done, so starting Doormat never takes the
/// active state from the app in front.
@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    private let options = LaunchOptions()
    private var core: (any MailCore)?
    private var model: CatchUpModel?
    private var panel: PanelController?
    private var status: StatusItemController?
    private var hotKey: HotKey?
    private var bench: Bench?
    private var reportedReady = false

    func applicationWillFinishLaunching(_ notification: Notification) {
        LaunchMarks.mark("willFinish")
        NSApp.setActivationPolicy(.prohibited)
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        LaunchMarks.mark("didFinish")
        NSApp.setActivationPolicy(.accessory)
        NSApp.mainMenu = Self.mainMenu()

        // Order matters for launch time: the status item first (it is what
        // the owner sees), then the core starts reading the list on its
        // worker while the main thread builds the panel's view tree.
        let measure = Measure(enabled: options.measure)
        let core = options.makeCore()
        let model = CatchUpModel(core: core)
        let status = StatusItemController()
        LaunchMarks.mark("statusItem")
        // The menu-bar title follows the list 30 ms later, coalesced: setting
        // it is a round trip to the menu bar's server, which does not belong
        // on the path from a key press to the panel's next frame.
        var statusQueued = false
        let refreshStatus = { [weak model, weak status] in
            guard !statusQueued else { return }
            statusQueued = true
            DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(30)) {
                MainActor.assumeIsolated {
                    statusQueued = false
                    guard let model else { return }
                    status?.update(counts: model.loadProblem == nil && model.hasLoaded ? model.counts : nil,
                                   problem: model.syncProblem ?? model.loadProblem)
                }
            }
        }
        model.onStatusChange = { _, _ in refreshStatus() }
        model.onReloaded = { [weak self] in
            refreshStatus()
            self?.reportReadyOnce()
        }
        model.start()
        LaunchMarks.mark("started")

        let panel = PanelController(model: model, measure: measure)
        LaunchMarks.mark("panel")
        let hotKey = HotKey { [weak panel] time in panel?.toggleFromHotKey(eventTime: time) }
        status.onClick = { [weak panel] time in panel?.toggleFromStatusItem(eventTime: time) }
        status.onCheckNow = { core.syncNow() }
        panel.anchor = { [weak status] in status?.buttonFrame }
        // A bench registers a combination nobody types (⌃⌥⇧⌘F19), so a
        // measurement run never swallows the owner's own ⌃⌥M.
        let combo = options.bench == nil
            ? HotKey.Combo.from(.standard)
            : HotKey.Combo(keyCode: UInt32(kVK_F19), carbonModifiers: UInt32(cmdKey | controlKey | optionKey | shiftKey))
        if !hotKey.register(combo) {
            FileHandle.standardError.write(Data("doormat: the hotkey is taken by another app; change HotKeyCode/HotKeyModifiers\n".utf8))
        }

        self.core = core
        self.model = model
        self.panel = panel
        self.status = status
        self.hotKey = hotKey

        if let mode = options.bench {
            let bench = Bench(mode: mode, model: model, panel: panel, hotKey: hotKey, measure: measure)
            self.bench = bench
            Task { await bench.run() }
        }
    }

    func applicationWillTerminate(_ notification: Notification) {
        core?.stop()
    }

    /// Prints the launch time once the first list is on the panel.
    private func reportReadyOnce() {
        guard !reportedReady, options.measure else { return }
        reportedReady = true
        guard let start = ProcessStats.startDate() else { return }
        let ms = Date().timeIntervalSince(start) * 1000
        let marks = LaunchMarks.marks.map { "\($0.0)=\(String(format: "%.1f", $0.1.timeIntervalSince(start) * 1000))" }
        FileHandle.standardError.write(Data("measure launch \(marks.joined(separator: " ")) ready=\(String(format: "%.1f", ms))ms\n".utf8))
        bench?.launchReadyMs = ms
    }

    /// Never shown (the app is an agent), but key equivalents are looked up
    /// here: ⌘C and ⌘A in a letter, ⌘Q.
    private static func mainMenu() -> NSMenu {
        let main = NSMenu()
        let appItem = NSMenuItem()
        let appMenu = NSMenu(title: "Doormat")
        appMenu.addItem(NSMenuItem(title: "Quit Doormat", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q"))
        appItem.submenu = appMenu
        main.addItem(appItem)
        let editItem = NSMenuItem()
        let editMenu = NSMenu(title: "Edit")
        editMenu.addItem(NSMenuItem(title: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c"))
        editMenu.addItem(NSMenuItem(title: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a"))
        editItem.submenu = editMenu
        main.addItem(editItem)
        return main
    }
}
