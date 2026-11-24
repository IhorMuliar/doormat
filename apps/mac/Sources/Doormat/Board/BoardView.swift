import AppKit
import DoormatKit

/// The board in the list's place: "Until a date" and "Until you take it
/// down", and the "Junk again" and "Back to the mat" buttons. (Owned by the
/// board's package, S1.)
final class BoardView: NSView {
    private let router: PanelModel

    init(router: PanelModel) {
        self.router = router
        super.init(frame: .zero)
        // CONTRACT STUB (board)
        let placeholder = PartPlaceholder("The board is not built yet.")
        placeholder.translatesAutoresizingMaskIntoConstraints = false
        addSubview(placeholder)
        NSLayoutConstraint.activate([
            placeholder.topAnchor.constraint(equalTo: topAnchor),
            placeholder.bottomAnchor.constraint(equalTo: bottomAnchor),
            placeholder.leadingAnchor.constraint(equalTo: leadingAnchor),
            placeholder.trailingAnchor.constraint(equalTo: trailingAnchor),
        ])
    }

    required init?(coder: NSCoder) { fatalError("BoardView is built in code") }

    /// The board is on screen (called each time the panel shows it).
    func shown() {
        // CONTRACT STUB (board)
    }
}
