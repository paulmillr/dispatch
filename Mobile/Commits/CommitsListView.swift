import DispatchCore
import SwiftUI

/// The Commits mode's texts, apart from the views so the tests read them.
enum CommitsText {
    /// The list's age: "now", "25m", "2h", "1d", "1w", "4mo", "2y".
    static func age(_ date: Date, now: Date) -> String {
        let seconds = max(0, now.timeIntervalSince(date))
        switch seconds {
        case ..<60: return "now"
        case ..<3600: return "\(Int(seconds / 60))m"
        case ..<86_400: return "\(Int(seconds / 3600))h"
        case ..<(7 * 86_400): return "\(Int(seconds / 86_400))d"
        case ..<(30 * 86_400): return "\(Int(seconds / (7 * 86_400)))w"
        case ..<(365 * 86_400): return "\(Int(seconds / (30 * 86_400)))mo"
        default: return "\(Int(seconds / (365 * 86_400)))y"
        }
    }

    /// The age spoken: "25 minutes ago".
    static func spokenAge(_ date: Date, now: Date) -> String {
        let formatter = RelativeDateTimeFormatter()
        formatter.unitsStyle = .full
        return formatter.localizedString(for: min(date, now), relativeTo: now)
    }

    /// The bar's count: "148 commits", "200+ commits" while more pages remain, "12 matching" under a filter.
    static func count(shown: Int, exhausted: Bool, filtered: Bool) -> String {
        let number = "\(shown)\(exhausted ? "" : "+")"
        if filtered { return "\(number) matching" }
        return "\(number) \(shown == 1 && exhausted ? "commit" : "commits")"
    }
}

/// The log under the capsule, as the Mac's Commits tab has it: the history as one column, and the tapped commit unfolded
/// in it where it stands, its message and its files by folder. Each commit's dot on the line says how large it is;
/// main's commits stand under its name, and each tag's under the tag's; another branch's lane has a colour of its own.
/// A file opens its code: pushed on the phone, beside the log on an iPad and on a phone on its side. Pages load as the
/// end comes into sight; pull to refresh reads the refs again.
struct CommitsListView: View {
    let log: CommitsLog
    let context: FilesModeContext
    let queries: CommitsQueries?
    /// The working tree's changes, which the "Not committed" row unfolds to; nil outside a repository.
    var changes: UncommittedContext? = nil
    @State private var size = CGSize(width: 402, height: 874)
    /// The list's end is on screen.
    @State private var footerVisible = false
    /// A patch copied in part, or not at all.
    @State private var patch: CommitsLog.Patch?
    @ScaledMetric(relativeTo: .body) private var rowHeight: CGFloat = 44
    @Environment(\.accessibilityReduceMotion) private var still
    @Environment(\.dynamicTypeSize) private var type
    /// The file whose code shows beside the log: its row is marked.
    @Environment(\.filesPaneSelection) private var selection

    /// A list this wide shows the files in columns, and the authors' names.
    static let wide: CGFloat = 900
    /// The line's place, and the titles' after it; each lane more that the graph has moves them on by a step.
    static let line: CGFloat = 22, text: CGFloat = 40, step: CGFloat = 13, trailing: CGFloat = 16

    /// The lanes a list this wide has room for.
    static func lanes(_ width: CGFloat) -> Int { min(max(Int((width * 0.2 - text) / step) + 1, 2), width >= wide ? GitGraph.maxLanes : 5) }

    private var wide: Bool { size.width >= Self.wide }

    /// What the list is read for: a new repository, connection or branch reads the refs again.
    private struct Reading: Equatable {
        let root: String?
        let host: String?
        let generation: ObjectIdentifier?
        let branch: String?
    }

    var body: some View {
        let empty = log.shown.isEmpty
        Group {
            // Nothing to show yet, and no page left that could hold some: the state says why. While pages remain the
            // list stays, its end asking for them ("Looking further…").
            if empty, !(log.uncommitted && !log.filtered), log.phase != .loaded || log.exhausted {
                state
            } else {
                list
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .onGeometryChange(for: CGSize.self) { $0.size } action: { size = $0 }
        .refreshable {
            if log.picked == GitHistory.uncommitted { await changes?.changes.refresh(fresh: true) }
            await log.refresh()
        }
        .task(id: Reading(root: queries?.root, host: queries?.host, generation: queries?.identity,
                          branch: context.git?.branch)) {
            log.attach(queries)
            await log.refresh()
        }
        // Where the history has room beside it, as on the Mac.
        .onChange(of: log.phase == .loaded && log.statusRead && size.width >= 460 && size.height >= 600, initial: true) { _, ready in
            if ready { log.pickFirst() }
        }
        .alert(patch.map(CommitMenuItems.title) ?? "", isPresented: Binding(get: { patch != nil }, set: { if !$0 { patch = nil } })) {
            Button("OK", role: .cancel) {}
        } message: {
            if let patch { Text(CommitMenuItems.message(patch)) }
        }
        .accessibilityIdentifier("commits-list")
    }

    private var list: some View {
        let graph = log.graph(maxLanes: Self.lanes(size.width))
        let rows = log.history.rows(uncommitted: log.uncommitted && !log.filtered)
        let columns = CommitColumns(width: size.width, commits: log.commits, type: type)
        return ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(spacing: 0) {
                    ForEach(rows) { row in stop(row, graph: graph, columns: columns) }
                    footer
                }
                .padding(.top, 4)
                .padding(.bottom, 12)
                .animation(still ? nil : .smooth(duration: 0.28), value: log.picked)
                .animation(still ? nil : .smooth(duration: 0.28), value: log.listsAll)
            }
            // The title in sight once the commit that was open above it has folded.
            .onChange(of: log.picked, initial: true) { _, id in
                guard let id else { return }
                DispatchQueue.main.async { withAnimation(still ? nil : .smooth(duration: 0.28)) { proxy.scrollTo("title:" + id) } }
            }
            // The list grew narrower beside a file's code: its row stays in sight.
            .onChange(of: selection) { _, route in
                guard let path = route?.path else { return }
                DispatchQueue.main.async { proxy.scrollTo("file:" + path) }
            }
        }
    }

    @ViewBuilder private func stop(_ row: GitHistory.Row, graph: CommitsGraph, columns: CommitColumns) -> some View {
        let text = Self.text + Self.step * CGFloat(graph.lanes - 1)
        switch row {
        case .heading(let heading, let trunk, let first):
            CommitHeading(heading: heading, rail: rail(first, graph, trunk: trunk), text: text)
        case .uncommitted:
            commit(GitHistory.uncommitted, nil, rail: rail(GitHistory.uncommitted, graph, trunk: false), text: text, columns: columns)
        case .commit(let shown, let trunk, let release, let under):
            commit(shown.hash, shown, rail: rail(shown.hash, graph, trunk: trunk), text: text, columns: columns, release: release, under: under)
                .onAppear { log.appeared(shown.hash) }
                .onDisappear { log.disappeared(shown.hash) }
        }
    }

    private func rail(_ id: String, _ graph: CommitsGraph, trunk: Bool) -> GitRail {
        GitRail(row: graph.rows[id] ?? GitRail.straight, lanes: graph.lanes, x: Self.line, step: Self.step, trunk: trunk)
    }

    private func commit(_ id: String, _ commit: GitCommit?, rail: GitRail, text: CGFloat, columns: CommitColumns,
                        release: Bool = false, under: String? = nil) -> some View {
        let open = log.picked == id
        return VStack(alignment: .leading, spacing: 0) {
            CommitRow(log: log, id: id, commit: commit, size: size(id), rail: rail, text: text, release: release, under: under,
                      open: open, columns: columns, height: rowHeight, patched: { patch = $0 }) { log.pick(open ? nil : id) }
                .id("title:" + id)
            if open {
                Group {
                    if let commit {
                        CommitUnfolded(log: log, commit: commit, columns: columns, files: layout(text), patched: { patch = $0 }) {
                            context.push(FilesRoute(mode: .commits, path: $0.path, revision: commit.hash, detail: $0.oldPath))
                        }
                    } else if let changes {
                        UncommittedUnfolded(context: changes, log: log, files: layout(text)) { context.push(.uncommittedFile($0)) }
                    }
                }
                .padding(.leading, text).padding(.trailing, Self.trailing).padding(.bottom, 14)
                .frame(maxWidth: .infinity, alignment: .leading)
                // Under the title, whose own line stops at its dot, the line runs on.
                .background { rail.part(.below) }
                .transition(.opacity)
            }
        }
    }

    /// The files' columns in the room after the line: one, or two to four in a wide list.
    private func layout(_ text: CGFloat) -> CommitFiles.Layout {
        guard wide else { return CommitFiles.Layout() }
        let inner = max(0, size.width - text - Self.trailing), gap = CommitFiles.gap
        let count = min(4, max(2, Int((inner + gap) / (340 + gap))))
        return CommitFiles.Layout(columns: count, column: max(0, (inner - gap * CGFloat(count - 1)) / CGFloat(count)))
    }

    private func size(_ id: String) -> GitCommitSize? {
        if id == GitHistory.uncommitted, let status = changes?.changes.status { return GitCommitSize(UncommittedFiles.listed(status)) }
        return log.size(id)
    }

    @ViewBuilder private var footer: some View {
        if !log.exhausted, log.phase == .loaded {
            CommitsMore(log: log, empty: log.shown.isEmpty, height: rowHeight)
                .onScrollVisibilityChange(threshold: 0.01) { footerVisible = $0 }
                // The next page once the end is in sight and stays so after the last rows went in (a short settle, which a
                // scroll away or new rows cancel); a filter applied here stops after `CommitsLog.automaticPages`.
                .task(id: Paging(visible: footerVisible, count: log.commits.count, loading: log.loadingMore)) {
                    guard footerVisible, !log.loadingMore else { return }
                    try? await Task.sleep(for: .milliseconds(150))
                    guard !Task.isCancelled, footerVisible else { return }
                    log.more()
                }
        } else if let stale = log.stale {
            Label(stale, systemImage: "exclamationmark.triangle")
                .font(.footnote)
                .foregroundStyle(.secondary)
                .padding(16)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private struct Paging: Equatable {
        let visible: Bool
        let count: Int
        let loading: Bool
    }

    @ViewBuilder private var state: some View {
        switch log.phase {
        case .idle where queries == nil:
            // No helper to ask yet (connecting, offline, the repository not read): S3's accessory says why when it is down.
            ContentUnavailableView("Waiting for \(context.host.name)", systemImage: FilesMode.commits.symbol,
                                   description: Text("The log shows once \(context.host.name)’s helper answers."))
        case .idle, .loading:
            VStack(spacing: 12) {
                ProgressView()
                Text("Reading the log…").font(.subheadline).foregroundStyle(.secondary)
            }
            .accessibilityElement(children: .combine)
        case .failed(let message):
            ContentUnavailableView {
                Label("Couldn’t read the log", systemImage: "exclamationmark.triangle")
            } description: {
                Text(message)
            } actions: {
                Button("Try again") { Task { await log.refresh() } }
                    .buttonStyle(.glass)
            }
        case .loaded:
            if log.filtered {
                ContentUnavailableView {
                    Label("No matching commits", systemImage: "magnifyingglass")
                } description: {
                    Text(log.search.isEmpty ? "No commit in this log passes the filter." : "No commit’s subject or author holds “\(log.search)”.")
                } actions: {
                    Button("Clear filters") {
                        log.signedOnly = false
                        log.author = nil
                        log.endSearch()
                    }
                    .buttonStyle(.glass)
                }
            } else {
                ContentUnavailableView {
                    Label("No commits yet", systemImage: FilesMode.commits.symbol)
                } description: {
                    Text(log.scope == .all ? "This repository has no commits." : "Nothing is committed on this branch yet.")
                }
            }
        }
    }
}

/// The list's end while pages remain: a spinner ("Looking further…" while nothing matched yet), or, once a filter
/// applied here has read its automatic pages, how far it read and Load more.
struct CommitsMore: View {
    let log: CommitsLog
    let empty: Bool
    let height: CGFloat

    var body: some View {
        Group {
            if log.paused && !log.loadingMore {
                VStack(spacing: 8) {
                    Text(empty ? "No matches in the \(log.commits.count) commits read so far" : "\(log.commits.count) commits read")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                    Button("Load more") { log.more(automatic: false) }
                        .buttonStyle(.glass)
                }
                .padding(16)
            } else {
                HStack(spacing: 8) {
                    ProgressView()
                    if empty { Text("Looking further…").font(.subheadline).foregroundStyle(.secondary) }
                }
                .accessibilityElement(children: .combine)
                .accessibilityLabel(empty ? "Looking further" : "Loading more commits")
            }
        }
        .frame(maxWidth: .infinity, minHeight: height)
        .padding(.top, empty ? 24 : 0)
    }
}

/// The row under the capsule (H3): the branch and the count, then Search and the filter menu. While searching, the
/// field takes the row.
struct CommitsBar: View {
    let log: CommitsLog
    let context: FilesModeContext
    @FocusState private var focused: Bool

    var body: some View {
        if log.searching {
            searchField
        } else {
            HStack(spacing: 10) {
                summary
                Spacer(minLength: 8)
                MobileBarButton(symbol: "magnifyingglass", label: "Search commits") {
                    log.searching = true
                }
                filterMenu
            }
        }
    }

    private var summary: some View {
        HStack(spacing: 4) {
            // A branch's name stands alone; every branch keeps its glyph.
            if log.scope == .all {
                Image(systemName: "point.3.connected.trianglepath.dotted")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                    .accessibilityHidden(true)
            }
            Text(title)
                .font(.subheadline.weight(.semibold))
                .lineLimit(1)
                .truncationMode(.middle)
            if log.phase == .loaded {
                Text("· " + CommitsText.count(shown: log.shown.count, exhausted: log.exhausted, filtered: log.filtered))
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .layoutPriority(1)
            }
        }
        .accessibilityElement(children: .combine)
    }

    private var title: String {
        if log.scope == .all { return "All branches" }
        if let author = log.author { return author }
        if let branch = context.git?.branch { return branch }
        return log.head.map { "HEAD " + String($0.prefix(7)) } ?? "HEAD"
    }

    private var filterMenu: some View {
        Menu {
            Picker("History", selection: Binding(get: { log.scope }, set: { log.scope = $0 })) {
                Label("Current branch", systemImage: "arrow.triangle.branch").tag(GitLogScope.branch)
                Label("All branches", systemImage: "point.3.connected.trianglepath.dotted").tag(GitLogScope.all)
            }
            Menu {
                Picker("Author", selection: Binding(get: { log.author }, set: { log.author = $0 })) {
                    Text("Anyone").tag(String?.none)
                    ForEach(log.authors(), id: \.self) { Text($0).tag(String?.some($0)) }
                }
            } label: {
                Label(log.author.map { "Author: \($0)" } ?? "Author", systemImage: "person")
            }
            Toggle(isOn: Binding(get: { log.signedOnly }, set: { log.signedOnly = $0 })) {
                Label("Signed only", systemImage: "checkmark.seal")
            }
        } label: {
            MobileBarGlyph(symbol: "line.3.horizontal.decrease", tinted: log.scope == .all || log.author != nil || log.signedOnly)
        }
        .menuOrder(.fixed)
        .buttonStyle(.plain)
        .glassEffect(log.scope == .all || log.author != nil || log.signedOnly ? .regular.tint(.dispatchPink).interactive()
                                                                              : .regular.interactive(), in: Circle())
        .accessibilityLabel("Filter commits")
        .accessibilityValue(filterSummary)
    }

    private var filterSummary: String {
        [log.scope == .all ? "All branches" : "Current branch", log.author.map { "by \($0)" }, log.signedOnly ? "signed only" : nil]
            .compactMap { $0 }.joined(separator: ", ")
    }

    private var searchField: some View {
        HStack(spacing: 10) {
            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass").foregroundStyle(.secondary).accessibilityHidden(true)
                TextField("Subject or author", text: Binding(get: { log.draft }, set: { log.draft = $0 }))
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .submitLabel(.search)
                    .focused($focused)
                    .onSubmit { log.apply(log.draft) }
                    .accessibilityLabel("Search commits")
                if !log.draft.isEmpty {
                    Button {
                        log.draft = ""
                        log.apply("")
                    } label: {
                        Image(systemName: "xmark.circle.fill").foregroundStyle(.tertiary)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Clear search")
                }
            }
            .font(.subheadline)
            .padding(.horizontal, 12)
            .frame(minHeight: MobileBarButton.size)
            .glassEffect(.regular.interactive(), in: Capsule())
            MobileBarButton(symbol: "xmark", label: "Close search") { log.endSearch() }
        }
        .onAppear { focused = true }
        // What is typed applies after a pause, as the Mac's search does: each search is two git runs on the host.
        .task(id: log.draft) {
            try? await Task.sleep(for: .milliseconds(300))
            guard !Task.isCancelled else { return }
            log.apply(log.draft)
        }
    }
}
