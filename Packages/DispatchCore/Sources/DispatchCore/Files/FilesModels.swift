import DispatchLink
import Foundation

// The contract between the files views, the per-tab session and the sources that list, read and copy
// files on a host. A source is the helper on that host; tests use an in-memory one.

/// What git reads go through: the host's route (its git part), a file read on it for untracked files, and the host's
/// name for the errors (nil: this Mac). The Mac's files sources and the phone's are ones.
public protocol GitSource: AnyObject, Sendable {
    var route: UInt64? { get }
    var hostLabel: String? { get }
    func gitRoot(_ path: String) throws -> String
    func read(_ path: String, offset: UInt64, length: UInt64?, revision: FileRevision?) async throws
        -> (data: Data, revision: FileRevision)
}

public extension GitSource {
    func gitRoot(_ path: String) throws -> String { path }
}

/// What the helper reports for an entry (`FileKind` on the wire).
public enum FileEntryKind: String, Codable, Hashable, Sendable {
    case file, directory, symlink, other
}

/// A filesystem object's stable identity for one operation. It binds copy authorization to the
/// directory and conflicting entry the user actually saw.
public struct FileIdentity: Hashable, Sendable, Codable {
    public var device: UInt64
    public var inode: UInt64

    public init(device: UInt64, inode: UInt64) {
        self.device = device
        self.inode = inode
    }
}

/// One row of a listing as `files.list` returns it. `size` and `modified` describe the entry itself (a
/// symlink's own metadata); `targetKind` is what a symlink points at, nil when it dangles.
public struct FileEntry: Hashable, Sendable, Identifiable {
    public var name: String
    public var kind: FileEntryKind
    public var size: UInt64
    public var modified: Date?
    public var targetKind: FileEntryKind?
    public var identity: FileIdentity?

    public init(name: String, kind: FileEntryKind, size: UInt64, modified: Date? = nil, targetKind: FileEntryKind? = nil, identity: FileIdentity? = nil) {
        self.name = name
        self.kind = kind
        self.size = size
        self.modified = modified
        self.targetKind = targetKind
        self.identity = identity
    }

    public var id: String { name }
    public var isHidden: Bool { name.hasPrefix(".") }
    public var isDirectory: Bool { kind == .directory || (kind == .symlink && targetKind == .directory) }
    public var isRegularFile: Bool { kind == .file || (kind == .symlink && targetKind == .file) }
}

/// One level of a directory. Entries come in bytewise name order; the view sorts them.
public struct FileListing: Hashable, Sendable {
    public var path: String
    public var entries: [FileEntry]
    /// The helper's bound (100,000 entries or 4 MiB) cut the listing: `entries` are its first by name, not all.
    public var truncated: Bool
    public var identity: FileIdentity?

    public init(path: String, entries: [FileEntry], truncated: Bool, identity: FileIdentity? = nil) {
        self.path = path
        self.entries = entries
        self.truncated = truncated
        self.identity = identity
    }
}

public struct FolderSummary: Hashable, Sendable {
    public var files: UInt64
    public var folders: UInt64
    public var bytes: UInt64
    public var truncated: Bool

    public init(files: UInt64, folders: UInt64, bytes: UInt64, truncated: Bool) {
        self.files = files
        self.folders = folders
        self.bytes = bytes
        self.truncated = truncated
    }
}

/// The helper's `Metadata`: one version of a file, so a read spanning several requests fails with
/// `.changed` instead of mixing versions. The nanosecond stamps stay as the decimal strings the wire carries.
public struct FileRevision: Hashable, Sendable, Codable {
    public var kind: FileEntryKind
    public var size: UInt64
    public var device: UInt64
    public var inode: UInt64
    public var modifiedNs: String
    public var changedNs: String

    public init(kind: FileEntryKind, size: UInt64, device: UInt64, inode: UInt64, modifiedNs: String, changedNs: String) {
        self.kind = kind
        self.size = size
        self.device = device
        self.inode = inode
        self.modifiedNs = modifiedNs
        self.changedNs = changedNs
    }

    public var modified: Date? { Self.date(modifiedNs) }

    public static func date(_ nanoseconds: String) -> Date? {
        guard let value = Double(nanoseconds) else { return nil }
        return Date(timeIntervalSince1970: value / 1_000_000_000)
    }
}

/// What `files.pack` produced: an archive on the source host, to be read with `read` and dropped afterwards.
public struct PackedArchive: Hashable, Sendable {
    public var archive: String
    public var entries: UInt64
    public var files: UInt64
    public var folders: UInt64
    /// Uncompressed bytes in the archive.
    public var bytes: UInt64
    /// The archive's size on disk, the total a read of it will deliver.
    public var size: UInt64
    public var skipped: UInt64
    /// One kind per selected path in request order. Skipped paths have kind .other.
    public var kinds: [FileEntryKind]

    public init(archive: String, entries: UInt64, files: UInt64, folders: UInt64, bytes: UInt64, size: UInt64, skipped: UInt64,
                kinds: [FileEntryKind]) {
        self.kinds = kinds
        self.archive = archive
        self.entries = entries
        self.files = files
        self.folders = folders
        self.bytes = bytes
        self.size = size
        self.skipped = skipped
    }
}

public struct UnpackTransfer: Hashable, Sendable {
    public var transfer: String
    public var staging: String

    public init(transfer: String, staging: String) {
        self.transfer = transfer
        self.staging = staging
    }
}

public struct UnpackResult: Hashable, Sendable {
    public var entries: UInt64
    public var bytes: UInt64
    public var replaced: UInt64
    public var kept: UInt64
    public var skipped: UInt64

    public init(entries: UInt64, bytes: UInt64, replaced: UInt64, kept: UInt64, skipped: UInt64) {
        self.entries = entries
        self.bytes = bytes
        self.replaced = replaced
        self.kept = kept
        self.skipped = skipped
    }
}

/// How `files.unpack.close` treats a top-level name that already exists in the target.
public enum ConflictPolicy: String, Hashable, Sendable {
    case replace, keep, skip
}

public enum FilesEndpoint: Hashable, Sendable {
    case local
    case remote(SSHConnectionID)

    public var isLocal: Bool { self == .local }
}

public enum FilesSourceError: Error, Hashable, Sendable {
    case notFound(String)
    case permissionDenied(String)
    /// The system refused the read (`EPERM`, "Operation not permitted"), not the file's permissions: on a Mac, a place
    /// macOS guards (Files and Folders, Full Disk Access). `host` is the remote host's name; nil for this Mac.
    case privacyBlocked(String, host: String?)
    case notDirectory(String)
    /// The path is a folder where a file was asked for (the helper's `is_directory`): it is listed instead.
    case isDirectory(String)
    case changed(String)
    case exists(String)
    case limit(String)
    case busy(String)
    case unsupported(String)
    case offline(String)
    case cancelled
    case other(code: String, message: String)

    public var message: String {
        switch self {
        case .notFound(let path): "\(path) does not exist"
        case .permissionDenied(let path): "No permission to read \(path)"
        case .privacyBlocked(let path, let host?):
            // Over SSH a Mac cannot ask: one switch on that Mac allows it, and changing it needs its screen.
            "\(host) refuses to read \(FilesPath.name(path)) (Operation not permitted). If it is a Mac, allow it there: "
                + "System Settings › General › Sharing › Remote Login ⓘ › Allow full disk access for remote users"
        case .privacyBlocked(let path, nil):
            "macOS refuses to let Dispatch read \(FilesPath.name(path)). Allow it in System Settings › Privacy & Security › "
                + "Files and Folders, or Full Disk Access"
        case .notDirectory(let path): "\(path) is not a folder"
        case .isDirectory(let path): "\(path) is a folder"
        case .changed(let path): "\(path) changed while reading"
        case .exists(let path): "\(path) already exists"
        case .limit(let detail): detail
        case .busy(let detail): detail
        case .unsupported(let detail): detail
        case .offline(let host): "\(host) is offline"
        case .cancelled: "Cancelled"
        case .other(_, let message): message
        }
    }
}

/// Lists, reads and copies files on one host. Paths are absolute on that host. Implementations are the
/// helper on that host (`HelperFilesSource`) and the tests' in-memory tree (`FakeFilesSource`).
public protocol FilesSource: FileEditSource {
    var endpoint: FilesEndpoint { get }
    /// The account's home on that host: the default root and the `~` of the crumbs.
    var home: String? { get }
    /// The host's short name ("homelab"; the crumbs add the colon); nil on this Mac.
    var hostLabel: String? { get }
    /// Nothing may be edited or copied in: the host's grant has Files without Edit and copy in files. This Mac's files
    /// never are.
    var readOnly: Bool { get }

    /// One level. `hidden` false omits dot-names at the source.
    func list(_ path: String, hidden: Bool) async throws -> FileListing
    /// A bounded walk below a folder.
    func summary(_ path: String) async throws -> FolderSummary
    /// `length` nil reads to the end. A `revision` from an earlier window makes a changed file fail with `.changed`.
    func read(_ path: String, offset: UInt64, length: UInt64?, revision: FileRevision?) async throws
        -> (data: Data, revision: FileRevision)
    /// One whole small file, written to a temporary name beside the target and renamed into place.
    func write(_ path: String, data: Data, mode: UInt32?, replace: Bool, parent: FileIdentity,
               replaced: FileIdentity?) async throws -> FileRevision
    /// Packs `paths` (absolute, inside `base`) into a temporary tar.zst on that host, named relative to `base`.
    func pack(transfer: String, base: String, paths: [String]) async throws -> PackedArchive
    /// Removes a packed archive, or marks a running pack so its archive is removed when it completes.
    func dropArchive(transfer: String) async throws
    /// Opens a staging folder beside `target` for an archive to arrive in. `names` are the archive's top-level
    /// names (the dragged items' own names, before any keep-both numbering): the helper refuses an archive that
    /// holds any other, so a host answering for the source cannot plant a name the user never dragged.
    /// `stripExecutable`: the files land without execute permission.
    func openUnpack(transfer: String, target: String, policy: ConflictPolicy, names: [String], packed: PackedArchive, parent: FileIdentity,
                    replacements: [String: FileIdentity], stripExecutable: Bool) async throws -> UnpackTransfer
    /// Appends archive bytes; returns the bytes staged so far.
    func writeUnpack(transfer: String, data: Data) async throws -> UInt64
    /// Extracts and moves the archive's entries into the target (`commit`), or removes the staging folder.
    func closeUnpack(transfer: String, commit: Bool) async throws -> UnpackResult
    /// A folder and the parents it lacks; one that is there stays. With `moveItem` and `removeItem` the file promise's
    /// steps on this Mac: its copies arrive in a folder of their own, then each goes where the destination named it.
    func createDirectory(_ path: String) async throws
    /// `path` to `target`, where nothing may be (`.exists`): to another volume a copy, then the original removed.
    func moveItem(_ path: String, to target: String) async throws
    /// A file, or a folder with everything in it.
    func removeItem(_ path: String) async throws
}

public extension FilesSource {
    var readOnly: Bool { false }
    /// Only the helper's sources reach a git part.
    var route: UInt64? { nil }
}

/// The two tabs of files mode: Files and Commits (whose first row is the uncommitted changes).
public enum FilesTab: String, Codable, Hashable, Sendable, CaseIterable {
    case files, commits

    /// A saved tab's name: the Review tab, which showed the uncommitted changes, comes back as Commits.
    public init?(saved: String) {
        if saved == "changes" { self = .commits } else { self.init(rawValue: saved) }
    }

    public init(from decoder: any Decoder) throws {
        let saved = try decoder.singleValueContainer().decode(String.self)
        guard let tab = FilesTab(saved: saved) else {
            throw DecodingError.dataCorrupted(.init(codingPath: decoder.codingPath, debugDescription: "No files tab \(saved)"))
        }
        self = tab
    }

    /// The tab's automatic name while files shows, on the Mac and the phone alike (it stands where the agent's
    /// conversation title would; a name the user gave still wins). Files: the open file with its folder
    /// (`auth/token.ts`, `~/notes.md`, `/etc`'s `/hosts`), else the folder browsed (`api`, `~`, `/`). Commits: the open
    /// commit's subject, shortened, else "Commits" and the branch. Nil when there is nothing to say yet (no folder known):
    /// the tab keeps its usual name.
    public func tabName(file: String?, folder: String?, home: String?, branch: String?, commit: String?) -> String? {
        func named(_ path: String) -> String {
            if path == "/" { return "/" }
            if let home, path == home { return "~" }
            return (path as NSString).lastPathComponent
        }
        func titled(_ word: String) -> String { branch.map { "\(word) \($0)" } ?? word }
        switch self {
        case .files:
            if let file, !file.isEmpty, file != "/" {
                let parent = (file as NSString).deletingLastPathComponent
                let name = (file as NSString).lastPathComponent
                return parent == "/" ? "/" + name : named(parent) + "/" + name
            }
            return folder.flatMap { $0.isEmpty ? nil : named($0) }
        case .commits:
            let subject = commit?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            guard !subject.isEmpty else { return titled("Commits") }
            return subject.count > 48 ? String(subject.prefix(47)).trimmingCharacters(in: .whitespaces) + "…" : subject
        }
    }
}

public enum FilesSort: String, Codable, Hashable, Sendable, CaseIterable {
    case name, modified, size
}

/// One loaded (or loading, or failed) directory level, keyed by absolute path in `FilesSession.listings`.
public struct FileListingState: Sendable {
    public var listing: FileListing?
    public var loadedAt: Date?
    public var error: FilesSourceError?
    public var loading: Bool

    public init(listing: FileListing? = nil, loadedAt: Date? = nil, error: FilesSourceError? = nil, loading: Bool = false) {
        self.listing = listing
        self.loadedAt = loadedAt
        self.error = error
        self.loading = loading
    }

    public var entries: [FileEntry] { listing?.entries ?? [] }
}

public extension FilesSourceError {
    /// The helper's codes as the files views word them. `path` names what the request was about; `host` is the
    /// remote host's name, nil on this Mac (whose helper going away is a failure, not the host going offline).
    init(_ error: any Error, path: String, host: String?) { self = Self.helper(error, path: path, host: host) }

    private static func helper(_ error: any Error, path: String, host: String?) -> FilesSourceError {
        if let error = error as? FilesSourceError { return error }
        if error is CancellationError { return .cancelled }
        // SSHTimeout's own failure: the request may still complete on the host.
        if let timeout = error as? ShownFailure { return .other(code: "uncertain", message: timeout.message) }
        return FilesSourceFailure.map(error, path: path, context: .desktop(host: host))
    }
}

/// Whether a path may be typed or pasted into a shell as POSIX single-quoted text (`'…'`, an embedded quote as `'\''`),
/// one rule for Open in Terminal (iPhone), cd Here and Copy scp Command (Mac). That quoting is right only for a POSIX
/// shell; in fish a backslash escapes inside single quotes, so `'\''` does not close the string where meant, and nu,
/// pwsh, elvish, xonsh and csh read quotes their own ways. So: a known POSIX shell takes any path without control
/// characters; any other shell, or one not known, only a path with no `'` and no `\` either, which every one of them
/// reads literally inside single quotes. A name a repository chose never becomes a command.
public enum ShellPathTyping {
    /// The shells whose single quotes `quoted` is written for (a login shell's leading "-" aside).
    public static let posix: Set<String> = ["sh", "bash", "zsh", "dash", "ksh"]

    public static func isPOSIX(_ shell: String?) -> Bool {
        guard var name = shell else { return false }
        if name.hasPrefix("-") { name.removeFirst() }
        return posix.contains((name as NSString).lastPathComponent)
    }

    /// C0 and C1 controls, DEL and the Unicode line separators: a line editor acts on them, a paste strips them.
    public static func hasControlCharacters(_ text: String) -> Bool {
        text.unicodeScalars.contains { $0.value < 0x20 || (0x7F...0x9F).contains($0.value) || $0 == "\u{2028}" || $0 == "\u{2029}" }
    }

    /// Whether `path` may be typed into `shell` (its program's name; nil: not known) as `quoted(path)`.
    public static func typable(_ path: String, shell: String?) -> Bool {
        !hasControlCharacters(path) && (isPOSIX(shell) || !path.contains(where: { $0 == "'" || $0 == "\\" }))
    }

    public static func quoted(_ path: String) -> String { "'" + path.replacingOccurrences(of: "'", with: #"'\''"#) + "'" }
}
