import DispatchCore
import Foundation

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
