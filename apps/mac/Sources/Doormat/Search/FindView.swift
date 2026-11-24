import AppKit
import DoormatKit

/// The results in the list's place: "Only from" chips and a table of
/// messages or files. (Owned by the search package, S2.)
final class FindView: NSView {
    private let router: PanelModel

    init(router: PanelModel) {
        self.router = router
        super.init(frame: .zero)
        // CONTRACT STUB (search)
        let placeholder = PartPlaceholder("Search is not built yet.")
        placeholder.translatesAutoresizingMaskIntoConstraints = false
        addSubview(placeholder)
        NSLayoutConstraint.activate([
            placeholder.topAnchor.constraint(equalTo: topAnchor),
            placeholder.bottomAnchor.constraint(equalTo: bottomAnchor),
            placeholder.leadingAnchor.constraint(equalTo: leadingAnchor),
            placeholder.trailingAnchor.constraint(equalTo: trailingAnchor),
        ])
    }

    required init?(coder: NSCoder) { fatalError("FindView is built in code") }
}
