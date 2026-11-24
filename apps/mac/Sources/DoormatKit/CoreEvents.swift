import Foundation
import Synchronization

/// Takes the core's callbacks on its sync thread and hands them to the list
/// model on the main thread, once per burst.
///
/// A sync pass can report many changes and state flips in a row; each would
/// otherwise queue its own main-thread hop and reload. Here a change that
/// arrives while one is already on its way is dropped (the reload it
/// triggers reads everything anyway), and only the latest state is kept.
/// The reload itself keeps the selection on the same message and is thrown
/// away if a key press changed the list meanwhile (see `CatchUpModel`).
///
/// Arrivals are never coalesced: each call is one batch the core reports
/// exactly once, so each is handed on whole, with the moment it was heard
/// (to measure how long it takes to reach the notification centre).
final class CoreEvents: Sendable {
    private struct Pending {
        var change = false
        var state: SyncState?
    }

    private weak let model: CatchUpModel?
    private let worker: any CoreWorker
    private let pending = Mutex(Pending())

    init(model: CatchUpModel, worker: any CoreWorker) {
        self.model = model
        self.worker = worker
    }

    /// The core's `onChange`, on any thread.
    @Sendable func changed() {
        let first = pending.withLock { p in
            defer { p.change = true }
            return !p.change
        }
        guard first else { return }
        worker.toMain { [self] in
            pending.withLock { $0.change = false }
            model?.coreChanged()
        }
    }

    /// The core's `onArrival`, on any thread.
    @Sendable func arrived(_ rows: [MailRow]) {
        let heard = ProcessInfo.processInfo.systemUptime
        worker.toMain { [self] in
            model?.arrived(rows, heardAt: heard)
        }
    }

    /// The core's `onFile`, on any thread: to every part that listens.
    @Sendable func file(_ id: Int64, _ outcome: FileOutcome) {
        worker.toMain { [self] in model?.feed.file(id, outcome) }
    }

    /// The core's `onOutgoing`, on any thread: to every part that listens.
    @Sendable func outgoing(_ id: Int64, _ state: OutgoingState) {
        worker.toMain { [self] in model?.feed.outgoing(id, state) }
    }

    /// The core's `onState`, on any thread.
    @Sendable func state(_ state: SyncState) {
        let first = pending.withLock { p in
            defer { p.state = state }
            return p.state == nil
        }
        guard first else { return }
        worker.toMain { [self] in
            if let latest = pending.withLock({ p -> SyncState? in defer { p.state = nil }; return p.state }) {
                model?.setSyncState(latest)
            }
        }
    }
}

extension SyncState {
    /// The core's sync error while the store has no account at all.
    public static let noAccount = "No account yet"
}
