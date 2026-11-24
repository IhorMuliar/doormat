import AppKit
import DoormatKit
import Observation

/// The catch-up list: an AppKit table, driven straight from the model.
///
/// Why AppKit for the list (measured, see `docs/knowledge/decisions/mac-window.md`):
/// as a SwiftUI `LazyVStack`, and then as a table inside the SwiftUI tree,
/// a selection move cost 2.5-6 ms of main-thread CPU and opening a letter
/// 10 ms, most of it SwiftUI re-laying out the whole panel. Driven from the
/// model directly, a key press changes exactly the rows it touches (select
/// one, remove one, insert the letter under one): a move now costs 0.4 ms
/// with 14 rows and 1.5 ms with 400, opening 3-4 ms. Cells are reused, so
/// hundreds of search results later cost what fits on screen.
///
/// The model stays the only source of truth: the table never selects by
/// itself (clicks and keys go to the model), and each change of the model's
/// rows, selection or open letter is applied as the smallest table change,
/// before the frame is drawn (see `ModelObserver`).
@MainActor
final class CatchUpList: NSObject, NSTableViewDataSource, NSTableViewDelegate {
    /// One line of the table.
    enum Item: Equatable {
        case row(MailRow)
        case junkHeading(count: Int)
        case letter(MailRow, CatchUpModel.LetterState?)
        /// The reply being written to this row's message, under its letter.
        case composer(Int64)

        var key: Key {
            switch self {
            case .row(let r): .row(r.id)
            case .junkHeading: .junkHeading
            case .letter(let r, _): .letter(r.id)
            case .composer(let id): .composer(id)
            }
        }
    }

    enum Key: Hashable { case row(Int64), junkHeading, letter(Int64), composer(Int64) }

    let scrollView = NSScrollView()
    let table = ClickTable()
    var click: (Int64) -> Void = { _ in }
    /// Told the selection it has just put on screen (the model holds
    /// destructive keys until a selection a reload chose has been shown).
    var shown: (Int64?) -> Void = { _ in }
    private var items: [Item] = []
    /// The open letter's cell, kept: there is at most one, and its height
    /// is measured on the same text system that draws it.
    private let letterCell = LetterCell()
    /// The reply composer's view and its height for a width (the compose
    /// package's), shown as a row under the letter replied to.
    var composerView: NSView?
    var composerHeight: (CGFloat) -> CGFloat = { _ in 0 }

    override init() {
        super.init()
        let column = NSTableColumn(identifier: .init("main"))
        column.resizingMask = .autoresizingMask
        table.addTableColumn(column)
        table.headerView = nil
        table.style = .inset
        table.selectionHighlightStyle = .regular
        table.allowsEmptySelection = true
        table.intercellSpacing = NSSize(width: 0, height: 0)
        table.backgroundColor = .clear
        table.usesAutomaticRowHeights = false
        table.columnAutoresizingStyle = .uniformColumnAutoresizingStyle
        table.focusRingType = .none
        table.refusesFirstResponder = true
        table.dataSource = self
        table.delegate = self
        table.onClickRow = { [weak self] index in self?.clicked(index) }
        scrollView.documentView = table
        scrollView.drawsBackground = false
        scrollView.hasVerticalScroller = true
        scrollView.autohidesScrollers = true
        scrollView.automaticallyAdjustsContentInsets = false
        scrollView.contentInsets = NSEdgeInsets(top: 4, left: 0, bottom: 4, right: 0)
    }

    /// Brings the table to the model's state with the smallest change.
    /// `composerFor`: the message a reply is being written to, whose row
    /// gets the composer under it (and under its letter, when open).
    func apply(rows: [MailRow], junkStart: Int, selectedID: Int64?, openID: Int64?, letter: CatchUpModel.LetterState?,
               composerFor: Int64? = nil) {
        var next: [Item] = []
        next.reserveCapacity(rows.count + 3)
        for (i, row) in rows.enumerated() {
            if i == junkStart { next.append(.junkHeading(count: rows.count - junkStart)) }
            next.append(.row(row))
            if row.id == openID { next.append(.letter(row, letter)) }
            if row.id == composerFor, composerView != nil { next.append(.composer(row.id)) }
        }
        let old = items
        items = next
        if old.map(\.key) == next.map(\.key) {
            let changed = IndexSet(next.indices.filter { old[$0] != next[$0] })
            if !changed.isEmpty {
                let letters = IndexSet(changed.filter { if case .letter = next[$0] { true } else { false } })
                table.reloadData(forRowIndexes: changed, columnIndexes: [0])
                if !letters.isEmpty { table.noteHeightOfRows(withIndexesChanged: letters) }
            }
        } else {
            let diff = next.map(\.key).difference(from: old.map(\.key))
            table.beginUpdates()
            for change in diff {
                if case .remove(let offset, _, _) = change { table.removeRows(at: [offset], withAnimation: []) }
            }
            for change in diff {
                if case .insert(let offset, _, _) = change { table.insertRows(at: [offset], withAnimation: []) }
            }
            // Rows kept in place but changed (seen, a new junk count).
            let kept = Set(old.map(\.key)).intersection(next.map(\.key))
            let oldByKey = Dictionary(old.map { ($0.key, $0) }, uniquingKeysWith: { a, _ in a })
            let changed = IndexSet(next.indices.filter { kept.contains(next[$0].key) && oldByKey[next[$0].key] != next[$0] })
            if !changed.isEmpty { table.reloadData(forRowIndexes: changed, columnIndexes: [0]) }
            table.endUpdates()
            // A letter whose text arrived in this same update would keep its
            // loading height unless told.
            let letters = IndexSet(changed.filter { if case .letter = next[$0] { true } else { false } })
            if !letters.isEmpty { table.noteHeightOfRows(withIndexesChanged: letters) }
        }
        select(selectedID, open: openID)
    }

    private func select(_ id: Int64?, open: Int64?) {
        guard let id, let index = items.firstIndex(where: { $0.key == .row(id) }) else {
            if !table.selectedRowIndexes.isEmpty { table.deselectAll(nil) }
            shown(nil)
            return
        }
        if table.selectedRowIndexes != [index] {
            table.selectRowIndexes([index], byExtendingSelection: false)
        }
        if open == id, index + 1 < items.count { table.scrollRowToVisible(index + 1) }
        table.scrollRowToVisible(index)
        shown(id)
    }

    private func clicked(_ index: Int) {
        guard items.indices.contains(index), case .row(let row) = items[index] else { return }
        click(row.id)
    }

    // MARK: Data source and delegate

    func numberOfRows(in tableView: NSTableView) -> Int { items.count }

    func tableView(_ tableView: NSTableView, heightOfRow row: Int) -> CGFloat {
        switch items[row] {
        case .row(let mail): return RowCell.height(for: mail)
        case .junkHeading: return HeadingCell.height
        case .letter(let mail, let state):
            letterCell.show(mail, state)
            return letterCell.height(forWidth: contentWidth)
        case .composer: return composerHeight(contentWidth)
        }
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        switch items[row] {
        case .row(let mail):
            let cell = tableView.makeView(withIdentifier: RowCell.identifier, owner: nil) as? RowCell ?? RowCell()
            cell.show(mail)
            return cell
        case .junkHeading(let count):
            let cell = tableView.makeView(withIdentifier: HeadingCell.identifier, owner: nil) as? HeadingCell ?? HeadingCell()
            cell.show(count: count)
            return cell
        case .letter(let mail, let state):
            letterCell.show(mail, state)
            return letterCell
        case .composer:
            return composerView
        }
    }

    /// Selection belongs to the model; the table only shows it.
    func tableView(_ tableView: NSTableView, shouldSelectRow row: Int) -> Bool { false }

    /// The letter row is not drawn as selected or hovered.
    func tableView(_ tableView: NSTableView, rowViewForRow row: Int) -> NSTableRowView? {
        switch items[row] {
        case .letter, .composer: return PlainRowView()
        default: return nil
        }
    }

    /// The width a cell gets: the column's (the inset style's margins are
    /// outside it: a 520-point table has a 488-point column and cells).
    /// Measured at any other width, an opened letter's text was laid out
    /// twice, once for the row's height and again for the cell.
    private var contentWidth: CGFloat {
        max(100, table.tableColumns.first?.width ?? 488)
    }
}

/// A table that reports clicks on rows to the model instead of selecting
/// them itself. Clicks inside a cell's own controls (the letter's text) still
/// go to those controls, because they are hit first.
final class ClickTable: NSTableView {
    var onClickRow: ((Int) -> Void)?

    override func mouseDown(with event: NSEvent) {
        let index = row(at: convert(event.locationInWindow, from: nil))
        if index >= 0 { onClickRow?(index) }
    }

    /// No drag-to-select or rubber band.
    override func mouseDragged(with event: NSEvent) {}
}

/// A row view that never draws a selection or emphasis, for the letter.
final class PlainRowView: NSTableRowView {
    override func drawSelection(in dirtyRect: NSRect) {}
    override var isEmphasized: Bool { get { false } set {} }
}
