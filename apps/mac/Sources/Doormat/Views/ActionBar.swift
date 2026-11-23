import DoormatKit
import SwiftUI

/// The actions for the selected row, each with its key.
///
/// It depends only on whether the row is junk, so moving, opening and
/// closing never redraw it (Enter toggles; the label stays "Open", as in the
/// prototype).
struct ActionBar: View, Equatable {
    let isJunk: Bool
    let perform: (CatchUpModel.Command) -> Void

    nonisolated static func == (a: ActionBar, b: ActionBar) -> Bool {
        a.isJunk == b.isJunk
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                if isJunk {
                    Button("Seen  ⌫") { perform(.putAway) }
                        .buttonStyle(.borderedProminent)
                    Button("Not junk  I") { perform(.rescue) }
                    Button("Open  ↩") { perform(.toggleOpen) }
                } else {
                    Button("Put away  ⌫") { perform(.putAway) }
                        .buttonStyle(.borderedProminent)
                    Button("Open  ↩") { perform(.toggleOpen) }
                    Button("Erase  ⇧⌫") { perform(.erase) }
                }
                Spacer(minLength: 0)
            }
            if isJunk {
                Text("Seen junk leaves the list and is removed by itself within about 30 days.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
        .controlSize(.small)
        .padding(.horizontal, 12)
        .padding(.vertical, 9)
    }
}

/// What just happened, with "Take back" for ten seconds.
struct ToastView: View {
    let toast: CatchUpModel.Toast
    let takeBack: () -> Void

    var body: some View {
        HStack(spacing: 12) {
            Text(toast.text).lineLimit(2)
            if toast.canTakeBack {
                Button("Take back  Z", action: takeBack)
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
