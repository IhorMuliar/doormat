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
    private var buttons: [String: (button: NSButton, size: NSSize)] = [:]
    /// The buttons on screen, in order, with their commands.
    private var row: [(button: NSButton, size: NSSize, command: PanelCommand)] = []
    private let note = NSTextField(wrappingLabelWithString: "")
    private var shown: ActionSet?
    private var height: CGFloat = 0

    /// As the SwiftUI bar was: the rule, the stack's 8 points, then 9 of padding.
    private static let padX: CGFloat = 12, padY: CGFloat = 9, ruleGap: CGFloat = 8, spacing: CGFloat = 8
    private static let noteGap: CGFloat = 6
    private static let font = NSFont.systemFont(ofSize: NSFont.smallSystemFontSize)
    private static let keyFont = NSFont.monospacedSystemFont(ofSize: 10, weight: .regular)

    override init(frame: NSRect) {
        super.init(frame: frame)
        rule.boxType = .separator
        addSubview(rule)
        note.font = .systemFont(ofSize: 10)
        note.textColor = .secondaryLabelColor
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

    private func button(for action: PanelAction) -> (button: NSButton, size: NSSize) {
        let id = "\(action.title)\u{1}\(action.key ?? "")\u{1}\(action.prominent)"
        if let made = buttons[id] { return made }
        let button = NSButton(title: "", target: self, action: #selector(pressed(_:)))
        button.bezelStyle = .push
        button.controlSize = .small
        button.font = Self.font
        button.attributedTitle = Self.title(action.title, key: action.key, prominent: action.prominent)
        if action.prominent { button.bezelColor = .controlAccentColor }
        button.setAccessibilityLabel(action.key.map { "\(action.title), \($0)" } ?? action.title)
        button.isHidden = true
        addSubview(button)
        // The frame from the cell's size: the intrinsic size is the
        // alignment rectangle, narrower than the bezel.
        let cell = button.cell?.cellSize ?? button.intrinsicContentSize
        let made = (button, NSSize(width: ceil(cell.width), height: ceil(cell.height)))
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
        let rowH = row.map(\.size.height).max() ?? 0
        var h = 1 + Self.ruleGap + Self.padY * 2 + rowH
        if !note.isHidden {
            if rowH > 0 { h += Self.noteGap }
            h += noteHeight(width: noteWidth)
        }
        h = ceil(h)
        if h != height {
            height = h
            invalidateIntrinsicContentSize()
        }
    }

    private var noteWidth: CGFloat {
        max(100, (bounds.width > 0 ? bounds.width : PanelController.size.width) - 2 * Self.padX)
    }

    private func noteHeight(width: CGFloat) -> CGFloat {
        ceil(note.cell?.cellSize(forBounds: NSRect(x: 0, y: 0, width: width, height: 1000)).height ?? 0)
    }

    override func layout() {
        super.layout()
        let ruleFrame = NSRect(x: 0, y: 0, width: bounds.width, height: 1)
        if rule.frame != ruleFrame { rule.frame = ruleFrame }
        var x = Self.padX
        let y = 1 + Self.ruleGap + Self.padY
        var rowH: CGFloat = 0
        for entry in row {
            let w = min(entry.size.width, max(0, bounds.width - Self.padX - x))
            let frame = NSRect(x: x, y: y, width: w, height: entry.size.height)
            if entry.button.frame != frame { entry.button.frame = frame }
            x += w + Self.spacing
            rowH = max(rowH, entry.size.height)
        }
        if !note.isHidden {
            let noteY = y + rowH + (rowH > 0 ? Self.noteGap : 0)
            let frame = NSRect(x: Self.padX - 2, y: noteY, width: noteWidth + 4, height: noteHeight(width: noteWidth))
            if note.frame != frame { note.frame = frame }
        }
        remeasure()
    }

    /// The button's title and, after it, its key in the key-cap style (the
    /// prototype's `<kbd>`): monospaced, and secondary on a plain button.
    /// No colour is given otherwise, so AppKit picks the one for the bezel
    /// (white on the accent colour while the panel is key).
    private static func title(_ title: String, key: String?, prominent: Bool) -> NSAttributedString {
        let text = NSMutableAttributedString(string: title, attributes: [.font: font])
        if let key {
            var attributes: [NSAttributedString.Key: Any] = [.font: keyFont]
            if !prominent { attributes[.foregroundColor] = NSColor.secondaryLabelColor }
            text.append(NSAttributedString(string: " \(key)", attributes: attributes))
        }
        return text
    }
}

/// A button's title and, after it, its key in the key-cap style (the
/// prototype's `<kbd>`), for the toast's SwiftUI button.
struct ActionLabel: View {
    let title: String
    let key: String?

    var body: some View {
        if let key {
            Text("\(title) \(Text(key).font(.caption.monospaced()).foregroundStyle(.secondary))")
        } else {
            Text(title)
        }
    }
}

/// What just happened, with "Take back" for ten seconds.
struct ToastView: View {
    let toast: Toast
    let takeBack: () -> Void

    var body: some View {
        HStack(spacing: 12) {
            Text(toast.text).lineLimit(2)
            if toast.canTakeBack {
                Button(action: takeBack) { ActionLabel(title: "Take back", key: "Z") }
                    .controlSize(.small)
            }
        }
        .font(.callout)
        .padding(.horizontal, 12)
        .padding(.vertical, 7)
        .background(Color(nsColor: .windowBackgroundColor), in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(.separator))
        .shadow(color: .black.opacity(0.15), radius: 6, y: 2)
    }
}
