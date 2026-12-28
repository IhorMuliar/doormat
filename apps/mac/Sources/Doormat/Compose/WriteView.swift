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
            // Its text starts where a card's would.
            form.topAnchor.constraint(equalTo: topAnchor, constant: -Theme.Space.s),
            form.bottomAnchor.constraint(equalTo: bottomAnchor),
            form.leadingAnchor.constraint(equalTo: leadingAnchor, constant: Theme.edge - Theme.cardPad),
            form.trailingAnchor.constraint(equalTo: trailingAnchor, constant: Theme.cardPad - Theme.edge),
        ])
    }

    required init?(coder: NSCoder) { fatalError("WriteView is built in code") }
}

/// A reply written in place: the last part of its mail's card, under a
/// hairline, as one more row of the list's table (`CatchUpList` asks for its
/// height and shows it).
final class ReplyComposerView: NSView {
    private let router: PanelModel
    private let form: ComposerForm

    init(router: PanelModel) {
        self.router = router
        form = ComposerForm(router: router, mode: .row)
        super.init(frame: .zero)
        let hairline = FillView(Theme.Color.separator)
        for view in [form, hairline] {
            view.translatesAutoresizingMaskIntoConstraints = false
            addSubview(view)
            view.topAnchor.constraint(equalTo: topAnchor).isActive = true
            view.leadingAnchor.constraint(equalTo: leadingAnchor, constant: Theme.cardInset).isActive = true
            view.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -Theme.cardInset).isActive = true
        }
        hairline.heightAnchor.constraint(equalToConstant: 1).isActive = true
        form.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -Theme.cardGap).isActive = true
        form.heightChanged = { [weak self] in self?.remeasure() }
    }

    required init?(coder: NSCoder) { fatalError("ReplyComposerView is built in code") }

    /// Its height for the list's width (the row adds the gap under a card).
    func height(forWidth width: CGFloat) -> CGFloat {
        form.height(forWidth: width - 2 * Theme.cardInset)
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
