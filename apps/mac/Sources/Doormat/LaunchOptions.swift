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
/// - `--fake-core` or `DOORMAT_CORE=fake`: the in-memory fake core instead;
///   `DOORMAT_FAKE_ROWS=N`, `DOORMAT_FAKE_ARRIVE=seconds` and
///   `DOORMAT_FAKE_ERROR=text` shape it.
/// - `--measure` or `DOORMAT_MEASURE=1`: print timings to stderr.
/// - `--bench=launch|memory|speed|show-key|snapshot`: a scripted measurement
///   (see `Bench`) on whichever core was chosen; implies `--measure` and
///   registers ⌃⌥⇧⌘F19 instead of the owner's hotkey.
struct LaunchOptions {
    var fakeCore: Bool
    var fakeRows: Int?
    var fakeArrivalEvery: Duration?
    var fakeSyncError: String?
    var database: String
    var keychain: String?
    var syncInterval: Double
    var measure: Bool
    var bench: Bench.Mode?

    init(arguments: [String] = CommandLine.arguments, environment: [String: String] = ProcessInfo.processInfo.environment) {
        let env = environment.filter { !$0.value.isEmpty }
        bench = arguments.lazy
            .compactMap { $0.hasPrefix("--bench=") ? Bench.Mode(rawValue: String($0.dropFirst("--bench=".count))) : nil }
            .first
        fakeCore = arguments.contains("--fake-core") || env["DOORMAT_CORE"] == "fake"
        fakeRows = env["DOORMAT_FAKE_ROWS"].flatMap(Int.init)
        if bench == .speed, fakeCore { fakeRows = fakeRows ?? 400 }
        fakeArrivalEvery = env["DOORMAT_FAKE_ARRIVE"].flatMap(Double.init).map { .milliseconds(Int($0 * 1000)) }
        fakeSyncError = env["DOORMAT_FAKE_ERROR"]
        database = env["DOORMAT_DB"] ?? Self.defaultDatabase
        keychain = env["DOORMAT_KEYCHAIN"]
        syncInterval = env["DOORMAT_SYNC_INTERVAL"].flatMap(Double.init).map { max(1, $0) } ?? 60
        measure = bench != nil || arguments.contains("--measure") || env["DOORMAT_MEASURE"] == "1"
    }

    /// The core's own default store.
    static var defaultDatabase: String {
        FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("Library/Application Support/Doormat/doormat.db").path
    }

    /// The core this launch runs on.
    func makeCore() -> any MailCore {
        guard fakeCore else { return CoreAdapter(path: database, keychain: keychain, interval: syncInterval) }
        return FakeMailCore(
            sample: fakeRows.map { .bulk($0) } ?? .standard,
            arrivalEvery: fakeArrivalEvery,
            syncError: fakeSyncError)
    }
}
