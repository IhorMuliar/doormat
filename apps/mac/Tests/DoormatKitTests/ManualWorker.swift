import Foundation
import Synchronization
@testable import DoormatKit

/// A `CoreWorker` that holds every job until the test says to run it, so a
/// test can interleave key presses with core calls exactly, including a
/// reload that was read before a later local action.
final class ManualWorker: CoreWorker {
    private let jobs = Mutex<[@Sendable () -> Void]>([])

    var pending: Int { jobs.withLock { $0.count } }

    func submit<T: Sendable>(_ job: @escaping @Sendable () -> T, deliver: @escaping @MainActor @Sendable (T) -> Void) {
        jobs.withLock {
            $0.append {
                let value = job()
                MainActor.assumeIsolated { deliver(value) }
            }
        }
    }

    func toMain(_ body: @escaping @MainActor @Sendable () -> Void) {
        jobs.withLock {
            $0.append { MainActor.assumeIsolated { body() } }
        }
    }

    /// Idle when no job is held (this worker runs jobs only when told).
    func waitUntilIdle(timeout: Duration) -> Bool { pending == 0 }

    /// Runs the oldest job and delivers its result. Returns false when idle.
    @MainActor @discardableResult
    func step() -> Bool {
        let next: (@Sendable () -> Void)? = jobs.withLock { $0.isEmpty ? nil : $0.removeFirst() }
        guard let next else { return false }
        next()
        return true
    }

    /// Runs jobs, including the ones they submit, until none is left.
    @MainActor
    func drain() {
        while step() {}
    }
}
