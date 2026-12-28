import Foundation

public enum Place: Sendable { case inbox, junk, archive, trash, sent, other }
public struct MailRow: Identifiable, Equatable, Sendable {
  public var id: Int64            // the row's newest message
  public var ids: [Int64]         // every message the row stands for: this one, and its copies in the owner's other accounts
  public var account: String      // the account's address
  public var senderName: String   // display name, or the address when there is none
  public var senderEmail: String
  public var subject: String
  public var preview: String      // one line
  public var receivedAt: Date
  public var seen: Bool
  public var flagged: Bool
  public var hasAttachment: Bool
  public var place: Place
  public var code: String? = nil  // a one-time code found in the message, ready to paste
  public var until: Date? = nil   // the day it is good until (00:00 UTC of that date; format in UTC); nil once over
  public var junkWhy: String? = nil  // junk: the row's reason line, "Gmail: SPF pass"
  public var canUnsubscribe: Bool = false  // junk: a trustworthy one-click unsubscribe exists
  public var accountID: Int64 = 1        // the account's id: small, never reused; its address's colour
  public var fileName: String? = nil     // its first file's name
  public var link: LinkChip? = nil       // its one useful link; only on the catch-up list's inbox rows, never on junk
  public var copyKey: String? = nil      // the same only for copies of one mail in two accounts; never on junk
}
public struct MailLink: Equatable, Sendable { public var start: Int; public var end: Int; public var url: String }  // UTF-8 byte range in Letter.text
public struct MailFile: Equatable, Sendable { public var name: String; public var mimeType: String; public var size: Int64; public var id: Int64 = 0 }  // id: for fetchFile/cachedFile
public struct Letter: Equatable, Sendable {
  public var row: MailRow
  public var to: [String]
  public var deliveredTo: String?
  public var text: String         // the readable text
  public var links: [MailLink]
  public var files: [MailFile]
  public var needsOriginal: Bool  // image-only mail: the text cannot stand in for it
  public var cc: [String] = []
  public var replyTo: [String] = []   // a reply goes to these, else to the sender
  public var reasons: [String] = []   // junk: every reason, in order
  public var reasonSource: String? = nil  // junk: who judged it ("Gmail", "Stalwart")
}
// junk: back to Junk (takes back a rescue or a junk erase). pin: flagged and off the mat in one
// transaction; takeDown: unflagged and put away in one transaction.
public enum MailAction: Equatable, Sendable { case putAway, erase, restore, junk, setSeen(Bool), setFlagged(Bool), pin, takeDown }
public struct Counts: Equatable, Sendable { public var inbox: Int; public var junkUnseen: Int }
public struct SyncState: Equatable, Sendable { public var busy: Bool; public var lastSuccess: Date?; public var error: String? }
public struct CatchUp: Equatable, Sendable { public var rows: [MailRow]; public var counts: Counts }  // one consistent read
// The board: dated pins soonest first, then undated newest first; junk counts all junk, seen or not.
public struct Board: Equatable, Sendable { public var dated: [MailRow]; public var undated: [MailRow]; public var counts: Counts; public var junk: Int }
public struct TextMark: Equatable, Hashable, Sendable { public var start: Int; public var end: Int }  // UTF-8 byte range of its text
public struct PageAfter: Equatable, Sendable { public var receivedAt: Date; public var id: Int64 }  // the last row of the page before
public struct SearchHit: Identifiable, Equatable, Sendable {
  public var row: MailRow
  public var hit: String              // the first line with a match, else the first line
  public var hitMarks: [TextMark]
  public var subjectMarks: [TextMark]
  public var senderMarks: [TextMark]  // in row.senderName
  public var link: LinkChip? = nil    // the message's one useful link ("Track parcel"), when it has one
  public var id: Int64 { row.id }
}
public struct LinkChip: Equatable, Sendable { public var label: String; public var url: String }
public struct SenderCount: Equatable, Sendable { public var name: String; public var email: String; public var count: Int }  // "Only from" chips
public struct SearchPage: Equatable, Sendable { public var hits: [SearchHit]; public var senders: [SenderCount] }  // senders: first page only, top 4
public struct FileRow: Identifiable, Equatable, Sendable {
  public var file: MailFile
  public var row: MailRow
  public var nameMarks: [TextMark]
  public var id: Int64 { file.id }
}
public struct FilePage: Equatable, Sendable { public var files: [FileRow]; public var senders: [SenderCount] }  // senders: first page only, top 4
public struct Draft: Equatable, Sendable {
  public var replyTo: Int64?        // the message replied to; nil for a new email
  public var from: String?          // nil until chosen
  public var fromIsArrival: Bool    // from is the address the replied message was sent to
  public var to: [String]
  public var subject: String
  public var text: String
  public var files: [URL]           // attached files, by path
  public var account: String? = nil // the sending account's address: a reply's receiving account unless it cannot send as from; nil: whichever sends from
}
// A send that did not go out (failed, may not have been sent, taken back) whose draft the window has not taken back:
// the draft as queued (its files are copies kept in the outbox), and why (nil when taken back).
public struct UnfinishedDraft: Equatable, Sendable { public var id: Int64; public var draft: Draft; public var reason: String? }
// The draft on screen, kept by the core so a quit or a crash never loses it: as typed (a reply's account is the
// account that received it), and the unfinished send it came back from, if any.
public struct SavedDraft: Equatable, Sendable { public var draft: Draft; public var entry: Int64? }
public enum SenderKind: Equatable, Sendable { case account, identity, arrival }
public struct SenderAddress: Equatable, Sendable { public var address: String; public var account: String; public var kind: SenderKind; public var accountID: Int64 = 1 }
public struct SenderChoices: Equatable, Sendable { public var addresses: [SenderAddress]; public var domains: [String] }  // any name @ a domain
public enum OutgoingState: Equatable, Sendable { case sent, failed(String), cancelled }
public enum FileOutcome: Equatable, Sendable { case ready(URL), failed(String) }
public protocol MailCore: AnyObject, Sendable {
  func catchUp(limit: Int) throws -> [MailRow]   // inbox newest first, then UNSEEN junk newest first
  func counts() throws -> Counts
  func catchUpSnapshot(limit: Int) throws -> CatchUp   // catchUp and counts from one read, so they always agree
  func letter(id: Int64) throws -> Letter
  func row(id: Int64) throws -> MailRow?   // the current state of one message; nil when it is gone
  func apply(_ action: MailAction, to ids: [Int64]) throws   // commits locally and returns at once; all or nothing
  func putAwayIfWaiting(id: Int64) throws -> MailRow?   // puts away only if in the inbox at that instant; the row as it was, nil when nothing was done
  func acknowledgeArrivals(ids: [Int64])   // announced: no longer delivered by onArrival (a failed write means they come again)
  func storeID() -> String   // the store's identity, kept in each notification
  func junk(limit: Int) throws -> [MailRow]   // every junk message, seen or not, newest first ("Junk again")
  func board(limit: Int) throws -> Board
  // Every word matches the start of a word, erased mail left out, newest first; only from `sender` when given.
  func search(_ query: String, sender: String?, after: PageAfter?, limit: Int) throws -> SearchPage
  // Files whose name, sender or subject match (every file for an empty query); only from `sender` when given.
  func searchFilesPage(_ query: String, sender: String?, after: PageAfter?, limit: Int) throws -> FilePage
  func fetchFile(id: Int64)   // download into the cache; onFile reports it
  func cachedFile(id: Int64) throws -> URL?
  func replyDraft(id: Int64) throws -> Draft
  func senders() throws -> SenderChoices
  // Queued for after `delay`; the outbox id. The core picks the account from From and the receiving account.
  // replacing: the unfinished send this draft came back from, let go in the same transaction (refused when it is
  // itself on its way); clearsSavedDraft: the saved draft goes in the same transaction.
  func send(_ draft: Draft, delay: TimeInterval, replacing: Int64?, clearsSavedDraft: Bool) throws -> Int64
  func saveDraft(_ saved: SavedDraft?) throws   // the draft on screen (nil: none), in place of the one kept before
  func savedDraft() throws -> SavedDraft?
  func unsubscribe(id: Int64, delay: TimeInterval) throws -> Int64  // erases the junk now, unsubscribes after `delay`
  func cancelOutgoing(id: Int64) throws -> Bool   // false: already on its way or done; a send's draft is kept until discardOutgoing; an unsubscribe's message is back in Junk
  func unfinishedDrafts() throws -> [UnfinishedDraft]   // oldest first; reads the outbox folder
  func discardOutgoing(id: Int64) throws -> Bool   // the unfinished draft is back on screen and was sent again or closed: its kept files go
  func sendingAccount(from: String, preferring: String?) throws -> String?   // the account that sends `from`: `preferring` when it can
  // Callbacks arrive on a background thread. onArrival: mail that reached the
  // inbox and deserves announcing, after a pass, newest first, all of a pass in
  // one call (an account's first sync reports its recent unread inbox mail as
  // one batch); delivered again on later passes until acknowledged. onFile: a
  // fetchFile finished. onOutgoing: a queued send or unsubscribe ended.
  func start(onChange: @escaping @Sendable () -> Void, onState: @escaping @Sendable (SyncState) -> Void,
             onArrival: @escaping @Sendable ([MailRow]) -> Void, onFile: @escaping @Sendable (Int64, FileOutcome) -> Void,
             onOutgoing: @escaping @Sendable (Int64, OutgoingState) -> Void)
  func syncNow()
  func stop()
}

extension MailCore {
  /// Queues a draft that replaces nothing (tests, tools).
  public func send(_ draft: Draft, delay: TimeInterval) throws -> Int64 {
    try send(draft, delay: delay, replacing: nil, clearsSavedDraft: false)
  }

  /// Starts the sync without listening for arrivals (tests, tools).
  public func start(onChange: @escaping @Sendable () -> Void, onState: @escaping @Sendable (SyncState) -> Void) {
    start(onChange: onChange, onState: onState, onArrival: { _ in })
  }

  /// Starts the sync without listening for files or the outbox.
  public func start(onChange: @escaping @Sendable () -> Void, onState: @escaping @Sendable (SyncState) -> Void,
                    onArrival: @escaping @Sendable ([MailRow]) -> Void) {
    start(onChange: onChange, onState: onState, onArrival: onArrival, onFile: { _, _ in }, onOutgoing: { _, _ in })
  }
}
