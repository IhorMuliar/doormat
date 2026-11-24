import AppKit
import DoormatKit

/// A new email, on the whole panel: From (with the picker), To, Subject,
/// the text, files, Send and Cancel. (Owned by the compose package, S3.)
final class WriteView: NSView {
    private let router: PanelModel

    init(router: PanelModel) {
        self.router = router
        super.init(frame: .zero)
        // CONTRACT STUB (compose)
        let placeholder = PartPlaceholder("Writing is not built yet. Esc closes it.")
        placeholder.translatesAutoresizingMaskIntoConstraints = false
        addSubview(placeholder)
        NSLayoutConstraint.activate([
            placeholder.topAnchor.constraint(equalTo: topAnchor),
            placeholder.bottomAnchor.constraint(equalTo: bottomAnchor),
            placeholder.leadingAnchor.constraint(equalTo: leadingAnchor),
            placeholder.trailingAnchor.constraint(equalTo: trailingAnchor),
        ])
    }

    required init?(coder: NSCoder) { fatalError("WriteView is built in code") }
}

/// A reply written in place: the composer under its letter, as one more
/// row of the list's table (`CatchUpList` asks for its height and shows
/// it). (Owned by the compose package, S3.)
final class ReplyComposerView: NSView {
    private let router: PanelModel

    init(router: PanelModel) {
        self.router = router
        super.init(frame: .zero)
        // CONTRACT STUB (compose)
        let placeholder = PartPlaceholder("Replying is not built yet. Esc closes it.")
        placeholder.translatesAutoresizingMaskIntoConstraints = false
        addSubview(placeholder)
        NSLayoutConstraint.activate([
            placeholder.topAnchor.constraint(equalTo: topAnchor),
            placeholder.bottomAnchor.constraint(equalTo: bottomAnchor),
            placeholder.leadingAnchor.constraint(equalTo: leadingAnchor),
            placeholder.trailingAnchor.constraint(equalTo: trailingAnchor),
        ])
    }

    required init?(coder: NSCoder) { fatalError("ReplyComposerView is built in code") }

    /// The row's height in the table for a width.
    func height(forWidth width: CGFloat) -> CGFloat {
        // CONTRACT STUB (compose)
        _ = width
        return 60
    }
}
