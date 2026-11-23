import DoormatKit
import SwiftUI

/// The actions for the selected row, each with its key.
///
/// It depends only on the kind of row (junk or not, with a code or not) and
/// whether it is the letter a notification opened, so moving, opening and
/// closing never redraw it (Enter toggles; the label stays "Open", as in the
/// prototype). The single letter's bar is the prototype's `fromNotif` one:
/// copy-and-put-away first when there is a code, no Open.
struct ActionBar: View, Equatable {
    let isJunk: Bool
    let hasCode: Bool
    let single: Bool
    let perform: (CatchUpModel.Command) -> Void

    nonisolated static func == (a: ActionBar, b: ActionBar) -> Bool {
        a.isJunk == b.isJunk && a.hasCode == b.hasCode && a.single == b.single
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                if isJunk {
                    Button("Seen  ⌫") { perform(.putAway) }
                        .buttonStyle(.borderedProminent)
                    Button("Not junk  I") { perform(.rescue) }
                    Button("Open  ↩") { perform(.toggleOpen) }
                } else if single {
                    if hasCode {
                        Button("Copy code and put away  C") { perform(.copyCode) }
                            .buttonStyle(.borderedProminent)
                        Button("Put away  ⌫") { perform(.putAway) }
                    } else {
                        Button("Put away  ⌫") { perform(.putAway) }
                            .buttonStyle(.borderedProminent)
                    }
                    Button("Erase  ⇧⌫") { perform(.erase) }
                } else {
                    Button("Put away  ⌫") { perform(.putAway) }
                        .buttonStyle(.borderedProminent)
                    Button("Open  ↩") { perform(.toggleOpen) }
                    if hasCode { Button("Copy code  C") { perform(.copyCode) } }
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
