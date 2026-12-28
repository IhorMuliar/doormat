import DoormatCore
import DoormatKit
import Foundation
import Synchronization

/// The real mail core (the Rust core through its generated UniFFI bindings)
/// behind the window's `MailCore` protocol.
///
/// Both modules name their types alike (`MailCore`, `MailRow`, `Counts`, …),
/// so everything here is qualified: `DoormatKit.` is the window's side,
/// `DoormatCore.` the generated one.
///
/// The store is opened on first use, which is the list model's first call
/// on its worker queue, so opening (and a schema migration) never runs on
/// the main thread. If opening fails, every call fails with the reason and
/// the sync state says it; the window shows that instead of an empty list.
///
/// Every error is turned into a short sentence (`CoreError`); nothing here
/// traps. A Rust panic is the one failure that cannot be caught: release
/// builds of the core abort on panic.
public final class CoreAdapter: DoormatKit.MailCore {
    private enum Opened {
        case closed
        case open(DoormatCore.MailCore)
        case failed(String)
    }

    private let path: String
    private let keychain: String?
    private let interval: Double
    private let caches: String?
    private let opened = Mutex(Opened.closed)

    /// - Parameters:
    ///   - path: the store file; created with its folder if missing.
    ///   - keychain: a keychain file for the passwords instead of the login
    ///     keychain (development and tests).
    ///   - interval: seconds between timed sync passes.
    ///   - caches: the app's caches folder, where downloaded files go (in
    ///     `<caches>/files/<store id>/`); given to the core right after the
    ///     store opens, so before `start`. Nil leaves the core's default,
    ///     `~/Library/Caches/Doormat`.
    public init(path: String, keychain: String? = nil, interval: Double = 60, caches: String? = nil) {
        self.path = path
        self.keychain = keychain
        self.interval = interval
        self.caches = caches
    }

    // MARK: MailCore

    public func catchUp(limit: Int) throws -> [DoormatKit.MailRow] {
        try call { try $0.catchUp(limit: limit).map(Convert.row) }
    }

    public func counts() throws -> DoormatKit.Counts {
        try call { Convert.counts(try $0.counts()) }
    }

    public func catchUpSnapshot(limit: Int) throws -> DoormatKit.CatchUp {
        try call { Convert.catchUp(try $0.catchUpSnapshot(limit: limit)) }
    }

    public func letter(id: Int64) throws -> DoormatKit.Letter {
        try call { Convert.letter(try $0.letter(id: id)) }
    }

    public func row(id: Int64) throws -> DoormatKit.MailRow? {
        try call { try $0.row(id: id).map(Convert.row) }
    }

    public func putAwayIfWaiting(id: Int64) throws -> DoormatKit.MailRow? {
        try call { try $0.putAwayIfWaiting(id: id).map(Convert.row) }
    }

    /// Nothing if the store is not open; the arrivals then come again.
    public func acknowledgeArrivals(ids: [Int64]) {
        (try? core())?.acknowledgeArrivals(ids: ids)
    }

    /// Empty when the store cannot be opened: no notification belongs to it.
    public func storeID() -> String {
        (try? core())?.storeId() ?? ""
    }

    public func apply(_ action: DoormatKit.MailAction, to ids: [Int64]) throws {
        try call { try $0.apply(action: Convert.action(action), ids: ids) }
    }

    public func junk(limit: Int) throws -> [DoormatKit.MailRow] {
        try call { try $0.junk(limit: limit).map(Convert.row) }
    }

    public func board(limit: Int) throws -> DoormatKit.Board {
        try call { Convert.board(try $0.board(limit: limit)) }
    }

    public func search(_ query: String, sender: String?, after: DoormatKit.PageAfter?, limit: Int) throws -> DoormatKit.SearchPage {
        try call { Convert.searchPage(try $0.search(query: query, sender: sender, after: after.map(Convert.page), limit: limit)) }
    }

    public func searchFilesPage(_ query: String, sender: String?, after: DoormatKit.PageAfter?,
                                limit: Int) throws -> DoormatKit.FilePage {
        try call {
            Convert.filePage(try $0.searchFilesPage(query: query, sender: sender, after: after.map(Convert.page), limit: limit))
        }
    }

    /// Nothing if the store is not open; no file is then reported.
    public func fetchFile(id: Int64) {
        (try? core())?.fetchFile(id: id)
    }

    public func cachedFile(id: Int64) throws -> URL? {
        try call { try $0.cachedFile(id: id).map { URL(fileURLWithPath: $0) } }
    }

    public func replyDraft(id: Int64) throws -> DoormatKit.Draft {
        try call { Convert.draft(try $0.replyDraft(id: id)) }
    }

    public func senders() throws -> DoormatKit.SenderChoices {
        try call { Convert.senders(try $0.senders()) }
    }

    public func send(_ draft: DoormatKit.Draft, delay: TimeInterval, replacing: Int64?, clearsSavedDraft: Bool) throws -> Int64 {
        try call {
            try $0.send(draft: Convert.draft(draft), delaySeconds: delay, replacing: replacing, savedDraft: clearsSavedDraft)
        }
    }

    public func saveDraft(_ saved: DoormatKit.SavedDraft?) throws {
        try call { try $0.saveDraft(saved: saved.map { DoormatCore.SavedDraft(draft: Convert.draft($0.draft), entry: $0.entry) }) }
    }

    public func savedDraft() throws -> DoormatKit.SavedDraft? {
        try call { try $0.savedDraft().map { .make(draft: Convert.draft($0.draft), entry: $0.entry) } }
    }

    public func unsubscribe(id: Int64, delay: TimeInterval) throws -> Int64 {
        try call { try $0.unsubscribe(id: id, delaySeconds: delay) }
    }

    public func cancelOutgoing(id: Int64) throws -> Bool {
        try call { try $0.cancelOutgoing(id: id) }
    }

    public func unfinishedDrafts() throws -> [DoormatKit.UnfinishedDraft] {
        try call { try $0.unfinishedDrafts().map { .make(id: $0.id, draft: Convert.draft($0.draft), reason: $0.reason) } }
    }

    public func discardOutgoing(id: Int64) throws -> Bool {
        try call { try $0.discardOutgoing(id: id) }
    }

    public func sendingAccount(from: String, preferring: String?) throws -> String? {
        try call { try $0.sendingAccount(from: from, preferred: preferring) }
    }

    public func start(onChange: @escaping @Sendable () -> Void, onState: @escaping @Sendable (DoormatKit.SyncState) -> Void,
                      onArrival: @escaping @Sendable ([DoormatKit.MailRow]) -> Void,
                      onFile: @escaping @Sendable (Int64, DoormatKit.FileOutcome) -> Void,
                      onOutgoing: @escaping @Sendable (Int64, DoormatKit.OutgoingState) -> Void) {
        do {
            let core = try core()
            let observer = Observer(onChange: onChange, onState: onState, onArrival: onArrival, onFile: onFile,
                                    onOutgoing: onOutgoing)
            core.start(observer: observer, interval: interval)
        } catch {
            onState(.make(busy: false, lastSuccess: nil, error: Convert.describe(error)))
        }
    }

    /// A pass now; nothing if the store is not open (yet).
    public func syncNow() {
        if case .open(let core) = opened.withLock({ $0 }) { core.syncNow() }
    }

    /// Stops the sync loop and waits for it (milliseconds).
    public func stop() {
        if case .open(let core) = opened.withLock({ $0 }) { core.stop() }
    }

    // MARK: Private

    private func core() throws -> DoormatCore.MailCore {
        try opened.withLock { state in
            switch state {
            case .open(let core):
                return core
            case .failed(let reason):
                throw CoreError(message: reason)
            case .closed:
                do {
                    let core = try keychain.map { try DoormatCore.MailCore.openWithKeychain(path: path, keychain: $0) }
                        ?? DoormatCore.MailCore.open(path: path)
                    if let caches {
                        // A folder the core refuses (inside the database's) leaves
                        // its default: files still work, the store is not at stake.
                        do {
                            _ = try core.setCacheDirectory(path: caches)
                        } catch {
                            FileHandle.standardError.write(Data("doormat: caches folder \(caches) refused: \(Convert.describe(error))\n".utf8))
                        }
                    }
                    state = .open(core)
                    return core
                } catch {
                    let reason = "The mail store at \(path) could not be opened: \(Convert.describe(error))"
                    state = .failed(reason)
                    throw CoreError(message: reason)
                }
            }
        }
    }

    /// Runs a core call, turning any error into a `CoreError`.
    private func call<T>(_ body: (DoormatCore.MailCore) throws -> T) throws -> T {
        let core = try core()
        do {
            return try body(core)
        } catch {
            throw CoreError(message: Convert.describe(error), unknownMessage: Convert.isUnknownMessage(error))
        }
    }
}

/// A core call that failed, said in a sentence the panel can show.
public struct CoreError: LocalizedError, Equatable {
    public let message: String
    /// The message is gone (a sync removed it since the list was read).
    public var unknownMessage: Bool

    public init(message: String, unknownMessage: Bool = false) {
        self.message = message
        self.unknownMessage = unknownMessage
    }

    public var errorDescription: String? { message }
}

/// Hears from the core's sync thread and passes it on as is; `CoreEvents`
/// in the list model hops to the main thread (and coalesces changes; each
/// arrivals call is one batch and is passed on whole).
final class Observer: DoormatCore.MailObserver {
    private let onChange: @Sendable () -> Void
    private let onState: @Sendable (DoormatKit.SyncState) -> Void
    private let onArrival: @Sendable ([DoormatKit.MailRow]) -> Void
    private let onFile: @Sendable (Int64, DoormatKit.FileOutcome) -> Void
    private let onOutgoing: @Sendable (Int64, DoormatKit.OutgoingState) -> Void

    init(onChange: @escaping @Sendable () -> Void, onState: @escaping @Sendable (DoormatKit.SyncState) -> Void,
         onArrival: @escaping @Sendable ([DoormatKit.MailRow]) -> Void,
         onFile: @escaping @Sendable (Int64, DoormatKit.FileOutcome) -> Void = { _, _ in },
         onOutgoing: @escaping @Sendable (Int64, DoormatKit.OutgoingState) -> Void = { _, _ in }) {
        self.onChange = onChange
        self.onState = onState
        self.onArrival = onArrival
        self.onFile = onFile
        self.onOutgoing = onOutgoing
    }

    func changed() { onChange() }

    func state(state: DoormatCore.SyncState) { onState(Convert.state(state)) }

    func arrived(rows: [DoormatCore.MailRow]) { onArrival(rows.map(Convert.row)) }

    func fileReady(attachmentId: Int64, path: String?, error: String?) {
        onFile(attachmentId, Convert.fileOutcome(path: path, error: error))
    }

    func outgoing(id: Int64, state: DoormatCore.OutgoingState) { onOutgoing(id, Convert.outgoing(state)) }
}

/// The one-to-one mapping between the generated values and the window's.
public enum Convert {
    public static func place(_ p: DoormatCore.Place) -> DoormatKit.Place {
        switch p {
        case .inbox: .inbox
        case .junk: .junk
        case .archive: .archive
        case .trash: .trash
        case .sent: .sent
        case .other: .other
        }
    }

    public static func row(_ r: DoormatCore.MailRow) -> DoormatKit.MailRow {
        .make(id: r.id, ids: r.ids, account: r.account, senderName: r.senderName, senderEmail: r.senderEmail,
              subject: r.subject, preview: r.preview, receivedAt: r.receivedAt, seen: r.seen, flagged: r.flagged,
              hasAttachment: r.hasAttachment, place: place(r.place), code: r.code, until: r.until, junkWhy: r.junkWhy,
              canUnsubscribe: r.canUnsubscribe, accountID: r.accountId, fileName: r.fileName,
              link: r.link.map { .make(label: $0.label, url: $0.url) })
    }

    public static func file(_ f: DoormatCore.MailFile) -> DoormatKit.MailFile {
        .make(name: f.name, mimeType: f.mimeType, size: f.size, id: f.id)
    }

    public static func letter(_ l: DoormatCore.Letter) -> DoormatKit.Letter {
        .make(row: row(l.row), to: l.to, deliveredTo: l.deliveredTo, text: l.text,
              links: l.links.map { .make(start: $0.start, end: $0.end, url: $0.url) },
              files: l.files.map(file), needsOriginal: l.needsOriginal, cc: l.cc, replyTo: l.replyTo,
              reasons: l.reasons, reasonSource: l.reasonSource)
    }

    public static func board(_ b: DoormatCore.Board) -> DoormatKit.Board {
        .make(dated: b.dated.map(row), undated: b.undated.map(row), counts: counts(b.counts), junk: b.junk)
    }

    public static func mark(_ m: DoormatCore.TextMark) -> DoormatKit.TextMark {
        .make(start: m.start, end: m.end)
    }

    public static func page(_ p: DoormatKit.PageAfter) -> DoormatCore.PageAfter {
        DoormatCore.PageAfter(receivedAt: p.receivedAt, id: p.id)
    }

    public static func searchPage(_ p: DoormatCore.SearchPage) -> DoormatKit.SearchPage {
        .make(hits: p.hits.map { h in
                  .make(row: row(h.row), hit: h.hit, hitMarks: h.hitMarks.map(mark), subjectMarks: h.subjectMarks.map(mark),
                        senderMarks: h.senderMarks.map(mark), link: h.link.map { .make(label: $0.label, url: $0.url) })
              },
              senders: p.senders.map(senderCount))
    }

    public static func senderCount(_ c: DoormatCore.SenderCount) -> DoormatKit.SenderCount {
        .make(name: c.name, email: c.email, count: c.count)
    }

    public static func filePage(_ p: DoormatCore.FilePage) -> DoormatKit.FilePage {
        .make(files: p.files.map(fileRow), senders: p.senders.map(senderCount))
    }

    public static func fileRow(_ f: DoormatCore.FileRow) -> DoormatKit.FileRow {
        .make(file: file(f.file), row: row(f.row), nameMarks: f.nameMarks.map(mark), messageID: f.messageId)
    }

    public static func draft(_ d: DoormatCore.Draft) -> DoormatKit.Draft {
        .make(replyTo: d.replyTo, from: d.from, fromIsArrival: d.fromIsArrival, to: d.to, subject: d.subject,
              text: d.text, files: d.files.map { URL(fileURLWithPath: $0) }, account: d.account)
    }

    public static func draft(_ d: DoormatKit.Draft) -> DoormatCore.Draft {
        DoormatCore.Draft(replyTo: d.replyTo, from: d.from, fromIsArrival: d.fromIsArrival, account: d.account, to: d.to,
                          subject: d.subject, text: d.text, files: d.files.map(\.path))
    }

    public static func senders(_ c: DoormatCore.SenderChoices) -> DoormatKit.SenderChoices {
        .make(addresses: c.addresses.map { a in
                  let kind: DoormatKit.SenderKind = switch a.kind {
                  case .account: .account
                  case .identity: .identity
                  case .arrival: .arrival
                  }
                  return .make(address: a.address, account: a.account, kind: kind, accountID: a.accountId)
              },
              domains: c.domains)
    }

    public static func outgoing(_ s: DoormatCore.OutgoingState) -> DoormatKit.OutgoingState {
        switch s {
        case .sent: .sent
        case .failed(let message): .failed(message)
        case .cancelled: .cancelled
        }
    }

    public static func fileOutcome(path: String?, error: String?) -> DoormatKit.FileOutcome {
        if let path { return .ready(URL(fileURLWithPath: path)) }
        return .failed(error ?? "The file could not be fetched.")
    }

    public static func catchUp(_ c: DoormatCore.CatchUp) -> DoormatKit.CatchUp {
        .make(rows: c.rows.map(row), counts: counts(c.counts))
    }

    public static func counts(_ c: DoormatCore.Counts) -> DoormatKit.Counts {
        .make(inbox: c.inbox, junkUnseen: c.junkUnseen)
    }

    public static func state(_ s: DoormatCore.SyncState) -> DoormatKit.SyncState {
        .make(busy: s.busy, lastSuccess: s.lastSuccess, error: s.error)
    }

    public static func action(_ a: DoormatKit.MailAction) -> DoormatCore.MailAction {
        switch a {
        case .putAway: .putAway
        case .erase: .erase
        case .restore: .restore
        case .junk: .junk
        case .setSeen(let seen): .setSeen(seen)
        case .setFlagged(let flagged): .setFlagged(flagged)
        case .pin: .pin
        case .takeDown: .takeDown
        }
    }

    /// A core error as a sentence for the panel.
    public static func describe(_ error: any Error) -> String {
        if let error = error as? MailError {
            switch error {
            case .UnknownMessage: return "That message is no longer there."
            case .Busy: return "The mail store is busy. Try again."
            case .Store(let message): return "The mail store failed: \(message)"
            case .Other(let message): return message
            case .Invalid(let message): return message
            }
        }
        if let error = error as? CoreError { return error.message }
        return "The mail core failed: \(error.localizedDescription)"
    }

    static func isUnknownMessage(_ error: any Error) -> Bool {
        if case .UnknownMessage? = error as? MailError { return true }
        return false
    }
}
