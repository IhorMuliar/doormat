import AppKit
import DoormatKit
import SwiftUI

/// The panel's content: an AppKit container that lays out the parts, each
/// drawn by its own small SwiftUI view, around the AppKit list.
///
/// ```
/// caption       SwiftUI   "On the mat · 3" or "New mail", sync problem,
///                         notifications off, esc hint
/// list          AppKit    CatchUpList (or, when empty, a SwiftUI message);
///                         a letter a notification opened is its one row,
///                         open
/// action bar    SwiftUI   the selected row's actions
/// toast         SwiftUI   over the bottom of the list
/// ```
///
/// Why this split: each SwiftUI part observes only what it draws, so a key
/// press redraws the parts it changes and nothing re-lays out the panel as a
/// whole; the list, where every key press lands, is not in SwiftUI at all.
/// Search, the board and writing become further parts swapped in for the
/// list here, without touching the others.
final class PanelContentView: NSView {
    let list = CatchUpList()
    private let model: CatchUpModel
    private var observer: ModelObserver?

    init(model: CatchUpModel, announcer: MailAnnouncer) {
        self.model = model
        super.init(frame: .zero)
        let caption = Self.host(CaptionHost(model: model, announcer: announcer))
        let empty = Self.host(EmptyStateHost(model: model))
        let actions = Self.host(ActionBarHost(model: model))
        let toast = Self.host(ToastHost(model: model))
        let rule = NSBox()
        rule.boxType = .separator
        list.click = { [weak model] id in model?.click(id) }
        list.shown = { [weak model] id in model?.selectionShown(id) }

        for view in [caption, rule, list.scrollView, empty, actions, toast] as [NSView] {
            view.translatesAutoresizingMaskIntoConstraints = false
            addSubview(view)
        }
        NSLayoutConstraint.activate([
            caption.topAnchor.constraint(equalTo: topAnchor),
            caption.leadingAnchor.constraint(equalTo: leadingAnchor),
            caption.trailingAnchor.constraint(equalTo: trailingAnchor),
            caption.heightAnchor.constraint(equalToConstant: 32),
            rule.topAnchor.constraint(equalTo: caption.bottomAnchor),
            rule.leadingAnchor.constraint(equalTo: leadingAnchor),
            rule.trailingAnchor.constraint(equalTo: trailingAnchor),
            list.scrollView.topAnchor.constraint(equalTo: rule.bottomAnchor),
            list.scrollView.leadingAnchor.constraint(equalTo: leadingAnchor),
            list.scrollView.trailingAnchor.constraint(equalTo: trailingAnchor),
            list.scrollView.bottomAnchor.constraint(equalTo: actions.topAnchor),
            empty.topAnchor.constraint(equalTo: list.scrollView.topAnchor),
            empty.bottomAnchor.constraint(equalTo: list.scrollView.bottomAnchor),
            empty.leadingAnchor.constraint(equalTo: leadingAnchor),
            empty.trailingAnchor.constraint(equalTo: trailingAnchor),
            actions.leadingAnchor.constraint(equalTo: leadingAnchor),
            actions.trailingAnchor.constraint(equalTo: trailingAnchor),
            actions.bottomAnchor.constraint(equalTo: bottomAnchor),
            toast.centerXAnchor.constraint(equalTo: centerXAnchor),
            toast.bottomAnchor.constraint(equalTo: list.scrollView.bottomAnchor, constant: -10),
            toast.widthAnchor.constraint(lessThanOrEqualTo: widthAnchor, constant: -32),
        ])

        observer = ModelObserver { [weak self] in
            guard let self else { return }
            let model = self.model
            if let single = model.single {
                self.list.apply(rows: [single], junkStart: 1, selectedID: single.id, openID: single.id, letter: model.letter)
            } else {
                self.list.apply(rows: model.rows, junkStart: model.junkStart, selectedID: model.selectedID,
                                openID: model.openID, letter: model.letter)
            }
            let showList = model.single != nil || (model.loadProblem == nil && !model.rows.isEmpty)
            if self.list.scrollView.isHidden == showList { self.list.scrollView.isHidden = !showList }
            if empty.isHidden != showList { empty.isHidden = showList }
        }
    }

    required init?(coder: NSCoder) { fatalError("PanelContentView is built in code") }

    /// A hosting view that sizes to its SwiftUI content.
    private static func host<Content: View>(_ view: Content) -> NSHostingView<Content> {
        let host = NSHostingView(rootView: view)
        host.sizingOptions = [.intrinsicContentSize]
        // The caption sits in the hidden title bar's strip; no part should be
        // pushed down by the window's safe area.
        host.safeAreaRegions = []
        return host
    }
}
