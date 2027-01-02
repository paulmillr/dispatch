import DispatchCore
import SwiftUI

/// The Commits tab: the history as one column, and the picked commit unfolded in it where it stands, its
/// message and its files by folder. The code of the one chosen shows in a panel over the history. Each commit's dot on the line says how large it
/// is; main's commits stand under its name, and each tag's under the tag's.
///
/// From `wide` points on its rows say their authors, and the picked commit's files fill columns under its message; the
/// code of a chosen one shows beside them.
struct GitCommitsView: View {
    @Bindable var session: FilesSession
    let focused: Bool
    @FocusState private var focus: Bool
    @State private var pane = CGSize.zero
    /// The rows' width: the pane's without a scroller that takes room.
    @State private var content: CGFloat = 0
    @State private var graph = GitHistoryGraph()
    /// The place the chosen file's code starts at, beside the files, is in sight.
    @State private var codeInSight = true
    /// The row to bring in sight once its commit is open, and whether to the top.
    @State private var revealing: (id: String, top: Bool)?
    @Environment(\.appTypography) private var typography
    @Environment(\.filesHeaderAccessory) private var accessory
    @Environment(\.chatTheme) private var theme
    @Environment(\.colorScheme) private var scheme

    /// A pane this wide shows code beside the files.
    static let wide: CGFloat = 900
    /// The line's place, and the titles' after it; each lane more that the graph has moves them on by a step.
    static let line: CGFloat = 24, text: CGFloat = 46, step: CGFloat = 14

    /// The lanes a pane this wide has room for.
    static func lanes(_ width: CGFloat) -> Int { min(max(Int((width * 0.2 - text) / step) + 1, 2), width >= wide ? GitGraph.maxLanes : 5) }

    private var wide: Bool { pane.width >= Self.wide }
    private var authors: GitAuthorColumn.Style { GitAuthorColumn.style(width: pane.width, typography: typography) }

    var body: some View {
        GitOverview(session: session, focused: focused, focus: $focus) {
            VStack(spacing: 0) {
                header
                history
            }
            .overlay {
                if panelled {
                    GitCodeWindow(content: panel.environment(\.appTypography, typography).environment(\.chatTheme, theme).environment(\.colorScheme, scheme),
                                  close: { session.closeFile() }, step: { session.stepFile($0) })
                }
            }
        }
    }

    /// An opened file's code is over the history: there is no room beside the files.
    private var panelled: Bool { !wide && session.openedFile != nil }

    /// The code over the history, which stays where it was; a click beside it closes it, as esc does.
    private var panel: some View {
        ZStack {
            // Inside the main window's own round corners, which this window does not have.
            Button { session.closeFile() } label: {
                UnevenRoundedRectangle(bottomLeadingRadius: 26, bottomTrailingRadius: 26, style: .continuous)
                    .fill(Color.black.opacity(Chrome.content.isDark ? 0.4 : 0.2))
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityHidden(true)
            GitOverviewCode(session: session, panel: true)
                .shadow(color: .black.opacity(0.35), radius: 22, y: 8)
                .padding(.horizontal, pane.width < 460 ? 10 : 22)
                .padding(.top, typography.expanded(40) + 4).padding(.bottom, pane.width < 460 ? 10 : 18)
        }
    }

    private var header: some View {
        HStack(spacing: 6) {
            GitPlace(session: session)
            Spacer(minLength: 8)
            FilesSearchSlot(session: session, tab: .commits)
            ViewThatFits(in: .horizontal) {
                GitLogFilterButton(session: session)
                GitLogFilterButton(session: session, short: true)
            }
            if let accessory { accessory.fixedSize() }
        }
        .padding(.leading, 16).padding(.trailing, 12)
        .frame(height: typography.expanded(40))
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("git-overview-header")
    }

    private var history: some View {
        graph.update(session, lanes: Self.lanes(pane.width))
        graph.measure(session, font: AppFont.native(size: typography.size(.body)), most: typography.expanded(100))
        return ScrollViewReader { proxy in
            ScrollView(.vertical) {
                LazyVStack(spacing: 0) {
                    ForEach(session.historyRows) { row in
                        stop(row, proxy: proxy).gitHistoryRow(session, row)
                    }
                }
                .padding(.bottom, 12)
                .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { content = $0 }
            }
            .onGeometryChange(for: CGSize.self) { $0.size } action: { pane = $0 }
            .overlay {
                GitLogNote(session: session, empty: session.logRows.isEmpty)
                    .allowsHitTesting(session.log == nil && session.logError != nil)
            }
            .modifier(GitOverviewKeys(session: session, focus: $focus, reveal: { id in
                revealing = (id, true)
                if session.commitPending == nil { reveal(proxy) }
            }, revealFile: { id in
                // Beside the code the list is in sight already, and scrolls by itself where it is long.
                if !wide || session.openedFile == nil { DispatchQueue.main.async { proxy.scrollTo("file:" + id) } }
            }))
            .onChange(of: session.selectedCommit) { _, _ in
                reveal(proxy)
            }
            .onChange(of: session.openedFile) { _, file in
                guard let file else { return }
                guard wide else {
                    // The list under the panel is at its file once it closes.
                    DispatchQueue.main.async { proxy.scrollTo("file:" + file) }
                    return
                }
                guard !codeInSight else { return }
                DispatchQueue.main.async { proxy.scrollTo(Self.code, anchor: .top) }
            }
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("git-commits-list")
        }
    }

    /// The row's title in sight once the commit that was open above it has folded.
    private func reveal(_ proxy: ScrollViewProxy) {
        guard let (id, top) = revealing, id == session.selectedCommit else { return }
        revealing = nil
        DispatchQueue.main.async { proxy.scrollTo(top ? id : "title:" + id, anchor: top ? .top : nil) }
    }

    @ViewBuilder private func stop(_ row: GitHistoryRow, proxy: ScrollViewProxy) -> some View {
        switch row {
        case .heading(let heading, let trunk, let first):
            GitHistoryHeading(heading: heading, rail: rail(first, trunk: trunk), text: text)
        case .uncommitted:
            commit(FilesSession.uncommitted, nil, trunk: false, release: false, proxy: proxy)
        case .commit(let shown, let trunk, let release, let under):
            commit(shown.hash, shown, trunk: trunk, release: release, under: under, proxy: proxy)
        }
    }

    private func commit(_ id: String, _ commit: GitCommit?, trunk: Bool, release: Bool, under: String? = nil, proxy: ScrollViewProxy) -> some View {
        let open = session.selectedCommit == id, rail = rail(id, trunk: trunk)
        return VStack(alignment: .leading, spacing: 0) {
            GitCommitTitleRow(session: session, id: id, commit: commit, rail: rail, text: text, release: release, under: under, open: open, authors: authors, authorWidth: graph.authors, signed: graph.signed) {
                // Set first: a commit whose files are known opens at once.
                revealing = open ? nil : (id, false)
                session.pick(open ? nil : id)
                $focus.take()
            }
            .id("title:" + id)
            if open {
                VStack(alignment: .leading, spacing: 0) {
                    VStack(alignment: .leading, spacing: 10) {
                        GitOverviewMeta(session: session, id: id, commit: commit, authors: authors)
                        if let commit, !commit.body.isEmpty {
                            // Fewer lines where they are longer, so that the files and code start high.
                            GitMessageText(text: GitMessage.unwrapped(commit.body), lines: wide ? 4 : 7).frame(maxWidth: 860, alignment: .leading)
                        }
                    }
                    .padding(.trailing, 16).padding(.bottom, worded(commit) ? 12 : 0)
                    if wide { files(id) } else {
                        GitOverviewFiles(session: session, id: id, trailing: 16)
                    }
                }
                .padding(.leading, text).padding(.bottom, 14)
                // Under the title, whose own line stops at its dot, the line runs on.
                .background { rail.part(.below) }
            }
        }
    }

    private var text: CGFloat { Self.text + Self.step * CGFloat(graph.lanes - 1) }

    /// The graph beside a commit.
    private func rail(_ id: String, trunk: Bool) -> GitRail {
        GitRail(row: graph.rows[id] ?? GitRail.straight, lanes: graph.lanes, x: Self.line, step: Self.step, trunk: trunk)
    }

    /// Something stands between an open commit's title and its files. What is not committed has at most a warning.
    private func worded(_ commit: GitCommit?) -> Bool {
        commit.map { !wide || !$0.body.isEmpty || !$0.refs.isEmpty } ?? false
    }

    private static let code = "code", space = "git-commit-unfolded"

    /// A wide pane's files: in columns over the whole width until one is chosen, then one list, as wide as a column was,
    /// with the code beside it. The list stays in sight while the code scrolls by.
    private func files(_ id: String) -> some View {
        let inner = max(0, content - text - 16), gap = GitOverviewFiles.gap
        // At least two: a wide pane never has one.
        let columns = min(4, max(2, Int((inner + gap) / (340 + gap))))
        let column = max(0, (inner - gap * CGFloat(columns - 1)) / CGFloat(columns)), side = min(column, inner * 0.36, 420)
        return HStack(alignment: .top, spacing: gap) {
            let opened = session.openedFile != nil
            GitOverviewFiles(session: session, id: id, trailing: 0, room: max(200, pane.height - 24), columns: columns, column: column)
                .frame(width: opened ? side : nil, alignment: .leading)
                .visualEffect { list, place in
                    // As far down as the view has scrolled past its top, never past the commit's end.
                    let past = (place.bounds(of: .scrollView)?.minY ?? 0) + 8
                    let end = (place.bounds(of: .named(Self.space))?.maxY ?? 0) - place.size.height
                    return list.offset(y: max(0, min(past, end)))
                }
            if opened { GitOverviewCode(session: session).frame(maxWidth: .infinity) }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .coordinateSpace(.named(Self.space))
        .background(alignment: .top) {
            Color.clear.frame(height: 1)
                .onGeometryChange(for: Bool.self) { [height = pane.height] place in
                    let top = place.frame(in: .scrollView).minY
                    return top >= 0 && top < height * 0.6
                } action: { codeInSight = $0 }
        }
        .id(Self.code)
        .padding(.trailing, 16)
    }
}

/// A commit's row: its dot on the line, its title and age, and its author as there is room (`authors`); once open
/// its whole title.
private struct GitCommitTitleRow: View {
    let session: FilesSession
    let id: String
    let commit: GitCommit?
    let rail: GitRail
    let text: CGFloat
    let release: Bool
    let under: String?
    let open: Bool
    let authors: GitAuthorColumn.Style
    /// The names' room (`GitHistoryGraph.authors`).
    let authorWidth: CGFloat
    /// The rows leave room for a signature (`GitHistoryGraph.signed`).
    let signed: Bool
    let choose: () -> Void
    @Environment(\.appTypography) private var typography
    @State private var hovering = false
    private var name: String { commit?.subject ?? GitOverviewText.uncommitted }
    private var wide: Bool { authors == .name }
    /// Its branches and tags that nothing else says (`GitHistory.unsaid`).
    private var refs: [GitRef] {
        let log = session.log
        return GitHistory.unsaid(commit?.refs ?? [], under: under, sections: log?.linked == true && log?.scope == .branch, own: log?.ref == nil)
    }

    var body: some View {
        let palette = Chrome.content
        // The first line's middle, where the dot stands. Only its weight tells an open commit: its row stays as it is.
        let middle = typography.expanded(19), picked = open || session.commitPending == id, size = session.size(of: id)
        // The branch shown says its commits' sizes; another's dots are all alike, in its lane's colour.
        let plain = commit != nil && rail.other
        let side = plain ? typography.expanded(8) : GitHistoryDot.side(size, uncommitted: commit == nil, typography)
        let refs = refs, tags = refs.filter { $0.kind == .tag }
        Button(action: choose) {
            HStack(alignment: .firstTextBaseline, spacing: 9) {
                GitCommitTitle.text(name, release: release)
                    .font(.system(size: titleSize, weight: picked || release ? .semibold : .regular))
                    .foregroundStyle(palette.ink)
                    .lineLimit(open ? 4 : 1)
                    .multilineTextAlignment(.leading)
                    .fixedSize(horizontal: false, vertical: true)
                if !open, !tags.isEmpty {
                    GitRefWords(refs: tags).font(typography, .body).frame(maxWidth: typography.expanded(130), alignment: .leading).layoutPriority(1)
                }
                Spacer(minLength: 8)
                // Only that a branch is here: its name shows once the commit is open.
                if refs.count > tags.count, !(open && wide) {
                    Image(systemName: "arrow.triangle.branch").font(typography.symbol(.caption)).foregroundStyle(palette.muted)
                }
                // An open commit's are buttons over the row (`ends`), which keeps their room.
                Group {
                    if wide, open, let commit {
                        GitHashButton.Label(commit: commit).font(typography, .body).fixedSize().padding(.trailing, Self.apart)
                    }
                    if authors != .hidden, let commit { column(words(commit)) }
                    if wide, signed, commit != nil { signature(mark) }
                    age
                }
                .foregroundStyle(palette.muted)
                .opacity(open && commit != nil ? 0 : 1)
            }
            .padding(.leading, text).padding(.trailing, 16)
            .padding(.vertical, open ? pad : 0)
            .frame(maxWidth: .infinity, minHeight: middle * 2, alignment: .leading)
            .background(alignment: .topLeading) {
                ZStack(alignment: .topLeading) {
                    rail.part(.commit(y: middle, side: side))
                    Group {
                        if plain { Circle().fill(rail.color).frame(width: side, height: side).accessibilityHidden(true) }
                        else { GitHistoryDot(size: size, uncommitted: commit == nil, trunk: rail.trunk) }
                    }
                    .offset(x: rail.dot - side / 2, y: middle - side / 2)
                }
            }
            .background(hovering && !open ? palette.hover : .clear)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hovering = $0 }
        // A pointer that rests here may click: the files are read by then.
        .task(id: hovering) {
            guard hovering, !open, let commit else { return }
            do { try await System.sleep(for: .milliseconds(80), "git.commit-ahead") } catch { return }
            session.commitAhead = commit.hash
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(GitOverviewText.spoken(name, session.size(of: id), commit, release: release, refs: refs))
        .accessibilityAddTraits(open ? [.isButton, .isSelected] : .isButton)
        .accessibilityAction(.default, choose)
        .accessibilityIdentifier(GitOverviewText.identifier(commit))
        .overlay(alignment: .topTrailing) { if open, let commit { ends(commit).padding(.top, pad).padding(.trailing, 16) } }
    }

    /// Between the hash and the author, past the row's own step: two capsules reach into it.
    private static let apart = 2 * GitEndGlass.width
    private var titleSize: CGFloat { typography.size(offset: 0.5) }
    /// Over a title's first line, so that it stands at the dot however many follow.
    private var pad: CGFloat {
        let font = NSFont.systemFont(ofSize: titleSize, weight: .semibold)
        return max(0, (typography.expanded(38) - ceil(font.ascender - font.descender + font.leading)) / 2)
    }

    private func words(_ commit: GitCommit) -> some View {
        Text(verbatim: wide ? TextRendering.visible(commit.author) : GitPerson.initials(commit.author)).font(typography, .body).lineLimit(1)
    }

    /// The author's column, a longer name cut at its end. The age's column leaves the room two capsules
    /// take between them, but not beside initials in a narrower one.
    private func column(_ author: some View) -> some View {
        author.frame(width: wide ? authorWidth : typography.expanded(24), alignment: .leading).padding(.trailing, wide ? 0 : Self.apart - 3)
    }

    /// A signature's room: a text's line, so that its capsule is as tall as the others.
    private var mark: some View {
        Text(verbatim: " ").font(typography, .body).frame(width: typography.expanded(14)).accessibilityHidden(true)
    }

    /// It stands between the author and the age, in every row, so that the author stays where it is as a commit opens.
    private func signature(_ mark: some View) -> some View { mark.padding(.leading, Self.apart - 3) }

    private var age: some View {
        GitAge(date: commit?.date).font(typography, .body)
            .frame(minWidth: typography.expanded(wide ? 36 : 27), alignment: .trailing).fixedSize()
    }

    /// The open commit's author and age where the row had them, each a button.
    private func ends(_ commit: GitCommit) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 9) {
            // The title's line, for its baseline.
            Text(verbatim: " ").font(.system(size: titleSize, weight: .semibold)).accessibilityHidden(true)
            if wide {
                GitHashButton(commit: commit).font(typography, .body).padding(.trailing, Self.apart)
            }
            if authors != .hidden {
                column(GitCommitInfoButton(session: session, commit: commit, subject: .author, apart: wide) { words(commit) })
            }
            if wide, signed {
                if let kind = commit.signature {
                    signature(GitCommitInfoButton(session: session, commit: commit, subject: .signature) {
                        mark.overlay { GitSignatureBadge(kind: kind, check: session.signatureChecks[commit.hash], glyph: true) }
                    })
                } else {
                    signature(mark)
                }
            }
            GitCommitInfoButton(session: session, commit: commit, subject: .date) { GitAge(date: commit.date).font(typography, .body) }
                .frame(minWidth: typography.expanded(wide ? 36 : 27), alignment: .trailing).fixedSize()
        }
    }
}
