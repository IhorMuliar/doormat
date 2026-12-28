import AppKit
import DoormatKit

/// What one card says, whichever part it is in: the list, the board and the
/// results fill it in, `CardCell` draws it.
struct CardContent: Equatable {
    enum Chip: Equatable {
        /// The one-time code C copies.
        case code(String)
        case link(LinkChip)
        case file(String)
    }

    enum Tag: Equatable {
        /// Where a result is ("Put away").
        case place(String)
        /// "until 16 Dec".
        case until(String)
        case unsubscribe
    }

    var sender: MarkedText
    var unseen = true
    var junk = false
    var tag: Tag?
    /// The owner's address it came to, and its account (its colour).
    var address: String?
    var account: Int64 = 1
    var time: String
    var subject: MarkedText
    /// The subject is a file's name: cut in its middle, as its end tells it
    /// from the next one.
    var isFile = false
    /// The start of the text, or a result's matching line.
    var line: MarkedText
    /// `line` says what went wrong.
    var lineFailed = false
    var chip: Chip?
    /// Has a file that `chip` does not name.
    var clip = false
    var reason: String?
    /// Its letter is open under it: the subject whole and larger, no
    /// preview, no chip (the letter says all of it).
    var open = false
}

@MainActor
extension CardContent {
    static func list(_ row: MailRow, open: Bool) -> CardContent {
        let junk = row.place == .junk
        let chip: Chip? = if let code = row.code { .code(code) }
            else if let link = row.link { .link(link) }
            else if let file = row.fileName { .file(file) }
            else { nil }
        let named = if case .file = chip { true } else { false }
        return CardContent(
            sender: MarkedText(row.senderName), unseen: !row.seen, junk: junk,
            tag: JunkText.tag(for: row) == nil ? nil : .unsubscribe, address: row.account, account: row.accountID,
            time: TimeLabel.string(for: row.receivedAt), subject: MarkedText(row.subject),
            line: MarkedText(row.preview), chip: chip, clip: row.hasAttachment && !named,
            reason: JunkText.reasonLine(for: row), open: open)
    }

    static func board(_ row: MailRow) -> CardContent {
        CardContent(
            sender: MarkedText(row.senderName), unseen: !row.seen,
            tag: row.until.map { .until("until \(UntilLabel.string(for: $0))") }, address: row.account,
            account: row.accountID, time: TimeLabel.string(for: row.receivedAt), subject: MarkedText(row.subject),
            line: MarkedText(row.preview), clip: row.hasAttachment)
    }

    /// A message, or in Files mode a file: its name is what people look for,
    /// so it is the card's subject, with the mail it came with under it.
    static func result(_ item: SearchItem, _ state: SearchModel.FileState?) -> CardContent {
        var card = CardContent(
            sender: item.sender, junk: item.row.place == .junk, tag: .place(item.place), account: item.row.accountID,
            time: TimeLabel.string(for: item.row.receivedAt), subject: item.subject, line: item.hit)
        if let name = item.fileName {
            card.subject = name
            card.isFile = true
            // Nearly every file is in put-away mail: only the rest say where.
            if item.place == "Put away" { card.tag = nil }
            switch state {
            case .fetching: card.line = MarkedText("Fetching…")
            case .failed(let why):
                card.line = MarkedText(why)
                card.lineFailed = true
            case nil: card.line = item.subject
            }
        } else {
            card.address = item.row.account
            card.chip = item.row.code.map { .code($0) } ?? item.link.map { .link($0) }
            card.clip = item.row.hasAttachment
        }
        return card
    }
}

/// One mail, as a card on the list, the board or the results (the card
/// itself is `CardRowView`'s):
/// ```
/// GitHub  [until 16 Dec]                 (me@work.example)  09:41
/// Your verification code
/// Your GitHub verification code is…               [482913  Copy]
/// Gmail: SPF pass                                        (junk)
/// ```
/// Plain labels laid out by hand in `layout()` (no Auto Layout on a reused
/// cell). On the selection everything is white (`backgroundStyle`).
final class CardCell: NSTableCellView {
    static let identifier = NSUserInterfaceItemIdentifier("card")

    var copyCode: () -> Void = {}
    var openLink: (LinkChip) -> Void = { _ in }

    private let sender = Theme.label()
    private let tagLabel = Theme.label(Theme.Font.meta, Theme.Color.secondary)
    private let address = AddressLabel()
    private let time = Theme.label(Theme.Font.time, Theme.Color.secondary)
    private let subject = Theme.label(Theme.Font.subject)
    private let line = Theme.label(Theme.Font.body, Theme.Color.secondary)
    private let clip = NSImageView()
    private let why = Theme.label(Theme.Font.reason, Theme.Color.warning)
    /// Made when a card first needs one, and kept.
    private var chip: PanelButton?
    private var whole: NSTextField?
    private var card: CardContent?

    init() {
        super.init(frame: .zero)
        identifier = Self.identifier
        clip.image = NSImage(systemSymbolName: "paperclip", accessibilityDescription: "Has attachment")
        clip.symbolConfiguration = .init(pointSize: 11, weight: .medium)
        for view in [sender, tagLabel, address, time, subject, line, clip, why] as [NSView] { addSubview(view) }
    }

    required init?(coder: NSCoder) { fatalError("CardCell is built in code") }

    /// A cell of `table`'s, or a new one.
    static func reused(by table: NSTableView) -> CardCell {
        table.makeView(withIdentifier: identifier, owner: nil) as? CardCell ?? CardCell()
    }

    override var isFlipped: Bool { true }

    override var backgroundStyle: NSView.BackgroundStyle {
        didSet { if oldValue != backgroundStyle { draw() } }
    }

    func show(_ card: CardContent) {
        guard card != self.card else { return }
        self.card = card
        draw()
        needsLayout = true
    }

    // MARK: Height

    /// The card's height; a row adds the gap under it.
    static func height(reason: Bool) -> CGFloat { Theme.Size.card + (reason ? Theme.Size.reasonLine : 0) }

    /// With its letter open: the subject takes the lines it needs.
    static func openHeight(subject: String, width: CGFloat) -> CGFloat {
        Theme.Size.cardTop + Theme.Size.senderLine + Theme.Size.subjectGap + wholeHeight(subject, width) + Theme.Size.cardBottom
    }

    private static let ruler = wholeLabel()
    private static var ruled: (subject: String, width: CGFloat, height: CGFloat)?

    private static func wholeHeight(_ subject: String, _ width: CGFloat) -> CGFloat {
        if let ruled, ruled.subject == subject, ruled.width == width { return ruled.height }
        ruler.stringValue = subject.isEmpty ? " " : subject
        let bounds = NSRect(x: 0, y: 0, width: max(50, width - 2 * Theme.cardEdge) + 4, height: 10_000)
        let height = ceil(ruler.cell?.cellSize(forBounds: bounds).height ?? 22)
        ruled = (subject, width, height)
        return height
    }

    private static func wholeLabel() -> NSTextField {
        let label = NSTextField(wrappingLabelWithString: "")
        label.font = Theme.Font.subjectOpen
        label.isSelectable = false
        return label
    }

    // MARK: Drawing

    private func draw() {
        guard let card else { return }
        let on = backgroundStyle == .emphasized
        let text = on ? Theme.Color.onAccent : Theme.Color.text
        let quiet = on ? Theme.Color.onAccentSecondary : Theme.Color.secondary
        subject.lineBreakMode = card.isFile ? .byTruncatingMiddle : .byTruncatingTail
        set(sender, card.sender, Theme.Font.sender(unseen: card.unseen), text, on)
        set(subject, card.subject, card.junk ? Theme.Font.subjectJunk : Theme.Font.subject,
            card.junk && !on ? Theme.Color.secondary : text, on)
        set(line, card.line, Theme.Font.body, card.lineFailed && !on ? Theme.Color.error : quiet, on)
        subject.isHidden = card.open
        line.isHidden = card.open

        switch card.tag {
        case .place(let place): set(tagLabel, MarkedText(place), Theme.Font.meta, quiet, on)
        case .until(let day): set(tagLabel, MarkedText(day), Theme.Font.metaSemibold, text, on)
        case .unsubscribe:
            set(tagLabel, MarkedText(JunkText.canUnsubscribe), Theme.Font.meta, on ? quiet : Theme.Color.warning, on)
        case nil: break
        }
        tagLabel.isHidden = card.tag == nil
        address.isHidden = card.address == nil
        if let mine = card.address { address.show(mine, account: card.account, onAccent: on) }
        time.stringValue = card.time
        time.textColor = quiet

        let reason = card.open ? nil : card.reason
        why.isHidden = reason == nil
        if let reason { set(why, MarkedText(reason), Theme.Font.reason, on ? quiet : Theme.Color.warning, on) }
        clip.isHidden = card.open || !card.clip
        clip.contentTintColor = quiet
        clip.cell?.backgroundStyle = .normal

        if card.open {
            let label = whole ?? Self.wholeLabel()
            if whole == nil {
                addSubview(label)
                whole = label
            }
            label.stringValue = card.subject.text
            label.textColor = text
        }
        whole?.isHidden = !card.open
        drawChip(card.open ? nil : card.chip, on)
    }

    private func drawChip(_ content: CardContent.Chip?, _ on: Bool) {
        guard let content else {
            chip?.isHidden = true
            return
        }
        let button = chip ?? PanelButton(title: "", style: .file, target: self, action: #selector(pressed))
        if chip == nil {
            addSubview(button)
            chip = button
        }
        button.isHidden = false
        button.isPassive = false
        button.toolTip = nil
        switch content {
        case .code(let code):
            button.style = .code
            button.set(title: code, detail: "Copy")
        case .link(let link):
            button.style = .link
            button.set(title: "\(link.label) ↗")
            button.toolTip = link.url
        case .file(let name):
            button.style = .file
            button.set(title: name)
            button.isPassive = true
        }
        button.onAccent = on
    }

    @objc private func pressed() {
        switch card?.chip {
        case .code: copyCode()
        case .link(let link): openLink(link)
        case .file, nil: break
        }
    }

    /// Plain text as a string, a match with its spans highlighted.
    private func set(_ label: NSTextField, _ text: MarkedText, _ font: NSFont, _ color: NSColor, _ on: Bool) {
        if label.font != font { label.font = font }
        label.textColor = color
        guard !text.marks.isEmpty else {
            label.stringValue = text.text
            return
        }
        let paragraph = NSMutableParagraphStyle()
        paragraph.lineBreakMode = label.lineBreakMode
        let out = NSMutableAttributedString(string: text.text, attributes: [
            .font: font, .foregroundColor: color, .paragraphStyle: paragraph,
        ])
        for mark in text.marks where mark.lowerBound >= 0 && mark.upperBound <= out.length {
            let range = NSRange(location: mark.lowerBound, length: mark.count)
            out.addAttribute(.backgroundColor, value: on ? Theme.Color.onAccentMatch : Theme.Color.match, range: range)
            if !on { out.addAttribute(.foregroundColor, value: Theme.Color.text, range: range) }
        }
        label.attributedStringValue = out
    }

    // MARK: Layout

    override func layout() {
        super.layout()
        guard let card else { return }
        // A label draws its text 2 points inside its frame.
        let left = Theme.cardEdge - 2, right = bounds.width - Theme.cardEdge + 2, gap = Theme.Space.m
        let y1 = Theme.Size.cardTop, small: CGFloat = 15

        // Right to left: the time, the address; then the sender and its tag
        // in what is left. A long sender and a long address share the line.
        let timeW = Theme.fit(time)
        time.frame = NSRect(x: right - timeW, y: y1 + 2, width: timeW, height: small)
        var end = right - timeW - gap + 4
        let senderW = Theme.fit(sender), tagW = tagLabel.isHidden ? 0 : Theme.fit(tagLabel) + 2
        if !address.isHidden {
            let want = address.intrinsicContentSize.width
            let w = min(want, max(110, end - left - senderW - tagW - gap))
            address.frame = NSRect(x: end - w, y: y1, width: w, height: AddressLabel.height)
            end -= w + gap
        }
        let nameW = min(senderW, max(50, end - left - tagW))
        sender.frame = NSRect(x: left, y: y1, width: nameW, height: 17)
        tagLabel.frame = NSRect(x: left + nameW + 2, y: y1 + 2, width: max(0, min(tagW, end - left - nameW - 2)), height: small)

        let y2 = y1 + Theme.Size.senderLine + Theme.Size.subjectGap
        if card.open {
            whole?.frame = NSRect(x: left, y: y2, width: right - left, height: Self.wholeHeight(card.subject.text, bounds.width))
            return
        }
        subject.frame = NSRect(x: left, y: y2, width: right - left, height: Theme.Size.subjectLine - 1)
        let y3 = y2 + Theme.Size.subjectLine
        var lineEnd = right
        if let chip, !chip.isHidden {
            let w = min(chip.size.width, 210)
            chip.frame = NSRect(x: right - 2 - w, y: y3 - 3, width: w, height: chip.size.height)
            lineEnd = right - 2 - w - gap
        }
        if !clip.isHidden {
            clip.frame = NSRect(x: lineEnd - 14, y: y3 + 1, width: 13, height: 15)
            lineEnd -= 14 + 4
        }
        line.frame = NSRect(x: left, y: y3, width: max(0, lineEnd - left), height: 17)
        why.frame = NSRect(x: left, y: y3 + Theme.Size.previewLine + 1, width: right - left, height: 15)
    }
}

/// The owner's address a mail came to, on its account's colour.
final class AddressLabel: NSView {
    static let height: CGFloat = 18
    private static let pad: CGFloat = 7
    private var text = ""
    private var account: Int64 = 0
    private var onAccent = false
    private var width: CGFloat = 0

    override var isFlipped: Bool { true }

    func show(_ text: String, account: Int64, onAccent: Bool) {
        guard text != self.text || account != self.account || onAccent != self.onAccent else { return }
        if text != self.text {
            self.text = text
            width = ceil((text as NSString).size(withAttributes: [.font: Theme.Font.meta]).width) + 2 * Self.pad
            setAccessibilityLabel(text)
        }
        self.account = account
        self.onAccent = onAccent
        needsDisplay = true
    }

    override var intrinsicContentSize: NSSize { NSSize(width: width, height: Self.height) }
    override func isAccessibilityElement() -> Bool { true }
    override func accessibilityRole() -> NSAccessibility.Role? { .staticText }

    override func draw(_ dirtyRect: NSRect) {
        let colors = Theme.Color.address(account)
        (onAccent ? Theme.Color.onAccentFill : colors.fill).setFill()
        NSBezierPath(roundedRect: bounds, xRadius: Self.height / 2, yRadius: Self.height / 2).fill()
        let paragraph = NSMutableParagraphStyle()
        paragraph.lineBreakMode = .byTruncatingMiddle
        (text as NSString).draw(in: NSRect(x: Self.pad, y: 2, width: bounds.width - 2 * Self.pad + 0.5, height: 14), withAttributes: [
            .font: Theme.Font.meta, .foregroundColor: onAccent ? Theme.Color.onAccent : colors.text, .paragraphStyle: paragraph,
        ])
    }
}

/// A row that is a card, or a part of one: an open mail is one card made of
/// its row, its letter and the reply under it. The selected card is filled
/// blue; junk is only an outline, so it stands back from real mail.
///
/// The card is a view with a background colour, not drawing, so a row keeps
/// no bitmap for it.
final class CardRowView: NSTableRowView, ReusedRowView {
    enum Shape { case whole, top, middle, bottom }

    /// How many exist and how many were ever made, for the health line and
    /// the reuse test. Views are made and freed on the main thread.
    nonisolated(unsafe) private(set) static var live = 0
    nonisolated(unsafe) private(set) static var made = 0

    var shape = Shape.whole { didSet { if oldValue != shape { update(); needsLayout = true } } }
    private var junk = false { didSet { if oldValue != junk { update() } } }
    private let card = FillView(Theme.Color.card, radius: Theme.Radius.card)

    override init(frame: NSRect) {
        super.init(frame: frame)
        Self.live += 1
        Self.made += 1
        addSubview(card)
    }

    required init?(coder: NSCoder) { fatalError("CardRowView is built in code") }

    deinit { Self.live -= 1 }

    static func reused(in table: NSTableView, shape: Shape, junk: Bool = false) -> CardRowView {
        let view = reused(in: table)
        view.shape = shape
        view.junk = junk
        return view
    }

    /// The space under the card, which its last part has.
    static func gap(_ shape: Shape) -> CGFloat { shape == .whole || shape == .bottom ? Theme.cardGap : 0 }

    override var isSelected: Bool { didSet { if oldValue != isSelected { update() } } }
    /// The selected card is blue whoever has the keys.
    override var isEmphasized: Bool { get { true } set {} }

    private func update() {
        let outlined = junk && !isSelected && shape == .whole
        card.color = isSelected ? Theme.Color.accent : outlined ? nil : Theme.Color.card
        card.outline = outlined ? Theme.Color.separator : nil
        clipsToBounds = shape != .whole
    }

    override func layout() {
        super.layout()
        // Where the card goes on into the next row or comes from the one
        // before, it reaches past the row, which clips its corners there.
        let above = shape == .middle || shape == .bottom ? Theme.Radius.card : 0
        let below = shape == .middle || shape == .top ? Theme.Radius.card : -Self.gap(shape)
        let frame = NSRect(x: Theme.cardInset, y: -above, width: max(0, bounds.width - 2 * Theme.cardInset),
                           height: max(0, bounds.height + above + below))
        if card.frame != frame { card.frame = frame }
    }

    override func drawSelection(in dirtyRect: NSRect) {}
}

/// A group's heading, on the panel between cards.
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
