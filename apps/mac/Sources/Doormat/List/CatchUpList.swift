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
        /// `open`: its letter or its reply is under it, on the same card.
        case row(MailRow, open: Bool)
        case junkHeading(count: Int)
        case letter(MailRow, CatchUpModel.LetterState?)
        /// The reply being written to this row's message, under its letter.
        case composer(Int64)

        var key: Key {
            switch self {
            case .row(let r, _): .row(r.id)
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
    /// The code or the link on a row's card was clicked.
    var copyCode: (Int64) -> Void = { _ in }
    var openLink: (URL) -> Void = { _ in }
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
        Theme.configure(table, scrollView)
        table.dataSource = self
        table.delegate = self
        table.onClickRow = { [weak self] index in self?.clicked(index) }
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
            let open = row.id == openID, replying = row.id == composerFor && composerView != nil
            next.append(.row(row, open: open || replying))
            if open { next.append(.letter(row, letter)) }
            if replying { next.append(.composer(row.id)) }
        }
        let old = items
        items = next
        if old.map(\.key) == next.map(\.key) {
            let changed = IndexSet(next.indices.filter { old[$0] != next[$0] })
            if !changed.isEmpty {
                table.reloadData(forRowIndexes: changed, columnIndexes: [0])
                noteHeights(changed.filter { resized(next[$0], from: old[$0]) })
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
            // loading height unless told, and a row opened or closed its old one.
            noteHeights(changed.filter { i in oldByKey[next[i].key].map { resized(next[i], from: $0) } ?? true })
        }
        // An opened or closed row's card gains or loses its lower part.
        table.enumerateAvailableRowViews { view, row in
            guard self.items.indices.contains(row), let card = view as? CardRowView else { return }
            card.shape = self.shape(row)
        }
        select(selectedID, open: openID)
    }

    private func noteHeights(_ rows: [Int]) {
        guard !rows.isEmpty else { return }
        // A view-based table animates a new height unless told not to.
        NSAnimationContext.beginGrouping()
        NSAnimationContext.current.duration = 0
        table.noteHeightOfRows(withIndexesChanged: IndexSet(rows))
        NSAnimationContext.endGrouping()
    }

    private func resized(_ item: Item, from old: Item) -> Bool {
        switch (item, old) {
        case (.letter, _): true
        case (.row(let new, let open), .row(let was, let wasOpen)):
            open != wasOpen || (new.junkWhy == nil) != (was.junkWhy == nil) || (open && new.subject != was.subject)
        default: false
        }
    }

    /// Which part of a card this row is.
    private func shape(_ row: Int) -> CardRowView.Shape {
        // A letter's card goes on only into its reply.
        let last = if row + 1 < items.count, case .composer = items[row + 1] { false } else { true }
        switch items[row] {
        case .row(_, let open): return open ? .top : .whole
        case .letter, .composer: return last ? .bottom : .middle
        case .junkHeading: return .whole
        }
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
        place(id, index, open: open == id)
        shown(id)
    }

    /// What was last brought into view, so a list read again after a sync
    /// does not scroll a letter being read.
    private var placed: (id: Int64, rows: Int, height: CGFloat)?

    /// An opened mail goes to the top, so it has all the room there is; the
    /// reply under it, being written, is shown whole; any other selected
    /// card is only brought into view.
    private func place(_ id: Int64, _ index: Int, open: Bool) {
        guard open else {
            placed = nil
            table.scrollRowToVisible(index)
            return
        }
        var last = index
        while last + 1 < items.count, items[last + 1].key == .letter(id) || items[last + 1].key == .composer(id) { last += 1 }
        let height = table.rect(ofRow: last).maxY - table.rect(ofRow: index).minY
        if let placed, placed.id == id, placed.rows == last - index, placed.height == height { return }
        placed = (id, last - index, height)
        if items[last].key == .composer(id) {
            table.scrollRowToVisible(index)
            table.scrollRowToVisible(last)
        } else {
            let clip = scrollView.contentView
            let top = NSPoint(x: 0, y: table.rect(ofRow: index).minY - scrollView.contentInsets.top)
            clip.scroll(to: clip.constrainBoundsRect(NSRect(origin: top, size: clip.bounds.size)).origin)
            scrollView.reflectScrolledClipView(clip)
        }
    }

    private func clicked(_ index: Int) {
        guard items.indices.contains(index), case .row(let row, _) = items[index] else { return }
        click(row.id)
    }

    // MARK: Data source and delegate

    func numberOfRows(in tableView: NSTableView) -> Int { items.count }

    func tableView(_ tableView: NSTableView, heightOfRow row: Int) -> CGFloat {
        switch items[row] {
        case .row(let mail, open: true): return CardCell.openHeight(subject: mail.subject, width: contentWidth)
        case .row(let mail, open: false): return CardCell.height(reason: JunkText.reasonLine(for: mail) != nil) + Theme.cardGap
        case .junkHeading: return HeadingCell.height
        case .letter(let mail, let state):
            letterCell.show(mail, state)
            return letterCell.height(forWidth: contentWidth) + CardRowView.gap(shape(row))
        case .composer: return composerHeight(contentWidth) + Theme.cardGap
        }
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        switch items[row] {
        case .row(let mail, let open):
            let cell = CardCell.reused(by: tableView)
            cell.show(.list(mail, open: open))
            cell.copyCode = { [weak self] in self?.copyCode(mail.id) }
            cell.openLink = { [weak self] link in if let url = URL(string: link.url) { self?.openLink(url) } }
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

    func tableView(_ tableView: NSTableView, rowViewForRow row: Int) -> NSTableRowView? {
        switch items[row] {
        case .junkHeading: return PlainRowView.reused(in: tableView)
        case .row(let mail, _): return CardRowView.reused(in: tableView, shape: shape(row), junk: mail.place == .junk)
        case .letter, .composer: return CardRowView.reused(in: tableView, shape: shape(row))
        }
    }

    /// The width a cell gets: the column's (the panel's, with the plain
    /// style). Measured at any other width, an opened letter's text was laid
    /// out twice, once for the row's height and again for the cell.
    private var contentWidth: CGFloat {
        max(100, table.tableColumns.first?.width ?? PanelController.size.width)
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
