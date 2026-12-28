import CoreBridge
import DoormatKit
import Foundation

/// What the app cost and how the sync did, kept so "how has Doormat been
/// doing" can be answered later: two files in `~/Library/Logs/Doormat`,
/// read with `apps/mac/health.sh`.
///
/// - `health.csv`: a line at launch, one about every hour the Mac is awake,
///   one at quit; 90 days are kept. Counts are since launch. Numbers only,
///   never anything from the mail.
/// - `errors.log`: standard error, which is `/dev/null` for an app started
///   from the Finder or as a login item, so every sync failure used to be
///   lost. The core writes the time and leaves addresses out. Past 512 KB
///   it becomes `errors.old.log`.
///
/// The hour is a system background activity, not a timer of the app's own:
/// macOS runs it together with other work, and the app stays at 0% CPU.
/// Only the owner's build writes here; a test build does with
/// `DOORMAT_LOGS=folder`.
@MainActor
final class HealthLog {
    nonisolated static let header = "time,event,uptime_h,memory_mb,peak_mb,live_mb,blocks,cpu_s,wakeups,row_views,list_rows,panel_shows,"
        + "passes,failed_passes,push_connects,push_losses,network_changes,errors,db_mb,wal_mb,build"
    nonisolated static let daysKept = 90
    nonisolated static let errorsLimit = 512 * 1024

    /// Times the panel was shown since launch.
    var panelShows = 0
    /// Rows on the list, asked when a line is written.
    var listRows: () -> Int = { 0 }

    private let folder: URL
    private let database: String
    private let activity = NSBackgroundActivityScheduler(identifier: "local.doormat.health")
    private let files = DispatchQueue(label: "doormat.health", qos: .utility)

    init(folder: String, database: String) {
        self.folder = URL(fileURLWithPath: folder)
        self.database = database
    }

    func start(every seconds: Double = 3600) {
        let folder = self.folder
        Self.keepErrors(in: folder)
        files.async { Self.trim(folder.appendingPathComponent("health.csv"), now: Date()) }
        write("launch")
        activity.repeats = true
        activity.interval = seconds
        activity.tolerance = seconds / 4
        activity.qualityOfService = .utility
        activity.schedule { @Sendable [weak self] done in
            DispatchQueue.main.async {
                MainActor.assumeIsolated { self?.write("hour") }
                Self.keepErrors(in: folder)
                done(.finished)
            }
        }
    }

    /// The last line, on disk before this returns.
    func quit() {
        activity.invalidate()
        write("quit")
        files.sync {}
    }

    private func write(_ event: String) {
        let line = line(event), url = folder.appendingPathComponent("health.csv")
        files.async { Self.append(line, to: url) }
    }

    func line(_ event: String, now: Date = Date()) -> String {
        let usage = ProcessStats.usage(), core = CoreHealth.now()
        var heap = malloc_statistics_t()
        malloc_zone_statistics(nil, &heap)
        func mb(_ bytes: UInt64) -> String { String(format: "%.1f", Double(bytes) / 1_048_576) }
        func size(_ path: String) -> UInt64 {
            (try? FileManager.default.attributesOfItem(atPath: path)[.size] as? UInt64) ?? 0
        }
        let uptime = ProcessStats.startDate().map { now.timeIntervalSince($0) / 3600 } ?? 0
        let built = (try? Bundle.main.executableURL?.resourceValues(forKeys: [.contentModificationDateKey]))?.contentModificationDate
        let fields: [String] = [
            Self.time(now), event, String(format: "%.1f", uptime),
            mb(usage?.footprintBytes ?? 0), mb(usage?.peakBytes ?? 0), mb(UInt64(heap.size_in_use)), "\(heap.blocks_in_use)",
            String(format: "%.1f", usage?.cpuSeconds ?? 0), "\(usage?.wakeups ?? 0)",
            "\(PanelRowView.live)", "\(listRows())", "\(panelShows)",
            "\(core.passes)", "\(core.failedPasses)", "\(core.pushConnects)", "\(core.pushLosses)", "\(core.networkChanges)",
            "\(core.errors)", mb(size(database)), mb(size(database + "-wal")), built.map(Self.time) ?? "",
        ]
        return fields.joined(separator: ",")
    }

    /// Local time, so a line's day is the owner's day.
    nonisolated static func time(_ date: Date) -> String {
        date.formatted(.verbatim("\(year: .defaultDigits)-\(month: .twoDigits)-\(day: .twoDigits) \(hour: .twoDigits(clock: .twentyFourHour, hourCycle: .zeroBased)):\(minute: .twoDigits)",
                                 locale: Locale(identifier: "en_US_POSIX"), timeZone: .current, calendar: Calendar(identifier: .gregorian)))
    }

    nonisolated static func append(_ line: String, to url: URL) {
        if !FileManager.default.fileExists(atPath: url.path) { try? Data((header + "\n").utf8).write(to: url) }
        guard let file = try? FileHandle(forWritingTo: url) else { return }
        defer { try? file.close() }
        _ = try? file.seekToEnd()
        try? file.write(contentsOf: Data((line + "\n").utf8))
    }

    /// Drops lines older than `daysKept`.
    nonisolated static func trim(_ url: URL, now: Date) {
        guard let text = try? String(contentsOf: url, encoding: .utf8) else { return }
        let oldest = time(now.addingTimeInterval(-Double(daysKept) * 86400))
        let lines = text.split(separator: "\n")
        let kept = lines.filter { $0 >= oldest && $0.first?.isNumber == true }
        guard kept.count < lines.count - 1 || lines.first.map(String.init) != header else { return }
        try? Data(([header[...]] + kept).map { $0 + "\n" }.joined().utf8).write(to: url, options: .atomic)
    }

    /// Points standard error at `errors.log` unless something already reads
    /// it (a terminal, a script), and starts a new file past the limit.
    nonisolated static func keepErrors(in folder: URL) {
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let url = folder.appendingPathComponent("errors.log")
        var now = stat(), null = stat(), file = stat()
        guard fstat(STDERR_FILENO, &now) == 0, stat("/dev/null", &null) == 0 else { return }
        let lost = now.st_mode & S_IFMT == S_IFCHR && now.st_rdev == null.st_rdev
        let exists = stat(url.path, &file) == 0
        let ours = exists && now.st_ino == file.st_ino && now.st_dev == file.st_dev
        let full = exists && file.st_size > off_t(errorsLimit)
        guard lost || (ours && full) else { return }
        if full { rename(url.path, folder.appendingPathComponent("errors.old.log").path) }
        let fd = open(url.path, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0o600)
        guard fd >= 0 else { return }
        dup2(fd, STDERR_FILENO)
        close(fd)
    }
}
