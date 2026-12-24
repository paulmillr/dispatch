import DispatchCore
import AppKit
import SwiftUI

/// The Commits tab: the log as a graph under the uncommitted-changes row, with the selected commit (or the uncommitted
/// changes, shown like one: `GitUncommittedSummary`) beside it, read-only (F4a). `FilesHeader` carries its branch,
/// search and filter, the list's footer the filter again by name (`GitLogFilterMenu`). The git data layer fills `log`,
/// `commitDetail`, `commitDiff`, `status`, `changesDiff` and `gitRefs`; this view asks through `logWanted`, `logScope`,
/// `logRef`, `logTagged`, `logFilter`, `selectedCommit`, `commitFile` and `changesSelection`.
struct GitCommitsView: View {
    @Bindable var session: FilesSession
    let focused: Bool
    @FocusState private var focus: GitCommitsFocus?
    @State private var graph = GitGraphCache()
    /// The detail pane is mounted: the split leaves it out on one column and while ⌥⌘P hides it, and then ⏎ has nowhere
    /// to take the keyboard.
    @State private var detailShown = false

    var body: some View {
        Group {
            if session.gitResolving {
                // Another folder's repository is being resolved: the last log is not this folder's.
                GitDelayedSpinner().accessibilityIdentifier("git-commits-resolving")
            } else if let reason = session.gitUnavailable {
                GitFailureNote(title: "Git can’t run here", message: reason, identifier: "git-unavailable",
                               retry: { TerminalRuntime.shared.files.refresh(session.id) })
            } else {
                // The Files tab's split: the same divider, widths and ⌥⌘P as its preview.
                FilesSplit(session: session,
                           list: GitCommitsList(session: session, graph: graph, focus: $focus, detailShown: detailShown),
                           detail: GitCommitDetailPane(session: session, focus: $focus)
                               .onAppear { detailShown = true }
                               .onDisappear { detailShown = false })
            }
        }
        // ⌘C while the list or the commit's files have the keyboard: the selected commit's hash.
        .gitCopyShortcut(active: focus != nil) {
            session.selectedCommit == FilesSession.uncommitted ? nil : session.selectedCommit
        }
        .onAppear {
            pickFirstFile()
            if focused { focus = .list }
        }
        .onChange(of: session.focusRequest) { _, _ in if focused { focus = .list } }
        .onChange(of: session.gitResolving) { _, resolving in if !resolving && focused { focus = .list } }
        .onChange(of: session.selectedCommit) { _, _ in
            // Another commit's files arrive with its detail; its first file is picked then.
            session.commitFile = nil
            pickFirstFile()
        }
        .onChange(of: session.commitDetail) { _, _ in pickFirstFile() }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("git-commits")
    }

    /// The mockup opens the selected commit on its first file's diff; a file already picked in it stays.
    private func pickFirstFile() {
        guard let detail = session.commitDetail, detail.commit.hash == session.selectedCommit else { return }
        if let file = session.commitFile, detail.files.contains(where: { $0.path == file }) { return }
        session.commitFile = detail.files.first?.path
    }
}

enum GitCommitsFocus: Hashable {
    case list, files
}

/// The graph of the shown log, laid out again only when the log, HEAD or the uncommitted row change: the list reads
/// it on every render.
@MainActor final class GitGraphCache {
    private struct Key: Equatable {
        var loadedAt: Date?
        var count: Int
        var first: String?
        var last: String?
        var head: String?
        var uncommitted: Bool
        var linked: Bool
        var maxLanes: Int
    }

    private var key: Key?
    private var value = GitGraph.empty

    /// `maxLanes`: how many lanes the list's width has room for (`GitGraphCell.maxLanes`).
    func graph(for session: FilesSession, maxLanes: Int = GitGraph.maxLanes) -> GitGraph {
        let commits = session.log?.commits ?? []
        let head = GitGraph.head(in: commits, status: session.status, scope: session.log?.scope ?? session.logScope)
        let key = Key(loadedAt: session.log?.loadedAt, count: commits.count, first: commits.first?.hash,
                      last: commits.last?.hash, head: head, uncommitted: session.logUncommitted > 0,
                      linked: session.log?.linked ?? (session.logFilter.isEmpty && !session.logTagged), maxLanes: maxLanes)
        if key != self.key {
            self.key = key
            value = GitGraph.layout(commits, head: head, uncommitted: key.uncommitted, linked: key.linked,
                                    maxLanes: maxLanes)
        }
        return value
    }
}

/// The tab's texts, apart from the views so the fast tests read them.
enum GitCommitsText {
    /// The footer's "200 loaded · scroll for more", "148 loaded · all".
    static func footer(_ log: GitLog?, failed: Bool = false) -> String {
        guard let log else { return failed ? "The log could not be read" : "Loading the log…" }
        let count = FilesFormatting.count(log.commits.count)
        return log.exhausted ? "\(count) loaded · all" : "\(count) loaded · scroll for more"
    }

    static func files(_ count: Int) -> String {
        "\(FilesFormatting.count(count)) \(count == 1 ? "file" : "files")"
    }

    /// The detail's "35 min ago", "3 hours ago", "2 days ago", "just now".
    static func ago(_ date: Date, at reference: Date) -> String {
        let seconds = reference.timeIntervalSince(date)
        guard seconds >= 60 else { return "just now" }
        let minutes = Int(seconds / 60)
        if minutes < 60 { return "\(minutes) min ago" }
        let hours = minutes / 60
        if hours < 24 { return hours == 1 ? "1 hour ago" : "\(hours) hours ago" }
        let days = hours / 24
        if days < 365 { return days == 1 ? "1 day ago" : "\(days) days ago" }
        let years = days / 365
        return years == 1 ? "1 year ago" : "\(years) years ago"
    }

    /// The time as git prints it with `--date=iso`, in the offset the commit was made in ("2026-10-18 18:50:47 +0000");
    /// without one (the raw headers not read) in this Mac's.
    static func fullTime(_ date: Date, zone: String?, local: TimeZone = .current) -> String {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.calendar = Calendar(identifier: .gregorian)
        if let zone, let offset = offset(zone), let timeZone = TimeZone(secondsFromGMT: offset) {
            formatter.timeZone = timeZone
            formatter.dateFormat = "yyyy-MM-dd HH:mm:ss"
            return formatter.string(from: date) + " " + zone
        }
        formatter.timeZone = local
        formatter.dateFormat = "yyyy-MM-dd HH:mm:ss Z"
        return formatter.string(from: date)
    }

    /// "+0530" as seconds east of UTC.
    private static func offset(_ zone: String) -> Int? {
        guard zone.count == 5, let sign = zone.first, sign == "+" || sign == "-",
              let hours = Int(zone.dropFirst().prefix(2)), let minutes = Int(zone.suffix(2)) else { return nil }
        return (sign == "-" ? -1 : 1) * (hours * 3600 + minutes * 60)
    }

    /// The detail's committer line: "Committed by GitHub · 3 hours ago", "Committed 3 hours ago" when only the time
    /// differs, "Committed by GitHub" when only the person does.
    static func committed(_ committer: GitPerson, of commit: GitCommit, at reference: Date) -> String {
        let person = committer.name != commit.author || committer.email != commit.email
        let time = committer.date != commit.date
        return ["Committed" + (person ? " by \(committer.name)" : ""), time ? ago(committer.date, at: reference) : nil]
            .compactMap { $0 }.joined(separator: person && time ? " · " : " ")
    }

    /// How the data layer keys a commit file's diff (`GitDiffState.key`).
    static func diffKey(hash: String, path: String) -> String { "\(hash):\(path)" }

    /// The commit the detail shows: the loaded detail's, else the log's row while the detail loads. The log read the raw
    /// headers (the signature, the author's offset, the committer); the detail's own copy does not say.
    @MainActor static func selected(_ session: FilesSession) -> GitCommit? {
        guard let hash = session.selectedCommit else { return nil }
        let row = session.log?.commits.first { $0.hash == hash }
        guard let detail = session.commitDetail, detail.commit.hash == hash else { return row }
        var commit = detail.commit
        if let row {
            commit.signature = row.signature
            commit.zone = row.zone
            commit.committer = row.committer
        }
        return commit
    }
}

// MARK: Search

/// The header's search on Commits: the git data layer runs it as `--grep` and `--author` on the tab's host, so what is
/// typed applies after a 300 ms pause rather than on every key. Opened from the search glyph it takes the keyboard;
/// empty and left, it folds back (`fold`).
struct GitCommitsFilterField: View {
    @Bindable var session: FilesSession
    var focusOnAppear = false
    var fold: () -> Void = {}
    @Environment(\.appTypography) private var typography
    /// What is typed, as typed; nil shows the session's filter. Applying it trims it into `logFilter` and leaves the
    /// draft alone, so a space typed before the next word stays in the field.
    @State private var draft: String?
    @FocusState private var fieldFocused: Bool

    var body: some View {
        let palette = Chrome.palette
        let text = Binding(get: { draft ?? session.logFilter }, set: { draft = $0 })
        HStack(spacing: 6) {
            Image(systemName: "magnifyingglass").font(typography.symbol(.caption))
            TextField("Search commits", text: text, prompt: Text("Search commits").foregroundStyle(palette.detail))
                .textFieldStyle(.plain)
                .foregroundStyle(palette.ink)
                .focused($fieldFocused)
                .onSubmit {
                    finish(text.wrappedValue)
                    session.focusRequest = System.uuid()
                }
                .onExitCommand {
                    finish("")
                    session.focusRequest = System.uuid()
                }
                .onKeyPress(.downArrow) {
                    session.focusRequest = System.uuid()
                    return .handled
                }
                .accessibilityIdentifier("git-commits-filter")
            if !text.wrappedValue.isEmpty {
                Button { finish("") } label: { Image(systemName: "xmark.circle.fill") }
                    .buttonStyle(.plain)
                    .help("Clear the search · esc")
                    .accessibilityIdentifier("git-commits-filter-clear")
            }
        }
        .foregroundStyle(palette.detail)
        .padding(.horizontal, 8)
        .frame(minWidth: typography.expanded(110), maxWidth: typography.expanded(170), minHeight: typography.expanded(22),
               maxHeight: typography.expanded(22))
        // On the header's glass pill the field is the pill's; flat, it is its own well.
        .background(RoundedRectangle(cornerRadius: 5).fill(LiquidGlassStore.shared.active ? .clear : palette.control))
        .overlay { if !LiquidGlassStore.shared.active { RoundedRectangle(cornerRadius: 5).strokeBorder(palette.controlBorder) } }
        .help("Search messages and authors · ⌘F")
        .task(id: draft) {
            // A key typed within the pause cancels this task and starts the next.
            guard GitCommitsFilter.applied(draft, filter: session.logFilter) != nil else { return }
            do { try await System.sleep(for: .milliseconds(300), "git.log-filter") } catch { return }
            if let value = GitCommitsFilter.applied(draft, filter: session.logFilter) { apply(value) }
        }
        .onChange(of: fieldFocused) { _, focused in
            settle()
            if !focused, text.wrappedValue.isEmpty { fold() }
        }
        .onChange(of: session.logFilter) { _, filter in
            settle()
            if filter.isEmpty, !fieldFocused, draft?.isEmpty ?? true { fold() }
        }
        .onChange(of: session.findRequest) { _, _ in fieldFocused = true }
        // Mounted by a click on the glyph or ⌘F: the keyboard comes once the field is in the window.
        .onAppear { if focusOnAppear { DispatchQueue.main.async { fieldFocused = true } } }
    }

    /// ⏎, esc and the clear button: `value` applies now and the field shows the filter again.
    private func finish(_ value: String) {
        if let value = GitCommitsFilter.applied(value, filter: session.logFilter) { apply(value) }
        draft = nil
    }

    /// The field left with nothing pending: the draft gives way to the filter it equals.
    private func settle() {
        if GitCommitsFilter.settled(draft, filter: session.logFilter, editing: fieldFocused) { draft = nil }
    }

    private func apply(_ value: String) {
        session.logFilter = value
        // Another query starts again from one page.
        session.logWanted = GitLink.page
    }
}

/// The filter field's rule, apart from the view so the fast tests read it.
enum GitCommitsFilter {
    /// What a draft applies as the filter: its trimmed text, nil when that is the filter already.
    static func applied(_ draft: String?, filter: String) -> String? {
        guard let draft else { return nil }
        let value = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        return value == filter ? nil : value
    }

    /// Whether the draft can go: the field is not being edited and the draft says what the filter does. While it is
    /// edited the draft stays as typed, a trailing space included.
    static func settled(_ draft: String?, filter: String, editing: Bool) -> Bool {
        draft != nil && !editing && applied(draft, filter: filter) == nil
    }
}

// MARK: List

/// The log's rows under the hollow uncommitted-changes row, and the footer with the scope menu.
private struct GitCommitsList: View {
    @Bindable var session: FilesSession
    let graph: GitGraphCache
    var focus: FocusState<GitCommitsFocus?>.Binding
    let detailShown: Bool
    @Environment(\.appTypography) private var typography
    /// One column: a chosen row's detail takes the list's place (`FilesSplit`).
    @Environment(\.filesSplitNarrow) private var narrow
    @MotionReduced private var reduceMotion
    /// The first commit the list last showed, and the commits that arrived above it still drawing their graph in.
    @State private var shownTop: String?
    @State private var arriving: Set<String> = []
    @State private var joiningHash: String?
    /// The most commits that arrive at once with motion (a commit, a pull of a few); more just show.
    private static let arrivalLimit = 5

    var body: some View {
        // The list's width caps the graph's lanes and the rows' refs, so neither crowds out the subjects.
        GeometryReader { geometry in
            rows(width: geometry.size.width, height: geometry.size.height)
        }
    }

    private func rows(width: CGFloat, height: CGFloat) -> some View {
        let commits = session.log?.commits ?? []
        let scale = typography.expanded(1)
        let layout = graph.graph(for: session, maxLanes: GitGraphCell.maxLanes(width: width, scale: scale))
        let rowHeight = typography.expanded(28)
        let page = max(1, Int(height / rowHeight) - 1)
        let graphWidth = GitGraphCell.width(lanes: layout.lanes, scale: scale)
        let refsWidth = GitRefChips.maxWidth(list: width)
        let author = GitAuthorColumn.style(width: width, typography: typography)
        let uncommitted = session.logUncommitted
        // Commits that arrived above the one shown first (a commit made, a pull): they slide in and draw their graph.
        // Anything else that changes the first row (another scope, a filter) just shows.
        let previousTop = shownTop.flatMap { top in commits.prefix(Self.arrivalLimit + 1).firstIndex { $0.hash == top } }
        let arrived: Set<String> = !reduceMotion && previousTop.map { $0 > 0 } == true
            ? Set(commits.prefix(previousTop ?? 0).map(\.hash)) : []
        let growing = arrived.union(arriving), drawing = !growing.isEmpty
        let joining = !arrived.isEmpty ? shownTop : joiningHash
        return VStack(spacing: 0) {
            ScrollViewReader { proxy in
                ScrollView(.vertical) {
                    LazyVStack(spacing: 0) {
                        if uncommitted > 0 {
                            // Selected like a commit: its files and their diffs show beside the list.
                            Button { select(FilesSession.uncommitted) } label: {
                                GitUncommittedRow(files: uncommitted, row: layout.top, lanes: layout.lanes,
                                                  selected: session.tab == .commits
                                                      && session.selectedCommit == FilesSession.uncommitted,
                                                  graphWidth: graphWidth, height: rowHeight)
                            }
                            .buttonStyle(.plain)
                            .help("The uncommitted changes")
                            .accessibilityElement(children: .combine)
                            .accessibilityAddTraits(session.selectedCommit == FilesSession.uncommitted ? .isSelected : [])
                            .accessibilityIdentifier("git-commits-uncommitted")
                            .id(FilesSession.uncommitted)
                        }
                        ForEach(Array(commits.enumerated()), id: \.element.hash) { index, commit in
                            // A button, not a tap gesture: in the focusable scroll view a tap gesture never saw the
                            // click.
                            Button { select(commit.hash) } label: {
                                GitCommitRow(commit: commit, check: session.signatureChecks[commit.hash],
                                             row: index < layout.rows.count ? layout.rows[index] : nil, lanes: layout.lanes,
                                             selected: session.tab == .commits && commit.hash == session.selectedCommit,
                                             graphWidth: graphWidth,
                                             refsWidth: refsWidth, author: author, height: rowHeight,
                                             grown: drawing && (growing.contains(commit.hash) || joining == commit.hash) ? 0 : 1,
                                             joining: joining == commit.hash)
                            }
                            .buttonStyle(.plain)
                            .id(commit.hash)
                            // A commit arriving on top fades in once the row it pushes down has moved out of its place.
                            .transition(arrived.contains(commit.hash)
                                        ? .opacity.animation(.easeOut(duration: 0.18).delay(0.12)) : .opacity)
                            .onAppear { askForMore(seen: index, count: commits.count) }
                        }
                    }
                    // Only an arrival on top moves the rows down; the arrival's own rows fade in.
                    .animation(arrived.isEmpty ? nil : .timingCurve(0.33, 1, 0.68, 1, duration: 0.3), value: commits.first?.hash)
                    .onAppear { shownTop = commits.first?.hash }
                    .onChange(of: commits.first?.hash) { _, first in
                        defer { shownTop = first }
                        guard !arrived.isEmpty else { return }
                        // The rows that just arrived hold their graph back for the frame they mount, then draw it in.
                        arriving = arrived; joiningHash = shownTop
                        Task { @MainActor in
                            withAnimation(.easeOut(duration: 0.5).delay(0.08)) { arriving = [] }
                            try? await Task.sleep(for: .milliseconds(650))
                            if arriving.isEmpty { joiningHash = nil }
                        }
                    }
                }
                // Over the rows' scroll view, so it lets clicks and scrolls through.
                // Clicks pass through, but to a failed log's Try Again.
                .overlay {
                    state(empty: commits.isEmpty && uncommitted == 0)
                        .allowsHitTesting(session.log == nil && session.logError != nil)
                }
                .focusable()
                .focusEffectDisabled()
                .focused(focus, equals: .list)
                .onKeyPress(.upArrow) { move(-1, proxy: proxy) }
                .onKeyPress(.downArrow) { move(1, proxy: proxy) }
                // A page at a time, and to either end of what is loaded, as the Files list does.
                .onKeyPress(.pageUp) { move(-page, proxy: proxy) }
                .onKeyPress(.pageDown) { move(page, proxy: proxy) }
                .onKeyPress(.home) { move(-commits.count - 1, proxy: proxy) }
                .onKeyPress(.end) { move(commits.count + 1, proxy: proxy) }
                .onKeyPress(.return) {
                    // Without the detail pane (hidden by ⌥⌘P) the list keeps the keyboard; one column shows the detail.
                    guard session.selectedCommit != nil, detailShown || narrow else { return .ignored }
                    if narrow { session.narrowDetail = true }
                    focus.wrappedValue = .files
                    return .handled
                }
                .accessibilityElement(children: .contain)
                .accessibilityIdentifier("git-commits-list")
            }
            GitCommitsFooter(session: session)
        }
    }

    private func select(_ hash: String) {
        if session.selectedCommit != hash { session.selectedCommit = hash }
        session.select(.commits)
        focus.wrappedValue = .list
        if narrow { session.narrowDetail = true }
    }

    /// A row within 20 of the end raises the wanted count by a page, once a page: until the data layer has loaded
    /// what was asked, more rows appearing ask for nothing.
    private func askForMore(seen index: Int, count: Int) {
        guard let log = session.log, !log.exhausted, index >= count - 20, session.logWanted <= count else { return }
        session.logWanted += GitLink.page
    }

    /// ↑↓ through the uncommitted row and the commits.
    private func move(_ step: Int, proxy: ScrollViewProxy) -> KeyPress.Result {
        let rows = session.logRows
        guard !rows.isEmpty else { return .ignored }
        let current = session.selectedCommit.flatMap { hash in rows.firstIndex { $0 == hash } }
        let next = current.map { min(max($0 + step, 0), rows.count - 1) } ?? (step > 0 ? 0 : rows.count - 1)
        if session.selectedCommit != rows[next] { session.selectedCommit = rows[next] }
        proxy.scrollTo(rows[next])
        return .handled
    }

    @ViewBuilder private func state(empty: Bool) -> some View {
        if session.log == nil, let error = session.logError {
            GitFailureNote(title: "The log could not be read", message: error, identifier: "git-commits-error",
                           retry: { TerminalRuntime.shared.files.refresh(session.id) })
        } else if session.log == nil {
            GitCentredNote(text: "Loading the log…", identifier: "git-commits-loading")
        } else if empty {
            GitCentredNote(text: GitLogFilterText.empty(search: session.logFilter, tagged: session.logTagged),
                           identifier: "git-commits-empty")
        }
    }
}

/// The hollow dot on top: the working tree's changes.
private struct GitUncommittedRow: View {
    let files: Int
    let row: GitGraph.Row?
    let lanes: Int
    let selected: Bool
    let graphWidth: CGFloat
    let height: CGFloat
    @Environment(\.appTypography) private var typography
    @State private var hovering = false

    var body: some View {
        let palette = Chrome.palette
        HStack(spacing: 0) {
            GitGraphCell(row: row, lanes: lanes, hollow: true, width: graphWidth, height: height)
            HStack(spacing: 8) {
                Text("Uncommitted changes")
                    .font(typography, .content)
                    .foregroundStyle(selected ? palette.ink : palette.sidebarHostLabel)
                Spacer(minLength: 8)
                Text(verbatim: GitCommitsText.files(files))
                    .font(typography, .caption)
                    .foregroundStyle(palette.detail)
            }
            .lineLimit(1)
            .padding(.trailing, 12)
        }
        .frame(height: height)
        .background(selected ? palette.ink.opacity(0.08) : hovering ? palette.hover : .clear)
        .contentShape(Rectangle())
        .onHover { hovering = $0 }
    }
}

/// One commit: the graph, the subject, its refs, its age at the right.
private struct GitCommitRow: View {
    let commit: GitCommit
    /// The signature's check, once the commit was selected and checked.
    var check: GitSignatureCheck?
    let row: GitGraph.Row?
    let lanes: Int
    let selected: Bool
    let graphWidth: CGFloat
    /// The most the refs take: past it they fold into a count (`GitRefChips`).
    let refsWidth: CGFloat
    /// How much of the author the list's width has room for.
    var author = GitAuthorColumn.Style.hidden
    let height: CGFloat
    /// A commit that just arrived draws its graph in (`GitGraphCell.grown`); the row it arrived above joins it.
    var grown: Double = 1
    var joining = false
    @Environment(\.appTypography) private var typography

    var body: some View {
        let palette = Chrome.palette
        HStack(spacing: 0) {
            GitGraphCell(row: row, lanes: lanes, hollow: false, width: graphWidth, height: height, grown: grown, joining: joining)
                // Held back at once (the arrival's slide must not draw it out and back); only the drawing-in animates.
                .transaction(value: grown) { if grown == 0 { $0.animation = nil } }
            HStack(spacing: 8) {
                // The subject gives way first: the chips (up to their share of the row) and the age keep their width.
                Text(verbatim: commit.subject)
                    .font(typography, .content)
                    .foregroundStyle(selected ? palette.ink : palette.secondary)
                    .truncationMode(.tail)
                if !commit.refs.isEmpty {
                    GitRefChips(refs: commit.refs, maxWidth: refsWidth).layoutPriority(1)
                }
                if let kind = commit.signature {
                    GitSignatureSeal(kind: kind, check: check)
                }
                Spacer(minLength: 8)
                if author != .hidden {
                    // A column, like Files' Modified: the same width on every row, and the ages after it line up too.
                    Text(verbatim: author == .name ? GitAuthorColumn.name(commit.author) : GitAuthorColumn.initials(commit.author))
                        .font(typography, .caption)
                        .foregroundStyle(selected ? palette.muted : palette.detail)
                        .frame(width: GitAuthorColumn.width(author, typography: typography), alignment: .leading)
                        .help(commit.email.isEmpty ? commit.author : "\(commit.author) <\(commit.email)>")
                        .accessibilityIdentifier("git-commit-author")
                }
                // The age moves on by the minute with nothing reloaded.
                TimelineView(.periodic(from: .now, by: 60)) { _ in
                    Text(verbatim: FilesFormatting.age(commit.date, at: System.date()))
                        .font(typography, .caption)
                        .foregroundStyle(selected ? palette.muted : palette.detail)
                        .fixedSize()
                        .frame(minWidth: author == .hidden ? nil : GitAuthorColumn.ageWidth(typography), alignment: .trailing)
                }
            }
            .lineLimit(1)
            .padding(.trailing, 12)
        }
        .frame(height: height)
        .background(selected ? palette.ink.opacity(0.08) : .clear)
        .contentShape(Rectangle())
        .help(commit.subject)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityIdentifier("git-commit-\(commit.short)")
    }
}

/// The commits list's author column, shown as Files shows Modified and Size: the initials once the list has room for
/// them beside the subjects, the name (at most `nameLimit` characters) when it is wide.
enum GitAuthorColumn {
    enum Style: Equatable, Sendable { case hidden, initials, name }

    static let nameLimit = 20

    static func style(width: CGFloat, typography: AppTypography) -> Style {
        width >= typography.expanded(760) ? .name : width >= typography.expanded(460) ? .initials : .hidden
    }

    /// "Sam Example" → "SE": the first letters of the first and last words; one word gives one letter.
    static func initials(_ name: String) -> String {
        let words = name.split(whereSeparator: { $0.isWhitespace }).compactMap { $0.first(where: \.isLetter) }
        guard let first = words.first else { return name.first.map { String($0).uppercased() } ?? "" }
        return (words.count > 1 ? String(first) + String(words[words.count - 1]) : String(first)).uppercased()
    }

    /// The name, cut to `nameLimit` characters with an ellipsis as the last.
    static func name(_ name: String) -> String {
        name.count <= nameLimit ? name : String(name.prefix(nameLimit - 1)) + "…"
    }

    /// The column's width in the list's monospaced detail text (0.6 em a character): three characters for initials,
    /// `nameLimit` for names.
    static func width(_ style: Style, typography: AppTypography) -> CGFloat {
        let character = typography.size(offset: -2) * 0.6
        return (character * CGFloat(style == .name ? nameLimit : 3)).rounded(.up)
    }

    /// The age after it, right-aligned in room for the longest (`FilesFormatting.age`: "364d"), so the author column
    /// lines up.
    static func ageWidth(_ typography: AppTypography) -> CGFloat { (typography.size(offset: -2) * 0.6 * 4).rounded(.up) }
}

/// The lanes of one row on a 14 pt grid with the first lane 22 pt in (F4a's svg): the lines, the dot over them, and
/// a count of deeper lanes at the left edge.
struct GitGraphCell: View, Animatable {
    let row: GitGraph.Row?
    /// The lanes drawn (`GitGraph.lanes`): a dot in a deeper one is counted at the left edge instead.
    let lanes: Int
    let hollow: Bool
    let width: CGFloat
    let height: CGFloat
    /// How far a commit that just arrived has drawn itself in (0 → 1): its dot pops, then its lines run out of it; a
    /// `joining` row (the one it arrived above) then draws the lines coming in from the top, so one stroke runs from the
    /// new commit into the graph.
    var grown: Double = 1
    var joining = false
    nonisolated var animatableData: Double {
        get { grown }
        set { grown = newValue }
    }
    @Environment(\.appTypography) private var typography
    @Environment(\.chatTheme) private var theme

    /// Two lanes' room at least, so a short log's subjects line up with a longer one's.
    static func width(lanes: Int, scale: CGFloat) -> CGFloat {
        max(56, 42 + 14 * CGFloat(max(lanes, 1) - 1)) * scale
    }

    static func x(_ lane: Int, scale: CGFloat) -> CGFloat { (22 + 14 * CGFloat(lane)) * scale }

    /// The lanes a list `width` wide draws: the graph takes a fifth of it at most, two lanes at least and never more
    /// than `GitGraph.maxLanes`; deeper branches fold into the rows' counts.
    static func maxLanes(width: CGFloat, scale: CGFloat) -> Int {
        guard width > 0, scale > 0 else { return GitGraph.maxLanes }
        let room = Int(((width * 0.2 / scale - 42) / 14).rounded(.down)) + 1
        return min(max(room, 2), GitGraph.maxLanes)
    }

    var body: some View {
        let palette = Chrome.palette
        let green = palette.graphCurrent, slate = palette.graphMerged, background = theme.terminal, faint = palette.detail
        let scale = typography.expanded(1)
        let countFont = AppFont.ui(size: max(8, typography.size(offset: -4)))
        let grown = min(1, max(0, grown)), joining = joining
        // An arriving row: the dot in the first fifth, its lines in the first half; a joining row's lines from the top
        // in the second half. Grown, everything is whole.
        let dot = joining ? 1 : min(1, grown * 5), out = joining ? 1 : min(1, grown * 2), into = joining ? max(0, grown * 2 - 1) : out
        Canvas { context, size in
            guard let row else { return }
            let middle = size.height / 2
            for line in row.lines {
                // Lines from the top edge come in from the row above; the rest leave this row's dot.
                let reveal = line.kind == .out ? out : into
                let from = Self.x(line.from, scale: scale), to = Self.x(line.to, scale: scale)
                var path = Path()
                switch line.kind {
                case .pass:
                    path.move(to: CGPoint(x: from, y: 0))
                    path.addLine(to: CGPoint(x: from, y: size.height))
                case .into:
                    // Down its own lane, then across into the dot.
                    path.move(to: CGPoint(x: from, y: 0))
                    let end = CGPoint(x: to, y: middle)
                    if from == to {
                        path.addLine(to: end)
                    } else {
                        path.addCurve(to: end, control1: CGPoint(x: from, y: middle), control2: CGPoint(x: from, y: middle))
                    }
                case .out:
                    // Across from the dot, then down the parent's lane.
                    path.move(to: CGPoint(x: from, y: middle))
                    let end = CGPoint(x: to, y: size.height)
                    if from == to {
                        path.addLine(to: end)
                    } else {
                        path.addCurve(to: end, control1: CGPoint(x: to, y: middle), control2: CGPoint(x: to, y: middle))
                    }
                }
                guard reveal > 0 else { continue }
                // A line takes the colour of the lane it runs in: down the parent's lane for one leaving the dot.
                let lane = line.kind == .out ? line.to : line.from
                context.stroke(reveal < 1 ? path.trimmedPath(from: 0, to: reveal) : path,
                               with: .color(line.current ? green : Self.laneColor(lane, fallback: slate)),
                               lineWidth: 2 * scale)
            }
            let color = row.current ? green : Self.laneColor(row.lane, fallback: slate)
            if row.lane < lanes, dot > 0 {
                let radius = 4.5 * scale * (1 - pow(1 - dot, 3))
                let dot = Path(ellipseIn: CGRect(x: Self.x(row.lane, scale: scale) - radius, y: middle - radius,
                                                 width: radius * 2, height: radius * 2))
                if hollow {
                    context.fill(dot, with: .color(background))
                    context.stroke(dot, with: .color(color), lineWidth: 2 * scale)
                } else {
                    context.fill(dot, with: .color(color))
                }
            }
            if row.hidden > 0 {
                // The commit's own lane among the hidden ones: the count takes its dot's colour.
                let count = Text(verbatim: "+\(row.hidden)").font(countFont)
                    .foregroundStyle(row.lane >= lanes ? color : faint)
                context.draw(count, at: CGPoint(x: 1, y: middle), anchor: .leading)
            }
        }
        .frame(width: width, height: height)
        .help(row.map { $0.hidden > 0 ? Self.hiddenHelp($0.hidden) : "" } ?? "")
        .accessibilityLabel(row.map { $0.hidden > 0 ? Self.hiddenHelp($0.hidden) : "" } ?? "")
        .accessibilityHidden((row?.hidden ?? 0) == 0)
    }

    /// "+3" at the left edge: the branches folded there, the list being too narrow for their lanes.
    static func hiddenHelp(_ count: Int) -> String {
        "\(count) more \(count == 1 ? "branch" : "branches") here · widen the list to see their lanes"
    }

    /// The lanes other than the checked-out branch's (always green) cycle through colours told apart with any colour
    /// vision (Okabe and Ito's: blue, orange, sky blue, vermilion, reddish purple), so crossing branches can be followed;
    /// the first lane keeps the theme's slate.
    static func laneColor(_ lane: Int, fallback: Color) -> Color {
        guard lane > 0 else { return fallback }
        let palette: [Color] = [Color(red: 0 / 255, green: 114 / 255, blue: 178 / 255),
                                Color(red: 230 / 255, green: 159 / 255, blue: 0 / 255),
                                Color(red: 86 / 255, green: 180 / 255, blue: 233 / 255),
                                Color(red: 213 / 255, green: 94 / 255, blue: 0 / 255),
                                Color(red: 204 / 255, green: 121 / 255, blue: 167 / 255)]
        return palette[(lane - 1) % palette.count]
    }
}

/// A ref on a commit (F4a): the checked-out branch filled green, a tag amber text, other branches and remotes
/// outlined.
struct GitRefChip: View {
    let ref: GitRef
    @Environment(\.appTypography) private var typography

    /// The checked-out branch first, then local branches, remotes and tags, each kind in git's order.
    static func ordered(_ refs: [GitRef]) -> [GitRef] {
        func rank(_ ref: GitRef) -> Int {
            if ref.current { return 0 }
            switch ref.kind {
            case .head: return 0
            case .branch: return 1
            case .remote: return 2
            case .tag: return 3
            }
        }
        return refs.enumerated().sorted { (rank($0.element), $0.offset) < (rank($1.element), $1.offset) }.map(\.element)
    }

    static func filled(_ ref: GitRef) -> Bool { ref.current || ref.kind == .head }

    var body: some View {
        let palette = Chrome.palette
        let filled = Self.filled(ref)
        Text(verbatim: ref.name)
            .font(typography, .caption)
            .foregroundStyle(filled ? palette.green : ref.kind == .tag ? palette.warning : palette.muted)
            .lineLimit(1)
            .truncationMode(.middle)
            .padding(.horizontal, 6)
            .frame(height: typography.expanded(16))
            .background { if filled { Capsule().fill(palette.green.opacity(0.18)) } }
            .overlay { if !filled { Capsule().strokeBorder(palette.selectedControl) } }
            .help(Self.help(ref))
    }

    static func help(_ ref: GitRef) -> String {
        switch ref.kind {
        case .head: "HEAD"
        case .branch: ref.current ? "\(ref.name) · checked out" : "Branch \(ref.name)"
        case .remote: "Remote branch \(ref.name)"
        case .tag: "Tag \(ref.name)"
        }
    }
}

/// A commit's refs in order within `maxWidth`: as many chips as fit, the rest folded into "+2"; one chip alone
/// truncates in the middle ("origin/1240…main").
struct GitRefChips: View {
    let refs: [GitRef]
    var maxWidth: CGFloat = .infinity

    /// A log row's refs take at most a third of the list.
    static func maxWidth(list width: CGFloat) -> CGFloat { max(64, (width / 3).rounded()) }

    var body: some View {
        let ordered = GitRefChip.ordered(refs)
        GitWidthCap(width: maxWidth) {
            ViewThatFits(in: .horizontal) {
                ForEach(Array(stride(from: ordered.count, to: 0, by: -1)), id: \.self) { shown in
                    HStack(spacing: 6) {
                        ForEach(ordered.prefix(shown), id: \.self) { GitRefChip(ref: $0) }
                        if shown < ordered.count { GitRefOverflow(refs: Array(ordered.dropFirst(shown))).fixedSize() }
                    }
                }
            }
        }
    }
}

/// "+2": the refs that did not fit, named in its help.
private struct GitRefOverflow: View {
    let refs: [GitRef]
    @Environment(\.appTypography) private var typography

    var body: some View {
        let palette = Chrome.palette
        Text(verbatim: "+\(refs.count)")
            .font(typography, .caption)
            .foregroundStyle(palette.muted)
            .padding(.horizontal, 6)
            .frame(height: typography.expanded(16))
            .overlay { Capsule().strokeBorder(palette.selectedControl) }
            .help(refs.map(\.name).joined(separator: ", "))
            .accessibilityLabel("\(refs.count) more: " + refs.map(\.name).joined(separator: ", "))
    }
}

/// Offers its view at most `width` and takes the size the view chose: a cap that, unlike `frame(maxWidth:)`, does not
/// grow to the cap when the view is narrower.
private struct GitWidthCap: Layout {
    let width: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        guard let view = subviews.first else { return .zero }
        return view.sizeThatFits(ProposedViewSize(width: min(proposal.width ?? width, width), height: proposal.height))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        subviews.first?.place(at: CGPoint(x: bounds.minX, y: bounds.midY), anchor: .leading,
                              proposal: ProposedViewSize(width: bounds.width, height: bounds.height))
    }
}

/// The 24 pt line under the list: how much of the log is loaded, and the scope.
private struct GitCommitsFooter: View {
    @Bindable var session: FilesSession
    @Environment(\.appTypography) private var typography

    var body: some View {
        let palette = Chrome.palette
        HStack(spacing: 8) {
            Text(verbatim: GitCommitsText.footer(session.log, failed: session.logError != nil))
                .accessibilityIdentifier("git-commits-footer-summary")
            Spacer(minLength: 0)
            // Narrow lists keep the menu short: "All ▾", "Branch ▾", the shown branch's name.
            ViewThatFits(in: .horizontal) {
                filterMenu(short: false)
                filterMenu(short: true)
            }
            .layoutPriority(1)
        }
        .lineLimit(1)
        .padding(.leading, 14)
        .padding(.trailing, 12)
        .frame(height: typography.expanded(24))
        .font(typography, .caption)
        .foregroundStyle(palette.detail)
        .background(Chrome.window)
        .overlay(alignment: .top) { palette.separator.frame(height: 1) }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("git-commits-footer")
    }

    /// The filter by name: whose history shows, and whether only the tagged commits do.
    private func filterMenu(short: Bool) -> some View {
        Menu {
            GitLogFilterMenu(session: session)
        } label: {
            // One text, so the menu keeps the chevron after the title and draws both in the footer's ink.
            (Text(verbatim: GitLogFilterText.title(session, short: short) + " ")
                + Text(Image(systemName: "chevron.down")).font(.system(size: typography.size(offset: -5), weight: .semibold)))
                .font(typography, .caption)
                .foregroundStyle(session.logFiltered ? Chrome.palette.accent : Chrome.palette.muted)
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .fixedSize()
        .help("Show another branch, all branches or only tagged commits")
        .accessibilityIdentifier("git-log-scope")
    }
}

// MARK: Filter

extension FilesSession {
    /// The uncommitted row's files: over the checked-out branch's history or every branch's, not over another
    /// branch's or the tagged commits alone, which HEAD's changes do not follow.
    var logUncommitted: Int { logRef == nil && !logTagged ? (status?.changedFiles ?? 0) : 0 }
}

/// What the filter shows and offers, apart from the views so the fast tests read it.
@MainActor enum GitLogFilterText {
    /// The footer's name for the filter: "This branch", "All branches", "feature/login", with "Tags · " before it.
    static func title(_ session: FilesSession, short: Bool) -> String {
        let shown: String
        if session.logScope == .all { shown = short ? "All" : "All branches" }
        else if let ref = session.logRef { shown = name(ref) }
        else { shown = short ? "Branch" : "This branch" }
        return session.logTagged ? (short ? "Tags" : "Tags · " + shown) : shown
    }

    /// A ref's name as its chip shows it: `feature/login`, `origin/main`, `v1.2`.
    static func name(_ refname: String) -> String {
        for prefix in ["refs/heads/", "refs/remotes/", "refs/tags/"] where refname.hasPrefix(prefix) {
            return String(refname.dropFirst(prefix.count))
        }
        return refname
    }

    /// The branches the filter offers besides the checked-out one: local, then remote (without a remote's `HEAD`),
    /// each in git's order (by name).
    static func branches(_ refs: [GitRefRecord]) -> (local: [GitRefRecord], remote: [GitRefRecord]) {
        let local = refs.filter { $0.refname.hasPrefix("refs/heads/") && !$0.head }
        let remote = refs.filter { $0.refname.hasPrefix("refs/remotes/") && $0.ref != nil }
        return (local, remote)
    }

    /// The checked-out branch's name; nil with HEAD detached.
    static func current(_ refs: [GitRefRecord]) -> String? {
        refs.first { $0.head && $0.refname.hasPrefix("refs/heads/") }.map { name($0.refname) }
    }

    static func empty(search: String, tagged: Bool) -> String {
        let commits = tagged ? "tagged commits" : "commits"
        return search.isEmpty ? (tagged ? "No tagged commits" : "No commits yet") : "No \(commits) match “\(search)”"
    }
}

/// The Commits filter's menu, behind the header's filter button and the footer's name: the checked-out branch, all
/// branches, or another branch, local or remote, shown read-only (nothing is checked out); and only tagged commits,
/// with any of them.
struct GitLogFilterMenu: View {
    let session: FilesSession

    private enum Choice: Hashable { case head, all, ref(String) }

    var body: some View {
        let branches = GitLogFilterText.branches(session.gitRefs)
        let choice = Binding<Choice>(get: {
            session.logScope == .all ? .all : session.logRef.map(Choice.ref) ?? .head
        }, set: { choice in
            switch choice {
            case .head: session.showLog(scope: .branch)
            case .all: session.showLog(scope: .all)
            case .ref(let ref): session.showLog(scope: .branch, ref: ref)
            }
        })
        Picker("Show", selection: choice) {
            Text(verbatim: GitLogFilterText.current(session.gitRefs).map { "Current branch · \($0)" } ?? "Current commit")
                .tag(Choice.head)
            Text("All branches").tag(Choice.all)
        }
        .pickerStyle(.inline)
        if !branches.local.isEmpty {
            Menu("Branch") { refs(branches.local, choice: choice) }
        }
        if !branches.remote.isEmpty {
            Menu("Remote branch") { refs(branches.remote, choice: choice) }
        }
        Divider()
        Toggle("Only tagged commits", isOn: Binding(get: { session.logTagged }, set: { tagged in
            session.showLog(scope: session.logScope, ref: session.logRef, tagged: tagged)
        }))
        if session.logFiltered {
            Divider()
            Button("Show This Branch’s Commits") { session.showLog(scope: .branch, ref: nil, tagged: false) }
        }
    }

    private func refs(_ records: [GitRefRecord], choice: Binding<Choice>) -> some View {
        Picker("Branch", selection: choice) {
            ForEach(records, id: \.refname) { record in
                Text(verbatim: GitLogFilterText.name(record.refname)).tag(Choice.ref(record.refname))
            }
        }
        .pickerStyle(.inline)
        .labelsHidden()
    }
}

/// The header's filter button on Commits: the filter's menu, lit while it shows anything but the checked-out branch's
/// whole history.
struct GitLogFilterButton: View {
    let session: FilesSession
    @Environment(\.appTypography) private var typography
    @State private var hovering = false

    var body: some View {
        let palette = Chrome.palette, on = session.logFiltered
        let fill = on ? palette.ink.opacity(0.06) : hovering ? palette.hover : .clear
        Menu {
            GitLogFilterMenu(session: session)
        } label: {
            Text(Image(systemName: on ? "line.3.horizontal.decrease.circle.fill" : "line.3.horizontal.decrease.circle"))
                .font(typography.symbol(.body))
                .foregroundStyle(on ? palette.accent : palette.muted)
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .fixedSize()
        .frame(minWidth: typography.expanded(22), minHeight: typography.expanded(22))
        .background {
            if LiquidGlassStore.shared.active { Capsule().fill(fill) } else { RoundedRectangle(cornerRadius: 4).fill(fill) }
        }
        .contentShape(Rectangle())
        .onHover { hovering = $0 }
        .help(on ? "Filtered: \(GitLogFilterText.title(session, short: false)) · branches and tags"
                 : "Filter: another branch, all branches, only tagged commits")
        .accessibilityLabel("Filter commits")
        .accessibilityValue(GitLogFilterText.title(session, short: false))
        .accessibilityIdentifier("git-log-filter")
    }
}

// MARK: Detail

/// The selected commit (F4a's right pane): subject, hash, author, date, refs, body, its files, and under them the
/// picked file's diff; for the uncommitted row, the uncommitted changes the same way (`GitUncommittedSummary`). On one
/// column, which leaves too little height for both, the commit and its files take the whole pane, and a picked file's
/// diff takes it in their place (`FilesSession.drilledFile`), a level deeper.
private struct GitCommitDetailPane: View {
    @Bindable var session: FilesSession
    var focus: FocusState<GitCommitsFocus?>.Binding

    @MotionReduced private var reduceMotion

    var body: some View {
        // Another commit's detail crossfades with the last one's rather than replacing it in a frame.
        ZStack {
            detail
        }
        .animation(InterfaceMotion.animation(reduce: reduceMotion, duration: 0.12), value: shown)
    }

    /// What the pane shows: the uncommitted row, the selected commit, or nothing.
    private var shown: String? {
        session.showsUncommitted ? FilesSession.uncommitted : GitCommitsText.selected(session)?.hash
    }

    @ViewBuilder private var detail: some View {
        if session.showsUncommitted {
            if let status = session.status {
                GitDetailLayout(session: session, focus: focus) { proxy in
                    GitUncommittedSummary(session: session, status: status)
                    GitUncommittedFiles(session: session, status: status, focus: focus, proxy: proxy)
                } diff: { framed, leave in
                    GitUncommittedDiff(session: session, status: status, framed: framed, leave: leave)
                }
                .id(FilesSession.uncommitted)
                .transition(.opacity)
            } else if let error = session.statusError {
                GitFailureNote(title: "The changes could not be read", message: error, identifier: "git-changes-error",
                               retry: { TerminalRuntime.shared.files.refresh(session.id) })
            } else {
                GitDelayedSpinner().accessibilityIdentifier("git-changes-loading")
            }
        } else if let commit = GitCommitsText.selected(session) {
            GitDetailLayout(session: session, focus: focus) { proxy in
                GitCommitSummary(session: session, commit: commit)
                GitCommitFiles(session: session, commit: commit, focus: focus, proxy: proxy)
            } diff: { framed, leave in
                GitCommitDiff(session: session, framed: framed, leave: leave)
            }
            .id(commit.hash)
            .transition(.opacity)
        } else {
            GitCentredNote(text: "Select a commit to see its files", identifier: "git-commit-detail-empty")
                .transition(.opacity)
        }
    }
}

/// A commit's (or the uncommitted changes') summary and files over the picked file's diff; on one column the summary
/// and files alone, or the diff alone once a file is opened (`FilesSession.drilledFile`).
private struct GitDetailLayout<Summary: View, Diff: View>: View {
    @Bindable var session: FilesSession
    var focus: FocusState<GitCommitsFocus?>.Binding
    @ViewBuilder let summary: (ScrollViewProxy) -> Summary
    /// The diff, framed (under the files) or not (alone), and what esc in it does.
    @ViewBuilder let diff: (_ framed: Bool, _ leave: @escaping () -> Void) -> Diff
    @Environment(\.filesSplitNarrow) private var narrow
    @MotionReduced private var reduceMotion
    /// Where the stack last put its divider, for a drag to start from; written by the layout, never observed.
    @State private var split = GitDetailSplit()

    var body: some View {
        let scroll = ScrollViewReader { proxy in
            ScrollView(.vertical) {
                VStack(spacing: 0) { summary(proxy) }
            }
            .scrollBounceBehavior(.basedOnSize)
        }
        Group {
            if !narrow {
                GitCommitDetailStack(preferred: TerminalRuntime.shared.files.detailSummaryPreference(for: session),
                                     split: split) {
                    scroll
                    diff(true) { focus.wrappedValue = .files }
                    GitDetailDivider(session: session, split: split)
                }
            } else if session.drilledFile {
                diff(false) {
                    session.goBack()
                    focus.wrappedValue = .files
                }
                    // Esc the diff did not take itself goes back to the files.
                    .onExitCommand { session.goBack() }
                    .transition(.opacity)
            } else {
                scroll.frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                    .transition(.opacity)
            }
        }
        .animation(InterfaceMotion.animation(reduce: reduceMotion, duration: 0.12), value: session.drilledFile)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("git-commit-detail")
    }
}

/// The detail's summary and files over its diff: the summary at its own height up to `top` (by default a third of the
/// pane, 160 pt at least; the divider's height once dragged), where it scrolls instead, and the diff in the rest; the
/// divider (`GitDetailDivider`) over the line between them. A layout rather than a measured height, so no frame shows
/// the summary at a stale size.
struct GitCommitDetailStack: Layout {
    /// The summary's height as the divider left it (`FilesCoordinator.detailSummaryPreference`); nil, the default.
    var preferred: CGFloat? = nil
    var split: GitDetailSplit? = nil

    static let minimumSummary: CGFloat = 64
    static let minimumDiff: CGFloat = 160
    static let defaultSummary: CGFloat = 160

    /// The summary's height in a pane `height` tall, for a summary `natural` tall: never more than its own height, by
    /// default a third of the pane (at least `defaultSummary`), a chosen height within the minima.
    static func top(natural: CGFloat, height: CGFloat, preferred: CGFloat?) -> CGFloat {
        let cap = preferred.map { max($0, minimumSummary) } ?? max(height / 3, defaultSummary)
        return max(0, min(natural, cap, max(minimumSummary, height - minimumDiff))).rounded()
    }

    /// A height a drag proposes, within the minima and the summary's own height.
    static func clamped(_ top: CGFloat, natural: CGFloat, height: CGFloat) -> CGFloat {
        max(minimumSummary, min(top, natural, max(minimumSummary, height - minimumDiff))).rounded()
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        proposal.replacingUnspecifiedDimensions()
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        guard subviews.count >= 2 else { return }
        let natural = subviews[0].sizeThatFits(ProposedViewSize(width: bounds.width, height: nil)).height
        let top = Self.top(natural: natural, height: bounds.height, preferred: preferred)
        split?.top = top; split?.natural = natural; split?.height = bounds.height
        subviews[0].place(at: bounds.origin, proposal: ProposedViewSize(width: bounds.width, height: top))
        subviews[1].place(at: CGPoint(x: bounds.minX, y: bounds.minY + top),
                          proposal: ProposedViewSize(width: bounds.width, height: bounds.height - top))
        if subviews.count > 2 {
            let hit = GitDetailDividerView.hitHeight
            subviews[2].place(at: CGPoint(x: bounds.minX, y: bounds.minY + top - hit / 2),
                              proposal: ProposedViewSize(width: bounds.width, height: hit))
        }
    }
}

/// The stack's last layout, which a divider drag starts from: written while laying out, read on mouse down.
final class GitDetailSplit {
    var top: CGFloat = 0
    var natural: CGFloat = 0
    var height: CGFloat = 0
}

/// The line between a commit's summary and files and its diff, dragged up or down (`GitCommitDetailStack`); a
/// double-click returns to the default.
private struct GitDetailDivider: NSViewRepresentable {
    let session: FilesSession
    let split: GitDetailSplit

    func makeNSView(context: Context) -> GitDetailDividerView {
        let view = GitDetailDividerView()
        updateNSView(view, context: context)
        return view
    }

    func updateNSView(_ view: GitDetailDividerView, context: Context) {
        view.split = split
        view.choose = { [session] height in
            // Each move lands where the pointer is: an animation would trail it.
            var transaction = Transaction(animation: nil)
            transaction.disablesAnimations = true
            withTransaction(transaction) { TerminalRuntime.shared.files.chooseDetailSummaryHeight(height, for: session) }
        }
    }

    func sizeThatFits(_ proposal: ProposedViewSize, nsView: GitDetailDividerView, context: Context) -> CGSize? {
        CGSize(width: proposal.width ?? 0, height: GitDetailDividerView.hitHeight)
    }

    static func dismantleNSView(_ view: GitDetailDividerView, coordinator: ()) {
        view.endDrag()
    }
}

/// An invisible strip over the line above the diff, as `FilesPreviewDividerView` is over the list's: a cursor rect
/// for the resize cursor, and the drag's events even where the pointer leaves the strip.
final class GitDetailDividerView: NSView {
    static let hitHeight: CGFloat = 8
    var split: GitDetailSplit?
    var choose: (CGFloat?) -> Void = { _ in }
    /// Where the drag in flight began: the pointer's y in the window and the summary's height then.
    private var drag: (origin: CGFloat, top: CGFloat)?

    override init(frame: NSRect) {
        super.init(frame: frame)
        setAccessibilityElement(true)
        setAccessibilityRole(.splitter)
        setAccessibilityLabel("Summary height")
        setAccessibilityIdentifier("git-detail-divider")
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override var isFlipped: Bool { true }
    override var acceptsFirstResponder: Bool { false }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func resetCursorRects() {
        addCursorRect(bounds, cursor: .resizeUpDown)
    }

    override func mouseDown(with event: NSEvent) {
        endDrag()
        if event.clickCount == 2 {
            choose(nil)
            return
        }
        guard let split else { return }
        drag = (event.locationInWindow.y, split.top)
        NSCursor.resizeUpDown.push()
    }

    override func mouseDragged(with event: NSEvent) {
        guard let drag, let split, split.height > 0 else { return }
        // The window's y grows upward: moving down makes the summary taller and the diff shorter.
        choose(GitCommitDetailStack.clamped(drag.top + (drag.origin - event.locationInWindow.y),
                                            natural: split.natural, height: split.height))
    }

    override func mouseUp(with event: NSEvent) { endDrag() }

    /// Ends a drag in flight and pops its cursor, also when the strip goes away under the pointer.
    func endDrag() {
        guard drag != nil else { return }
        drag = nil
        NSCursor.pop()
    }
}

private struct GitCommitSummary: View {
    let session: FilesSession
    let commit: GitCommit
    @Environment(\.appTypography) private var typography
    /// Narrower than `FilesView.columnsWidth`: the hash's line never has the refs.
    @Environment(\.filesCompact) private var compact
    /// The hash just copied: its button shows a check for a moment.
    @State private var copied: String?
    /// More: the whole summary.
    @State private var expanded = false

    var body: some View {
        if expanded { full } else { short }
    }

    /// The summary at first, so the diff under it has the room: the subject on one line (none on one column, where the
    /// header names the commit), the hash's line (with the refs where they fit, never in a compact split: the commit's
    /// row has them), the body's first line and More.
    private var short: some View {
        let palette = Chrome.palette
        return VStack(alignment: .leading, spacing: 5) {
            if !session.drilled {
                Text(verbatim: commit.subject)
                    .font(.system(size: typography.size(offset: 1.5), weight: .semibold))
                    .foregroundStyle(palette.ink)
                    .lineLimit(1)
                    .help(commit.subject)
                    .accessibilityIdentifier("git-commit-subject")
            }
            if compact || commit.refs.isEmpty {
                metaLine(refs: false)
            } else {
                ViewThatFits(in: .horizontal) {
                    metaLine(refs: true)
                    metaLine(refs: false)
                }
            }
            let more = !commit.body.isEmpty || !commit.refs.isEmpty || commit.distinctCommitter != nil
            if more {
                HStack(alignment: .firstTextBaseline, spacing: 6) {
                    if let first = commit.body.split(separator: "\n", omittingEmptySubsequences: true).first {
                        Text(verbatim: String(first))
                            .font(.system(size: typography.size(offset: -0.5)))
                            .foregroundStyle(palette.secondary)
                            .lineLimit(1)
                            .accessibilityIdentifier("git-commit-body")
                    }
                    Button("More") { expanded = true }
                        .buttonStyle(.plain)
                        .font(.system(size: typography.size(offset: -0.5)))
                        .foregroundStyle(palette.accent)
                        .fixedSize()
                        .help("Show the whole message, the refs and the committer")
                        .accessibilityIdentifier("git-commit-more")
                    Spacer(minLength: 0)
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(EdgeInsets(top: 10, leading: 16, bottom: 10, trailing: 16))
        .overlay(alignment: .bottom) { palette.separator.frame(height: 1) }
        .onChange(of: commit.hash) { expanded = false }
    }

    private var full: some View {
        let palette = Chrome.palette
        return VStack(alignment: .leading, spacing: 8) {
            Text(verbatim: commit.subject)
                // Prose in the system face, as the mockup sets the subject and body; the rest stays in the UI font.
                .font(.system(size: typography.size(offset: 1.5), weight: .semibold))
                .foregroundStyle(palette.ink)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityIdentifier("git-commit-subject")
            // The refs on the hash's line while it has room for them all, else on their own line under it.
            if commit.refs.isEmpty {
                metaLine(refs: false)
            } else {
                ViewThatFits(in: .horizontal) {
                    metaLine(refs: true)
                    VStack(alignment: .leading, spacing: 8) {
                        metaLine(refs: false)
                        GitRefChips(refs: commit.refs)
                            .font(typography, .body)
                    }
                }
            }
            // Who committed it, when that is not the author or not when it was written (a rebase, an amend, a merge
            // made on a forge).
            if let committer = commit.distinctCommitter {
                TimelineView(.periodic(from: .now, by: 60)) { _ in
                    Text(verbatim: GitCommitsText.committed(committer, of: commit, at: System.date()))
                        .help("\(committer.name) <\(committer.email)> · "
                              + GitCommitsText.fullTime(committer.date, zone: committer.zone))
                }
                .font(typography, .body)
                .foregroundStyle(palette.detail)
                .lineLimit(1)
                .truncationMode(.tail)
                .accessibilityIdentifier("git-commit-committer")
            }
            if !commit.body.isEmpty {
                Text(verbatim: commit.body)
                    .font(.system(size: typography.size(offset: -0.5)))
                    .lineSpacing(3)
                    .foregroundStyle(palette.secondary)
                    .textSelection(.enabled)
                    .frame(maxWidth: typography.expanded(480), alignment: .leading)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityIdentifier("git-commit-body")
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(EdgeInsets(top: 14, leading: 16, bottom: 12, trailing: 16))
        .overlay(alignment: .bottom) { palette.separator.frame(height: 1) }
    }

    /// The hash, the author with the seal, the age and (`refs`) the refs, on one line.
    private func metaLine(refs: Bool) -> some View {
        let palette = Chrome.palette
        return HStack(spacing: 10) {
            Button(action: copyHash) {
                HStack(spacing: 5) {
                    // In room for any seven hex digits, so the author after it starts at one place for every commit.
                    Text(verbatim: commit.short)
                        .frame(width: Self.hashWidth(typography.size(.body)), alignment: .leading)
                    Image(systemName: copied == commit.hash ? "checkmark" : "doc.on.doc")
                        .font(typography.symbol(.caption))
                }
                .foregroundStyle(palette.green)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .fixedSize()
            .help("Copy \(commit.hash) · ⌘C")
            .accessibilityLabel(commit.short)
            .accessibilityIdentifier("git-commit-hash")
            Text("·").foregroundStyle(palette.faint)
            // The author and, for a signed commit, its seal: "Sam Example ✓ Signed".
            HStack(spacing: 6) {
                Text(verbatim: commit.author)
                    .help(commit.email)
                    .accessibilityIdentifier("git-commit-author")
                if let kind = commit.signature {
                    GitSignatureBadge(kind: kind, check: session.signatureChecks[commit.hash])
                }
            }
            .layoutPriority(1)
            Text("·").foregroundStyle(palette.faint)
            // The age moves on by the minute with nothing reloaded.
            TimelineView(.periodic(from: .now, by: 60)) { _ in
                Text(verbatim: GitCommitsText.ago(commit.date, at: System.date()))
                    .help(GitCommitsText.fullTime(commit.date, zone: commit.zone))
                    .accessibilityIdentifier("git-commit-date")
            }
            .fixedSize()
            if refs {
                Text("·").foregroundStyle(palette.faint)
                GitRefChips(refs: commit.refs)
            }
            Spacer(minLength: 0)
        }
        .font(typography, .body)
        .foregroundStyle(palette.muted)
        .lineLimit(1)
    }

    /// Seven of the interface font's widest hex digit at `size`: its letters are not monospaced.
    @MainActor static func hashWidth(_ size: CGFloat) -> CGFloat {
        let key = "\(InterfaceFontStore.shared.current)-\(InterfaceFontStore.shared.codeFamily)-\(size)"
        if let width = hashWidths[key] { return width }
        let font = AppFont.native(size: size)
        let widest = "0123456789abcdef".map { (String($0) as NSString).size(withAttributes: [.font: font]).width }.max() ?? 0
        let width = (widest * 7).rounded(.up)
        hashWidths[key] = width
        return width
    }
    @MainActor private static var hashWidths: [String: CGFloat] = [:]

    private func copyHash() {
        GitPasteboard.copy(commit.hash)
        let hash = commit.hash
        copied = hash
        Task { @MainActor in
            try? await System.sleep(for: .seconds(1.5), "git.copied-hash")
            if copied == hash { copied = nil }
        }
    }
}

/// "CHANGED FILES 3  +12 −5" and the commit's files; a click (or ↑↓ once ⏎ moved focus here) picks the diff below.
private struct GitCommitFiles: View {
    @Bindable var session: FilesSession
    let commit: GitCommit
    var focus: FocusState<GitCommitsFocus?>.Binding
    /// The summary's scroll view: the arrows keep the picked file in sight.
    let proxy: ScrollViewProxy
    @Environment(\.appTypography) private var typography
    /// One column: a file opens its diff in the commit's place (`FilesSession.narrowFile`).
    @Environment(\.filesSplitNarrow) private var narrow

    var body: some View {
        let palette = Chrome.palette
        let detail = session.commitDetail.flatMap { $0.commit.hash == commit.hash ? $0 : nil }
        let files = detail?.files ?? []
        VStack(spacing: 0) {
            HStack(spacing: 0) {
                Text("CHANGED FILES").tracking(0.4)
                if detail != nil {
                    Text(verbatim: " \(FilesFormatting.count(files.count))").foregroundStyle(palette.muted)
                }
                Spacer(minLength: 8)
                if detail != nil {
                    GitCounts(additions: files.reduce(0) { $0 + ($1.additions ?? 0) },
                              deletions: files.reduce(0) { $0 + ($1.deletions ?? 0) })
                        .font(typography, .body)
                }
            }
            .font(typography, .caption)
            .foregroundStyle(palette.detail)
            .padding(.horizontal, 16)
            .frame(height: typography.expanded(28))
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("git-commit-files-header")
            if detail == nil, let error = session.commitDetailError {
                HStack(spacing: 10) {
                    Text(verbatim: error)
                        .foregroundStyle(palette.warning)
                        .lineLimit(2)
                        .textSelection(.enabled)
                        .accessibilityIdentifier("git-commit-files-error")
                    Button("Try again") { TerminalRuntime.shared.files.refresh(session.id) }
                        .buttonStyle(FilePreviewButtonStyle())
                        .help("Read the commit again · ⌘R")
                        .accessibilityIdentifier("git-commit-files-retry")
                    Spacer(minLength: 0)
                }
                .font(typography, .body)
                .padding(.horizontal, 16)
                .frame(minHeight: typography.expanded(32))
            } else if detail == nil {
                Text("Loading files…")
                    .font(typography, .body)
                    .foregroundStyle(palette.detail)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 16)
                    .frame(height: typography.expanded(32))
                    .accessibilityIdentifier("git-commit-files-loading")
            } else {
                // Lazy: a commit of thousands of files builds only the rows in sight, so choosing it or stepping
                // through its files never lays out every row (2,048 rows took 860 ms eagerly, 35 ms a step).
                LazyVStack(spacing: 0) {
                    ForEach(files) { file in
                        // A button, not a tap gesture, as for the log's rows.
                        Button {
                            session.commitFile = file.path
                            session.commitDiffFocusPending = false
                            focus.wrappedValue = .files
                            if narrow { session.narrowFile = true }
                        } label: {
                            GitCommitFileRow(file: file, selected: file.path == session.commitFile,
                                             diff: file.path == session.commitFile ? GitCommitDiff.shown(session)?.diff : nil)
                        }
                        .buttonStyle(.plain)
                        .id(Self.rowID(file.path))
                    }
                }
                .focusable()
                .focusEffectDisabled()
                .focused(focus, equals: .files)
                .onKeyPress(.upArrow) { move(-1, in: files) }
                .onKeyPress(.downArrow) { move(1, in: files) }
                .onKeyPress(.home) { move(-files.count, in: files) }
                .onKeyPress(.end) { move(files.count, in: files) }
                // ⏎ and → give the picked file's diff the keyboard (one column: in the commit's place); esc there
                // comes back.
                .onKeyPress(.return) { open() }
                .onKeyPress(.rightArrow) { open() }
                .onKeyPress(.leftArrow) { leave() }
                .onKeyPress(.escape) { leave() }
                .accessibilityElement(children: .contain)
                .accessibilityIdentifier("git-commit-files")
            }
        }
        .padding(.bottom, 6)
    }

    /// The keyboard back to the log, and on one column the log back in sight.
    private func leave() -> KeyPress.Result {
        session.narrowDetail = false
        focus.wrappedValue = .list
        return .handled
    }

    private func open() -> KeyPress.Result {
        guard session.commitFile != nil else { return .ignored }
        if narrow { session.narrowFile = true }
        // The diff may still be loading, or mounting on one column: it takes the keyboard when it shows.
        session.commitDiffFocusPending = true
        session.commitDiffFocus = System.uuid()
        return .handled
    }

    private func move(_ step: Int, in files: [GitChange]) -> KeyPress.Result {
        guard !files.isEmpty else { return .ignored }
        let current = session.commitFile.flatMap { path in files.firstIndex { $0.path == path } }
        let next = current.map { min(max($0 + step, 0), files.count - 1) } ?? 0
        session.commitFile = files[next].path
        session.commitDiffFocusPending = false
        proxy.scrollTo(Self.rowID(files[next].path))
        return .handled
    }

    /// A file row's scroll identity, apart from the log's hashes and the uncommitted row.
    private static func rowID(_ path: String) -> String { "file:" + path }
}

struct GitCommitFileRow: View {
    let file: GitChange
    let selected: Bool
    /// The file's loaded diff while it is picked: it carries a binary's sizes when the detail did not.
    let diff: GitDiff?
    /// The row's accessibility identifier: "git-commit-file-<path>" unless given (an uncommitted change's names its area).
    var identifier: String?
    @Environment(\.appTypography) private var typography

    var body: some View {
        let palette = Chrome.palette
        HStack(spacing: 10) {
            GitChangeBadge(kind: file.kind)
            Text(verbatim: file.oldPath.map { "\($0) → \(file.path)" } ?? file.path)
                .font(typography, .content)
                .foregroundStyle(palette.ink)
                .truncationMode(.middle)
                .frame(maxWidth: .infinity, alignment: .leading)
            GitCounts(additions: file.additions, deletions: file.deletions,
                      binary: file.binary ? GitChangesText.binary(old: file.oldSize ?? diff?.oldSize,
                                                                  new: file.newSize ?? diff?.newSize, kind: file.kind) : nil)
                .font(typography, .body)
        }
        .lineLimit(1)
        .padding(.leading, 16)
        .padding(.trailing, 12)
        .frame(height: typography.expanded(32))
        .background(selected ? palette.ink.opacity(0.08) : .clear)
        .contentShape(Rectangle())
        .help(file.path)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityIdentifier(identifier ?? "git-commit-file-\(file.path)")
    }
}

/// The picked file's diff in the shared view, or why there is none yet.
private struct GitCommitDiff: View {
    @Bindable var session: FilesSession
    /// Under the commit's files, a rule between them; alone in their place (one column), none.
    var framed = true
    /// esc in the diff: the commit's files take the keyboard back (one column: back to them).
    var leave: () -> Void = {}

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
        let palette = Chrome.palette
        let state = Self.shown(session)
        VStack(spacing: 0) {
            // Between the commit's files and the picked file's diff: the control border, which (unlike the separator)
            // still shows on the dark palette's near-black.
            if framed { palette.controlBorder.frame(height: 1) }
            if session.commitFile == nil {
                Color.clear
            } else if let state, let diff = state.diff {
                GitDiffView(diff: diff, parsed: state.parsed, mode: $session.diffMode, wrap: $session.diffWrap,
                            source: reader(diff), focusRequest: session.commitDiffFocus, onEscape: leave,
                            session: session, focusOnAppear: session.commitDiffFocusPending)
                    // Each commit's file gets its own folds, scroll and cursor.
                    .id(state.key)
                    .onChange(of: session.diffFocused) { _, focused in if focused { session.commitDiffFocusPending = false } }
            } else if let error = state?.error {
                GitCentredNote(text: error, identifier: "git-commit-diff-error")
            } else {
                GitDelayedSpinner().accessibilityIdentifier("git-commit-diff-loading")
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("git-commit-diff")
    }
}

// MARK: Signatures

/// A signed commit's seal in the log: the kind of signature until it is checked (selecting the commit checks it), then
/// the verdict's glyph and color.
struct GitSignatureSeal: View {
    let kind: GitSignatureKind
    let check: GitSignatureCheck?
    @Environment(\.appTypography) private var typography

    var body: some View {
        let look = GitSignatureText.look(check)
        Image(systemName: look.symbol)
            .font(typography.symbol(.body))
            .foregroundStyle(look.color)
            .help(check.map { GitSignatureText.detail($0, kind: kind) } ?? "Signed with \(kind.title) · select to verify")
            .accessibilityLabel(check.map { "\(GitSignatureText.short($0)) · \(GitSignatureText.detail($0, kind: kind))" }
                                ?? "Signed with \(kind.title)")
            .accessibilityIdentifier("git-commit-seal")
    }
}

/// The selected commit's seal beside its author: "Signed" (or what is wrong with the signature) in the verdict's
/// colour, the signer and the key in its help; a spinner while it is checked.
struct GitSignatureBadge: View {
    let kind: GitSignatureKind
    let check: GitSignatureCheck?
    @Environment(\.appTypography) private var typography

    var body: some View {
        let look = GitSignatureText.look(check)
        let detail = GitSignatureText.detail(check, kind: kind)
        HStack(spacing: 4) {
            if check == nil {
                ProgressView().controlSize(.mini)
            } else {
                Image(systemName: look.symbol).font(typography.symbol(.caption))
            }
            Text(verbatim: GitSignatureText.short(check))
        }
        .foregroundStyle(look.color)
        .fixedSize()
        .help(detail)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(check == nil ? detail : "\(GitSignatureText.short(check)) · \(detail)")
        .accessibilityIdentifier("git-commit-signature")
    }
}

/// The signature's words and look, apart from the views so the fast tests read them.
enum GitSignatureText {
    struct Look {
        let symbol: String
        let color: Color
    }

    @MainActor static func look(_ check: GitSignatureCheck?) -> Look {
        let palette = Chrome.palette
        switch check?.verdict {
        case nil, .unsigned?, .unchecked?: return Look(symbol: "seal", color: palette.detail)
        // A key nobody certified draws an outline: the word and the glyph differ, not only the colour.
        case .good(let certified)?: return Look(symbol: certified ? "checkmark.seal.fill" : "checkmark.seal",
                                                color: certified ? palette.green : palette.secondary)
        case .bad?, .revokedKey?: return Look(symbol: "xmark.seal.fill", color: ChatThemeStore.shared.current.red)
        case .unknownKey?, .expiredSignature?, .expiredKey?: return Look(symbol: "exclamationmark.triangle.fill", color: palette.warning)
        }
    }

    /// The badge's words: "Verified" for a good signature from a certified key, "Signed · key not certified" for one
    /// from a key nobody vouched for, "Checking…" while it is checked, else what is wrong with it.
    static func short(_ check: GitSignatureCheck?) -> String {
        switch check?.verdict {
        case nil: "Checking…"
        case .good(true)?: "Verified"
        case .good(false)?: "Signed · key not certified"
        case .bad?: "Bad signature"
        case .unknownKey?: "Unknown key"
        case .expiredSignature?: "Expired signature"
        case .expiredKey?: "Expired key"
        case .revokedKey?: "Revoked key"
        case .unsigned?: "Not signed"
        case .unchecked?: "Unverified"
        }
    }

    static func detail(_ check: GitSignatureCheck?, kind: GitSignatureKind) -> String {
        GitSignatureExplanation.detail(check, kind: kind)
    }
}

