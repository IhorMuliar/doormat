import Foundation
import Observation

/// The short message at the bottom of the panel after an action.
public struct Toast: Equatable, Sendable {
    public let serial: Int
    public let text: String
    /// Offer the "Take back" button. Z works whether or not it is offered.
    public let canTakeBack: Bool
}

/// The panel's one toast, shared by every part (the list, the board,
/// search, writing): a newer toast replaces the one showing, and each goes
/// by itself after `duration`.
@MainActor
@Observable
public final class Toaster {
    public private(set) var toast: Toast?

    /// How long a toast, and the "Take back" it offers, stays.
    @ObservationIgnored public let duration: Duration
    @ObservationIgnored private var serial = 0
    @ObservationIgnored private var task: Task<Void, Never>?

    /// - Parameter duration: how long a toast (and its "Take back") stays.
    public init(duration: Duration = .seconds(10)) {
        self.duration = duration
    }

    public func show(_ text: String, canTakeBack: Bool) {
        serial += 1
        let serial = self.serial
        toast = Toast(serial: serial, text: text, canTakeBack: canTakeBack)
        task?.cancel()
        let duration = self.duration
        task = Task { [weak self] in
            try? await Task.sleep(for: duration)
            guard !Task.isCancelled, let self, self.toast?.serial == serial else { return }
            self.toast = nil
        }
    }

    public func dismiss() {
        task?.cancel()
        toast = nil
    }
}
