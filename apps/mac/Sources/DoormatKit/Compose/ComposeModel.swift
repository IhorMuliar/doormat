import Foundation
import Observation
import Synchronization

/// Writing: a reply in place under its letter, or a new email on its own
/// sheet; the From picker, files, sending through the delayed outbox and
/// taking it back. (Owned by the compose package; see
/// `docs/contract-prototype-rest.md`, S3, and the prototype's `composer`,
/// `send`, `cancelCompose` and `undo`.)
///
/// Nothing written is ever lost: a draft closed with Esc, a send taken back
/// within its delay, a send the core refused and one that failed later
/// (even one whose failure the core reported before the send's own answer
/// came back) all bring the draft back as it was; a reply whose draft the
/// core could not make stays open with what was typed meanwhile. Hiding the
/// panel, a sync or a banner click never close a draft: a reply whose
/// letter leaves the screen moves to the write sheet. A draft that comes
/// back while another is open waits and opens when that one is done.
///
/// A reply is written in place while its letter is on screen (the list's
/// open row, the letter a notification opened, a letter the board or
/// search opened); when the letter leaves the screen (a sync moved it, the
/// panel hid on a notification's letter) the reply moves to the sheet new
/// mail uses, with its To and subject still fixed.
@MainActor
@Observable
public final class ComposeModel: PanelPart {
    /// How long a send waits in the outbox, so it can be taken back.
    public nonisolated static let sendDelay: TimeInterval = 10
    /// The most a draft's files may add up to (the core's `MAX_ATTACHMENTS`).
    public nonisolated static let fileLimit: Int64 = 25 * 1024 * 1024

    /// The composer's text fields.
    public enum Field: Equatable, Sendable { case to, subject, text, alias }

    /// The composer asks for the focus to go to a field; each request has
    /// its own serial, so the same field can be asked for twice.
    public struct FocusRequest: Equatable, Sendable {
        public let field: Field
        public let serial: Int
    }

    @ObservationIgnored public let core: any MailCore
    @ObservationIgnored public let worker: any CoreWorker
    @ObservationIgnored public let list: CatchUpModel
    @ObservationIgnored public weak var panel: PanelModel?

    // MARK: State the composer draws

    /// The reply's draft is being read from the core (From is not known yet).
    public private(set) var loading = false
    /// The From picker is open.
    public private(set) var picking = false
    /// The address the replied message was sent to, when the owner sends
    /// from it (the reply's first From choice).
    public private(set) var arrival: String?
    /// The owner's addresses and domains, read when a draft opens.
    public private(set) var choices: SenderChoices?
    /// Where the focus should go now.
    public private(set) var focusRequest: FocusRequest?
    /// Bumped each time a draft opens or comes back: the composer fills its
    /// fields from `to`, `subject`, `text` and `alias` then. Typing does not
    /// bump it, so the fields stay the source of what is typed.
    public private(set) var opened = 0

    /// What is typed. Not observed: they change with every key and only the
    /// field that shows each one needs them, and it has them already.
    @ObservationIgnored public private(set) var to = ""
    @ObservationIgnored public private(set) var subject = ""
    @ObservationIgnored public private(set) var text = ""
    @ObservationIgnored public private(set) var alias = ""

    /// What was chosen and attached; the typed parts are read at sending.
    private var base: Draft?

    /// A draft as it stood, to bring back.
    struct Kept {
        var base: Draft
        var to: String
        var subject: String
        var text: String
        var alias: String
        var arrival: String?
        var picking: Bool
    }

    /// A send in the outbox: its take-back entry and the draft it was.
    private struct Queued {
        let entry: TakeBack.Entry
        let kept: Kept
    }

    /// Drafts that came back while another was open, oldest first.
    @ObservationIgnored private var waiting: [Kept] = []
    /// Sends this part queued and has not heard the end of, by outbox id.
    @ObservationIgnored private var queued: [Int64: Queued] = [:]
    @ObservationIgnored private var serial = 0

    public init(core: any MailCore, worker: any CoreWorker, list: CatchUpModel) {
        self.core = core
        self.worker = worker
        self.list = list
        list.feed.onOutgoing { [weak self] id, state in self?.outgoing(id, state) }
    }

    // MARK: Derived

    /// The draft as it would be sent now, if one is open.
    public var draft: Draft? {
        guard var d = base else { return nil }
        d.text = text
        if d.replyTo == nil {
            d.to = Self.addresses(to)
            d.subject = subject
        }
        return d
    }

    /// A new email is being written, or a reply whose letter is not on
    /// screen: the panel shows the write sheet.
    public var isWritingNew: Bool { base != nil && replyingTo == nil }
    /// A reply is being written under its letter: only Esc and ⌘Enter act.
    public var isReplying: Bool { replyingTo != nil }

    /// The message a reply is being written to, while its letter is on
    /// screen with the composer under it.
    public var replyingTo: Int64? {
        guard let id = base?.replyTo else { return nil }
        if let single = list.single { return single.id == id ? id : nil }
        if let part = panel?.partLetter { return part.row.id == id ? id : nil }
        guard list.openID == id, panel?.search.isActive != true, panel?.boardForced != true else { return nil }
        return id
    }

    /// The draft is a reply (its To and subject are fixed).
    public var isReply: Bool { base?.replyTo != nil }
    /// The chosen sender, if any.
    public var from: String? { base?.from }
    /// From still has to be chosen: drawn in the warning style.
    public var needsFrom: Bool { base != nil && base?.from == nil && !loading }
    /// What the From button says.
    public var fromTitle: String { loading ? "…" : base?.from ?? "Choose who this is from" }
    /// "the address it was sent to" shows beside From.
    public var fromIsArrival: Bool { base?.replyTo != nil && arrival != nil && base?.from == arrival }
    /// The reply's fixed recipients.
    public var fixedTo: String { base?.to.joined(separator: ", ") ?? "" }
    /// The reply's fixed subject.
    public var fixedSubject: String { base?.subject ?? "" }
    /// The attached files.
    public var files: [URL] { base?.files ?? [] }

    /// The picker's addresses: the reply's arrival address first, then
    /// every address the owner sends from, none twice.
    public var fromChoices: [String] {
        var out: [String] = []
        let add = { (a: String) in
            if !out.contains(where: { $0.caseInsensitiveCompare(a) == .orderedSame }) { out.append(a) }
        }
        if isReply, let arrival { add(arrival) }
        for a in choices?.addresses ?? [] { add(a.address) }
        return out
    }

    /// The domains any name can be sent from.
    public var domains: [String] { choices?.domains ?? [] }

    // MARK: Opening

    /// `w` or the Write button.
    public func writeNew() {
        guard base == nil else {
            requestFocus(naturalFocus)
            return
        }
        present(Kept(base: .new, to: "", subject: "", text: "", alias: "", arrival: nil, picking: true))
        requestFocus(.to)
    }

    /// R on a letter (the list's selection, an opened letter, the letter a
    /// notification opened). False when it cannot be replied to.
    public func reply(to row: MailRow) -> Bool {
        guard base == nil, row.place != .junk, row.place != .trash else { return false }
        // Shown at once, so the keys stop acting on the list at once; From,
        // To and the subject follow from the core.
        let subject = row.subject.lowercased().hasPrefix("re:") ? row.subject : "Re: \(row.subject)"
        let provisional = Draft(replyTo: row.id, from: nil, fromIsArrival: false, to: [row.senderEmail],
                                subject: subject, text: "", files: [])
        open(Kept(base: provisional, to: "", subject: subject, text: "", alias: "", arrival: nil, picking: false))
        if list.single?.id != row.id, panel?.partLetter?.row.id != row.id { list.show(row.id) }
        loading = true
        requestFocus(.text)
        let core = self.core
        let asked = serial
        worker.submit({ Result { try core.replyDraft(id: row.id) } }) { [weak self] result in
            guard let self, self.serial == asked, self.base?.replyTo == row.id else { return }
            self.loading = false
            switch result {
            case .success(let made):
                guard var b = self.base else { return }
                b.from = made.from
                b.fromIsArrival = made.fromIsArrival
                b.to = made.to
                b.subject = made.subject
                self.base = b
                self.subject = made.subject
                self.arrival = made.fromIsArrival ? made.from : nil
                if made.from == nil {
                    self.picking = true
                    self.requestFocus(self.domains.isEmpty ? .text : .alias)
                }
            case .failure(let error):
                self.say("Not done: \(CatchUpModel.describe(error))")
                if self.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    self.shut()
                    self.openWaiting()
                } else {
                    // Typed while the draft was being read: kept, From to
                    // be chosen.
                    self.picking = true
                    self.requestFocus(self.domains.isEmpty ? .text : .alias)
                }
            }
        }
        return true
    }

    // MARK: Typing and choosing

    public func setTo(_ value: String) { to = value }
    public func setSubject(_ value: String) { subject = value }
    public func setText(_ value: String) { text = value }
    public func setAlias(_ value: String) { alias = value }

    /// The From button: the picker opens (focus on the name) or closes.
    public func togglePicker() {
        guard base != nil else { return }
        picking.toggle()
        requestFocus(picking && !domains.isEmpty ? .alias : .text)
    }

    /// One of the picker's addresses.
    public func choose(_ address: String) {
        guard var b = base else { return }
        b.from = address
        b.fromIsArrival = isReply && address == arrival
        base = b
        picking = false
        requestFocus(afterFrom)
    }

    /// "Use" (or Enter in the name field): any name at one of the owner's
    /// domains. Anything after an `@` in the name is dropped.
    public func useAlias(domain: String) {
        guard var b = base else { return }
        let name = alias.split(separator: "@", maxSplits: 1, omittingEmptySubsequences: false).first
            .map { String($0).trimmingCharacters(in: .whitespacesAndNewlines) } ?? ""
        guard !name.isEmpty else {
            say("Type the name before the @.")
            requestFocus(.alias)
            return
        }
        b.from = "\(name)@\(domain)"
        b.fromIsArrival = isReply && b.from == arrival
        base = b
        picking = false
        requestFocus(afterFrom)
    }

    /// "Attach a file": the files chosen join the draft, unless they would
    /// take it over 25 MB.
    public func attach(_ urls: [URL]) {
        guard var b = base else { return }
        let new = urls.filter { url in !b.files.contains(url) }
        guard !new.isEmpty else { return }
        let total = (b.files + new).reduce(Int64(0)) { $0 + Self.size(of: $1) }
        guard total <= Self.fileLimit else {
            say("Files over 25 MB cannot be sent.")
            return
        }
        b.files += new
        base = b
        requestFocus(.text)
    }

    // MARK: PanelPart

    public func handle(_ command: PanelCommand) -> Bool {
        switch command {
        case .escape: return cancel()
        case .send: return send()
        default: return false
        }
    }

    public var actions: ActionSet { .none }

    public var caption: PanelCaption? {
        guard isWritingNew else { return nil }
        return PanelCaption(isReply ? "Reply" : "New email", escape: "cancel")
    }

    public var openLetter: OpenLetter? { nil }

    // MARK: Sending

    /// ⌘Enter.
    private func send() -> Bool {
        guard let base else { return false }
        guard !loading else { return true }
        guard let from = base.from else {
            picking = true
            requestFocus(domains.isEmpty ? .text : .alias)
            say("Choose who this is from first.")
            return true
        }
        let isNew = base.replyTo == nil
        let recipients = isNew ? Self.addresses(to) : base.to
        if isNew, recipients.isEmpty || !recipients.allSatisfy(Self.looksLikeAddress) {
            requestFocus(.to)
            say("Add who it is to.")
            return true
        }
        var out = base
        out.to = recipients
        out.subject = isNew ? subject : base.subject
        out.text = text
        let kept = keep()

        // The letter replied to: put away with the send when it is on the mat.
        let id = base.replyTo
        let shown: MailRow? = id.flatMap { id in
            list.row(id: id) ?? (list.single?.id == id ? list.single : nil)
                ?? (panel?.partLetter?.row.id == id ? panel?.partLetter?.row : nil)
        }
        let putsAway = shown?.place == .inbox
        let wasSingle = id != nil && list.single?.id == id
        shut()
        var back: MailRow?
        if let id {
            if putsAway { back = list.takeOff(id) ?? shown } else { closeLetter(id) }
        }

        let record = SendRecord()
        let entry = list.takeBack.push(outcome: ActionOutcome()) { [weak self] entry in
            self?.takeBackSend(entry, record, kept, back) ?? false
        }
        say("Sent from \(from).\(putsAway ? " Letter put away." : "")", canTakeBack: true)
        let core = self.core
        let ids = shown?.ids ?? []
        let outcome = entry.outcome
        let sending = out
        worker.submit({ () -> SendResult in
            let outboxID: Int64
            do {
                outboxID = try core.send(sending, delay: Self.sendDelay)
            } catch {
                outcome.record(false)
                return .refused(CatchUpModel.describe(error))
            }
            record.id = outboxID
            outcome.record(true)
            guard putsAway else { return .queued(outboxID, nil) }
            do {
                try core.apply(.putAway, to: ids)
                record.putAway.record(true)
                return .queued(outboxID, nil)
            } catch {
                record.putAway.record(false)
                return .queued(outboxID, CatchUpModel.describe(error))
            }
        }) { [weak self] result in
            guard let self else { return }
            switch result {
            case .queued(let outboxID, let problem):
                self.queued[outboxID] = Queued(entry: entry, kept: kept)
                self.list.takeBack.trim()
                if let problem {
                    self.say("Not done: \(problem)")
                    self.list.reload()
                }
                // Ended before this answer came back: heard now.
                if let state = self.list.feed.ended(outboxID) { self.outgoing(outboxID, state) }
            case .refused(let why):
                self.list.takeBack.remove(entry)
                if let back { self.list.putBack(back) }
                self.reopen(kept)
                self.say("Not sent: \(why)")
            }
        }
        if wasSingle { list.finishSingleLetter() }
        openWaiting()
        return true
    }

    /// Z after sending: the send is cancelled if it has not gone yet, and
    /// then the draft and the letter come back.
    private func takeBackSend(_ entry: TakeBack.Entry, _ record: SendRecord, _ kept: Kept, _ back: MailRow?) -> Bool {
        let core = self.core
        let ids = back?.ids ?? []
        let outcome = entry.outcome
        worker.submit({ () -> CancelResult in
            guard outcome.succeeded == true, let id = record.id else { return .notQueued }
            do {
                guard try core.cancelOutgoing(id: id) else { return .alreadySent }
            } catch {
                return .failed(CatchUpModel.describe(error))
            }
            guard record.putAway.succeeded == true else { return .cancelled(id, nil) }
            do {
                try core.apply(.restore, to: ids)
                return .cancelled(id, nil)
            } catch {
                return .cancelled(id, CatchUpModel.describe(error))
            }
        }) { [weak self] result in
            guard let self else { return }
            switch result {
            case .notQueued:
                break  // the core refused it: the draft is back already
            case .alreadySent:
                // Kept in `queued`: a send on its way can still fail, and
                // its draft must come back then.
                self.say("Already sent: it cannot be taken back.")
            case .failed(let why):
                self.list.takeBack.restore(entry)
                self.say("Not taken back: \(why)")
            case .cancelled(let id, let problem):
                self.queued[id] = nil
                if let back { self.list.putBack(back) }
                self.reopen(kept)
                if let problem {
                    self.say("Not done: \(problem)")
                    self.list.reload()
                } else {
                    self.say("Back in your draft. Nothing was sent.")
                }
            }
        }
        return true
    }

    /// The core's word on a queued send. Only sends this part queued; a
    /// failed one brings its draft back.
    private func outgoing(_ id: Int64, _ state: OutgoingState) {
        guard let sent = queued[id] else { return }
        queued[id] = nil
        guard case .failed(let why) = state else { return }
        list.takeBack.remove(sent.entry)
        reopen(sent.kept)
        say("Not sent: \(why)")
    }

    // MARK: Closing

    /// Esc: the draft closes; with something written, it can be taken back.
    private func cancel() -> Bool {
        guard base != nil else { return false }
        let kept = keep()
        shut()
        let wrote = !kept.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            || (kept.base.replyTo == nil && !kept.to.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        if wrote {
            let outcome = ActionOutcome()
            outcome.record(true)
            list.takeBack.push(outcome: outcome) { [weak self] _ in
                guard let self else { return false }
                self.reopen(kept)
                self.say("Back in your draft. Nothing was sent.")
                return true
            }
            list.takeBack.trim()
            say("Draft closed.", canTakeBack: true)
        }
        openWaiting()
        return true
    }

    // MARK: Helpers

    private func keep() -> Kept {
        Kept(base: base ?? .new, to: to, subject: subject, text: text, alias: alias, arrival: arrival, picking: picking)
    }

    private func open(_ kept: Kept) {
        serial += 1
        base = kept.base
        to = kept.to
        subject = kept.subject
        text = kept.text
        alias = kept.alias
        arrival = kept.arrival
        picking = kept.picking
        loading = false
        opened += 1
        loadChoices()
    }

    /// No draft open.
    private func shut() {
        serial += 1
        base = nil
        loading = false
        picking = false
        arrival = nil
        to = ""
        subject = ""
        text = ""
        alias = ""
    }

    /// A draft back on screen: a reply under its letter when the letter can
    /// be shown, else on the sheet; whatever letter is open on its own
    /// makes way.
    private func present(_ kept: Kept) {
        open(kept)
        if let id = kept.base.replyTo, list.single?.id == id || panel?.partLetter?.row.id == id { return }
        list.leaveSingle()
        if let board = panel?.board, board.openLetter != nil { _ = board.handle(.escape) }
        if let search = panel?.search, search.openLetter != nil { _ = search.handle(.escape) }
        if let id = kept.base.replyTo, list.row(id: id) != nil {
            panel?.showList()
            list.show(id)
        }
    }

    /// A draft comes back: now, or after the one open.
    private func reopen(_ kept: Kept) {
        if base != nil {
            waiting.append(kept)
            return
        }
        present(kept)
        requestFocus(naturalFocus)
    }

    private func openWaiting() {
        guard base == nil, !waiting.isEmpty else { return }
        present(waiting.removeFirst())
        requestFocus(naturalFocus)
    }

    /// After sending a reply to a letter that is not on the mat: the letter
    /// the board or search opened closes, as after its own actions.
    private func closeLetter(_ id: Int64) {
        if let board = panel?.board, board.openLetter?.row.id == id { _ = board.handle(.escape) }
        if let search = panel?.search, search.openLetter?.row.id == id { _ = search.handle(.escape) }
    }

    private func loadChoices() {
        let core = self.core
        let asked = serial
        worker.submit({ try? core.senders() }) { [weak self] got in
            guard let self, self.serial == asked, let got, got != self.choices else { return }
            self.choices = got
        }
    }

    /// Where the focus goes once From is chosen.
    private var afterFrom: Field {
        base?.replyTo == nil && to.trimmingCharacters(in: .whitespaces).isEmpty ? .to : .text
    }

    /// Where the focus goes when a draft opens or comes back.
    private var naturalFocus: Field {
        if picking, !domains.isEmpty { return .alias }
        return afterFrom
    }

    private func requestFocus(_ field: Field) {
        focusRequest = FocusRequest(field: field, serial: (focusRequest?.serial ?? 0) + 1)
    }

    private func say(_ text: String, canTakeBack: Bool = false) {
        list.say(text, canTakeBack: canTakeBack)
    }

    /// The addresses typed in To, split at commas, semicolons and spaces.
    public nonisolated static func addresses(_ typed: String) -> [String] {
        typed.split(whereSeparator: { $0 == "," || $0 == ";" || $0.isWhitespace }).map(String.init)
    }

    /// `x@y`: something on both sides of one `@`.
    public nonisolated static func looksLikeAddress(_ a: String) -> Bool {
        let parts = a.split(separator: "@", omittingEmptySubsequences: false)
        return parts.count == 2 && !parts[0].isEmpty && !parts[1].isEmpty
    }

    nonisolated static func size(of url: URL) -> Int64 {
        Int64((try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize) ?? 0)
    }
}

/// How queuing a send ended, as the worker hands it back.
private enum SendResult: Sendable {
    /// In the outbox; the put-away of the letter replied to may have failed.
    case queued(Int64, String?)
    case refused(String)
}

/// How taking a send back ended.
private enum CancelResult: Sendable {
    case notQueued, alreadySent
    case failed(String)
    case cancelled(Int64, String?)
}

/// A send's outbox id and whether its letter was put away, written on the
/// worker, read by its take-back (queued behind it on the same worker).
private final class SendRecord: Sendable {
    private let outboxID = Mutex<Int64?>(nil)
    let putAway = ActionOutcome()

    var id: Int64? {
        get { outboxID.withLock { $0 } }
        set { outboxID.withLock { $0 = newValue } }
    }
}
