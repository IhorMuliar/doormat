import AppKit
import DoormatKit

/// One mail row: sender, account, attachment mark, one-time code and time
/// on the first line; subject and the first line of the text on the second.
/// A junk row has its sender in a lighter weight, the "can unsubscribe" tag
/// when its sender has a trustworthy unsubscribe, and a third line with the
/// reason it is junk ("Gmail: SPF pass").
///
/// Plain labels with system colours, laid out by hand in `layout()` (no Auto
/// Layout on a reused cell): the labels' colours follow the table's
/// selection emphasis by themselves.
final class RowCell: NSTableCellView {
    static let identifier = NSUserInterfaceItemIdentifier("row")
    static let height: CGFloat = 44
    /// What a junk row's reason line adds.
    static let reasonHeight: CGFloat = 16

    /// A row's height (a junk row with a reason line is taller).
    static func height(for row: MailRow) -> CGFloat {
        JunkText.reasonLine(for: row) == nil ? height : height + reasonHeight
    }

    private let sender = RowCell.label(size: NSFont.systemFontSize, color: .labelColor)
    private let account = RowCell.label(size: NSFont.smallSystemFontSize, color: .secondaryLabelColor)
    private let time = RowCell.label(size: NSFont.smallSystemFontSize, color: .secondaryLabelColor)
    private let subject = RowCell.label(size: NSFont.systemFontSize, color: .labelColor)
    private let preview = RowCell.label(size: NSFont.systemFontSize, color: .secondaryLabelColor)
    private let clip = NSImageView()
    /// The code C copies, in the accent colour (the prototype's code chip).
    private let code = RowCell.label(size: NSFont.smallSystemFontSize, color: .controlAccentColor)
    /// Junk: "can unsubscribe", and the reason line.
    private let unsubscribeTag = RowCell.label(size: NSFont.smallSystemFontSize, color: .systemOrange)
    private let why = RowCell.label(size: NSFont.smallSystemFontSize, color: .systemOrange)
    /// The tag's text never changes: measured once.
    private var tagWidth: CGFloat = 0
    private var weight: NSFont.Weight?

    init() {
        super.init(frame: .zero)
        identifier = Self.identifier
        clip.image = NSImage(systemSymbolName: "paperclip", accessibilityDescription: "Has attachment")
        clip.symbolConfiguration = .init(pointSize: NSFont.smallSystemFontSize, weight: .regular)
        clip.contentTintColor = .secondaryLabelColor
        time.font = .monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        code.font = .monospacedSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .medium)
        unsubscribeTag.font = .monospacedSystemFont(ofSize: NSFont.smallSystemFontSize - 1, weight: .regular)
        unsubscribeTag.stringValue = JunkText.canUnsubscribe
        why.font = .monospacedSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        tagWidth = Self.fit(unsubscribeTag)
        for view in [sender, account, time, subject, preview, clip, code, unsubscribeTag, why] { addSubview(view) }
    }

    required init?(coder: NSCoder) { fatalError("RowCell is built in code") }

    override var isFlipped: Bool { true }

    func show(_ row: MailRow) {
        sender.stringValue = row.senderName
        // Unseen mail in bold; junk a step lighter than mail on the mat.
        let weight: NSFont.Weight = row.seen ? .regular : row.place == .junk ? .medium : .semibold
        if self.weight != weight {
            self.weight = weight
            sender.font = .systemFont(ofSize: NSFont.systemFontSize, weight: weight)
        }
        account.stringValue = row.account
        time.stringValue = TimeLabel.string(for: row.receivedAt)
        subject.stringValue = row.subject
        preview.stringValue = row.preview.isEmpty ? "" : "· \(row.preview)"
        clip.isHidden = !row.hasAttachment
        code.stringValue = row.code ?? ""
        code.isHidden = row.code == nil
        unsubscribeTag.isHidden = JunkText.tag(for: row) == nil
        let reason = JunkText.reasonLine(for: row)
        why.stringValue = reason ?? ""
        why.isHidden = reason == nil
        needsLayout = true
    }

    override func layout() {
        super.layout()
        let w = bounds.width, pad: CGFloat = 6, gap: CGFloat = 6
        let line1: CGFloat = 5, line2: CGFloat = 23
        let timeW = Self.fit(time)
        let timeX = w - pad - timeW
        time.frame = NSRect(x: timeX, y: line1 + 2, width: timeW, height: 15)
        var x = pad
        let senderW = min(Self.fit(sender), max(40, timeX - gap - x - 60))
        sender.frame = NSRect(x: x, y: line1, width: senderW, height: 17)
        x += senderW + gap
        let clipW: CGFloat = clip.isHidden ? 0 : 14
        let codeW: CGFloat = code.isHidden ? 0 : Self.fit(code) + gap
        let tagW: CGFloat = unsubscribeTag.isHidden ? 0 : tagWidth + gap
        let accountW = max(0, min(Self.fit(account), timeX - gap - x - clipW - codeW - tagW))
        account.frame = NSRect(x: x, y: line1 + 2, width: accountW, height: 15)
        x += accountW + (clip.isHidden ? 0 : 4)
        clip.frame = NSRect(x: x, y: line1 + 2, width: 12, height: 14)
        x += clipW + gap
        code.frame = NSRect(x: x, y: line1 + 2, width: max(0, min(codeW - gap, timeX - gap - x)), height: 15)
        x += codeW
        unsubscribeTag.frame = NSRect(x: x, y: line1 + 2, width: max(0, min(tagW - gap, timeX - gap - x)), height: 15)
        let subjectW = min(Self.fit(subject), w - 2 * pad)
        subject.frame = NSRect(x: pad, y: line2, width: subjectW, height: 17)
        let previewX = pad + subjectW + 4
        preview.frame = NSRect(x: previewX, y: line2, width: max(0, w - pad - previewX), height: 17)
        why.frame = NSRect(x: pad, y: line2 + 19, width: max(0, w - 2 * pad), height: 15)
    }

    /// The width a label needs to draw its text whole. Its intrinsic width
    /// is the bare text width, but the cell draws inset by about 2 pt on each
    /// side, so that width alone truncates the last glyphs (seen in the
    /// panel's snapshots).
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

/// "Junk · 2 · look once, then it goes by itself"
final class HeadingCell: NSTableCellView {
    static let identifier = NSUserInterfaceItemIdentifier("heading")
    static let height: CGFloat = 30

    private let label = RowCell.label(size: NSFont.smallSystemFontSize, color: .secondaryLabelColor)

    init() {
        super.init(frame: .zero)
        identifier = Self.identifier
        addSubview(label)
    }

    required init?(coder: NSCoder) { fatalError("HeadingCell is built in code") }

    override var isFlipped: Bool { true }

    func show(count: Int) {
        let heading = JunkText.heading(count: count)
        let text = NSMutableAttributedString(string: heading.title, attributes: [
            .font: NSFont.systemFont(ofSize: NSFont.smallSystemFontSize, weight: .semibold),
            .foregroundColor: NSColor.secondaryLabelColor,
        ])
        text.append(NSAttributedString(string: heading.note, attributes: [
            .font: NSFont.systemFont(ofSize: NSFont.smallSystemFontSize),
            .foregroundColor: NSColor.secondaryLabelColor,
        ]))
        label.attributedStringValue = text
    }

    override func layout() {
        super.layout()
        label.frame = NSRect(x: 6, y: 12, width: bounds.width - 12, height: 15)
    }
}

/// The open letter under its row: who it came from and was sent to, a note
/// when the mail is made of pictures, the readable text in a read-only
/// `NSTextView` (the system's selection, ⌘C through the Edit menu, links that
/// open in the default browser), for junk every reason it is junk, and the
/// attached files' names. A one-time
/// code is shown large above the text, as in the prototype's letter.
///
/// Links open only for http, https and mailto; anything else a mail can
/// carry (file:, custom app schemes) is ignored. There is one instance, kept
/// by the table: its height is measured on the same text system that draws
/// it, so a letter is laid out once.
final class LetterCell: NSTableCellView, NSTextViewDelegate {
    private let meta = RowCell.label(size: NSFont.smallSystemFontSize, color: .secondaryLabelColor)
    private let code = RowCell.label(size: 22, color: .labelColor)
    private let note = NSTextField(wrappingLabelWithString: "")
    private let files = NSTextField(wrappingLabelWithString: "")
    /// Junk: every reason it is junk, one per line, under the text.
    private let reasons = NSTextField(wrappingLabelWithString: "")
    private let rule = RuleView()
    private let text: NSTextView
    private var shown: (id: Int64, state: CatchUpModel.LetterState?)?
    private var measured: (width: CGFloat, height: CGFloat, text: CGFloat)?

    private static let left: CGFloat = 18, right: CGFloat = 8, gap: CGFloat = 6, codeHeight: CGFloat = 28

    init() {
        // TextKit 2. With TextKit 1, a letter taller than about the list's
        // height made AppKit hold some 55-60 MB of graphics memory for a
        // second or two after opening (measured; the footprint went from 19
        // to 80 MB and settled at 30). TextKit 2 costs more CPU per opened
        // letter (about 7 ms against 2 on a real 753-byte letter with four
        // links) and holds nothing.
        text = NSTextView(usingTextLayoutManager: true)
        text.textContainer?.lineFragmentPadding = 0
        text.textContainer?.widthTracksTextView = false
        super.init(frame: .zero)
        text.isEditable = false
        text.isSelectable = true
        text.isRichText = false
        text.drawsBackground = false
        text.textContainerInset = .zero
        text.isVerticallyResizable = false
        text.isHorizontallyResizable = false
        // Read-only text: no spelling, grammar or data detection passes,
        // which would otherwise run over every letter on display.
        text.isContinuousSpellCheckingEnabled = false
        text.isGrammarCheckingEnabled = false
        text.isAutomaticDataDetectionEnabled = false
        text.isAutomaticLinkDetectionEnabled = false
        text.isAutomaticTextCompletionEnabled = false
        text.enabledTextCheckingTypes = 0
        text.delegate = self
        for label in [note, files] {
            label.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            label.textColor = .secondaryLabelColor
        }
        reasons.font = .monospacedSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        reasons.textColor = .systemOrange
        code.font = .monospacedSystemFont(ofSize: 22, weight: .medium)
        for view in [rule, meta, code, note, text, reasons, files] as [NSView] { addSubview(view) }
    }

    required init?(coder: NSCoder) { fatalError("LetterCell is built in code") }

    override var isFlipped: Bool { true }

    func show(_ row: MailRow, _ state: CatchUpModel.LetterState?) {
        if let shown, shown.id == row.id, shown.state == state { return }
        shown = (row.id, state)
        measured = nil
        switch state {
        case .loaded(let letter):
            meta.stringValue = "\(row.senderEmail) · to \(letter.deliveredTo ?? letter.to.joined(separator: ", "))"
            note.stringValue = letter.needsOriginal ? "This letter is mostly pictures; its text cannot stand in for it." : ""
            text.textStorage?.setAttributedString(Self.attributed(letter))
            files.stringValue = letter.files
                .map { "\($0.name) · \(ByteCountFormatter.string(fromByteCount: $0.size, countStyle: .file))" }
                .joined(separator: "\n")
            reasons.stringValue = JunkText.reasons(for: row, in: letter).map { "• \($0)" }.joined(separator: "\n")
        case .failed(let problem):
            meta.stringValue = row.senderEmail
            note.stringValue = ""
            text.textStorage?.setAttributedString(Self.plain(problem, color: .secondaryLabelColor))
            files.stringValue = ""
            reasons.stringValue = ""
        case .loading, nil:
            // Only for the moment before the text arrives; usually it was
            // prefetched when the row was selected.
            meta.stringValue = row.senderEmail
            note.stringValue = ""
            text.textStorage?.setAttributedString(Self.plain(row.preview, color: .secondaryLabelColor))
            files.stringValue = ""
            reasons.stringValue = ""
        }
        code.stringValue = row.code ?? ""
        code.isHidden = row.code == nil
        note.isHidden = note.stringValue.isEmpty
        files.isHidden = files.stringValue.isEmpty
        reasons.isHidden = reasons.stringValue.isEmpty
        needsLayout = true
    }

    /// The cell's height for a width, laying the text out once per width.
    func height(forWidth width: CGFloat) -> CGFloat {
        if let measured, measured.width == width { return measured.height }
        let inner = max(50, width - Self.left - Self.right)
        text.textContainer?.size = NSSize(width: inner, height: CGFloat.greatestFiniteMagnitude)
        var textHeight: CGFloat = 0
        if let layout = text.textLayoutManager {
            layout.ensureLayout(for: layout.documentRange)
            textHeight = ceil(layout.usageBoundsForTextContainer.height)
        }
        var h: CGFloat = 4 + 15 + Self.gap + textHeight
        if !code.isHidden { h += Self.codeHeight + Self.gap }
        if !note.isHidden { h += Self.gap + labelHeight(note, inner) }
        if !reasons.isHidden { h += Self.gap + labelHeight(reasons, inner) }
        if !files.isHidden { h += Self.gap + labelHeight(files, inner) }
        h += 12
        measured = (width, h, textHeight)
        return h
    }

    override func layout() {
        super.layout()
        let width = bounds.width
        _ = height(forWidth: width)
        let inner = max(50, width - Self.left - Self.right)
        var y: CGFloat = 4
        meta.frame = NSRect(x: Self.left, y: y, width: inner, height: 15)
        y += 15 + Self.gap
        if !code.isHidden {
            code.frame = NSRect(x: Self.left, y: y, width: inner, height: Self.codeHeight)
            y += Self.codeHeight + Self.gap
        }
        if !note.isHidden {
            let h = labelHeight(note, inner)
            note.frame = NSRect(x: Self.left, y: y, width: inner, height: h)
            y += h + Self.gap
        }
        let textHeight = measured?.text ?? 0
        text.frame = NSRect(x: Self.left, y: y, width: inner, height: textHeight)
        y += textHeight
        if !reasons.isHidden {
            y += Self.gap
            let h = labelHeight(reasons, inner)
            reasons.frame = NSRect(x: Self.left, y: y, width: inner, height: h)
            y += h
        }
        if !files.isHidden {
            y += Self.gap
            let h = labelHeight(files, inner)
            files.frame = NSRect(x: Self.left, y: y, width: inner, height: h)
            y += h
        }
        rule.frame = NSRect(x: 8, y: 2, width: 2, height: max(0, y - 2))
    }

    func textView(_ textView: NSTextView, clickedOnLink link: Any, at charIndex: Int) -> Bool {
        let url = (link as? URL) ?? (link as? String).flatMap(URL.init(string:))
        if let url, let scheme = url.scheme?.lowercased(), ["http", "https", "mailto"].contains(scheme) {
            NSWorkspace.shared.open(url)
        }
        return true
    }

    private func labelHeight(_ label: NSTextField, _ width: CGFloat) -> CGFloat {
        ceil(label.cell?.cellSize(forBounds: NSRect(x: 0, y: 0, width: width, height: .greatestFiniteMagnitude)).height ?? 15)
    }

    static func attributed(_ letter: Letter) -> NSAttributedString {
        let text = NSMutableAttributedString(attributedString: plain(letter.text, color: .labelColor))
        for link in letter.links {
            guard let range = LinkRanges.nsRange(of: link, in: letter.text), let url = URL(string: link.url) else { continue }
            text.addAttribute(.link, value: url, range: range)
        }
        return text
    }

    private static func plain(_ string: String, color: NSColor) -> NSAttributedString {
        NSAttributedString(string: string, attributes: [
            .font: NSFont.systemFont(ofSize: NSFont.systemFontSize),
            .foregroundColor: color,
        ])
    }
}

/// The thin line down the left of an open letter.
final class RuleView: NSView {
    override func draw(_ dirtyRect: NSRect) {
        NSColor.separatorColor.setFill()
        bounds.fill()
    }
}

/// Row times as the prototype writes them: "09:41" today, "Yesterday", a
/// weekday within the week, then "18 Nov", with the year once it differs.
@MainActor
enum TimeLabel {
    private static let time = formatter(template: "jmm")
    private static let weekday = formatter(template: "EEE")
    private static let dayMonth = formatter(template: "dMMM")
    private static let dayMonthYear = formatter(template: "dMMMy")

    static func string(for date: Date, now: Date = Date()) -> String {
        let calendar = Calendar.current
        if calendar.isDateInToday(date) { return time.string(from: date) }
        if calendar.isDateInYesterday(date) { return "Yesterday" }
        if let days = calendar.dateComponents([.day], from: date, to: now).day, days < 6 { return weekday.string(from: date) }
        if calendar.isDate(date, equalTo: now, toGranularity: .year) { return dayMonth.string(from: date) }
        return dayMonthYear.string(from: date)
    }

    private static func formatter(template: String) -> DateFormatter {
        let f = DateFormatter()
        f.setLocalizedDateFormatFromTemplate(template)
        return f
    }
}
