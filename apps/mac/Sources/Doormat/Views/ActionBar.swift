import AppKit
import DoormatKit
import SwiftUI

/// The buttons for what is on screen, each with its key as the prototype
/// writes it ("Put away ⌫", "Open Enter"; a button without a key, such as
/// "Junk again · 3", has none), and a note under them: the list's (see
/// `ListActions`), or those of the part on screen.
///
/// AppKit, with one button per distinct action made once and kept, because
/// the set changes with every switch of part (Tab to the board and back, w,
/// a search starting): as a SwiftUI view in a hosting view a switch cost
/// about 8 ms of main-thread time (the `ForEach` of buttons rebuilt, the
/// stack's layout, the hosting view's key-view proxies), and retitling
/// AppKit buttons still cost 2 ms measuring their titles. Switching now only
/// hides, shows and moves buttons whose sizes were measured once. It
/// depends only on the set, so moving, opening and closing never touch it
/// (Enter toggles; the label stays "Open", as in the prototype).
final class ActionBarView: NSView {
    var perform: (PanelCommand) -> Void = { _ in }

    private let rule = NSBox()
    /// One button per distinct action (title, key, prominence), made the
    /// first time it is shown or prepared, and kept.
    private var buttons: [String: (button: PanelButton, size: NSSize)] = [:]
    /// The buttons on screen, in order, with their commands.
    private var row: [(button: PanelButton, size: NSSize, command: PanelCommand)] = []
    private let note = NSTextField(wrappingLabelWithString: "")
    private var shown: ActionSet?
    private var height: CGFloat = 0

    /// A hairline, then the buttons centred in the theme's 42 points; the
    /// first button's title lands on the 16-point edge (10 of bar, 6 of
    /// button). A note goes under them, 2 below, with 8 under it.
    private static let padX = Theme.edge - Theme.Space.s, spacing = Theme.Space.xxs
    private static let noteGap = Theme.Space.xxs, noteBottom = Theme.Space.m

    override init(frame: NSRect) {
        super.init(frame: frame)
        rule.boxType = .separator
        addSubview(rule)
        note.font = Theme.Font.meta
        note.textColor = Theme.Color.secondary
        note.isHidden = true
        addSubview(note)
        // Exactly its height in the panel's stack; the body takes the rest.
        setContentHuggingPriority(.defaultHigh, for: .vertical)
        setContentCompressionResistancePriority(.defaultHigh, for: .vertical)
    }

    required init?(coder: NSCoder) { fatalError("ActionBarView is built in code") }

    override var isFlipped: Bool { true }

    /// Shows `set`; nothing happens when it is the one on screen. An empty
    /// set without a note hides the bar.
    func show(_ set: ActionSet) {
        guard set != shown else { return }
        shown = set
        let old = row
        row = set.actions.enumerated().map { i, action in
            let made = button(for: action)
            made.button.tag = i
            return (made.button, made.size, action.command)
        }
        let showing = Set(row.map { ObjectIdentifier($0.button) })
        for entry in old where !showing.contains(ObjectIdentifier(entry.button)) { entry.button.isHidden = true }
        for entry in row where entry.button.isHidden { entry.button.isHidden = false }
        if note.stringValue != (set.note ?? "") { note.stringValue = set.note ?? "" }
        if note.isHidden != (set.note == nil) { note.isHidden = set.note == nil }
        let empty = row.isEmpty && set.note == nil
        if isHidden != empty { isHidden = empty }
        remeasure()
        needsLayout = true
    }

    /// Makes the buttons of `sets` ahead of their first use (at launch,
    /// once the panel is ready and the main thread idle).
    func prepare(_ sets: [ActionSet]) {
        for set in sets {
            for action in set.actions { _ = button(for: action) }
        }
    }

    private func button(for action: PanelAction) -> (button: PanelButton, size: NSSize) {
        let id = "\(action.title)\u{1}\(action.key ?? "")\u{1}\(action.prominent)"
        if let made = buttons[id] { return made }
        let button = PanelButton(title: action.title, key: action.key, style: action.prominent ? .prominent : .plain,
                                 target: self, action: #selector(pressed(_:)))
        button.isHidden = true
        addSubview(button)
        let made = (button, button.size)
        buttons[id] = made
        return made
    }

    @objc private func pressed(_ sender: NSButton) {
        guard row.indices.contains(sender.tag) else { return }
        perform(row[sender.tag].command)
    }

    // MARK: Layout

    override var intrinsicContentSize: NSSize { NSSize(width: NSView.noIntrinsicMetric, height: height) }

    /// The height for the current width (the note may wrap).
    private func remeasure() {
        var h = row.isEmpty ? 1 + Self.noteBottom : Theme.Size.actionBar
        if !note.isHidden {
            if !row.isEmpty { h += Self.noteGap - Self.rowBottom }
            h += noteHeight(width: noteWidth) + Self.noteBottom
        }
        h = ceil(h)
        if h != height {
            height = h
            invalidateIntrinsicContentSize()
        }
    }

    /// Below the buttons' row, inside the bar's 42 points.
    private static var rowBottom: CGFloat { ((Theme.Size.actionBar - 1 - Theme.Size.control) / 2).rounded(.down) }

    private var noteWidth: CGFloat {
        max(100, (bounds.width > 0 ? bounds.width : PanelController.size.width) - 2 * Theme.edge)
    }

    private func noteHeight(width: CGFloat) -> CGFloat {
        ceil(note.cell?.cellSize(forBounds: NSRect(x: 0, y: 0, width: width, height: 1000)).height ?? 0)
    }

    override func layout() {
        super.layout()
        let ruleFrame = NSRect(x: 0, y: 0, width: bounds.width, height: 1)
        if rule.frame != ruleFrame { rule.frame = ruleFrame }
        var x = Self.padX
        let y = 1 + Self.rowBottom
        var rowH: CGFloat = 0
        for entry in row {
            let w = min(entry.size.width, max(0, bounds.width - Self.padX - x))
            let frame = NSRect(x: x, y: y, width: w, height: entry.size.height)
            if entry.button.frame != frame { entry.button.frame = frame }
            x += w + Self.spacing
            rowH = max(rowH, entry.size.height)
        }
        if !note.isHidden {
            let noteY = rowH > 0 ? y + rowH + Self.noteGap : 1 + Self.noteBottom
            let frame = NSRect(x: Theme.edge - 2, y: noteY, width: noteWidth + 4, height: noteHeight(width: noteWidth))
            if note.frame != frame { note.frame = frame }
        }
        remeasure()
    }
}

/// What just happened, with "Take back" for ten seconds: an inverted
/// capsule over the bottom of the body (dark on a light panel, light on a
/// dark one), "Take back Z" a capsule inside it.
struct ToastView: View {
    let toast: Toast
    let takeBack: () -> Void

    var body: some View {
        HStack(spacing: Theme.Space.l) {
            Text(toast.text)
                .lineLimit(2)
                .foregroundStyle(Color(theme: Theme.Color.onToast))
            if toast.canTakeBack {
                Button(action: takeBack) {
                    HStack(spacing: Theme.Space.s) {
                        Text("Take back").fontWeight(.semibold)
                        Text("Z").font(Font(Theme.Font.key)).foregroundStyle(Color(theme: Theme.Color.onToastSecondary))
                    }
                    .foregroundStyle(Color(theme: Theme.Color.onToast))
                    .padding(.horizontal, Theme.Space.l)
                    .padding(.vertical, 3)
                    .background(Color.gray.opacity(0.28), in: Capsule())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Take back, Z")
            }
        }
        .font(Font(Theme.Font.action))
        .padding(.leading, Theme.Space.xxl)
        .padding(.trailing, toast.canTakeBack ? Theme.Space.s : Theme.Space.xxl)
        .padding(.vertical, Theme.Space.s)
        .background(Color(theme: Theme.Color.toast), in: Capsule())
        .shadow(color: .black.opacity(0.22), radius: 10, y: 4)
    }
}
