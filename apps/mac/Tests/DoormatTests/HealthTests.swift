import AppKit
import Foundation
import Testing
@testable import Doormat
@testable import DoormatKit

/// The tables take their row views back instead of making new ones: AppKit
/// keeps every row view a scroll or new mail pushes out, so a delegate that
/// makes one each time grows for as long as the app runs.
@MainActor
struct RowViewReuseTests {
    @Test func theListKeepsAHandfulOfRowViews() {
        let panel = TestPanel(sample: .bulk(600))
        panel.show()
        let made = PanelRowView.made
        scroll(panel.content.list.table, in: panel)
        scroll(panel.content.list.table, in: panel)
        for n in 1...60 {
            panel.core.deliver(Sample.incoming[n % Sample.incoming.count], receivedAt: Date().addingTimeInterval(Double(n)))
            panel.list.reload()
            panel.settle()
        }
        #expect(panel.list.rows.count == 500)
        #expect(PanelRowView.made - made < 40, "\(PanelRowView.made - made) row views made")
    }

    @Test func theResultsKeepAHandfulOfRowViews() throws {
        let panel = TestPanel(sample: .bulk(600))
        panel.show()
        panel.router.search.setQuery("e")
        panel.settle()
        try #require(panel.router.view == .find)
        let table = try #require(findTable(in: panel.content.layoutParts.body.subviews.first { $0 is FindView }))
        try #require(table.numberOfRows > 20, "\(table.numberOfRows) results")
        let made = PanelRowView.made
        for _ in 0..<5 { scroll(table, in: panel) }
        #expect(PanelRowView.made - made < 40, "\(PanelRowView.made - made) row views made")
    }

    private func scroll(_ table: NSTableView, in panel: TestPanel) {
        for y in stride(from: 0, to: table.frame.height, by: 300) {
            table.scroll(NSPoint(x: 0, y: y))
            panel.settle()
        }
        table.scroll(.zero)
        panel.settle()
    }

    private func findTable(in view: NSView?) -> NSTableView? {
        guard let view else { return nil }
        return view as? NSTableView ?? view.subviews.lazy.compactMap { findTable(in: $0) }.first
    }
}

@MainActor
struct HealthLogTests {
    @Test func aLineHasAFieldForEveryColumn() {
        let log = HealthLog(folder: NSTemporaryDirectory(), database: "/nonexistent")
        log.panelShows = 3
        log.listRows = { 42 }
        let columns = HealthLog.header.split(separator: ",").map(String.init)
        let fields = log.line("hour").split(separator: ",", omittingEmptySubsequences: false).map(String.init)
        #expect(fields.count == columns.count)
        let line = Dictionary(uniqueKeysWithValues: zip(columns, fields))
        #expect(line["event"] == "hour" && line["panel_shows"] == "3" && line["list_rows"] == "42")
        #expect(Double(line["memory_mb"] ?? "") ?? 0 > 1)
        #expect(line["time"]?.wholeMatch(of: /\d{4}-\d\d-\d\d \d\d:\d\d/) != nil, "\(line["time"] ?? "")")
    }

    @Test func linesOlderThanNinetyDaysAreDropped() throws {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("health-\(UUID().uuidString).csv")
        defer { try? FileManager.default.removeItem(at: url) }
        let now = Date()
        for days in [120.0, 91, 89, 0] { HealthLog.append(HealthLog.time(now.addingTimeInterval(-days * 86400)) + ",hour", to: url) }
        HealthLog.trim(url, now: now)
        let lines = try String(contentsOf: url, encoding: .utf8).split(separator: "\n").map(String.init)
        #expect(lines == [HealthLog.header, HealthLog.time(now.addingTimeInterval(-89 * 86400)) + ",hour", HealthLog.time(now) + ",hour"])
    }
}
