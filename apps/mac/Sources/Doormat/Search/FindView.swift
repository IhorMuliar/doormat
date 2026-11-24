import AppKit
import DoormatKit
import Quartz

/// The results in the list's place: "Only from" chips and a table of
/// messages or files.
///
/// ```
/// Only from  [Pen Store 2] [Hetzner 1]          newest first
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
    private let onlyFrom = RowCell.label(size: NSFont.smallSystemFontSize, color: .secondaryLabelColor)
    private let newest = RowCell.label(size: NSFont.smallSystemFontSize, color: .secondaryLabelColor)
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
    private var shownPreview: URL?

    init(router: PanelModel) {
        self.router = router
        super.init(frame: .zero)

        onlyFrom.stringValue = "Only from"
        newest.stringValue = "newest first"
        chipBox.orientation = .horizontal
        chipBox.spacing = 6
        chipBox.detachesHiddenViews = true
        // Chips that do not fit are left out, the last first (each a lower
        // visibility priority), so the header never widens the panel: Files
        // with four senders asked 544 points and the window grew to give
        // them. The chips resist clipping less than the window keeps its
        // size (500).
        chipBox.setClippingResistancePriority(.defaultLow, for: .horizontal)
        let spacer = NSView()
        spacer.setContentHuggingPriority(.init(1), for: .horizontal)
        header.orientation = .horizontal
        header.spacing = 8
        header.edgeInsets = NSEdgeInsets(top: 0, left: 14, bottom: 0, right: 14)
        header.detachesHiddenViews = true
        for view in [onlyFrom, chipBox, spacer, newest] as [NSView] { header.addArrangedSubview(view) }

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
        scrollView.documentView = table
        scrollView.drawsBackground = false
        scrollView.hasVerticalScroller = true
        scrollView.autohidesScrollers = true
        scrollView.automaticallyAdjustsContentInsets = false
        scrollView.contentInsets = NSEdgeInsets(top: 2, left: 0, bottom: 4, right: 0)
        scrollView.contentView.postsBoundsChangedNotifications = true
        NotificationCenter.default.addObserver(self, selector: #selector(scrolled),
                                               name: NSView.boundsDidChangeNotification, object: scrollView.contentView)

        empty.alignment = .center
        empty.textColor = .secondaryLabelColor
        empty.isHidden = true
        quickLook?.isHidden = true
        quickLook?.shouldCloseWithWindow = false

        var views: [NSView] = [header, scrollView, empty]
        if let quickLook { views.append(quickLook) }
        for view in views {
            view.translatesAutoresizingMaskIntoConstraints = false
            addSubview(view)
        }
        var constraints = [
            header.topAnchor.constraint(equalTo: topAnchor),
            header.leadingAnchor.constraint(equalTo: leadingAnchor),
            header.trailingAnchor.constraint(equalTo: trailingAnchor),
            header.heightAnchor.constraint(equalToConstant: 28),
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
        if onlyFrom.isHidden == show { onlyFrom.isHidden = !show }
        if chipBox.isHidden == show { chipBox.isHidden = !show }
        guard chips != shownChips || sender != shownSender else { return }
        shownChips = chips
        shownSender = sender
        // The chips change with nearly every keystroke's answer: the buttons
        // are kept and retitled (making and sizing new ones was most of a
        // keystroke's main-thread work).
        while chipButtons.count < chips.count {
            let button = ChipButton(title: "", target: self, action: #selector(chipClicked(_:)))
            button.setButtonType(.pushOnPushOff)
            button.bezelStyle = .push
            button.controlSize = .small
            button.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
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
            let title = "\(chip.name) \(chip.count)"
            if button.title != title {
                button.title = title
                button.setAccessibilityLabel("Only from \(chip.name), \(chip.count)")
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
private final class ChipButton: NSButton {
    var email = ""
}

/// The table's rows: one per result, drawn by `ResultCell`.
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
            if !changed.isEmpty {
                table.reloadData(forRowIndexes: changed, columnIndexes: [0])
                table.noteHeightOfRows(withIndexesChanged: changed)
            }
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
        ResultCell.height(for: items[row], state: states[items[row].id])
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        let cell = tableView.makeView(withIdentifier: ResultCell.identifier, owner: nil) as? ResultCell ?? ResultCell()
        cell.copyCode = copyCode
        cell.openLink = openLink
        cell.show(items[row], state: states[items[row].id])
        return cell
    }

    /// Selection belongs to the model; the table only shows it.
    func tableView(_ tableView: NSTableView, shouldSelectRow row: Int) -> Bool { false }
}
