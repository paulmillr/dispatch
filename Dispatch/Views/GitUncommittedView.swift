import DispatchCore
import AppKit
import SwiftUI

// The uncommitted changes as Commits shows them once their row is selected: like a commit, a summary (what is
// uncommitted, on which branch), the changed files, and under them the picked file's diff. The files are the status's,
// grouped Staged, Unstaged, Untracked when more than one holds some; the picked one is `FilesSession.changesSelection`
// and the git data layer loads its diff into `changesDiff`.

/// "Uncommitted changes" over the files: the branch, how many files and their totals, and whether the status was cut
/// short or left folders out.
struct GitUncommittedSummary: View {
    let session: FilesSession
    let status: GitStatus
    @Environment(\.appTypography) private var typography

    var body: some View {
        let palette = Chrome.palette
        VStack(alignment: .leading, spacing: 8) {
            // On one column the header names it already.
            if !session.drilled {
                Text("Uncommitted changes")
                    .font(.system(size: typography.size(offset: 1.5), weight: .semibold))
                    .foregroundStyle(palette.ink)
                    .accessibilityIdentifier("git-commit-subject")
            }
            HStack(spacing: 10) {
                HStack(spacing: 5) {
                    Image(systemName: "arrow.triangle.branch").font(typography.symbol(.caption))
                    Text(verbatim: GitChangesText.branch(status)).truncationMode(.middle)
                }
                .foregroundStyle(palette.green)
                .help(FilesHeader.branchHelp(status))
                Text("·").foregroundStyle(palette.faint)
                Text(verbatim: GitCommitsText.files(status.changedFiles))
                if status.truncated {
                    // The helper cut the status at its bound: the counts are of what arrived.
                    Text("·").foregroundStyle(palette.faint)
                    Text(verbatim: GitChangesText.truncated(status))
                        .foregroundStyle(palette.warning)
                        .help("The status was cut at the helper’s bound; the shell has the rest")
                        .accessibilityIdentifier("git-changes-truncated")
                }
                if !status.unscanned.isEmpty {
                    // A home that is a repository: macOS would ask before git read these, on every status.
                    Text("·").foregroundStyle(palette.faint)
                    Text(verbatim: "\(status.unscanned.count == 1 ? status.unscanned[0] : "\(status.unscanned.count) folders") not scanned")
                        .help("Untracked files in " + status.unscanned.joined(separator: ", ")
                              + " aren’t listed: macOS asks before Dispatch reads these folders, so the status leaves them out")
                        .accessibilityIdentifier("git-changes-unscanned")
                }
                Spacer(minLength: 0)
            }
            .font(typography, .body)
            .foregroundStyle(palette.muted)
            .lineLimit(1)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(EdgeInsets(top: 14, leading: 16, bottom: 12, trailing: 16))
        .overlay(alignment: .bottom) { palette.separator.frame(height: 1) }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("git-changes-summary")
    }
}

/// "CHANGED FILES 3  +12 −5" and the uncommitted files, as a commit's; a click (or ↑↓ once ⏎ moved focus here) picks
/// the diff below.
struct GitUncommittedFiles: View {
    @Bindable var session: FilesSession
    let status: GitStatus
    var focus: FocusState<GitCommitsFocus?>.Binding
    /// The summary's scroll view: the arrows keep the picked file in sight.
    let proxy: ScrollViewProxy
    @Environment(\.appTypography) private var typography
    /// One column: a file opens its diff in the summary's place (`FilesSession.narrowFile`).
    @Environment(\.filesSplitNarrow) private var narrow

    var body: some View {
        let palette = Chrome.palette
        let ordered = GitChangesText.ordered(status)
        // One area needs no name: the header says it all.
        let grouped = GitChangeArea.allCases.filter { !status.changes(in: $0).isEmpty }.count > 1
        VStack(spacing: 0) {
            HStack(spacing: 0) {
                Text("CHANGED FILES").tracking(0.4)
                Text(verbatim: " \(FilesFormatting.count(status.changedFiles))").foregroundStyle(palette.muted)
                Spacer(minLength: 8)
                GitCounts(additions: status.additions, deletions: status.deletions, totals: true)
                    .font(typography, .body)
                    .accessibilityIdentifier("git-changes-totals")
            }
            .font(typography, .caption)
            .foregroundStyle(palette.detail)
            .padding(.horizontal, 16)
            .frame(height: typography.expanded(28))
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("git-commit-files-header")
            LazyVStack(spacing: 0) {
                ForEach(GitChangeArea.allCases, id: \.self) { area in
                    let changes = status.changes(in: area)
                    if !changes.isEmpty {
                        if grouped { group(area, count: changes.count) }
                        ForEach(changes) { change in
                            // A button, not a tap gesture, as for the log's rows.
                            Button {
                                session.changesSelection = change.id
                                session.commitDiffFocusPending = false
                                focus.wrappedValue = .files
                                if narrow { session.narrowFile = true }
                            } label: {
                                GitCommitFileRow(file: change, selected: change.id == session.changesSelection,
                                                 diff: diff(for: change),
                                                 identifier: "git-change-\(change.area.rawValue)-\(change.path)")
                            }
                            .buttonStyle(.plain)
                            .id(Self.rowID(change.id))
                        }
                    }
                }
            }
            .focusable()
            .focusEffectDisabled()
            .focused(focus, equals: .files)
            .onKeyPress(.upArrow) { move(-1, in: ordered) }
            .onKeyPress(.downArrow) { move(1, in: ordered) }
            .onKeyPress(.home) { move(-ordered.count, in: ordered) }
            .onKeyPress(.end) { move(ordered.count, in: ordered) }
            // ⏎ and → give the picked file's diff the keyboard (one column: in the summary's place); esc there comes
            // back.
            .onKeyPress(.return) { open() }
            .onKeyPress(.rightArrow) { open() }
            .onKeyPress(.leftArrow) { leave() }
            .onKeyPress(.escape) { leave() }
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("git-commit-files")
        }
        .padding(.bottom, 6)
    }

    private func group(_ area: GitChangeArea, count: Int) -> some View {
        HStack {
            Text(GitChangesText.title(area)).fontWeight(.semibold).foregroundStyle(Chrome.palette.ink)
            Spacer(minLength: 8)
            Text(verbatim: FilesFormatting.count(count)).foregroundStyle(Chrome.palette.detail)
        }
        .font(typography, .body)
        .padding(.horizontal, 16)
        .frame(height: typography.expanded(26))
        .padding(.top, 4)
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("git-changes-group-\(area.rawValue)")
    }

    /// The loaded diff when it is this change's: it carries a binary's sizes when the status did not.
    private func diff(for change: GitChange) -> GitDiff? {
        guard change.binary, change.id == session.changesSelection, let state = session.changesDiff,
              GitUncommittedDiff.matches(state, change, in: status) else { return nil }
        return state.diff
    }

    /// The keyboard back to the log, and on one column the log back in sight.
    private func leave() -> KeyPress.Result {
        session.narrowDetail = false
        focus.wrappedValue = .list
        return .handled
    }

    private func open() -> KeyPress.Result {
        guard session.changesSelection != nil else { return .ignored }
        if narrow { session.narrowFile = true }
        // The diff may still be loading, or mounting on one column: it takes the keyboard when it shows.
        session.commitDiffFocusPending = true
        session.commitDiffFocus = System.uuid()
        return .handled
    }

    private func move(_ step: Int, in ordered: [GitChange]) -> KeyPress.Result {
        guard let next = GitChangesText.moved(session.changesSelection, by: step, in: ordered) else { return .ignored }
        if next != session.changesSelection { session.changesSelection = next }
        session.commitDiffFocusPending = false
        proxy.scrollTo(Self.rowID(next))
        return .handled
    }

    /// A file row's scroll identity, apart from the log's hashes and the uncommitted row.
    private static func rowID(_ id: String) -> String { "change:" + id }
}

/// The picked uncommitted file's diff in the shared view, or why there is none yet.
struct GitUncommittedDiff: View {
    @Bindable var session: FilesSession
    let status: GitStatus
    /// Under the files, a rule between them; alone in their place (one column), none.
    var framed = true
    /// esc in the diff: the files take the keyboard back (one column: back to them).
    var leave: () -> Void = {}

    var body: some View {
        let palette = Chrome.palette
        VStack(spacing: 0) {
            if framed { palette.controlBorder.frame(height: 1) }
            if let change = status.changes.first(where: { $0.id == session.changesSelection }) {
                if let state = session.changesDiff, Self.matches(state, change, in: status) {
                    if let diff = state.diff {
                        GitDiffView(diff: diff, parsed: state.parsed, mode: $session.diffMode, wrap: $session.diffWrap,
                                    kind: change.kind, source: reader(change), focusRequest: session.commitDiffFocus,
                                    onEscape: leave, session: session, focusOnAppear: session.commitDiffFocusPending)
                            // Each change gets its own folds, scroll and Source read.
                            .id(change.id)
                            .onChange(of: session.diffFocused) { _, focused in
                                if focused { session.commitDiffFocusPending = false }
                            }
                    } else if let error = state.error {
                        GitCentredNote(text: error, identifier: "git-changes-diff-error")
                    } else {
                        GitDelayedSpinner().accessibilityIdentifier("git-changes-diff-loading")
                    }
                } else {
                    GitDelayedSpinner().accessibilityIdentifier("git-changes-diff-loading")
                }
            } else {
                Color.clear
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("git-changes-diff")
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
