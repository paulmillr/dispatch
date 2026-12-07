import DispatchWire
import Foundation

/// An untracked file counted for the Changes list: its lines (nil for a binary or a file past the read's limit), what
/// the count read, and the file's size and modification time as read.
struct GitLineCount: Hashable, Sendable {
    var lines: Int?
    var binary: Bool
    var read: Int
    var size: UInt64
    var modified: Date?
}

/// What git reads go through: the host's route (its git part), a file read on it for untracked files, and the host's
/// name for the errors (nil: this Mac). The Mac's files sources and the phone's are ones.
protocol GitSource: AnyObject, Sendable {
    var route: UInt64? { get }
    var hostLabel: String? { get }
    func gitRoot(_ path: String) throws -> String
    func read(_ path: String, offset: UInt64, length: UInt64?, revision: FileRevision?) async throws
        -> (data: Data, revision: FileRevision)
}

extension GitSource {
    func gitRoot(_ path: String) throws -> String { path }
}

/// The git reads behind the Changes and Commits tabs and the Files list's marks, from the source's git part: each a key
/// read once (Dispatch/Helper/Git.swift). Paths are repository-relative.
struct GitQueries: Sendable {
    let source: any GitSource
    /// The repository's top folder as the source names it.
    let root: String
    private let reading: GitLink.Read

    init(source: any GitSource, root: String, reading: @escaping GitLink.Read = { try await GitLink.read($0, root: $1, item: $2) }) {
        self.source = source
        self.root = root
        self.reading = reading
    }
    /// The route of the source's git part (Dispatch/Helper/Git.swift): unavailable while its host's route is not open.
    private func route() throws(GitError) -> UInt64 {
        guard let route = source.route else { throw GitError.unavailable("The host is not connected.") }
        return route
    }

    /// A key of the git part, read once; its failure as the tabs word git's.
    func read(_ item: Api.GitItem) async throws(GitError) -> Api.GitState? {
        let route = try self.route()
        do { return try await reading(route, try source.gitRoot(root), item) } catch let error as GitError { throw error } catch {
            throw Self.failure(error, source: source, path: root)
        }
    }

    /// The log record: hash, parents, author, email, author date (unix), decorations, subject, body, then NUL
    /// (`GitParsers.record`).
    static let format = GitCommands.format
    /// `%(*objectname)` is the commit an annotated tag peels to (empty for every other ref), which is what the log lists.
    static let refsFormat = GitCommands.refsFormat
    /// What an untracked file is read up to for its diff.
    static let readBound: UInt64 = 2 << 20
    /// How many folders above a symlinked one are asked which repository holds them (`repository(of:)`).
    static let linkDepth = 16

    // MARK: Repository

    /// The repository enclosing `folder`, nil outside any. Its root is named through the same symlinks as `folder`
    /// where git's answer is the resolved path (`/tmp/x` in a repository git calls `/private/tmp/x`, or `~/api`, a link
    /// to `/Volumes/data/api`), so the Files list's paths and the git tabs' agree and the marks land.
    static func repository(of folder: String, source: any GitSource) async throws(GitError) -> GitRepository? {
        do throws(GitError) { return GitRepository(root: try await toplevel(of: folder, source: source)) }
        catch .notRepository { return nil }
    }

    private static func toplevel(of folder: String, source: any GitSource) async throws(GitError) -> String {
        let queries = GitQueries(source: source, root: folder)
        guard case .repository(let found)? = try await queries.read(.repository), let top = found.root else { throw GitError.notRepository }
        return String(decoding: top, as: UTF8.self)
    }

    /// `top` as `folder` might name it: itself when `folder` is inside it, else the first ancestor of `folder` with the
    /// same last component (the symlinked spelling of the same folder, if git agrees: `shownCandidates`, `isRoot`);
    /// nil when no name matches (a link with a name of its own).
    static func shownRoot(_ top: String, for folder: String) -> String? {
        if FilesPath.path(folder, isInside: top) { return top }
        return shownCandidates(top, for: folder).first
    }

    /// The ancestors of `folder` (itself first, then up) with `top`'s last component: the spellings of `top` through
    /// links that `folder` could be using. A name proves nothing (an unrelated folder of the same name, a folder of the
    /// repository named like it), so each is asked of git before it is taken (`isRoot`).
    static func shownCandidates(_ top: String, for folder: String) -> [String] {
        let name = (top as NSString).lastPathComponent
        var result: [String] = []
        var candidate = folder
        while candidate.count > 1 {
            if (candidate as NSString).lastPathComponent == name { result.append(candidate) }
            candidate = (candidate as NSString).deletingLastPathComponent
        }
        return result
    }

    // MARK: Changes

    func status() async throws(GitError) -> GitPorcelain {
        guard case .status(let status)? = try await read(.status) else { throw GitError.failed("git gave no status") }
        return GitLink.status(status)
    }

    /// Per-file counts: the work tree against the index, or (`cached`) the index against HEAD.
    func numstat(cached: Bool) async throws(GitError) -> [GitNumstat] { [] }

    /// The change's diff. A staged or unstaged one is git's (`diff [--cached] -U3 -- path`, both paths for a rename so
    /// git pairs them); an untracked file has nothing to diff against, so its text is read and shown as additions.
    func diff(_ change: GitChange) async throws(GitError) -> GitDiff {
        guard change.representable else { throw GitError.failed(GitChange.unrepresentable) }
        if change.area == .untracked { return try await untracked(change.path) }
        return try await changed(change)
    }

    /// A staged or unstaged binary's sizes on each side (`diff [--cached] --stat -- path`, the only place git prints
    /// them); nil when git printed none.
    func sizes(_ change: GitChange) async throws(GitError) -> (old: UInt64, new: UInt64)? {
        guard change.representable else { throw GitError.failed(GitChange.unrepresentable) }
        let diff = try await changed(change)
        return diff.oldSize.flatMap { old in diff.newSize.map { (old, $0) } }
    }

    /// A staged or unstaged change's diff from the part, binary sizes included.
    private func changed(_ change: GitChange) async throws(GitError) -> GitDiff {
        let item = Api.GitItem.change(.init(cached: change.area == .staged, paths: .init(path: change.path, old: change.oldPath)))
        guard case .diff(let diff)? = try await read(item) else { throw GitError.failed("git gave no diff of \(change.path)") }
        return GitLink.diff(diff)
    }

    /// An untracked file as a diff from nothing: a hunk adding every line, or a binary with its size.
    func untracked(_ path: String) async throws(GitError) -> GitDiff {
        if path.hasSuffix("/") {
            throw GitError.failed("\(path.dropLast()) is a folder git does not track yet: its files show in the Files tab")
        }
        let (data, revision) = try await read(path, length: Self.readBound)
        return GitContent.untracked(path: path, data: data, size: revision.size)
    }

    /// An untracked file's line count (its additions in the Changes list), reading at most `limit` bytes: no lines for
    /// a binary or for a file longer than that.
    func untrackedLines(_ path: String, limit: UInt64) async throws(GitError) -> GitLineCount {
        let (data, revision) = try await read(path, length: limit)
        var count = GitLineCount(lines: nil, binary: Self.isBinary(data), read: data.count, size: revision.size,
                                 modified: revision.modified)
        if !count.binary, UInt64(data.count) >= revision.size { count.lines = Self.lineCount(data) }
        return count
    }

    // MARK: Commits

    /// A page of the log, newest first: this branch (from `tip`, else HEAD) or every ref, optionally only the commits
    /// whose message or author holds `match` (literally, ignoring case).
    func log(scope: GitLogScope, match: GitLogMatch = .everything, skip: Int, count: Int,
             from tip: String? = nil, tagged: Bool = false) async throws(GitError) -> GitLogPage {
        // The part pages from the tip (HEAD's commit when the pages began, or another branch's; the refs check restarts
        // them).
        let route = try self.route()
        do { return try await GitLink.log(route, root: try source.gitRoot(root), scope: scope, match: match, skip: skip, count: count, tagged: tagged, tip: tip, reading: reading) }
        catch let error as GitError { throw error } catch { throw Self.failure(error, source: source, path: root) }
    }

    /// The commit's signature checked with the user's own keys and allowed signers (`verify-commit --raw`, with the
    /// programs the helper trusts). Nil when the source did not answer.
    func verify(_ hash: String) async -> GitSignatureCheck? {
        guard let hash = try? Self.checked(hash), case .signature(let check)?? = try? await read(.signature(.init(hash: hash))) else { return nil }
        return GitLink.check(check)
    }

    /// The refs and HEAD from one helper read; a detached HEAD may move without any ref changing.
    func branches() async throws(GitError) -> (refs: [GitRefRecord], head: String?) {
        guard case .branches(let branches)? = try await read(.branches) else { return ([], nil) }
        return (branches.refs.map(GitLink.ref), branches.head)
    }

    /// The commit, its files' counts and their letters (A, D, M, R, C, T). git prints `--numstat` or `--name-status`,
    /// never both, so the two run side by side. A merge's letters come from `diff` against its first parent, which is
    /// what its counts describe: `show` names only the files a merge changed against every parent.
    func commit(_ hash: String) async throws(GitError) -> GitCommitDetail {
        let hash = try Self.checked(hash)
        #if os(macOS)
        let requireLetters = true
        #else
        let requireLetters = false
        #endif
        guard case .commit(let detail)? = try await read(.commit(.init(hash: hash, requireLetters: requireLetters))) else { throw GitError.failed("git described no commit \(hash)") }
        return GitCommitDetail(commit: GitLink.commit(detail.commit), files: detail.files.map(GitLink.change))
    }

    /// One file's diff in a commit (`show --format= -U3 <hash> -- path`). A merge's is against its first parent
    /// (`diff -U3 <parent> <hash> -- path`), which is what its file counts describe: `show` prints a merge's combined
    /// diff only for files both sides changed.
    func commitDiff(_ commit: GitCommit, path: String, oldPath: String?) async throws(GitError) -> GitDiff {
        guard GitChange.representable(path), oldPath.map(GitChange.representable) ?? true else {
            throw GitError.failed(GitChange.unrepresentable)
        }
        _ = try Self.checked(commit.hash)
        guard case .diff(let diff)? = try await read(.file(GitLink.file(commit, path: path, oldPath: oldPath))) else {
            throw GitError.failed("git gave no diff of \(path)")
        }
        return GitLink.diff(diff)
    }

    /// The file as `commit` left it, for the Commits tab's Source: `files.git` reads no `<rev>:<path>`, so this is the
    /// commit's diff of the file with the whole file as context (one hunk), its new side. Over `sourceLimit`, a binary
    /// file or a commit that changed only the file's mode answers why instead.
    func commitSource(_ commit: GitCommit, path: String, oldPath: String?) async throws(GitError) -> String {
        guard GitChange.representable(path), oldPath.map(GitChange.representable) ?? true else {
            throw GitError.failed(GitChange.unrepresentable)
        }
        _ = try Self.checked(commit.hash)
        guard case .source(let source)? = try await read(.source(GitLink.file(commit, path: path, oldPath: oldPath))) else {
            throw GitError.failed("git shows no lines of this file in the commit")
        }
        return source.text
    }

    // MARK: Running







    /// The helper's refusals as the git tabs word them: a host without git, or a grant without it, is unavailable.
    static func failure(_ error: any Error, source: any GitSource, path: String) -> GitError {
        let host = source.hostLabel
        switch FilesSourceError(error, path: path, host: host) {
        case .unsupported(let message): return .unavailable(message)
        case .permissionDenied:
            return .unavailable(host.map { "Git isn’t allowed on \($0): turn on Git metadata for this host" }
                ?? "Git isn’t allowed on this Mac’s helper")
        case let other: return .source(other)
        }
    }



    private func read(_ path: String, length: UInt64) async throws(GitError) -> (Data, FileRevision) {
        let absolute = root == "/" ? "/" + path : root + "/" + path
        do {
            return try await source.read(absolute, offset: 0, length: length, revision: nil)
        } catch {
            throw .source(FilesSourceError(error, path: absolute, host: source.hostLabel))
        }
    }

    // MARK: Helpers

    /// Paths after `--`. One holding pathspec magic (`*`, `?`, `[`, a leading `:`) is passed literally, or git would
    /// match it as a pattern.
    static func paths(_ path: String, old: String?) -> [String] { GitCommands.paths(path, old: old) }

    static func literal(_ path: String) -> String { GitCommands.literal(path) }

    /// A hash from git's own output, refused before it reaches git if it is anything else (an option, a range).
    static func checked(_ hash: String) throws(GitError) -> String {
        guard let hash = GitCommands.checked(hash) else { throw GitError.failed("\(hash) is not a commit hash") }
        return hash
    }

    static func isBinary(_ data: Data) -> Bool { GitContent.isBinary(data) }
    static func lineCount(_ data: Data) -> Int { GitContent.lineCount(data) }

}

extension GitLogPages {
    /// `fill` through `queries`, a page (`GitLink.page`) at a time.
    mutating func fill(_ wanted: Int, with queries: GitQueries) async throws(GitError) {
        let scope = scope, tagged = tagged
        try await fill(wanted, page: GitLink.page) { (match, skip, count, tip) throws(GitError) in
            try await queries.log(scope: scope, match: match, skip: skip, count: count, from: tip, tagged: tagged)
        }
    }
}
