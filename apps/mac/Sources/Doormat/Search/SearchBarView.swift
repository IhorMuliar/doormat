import AppKit
import DoormatKit

/// The search line over the list, the board and the results: the largest
/// thing on the panel (21 points, no box), with a magnifying glass before
/// it and the Files switch and the Write button after.
///
/// Which keys it has is the model's (`PanelModel.wantsSearchFocus`; the
/// content view moves the focus). Typing for every input method is
/// `TypingActivation`'s: the field taking the focus activates nothing; the
/// owner's first key press or click in it does.
final class SearchBarView: NSView, NSTextFieldDelegate {
    static let height = Theme.Size.searchBar

    private let router: PanelModel
    let field = SearchField()
    private let glyph = NSImageView()
    private let files = PanelButton(title: "Files", style: .quiet, target: nil, action: nil)
    private let write = PanelButton(title: "Write", style: .quiet, target: nil, action: nil)

    init(router: PanelModel) {
        self.router = router
        super.init(frame: .zero)
        field.identifier = KeyRouter.searchFieldID
        field.placeholderString = "Search everything"
        field.delegate = self
        field.focusRingType = .none
        field.isBordered = false
        field.isBezeled = false
        field.drawsBackground = false
        field.font = Theme.Font.search
        field.textColor = Theme.Color.text
        field.placeholderAttributedString = NSAttributedString(string: "Search everything", attributes: [
            .font: Theme.Font.search, .foregroundColor: Theme.Color.faint,
        ])
        glyph.image = NSImage(systemSymbolName: "magnifyingglass", accessibilityDescription: nil)?
            .withSymbolConfiguration(.init(pointSize: Theme.Size.searchGlyph, weight: .regular))
        glyph.contentTintColor = Theme.Color.secondary
        field.cell?.isScrollable = true
        field.cell?.wraps = false
        field.cell?.usesSingleLineMode = true
        field.setAccessibilityLabel("Search everything")
        // The owner's click (or Tab) into it, not the focus the model asked for.
        field.onFocus = { [weak self] in
            guard let self, !self.focusing else { return }
            self.router.search.fieldFocused()
        }
        files.setButtonType(.pushOnPushOff)
        files.target = self
        files.action = #selector(toggleFiles)
        write.target = self
        write.action = #selector(writeNew)
        for button in [files, write] {
            button.setContentHuggingPriority(.required, for: .horizontal)
            button.setContentCompressionResistancePriority(.required, for: .horizontal)
        }
        glyph.setContentHuggingPriority(.required, for: .horizontal)
        field.setContentHuggingPriority(.init(1), for: .horizontal)
        for view in [glyph, field, files, write] as [NSView] {
            view.translatesAutoresizingMaskIntoConstraints = false
            addSubview(view)
        }
        NSLayoutConstraint.activate([
            glyph.leadingAnchor.constraint(equalTo: leadingAnchor, constant: Theme.edge),
            glyph.centerYAnchor.constraint(equalTo: centerYAnchor),
            field.leadingAnchor.constraint(equalTo: glyph.trailingAnchor, constant: Theme.Space.l - 2),
            field.centerYAnchor.constraint(equalTo: centerYAnchor),
            files.leadingAnchor.constraint(equalTo: field.trailingAnchor, constant: Theme.Space.m),
            files.centerYAnchor.constraint(equalTo: centerYAnchor),
            write.leadingAnchor.constraint(equalTo: files.trailingAnchor, constant: Theme.Space.s),
            write.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -Theme.Space.xl),
            write.centerYAnchor.constraint(equalTo: centerYAnchor),
            heightAnchor.constraint(equalToConstant: Self.height),
        ])
    }

    required init?(coder: NSCoder) { fatalError("SearchBarView is built in code") }

    /// The field takes the keys (`/`, the board, the results). Already
    /// typing in it, nothing moves.
    func focus() {
        guard let window, !isEditing else { return }
        focusing = true
        window.makeFirstResponder(field)
        focusing = false
        // The caret at the end, as the prototype's focus does.
        if let editor = field.currentEditor() {
            editor.selectedRange = NSRange(location: (field.stringValue as NSString).length, length: 0)
        }
    }

    /// Shows the model's query and Files state (after a clear). Text that
    /// an input method is still composing is never replaced.
    func show(query: String, files on: Bool) {
        let state: NSControl.StateValue = on ? .on : .off
        if files.state != state { files.state = state }
        if composing { return }
        if field.stringValue != query { field.stringValue = query }
    }

    func controlTextDidChange(_ obj: Notification) {
        // Uncommitted text (pinyin before a candidate is chosen) is not a
        // query; the commit sends another change.
        if composing { return }
        router.search.setQuery(field.stringValue)
    }

    /// `focus()` is moving the focus (the model asked for it).
    private var focusing = false

    /// The field editor is the panel's first responder for this field.
    var isEditing: Bool {
        guard let editor = field.currentEditor() else { return false }
        return window?.firstResponder === editor
    }

    private var composing: Bool {
        (field.currentEditor() as? NSTextView)?.hasMarkedText() == true
    }

    @objc private func toggleFiles() {
        router.handle(.toggleFiles)
        // As the prototype: the field keeps (or takes) focus.
        focus()
    }

    @objc private func writeNew() {
        router.handle(.write)
    }
}

/// The search field: tells when it takes the keys.
///
/// It is not a key view. When a window is ordered in with no first
/// responder of its own (the panel's state on the list), AppKit makes the
/// first key view in it the first responder; this field was that, so every
/// show on the list put the caret in it, told the model the owner had
/// focused it, and the list's keys (⌫, Enter, R, P) were typed into it. It
/// takes the keys only when the model asks (`focus()`) or the owner clicks
/// into it; Tab is the board's key, not the key-view loop's.
final class SearchField: NSTextField {
    var onFocus: (() -> Void)?

    override var canBecomeKeyView: Bool { false }

    override func becomeFirstResponder() -> Bool {
        let took = super.becomeFirstResponder()
        if took { onFocus?() }
        return took
    }
}
