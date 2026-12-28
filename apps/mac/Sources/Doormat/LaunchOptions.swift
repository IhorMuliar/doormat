import CoreBridge
import DoormatKit
import Foundation

/// What the app was asked to run on and whether to measure, read once from
/// the command line and the environment.
///
/// - By default the real core, on `~/Library/Application Support/Doormat/doormat.db`
///   (the core's and the CLI's default), with passwords in the login keychain.
/// - `DOORMAT_DB=path`: another store. `DOORMAT_KEYCHAIN=path`: passwords
///   from that keychain file instead (development; never the login one).
/// - `DOORMAT_SYNC_INTERVAL=seconds`: time between sync passes (default 60).
/// - `DOORMAT_CACHES=path`: the caches folder for downloaded files instead of
///   the app's own (`~/Library/Caches/Doormat` for the owner's build,
///   `~/Library/Caches/<bundle id>` for any other, so the test build never
///   shares the owner's).
/// - `DOORMAT_LOGS=path`: write the health line and the errors there (see
///   `HealthLog`); the owner's build does without it, any other only with it.
///   `DOORMAT_HEALTH_INTERVAL=seconds`: time between two lines (default 3600).
/// - `--fake-core` or `DOORMAT_CORE=fake`: the in-memory fake core instead;
///   `DOORMAT_FAKE_ROWS=N`, `DOORMAT_FAKE_ARRIVE=seconds`,
///   `DOORMAT_FAKE_ARRIVE_BATCH=N` (letters per arrival) and
///   `DOORMAT_FAKE_ERROR=text` shape it.
/// - `--fake-notifications` or `DOORMAT_FAKE_NOTIFICATIONS=1`: the in-memory
///   notification centre and login item instead of the system's;
///   `DOORMAT_FAKE_PERMISSION=allowed|denied|banners-off|not-determined`
///   sets what it answers.
///
/// The system's notification centre, the login item and the owner's hotkey
/// are used only by the owner's build: bundle identifier `local.doormat`,
/// no `--fake-notifications`, no bench (`systemIntegration`). Any other
/// bundle (the test build, `local.doormat.test`) gets the in-memory centre
/// and login item and the test hotkey ⌃⌥⇧⌘F19, and never opens the default
/// store: without `DOORMAT_DB` it runs on the fake core. So a test run can
/// never prompt, post a banner, add a login item, take ⌃⌥M or touch the
/// owner's mail.
/// - `--measure` or `DOORMAT_MEASURE=1`: print timings to stderr.
/// - `--bench=launch|memory|speed|show-key|snapshot`: a scripted measurement
///   (see `Bench`) on whichever core was chosen; implies `--measure` and
///   registers ⌃⌥⇧⌘F19 instead of the owner's hotkey.
struct LaunchOptions {
    var fakeCore: Bool
    var fakeRows: Int?
    var fakeArrivalEvery: Duration?
    var fakeArrivalBatch: Int
    var fakeSyncError: String?
    var fakePermission: NotificationPermission
    /// The owner's build, on the system's services (see above).
    var systemIntegration: Bool
    var database: String
    var keychain: String?
    var syncInterval: Double
    var caches: String
    /// Where the health line and the errors go; nil keeps neither.
    var logs: String?
    /// Seconds between two health lines.
    var healthInterval: Double
    var measure: Bool
    var bench: Bench.Mode?

    /// The owner's build's bundle identifier.
    static let ownerBundleID = "local.doormat"

    init(arguments: [String] = CommandLine.arguments, environment: [String: String] = ProcessInfo.processInfo.environment,
         bundleID: String? = Bundle.main.bundleIdentifier) {
        let env = environment.filter { !$0.value.isEmpty }
        bench = arguments.lazy
            .compactMap { $0.hasPrefix("--bench=") ? Bench.Mode(rawValue: String($0.dropFirst("--bench=".count))) : nil }
            .first
        let fakeNotifications = arguments.contains("--fake-notifications") || env["DOORMAT_FAKE_NOTIFICATIONS"] == "1"
        systemIntegration = bundleID == Self.ownerBundleID && !fakeNotifications && bench == nil
        fakeCore = arguments.contains("--fake-core") || env["DOORMAT_CORE"] == "fake"
            || (bundleID != Self.ownerBundleID && env["DOORMAT_DB"] == nil)
        fakeRows = env["DOORMAT_FAKE_ROWS"].flatMap(Int.init)
        if bench == .speed, fakeCore { fakeRows = fakeRows ?? 400 }
        fakeArrivalEvery = env["DOORMAT_FAKE_ARRIVE"].flatMap(Double.init).map { .milliseconds(Int($0 * 1000)) }
        fakeArrivalBatch = env["DOORMAT_FAKE_ARRIVE_BATCH"].flatMap(Int.init) ?? 1
        fakeSyncError = env["DOORMAT_FAKE_ERROR"]
        fakePermission = switch env["DOORMAT_FAKE_PERMISSION"] {
        case "denied": .denied
        case "banners-off": .bannersOff
        case "not-determined": .notDetermined
        default: .allowed
        }
        database = env["DOORMAT_DB"] ?? Self.defaultDatabase
        keychain = env["DOORMAT_KEYCHAIN"]
        syncInterval = env["DOORMAT_SYNC_INTERVAL"].flatMap(Double.init).map { max(1, $0) } ?? 60
        caches = env["DOORMAT_CACHES"] ?? Self.cachesFolder(bundleID: bundleID)
        logs = env["DOORMAT_LOGS"] ?? (systemIntegration ? Self.logsFolder : nil)
        healthInterval = env["DOORMAT_HEALTH_INTERVAL"].flatMap(Double.init).map { max(1, $0) } ?? 3600
        measure = bench != nil || arguments.contains("--measure") || env["DOORMAT_MEASURE"] == "1"
    }

    /// The core's own default store.
    static var defaultDatabase: String {
        FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("Library/Application Support/Doormat/doormat.db").path
    }

    static var logsFolder: String {
        FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Library/Logs/Doormat").path
    }

    /// The app's own caches folder: the core's default for the owner's
    /// build, one named after the bundle for any other.
    static func cachesFolder(bundleID: String?) -> String {
        let library = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first
            ?? FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Library/Caches")
        let name = bundleID == ownerBundleID ? "Doormat" : (bundleID ?? "local.doormat.unbundled")
        return library.appendingPathComponent(name).path
    }

    /// The core this launch runs on.
    func makeCore() -> any MailCore {
        guard fakeCore else {
            return CoreAdapter(path: database, keychain: keychain, interval: syncInterval, caches: caches)
        }
        return FakeMailCore(
            sample: fakeRows.map { .bulk($0) } ?? .desk,
            arrivalEvery: fakeArrivalEvery,
            arrivalBatch: fakeArrivalBatch,
            syncError: fakeSyncError)
    }
}
