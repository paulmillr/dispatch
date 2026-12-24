import DispatchCore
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

    /// The commit's whole patch (Copy patch): its files' diffs as they are listed. `truncated`: a diff was cut.
    func patch(_ commit: GitCommit) async throws(CommitsError) -> (text: String, truncated: Bool) {
        do throws(GitError) {
            let detail = try await queries.commit(commit.hash)
            var text = "", truncated = false
            for file in detail.files {
                let diff = try await queries.commitDiff(detail.commit, path: file.path, oldPath: file.oldPath)
                text += diff.text
                truncated = truncated || diff.truncated
            }
            return (text, truncated)
        } catch {
            throw CommitsError(error, host: host)
        }
    }
}
