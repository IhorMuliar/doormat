import AppKit
import DoormatKit
import Quartz

/// The results in the list's place: a chip per sender to see only
/// theirs, and a table of
/// messages or files.
///
/// ```
/// [Pen Store 2] [Hetzner 1]
/// ┌ table (reused cells, hundreds of rows cost what fits) ┐
/// │ Quick Look of a file, over the table, while shown     │
/// └ "Nothing found for "q". The start of a word is enough." ┘
/// ```
///
/// Like the list, the table is driven from the model with the smallest
/// change (rows changed in place, a page appended, else one reload) and
/// never selects by itself. Quick Look is a `QLPreviewView` inside the
/// panel rather than the shared Quick Look panel: that panel becomes key
/// when shown, and the panel hides whenever it stops being key; it also
/// finds its controller through the key window's responder chain, which
/// runs through the search field, not this view.
final class FindView: NSView {
    private let router: PanelModel
    private var model: SearchModel { router.search }

    private let header = NSStackView()
    private let chipBox = NSStackView()
    private var chipButtons: [ChipButton] = []
    private let scrollView = NSScrollView()
    private let table = ClickTable()
    private let empty = NSTextField(wrappingLabelWithString: "")
    private let quickLook: QLPreviewView? = QLPreviewView(frame: .zero, style: .normal)
    private let source = ResultsSource()
    private var observers: [ModelObserver] = []
    private var shownChips: [SenderCount] = []
    private var shownSender: String?
    private var shownFiles = false
    /// The chips' line: no height without chips.
    private var headerHeight: NSLayoutConstraint?
    private var shownPreview: URL?

    init(router: PanelModel) {
        self.router = router
        super.init(frame: .zero)

        chipBox.orientation = .horizontal
        chipBox.spacing = Theme.Space.s
        chipBox.detachesHiddenViews = true
        // Chips that do not fit are left out, the last first (each a lower
        // visibility priority), so the header never widens the panel: Files
        // with four senders asked 544 points and the window grew to give
        // them. The chips resist clipping less than the window keeps its
        // size (500).
        chipBox.setClippingResistancePriority(.defaultLow, for: .horizontal)
        let spacer = NSView()
        spacer.setContentHuggingPriority(.init(1), for: .horizontal)
        spacer.heightAnchor.constraint(equalToConstant: 1).isActive = true
        header.orientation = .horizontal
        header.spacing = Theme.Space.m
        header.edgeInsets = NSEdgeInsets(top: 0, left: Theme.cardInset, bottom: Theme.Space.xs, right: Theme.cardInset)
        header.detachesHiddenViews = true
        for view in [chipBox, spacer] as [NSView] { header.addArrangedSubview(view) }

        let column = NSTableColumn(identifier: .init("main"))
        column.resizingMask = .autoresizingMask
        table.addTableColumn(column)
        Theme.configure(table, scrollView)
        table.dataSource = source
        table.delegate = source
        table.onClickRow = { [weak self] index in
            guard let self, let item = self.source.item(at: index) else { return }
            self.model.click(item.id)
        }
        source.copyCode = { [weak self] id in self?.model.copyCode(id) }
        // The browser comes to the front, so the panel hides as for a link
        // in a letter; the result stays where it is.
        source.openLink = { [weak self] id in
            guard let url = self?.model.linkURL(id) else { return }
            NSWorkspace.shared.open(url)
        }
        scrollView.contentView.postsBoundsChangedNotifications = true
        NotificationCenter.default.addObserver(self, selector: #selector(scrolled),
                                               name: NSView.boundsDidChangeNotification, object: scrollView.contentView)

        empty.alignment = .center
        empty.font = Theme.Font.body
        empty.textColor = Theme.Color.secondary
        empty.isHidden = true
        quickLook?.isHidden = true
        quickLook?.shouldCloseWithWindow = false

        var views: [NSView] = [header, scrollView, empty]
        if let quickLook { views.append(quickLook) }
        for view in views {
            view.translatesAutoresizingMaskIntoConstraints = false
            addSubview(view)
        }
        let headerHeight = header.heightAnchor.constraint(equalToConstant: 0)
        self.headerHeight = headerHeight
        var constraints = [
            header.topAnchor.constraint(equalTo: topAnchor),
            header.leadingAnchor.constraint(equalTo: leadingAnchor),
            header.trailingAnchor.constraint(equalTo: trailingAnchor),
            headerHeight,
            scrollView.topAnchor.constraint(equalTo: header.bottomAnchor),
            scrollView.bottomAnchor.constraint(equalTo: bottomAnchor),
            scrollView.leadingAnchor.constraint(equalTo: leadingAnchor),
            scrollView.trailingAnchor.constraint(equalTo: trailingAnchor),
            empty.topAnchor.constraint(equalTo: header.bottomAnchor, constant: 24),
            empty.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 24),
            empty.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -24),
        ]
        if let quickLook {
            constraints += [
                quickLook.topAnchor.constraint(equalTo: topAnchor),
                quickLook.bottomAnchor.constraint(equalTo: bottomAnchor),
                quickLook.leadingAnchor.constraint(equalTo: leadingAnchor),
                quickLook.trailingAnchor.constraint(equalTo: trailingAnchor),
            ]
        }
        NSLayoutConstraint.activate(constraints)

        // Three observers, so a keystroke's answer re-applies the table and
        // a chip or Quick Look change only its own part.
        observers = [
            ModelObserver { [weak self] in self?.applyResults() },
            ModelObserver { [weak self] in self?.applyChips() },
            ModelObserver { [weak self] in self?.applyPreview() },
        ]
    }

    required init?(coder: NSCoder) { fatalError("FindView is built in code") }

    deinit { NotificationCenter.default.removeObserver(self) }

    override func viewDidHide() {
        super.viewDidHide()
        closeQuickLook()
    }

    override func viewDidUnhide() {
        super.viewDidUnhide()
        applyPreview()
    }

    // MARK: Applying the model

    private func applyResults() {
        let model = self.model
        let items = model.items
        let states = model.fileStates
        let selected = model.selectedID
        let text = model.emptyText
        let newQuestion = source.apply(items: items, states: states, to: table)
        if let text {
            if empty.stringValue != text { empty.stringValue = text }
            if empty.isHidden { empty.isHidden = false }
        } else if !empty.isHidden {
            empty.isHidden = true
        }
        select(selected, top: newQuestion)
    }

    private func select(_ id: Int64?, top: Bool) {
        guard let id, let index = source.index(of: id) else {
            if !table.selectedRowIndexes.isEmpty { table.deselectAll(nil) }
            if top, table.numberOfRows > 0 { table.scrollRowToVisible(0) }
            return
        }
        if table.selectedRowIndexes != [index] { table.selectRowIndexes([index], byExtendingSelection: false) }
        table.scrollRowToVisible(index)
    }

    private func applyChips() {
        let model = self.model
        let chips = model.chips
        let sender = model.sender
        let show = !chips.isEmpty
        if chipBox.isHidden == show { chipBox.isHidden = !show }
        let height: CGFloat = show ? 30 : 0
        if headerHeight?.constant != height { headerHeight?.constant = height }
        guard chips != shownChips || sender != shownSender || model.files != shownFiles else { return }
        shownChips = chips
        shownSender = sender
        shownFiles = model.files
        // Two senders of one name are told apart by their addresses. A
        // file's count would count its copies, which are not shown.
        let names = chips.map { chip in chips.filter { $0.name == chip.name }.count > 1 ? chip.email : chip.name }
        // The chips change with nearly every keystroke's answer: the buttons
        // are kept and retitled (making and sizing new ones was most of a
        // keystroke's main-thread work).
        while chipButtons.count < chips.count {
            let button = ChipButton(title: "", style: .chip, target: self, action: #selector(chipClicked(_:)))
            chipButtons.append(button)
            chipBox.addArrangedSubview(button)
            chipBox.setVisibilityPriority(.init(rawValue: Float(900 - chipButtons.count)), for: button)
        }
        for (i, button) in chipButtons.enumerated() {
            guard i < chips.count else {
                if !button.isHidden { button.isHidden = true }
                continue
            }
            let chip = chips[i]
            let count = shownFiles ? nil : "\(chip.count)"
            if button.title != names[i] || button.detail != count {
                button.set(title: names[i], detail: count)
                button.setAccessibilityLabel("Only from \(names[i])")
            }
            button.email = chip.email
            let state: NSControl.StateValue = sender?.caseInsensitiveCompare(chip.email) == .orderedSame ? .on : .off
            if button.state != state { button.state = state }
            if button.isHidden { button.isHidden = false }
        }
    }

    private func applyPreview() {
        let preview = model.preview
        guard let quickLook else { return }
        if let preview, !isHidden {
            if shownPreview != preview.url {
                shownPreview = preview.url
                quickLook.previewItem = preview.url as NSURL
            }
            if quickLook.isHidden { quickLook.isHidden = false }
        } else {
            closeQuickLook()
        }
    }

    private func closeQuickLook() {
        guard let quickLook, shownPreview != nil || !quickLook.isHidden else { return }
        shownPreview = nil
        quickLook.isHidden = true
        quickLook.previewItem = nil
    }

    // MARK: Actions

    @objc private func chipClicked(_ sender: ChipButton) {
        model.toggleSender(sender.email)
    }

    /// Paging on scroll: the last row on screen near the end asks for more.
    @objc private func scrolled() {
        let visible = table.rows(in: table.visibleRect)
        guard visible.length > 0 else { return }
        model.reached(visible.location + visible.length - 1)
    }
}

/// A chip that knows whose it is.
private final class ChipButton: PanelButton {
    var email = ""
}

/// The table's rows: one per result, drawn by `CardCell`.
@MainActor
private final class ResultsSource: NSObject, NSTableViewDataSource, NSTableViewDelegate {
    private var items: [SearchItem] = []
    private var states: [Int64: SearchModel.FileState] = [:]
    private var indexByID: [Int64: Int] = [:]
    var copyCode: (Int64) -> Void = { _ in }
    var openLink: (Int64) -> Void = { _ in }

    func item(at index: Int) -> SearchItem? { items.indices.contains(index) ? items[index] : nil }
    func index(of id: Int64) -> Int? { indexByID[id] }

    /// Brings the table to `next` with the smallest change. True when the
    /// rows are a new answer rather than the same ones or one more page.
    @discardableResult
    func apply(items next: [SearchItem], states nextStates: [Int64: SearchModel.FileState], to table: NSTableView) -> Bool {
        let old = items
        let oldStates = states
        items = next
        states = nextStates
        if old.count != next.count || old.map(\.id) != next.map(\.id) {
            indexByID = Dictionary(next.enumerated().map { ($1.id, $0) }, uniquingKeysWith: { a, _ in a })
        }
        let sameIDs = old.count == next.count && zip(old, next).allSatisfy { $0.id == $1.id }
        if sameIDs {
            let changed = IndexSet(next.indices.filter { old[$0] != next[$0] || oldStates[next[$0].id] != nextStates[next[$0].id] })
            if !changed.isEmpty { table.reloadData(forRowIndexes: changed, columnIndexes: [0]) }
            return false
        }
        let appended = next.count > old.count && zip(old, next).allSatisfy { $0.id == $1.id }
        if appended {
            table.insertRows(at: IndexSet(old.count..<next.count), withAnimation: [])
            return false
        }
        table.reloadData()
        return true
    }

    func numberOfRows(in tableView: NSTableView) -> Int { items.count }

    func tableView(_ tableView: NSTableView, heightOfRow row: Int) -> CGFloat {
        CardCell.height(reason: false) + Theme.cardGap
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        let cell = CardCell.reused(by: tableView)
        let id = items[row].id
        cell.copyCode = { [weak self] in self?.copyCode(id) }
        cell.openLink = { [weak self] _ in self?.openLink(id) }
        cell.show(.result(items[row], states[id]))
        return cell
    }

    /// Selection belongs to the model; the table only shows it.
    func tableView(_ tableView: NSTableView, shouldSelectRow row: Int) -> Bool { false }

    func tableView(_ tableView: NSTableView, rowViewForRow row: Int) -> NSTableRowView? {
        CardRowView.reused(in: tableView, shape: .whole, junk: items[row].row.place == .junk)
    }
}
