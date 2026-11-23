import AppKit
import ServiceManagement

/// Opening Doormat at login, since banners need the app running.
///
/// `SMAppService.mainApp` registers the app bundle itself with Background
/// Task Management: no helper, no plist. It works for an ad-hoc-signed app
/// on macOS 26 (tested elsewhere on 26.6 through a rebuild and a move; see
/// `docs/knowledge/decisions/mac-notifications.md`), the item follows the
/// bundle when it moves, and the app can read its true status. The owner
/// sees it in System Settings › General › Login Items & Extensions, under
/// "Open at Login", as "Doormat", and macOS posts its own "Login Item Added"
/// notice the first time.
///
/// On by default: registered once, at the first launch from `/Applications`
/// or `~/Applications` (never from a build folder), remembered in the
/// `LoginItemSetUp` default, and never again on its own, so turning it off
/// in the menu or in System Settings sticks.
@MainActor
protocol LoginItem: AnyObject {
    var state: LoginItemState { get }
    func setEnabled(_ on: Bool) throws
    /// The first-launch default (see above).
    func setUpOnFirstLaunch()
    /// System Settings › Login Items, for a registration waiting for approval.
    func openSettings()
}

enum LoginItemState: Equatable {
    case on, off
    /// Registered, but switched off in System Settings until the owner allows it.
    case needsApproval
}

@MainActor
final class SystemLoginItem: LoginItem {
    private static let setUpKey = "LoginItemSetUp"
    private var service: SMAppService { .mainApp }

    var state: LoginItemState {
        switch service.status {
        case .enabled: .on
        case .requiresApproval: .needsApproval
        case .notRegistered, .notFound: .off
        @unknown default: .off
        }
    }

    func setEnabled(_ on: Bool) throws {
        if on { try service.register() } else { try service.unregister() }
        UserDefaults.standard.set(true, forKey: Self.setUpKey)
    }

    func setUpOnFirstLaunch() {
        let defaults = UserDefaults.standard
        guard !defaults.bool(forKey: Self.setUpKey), Self.isInstalled else { return }
        do {
            try service.register()
            defaults.set(true, forKey: Self.setUpKey)
        } catch {
            // Left unset: the next launch tries again.
            FileHandle.standardError.write(Data("doormat: could not add the login item: \(error.localizedDescription)\n".utf8))
        }
    }

    func openSettings() { SMAppService.openSystemSettingsLoginItems() }

    /// Run from an Applications folder, not from a build folder.
    private static var isInstalled: Bool {
        let folder = Bundle.main.bundleURL.deletingLastPathComponent().standardizedFileURL.path
        let home = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Applications").standardizedFileURL.path
        return folder == "/Applications" || folder == home
    }
}

/// The login item of a test build: remembered in memory only, so a test run
/// never adds a login item to the owner's Mac.
@MainActor
final class InMemoryLoginItem: LoginItem {
    private(set) var state: LoginItemState = .on
    func setEnabled(_ on: Bool) throws { state = on ? .on : .off }
    func setUpOnFirstLaunch() {}
    func openSettings() {}
}
