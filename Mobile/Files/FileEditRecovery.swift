import CryptoKit
import DispatchCore
import Foundation

/// Unsaved text of files edited on this device, kept while the app may be ended without a chance to ask: written as the
/// app leaves the screen or the editor goes, offered when the file is opened again, gone once saved or discarded. One file
/// per edited file (`file-edits/<host>/<sha256 of the path>.json`): private (0600), out of backups, readable only while
/// the device is unlocked. A host's go with the host, all of them on Remove all data, and any after `lifetime`.
@MainActor final class FileEditRecovery {
    struct Saved: Codable, Equatable {
        var version = 1
        let path: String
        let text: String
        let format: FileTextFormat
        /// The version of the file the text was edited from; nil for one that was to be made again.
        let edited: FileRevision?
        let date: Date
    }

    static let shared = FileEditRecovery()
    static let lifetime: TimeInterval = 30 * 24 * 60 * 60

    let directory: URL

    init(directory: URL = Home.support.appendingPathComponent("file-edits", isDirectory: true)) {
        self.directory = directory
    }

    private func file(_ host: UUID, _ path: String) -> URL {
        let name = SHA256.hash(data: Data(path.utf8)).map { String(format: "%02x", $0) }.joined()
        return directory.appendingPathComponent(host.uuidString, isDirectory: true).appendingPathComponent(name + ".json")
    }

    /// Written before this returns: the app may be suspended right after.
    func save(_ saved: Saved, host: UUID) {
        guard let data = try? JSONEncoder().encode(saved) else { return }
        try? PrivateFile.write(data, to: file(host, saved.path), excludedFromBackup: true, unreadableWhileLocked: true)
    }

    func load(host: UUID, path: String) -> Saved? {
        guard let data = try? Data(contentsOf: file(host, path)), let saved = try? JSONDecoder().decode(Saved.self, from: data),
              saved.version == 1, saved.path == path else { return nil }
        guard System.date().timeIntervalSince(saved.date) < Self.lifetime else {
            remove(host: host, path: path)
            return nil
        }
        return saved
    }

    func remove(host: UUID, path: String) { try? FileManager.default.removeItem(at: file(host, path)) }
    func remove(host: UUID) { try? FileManager.default.removeItem(at: directory.appendingPathComponent(host.uuidString)) }
    func removeAll() { try? FileManager.default.removeItem(at: directory) }
}
