import SwiftUI
import UIKit

/// What the uncommitted detail sees of its tab: the working tree's place, the tab, the host's name, the branch the tab's
/// facts name, whether the host is offline (S3: the list dims), read through the composition's `MobileWorkingTree`.
struct UncommittedContext {
    let store: MobileWorkingTree
    let place: WorkingTreePlace
    let tab: TabRef
    let host: String
    let branch: String?
    let offline: Bool

    @MainActor var changes: WorkingTreeChanges { store.changes(place) }
}

/// The uncommitted changes as a commit lists its files, apart from the views so the tests read them: the areas shown
/// as groups only when more than one is present; a path changed in two areas is a row in each.
enum UncommittedFiles {
    struct Group: Equatable {
        /// Nil: the only area present, listed without a heading.
        let area: GitChangeArea?
        let changes: [GitChange]
    }

    /// The changes to list (git's ignored files never are).
    static func listed(_ status: GitStatus) -> [GitChange] { status.changes.filter { $0.kind != .ignored } }

    /// Staged, Unstaged, Untracked in that order, each only when it has changes; one group without a heading when only
    /// one area has.
    static func groups(_ status: GitStatus) -> [Group] {
        let changes = listed(status)
        let areas = GitChangeArea.allCases.filter { area in changes.contains { $0.area == area } }
        if areas.count <= 1 { return changes.isEmpty ? [] : [Group(area: nil, changes: changes)] }
        return areas.map { area in Group(area: area, changes: changes.filter { $0.area == area }) }
    }

    /// Changed files: a path in two areas counts once.
    static func files(_ status: GitStatus) -> Int { Set(listed(status).map(\.path)).count }

    /// "8 files · +190 −18", the header's line under "Uncommitted changes".
    static func summary(_ status: GitStatus) -> String {
        let files = files(status)
        let counts = listed(status).reduce(into: (0, 0)) { $0.0 += $1.additions ?? 0; $0.1 += $1.deletions ?? 0 }
        let words = [counts.0 > 0 ? "+\(FilesFormatting.count(counts.0))" : nil, counts.1 > 0 ? "−\(FilesFormatting.count(counts.1))" : nil]
            .compactMap { $0 }.joined(separator: " ")
        let named = "\(FilesFormatting.count(files)) \(files == 1 ? "file" : "files")"
        return words.isEmpty ? named : named + " · " + words
    }

    /// The letter `git status` gives the change, as a commit's row shows its own: A, M, D, R, C, T, U for a conflict,
    /// ? untracked.
    static func letter(_ kind: GitChangeKind) -> String {
        switch kind {
        case .untracked: "?"
        case .conflicted: "U"
        case .ignored: "!"
        default: kind.rawValue
        }
    }

    /// A row's path: a rename's or copy's old path and an arrow before it, as a commit's rows say it.
    static func path(_ change: GitChange) -> String {
        guard let old = change.oldPath, change.kind == .renamed || change.kind == .copied else { return change.path }
        return "\(old) → \(change.path)"
    }

    /// The change at `path` in `area`, else the path's first.
    static func change(path: String, area: GitChangeArea?, in status: GitStatus?) -> GitChange? {
        let changes = status?.changes.filter { $0.path == path } ?? []
        return changes.first { $0.area == area } ?? changes.first
    }
}

/// Commits' first row opened (C2's presentation for the working tree): pushed over the tab with the back pill
/// "Commits", or in the iPad's pane beside the log (I3) with its own header. The header names "Uncommitted changes"
/// with the branch beside it, the files and their counts under it; the body is `UncommittedDetailBody`.
struct UncommittedDetailScreen: View {
    let context: UncommittedContext
    /// The iPad's pane beside the log: a header of its own instead of the stack's bar and back pill.
    var pane = false
    @Environment(\.dismiss) private var dismiss
    @Environment(\.tabsColumnWidth) private var column

    static let title = "Uncommitted changes"

    var body: some View {
        let status = context.changes.status
        let branch = context.branch ?? status.map(GitChangesText.branch)
        if pane {
            UncommittedDetailBody(context: context)
                .safeAreaBar(edge: .top, spacing: 0) {
                    PadPaneHeader(title: Self.title) { subtitle(status, branch: branch) } trailing: { menu(status) }
                }
        } else {
            UncommittedDetailBody(context: context)
                .tabsPushedScreen()
                .toolbar {
                    TabsScreenHeader(title: Self.title, column: column, branch: branch) {
                        TabsBackPill(label: "Commits") { dismiss() }
                    } subtitle: {
                        if let status { Text(UncommittedFiles.summary(status)) }
                    } trailing: {
                        menu(status)
                    }
                }
        }
    }

    @ViewBuilder private func subtitle(_ status: GitStatus?, branch: String?) -> some View {
        let parts = [branch, status.map(UncommittedFiles.summary)].compactMap { $0 }
        if !parts.isEmpty { Text(parts.joined(separator: " · ")) }
    }

    /// "…": copy the changed paths, one a line.
    private func menu(_ status: GitStatus?) -> some View {
        Menu {
            Button("Copy paths", systemImage: "doc.on.doc") {
                UIPasteboard.general.string = (status.map(UncommittedFiles.listed) ?? []).map(\.path)
                    .reduce(into: [String]()) { if !$0.contains($1) { $0.append($1) } }.joined(separator: "\n")
            }
            .disabled(status.map(UncommittedFiles.listed)?.isEmpty ?? true)
        } label: {
            Image(systemName: "ellipsis")
                .font(.body.weight(.semibold))
                .foregroundStyle(.primary)
                .frame(width: 44, height: 44)
                .contentShape(Circle())
                .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
        }
        .buttonStyle(.plain)
        .frame(width: 44, height: 44)
        .glassEffect(.regular.interactive(), in: Circle())
        .contentShape(.hoverEffect, Circle())
        .hoverEffect(.highlight)
        .accessibilityLabel("More")
    }
}

/// The detail's body: CHANGED FILES with the count and the totals, then the files as a commit's are listed (STAGED,
/// UNSTAGED, UNTRACKED headings only when more than one area has changes), each opening its diff. The status is
/// `WorkingTreeChanges`' (read on appear, on the shared clock's 15 s ticks while shown, 30 s under frugal mode, on
/// foregrounding, on pull and when an agent's turn ends); a failed read keeps the last list, and while the host is
/// offline (S3) nothing is read.
struct UncommittedDetailBody: View {
    let context: UncommittedContext
    @Environment(\.scenePhase) private var phase

    var body: some View {
        let changes = context.changes
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                if let status = changes.status {
                    files(status, changes: changes)
                }
            }
            .padding(.bottom, 24)
            .frame(maxWidth: 720)
            .frame(maxWidth: .infinity)
        }
        .overlay { state(changes) }
        .refreshable { await changes.refresh(fresh: true) }
        .background(Color.canvas)
        .task(id: context.place) { await changes.watch() }
        .onChange(of: phase) { _, phase in
            if phase == .active { Task { await changes.refresh(fresh: true) } }
        }
        .accessibilityIdentifier("uncommitted-detail")
    }

    @ViewBuilder private func files(_ status: GitStatus, changes: WorkingTreeChanges) -> some View {
        let groups = UncommittedFiles.groups(status)
        if !groups.isEmpty {
            HStack(spacing: 6) {
                Text("Changed files").textCase(.uppercase)
                Text("\(UncommittedFiles.files(status))").foregroundStyle(.tertiary).monospacedDigit()
                MobileCounts(added: status.additions, deleted: status.deletions, font: .system(.footnote, design: .monospaced))
                    .padding(.leading, 18)
            }
            .font(.footnote)
            .foregroundStyle(.secondary)
            .padding(.horizontal, 16)
            .padding(.top, 18)
            .padding(.bottom, 6)
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(.isHeader)
            ForEach(groups, id: \.area) { group in
                if let area = group.area {
                    MobileCountedSectionHeader(title: GitChangesText.title(area), count: group.changes.count)
                }
                LazyVStack(spacing: 0) {
                    ForEach(Array(group.changes.enumerated()), id: \.element.id) { index, change in
                        NavigationLink(value: TabsRoute.files(context.tab, FilesRoute.uncommittedFile(change))) {
                            MobileChangeRow(status: UncommittedFiles.letter(change.kind), path: UncommittedFiles.path(change),
                                            added: change.additions ?? 0, deleted: change.deletions ?? 0,
                                            last: index == group.changes.count - 1)
                        }
                        .buttonStyle(.plain)
                        .accessibilityIdentifier("uncommitted-file-\(change.path)")
                    }
                }
                .background(Color.groupedRow, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                .padding(.horizontal, 12)
            }
            if status.truncated {
                note("Too many changes: \(GitChangesText.truncated(status))")
            }
            if let failure = changes.failure, !context.offline, !failure.transient {
                note(failure.message)
            }
        }
    }

    private func note(_ text: String) -> some View {
        Text(text)
            .font(.footnote)
            .foregroundStyle(.secondary)
            .multilineTextAlignment(.center)
            .padding(.horizontal, 24)
            .padding(.top, 14)
            .frame(maxWidth: .infinity)
    }

    /// The empty, failed, offline and loading states, over the list's place (still pulled to refresh).
    @ViewBuilder private func state(_ changes: WorkingTreeChanges) -> some View {
        if let status = changes.status {
            if UncommittedFiles.listed(status).isEmpty {
                ContentUnavailableView("No changes", systemImage: "checkmark.circle",
                                       description: Text("The working tree matches \(GitChangesText.branch(status))."))
            }
        } else if let failure = changes.failure, !context.offline {
            ContentUnavailableView(Self.title(failure), systemImage: "exclamationmark.triangle", description: Text(failure.message))
        } else if context.offline {
            ContentUnavailableView("\(context.host) is offline", systemImage: "wifi.slash",
                                   description: Text("The changes show once it is back."))
        } else {
            ProgressView().accessibilityLabel("Loading changes")
        }
    }

    static func title(_ failure: WorkingTreeGitError) -> String {
        switch failure {
        case .notRepository: "Not a repository"
        case .unavailable: "Git isn’t available"
        case .failed, .source, .notFound, .notDirectory: "Couldn’t read the changes"
        }
    }
}

// MARK: A file

/// An uncommitted file's screen: its diff, or the whole file as the working tree has it (Source). One per screen.
@MainActor @Observable
final class UncommittedFileModel {
    enum Load: Equatable {
        case loading
        case loaded(GitDiff)
        case failed(String)
    }

    enum SourceLoad: Equatable {
        case loading
        case loaded(String)
        /// Binary, too large or not readable as text.
        case unavailable
        case failed(String)
    }

    let path: String
    let area: GitChangeArea?
    private(set) var load: Load = .loading
    private(set) var source: SourceLoad?
    /// The change as the status lists it (counts, kind); a stand-in until the status is read.
    private(set) var change: GitChange
    /// Every area the file is changed in, as the status last said (`GitSourcePolicy`).
    private(set) var areas: Set<GitChangeArea> = []

    init(path: String, area: GitChangeArea?) {
        self.path = path
        self.area = area
        change = GitChange(path: path, kind: area == .untracked ? .untracked : .modified, area: area ?? .unstaged)
    }

    /// Source shows the working tree's file: only where it is what the change made (`GitSourcePolicy`: not a deletion,
    /// not a staged change the working tree changed again), and not for a binary.
    var sourceAvailable: Bool { GitSourcePolicy.readsWorkingTree(change, areas: areas) && !change.binary }

    /// Reads the change's diff (the status first, when it is not read yet, or again on `refresh`: an agent's turn ended,
    /// the app came back), and the file too while Source shows. A read that fails keeps what showed.
    func reload(_ context: UncommittedContext, source wanted: Bool, refresh: Bool = false) async {
        let changes = context.changes
        if changes.status == nil || refresh { await changes.refresh() }
        if let found = UncommittedFiles.change(path: path, area: area, in: changes.status), found != change { change = found }
        let areas = Set(changes.status?.changes.filter { $0.path == path && $0.kind != .ignored }.map(\.area) ?? [])
        if areas != self.areas { self.areas = areas }
        guard let reader = changes.reader else {
            if case .loaded = load { return }
            load = .failed("\(context.host.isEmpty ? "The host" : context.host) can’t be read now.")
            return
        }
        let root = context.place.root, change = change
        do {
            let diff = try await reader.diff(root, change)
            if load != .loaded(diff) { load = .loaded(diff) }
        } catch {
            if case .loaded = load {} else { load = .failed((error as? WorkingTreeGitError)?.message ?? error.localizedDescription) }
        }
        guard wanted, sourceAvailable else { return }
        if source == nil { source = .loading }
        do {
            let text = try await reader.text(FilesPath.join(root, change.path))
            let next: SourceLoad = text.map { SourceLoad.loaded($0) } ?? .unavailable
            if source != next { source = next }
        } catch {
            if case .loaded? = source {} else { source = .failed((error as? WorkingTreeGitError)?.message ?? error.localizedDescription) }
        }
    }

    /// The rows the screen draws: the diff, or Source's file with the change's lines marked.
    func rows(source shown: Bool) -> [CommitFileRows.Row]? {
        guard case .loaded(let diff) = load else { return nil }
        guard shown, sourceAvailable else { return CommitFileRows.diff(diff, path: path) }
        switch source {
        case .loaded(let text)?: return CommitFileRows.source(text, diff: diff, path: path)
        case .unavailable?: return [.note("The file can’t be shown as text.")]
        case .failed(let message)?: return [.note(message)]
        case .loading?, nil: return nil
        }
    }
}

/// An uncommitted file, pushed from the uncommitted detail (read-only), as a commit's file is (`CommitFileScreen`): its
/// diff with the line numbers' gutter, tinted rows and the code palette, or (Source, the bottom bar's other half) the
/// file as the working tree has it with the change marked, where `GitSourcePolicy` lets the working tree stand for it.
/// Pinch zooms the code.
struct UncommittedFileScreen: View {
    let context: UncommittedContext
    @State private var model: UncommittedFileModel
    @State private var source = false
    @State private var fontSize = CodeFontSize.stored(.standard)
    @State private var pinchBase: Double?
    @Environment(\.dismiss) private var dismiss
    @Environment(\.tabsColumnWidth) private var column
    @Environment(\.scenePhase) private var phase

    init(context: UncommittedContext, path: String, area: GitChangeArea?) {
        self.context = context
        _model = State(initialValue: UncommittedFileModel(path: path, area: area))
    }

    var body: some View {
        content
            .simultaneousGesture(pinch)
            .tabsPushedScreen()
            .safeAreaBar(edge: .bottom, spacing: 0) { bottomBar }
            .toolbar {
                TabsScreenHeader(title: (model.path as NSString).lastPathComponent, column: column) {
                    TabsBackPill(label: "Uncommitted") { dismiss() }
                } subtitle: {
                    Text(subtitle)
                } trailing: {
                    menu
                }
            }
            .task(id: source) { await model.reload(context, source: source) }
            .onChange(of: context.store.turns[context.place.host]) { _, _ in
                Task { await model.reload(context, source: source, refresh: true) }
            }
            .onChange(of: phase) { _, phase in
                if phase == .active { Task { await model.reload(context, source: source, refresh: true) } }
            }
            .accessibilityIdentifier("uncommitted-file")
    }

    /// "src/components · unstaged · M · +14 −6".
    private var subtitle: String {
        let change = model.change
        let folder = (model.path as NSString).deletingLastPathComponent
        var parts = [folder.isEmpty ? "/" : folder, GitChangesText.title(change.area).lowercased(), UncommittedFiles.letter(change.kind)]
        let counts = [change.additions.flatMap { $0 > 0 ? "+\($0)" : nil }, change.deletions.flatMap { $0 > 0 ? "−\($0)" : nil }]
            .compactMap { $0 }.joined(separator: " ")
        if !counts.isEmpty { parts.append(counts) }
        return parts.joined(separator: " · ")
    }

    private var menu: some View {
        Menu {
            Button("Copy path", systemImage: "doc.on.doc") { UIPasteboard.general.string = model.path }
            if case .loaded(let diff) = model.load, !diff.text.isEmpty {
                Button("Copy diff", systemImage: "plus.forwardslash.minus") { UIPasteboard.general.string = diff.text }
            }
        } label: {
            Image(systemName: "ellipsis")
                .font(.body.weight(.semibold))
                .foregroundStyle(.primary)
                .frame(width: 44, height: 44)
                .contentShape(Circle())
                .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
        }
        .buttonStyle(.plain)
        .frame(width: 44, height: 44)
        .glassEffect(.regular.interactive(), in: Circle())
        .contentShape(.hoverEffect, Circle())
        .hoverEffect(.highlight)
        .accessibilityLabel("More")
    }

    /// Diff / Source, as a commit's file has them; Source off where the working tree does not show the change.
    private var bottomBar: some View {
        HStack {
            Picker("Show", selection: $source) {
                Text("Diff").tag(false)
                Text("Source").tag(true)
            }
            .pickerStyle(.segmented)
            .frame(width: 150)
            .disabled(!model.sourceAvailable)
            Spacer()
        }
        .padding(.horizontal, 16)
        .padding(.bottom, 4)
    }

    @ViewBuilder private var content: some View {
        if let rows = model.rows(source: source) {
            CommitCodeList(rows: rows, metrics: DiffMetrics(size: fontSize))
        } else if case .failed(let message) = model.load {
            ContentUnavailableView("Couldn’t read \((model.path as NSString).lastPathComponent)", systemImage: "exclamationmark.triangle",
                                   description: Text(message))
        } else {
            ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    private var pinch: some Gesture {
        MagnifyGesture()
            .onChanged { value in
                let base = pinchBase ?? fontSize
                if pinchBase == nil { pinchBase = base }
                let size = CodeFontSize.pinched(base: base, scale: value.magnification)
                if size != fontSize { fontSize = size }
            }
            .onEnded { _ in
                pinchBase = nil
                CodeFontStore.standard.save(fontSize)
            }
    }
}
