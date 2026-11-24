// core-check: drives the generated Swift bindings the way the window will,
// against a store under local/ and the local Stalwart. Built and run by
// apps/mac/build-core.sh --check; see that script for the setup.
//
//   core-check <db> <keychain> [--measure]
//
// Without --measure: opens the store, waits for the first sync, lists,
// opens a letter, puts the newest inbox row away and checks that a second
// pass (which reads the server's state) keeps it away, then restores it.
// Exits non-zero on any failure.
//
// With --measure: also times catchUp(50), letter, counts and apply through
// the bindings, and prints the process's resident memory after the open and
// the first sync.

import Darwin
import DoormatCore
import Foundation

func fail(_ message: String) -> Never {
    FileHandle.standardError.write("core-check: \(message)\n".data(using: .utf8)!)
    exit(1)
}

/// Hears from the sync thread; lets the main thread wait for jobs to end.
final class Observer: MailObserver, @unchecked Sendable {
    private let cond = NSCondition()
    private var ended = 0
    private(set) var changes = 0
    private(set) var last = SyncState(busy: false, lastSuccess: nil, error: nil)

    func changed() {
        cond.lock()
        changes += 1
        cond.unlock()
    }

    func state(state: SyncState) {
        cond.lock()
        last = state
        if !state.busy { ended += 1 }
        cond.broadcast()
        cond.unlock()
    }

    private(set) var announced: [MailRow] = []

    func arrived(rows: [MailRow]) {
        cond.lock()
        announced.append(contentsOf: rows)
        cond.unlock()
    }

    /// Files and the outbox are not checked here.
    func fileReady(attachmentId: Int64, path: String?, error: String?) {}

    func outgoing(id: Int64, state: OutgoingState) {}

    /// How many jobs have ended so far.
    var jobs: Int {
        cond.lock()
        defer { cond.unlock() }
        return ended
    }

    /// Waits until a job ends after `since` jobs had, and the loop is idle.
    func waitIdle(_ what: String, since: Int, seconds: Double = 120) -> SyncState {
        let deadline = Date().addingTimeInterval(seconds)
        cond.lock()
        defer { cond.unlock() }
        while ended <= since || last.busy {
            if !cond.wait(until: deadline) { fail("timed out waiting for \(what)") }
        }
        return last
    }
}

/// Resident memory and the footprint Activity Monitor shows, in MB.
func memory() -> (resident: Double, footprint: Double) {
    var info = task_vm_info_data_t()
    var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<natural_t>.size)
    let kr = withUnsafeMutablePointer(to: &info) {
        $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
            task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count)
        }
    }
    guard kr == KERN_SUCCESS else { return (0, 0) }
    return (Double(info.resident_size) / 1_048_576, Double(info.phys_footprint) / 1_048_576)
}

/// Runs `body` `runs` times and returns the median and 99th percentile in
/// microseconds.
func time(_ runs: Int, _ body: (Int) throws -> Void) rethrows -> (p50: Double, p99: Double) {
    var samples: [Double] = []
    samples.reserveCapacity(runs)
    for i in 0..<runs {
        let t = DispatchTime.now().uptimeNanoseconds
        try body(i)
        samples.append(Double(DispatchTime.now().uptimeNanoseconds - t) / 1000)
    }
    samples.sort()
    return (samples[runs / 2], samples[min(runs - 1, runs * 99 / 100)])
}

let args = CommandLine.arguments
guard args.count >= 3 else { fail("usage: core-check <db> <keychain> [--measure]") }
let measure = args.contains("--measure")

do {
    let opened = DispatchTime.now().uptimeNanoseconds
    let core = try MailCore.openWithKeychain(path: args[1], keychain: args[2])
    let first = try core.catchUp(limit: 50)
    let openMs = Double(DispatchTime.now().uptimeNanoseconds - opened) / 1_000_000
    print("open + first catchUp: \(String(format: "%.2f", openMs)) ms, \(first.count) rows")

    let observer = Observer()
    core.start(observer: observer, interval: 60)
    let synced = observer.waitIdle("the first sync", since: 0)
    print("first sync: error=\(synced.error ?? "none"), lastSuccess=\(synced.lastSuccess.map { "\($0)" } ?? "never"), changed=\(observer.changes)")

    let rows = try core.catchUp(limit: 50)
    let counts = try core.counts()
    print("catchUp: \(rows.count) rows; counts: inbox \(counts.inbox), unseen junk \(counts.junkUnseen)")
    guard let newest = rows.first(where: { $0.place == .inbox }) else { fail("no inbox rows after the sync") }
    let letter = try core.letter(id: newest.id)
    print("letter \(newest.id): \(letter.text.utf8.count) bytes of text, \(letter.links.count) links, \(letter.files.count) files, needsOriginal \(letter.needsOriginal)")
    for link in letter.links where link.end > letter.text.utf8.count || link.start > link.end {
        fail("link \(link.url) outside the text")
    }

    if measure {
        let (resident, footprint) = memory()
        print(String(format: "memory after open and one sync: resident %.1f MB, footprint %.1f MB", resident, footprint))
        let ids = rows.map(\.id)
        let catchUp = try time(2000) { _ in _ = try core.catchUp(limit: 50) }
        let letters = try time(2000) { i in _ = try core.letter(id: ids[i % ids.count]) }
        let countsT = try time(2000) { _ in _ = try core.counts() }
        let applyT = try time(400) { i in
            try core.apply(action: .setFlagged(i % 2 == 0), ids: [ids[(i / 2) % ids.count]])
        }
        for (name, t) in [("catchUp(50)", catchUp), ("letter", letters), ("counts", countsT), ("apply", applyT)] {
            print(String(format: "%@: p50 %.1f µs, p99 %.1f µs", name, t.p50, t.p99))
        }
        // Let the flushes the applies woke run before going on.
        Thread.sleep(forTimeInterval: 1)
        _ = observer.waitIdle("the flushes after the applies", since: 0)
    }

    // Put away: off the list at once, and still away after a pass that
    // reads the server's state.
    var jobs = observer.jobs
    try core.apply(action: .putAway, ids: [newest.id])
    if try core.catchUp(limit: 50).contains(where: { $0.id == newest.id }) { fail("put-away row still listed") }
    _ = observer.waitIdle("the flush of the put-away", since: jobs)
    jobs = observer.jobs
    core.syncNow()
    let after = observer.waitIdle("the pass after the put-away", since: jobs)
    if try core.catchUp(limit: 50).contains(where: { $0.id == newest.id }) { fail("the server did not take the put-away") }
    guard try core.letter(id: newest.id).row.place == .archive else { fail("the put-away row is not in the archive") }
    print("put-away: applied, flushed and confirmed by a pass (error=\(after.error ?? "none"))")

    jobs = observer.jobs
    try core.apply(action: .restore, ids: [newest.id])
    _ = observer.waitIdle("the flush of the restore", since: jobs)
    let stopped = DispatchTime.now().uptimeNanoseconds
    core.stop()
    print(String(format: "restored; stop took %.2f ms", Double(DispatchTime.now().uptimeNanoseconds - stopped) / 1_000_000))
    do {
        try core.apply(action: .putAway, ids: [Int64.max])
        fail("an unknown id was accepted")
    } catch MailError.UnknownMessage(let id) {
        print("unknown id refused: \(id)")
    }
    print("ok")
} catch {
    fail("\(error)")
}
