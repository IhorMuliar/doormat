import AppKit
import DoormatKit

/// The search field over the list, the board and the results, with the
/// Files switch and the Write button. (Owned by the search package, S2,
/// which also makes typing work for every input method while the panel
/// does not activate the app; see the mac-window decision.)
final class SearchBarView: NSView, NSTextFieldDelegate {
    static let height: CGFloat = 36

    private let router: PanelModel
    let field = NSTextField()
    private let files = NSButton(title: "Files", target: nil, action: nil)
    private let write = NSButton(title: "Write", target: nil, action: nil)

    init(router: PanelModel) {
        self.router = router
        super.init(frame: .zero)
        // CONTRACT STUB (search): a plain field; the real one is the
        // search package's.
        field.identifier = KeyRouter.searchFieldID
        field.placeholderString = "Search everything"
        field.delegate = self
        field.focusRingType = .none
        field.bezelStyle = .roundedBezel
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

    /// The field takes focus (`/`).
    func focus() {
        window?.makeFirstResponder(field)
    }

    /// Shows the model's query and Files state (after a clear).
    func show(query: String, files on: Bool) {
        if field.stringValue != query { field.stringValue = query }
        files.state = on ? .on : .off
    }

    func controlTextDidChange(_ obj: Notification) {
        router.search.setQuery(field.stringValue)
    }

    @objc private func toggleFiles() {
        router.handle(.toggleFiles)
    }

    @objc private func writeNew() {
        router.handle(.write)
    }
}
