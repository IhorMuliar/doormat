import AppKit
import Observation

/// Runs `apply` whenever what it read from an `@Observable` model changes,
/// within the same run-loop pass, before the frame is committed.
///
/// Observation reports a change in `willSet`, before the new value is
/// there, so the apply is queued as a run-loop block (which runs before the
/// pass's commit) instead of run in place; several changes made by one key
/// press are applied once. Each apply re-registers exactly what it read.
@MainActor
final class ModelObserver {
    private let apply: @MainActor () -> Void
    private var queued = false

    init(apply: @escaping @MainActor () -> Void) {
        self.apply = apply
        run()
    }

    private func run() {
        queued = false
        withObservationTracking {
            apply()
        } onChange: { [weak self] in
            // Model changes happen on the main thread (the model is
            // main-actor isolated), so this is too.
            MainActor.assumeIsolated { self?.queue() }
        }
    }

    private func queue() {
        guard !queued else { return }
        queued = true
        let main = CFRunLoopGetMain()
        CFRunLoopPerformBlock(main, CFRunLoopMode.commonModes.rawValue) { [weak self] in
            MainActor.assumeIsolated { self?.run() }
        }
        CFRunLoopWakeUp(main)
    }
}
