import Foundation

/// Why a Commits read gave nothing, in the words the screens show.
enum CommitsError: Error, Equatable, Sendable {
    /// git ran and failed: its own words.
    case failed(String)
    /// The helper refused (git missing, the grant without git) or is not there.
    case unavailable(String)
    /// The host did not answer: the connection dropped.
    case offline(String)
    /// The read was given up (a newer one replaced it, the view went): nothing to say.
    case cancelled

    var message: String {
        switch self {
        case .failed(let message), .unavailable(let message), .offline(let message): message
        case .cancelled: "Cancelled"
        }
    }

    /// git's words and the source's, as the screens show them for `host`.
    init(_ error: GitError, host: String) {
        switch error {
        case .notRepository: self = .failed(error.message)
        case .failed(let message): self = .failed(message)
        case .unavailable(let message): self = .unavailable(message)
        case .source(.cancelled): self = .cancelled
        case .source(.offline): self = .offline("\(host) is not connected")
        case .source(let other): self = .offline(other.message)
        }
    }
}

/// The Commits mode's reads: the Mac's `GitQueries` on the tab's repository, its errors as the screens word them.
struct CommitsQueries: Sendable {
    let queries: GitQueries
    /// The host's name, for the errors.
    let host: String
    /// The source answering: a new one reads everything again.
    let identity: ObjectIdentifier

    init(source: any GitSource, root: String, host: String,
         reading: @escaping GitLink.Read = { try await GitLink.read($0, root: $1, item: $2) }) {
        queries = GitQueries(source: source, root: root, reading: reading)
        self.host = host
        identity = ObjectIdentifier(source)
    }

    /// The repository's top folder on the host.
    var root: String { queries.root }

    /// A page's size: the git part's.
    static let page = GitLink.page

    private func run<T>(_ read: () async throws(GitError) -> T) async throws(CommitsError) -> T {
        do throws(GitError) { return try await read() } catch { throw CommitsError(error, host: host) }
    }

    func log(scope: GitLogScope, match: GitLogMatch, skip: Int, count: Int, tip: String?) async throws(CommitsError) -> GitLogPage {
        try await run { () throws(GitError) in try await queries.log(scope: scope, match: match, skip: skip, count: count, from: tip) }
    }

    /// The refs and HEAD from one helper read; HEAD is nil before the first commit.
    func branches() async throws(CommitsError) -> (refs: [GitRefRecord], head: String?) {
        try await run { () throws(GitError) in try await queries.branches() }
    }

    /// Whether the work tree has changes (the hollow "Uncommitted changes" row): staged, unstaged or untracked files.
    func hasChanges() async throws(CommitsError) -> Bool {
        let status = try await run { () throws(GitError) in try await queries.status() }
        return !status.changes.isEmpty || status.truncated
    }

    /// The commit, its files' counts and letters.
    func commit(_ hash: String) async throws(CommitsError) -> GitCommitDetail {
        try await run { () throws(GitError) in try await queries.commit(hash) }
    }

    /// One file's diff in the commit (a merge's against its first parent), with a binary's sizes.
    func diff(_ commit: GitCommit, path: String, oldPath: String?) async throws(CommitsError) -> GitDiff {
        try await run { () throws(GitError) in try await queries.commitDiff(commit, path: path, oldPath: oldPath) }
    }

    /// The file as the commit left it (the Source view).
    func source(_ commit: GitCommit, path: String, oldPath: String?) async throws(CommitsError) -> String {
        try await run { () throws(GitError) in try await queries.commitSource(commit, path: path, oldPath: oldPath) }
    }

    /// The commit's whole patch (Copy patch): its files' diffs as they are listed. `truncated`: a diff was cut.
    func patch(_ commit: GitCommit) async throws(CommitsError) -> (text: String, truncated: Bool) {
        let detail = try await self.commit(commit.hash)
        var text = "", truncated = false
        for file in detail.files {
            let diff = try await self.diff(detail.commit, path: file.path, oldPath: file.oldPath)
            text += diff.text
            truncated = truncated || diff.truncated
        }
        return (text, truncated)
    }

    /// The signature checked with the user's own keys and allowed signers on the host; nil when nothing answered.
    func verify(_ hash: String) async -> GitSignatureCheck? { await queries.verify(hash) }
}
