import DispatchCore
import SwiftUI
import UIKit

/// What the uncommitted changes' row sees of its tab: the working tree's place, the tab, the host's name, the branch the tab's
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

/// The uncommitted changes as a commit lists its files, apart from the views so the tests read them; a path changed in two
/// areas is a row in each.
enum UncommittedFiles {
    /// The changes to list (git's ignored files never are).
    static func listed(_ status: GitStatus) -> [GitChange] { status.changes.filter { $0.kind != .ignored } }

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

    /// The change at `path` in `area`, else the path's first.
    static func change(path: String, area: GitChangeArea?, in status: GitStatus?) -> GitChange? {
        let changes = status?.changes.filter { $0.path == path } ?? []
        return changes.first { $0.area == area } ?? changes.first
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

/// An uncommitted file, opened from its row (read-only), as a commit's file is (`CommitFileScreen`): its
/// diff with the line numbers' gutter, tinted rows and the code palette, or (Source, the bottom bar's other half) the
/// file as the working tree has it with the change marked, where `GitSourcePolicy` lets the working tree stand for it.
/// Pinch zooms the code.
struct UncommittedFileScreen: View {
    let context: UncommittedContext
    let reading: CommitReading
    @State private var model: UncommittedFileModel
    @State private var fontSize = CodeFontSize.stored(.standard)
    @State private var pinchBase: Double?
    @Environment(\.scenePhase) private var phase

    init(context: UncommittedContext, path: String, area: GitChangeArea?, reading: CommitReading) {
        self.context = context
        self.reading = reading
        _model = State(initialValue: UncommittedFileModel(path: path, area: area))
    }

    var body: some View {
        content
            .simultaneousGesture(pinch)
            .modifier(CommitFileSwitch(reading: reading, sourceless: !model.sourceAvailable))
            .modifier(CommitFileChrome(header: CommitFileHeader(path: model.path, subtitle: subtitle, diff: diffText), reading: reading))
            .task(id: source) { await model.reload(context, source: source) }
            .onChange(of: context.store.turns[context.place.host]) { _, _ in
                Task { await model.reload(context, source: source, refresh: true) }
            }
            .onChange(of: phase) { _, phase in
                if phase == .active { Task { await model.reload(context, source: source, refresh: true) } }
            }
            .accessibilityIdentifier("uncommitted-file")
    }

    private var source: Bool { reading.source }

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

    private var diffText: String? {
        if case .loaded(let diff) = model.load, !diff.text.isEmpty { diff.text } else { nil }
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
        CodePinchGesture.make(fontSize: $fontSize, pinchBase: $pinchBase) { CodeFontStore.standard.save(fontSize) }
    }
}
