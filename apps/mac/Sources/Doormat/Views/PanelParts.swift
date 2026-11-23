import DoormatKit
import SwiftUI

// The SwiftUI parts of the panel. Each `...Host` reads from the model only
// what its part draws, so a change redraws that part alone; `PanelContentView`
// lays them out around the AppKit list.

/// The empty state, or what went wrong reading the list, in place of the
/// list (which `PanelContentView` hides then).
struct EmptyStateHost: View {
    let model: CatchUpModel

    var body: some View {
        if let problem = model.loadProblem {
            PlainMessage(text: problem)
        } else if model.hasLoaded && model.rows.isEmpty {
            PlainMessage(text: "Nothing on the mat.")
        }
    }
}

/// The caption: how much is on the mat and any sync problem.
struct CaptionHost: View {
    let model: CatchUpModel

    var body: some View {
        CaptionBar(count: model.counts.inbox, problem: model.syncProblem)
    }
}

/// The toast after an action, while it lasts.
struct ToastHost: View {
    let model: CatchUpModel

    var body: some View {
        if let toast = model.toast {
            ToastView(toast: toast) { model.handle(.takeBack) }
        }
    }
}

/// The action bar for the selected row; it only redraws when the kind of
/// row (mat or junk) changes, not on every move.
struct ActionBarHost: View {
    let model: CatchUpModel

    var body: some View {
        if let row = model.selectedRow {
            Divider()
            ActionBar(isJunk: row.place == .junk) { model.handle($0) }
                .equatable()
        }
    }
}

/// "On the mat · 3", a sync problem if there is one, and the Esc hint.
struct CaptionBar: View {
    let count: Int
    let problem: String?

    var body: some View {
        HStack(spacing: 10) {
            Text(count > 0 ? "On the mat · \(count)" : "Nothing on the mat")
                .fontWeight(.semibold)
            Spacer(minLength: 8)
            if let problem {
                Label(problem, systemImage: "exclamationmark.triangle")
                    .lineLimit(1)
                    .help(problem)
            }
            KeyHint(key: "esc", label: "hide")
        }
        .font(.caption)
        .foregroundStyle(.secondary)
        .padding(.horizontal, 14)
        .frame(height: 32)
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

/// A key and what it does, in the secondary style of the caption.
struct KeyHint: View {
    let key: String
    let label: String

    var body: some View {
        Text("\(Text(key).fontWeight(.medium)) \(label)")
    }
}
