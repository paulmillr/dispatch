import DispatchCore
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

    /// What an untracked file is read up to for its diff.
    static let readBound: UInt64 = 2 << 20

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

    // MARK: Changes

    func status() async throws(GitError) -> GitPorcelain {
        guard case .status(let status)? = try await read(.status) else { throw GitError.failed("git gave no status") }
        return GitLink.status(status)
    }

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
        var count = GitLineCount(lines: nil, binary: GitContent.isBinary(data), read: data.count, size: revision.size,
                                 modified: revision.modified)
        if !count.binary, UInt64(data.count) >= revision.size { count.lines = GitContent.lineCount(data) }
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

    /// The most commits `sizes` takes at once (helper/plugins/git SIZES).
    static let sizesLimit = 64

    /// How much each commit changed, from one read of them all; one git's output was cut in is missing.
    func sizes(_ hashes: [String]) async throws(GitError) -> [String: GitCommitSize] {
        var checked: [String] = []
        for hash in hashes.prefix(Self.sizesLimit) { checked.append(try Self.checked(hash)) }
        guard case .sizes(let sizes)? = try await read(.sizes(.init(hashes: checked))) else { throw GitError.failed("git gave no sizes") }
        return Dictionary(sizes.commits.map { size in
            (size.hash, GitCommitSize(files: Int(size.files), additions: Int(clamping: size.additions), deletions: Int(clamping: size.deletions)))
        }, uniquingKeysWith: { first, _ in first })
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

    /// A hash from git's own output, refused before it reaches git if it is anything else (an option, a range).
    static func checked(_ hash: String) throws(GitError) -> String {
        let hex = hash.utf8.allSatisfy { (0x30...0x39).contains($0) || (0x41...0x46).contains($0) || (0x61...0x66).contains($0) }
        guard (4...64).contains(hash.utf8.count), hex else { throw GitError.failed("\(hash) is not a commit hash") }
        return hash
    }
}

/// Enriches a porcelain git status with untracked-file line counts and binary sizes, reusing cached values across reads
/// so unchanged files are not re-read. Both the Mac's `GitLoader` (which supplies listing stamps to detect work-tree
/// edits) and the phone's `WorkingTreeHelperGit` (which invalidates on explicit refresh) share this.
enum GitStatusEnricher {
    /// Untracked files whose lines are counted for the Changes list, per status.
    static let countedUntracked = 50
    /// An untracked file bigger than this shows no line count: counting it would read it whole.
    static let countedBytes: UInt64 = 256 << 10
    /// What one status read may read of untracked files to count them; the files left over are counted on later reads.
    static let countBudget: UInt64 = 4 << 20
    /// Staged or unstaged binaries whose sizes one status read asks git for (`diff --stat`, one each); the rest wait
    /// for the next read.
    static let sizedBinaries = 16

    /// A file's size and modification time as its folder's listing (or an earlier read) observed them.
    struct Stamp: Hashable, Sendable {
        var size: UInt64
        var modified: Date?
    }

    /// An untracked file's counted lines and the stamp they were counted at.
    struct Counted: Hashable, Sendable {
        var lines: Int?
        var binary: Bool
        var stamp: Stamp?

        /// Still good: the listing shows the file as it was counted (the stamp is the listing's, or the read's when its
        /// folder was not listed then), or does not show it (its folder is collapsed): nothing tells it changed, so it
        /// is not read again.
        func matches(_ listed: Stamp?) -> Bool {
            guard let listed, let stamp else { return true }
            return listed == stamp
        }
    }

    /// A staged or unstaged binary's sizes as `diff --stat` gave them, and (unstaged) its listing's stamp then.
    struct Sized: Hashable, Sendable {
        var old: UInt64
        var new: UInt64
        var stamp: Stamp?
    }

    struct Cache: Hashable, Sendable {
        var counted: [String: Counted] = [:]
        /// By `GitChange.id`.
        var sized: [String: Sized] = [:]
    }

    struct Result: Sendable {
        var status: GitStatus
        var cache: Cache
    }

    /// Folds untracked-file line counts and binary sizes into `porcelain`, returning the enriched `GitStatus` (with
    /// `loadedAt` at the epoch for the caller to stamp) and the updated cache. Throws `CancellationError` if cancelled
    /// so callers never overwrite caches or UI with partially-enriched results.
    static func enrich(_ porcelain: GitPorcelain, using queries: GitQueries, cache: Cache = Cache(),
                       listed: [String: Stamp] = [:]) async throws -> Result {
        var next: [String: Counted] = [:]
        var budget = countBudget
        let untracked = porcelain.changes.filter { $0.area == .untracked && !$0.path.hasSuffix("/") && $0.representable }
            .prefix(countedUntracked)
        for change in untracked {
            try Task.checkCancellation()
            let stamp = listed[change.path]
            if let known = cache.counted[change.path], known.matches(stamp) {
                next[change.path] = known
                continue
            }
            if let size = stamp?.size, size > countedBytes {
                // Too big to count: no count, and nothing read until the listing shows it changed.
                next[change.path] = Counted(lines: nil, binary: false, stamp: stamp)
                continue
            }
            // What this read has left must cover the file (the most a count reads, while its size is not listed):
            // else a later read counts it, rather than reading part of it now for nothing.
            guard budget >= stamp?.size ?? countedBytes else { continue }
            let count: GitLineCount
            do { count = try await queries.untrackedLines(change.path, limit: countedBytes) }
            catch {
                try Task.checkCancellation()
                continue
            }
            budget -= min(UInt64(count.read), budget)
            next[change.path] = Counted(lines: count.lines, binary: count.binary,
                                        stamp: stamp ?? Stamp(size: count.size, modified: count.modified))
        }
        var changes = porcelain.changes.map { change -> GitChange in
            guard change.area == .untracked, let counted = next[change.path] else { return change }
            var change = change
            change.additions = counted.lines
            change.deletions = counted.lines.map { _ in 0 }
            change.binary = counted.binary
            if counted.binary { change.newSize = counted.stamp?.size }
            return change
        }
        // A binary's sizes, so the list says "binary · 48 KB → 51 KB" before anything is selected. Asked again
        // after a prompt or explicit refresh, or (for the work tree's side) when its listing shows the file changed.
        var sizes: [String: Sized] = [:], asked = 0
        for index in changes.indices where changes[index].binary && changes[index].area != .untracked
            && changes[index].representable {
            try Task.checkCancellation()
            let change = changes[index]
            let stamp = change.area == .unstaged ? listed[change.path] : nil
            var known = cache.sized[change.id]
            if let sizes = known, let stamp, sizes.stamp != stamp {
                // Sized before its folder was listed: the listing showing the work tree's size it gave confirms it.
                if sizes.stamp == nil, sizes.new == stamp.size { known?.stamp = stamp } else { known = nil }
            }
            if known == nil, asked < sizedBinaries {
                asked += 1
                do {
                    if let found = try await queries.sizes(change) { known = Sized(old: found.old, new: found.new, stamp: stamp) }
                } catch {
                    try Task.checkCancellation()
                }
            }
            guard let known else { continue }
            sizes[change.id] = known
            changes[index].oldSize = known.old
            changes[index].newSize = known.new
        }
        try Task.checkCancellation()
        let status = GitStatus(branch: porcelain.branch, head: porcelain.head.map { String($0.prefix(7)) },
                               upstream: porcelain.upstream, ahead: porcelain.ahead, behind: porcelain.behind,
                               changes: changes, loadedAt: Date(timeIntervalSince1970: 0), truncated: porcelain.truncated,
                               unscanned: porcelain.unscanned)
        return Result(status: status, cache: Cache(counted: next, sized: sizes))
    }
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
