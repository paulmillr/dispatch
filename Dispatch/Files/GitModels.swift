import Foundation

// The git side of files mode: everything is read-only and comes from
// bounded git commands the helper runs on the tab's host (`files.git`); the app parses the output.

/// What `files.git` answers: the command's stdout (its stderr instead when it failed), its exit status, and whether
/// the output was cut at the helper's bound.
struct GitOutput: Hashable, Sendable {
    var status: Int64
    var output: String
    var truncated: Bool

    var succeeded: Bool { status == 0 }
}

/// The repository enclosing a shown folder (`git rev-parse --show-toplevel`).
struct GitRepository: Hashable, Sendable {
    var root: String
}

/// Whether the shown folder is in a repository, as the loader resolves it per folder and connection.
enum GitState: Hashable, Sendable {
    case loading
    case repository(GitRepository)
    /// Not a repository: the Commits tab cannot show.
    case none
    /// git is missing on the host, or the connection's grant lacks git.
    case unavailable(String)
    /// Settings › Features turned git off: no git tabs, no marks, and the footer says nothing of git.
    case off

    var repository: GitRepository? {
        if case .repository(let repository) = self { return repository }
        return nil
    }
}

/// The status letter a change shows (F2a, F3a): M amber, A and U green, D red; `!` dims an ignored entry.
enum GitChangeKind: String, Hashable, Sendable {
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
enum GitChangeArea: String, Hashable, Sendable, CaseIterable {
    case staged, unstaged, untracked
}

struct GitChange: Hashable, Sendable, Identifiable {
    /// Repository-relative.
    var path: String
    /// A rename's or copy's old path.
    var oldPath: String?
    var kind: GitChangeKind
    var area: GitChangeArea
    /// From `git diff --numstat`; nil for binary files and until the counts are loaded.
    var additions: Int?
    var deletions: Int?
    var binary = false
    /// A binary's sizes on each side, when the data layer knows them: the list shows "binary · 48 KB → 51 KB" from
    /// these before its diff is loaded.
    var oldSize: UInt64?
    var newSize: UInt64?

    var id: String { area.rawValue + ":" + path }
    var name: String { (path as NSString).lastPathComponent }
    var folder: String { (path as NSString).deletingLastPathComponent }

    /// Whether git can be asked about it by name. The helper's output is read as UTF-8 with U+FFFD for what is not, so
    /// a name in another encoding arrives changed and naming it back to git would ask about a file that does not exist
    /// (or another one): such a change gets no diff, only `unrepresentable`.
    var representable: Bool { Self.representable(path) && oldPath.map(Self.representable) ?? true }
    static func representable(_ path: String) -> Bool { !path.unicodeScalars.contains("\u{FFFD}") }
    /// The diff error of a change that is not `representable`.
    static let unrepresentable = "Name not representable: it is not UTF-8, so git cannot be asked for its diff"
}

/// `git status --porcelain=v2 --branch` with the per-file counts folded in.
struct GitStatus: Hashable, Sendable {
    /// Nil on a detached HEAD.
    var branch: String?
    /// HEAD's short hash.
    var head: String?
    var upstream: String?
    var ahead = 0
    var behind = 0
    var changes: [GitChange]
    var loadedAt: Date
    /// The status was cut at the helper's bound: `changes` holds the first of them only.
    var truncated = false
    /// Folders the status leaves out, relative to the top (`GitQueries.unscanned`): the uncommitted changes say so.
    var unscanned: [String] = []

    func changes(in area: GitChangeArea) -> [GitChange] { changes.filter { $0.area == area } }
    var additions: Int { changes.reduce(0) { $0 + ($1.additions ?? 0) } }
    var deletions: Int { changes.reduce(0) { $0 + ($1.deletions ?? 0) } }

    /// The changes whose path (or a rename's old path) holds `query`, in any case; all of them for an empty query.
    func matching(_ query: String) -> GitStatus {
        let query = query.trimmingCharacters(in: .whitespaces)
        guard !query.isEmpty else { return self }
        var matched = self
        matched.changes = changes.filter {
            $0.path.localizedCaseInsensitiveContains(query) || $0.oldPath?.localizedCaseInsensitiveContains(query) == true
        }
        return matched
    }
}

enum GitRefKind: Hashable, Sendable {
    case head, branch, remote, tag
}

/// A ref chip on a commit: the checked-out branch is filled, a tag is amber text, a remote branch outlined (F4a).
struct GitRef: Hashable, Sendable {
    var name: String
    var kind: GitRefKind
    var current: Bool
}

struct GitCommit: Hashable, Sendable, Identifiable {
    var hash: String
    var parents: [String]
    var subject: String
    var body: String
    var author: String
    var email: String
    var date: Date
    var refs: [GitRef]
    /// How the commit is signed, as its headers say (nothing checked); nil unsigned or not read yet.
    var signature: GitSignatureKind? = nil
    /// The author date's own UTC offset, "+0200", as its `author` header says; nil until read.
    var zone: String? = nil
    /// Who committed it and when, from its `committer` header; nil until read.
    var committer: GitPerson? = nil

    var id: String { hash }
    var short: String { String(hash.prefix(7)) }

    /// The committer when they or their time differ from the author's.
    var distinctCommitter: GitPerson? {
        guard let committer, committer.name != author || committer.email != email || committer.date != date else { return nil }
        return committer
    }
}

/// A raw commit header's person and time: `author Sam Example <sam@example.com> 1792363575 +0200`.
struct GitPerson: Hashable, Sendable {
    var name: String
    var email: String
    var date: Date
    /// The UTC offset as git wrote it, "+0200".
    var zone: String
}

/// What a commit's raw headers say beyond the log record: its signature's kind, the author date's offset, the committer.
struct GitRawHeaders: Hashable, Sendable {
    var signature: GitSignatureKind?
    var author: GitPerson?
    var committer: GitPerson?
}

/// The kind of signature a commit carries (its `gpgsig` header's armor).
enum GitSignatureKind: String, Hashable, Sendable {
    case gpg, ssh, x509

    var title: String {
        switch self {
        case .gpg: "GPG"
        case .ssh: "SSH"
        case .x509: "X.509"
        }
    }
}

/// What `verify-commit` made of a commit's signature, with the user's own keys and allowed signers.
struct GitSignatureCheck: Hashable, Sendable {
    enum Verdict: Hashable, Sendable {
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

    var verdict: Verdict
    var kind: GitSignatureKind?
    /// "Sam Example <sam@example.com>", or an SSH principal.
    var signer: String?
    /// gpg's fingerprint (else its key id), or an SSH key's SHA256 fingerprint.
    var key: String?
}

/// What the detail pane shows for the selected commit: its files with their counts.
struct GitCommitDetail: Hashable, Sendable {
    var commit: GitCommit
    var files: [GitChange]
}

enum GitLogScope: String, Hashable, Sendable {
    case branch, all
}

/// The loaded part of the log, 200 commits a page (F4a).
struct GitLog: Hashable, Sendable {
    var commits: [GitCommit]
    /// No page follows the last one loaded.
    var exhausted: Bool
    var scope: GitLogScope
    var filter: String
    var loadedAt: Date
    /// The branch shown in place of HEAD's, by its full name.
    var ref: String? = nil
    /// Only the commits a tag names.
    var tagged = false

    /// The rows follow parent to child (the graph links them): neither a search nor the tagged commits alone.
    var linked: Bool { filter.isEmpty && !tagged }
}

/// One file's diff as git prints it (unified, no colour), or the facts of a binary change.
struct GitDiff: Hashable, Sendable {
    var path: String
    var oldPath: String?
    var text: String
    var binary = false
    var oldSize: UInt64?
    var newSize: UInt64?
    var truncated = false
}

enum GitDiffMode: String, Hashable, Sendable {
    case diff, source
}

/// A diff the views asked for: loading, loaded, or failed.
struct GitDiffState: Hashable, Sendable {
    var key: String
    var diff: GitDiff?
    var error: String?
    var loading = false
    /// `diff`'s lines, parsed where it was read, off the main thread (nil: the view parses them).
    var parsed: GitDiffParsed?
}

/// A diff's lines parsed before the view draws it, so a large diff (48,000 lines took 11 ms, 21,000 long ones 23 ms)
/// is never parsed in a frame. It follows from `GitDiff.text` alone, which the state compares already, so it takes
/// no part in equality and costs no line-by-line comparison.
struct GitDiffParsed: Hashable, Sendable {
    let presentation: GitDiffPresentation

    static func == (lhs: Self, rhs: Self) -> Bool { true }
    func hash(into hasher: inout Hasher) {}
}

/// Why a git query gave no model.
enum GitError: Error, Hashable, Sendable {
    /// The folder is outside any work tree (git's "not a git repository", or inside `.git` itself).
    case notRepository
    /// git ran and failed: its own words.
    case failed(String)
    /// git cannot run there: it is not installed on the host, or the connection's grant leaves git out.
    case unavailable(String)
    /// The source failed before git answered (offline, cancelled, a refused request).
    case source(FilesSourceError)

    var message: String {
        switch self {
        case .notRepository: "Not a repository"
        case .failed(let message), .unavailable(let message): message
        case .source(let error): error.message
        }
    }
}
