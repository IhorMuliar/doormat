import AppKit
import DoormatKit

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
        label.frame = NSRect(x: Theme.edge - 2, y: Theme.Space.xl, width: bounds.width - 2 * Theme.edge + 4, height: 15)
    }
}

/// The open letter, the lower part of its card: who it came from and was
/// sent to, a one-time code large, a note when the mail is made of pictures,
/// the readable text in a read-only `NSTextView` (the system's selection, ⌘C
/// through the Edit menu, links that open in the default browser), for junk
/// every reason it is junk, and the attached files.
///
/// Links open only for http, https and mailto; anything else a mail can
/// carry (file:, custom app schemes) is ignored. There is one instance, kept
/// by the table: its height is measured on the same text system that draws
/// it, so a letter is laid out once.
final class LetterCell: NSTableCellView, NSTextViewDelegate {
    private let meta = Theme.label(Theme.Font.letterMeta, Theme.Color.secondary)
    private let code = Theme.label(Theme.Font.bigCode, Theme.Color.text)
    private let note = NSTextField(wrappingLabelWithString: "")
    private var files: [PanelButton] = []
    /// Junk: every reason it is junk, one per line, under the text.
    private let reasons = NSTextField(wrappingLabelWithString: "")
    private let text: NSTextView
    private var shown: (id: Int64, state: CatchUpModel.LetterState?)?
    private var measured: (width: CGFloat, height: CGFloat, text: CGFloat)?

    private static let left = Theme.cardEdge, right = Theme.cardEdge
    private static let top: CGFloat = 14, gap = Theme.Space.l, bottom: CGFloat = 18
    private static let metaHeight: CGFloat = 16, codeHeight: CGFloat = 36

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
        text.linkTextAttributes = [
            .foregroundColor: Theme.Color.link, .underlineStyle: NSUnderlineStyle.single.rawValue, .cursor: NSCursor.pointingHand,
        ]
        note.font = Theme.Font.letterMeta
        note.textColor = Theme.Color.secondary
        reasons.font = Theme.Font.reason
        reasons.textColor = Theme.Color.warning
        for view in [meta, code, note, text, reasons] as [NSView] { addSubview(view) }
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
            show(files: letter.files)
            reasons.stringValue = JunkText.reasons(for: row, in: letter).map { "• \($0)" }.joined(separator: "\n")
        case .failed(let problem):
            meta.stringValue = row.senderEmail
            note.stringValue = ""
            text.textStorage?.setAttributedString(Self.plain(problem, color: Theme.Color.secondary))
            show(files: [])
            reasons.stringValue = ""
        case .loading, nil:
            // Only for the moment before the text arrives; usually it was
            // prefetched when the row was selected.
            meta.stringValue = row.senderEmail
            note.stringValue = ""
            text.textStorage?.setAttributedString(Self.plain(row.preview, color: Theme.Color.secondary))
            show(files: [])
            reasons.stringValue = ""
        }
        code.stringValue = row.code ?? ""
        code.isHidden = row.code == nil
        note.isHidden = note.stringValue.isEmpty
        reasons.isHidden = reasons.stringValue.isEmpty
        needsLayout = true
    }

    private func show(files next: [MailFile]) {
        files.forEach { $0.removeFromSuperview() }
        files = next.map { file in
            let size = ByteCountFormatter.string(fromByteCount: file.size, countStyle: .file)
            let chip = PanelButton(title: file.name, detail: size, style: .file, target: nil, action: nil)
            chip.isPassive = true
            addSubview(chip)
            return chip
        }
    }

    /// Places the files (or only measures them) in rows; the height used.
    @discardableResult
    private func arrangeFiles(_ inner: CGFloat, at top: CGFloat? = nil) -> CGFloat {
        var x: CGFloat = 0, y: CGFloat = 0
        for chip in files {
            let w = min(chip.size.width, inner)
            if x > 0, x + w > inner {
                x = 0
                y += chip.size.height + Theme.Space.s
            }
            if let top { chip.frame = NSRect(x: Self.left + x, y: top + y, width: w, height: chip.size.height) }
            x += w + Theme.Space.s
        }
        return files.isEmpty ? 0 : y + Theme.Size.control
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
        var h: CGFloat = Self.top + Self.metaHeight + Self.gap + textHeight
        if !code.isHidden { h += Self.codeHeight + Self.gap }
        if !note.isHidden { h += Self.gap + labelHeight(note, inner) }
        if !reasons.isHidden { h += Self.gap + labelHeight(reasons, inner) }
        if !files.isEmpty { h += Self.gap + arrangeFiles(inner) }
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
        meta.frame = NSRect(x: Self.left - 2, y: y, width: inner + 4, height: Self.metaHeight)
        y += Self.metaHeight + Self.gap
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
        if !files.isEmpty { arrangeFiles(inner, at: y + Self.gap) }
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
        let text = NSMutableAttributedString(attributedString: plain(letter.text, color: Theme.Color.body))
        for link in letter.links {
            guard let range = LinkRanges.nsRange(of: link, in: letter.text), let url = URL(string: link.url) else { continue }
            text.addAttribute(.link, value: url, range: range)
        }
        return text
    }

    /// The letter's text: 15 points on a 23-point line; an empty line is
    /// lower, so paragraphs stay together.
    private static let paragraph = lines(Theme.Size.letterLine), blank = lines(Theme.Size.letterBlank)

    private static func lines(_ height: CGFloat) -> NSParagraphStyle {
        let style = NSMutableParagraphStyle()
        style.minimumLineHeight = height
        style.maximumLineHeight = height
        return style
    }

    private static func plain(_ string: String, color: NSColor) -> NSAttributedString {
        let text = NSMutableAttributedString(string: string, attributes: [
            .font: Theme.Font.letter, .foregroundColor: color, .paragraphStyle: paragraph,
        ])
        let ns = string as NSString
        var at = 0
        while at < ns.length {
            let line = ns.paragraphRange(for: NSRange(location: at, length: 0))
            if ns.substring(with: line).allSatisfy(\.isWhitespace) {
                text.addAttribute(.paragraphStyle, value: blank, range: line)
            }
            at = NSMaxRange(line)
        }
        return text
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
