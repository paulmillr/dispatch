import DispatchCore
import DispatchWire
import Foundation

/// What Files reads on a host (docs/ios.md, Files): one folder level and a window of a file (`GitSource.read`), and git
/// through the host's route (`GitQueries`), and the one thing it writes: a file edited or made here (`FileEditSource.save`),
/// with the host's Files & git switch. The phone's side of the Mac's `FilesSource`, without its copies. The helper's
/// (`HelperMobileFilesSource`) is the app's; the Spaces sample and tests bring their own.
protocol MobileFilesSource: FileEditSource {
    /// One level of the absolute folder `path`; `hidden` false leaves dot-names out at the source.
    func list(_ path: String, hidden: Bool) async throws -> FileListing
}

/// A host's files through the files part on its route (`FilesLink`). One command per call and never a retry; the
/// grant's `file.text` reads them, `file.write` saves them, `git.read` runs git (the host's Files & git switch, `HelperGrant`).
final class HelperMobileFilesSource: MobileFilesSource {
    let route: UInt64?
    /// The host's name, for the offline error ("mba2 is offline").
    let host: String
    var hostLabel: String? { host }

    init(route: UInt64, host: String) {
        self.route = route
        self.host = host
    }

    func list(_ path: String, hidden: Bool) async throws -> FileListing {
        try await part(path) { try await FilesLink.list($0, path: path, hidden: hidden) }
    }

    func read(_ path: String, offset: UInt64, length: UInt64?, revision: FileRevision?) async throws -> (data: Data, revision: FileRevision) {
        try await part(path) { try await FilesLink.read($0, path: path, offset: offset, length: length, revision: revision) }
    }

    func save(_ path: String, data: Data, expected: FileRevision?) async throws -> FileRevision {
        try await part(path) { try await FilesLink.save($0, path: path, data: data, expected: expected) }
    }

    /// One call on the route; its failure as Files words it.
    private func part<T>(_ path: String, _ call: (UInt64) async throws -> T) async throws -> T {
        do {
            guard let route else { throw FilesSourceError.offline(host) }
            return try await call(route)
        } catch {
            throw FilesSourceFailure.map(error, path: path, context: .mobile(host: host))
        }
    }
}
