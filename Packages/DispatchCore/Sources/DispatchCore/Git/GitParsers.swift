import Foundation

// Pure readers of what the bounded git commands print (GitQueries names the exact arguments). Each takes git's text
// and tolerates the helper's bound: output cut short loses its last, incomplete record, never mis-reads it.

/// `git status --porcelain=v2 --branch -z --ignored=matching`, before the per-file counts are folded in.
public struct GitPorcelain: Hashable, Sendable {
    public var branch: String?
    /// HEAD's full hash; nil before the first commit.
    public var head: String?
    public var upstream: String?
    public var ahead: Int
    public var behind: Int
    /// Staged, unstaged and untracked changes; an untracked folder git lists whole keeps its trailing slash.
    public var changes: [GitChange]
    /// Ignored files and folders (folders with a trailing slash): they mark the Files list, never the uncommitted changes.
    public var ignored: [String]
    /// The output was cut at the helper's bound (`GitQueries.status` sets it): the entries are the first ones only.
    public var truncated: Bool
    /// Folders left out of the status (`GitQueries.unscanned`): their untracked files are not in `changes`.
    public var unscanned: [String]

    public init(branch: String? = nil, head: String? = nil, upstream: String? = nil, ahead: Int = 0, behind: Int = 0,
                changes: [GitChange] = [], ignored: [String] = [], truncated: Bool = false, unscanned: [String] = []) {
        self.branch = branch
        self.head = head
        self.upstream = upstream
        self.ahead = ahead
        self.behind = behind
        self.changes = changes
        self.ignored = ignored
        self.truncated = truncated
        self.unscanned = unscanned
    }
}

/// One line of `for-each-ref --format=%(refname)%09%(objectname)%09%(HEAD)%09%(*objectname)`, parsed by the helper.
public struct GitRefRecord: Hashable, Sendable {
    /// The full name, `refs/heads/main`.
    public var refname: String
    /// The commit the ref names: an annotated tag's peeled one, not its tag object.
    public var hash: String
    /// The checked-out branch.
    public var head: Bool
    /// The chip this ref shows as (from `Api.GitRefRecord.reference`); nil for a remote's symbolic `HEAD`, which only
    /// repeats its default branch.
    public var ref: GitRef?

    public init(refname: String, hash: String, head: Bool, ref: GitRef? = nil) {
        self.refname = refname
        self.hash = hash
        self.head = head
        self.ref = ref
    }
}

/// Refs as chips on commits: `%D` names them, `for-each-ref` says which are remote and which branch is checked out,
/// and adds what a decoration filter left out.
public enum GitRefs {
    public static func merge(_ commits: [GitCommit], refs records: [GitRefRecord]) -> [GitCommit] {
        guard !records.isEmpty else { return commits }
        var kinds: [String: GitRefKind] = [:]
        var byHash: [String: [GitRef]] = [:]
        var current: String?
        for record in records {
            guard let ref = record.ref else { continue }
            // A local branch wins over a remote one of the same short name.
            if kinds[ref.name] != .branch { kinds[ref.name] = ref.kind }
            if ref.current { current = ref.name }
            byHash[record.hash, default: []].append(ref)
        }
        return commits.map { commit in
            var commit = commit
            commit.refs = refs(of: commit, kinds: kinds, extra: byHash[commit.hash] ?? [], current: current)
            return commit
        }
    }

    public static func merge(_ detail: GitCommitDetail, refs records: [GitRefRecord]) -> GitCommitDetail {
        var detail = detail
        detail.commit = merge([detail.commit], refs: records)[0]
        return detail
    }

    private struct RefKey: Hashable { let name: String; let kind: GitRefKind }

    private static func refs(of commit: GitCommit, kinds: [String: GitRefKind], extra: [GitRef], current: String?) -> [GitRef] {
        var out: [GitRef] = commit.refs.map { ref in
            guard ref.kind == .branch, let kind = kinds[ref.name] else { return ref }
            return GitRef(name: ref.name, kind: kind, current: kind == .branch && (ref.current || ref.name == current))
        }
        // Linear in what a host lists for one hash: a set of what is there, not a scan per ref.
        var have = Set(out.map { RefKey(name: $0.name, kind: $0.kind) })
        for ref in extra where have.insert(RefKey(name: ref.name, kind: ref.kind)).inserted {
            out.append(ref)
        }
        return out
    }
}

/// Each path's letter against HEAD, from one status: M/A/D/R/C/T (and X for a conflict) on changed files, U on
/// untracked files and on a folder the status lists whole, `!` on ignored entries. What is inside an untracked or
/// ignored folder takes its folder's mark; folders holding changes have none. The git loader stamps the listed files
/// with one, so their counts are redone when they change.
public struct GitMarks: Hashable, Sendable {
    /// Repository-relative paths of files with a mark.
    public private(set) var files: [String: String] = [:]
    /// Repository-relative folders (no trailing slash) listed whole.
    public private(set) var folders: [String: String] = [:]

    public init() {}

    public init(_ status: GitPorcelain) {
        var staged: [String: GitChangeKind] = [:], unstaged: [String: GitChangeKind] = [:]
        for change in status.changes {
            switch change.area {
            case .staged: staged[change.path] = change.kind
            case .unstaged: unstaged[change.path] = change.kind
            case .untracked:
                if change.path.hasSuffix("/") { folders[String(change.path.dropLast())] = "U" } else { files[change.path] = "U" }
            }
        }
        for path in Set(staged.keys).union(unstaged.keys) {
            // Against HEAD: a work tree deletion wins (the file is gone), else what the index holds (A, R…), else the
            // work tree's change.
            let kind = unstaged[path] == .deleted ? GitChangeKind.deleted : staged[path] ?? unstaged[path] ?? .modified
            files[path] = kind.rawValue
        }
        for path in status.ignored {
            if path.hasSuffix("/") { folders[String(path.dropLast())] = "!" } else { files[path] = "!" }
        }
        lengths = Set(folders.keys.map(\.utf8.count))
    }

    /// The UTF-8 lengths of `folders`' keys: a parent of a path is looked up only at a length some folder has (a
    /// host's path of many slashes made a lookup per slash, each hashing the whole prefix).
    private var lengths: Set<Int> = []

    public var isEmpty: Bool { files.isEmpty && folders.isEmpty }

    /// The mark of the entry at a repository-relative path.
    public func mark(_ path: String, directory: Bool) -> String? {
        if !directory, let mark = files[path] { return mark }
        if let mark = folders[path] { return mark }
        guard !folders.isEmpty else { return nil }
        let bytes = Array(path.utf8)
        var end = bytes.count
        while let slash = bytes[..<end].lastIndex(of: UInt8(ascii: "/")) {
            if lengths.contains(slash), let mark = folders[String(decoding: bytes[..<slash], as: UTF8.self)] { return mark }
            end = slash
        }
        return nil
    }
}
