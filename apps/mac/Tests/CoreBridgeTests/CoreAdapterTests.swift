@testable import CoreBridge
import DoormatCore
import DoormatKit
import Foundation
import Synchronization
import Testing

/// The mapping between the generated core's values and the window's.
struct ConvertTests {
    let when = Date(timeIntervalSince1970: 1_800_000_000)

    private func coreRow(place: DoormatCore.Place = .inbox, code: String? = nil) -> DoormatCore.MailRow {
        DoormatCore.MailRow(
            id: 7, ids: [7], account: "alice@doormat.test", accountId: 1, senderName: "Pen Store", senderEmail: "orders@pen.example",
            subject: "Order 58213", preview: "On its way", receivedAt: when, seen: true, flagged: false,
            hasAttachment: true, place: place, code: code)
    }

    @Test func rowsKeepEveryField() {
        let row = Convert.row(coreRow(code: "482913"))
        #expect(row == DoormatKit.MailRow.make(
            id: 7, ids: [7], account: "alice@doormat.test", senderName: "Pen Store", senderEmail: "orders@pen.example",
            subject: "Order 58213", preview: "On its way", receivedAt: when, seen: true, flagged: false,
            hasAttachment: true, place: .inbox, code: "482913"))
        #expect(Convert.row(coreRow()).code == nil)
    }

    @Test func arrivalsArePassedOnWholeAndConverted() {
        let heard = Mutex<[[DoormatKit.MailRow]]>([])
        let observer = Observer(onChange: {}, onState: { _ in }, onArrival: { rows in heard.withLock { $0.append(rows) } })
        observer.arrived(rows: [coreRow(code: "7710"), coreRow(place: .inbox)])
        #expect(heard.withLock { $0.count } == 1)
        #expect(heard.withLock { $0.first?.map(\.code) } == ["7710", nil])
    }

    @Test func everyPlaceMapsToItsNamesake() {
        let pairs: [(DoormatCore.Place, DoormatKit.Place)] = [
            (.inbox, .inbox), (.junk, .junk), (.archive, .archive), (.trash, .trash), (.sent, .sent), (.other, .other),
        ]
        for (from, to) in pairs { #expect(Convert.place(from) == to) }
    }

    @Test func everyActionMapsToItsNamesake() {
        let pairs: [(DoormatKit.MailAction, DoormatCore.MailAction)] = [
            (.putAway, .putAway), (.erase, .erase), (.restore, .restore), (.junk, .junk),
            (.setSeen(true), .setSeen(true)), (.setSeen(false), .setSeen(false)), (.setFlagged(true), .setFlagged(true)),
        ]
        for (from, to) in pairs { #expect(Convert.action(from) == to) }
    }

    @Test func lettersKeepTextLinksAndFiles() {
        let letter = Convert.letter(DoormatCore.Letter(
            row: coreRow(place: .junk), to: ["me@doormat.test"], deliveredTo: "shop@doormat.test",
            text: "Привіт Track parcel", links: [DoormatCore.MailLink(start: 13, end: 25, url: "https://t.example")],
            files: [DoormatCore.MailFile(name: "a.pdf", mimeType: "application/pdf", size: 42)], needsOriginal: true))
        #expect(letter.row.place == .junk)
        #expect(letter.deliveredTo == "shop@doormat.test")
        #expect(letter.links == [.make(start: 13, end: 25, url: "https://t.example")])
        #expect(letter.files == [.make(name: "a.pdf", mimeType: "application/pdf", size: 42)])
        #expect(letter.needsOriginal)
        #expect(LinkRanges.nsRange(of: letter.links[0], in: letter.text).map { (letter.text as NSString).substring(with: $0) } == "Track parcel")
    }

    @Test func draftsKeepTheirSendingAccountBothWays() {
        let kit = DoormatKit.Draft.make(replyTo: 4, from: "me@doormat.test", fromIsArrival: true, to: ["a@x.example"],
                                        subject: "Re: s", text: "t", files: [URL(fileURLWithPath: "/tmp/a.pdf")],
                                        account: "owner@gmail.example")
        let core = Convert.draft(kit)
        #expect(core.account == "owner@gmail.example")
        #expect(Convert.draft(core) == kit)
        #expect(Convert.draft(Convert.draft(DoormatKit.Draft.new)).account == nil)
    }

    @Test func snapshotsKeepRowsAndCountsTogether() {
        let snapshot = Convert.catchUp(DoormatCore.CatchUp(rows: [coreRow()], counts: DoormatCore.Counts(inbox: 1, junkUnseen: 0)))
        #expect(snapshot.rows == [Convert.row(coreRow())])
        #expect(snapshot.counts == .make(inbox: 1, junkUnseen: 0))
    }

    @Test func countsAndStates() {
        #expect(Convert.counts(DoormatCore.Counts(inbox: 3, junkUnseen: 2)) == .make(inbox: 3, junkUnseen: 2))
        #expect(Convert.state(DoormatCore.SyncState(busy: true, lastSuccess: when, error: "Offline"))
            == .make(busy: true, lastSuccess: when, error: "Offline"))
    }

    @Test func errorsBecomeSentences() {
        #expect(Convert.describe(MailError.UnknownMessage(id: 3)) == "That message is no longer there.")
        #expect(Convert.describe(MailError.Store(message: "disk full")) == "The mail store failed: disk full")
        #expect(Convert.describe(MailError.Other(message: "Bad path")) == "Bad path")
        #expect(Convert.describe(MailError.Busy) == "The mail store is busy. Try again.")
    }
}

/// The adapter against a real store in a temporary folder: no account, no
/// network, never the login keychain.
struct CoreAdapterTests {
    let folder: URL

    init() throws {
        folder = FileManager.default.temporaryDirectory.appendingPathComponent("doormat-bridge-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    }

    /// The test's own caches folder (never the app's), beside the store's
    /// folder: the core refuses one inside it.
    private var caches: URL { folder.appendingPathExtension("caches") }

    private func adapter() -> CoreAdapter {
        CoreAdapter(path: folder.appendingPathComponent("doormat.db").path,
                    keychain: folder.appendingPathComponent("test.keychain-db").path, caches: caches.path)
    }

    @Test func downloadedFilesGoToTheCachesFolderGivenAndOneInsideTheStoreIsRefused() throws {
        defer { try? FileManager.default.removeItem(at: caches) }
        let core = adapter()
        #expect(try core.cachedFile(id: 1) == nil)
        #expect(FileManager.default.fileExists(atPath: caches.path), "given to the core when the store opened")
        // A folder inside the store's own is refused, and the store still works.
        let inside = CoreAdapter(path: folder.appendingPathComponent("other.db").path,
                                 keychain: folder.appendingPathComponent("test.keychain-db").path,
                                 caches: folder.appendingPathComponent("caches").path)
        #expect(try inside.catchUp(limit: 5).isEmpty)
    }

    @Test func anEmptyStoreListsNothing() throws {
        let core = adapter()
        #expect(try core.catchUp(limit: 50).isEmpty)
        #expect(try core.catchUpSnapshot(limit: 50) == .make(rows: [], counts: .make(inbox: 0, junkUnseen: 0)))
        #expect(try core.counts() == .make(inbox: 0, junkUnseen: 0))
    }

    @Test func aMessageThatIsNotThereHasNoRow() throws {
        #expect(try adapter().row(id: 99) == nil)
    }

    @Test func nothingIsPutAwayThatIsNotThereAndTheStoreHasAnIdentity() throws {
        let core = adapter()
        #expect(try core.putAwayIfWaiting(id: 99) == nil)
        core.acknowledgeArrivals(ids: [99])
        let id = core.storeID()
        #expect(!id.isEmpty)
        #expect(core.storeID() == id)
        let broken = CoreAdapter(path: "/dev/null/doormat/doormat.db", keychain: folder.appendingPathComponent("k").path)
        #expect(broken.storeID() == "")
    }

    @Test func anUnknownMessageIsASentenceNotACrash() {
        let core = adapter()
        #expect(throws: CoreError(message: "That message is no longer there.", unknownMessage: true)) {
            try core.letter(id: 99)
        }
        #expect(throws: CoreError(message: "That message is no longer there.", unknownMessage: true)) {
            try core.apply(.putAway, to: [99])
        }
    }

    @Test func aStoreThatCannotBeOpenedFailsEveryCallWithTheReason() {
        let core = CoreAdapter(path: "/dev/null/doormat/doormat.db", keychain: folder.appendingPathComponent("k").path)
        var first: String?
        do { _ = try core.catchUp(limit: 50) } catch { first = error.localizedDescription }
        #expect(first?.contains("could not be opened") == true)
        #expect(throws: CoreError.self) { try core.counts() }
        let state = Mutex<DoormatKit.SyncState?>(nil)
        core.start(onChange: {}, onState: { s in state.withLock { $0 = s } })
        #expect(state.withLock { $0 }?.error?.contains("could not be opened") == true)
        core.syncNow()
        core.stop()
    }

    @Test func theSyncLoopSaysThereIsNoAccountAndStops() async throws {
        let core = adapter()
        let state = Mutex<DoormatKit.SyncState?>(nil)
        core.start(onChange: {}, onState: { s in if !s.busy { state.withLock { $0 = s } } })
        let deadline = Date().addingTimeInterval(10)
        while state.withLock({ $0 }) == nil, Date() < deadline { try await Task.sleep(for: .milliseconds(20)) }
        #expect(state.withLock { $0 }?.error == SyncState.noAccount)
        core.stop()
    }
}
