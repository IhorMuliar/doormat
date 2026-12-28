import AppKit
import Darwin
import QuartzCore
import os

/// In-app timing, on only with `--measure` or a bench, plus signposts that
/// are always emitted (they cost nothing unless Instruments records them).
///
/// A timing starts at the input event's own timestamp (seconds since boot,
/// the clock of `CACurrentMediaTime`) and records:
/// - `entered`: the app's handler started (where recorded);
/// - `handled`: the app finished reacting (model and AppKit calls done);
/// - `committed`: the run loop pass ended, i.e. SwiftUI and Core Animation
///   committed the new layer tree to the render server;
/// - `vsync`: the first display refresh after that commit, and `frame`: the
///   refresh after it (`CADisplayLink.timestamp` and `.targetTimestamp`).
///   The change reaches the glass at one of the two, depending on whether
///   the render server makes the first one; without a camera this bracket is
///   as close as it gets.
///
/// The display link runs only while the panel is shown and measuring is on
/// (`attach`/`detach`), and is paused between samples. It is kept rather
/// than made per sample because a new link's first callback comes two to
/// three refreshes late, which would be counted as latency.
@MainActor
final class Measure: NSObject {
    struct Sample {
        let label: String
        /// Milliseconds since the input event, by name, in recording order.
        var values: [(String, Double)]
        func value(_ name: String) -> Double? { values.first { $0.0 == name }?.1 }
    }

    static let signposter = OSSignposter(subsystem: "local.doormat", category: "ui")

    let enabled: Bool
    /// Receives every sample; by default prints it to stderr.
    var sink: (Sample) -> Void = { sample in
        let parts = sample.values.map { "\($0.0)=\(String(format: "%.2f", $0.1))ms" }.joined(separator: " ")
        FileHandle.standardError.write(Data("measure \(sample.label) \(parts)\n".utf8))
    }

    private struct Pending {
        let serial: Int
        let label: String
        let start: CFTimeInterval
        var values: [(String, Double)]
        let done: (Sample) -> Void
    }
    /// Committed samples waiting for the next refresh.
    private var waiting: [Pending] = []
    private var serials = 0
    private var link: CADisplayLink?

    init(enabled: Bool) {
        self.enabled = enabled
    }

    /// Starts following the refreshes of the display `view` is on.
    func attach(to view: NSView) {
        guard enabled, link == nil else { return }
        let link = view.displayLink(target: self, selector: #selector(refresh(_:)))
        link.add(to: .main, forMode: .common)
        self.link = link
    }

    /// Stops the display link, so a hidden panel costs nothing.
    func detach() {
        link?.invalidate()
        link = nil
        waiting.removeAll()
    }

    /// Records `handled` now, then `committed`, `vsync` and `frame` as they
    /// happen, and passes the sample to `done`, or else to the sink.
    /// `entered`, when given, is when the app's handler started, so the
    /// event loop's delivery and the app's own work show apart.
    ///
    /// `cpuAtEntry` (from `Measure.threadCPU()` when the handler started)
    /// adds `cpu`: main-thread CPU time from then to the commit, i.e. the
    /// work this event cost, as opposed to time spent waiting.
    func frame(_ label: String, since start: CFTimeInterval, entered: CFTimeInterval? = nil,
               cpuAtEntry: UInt64? = nil, done: ((Sample) -> Void)? = nil) {
        guard enabled else { return }
        let handled = CACurrentMediaTime()
        var values = [("handled", ms(handled - start))]
        if let entered { values.insert(("entered", ms(entered - start)), at: 0) }
        serials += 1
        let serial = serials
        var pending = Pending(serial: serial, label: label, start: start, values: values, done: done ?? sink)
        // Core Animation commits in a before-waiting observer of order
        // 2,000,000; this one runs right after it in the same pass.
        let observer = CFRunLoopObserverCreateWithHandler(nil, CFRunLoopActivity.beforeWaiting.rawValue, false, 2_100_000) { [weak self] _, _ in
            let committed = CACurrentMediaTime()
            let cpuNow = Measure.threadCPU()
            MainActor.assumeIsolated {
                guard let self else { return }
                pending.values.append(("committed", self.ms(committed - start)))
                if let cpuAtEntry { pending.values.append(("cpu", Double(cpuNow - cpuAtEntry) / 1e6)) }
                self.waiting.append(pending)
                // A covered window's display link stops; the sample then
                // comes without its refresh values rather than not at all.
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.25) { [weak self] in
                    MainActor.assumeIsolated {
                        guard let self, let i = self.waiting.firstIndex(where: { $0.serial == serial }) else { return }
                        let late = self.waiting.remove(at: i)
                        late.done(Sample(label: late.label, values: late.values))
                    }
                }
            }
        }
        CFRunLoopAddObserver(CFRunLoopGetMain(), observer, .commonModes)
    }

    @objc private func refresh(_ link: CADisplayLink) {
        let ready = waiting
        waiting.removeAll()
        for var pending in ready {
            pending.values.append(("vsync", ms(link.timestamp - pending.start)))
            pending.values.append(("frame", ms(link.targetTimestamp - pending.start)))
            pending.done(Sample(label: pending.label, values: pending.values))
        }
    }

    private nonisolated func ms(_ seconds: CFTimeInterval) -> Double { seconds * 1000 }

    /// CPU time the calling thread has used, in nanoseconds.
    nonisolated static func threadCPU() -> UInt64 {
        clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID)
    }
}

/// Wall-clock marks during launch, printed relative to the process's start
/// with the launch timing, to see where launch time goes.
@MainActor
enum LaunchMarks {
    private(set) static var marks: [(String, Date)] = []
    static func mark(_ name: String) { marks.append((name, Date())) }
}

/// What the process costs, read from the kernel (`proc_pid_rusage`), and
/// when it started (`sysctl`), for launch and memory numbers.
enum ProcessStats {
    struct Usage {
        /// The figure Activity Monitor shows as Memory.
        var footprintBytes: UInt64
        /// The highest it has been since launch.
        var peakBytes: UInt64
        var residentBytes: UInt64
        var cpuSeconds: Double
        var wakeups: UInt64
    }

    static func usage() -> Usage? {
        var info = rusage_info_v4()
        let status = withUnsafeMutablePointer(to: &info) { pointer in
            pointer.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) {
                proc_pid_rusage(getpid(), RUSAGE_INFO_V4, $0)
            }
        }
        guard status == 0 else { return nil }
        var timebase = mach_timebase_info_data_t()
        mach_timebase_info(&timebase)
        let ticks = Double(info.ri_user_time + info.ri_system_time)
        return Usage(
            footprintBytes: info.ri_phys_footprint,
            peakBytes: info.ri_lifetime_max_phys_footprint,
            residentBytes: info.ri_resident_size,
            cpuSeconds: ticks * Double(timebase.numer) / Double(timebase.denom) / 1e9,
            wakeups: info.ri_pkg_idle_wkups + info.ri_interrupt_wkups)
    }

    /// When the kernel created this process.
    static func startDate() -> Date? {
        var mib: [Int32] = [CTL_KERN, KERN_PROC, KERN_PROC_PID, getpid()]
        var info = kinfo_proc()
        var size = MemoryLayout<kinfo_proc>.stride
        guard sysctl(&mib, UInt32(mib.count), &info, &size, nil, 0) == 0 else { return nil }
        let t = info.kp_proc.p_un.__p_starttime
        return Date(timeIntervalSince1970: Double(t.tv_sec) + Double(t.tv_usec) / 1e6)
    }
}

