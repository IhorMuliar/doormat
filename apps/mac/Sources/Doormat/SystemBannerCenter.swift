import AppKit
import DoormatKit
import UserNotifications

/// The real notification centre: `BannerCenter` over
/// `UNUserNotificationCenter`, for the owner's own build only (bundle
/// `local.doormat`). Test builds use `InMemoryBannerCenter` instead, so no
/// test ever puts a prompt or a banner on the owner's screen.
///
/// What it relies on (see `docs/knowledge/decisions/mac-notifications.md`):
/// - Local notifications need no paid developer account: an app bundle with
///   a bundle identifier, signed (ad hoc is enough) and known to Launch
///   Services. Without a signature the system answers "Notifications are not
///   allowed for this application"; that comes back as `.refused`.
/// - Buttons are `UNNotificationAction`s without `.foreground`: the system
///   tells the app in the background and brings nothing forward.
/// - `willPresent` asks for the banner even while the panel has key focus
///   (AppKit then counts the app as active), so mail is announced whatever
///   the panel shows, as in the prototype.
/// - The delegate is set when this object is made, in
///   `applicationWillFinishLaunching`, so a click that launched the app is
///   not lost; responses wait in `waiting` until `onResponse` is set.
@MainActor
final class SystemBannerCenter: NSObject, BannerCenter, UNUserNotificationCenterDelegate {
    private let center = UNUserNotificationCenter.current()
    private var waiting: [BannerResponse] = []

    var onResponse: (@MainActor (BannerResponse) -> Void)? {
        didSet { flush() }
    }

    override init() {
        super.init()
        center.delegate = self
    }

    func permission() async -> NotificationPermission {
        Self.permission(from: await center.notificationSettings())
    }

    func requestPermission() async -> NotificationPermission {
        do {
            _ = try await center.requestAuthorization(options: [.alert, .sound])
        } catch {
            return .refused(error.localizedDescription)
        }
        return await permission()
    }

    /// Registering is one-way and asynchronous inside the framework; reading
    /// the categories back makes a round trip on the same connection, so by
    /// the time it returns the system holds them and the next banner shows
    /// its buttons.
    func setCategories(_ categories: Set<BannerCategory>) async {
        center.setNotificationCategories(Set(categories.map(Self.category)))
        _ = await center.notificationCategories()
    }

    /// The user-info key holding the store's identity.
    nonisolated static let storeKey = "store"

    func add(_ banner: Banner, completion: @escaping @MainActor (String?) -> Void) {
        let content = UNMutableNotificationContent()
        content.title = banner.title
        content.subtitle = banner.subtitle
        content.body = banner.body
        content.categoryIdentifier = banner.categoryID
        content.sound = .default
        content.interruptionLevel = .active
        content.userInfo = [Self.storeKey: banner.storeID]
        let request = UNNotificationRequest(identifier: banner.id, content: content, trigger: nil)
        center.add(request) { error in
            let reason = error?.localizedDescription
            DispatchQueue.main.async { MainActor.assumeIsolated { completion(reason) } }
        }
    }

    func remove(_ ids: [String]) {
        guard !ids.isEmpty else { return }
        center.removeDeliveredNotifications(withIdentifiers: ids)
        center.removePendingNotificationRequests(withIdentifiers: ids)
    }

    func delivered() async -> [(id: String, categoryID: String, storeID: String?)] {
        await center.deliveredNotifications().map {
            ($0.request.identifier, $0.request.content.categoryIdentifier, $0.request.content.userInfo[Self.storeKey] as? String)
        }
    }

    // MARK: UNUserNotificationCenterDelegate

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, willPresent notification: UNNotification
    ) async -> UNNotificationPresentationOptions {
        [.banner, .list, .sound]
    }

    nonisolated func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse) async {
        let id = response.notification.request.identifier
        let store = response.notification.request.content.userInfo[Self.storeKey] as? String
        let kind: BannerResponse.Kind = switch response.actionIdentifier {
        case UNNotificationDefaultActionIdentifier: .open
        case UNNotificationDismissActionIdentifier: .dismiss
        default: .action(response.actionIdentifier)
        }
        await MainActor.run { self.deliver(BannerResponse(bannerID: id, kind: kind, storeID: store)) }
    }

    // MARK: Private

    private func deliver(_ response: BannerResponse) {
        waiting.append(response)
        flush()
    }

    private func flush() {
        guard let onResponse, !waiting.isEmpty else { return }
        let pending = waiting
        waiting = []
        for response in pending { onResponse(response) }
    }

    private static func category(_ c: BannerCategory) -> UNNotificationCategory {
        UNNotificationCategory(
            identifier: c.id,
            actions: c.actions.map { UNNotificationAction(identifier: $0.id, title: $0.title, options: []) },
            intentIdentifiers: [],
            options: [.customDismissAction])
    }

    static func permission(from settings: UNNotificationSettings) -> NotificationPermission {
        switch settings.authorizationStatus {
        case .notDetermined: return .notDetermined
        case .denied: return .denied
        case .authorized, .provisional, .ephemeral:
            return settings.alertStyle == .none ? .bannersOff : .allowed
        @unknown default: return .denied
        }
    }

    /// System Settings › Notifications › this app (the URL System Settings
    /// itself handles on macOS 26).
    static func openSettings() {
        let id = Bundle.main.bundleIdentifier ?? "local.doormat"
        let query = id.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed) ?? id
        if let url = URL(string: "x-apple.systempreferences:com.apple.Notifications-Settings.extension?id=\(query)") {
            NSWorkspace.shared.open(url)
        }
    }
}
