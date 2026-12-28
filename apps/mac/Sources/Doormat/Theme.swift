import AppKit
import SwiftUI

/// Every value the panel draws with: type, spacing, colour, radii, and the
/// few drawn parts that use them (key hints, buttons, the row selection).
/// Every view reads from here, so the parts cannot drift apart. The look
/// ("Spotlight": the panel is a translucent material called up over other
/// work, the search line is the largest thing on it, rows sit on the
/// material and the selection is the system's filled accent) and the reason
/// for each value are in `docs/knowledge/decisions/visual-design.md`.
///
/// Only what AppKit draws cheaply: system fonts (SF Pro, SF Mono), semantic
/// system colours, the accent colour, one `NSVisualEffectView`, plain fills.
@MainActor
enum Theme {
    // MARK: Spacing

    /// The one spacing scale, in points.
    enum Space {
        static let xxs: CGFloat = 2
        static let xs: CGFloat = 4
        static let s: CGFloat = 6
        static let m: CGFloat = 8
        static let l: CGFloat = 10
        static let xl: CGFloat = 12
        static let xxl: CGFloat = 16
        static let xxxl: CGFloat = 20
    }

    /// Where every line of text starts, from the panel's left (and where it
    /// ends, from its right): the search glyph, the caption, row text, the
    /// action bar's first title.
    static let edge: CGFloat = Space.xxl
    /// How far a row's selection sits in from the panel's sides; a row pads
    /// its text `edge - rowInset` inside the selection.
    static let rowInset: CGFloat = Space.s

    // MARK: Sizes

    enum Size {
        /// The search bar, the hero: 21-point text on a 54-point line.
        static let searchBar: CGFloat = 54
        static let searchGlyph: CGFloat = 17
        /// The caption: an 11-point line centred in 32. Never less: with no
        /// search bar the caption is the panel's top, in the hidden title
        /// bar's 32-point strip, and a list reaching into that strip gets
        /// macOS 26's scroll edge effect (a blur over its first rows).
        static let caption: CGFloat = 32
        /// The action bar's buttons row, without a note.
        static let actionBar: CGFloat = 42
        /// A two-line row: 6, a 17-point line, 1, a 17-point line, 5.
        static let row: CGFloat = 46
        /// What a junk reason line adds to a row.
        static let reasonLine: CGFloat = 16
        /// A group heading ("Junk · 5", "Until a date"): 10, 14, 4.
        static let heading: CGFloat = 28
        /// The line of a row's text, and of the letter's.
        static let line: CGFloat = 17
        static let letterLine: CGFloat = 19
        /// A key hint's cap.
        static let key: CGFloat = 17
        /// A small control: a chip, a composer field, a button.
        static let control: CGFloat = 22
        /// The 2-point rule down the left of an open letter.
        static let letterRule: CGFloat = 2
    }

    // MARK: Radii

    /// Concentric: the panel's 16 minus the rows' 6-point inset gives the
    /// rows' and wells' 10, so a selected row's corners follow the panel's.
    enum Radius {
        static let panel: CGFloat = 16
        static let row: CGFloat = 10
        static let control: CGFloat = 6
        static let key: CGFloat = 4
    }

    // MARK: Type

    /// SF Pro and SF Mono only, in four sizes: 21 (search), 13 (body and
    /// letter), 11 (meta), 28 (a one-time code); 12 and 12.5 for controls.
    @MainActor
    enum Font {
        static let search = NSFont.systemFont(ofSize: 21)
        static let body = NSFont.systemFont(ofSize: 13)
        static let bodyMedium = NSFont.systemFont(ofSize: 13, weight: .medium)
        static let bodySemibold = NSFont.systemFont(ofSize: 13, weight: .semibold)
        /// Unseen mail's sender; seen is regular; junk a step lighter.
        static func sender(seen: Bool, junk: Bool) -> NSFont {
            seen ? body : junk ? bodyMedium : bodySemibold
        }
        static let meta = NSFont.systemFont(ofSize: 11)
        static let metaMedium = NSFont.systemFont(ofSize: 11, weight: .medium)
        static let metaSemibold = NSFont.systemFont(ofSize: 11, weight: .semibold)
        /// Times: tabular figures, so they line up down the list.
        static let time = NSFont.monospacedDigitSystemFont(ofSize: 11, weight: .regular)
        /// A search hit line.
        static let hit = NSFont.systemFont(ofSize: 12)
        /// Buttons in the action bar and the composer.
        static let action = NSFont.systemFont(ofSize: 12.5)
        static let actionProminent = NSFont.systemFont(ofSize: 12.5, weight: .semibold)
        /// Chips and the search bar's buttons.
        static let chip = NSFont.systemFont(ofSize: 12)
        static let quiet = NSFont.systemFont(ofSize: 12, weight: .medium)
        static let key = NSFont.systemFont(ofSize: 11, weight: .medium)
        static let captionKey = NSFont.systemFont(ofSize: 10, weight: .medium)
        /// SF Mono, only for one-time codes and junk reasons.
        static let code = NSFont.monospacedSystemFont(ofSize: 11, weight: .medium)
        static let reason = NSFont.monospacedSystemFont(ofSize: 11, weight: .regular)
        static let bigCode = NSFont.monospacedSystemFont(ofSize: 28, weight: .medium)
        static let link = NSFont.systemFont(ofSize: 11.5, weight: .medium)
        static let field = NSFont.systemFont(ofSize: 12.5)
        static let fieldMedium = NSFont.systemFont(ofSize: 12.5, weight: .medium)
    }

    // MARK: Colour

    /// Semantic system colours, so light, dark, increased contrast and the
    /// owner's accent colour come from the system.
    @MainActor
    enum Color {
        static let text = NSColor.labelColor
        static let secondary = NSColor.secondaryLabelColor
        /// Placeholders and what cannot be pressed now.
        static let faint = NSColor.tertiaryLabelColor
        static let separator = NSColor.separatorColor
        /// Chips, key hints, quiet buttons, wells.
        static let fill = NSColor.quaternarySystemFill
        /// Key caps, pressed, buttons on a well.
        static let fillStrong = NSColor.tertiarySystemFill
        static let accent = NSColor.controlAccentColor
        /// Text in the accent: codes, links, pin dates, the first action.
        /// With the Graphite accent the accent is a grey that reads as
        /// disabled, so such text is the label colour there (it keeps its
        /// weight or face: semibold, SF Mono).
        static let accentText = NSColor(name: "doormat.accentText") { _ in
            let accent = NSColor.controlAccentColor.usingColorSpace(.sRGB)
            return (accent?.saturationComponent ?? 1) < 0.15 ? .labelColor : .controlAccentColor
        }
        /// A selected row while the list has the keys.
        static let selection = NSColor.selectedContentBackgroundColor
        /// A selected row while the keys are elsewhere (its reply below).
        static let selectionUnfocused = NSColor.unemphasizedSelectedContentBackgroundColor
        /// Text on the selection and on the accent.
        static let onAccent = NSColor.white
        static let onAccentSecondary = NSColor.white.withAlphaComponent(0.78)
        /// Junk, and what needs doing before it can go on ("Choose who this
        /// is from"): system orange, darkened in light so it reads as text.
        static let warning = NSColor(name: "doormat.warning") { appearance in
            appearance.isDark ? .systemOrange : NSColor(srgbRed: 0.77, green: 0.33, blue: 0, alpha: 1)
        }
        static let warningFill = NSColor(name: "doormat.warningFill") { appearance in
            NSColor.systemOrange.withAlphaComponent(appearance.isDark ? 0.16 : 0.14)
        }
        /// Only what failed (a send that failed, a file that could not be fetched).
        static let error = NSColor.systemRed
        /// A search match, under the text's own colour.
        static let match = NSColor(name: "doormat.match") { appearance in
            NSColor.systemYellow.withAlphaComponent(appearance.isDark ? 0.36 : 0.45)
        }
        /// The composer's text well on the material.
        static let well = NSColor(name: "doormat.well") { appearance in
            appearance.isDark ? NSColor.black.withAlphaComponent(0.25) : NSColor.white.withAlphaComponent(0.7)
        }
        /// The toast: an inverted capsule (dark on light, light on dark).
        static let toast = NSColor(name: "doormat.toast") { appearance in
            appearance.isDark ? NSColor(white: 0.93, alpha: 0.96) : NSColor(white: 0.12, alpha: 0.9)
        }
        static let onToast = NSColor(name: "doormat.onToast") { appearance in
            appearance.isDark ? NSColor(white: 0.07, alpha: 1) : .white
        }
        static let onToastSecondary = NSColor(name: "doormat.onToastSecondary") { appearance in
            appearance.isDark ? NSColor(white: 0, alpha: 0.55) : NSColor(white: 1, alpha: 0.62)
        }
    }

    /// The panel's background: the popover material, blended with what is
    /// behind the window, kept active while the app is not frontmost (the
    /// panel never activates it).
    static let material = NSVisualEffectView.Material.popover

    static func backgroundView() -> NSVisualEffectView {
        let view = NSVisualEffectView()
        view.material = material
        view.blendingMode = .behindWindow
        view.state = .active
        return view
    }

    // MARK: Shared parts

    /// A plain label: no bezel, truncating at its end.
    static func label(_ font: NSFont = Font.body, _ color: NSColor = Color.text) -> NSTextField {
        let label = NSTextField(labelWithString: "")
        label.font = font
        label.textColor = color
        label.lineBreakMode = .byTruncatingTail
        return label
    }

    /// The width a label needs to draw its text whole: its intrinsic width
    /// is the bare text, but the cell draws inset by about 2 points a side.
    static func fit(_ label: NSTextField) -> CGFloat {
        ceil(label.intrinsicContentSize.width) + 6
    }

    /// A list, the board or the results: a plain table on the material,
    /// whose rows draw `PanelRowView`'s selection. The table never selects
    /// by itself; the model does.
    static func configure(_ table: NSTableView, _ scrollView: NSScrollView) {
        table.headerView = nil
        table.style = .plain
        table.selectionHighlightStyle = .regular
        table.allowsEmptySelection = true
        table.intercellSpacing = .zero
        table.backgroundColor = .clear
        table.usesAutomaticRowHeights = false
        table.columnAutoresizingStyle = .uniformColumnAutoresizingStyle
        table.focusRingType = .none
        table.refusesFirstResponder = true
        table.gridStyleMask = []
        scrollView.documentView = table
        scrollView.drawsBackground = false
        scrollView.hasVerticalScroller = true
        scrollView.autohidesScrollers = true
        scrollView.automaticallyAdjustsContentInsets = false
        scrollView.contentInsets = NSEdgeInsets(top: Space.xxs, left: 0, bottom: Space.xs, right: 0)
    }
}

extension NSAppearance {
    var isDark: Bool { bestMatch(from: [.aqua, .darkAqua]) == .darkAqua }
}

// MARK: - Key hints

/// A key hint ("⌫", "Enter", "⌘Enter") drawn as a small cap: the key's name
/// on a fill, 4-point corners. Drawn, not a view, so a button or the
/// caption draws it with its title in one pass.
@MainActor
enum KeyCap {
    static func size(_ key: String, font: NSFont = Theme.Font.key) -> NSSize {
        let text = (key as NSString).size(withAttributes: [.font: font])
        let height = font.pointSize >= 11 ? Theme.Size.key : 15
        return NSSize(width: ceil(text.width) + (font.pointSize >= 11 ? 10 : 8), height: height)
    }

    /// Draws the cap with its left edge at `x`, centred on `midY` (flipped
    /// or not, the cap is symmetric).
    static func draw(_ key: String, x: CGFloat, midY: CGFloat, font: NSFont = Theme.Font.key,
                     text: NSColor, fill: NSColor?) {
        let s = size(key, font: font)
        let rect = NSRect(x: x, y: (midY - s.height / 2).rounded(), width: s.width, height: s.height)
        if let fill {
            fill.setFill()
            NSBezierPath(roundedRect: rect, xRadius: Theme.Radius.key, yRadius: Theme.Radius.key).fill()
        }
        let attributes: [NSAttributedString.Key: Any] = [.font: font, .foregroundColor: text]
        let t = (key as NSString).size(withAttributes: attributes)
        (key as NSString).draw(at: NSPoint(x: rect.midX - t.width / 2, y: rect.midY - t.height / 2),
                               withAttributes: attributes)
    }
}

// MARK: - Buttons

/// Every button on the panel, drawn from the theme: a title and, after it,
/// its key hint. Drawn by hand (no bezel), so a button is one view, measured
/// once, and looks the same in the action bar, the composer and the chips.
class PanelButton: NSButton {
    enum Style {
        /// The action bar: borderless text.
        case plain
        /// The action bar's first action: accent, semibold.
        case prominent
        /// On a well (the composer): a fill.
        case filled
        /// The composer's Send: accent fill, white text.
        case filledProminent
        /// A chip ("Pen Store 3", an address to send from): a capsule fill,
        /// accent when on.
        case chip
        /// The search bar's Files and Write: a quiet fill, accent when on.
        case quiet
        /// From, before it is chosen: the warning tint.
        case warning
    }

    var style: Style { didSet { remeasure() } }
    private(set) var key: String?
    /// After the title, in the secondary colour ("Pen Store" then "3").
    private(set) var detail: String?
    private var measured = NSSize.zero

    init(title: String, key: String? = nil, detail: String? = nil, style: Style, target: AnyObject?, action: Selector?) {
        self.style = style
        self.key = key
        self.detail = detail
        super.init(frame: .zero)
        self.title = title
        self.target = target
        self.action = action
        isBordered = false
        setButtonType(.momentaryPushIn)
        focusRingType = .none
        setAccessibilityLabel([title, detail, key].compactMap { $0 }.joined(separator: ", "))
        remeasure()
    }

    required init?(coder: NSCoder) { fatalError("PanelButton is built in code") }

    /// A new title (and detail); measured again only when it changed.
    func set(title: String, detail: String? = nil, key: String? = nil) {
        guard title != self.title || detail != self.detail || key != self.key else { return }
        self.title = title
        self.detail = detail
        self.key = key
        setAccessibilityLabel([title, detail, key].compactMap { $0 }.joined(separator: ", "))
        remeasure()
        needsDisplay = true
    }

    override var state: NSControl.StateValue { didSet { if oldValue != state { needsDisplay = true } } }
    override var isHighlighted: Bool { didSet { if oldValue != isHighlighted { needsDisplay = true } } }

    private var isOn: Bool { (style == .chip || style == .quiet) && state == .on }

    private var titleFont: NSFont {
        switch style {
        case .prominent, .filledProminent: Theme.Font.actionProminent
        case .chip: Theme.Font.chip
        case .quiet: Theme.Font.quiet
        case .warning: Theme.Font.fieldMedium
        case .plain, .filled: Theme.Font.action
        }
    }

    private var padX: CGFloat {
        switch style {
        case .chip: 9
        case .quiet: 9
        default: Theme.Space.s
        }
    }

    private var height: CGFloat { style == .quiet ? 22 : Theme.Size.control }

    private func remeasure() {
        var w = ceil((title as NSString).size(withAttributes: [.font: titleFont]).width)
        if let detail { w += 4 + ceil((detail as NSString).size(withAttributes: [.font: titleFont]).width) }
        if let key { w += 5 + KeyCap.size(key).width }
        measured = NSSize(width: w + 2 * padX, height: height)
        invalidateIntrinsicContentSize()
    }

    /// The size it draws at; frames are set from this.
    var size: NSSize { measured }
    override var intrinsicContentSize: NSSize { measured }

    override func draw(_ dirtyRect: NSRect) {
        let rect = bounds
        let radius = style == .chip ? rect.height / 2 : Theme.Radius.control
        var background: NSColor?
        var text = Theme.Color.text
        var secondary = Theme.Color.secondary
        var keyText = Theme.Color.secondary
        var keyFill: NSColor? = Theme.Color.fillStrong
        switch style {
        case .plain:
            background = isHighlighted ? Theme.Color.fill : nil
        case .prominent:
            background = isHighlighted ? Theme.Color.fill : nil
            text = Theme.Color.accentText
            keyText = Theme.Color.accentText
        case .filled:
            background = isHighlighted ? Theme.Color.fill : Theme.Color.fillStrong
            keyFill = Theme.Color.fill
        case .filledProminent:
            background = Theme.Color.accent.withSystemEffect(isHighlighted ? .pressed : .none)
            text = Theme.Color.onAccent
            keyText = Theme.Color.onAccent
            keyFill = NSColor.white.withAlphaComponent(0.22)
        case .chip, .quiet:
            if isOn {
                background = Theme.Color.accent
                text = Theme.Color.onAccent
                secondary = Theme.Color.onAccentSecondary
            } else {
                background = isHighlighted ? Theme.Color.fillStrong : Theme.Color.fill
                if style == .quiet { text = Theme.Color.secondary }
            }
        case .warning:
            background = Theme.Color.warningFill
            text = Theme.Color.warning
        }
        if !isEnabled {
            text = Theme.Color.faint
            keyText = Theme.Color.faint
            keyFill = nil
        }
        if let background {
            background.setFill()
            NSBezierPath(roundedRect: rect, xRadius: radius, yRadius: radius).fill()
        }
        let attributes: [NSAttributedString.Key: Any] = [.font: titleFont, .foregroundColor: text]
        let titleSize = (title as NSString).size(withAttributes: attributes)
        var x = padX
        let y = rect.midY - titleSize.height / 2
        (title as NSString).draw(at: NSPoint(x: x, y: y), withAttributes: attributes)
        x += ceil(titleSize.width)
        if let detail {
            x += 4
            (detail as NSString).draw(at: NSPoint(x: x, y: y), withAttributes: [.font: titleFont, .foregroundColor: secondary])
            x += ceil((detail as NSString).size(withAttributes: [.font: titleFont]).width)
        }
        if let key {
            KeyCap.draw(key, x: x + 5, midY: rect.midY, text: keyText, fill: keyFill)
        }
    }
}

// MARK: - Row selection

/// A row on the list, the board or the results: the selection is a filled
/// rounded rectangle inset 6 points from the panel's sides, the accent
/// while the list has the keys and grey while they are elsewhere (a reply
/// under the row). Labels in system colours turn white on the accent by
/// themselves (the row's interior background style); cells with their own
/// colours follow `backgroundStyle`.
final class PanelRowView: NSTableRowView, ReusedRowView {
    /// How many exist and how many were ever made, for the health line and
    /// the reuse test. Views are made and freed on the main thread.
    nonisolated(unsafe) private(set) static var live = 0
    nonisolated(unsafe) private(set) static var made = 0

    override init(frame: NSRect) {
        super.init(frame: frame)
        Self.live += 1
        Self.made += 1
    }

    required init?(coder: NSCoder) { fatalError("PanelRowView is built in code") }

    deinit { Self.live -= 1 }

    /// Whether the selection is drawn in the accent (the keys are here).
    var focused = true {
        didSet { if oldValue != focused { needsDisplay = true; updateBackgroundStyle() } }
    }

    override var isEmphasized: Bool {
        get { focused }
        set {}
    }

    private func updateBackgroundStyle() {
        for case let cell as NSTableCellView in subviews { cell.backgroundStyle = interiorBackgroundStyle }
    }

    override func drawSelection(in dirtyRect: NSRect) {
        guard selectionHighlightStyle != .none else { return }
        let rect = bounds.insetBy(dx: Theme.rowInset, dy: 0)
        (focused ? Theme.Color.selection : Theme.Color.selectionUnfocused).setFill()
        NSBezierPath(roundedRect: rect, xRadius: Theme.Radius.row, yRadius: Theme.Radius.row).fill()
    }
}

/// A row view that never draws a selection or emphasis: the open letter
/// and the composer under a row.
final class PlainRowView: NSTableRowView, ReusedRowView {
    override func drawSelection(in dirtyRect: NSRect) {}
    override var isEmphasized: Bool { get { false } set {} }
}

/// A row view taken from the table's reuse queue. A delegate must never
/// return a new row view each time: AppKit then keeps every one a scroll or
/// a new row pushes out, for as long as the table lives (500 of them held
/// 13 MB after two weeks), and setting an identifier without taking the
/// view back from the queue is worse, as the cells stay with it.
@MainActor
protocol ReusedRowView: NSTableRowView {}

extension ReusedRowView {
    static func reused(in table: NSTableView) -> Self {
        let id = NSUserInterfaceItemIdentifier(String(describing: Self.self))
        if let view = table.makeView(withIdentifier: id, owner: nil) as? Self { return view }
        let view = Self(frame: .zero)
        view.identifier = id
        return view
    }
}

// MARK: - SwiftUI

extension SwiftUI.Color {
    init(theme color: NSColor) { self.init(nsColor: color) }
}
