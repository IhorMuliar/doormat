import Foundation

// The notification centre as the window sees it: a small protocol over
// UNUserNotificationCenter, so everything about banners (content, actions,
// the batch rule, withdrawal, action handling) is decided and tested here,
// without the system. The app has the real centre; tests and test builds
// (`--fake-notifications`) use `InMemoryBannerCenter`, which never shows
// anything on screen and never asks for permission.

/// One banner as handed to the system.
public struct Banner: Equatable, Sendable {
    /// The request identifier: `mail-<message id>`, or `batch-<id>-<id>…`
    /// with every message of the batch (so a restart can still tell when
    /// they are all handled).
    public var id: String
    public var title: String
    public var subtitle: String
    public var body: String
    /// Which `BannerCategory` gives its actions.
    public var categoryID: String
}

/// A button on a banner. Without `.foreground` (never set here) the system
/// runs it in the background: the app is told, nothing comes forward.
public struct BannerAction: Hashable, Sendable {
    public var id: String
    public var title: String
}

/// A kind of banner and its buttons, most important first: the system shows
/// as many as fit and puts the rest under its "Options" menu.
public struct BannerCategory: Hashable, Sendable {
    public var id: String
    public var actions: [BannerAction]
}

/// What the owner did with a banner.
public struct BannerResponse: Equatable, Sendable {
    public enum Kind: Equatable, Sendable {
        /// The banner itself was clicked.
        case open
        /// Closed or cleared without acting.
        case dismiss
        /// One of its buttons, by `BannerAction.id`.
        case action(String)
    }
    public var bannerID: String
    public var kind: Kind

    public init(bannerID: String, kind: Kind) {
        self.bannerID = bannerID
        self.kind = kind
    }
}

/// Whether banners reach the screen.
public enum NotificationPermission: Equatable, Sendable {
    /// Never asked (first launch).
    case notDetermined
    case allowed
    /// The owner said no, or turned notifications off in System Settings.
    case denied
    /// Allowed, but with the style set to None: nothing appears on screen.
    case bannersOff
    /// The system refused the app itself (an unsigned or unregistered
    /// bundle gets "Notifications are not allowed for this application").
    case refused(String)

    /// New mail would arrive silently.
    public var silent: Bool {
        switch self {
        case .allowed, .notDetermined: false
        case .denied, .bannersOff, .refused: true
        }
    }
}

/// The notification centre. Main-actor bound: every call is cheap or
/// asynchronous, and responses are delivered on the main actor.
@MainActor
public protocol BannerCenter: AnyObject {
    /// The current setting, without asking anything.
    func permission() async -> NotificationPermission
    /// Asks the owner (the system's prompt, once per bundle identifier),
    /// then reports the setting.
    func requestPermission() async -> NotificationPermission
    /// Registers every category (replacing the previous set) and returns once
    /// the system holds them, so a banner added next shows its buttons.
    func setCategories(_ categories: Set<BannerCategory>) async
    /// Hands one banner to the system; `failed` is told if it refused it.
    func add(_ banner: Banner, failed: @escaping @MainActor (String) -> Void)
    /// Withdraws banners, on screen or in Notification Center.
    func remove(_ ids: [String])
    /// The banners the system still holds (on screen or in Notification
    /// Center), with their categories, e.g. from before a restart.
    func delivered() async -> [(id: String, categoryID: String)]
    /// Where responses go; responses that came before it was set (the click
    /// that launched the app) are delivered as soon as it is.
    var onResponse: (@MainActor (BannerResponse) -> Void)? { get set }
}

/// What goes on a banner, and the batch rule. Pure, so it is tested.
public enum BannerRules {
    /// One arrivals call with more than this many messages is announced by
    /// one summary banner instead of one banner each (a pass after a night
    /// away brings the whole batch at once).
    public static let batchThreshold = 3
    /// How many senders the summary names.
    public static let summarySenders = 3

    public static let letterCategory = "mail"
    public static let codeCategoryPrefix = "mail.code:"
    public static let batchCategory = "batch"
    public static let putAwayAction = "put-away"
    public static let copyActionPrefix = "copy:"

    public static func letterID(_ messageID: Int64) -> String { "mail-\(messageID)" }
    public static func batchID(_ messageIDs: [Int64]) -> String {
        "batch-" + messageIDs.map(String.init).joined(separator: "-")
    }

    /// The messages a summary banner stands for.
    public static func messageIDs(ofBatch bannerID: String) -> [Int64]? {
        guard bannerID.hasPrefix("batch-") else { return nil }
        let ids = bannerID.dropFirst(6).split(separator: "-").compactMap { Int64($0) }
        return ids.isEmpty ? nil : ids
    }

    /// The message a letter banner stands for.
    public static func messageID(ofLetter bannerID: String) -> Int64? {
        bannerID.hasPrefix("mail-") ? Int64(bannerID.dropFirst(5)) : nil
    }

    /// The code a banner's category carries (`mail.code:<code>`).
    public static func code(ofCategory categoryID: String) -> String? {
        categoryID.hasPrefix(codeCategoryPrefix) ? String(categoryID.dropFirst(codeCategoryPrefix.count)) : nil
    }

    /// The banner for one message: the sender as title, the subject, then
    /// the first line of the preview. A code leads the body, so it can be
    /// read on the banner itself before any button is touched.
    public static func letter(_ row: MailRow) -> Banner {
        let sender = row.senderName.isEmpty ? row.senderEmail : row.senderName
        let line = firstLine(row.preview)
        var body = line
        if let code = row.code { body = line.isEmpty ? "Code \(code)" : "Code \(code) · \(line)" }
        return Banner(
            id: letterID(row.id), title: sender,
            subtitle: row.subject.isEmpty ? "(no subject)" : row.subject,
            body: clip(body, 240),
            categoryID: row.code.map { codeCategoryPrefix + $0 } ?? letterCategory)
    }

    /// The summary for a batch: "7 new messages", from the first few senders
    /// (each named once, newest first). It has no buttons: clearing a batch
    /// in one action is rejected in the spec, so it only opens the list.
    public static func batch(_ rows: [MailRow]) -> Banner {
        var names: [String] = []
        for row in rows {
            let name = row.senderName.isEmpty ? row.senderEmail : row.senderName
            if !names.contains(name) { names.append(name) }
        }
        let shown = names.prefix(summarySenders).joined(separator: ", ")
        let others = names.count - min(names.count, summarySenders)
        let body = others == 0 ? "From \(shown)" : "From \(shown) and \(others) \(others == 1 ? "other" : "others")"
        return Banner(id: batchID(rows.map(\.id)), title: "\(rows.count) new messages", subtitle: "",
                      body: clip(body, 240), categoryID: batchCategory)
    }

    /// The categories behind a set of banners. A code's button carries the
    /// code in its title ("Copy 482913 and put away"), and the system takes
    /// button titles from the category, so each code has its own category.
    public static func categories(for categoryIDs: some Sequence<String>) -> Set<BannerCategory> {
        var set: Set<BannerCategory> = [
            BannerCategory(id: letterCategory, actions: [BannerAction(id: putAwayAction, title: "Put away")]),
            BannerCategory(id: batchCategory, actions: []),
        ]
        for id in categoryIDs {
            guard let code = code(ofCategory: id) else { continue }
            set.insert(BannerCategory(id: id, actions: [
                BannerAction(id: copyActionPrefix + code, title: "Copy \(code) and put away"),
                BannerAction(id: putAwayAction + ":" + code, title: "Put away"),
            ]))
        }
        return set
    }

    /// What a button does: put the message away, copying `code` first.
    public static func meaning(ofAction id: String) -> (putAway: Bool, copying: String?)? {
        if id.hasPrefix(copyActionPrefix) { return (true, String(id.dropFirst(copyActionPrefix.count))) }
        if id == putAwayAction || id.hasPrefix(putAwayAction + ":") { return (true, nil) }
        return nil
    }

    static func firstLine(_ text: String) -> String {
        let line = text.split(whereSeparator: \.isNewline).first.map(String.init) ?? ""
        return line.trimmingCharacters(in: .whitespaces)
    }

    static func clip(_ text: String, _ limit: Int) -> String {
        text.count <= limit ? text : String(text.prefix(limit - 1)) + "…"
    }
}

/// A notification centre that keeps everything in memory and shows nothing:
/// for the model's tests, and for test builds (`--fake-notifications`), so a
/// test run never puts a prompt or a banner on the owner's screen. It holds
/// what the system would: the categories, the banners on screen, and every
/// request in order; `respond` plays the owner pressing a button.
@MainActor
public final class InMemoryBannerCenter: BannerCenter {
    public var permissionValue: NotificationPermission
    /// What `requestPermission` turns a `.notDetermined` into.
    public var answer: NotificationPermission
    public private(set) var requests = 0
    public private(set) var categories: Set<BannerCategory> = []
    /// Every banner ever added, in order.
    public private(set) var added: [Banner] = []
    /// The banners the system would still hold, by id.
    public private(set) var shown: [String: Banner] = [:]
    public private(set) var removed: [String] = []
    /// Banners added while permission was not allowed are refused, as the
    /// system does.
    public private(set) var refused: [Banner] = []
    public var onResponse: (@MainActor (BannerResponse) -> Void)? {
        didSet { flush() }
    }
    private var waitingResponses: [BannerResponse] = []

    public init(permission: NotificationPermission = .allowed, answer: NotificationPermission = .allowed) {
        permissionValue = permission
        self.answer = answer
    }

    public func permission() async -> NotificationPermission { permissionValue }

    public func requestPermission() async -> NotificationPermission {
        requests += 1
        if permissionValue == .notDetermined { permissionValue = answer }
        return permissionValue
    }

    /// Kept only while notifications are allowed, as the system does
    /// (macOS 26.7 reads back no categories for an app that may not notify).
    public func setCategories(_ categories: Set<BannerCategory>) async {
        self.categories = permissionValue == .allowed ? categories : []
    }

    public func add(_ banner: Banner, failed: @escaping @MainActor (String) -> Void) {
        guard permissionValue == .allowed else {
            refused.append(banner)
            return failed("Notifications are not allowed for this application")
        }
        added.append(banner)
        shown[banner.id] = banner
    }

    public func remove(_ ids: [String]) {
        for id in ids where shown.removeValue(forKey: id) != nil { removed.append(id) }
    }

    public func delivered() async -> [(id: String, categoryID: String)] {
        shown.values.sorted { $0.id < $1.id }.map { ($0.id, $0.categoryID) }
    }

    /// A banner the system kept from before (to test a restart).
    public func keep(_ banner: Banner) { shown[banner.id] = banner }

    /// The owner acts on a banner: the system takes it off the screen and
    /// tells the app, as it does for a click or a button.
    public func respond(_ response: BannerResponse) {
        shown[response.bannerID] = nil
        waitingResponses.append(response)
        flush()
    }

    /// The buttons a banner shows, from its category.
    public func actions(of bannerID: String) -> [BannerAction] {
        guard let banner = shown[bannerID] ?? added.last(where: { $0.id == bannerID }) else { return [] }
        return categories.first { $0.id == banner.categoryID }?.actions ?? []
    }

    private func flush() {
        guard let onResponse, !waitingResponses.isEmpty else { return }
        let pending = waitingResponses
        waitingResponses = []
        for response in pending { onResponse(response) }
    }
}
