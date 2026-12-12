import AppKit
import DoormatKit

/// A new email, on the whole panel: From (with the picker), To, Subject,
/// the text, files, Send and Cancel. A reply whose letter has left the
/// screen is written here too, with its To and subject fixed.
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
            // The well sits 6 in from the panel, as the rows' selection does.
            form.topAnchor.constraint(equalTo: topAnchor, constant: Theme.Space.xxs),
            form.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -Theme.rowInset),
            form.leadingAnchor.constraint(equalTo: leadingAnchor, constant: Theme.rowInset),
            form.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -Theme.rowInset),
        ])
    }

    required init?(coder: NSCoder) { fatalError("WriteView is built in code") }
}

/// A reply written in place: the composer under its letter, as one more
/// row of the list's table (`CatchUpList` asks for its height and shows
/// it).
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

    /// Under the letter's text: the letter's text edge (the 16-point edge,
    /// its 2-point rule and 14), out to the panel's 16-point edge.
    private static let margin = (left: Theme.edge + Theme.Size.letterRule + 14, right: Theme.edge, bottom: Theme.Space.m)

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
