import AppKit
import DoormatKit

/// One search result, laid out by hand like the list's `RowCell` (no Auto
/// Layout on a reused cell).
///
/// A message (the prototype's `sheetFind` row):
/// ```
/// Pen Store  me@mydomain.example  Put away              12 Nov
/// Order 58213 has shipped: Lamy Safari fountain pen
/// Good news: your order 58213 is on its way.
/// [482913 copy] [Track parcel ↗]       (only with a code or a link)
/// ```
/// A file:
/// ```
/// receipt-58213.pdf  Put away                            9 Nov
/// Pen Store · Order 58213 confirmed
/// Fetching…                                  (while it is fetched)
/// ```
/// Matched spans are highlighted as the prototype's `<mark>`.
final class ResultCell: NSTableCellView {
    static let identifier = NSUserInterfaceItemIdentifier("search-result")

    private static let line: CGFloat = 18
    private static let messageHeight: CGFloat = 62
    private static let chipLine: CGFloat = 20
    private static let fileHeight: CGFloat = 44

    static func height(for item: SearchItem, state: SearchModel.FileState?) -> CGFloat {
        if item.isFile { return fileHeight + (state == nil ? 0 : line) }
        return messageHeight + (item.row.code == nil && item.link == nil ? 0 : chipLine)
    }

    var copyCode: (Int64) -> Void = { _ in }
    var openLink: (Int64) -> Void = { _ in }

    private let title = Theme.label()
    private let account = Theme.label(Theme.Font.meta, Theme.Color.secondary)
    private let place = Theme.label(Theme.Font.meta, Theme.Color.secondary)
    private let time = Theme.label(Theme.Font.time, Theme.Color.secondary)
    private let second = Theme.label()
    private let third = Theme.label(Theme.Font.hit, Theme.Color.secondary)
    private let code = NSButton(title: "", target: nil, action: nil)
    private let link = NSButton(title: "", target: nil, action: nil)
    private var item: SearchItem?
    private var state: SearchModel.FileState?

    /// A file's name is set like a sender: people remember files by name,
    /// so it reads as words, not code.
    private static let titleFont = Theme.Font.bodySemibold
    private static let fileFont = Theme.Font.bodySemibold
    private static let bodyFont = Theme.Font.body
    private static let hitFont = Theme.Font.hit

    init() {
        super.init(frame: .zero)
        identifier = Self.identifier
        for chip in [code, link] {
            chip.isBordered = false
            chip.focusRingType = .none
        }
        code.target = self
        code.action = #selector(copyClicked)
        code.toolTip = "Copy the code"
        link.target = self
        link.action = #selector(linkClicked)
        for view in [title, account, place, time, second, third, code, link] as [NSView] { addSubview(view) }
    }

    required init?(coder: NSCoder) { fatalError("ResultCell is built in code") }

    override var isFlipped: Bool { true }

    override var backgroundStyle: NSView.BackgroundStyle {
        didSet { if oldValue != backgroundStyle, let item { draw(item) } }
    }

    func show(_ item: SearchItem, state: SearchModel.FileState?) {
        self.item = item
        self.state = state
        draw(item)
        needsLayout = true
    }

    private func draw(_ item: SearchItem) {
        let emphasized = backgroundStyle == .emphasized
        let primary: NSColor = emphasized ? Theme.Color.onAccent : Theme.Color.text
        let secondary: NSColor = emphasized ? Theme.Color.onAccentSecondary : Theme.Color.secondary
        let accent: NSColor = emphasized ? Theme.Color.onAccent : Theme.Color.accentText
        account.textColor = secondary
        place.textColor = secondary
        time.textColor = secondary
        time.stringValue = TimeLabel.string(for: item.row.receivedAt)
        place.stringValue = item.place
        if let name = item.fileName {
            title.attributedStringValue = Self.marked(name, font: Self.fileFont, color: primary, selected: emphasized)
            account.stringValue = ""
            account.isHidden = true
            let detail = item.sender.text.isEmpty ? item.subject.text : "\(item.sender.text) · \(item.subject.text)"
            second.attributedStringValue = Self.marked(MarkedText(detail), font: Self.bodyFont, color: secondary, selected: emphasized)
            switch state {
            case .fetching:
                third.attributedStringValue = Self.marked(MarkedText("Fetching…"), font: Self.hitFont, color: secondary, selected: emphasized)
                third.isHidden = false
            case .failed(let why):
                third.attributedStringValue = Self.marked(MarkedText(why), font: Self.hitFont,
                                                          color: emphasized ? primary : Theme.Color.error, selected: emphasized)
                third.isHidden = false
            case nil:
                third.isHidden = true
            }
            code.isHidden = true
            link.isHidden = true
        } else {
            title.attributedStringValue = Self.marked(item.sender, font: Self.titleFont, color: primary, selected: emphasized)
            account.stringValue = item.row.account
            account.isHidden = false
            second.attributedStringValue = Self.marked(item.subject, font: Self.bodyFont, color: primary, selected: emphasized)
            third.attributedStringValue = Self.marked(item.hit, font: Self.hitFont, color: secondary, selected: emphasized)
            third.isHidden = false
            if let value = item.row.code {
                let title = NSMutableAttributedString(string: value, attributes: [.font: Theme.Font.code, .foregroundColor: accent])
                title.append(NSAttributedString(string: "  copy", attributes: [.font: Theme.Font.meta, .foregroundColor: secondary]))
                code.attributedTitle = title
                code.isHidden = false
            } else {
                code.isHidden = true
            }
            if let chip = item.link {
                link.attributedTitle = NSAttributedString(string: "\(chip.label) ↗", attributes: [
                    .font: Theme.Font.link, .foregroundColor: accent,
                ])
                link.toolTip = chip.url
                link.isHidden = false
            } else {
                link.isHidden = true
            }
        }
    }

    override func layout() {
        super.layout()
        let w = bounds.width, pad = Theme.edge - 2, gap = Theme.Space.s - 4
        let y1: CGFloat = 6
        let timeW = Theme.fit(time)
        let timeX = w - pad - timeW
        time.frame = NSRect(x: timeX, y: y1 + 2, width: timeW, height: 15)
        var x = pad
        let room = timeX - gap - x
        let placeW = Theme.fit(place)
        let accountW = account.isHidden ? 0 : Theme.fit(account)
        let titleW = min(Theme.fit(title), max(60, room - placeW - (accountW > 0 ? accountW + gap : 0) - gap))
        title.frame = NSRect(x: x, y: y1, width: titleW, height: 17)
        x += titleW + gap
        if !account.isHidden {
            let fitW = max(0, min(accountW, timeX - gap - x - placeW - gap))
            account.frame = NSRect(x: x, y: y1 + 2, width: fitW, height: 15)
            x += fitW + (fitW > 0 ? gap : 0)
        }
        place.frame = NSRect(x: x, y: y1 + 2, width: max(0, min(placeW, timeX - gap - x)), height: 15)
        second.frame = NSRect(x: pad, y: y1 + Self.line, width: w - 2 * pad, height: 17)
        third.frame = NSRect(x: pad, y: y1 + 2 * Self.line, width: w - 2 * pad, height: 17)
        var chipX = pad + 2
        for chip in [code, link] where !chip.isHidden {
            let size = chip.cell?.cellSize ?? chip.fittingSize
            let width = max(0, min(size.width, w - pad - chipX))
            chip.frame = NSRect(x: chipX, y: y1 + 3 * Self.line, width: width, height: size.height)
            chipX += width + Theme.Space.xl
        }
    }

    @objc private func copyClicked() {
        guard let item else { return }
        copyCode(item.id)
    }

    @objc private func linkClicked() {
        guard let item else { return }
        openLink(item.id)
    }

    /// The text with its matched spans highlighted.
    private static func marked(_ text: MarkedText, font: NSFont, color: NSColor, selected: Bool) -> NSAttributedString {
        let paragraph = NSMutableParagraphStyle()
        paragraph.lineBreakMode = .byTruncatingTail
        let out = NSMutableAttributedString(string: text.text, attributes: [
            .font: font, .foregroundColor: color, .paragraphStyle: paragraph,
        ])
        let length = out.length
        for mark in text.marks where mark.lowerBound >= 0 && mark.upperBound <= length {
            out.addAttribute(.backgroundColor, value: selected ? NSColor.white.withAlphaComponent(0.28) : Theme.Color.match,
                             range: NSRange(location: mark.lowerBound, length: mark.count))
        }
        return out
    }
}
