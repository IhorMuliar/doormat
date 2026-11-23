import AppKit
import Carbon.HIToolbox
import DoormatKit
import QuartzCore

/// Scripted measurements, run inside the app on the fake core and printed to
/// stderr as `bench ...` lines (`measure.sh` runs them):
///
/// - `launch`: process start to the first list applied, then quit.
/// - `memory`: memory idle after launch, with the panel shown, with a letter
///   open and hidden again; then it stays idle so the script can sample CPU
///   and wakeups from outside, and is quit by the script.
/// - `speed` (400 rows unless DOORMAT_FAKE_ROWS says otherwise): hotkey to
///   the panel's first frame, ⌫ / Z / j-k / Enter to the frame showing the
///   change; then quit.
/// - `show-key`: one short burst of 20 shows in which the panel really takes
///   key focus, the focus checks, and the ⌘C copy path through the menu.
/// - `flow`: the real core against a test server, step by step with a
///   script (`DOORMAT_FLOW_DIR`): after each step it prints `flow <step>`
///   and waits for the script to write `go-<n>` there, so the script can
///   check the server in between. Never run it on real mail: it logs the
///   subjects it acts on.
/// - `snapshot`: draws the panel's own views in light and dark into PNGs in
///   DOORMAT_SNAPSHOT_DIR (no screen capture, so no permission), for
///   the list, an open letter with links, a junk row, the toast and the
///   empty state.
///
/// Every mode but `show-key` shows the panel without making it key and hands
/// keys straight to it, so a bench run on a Mac someone is typing on never
/// takes their keystrokes. The hotkey is posted as a Carbon hot-key event
/// into the app's own event queue, keys go to the panel on a fresh
/// main-queue turn: both take the same path as real input from the event
/// loop on, without the window server's delivery (which would need input
/// synthesis and so a permission).
@MainActor
final class Bench {
    enum Mode: String { case speed, memory, launch, showKey = "show-key", snapshot, flow }

    var launchReadyMs: Double?

    private let mode: Mode
    private let model: CatchUpModel
    private let panel: PanelController
    private let hotKey: HotKey
    private let measure: Measure
    private let syncNow: () -> Void
    private var awaiting: (prefix: String, resume: (Measure.Sample?) -> Void)?

    init(mode: Mode, model: CatchUpModel, panel: PanelController, hotKey: HotKey, measure: Measure,
         syncNow: @escaping () -> Void) {
        self.syncNow = syncNow
        self.mode = mode
        self.model = model
        self.panel = panel
        self.hotKey = hotKey
        self.measure = measure
        measure.sink = { [weak self] sample in self?.received(sample) }
        panel.takesKeyFocus = mode == .showKey
    }

    func run() async {
        guard await wait(seconds: 10, until: { self.launchReadyMs != nil }), let ready = launchReadyMs else {
            emit("bench failed: the list never loaded")
            return NSApp.terminate(nil)
        }
        emit("bench launch ready=\(f(ready))ms")
        switch mode {
        case .launch:
            NSApp.terminate(nil)
        case .memory:
            await memory()
        case .speed:
            await speed()
            NSApp.terminate(nil)
        case .showKey:
            await showKey()
            NSApp.terminate(nil)
        case .snapshot:
            await snapshots()
            NSApp.terminate(nil)
        case .flow:
            await flow()
            NSApp.terminate(nil)
        }
    }

    // MARK: Modes

    private func memory() async {
        await pause(2000)
        report("idle-after-launch")
        _ = await show()
        await pause(1000)
        report("panel-shown")
        model.handle(.toggleOpen)
        // Twice: a transient (graphics memory held for a second or two)
        // shows in the first reading only.
        await pause(300)
        report("letter-open")
        await pause(2500)
        report("letter-open-settled")
        if case .loaded(let letter) = model.letter, let text = findTextView(in: panel.panel.contentView) {
            emit("bench memory letter text-bytes=\(letter.text.utf8.count) view-height=\(Int(text.frame.height)) links=\(letter.links.count)")
        }
        model.handle(.toggleOpen)
        await hide()
        await pause(1000)
        report("hidden-again")
        emit("bench idle pid=\(getpid())")
    }

    private func speed() async {
        var shows: [Measure.Sample] = []
        for _ in 0..<reps(100) {
            if let s = await show() { shows.append(s) }
            await jitter()
            await hide()
            await jitter()
        }
        summarize("hotkey-show-not-key", shows, Self.showNames)

        _ = await show()
        await pause(200)
        emit("bench display-fps=\(panel.panel.screen?.maximumFramesPerSecond ?? 0) panel-key=\(panel.panel.isKeyWindow)")
        let rowsAtStart = model.rows.count
        let names = ["entered", "handled", "cpu", "committed", "vsync", "frame"]
        summarize("putaway-backspace", await keys(min(reps(150), rowsAtStart - 2), keyCode: kVK_Delete, chars: "\u{7F}"), names)
        summarize("takeback-z", await keys(10, keyCode: kVK_ANSI_Z, chars: "z"), names)
        var moves: [Measure.Sample] = []
        for _ in 0..<reps(50) {
            moves += await keys(1, keyCode: kVK_ANSI_J, chars: "j")
            moves += await keys(1, keyCode: kVK_ANSI_K, chars: "k")
        }
        summarize("move-j-k", moves, names)
        summarize("open-close-return", await keys(reps(60), keyCode: kVK_Return, chars: "\r"), names)
        emit("bench rows-start=\(rowsAtStart) rows-end=\(model.rows.count)")
        await hide()
    }

    private static let showNames = ["entered", "handled", "cpu", "committed", "vsync", "frame", "visible"]

    /// The one burst that takes key focus: 20 shows as the hotkey really
    /// does them, then whether the front app kept its place, then ⌘C.
    private func showKey() async {
        var shows: [Measure.Sample] = []
        for _ in 0..<reps(20) {
            if let s = await show() { shows.append(s) }
            await jitter()
            await hide()
            await jitter()
        }
        summarize("hotkey-show-key", shows, Self.showNames)
        _ = await show()
        await pause(100)
        let front = NSWorkspace.shared.frontmostApplication
        emit("bench focus panel-key=\(panel.panel.isKeyWindow) front-app-kept=\(front?.processIdentifier != getpid()) menu-bar-owner-is-other-app=\(NSWorkspace.shared.menuBarOwningApplication?.processIdentifier != getpid())")
        await copyCheck()
        await hide()
    }

    /// Opens the selected letter, selects its text in the text view, sends ⌘C
    /// through the event loop and compares the pasteboard. The owner's
    /// pasteboard is saved first and put back after.
    private func copyCheck() async {
        if let withLinks = model.rows.first(where: { $0.senderName == "Nova Poshta" }) {
            model.click(withLinks.id)
        } else if model.openID == nil {
            model.handle(.toggleOpen)
        }
        _ = await wait(seconds: 2, until: { if case .loaded = self.model.letter { true } else { false } })
        await pause(100)
        guard case .loaded(let letter) = model.letter,
              let textView = findTextView(in: panel.panel.contentView) else {
            return emit("bench copy failed: no open letter text view")
        }
        let links = linkCount(textView)
        let board = NSPasteboard.general
        let saved = board.pasteboardItems?.map { item -> NSPasteboardItem in
            let copy = NSPasteboardItem()
            for type in item.types { if let data = item.data(forType: type) { copy.setData(data, forType: type) } }
            return copy
        } ?? []
        panel.panel.makeFirstResponder(textView)
        textView.setSelectedRange(NSRange(location: 0, length: (letter.text as NSString).length))
        board.clearContents()
        post(keyCode: kVK_ANSI_C, chars: "c", modifiers: .command, throughApp: true)
        await pause(300)
        let copied = board.string(forType: .string)
        board.clearContents()
        if !saved.isEmpty { board.writeObjects(saved) }
        emit("bench copy \(copied == letter.text ? "ok" : "failed (got \(copied?.count ?? 0) chars)") links-in-text=\(links)/\(letter.links.count)")
    }

    // MARK: Flow against a test server

    private func flow() async {
        guard let dir = ProcessInfo.processInfo.environment["DOORMAT_FLOW_DIR"] else {
            return emit("flow failed: DOORMAT_FLOW_DIR is not set")
        }
        var step = 0
        func next(_ line: String) async -> String {
            step += 1
            emit("flow \(step) \(line)")
            let file = URL(fileURLWithPath: dir).appendingPathComponent("go-\(step)")
            while true {
                if let text = try? String(contentsOf: file, encoding: .utf8) { return text.trimmingCharacters(in: .whitespacesAndNewlines) }
                await pause(100)
            }
        }
        func subject(_ id: Int64?) -> String { id.flatMap(model.row(id:))?.subject ?? "?" }
        func caption() -> String { model.listProblem ?? model.syncProblem ?? "none" }

        // 1. The first sync, and the server's inbox on screen.
        guard await wait(seconds: 90, until: { self.model.syncState.lastSuccess != nil && !self.model.syncState.busy }) else {
            return emit("flow failed: no successful sync (caption: \(caption()))")
        }
        _ = await wait(seconds: 3, until: { false })
        let inbox = model.rows.filter { $0.place == .inbox }
        _ = await next("synced inbox=\(model.counts.inbox) junk=\(model.counts.junkUnseen) rows=\(model.rows.count) caption=\(caption()) subjects=\(inbox.map(\.subject).joined(separator: "|"))")
        _ = await show()
        await pause(200)

        // 2. Put away the first row: off the list at once, then on the server.
        let first = model.selectedID
        let firstSubject = subject(first)
        let put = await self.next("key-") { self.post(keyCode: kVK_Delete, chars: "\u{7F}") }
        _ = await next("putaway subject=\(firstSubject) gone-at-once=\(first.map { model.row(id: $0) == nil } ?? false) cpu=\(f(put?.value("cpu") ?? -1))ms frame=\(f(put?.value("frame") ?? -1))ms")

        // 3. New mail with no key press: by the timer, then by syncNow.
        for how in ["timer", "syncNow"] {
            let wanted = await next("waiting-new-mail-\(how)")
            let asked = CACurrentMediaTime()
            if how == "syncNow" { syncNow() }
            let shown = await wait(seconds: 90, until: { self.model.rows.contains { $0.subject == wanted } })
            _ = await next("new-mail-\(how) shown=\(shown) after=\(f(CACurrentMediaTime() - asked))s selected-kept=\(model.selectedID != nil)")
        }

        // 4. Take back the put-away: back on screen and on the server.
        if let first { model.click(first); model.click(first) }
        let back = await self.next("key-") { self.post(keyCode: kVK_ANSI_Z, chars: "z") }
        _ = await next("takeback subject=\(firstSubject) back-at-once=\(first.map { model.row(id: $0) != nil } ?? false) cpu=\(f(back?.value("cpu") ?? -1))ms")

        // 5. Rescue a junk row and take it back; erase a junk row and take it back.
        if let junk = model.rows.first(where: { $0.place == .junk }) {
            model.click(junk.id); model.click(junk.id)
            _ = await self.next("key-") { self.post(keyCode: kVK_ANSI_I, chars: "i") }
            _ = await next("rescue subject=\(junk.subject) on-mat=\(model.row(id: junk.id)?.place == .inbox)")
            _ = await self.next("key-") { self.post(keyCode: kVK_ANSI_Z, chars: "z") }
            _ = await next("rescue-takeback subject=\(junk.subject) in-junk=\(model.row(id: junk.id)?.place == .junk)")
            model.click(junk.id); model.click(junk.id)
            _ = await self.next("key-") { self.post(keyCode: kVK_Delete, chars: "\u{7F}", modifiers: .shift) }
            _ = await next("junk-erase subject=\(junk.subject) gone=\(model.row(id: junk.id) == nil)")
            _ = await self.next("key-") { self.post(keyCode: kVK_ANSI_Z, chars: "z") }
            _ = await next("junk-erase-takeback subject=\(junk.subject) in-junk=\(model.row(id: junk.id)?.place == .junk)")
        } else {
            _ = await next("no-junk-row")
        }

        // 6. The server goes away: the caption says so, keys stay instant.
        _ = await next("waiting-server-down")
        syncNow()
        let down = await wait(seconds: 60, until: { self.model.syncProblem != nil })
        var moves: [Measure.Sample] = []
        for i in 0..<20 {
            if let s = await self.next("key-", start: { self.post(keyCode: i % 2 == 0 ? kVK_ANSI_J : kVK_ANSI_K, chars: i % 2 == 0 ? "j" : "k") }) { moves.append(s) }
        }
        let cpu = moves.compactMap { $0.value("cpu") }.sorted()
        _ = await next("server-down caption-shown=\(down) caption=\(caption()) keys=\(moves.count) cpu-median=\(f(cpu.isEmpty ? -1 : cpu[cpu.count / 2]))ms")
        syncNow()
        let asked = CACurrentMediaTime()
        let recovered = await wait(seconds: 60, until: { self.model.syncProblem == nil })
        _ = await next("server-back recovered=\(recovered) after=\(f(CACurrentMediaTime() - asked))s caption=\(caption())")
        await hide()
    }

    private func snapshots() async {
        let dir = URL(fileURLWithPath: ProcessInfo.processInfo.environment["DOORMAT_SNAPSHOT_DIR"] ?? NSTemporaryDirectory())
        _ = await show()
        await pause(300)
        for (name, appearance) in [("light", NSAppearance.Name.aqua), ("dark", .darkAqua)] {
            panel.panel.appearance = NSAppearance(named: appearance)
            await pause(300)
            if let first = model.rows.first { model.click(first.id); model.click(first.id) }
            await pause(300)
            snap(dir, "\(name)-list")
            if let row = model.rows.first(where: { $0.senderName == "Nova Poshta" }) { model.click(row.id) }
            await pause(300)
            snap(dir, "\(name)-open-letter")
            if let junk = model.rows.first(where: { $0.place == .junk }) { model.click(junk.id); model.click(junk.id) }
            await pause(200)
            snap(dir, "\(name)-junk-selected")
        }
        model.handle(.putAway)
        await pause(200)
        snap(dir, "dark-toast")
        while model.handle(.putAway) {}
        await pause(200)
        snap(dir, "dark-empty")
        await hide()
    }

    /// Draws the panel's views (what the app itself drew) into a PNG.
    private func snap(_ dir: URL, _ name: String) {
        guard let view = panel.panel.contentView else { return emit("bench snapshot \(name) failed: no content") }
        view.layoutSubtreeIfNeeded()
        view.displayIfNeeded()
        // AppKit's own drawing path into a bitmap of the window's scale.
        // The window background is not part of the view tree, so the views
        // are drawn over it as the window would show them.
        guard let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { return }
        view.cacheDisplay(in: view.bounds, to: rep)
        let image = NSImage(size: view.bounds.size)
        image.addRepresentation(rep)
        let composed = NSImage(size: view.bounds.size, flipped: false) { rect in
            self.panel.panel.effectiveAppearance.performAsCurrentDrawingAppearance {
                NSColor.windowBackgroundColor.setFill()
                rect.fill()
            }
            image.draw(in: rect)
            return true
        }
        guard let tiff = composed.tiffRepresentation, let full = NSBitmapImageRep(data: tiff),
              let data = full.representation(using: .png, properties: [:]) else { return }
        let url = dir.appendingPathComponent("doormat-\(name).png")
        do {
            try data.write(to: url)
            emit("bench snapshot \(url.path)")
        } catch {
            emit("bench snapshot \(name) failed: \(error)")
        }
    }

    // MARK: Driving

    private func show() async -> Measure.Sample? {
        guard !panel.isShown else { return nil }
        return await next("show") { self.hotKey.postSyntheticPress() }
    }

    private func hide() async {
        guard panel.isShown else { return }
        hotKey.postSyntheticPress()
        _ = await wait(seconds: 2, until: { !self.panel.isShown })
    }

    private func keys(_ count: Int, keyCode: Int, chars: String) async -> [Measure.Sample] {
        var samples: [Measure.Sample] = []
        for _ in 0..<count {
            let sample = await next("key-") { self.post(keyCode: keyCode, chars: chars) }
            if let sample { samples.append(sample) }
            await jitter()
        }
        return samples
    }

    /// Hands a key press to the panel itself (it is not key in most modes,
    /// so the app would route it elsewhere), or through the app when
    /// `throughApp` (⌘-shortcuts are looked up in the menu there).
    private func post(keyCode: Int, chars: String, modifiers: NSEvent.ModifierFlags = [], throughApp: Bool = false) {
        guard let event = NSEvent.keyEvent(
            with: .keyDown, location: .zero, modifierFlags: modifiers, timestamp: CACurrentMediaTime(),
            windowNumber: panel.panel.windowNumber, context: nil, characters: chars,
            charactersIgnoringModifiers: chars, isARepeat: false, keyCode: UInt16(keyCode)) else { return }
        // Not postEvent: an event posted from the main thread waits in
        // AppKit's queue until something else wakes the run loop (up to a
        // refresh later), which real keyboard input never does.
        let target = panel.panel
        DispatchQueue.main.async {
            if throughApp { NSApp.sendEvent(event) } else { target.sendEvent(event) }
        }
    }

    /// Starts something and waits for the next sample whose label starts
    /// with `prefix`, at most two seconds.
    private func next(_ prefix: String, start: @escaping () -> Void) async -> Measure.Sample? {
        await withCheckedContinuation { (continuation: CheckedContinuation<Measure.Sample?, Never>) in
            var resumed = false
            let resume: (Measure.Sample?) -> Void = { sample in
                guard !resumed else { return }
                resumed = true
                continuation.resume(returning: sample)
            }
            awaiting = (prefix, resume)
            start()
            Task { @MainActor in
                try? await Task.sleep(for: .seconds(2))
                if !resumed { self.awaiting = nil }
                resume(nil)
            }
        }
    }

    private func received(_ sample: Measure.Sample) {
        guard let awaiting, sample.label.hasPrefix(awaiting.prefix) else { return }
        self.awaiting = nil
        awaiting.resume(sample)
    }

    // MARK: Output

    private func report(_ label: String) {
        guard let u = ProcessStats.usage() else { return }
        var heap = malloc_statistics_t()
        malloc_zone_statistics(nil, &heap)
        emit("bench memory \(label) footprint=\(mb(u.footprintBytes))MB resident=\(mb(u.residentBytes))MB heap=\(mb(UInt64(heap.size_in_use)))MB cpu=\(f(u.cpuSeconds * 1000))ms wakeups=\(u.wakeups)")
    }

    private func summarize(_ label: String, _ samples: [Measure.Sample], _ names: [String]) {
        let parts = names.map { name -> String in
            let v = samples.compactMap { $0.value(name) }.sorted()
            guard !v.isEmpty else { return "\(name)=none" }
            let median = v[v.count / 2]
            let p95 = v[min(v.count - 1, Int((Double(v.count) * 0.95).rounded(.up)) - 1)]
            return "\(name) median=\(f(median)) p95=\(f(p95)) max=\(f(v.last!))"
        }
        emit("bench \(label) n=\(samples.count) " + parts.joined(separator: " | "))
    }

    private func emit(_ line: String) {
        FileHandle.standardError.write(Data((line + "\n").utf8))
    }

    private func f(_ x: Double) -> String { String(format: "%.2f", x) }
    private func mb(_ bytes: UInt64) -> String { String(format: "%.1f", Double(bytes) / 1_048_576) }

    // MARK: Helpers

    /// A random gap, so inputs do not lock to the display's refresh phase
    /// (a fixed gap after a refresh callback would make every sample wait
    /// the same part of a frame).
    private func jitter() async {
        await pause(Int.random(in: 25...65))
    }

    /// Repetitions, cut to 3 with DOORMAT_BENCH_QUICK=1 for a smoke run.
    private func reps(_ n: Int) -> Int {
        ProcessInfo.processInfo.environment["DOORMAT_BENCH_QUICK"] != nil ? min(n, 3) : n
    }

    private func pause(_ ms: Int) async {
        try? await Task.sleep(for: .milliseconds(ms))
    }

    private func wait(seconds: Double, until condition: @escaping () -> Bool) async -> Bool {
        let deadline = CACurrentMediaTime() + seconds
        while !condition() {
            if CACurrentMediaTime() > deadline { return false }
            await pause(5)
        }
        return true
    }

    private func findTextView(in view: NSView?) -> NSTextView? {
        guard let view else { return nil }
        if let text = view as? NSTextView { return text }
        for sub in view.subviews { if let found = findTextView(in: sub) { return found } }
        return nil
    }

    private func linkCount(_ textView: NSTextView) -> Int {
        guard let storage = textView.textStorage else { return 0 }
        var n = 0
        storage.enumerateAttribute(.link, in: NSRange(location: 0, length: storage.length)) { value, _, _ in
            if value != nil { n += 1 }
        }
        return n
    }
}
