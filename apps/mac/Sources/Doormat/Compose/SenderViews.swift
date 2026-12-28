import AppKit
import DoormatKit

/// The sender once chosen: the address on its account's colour with a small
/// arrow after it (a click chooses another), or, while none is, the words
/// asking for one.
final class SenderButton: NSButton {
    private static let font = NSFont.systemFont(ofSize: 13), height: CGFloat = 24, pad: CGFloat = 11, arrow: CGFloat = 20
    private var account: Int64?
    private var isPlaceholder = true
    private var width: CGFloat = 0

    init() {
        super.init(frame: .zero)
        isBordered = false
        focusRingType = .none
        toolTip = "Choose another address"
    }

    required init?(coder: NSCoder) { fatalError("SenderButton is built in code") }

    override var isFlipped: Bool { true }

    func show(_ text: String, account: Int64?, placeholder: Bool) {
        guard text != title || account != self.account || placeholder != isPlaceholder || width == 0 else { return }
        title = text
        self.account = account
        isPlaceholder = placeholder
        let font = placeholder ? Theme.Font.field : Self.font
        width = ceil((text as NSString).size(withAttributes: [.font: font]).width) + (placeholder ? 4 : 2 * Self.pad + Self.arrow)
        setAccessibilityLabel("From, \(text)")
        needsDisplay = true
    }

    var size: NSSize { NSSize(width: width, height: Self.height) }

    override func draw(_ dirtyRect: NSRect) {
        let paragraph = NSMutableParagraphStyle()
        paragraph.lineBreakMode = .byTruncatingMiddle
        func write(_ font: NSFont, _ color: NSColor, x: CGFloat, width: CGFloat) {
            let of: [NSAttributedString.Key: Any] = [.font: font, .foregroundColor: color, .paragraphStyle: paragraph]
            let h = (title as NSString).size(withAttributes: of).height
            (title as NSString).draw(in: NSRect(x: x, y: (bounds.height - h) / 2, width: width + 0.5, height: h), withAttributes: of)
        }
        guard !isPlaceholder else { return write(Theme.Font.field, Theme.Color.faint, x: 0, width: bounds.width) }
        let label = NSRect(x: 0, y: 0, width: bounds.width - Self.arrow, height: bounds.height)
        let colors = account.map { Theme.Color.address($0) } ?? (fill: Theme.Color.fillStrong, text: Theme.Color.text)
        colors.fill.setFill()
        NSBezierPath(roundedRect: label, xRadius: label.height / 2, yRadius: label.height / 2).fill()
        write(Self.font, colors.text, x: Self.pad, width: label.width - 2 * Self.pad)
        let x = label.maxX + 8, y = bounds.midY - 2
        let path = NSBezierPath()
        path.move(to: NSPoint(x: x, y: y))
        path.line(to: NSPoint(x: x + 4, y: y + 4))
        path.line(to: NSPoint(x: x + 8, y: y))
        path.lineWidth = 1.5
        path.lineCapStyle = .round
        path.lineJoinStyle = .round
        Theme.Color.secondary.setStroke()
        path.stroke()
    }
}

/// The addresses under the From line while one is being chosen: a row each,
/// the account's colour as a dot, the one Enter takes filled blue, and under
/// the accounts a line saying that typing finds the rest. One view that
/// draws its rows, so opening it makes nothing per address. It never takes
/// the keys: they stay in the field above it.
final class SenderMenu: NSView {
    static let row: CGFloat = 34, pad: CGFloat = 5, footer: CGFloat = 34
    private static let font = NSFont.systemFont(ofSize: 14)

    var pick: (Int) -> Void = { _ in }
    var highlight: (Int) -> Void = { _ in }
    private var options: [SenderOption] = []
    private var current = 0
    private var note = ""

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        layer?.cornerRadius = Theme.Radius.card
        layer?.borderWidth = 1
        let shadow = NSShadow()
        shadow.shadowColor = .black.withAlphaComponent(0.45)
        shadow.shadowBlurRadius = 18
        shadow.shadowOffset = NSSize(width: 0, height: -8)
        self.shadow = shadow
        addTrackingArea(NSTrackingArea(rect: .zero, options: [.mouseMoved, .activeAlways, .inVisibleRect], owner: self))
        setAccessibilityLabel("Addresses")
    }

    required init?(coder: NSCoder) { fatalError("SenderMenu is built in code") }

    override var isFlipped: Bool { true }

    func show(_ options: [SenderOption], current: Int, note: String) {
        guard options != self.options || current != self.current || note != self.note else { return }
        self.options = options
        self.current = current
        self.note = note
        needsDisplay = true
    }

    var height: CGFloat { 2 * Self.pad + CGFloat(options.count) * Self.row + (note.isEmpty ? 0 : Self.footer) }

    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        needsDisplay = true
    }

    override func draw(_ dirtyRect: NSRect) {
        layer?.backgroundColor = Theme.Color.menu.cgColor
        layer?.borderColor = Theme.Color.separator.cgColor
        let paragraph = NSMutableParagraphStyle()
        paragraph.lineBreakMode = .byTruncatingMiddle
        for (i, option) in options.enumerated() {
            let on = i == current
            let rect = NSRect(x: Self.pad, y: Self.pad + CGFloat(i) * Self.row, width: bounds.width - 2 * Self.pad, height: Self.row)
            if on {
                Theme.Color.accent.setFill()
                NSBezierPath(roundedRect: rect, xRadius: 8, yRadius: 8).fill()
            }
            let dot = NSRect(x: rect.minX + 10, y: rect.midY - 4.5, width: 9, height: 9)
            if let account = option.accountID {
                (on ? Theme.Color.onAccent : Theme.Color.address(account).text).setFill()
                NSBezierPath(ovalIn: dot).fill()
            } else {
                (on ? Theme.Color.onAccentSecondary : Theme.Color.faint).setStroke()
                let ring = NSBezierPath(ovalIn: dot.insetBy(dx: 0.75, dy: 0.75))
                ring.lineWidth = 1.5
                ring.stroke()
            }
            var right = rect.maxX - 10
            if option.isNew {
                let words = "new address" as NSString
                let of: [NSAttributedString.Key: Any] = [
                    .font: Theme.Font.letterMeta, .foregroundColor: on ? Theme.Color.onAccentSecondary : Theme.Color.secondary,
                ]
                let size = words.size(withAttributes: of)
                words.draw(at: NSPoint(x: right - size.width, y: rect.midY - size.height / 2), withAttributes: of)
                right -= size.width + 10
            }
            let of: [NSAttributedString.Key: Any] = [
                .font: Self.font, .foregroundColor: on ? Theme.Color.onAccent : Theme.Color.text, .paragraphStyle: paragraph,
            ]
            let h = (option.address as NSString).size(withAttributes: of).height
            (option.address as NSString).draw(
                in: NSRect(x: rect.minX + 29, y: rect.midY - h / 2, width: right - rect.minX - 29, height: h), withAttributes: of)
        }
        guard !note.isEmpty else { return }
        let top = Self.pad + CGFloat(options.count) * Self.row
        if !options.isEmpty {
            Theme.Color.separator.setFill()
            NSRect(x: Self.pad, y: top + 4, width: bounds.width - 2 * Self.pad, height: 1).fill()
        }
        (note as NSString).draw(at: NSPoint(x: Self.pad + 10, y: top + 13), withAttributes: [
            .font: Theme.Font.letterMeta, .foregroundColor: Theme.Color.secondary,
        ])
    }

    private func index(_ event: NSEvent) -> Int? {
        let y = convert(event.locationInWindow, from: nil).y - Self.pad
        let i = Int((y / Self.row).rounded(.down))
        return options.indices.contains(i) ? i : nil
    }

    override func mouseMoved(with event: NSEvent) { if let i = index(event) { highlight(i) } }
    override func mouseDown(with event: NSEvent) { if let i = index(event) { pick(i) } }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
}
