import AppKit
import DoormatKit

/// One mail row: sender, account, attachment mark, one-time code and time
/// on the first line; subject and the first line of the text on the second.
/// A junk row has its sender a step lighter and its subject secondary, the
/// "can unsubscribe" tag when its sender has a trustworthy unsubscribe, and
/// a third line with the reason it is junk ("Gmail: SPF pass").
///
/// Plain labels laid out by hand in `layout()` (no Auto Layout on a reused
/// cell), text on the theme's 16-point edge. Labels in system colours follow
/// the row's selection by themselves; the accent and warning ones turn white
/// on the selection here (`backgroundStyle`).
final class RowCell: NSTableCellView {
    static let identifier = NSUserInterfaceItemIdentifier("row")
    static let height = Theme.Size.row
    /// What a junk row's reason line adds.
    static let reasonHeight = Theme.Size.reasonLine

    /// A row's height (a junk row with a reason line is taller).
    static func height(for row: MailRow) -> CGFloat {
        JunkText.reasonLine(for: row) == nil ? height : height + reasonHeight
    }

    private let sender = Theme.label()
    private let account = Theme.label(Theme.Font.meta, Theme.Color.secondary)
    private let time = Theme.label(Theme.Font.time, Theme.Color.secondary)
    private let subject = Theme.label()
    private let preview = Theme.label(Theme.Font.body, Theme.Color.secondary)
    private let clip = NSImageView()
    /// The code C copies, in the accent colour.
    private let code = Theme.label(Theme.Font.code, Theme.Color.accentText)
    /// Junk: "can unsubscribe", and the reason line.
    private let unsubscribeTag = Theme.label(Theme.Font.meta, Theme.Color.warning)
    private let why = Theme.label(Theme.Font.reason, Theme.Color.warning)
    /// The tag's text never changes: measured once.
    private var tagWidth: CGFloat = 0
    private var font: NSFont?
    private var junk = false

    init() {
        super.init(frame: .zero)
        identifier = Self.identifier
        clip.image = NSImage(systemSymbolName: "paperclip", accessibilityDescription: "Has attachment")
        clip.symbolConfiguration = .init(pointSize: 10, weight: .regular)
        clip.contentTintColor = Theme.Color.secondary
        unsubscribeTag.stringValue = JunkText.canUnsubscribe
        tagWidth = Theme.fit(unsubscribeTag)
        for view in [sender, account, time, subject, preview, clip, code, unsubscribeTag, why] { addSubview(view) }
    }

    required init?(coder: NSCoder) { fatalError("RowCell is built in code") }

    override var isFlipped: Bool { true }

    override var backgroundStyle: NSView.BackgroundStyle {
        didSet { if oldValue != backgroundStyle { recolour() } }
    }

    func show(_ row: MailRow) {
        sender.stringValue = row.senderName
        junk = row.place == .junk
        let font = Theme.Font.sender(seen: row.seen, junk: junk)
        if self.font != font {
            self.font = font
            sender.font = font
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
        recolour()
        needsLayout = true
    }

    /// The accent and warning labels, white on the selection.
    private func recolour() {
        let selected = backgroundStyle == .emphasized
        code.textColor = selected ? Theme.Color.onAccent : Theme.Color.accentText
        unsubscribeTag.textColor = selected ? Theme.Color.onAccent : Theme.Color.warning
        why.textColor = selected ? Theme.Color.onAccent : Theme.Color.warning
        subject.textColor = junk ? Theme.Color.secondary : Theme.Color.text
        clip.contentTintColor = selected ? Theme.Color.onAccentSecondary : Theme.Color.secondary
    }

    override func layout() {
        super.layout()
        // A label draws its text 2 points inside its frame.
        let w = bounds.width, left = Theme.edge - 2, right = w - Theme.edge + 2, gap = Theme.Space.s
        let line1: CGFloat = 6, line2: CGFloat = line1 + Theme.Size.line + 1, small: CGFloat = 15
        let timeW = Theme.fit(time)
        let timeX = right - timeW
        time.frame = NSRect(x: timeX, y: line1 + 2, width: timeW, height: small)
        var x = left
        let senderW = min(Theme.fit(sender), max(40, timeX - gap - x - 60))
        sender.frame = NSRect(x: x, y: line1, width: senderW, height: Theme.Size.line)
        x += senderW + gap - 4
        let clipW: CGFloat = clip.isHidden ? 0 : 14
        let codeW: CGFloat = code.isHidden ? 0 : Theme.fit(code) + gap - 4
        let tagW: CGFloat = unsubscribeTag.isHidden ? 0 : tagWidth + gap - 4
        let accountW = max(0, min(Theme.fit(account), timeX - gap - x - clipW - codeW - tagW))
        account.frame = NSRect(x: x, y: line1 + 2, width: accountW, height: small)
        x += accountW + (clip.isHidden ? 0 : 2)
        clip.frame = NSRect(x: x, y: line1 + 2, width: 12, height: 14)
        x += clipW
        code.frame = NSRect(x: x, y: line1 + 2, width: max(0, min(codeW, timeX - gap - x)), height: small)
        x += codeW
        unsubscribeTag.frame = NSRect(x: x, y: line1 + 2, width: max(0, min(tagW, timeX - gap - x)), height: small)
        let subjectW = min(Theme.fit(subject), right - left)
        subject.frame = NSRect(x: left, y: line2, width: subjectW, height: Theme.Size.line)
        let previewX = left + subjectW - 2
        preview.frame = NSRect(x: previewX, y: line2, width: max(0, right - previewX), height: Theme.Size.line)
        why.frame = NSRect(x: left, y: line2 + Theme.Size.line + 1, width: max(0, right - left), height: 14)
    }
}

/// A group's heading: "Junk · 2 · look once, then it goes by itself" (in
/// the warning colour) on the list, "Until a date · comes down by itself"
/// and "Until you take it down" on the board. The title semibold, the note
/// after it regular, both 11 points.
final class HeadingCell: NSTableCellView {
    static let identifier = NSUserInterfaceItemIdentifier("heading")
    static let height = Theme.Size.heading

    private let label = Theme.label(Theme.Font.meta, Theme.Color.secondary)

    init() {
        super.init(frame: .zero)
        identifier = Self.identifier
        addSubview(label)
    }

    required init?(coder: NSCoder) { fatalError("HeadingCell is built in code") }

    override var isFlipped: Bool { true }

    func show(count: Int) {
        let heading = JunkText.heading(count: count)
        show(title: heading.title, note: heading.note, warning: true)
    }

    func show(title: String, note: String, warning: Bool = false) {
        let text = NSMutableAttributedString(string: title, attributes: [
            .font: Theme.Font.metaSemibold,
            .foregroundColor: warning ? Theme.Color.warning : Theme.Color.secondary,
        ])
        text.append(NSAttributedString(string: note, attributes: [
            .font: Theme.Font.meta, .foregroundColor: Theme.Color.secondary,
        ]))
        label.attributedStringValue = text
    }

    override func layout() {
        super.layout()
        label.frame = NSRect(x: Theme.edge - 2, y: Theme.Space.l, width: bounds.width - 2 * Theme.edge + 4, height: 15)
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
    private let meta = Theme.label(Theme.Font.meta, Theme.Color.secondary)
    private let code = Theme.label(Theme.Font.bigCode, Theme.Color.text)
    private let note = NSTextField(wrappingLabelWithString: "")
    private let files = NSTextField(wrappingLabelWithString: "")
    /// Junk: every reason it is junk, one per line, under the text.
    private let reasons = NSTextField(wrappingLabelWithString: "")
    private let rule = RuleView()
    private let text: NSTextView
    private var shown: (id: Int64, state: CatchUpModel.LetterState?)?
    private var measured: (width: CGFloat, height: CGFloat, text: CGFloat)?

    /// The text starts 14 points after the rule, which sits on the 16-point edge.
    private static let ruleX = Theme.edge, left = Theme.edge + Theme.Size.letterRule + 14, right = Theme.edge
    private static let top = Theme.Space.s, gap = Theme.Space.m, bottom = Theme.Space.xl, codeHeight: CGFloat = 34

    /// While a reply is written under it the rule goes quiet: the keys are
    /// in the composer, not on the letter.
    var quiet = false {
        didSet { if oldValue != quiet { rule.color = quiet ? Theme.Color.separator : Theme.Color.accent } }
    }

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
            label.font = Theme.Font.meta
            label.textColor = Theme.Color.secondary
        }
        reasons.font = Theme.Font.reason
        reasons.textColor = Theme.Color.warning
        rule.color = Theme.Color.accent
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
        var h: CGFloat = Self.top + 15 + Self.gap + textHeight
        if !code.isHidden { h += Self.codeHeight + Self.gap }
        if !note.isHidden { h += Self.gap + labelHeight(note, inner) }
        if !reasons.isHidden { h += Self.gap + labelHeight(reasons, inner) }
        if !files.isHidden { h += Self.gap + labelHeight(files, inner) }
        h += Self.bottom
        measured = (width, h, textHeight)
        return h
    }

    override func layout() {
        super.layout()
        let width = bounds.width
        _ = height(forWidth: width)
        let inner = max(50, width - Self.left - Self.right)
        var y: CGFloat = Self.top
        meta.frame = NSRect(x: Self.left - 2, y: y, width: inner + 4, height: 15)
        y += 15 + Self.gap
        if !code.isHidden {
            code.frame = NSRect(x: Self.left - 2, y: y, width: inner + 4, height: Self.codeHeight)
            y += Self.codeHeight + Self.gap
        }
        if !note.isHidden {
            let h = labelHeight(note, inner)
            note.frame = NSRect(x: Self.left - 2, y: y, width: inner + 4, height: h)
            y += h + Self.gap
        }
        let textHeight = measured?.text ?? 0
        text.frame = NSRect(x: Self.left, y: y, width: inner, height: textHeight)
        y += textHeight
        if !reasons.isHidden {
            y += Self.gap
            let h = labelHeight(reasons, inner)
            reasons.frame = NSRect(x: Self.left - 2, y: y, width: inner + 4, height: h)
            y += h
        }
        if !files.isHidden {
            y += Self.gap
            let h = labelHeight(files, inner)
            files.frame = NSRect(x: Self.left - 2, y: y, width: inner + 4, height: h)
            y += h
        }
        rule.frame = NSRect(x: Self.ruleX, y: Self.top - 2, width: Theme.Size.letterRule, height: max(0, y - Self.top + 4))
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

    /// The letter's text: 13 points on a 19-point line.
    private static let paragraph: NSParagraphStyle = {
        let style = NSMutableParagraphStyle()
        style.minimumLineHeight = Theme.Size.letterLine
        style.maximumLineHeight = Theme.Size.letterLine
        return style
    }()

    private static func plain(_ string: String, color: NSColor) -> NSAttributedString {
        NSAttributedString(string: string, attributes: [
            .font: Theme.Font.body, .foregroundColor: color, .paragraphStyle: paragraph,
        ])
    }
}

/// The rule down the left of an open letter: the accent, or the
/// separator's colour while a reply is written under it.
final class RuleView: NSView {
    var color = Theme.Color.accent { didSet { needsDisplay = true } }

    override func draw(_ dirtyRect: NSRect) {
        color.setFill()
        NSBezierPath(roundedRect: bounds, xRadius: 1, yRadius: 1).fill()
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
