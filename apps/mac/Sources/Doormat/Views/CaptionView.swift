import AppKit
import DoormatKit

/// The caption: "On the mat · 3" (or "New mail" over a letter a
/// notification opened, or the caption of the part on screen), any sync
/// problem, that new mail is silent (with the way to System Settings), and
/// the Esc hint.
///
/// AppKit and laid out by hand, because it changes with every switch of
/// part (Tab to the board and back, w, a search starting): as a SwiftUI
/// view in a hosting view each change re-resolved and re-laid out its text
/// and the hosting view's constraints, about 1.5 ms a switch.
final class CaptionView: NSView {
    struct Content: Equatable {
        /// Instead of the count (the single letter's "New mail", a part's).
        var title: String?
        var count: Int
        var problem: String?
        /// Why banners do not appear, when they do not.
        var silent: String?
        /// What Esc does here ("hide", "back", "clear", "cancel").
        var escape: String

        var titleText: String { title ?? (count > 0 ? "On the mat · \(count)" : "Nothing on the mat") }
    }

    static let height = Theme.Size.caption
    /// The caption's line, centred in its height.
    private static let midY = Theme.Size.caption / 2

    private let title = CaptionView.label(weight: .semibold)
    private let problemIcon = CaptionView.symbol("exclamationmark.triangle")
    private let problem = CaptionView.label()
    private let silentIcon = CaptionView.symbol("bell.slash")
    private let silent = CaptionView.label()
    private let settings = NSButton(title: "Settings…", target: nil, action: nil)
    private let escape = KeyHintView()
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
        for view in [title, problemIcon, problem, silentIcon, silent, settings, escape] as [NSView] { addSubview(view) }
    }

    required init?(coder: NSCoder) { fatalError("CaptionView is built in code") }

    override var isFlipped: Bool { true }

    override var intrinsicContentSize: NSSize { NSSize(width: NSView.noIntrinsicMetric, height: Self.height) }

    /// Shows `content`; nothing happens when it is what is on screen.
    func show(_ content: Content) {
        guard content != shown else { return }
        shown = content
        let titleText = content.titleText
        if title.stringValue != titleText { title.stringValue = titleText }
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
        escape.show(key: "Esc", text: content.escape)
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
        // Right to left: the Esc hint, then "New mail is silent" and its
        // Settings link, then the problem, which takes what is left. A label
        // draws its text 2 points inside its frame, so the outer ones reach
        // 2 points into the padding to put the text where SwiftUI's was.
        var right = bounds.width - Self.padX + 2
        let esc = escape.intrinsicContentSize
        right -= esc.width + 2
        place(escape, x: right, width: esc.width, height: esc.height)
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
        let titleSize = size(title)
        place(title, x: Self.padX - 2, width: min(titleSize.width, max(0, right - Self.padX)), height: titleSize.height)
        if !problem.isHidden {
            let left = Self.padX - 2 + titleSize.width + 8
            let icon = problemIcon.image?.size ?? .zero
            let available = right - Self.spacing - left
            let s = size(problem)
            let w = min(s.width, max(0, available - icon.width - Self.iconGap))
            let x = right - Self.spacing - w
            place(problem, x: x, width: w, height: s.height)
            place(problemIcon, x: x - Self.iconGap - icon.width, width: icon.width, height: icon.height)
        }
    }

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
        return Content(title: part?.title ?? (model.single != nil ? "New mail" : nil), count: model.counts.inbox,
                       problem: model.listProblem ?? model.syncProblem,
                       silent: permission.silent ? silence(permission) : nil,
                       escape: part?.escape ?? "hide")
    }

    private static func silence(_ permission: NotificationPermission) -> String {
        switch permission {
        case .bannersOff: "Banners are off: new mail is silent"
        case .refused: "macOS refused notifications: new mail is silent"
        default: "Notifications are off: new mail is silent"
        }
    }
}

/// A key hint and what it does ("Esc hide"): the key in its cap, then the
/// words, drawn in one pass.
final class KeyHintView: NSView {
    private var key = ""
    private var text = ""
    private var size = NSSize.zero

    func show(key: String, text: String) {
        guard key != self.key || text != self.text else { return }
        self.key = key
        self.text = text
        let cap = KeyCap.size(key, font: Theme.Font.captionKey)
        let words = (" \(text)" as NSString).size(withAttributes: [.font: Theme.Font.meta])
        size = NSSize(width: cap.width + ceil(words.width), height: cap.height)
        invalidateIntrinsicContentSize()
        needsDisplay = true
    }

    override var intrinsicContentSize: NSSize { size }

    override func draw(_ dirtyRect: NSRect) {
        KeyCap.draw(key, x: 0, midY: bounds.midY, font: Theme.Font.captionKey, text: Theme.Color.secondary,
                    fill: Theme.Color.fillStrong)
        let cap = KeyCap.size(key, font: Theme.Font.captionKey)
        let attributes: [NSAttributedString.Key: Any] = [.font: Theme.Font.meta, .foregroundColor: Theme.Color.secondary]
        let words = " \(text)" as NSString
        let h = words.size(withAttributes: attributes).height
        words.draw(at: NSPoint(x: cap.width, y: bounds.midY - h / 2), withAttributes: attributes)
    }
}
