import Foundation
import Observation
import Synchronization

/// An address From offers.
public struct SenderOption: Equatable, Sendable {
    public var address: String
    /// The account whose own address it is (its colour); nil for any other.
    public var accountID: Int64?
    /// Typed just now, never used before.
    public var isNew: Bool
}

/// Writing: a reply in place under its letter, or a new email on its own
/// sheet; the From picker, files, sending through the delayed outbox and
/// taking it back. See `docs/knowledge/decisions/sending.md`, and the
/// prototype's `composer`, `send`, `cancelCompose` and `undo`.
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
/// A draft whose send did not go out (failed, may not have been sent, taken
/// back) is kept by the core, files and all, until this model says it has
/// it back (`discardOutgoing`): only once the draft was on screen and was
/// then sent again, or closed by the owner and its "Draft closed." take-back
/// window passed. A failure reported while the app runs brings its draft
/// back at once; drafts left from before the app started wait quietly and
/// the newest opens when the owner next opens the panel.
///
/// The draft on screen is kept by the core too (`saveDraft`), written on the
/// worker shortly after each change and at quit (`saveForQuit`), so a quit
/// or a crash never loses it: the next time the app starts, it opens when
/// the panel is first shown. It goes from the core when its send is queued
/// (in the same transaction) or when it is closed and its take-back window
/// has passed. One draft is kept: the one on screen (or the one just
/// closed, or just sent and not yet queued).
///
/// A reply goes through the account that received the letter. The core
/// decides that when the send is queued, from the From and the receiving
/// account, so it can never be an account worked out for an earlier From.
/// When the owner picks or types a From that account cannot send as, the
/// toast says which account the reply moves to.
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
    /// How long after the last change the draft on screen is written to the
    /// core (tests set their own).
    @ObservationIgnored public var saveDelay: Duration = .milliseconds(500)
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
    /// What is typed to find an address (From, while `picking`).
    public private(set) var alias = ""
    /// Which of `senderOptions` Enter takes.
    public private(set) var highlighted = 0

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
        /// The outbox entry whose kept draft this is: discarded once the
        /// draft is sent again or closed for good.
        var entry: Int64? = nil
        /// A reply's receiving account.
        var receiving: String? = nil
        /// Why it came back, said when it opens from the queue.
        var reason: String? = nil
        /// It is the draft the core kept as saved (restored at start).
        var fromSlot = false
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
    /// The open draft's kept outbox entry and its receiving account (see `Kept`).
    @ObservationIgnored private var entry: Int64?
    @ObservationIgnored private var receiving: String?
    /// Outbox entries whose drafts this model has (open, waiting, closed
    /// within their take-back window), so none comes back twice.
    @ObservationIgnored private var known: Set<Int64> = []
    /// Drafts left from before the app started, newest first, until the
    /// panel is next shown.
    @ObservationIgnored private var leftOver: [Kept] = []
    /// Outbox entries whose failure was heard before the call that queued
    /// them came back: the draft to reopen if the core no longer has it.
    @ObservationIgnored private var heardEarly: [Int64: Kept] = [:]
    /// Each draft opened gets its own number; the saved draft in the core
    /// is (an earlier version of) the draft with `slotHolder`'s number.
    @ObservationIgnored private var draftNumber = 0
    @ObservationIgnored private var slotHolder: Int?
    @ObservationIgnored private var saveTask: Task<Void, Never>?
    /// The draft whose saving failed was said so once.
    @ObservationIgnored private var saveFailureSaid: Int?

    public init(core: any MailCore, worker: any CoreWorker, list: CatchUpModel) {
        self.core = core
        self.worker = worker
        self.list = list
        list.feed.onOutgoing { [weak self] id, state in self?.outgoing(id, state) }
        loadUnfinished()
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
    public var fromTitle: String { loading ? "…" : base?.from ?? "Choose your address" }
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

    /// What From offers while an address is being chosen. Nothing typed: the
    /// accounts' own addresses (after the one a reply's letter came to), a
    /// handful, not every address the owner has ever used. Typed: those with
    /// a word starting with it, six at most, then the typed name at each of
    /// the owner's domains, as an address made on the spot.
    public var senderOptions: [SenderOption] {
        let own = choices?.addresses.filter { $0.kind == .account } ?? []
        func option(_ address: String, isNew: Bool = false) -> SenderOption {
            SenderOption(address: address, accountID: own.first { $0.address.caseInsensitiveCompare(address) == .orderedSame }?.accountID,
                         isNew: isNew)
        }
        let typed = alias.trimmingCharacters(in: .whitespacesAndNewlines)
        let all = fromChoices
        guard !typed.isEmpty else {
            return all.map { option($0) }.filter { $0.accountID != nil || (isReply && $0.address == arrival) }
        }
        let q = typed.lowercased()
        var out = all.filter { address in
            let a = address.lowercased()
            return a.hasPrefix(q) || a.split(whereSeparator: { ".@-_+".contains($0) }).contains { $0.hasPrefix(q) }
        }.prefix(6).map { option($0) }
        let parts = typed.split(separator: "@", maxSplits: 1, omittingEmptySubsequences: false)
        let name = String(parts[0])
        guard !name.isEmpty, !name.contains(where: { $0.isWhitespace || ",;<>()\"".contains($0) }) else { return out }
        for domain in domains where parts.count == 1 || domain.hasPrefix(parts[1].lowercased()) {
            let made = "\(name)@\(domain)"
            if !all.contains(where: { $0.caseInsensitiveCompare(made) == .orderedSame }) { out.append(option(made, isNew: true)) }
        }
        return out
    }

    /// The account whose own address From is, for its colour.
    public var fromAccountID: Int64? {
        guard let from = base?.from else { return nil }
        return choices?.addresses.first { $0.kind == .account && $0.address.caseInsensitiveCompare(from) == .orderedSame }?.accountID
    }

    /// Send would send: From is chosen and To says who to.
    public var canSend: Bool {
        guard let base, !loading, base.from != nil else { return false }
        let recipients = isReply ? base.to : Self.addresses(to)
        return !recipients.isEmpty && (isReply || recipients.allSatisfy(Self.looksLikeAddress))
    }

    /// The domains any name can be sent from.
    public var domains: [String] { choices?.domains ?? [] }

    /// The account the draft goes through, when known.
    public var account: String? { base?.account }

    /// Drafts of sends that did not go out, from before the app started,
    /// waiting for the panel to be shown.
    public var leftOverCount: Int { leftOver.count }

    // MARK: Opening

    /// `w` or the Write button.
    public func writeNew() {
        guard base == nil else {
            requestFocus(naturalFocus)
            return
        }
        present(Kept(base: .new, to: "", subject: "", text: "", alias: "", arrival: nil, picking: true))
        requestFocus(.alias)
    }

    /// R on a letter (the list's selection, an opened letter, the letter a
    /// notification opened). False when it cannot be replied to.
    public func reply(to row: MailRow) -> Bool {
        guard base == nil, row.place != .junk, row.place != .trash else { return false }
        // Shown at once, so the keys stop acting on the list at once; From,
        // To and the subject follow from the core.
        let subject = row.subject.lowercased().hasPrefix("re:") ? row.subject : "Re: \(row.subject)"
        let provisional = Draft(replyTo: row.id, from: nil, fromIsArrival: false, to: [row.senderEmail],
                                subject: subject, text: "", files: [], account: row.account)
        open(Kept(base: provisional, to: "", subject: subject, text: "", alias: "", arrival: nil, picking: false,
                  receiving: row.account))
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
                b.account = made.account ?? row.account
                b.to = made.to
                b.subject = made.subject
                self.base = b
                self.subject = made.subject
                self.arrival = made.fromIsArrival ? made.from : nil
                self.changed()
                if made.from == nil {
                    self.picking = true
                    self.requestFocus(.alias)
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
                    self.requestFocus(.alias)
                }
            }
        }
        return true
    }

    // MARK: Typing and choosing

    public func setTo(_ value: String) { to = value; changed() }
    public func setSubject(_ value: String) { subject = value; changed() }
    public func setText(_ value: String) { text = value; changed() }
    public func setAlias(_ value: String) {
        guard value != alias else { return }
        alias = value
        highlighted = 0
        changed()
    }

    /// The From label: choosing starts (the focus on what is typed) or ends.
    public func togglePicker() {
        guard base != nil else { return }
        if picking {
            stopPicking()
            requestFocus(afterFrom)
        } else {
            picking = true
            highlighted = 0
            requestFocus(.alias)
        }
    }

    /// The owner went on to another field without choosing.
    public func leftSender() {
        if picking { stopPicking() }
    }

    private func stopPicking() {
        picking = false
        highlighted = 0
        if !alias.isEmpty { alias = "" }
    }

    /// ↓ and ↑ over the options, round the ends.
    public func moveHighlight(by step: Int) {
        let count = senderOptions.count
        guard count > 0 else { return }
        highlighted = ((highlighted + step) % count + count) % count
    }

    public func highlight(_ index: Int) {
        if index != highlighted, senderOptions.indices.contains(index) { highlighted = index }
    }

    /// Enter: the highlighted option is the sender.
    public func chooseHighlighted() {
        let options = senderOptions
        guard options.indices.contains(highlighted) else { return }
        choose(options[highlighted].address)
    }

    /// One of the picker's addresses.
    public func choose(_ address: String) {
        guard var b = base else { return }
        b.from = address
        b.fromIsArrival = isReply && address == arrival
        base = b
        stopPicking()
        requestFocus(afterFrom)
        resolveAccount(address)
        changed()
    }

    /// A reply's From changed: the account that received the letter sends
    /// it when it can; otherwise it moves to the account that can, and the
    /// toast says so, so it never moves silently. Only what is shown: the
    /// core decides the account again when the send is queued, so a send
    /// made before this answer never goes through an earlier From's
    /// account.
    private func resolveAccount(_ address: String) {
        guard isReply, let receiving else { return }
        let core = self.core
        let asked = serial
        worker.submit({ (try? core.sendingAccount(from: address, preferring: receiving)) ?? nil }) { [weak self] got in
            guard let self, self.serial == asked, var b = self.base, b.from == address else { return }
            b.account = got ?? receiving
            self.base = b
            if let got, got.caseInsensitiveCompare(receiving) != .orderedSame {
                self.say("This reply goes through \(got): \(receiving) cannot send as \(address).")
            }
        }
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
        changed()
    }

    // MARK: PanelPart

    public func handle(_ command: PanelCommand) -> Bool {
        switch command {
        case .escape: return stepBack() || cancel()
        case .send: return send()
        default: return false
        }
    }

    /// The close button.
    public func close() { _ = cancel() }

    /// Esc while choosing an address: what was typed goes first, then a
    /// change of a sender already chosen; only then does the draft close.
    private func stepBack() -> Bool {
        guard picking else { return false }
        if !alias.isEmpty {
            setAlias("")
            return true
        }
        guard base?.from != nil else { return false }
        togglePicker()
        return true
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
            requestFocus(.alias)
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
        // The core decides the account from From and the receiving one.
        out.account = isNew ? nil : receiving ?? base.account
        let kept = keep()
        // What the core keeps as saved until the send is queued: the
        // final text, so a failure the window never hears of (a quit
        // first) still leaves the draft to come back.
        saveTask?.cancel()
        saveTask = nil
        let saved = savedForm()
        let holder = draftNumber
        // The kept draft this was reopened from: let go once this send is queued.
        let previous = kept.entry
        var queuedKept = kept
        queuedKept.entry = nil

        // The letter replied to: put away with the send when it is on the mat.
        let id = base.replyTo
        let shown: MailRow? = id.flatMap { id in
            list.row(id: id) ?? (list.single?.id == id ? list.single : nil)
                ?? (panel?.partLetter?.row.id == id ? panel?.partLetter?.row : nil)
        }
        let putsAway = shown?.place == .inbox
        let wasSingle = id != nil && list.single?.id == id
        shut()
        slotHolder = holder
        var back: MailRow?
        if let id {
            if putsAway { back = list.takeOff(id) ?? shown } else { closeLetter(id) }
        }

        let record = SendRecord()
        let entry = list.takeBack.push(outcome: ActionOutcome()) { [weak self] entry in
            self?.takeBackSend(entry, record, queuedKept, back) ?? false
        }
        say("Sent from \(from).\(putsAway ? " Letter put away." : "")", canTakeBack: true)
        let core = self.core
        let ids = shown?.ids ?? []
        let outcome = entry.outcome
        let sending = out
        worker.submit({ () -> SendResult in
            let outboxID: Int64
            do {
                if let saved { try core.saveDraft(saved) }
                // Sent again, the draft it came back from is let go, and
                // the saved draft goes, in the transaction that queues it.
                outboxID = try core.send(sending, delay: Self.sendDelay, replacing: previous, clearsSavedDraft: true)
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
                if let previous { self.known.remove(previous) }
                if self.slotHolder == holder { self.slotHolder = nil }
                if let problem {
                    self.say("Not done: \(problem)")
                    self.list.reload()
                }
                if self.known.contains(outboxID) {
                    // Its failure was heard before this answer, and its draft
                    // is coming back that way: once, not twice.
                    self.list.takeBack.remove(entry)
                    if self.heardEarly[outboxID] == nil {
                        var back = queuedKept
                        back.entry = outboxID
                        self.heardEarly[outboxID] = back
                    }
                    return
                }
                self.queued[outboxID] = Queued(entry: entry, kept: queuedKept)
                self.list.takeBack.trim()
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
            // The core keeps the draft, its files copied; the copies are
            // what comes back.
            let files = (try? core.unfinishedDrafts())?.first { $0.id == id }?.draft.files
            guard record.putAway.succeeded == true else { return .cancelled(id, nil, files) }
            do {
                try core.apply(.restore, to: ids)
                return .cancelled(id, nil, files)
            } catch {
                return .cancelled(id, CatchUpModel.describe(error), files)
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
            case .cancelled(let id, let problem, let files):
                self.queued[id] = nil
                if let back { self.list.putBack(back) }
                var kept = kept
                kept.entry = id
                if let files { kept.base.files = files }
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

    /// The core's word on a send. A failed one brings its draft back at
    /// once: one this part queued as it was (its files then replaced by the
    /// copies the core kept), one queued before the app started as the core
    /// kept it. Anything else (an unsubscribe, a send that went) is not
    /// this part's.
    private func outgoing(_ id: Int64, _ state: OutgoingState) {
        if let sent = queued[id] {
            queued[id] = nil
            guard case .failed(let why) = state else { return }
            list.takeBack.remove(sent.entry)
            var kept = sent.kept
            kept.entry = id
            reopen(kept)
            say("Not sent: \(why)")
            if !kept.base.files.isEmpty { useKeptFiles(of: id) }
            return
        }
        guard case .failed(let why) = state, !known.contains(id) else { return }
        known.insert(id)
        let core = self.core
        worker.submit({ (try? core.unfinishedDrafts())?.first { $0.id == id } }) { [weak self] found in
            guard let self else { return }
            let early = self.heardEarly.removeValue(forKey: id)
            guard let found else {
                // Not kept by the core (any more): the draft as this part
                // queued it, if it did; else it is not this part's.
                if let early {
                    self.reopen(early)
                    self.say("Not sent: \(why)")
                } else {
                    self.known.remove(id)
                }
                return
            }
            self.reopen(Self.kept(found))
            self.say("Not sent: \(found.reason ?? "It could not be sent.")")
        }
    }

    /// The files of the draft kept for outbox entry `id` become the copies
    /// the core kept, wherever the draft is now.
    private func useKeptFiles(of id: Int64) {
        let core = self.core
        worker.submit({ (try? core.unfinishedDrafts())?.first { $0.id == id }?.draft.files }) { [weak self] files in
            guard let self, let files else { return }
            if self.entry == id, var b = self.base {
                b.files = files
                self.base = b
            }
            for i in self.waiting.indices where self.waiting[i].entry == id { self.waiting[i].base.files = files }
        }
    }

    /// Drafts of sends that did not go out before the app started: kept
    /// quietly, newest first, until the panel is next shown.
    ///
    /// The draft saved in the core (on screen when the app last stopped)
    /// is the newest; the kept copy of the send it came back from, if any,
    /// is the same draft before its edits, and does not come back twice.
    private func loadUnfinished() {
        let core = self.core
        worker.submit({ () -> (SavedDraft?, [UnfinishedDraft]) in
            ((try? core.savedDraft()) ?? nil, (try? core.unfinishedDrafts()) ?? [])
        }) { [weak self] saved, drafts in
            guard let self else { return }
            if let saved {
                if let entry = saved.entry { self.known.insert(entry) }
                self.leftOver.append(Self.kept(saved))
            }
            for d in drafts.reversed() where !self.known.contains(d.id) {
                self.known.insert(d.id)
                self.leftOver.append(Self.kept(d))
            }
        }
    }

    /// The panel was shown: the newest draft left from before the app
    /// started opens (unless one is open), the rest wait their turn.
    public func panelShown() {
        guard !leftOver.isEmpty else { return }
        let drafts = leftOver
        leftOver = []
        guard base == nil else {
            waiting.append(contentsOf: drafts)
            return
        }
        waiting.append(contentsOf: drafts.dropFirst())
        present(drafts[0])
        requestFocus(naturalFocus)
        sayWhyBack(drafts[0])
    }

    /// A draft the core kept, ready to open.
    private static func kept(_ u: UnfinishedDraft) -> Kept {
        let d = u.draft
        return Kept(base: d, to: d.replyTo == nil ? d.to.joined(separator: ", ") : "", subject: d.subject, text: d.text,
                    alias: "", arrival: d.fromIsArrival ? d.from : nil, picking: d.from == nil, entry: u.id,
                    receiving: d.replyTo == nil ? nil : d.account, reason: u.reason ?? "")
    }

    /// The draft the core kept as saved, ready to open.
    private static func kept(_ saved: SavedDraft) -> Kept {
        let d = saved.draft
        return Kept(base: d, to: d.replyTo == nil ? d.to.joined(separator: ", ") : "", subject: d.subject, text: d.text,
                    alias: "", arrival: d.fromIsArrival ? d.from : nil, picking: d.from == nil, entry: saved.entry,
                    receiving: d.replyTo == nil ? nil : d.account, reason: nil, fromSlot: true)
    }

    /// Why a kept draft is back, when it opens from the queue.
    private func sayWhyBack(_ kept: Kept) {
        if kept.fromSlot {
            say("Back in your draft.")
            return
        }
        guard let reason = kept.reason else { return }
        say(reason.isEmpty ? "Back in your draft. Nothing was sent." : "Not sent: \(reason)")
    }

    // MARK: Closing

    /// Esc: the draft closes; with something written, it can be taken back.
    private func cancel() -> Bool {
        guard base != nil else { return false }
        let kept = keep()
        let holder = draftNumber
        let wrote = !kept.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            || (kept.base.replyTo == nil && !kept.to.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            || kept.entry != nil
        // Closed with something written: the core keeps it as it is now
        // until its take-back window has passed. Nothing written: nothing
        // to keep.
        if wrote { saveNow() } else { saveTask?.cancel(); saveTask = nil }
        shut()
        if !wrote { clearSlot(ifHeldBy: holder) }
        if wrote {
            let outcome = ActionOutcome()
            outcome.record(true)
            let closed = ClosedDraft()
            let pushed = list.takeBack.push(outcome: outcome) { [weak self] _ in
                guard let self else { return false }
                closed.takenBack = true
                self.reopen(kept)
                self.say("Back in your draft. Nothing was sent.")
                return true
            }
            list.takeBack.trim()
            say("Draft closed.", canTakeBack: true)
            letGoWhenClosed(kept.entry, holder, pushed, closed)
        }
        openWaiting()
        return true
    }

    /// A draft closed by the owner: once its take-back window has passed
    /// without Z, it can no longer come back, so the core lets it go: the
    /// saved draft first (if it is still this one), then the kept copy of
    /// the send it came back from, with its files. A crash between the two
    /// leaves the kept copy, which comes back; it is never lost. A discard
    /// the core refuses is said, and the draft comes back next time.
    private func letGoWhenClosed(_ id: Int64?, _ holder: Int, _ pushed: TakeBack.Entry, _ closed: ClosedDraft) {
        let window = list.toaster.duration
        let core = self.core
        Task { [weak self] in
            try? await Task.sleep(for: window)
            guard let self, !closed.takenBack else { return }
            self.list.takeBack.remove(pushed)
            let clears = self.slotHolder == holder
            if clears { self.slotHolder = nil }
            guard clears || id != nil else { return }
            self.worker.submit({ () -> String? in
                do {
                    if clears { try core.saveDraft(nil) }
                    if let id { _ = try core.discardOutgoing(id: id) }
                    return nil
                } catch {
                    return CatchUpModel.describe(error)
                }
            }) { [weak self] problem in
                guard let self else { return }
                if let problem {
                    // Still kept by the core: it comes back when the app
                    // next starts; this session does not offer it again.
                    self.say("The closed draft could not be let go: \(problem)")
                } else if let id {
                    self.known.remove(id)
                }
            }
        }
    }

    // MARK: Keeping the draft on screen

    /// The draft on screen changed: written to the core shortly, off the
    /// main thread.
    private func changed() {
        guard base != nil else { return }
        saveTask?.cancel()
        let delay = saveDelay
        saveTask = Task { [weak self] in
            try? await Task.sleep(for: delay)
            guard !Task.isCancelled, let self else { return }
            self.saveTask = nil
            self.saveNow()
        }
    }

    /// The app is quitting: the draft on screen is written now (on the
    /// worker, which quitting waits for), whatever the debounce had left.
    public func saveForQuit() {
        saveTask?.cancel()
        saveTask = nil
        if base != nil { saveNow() }
    }

    /// Writes the draft on screen to the core (queued on the worker, in
    /// order with every other core call).
    private func saveNow() {
        saveTask?.cancel()
        saveTask = nil
        guard let saved = savedForm() else { return }
        let number = draftNumber
        slotHolder = number
        let core = self.core
        worker.submit({ () -> String? in
            do {
                try core.saveDraft(saved)
                return nil
            } catch {
                return CatchUpModel.describe(error)
            }
        }) { [weak self] problem in
            guard let self, let problem, self.saveFailureSaid != number else { return }
            self.saveFailureSaid = number
            self.say("Your draft could not be kept: \(problem)")
        }
    }

    /// The saved draft goes from the core, if it is still this draft.
    private func clearSlot(ifHeldBy holder: Int) {
        guard slotHolder == holder else { return }
        slotHolder = nil
        let core = self.core
        worker.submit({ () -> String? in
            do {
                try core.saveDraft(nil)
                return nil
            } catch {
                return CatchUpModel.describe(error)
            }
        }) { _ in }
    }

    /// The draft on screen as the core keeps it: as typed, a reply with the
    /// account that received it.
    private func savedForm() -> SavedDraft? {
        guard var d = draft else { return nil }
        if d.replyTo != nil, let receiving { d.account = receiving }
        return SavedDraft(draft: d, entry: entry)
    }

    // MARK: Helpers

    private func keep() -> Kept {
        Kept(base: base ?? .new, to: to, subject: subject, text: text, alias: alias, arrival: arrival, picking: picking,
             entry: entry, receiving: receiving)
    }

    private func open(_ kept: Kept) {
        serial += 1
        draftNumber += 1
        // The core's saved draft is this one (restored at start).
        if kept.fromSlot { slotHolder = draftNumber }
        base = kept.base
        to = kept.to
        subject = kept.subject
        text = kept.text
        alias = kept.alias
        arrival = kept.arrival
        picking = kept.picking
        entry = kept.entry
        receiving = kept.receiving
        if let id = kept.entry { known.insert(id) }
        loading = false
        opened += 1
        loadChoices()
        changed()
    }

    /// No draft open.
    private func shut() {
        serial += 1
        saveTask?.cancel()
        saveTask = nil
        base = nil
        loading = false
        picking = false
        arrival = nil
        entry = nil
        receiving = nil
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
        if let id = kept.entry { known.insert(id) }
        if base != nil {
            waiting.append(kept)
            return
        }
        present(kept)
        requestFocus(naturalFocus)
    }

    private func openWaiting() {
        guard base == nil, !waiting.isEmpty else { return }
        let next = waiting.removeFirst()
        present(next)
        requestFocus(naturalFocus)
        sayWhyBack(next)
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
        if picking { return .alias }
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
    /// Taken back: the entry, a problem putting the letter back, and the
    /// copies of the files the core kept.
    case cancelled(Int64, String?, [URL]?)
}

/// A kept draft closed with Esc, and whether Z brought it back.
@MainActor
private final class ClosedDraft {
    var takenBack = false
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
