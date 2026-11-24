import Foundation

// Downloading files: the fake writes a small stand-in file into a folder
// of its own under the temporary directory and reports it as the core
// would, on its own queue.
extension FakeMailCore {
    public func fetchFile(id: Int64) {
        noteMainThread("fetchFile")
        queue.async { [weak self] in
            guard let self else { return }
            let (file, onFile) = self.state.withLock { s -> (MailFile?, (@Sendable (Int64, FileOutcome) -> Void)?) in
                s.fetches.append(id)
                return (s.messages.values.flatMap(\.files).first { $0.id == id }, s.onFile)
            }
            guard let file else {
                onFile?(id, .failed("That file is no longer there."))
                return
            }
            let dir = FileManager.default.temporaryDirectory
                .appendingPathComponent("doormat-fake-\(self.store)", isDirectory: true)
                .appendingPathComponent(String(id), isDirectory: true)
            let url = dir.appendingPathComponent(file.name.isEmpty ? "file" : file.name)
            do {
                try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
                try Data("Stand-in for \(file.name)\n".utf8).write(to: url)
                self.state.withLock { $0.cached[id] = url }
                onFile?(id, .ready(url))
            } catch {
                onFile?(id, .failed("The file could not be saved: \(error.localizedDescription)"))
            }
        }
    }

    public func cachedFile(id: Int64) throws -> URL? {
        noteMainThread("cachedFile")
        return state.withLock { $0.cached[id] }
    }

    /// Every attachment id asked for with `fetchFile`, in order.
    var fetches: [Int64] { state.withLock { $0.fetches } }
}
