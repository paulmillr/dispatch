import DispatchCore
import SwiftUI
import UIKit

/// What a tapped commit unfolds to under its title: its hash, author, signature and branches as there is no room for them
/// in the row, its message, and its files by folder.
struct CommitUnfolded: View {
    let log: CommitsLog
    let commit: GitCommit
    let columns: CommitColumns
    let files: CommitFiles.Layout
    let patched: (CommitsLog.Patch) -> Void
    let open: (GitChange) -> Void
    @Environment(\.filesPaneSelection) private var selection

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: 12) {
                if !columns.wide || !commit.refs.isEmpty { meta }
                if !commit.body.isEmpty {
                    // Fewer lines where they are longer, so that the files start high.
                    CommitMessage(text: GitMessage.unwrapped(commit.body), lines: columns.wide ? 4 : 6)
                        .frame(maxWidth: 720, alignment: .leading)
                }
            }
            .padding(.bottom, 10)
            switch log.detail(commit.hash) {
            case .loaded(let detail)?:
                if detail.files.isEmpty {
                    Text(commit.parents.count > 1 ? "The merge changed nothing against its first parent." : "No files changed.")
                        .font(.subheadline).foregroundStyle(.secondary)
                } else {
                    CommitFiles(files: detail.files, root: log.queries?.root, layout: files, log: log,
                                selected: selection?.revision == commit.hash ? selection?.path : nil, open: open)
                }
            case .failed(let message)?:
                VStack(alignment: .leading, spacing: 8) {
                    Label(message, systemImage: "exclamationmark.triangle").font(.subheadline).foregroundStyle(.secondary)
                    Button("Try again") { Task { await log.open(commit.hash) } }.buttonStyle(.glass)
                }
            case .loading?, nil:
                CommitFilesLoading(size: log.size(commit.hash), layout: files)
            }
        }
        // Its files again after a dropped connection, and its signature's verdict.
        .task(id: log.queries?.identity) { await log.open(commit.hash) }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("commit-detail")
    }

    private var meta: some View {
        HStack(spacing: 8) {
            if !columns.wide {
                CommitEndButton(log: log, commit: commit, subject: .hash, glass: .inset, patched: patched) { Text(verbatim: commit.short).monospacedDigit() }
                    .fixedSize()
            }
            if columns.author == .hidden {
                CommitEndButton(log: log, commit: commit, subject: .author, glass: .inset, patched: patched) {
                    HStack(spacing: 5) {
                        Text(verbatim: commit.author)
                        if let kind = commit.signature { CommitSignatureBadge(kind: kind, check: log.checks[commit.hash]) }
                    }
                }
            } else if !columns.wide, let kind = commit.signature {
                CommitEndButton(log: log, commit: commit, subject: .signature, glass: .inset, patched: patched) {
                    CommitSignatureBadge(kind: kind, check: log.checks[commit.hash])
                }
            }
            // Cut first where the line is too long.
            if !commit.refs.isEmpty { CommitRefWords(refs: commit.refs).layoutPriority(-1) }
        }
        .font(.subheadline)
        .lineLimit(1)
    }
}

/// What "Not committed" unfolds to: the working tree's files by folder, each with its area where it is staged. The status
/// is `WorkingTreeChanges`' (read on appear, on the shared clock's 15 s ticks while shown, 30 s under frugal mode, on
/// foregrounding, on pull and when an agent's turn ends); a failed read keeps the last list, and while the host is
/// offline (S3) nothing is read.
struct UncommittedUnfolded: View {
    let context: UncommittedContext
    let log: CommitsLog
    let files: CommitFiles.Layout
    let open: (GitChange) -> Void
    @Environment(\.scenePhase) private var phase
    @Environment(\.filesPaneSelection) private var selection

    /// A commit moved HEAD, or nothing is left to commit: the history is another.
    private struct Place: Equatable {
        let head: String?
        let clean: Bool
    }

    var body: some View {
        let changes = context.changes, listed = changes.status.map(UncommittedFiles.listed)
        VStack(alignment: .leading, spacing: 8) {
            if let status = changes.status, let listed {
                if listed.isEmpty {
                    Text("The working tree matches \(GitChangesText.branch(status)).").font(.subheadline).foregroundStyle(.secondary)
                } else {
                    CommitFiles(files: listed, root: context.place.root, layout: files, log: log, uncommitted: true,
                                selected: selection?.isUncommitted == true ? selection?.path : nil, area: selection?.uncommittedArea, open: open)
                }
                if status.truncated { note("Too many changes: \(GitChangesText.truncated(status))") }
                if let failure = changes.failure, !context.offline, !failure.transient { note(failure.message) }
            } else if let failure = changes.failure, !context.offline {
                Label(failure.message, systemImage: "exclamationmark.triangle").font(.subheadline).foregroundStyle(.secondary)
                Button("Try again") { Task { await changes.refresh(fresh: true) } }.buttonStyle(.glass)
            } else if context.offline {
                note("The changes show once \(context.host) is back.")
            } else {
                CommitFilesLoading(size: log.uncommittedSize, layout: files)
            }
        }
        .padding(.top, 2)
        .task(id: context.place) { await changes.watch() }
        .onChange(of: phase) { _, phase in
            if phase == .active { Task { await changes.refresh(fresh: true) } }
        }
        .onChange(of: changes.status.map { Place(head: $0.head, clean: UncommittedFiles.listed($0).isEmpty) }) { old, new in
            if old != nil, new != nil { Task { await log.refresh() } }
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("uncommitted-detail")
    }

    private func note(_ text: String) -> some View {
        Text(text).font(.footnote).foregroundStyle(.secondary)
    }
}

/// A commit's message: its first `lines`, and More right after their last words, which shows the rest with Less at its end.
struct CommitMessage: View {
    let text: String
    let lines: Int
    @State private var expanded = false
    /// 0 until the text is laid out; it is cut to this width.
    @State private var width: CGFloat = 0
    @Environment(\.dynamicTypeSize) private var type

    static let more = "More"
    private static let toggle = URL(string: "dispatch-commit-message:toggle")!

    var body: some View {
        let font = CommitFont.of(.subheadline, type), medium = UIFont.systemFont(ofSize: font.pointSize, weight: .medium)
        let cut = width > 0 ? GitMessage.cut(text, lines: lines, width: width, font: font, more: Self.more, moreFont: medium) : nil
        prose(cut, medium)
            .font(Font(font))
            .lineSpacing(3)
            .foregroundStyle(.secondary)
            // Until it is measured, as many lines as it will have.
            .lineLimit(width > 0 ? nil : lines)
            .textSelection(.enabled)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
            .environment(\.openURL, OpenURLAction { url in
                guard url == Self.toggle else { return .systemAction }
                expanded.toggle()
                return .handled
            })
            .accessibilityActions { if cut != nil { Button(expanded ? "Less" : Self.more) { expanded.toggle() } } }
            .accessibilityIdentifier("commit-body")
    }

    private func prose(_ cut: String?, _ medium: UIFont) -> Text {
        guard let cut else { return Text(verbatim: text) }
        var word = AttributedString(expanded ? "Less" : Self.more)
        word.link = Self.toggle
        word.foregroundColor = Color.primary
        word.font = Font(medium)
        return Text(AttributedString(expanded ? text + " " : cut + "… ") + word)
    }
}

// MARK: Files

/// A commit's files: how many and their exact lines over them, then each with its letter unless it is only modified and a bar
/// for how much it changed. Of a large commit the largest (`GitFilePreview`), each with its folder after its name, until the
/// total is tapped; else all of them under their folders. One tapped opens its code.
struct CommitFiles: View {
    /// The columns the files fill, `gap` apart.
    struct Layout: Equatable {
        var columns = 1
        var column: CGFloat = 0
        /// The files a large commit's preview shows.
        var preview: Int { columns > 1 ? GitFilePreview.wide : GitFilePreview.narrow }
    }

    let files: [GitChange]
    /// The repository's top folder, whose name its own files stand under.
    let root: String?
    let layout: Layout
    let log: CommitsLog
    var uncommitted = false
    /// The file whose code shows beside the log.
    var selected: String? = nil
    var area: GitChangeArea? = nil
    let open: (GitChange) -> Void

    static let gap: CGFloat = 28
    static func count(_ files: Int) -> String { "\(FilesFormatting.count(files)) \(files == 1 ? "file" : "files")" }

    var body: some View {
        let previews = GitFilePreview.applies(files.count) && !log.listsAll
        let shown = previews ? [] : GitFolder.folders(files)
        let filled = layout.columns > 1 ? GitFolder.columns(shown, count: layout.columns) : []
        let across = previews && layout.columns > 1 ? 2 : 1
        VStack(alignment: .leading, spacing: 0) {
            CommitFilesTotal(size: GitCommitSize(files), hidden: previews ? files.count - layout.preview : 0) { log.listsAll = true }
            if previews {
                let order = GitFilePreview.order(files), at = order.firstIndex(where: isSelected)
                let first = Array(order.prefix(GitFilePreview.shown(layout.preview, reaching: at))), half = (first.count + across - 1) / across
                HStack(alignment: .top, spacing: Self.gap) {
                    ForEach(0..<across, id: \.self) { place in
                        VStack(spacing: 0) {
                            ForEach(first[(place * half)..<min(first.count, (place + 1) * half)]) { row($0, folder: ($0.path as NSString).deletingLastPathComponent, after: true, plain: true) }
                        }
                        .frame(maxWidth: .infinity, alignment: .top)
                    }
                }
            } else if filled.count > 1 {
                HStack(alignment: .top, spacing: Self.gap) {
                    ForEach(filled.indices, id: \.self) { place in
                        LazyVStack(spacing: 0) { rows(filled[place], named: true) }.frame(maxWidth: .infinity, alignment: .top)
                    }
                }
            } else {
                // Lazy: a commit of thousands of files builds only the rows in sight.
                LazyVStack(spacing: 0) { rows(shown) }
            }
        }
        .frame(width: layout.columns > 1 ? across > 1 ? min(width(layout.columns), 1_040) : width(max(1, filled.count)) : nil)
    }

    private func isSelected(_ file: GitChange) -> Bool { selected == file.path && (area == nil || area == file.area) }

    private func row(_ file: GitChange, folder: String?, after: Bool = false, plain: Bool) -> some View {
        CommitFileRow(file: file, folder: folder, after: after, plain: plain, uncommitted: uncommitted, selected: isSelected(file)) { open(file) }
            .id("file:" + file.path)
    }

    private func width(_ columns: Int) -> CGFloat { layout.column * CGFloat(columns) + Self.gap * CGFloat(columns - 1) }

    /// `named`: every folder has its own row, one of a single file too, and some room over it.
    private func rows(_ shown: [GitFolder], named: Bool = false) -> some View {
        // No folder's icon to stand under.
        let plain = !named && shown.allSatisfy { $0.files.count == 1 }
        return ForEach(shown) { folder in
            // A folder's only file says the folder itself: a label for one row would take as much room.
            let lone = !named && folder.files.count == 1
            // A file with its own path after a folder's files is not one of them.
            if named || lone, let before = shown.firstIndex(of: folder), before > 0, named || shown[before - 1].files.count > 1 {
                Color.clear.frame(height: named ? 10 : 6)
            }
            if !lone { CommitFolderRow(path: folder.path, root: root) }
            ForEach(folder.files) { file in
                row(file, folder: lone ? folder.path : nil, plain: plain)
            }
        }
    }
}

/// While a commit's files are read: about the room they will take, so that the history under them moves little.
struct CommitFilesLoading: View {
    let size: GitCommitSize?
    let layout: CommitFiles.Layout
    @ScaledMetric(relativeTo: .subheadline) private var height: CGFloat = CommitFileRow.height

    var body: some View {
        let rows = size.map { size in
            let previews = GitFilePreview.applies(size.files), across = previews ? min(layout.columns, 2) : layout.columns
            return ((previews ? layout.preview : size.files) + across - 1) / across + 2
        } ?? 1
        HStack(spacing: 8) {
            ProgressView()
            Text("Reading the files…").font(.subheadline).foregroundStyle(.secondary)
        }
        .frame(minHeight: height)
        .frame(minHeight: CGFloat(rows) * height, alignment: .top)
        .accessibilityElement(children: .combine)
    }
}

/// The list's total, over it and a rule so that it does not read as one more file; while some are left out, a tap lists
/// them all.
private struct CommitFilesTotal: View {
    let size: GitCommitSize
    let hidden: Int
    let more: () -> Void
    @ScaledMetric(relativeTo: .subheadline) private var height: CGFloat = 38

    var body: some View {
        let files = CommitFiles.count(size.files), text = hidden > 0 ? "Show all \(files)" : files
        let row = HStack(spacing: 6) {
            Text(verbatim: text).fontWeight(hidden > 0 ? .medium : .regular).foregroundStyle(hidden > 0 ? .primary : .secondary)
            if hidden > 0 { Image(systemName: "chevron.down").font(.caption2.weight(.semibold)).foregroundStyle(.secondary) }
            Spacer(minLength: 8)
            MobileCounts(added: size.additions, deleted: size.deletions, font: .subheadline.monospacedDigit())
        }
        .font(.subheadline)
        .lineLimit(1)
        .frame(minHeight: height)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.hairline).frame(height: 0.5) }
        .contentShape(Rectangle())
        let spoken = [text, MobileCounts.spoken(added: size.additions, deleted: size.deletions)].filter { !$0.isEmpty }.joined(separator: ", ")
        Group {
            if hidden > 0 {
                Button(action: more) { row }.buttonStyle(.plain).accessibilityLabel(spoken)
            } else {
                row.accessibilityElement(children: .ignore).accessibilityLabel(spoken)
            }
        }
        .accessibilityIdentifier("commit-files-total")
        .padding(.bottom, 6)
    }
}

/// A folder over its files: a quiet label, its path cut at its start where it does not fit; the repository's name for its
/// top.
private struct CommitFolderRow: View {
    let path: String
    let root: String?
    @ScaledMetric(relativeTo: .subheadline) private var mark: CGFloat = CommitFileRow.mark
    @ScaledMetric(relativeTo: .subheadline) private var height: CGFloat = 32

    var body: some View {
        let name = path.isEmpty ? root.map { ($0 as NSString).lastPathComponent } ?? "/" : path
        HStack(spacing: CommitFileRow.step) {
            Image(systemName: "folder").font(.footnote).frame(width: mark)
            Text(verbatim: name).font(.subheadline).lineLimit(1).truncationMode(.head)
        }
        .foregroundStyle(.secondary)
        .frame(maxWidth: .infinity, minHeight: height, alignment: .leading)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(name)
        .accessibilityAddTraits(.isHeader)
    }
}

/// A file: its name (after its folder where it has no row of its own), its letter unless it is only modified, and its bar.
struct CommitFileRow: View {
    let file: GitChange
    let folder: String?
    /// The folder stands after the name, which the preview is read by.
    var after = false
    /// Its name starts on the list's edge: nothing in the list has a folder's icon before its name.
    let plain: Bool
    let uncommitted: Bool
    /// Its code shows beside the log.
    let selected: Bool
    let open: () -> Void

    static let height: CGFloat = 38, mark: CGFloat = 18, step: CGFloat = 8
    @ScaledMetric(relativeTo: .subheadline) private var height: CGFloat = Self.height
    @ScaledMetric(relativeTo: .subheadline) private var mark: CGFloat = Self.mark
    @ScaledMetric(relativeTo: .subheadline) private var bar: CGFloat = 36

    var body: some View {
        let letter = UncommittedFiles.letter(file.kind), staged = uncommitted && file.area == .staged
        Button(action: open) {
            HStack(spacing: Self.step) {
                if !plain { Color.clear.frame(width: mark, height: 1) }
                HStack(spacing: 0) {
                    if !after, let folder, !folder.isEmpty {
                        Text(verbatim: folder + "/").foregroundStyle(.secondary).truncationMode(.head)
                    }
                    Text(verbatim: name).foregroundStyle(.primary).truncationMode(.middle).layoutPriority(1)
                }
                .lineLimit(1)
                // Most files are modified, which their bar says already: only the other letters show.
                if file.kind != .modified {
                    Text(verbatim: letter).font(.caption.monospaced().weight(.bold)).foregroundStyle(GitStatusBadge.color(letter))
                }
                // Both sides of a file changed again since `git add` are listed.
                if staged { Text("staged").font(.caption).foregroundStyle(.secondary).fixedSize() }
                if after, let folder, !folder.isEmpty {
                    Text(verbatim: folder).font(.footnote).foregroundStyle(.secondary).lineLimit(1).truncationMode(.head).layoutPriority(-1)
                }
                Spacer(minLength: 4)
                if file.binary {
                    Text("binary").font(.caption).foregroundStyle(.secondary)
                } else {
                    CommitSizeBar(additions: file.additions ?? 0, deletions: file.deletions ?? 0, width: bar)
                }
            }
            .font(.subheadline)
            .frame(maxWidth: .infinity, minHeight: height, alignment: .leading)
            .background { if selected { RoundedRectangle(cornerRadius: 8, style: .continuous).fill(Color.lens).padding(.horizontal, -8) } }
            .contentShape(Rectangle())
        }
        .buttonStyle(CommitFileRowStyle())
        .contextMenu { Button("Copy path", systemImage: "doc.on.doc") { UIPasteboard.general.string = file.path } }
        .accessibilityLabel(Self.spoken(file) + (staged ? ", staged" : ""))
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityIdentifier((uncommitted ? "uncommitted-file-" : "commit-file-") + file.path)
    }

    /// A renamed file's old name before its own.
    private var name: String {
        // An untracked folder git lists whole keeps its slash.
        let own = file.path.hasSuffix("/") ? (String(file.path.dropLast()) as NSString).lastPathComponent + "/" : (file.path as NSString).lastPathComponent
        guard let old = file.oldPath.map({ ($0 as NSString).lastPathComponent }), old != own else { return own }
        return old + " → " + own
    }

    static func spoken(_ file: GitChange) -> String {
        [GitChangesText.path(file), GitStatusBadge.spoken(UncommittedFiles.letter(file.kind)),
         MobileCounts.spoken(added: file.additions ?? 0, deleted: file.deletions ?? 0)].filter { !$0.isEmpty }.joined(separator: ", ")
    }
}

private struct CommitFileRowStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .background {
                if configuration.isPressed { RoundedRectangle(cornerRadius: 8, style: .continuous).fill(Color.lens).padding(.horizontal, -8) }
            }
            .hoverEffect(.highlight)
    }
}

/// A file's lines added and removed as one bar, green then red, ending at the list's edge: a length means the same in
/// every commit (`GitCommitSize.bar`).
struct CommitSizeBar: View {
    let additions: Int
    let deletions: Int
    let width: CGFloat

    var body: some View {
        let lines = additions + deletions, length = lines <= 0 ? 0 : max(3, width * GitCommitSize.bar(lines))
        HStack(spacing: 0) {
            Rectangle().fill(Color.added).frame(width: length * CGFloat(additions) / CGFloat(max(1, lines)))
            Rectangle().fill(Color.removed).frame(width: length * CGFloat(deletions) / CGFloat(max(1, lines)))
        }
        .frame(height: 6)
        .clipShape(RoundedRectangle(cornerRadius: 1.5))
        .frame(width: width, alignment: .trailing)
        .accessibilityHidden(true)
    }
}
