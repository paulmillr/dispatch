import DispatchLink
import Foundation

// The contract between the files views, the per-tab session and the sources that list, read and copy
// files on a host. A source is the helper on that host; tests use an in-memory one.

/// What the helper reports for an entry (`FileKind` on the wire).
enum FileEntryKind: String, Codable, Hashable, Sendable {
    case file, directory, symlink, other
}

/// A filesystem object's stable identity for one operation. It binds copy authorization to the
/// directory and conflicting entry the user actually saw.
struct FileIdentity: Hashable, Sendable, Codable {
    var device: UInt64
    var inode: UInt64
}

/// One row of a listing as `files.list` returns it. `size` and `modified` describe the entry itself (a
/// symlink's own metadata); `targetKind` is what a symlink points at, nil when it dangles.
struct FileEntry: Hashable, Sendable, Identifiable {
    var name: String
    var kind: FileEntryKind
    var size: UInt64
    var modified: Date?
    var targetKind: FileEntryKind?
    var identity: FileIdentity? = nil

    var id: String { name }
    var isHidden: Bool { name.hasPrefix(".") }
    var isDirectory: Bool { kind == .directory || (kind == .symlink && targetKind == .directory) }
    var isRegularFile: Bool { kind == .file || (kind == .symlink && targetKind == .file) }
}

/// One level of a directory. Entries come in bytewise name order; the view sorts them.
struct FileListing: Hashable, Sendable {
    var path: String
    var entries: [FileEntry]
    /// The helper's bound (100,000 entries or 4 MiB) cut the listing: `entries` are its first by name, not all.
    var truncated: Bool
    var identity: FileIdentity? = nil
}

struct FolderSummary: Hashable, Sendable {
    var files: UInt64
    var folders: UInt64
    var bytes: UInt64
    var truncated: Bool
}

/// The helper's `Metadata`: one version of a file, so a read spanning several requests fails with
/// `.changed` instead of mixing versions. The nanosecond stamps stay as the decimal strings the wire carries.
struct FileRevision: Hashable, Sendable, Codable {
    var kind: FileEntryKind
    var size: UInt64
    var device: UInt64
    var inode: UInt64
    var modifiedNs: String
    var changedNs: String

    var modified: Date? { Self.date(modifiedNs) }

    static func date(_ nanoseconds: String) -> Date? {
        guard let value = Double(nanoseconds) else { return nil }
        return Date(timeIntervalSince1970: value / 1_000_000_000)
    }
}

/// What `files.pack` produced: an archive on the source host, to be read with `read` and dropped afterwards.
struct PackedArchive: Hashable, Sendable {
    var archive: String
    var entries: UInt64
    var files: UInt64
    var folders: UInt64
    /// Uncompressed bytes in the archive.
    var bytes: UInt64
    /// The archive's size on disk, the total a read of it will deliver.
    var size: UInt64
    var skipped: UInt64
}

struct UnpackTransfer: Hashable, Sendable {
    var transfer: String
    var staging: String
}

struct UnpackResult: Hashable, Sendable {
    var entries: UInt64
    var bytes: UInt64
    var replaced: UInt64
    var kept: UInt64
    var skipped: UInt64
}

/// How `files.unpack.close` treats a top-level name that already exists in the target.
enum ConflictPolicy: String, Hashable, Sendable {
    case replace, keep, skip
}

enum FilesEndpoint: Hashable, Sendable {
    case local
    case remote(SSHConnectionID)

    var isLocal: Bool { self == .local }
}

enum FilesSourceError: Error, Hashable, Sendable {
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

    var message: String {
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
protocol FilesSource: GitSource {
    var endpoint: FilesEndpoint { get }
    /// The account's home on that host: the default root and the `~` of the crumbs.
    var home: String? { get }
    /// The host's short name ("homelab"; the crumbs add the colon); nil on this Mac.
    var hostLabel: String? { get }
    /// The app's own UUID for the host (`HostRegistry.key(for:)`), which a rename or another host with the same name
    /// never changes: what keeps its review comments (`ReviewScope`). Nil on this Mac, or without a host record.
    var hostIdentity: String? { get }
    /// Nothing may be copied in: the host's grant has Files without Copy files in. This Mac's files never are.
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
    func openUnpack(transfer: String, target: String, policy: ConflictPolicy, names: [String], parent: FileIdentity,
                    replacements: [String: FileIdentity]) async throws -> UnpackTransfer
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

extension FilesSource {
    var readOnly: Bool { false }
    var hostIdentity: String? { nil }
}

#if canImport(AppKit)
/// Whether a tab can show files, and through what.
enum FilesAvailability {
    case loading
    case available(any FilesSource)
    /// The tab connected as plain SSH: no helper on that host.
    case plainSSH(host: String)
    /// The connection has a helper but the Files grant is off.
    case notGranted(host: String, scope: SSHIntegrationScope?)
    /// The host's connection dropped; `since` is when the last live listing was taken.
    case offline(host: String, since: Date?)
    case unavailable(message: String)

    var source: (any FilesSource)? {
        if case .available(let source) = self { return source }
        return nil
    }

    var isAvailable: Bool { source != nil }
}
#endif

/// The three tabs of files mode: Files, Review (`changes`: the uncommitted changes, which take comments for an agent)
/// and Commits.
enum FilesTab: String, Hashable, Sendable, CaseIterable {
    case files, changes, commits

    /// The tab's automatic name while files shows, on the Mac and the phone alike (it stands where the agent's
    /// conversation title would; a name the user gave still wins). Files: the open file with its folder
    /// (`auth/token.ts`, `~/notes.md`, `/etc`'s `/hosts`), else the folder browsed (`api`, `~`, `/`). Review: "Review"
    /// and the branch. Commits: the open commit's subject, shortened, else "Commits" and the branch. Nil when there is
    /// nothing to say yet (no folder known): the tab keeps its usual name.
    func tabName(file: String?, folder: String?, home: String?, branch: String?, commit: String?) -> String? {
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
        case .changes:
            return titled("Review")
        case .commits:
            let subject = commit?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            guard !subject.isEmpty else { return titled("Commits") }
            return subject.count > 48 ? String(subject.prefix(47)).trimmingCharacters(in: .whitespaces) + "…" : subject
        }
    }
}

enum FilesSort: String, Hashable, Sendable, CaseIterable {
    case name, modified, size
}

extension FilesSource {
    /// Only the helper's sources reach a git part.
    var route: UInt64? { nil }
}

/// One loaded (or loading, or failed) directory level, keyed by absolute path in `FilesSession.listings`.
struct FileListingState: Sendable {
    var listing: FileListing?
    var loadedAt: Date?
    var error: FilesSourceError?
    var loading = false

    var entries: [FileEntry] { listing?.entries ?? [] }
}

extension FilesSourceError {
    /// The helper's codes as the files views word them. `path` names what the request was about; `host` is the
    /// remote host's name, nil on this Mac (whose helper going away is a failure, not the host going offline).
    init(_ error: any Error, path: String, host: String?) { self = Self.helper(error, path: path, host: host) }

    private static func helper(_ error: any Error, path: String, host: String?) -> FilesSourceError {
        if let error = error as? FilesSourceError { return error }
        if error is CancellationError { return .cancelled }
        // SSHTimeout's own failure: the request may still complete on the host.
        if let timeout = error as? HerdrFailure { return .other(code: "uncertain", message: timeout.message) }
        return FilesSourceFailure.map(error, path: path, context: .desktop(host: host))
    }
}

/// Whether a path may be typed or pasted into a shell as POSIX single-quoted text (`'…'`, an embedded quote as `'\''`),
/// one rule for Open in Terminal (iPhone), cd Here and Copy scp Command (Mac). That quoting is right only for a POSIX
/// shell; in fish a backslash escapes inside single quotes, so `'\''` does not close the string where meant, and nu,
/// pwsh, elvish, xonsh and csh read quotes their own ways. So: a known POSIX shell takes any path without control
/// characters; any other shell, or one not known, only a path with no `'` and no `\` either, which every one of them
/// reads literally inside single quotes. A name a repository chose never becomes a command.
enum ShellPathTyping {
    /// The shells whose single quotes `quoted` is written for (a login shell's leading "-" aside).
    static let posix: Set<String> = ["sh", "bash", "zsh", "dash", "ksh"]

    static func isPOSIX(_ shell: String?) -> Bool {
        guard var name = shell else { return false }
        if name.hasPrefix("-") { name.removeFirst() }
        return posix.contains((name as NSString).lastPathComponent)
    }

    /// C0 and C1 controls, DEL and the Unicode line separators: a line editor acts on them, a paste strips them.
    static func hasControlCharacters(_ text: String) -> Bool {
        text.unicodeScalars.contains { $0.value < 0x20 || (0x7F...0x9F).contains($0.value) || $0 == "\u{2028}" || $0 == "\u{2029}" }
    }

    /// Whether `path` may be typed into `shell` (its program's name; nil: not known) as `quoted(path)`.
    static func typable(_ path: String, shell: String?) -> Bool {
        !hasControlCharacters(path) && (isPOSIX(shell) || !path.contains(where: { $0 == "'" || $0 == "\\" }))
    }

    static func quoted(_ path: String) -> String { "'" + path.replacingOccurrences(of: "'", with: #"'\''"#) + "'" }
}
