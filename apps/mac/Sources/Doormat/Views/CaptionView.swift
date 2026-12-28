import AppKit
import DoormatKit

/// The mat and the board as two tabs, "On the mat 31" and "Board 3", so
/// what is pinned is always in sight (or, where those are not, a caption:
/// "New mail" over a letter a notification opened, "Found · 3"), any sync
/// problem, and that new mail is silent (with the way to System Settings).
///
/// AppKit and laid out by hand, because it changes with every switch of
/// part (Tab to the board and back, w, a search starting): as a SwiftUI
/// view in a hosting view each change re-resolved and re-laid out its text
/// and the hosting view's constraints, about 1.5 ms a switch.
final class CaptionView: NSView {
    struct Content: Equatable {
        /// Instead of the tabs (the single letter's "New mail", a part's).
        var title: String?
        var count = 0, pins = 0
        /// The page of a new email: its title larger, with a button to close it.
        var isPage = false
        /// The board is the current tab.
        var onBoard = false
        var problem: String?
        /// Why banners do not appear, when they do not.
        var silent: String?
    }

    static let height = Theme.Size.caption
    /// The caption's line, centred in its height.
    private static let midY = Theme.Size.caption / 2

    /// A tab was clicked: true for the board's.
    var click: (Bool) -> Void = { _ in }
    /// The page's close button was.
    var close: () -> Void = {}
    private let closeButton = IconButton("xmark", "Close (Esc)", size: 12, target: nil, action: nil)

    private let title = CaptionView.label(weight: .semibold)
    private let mat = PanelButton(title: "On the mat", style: .tab, target: nil, action: nil)
    private let board = PanelButton(title: "Board", style: .tab, target: nil, action: nil)
    private let problemIcon = CaptionView.symbol("exclamationmark.triangle")
    private let problem = CaptionView.label()
    private let silentIcon = CaptionView.symbol("bell.slash")
    private let silent = CaptionView.label()
    private let settings = NSButton(title: "Settings…", target: nil, action: nil)
    private var shown: Content?

    private static let padX = Theme.edge, spacing = Theme.Space.l, iconGap = Theme.Space.xs

    override init(frame: NSRect) {
        super.init(frame: frame)
        silent.stringValue = "New mail is silent"
        settings.isBordered = false
        settings.attributedTitle = NSAttributedString(string: "Settings…", attributes: [
            .font: Theme.Font.meta, .foregroundColor: Theme.Color.secondary,
        ])
        settings.toolTip = "Open System Settings › Notifications › Doormat"
        settings.target = self
        settings.action = #selector(openSettings)
        problem.lineBreakMode = .byTruncatingTail
        for tab in [mat, board] {
            tab.target = self
            tab.action = #selector(tabClicked(_:))
        }
        closeButton.target = self
        closeButton.action = #selector(closeClicked)
        for view in [closeButton, mat, board, title, problemIcon, problem, silentIcon, silent, settings] as [NSView] { addSubview(view) }
    }

    required init?(coder: NSCoder) { fatalError("CaptionView is built in code") }

    override var isFlipped: Bool { true }

    override var intrinsicContentSize: NSSize { NSSize(width: NSView.noIntrinsicMetric, height: Self.height) }

    /// Shows `content`; nothing happens when it is what is on screen.
    func show(_ content: Content) {
        guard content != shown else { return }
        shown = content
        title.stringValue = content.title ?? ""
        title.isHidden = content.title == nil
        title.font = content.isPage ? Theme.Font.title : Theme.Font.metaSemibold
        title.textColor = content.isPage ? Theme.Color.text : Theme.Color.secondary
        closeButton.isHidden = !content.isPage
        // A tab with nothing in it has no number.
        mat.set(title: "On the mat", detail: content.count > 0 ? "\(content.count)" : nil)
        board.set(title: "Board", detail: content.pins > 0 ? "\(content.pins)" : nil)
        mat.isCurrent = !content.onBoard
        board.isCurrent = content.onBoard
        for tab in [mat, board] { tab.isHidden = content.title != nil }
        let hasProblem = content.problem != nil
        problem.stringValue = content.problem ?? ""
        problem.toolTip = content.problem
        problemIcon.toolTip = content.problem
        problem.isHidden = !hasProblem
        problemIcon.isHidden = !hasProblem
        let isSilent = content.silent != nil
        silent.toolTip = content.silent
        silentIcon.toolTip = content.silent
        for view in [silent, silentIcon, settings] as [NSView] where view.isHidden == isSilent { view.isHidden = !isSilent }
        needsLayout = true
    }

    override func layout() {
        super.layout()
        let midY = Self.midY
        // Frames from the cells' sizes: a control's intrinsic size is its
        // alignment rectangle, a few points narrower than the frame its
        // text needs.
        func size(_ view: NSView) -> NSSize {
            guard let control = view as? NSControl, let cell = control.cell else { return view.intrinsicContentSize }
            let s = cell.cellSize
            return NSSize(width: ceil(s.width), height: ceil(s.height))
        }
        func place(_ view: NSView, x: CGFloat, width: CGFloat, height: CGFloat) {
            let frame = NSRect(x: x, y: (midY - height / 2).rounded(), width: max(0, width), height: height)
            if view.frame != frame { view.frame = frame }
        }
        // Right to left: "New mail is silent" and its
        // Settings link, then the problem, which takes what is left. A label
        // draws its text 2 points inside its frame, so the outer ones reach
        // 2 points into the padding to put the text where SwiftUI's was.
        var right = bounds.width - Self.padX + 2 + Self.spacing
        if !closeButton.isHidden {
            let size = IconButton.size
            right = bounds.width - Theme.cardInset
            place(closeButton, x: right - size.width, width: size.width, height: size.height)
            right -= size.width
        }
        if !silent.isHidden {
            for view in [settings, silent] as [NSView] {
                let s = size(view)
                right -= Self.spacing + s.width
                place(view, x: right, width: s.width, height: s.height)
            }
            let icon = silentIcon.image?.size ?? .zero
            right -= Self.iconGap + icon.width
            place(silentIcon, x: right, width: icon.width, height: icon.height)
        }
        var titleEnd = Theme.cardInset
        if title.isHidden {
            for tab in [mat, board] {
                place(tab, x: titleEnd, width: tab.size.width, height: tab.size.height)
                titleEnd += tab.size.width + Theme.Space.xs
            }
        } else {
            let titleSize = size(title)
            place(title, x: Self.padX - 2, width: min(titleSize.width, max(0, right - Self.padX)), height: titleSize.height)
            titleEnd = Self.padX - 2 + titleSize.width
        }
        if !problem.isHidden {
            let left = titleEnd + 8
            let icon = problemIcon.image?.size ?? .zero
            let available = right - Self.spacing - left
            let s = size(problem)
            let w = min(s.width, max(0, available - icon.width - Self.iconGap))
            let x = right - Self.spacing - w
            place(problem, x: x, width: w, height: s.height)
            place(problemIcon, x: x - Self.iconGap - icon.width, width: icon.width, height: icon.height)
        }
    }

    @objc private func tabClicked(_ tab: NSButton) { click(tab === board) }

    @objc private func closeClicked() { close() }

    @objc private func openSettings() { SystemBannerCenter.openSettings() }

    private static func label(weight: NSFont.Weight = .regular) -> NSTextField {
        let label = NSTextField(labelWithString: "")
        label.font = .systemFont(ofSize: Theme.Font.meta.pointSize, weight: weight)
        label.textColor = Theme.Color.secondary
        label.lineBreakMode = .byTruncatingTail
        return label
    }

    private static func symbol(_ name: String) -> NSImageView {
        let view = NSImageView()
        view.image = NSImage(systemSymbolName: name, accessibilityDescription: nil)?
            .withSymbolConfiguration(.init(pointSize: 11, weight: .regular, scale: .medium))
        view.contentTintColor = Theme.Color.secondary
        view.isHidden = true
        return view
    }

    /// What the caption says for the part on screen.
    @MainActor
    static func content(_ router: PanelModel, _ announcer: MailAnnouncer) -> Content {
        let model = router.list
        let part = router.caption
        let permission = announcer.permission
        return Content(title: router.showsTabs ? nil : part?.title ?? "New mail", count: model.counts.inbox,
                       pins: router.board.rows.count, isPage: router.view == .write, onBoard: router.view == .board,
                       problem: model.listProblem ?? model.syncProblem,
                       silent: permission.silent ? silence(permission) : nil)
    }

    private static func silence(_ permission: NotificationPermission) -> String {
        switch permission {
        case .bannersOff: "Banners are off: new mail is silent"
        case .refused: "macOS refused notifications: new mail is silent"
        default: "Notifications are off: new mail is silent"
        }
    }
}
