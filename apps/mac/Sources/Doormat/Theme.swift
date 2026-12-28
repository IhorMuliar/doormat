import AppKit
import SwiftUI

/// Every value the panel draws with: type, spacing, colour, radii, and the
/// few drawn parts that use them (key hints, buttons). Every view reads from
/// here, so the parts cannot drift apart. The look ("Cards": an opaque panel,
/// every mail a card of its own with its subject the largest thing on it,
/// the selected card filled blue; see `CardCell`) and the reason for each
/// value are in `docs/knowledge/decisions/visual-design.md`.
///
/// Only what AppKit draws cheaply: system fonts (SF Pro, SF Mono) and plain
/// opaque fills. Text contrast is held by `ThemeTests`.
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

    /// Where the bars' text starts, from the panel's sides: the search text,
    /// the caption, headings, the action bar's first title.
    static let edge: CGFloat = Space.xxl
    /// How far a card sits in from the panel's sides, how far its text sits
    /// in from its own, and the space under it.
    static let cardInset: CGFloat = Space.l
    static let cardPad: CGFloat = 14
    static let cardGap: CGFloat = Space.m
    /// A card's text, from the panel's sides.
    static let cardEdge: CGFloat = cardInset + cardPad

    // MARK: Sizes

    enum Size {
        /// The search bar: 21-point text on a 54-point line.
        static let searchBar: CGFloat = 54
        /// The caption, or the mat's and the board's tabs, centred in 38.
        /// Never less than 32: with no
        /// search bar the caption is the panel's top, in the hidden title
        /// bar's 32-point strip, and a list reaching into that strip gets
        /// macOS 26's scroll edge effect (a blur over its first rows).
        static let caption: CGFloat = 38
        /// The action bar's buttons row, without a note.
        static let actionBar: CGFloat = 42
        /// A card: 10, the sender's 18, 3, the subject's 21, the preview's
        /// 18, 11.
        static let card: CGFloat = 81
        static let cardTop: CGFloat = 10
        static let senderLine: CGFloat = 18
        static let subjectGap: CGFloat = 3
        static let subjectLine: CGFloat = 21
        static let previewLine: CGFloat = 18
        static let cardBottom: CGFloat = 11
        /// What a junk reason line adds to a card.
        static let reasonLine: CGFloat = 18
        /// A group heading ("Junk · 5", "Until a date"): 12, 15, 7.
        static let heading: CGFloat = 34
        /// The letter's text, and an empty line in it (machine-sent mail has
        /// one after nearly every line).
        static let letterLine: CGFloat = 23
        static let letterBlank: CGFloat = 12
        /// A key hint's cap.
        static let key: CGFloat = 17
        /// A small control: a chip, a composer field, a button.
        static let control: CGFloat = 22
    }

    // MARK: Radii

    enum Radius {
        static let panel: CGFloat = 16
        static let card: CGFloat = 12
        static let control: CGFloat = 6
        static let key: CGFloat = 4
    }

    // MARK: Type

    /// SF Pro and SF Mono only: 21 (search), 17 (an open mail's subject), 15
    /// (subjects and the letter), 13 (sender and preview), 11 (meta), 30 (a
    /// one-time code); 12 and 12.5 for controls.
    @MainActor
    enum Font {
        static let search = NSFont.systemFont(ofSize: 21)
        static let body = NSFont.systemFont(ofSize: 13)
        /// A card's sender: unseen mail's is semibold, seen is regular.
        static let bodySemibold = NSFont.systemFont(ofSize: 13, weight: .semibold)
        static func sender(unseen: Bool) -> NSFont { unseen ? bodySemibold : body }
        /// The largest thing on a card; junk's is a step lighter.
        static let subject = NSFont.systemFont(ofSize: 15, weight: .semibold)
        static let subjectJunk = NSFont.systemFont(ofSize: 15, weight: .medium)
        /// The subject of an open mail, whole.
        static let subjectOpen = NSFont.systemFont(ofSize: 17, weight: .semibold)
        static let letter = NSFont.systemFont(ofSize: 15)
        static let letterMeta = NSFont.systemFont(ofSize: 12)
        static let meta = NSFont.systemFont(ofSize: 11)
        static let metaMedium = NSFont.systemFont(ofSize: 11, weight: .medium)
        static let metaSemibold = NSFont.systemFont(ofSize: 11, weight: .semibold)
        /// Times: tabular figures, so they line up down the list.
        static let time = NSFont.monospacedDigitSystemFont(ofSize: 11, weight: .regular)
        /// Buttons in the action bar and the composer.
        static let action = NSFont.systemFont(ofSize: 12.5)
        static let actionProminent = NSFont.systemFont(ofSize: 12.5, weight: .semibold)
        /// Chips and the search bar's buttons.
        static let chip = NSFont.systemFont(ofSize: 12)
        static let quiet = NSFont.systemFont(ofSize: 12, weight: .medium)
        static let tab = NSFont.systemFont(ofSize: 12, weight: .semibold)
        static let key = NSFont.systemFont(ofSize: 11, weight: .medium)
        /// The buttons on a card.
        static let cardChip = NSFont.systemFont(ofSize: 12, weight: .medium)
        /// SF Mono, only for one-time codes and junk reasons.
        static let code = NSFont.monospacedSystemFont(ofSize: 13, weight: .semibold)
        static let reason = NSFont.monospacedSystemFont(ofSize: 11, weight: .regular)
        static let bigCode = NSFont.monospacedSystemFont(ofSize: 30, weight: .semibold)
        /// The composer's lines, and what stands before each.
        static let field = NSFont.systemFont(ofSize: 14)
        static let fieldLabel = NSFont.systemFont(ofSize: 13)
        /// A page's title ("New email").
        static let title = NSFont.systemFont(ofSize: 15, weight: .semibold)
    }

    // MARK: Colour

    /// Opaque, light and dark. Nothing here depends on what is behind the
    /// panel or on the system's accent: on the translucent material it had
    /// first, a dark panel over a white window turned mid-grey, and with the
    /// Graphite accent the selection was grey on that.
    @MainActor
    enum Color {
        static let panel = both("panel", dark: 0x141414, light: 0xE8E9EC)
        static let card = both("card", dark: 0x262626, light: 0xFFFFFF)
        /// Who and what; the letter; everything else.
        static let text = both("text", dark: 0xF7F7F7, light: 0x101010)
        static let body = both("body", dark: 0xEDEDED, light: 0x1C1C1C)
        static let secondary = both("secondary", dark: 0xA8A8A8, light: 0x5E5E5E)
        /// Placeholders and what cannot be pressed now.
        static let faint = both("faint", dark: 0x8A8A8A, light: 0x767676)
        static let separator = both("separator", dark: 0xFFFFFF, 0.11, light: 0x000000, 0.12)
        /// Chips, quiet buttons.
        static let fill = both("fill", dark: 0xFFFFFF, 0.09, light: 0x000000, 0.06)
        /// Key caps, pressed.
        static let fillStrong = both("fillStrong", dark: 0xFFFFFF, 0.15, light: 0x000000, 0.11)
        /// The selected card and Send, and what is written on them.
        static let accent = both("accent", dark: 0x0B5CD5, light: 0x0B5CD5)
        static let onAccent = NSColor.white
        static let onAccentSecondary = both("onAccentSecondary", dark: 0xE3EDFF, light: 0xE3EDFF)
        static let onAccentFill = NSColor.white.withAlphaComponent(0.18)
        /// Links, and the field being typed in.
        static let link = both("link", dark: 0x5CACFF, light: 0x0058C7)
        /// Junk, and what needs doing before it can go on ("Choose who this
        /// is from").
        static let warning = both("warning", dark: 0xFFA344, light: 0xA84600)
        static let warningFill = both("warningFill", dark: 0xFFA344, 0.15, light: 0xFFA344, 0.2)
        /// Only what failed (a send that failed, a file that could not be fetched).
        static let error = both("error", dark: 0xFF7A70, light: 0xC4231A)
        /// A search match, under the text's own colour.
        static let match = both("match", dark: 0x6E5700, light: 0xFFE066)
        static let onAccentMatch = NSColor.white.withAlphaComponent(0.3)
        /// The addresses offered under From.
        static let menu = both("menu", dark: 0x2B2B2B, light: 0xFFFFFF)
        /// The toast: an inverted capsule (dark on light, light on dark).
        static let toast = both("toast", dark: 0xF2F2F2, light: 0x222222)
        static let onToast = both("onToast", dark: 0x111111, light: 0xFFFFFF)
        static let onToastSecondary = both("onToastSecondary", dark: 0x5A5A5A, light: 0xB8B8B8)

        /// The owner's own addresses, one colour each, so the inbox a mail
        /// came to is seen before it is read: the label's fill and its text.
        /// By the account's id, so accounts added one after another differ.
        static func address(_ account: Int64) -> (fill: NSColor, text: NSColor) {
            addresses[Int((max(1, account) - 1) % Int64(addresses.count))]
        }
        static let addresses: [(fill: NSColor, text: NSColor)] = [
            (both("amber", dark: 0x5B3A12, light: 0xFFE6C4), both("onAmber", dark: 0xFFC98A, light: 0x6B3D00)),
            (both("pink", dark: 0x4D2038, light: 0xFFDBE8), both("onPink", dark: 0xFFABCD, light: 0x7D1F4B)),
            (both("cyan", dark: 0x124350, light: 0xCDEFF7), both("onCyan", dark: 0x8AE0F4, light: 0x0A4C5C)),
            (both("green", dark: 0x24472D, light: 0xD5F2DC), both("onGreen", dark: 0x9FE6B1, light: 0x1C5A2E)),
            (both("violet", dark: 0x3C2C66, light: 0xE7DEFC), both("onViolet", dark: 0xCDBBFF, light: 0x4A2C94)),
            (both("slate", dark: 0x3D414C, light: 0xE0E3EA), both("onSlate", dark: 0xD7DBE6, light: 0x363C4A)),
        ]

        private static func both(_ name: String, dark: UInt32, _ darkAlpha: CGFloat = 1,
                                 light: UInt32, _ lightAlpha: CGFloat = 1) -> NSColor {
            let d = rgb(dark, darkAlpha), l = rgb(light, lightAlpha)
            return NSColor(name: "doormat.\(name)") { $0.isDark ? d : l }
        }

        private static func rgb(_ hex: UInt32, _ alpha: CGFloat) -> NSColor {
            NSColor(srgbRed: CGFloat(hex >> 16 & 0xFF) / 255, green: CGFloat(hex >> 8 & 0xFF) / 255,
                    blue: CGFloat(hex & 0xFF) / 255, alpha: alpha)
        }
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

    /// A list, the board or the results: a plain table on the panel, whose
    /// rows are cards (`CardRowView`). The table never selects by itself;
    /// the model does.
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
        scrollView.contentInsets = NSEdgeInsets(top: Space.xxs, left: 0, bottom: Space.xxs, right: 0)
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
        /// The action bar's first action: semibold.
        case prominent
        /// The composer's Send: blue, or grey while it would not send.
        case send
        /// A chip ("Pen Store 3", an address to send from): a capsule fill,
        /// inverted when on.
        case chip
        /// The search bar's Files and Write: a quiet fill, inverted when on.
        case quiet
        /// On a card or in a letter: a code to copy, a link to open, a file.
        case code, link, file
        /// The mat's and the board's tabs: a capsule under the current one.
        case tab
    }

    var style: Style { didSet { remeasure() } }
    private(set) var key: String?
    /// On the selected card.
    var onAccent = false { didSet { if oldValue != onAccent { needsDisplay = true } } }
    /// The tab of what is on screen; for Send, that it would send.
    var isCurrent = false { didSet { if oldValue != isCurrent { needsDisplay = true } } }
    /// Only shown: a click goes to what is under it.
    var isPassive = false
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

    override func hitTest(_ point: NSPoint) -> NSView? { isPassive ? nil : super.hitTest(point) }

    private var isOnCard: Bool { style == .code || style == .link || style == .file }
    private var isOn: Bool { (style == .chip || style == .quiet) && state == .on }

    private var titleFont: NSFont {
        switch style {
        case .prominent, .send: Theme.Font.actionProminent
        case .chip: Theme.Font.chip
        case .quiet: Theme.Font.quiet
        case .plain: Theme.Font.action
        case .code: Theme.Font.code
        case .tab: Theme.Font.tab
        case .link, .file: Theme.Font.cardChip
        }
    }

    private var detailFont: NSFont { isOnCard ? Theme.Font.chip : titleFont }
    private var detailGap: CGFloat { isOnCard ? Theme.Space.m : 4 }

    private var padX: CGFloat {
        switch style {
        case .chip, .quiet, .code, .link, .file, .tab: 9
        case .send: Theme.Space.xxl
        default: Theme.Space.s
        }
    }

    private var height: CGFloat { style == .send ? 30 : Theme.Size.control }

    private func remeasure() {
        var w = ceil((title as NSString).size(withAttributes: [.font: titleFont]).width)
        if let detail { w += detailGap + ceil((detail as NSString).size(withAttributes: [.font: detailFont]).width) }
        if let key { w += 5 + KeyCap.size(key).width }
        measured = NSSize(width: w + 2 * padX, height: height)
        invalidateIntrinsicContentSize()
    }

    /// The size it draws at; frames are set from this.
    var size: NSSize { measured }
    override var intrinsicContentSize: NSSize { measured }

    override func draw(_ dirtyRect: NSRect) {
        let rect = bounds
        let radius = style == .chip || style == .tab ? rect.height / 2 : style == .send ? 8 : Theme.Radius.control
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
        case .send:
            background = isCurrent ? Theme.Color.accent.withAlphaComponent(isHighlighted ? 0.8 : 1) : Theme.Color.fill
            text = isCurrent ? Theme.Color.onAccent : Theme.Color.faint
        case .chip, .quiet:
            if isOn {
                background = Theme.Color.text
                text = Theme.Color.panel
                secondary = Theme.Color.panel
            } else {
                background = isHighlighted ? Theme.Color.fillStrong : Theme.Color.fill
            }
        case .code, .link, .file:
            background = onAccent ? Theme.Color.onAccentFill : isHighlighted ? Theme.Color.fillStrong : Theme.Color.fill
            if onAccent {
                text = Theme.Color.onAccent
                secondary = Theme.Color.onAccentSecondary
            } else if style == .link {
                text = Theme.Color.link
            }
        case .tab:
            background = isCurrent ? Theme.Color.fillStrong : isHighlighted ? Theme.Color.fill : nil
            text = isCurrent ? Theme.Color.text : Theme.Color.secondary
            secondary = text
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
        let paragraph = NSMutableParagraphStyle()
        paragraph.lineBreakMode = .byTruncatingMiddle
        let attributes: [NSAttributedString.Key: Any] = [.font: titleFont, .foregroundColor: text, .paragraphStyle: paragraph]
        let titleSize = (title as NSString).size(withAttributes: attributes)
        var x = padX
        let y = rect.midY - titleSize.height / 2
        // Narrower than it asked for (a long file name): the title gives.
        let titleW = max(0, ceil(titleSize.width) - max(0, measured.width - rect.width))
        (title as NSString).draw(in: NSRect(x: x, y: y, width: titleW + 0.5, height: titleSize.height), withAttributes: attributes)
        x += titleW
        if let detail {
            x += detailGap
            let of: [NSAttributedString.Key: Any] = [.font: detailFont, .foregroundColor: secondary]
            let size = (detail as NSString).size(withAttributes: of)
            (detail as NSString).draw(at: NSPoint(x: x, y: rect.midY - size.height / 2), withAttributes: of)
            x += ceil(size.width)
        }
        if let key {
            KeyCap.draw(key, x: x + 5, midY: rect.midY, text: keyText, fill: keyFill)
        }
    }
}

// MARK: - Icon buttons

/// A button that is only a symbol (new email, attach, close), on a fill or
/// bare, with its words as the tooltip and for VoiceOver.
final class IconButton: NSButton {
    private let filled: Bool
    private let symbol: NSImage?

    init(_ name: String, _ words: String, size: CGFloat = 13, filled: Bool = false, target: AnyObject?, action: Selector?) {
        self.filled = filled
        symbol = NSImage(systemSymbolName: name, accessibilityDescription: words)?
            .withSymbolConfiguration(.init(pointSize: size, weight: .medium))
        super.init(frame: .zero)
        title = ""
        isBordered = false
        focusRingType = .none
        setButtonType(.momentaryPushIn)
        toolTip = words
        setAccessibilityLabel(words)
        self.target = target
        self.action = action
        addTrackingArea(NSTrackingArea(rect: .zero, options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect], owner: self))
    }

    required init?(coder: NSCoder) { fatalError("IconButton is built in code") }

    static let size = NSSize(width: 30, height: 24)
    override var intrinsicContentSize: NSSize { Self.size }
    override var isHighlighted: Bool { didSet { if oldValue != isHighlighted { needsDisplay = true } } }
    /// What it switches is on: inverted, as a chip that is on.
    var isOn = false {
        didSet {
            guard oldValue != isOn else { return }
            needsDisplay = true
            setAccessibilityValue(isOn ? "on" : "off")
        }
    }
    private var hovered = false { didSet { if oldValue != hovered { needsDisplay = true } } }
    override func mouseEntered(with event: NSEvent) { hovered = true }
    override func mouseExited(with event: NSEvent) { hovered = false }
    override func viewDidHide() {
        super.viewDidHide()
        hovered = false
    }

    override func draw(_ dirtyRect: NSRect) {
        if filled || hovered || isHighlighted {
            (isOn ? Theme.Color.text : hovered || isHighlighted ? Theme.Color.fillStrong : Theme.Color.fill).setFill()
            NSBezierPath(roundedRect: bounds, xRadius: Theme.Radius.control, yRadius: Theme.Radius.control).fill()
        }
        let color = isOn ? Theme.Color.panel : filled || hovered ? Theme.Color.text : Theme.Color.secondary
        guard let image = symbol?.withSymbolConfiguration(.init(paletteColors: [color])) else { return }
        let size = image.size
        image.draw(in: NSRect(x: (bounds.width - size.width) / 2, y: (bounds.height - size.height) / 2, width: size.width, height: size.height),
                   from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: true, hints: nil)
    }
}

// MARK: - Fills

/// A plain colour, with rounded corners or an outline when asked: a layer's
/// background, so it costs no bitmap.
final class FillView: NSView {
    var color: NSColor? { didSet { if oldValue !== color { needsDisplay = true } } }
    var outline: NSColor? { didSet { if oldValue !== outline { needsDisplay = true } } }
    private let radius: CGFloat

    init(_ color: NSColor?, radius: CGFloat = 0) {
        self.color = color
        self.radius = radius
        super.init(frame: .zero)
        wantsLayer = true
    }

    required init?(coder: NSCoder) { fatalError("FillView is built in code") }

    override var isFlipped: Bool { true }
    override var wantsUpdateLayer: Bool { true }

    override func updateLayer() {
        effectiveAppearance.performAsCurrentDrawingAppearance {
            layer?.backgroundColor = color?.cgColor
            layer?.borderColor = outline?.cgColor
        }
        layer?.borderWidth = outline == nil ? 0 : 1
        layer?.cornerRadius = radius
    }
}

// MARK: - SwiftUI

extension SwiftUI.Color {
    init(theme color: NSColor) { self.init(nsColor: color) }
}
