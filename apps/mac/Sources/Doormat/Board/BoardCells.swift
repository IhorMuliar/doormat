import AppKit
import DoormatKit

/// One pin: sender, its "until 16 Dec" tag and the time on the first line;
/// subject and the first line of the text on the second. Laid out by hand
/// like the list's rows (no Auto Layout on a reused cell).
final class BoardRowCell: NSTableCellView {
    static let identifier = NSUserInterfaceItemIdentifier("board-row")
    static let height: CGFloat = 44

    private let sender = BoardRowCell.label(size: NSFont.systemFontSize, color: .labelColor)
    private let until = BoardRowCell.label(size: NSFont.smallSystemFontSize, color: .controlAccentColor)
    private let time = BoardRowCell.label(size: NSFont.smallSystemFontSize, color: .secondaryLabelColor)
    private let subject = BoardRowCell.label(size: NSFont.systemFontSize, color: .labelColor)
    private let preview = BoardRowCell.label(size: NSFont.systemFontSize, color: .secondaryLabelColor)

    init() {
        super.init(frame: .zero)
        identifier = Self.identifier
        time.font = .monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        for view in [sender, until, time, subject, preview] { addSubview(view) }
    }

    required init?(coder: NSCoder) { fatalError("BoardRowCell is built in code") }

    override var isFlipped: Bool { true }

    func show(_ row: MailRow) {
        sender.stringValue = row.senderName
        until.stringValue = row.until.map { "until \(UntilLabel.string(for: $0))" } ?? ""
        until.isHidden = row.until == nil
        time.stringValue = TimeLabel.string(for: row.receivedAt)
        subject.stringValue = row.subject
        preview.stringValue = row.preview.isEmpty ? "" : "· \(row.preview)"
        needsLayout = true
    }

    override func layout() {
        super.layout()
        let w = bounds.width, pad: CGFloat = 6, gap: CGFloat = 6
        let line1: CGFloat = 5, line2: CGFloat = 23
        let timeW = Self.fit(time)
        let timeX = w - pad - timeW
        time.frame = NSRect(x: timeX, y: line1 + 2, width: timeW, height: 15)
        let untilW: CGFloat = until.isHidden ? 0 : Self.fit(until)
        let senderW = min(Self.fit(sender), max(40, timeX - gap - pad - (untilW > 0 ? untilW + gap : 0)))
        sender.frame = NSRect(x: pad, y: line1, width: senderW, height: 17)
        let untilX = pad + senderW + gap
        until.frame = NSRect(x: untilX, y: line1 + 2, width: max(0, min(untilW, timeX - gap - untilX)), height: 15)
        let subjectW = min(Self.fit(subject), w - 2 * pad)
        subject.frame = NSRect(x: pad, y: line2, width: subjectW, height: 17)
        let previewX = pad + subjectW + 4
        preview.frame = NSRect(x: previewX, y: line2, width: max(0, w - pad - previewX), height: 17)
    }

    /// The width a label needs to draw its text whole (the cell insets its
    /// text by about 2 pt on each side).
    static func fit(_ label: NSTextField) -> CGFloat {
        ceil(label.intrinsicContentSize.width) + 6
    }

    static func label(size: CGFloat, color: NSColor) -> NSTextField {
        let label = NSTextField(labelWithString: "")
        label.font = .systemFont(ofSize: size)
        label.textColor = color
        label.lineBreakMode = .byTruncatingTail
        return label
    }
}

/// "Until a date   · comes down by itself" and "Until you take it down".
final class BoardHeadingCell: NSTableCellView {
    static let identifier = NSUserInterfaceItemIdentifier("board-heading")
    static let height: CGFloat = 30

    private let label = BoardRowCell.label(size: NSFont.smallSystemFontSize, color: .secondaryLabelColor)

    init() {
        super.init(frame: .zero)
        identifier = Self.identifier
        addSubview(label)
    }

    required init?(coder: NSCoder) { fatalError("BoardHeadingCell is built in code") }

    override var isFlipped: Bool { true }

    func show(dated: Bool) {
        let text = NSMutableAttributedString(string: dated ? "Until a date" : "Until you take it down", attributes: [
            .font: NSFont.systemFont(ofSize: NSFont.smallSystemFontSize, weight: .semibold),
            .foregroundColor: NSColor.secondaryLabelColor,
        ])
        if dated {
            text.append(NSAttributedString(string: "   · comes down by itself", attributes: [
                .font: NSFont.systemFont(ofSize: NSFont.smallSystemFontSize),
                .foregroundColor: NSColor.secondaryLabelColor,
            ]))
        }
        label.attributedStringValue = text
    }

    override func layout() {
        super.layout()
        label.frame = NSRect(x: 6, y: 12, width: bounds.width - 12, height: 15)
    }
}
