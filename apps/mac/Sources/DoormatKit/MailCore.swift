import Foundation

public enum Place: Sendable { case inbox, junk, archive, trash, sent, other }
public struct MailRow: Identifiable, Equatable, Sendable {
  public var id: Int64            // the row's newest message
  public var ids: [Int64]         // every message the row stands for (one, for now)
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
}
public struct MailLink: Equatable, Sendable { public var start: Int; public var end: Int; public var url: String }  // UTF-8 byte range in Letter.text
public struct MailFile: Equatable, Sendable { public var name: String; public var mimeType: String; public var size: Int64 }
public struct Letter: Equatable, Sendable {
  public var row: MailRow
  public var to: [String]
  public var deliveredTo: String?
  public var text: String         // the readable text
  public var links: [MailLink]
  public var files: [MailFile]
  public var needsOriginal: Bool  // image-only mail: the text cannot stand in for it
}
public enum MailAction: Equatable, Sendable { case putAway, erase, restore, junk, setSeen(Bool), setFlagged(Bool) }  // junk: back to Junk (takes back a rescue or a junk erase)
public struct Counts: Equatable, Sendable { public var inbox: Int; public var junkUnseen: Int }
public struct SyncState: Equatable, Sendable { public var busy: Bool; public var lastSuccess: Date?; public var error: String? }
public struct CatchUp: Equatable, Sendable { public var rows: [MailRow]; public var counts: Counts }  // one consistent read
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
  // Callbacks arrive on a background thread. onArrival: mail that reached the
  // inbox and deserves announcing, after a pass, newest first, all of a pass in
  // one call (an account's first sync reports its recent unread inbox mail as
  // one batch); delivered again on later passes until acknowledged.
  func start(onChange: @escaping @Sendable () -> Void, onState: @escaping @Sendable (SyncState) -> Void,
             onArrival: @escaping @Sendable ([MailRow]) -> Void)
  func syncNow()
  func stop()
}

extension MailCore {
  /// Starts the sync without listening for arrivals (tests, tools).
  public func start(onChange: @escaping @Sendable () -> Void, onState: @escaping @Sendable (SyncState) -> Void) {
    start(onChange: onChange, onState: onState, onArrival: { _ in })
  }
}
