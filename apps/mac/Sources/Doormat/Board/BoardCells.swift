import AppKit
import DoormatKit

/// One pin: sender, its "until 16 Dec" tag and the time on the first line;
/// subject and the first line of the text on the second. Laid out by hand
/// like the list's rows (no Auto Layout on a reused cell), on the theme's
/// 16-point edge.
final class BoardRowCell: NSTableCellView {
    static let identifier = NSUserInterfaceItemIdentifier("board-row")
    static let height = Theme.Size.row

    private let sender = Theme.label()
    private let until = Theme.label(Theme.Font.metaMedium, Theme.Color.accentText)
    private let time = Theme.label(Theme.Font.time, Theme.Color.secondary)
    private let subject = Theme.label()
    private let preview = Theme.label(Theme.Font.body, Theme.Color.secondary)
    private var font: NSFont?

    init() {
        super.init(frame: .zero)
        identifier = Self.identifier
        for view in [sender, until, time, subject, preview] { addSubview(view) }
    }

    required init?(coder: NSCoder) { fatalError("BoardRowCell is built in code") }

    override var isFlipped: Bool { true }

    /// The date tag, white on the selection.
    override var backgroundStyle: NSView.BackgroundStyle {
        didSet { until.textColor = backgroundStyle == .emphasized ? Theme.Color.onAccent : Theme.Color.accentText }
    }

    func show(_ row: MailRow) {
        sender.stringValue = row.senderName
        let font = Theme.Font.sender(seen: row.seen, junk: false)
        if self.font != font {
            self.font = font
            sender.font = font
        }
        until.stringValue = row.until.map { "until \(UntilLabel.string(for: $0))" } ?? ""
        until.isHidden = row.until == nil
        time.stringValue = TimeLabel.string(for: row.receivedAt)
        subject.stringValue = row.subject
        preview.stringValue = row.preview.isEmpty ? "" : "· \(row.preview)"
        needsLayout = true
    }

    override func layout() {
        super.layout()
        let w = bounds.width, left = Theme.edge - 2, right = w - Theme.edge + 2, gap = Theme.Space.s - 4
        let line1: CGFloat = 6, line2: CGFloat = line1 + Theme.Size.line + 1
        let timeW = Theme.fit(time)
        let timeX = right - timeW
        time.frame = NSRect(x: timeX, y: line1 + 2, width: timeW, height: 15)
        let untilW: CGFloat = until.isHidden ? 0 : Theme.fit(until)
        let senderW = min(Theme.fit(sender), max(40, timeX - gap - left - (untilW > 0 ? untilW + gap : 0)))
        sender.frame = NSRect(x: left, y: line1, width: senderW, height: Theme.Size.line)
        let untilX = left + senderW + gap
        until.frame = NSRect(x: untilX, y: line1 + 2, width: max(0, min(untilW, timeX - gap - untilX)), height: 15)
        let subjectW = min(Theme.fit(subject), right - left)
        subject.frame = NSRect(x: left, y: line2, width: subjectW, height: Theme.Size.line)
        let previewX = left + subjectW - 2
        preview.frame = NSRect(x: previewX, y: line2, width: max(0, right - previewX), height: Theme.Size.line)
    }
}

/// "Until a date · comes down by itself" and "Until you take it down":
/// the list's group heading, with the board's words.
final class BoardHeadingCell: NSTableCellView {
    static let identifier = NSUserInterfaceItemIdentifier("board-heading")
    static let height = HeadingCell.height

    private let heading = HeadingCell()

    init() {
        super.init(frame: .zero)
        identifier = Self.identifier
        heading.autoresizingMask = [.width, .height]
        addSubview(heading)
    }

    required init?(coder: NSCoder) { fatalError("BoardHeadingCell is built in code") }

    override var isFlipped: Bool { true }

    func show(dated: Bool) {
        if dated {
            heading.show(title: "Until a date", note: " · comes down by itself")
        } else {
            heading.show(title: "Until you take it down", note: "")
        }
    }

    override func layout() {
        super.layout()
        heading.frame = bounds
    }
}
