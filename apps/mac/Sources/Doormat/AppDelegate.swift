import AppKit
import Carbon.HIToolbox
import DoormatKit
import QuartzCore

/// Builds the app at launch: the core, the list model, the announcer and its
/// notification centre, the panel (once, kept for the life of the process),
/// the status item, the login item and the hotkey.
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
    private var announcer: MailAnnouncer?
    /// Made before launching finishes, so a banner click that launched the
    /// app reaches it (the centre holds it until the announcer listens).
    private var center: (any BannerCenter)?
    private var panel: PanelController?
    private var status: StatusItemController?
    private var hotKey: HotKey?
    private var bench: Bench?
    private var health: HealthLog?
    private var reportedReady = false
    private var wakeObserver: (any NSObjectProtocol)?

    func applicationWillFinishLaunching(_ notification: Notification) {
        LaunchMarks.mark("willFinish")
        NSApp.setActivationPolicy(.prohibited)
        Self.turnOffAutoFillHeuristics()
        // Before the core starts, so its first failure is kept too.
        if let logs = options.logs { HealthLog.keepErrors(in: URL(fileURLWithPath: logs)) }
        center = options.systemIntegration
            ? SystemBannerCenter()
            : InMemoryBannerCenter(permission: options.fakePermission, answer: .allowed)
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        LaunchMarks.mark("didFinish")
        NSApp.setActivationPolicy(.accessory)

        // Order matters for launch time: the status item first (it is what
        // the owner sees), then the core starts reading the list on its
        // worker while the main thread builds the panel's view tree.
        let measure = Measure(enabled: options.measure)
        let core = options.makeCore()
        let model = CatchUpModel(core: core, copyText: Pasteboard.copyCode)
        let center = self.center ?? InMemoryBannerCenter()
        let announcer = MailAnnouncer(model: model, center: center)
        let loginItem: any LoginItem = options.systemIntegration ? SystemLoginItem() : InMemoryLoginItem()
        let status = StatusItemController(loginItem: loginItem)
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
                                   problem: model.listProblem ?? model.syncProblem ?? model.loadProblem)
                }
            }
        }
        model.onStatusChange = { _, _ in refreshStatus() }
        let measuring = options.measure
        model.onReloaded = { [weak self, weak model] in
            refreshStatus()
            self?.reportReadyOnce()
            if measuring, let model { Self.logReload(model) }
        }
        if measuring { announcer.onMeasure = { FileHandle.standardError.write(Data(($0 + "\n").utf8)) } }
        model.start()
        LaunchMarks.mark("started")

        let panel = PanelController(model: model, announcer: announcer, measure: measure)
        LaunchMarks.mark("panel")
        announcer.onOpenLetter = { [weak panel] id in panel?.openFromNotification(id) }
        announcer.onOpenList = { [weak panel] in panel?.showList() }
        model.onSingleFinished = { [weak panel] in panel?.hide() }
        // After the wiring above: a banner click that launched the app waits
        // in the centre and is handed over as soon as the announcer listens.
        announcer.start()
        let hotKey = HotKey { [weak panel] time in panel?.toggleFromHotKey(eventTime: time) }
        status.onClick = { [weak panel] time in panel?.toggleFromStatusItem(eventTime: time) }
        status.onCheckNow = { [weak model] in model?.checkNow() }
        // Every show asks for a pass (which also reconnects the push
        // streams), so the list is fresh and an account just added in the
        // terminal shows at once.
        panel.onShow = { [weak self, weak model, weak announcer] in
            self?.health?.panelShows += 1
            model?.checkNow()
            announcer?.refreshPermission()
        }
        // A wake on the same network may bring no network-change event, so
        // the core's push streams could stay dead until the next timed pass.
        wakeObserver = NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.didWakeNotification, object: nil, queue: .main
        ) { [weak model] _ in
            MainActor.assumeIsolated { model?.checkNow() }
        }
        panel.anchor = { [weak status] in status?.buttonFrame }
        // A bench or a test build registers a combination nobody types
        // (⌃⌥⇧⌘F19), so a test run never swallows the owner's own ⌃⌥M.
        let combo = options.systemIntegration
            ? HotKey.Combo.from(.standard)
            : HotKey.Combo(keyCode: UInt32(kVK_F19), carbonModifiers: UInt32(cmdKey | controlKey | optionKey | shiftKey))
        if !hotKey.register(combo) {
            FileHandle.standardError.write(Data("doormat: the hotkey is taken by another app; change HotKeyCode/HotKeyModifiers\n".utf8))
        }

        if options.systemIntegration { loginItem.setUpOnFirstLaunch() }

        self.core = core
        self.model = model
        self.announcer = announcer
        self.panel = panel
        self.status = status
        self.hotKey = hotKey
        prepareAfterLaunch()

        if let mode = options.bench {
            let bench = Bench(mode: mode, model: model, panel: panel, hotKey: hotKey, measure: measure,
                              center: center as? InMemoryBannerCenter, announcer: announcer,
                              syncNow: { core.syncNow() })
            self.bench = bench
            Task { await bench.run() }
        }
    }

    /// Quitting never loses an action already shown as done, nor the draft
    /// on screen, and never hangs: the draft is written to the core, and
    /// queued core calls (that write among them) get up to 1.5 s to finish,
    /// stopping the sync loop another 1.5 s (on its own thread); after that
    /// the app exits anyway (a stuck Keychain prompt or a store still
    /// opening).
    func applicationWillTerminate(_ notification: Notification) {
        health?.quit()
        panel?.router.compose.saveForQuit()
        _ = model?.finishPendingWork(timeout: .milliseconds(1500))
        guard let core else { return }
        let stopped = DispatchSemaphore(value: 0)
        DispatchQueue.global(qos: .userInitiated).async {
            core.stop()
            stopped.signal()
        }
        _ = stopped.wait(timeout: .now() + 1.5)
    }

    /// A second after launching (the first list is on the panel by then and
    /// the main thread idle), once: the hidden main menu, and what the panel
    /// would otherwise make on first use. Setting the main menu makes AppKit
    /// add its text-input items to the Edit menu, which loads the Writing
    /// Tools framework: some 15 ms that were part of launch. The menu is
    /// only for ⌘C, ⌘A and ⌘Q, which nobody presses within that second.
    private func prepareAfterLaunch() {
        DispatchQueue.main.asyncAfter(deadline: .now() + 1) { [weak self] in
            MainActor.assumeIsolated {
                NSApp.mainMenu = Self.mainMenu()
                self?.panel?.prepareForFirstUse()
                self?.startHealthLog()
            }
        }
    }

    /// After launch, so it costs the launch nothing and the first line shows
    /// the app ready to use.
    private func startHealthLog() {
        guard let logs = options.logs else { return }
        let health = HealthLog(folder: logs, database: options.database)
        health.listRows = { [weak model] in model?.rows.count ?? 0 }
        health.start(every: options.healthInterval)
        self.health = health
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

    /// One line per list read (measuring only): counts and the sync caption
    /// with any address replaced, so a run on a copy of real mail logs no
    /// mail data.
    private static func logReload(_ model: CatchUpModel) {
        let problem = (model.listProblem ?? model.syncProblem ?? model.loadProblem).map(redact) ?? "none"
        let line = "measure reload rows=\(model.rows.count) inbox=\(model.counts.inbox) junk=\(model.counts.junkUnseen) problem=\(problem)\n"
        FileHandle.standardError.write(Data(line.utf8))
    }

    static func redact(_ text: String) -> String {
        text.split(separator: " ", omittingEmptySubsequences: false)
            .map { $0.contains("@") ? "<address>" : String($0) }
            .joined(separator: " ")
    }

    /// AppKit's AutoFill heuristic runs on every text field or text view
    /// that takes the focus: it walks the window's key-view loop (through
    /// every SwiftUI hosting view) looking for a login form, and while the
    /// system holds a one-time code delivered by Messages or Mail it also
    /// builds a suggestion window. In the panel that cost 1-5 ms each time
    /// the search field or a composer field took the focus (Tab to the
    /// board, w, R). None of the panel's fields is a login form or a code
    /// field, so the heuristic is turned off for this process, in the
    /// in-memory registration domain (nothing is written to the owner's
    /// preferences; a value they set themselves still wins). AppKit reads
    /// the `NSAutoFillHeuristicsEnabled` default (checked on macOS 26: with
    /// it off the heuristic returns before looking at anything).
    private static func turnOffAutoFillHeuristics() {
        UserDefaults.standard.register(defaults: ["NSAutoFillHeuristicsEnabled": false])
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
