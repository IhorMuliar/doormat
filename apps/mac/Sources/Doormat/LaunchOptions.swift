import DoormatKit
import Foundation

/// What the app was asked to run on and whether to measure, read once from
/// the command line and the environment.
///
/// - `--fake-core` or `DOORMAT_CORE=fake`: run on the in-memory fake core.
/// - `DOORMAT_FAKE_ROWS=N`: the fake starts with N generic letters instead of
///   the morning sample.
/// - `DOORMAT_FAKE_ARRIVE=seconds`: the fake receives a letter on that interval.
/// - `DOORMAT_FAKE_ERROR=text`: the fake reports that sync problem.
/// - `--measure` or `DOORMAT_MEASURE=1`: print timings of every hotkey show and
///   key press to stderr.
/// - `--bench=launch|memory|speed|show-key|snapshot`: run a scripted
///   measurement on the fake core (see `Bench`); implies `--fake-core` and
///   `--measure`, and registers ⌃⌥⇧⌘F19 instead of the owner's hotkey.
struct LaunchOptions {
    var fakeCore: Bool
    var fakeRows: Int?
    var fakeArrivalEvery: Duration?
    var fakeSyncError: String?
    var measure: Bool
    var bench: Bench.Mode?

    init(arguments: [String] = CommandLine.arguments, environment: [String: String] = ProcessInfo.processInfo.environment) {
        bench = arguments.lazy
            .compactMap { $0.hasPrefix("--bench=") ? Bench.Mode(rawValue: String($0.dropFirst("--bench=".count))) : nil }
            .first
        fakeCore = bench != nil || arguments.contains("--fake-core") || environment["DOORMAT_CORE"] == "fake"
        fakeRows = environment["DOORMAT_FAKE_ROWS"].flatMap(Int.init)
        if bench == .speed { fakeRows = fakeRows ?? 400 }
        fakeArrivalEvery = environment["DOORMAT_FAKE_ARRIVE"].flatMap(Double.init).map { .milliseconds(Int($0 * 1000)) }
        fakeSyncError = environment["DOORMAT_FAKE_ERROR"]
        measure = bench != nil || arguments.contains("--measure") || environment["DOORMAT_MEASURE"] == "1"
    }

    /// The core this launch runs on.
    func makeCore() -> any MailCore {
        guard fakeCore else { return NoCore() }
        return FakeMailCore(
            sample: fakeRows.map { .bulk($0) } ?? .standard,
            arrivalEvery: fakeArrivalEvery,
            syncError: fakeSyncError)
    }
}
