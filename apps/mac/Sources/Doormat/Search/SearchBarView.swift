import AppKit
import DoormatKit

/// The search field over the list, the board and the results, with the
/// Files switch and the Write button. (Owned by the search package, S2.)
///
/// Typing for every input method. The panel is non-activating: it takes
/// key focus while the app it was called over stays frontmost. AppKit only
/// gives a text input context to the key window of the *frontmost* app, so
/// in that state `NSTextInputContext.current` is nil: plain keyboard layouts
/// (Ukrainian, Latin) still type, because the key event arrives already
/// translated, but input methods (Chinese, Japanese, Korean), dead keys and
/// the accent menu have no client and fail (the mac-window decision; Ghostty
/// #14213 measured the same state). So the field makes Doormat the active
/// app, and only then: when it takes focus in the key panel, or the panel
/// becomes key with the field already focused. The list, the board without
/// the field, a letter: none of them activate, so the panel keeps borrowing
/// key focus there as before.
///
/// The active state goes back when the panel hides (the controller's
/// `NSApp.hide` in `hide()`, which already covers the app having been made
/// active). It is not given back the moment the field loses focus while the
/// panel stays up: handing activation to another app makes that app's
/// window key, the panel then resigns key and the controller hides it, so
/// opening a result would close the panel.
final class SearchBarView: NSView, NSTextFieldDelegate {
    static let height: CGFloat = 36

    private let router: PanelModel
    let field = SearchField()
    private let files = NSButton(title: "Files", target: nil, action: nil)
    private let write = NSButton(title: "Write", target: nil, action: nil)

    init(router: PanelModel) {
        self.router = router
        super.init(frame: .zero)
        field.identifier = KeyRouter.searchFieldID
        field.placeholderString = "Search everything"
        field.delegate = self
        field.focusRingType = .none
        field.bezelStyle = .roundedBezel
        field.cell?.isScrollable = true
        field.cell?.wraps = false
        field.cell?.usesSingleLineMode = true
        field.setAccessibilityLabel("Search everything")
        field.onFocus = { [weak self] in self?.activateForTyping() }
        files.setButtonType(.pushOnPushOff)
        files.bezelStyle = .rounded
        files.controlSize = .small
        write.bezelStyle = .rounded
        write.controlSize = .small
        files.target = self
        files.action = #selector(toggleFiles)
        write.target = self
        write.action = #selector(writeNew)
        for view in [field, files, write] as [NSView] {
            view.translatesAutoresizingMaskIntoConstraints = false
            addSubview(view)
        }
        NSLayoutConstraint.activate([
            field.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            field.centerYAnchor.constraint(equalTo: centerYAnchor),
            files.leadingAnchor.constraint(equalTo: field.trailingAnchor, constant: 8),
            files.centerYAnchor.constraint(equalTo: centerYAnchor),
            write.leadingAnchor.constraint(equalTo: files.trailingAnchor, constant: 6),
            write.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -12),
            write.centerYAnchor.constraint(equalTo: centerYAnchor),
            heightAnchor.constraint(equalToConstant: Self.height),
        ])
    }

    required init?(coder: NSCoder) { fatalError("SearchBarView is built in code") }

    override func viewWillMove(toWindow newWindow: NSWindow?) {
        super.viewWillMove(toWindow: newWindow)
        let center = NotificationCenter.default
        if let window { center.removeObserver(self, name: NSWindow.didBecomeKeyNotification, object: window) }
        // The board focuses the field while the panel is hidden; the panel
        // becoming key later is when typing starts.
        if let newWindow {
            center.addObserver(self, selector: #selector(windowBecameKey), name: NSWindow.didBecomeKeyNotification, object: newWindow)
        }
    }

    @objc private func windowBecameKey(_ note: Notification) {
        if isEditing { activateForTyping() }
    }

    /// The field takes focus (`/`).
    func focus() {
        guard let window else { return }
        if !isEditing { window.makeFirstResponder(field) }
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

    /// The field editor is the panel's first responder for this field.
    private var isEditing: Bool {
        guard let editor = field.currentEditor() else { return false }
        return window?.firstResponder === editor
    }

    private var composing: Bool {
        (field.currentEditor() as? NSTextView)?.hasMarkedText() == true
    }

    /// Makes Doormat the active app while the field is typed into in the
    /// key panel, so it gets a text input context (see the type's comment).
    private func activateForTyping() {
        guard let window, window.isKeyWindow, window.isVisible else { return }
        let me = ProcessInfo.processInfo.processIdentifier
        guard NSWorkspace.shared.frontmostApplication?.processIdentifier != me else { return }
        NSApp.activate()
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

/// The search field: tells when it takes focus, which is when typing into
/// it needs the app active.
final class SearchField: NSTextField {
    var onFocus: (() -> Void)?

    override func becomeFirstResponder() -> Bool {
        let took = super.becomeFirstResponder()
        if took { onFocus?() }
        return took
    }
}
