import Foundation

// The git side of files mode: everything is read-only and comes from
// bounded git commands the helper runs on the tab's host (`files.git`); the app parses the output.

/// The repository enclosing a shown folder (`git rev-parse --show-toplevel`).
public struct GitRepository: Hashable, Sendable {
    public var root: String

    public init(root: String) {
        self.root = root
    }
}

/// The status letter a change shows (F2a, F3a): M amber, A and U green, D red; `!` dims an ignored entry.
public enum GitChangeKind: String, Hashable, Sendable {
    case modified = "M"
    case added = "A"
    case deleted = "D"
    case renamed = "R"
    case copied = "C"
    case typeChanged = "T"
    case untracked = "U"
    case ignored = "!"
    case conflicted = "X"
}

/// Where a change sits in the working tree against HEAD. A file changed in two areas appears twice.
public enum GitChangeArea: String, Hashable, Sendable, CaseIterable {
    case staged, unstaged, untracked
}

public struct GitChange: Hashable, Sendable, Identifiable {
    /// Repository-relative.
    public var path: String
    /// A rename's or copy's old path.
    public var oldPath: String?
    public var kind: GitChangeKind
    public var area: GitChangeArea
    /// From `git diff --numstat`; nil for binary files and until the counts are loaded.
    public var additions: Int?
    public var deletions: Int?
    public var binary: Bool
    /// A binary's sizes on each side, when the data layer knows them: the list shows "binary · 48 KB → 51 KB" from
    /// these before its diff is loaded.
    public var oldSize: UInt64?
    public var newSize: UInt64?

    public init(path: String, oldPath: String? = nil, kind: GitChangeKind, area: GitChangeArea,
                additions: Int? = nil, deletions: Int? = nil, binary: Bool = false,
                oldSize: UInt64? = nil, newSize: UInt64? = nil) {
        self.path = path
        self.oldPath = oldPath
        self.kind = kind
        self.area = area
        self.additions = additions
        self.deletions = deletions
        self.binary = binary
        self.oldSize = oldSize
        self.newSize = newSize
    }

    public var id: String { area.rawValue + ":" + path }
    public var name: String { (path as NSString).lastPathComponent }
    public var folder: String { (path as NSString).deletingLastPathComponent }

    /// Whether git can be asked about it by name. The helper's output is read as UTF-8 with U+FFFD for what is not, so
    /// a name in another encoding arrives changed and naming it back to git would ask about a file that does not exist
    /// (or another one): such a change gets no diff, only `unrepresentable`.
    public var representable: Bool { Self.representable(path) && oldPath.map(Self.representable) ?? true }
    public static func representable(_ path: String) -> Bool { !path.unicodeScalars.contains("\u{FFFD}") }
    /// The diff error of a change that is not `representable`.
    public static let unrepresentable = "Name not representable: it is not UTF-8, so git cannot be asked for its diff"
}

/// `git status --porcelain=v2 --branch` with the per-file counts folded in.
public struct GitStatus: Hashable, Sendable {
    /// Nil on a detached HEAD.
    public var branch: String?
    /// HEAD's short hash.
    public var head: String?
    public var upstream: String?
    public var ahead: Int
    public var behind: Int
    public var changes: [GitChange]
    public var loadedAt: Date
    /// The status was cut at the helper's bound: `changes` holds the first of them only.
    public var truncated: Bool
    /// Folders the status leaves out, relative to the top (`GitQueries.unscanned`): the uncommitted changes say so.
    public var unscanned: [String]

    public init(branch: String? = nil, head: String? = nil, upstream: String? = nil, ahead: Int = 0, behind: Int = 0,
                changes: [GitChange], loadedAt: Date, truncated: Bool = false, unscanned: [String] = []) {
        self.branch = branch
        self.head = head
        self.upstream = upstream
        self.ahead = ahead
        self.behind = behind
        self.changes = changes
        self.loadedAt = loadedAt
        self.truncated = truncated
        self.unscanned = unscanned
    }

    public func changes(in area: GitChangeArea) -> [GitChange] { changes.filter { $0.area == area } }
    public var additions: Int { changes.reduce(0) { $0 + ($1.additions ?? 0) } }
    public var deletions: Int { changes.reduce(0) { $0 + ($1.deletions ?? 0) } }

    /// The changes whose path (or a rename's old path) holds `query`, in any case; all of them for an empty query.
    public func matching(_ query: String) -> GitStatus {
        let query = query.trimmingCharacters(in: .whitespaces)
        guard !query.isEmpty else { return self }
        var matched = self
        matched.changes = changes.filter {
            $0.path.localizedCaseInsensitiveContains(query) || $0.oldPath?.localizedCaseInsensitiveContains(query) == true
        }
        return matched
    }
}

public enum GitRefKind: Hashable, Sendable {
    case head, branch, remote, tag
}

/// A ref chip on a commit: the checked-out branch is filled, a tag is amber text, a remote branch outlined (F4a).
public struct GitRef: Hashable, Sendable {
    public var name: String
    public var kind: GitRefKind
    public var current: Bool

    public init(name: String, kind: GitRefKind, current: Bool) {
        self.name = name
        self.kind = kind
        self.current = current
    }
}

public struct GitCommit: Hashable, Sendable, Identifiable {
    public var hash: String
    public var parents: [String]
    public var subject: String
    public var body: String
    public var author: String
    public var email: String
    public var date: Date
    public var refs: [GitRef]
    /// How the commit is signed, as its headers say (nothing checked); nil unsigned or not read yet.
    public var signature: GitSignatureKind?
    /// The author date's own UTC offset, "+0200", as its `author` header says; nil until read.
    public var zone: String?
    /// Who committed it and when, from its `committer` header; nil until read.
    public var committer: GitPerson?

    public init(hash: String, parents: [String], subject: String, body: String, author: String, email: String,
                date: Date, refs: [GitRef], signature: GitSignatureKind? = nil, zone: String? = nil,
                committer: GitPerson? = nil) {
        self.hash = hash
        self.parents = parents
        self.subject = subject
        self.body = body
        self.author = author
        self.email = email
        self.date = date
        self.refs = refs
        self.signature = signature
        self.zone = zone
        self.committer = committer
    }

    public var id: String { hash }
    public var short: String { String(hash.prefix(7)) }

    /// The committer when they or their time differ from the author's.
    public var distinctCommitter: GitPerson? {
        guard let committer, committer.name != author || committer.email != email || committer.date != date else { return nil }
        return committer
    }
}

/// A raw commit header's person and time: `author Sam Example <sam@example.com> 1792363575 +0200`.
public struct GitPerson: Hashable, Sendable {
    public var name: String
    public var email: String
    public var date: Date
    /// The UTC offset as git wrote it, "+0200".
    public var zone: String

    public init(name: String, email: String, date: Date, zone: String) {
        self.name = name
        self.email = email
        self.date = date
        self.zone = zone
    }
}

/// The kind of signature a commit carries (its `gpgsig` header's armor).
public enum GitSignatureKind: String, Hashable, Sendable {
    case gpg, ssh, x509

    public var title: String {
        switch self {
        case .gpg: "GPG"
        case .ssh: "SSH"
        case .x509: "X.509"
        }
    }
}

/// What `verify-commit` made of a commit's signature, with the user's own keys and allowed signers.
public struct GitSignatureCheck: Hashable, Sendable {
    public enum Verdict: Hashable, Sendable {
        /// `certified`: the key is trusted (gpg's full or ultimate validity, or an allowed SSH signer).
        case good(certified: Bool)
        case bad
        /// No such public key, or no allowed signer for it.
        case unknownKey
        case expiredSignature
        case expiredKey
        case revokedKey
        /// No signature at all.
        case unsigned
        /// The check did not run to a verdict (gpg missing, no allowed signers configured): what was said.
        case unchecked(String)
    }

    public var verdict: Verdict
    public var kind: GitSignatureKind?
    /// "Sam Example <sam@example.com>", or an SSH principal.
    public var signer: String?
    /// gpg's fingerprint (else its key id), or an SSH key's SHA256 fingerprint.
    public var key: String?

    public init(verdict: Verdict, kind: GitSignatureKind? = nil, signer: String? = nil, key: String? = nil) {
        self.verdict = verdict
        self.kind = kind
        self.signer = signer
        self.key = key
    }
}

/// What the detail pane shows for the selected commit: its files with their counts.
public struct GitCommitDetail: Hashable, Sendable {
    public var commit: GitCommit
    public var files: [GitChange]

    public init(commit: GitCommit, files: [GitChange]) {
        self.commit = commit
        self.files = files
    }
}

public enum GitLogScope: String, Codable, Hashable, Sendable {
    case branch, all
}

/// The loaded part of the log, 200 commits a page (F4a).
public struct GitLog: Hashable, Sendable {
    public var commits: [GitCommit]
    /// No page follows the last one loaded.
    public var exhausted: Bool
    public var scope: GitLogScope
    public var filter: String
    public var loadedAt: Date
    /// The branch shown in place of HEAD's, by its full name.
    public var ref: String?
    /// Only the commits a tag names.
    public var tagged: Bool

    public init(commits: [GitCommit], exhausted: Bool, scope: GitLogScope, filter: String, loadedAt: Date,
                ref: String? = nil, tagged: Bool = false) {
        self.commits = commits
        self.exhausted = exhausted
        self.scope = scope
        self.filter = filter
        self.loadedAt = loadedAt
        self.ref = ref
        self.tagged = tagged
    }

    /// The rows follow parent to child (the graph links them): neither a search nor the tagged commits alone.
    public var linked: Bool { filter.isEmpty && !tagged }
}

/// One file's diff as git prints it (unified, no colour), or the facts of a binary change.
public struct GitDiff: Hashable, Sendable {
    public var path: String
    public var oldPath: String?
    public var text: String
    public var binary: Bool
    public var oldSize: UInt64?
    public var newSize: UInt64?
    public var truncated: Bool

    public init(path: String, oldPath: String? = nil, text: String, binary: Bool = false,
                oldSize: UInt64? = nil, newSize: UInt64? = nil, truncated: Bool = false) {
        self.path = path
        self.oldPath = oldPath
        self.text = text
        self.binary = binary
        self.oldSize = oldSize
        self.newSize = newSize
        self.truncated = truncated
    }
}

/// Why a git query gave no model.
public enum GitError: Error, Hashable, Sendable {
    /// The folder is outside any work tree (git's "not a git repository", or inside `.git` itself).
    case notRepository
    /// git ran and failed: its own words.
    case failed(String)
    /// git cannot run there: it is not installed on the host, or the connection's grant leaves git out.
    case unavailable(String)
    /// The source failed before git answered (offline, cancelled, a refused request).
    case source(FilesSourceError)

    public var message: String {
        switch self {
        case .notRepository: "Not a repository"
        case .failed(let message), .unavailable(let message): message
        case .source(let error): error.message
        }
    }
}
