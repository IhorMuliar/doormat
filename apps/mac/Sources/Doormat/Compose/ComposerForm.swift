import AppKit
import DoormatKit

/// The composer: From, To and Subject a line each with a hairline under it,
/// then the text in all the room there is, the files, and Send with the
/// paperclip. `WriteView` shows it on the whole panel and
/// `ReplyComposerView` as a row under the letter replied to (its To and
/// subject fixed, the letter above saying the subject).
///
/// From is chosen in its line: it opens as a field with the accounts'
/// addresses under it (`SenderMenu`), typing finds any other or makes a new
/// one, and once chosen it is one label (`SenderButton`).
///
/// Laid out by hand, so the row's height for a width is the same sum that
/// places the parts. The model is the source of everything but what is
/// typed: the fields tell it each change, and are filled from it only when
/// a draft opens or comes back (`ComposeModel.opened`).
@MainActor
final class ComposerForm: NSView, NSTextFieldDelegate, NSTextViewDelegate {
    enum Mode { case sheet, row }

    private let router: PanelModel
    private let mode: Mode
    private var model: ComposeModel { router.compose }
    /// The form's height changed (the picker opened, a file was added): the
    /// row's owner asks the table to measure it again.
    var heightChanged: (() -> Void)?

    private let fromLabel = ComposerForm.caption("From")
    private let fromButton = SenderButton()
    private let arrivalNote = ComposerForm.note("the address it was sent to")
    private let aliasField = ComposeTextField()
    private let senders = SenderMenu()
    private let toLabel = ComposerForm.caption("To")
    private let toField = ComposeTextField()
    private let toFixed = ComposerForm.note("")
    private let subjectLabel = ComposerForm.caption("Subject")
    private let subjectField = ComposeTextField()
    private let subjectFixed = ComposerForm.note("")
    private let lines = (0..<3).map { _ in FillView(Theme.Color.separator) }
    private let textScroll = NSScrollView()
    private let textView = ComposeTextView.make(frame: NSRect(x: 0, y: 0, width: 400, height: 110))
    private var fileChips: [PanelButton] = []
    private let sendButton = PanelButton(title: "Send", style: .send, target: nil, action: nil)
    private let attachButton = IconButton("paperclip", "Attach a file", size: 14, target: nil, action: nil)
    /// In place only; the page has its own in the caption.
    private let closeButton = IconButton("xmark", "Close (Esc)", size: 12, target: nil, action: nil)

    private var observer: ModelObserver?
    private var filledFor = -1
    private var appliedFocus = 0
    private var shownFiles: [URL] = []
    /// What the height depends on, to tell the table only when it changes.
    private var shape: [Int] = []
    private var choosingFile = false

    private static let pad = Theme.cardPad, labelWidth: CGFloat = 60, lineHeight: CGFloat = 42
    private static let rowTextHeight: CGFloat = 104, minTextHeight: CGFloat = 96, footer: CGFloat = 30

    init(router: PanelModel, mode: Mode) {
        self.router = router
        self.mode = mode
        super.init(frame: .zero)
        for button in [fromButton, sendButton, attachButton, closeButton] as [NSButton] { button.target = self }
        fromButton.action = #selector(toggleFrom)
        sendButton.action = #selector(send)
        sendButton.toolTip = "⌘Enter"
        attachButton.action = #selector(attach)
        closeButton.action = #selector(close)

        aliasField.placeholderAttributedString = NSAttributedString(string: "Choose your address", attributes: [
            .font: Theme.Font.field, .foregroundColor: Theme.Color.faint,
        ])
        aliasField.setAccessibilityLabel("From")
        toField.setAccessibilityLabel("To")
        subjectField.setAccessibilityLabel("Subject")
        for field in [aliasField, toField, subjectField] {
            field.delegate = self
            field.isBordered = false
            field.isBezeled = false
            field.drawsBackground = false
            field.focusRingType = .none
            field.font = Theme.Font.field
            field.textColor = Theme.Color.text
            field.lineBreakMode = .byTruncatingHead
            field.cell?.isScrollable = true
            field.cell?.wraps = false
        }
        for label in [toFixed, subjectFixed] {
            label.font = Theme.Font.field
            label.textColor = Theme.Color.text
        }
        senders.pick = { [weak self] i in
            self?.model.highlight(i)
            self?.model.chooseHighlighted()
        }
        senders.highlight = { [weak self] i in self?.model.highlight(i) }
        // Going on to another field ends the choosing.
        for field in [toField, subjectField] { field.onFocus = { [weak self] in self?.model.leftSender() } }
        // Tab from field to field (hidden ones are skipped); in the text,
        // Tab is a tab.
        aliasField.nextKeyView = toField
        toField.nextKeyView = subjectField
        subjectField.nextKeyView = textView

        textView.delegate = self
        textView.onFocus = { [weak self] in self?.model.leftSender() }
        textView.setAccessibilityLabel("Message")
        textScroll.documentView = textView
        textScroll.hasVerticalScroller = true
        textScroll.autohidesScrollers = true
        textScroll.borderType = .noBorder
        textScroll.drawsBackground = false

        // The menu last: it lies over the lines under From.
        for view in lines as [NSView] + [fromLabel, fromButton, arrivalNote, aliasField, toLabel, toField, toFixed, subjectLabel,
                     subjectField, subjectFixed, textScroll, sendButton, attachButton, closeButton, senders] as [NSView] {
            addSubview(view)
        }
        observer = ModelObserver { [weak self] in self?.update() }
    }

    required init?(coder: NSCoder) { fatalError("ComposerForm is built in code") }

    override var isFlipped: Bool { true }

    /// This form is the one on screen for the draft.
    private var isActive: Bool { mode == .sheet ? model.isWritingNew : model.isReplying }

    // MARK: From the model

    private func update() {
        let model = self.model
        let opened = model.opened
        let active = isActive
        let reply = model.isReply
        let picking = model.picking
        let options = active && picking ? model.senderOptions : []
        let files = model.files

        if opened != filledFor {
            filledFor = opened
            if toField.stringValue != model.to { toField.stringValue = model.to }
            if subjectField.stringValue != model.subject { subjectField.stringValue = model.subject }
            if textView.string != model.text { textView.string = model.text }
        }

        if aliasField.stringValue != model.alias { aliasField.stringValue = model.alias }
        aliasField.isHidden = !picking
        fromButton.isHidden = picking
        fromButton.show(model.fromTitle, account: model.fromAccountID, placeholder: model.from == nil)
        arrivalNote.isHidden = !model.fromIsArrival || picking
        senders.isHidden = !(active && picking)
        if active, picking {
            let others = model.fromChoices.count - options.count
            let note = !model.alias.isEmpty ? (options.isEmpty ? "No address of yours like that." : "")
                : others > 0 ? "Type to find your \(others) other addresses, or to make a new one"
                : model.domains.isEmpty ? "" : "Type to make a new one"
            senders.show(options, current: model.highlighted, note: note)
        }
        sendButton.isCurrent = model.canSend
        closeButton.isHidden = mode == .sheet
        toFixed.stringValue = model.fixedTo
        subjectFixed.stringValue = model.fixedSubject
        let typedTo = !reply
        toField.isHidden = !typedTo
        toFixed.isHidden = typedTo
        let showsSubject = mode == .sheet
        subjectLabel.isHidden = !showsSubject
        subjectField.isHidden = !showsSubject || reply
        subjectFixed.isHidden = !showsSubject || !reply

        if files != shownFiles {
            shownFiles = files
            fileChips.forEach { $0.removeFromSuperview() }
            fileChips = files.map { url in
                let chip = PanelButton(title: url.lastPathComponent, style: .file, target: nil, action: nil)
                addSubview(chip, positioned: .below, relativeTo: senders)
                return chip
            }
        }

        // Leaving: the focus must not stay in a field nobody sees, or the
        // list's keys would still count as typing.
        if !active, let window, let responder = window.firstResponder as? NSView, responder.isDescendant(of: self) {
            window.makeFirstResponder(nil)
        }
        applyFocus()

        let newShape = [picking ? Int(senders.height) : 0, Int(fromButton.size.width), files.count, reply ? 1 : 0,
                        files.map { $0.lastPathComponent.count }.reduce(0, +)]
        if newShape != shape {
            shape = newShape
            needsLayout = true
            heightChanged?()
        }
    }

    /// Moves the focus where the model asked, once, when this form is the
    /// one on screen (tried again when it reaches the window or is shown),
    /// and again whenever nobody has the keys while it is: the list moves a
    /// reply's row view to a new row when the row comes back (a send taken
    /// back), which takes the focus off its text, and the keys typed next
    /// would be lost.
    private func applyFocus() {
        guard let request = model.focusRequest, isActive, !choosingFile,
              let window, !isHiddenOrHasHiddenAncestor,
              request.serial != appliedFocus || window.firstResponder === window else { return }
        appliedFocus = request.serial
        let target: NSView = switch request.field {
        case .to: model.isReply ? textView : toField
        case .subject: model.isReply || mode == .row ? textView : subjectField
        case .text: textView
        case .alias: aliasField.isHidden ? textView : aliasField
        }
        if window.firstResponder !== target, !(target is NSTextField && Self.isEditing(target, in: window)) {
            window.makeFirstResponder(target)
        }
    }

    private static func isEditing(_ field: NSView, in window: NSWindow) -> Bool {
        guard let editor = window.firstResponder as? NSTextView, editor.isFieldEditor else { return false }
        return editor.delegate as? NSView === field
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        applyFocus()
    }

    override func viewDidUnhide() {
        super.viewDidUnhide()
        applyFocus()
    }

    // MARK: Layout

    /// The height the form needs at `width` (the row's; the sheet's text
    /// grows to fill whatever is left).
    func height(forWidth width: CGFloat) -> CGFloat {
        arrange(width: width, height: nil, place: false)
    }

    override func layout() {
        super.layout()
        _ = arrange(width: bounds.width, height: mode == .sheet ? bounds.height : nil)
        textView.minSize = NSSize(width: 0, height: textScroll.contentSize.height)
        textView.maxSize = NSSize(width: CGFloat.greatestFiniteMagnitude, height: .greatestFiniteMagnitude)
        textView.frame.size.width = textScroll.contentSize.width
    }

    /// Places every part (when `height` is given, or always for the row)
    /// and returns the height used. With `height`, the text takes what the
    /// rest leaves.
    @discardableResult
    private func arrange(width: CGFloat, height: CGFloat?, place: Bool = true) -> CGFloat {
        let left = Self.pad, right = max(left + 160, width - Self.pad), lineH = Self.lineHeight
        let fieldX = left + Self.labelWidth, fieldW = right - fieldX
        var frames: [(NSView, NSRect)] = []
        var y: CGFloat = 0

        // A line: its label, what it says, the hairline under it.
        func line(_ index: Int, _ label: NSTextField, _ parts: [(NSView, CGFloat, CGFloat, CGFloat)]) {
            frames.append((label, NSRect(x: left - 2, y: y + (lineH - 17) / 2, width: Self.labelWidth, height: 17)))
            for (view, x, w, h) in parts {
                frames.append((view, NSRect(x: x, y: (y + (lineH - h) / 2).rounded(), width: max(0, w), height: h)))
            }
            y += lineH
            frames.append((lines[index], NSRect(x: left, y: y - 1, width: right - left, height: 1)))
        }

        let closeW = closeButton.isHidden ? 0 : IconButton.size.width
        let fromW = min(fieldW - closeW, fromButton.size.width)
        let noteX = fieldX + fromW + Theme.Space.xs
        line(0, fromLabel, [
            (fromButton, fieldX, fromW, fromButton.size.height), (aliasField, fieldX - 2, fieldW - closeW, 18),
            (arrivalNote, noteX, right - closeW - noteX, 15), (closeButton, right - closeW + 6, closeW, IconButton.size.height),
        ])
        // Over the lines below, a little wider than the field.
        let menuRect = NSRect(x: fieldX - 12, y: y - 3, width: right - fieldX + 12, height: senders.height)
        frames.append((senders, menuRect))
        line(1, toLabel, [(model.isReply ? toFixed : toField, fieldX - 2, fieldW, 18)])
        if mode == .sheet {
            line(2, subjectLabel, [(model.isReply ? subjectFixed : subjectField, fieldX - 2, fieldW, 18)])
        } else {
            lines[2].isHidden = true
        }

        // What comes under the text, measured first so the page's text can
        // take the rest.
        var chipRows: [[(PanelButton, CGFloat)]] = []
        var x = left
        for chip in fileChips {
            let w = min(right - left, chip.size.width)
            if chipRows.isEmpty || (x > left && x + w > right) {
                chipRows.append([])
                x = left
            }
            chipRows[chipRows.count - 1].append((chip, w))
            x += w + 6
        }
        let chipsHeight = CGFloat(chipRows.count) * (Theme.Size.control + 6)
        let below = Theme.Space.l + chipsHeight + Self.footer + Self.pad

        let textH: CGFloat = if let height { max(Self.minTextHeight, height - y - below) } else { Self.rowTextHeight }
        frames.append((textScroll, NSRect(x: left - 5, y: y, width: right - left + 10, height: textH)))
        y += textH + Theme.Space.l

        for row in chipRows {
            var cx = left
            for (chip, w) in row {
                frames.append((chip, NSRect(x: cx, y: y, width: w, height: Theme.Size.control)))
                cx += w + 6
            }
            y += Theme.Size.control + 6
        }

        let sendW = sendButton.size.width
        frames.append((sendButton, NSRect(x: left, y: y, width: sendW, height: Self.footer)))
        frames.append((attachButton, NSRect(x: left + sendW + Theme.Space.s, y: y + 3, width: IconButton.size.width, height: IconButton.size.height)))
        y += Self.footer + Self.pad

        if place {
            for (view, frame) in frames where view.frame != frame { view.frame = frame }
        }
        // In place, the row holds the addresses while they are open.
        return senders.isHidden ? y : max(y, menuRect.maxY + Self.pad)
    }

    // MARK: Typing

    func controlTextDidChange(_ obj: Notification) {
        guard let field = obj.object as? NSTextField else { return }
        switch field {
        case toField:
            model.setTo(field.stringValue)
            sendButton.isCurrent = model.canSend
        case subjectField: model.setSubject(field.stringValue)
        case aliasField: model.setAlias(field.stringValue)
        default: break
        }
    }

    /// In From, ↑ and ↓ move over the addresses, Enter takes one, and so does
    /// Tab once something is typed. Enter in To and Subject goes on to the
    /// next line (⌘Enter sends); Shift-Tab in To goes back to From.
    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        switch selector {
        case #selector(NSResponder.moveDown(_:)) where control === aliasField: model.moveHighlight(by: 1)
        case #selector(NSResponder.moveUp(_:)) where control === aliasField: model.moveHighlight(by: -1)
        case #selector(NSResponder.insertTab(_:)) where control === aliasField && !model.alias.isEmpty: model.chooseHighlighted()
        case #selector(NSResponder.insertBacktab(_:)) where control === toField: model.togglePicker()
        case #selector(NSResponder.insertNewline(_:)):
            if control === aliasField {
                model.chooseHighlighted()
            } else {
                window?.makeFirstResponder(control === toField && !subjectField.isHidden ? subjectField : self.textView)
            }
        default: return false
        }
        return true
    }

    func textDidChange(_ notification: Notification) {
        model.setText(textView.string)
    }

    // MARK: Buttons

    @objc private func toggleFrom() { model.togglePicker() }

    @objc private func send() { router.handle(.send) }

    @objc private func close() { router.closePage() }

    /// "Attach a file": the open panel as a sheet on the panel. The sheet
    /// takes the key; the panel stays up for it (`KeyLoss`) and is key
    /// again when it ends. A file panel is typed into, so the app is made
    /// active for it (`TypingActivation`).
    @objc private func attach() {
        guard let window, !choosingFile else { return }
        let open = NSOpenPanel()
        open.allowsMultipleSelection = true
        open.canChooseFiles = true
        open.canChooseDirectories = false
        open.resolvesAliases = true
        open.prompt = "Attach"
        choosingFile = true
        (window as? DoormatPanel)?.typing?.startUsingField()
        open.beginSheetModal(for: window) { [weak self] response in
            if window.isVisible { window.makeKey() }
            guard let self else { return }
            self.choosingFile = false
            if response == .OK { self.model.attach(open.urls) }
            self.applyFocus()
            if window.firstResponder === window { window.makeFirstResponder(self.textView) }
        }
    }

    // MARK: Parts

    private static func caption(_ text: String) -> NSTextField {
        let label = NSTextField(labelWithString: text)
        label.font = Theme.Font.fieldLabel
        label.textColor = Theme.Color.secondary
        return label
    }

    private static func note(_ text: String) -> NSTextField {
        let label = NSTextField(labelWithString: text)
        label.font = Theme.Font.meta
        label.textColor = Theme.Color.secondary
        label.lineBreakMode = .byTruncatingTail
        return label
    }
}

// MARK: - Fields

/// A composer field. Typing in it with every input method is
/// `TypingActivation`'s (the owner's first key press or click activates the
/// app; taking the focus does not).
final class ComposeTextField: NSTextField {
    /// It took the keys.
    var onFocus: () -> Void = {}

    override func becomeFirstResponder() -> Bool {
        let took = super.becomeFirstResponder()
        // The field's editor would paint the window's colour over a card.
        (currentEditor() as? NSTextView)?.drawsBackground = false
        if took { onFocus() }
        return took
    }
}

/// The plain text of a draft: no rich text, no smart quotes or dashes, a
/// placeholder while empty.
final class ComposeTextView: NSTextView {
    /// It took the keys.
    var onFocus: () -> Void = {}

    override func becomeFirstResponder() -> Bool {
        let took = super.becomeFirstResponder()
        if took { onFocus() }
        return took
    }

    /// The text system it was made with, kept alive here (TextKit 1: the
    /// text storage owns the layout manager, which owns the container).
    private var storage: NSTextStorage?

    /// A text view on TextKit 1. A draft is short plain text in a scroll
    /// view, which TextKit 1 lays out for a fraction of TextKit 2's cost:
    /// with TextKit 2 the empty text view alone cost 0.7 ms of layout each
    /// time a reply opened (its content height estimated again); the
    /// letter, which can be tall and is drawn whole, stays on TextKit 2.
    static func make(frame: NSRect) -> ComposeTextView {
        let storage = NSTextStorage()
        let layout = NSLayoutManager()
        storage.addLayoutManager(layout)
        let container = NSTextContainer(size: NSSize(width: frame.width, height: .greatestFiniteMagnitude))
        layout.addTextContainer(container)
        let view = ComposeTextView(frame: frame, textContainer: container)
        view.storage = storage
        return view
    }

    override init(frame: NSRect) {
        super.init(frame: frame)
        configure()
    }

    override init(frame: NSRect, textContainer: NSTextContainer?) {
        super.init(frame: frame, textContainer: textContainer)
        configure()
    }

    required init?(coder: NSCoder) { fatalError("ComposeTextView is built in code") }

    private func configure() {
        isRichText = false
        importsGraphics = false
        allowsUndo = true
        isEditable = true
        isSelectable = true
        drawsBackground = false
        let paragraph = NSMutableParagraphStyle()
        paragraph.lineSpacing = 4
        defaultParagraphStyle = paragraph
        font = Theme.Font.letter
        textColor = Theme.Color.body
        typingAttributes = [.font: Theme.Font.letter, .foregroundColor: Theme.Color.body, .paragraphStyle: paragraph]
        textContainerInset = NSSize(width: 0, height: Theme.Space.xl)
        isVerticallyResizable = true
        isHorizontallyResizable = false
        autoresizingMask = [.width]
        textContainer?.widthTracksTextView = true
        isAutomaticQuoteSubstitutionEnabled = false
        isAutomaticDashSubstitutionEnabled = false
        isAutomaticTextReplacementEnabled = false
        isAutomaticLinkDetectionEnabled = false
        isAutomaticDataDetectionEnabled = false
        let placeholder = NSAttributedString(string: "Write your email", attributes: [
            .foregroundColor: Theme.Color.faint, .font: Theme.Font.letter,
        ])
        // NSTextView draws this while empty; the property is not public, so
        // only where it is there.
        if responds(to: NSSelectorFromString("setPlaceholderAttributedString:")) {
            setValue(placeholder, forKey: "placeholderAttributedString")
        }
    }
}
