import AppKit
import DoormatKit

/// The board in the list's place: "Until a date" and "Until you take it
/// down", and the "Junk again" and "Back to the mat" buttons (those are the
/// part's actions, in the action bar). (Owned by the board's package, S1.)
///
/// An AppKit table driven straight from `BoardModel`, the same way as the
/// list (see `CatchUpList`): each change of the groups or the selection is
/// applied as the smallest table change, in the run-loop pass that made it,
/// and cells are reused. The table never selects by itself; clicks go to
/// the model. A pin opened on its own is drawn by the list's table (the
/// router's `single` view), not here.
///
/// It tells the model when the board is really on screen (`isOnScreen`):
/// shown in a visible panel. The panel ordered out closes an opened pin.
final class BoardView: NSView, NSTableViewDataSource, NSTableViewDelegate {
    private enum Item: Equatable {
        case heading(dated: Bool)
        case row(MailRow)

        var key: Key {
            switch self {
            case .heading(let dated): .heading(dated)
            case .row(let r): .row(r.id)
            }
        }
    }

    private enum Key: Hashable { case heading(Bool), row(Int64) }

    private let router: PanelModel
    private let scrollView = NSScrollView()
    private let table = ClickTable()
    private let empty = NSTextField(labelWithString: "")
    private var items: [Item] = []
    private var observer: ModelObserver?
    private var occlusion: NSObjectProtocol?

    init(router: PanelModel) {
        self.router = router
        super.init(frame: .zero)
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
        empty.textColor = .secondaryLabelColor
        empty.alignment = .center
        empty.isHidden = true
        for view in [scrollView, empty] as [NSView] {
            view.translatesAutoresizingMaskIntoConstraints = false
            addSubview(view)
        }
        NSLayoutConstraint.activate([
            scrollView.topAnchor.constraint(equalTo: topAnchor),
            scrollView.bottomAnchor.constraint(equalTo: bottomAnchor),
            scrollView.leadingAnchor.constraint(equalTo: leadingAnchor),
            scrollView.trailingAnchor.constraint(equalTo: trailingAnchor),
            empty.centerXAnchor.constraint(equalTo: centerXAnchor),
            empty.centerYAnchor.constraint(equalTo: centerYAnchor),
            empty.widthAnchor.constraint(lessThanOrEqualTo: widthAnchor, constant: -48),
        ])
        observer = ModelObserver { [weak self] in self?.apply() }
    }

    required init?(coder: NSCoder) { fatalError("BoardView is built in code") }

    /// The board is on screen (called each time the panel shows it).
    func shown() {
        let board = router.board
        // Shown behind an ordered-out panel (its opened pin closed as it
        // hid): nothing is read until the panel is on screen again.
        let visible = window?.isVisible ?? false
        board.isOnScreen = visible
        guard visible else { return }
        board.appeared()
        // On the board the search field has the keys: ↑/↓ and Enter.
        router.focusSearch()
    }

    override func viewDidHide() {
        super.viewDidHide()
        router.board.isOnScreen = false
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if let occlusion { NotificationCenter.default.removeObserver(occlusion) }
        occlusion = nil
        guard let window else { return }
        occlusion = NotificationCenter.default.addObserver(
            forName: NSWindow.didChangeOcclusionStateNotification, object: window, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.windowChanged() }
        }
    }

    /// The panel was shown, hidden or covered.
    private func windowChanged() {
        guard let window else { return }
        let board = router.board
        guard window.isVisible else {
            board.panelHidden()
            return
        }
        let visible = window.occlusionState.contains(.visible) && !isHiddenOrHasHiddenAncestor
        if visible, !board.isOnScreen { router.focusSearch() }
        board.isOnScreen = visible
    }

    // MARK: Applying the model

    private func apply() {
        let board = router.board
        var next: [Item] = []
        let dated = board.dated, undated = board.undated
        next.reserveCapacity(dated.count + undated.count + 2)
        if !dated.isEmpty {
            next.append(.heading(dated: true))
            for row in dated { next.append(.row(row)) }
        }
        if !undated.isEmpty {
            next.append(.heading(dated: false))
            for row in undated { next.append(.row(row)) }
        }
        let text = board.emptyText
        if empty.stringValue != (text ?? "") { empty.stringValue = text ?? "" }
        if empty.isHidden != (text == nil) { empty.isHidden = text == nil }
        update(to: next)
        select(board.selectedID)
        // A pin opened on its own hides the search field; the keys must
        // not stay with it.
        if board.openLetter != nil, let window, KeyRouter.focus(in: window) == .search {
            window.makeFirstResponder(nil)
        }
    }

    private func update(to next: [Item]) {
        let old = items
        items = next
        let oldKeys = old.map(\.key), newKeys = next.map(\.key)
        if oldKeys == newKeys {
            let changed = IndexSet(next.indices.filter { old[$0] != next[$0] })
            if !changed.isEmpty { table.reloadData(forRowIndexes: changed, columnIndexes: [0]) }
            return
        }
        let diff = newKeys.difference(from: oldKeys)
        table.beginUpdates()
        for change in diff {
            if case .remove(let offset, _, _) = change { table.removeRows(at: [offset], withAnimation: []) }
        }
        for change in diff {
            if case .insert(let offset, _, _) = change { table.insertRows(at: [offset], withAnimation: []) }
        }
        let kept = Set(oldKeys).intersection(newKeys)
        let oldByKey = Dictionary(old.map { ($0.key, $0) }, uniquingKeysWith: { a, _ in a })
        let changed = IndexSet(next.indices.filter { kept.contains(next[$0].key) && oldByKey[next[$0].key] != next[$0] })
        if !changed.isEmpty { table.reloadData(forRowIndexes: changed, columnIndexes: [0]) }
        table.endUpdates()
    }

    private func select(_ id: Int64?) {
        guard let id, let index = items.firstIndex(where: { $0.key == .row(id) }) else {
            if !table.selectedRowIndexes.isEmpty { table.deselectAll(nil) }
            return
        }
        if table.selectedRowIndexes != [index] {
            table.selectRowIndexes([index], byExtendingSelection: false)
        }
        table.scrollRowToVisible(index)
    }

    private func clicked(_ index: Int) {
        guard router.view == .board, items.indices.contains(index), case .row(let row) = items[index] else { return }
        router.board.click(row.id)
    }

    // MARK: Data source and delegate

    func numberOfRows(in tableView: NSTableView) -> Int { items.count }

    func tableView(_ tableView: NSTableView, heightOfRow row: Int) -> CGFloat {
        switch items[row] {
        case .heading: BoardHeadingCell.height
        case .row: BoardRowCell.height
        }
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        switch items[row] {
        case .heading(let dated):
            let cell = tableView.makeView(withIdentifier: BoardHeadingCell.identifier, owner: nil) as? BoardHeadingCell
                ?? BoardHeadingCell()
            cell.show(dated: dated)
            return cell
        case .row(let mail):
            let cell = tableView.makeView(withIdentifier: BoardRowCell.identifier, owner: nil) as? BoardRowCell
                ?? BoardRowCell()
            cell.show(mail)
            return cell
        }
    }

    /// Selection belongs to the model; the table only shows it.
    func tableView(_ tableView: NSTableView, shouldSelectRow row: Int) -> Bool { false }

    /// Headings are not drawn as selected or hovered.
    func tableView(_ tableView: NSTableView, rowViewForRow row: Int) -> NSTableRowView? {
        if case .heading = items[row] { return PlainRowView() }
        return nil
    }
}
