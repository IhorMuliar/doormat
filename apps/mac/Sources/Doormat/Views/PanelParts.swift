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

/// The caption: how much is on the mat (or "New mail" over a letter a
/// notification opened, or the caption of the part on screen), any sync
/// problem, and whether new mail is silent.
struct CaptionHost: View {
    let router: PanelModel
    let announcer: MailAnnouncer

    var body: some View {
        let model = router.list
        let part = router.caption
        CaptionBar(title: part?.title ?? (model.single != nil ? "New mail" : nil), count: model.counts.inbox,
                   problem: model.listProblem ?? model.syncProblem,
                   silent: announcer.permission.silent ? Self.silence(announcer.permission) : nil,
                   escape: part?.escape ?? "hide")
    }

    private static func silence(_ permission: NotificationPermission) -> String {
        switch permission {
        case .bannersOff: "Banners are off: new mail is silent"
        case .refused: "macOS refused notifications: new mail is silent"
        default: "Notifications are off: new mail is silent"
        }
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

/// The action bar for what is on screen; it only redraws when its buttons
/// change (the kind of row, not every move).
struct ActionBarHost: View {
    let router: PanelModel

    var body: some View {
        let set = router.actions
        if !set.actions.isEmpty || set.note != nil {
            Divider()
            ActionBar(set: set) { router.handle($0) }
                .equatable()
        }
    }
}

/// "On the mat · 3", a sync problem if there is one, that new mail is
/// silent (with the way to System Settings), and the Esc hint.
struct CaptionBar: View {
    /// Instead of the count (the single letter's "New mail").
    let title: String?
    let count: Int
    let problem: String?
    /// Why banners do not appear, when they do not.
    let silent: String?
    /// What Esc does here ("hide", "back", "clear", "cancel").
    var escape: String = "hide"

    var body: some View {
        HStack(spacing: 10) {
            Text(title ?? (count > 0 ? "On the mat · \(count)" : "Nothing on the mat"))
                .fontWeight(.semibold)
            Spacer(minLength: 8)
            if let problem {
                Label(problem, systemImage: "exclamationmark.triangle")
                    .lineLimit(1)
                    .help(problem)
            }
            if let silent {
                Label("New mail is silent", systemImage: "bell.slash")
                    .lineLimit(1)
                    .help(silent)
                Button("Settings…") { SystemBannerCenter.openSettings() }
                    .buttonStyle(.link)
                    .help("Open System Settings › Notifications › Doormat")
            }
            KeyHint(key: "Esc", label: escape)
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
