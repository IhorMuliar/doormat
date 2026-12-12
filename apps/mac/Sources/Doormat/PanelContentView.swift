import AppKit
import DoormatKit
import SwiftUI

/// The panel's content: an AppKit container that lays out the parts, each
/// drawn by its own small SwiftUI view, around the AppKit list.
///
/// ```
/// search field  AppKit    SearchBarView, over the list, the board and the
///                         results (not over a single letter or new mail),
///                         a hairline under it
/// caption       AppKit    CaptionView: "On the mat · 3", "The board",
///                         "New mail", sync problem, notifications off, esc
///                         hint
/// body          one of:   CatchUpList (AppKit; a single letter is its one
///                         row, open; a reply in place is a row under its
///                         letter), the empty state (SwiftUI), BoardView,
///                         FindView, WriteView
/// action bar    AppKit    ActionBarView, the buttons for what is on screen
/// toast         SwiftUI   over the bottom of the body
/// ```
///
/// Why this split: each SwiftUI part observes only what it draws, so a key
/// press redraws the parts it changes and nothing re-lays out the panel as a
/// whole; the list, where every key press lands, is not in SwiftUI at all,
/// and neither are the caption and the action bar, which change with every
/// switch of part (in SwiftUI those two cost 10 ms a Tab). The action bar's
/// buttons are made once the panel is ready (`prepareForFirstUse`).
/// Which body shows is the router's `view` (see `PanelModel`); each part's
/// own view is its package's file, so the parts are built apart.
final class PanelContentView: NSView {
    let list = CatchUpList()
    private let router: PanelModel
    private var observer: ModelObserver?
    private var actionsObserver: ModelObserver?
    private let actions = ActionBarView()
    private var captionObserver: ModelObserver?
    private let caption = CaptionView()
    private let searchBar: SearchBarView
    private var searchFocusSeen = 0
    /// What the search field was last told: to have the keys, or not.
    private var searchFocusWanted = false
    /// The part on screen last time the model was applied.
    private var shownView: PanelModel.View?
    private let body = NSView()
    private let rule = NSBox()
    /// Made after launch (`prepareForFirstUse`), or when first needed if
    /// that is sooner: the two SwiftUI parts (the first hosting view starts
    /// SwiftUI, about 11 ms) and the two composers (about 7 ms), which were
    /// part of launch.
    private var empty: NSView?
    private var toast: NSView?
    private var write: WriteView?
    private var composer: ReplyComposerView?
    private var toastObserver: ModelObserver?

    init(router: PanelModel, announcer: MailAnnouncer) {
        self.router = router
        searchBar = SearchBarView(router: router)
        super.init(frame: .zero)
        let model = router.list
        let searchBar = self.searchBar
        let caption = self.caption
        let actions = self.actions
        let board = BoardView(router: router)
        let find = FindView(router: router)
        let rule = self.rule
        rule.boxType = .separator
        list.click = { [weak router] id in
            guard let router, router.view == .list || router.view == .single, !router.compose.isReplying else { return }
            router.list.click(id)
        }
        list.shown = { [weak model] id in model?.selectionShown(id) }
        list.composerHeight = { [weak self] width in self?.composer?.height(forWidth: width) ?? 0 }

        let body = self.body
        for view in [list.scrollView, board, find] as [NSView] { fill(view) }
        // The material first, under everything (see `Theme.material`).
        let background = Theme.backgroundView()
        background.translatesAutoresizingMaskIntoConstraints = false
        addSubview(background)
        NSLayoutConstraint.activate([
            background.topAnchor.constraint(equalTo: topAnchor),
            background.bottomAnchor.constraint(equalTo: bottomAnchor),
            background.leadingAnchor.constraint(equalTo: leadingAnchor),
            background.trailingAnchor.constraint(equalTo: trailingAnchor),
        ])
        let stack = NSStackView(views: [searchBar, rule, caption, body, actions])
        stack.orientation = .vertical
        stack.alignment = .leading
        // Edge to edge, the body taking what the bars leave. With the
        // default (gravity areas) the stack may leave a gap at its bottom
        // instead of stretching a view, and the body, whose parts have no
        // height of their own, shrank to its smallest (the results' header,
        // 28 points), the action bar under it and the panel empty below.
        stack.distribution = .fill
        stack.spacing = 0
        stack.detachesHiddenViews = true
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        for view in [searchBar, rule, caption, body, actions] as [NSView] {
            view.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true
        }
        body.setContentHuggingPriority(.defaultLow, for: .vertical)
        body.setContentCompressionResistancePriority(.defaultLow, for: .vertical)
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: topAnchor),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor),
            stack.leadingAnchor.constraint(equalTo: leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor),
            caption.heightAnchor.constraint(equalToConstant: CaptionView.height),
        ])

        actions.perform = { [weak router] command in router?.handle(command) }
        captionObserver = ModelObserver { [weak self, announcer] in
            guard let self else { return }
            self.caption.show(CaptionView.content(self.router, announcer))
        }
        // A toast before the parts are prepared makes its view at once.
        toastObserver = ModelObserver { [weak self] in
            guard let self, self.toast == nil, self.router.toaster.toast != nil else { return }
            self.makeToast()
        }
        actionsObserver = ModelObserver { [weak self] in
            guard let self else { return }
            self.actions.show(self.router.actions)
        }
        observer = ModelObserver { [weak self] in
            guard let self else { return }
            let router = self.router
            let model = router.list
            let view = router.view
            let replying = router.compose.replyingTo
            if replying != nil || view == .write { self.makeComposers() }
            var showList = false
            if view == .single {
                if let single = model.single {
                    self.list.apply(rows: [single], junkStart: 1, selectedID: single.id, openID: single.id,
                                    letter: model.letter, composerFor: replying)
                } else if let open = router.partLetter {
                    self.list.apply(rows: [open.row], junkStart: 1, selectedID: open.row.id, openID: open.row.id,
                                    letter: open.letter, composerFor: replying)
                }
                showList = true
            } else if view == .list {
                self.list.apply(rows: model.rows, junkStart: model.junkStart, selectedID: model.selectedID,
                                openID: model.openID, letter: model.letter, composerFor: replying)
                showList = model.loadProblem == nil && !model.rows.isEmpty
            }
            if self.list.scrollView.isHidden == showList { self.list.scrollView.isHidden = !showList }
            let showEmpty = view == .list && !showList
            if showEmpty || self.empty != nil {
                let empty = self.makeEmpty()
                if empty.isHidden == showEmpty { empty.isHidden = !showEmpty }
            }
            if board.isHidden == (view == .board) { board.isHidden = view != .board }
            if find.isHidden == (view == .find) { find.isHidden = view != .find }
            if let write = self.write, write.isHidden == (view == .write) { write.isHidden = view != .write }
            let showSearch = router.showsSearchField
            if searchBar.isHidden == showSearch { searchBar.isHidden = !showSearch }
            if rule.isHidden == showSearch { rule.isHidden = !showSearch }
            searchBar.show(query: router.search.query, files: router.search.files)
            // The search field has the keys exactly while the model wants
            // it to: taken on the board, the results and `/`, given up when
            // that ends (Tab back to the mat, a letter opened on its own).
            let wants = router.wantsSearchFocus
            let asked = router.searchFocusRequests != self.searchFocusSeen
            self.searchFocusSeen = router.searchFocusRequests
            if wants != self.searchFocusWanted || asked { self.placeSearchFocus() }
            if view != self.shownView {
                self.shownView = view
                // After this pass's observation: the part reads its model.
                RunLoop.main.perform { [weak router] in MainActor.assumeIsolated { router?.partShown() } }
            }
        }
    }

    /// The panel is on screen (every show): the part on screen is told, and
    /// the search field takes the keys if it should have them.
    func panelShown() {
        router.panelShown()
        placeSearchFocus()
    }

    /// The search field has the keys exactly while the model wants it to,
    /// and otherwise does not: a field left focused while the panel was
    /// hidden (or by AppKit as the panel was ordered in) would take the
    /// list's keys.
    private func placeSearchFocus() {
        searchFocusWanted = router.wantsSearchFocus
        if searchFocusWanted {
            searchBar.focus()
        } else if searchBar.isEditing {
            window?.makeFirstResponder(nil)
        }
    }

    /// The panel was ordered out.
    func panelHidden() {
        router.panelHidden()
    }

    /// Once the panel is ready and the main thread idle (after launch):
    /// makes the parts left out of launch, and the action bar's buttons for
    /// the board, the results, a letter on the mat and a junk letter, so the
    /// first Tab or search does not make them (about 0.5 ms a button).
    func prepareForFirstUse() {
        makeComposers()
        _ = makeEmpty()
        makeToast()
        let list = router.list
        var sets = [router.board.actions, router.search.actions]
        for row in [list.rows.first { $0.place == .inbox }, list.rows.first { $0.place == .junk }] {
            guard let row else { continue }
            sets.append(ListActions.set(for: row, single: false))
            sets.append(ListActions.set(for: row, single: true))
        }
        actions.prepare(sets)
    }

    required init?(coder: NSCoder) { fatalError("PanelContentView is built in code") }

    /// The bars, the body and the toast, for the layout tests.
    var layoutParts: (searchBar: NSView, caption: NSView, rule: NSView, body: NSView, actions: NSView, toast: NSView?) {
        (searchBar, caption, rule, body, actions, toast)
    }

    // MARK: Parts made after launch

    /// Adds `view` to the body, filling it.
    private func fill(_ view: NSView) {
        view.translatesAutoresizingMaskIntoConstraints = false
        body.addSubview(view)
        NSLayoutConstraint.activate([
            view.topAnchor.constraint(equalTo: body.topAnchor),
            view.bottomAnchor.constraint(equalTo: body.bottomAnchor),
            view.leadingAnchor.constraint(equalTo: body.leadingAnchor),
            view.trailingAnchor.constraint(equalTo: body.trailingAnchor),
        ])
    }

    /// The empty state, made hidden the first time.
    private func makeEmpty() -> NSView {
        if let empty { return empty }
        let view = Self.host(EmptyStateHost(model: router.list))
        view.isHidden = true
        fill(view)
        empty = view
        return view
    }

    private func makeToast() {
        guard toast == nil else { return }
        let view = Self.host(ToastHost(router: router))
        view.translatesAutoresizingMaskIntoConstraints = false
        addSubview(view)
        NSLayoutConstraint.activate([
            view.centerXAnchor.constraint(equalTo: centerXAnchor),
            view.bottomAnchor.constraint(equalTo: body.bottomAnchor, constant: -10),
            view.widthAnchor.constraint(lessThanOrEqualTo: widthAnchor, constant: -32),
        ])
        toast = view
    }

    /// The write sheet (hidden) and the reply composer the list shows as a
    /// row; each follows the compose model from when it is made.
    private func makeComposers() {
        guard write == nil else { return }
        let sheet = WriteView(router: router)
        sheet.isHidden = true
        fill(sheet)
        write = sheet
        let row = ReplyComposerView(router: router)
        composer = row
        list.composerView = row
    }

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
