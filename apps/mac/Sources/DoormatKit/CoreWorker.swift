import Foundation

/// Runs calls into the mail core away from the main thread and hands each
/// result back on the main actor.
///
/// Why: the window must never wait for the core, even a local one, because a
/// SQLite write by the syncer can hold the connection for longer than a frame.
/// Jobs run one at a time in submission order, so an action submitted before a
/// reload is always committed before that reload reads the list; the list
/// model relies on this to never show a put-away row again.
public protocol CoreWorker: Sendable {
    /// Runs `job` off the main thread after every job submitted before it,
    /// then `deliver` with its result on the main actor, also in order.
    func submit<T: Sendable>(
        _ job: @escaping @Sendable () -> T,
        deliver: @escaping @MainActor @Sendable (T) -> Void
    )

    /// Runs `body` on the main actor soon, from any thread, without waiting
    /// behind core jobs (for the core's own callbacks).
    func toMain(_ body: @escaping @MainActor @Sendable () -> Void)

    /// Blocks until every job submitted so far has run, at most `timeout`
    /// (for quitting); returns false if the time ran out.
    func waitUntilIdle(timeout: Duration) -> Bool
}

/// The worker the app uses: one serial dispatch queue at user-initiated
/// priority, results delivered through the main queue (FIFO, unlike tasks of
/// different priorities).
public final class SerialCoreWorker: CoreWorker {
    private let queue = DispatchQueue(label: "doormat.core", qos: .userInitiated)

    public init() {}

    public func submit<T: Sendable>(
        _ job: @escaping @Sendable () -> T,
        deliver: @escaping @MainActor @Sendable (T) -> Void
    ) {
        queue.async {
            let value = job()
            DispatchQueue.main.async {
                MainActor.assumeIsolated { deliver(value) }
            }
        }
    }

    public func waitUntilIdle(timeout: Duration) -> Bool {
        let done = DispatchSemaphore(value: 0)
        queue.async { done.signal() }
        let seconds = Double(timeout.components.seconds) + Double(timeout.components.attoseconds) / 1e18
        return done.wait(timeout: .now() + seconds) == .success
    }

    public func toMain(_ body: @escaping @MainActor @Sendable () -> Void) {
        DispatchQueue.main.async {
            MainActor.assumeIsolated { body() }
        }
    }
}
