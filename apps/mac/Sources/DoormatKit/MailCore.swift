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
  func apply(_ action: MailAction, to ids: [Int64]) throws   // commits locally and returns at once; all or nothing
  func start(onChange: @escaping @Sendable () -> Void, onState: @escaping @Sendable (SyncState) -> Void)   // callbacks arrive on a background thread
  func syncNow()
  func stop()
}
