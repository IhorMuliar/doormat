import AppKit
import DoormatKit

/// A new email, on the whole panel: From (with the picker), To, Subject,
/// the text, files, Send and Cancel. A reply whose letter has left the
/// screen is written here too, with its To and subject fixed. (Owned by the
/// compose package, S3.)
final class WriteView: NSView {
    private let router: PanelModel
    private let form: ComposerForm

    init(router: PanelModel) {
        self.router = router
        form = ComposerForm(router: router, mode: .sheet)
        super.init(frame: .zero)
        form.translatesAutoresizingMaskIntoConstraints = false
        addSubview(form)
        NSLayoutConstraint.activate([
            form.topAnchor.constraint(equalTo: topAnchor),
            form.bottomAnchor.constraint(equalTo: bottomAnchor),
            form.leadingAnchor.constraint(equalTo: leadingAnchor),
            form.trailingAnchor.constraint(equalTo: trailingAnchor),
        ])
    }

    required init?(coder: NSCoder) { fatalError("WriteView is built in code") }
}

/// A reply written in place: the composer under its letter, as one more
/// row of the list's table (`CatchUpList` asks for its height and shows
/// it). (Owned by the compose package, S3.)
final class ReplyComposerView: NSView {
    private let router: PanelModel
    private let form: ComposerForm

    init(router: PanelModel) {
        self.router = router
        form = ComposerForm(router: router, mode: .row)
        super.init(frame: .zero)
        form.translatesAutoresizingMaskIntoConstraints = false
        addSubview(form)
        NSLayoutConstraint.activate([
            form.topAnchor.constraint(equalTo: topAnchor),
            form.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -Self.margin.bottom),
            form.leadingAnchor.constraint(equalTo: leadingAnchor, constant: Self.margin.left),
            form.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -Self.margin.right),
        ])
        form.heightChanged = { [weak self] in self?.remeasure() }
    }

    required init?(coder: NSCoder) { fatalError("ReplyComposerView is built in code") }

    /// Under the letter's text: the letter's left margin.
    private static let margin = (left: CGFloat(18), right: CGFloat(8), bottom: CGFloat(8))

    /// The row's height in the table for a width.
    func height(forWidth width: CGFloat) -> CGFloat {
        form.height(forWidth: width - Self.margin.left - Self.margin.right) + Self.margin.bottom
    }

    /// The picker opened or a file was added: the table measures the row
    /// again (it asks `height(forWidth:)`).
    private func remeasure() {
        var view = superview
        while let v = view, !(v is NSTableView) { view = v.superview }
        guard let table = view as? NSTableView else { return }
        let row = table.row(for: self)
        if row >= 0 { table.noteHeightOfRows(withIndexesChanged: [row]) }
    }
}
