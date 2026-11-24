import DoormatKit
import SwiftUI

// The SwiftUI parts of the panel. Each `...Host` reads from the model only
// what its part draws, so a change redraws that part alone; `PanelContentView`
// lays them out around the AppKit list. The caption and the action bar,
// which change with every switch of part, are AppKit (`CaptionView`,
// `ActionBarView`).

/// The empty state, or what went wrong reading the list, in place of the
/// list (which `PanelContentView` hides then).
struct EmptyStateHost: View {
    let model: CatchUpModel

    var body: some View {
        if let problem = model.loadProblem {
            PlainMessage(text: problem)
        } else if model.rows.isEmpty && model.needsAccount {
            NoAccountMessage()
        } else if model.hasLoaded && model.rows.isEmpty {
            PlainMessage(text: "Nothing on the mat.")
        }
    }
}

/// First run: the store has no account yet. Setting one up inside the
/// window comes later; for now the terminal command, which the window
/// notices by itself (the next sync pass, at most a minute, or at once when
/// the panel is opened).
struct NoAccountMessage: View {
    var body: some View {
        VStack(spacing: 10) {
            Text("No mail account yet.")
            Text("Add one in Terminal:")
                .foregroundStyle(.secondary)
            Text(verbatim: "doormat account add --address you@example.com --url https://mail.example.com")
                .font(.system(.callout, design: .monospaced))
                .textSelection(.enabled)
                .multilineTextAlignment(.center)
            Text("This window picks it up by itself within a minute.")
                .foregroundStyle(.secondary)
        }
        .multilineTextAlignment(.center)
        .padding(24)
    }
}

/// The toast after an action, while it lasts (any part's).
struct ToastHost: View {
    let router: PanelModel

    var body: some View {
        if let toast = router.toaster.toast {
            ToastView(toast: toast) { router.handle(.takeBack) }
        }
    }
}

/// A centred line in place of the list: the empty state or a core problem.
struct PlainMessage: View {
    let text: String

    var body: some View {
        Text(text)
            .foregroundStyle(.secondary)
            .multilineTextAlignment(.center)
            .padding(24)
    }
}
