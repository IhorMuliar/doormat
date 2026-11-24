import Foundation
import Synchronization
@testable import DoormatKit

/// A `CoreWorker` that holds every job until the test says to run it, so a
/// test can interleave key presses with core calls exactly, including a
/// reload that was read before a later local action.
final class ManualWorker: CoreWorker {
    /// Each job runs, then hands back the delivery of its result.
    private typealias Job = @Sendable () -> (@MainActor @Sendable () -> Void)
    private let jobs = Mutex<[Job]>([])

    var pending: Int { jobs.withLock { $0.count } }

    func submit<T: Sendable>(_ job: @escaping @Sendable () -> T, deliver: @escaping @MainActor @Sendable (T) -> Void) {
        jobs.withLock {
            $0.append {
                let value = job()
                return { deliver(value) }
            }
        }
    }

    func toMain(_ body: @escaping @MainActor @Sendable () -> Void) {
        jobs.withLock {
            $0.append { { body() } }
        }
    }

    /// Idle when no job is held (this worker runs jobs only when told).
    func waitUntilIdle(timeout: Duration) -> Bool { pending == 0 }

    /// Runs the oldest job and delivers its result. Returns false when idle.
    @MainActor @discardableResult
    func step() -> Bool {
        let next: Job? = jobs.withLock { $0.isEmpty ? nil : $0.removeFirst() }
        guard let next else { return false }
        let deliver = next()
        deliver()
        return true
    }

    /// Runs every job held, as a quitting app's worker does, and delivers
    /// nothing: the app is gone before the main thread hears.
    func runWithoutDelivering() {
        while let next: Job = jobs.withLock({ $0.isEmpty ? nil : $0.removeFirst() }) {
            _ = next()
        }
    }

    /// Runs jobs, including the ones they submit, until none is left.
    @MainActor
    func drain() {
        while step() {}
    }
}
