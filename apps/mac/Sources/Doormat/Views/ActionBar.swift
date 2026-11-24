import DoormatKit
import SwiftUI

/// The buttons for what is on screen, each with its key as the prototype
/// writes it ("Put away ⌫", "Open Enter"; a button without a key, such as
/// "Junk again · 3", has none), and a note under them: the list's (see
/// `ListActions`), or those of the part on screen.
///
/// It depends only on the set of buttons, so moving, opening and closing
/// never redraw it (Enter toggles; the label stays "Open", as in the
/// prototype).
struct ActionBar: View, Equatable {
    let set: ActionSet
    let perform: (PanelCommand) -> Void

    nonisolated static func == (a: ActionBar, b: ActionBar) -> Bool {
        a.set == b.set
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                ForEach(set.actions) { action in
                    if action.prominent {
                        Button { perform(action.command) } label: { ActionLabel(title: action.title, key: action.key) }
                            .buttonStyle(.borderedProminent)
                    } else {
                        Button { perform(action.command) } label: { ActionLabel(title: action.title, key: action.key) }
                    }
                }
                Spacer(minLength: 0)
            }
            if let note = set.note {
                Text(note)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
        .controlSize(.small)
        .padding(.horizontal, 12)
        .padding(.vertical, 9)
    }
}

/// A button's title and, after it, its key in the key-cap style (the
/// prototype's `<kbd>`).
struct ActionLabel: View {
    let title: String
    let key: String?

    var body: some View {
        if let key {
            Text("\(title) \(Text(key).font(.caption.monospaced()).foregroundStyle(.secondary))")
        } else {
            Text(title)
        }
    }
}

/// What just happened, with "Take back" for ten seconds.
struct ToastView: View {
    let toast: Toast
    let takeBack: () -> Void

    var body: some View {
        HStack(spacing: 12) {
            Text(toast.text).lineLimit(2)
            if toast.canTakeBack {
                Button(action: takeBack) { ActionLabel(title: "Take back", key: "Z") }
                    .controlSize(.small)
            }
        }
        .font(.callout)
        .padding(.horizontal, 12)
        .padding(.vertical, 7)
        .background(Color(nsColor: .windowBackgroundColor), in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(.separator))
        .shadow(color: .black.opacity(0.15), radius: 6, y: 2)
    }
}
