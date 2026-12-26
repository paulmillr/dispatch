import DispatchCore
import DispatchLink
import Foundation

/// A host's files through its helper's files part (Dispatch/Helper/Files.swift): this Mac's helper for a local tab, the
/// host's route for a remote one. One request per call and never a retry: a failed write or an unanswered commit may have
/// happened, and only the caller knows whether repeating is safe.
final class HelperFilesSource: FilesSource, Sendable {
    let endpoint: FilesEndpoint
    let home: String?
    let hostLabel: String?
    /// The connection's grant has Files without Edit and copy in files: copies into this host are refused before they start.
    let readOnly: Bool

    init(endpoint: FilesEndpoint, home: String?, hostLabel: String?, readOnly: Bool = false) {
        self.endpoint = endpoint
        self.home = home
        self.hostLabel = hostLabel
        self.readOnly = readOnly
    }

    // MARK: Bounds

    /// How long a remote call may take before it is reported as uncertain. Local calls have no bound: this
    /// Mac's helper answers or exits, and a stalled disk is not something a timeout fixes.
    enum Bound {
        /// Listing, summaries, opening, aborting and dropping transfers.
        case quick
        /// Moving this many bytes over the connection: 10 s, and 1 s more per 64 KiB (a link of 64 KiB/s still
        /// makes it), at most 10 minutes.
        case bytes(UInt64)
        /// Packing or extracting a whole tree: as long as it takes. Timing out would only report a pack that is
        /// still running, or a commit still moving entries in, as failed; a host that went away ends the
        /// connection, and with it the call.
        case job

        /// The timer's name in recordings: one per kind, so a replay matches whatever the byte count was.
        var name: String {
            switch self {
            case .quick: "files.quick"
            case .bytes: "files.bytes"
            case .job: "files.job"
            }
        }

        var duration: Duration? {
            switch self {
            case .quick: .seconds(10)
            case .bytes(let count): .seconds(10 + Int64(min(count / (64 << 10), 590)))
            case .job: nil
            }
        }
    }

    /// The route of this source's files and git parts; nil while its host's route is not open.
    var route: UInt64? { endpoint.route }

    // MARK: FilesSource

    /// One operation on the files part, its errors in the files views' words; a remote one has its bound (an uncertain
    /// outcome past it).
    private func part<R: Sendable>(_ path: String, _ bound: Bound, _ run: @escaping @Sendable (UInt64) async throws -> R) async throws -> R {
        let host = endpoint.isLocal ? nil : hostLabel ?? "The host"
        do {
            guard let route else { throw HelperFailure(code: "unavailable", message: "The host is not connected.") }
            guard !endpoint.isLocal, let duration = bound.duration else { return try await run(route) }
            return try await SSHTimeout.run(duration, bound.name) { try await run(route) }
        } catch { throw FilesSourceError(error, path: path, host: host) }
    }

    func list(_ path: String, hidden: Bool) async throws -> FileListing {
        try await part(path, .quick) { try await FilesLink.list($0, path: path, hidden: hidden) }
    }

    func summary(_ path: String) async throws -> FolderSummary {
        try await part(path, .quick) { try await FilesLink.summary($0, path: path) }
    }

    func read(_ path: String, offset: UInt64, length: UInt64?, revision: FileRevision?) async throws
        -> (data: Data, revision: FileRevision) {
        // To the end: the file's size is not known here, so the longest bound.
        try await part(path, .bytes(length ?? .max)) { try await FilesLink.read($0, path: path, offset: offset, length: length, revision: revision) }
    }

    func write(_ path: String, data: Data, mode: UInt32?, replace: Bool, parent: FileIdentity,
               replaced: FileIdentity?) async throws -> FileRevision {
        try await part(path, .bytes(UInt64(data.count))) {
            try await FilesLink.write($0, path: path, data: data, mode: mode, replace: replace, parent: parent, replaced: replaced)
        }
    }

    func save(_ path: String, data: Data, expected: FileRevision?) async throws -> FileRevision {
        try await part(path, .bytes(UInt64(data.count))) { try await FilesLink.save($0, path: path, data: data, expected: expected) }
    }

    func pack(transfer: String, base: String, paths: [String]) async throws -> PackedArchive {
        try await part(base, .job) { try await FilesLink.pack($0, transfer: transfer, base: base, paths: paths) }
    }

    func dropArchive(transfer: String) async throws {
        try await part(transfer, .quick) { try await FilesLink.drop($0, transfer: transfer) }
    }

    func openUnpack(transfer: String, target: String, policy: ConflictPolicy, names: [String], packed: PackedArchive, parent: FileIdentity,
                    replacements: [String: FileIdentity], stripExecutable: Bool) async throws -> UnpackTransfer {
        try await part(target, .quick) {
            try await FilesLink.unpack($0, transfer: transfer, target: target, policy: policy, names: names, packed: packed, parent: parent,
                                       replacements: replacements, stripExecutable: stripExecutable)
        }
    }

    func writeUnpack(transfer: String, data: Data) async throws -> UInt64 {
        try await part(transfer, .bytes(UInt64(data.count))) { try await FilesLink.append($0, transfer: transfer, data: data) }
    }

    func closeUnpack(transfer: String, commit: Bool) async throws -> UnpackResult {
        try await part(transfer, commit ? .job : .quick) { try await FilesLink.close($0, transfer: transfer, commit: commit) }
    }

    func createDirectory(_ path: String) async throws {
        try await part(path, .quick) { try await FilesLink.mkdir($0, path: path) }
    }

    func moveItem(_ path: String, to target: String) async throws {
        // A refusal names what is there.
        try await part(target, .quick) { try await FilesLink.move($0, from: path, to: target) }
    }

    func removeItem(_ path: String) async throws {
        try await part(path, .quick) { try await FilesLink.remove($0, path: path) }
    }
}

/// Sources other code asks for without a tab: this Mac's files.
enum FilesSources {
    @MainActor private static var shared: HelperFilesSource?

    /// This Mac's helper, one instance for every caller (the resolver hands the same one to local tabs).
    @MainActor static func local() -> any FilesSource { localSource() }

    @MainActor static func localSource() -> HelperFilesSource {
        if let shared { return shared }
        let source = HelperFilesSource(endpoint: .local, home: System.home.path, hostLabel: nil)
        shared = source
        return source
    }
}
