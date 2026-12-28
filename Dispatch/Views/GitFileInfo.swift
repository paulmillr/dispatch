import DispatchCore
import SwiftUI

/// The file open on one column in Commits (`FilesSession.drilledFile`): which of the commit's (or the uncommitted) files.
struct GitOpenedFile {
    let change: GitChange
    /// From 0, among `count`.
    let index: Int
    let count: Int

    @MainActor init?(_ session: FilesSession) {
        guard session.drilledFile else { return nil }
        let files = session.showsUncommitted ? session.orderedChanges : session.commitDetail?.files ?? []
        guard let index = files.firstIndex(where: {
            session.showsUncommitted ? $0.id == session.changesSelection : $0.path == session.commitFile
        }) else { return nil }
        change = files[index]; self.index = index; count = files.count
    }

    /// Its loaded diff.
    @MainActor func diff(_ session: FilesSession) -> GitDiff? {
        if session.showsUncommitted {
            guard let status = session.status, let state = session.changesDiff,
                  GitUncommittedDiff.matches(state, change, in: status) else { return nil }
            return state.diff
        }
        guard let hash = session.selectedCommit, let state = session.commitDiff,
              state.key == GitCommitsText.diffKey(hash: hash, path: change.path) else { return nil }
        return state.diff
    }

    @MainActor func counts(_ session: FilesSession) -> GitCounts {
        let diff = change.binary ? diff(session) : nil
        return GitCounts(additions: change.additions, deletions: change.deletions,
                         binary: change.binary ? GitChangesText.binary(old: change.oldSize ?? diff?.oldSize, new: change.newSize ?? diff?.newSize,
                                                                       kind: change.kind) : nil)
    }
}

/// What the "…" of a commit's opened file opens: how its diff shows, its path and the diff to copy, and the commit it is in.
struct GitFileInfo: View {
    @Environment(\.chatTheme) private var theme
    @Environment(\.appTypography) private var typography
    @Bindable var session: FilesSession
    let file: GitOpenedFile

    var body: some View {
        FileInfoPanel {
            HStack(spacing: 18) {
                GitDiffModePicker(mode: $session.diffMode, source: "Whole file")
                FileInfoToggle(title: "Wrap lines", identifier: "file-info-wrap",
                               isOn: Binding(get: { session.diffWrap ?? session.compactView }, set: { session.diffWrap = $0 }))
            }
            FileInfoRule()
            FileInfoCopy(text: file.change.oldPath.map { "\($0) → \(file.change.path)" } ?? file.change.path, title: "Copy Path",
                         identifier: "file-info-copy-path") { GitPasteboard.copy(file.change.path) }
            if let diff = file.diff(session), !diff.binary {
                FileInfoCopy(text: position, title: "Copy Diff", identifier: "file-info-copy-diff") { GitPasteboard.copy(diff.text) }
            } else {
                Text(verbatim: position)
            }
            if !session.showsUncommitted, let commit = GitCommitsText.selected(session) {
                FileInfoRule()
                VStack(alignment: .leading, spacing: 3) {
                    Text(verbatim: commit.subject).foregroundStyle(theme.ink).fixedSize(horizontal: false, vertical: true)
                    Text(verbatim: "\(commit.short) · \(GitCommitsText.ago(commit.date, at: System.date()))")
                }
            }
        }
    }

    private var position: String { "File \(file.index + 1) of \(file.count)" }
}

// MARK: The panel's parts, Files' too (`FilePreviewInfo`)

struct FileInfoPanel<Content: View>: View {
    @Environment(\.chatTheme) private var theme
    @Environment(\.appTypography) private var typography
    @ViewBuilder let content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 10) { content }
            .font(typography, .body).foregroundStyle(theme.muted)
            .padding(14).frame(width: 340, alignment: .leading)
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("file-info")
    }
}

struct FileInfoRule: View {
    @Environment(\.chatTheme) private var theme
    var body: some View { Rectangle().fill(theme.border).frame(height: 1) }
}

struct FileInfoToggle: View {
    @Environment(\.chatTheme) private var theme
    let title: String
    let identifier: String
    @Binding var isOn: Bool
    var body: some View {
        Toggle(title, isOn: $isOn).toggleStyle(.checkbox).foregroundStyle(theme.ink).fixedSize()
            .accessibilityIdentifier(identifier)
    }
}

/// A line of text and what copies it, which then says so.
struct FileInfoCopy: View {
    let text: String
    let title: String
    var help: String? = nil
    let identifier: String
    let copy: () -> Void
    @State private var copied = false

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Text(verbatim: TextRendering.visible(text))
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
                .accessibilityIdentifier(identifier + "-text")
            Button(copied ? "Copied" : title) { copy(); copied = true }
                .buttonStyle(FilePreviewButtonStyle(prominent: false))
                .help(help ?? title)
                .accessibilityLabel(title)
                .accessibilityIdentifier(identifier)
        }
    }
}

/// The "…" at a file bar's end and the panel it opens.
struct FileInfoButton<Panel: View>: View {
    @Environment(\.chatTheme) private var theme
    @Binding var shown: Bool
    var help = "View options and details"
    @ViewBuilder let panel: () -> Panel

    var body: some View {
        Button { shown.toggle() } label: { Image(systemName: "ellipsis").font(.system(size: 12)).frame(width: 14, height: 14) }
            .buttonStyle(FilePreviewIconButtonStyle(on: shown))
            .help(help)
            .accessibilityLabel("View options and details")
            .accessibilityIdentifier("file-more")
            .popover(isPresented: $shown) {
                panel()
                    .flatBackground(theme.sidebar)
                    .preferredColorScheme(theme.isDark ? .dark : .light)
            }
    }
}
