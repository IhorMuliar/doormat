import CoreServices
import Foundation

/// Copies a fetched file into a folder (the owner's Downloads) under its
/// own name, never over a file already there: "receipt.pdf", then
/// "receipt 2.pdf", "receipt 3.pdf", as the Finder numbers copies.
///
/// The saved file carries the quarantine attribute (agent "Doormat", type
/// other download), as a browser's downloads do, so Gatekeeper treats it as
/// downloaded content: an app or script from a mail cannot be opened
/// without the system's check and warning. A copy that cannot be marked is
/// removed again and the save fails.
public enum Downloads {
    /// The agent named in the quarantine attribute.
    public static let quarantineAgent = "Doormat"
    /// The owner's Downloads folder.
    public static var folder: URL {
        FileManager.default.urls(for: .downloadsDirectory, in: .userDomainMask).first
            ?? FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Downloads", isDirectory: true)
    }

    /// Copies `source` into `folder` as `name` (made safe for a file name),
    /// numbered when that name is taken. Returns where it went.
    public static func save(_ source: URL, named name: String, into folder: URL) throws -> URL {
        let fm = FileManager.default
        try fm.createDirectory(at: folder, withIntermediateDirectories: true)
        let safe = safeName(name.isEmpty ? source.lastPathComponent : name)
        let ext = (safe as NSString).pathExtension
        let stem = ext.isEmpty ? safe : (safe as NSString).deletingPathExtension
        for n in 1...10_000 {
            let candidate = n == 1 ? safe : (ext.isEmpty ? "\(stem) \(n)" : "\(stem) \(n).\(ext)")
            let target = folder.appendingPathComponent(candidate, isDirectory: false)
            if fm.fileExists(atPath: target.path) { continue }
            do {
                // copyItem refuses to replace an existing file, so a file
                // that appeared since the check is not overwritten either.
                try fm.copyItem(at: source, to: target)
            } catch CocoaError.fileWriteFileExists {
                continue
            }
            do {
                try quarantine(target)
            } catch {
                try? fm.removeItem(at: target)
                throw error
            }
            return target
        }
        throw CocoaError(.fileWriteFileExists)
    }

    /// Marks a file as downloaded by Doormat.
    static func quarantine(_ url: URL) throws {
        var values = URLResourceValues()
        values.quarantineProperties = [
            kLSQuarantineAgentNameKey as String: quarantineAgent,
            kLSQuarantineTypeKey as String: kLSQuarantineTypeOtherDownload as String,
            kLSQuarantineTimeStampKey as String: Date(),
        ]
        var marked = url
        try marked.setResourceValues(values)
    }

    /// No folder separators, no leading dot (a hidden file), no control
    /// characters, at most 255 bytes.
    static func safeName(_ name: String) -> String {
        var s = String(name.unicodeScalars.map { scalar -> Character in
            if scalar == "/" || scalar == ":" || CharacterSet.controlCharacters.contains(scalar) { return "-" }
            return Character(scalar)
        })
        while s.hasPrefix(".") { s.removeFirst() }
        s = s.trimmingCharacters(in: .whitespaces)
        if s.isEmpty { s = "file" }
        while s.utf8.count > 255 {
            let ext = (s as NSString).pathExtension
            let stem = (s as NSString).deletingPathExtension
            if stem.isEmpty || ext.utf8.count > 200 { s.removeLast(); continue }
            s = String(stem.dropLast()) + "." + ext
        }
        return s
    }
}
