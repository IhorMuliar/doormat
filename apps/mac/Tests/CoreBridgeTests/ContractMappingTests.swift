@testable import CoreBridge
import DoormatCore
import DoormatKit
import Foundation
import Synchronization
import Testing

/// The mapping of the surface added for the board, search, writing and
/// junk, both ways, and the adapter's new calls on a real empty store.
struct ContractMappingTests {
    let when = Date(timeIntervalSince1970: 1_800_000_000)

    private func coreRow(id: Int64 = 7) -> DoormatCore.MailRow {
        DoormatCore.MailRow(
            id: id, ids: [id], account: "alice@doormat.test", accountId: 3, senderName: "Pen Store", senderEmail: "orders@pen.example",
            subject: "Order 58213", preview: "On its way", receivedAt: when, seen: true, flagged: true,
            hasAttachment: true, place: .junk, code: nil, until: when, junkWhy: "Gmail: SPF pass", canUnsubscribe: true,
            fileName: "a.pdf", link: DoormatCore.LinkChip(label: "Track parcel", url: "https://t.example/1"))
    }

    @Test func rowsCarryUntilReasonAndUnsubscribe() {
        let row = Convert.row(coreRow())
        #expect(row.until == when)
        #expect(row.junkWhy == "Gmail: SPF pass")
        #expect(row.canUnsubscribe)
        #expect(row.accountID == 3)
        #expect(row.fileName == "a.pdf")
        #expect(row.link == .make(label: "Track parcel", url: "https://t.example/1"))
    }

    @Test func lettersCarryCcReplyToReasonsAndFileIds() {
        let letter = Convert.letter(DoormatCore.Letter(
            row: coreRow(), to: ["me@doormat.test"], cc: ["boss@doormat.test"], replyTo: ["help@pen.example"],
            deliveredTo: nil, text: "x", links: [], files: [DoormatCore.MailFile(id: 42, name: "a.pdf", mimeType: "application/pdf", size: 1)],
            needsOriginal: false, reasons: ["Gmail does not say why", "SPF pass"], reasonSource: "Gmail"))
        #expect(letter.cc == ["boss@doormat.test"])
        #expect(letter.replyTo == ["help@pen.example"])
        #expect(letter.reasons == ["Gmail does not say why", "SPF pass"])
        #expect(letter.reasonSource == "Gmail")
        #expect(letter.files.first?.id == 42)
    }

    @Test func boardSearchAndFiles() {
        let board = Convert.board(DoormatCore.Board(dated: [coreRow(id: 1)], undated: [coreRow(id: 2)],
                                                    counts: DoormatCore.Counts(inbox: 3, junkUnseen: 1), junk: 4))
        #expect(board.dated.map(\.id) == [1])
        #expect(board.undated.map(\.id) == [2])
        #expect(board.counts == .make(inbox: 3, junkUnseen: 1))
        #expect(board.junk == 4)
        let mark = DoormatCore.TextMark(start: 0, end: 3)
        let page = Convert.searchPage(DoormatCore.SearchPage(
            hits: [DoormatCore.SearchHit(row: coreRow(), hit: "Pen", hitMarks: [mark], subjectMarks: [], senderMarks: [mark])],
            senders: [DoormatCore.SenderCount(name: "Pen Store", email: "orders@pen.example", count: 2)]))
        #expect(page.hits.first?.hitMarks == [.make(start: 0, end: 3)])
        #expect(page.hits.first?.senderMarks == [.make(start: 0, end: 3)])
        #expect(page.senders == [.make(name: "Pen Store", email: "orders@pen.example", count: 2)])
        let file = Convert.fileRow(DoormatCore.FileRow(file: DoormatCore.MailFile(id: 9, name: "receipt.pdf", mimeType: "application/pdf", size: 5),
                                                       row: coreRow(), nameMarks: [mark]))
        #expect(file.id == 9)
        #expect(file.nameMarks == [.make(start: 0, end: 3)])
        let after = Convert.page(.make(receivedAt: when, id: 7))
        #expect(after.receivedAt == when && after.id == 7)
    }

    @Test func draftsGoBothWays() {
        let draft = DoormatKit.Draft.make(replyTo: 7, from: "shop@doormat.test", fromIsArrival: true, to: ["a@b.example"],
                                          subject: "Re: x", text: "Thanks", files: [URL(fileURLWithPath: "/tmp/a.pdf")])
        let core = Convert.draft(draft)
        #expect(core.files == ["/tmp/a.pdf"])
        #expect(Convert.draft(core) == draft)
        let choices = Convert.senders(DoormatCore.SenderChoices(
            addresses: [DoormatCore.SenderAddress(address: "me@doormat.test", account: "me@doormat.test", accountId: 1, kind: .account),
                        DoormatCore.SenderAddress(address: "shop@doormat.test", account: "me@doormat.test", accountId: 1, kind: .arrival),
                        DoormatCore.SenderAddress(address: "alias@doormat.test", account: "me@doormat.test", accountId: 1, kind: .identity)],
            domains: ["doormat.test"]))
        #expect(choices.addresses.map(\.kind) == [.account, .arrival, .identity])
        #expect(choices.domains == ["doormat.test"])
    }

    @Test func outboxFilesActionsAndErrors() {
        #expect(Convert.outgoing(.sent) == .sent)
        #expect(Convert.outgoing(.failed(message: "Refused")) == .failed("Refused"))
        #expect(Convert.outgoing(.cancelled) == .cancelled)
        #expect(Convert.fileOutcome(path: "/tmp/x", error: nil) == .ready(URL(fileURLWithPath: "/tmp/x")))
        #expect(Convert.fileOutcome(path: nil, error: "Offline") == .failed("Offline"))
        #expect(Convert.action(.pin) == .pin)
        #expect(Convert.action(.takeDown) == .takeDown)
        #expect(Convert.describe(MailError.Invalid(message: "Add who it is to.")) == "Add who it is to.")
    }

    @Test func searchHitsCarryTheirLinkChipAndFilePagesTheirSenders() {
        let row = DoormatCore.MailRow(
            id: 7, ids: [7], account: "alice@doormat.test", accountId: 3, senderName: "Pen Store", senderEmail: "orders@pen.example",
            subject: "Order 58213", preview: "", receivedAt: Date(timeIntervalSince1970: 1_800_000_000), seen: true,
            flagged: false, hasAttachment: true, place: .archive, code: nil)
        let hit = DoormatCore.SearchHit(row: row, hit: "Track", hitMarks: [], subjectMarks: [], senderMarks: [],
                                        link: DoormatCore.LinkChip(label: "Track parcel", url: "https://t.example/1"))
        let senders = [DoormatCore.SenderCount(name: "Pen Store", email: "orders@pen.example", count: 2)]
        let page = Convert.searchPage(DoormatCore.SearchPage(hits: [hit], senders: senders))
        #expect(page.hits.first?.link == .make(label: "Track parcel", url: "https://t.example/1"))
        #expect(page.senders == [.make(name: "Pen Store", email: "orders@pen.example", count: 2)])
        let file = DoormatCore.FileRow(file: DoormatCore.MailFile(id: 4, name: "receipt.pdf", mimeType: "application/pdf", size: 9),
                                       row: row, nameMarks: [DoormatCore.TextMark(start: 0, end: 4)])
        let files = Convert.filePage(DoormatCore.FilePage(files: [file], senders: senders))
        #expect(files.files.map(\.id) == [4])
        #expect(files.files.first?.nameMarks == [.make(start: 0, end: 4)])
        #expect(files.senders.map(\.count) == [2])
    }

    @Test func theObserverPassesFilesAndTheOutboxOn() {
        let files = Mutex<[FileOutcome]>([])
        let sent = Mutex<[(Int64, DoormatKit.OutgoingState)]>([])
        let observer = Observer(onChange: {}, onState: { _ in }, onArrival: { _ in },
                                onFile: { _, f in files.withLock { $0.append(f) } },
                                onOutgoing: { id, s in sent.withLock { $0.append((id, s)) } })
        observer.fileReady(attachmentId: 3, path: nil, error: "Gone")
        observer.outgoing(id: 5, state: .sent)
        #expect(files.withLock { $0 } == [.failed("Gone")])
        #expect(sent.withLock { $0.map(\.0) } == [5])
    }

    @Test func theNewCallsWorkOnAnEmptyStore() throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("doormat-contract-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let caches = folder.appendingPathExtension("caches")
        defer {
            try? FileManager.default.removeItem(at: folder)
            try? FileManager.default.removeItem(at: caches)
        }
        let core = CoreAdapter(path: folder.appendingPathComponent("doormat.db").path,
                               keychain: folder.appendingPathComponent("test.keychain-db").path, caches: caches.path)
        #expect(try core.junk(limit: 10).isEmpty)
        let board = try core.board(limit: 10)
        #expect(board.dated.isEmpty && board.undated.isEmpty && board.junk == 0)
        #expect(try core.search("pen", sender: nil, after: nil, limit: 10).hits.isEmpty)
        #expect(try core.searchFilesPage("", sender: nil, after: nil, limit: 10) == .make(files: [], senders: []))
        #expect(try core.searchFilesPage("pen", sender: "a@b.example", after: nil, limit: 10).files.isEmpty)
        #expect(try core.cachedFile(id: 1) == nil)
        core.fetchFile(id: 1)
    }
}
