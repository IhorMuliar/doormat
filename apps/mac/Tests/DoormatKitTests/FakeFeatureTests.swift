import Foundation
import Synchronization
import Testing
@testable import DoormatKit

/// The fake core's board, search, files, writing and unsubscribing, which
/// the board, search, compose and junk models are built against.
///
/// `.desk` sample: the standard mat (1...9) and junk (10...14, with reasons;
/// 10 and 14 can be unsubscribed from), then 15 Booking.com and 16 Insurer
/// (dated pins), 17 Marko and 18 Tax office (undated pins), 19 and 20 Pen
/// Store orders (put away), 21 Cloudflare, 22 Hetzner October, 23 an erased
/// Pen Store newsletter.
struct FakeFeatureTests {
    let now = Date()
    let core: FakeMailCore

    init() {
        core = FakeMailCore(sample: .desk, now: now)
    }

    @Test func theDeskKeepsTheStandardIds() throws {
        let rows = try core.catchUpSnapshot(limit: 50).rows
        #expect(rows.map(\.id) == Array(1...14))
        #expect(rows.first { $0.id == 10 }?.junkWhy == "Gmail: SPF pass")
        #expect(rows.first { $0.id == 10 }?.canUnsubscribe == true)
        #expect(try core.letter(id: 11).reasons.last == "score 8.50")
    }

    @Test func theBoardListsDatedPinsSoonestFirstThenTheRestNewestFirst() throws {
        let board = try core.board(limit: 10)
        #expect(board.dated.map(\.id) == [15, 16])
        #expect(board.undated.map(\.id) == [17, 18])
        #expect(board.counts == Counts(inbox: 9, junkUnseen: 5))
        #expect(board.junk == 5)
        // Mail flagged on the mat stays on the mat.
        try core.apply(.setFlagged(true), to: [1])
        #expect(try core.board(limit: 10).undated.map(\.id) == [17, 18])
        try core.apply(.pin, to: [1])
        #expect(try core.board(limit: 10).undated.first?.id == 1)
        #expect(try core.row(id: 1)?.place == .archive)
        try core.apply(.takeDown, to: [1])
        let down = try core.row(id: 1)
        #expect(down?.place == .archive && down?.flagged == false)
    }

    @Test func junkAgainListsSeenJunkToo() throws {
        try core.apply(.setSeen(true), to: [10])
        #expect(try core.catchUpSnapshot(limit: 50).rows.contains { $0.id == 10 } == false)
        #expect(try core.junk(limit: 50).map(\.id) == [10, 11, 12, 13, 14])
    }

    @Test func searchMatchesTheStartOfWordsAndLeavesErasedMailOut() throws {
        let pen = try core.search("pen", sender: nil, after: nil, limit: 50)
        // Pen Store orders and the parcel "from Pen Store"; not the erased
        // newsletter, and not "opens" (Lufthansa's check-in).
        #expect(pen.hits.map(\.id) == [9, 19, 20])
        #expect(!pen.hits.contains { $0.id == 5 })
        #expect(pen.senders.map(\.email) == ["orders@penstore.example", "info@delivery.example"])
        #expect(pen.senders.first?.count == 2)
        let order = pen.hits.first { $0.id == 19 }!
        #expect(order.senderMarks == [TextMark(start: 0, end: 3)])
        #expect(order.hit == "1 x Lamy Safari fountain pen, charcoal, fine nib")
        #expect(!order.hitMarks.isEmpty)
        // Every word must match, in any field; case and accents do not matter.
        #expect(try core.search("ORDER 58213 confírmed", sender: nil, after: nil, limit: 50).hits.map(\.id) == [20])
        #expect(try core.search("pen", sender: "orders@penstore.example", after: nil, limit: 50).hits.map(\.id) == [19, 20])
        // Pages continue after the last row, and carry no chips.
        let first = try core.search("pen", sender: nil, after: nil, limit: 1)
        let rest = try core.search("pen", sender: nil, after: PageAfter(receivedAt: first.hits[0].row.receivedAt, id: first.hits[0].id), limit: 50)
        #expect(rest.hits.map(\.id) == [19, 20])
        #expect(rest.senders.isEmpty)
        #expect(try core.search("   ", sender: nil, after: nil, limit: 50).hits.isEmpty)
    }

    @Test func filesAreFoundByNameSenderOrSubjectAndCanBeFetched() async throws {
        let all = try core.searchFilesPage("", sender: nil, after: nil, limit: 50)
        #expect(all.files.count == 7)
        #expect(all.senders.count > 1, "the first page counts the senders of every file")
        let receipt = try core.searchFilesPage("rece", sender: nil, after: nil, limit: 50).files
        #expect(receipt.map(\.file.name) == ["receipt-58213.pdf"])
        #expect(receipt.first?.nameMarks == [TextMark(start: 0, end: 4)])
        let hetzner = try core.searchFilesPage("hetzner", sender: nil, after: nil, limit: 50)
        #expect(hetzner.files.map(\.file.name) == ["R0048213.pdf", "R0047102.pdf"])
        #expect(hetzner.senders.map(\.count) == [2])
        let top = all.senders[0]
        let only = try core.searchFilesPage("", sender: top.email.uppercased(), after: nil, limit: 50)
        #expect(only.files.count == top.count)
        #expect(only.files.allSatisfy { $0.row.senderEmail.caseInsensitiveCompare(top.email) == .orderedSame })
        let next = try core.searchFilesPage("", sender: nil, after: PageAfter(receivedAt: all.files[0].row.receivedAt, id: all.files[0].id), limit: 50)
        #expect(next.files.count == 6)
        #expect(next.senders.isEmpty)

        let heard = Mutex<[(Int64, FileOutcome)]>([])
        core.start(onChange: {}, onState: { _ in }, onArrival: { _ in }, onFile: { id, outcome in heard.withLock { $0.append((id, outcome)) } },
                   onOutgoing: { _, _ in })
        let id = receipt[0].file.id
        #expect(try core.cachedFile(id: id) == nil)
        core.fetchFile(id: id)
        core.fetchFile(id: 999_999)
        core.settle()
        let got = heard.withLock { $0 }
        #expect(got.count == 2)
        guard case .ready(let url) = got[0].1 else { Issue.record("not fetched"); return }
        #expect(url.lastPathComponent == "receipt-58213.pdf")
        #expect(FileManager.default.fileExists(atPath: url.path))
        #expect(try core.cachedFile(id: id) == url)
        #expect(got[1].1 == .failed("That file is no longer there."))
        core.stop()
    }

    @Test func aReplyGoesOutFromTheAddressTheMailWasSentTo() throws {
        let toAlias = try core.replyDraft(id: 4)  // Meta, sent to facebook@mydomain.example
        #expect(toAlias.from == "facebook@mydomain.example")
        #expect(toAlias.fromIsArrival)
        #expect(toAlias.to == ["case@support.meta.example"])
        #expect(toAlias.subject == "Re: About your ad account review")
        #expect(try core.replyDraft(id: 2).subject == "Re: Load test window on Thursday")
        #expect(try core.replyDraft(id: 19).to == ["support@penstore.example"])
        let choices = try core.senders()
        #expect(choices.addresses.prefix(4).map(\.kind) == [.account, .account, .account, .account])
        #expect(choices.addresses.contains { $0.address == "booking@mydomain.example" && $0.kind == .arrival })
        #expect(choices.domains == ["mydomain.example"])
    }

    @Test func aSendWaitsOutItsDelayCanBeCancelledAndGoesOnce() throws {
        let heard = Mutex<[(Int64, OutgoingState)]>([])
        core.start(onChange: {}, onState: { _ in }, onArrival: { _ in }, onFile: { _, _ in },
                   onOutgoing: { id, state in heard.withLock { $0.append((id, state)) } })
        var draft = Draft.new
        #expect(throws: FakeMailCore.FakeError.invalid("Choose who this is from first.")) { try core.send(draft, delay: 10) }
        draft.from = "shop@mydomain.example"
        #expect(throws: FakeMailCore.FakeError.invalid("Add who it is to.")) { try core.send(draft, delay: 10) }
        draft.to = ["friend@example.org"]
        let kept = try core.send(draft, delay: 3600)
        let cancelled = try core.send(draft, delay: 3600)
        #expect(try core.cancelOutgoing(id: cancelled))
        #expect(try !core.cancelOutgoing(id: cancelled))
        core.releaseOutgoing()
        core.releaseOutgoing()
        // Sent through the account the core picked for its From.
        var went = draft
        went.account = "me@mydomain.example"
        #expect(core.sentDrafts == [went])
        #expect(heard.withLock { $0.map(\.0) } == [kept])
        #expect(try !core.cancelOutgoing(id: kept), "already sent")
        #expect(core.outgoingState(cancelled) == .cancelled)
        core.stop()
    }

    @Test func unsubscribingErasesAtOnceAndOnlyWhenTrustworthy() throws {
        #expect(throws: FakeMailCore.FakeError.invalid("No trustworthy unsubscribe for this sender.")) {
            try core.unsubscribe(id: 11, delay: 10)
        }
        #expect(throws: (any Error).self) { try core.unsubscribe(id: 1, delay: 10) }
        let id = try core.unsubscribe(id: 10, delay: 3600)
        #expect(core.snapshot(of: 10)?.place == .trash)
        // Taking it back: the unsubscribe is cancelled and the message goes back to Junk.
        #expect(try core.cancelOutgoing(id: id))
        try core.apply(.junk, to: [10])
        core.releaseOutgoing()
        #expect(core.unsubscribed.isEmpty)
        #expect(core.snapshot(of: 10)?.place == .junk)
        _ = try core.unsubscribe(id: 14, delay: 0)
        core.releaseOutgoing()
        #expect(core.unsubscribed == [14])
    }
}
