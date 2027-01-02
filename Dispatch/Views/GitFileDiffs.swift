import DispatchCore
import AppKit
import SwiftUI

/// The picked file's diff in the shared view, or why there is none yet.
struct GitCommitDiff: View {
    @Bindable var session: FilesSession

    /// The loaded diff when it is the picked file's in the selected commit: the data layer keys it "<hash>:<path>", so
    /// the same path in another commit, or a diff left from the file picked before, is never shown as this one.
    @MainActor static func shown(_ session: FilesSession) -> GitDiffState? {
        guard let hash = session.selectedCommit, let path = session.commitFile, let state = session.commitDiff,
              state.key == GitCommitsText.diffKey(hash: hash, path: path) else { return nil }
        return state
    }

    /// Source and the lines between hunks read the file as the commit left it; a file the commit deleted has none.
    private func reader(_ diff: GitDiff) -> (@Sendable () async throws -> String)? {
        guard let source = session.source, let root = session.git.repository?.root,
              let detail = session.commitDetail, detail.commit.hash == session.selectedCommit,
              let file = detail.files.first(where: { $0.path == diff.path }), file.kind != .deleted else { return nil }
        let queries = GitQueries(source: source, root: root), commit = detail.commit, oldPath = file.oldPath
        return {
            do throws(GitError) {
                return try await queries.commitSource(commit, path: diff.path, oldPath: oldPath)
            } catch {
                throw GitSourceError(message: error.message)
            }
        }
    }

    var body: some View {
        let state = Self.shown(session)
        GitDiffContainer(session: session, hasSelection: session.commitFile != nil, state: state, identity: state?.key ?? "",
                         source: state?.diff.flatMap(reader), identifierPrefix: "git-commit-diff")
    }
}

/// The picked uncommitted file's diff in the shared view, or why there is none yet.
struct GitUncommittedDiff: View {
    @Bindable var session: FilesSession
    let status: GitStatus

    var body: some View {
        let change = status.changes.first(where: { $0.id == session.changesSelection })
        let state = change.flatMap { change in
            session.changesDiff.flatMap { Self.matches($0, change, in: status) ? $0 : nil }
        }
        GitDiffContainer(session: session, hasSelection: change != nil, state: state, identity: change?.id ?? "",
                         kind: change?.kind, source: change.flatMap(reader), identifierPrefix: "git-changes-diff")
    }

    /// Whether `state` is `change`'s diff. The data layer keys it by `GitChange.id`; a key naming another change in
    /// the list is a diff still being replaced, and any other key is matched by path.
    static func matches(_ state: GitDiffState, _ change: GitChange, in status: GitStatus) -> Bool {
        if state.key == change.id { return true }
        if status.changes.contains(where: { $0.id == state.key }) { return false }
        return state.diff.map { $0.path == change.path } ?? state.loading
    }

    /// Source reads the working tree, which is the change's new side for unstaged and untracked files, and for a staged
    /// one only while it has no unstaged change on top; otherwise (and for a deletion) the diff's new side shows.
    private func reader(_ change: GitChange) -> (@Sendable () async throws -> String)? {
        guard let source = session.source, let repository = session.git.repository,
              GitSourcePolicy.readsWorkingTree(change, changes: status.changes) else { return nil }
        let path = FilesPath.join(repository.root, change.path)
        return { try await GitChangesText.readSource(path, from: source) }
    }
}

extension GitChangesText {
    /// Source shows text up to the preview's 2 MB; past it, or for a file that is not text, it says so.
    static let sourceLimit: UInt64 = 2_000_000

    /// The working-tree file Source shows, read through the tab's source like the preview.
    static func readSource(_ path: String, from source: any FilesSource) async throws -> String {
        do {
            let (data, _) = try await source.read(path, offset: 0, length: sourceLimit + 1, revision: nil)
            if UInt64(data.count) > sourceLimit { throw GitSourceError(message: "Over 2 MB · the terminal shows the rest") }
            if data.contains(0) { throw GitSourceError(message: "Binary file · no source to show") }
            return String(decoding: data, as: UTF8.self)
        } catch let error as FilesSourceError {
            throw GitSourceError(message: error.message)
        }
    }
}

/// Why Source shows no text, in the words the pane shows.
struct GitSourceError: LocalizedError {
    let message: String
    var errorDescription: String? { message }
}

/// What a commit's and an uncommitted file's diff share: the diff, or that it loads or failed.
struct GitDiffContainer: View {
    @Bindable var session: FilesSession
    let hasSelection: Bool
    let state: GitDiffState?
    let identity: String
    var kind: GitChangeKind? = nil
    let source: (@Sendable () async throws -> String)?
    let identifierPrefix: String

    var body: some View {
        VStack(spacing: 0) {
            if !hasSelection {
                EmptyView()
            } else if let state, let diff = state.diff {
                GitDiffView(diff: diff, parsed: state.parsed, mode: $session.diffMode, kind: kind, source: source).id(identity)
            } else if let error = state?.error {
                GitCentredNote(text: error, identifier: "\(identifierPrefix)-error").frame(height: 64)
            } else {
                GitDelayedSpinner().frame(height: 64).accessibilityIdentifier("\(identifierPrefix)-loading")
            }
        }
        .frame(maxWidth: .infinity)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier(identifierPrefix)
    }
}
