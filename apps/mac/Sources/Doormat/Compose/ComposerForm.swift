import AppKit
import DoormatKit

/// The composer, as the prototype's `composer()` lays it out: From with its
/// picker, To (typed for new mail, fixed for a reply), Subject (new mail;
/// fixed for a reply on the sheet), the plain text, the files, and Send,
/// Attach a file, Cancel. `WriteView` shows it on the whole panel and
/// `ReplyComposerView` as a row under the letter replied to.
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
    private let fromButton = PanelButton(title: "", style: .filled, target: nil, action: nil)
    private let arrivalNote = ComposerForm.note("the address it was sent to")
    private var choiceButtons: [PanelButton] = []
    private let aliasField = ComposeTextField()
    private let domainLabel = ComposerForm.note("")
    private let domainPopup = NSPopUpButton(frame: .zero, pullsDown: false)
    private let useButton = PanelButton(title: "Use", style: .filled, target: nil, action: nil)
    private let toLabel = ComposerForm.caption("To")
    private let toField = ComposeTextField()
    private let toFixed = ComposerForm.note("")
    private let subjectLabel = ComposerForm.caption("Subject")
    private let subjectField = ComposeTextField()
    private let subjectFixed = ComposerForm.note("")
    private let textScroll = NSScrollView()
    /// The text's well, drawn under its scroll view.
    private let textWell = WellView()
    private let textView = ComposeTextView.make(frame: NSRect(x: 0, y: 0, width: 400, height: 110))
    private var fileChips: [PanelButton] = []
    private let sendButton = PanelButton(title: "Send", key: "⌘Enter", style: .filledProminent, target: nil, action: nil)
    private let attachButton = PanelButton(title: "Attach a file", style: .filled, target: nil, action: nil)
    private let cancelButton = PanelButton(title: "Cancel", key: "Esc", style: .filled, target: nil, action: nil)

    private var observer: ModelObserver?
    private var filledFor = -1
    private var appliedFocus = 0
    private var shownChoices: [String] = []
    private var shownDomains: [String] = []
    private var shownFiles: [URL] = []
    /// What the height depends on, to tell the table only when it changes.
    private var shape: [Int] = []
    private var choosingFile = false
    private var shownFrom: (String, Bool)?
    /// Natural widths of the buttons and labels, measured once per title:
    /// measuring a button's title was most of a layout pass, and the form is
    /// measured (the row's height) and laid out on every opened reply.
    private var widths: [ObjectIdentifier: CGFloat] = [:]
    private var fromWidths: [String: CGFloat] = [:]

    private static let pad = Theme.cardPad, labelWidth: CGFloat = 62, rowHeight = Theme.Size.control, gap = Theme.Space.m
    private static let rowTextHeight: CGFloat = 104, minTextHeight: CGFloat = 96, buttonsHeight = Theme.Size.control

    init(router: PanelModel, mode: Mode) {
        self.router = router
        self.mode = mode
        super.init(frame: .zero)
        for button in [fromButton, useButton, sendButton, attachButton, cancelButton] { button.target = self }
        fromButton.action = #selector(toggleFrom)
        useButton.action = #selector(useAlias)
        sendButton.action = #selector(send)
        attachButton.action = #selector(attach)
        cancelButton.action = #selector(cancel)
        domainPopup.controlSize = .small
        domainPopup.font = Theme.Font.chip
        domainLabel.font = Theme.Font.chip

        aliasField.placeholderString = "any-name"
        aliasField.setAccessibilityLabel("New address on your domain")
        aliasField.font = Theme.Font.field
        toField.setAccessibilityLabel("To")
        subjectField.setAccessibilityLabel("Subject")
        for field in [aliasField, toField, subjectField] {
            field.delegate = self
            field.bezelStyle = .roundedBezel
            field.font = Theme.Font.field
            field.focusRingType = .exterior
            field.lineBreakMode = .byTruncatingHead
            field.cell?.isScrollable = true
            field.cell?.wraps = false
        }
        for label in [toFixed, subjectFixed] {
            label.font = Theme.Font.field
            label.textColor = Theme.Color.text
        }
        // Tab from field to field (hidden ones are skipped); in the text,
        // Tab is a tab.
        aliasField.nextKeyView = toField
        toField.nextKeyView = subjectField
        subjectField.nextKeyView = textView

        textView.delegate = self
        textView.onFocus = { [weak self] on in self?.textWell.isFocused = on }
        textView.setAccessibilityLabel("Message")
        textScroll.documentView = textView
        textScroll.hasVerticalScroller = true
        textScroll.autohidesScrollers = true
        textScroll.borderType = .noBorder
        textScroll.drawsBackground = false

        for view in [textWell, fromLabel, fromButton, arrivalNote, aliasField, domainLabel, domainPopup, useButton, toLabel, toField,
                     toFixed, subjectLabel, subjectField, subjectFixed, textScroll, sendButton, attachButton,
                     cancelButton] as [NSView] {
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
        let choices = model.fromChoices
        let domains = model.domains
        let files = model.files

        if opened != filledFor {
            filledFor = opened
            if toField.stringValue != model.to { toField.stringValue = model.to }
            if subjectField.stringValue != model.subject { subjectField.stringValue = model.subject }
            if aliasField.stringValue != model.alias { aliasField.stringValue = model.alias }
            if textView.string != model.text { textView.string = model.text }
        }

        let from = (model.fromTitle, model.needsFrom)
        if shownFrom.map({ $0 != from }) ?? true {
            shownFrom = from
            fromButton.style = from.1 ? .warning : .filled
            fromButton.set(title: from.0)
            // The From title goes from the provisional one to the address
            // and back on every reply: its widths are kept by title.
            widths[ObjectIdentifier(fromButton)] = fromWidths["\(from.0)\u{1}\(from.1)"]
            needsLayout = true
        }
        arrivalNote.isHidden = !model.fromIsArrival
        toFixed.stringValue = model.fixedTo
        subjectFixed.stringValue = model.fixedSubject
        let typedTo = !reply
        toField.isHidden = !typedTo
        toFixed.isHidden = typedTo
        let showsSubject = mode == .sheet
        subjectLabel.isHidden = !showsSubject
        subjectField.isHidden = !showsSubject || reply
        subjectFixed.isHidden = !showsSubject || !reply

        // The picker's address buttons exist only once the picker is open on
        // the form on screen, and are kept and retitled after: a store with
        // several accounts has dozens of addresses, and making a button for
        // each on every opened draft, in both forms, cost 10-20 ms per w or R.
        if active, picking, choices != shownChoices {
            shownChoices = choices
            while choiceButtons.count < choices.count {
                let b = PanelButton(title: "", style: .chip, target: self, action: #selector(choose(_:)))
                addSubview(b)
                choiceButtons.append(b)
            }
            if choiceButtons.count > choices.count {
                choiceButtons[choices.count...].forEach {
                    forgetWidth($0)
                    $0.removeFromSuperview()
                }
                choiceButtons.removeLast(choiceButtons.count - choices.count)
            }
            for (b, address) in zip(choiceButtons, choices) where b.title != address {
                b.set(title: address)
                forgetWidth(b)
            }
        }
        if domains != shownDomains {
            shownDomains = domains
            domainPopup.removeAllItems()
            domainPopup.addItems(withTitles: domains.map { "@\($0)" })
            domainLabel.stringValue = domains.first.map { "@\($0)" } ?? ""
            forgetWidth(domainPopup)
            forgetWidth(domainLabel)
        }
        for b in choiceButtons where b.isHidden == picking { b.isHidden = !picking }
        aliasField.isHidden = !picking || domains.isEmpty
        useButton.isHidden = aliasField.isHidden
        domainLabel.isHidden = aliasField.isHidden || domains.count > 1
        domainPopup.isHidden = aliasField.isHidden || domains.count <= 1

        if files != shownFiles {
            shownFiles = files
            fileChips.forEach {
                forgetWidth($0)
                $0.removeFromSuperview()
            }
            fileChips = files.map { url in
                let chip = PanelButton(title: url.lastPathComponent, style: .chip, target: nil, action: nil)
                addSubview(chip)
                return chip
            }
        }

        // Leaving: the focus must not stay in a field nobody sees, or the
        // list's keys would still count as typing.
        if !active, let window, let responder = window.firstResponder as? NSView, responder.isDescendant(of: self) {
            window.makeFirstResponder(nil)
        }
        applyFocus()

        let newShape = [picking ? 1 : 0, choices.count, domains.isEmpty ? 0 : 1, files.count, reply ? 1 : 0,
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

    private func naturalWidth(_ view: NSView) -> CGFloat {
        let id = ObjectIdentifier(view)
        if let w = widths[id] { return w }
        let w = view.intrinsicContentSize.width
        widths[id] = w
        if view === fromButton, let from = shownFrom { fromWidths["\(from.0)\u{1}\(from.1)"] = w }
        return w
    }

    /// `view`'s title changed (or it is going away).
    private func forgetWidth(_ view: NSView) {
        widths[ObjectIdentifier(view)] = nil
    }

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
        let pad = Self.pad, rowH = Self.rowHeight, gap = Self.gap
        let left = pad, fieldX = pad + Self.labelWidth, right = max(fieldX + 60, width - pad)
        let fieldW = right - fieldX
        var frames: [(NSView, NSRect)] = []
        var y = pad

        // From
        frames.append((fromLabel, NSRect(x: left, y: y + 4, width: Self.labelWidth - 6, height: 14)))
        let fromW = min(fieldW, naturalWidth(fromButton))
        frames.append((fromButton, NSRect(x: fieldX, y: y, width: fromW, height: rowH)))
        if !arrivalNote.isHidden {
            let x = fieldX + fromW + Theme.Space.l - 2
            frames.append((arrivalNote, NSRect(x: x, y: y + 4, width: max(0, right - x), height: 14)))
        }
        y += rowH + gap

        // The picker: the addresses, then any name at a domain.
        if model.picking {
            var x = fieldX
            var any = false
            for b in choiceButtons {
                let w = min(fieldW, naturalWidth(b))
                if x > fieldX, x + w > right {
                    x = fieldX
                    y += rowH + 6
                }
                frames.append((b, NSRect(x: x, y: y, width: w, height: rowH)))
                x += w + 6
                any = true
            }
            if any { y += rowH + 6 }
            if !aliasField.isHidden {
                let domain: NSView = domainPopup.isHidden ? domainLabel : domainPopup
                let domainW = domainPopup.isHidden
                    ? naturalWidth(domainLabel) + 4 : naturalWidth(domainPopup)
                let useW = naturalWidth(useButton)
                let aliasW = max(60, min(160, fieldW - domainW - useW - 12))
                frames.append((aliasField, NSRect(x: fieldX, y: y, width: aliasW, height: rowH)))
                let dy: CGFloat = domainPopup.isHidden ? 4 : 0
                frames.append((domain, NSRect(x: fieldX + aliasW + 4, y: y + dy, width: domainW,
                                              height: domainPopup.isHidden ? 14 : rowH)))
                frames.append((useButton, NSRect(x: fieldX + aliasW + 4 + domainW + 6, y: y, width: useW, height: rowH)))
                y += rowH
            } else if any {
                y -= 6
            }
            y += gap
        }

        // To
        frames.append((toLabel, NSRect(x: left, y: y + 4, width: Self.labelWidth - 6, height: 14)))
        if model.isReply {
            frames.append((toFixed, NSRect(x: fieldX, y: y + 3, width: fieldW, height: 16)))
        } else {
            frames.append((toField, NSRect(x: fieldX, y: y, width: fieldW, height: rowH)))
        }
        y += rowH + gap

        // Subject (the sheet only: in place, the letter above says it)
        if mode == .sheet {
            frames.append((subjectLabel, NSRect(x: left, y: y + 4, width: Self.labelWidth - 6, height: 14)))
            if model.isReply {
                frames.append((subjectFixed, NSRect(x: fieldX, y: y + 3, width: fieldW, height: 16)))
            } else {
                frames.append((subjectField, NSRect(x: fieldX, y: y, width: fieldW, height: rowH)))
            }
            y += rowH + gap
        }

        // What comes under the text, measured first so the sheet's text can
        // take the rest.
        var chipRows: [[(PanelButton, CGFloat)]] = []
        var x = left
        for chip in fileChips {
            let w = min(right - left, naturalWidth(chip))
            if chipRows.isEmpty || (x > left && x + w > right) {
                chipRows.append([])
                x = left
            }
            chipRows[chipRows.count - 1].append((chip, w))
            x += w + 6
        }
        let chipsHeight = chipRows.isEmpty ? 0 : CGFloat(chipRows.count) * 20 + CGFloat(chipRows.count - 1) * 6 + gap
        let below = gap + chipsHeight + Self.buttonsHeight + pad

        let textH: CGFloat = if let height { max(Self.minTextHeight, height - y - below) } else { Self.rowTextHeight }
        frames.append((textWell, NSRect(x: left, y: y, width: right - left, height: textH)))
        frames.append((textScroll, NSRect(x: left + 1, y: y + 1, width: right - left - 2, height: textH - 2)))
        y += textH + gap

        for row in chipRows {
            var cx = left
            for (chip, w) in row {
                frames.append((chip, NSRect(x: cx, y: y, width: w, height: Theme.Size.control - 2)))
                cx += w + 6
            }
            y += 26
        }
        if !chipRows.isEmpty { y += gap - 6 }

        var bx = left
        for b in [sendButton, attachButton, cancelButton] {
            let w = naturalWidth(b)
            frames.append((b, NSRect(x: bx, y: y, width: w, height: Self.buttonsHeight)))
            bx += w + Theme.Space.xs
        }
        y += Self.buttonsHeight + pad

        if place {
            for (view, frame) in frames where view.frame != frame { view.frame = frame }
        }
        return y
    }

    // MARK: Typing

    func controlTextDidChange(_ obj: Notification) {
        guard let field = obj.object as? NSTextField else { return }
        switch field {
        case toField: model.setTo(field.stringValue)
        case subjectField: model.setSubject(field.stringValue)
        case aliasField: model.setAlias(field.stringValue)
        default: break
        }
    }

    /// Enter in the name field is Use; Enter in To and Subject does
    /// nothing (the prototype's form has no submit; ⌘Enter sends).
    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        guard selector == #selector(NSResponder.insertNewline(_:)) else { return false }
        if control === aliasField { useAlias() }
        return true
    }

    func textDidChange(_ notification: Notification) {
        model.setText(textView.string)
    }

    // MARK: Buttons

    @objc private func toggleFrom() { model.togglePicker() }

    @objc private func choose(_ sender: NSButton) { model.choose(sender.title) }

    @objc private func useAlias() {
        model.setAlias(aliasField.stringValue)
        let domains = model.domains
        guard !domains.isEmpty else { return }
        let index = domains.count > 1 ? max(0, domainPopup.indexOfSelectedItem) : 0
        model.useAlias(domain: domains[min(index, domains.count - 1)])
    }

    @objc private func send() { router.handle(.send) }

    @objc private func cancel() { router.handle(.escape) }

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
        label.font = Theme.Font.metaMedium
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
final class ComposeTextField: NSTextField {}

/// The composer's text well: a fill under the text with a hairline edge,
/// blue while it has the keys.
final class WellView: NSView {
    var isFocused = false { didSet { if oldValue != isFocused { needsDisplay = true } } }

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
    }

    required init?(coder: NSCoder) { fatalError("WellView is built in code") }

    override var wantsUpdateLayer: Bool { true }

    override func updateLayer() {
        effectiveAppearance.performAsCurrentDrawingAppearance {
            layer?.backgroundColor = Theme.Color.well.cgColor
            layer?.borderColor = (isFocused ? Theme.Color.link : Theme.Color.separator).cgColor
        }
        layer?.borderWidth = 1
        layer?.cornerRadius = Theme.Radius.control
    }
}

/// The plain text of a draft: no rich text, no smart quotes or dashes, a
/// placeholder while empty.
final class ComposeTextView: NSTextView {
    /// It took the keys, or gave them up.
    var onFocus: ((Bool) -> Void)?

    override func becomeFirstResponder() -> Bool {
        let took = super.becomeFirstResponder()
        if took { onFocus?(true) }
        return took
    }

    override func resignFirstResponder() -> Bool {
        let gave = super.resignFirstResponder()
        if gave { onFocus?(false) }
        return gave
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
        font = Theme.Font.body
        textColor = Theme.Color.text
        textContainerInset = NSSize(width: Theme.Space.s, height: Theme.Space.s)
        isVerticallyResizable = true
        isHorizontallyResizable = false
        autoresizingMask = [.width]
        textContainer?.widthTracksTextView = true
        isAutomaticQuoteSubstitutionEnabled = false
        isAutomaticDashSubstitutionEnabled = false
        isAutomaticTextReplacementEnabled = false
        isAutomaticLinkDetectionEnabled = false
        isAutomaticDataDetectionEnabled = false
        let placeholder = NSAttributedString(string: "Plain text", attributes: [
            .foregroundColor: Theme.Color.faint, .font: Theme.Font.body,
        ])
        // NSTextView draws this while empty; the property is not public, so
        // only where it is there.
        if responds(to: NSSelectorFromString("setPlaceholderAttributedString:")) {
            setValue(placeholder, forKey: "placeholderAttributedString")
        }
    }
}
