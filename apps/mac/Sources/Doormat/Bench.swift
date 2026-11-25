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
///   the list, an open letter with links, a junk row, the letter a
///   notification opened, the caption while notifications are off, the toast
///   and the empty state.
/// - `parts`: search typed a letter at a time (the core's answer on its own
///   thread, then the main thread's work for the keystroke and for showing
///   the answer, and the frame that shows it), the board shown by Tab, and
///   the composer opened by `w` (new mail) and R (a reply); nothing is sent.
/// - `notify` (fake core, in-memory notification centre): new mail by
///   `syncNow` to the request handed to the centre; a banner button handled
///   with the panel hidden (main-thread CPU, and whether the app came
///   forward, the panel showed or the front app changed); a banner click to
///   the single letter on screen, then Esc; banners withdrawn by ⌫.
///
/// Every bench runs on the in-memory notification centre (`LaunchOptions`).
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
    enum Mode: String { case speed, memory, launch, showKey = "show-key", snapshot, flow, notify, parts }

    var launchReadyMs: Double?

    private let mode: Mode
    private let model: CatchUpModel
    private let panel: PanelController
    private let hotKey: HotKey
    private let measure: Measure
    private let center: InMemoryBannerCenter?
    private let announcer: MailAnnouncer
    private let syncNow: () -> Void
    private var awaiting: (prefix: String, resume: (Measure.Sample?) -> Void)?

    init(mode: Mode, model: CatchUpModel, panel: PanelController, hotKey: HotKey, measure: Measure,
         center: InMemoryBannerCenter?, announcer: MailAnnouncer, syncNow: @escaping () -> Void) {
        self.syncNow = syncNow
        self.center = center
        self.announcer = announcer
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
        case .notify:
            await notify()
            NSApp.terminate(nil)
        case .parts:
            await parts()
            NSApp.terminate(nil)
        }
    }

    // MARK: Notifications

    private func notify() async {
        guard let center else { return emit("bench failed: notify needs the in-memory centre") }
        var handOff: [Double] = []
        announcer.onMeasure = { line in
            if let ms = line.split(separator: " ").first(where: { $0.hasPrefix("ms=") }).flatMap({ Double($0.dropFirst(3)) }) {
                handOff.append(ms)
            }
        }
        // 1. New mail to the request handed to the centre.
        let arrivals = reps(40)
        for _ in 0..<arrivals {
            let before = center.added.count
            syncNow()
            _ = await wait(seconds: 2, until: { center.added.count > before })
            await jitter()
        }
        summarizeValues("arrival-to-request", handOff)
        emit("bench banners added=\(center.added.count) shown=\(center.shown.count) tracked=\(announcer.bannersTracked)")

        // 2. Banner buttons with the panel hidden.
        let me = ProcessInfo.processInfo.processIdentifier
        var cpu: [Double] = [], done: [Double] = []
        var activated = 0, shownPanel = 0, inFront = 0
        for banner in center.added.filter({ $0.id.hasPrefix("mail-") }).suffix(reps(20)) {
            guard center.shown[banner.id] != nil, let id = BannerRules.messageID(ofLetter: banner.id) else { continue }
            let action = center.actions(of: banner.id).first?.id ?? BannerRules.putAwayAction
            // Main-thread CPU and time from the response to the row off the
            // list (the core's state read on the worker in between).
            // Time and CPU are read where the put-away changes the counts
            // (the status callback, inside the put-away), so the polling
            // below costs nothing measured.
            var at: (time: CFTimeInterval, cpu: UInt64)?
            let status = model.onStatusChange
            model.onStatusChange = { counts, state in
                if at == nil { at = (CACurrentMediaTime(), Measure.threadCPU()) }
                status?(counts, state)
            }
            let t0 = CACurrentMediaTime(), c0 = Measure.threadCPU()
            center.respond(BannerResponse(bannerID: banner.id, kind: .action(action)))
            _ = await wait(seconds: 2, until: { self.model.row(id: id) == nil })
            model.onStatusChange = status
            if let at {
                done.append((at.time - t0) * 1000)
                cpu.append(Double(at.cpu - c0) / 1e6)
            }
            await pause(30)
            if NSApp.isActive { activated += 1 }
            if panel.isShown { shownPanel += 1 }
            if NSWorkspace.shared.frontmostApplication?.processIdentifier == me { inFront += 1 }
        }
        summarizeValues("banner-action-main-thread-cpu", cpu)
        summarizeValues("banner-action-to-row-gone", done)
        emit("bench banner-action n=\(cpu.count) app-activated=\(activated) panel-shown=\(shownPanel) doormat-frontmost=\(inFront)")

        // 3. A banner click to the single letter on screen, then Esc.
        var opens: [Double] = []
        var leftBehind = 0
        for _ in 0..<reps(10) {
            let before = center.added.count
            syncNow()
            _ = await wait(seconds: 2, until: { center.added.count > before })
            guard let banner = center.added.last, let id = BannerRules.messageID(ofLetter: banner.id) else { continue }
            let t0 = CACurrentMediaTime()
            center.respond(BannerResponse(bannerID: banner.id, kind: .open))
            let shown = await wait(seconds: 2, every: 0.2, until: {
                guard self.panel.isShown, self.model.single?.id == id, case .loaded = self.model.letter else { return false }
                return true
            })
            if shown { opens.append((CACurrentMediaTime() - t0) * 1000) }
            await pause(100)
            post(keyCode: kVK_Escape, chars: "\u{1B}")
            _ = await wait(seconds: 2, until: { !self.panel.isShown })
            if panel.isShown || model.single != nil { leftBehind += 1 }
            await jitter()
        }
        summarizeValues("banner-open-to-single-letter", opens)
        emit("bench banner-open n=\(opens.count) left-open-after-esc=\(leftBehind)")

        // 4. ⌫ in the list withdraws a banner.
        let before = center.removed.count, added = center.added.count
        syncNow()
        _ = await wait(seconds: 2, until: { center.added.count > added })
        if let banner = center.added.last, let id = BannerRules.messageID(ofLetter: banner.id) {
            _ = await show()
            model.click(id)
            model.click(id)
            post(keyCode: kVK_Delete, chars: "\u{7F}")
            let withdrawn = await wait(seconds: 2, until: { center.removed.count > before })
            emit("bench withdraw-on-putaway \(withdrawn ? "ok" : "failed")")
            await hide()
        }
    }

    private func summarizeValues(_ label: String, _ values: [Double]) {
        let v = values.sorted()
        guard !v.isEmpty else { return emit("bench \(label) n=0") }
        let p95 = v[min(v.count - 1, Int((Double(v.count) * 0.95).rounded(.up)) - 1)]
        emit("bench \(label) n=\(v.count) median=\(f(v[v.count / 2]))ms p95=\(f(p95))ms max=\(f(v.last!))ms")
    }

    // MARK: Search, the board and the composer

    /// Words typed a letter at a time; ordinary words of mail in English
    /// and Ukrainian, so the measurement does not depend on the store.
    private static let typedWords = ["order", "invoice", "payment", "meeting", "password", "delivery", "github",
                                     "рахунок", "замовлення"]

    private func parts() async {
        let router = panel.router
        let core = model.core
        _ = await show()
        await pause(300)

        // 1. The core alone, through the adapter, on a thread of its own:
        // every prefix of every word, as one keystroke asks it.
        var coreMs: [Double] = [], filesMs: [Double] = []
        let page = SearchModel.pageSize
        for word in Self.typedWords.prefix(reps(9)) {
            for end in 1...word.count {
                let q = String(word.prefix(end))
                coreMs.append(await timed { _ = try? core.search(q, sender: nil, after: nil, limit: page) })
                filesMs.append(await timed { _ = try? core.searchFilesPage(q, sender: nil, after: nil, limit: page) })
            }
        }
        summarizeValues("search-core-keystroke", coreMs)
        summarizeValues("search-core-keystroke-files", filesMs)

        // 2. The window: each keystroke's main-thread work (the query set,
        // to the commit of that pass), the answer's (from its arrival to
        // the commit that shows it), and keystroke to the frame showing
        // the answer. One keystroke at a time, each after the last answer.
        var keyCPU: [Double] = [], answerCPU: [Double] = [], totalCPU: [Double] = [], shown: [Double] = []
        var answered: [Double] = [], results: [Int] = []
        for word in Self.typedWords.prefix(reps(9)) {
            for end in 1...word.count {
                let q = String(word.prefix(end))
                guard let one = await keystroke(q, router) else { continue }
                keyCPU.append(one.keyCPU)
                answerCPU.append(one.answerCPU)
                totalCPU.append(one.keyCPU + one.answerCPU)
                shown.append(one.frame)
                answered.append(one.answer)
                results.append(router.search.items.count)
            }
            router.search.clear()
            await pause(100)
        }
        summarizeValues("search-key-main-thread-cpu", keyCPU)
        summarizeValues("search-answer-main-thread-cpu", answerCPU)
        summarizeValues("search-keystroke-main-thread-cpu", totalCPU)
        summarizeValues("search-keystroke-to-answer", answered)
        summarizeValues("search-keystroke-to-frame", shown)
        emit("bench search results-per-answer median=\(results.sorted().dropFirst(results.count / 2).first ?? 0) max=\(results.max() ?? 0)")
        router.showList()
        await pause(200)

        // 3. The board shown by Tab, and back; its rows read on the worker.
        var boardCore: [Double] = []
        for _ in 0..<reps(20) { boardCore.append(await timed { _ = try? core.board(limit: 200) }) }
        summarizeValues("board-core", boardCore)
        var toBoard: [Measure.Sample] = [], toMat: [Measure.Sample] = []
        let names = ["entered", "handled", "cpu", "committed", "vsync", "frame"]
        for _ in 0..<reps(20) {
            toBoard += await keys(1, keyCode: kVK_Tab, chars: "\t")
            await pause(150)
            toMat += await keys(1, keyCode: kVK_Tab, chars: "\t")
            await pause(100)
        }
        summarize("board-shown-tab", toBoard, names)
        summarize("board-back-tab", toMat, names)
        emit("bench board rows=\(router.board.rows.count) view-after=\(router.view)")
        router.showList()

        // 4. The composer: w opens new mail, Esc closes it (nothing typed,
        // so nothing to take back); R opens a reply under a mat letter.
        var write: [Measure.Sample] = [], reply: [Measure.Sample] = []
        for _ in 0..<reps(20) {
            write += await keys(1, keyCode: kVK_ANSI_W, chars: "w")
            await pause(150)
            _ = router.handle(.escape)
            await pause(100)
        }
        summarize("composer-new-w", write, names)
        if let row = model.rows.first(where: { $0.place == .inbox }) {
            model.click(row.id)
            model.click(row.id)
            for _ in 0..<reps(20) {
                reply += await keys(1, keyCode: kVK_ANSI_R, chars: "r")
                _ = await wait(seconds: 2, until: { !router.compose.loading })
                await pause(150)
                _ = router.handle(.escape)
                await pause(100)
                if model.openID != nil { model.handle(.toggleOpen) }
                await pause(50)
            }
            summarize("composer-reply-r", reply, names)
        } else {
            emit("bench composer-reply-r n=0 (nothing on the mat)")
        }
        emit("bench parts app-active=\(TypingActivation.isFrontmost) writing-left=\(router.isWriting)")
        await hide()
    }

    private struct Keystroke {
        var keyCPU: Double, answerCPU: Double, answer: Double, frame: Double
    }

    /// What one keystroke's measurement has heard so far.
    @MainActor private final class Heard {
        var key: Measure.Sample?
        var answer: Measure.Sample?
        var answerAt: CFTimeInterval?
    }

    /// One keystroke in the search field, as the field reports it
    /// (`setQuery`), with its answer. The answer's arrival is told by a
    /// marker job queued on the model's serial worker right behind the
    /// search: its delivery on the main queue runs right after the
    /// answer's, before the run-loop pass applies it to the table (an
    /// observed value is not reported when the answer equals the last one).
    private func keystroke(_ q: String, _ router: PanelModel) async -> Keystroke? {
        let search = router.search
        let t0 = CACurrentMediaTime()
        let c0 = Measure.threadCPU()
        let heard = Heard()
        let measure = self.measure
        search.setQuery(q)
        measure.frame("search-key", since: t0, entered: t0, cpuAtEntry: c0) { heard.key = $0 }
        model.worker.submit({ () -> Int in 0 }) { _ in
            heard.answerAt = CACurrentMediaTime()
            measure.frame("search-answer", since: t0, cpuAtEntry: Measure.threadCPU()) { heard.answer = $0 }
        }
        guard await wait(seconds: 3, until: { heard.key != nil && heard.answer != nil }),
              let key = heard.key?.value("cpu"), let answer = heard.answer, let at = heard.answerAt else { return nil }
        return Keystroke(keyCPU: key, answerCPU: answer.value("cpu") ?? 0, answer: (at - t0) * 1000,
                         frame: answer.value("frame") ?? answer.value("committed") ?? 0)
    }

    /// Milliseconds `body` takes on a thread of its own.
    private func timed(_ body: @escaping @Sendable () -> Void) async -> Double {
        await withCheckedContinuation { (done: CheckedContinuation<Double, Never>) in
            DispatchQueue.global(qos: .userInitiated).async {
                let t0 = CACurrentMediaTime()
                body()
                done.resume(returning: (CACurrentMediaTime() - t0) * 1000)
            }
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
        // Shown on the list, the list has the keys (no field took them as
        // the panel was ordered in).
        var listHasKeys = listHasTheKeys
        let first = model.selectedID
        let firstSubject = subject(first)
        let put = await self.next("key-") { self.post(keyCode: kVK_Delete, chars: "\u{7F}") }
        _ = await next("putaway subject=\(firstSubject) gone-at-once=\(first.map { model.row(id: $0) == nil } ?? false) cpu=\(f(put?.value("cpu") ?? -1))ms frame=\(f(put?.value("frame") ?? -1))ms list-has-keys=\(listHasKeys)")

        // 3. New mail with no key press: by the timer, then by syncNow. Each
        // must also be announced (the in-memory centre stands in for the
        // system's); the second is then put away from its banner's button.
        var announced: Banner?
        for how in ["timer", "syncNow"] {
            let wanted = await next("waiting-new-mail-\(how)")
            let asked = CACurrentMediaTime()
            if how == "syncNow" { syncNow() }
            let shown = await wait(seconds: 90, until: { self.model.rows.contains { $0.subject == wanted } })
            let bannered = await wait(seconds: 10, until: { self.center?.shown.values.contains { $0.subtitle == wanted } == true })
            announced = center?.shown.values.first { $0.subtitle == wanted }
            _ = await next("new-mail-\(how) shown=\(shown) after=\(f(CACurrentMediaTime() - asked))s selected-kept=\(model.selectedID != nil) banner=\(bannered) buttons=\(announced.map { center?.actions(of: $0.id).map(\.title).joined(separator: "|") ?? "" } ?? "none")")
        }
        if let banner = announced, let center, let id = BannerRules.messageID(ofLetter: banner.id) {
            let action = center.actions(of: banner.id).last?.id ?? BannerRules.putAwayAction
            await hide()
            center.respond(BannerResponse(bannerID: banner.id, kind: .action(action)))
            let gone = await wait(seconds: 5, until: { self.model.row(id: id) == nil })
            _ = await next("banner-putaway subject=\(banner.subtitle) gone-at-once=\(gone) panel-shown=\(panel.isShown) app-active=\(NSApp.isActive) withdrawn=\(center.shown[banner.id] == nil)")
            _ = await show()
            await pause(200)
            listHasKeys = listHasTheKeys
            // The banner's put-away is on the take-back stack like ⌫: Z
            // brings it back first.
            _ = await self.next("key-") { self.post(keyCode: kVK_ANSI_Z, chars: "z") }
            _ = await next("takeback-banner subject=\(banner.subtitle) back-at-once=\(model.row(id: id) != nil) list-has-keys=\(listHasKeys)")
        } else {
            _ = await next("banner-putaway failed: no banner for the new mail")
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

        // 6 to 11: the board, search and files, writing, unsubscribing.
        await flowParts(next)

        // 12. The server goes away: the caption says so, keys stay instant.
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
        emit("flow activations=\(activations) app-active-at-end=\(NSApp.isActive && TypingActivation.isFrontmost)")
    }

    /// The panel is on the list and no text field has its keys: what a
    /// show on the list must leave (`post` takes the keys from a field, so
    /// this is read before it).
    private var listHasTheKeys: Bool {
        panel.router.view == .list && KeyRouter.focus(in: panel.panel) == .none && !panel.router.search.fieldWanted
    }

    /// How often the app became the active one during the flow (the panel
    /// never asks to; only typing into a field would).
    private var activations = 0

    /// The flow's steps for the board, search and files, writing and
    /// unsubscribing. Each acts through the panel's router, as the keys
    /// would after `KeyMap` (no key events: with the search field or a
    /// composer field focused, a typed key would make the app active), and
    /// reports what the window shows; the script checks the server.
    private func flowParts(_ next: (String) async -> String) async {
        let router = panel.router
        var ended: [(id: Int64, state: OutgoingState)] = []
        router.feed.onOutgoing { id, state in ended.append((id, state)) }
        let me = ProcessInfo.processInfo.processIdentifier
        let observer = NotificationCenter.default.addObserver(forName: NSApplication.didBecomeActiveNotification,
                                                              object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated {
                if NSWorkspace.shared.frontmostApplication?.processIdentifier == me { self?.activations += 1 }
            }
        }
        defer { NotificationCenter.default.removeObserver(observer) }
        func toast() -> String { model.toast?.text ?? "none" }
        func row(_ subject: String) -> MailRow? { model.rows.first { $0.subject == subject } }
        /// Waits for mail the script put on the server, asking for passes.
        func arrives(_ subject: String, _ check: @escaping (MailRow) -> Bool = { _ in true }) async -> MailRow? {
            for _ in 0..<12 {
                syncNow()
                if await wait(seconds: 5, until: { row(subject).map(check) == true }) { return row(subject) }
            }
            return nil
        }
        /// Selects a row of the list as a click does (the letter stays closed).
        func select(_ id: Int64) {
            model.click(id)
            model.click(id)
        }

        // 6. Pin a letter from the mat: on the board at once, flagged and
        // out of the inbox on the server. It brings a word and a file for
        // the search steps.
        let given = await next("waiting-pin-mail").split(separator: "|").map(String.init)
        guard given.count == 3 else { return emit("flow failed: pin mail not given") }
        let (pinSubject, word, fileName) = (given[0], given[1], given[2])
        guard let pinRow = await arrives(pinSubject) else { return emit("flow failed: the pin mail never arrived") }
        router.showList()
        select(pinRow.id)
        let pinned = router.handle(.pin)
        router.board.reload()
        let onBoard = await wait(seconds: 5, until: { router.board.row(id: pinRow.id) != nil })
        _ = await next("pinned subject=\(pinSubject) handled=\(pinned) off-mat=\(model.row(id: pinRow.id) == nil) on-board=\(onBoard) toast=\(toast())")

        // 7. Take it down from the board: off the board, put away.
        router.showBoard()
        _ = await wait(seconds: 3, until: { router.board.row(id: pinRow.id) != nil })
        if let pin = router.board.row(id: pinRow.id) { router.board.open(pin) }
        _ = await wait(seconds: 3, until: { router.board.openLetter != nil })
        let down = router.handle(.putAway)
        let gone = await wait(seconds: 5, until: { router.board.row(id: pinRow.id) == nil })
        _ = await next("taken-down subject=\(pinSubject) handled=\(down) off-board=\(gone) toast=\(toast())")
        router.showList()

        // 8. Search finds the word by its start, and the file by its name.
        let wordPrefix = String(word.prefix(max(3, word.count - 3))).lowercased()
        router.search.setQuery(wordPrefix)
        let foundWord = await wait(seconds: 5, until: { router.search.items.contains { $0.id == pinRow.id } })
        let hit = router.search.items.first { $0.id == pinRow.id }
        _ = router.handle(.toggleFiles)
        let filePrefix = String(fileName.prefix(fileName.count / 2))
        router.search.setQuery(filePrefix)
        let foundFile = await wait(seconds: 5, until: { router.search.items.contains { $0.file?.name == fileName } })
        _ = await next("search typed=\(wordPrefix) found=\(foundWord) place=\(hit?.place ?? "none") marked=\(hit.map { !$0.hit.marks.isEmpty } ?? false) files-typed=\(filePrefix) file-found=\(foundFile) caption=\(router.search.caption?.title ?? "none")")

        // 9. Fetch the file: Quick Look shows the cached copy, ⌘S saves one.
        let flowDir = ProcessInfo.processInfo.environment["DOORMAT_FLOW_DIR"] ?? NSTemporaryDirectory()
        let downloads = URL(fileURLWithPath: flowDir).appendingPathComponent("downloads", isDirectory: true)
        try? FileManager.default.createDirectory(at: downloads, withIntermediateDirectories: true)
        router.search.downloadsFolder = downloads
        var previewed = "none", saved = "none"
        if let item = router.search.items.first(where: { $0.file?.name == fileName }) {
            router.search.click(item.id)
            if await wait(seconds: 60, until: { router.search.preview != nil || router.search.fileStates[item.id] != nil && router.search.fileStates[item.id] != .fetching }),
               let preview = router.search.preview {
                previewed = preview.url.path
            }
            _ = router.handle(.escape)
            _ = router.handle(.save)
            if await wait(seconds: 30, until: { self.model.toast?.text.hasPrefix("Saved to Downloads as ") == true }),
               let name = model.toast?.text.dropFirst("Saved to Downloads as ".count).dropLast() {
                saved = downloads.appendingPathComponent(String(name)).path
            }
        }
        _ = await next("file previewed=\(previewed) saved=\(saved) state=\(router.search.fileStates.values.first.map { "\($0)" } ?? "none") toast=\(toast())")
        router.showList()

        // 10. A reply, from the address the mail was sent to.
        let replyGiven = await next("waiting-reply-mail")
        guard let letter = await arrives(replyGiven) else { return emit("flow failed: the mail to reply to never arrived") }
        select(letter.id)
        let replying = router.handle(.reply)
        _ = await wait(seconds: 5, until: { router.compose.isReplying && !router.compose.loading })
        let replyFrom = router.compose.from ?? "none"
        let arrival = router.compose.fromIsArrival
        router.compose.setText("Thank you, it arrived.\nThe window's flow test.")
        let sentBefore = ended.count
        let sending = router.handle(.send)
        let sentToast = toast()
        let replySent = await wait(seconds: 60, until: { ended.count > sentBefore })
        _ = await next("reply subject=Re: \(replyGiven) handled=\(replying) from=\(replyFrom) from-arrival=\(arrival) sent=\(sending) outcome=\(replySent ? "\(ended.last!.state)" : "none") letter-put-away=\(model.row(id: letter.id) == nil) toast=\(sentToast)")

        // 11a. A new email sent and taken back within the delay: nothing goes.
        let to = await next("waiting-correspondent")
        let backSubject = "Window flow taken back \(Int.random(in: 10_000...99_999))"
        _ = router.handle(.write)
        _ = await wait(seconds: 5, until: { router.compose.choices != nil })
        router.compose.choose("alice@doormat.test")
        router.compose.setTo(to)
        router.compose.setSubject(backSubject)
        router.compose.setText("This one is taken back before it goes.")
        let queuedBefore = ended.count
        _ = router.handle(.send)
        await pause(300)
        let queuedToast = toast()
        _ = router.handle(.takeBack)
        _ = await wait(seconds: 3, until: { self.model.toast?.text != queuedToast })
        let backToast = toast()
        let draftBack = router.compose.isWritingNew && router.compose.draft?.subject == backSubject
        _ = router.handle(.escape)
        await pause(15_000)
        _ = await next("send-takeback subject=\(backSubject) sent-toast=\(queuedToast) back-toast=\(backToast) draft-back=\(draftBack) outbox-ended=\(ended.count - queuedBefore)")

        // 11b. A new email from a name typed at the owner's domain.
        let alias = "flow\(Int.random(in: 10_000...99_999))"
        let aliasSubject = "Window flow from \(alias)"
        _ = router.handle(.write)
        _ = await wait(seconds: 5, until: { router.compose.choices != nil })
        let domain = router.compose.domains.first ?? "none"
        router.compose.setAlias(alias)
        router.compose.useAlias(domain: domain)
        let aliasFrom = router.compose.from ?? "none"
        router.compose.setTo(to)
        router.compose.setSubject(aliasSubject)
        router.compose.setText("Sent from a name typed in the picker.")
        let aliasBefore = ended.count
        _ = router.handle(.send)
        let aliasSent = await wait(seconds: 60, until: { ended.count > aliasBefore })
        _ = await next("new-from-alias subject=\(aliasSubject) from=\(aliasFrom) domains=\(router.compose.domains.joined(separator: ",")) outcome=\(aliasSent ? "\(ended.last!.state)" : "none")")

        // 11c. Unsubscribe from junk with a trustworthy one-click link:
        // erased at once and queued; taken back within the delay.
        let junkSubject = await next("waiting-unsubscribe-mail")
        guard let junk = await arrives(junkSubject, { $0.place == .junk }) else {
            return emit("flow failed: the junk to unsubscribe from never arrived")
        }
        router.showList()
        select(junk.id)
        let unsubscribing = router.handle(.unsubscribe)
        _ = await next("unsubscribe subject=\(junkSubject) can-unsubscribe=\(junk.canUnsubscribe) why=\(junk.junkWhy ?? "none") handled=\(unsubscribing) gone-at-once=\(model.row(id: junk.id) == nil) toast=\(toast())")
        _ = router.handle(.takeBack)
        let back = await wait(seconds: 5, until: { self.model.row(id: junk.id)?.place == .junk })
        _ = await next("unsubscribe-takeback subject=\(junkSubject) in-junk=\(back) toast=\(toast())")
        if let field = panel.panel.firstResponder as? NSTextView, field.isEditable { panel.panel.makeFirstResponder(nil) }
        router.showList()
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
        // The letter a notification opened (GitHub's, with a code), shown alone.
        if let coded = model.rows.first(where: { $0.code != nil }) {
            await hide()
            panel.openFromNotification(coded.id)
            _ = await wait(seconds: 2, until: { self.panel.isShown && self.model.single != nil })
            await pause(300)
            snap(dir, "dark-single-letter")
            model.handle(.escape)
            _ = await wait(seconds: 2, until: { !self.panel.isShown })
            _ = await show()
            await pause(200)
        }
        if let center {
            center.permissionValue = .denied
            announcer.refreshPermission()
            await pause(300)
            snap(dir, "dark-notifications-off")
            center.permissionValue = .allowed
            announcer.refreshPermission()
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
        // Never into a text field: a typed key there makes the app active
        // (TypingActivation), which a test must never do.
        if let field = panel.panel.firstResponder as? NSTextView, field.isEditable { panel.panel.makeFirstResponder(nil) }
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

    /// Polls `condition` every `every` milliseconds (5 by default; finer
    /// where the wait itself is what is measured).
    private func wait(seconds: Double, every: Double = 5, until condition: @escaping () -> Bool) async -> Bool {
        let deadline = CACurrentMediaTime() + seconds
        while !condition() {
            if CACurrentMediaTime() > deadline { return false }
            try? await Task.sleep(for: .microseconds(Int(every * 1000)))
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
