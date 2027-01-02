import DispatchCore
import SwiftUI

// The designs behind Settings › General › Troubleshooting › Commits design, all for reading git only.
// O (Scroll), at half a screen (700 points): one column. A commit unfolds in the history where it stands, its message, then
// its files by folder with a bar for how much each changed. Code shows only once a file is clicked. Main's commits stand
// apart from the branch's, under its name; a commit's dot says how large it is.
// W: Scroll from 900 points on. Its rows say their authors (fictional ones); a commit's files fill columns under its
// message until one is clicked, then stand beside its code.
// They show this checkout's own branch, read when they render (Kit/Repo.swift), so titles, sizes and lines are as long
// as real ones. A commit is picked by words of its title, else by its place, so an amended branch still draws.

enum GitDirections {
    static let size = CGSize(width: 700, height: 860)
    static let wide = CGSize(width: 1440, height: 900), sidebar: CGFloat = 240

    private static let few = Repo.Commit(id: "", title: "Not committed", message: "", date: Date(), files: [
        Repo.File(path: "test/vectors/acvp.json", letter: "M", added: 1, removed: 1),
        Repo.File(path: "notes/findings.md", letter: "U", added: 48, removed: 0),
    ])

    static let screens: [Screen] = [
        Screen("O1-scroll", group: "git", "Commits: what is not committed, by folder, over the history") {
            window(symbol: "scroll") { ScrollScreen(open: 0) }
        },
        Screen("O2-scroll-older", group: "git", "Commits: an older commit unfolded where it stands") {
            window(symbol: "scroll") { ScrollScreen(open: Repo.index("newest agents", else: 3)) }
        },
        Screen("O3-scroll-panel", group: "git", "Commits: a clicked file's code in a panel over the history") {
            window(symbol: "scroll") { ScrollScreen(open: Repo.index("newest agents", else: 3)).overlay(alignment: .top) { CodePanel(commit: Repo.history[Repo.index("newest agents", else: 3)]).frame(height: size.height - 46) } }
        },
        Screen("N1-narrow", group: "git", "Commits under 460 points: the author in the open commit") {
            window(symbol: "scroll", width: 420) { ScrollScreen(open: Repo.index("newest agents", else: 3), width: 420) }
        },
        Screen("G1-graph", group: "git-graph", "Commits' graph: a lane per branch, sizes on the one shown") {
            window(symbol: "scroll") { GraphScreen() }
        },
        Screen("W1-wide", group: "git-wide", "Commits, wide: the files in columns under the message, authors in the history") {
            wideWindow { WideScreen(open: Repo.index("Quick messages", else: 1), code: false) }
        },
        Screen("W2-wide-code", group: "git-wide", "Commits, wide: a file clicked, its code beside the files") {
            wideWindow { WideScreen(open: Repo.index("newest agents", else: 3), code: true) }
        },
        Screen("W3-wide-few", group: "git-wide", "Commits, wide: two files, not committed") {
            wideWindow { WideScreen(open: 0, code: false, history: [few] + Repo.history.dropFirst()) }
        },
    ]

    static func wideWindow<Content: View>(@ViewBuilder content: () -> Content) -> some View {
        DispatchWindow(width: wide.width, height: wide.height, sidebar: SidebarModel(spaces: Sample.sidebar.spaces, width: sidebar)) {
            Pane(strip: StripModel(tabs: [
                TabItem(title: Repo.name, shortcut: 1, selected: true),
                TabItem(title: "tests", shortcut: 2),
            ], mode: .files, titleRow: true, modeSymbol: "scroll")) {
                content().frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                    .background(ChatColors.current.terminal)
            }
        }
    }

    static func window<Content: View>(symbol: String, width: CGFloat = size.width, @ViewBuilder content: () -> Content) -> some View {
        DispatchWindow(width: width, height: size.height, sidebar: nil) {
            Pane(strip: StripModel(tabs: [
                TabItem(title: Repo.name, shortcut: 1, selected: true),
                TabItem(title: "tests", shortcut: 2),
            ], mode: .files, titleRow: true, modeSymbol: symbol)) {
                // The strip's tabs do not get as narrow as the smallest window here.
                content().frame(width: width).frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                    .background(ChatColors.current.terminal)
            }
        }
    }
}

// MARK: Shared

private var p: SidebarPalette { Chrome.content }
/// `GlassTone`'s track and its edge, for glass on the scheme's background.
private var glass: (fill: Color, edge: Color) {
    p.isDark ? (Color(hex: 0x161617), Color(hex: 0x2b2b2e)) : (Color(hex: 0xf6f6f7), Color(hex: 0xfefeff))
}
private var t: AppTypography { Mock.typography }
private var theme: ChatColors { ChatColors.current }
private var deleted: Color { Chrome.content.isDark ? Color(hex: 0xeca19a) : Color(hex: 0xab2f3a) }

private func files(_ count: Int) -> String { count == 1 ? "1 file" : "\(count) files" }

/// One column: the new line's number (a removed line's old one, fainter), the sign, the code. Long lines wrap under
/// their own start, as the app's do in a narrow pane.
private struct Code700: View {
    let rows: [Repo.Row]
    var limit = 60
    var body: some View {
        VStack(spacing: 0) {
            ForEach(Array(rows.prefix(limit).enumerated()), id: \.offset) { _, row in
                switch row {
                case .gap(let count): Fold(text: count == 1 ? "1 unmodified line" : "\(count) unmodified lines")
                case .line(let line): view(line)
                }
            }
            if rows.count > limit { Fold(text: "\(rows.count - limit) more lines") }
        }
        // Wrapped rows keep their height when the code runs past the pane.
        .fixedSize(horizontal: false, vertical: true)
    }
    private func view(_ line: Repo.Line) -> some View {
        let added = line.old == nil, removed = line.new == nil
        let wash: Color = added ? theme.green.opacity(0.10) : removed ? theme.red.opacity(0.10) : .clear
        let indent = CGFloat(min(line.indent, 24)) * CodeMetrics.digitWidth * (CodeMetrics.size - 1) / CodeMetrics.size
        return HStack(alignment: .firstTextBaseline, spacing: 0) {
            Text(verbatim: String(line.new ?? line.old ?? 0)).font(CodeMetrics.font(-2.5)).foregroundStyle(theme.muted.opacity(removed ? 0.5 : 1))
                .lineLimit(1).fixedSize().frame(width: 42, alignment: .trailing)
            Text(added ? "+" : removed ? "−" : "").foregroundStyle(added ? theme.green : theme.red).frame(width: 24)
            Text(text(line, mark: (removed ? theme.red : theme.green).opacity(0.32))).lineSpacing(4)
                .fixedSize(horizontal: false, vertical: true).padding(.leading, indent)
            Spacer(minLength: 10)
        }
        .font(CodeMetrics.font(-1)).padding(.vertical, 2).frame(minHeight: 22).fixedSize(horizontal: false, vertical: true)
        .background { Rectangle().fill(wash) }
    }
    private func text(_ line: Repo.Line, mark: Color) -> AttributedString {
        let scheme = TerminalScheme.current
        return line.spans.reduce(into: AttributedString()) { result, span in
            var run = AttributedString(span.text)
            run.swiftUI.foregroundColor = span.color.map { scheme.palette[$0] } ?? scheme.foreground
            if span.hot { run.swiftUI.backgroundColor = mark }
            result += run
        }
    }
}

private struct Ruler: View {
    var body: some View { theme.border.frame(height: 1) }
}

private struct Branch: View {
    var counts = false
    /// The repository and its branch where they are not this checkout's.
    var place: (name: String, branch: String)?
    var body: some View {
        HStack(spacing: 6) {
            Text(place?.name ?? Repo.name).foregroundStyle(p.secondary)
            Image(systemName: "arrow.triangle.branch").font(t.symbol(.caption)).foregroundStyle(p.faint)
            Text(place?.branch ?? Repo.branch).foregroundStyle(p.muted)
            if counts, place == nil {
                if Repo.ahead > 0 { Text("↑\(Repo.ahead)").foregroundStyle(p.green).padding(.leading, 6) }
                if Repo.behind > 0 { Text("↓\(Repo.behind)").foregroundStyle(p.muted) }
            }
        }
        .font(t.font(.label)).lineLimit(1).fixedSize()
    }
}

private struct RoundButton: View {
    let symbol: String
    var body: some View {
        Image(systemName: symbol).font(.system(size: 12, weight: .medium)).foregroundStyle(p.secondary).frame(width: 28, height: 28)
            .background(glass.fill, in: Circle()).overlay(Circle().strokeBorder(glass.edge, lineWidth: 1))
    }
}

private struct Fold: View {
    let text: String
    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: "chevron.down").font(.system(size: 8, weight: .semibold))
            Text(text)
        }
        .font(t.font(.body)).foregroundStyle(theme.muted)
        .padding(.leading, 46).frame(maxWidth: .infinity, minHeight: 24, alignment: .leading)
        .background(theme.ink.opacity(0.03))
    }
}

/// A path that gives up whole folders from its start until it fits, never the file's name: "…/Chat/ChatCoordinator.swift".
private struct ShortPath: View {
    let folder: String
    let name: String
    var body: some View {
        let parts = folder.split(separator: "/").map(String.init)
        ViewThatFits(in: .horizontal) {
            ForEach(0..<max(1, parts.count), id: \.self) { dropped in
                text((dropped > 0 ? "…/" : "") + parts.dropFirst(dropped).joined(separator: "/")).fixedSize()
            }
            text(parts.isEmpty ? "" : "…").truncationMode(.middle)
        }
        .lineLimit(1)
    }
    private func text(_ folder: String) -> Text {
        Text(folder.isEmpty ? "" : folder + "/").foregroundStyle(p.muted) + Text(name).foregroundStyle(p.ink)
    }
}

/// How much a file changed: its length by a square root, full from 200 lines on, so a length means the same in every
/// commit. Green added, red removed; a list's bars end on one line. Its row shows the numbers while the pointer is over it.
private struct SizeBar: View {
    static let width: CGFloat = 36
    let file: Repo.File
    var body: some View {
        let lines = CGFloat(max(1, file.added + file.removed))
        let length = max(3, Self.width * min(1, (lines / 200).squareRoot()))
        HStack(spacing: 0) {
            Rectangle().fill(p.green).frame(width: length * CGFloat(file.added) / lines)
            Rectangle().fill(deleted).frame(width: length * CGFloat(file.removed) / lines)
        }
        .frame(height: 6).clipShape(RoundedRectangle(cornerRadius: 1.5))
        .frame(width: Self.width, alignment: .trailing)
    }
}

/// A commit's files as the app first lists them (`GitFilePreview`): the largest of a large commit, the folder after the name;
/// a small one's by folder.
private struct CommitFileList: View {
    let commit: Repo.Commit
    var picked: String?
    var columns = 1
    var body: some View {
        if GitFilePreview.applies(commit.files.count) {
            let order = GitFilePreview.order(commit.files.map { GitChange(path: $0.path, kind: .modified, area: .staged, additions: $0.added, deletions: $0.removed) })
            let count = GitFilePreview.shown(columns > 1 ? GitFilePreview.wide : GitFilePreview.narrow, reaching: order.firstIndex { $0.path == picked })
            let files = order.prefix(count).compactMap { change in commit.files.first { $0.path == change.path } }, half = (files.count + columns - 1) / columns
            VStack(spacing: 0) {
                FilesTotal(commit: commit, hidden: commit.files.count - count)
                HStack(alignment: .top, spacing: 28) {
                    ForEach(0..<columns, id: \.self) { place in
                        VStack(spacing: 0) { ForEach(files[(place * half)..<min(files.count, (place + 1) * half)], id: \.path) { row($0) } }
                            .frame(maxWidth: .infinity, alignment: .top)
                    }
                }
            }
        } else { FileTree(commit: commit, picked: picked) }
    }

    private func row(_ file: Repo.File) -> some View {
        HStack(spacing: 8) {
            Text(file.name).foregroundStyle(p.ink).lineLimit(1)
            if file.letter != "M" { Badge(letter: file.letter, side: 14, plain: true) }
            Text(file.folder).font(t.font(.body)).foregroundStyle(p.muted).lineLimit(1).truncationMode(.head).layoutPriority(-1)
            Spacer(minLength: 8)
            SizeBar(file: file)
        }
        .font(t.font(.content)).frame(height: 28)
        .background { if picked == file.path { RoundedRectangle(cornerRadius: 6).fill(p.accent.opacity(0.22)).padding(.horizontal, -7) } }
    }
}

/// Files under their folders as the app lists them: a folder's only file carries its path, more stand under a quiet label.
private struct FileTree: View {
    let commit: Repo.Commit
    var height: CGFloat = 28
    /// The most files listed; the row over them lists the rest, and says the commit's size.
    var limit = Int.max
    /// One column's folders; the whole list, with its total, unless given.
    var folders: [Repo.Folder]?
    /// The file whose code shows beside the list.
    var picked: String?
    private var listed: [(folder: Repo.Folder, files: [Repo.File])] {
        var left = limit
        return (folders ?? commit.folders).compactMap { folder in
            let files = Array(folder.files.prefix(left))
            left -= files.count
            return files.isEmpty ? nil : (folder, files)
        }
    }

    var body: some View {
        VStack(spacing: 0) {
            if folders == nil { FilesTotal(commit: commit, hidden: max(0, commit.files.count - limit)) }
            ForEach(listed, id: \.folder.path) { folder, files in
                if folders != nil, folder.path != folders?.first?.path { Color.clear.frame(height: 10) }
                if folders != nil || folder.files.count > 1 {
                    // In the files' columns: the icon, then its name over theirs.
                    HStack(spacing: 8) {
                        Image(systemName: "folder").font(.system(size: 12)).frame(width: 16)
                        Text(folder.path.isEmpty ? Repo.name : folder.path).font(t.font(.body)).lineLimit(1).truncationMode(.head)
                    }
                    .foregroundStyle(p.muted).frame(maxWidth: .infinity, minHeight: height, maxHeight: height, alignment: .leading)
                }
                ForEach(files, id: \.path) { file in
                    HStack(spacing: 8) {
                        // No folder's icon to stand under: on the list's edge.
                        if folders != nil || commit.folders.contains(where: { $0.files.count > 1 }) {
                            Color.clear.frame(width: 16, height: 1)
                        }
                        ShortPath(folder: folders == nil && folder.files.count == 1 ? file.folder : "", name: file.name)
                        // Most are modified, which the bar says already.
                        if file.letter != "M" { Badge(letter: file.letter, side: 14, plain: true) }
                        Spacer(minLength: 8)
                        SizeBar(file: file)
                    }
                    .font(t.font(.content)).frame(height: height)
                    .background { if picked == file.path { RoundedRectangle(cornerRadius: 6).fill(p.accent.opacity(0.22)).padding(.horizontal, -7) } }
                }
            }
        }
    }
}

/// The list's total over a rule: the files it leaves out, and the commit's size.
private struct FilesTotal: View {
    let commit: Repo.Commit
    var hidden = 0
    var body: some View {
        HStack(spacing: 6) {
            Text(hidden > 0 ? "Show all \(files(commit.files.count))" : files(commit.files.count))
                .fontWeight(hidden > 0 ? .medium : .regular).foregroundStyle(hidden > 0 ? p.secondary : p.muted)
            if hidden > 0 { Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold)).foregroundStyle(p.muted) }
            Spacer(minLength: 8)
            Counts(added: commit.added, removed: commit.removed)
        }
        .font(t.font(.body)).frame(height: 30).overlay(alignment: .bottom) { Ruler() }.padding(.bottom, 8)
    }
}

/// A commit's message, cut after `lines` with More under it; `width` is the text's.
private struct Message: View {
    let text: String
    let width: CGFloat
    let lines: Int
    var body: some View {
        // San Francisco's letters average a little less than its "0".
        let perLine = max(1, Int(width / (ChatType.characterWidth * 0.86)))
        let needed = text.components(separatedBy: "\n").reduce(0) { $0 + max(1, ($1.count + perLine - 1) / perLine) }
        VStack(alignment: .leading, spacing: 6) {
            Text(text).font(ChatType.body).lineSpacing(4).lineLimit(lines).foregroundStyle(p.secondary)
                .fixedSize(horizontal: false, vertical: true)
            if needed > lines { Text("More").font(t.font(.body, weight: .medium)).foregroundStyle(p.ink) }
        }
        .frame(width: width, alignment: .leading)
    }
}

// MARK: O, Scroll

private struct ScrollScreen: View {
    /// The commit unfolded, by its place in the history.
    let open: Int
    var width = GitDirections.size.width
    private let gutter: CGFloat = 46
    /// The line, this far before the titles.
    private let lead: CGFloat = 22

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 10) { Branch(counts: true); Spacer(); RoundButton(symbol: "magnifyingglass"); RoundButton(symbol: "line.3.horizontal.decrease") }
                .padding(.horizontal, 16).frame(height: 46)
            VStack(spacing: 0) {
                ForEach(Array(Repo.history.enumerated()), id: \.offset) { index, commit in
                    if commit.id == Repo.base { MainHeading(line: gutter - lead, text: gutter) }
                    stop(commit, big: index == open)
                }
            }
            .frame(maxHeight: .infinity, alignment: .top).clipped()
        }
    }

    /// A commit: on the left the line and how large the commit is, on the right its words, then the message and files it
    /// unfolds to.
    private func stop(_ commit: Repo.Commit, big: Bool) -> some View {
        HStack(alignment: .top, spacing: 0) {
            Color.clear.frame(width: gutter, height: 1)
            VStack(alignment: .leading, spacing: 0) {
                HStack(alignment: .firstTextBaseline, spacing: 9) {
                    Text(commit.title).font(.system(size: 14.5, weight: big ? .semibold : .regular)).foregroundStyle(p.ink)
                        .lineLimit(big ? 3 : 1).fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 8)
                    if Repo.branches[commit.id] != nil {
                        Image(systemName: "arrow.triangle.branch").font(t.symbol(.caption)).foregroundStyle(p.muted)
                    }
                    if width >= 460, !commit.open {
                        Text("SE").foregroundStyle(p.muted).modifier(EndGlass(on: big)).frame(width: 24, alignment: .leading).padding(.trailing, 15)
                    }
                    Text(commit.ago).foregroundStyle(p.muted).modifier(EndGlass(on: big && !commit.open)).frame(width: 30, alignment: .trailing)
                }
                .font(t.font(.body)).padding(.trailing, 16).padding(.vertical, big ? 11 : 0).frame(minHeight: 42)
                .fixedSize(horizontal: false, vertical: true)
                if big { VStack(alignment: .leading, spacing: 0) { unfolded(commit) }.padding(.bottom, 12) }
            }
        }
        .background(alignment: .topLeading) {
            let mark = SizeDot(commit: commit), x = gutter - lead, y: CGFloat = 21
            GeometryReader { _ in
                BrokenLine(commit: commit, x: x, y: y, mark: mark.height)
                mark.position(x: x, y: y)
            }
        }
    }

    @ViewBuilder private func unfolded(_ commit: Repo.Commit) -> some View {
        if !commit.open {
            HStack(spacing: 8) {
                HStack(spacing: 5) { Text(commit.id); Image(systemName: "doc.on.doc").font(t.symbol(.caption)) }.modifier(EndGlass()).padding(.horizontal, 9)
                if width < 460 { Text("Sam Example").modifier(EndGlass()).padding(.horizontal, 9) }
            }
            .font(t.font(.body)).padding(.top, 4).padding(.bottom, 14)
        }
        if !commit.message.isEmpty { Message(text: commit.message, width: width - gutter - 24, lines: 7).padding(.bottom, 14) }
        // A few files, so that the history around the commit stays in sight.
        CommitFileList(commit: commit).padding(.trailing, 16)
    }
}

/// O3: a file's code over the history, which stays where it was; ↑ ↓ go to the next file, esc closes.
private struct CodePanel: View {
    let commit: Repo.Commit
    var body: some View {
        let files = commit.files.filter { $0.path.hasSuffix(".swift") }, file = files.max { $0.added + $0.removed < $1.added + $1.removed } ?? commit.files[0]
        ZStack {
            Color.black.opacity(0.35).padding(.bottom, -80)
            VStack(spacing: 0) {
                HStack(spacing: 10) {
                    ShortPath(folder: file.folder, name: file.name)
                    Counts(added: file.added, removed: file.removed)
                    Spacer(minLength: 8)
                    Text("\((commit.files.firstIndex(of: file) ?? 0) + 1) of \(commit.files.count)").foregroundStyle(p.muted).fixedSize()
                    HStack(spacing: 14) { Image(systemName: "chevron.up"); Image(systemName: "chevron.down") }.font(t.symbol(.caption)).foregroundStyle(p.muted)
                    HStack(spacing: 1) {
                        ForEach(["plus.forwardslash.minus", "doc.plaintext"], id: \.self) { symbol in
                            Image(systemName: symbol).font(t.symbol(.caption)).foregroundStyle(symbol == "doc.plaintext" ? p.muted : p.ink)
                                .frame(width: 28, height: 20).background { if symbol != "doc.plaintext" { Capsule().fill(p.ink.opacity(0.12)) } }
                        }
                    }
                    .padding(1).background(glass.fill, in: Capsule())
                    Image(systemName: "xmark").font(.system(size: 11, weight: .medium)).foregroundStyle(p.muted)
                }
                .font(t.font(.body)).padding(.horizontal, 14).frame(height: 40).background(p.ink.opacity(0.04))
                Ruler()
                Color.clear.overlay(alignment: .top) { Code700(rows: Repo.diff(commit, file), limit: 60).fixedSize(horizontal: false, vertical: true) }.clipped()
            }
            .background(ChatColors.current.terminal)
            .clipShape(RoundedRectangle(cornerRadius: 12))
            .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(theme.border, lineWidth: 1))
            .shadow(color: .black.opacity(0.45), radius: 24, y: 10)
            .padding(.horizontal, 22).padding(.top, 54).padding(.bottom, 22)
        }
    }
}

/// A button at the open commit's row's end: glass around words that stay where the row has them.
private struct EndGlass: ViewModifier {
    var on = true
    func body(content: Content) -> some View {
        if on {
            content.foregroundStyle(p.secondary).padding(.horizontal, 9).padding(.vertical, 4)
                .background(glass.fill, in: Capsule()).overlay(Capsule().strokeBorder(glass.edge, lineWidth: 1))
                .padding(.horizontal, -9).padding(.vertical, -4)
        } else { content }
    }
}

/// Where the branch left main: main's name over its commits, the line going on in its colour. `line` and `text` are how
/// far in the line's centre and the titles are.
private struct MainHeading: View {
    let line: CGFloat
    let text: CGFloat
    var name = Repo.trunk
    var body: some View {
        Text(name).font(t.font(.caption)).foregroundStyle(p.muted).padding(.leading, text).padding(.bottom, 5)
            .frame(maxWidth: .infinity, minHeight: 36, maxHeight: 36, alignment: .bottomLeading)
            .background(alignment: .leading) { Rectangle().fill(p.graphMerged.opacity(0.7)).frame(width: 2).padding(.leading, line - 1) }
    }
}

/// A commit's place on the line and its size in one mark; the line around it keeps the branch's colour.
private struct SizeDot: View {
    let commit: Repo.Commit
    /// 0…1 by the square root of its lines, as the bars: 1 from 10,000 on.
    private var size: CGFloat { min(1, (CGFloat(commit.added + commit.removed) / 10_000).squareRoot()) }
    private var removedShare: CGFloat { CGFloat(commit.removed) / CGFloat(max(1, commit.added + commit.removed)) }
    var height: CGFloat { 6.25 + 5.75 * size }

    var body: some View {
        // What is not committed is hollow, in the same two colours.
        if commit.open { pie.mask { Circle().strokeBorder(lineWidth: 2.5) }.frame(width: height + 4, height: height + 4) }
        else { pie.frame(width: height, height: height) }
    }

    /// Removed from the top clockwise, the rest added.
    private var pie: some View {
        Canvas { context, size in
            let circle = CGRect(origin: .zero, size: size), middle = CGPoint(x: size.width / 2, y: size.height / 2)
            context.fill(Path(ellipseIn: circle), with: .color(p.green))
            guard removedShare > 0.02 else { return }
            var slice = Path()
            slice.move(to: middle)
            slice.addArc(center: middle, radius: size.width / 2, startAngle: .degrees(-90), endAngle: .degrees(-90 + 360 * removedShare), clockwise: false)
            slice.closeSubpath()
            context.fill(slice, with: .color(deleted))
        }
    }
}

/// The line behind a row, broken around its mark.
private struct BrokenLine: View {
    let commit: Repo.Commit
    let x: CGFloat
    /// The mark's centre and height.
    let y: CGFloat
    let mark: CGFloat
    var body: some View {
        Canvas { context, size in
            let color = GraphicsContext.Shading.color((commit.main ? p.graphMerged : p.graphCurrent).opacity(0.7)), gap = mark / 2 + 2.5
            context.fill(Path(CGRect(x: x - 1, y: 0, width: 2, height: max(0, y - gap))), with: color)
            context.fill(Path(CGRect(x: x - 1, y: y + gap, width: 2, height: max(0, size.height - y - gap))), with: color)
        }
    }
}

// MARK: W, Scroll with a whole window

struct WideScreen: View {
    let open: Int
    /// A file is clicked.
    let code: Bool
    var history = Repo.history
    /// The repository and its branch where they are not this checkout's, and the commit main starts at then.
    var place: (name: String, branch: String)?
    var base = Repo.base
    private let line: CGFloat = 24, gutter: CGFloat = 46, trailing: CGFloat = 16, side: CGFloat = 360

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 10) { Branch(counts: true, place: place); Spacer(); RoundButton(symbol: "magnifyingglass"); RoundButton(symbol: "line.3.horizontal.decrease") }
                .padding(.horizontal, 16).frame(height: 46)
            // Over a clear area: a history longer than the window does not stretch it.
            Color.clear.overlay(alignment: .top) {
                VStack(spacing: 0) {
                    ForEach(Array(history.enumerated()), id: \.offset) { index, commit in
                        if commit.id == base { MainHeading(line: line, text: gutter, name: place == nil ? Repo.trunk : "main") }
                        stop(commit, big: index == open, author: index % 3 == 1 ? "Robin Sample" : "Sam Example")
                    }
                }
                .fixedSize(horizontal: false, vertical: true)
            }
            .clipped()
        }
    }

    private func stop(_ commit: Repo.Commit, big: Bool, author: String) -> some View {
        let y: CGFloat = 20, mark = SizeDot(commit: commit)
        return VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .firstTextBaseline, spacing: 9) {
                Text(commit.title).font(.system(size: 14.5, weight: big ? .semibold : .regular)).foregroundStyle(p.ink).lineLimit(1)
                Spacer(minLength: 8)
                if big, !commit.open {
                    HStack(spacing: 5) { Text(commit.id); Image(systemName: "doc.on.doc").font(t.symbol(.caption)) }.modifier(EndGlass()).padding(.trailing, 18)
                }
                if !big, Repo.branches[commit.id] != nil {
                    Image(systemName: "arrow.triangle.branch").font(t.symbol(.caption)).foregroundStyle(p.muted)
                }
                if !commit.open { Text(author).foregroundStyle(p.muted).lineLimit(1).modifier(EndGlass(on: big)).frame(width: 80, alignment: .leading) }
                // Every row leaves the signature's room, so that the author stays where it is as a commit opens.
                if !commit.open {
                    Text(" ").frame(width: 14).overlay { if big { Image(systemName: "checkmark.seal.fill").font(t.symbol(.caption)).foregroundStyle(p.green) } }
                        .modifier(EndGlass(on: big)).padding(.leading, 15)
                }
                Text(commit.ago).foregroundStyle(p.muted).modifier(EndGlass(on: big && !commit.open)).frame(width: 36, alignment: .trailing)
            }
            .font(t.font(.body)).frame(height: 40)
            if big {
                unfolded(commit).padding(.bottom, 18)
            }
        }
        .padding(.leading, gutter).padding(.trailing, trailing)
        .background(alignment: .topLeading) {
            GeometryReader { _ in
                BrokenLine(commit: commit, x: line, y: y, mark: mark.height)
                mark.position(x: line, y: y)
            }
        }
    }

    @ViewBuilder private func unfolded(_ commit: Repo.Commit) -> some View {
        let file = commit.files.filter { $0.path.hasSuffix(".swift") && $0.removed > 2 }.max { $0.added + $0.removed < $1.added + $1.removed } ?? commit.files[0]
        VStack(alignment: .leading, spacing: 12) {
            if !commit.message.isEmpty { Message(text: commit.message, width: 860, lines: 4) }
            if code {
                HStack(alignment: .top, spacing: 28) {
                    CommitFileList(commit: commit, picked: file.path).frame(width: side)
                    panel(commit, file)
                }
            } else {
                let filled = GitFilePreview.applies(commit.files.count) ? [] : columns(commit)
                if filled.isEmpty {
                    CommitFileList(commit: commit, columns: 2).frame(maxWidth: 1_040, alignment: .leading)
                // Too few for two columns: a list as wide as one.
                } else if filled.count < 2 { FileTree(commit: commit).frame(width: side) } else {
                    VStack(spacing: 0) {
                        FilesTotal(commit: commit)
                        HStack(alignment: .top, spacing: 28) {
                            ForEach(Array(filled.enumerated()), id: \.offset) { _, folders in
                                FileTree(commit: commit, folders: folders).frame(maxWidth: .infinity, alignment: .top)
                            }
                        }
                    }
                    .frame(width: (side + 28) * CGFloat(filled.count) - 28)
                }
            }
        }
    }

    /// The commit's folders in up to three columns, in their order, each about as long as the others.
    private func columns(_ commit: Repo.Commit) -> [[Repo.Folder]] {
        let rows = { (folder: Repo.Folder) in folder.files.count + 1 }
        let total = commit.folders.reduce(0) { $0 + rows($1) }
        let count = min(3, max(1, (total + 5) / 6))
        var columns = [[Repo.Folder]](repeating: [], count: count), before = 0
        for folder in commit.folders {
            columns[min(count - 1, (before + rows(folder) / 2) * count / max(1, total))].append(folder)
            before += rows(folder)
        }
        return columns.filter { !$0.isEmpty }
    }

    private func panel(_ commit: Repo.Commit, _ file: Repo.File) -> some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                ShortPath(folder: file.folder, name: file.name)
                Counts(added: file.added, removed: file.removed)
                Spacer(minLength: 8)
                Image(systemName: "xmark").font(.system(size: 11, weight: .medium)).foregroundStyle(p.muted)
            }
            .font(t.font(.body)).padding(.horizontal, 12).frame(height: 32).background(p.ink.opacity(0.04))
            Ruler()
            Code700(rows: Repo.diff(commit, file), limit: 40)
        }
        .clipShape(RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(theme.border, lineWidth: 1))
    }
}

// MARK: G, the graph

/// A fictional history with merges, in the app's own lanes (`GitGraph`) and lines (`GitRail`).
private struct GraphScreen: View {
    private struct Entry {
        let id: String
        let title: String
        let parents: [String]
        let age: String
        let size: (Int, Int)
    }
    private let entries = [
        Entry(id: "a1", title: "Keep the retry queue bounded", parents: ["a2"], age: "3h", size: (420, 30)),
        Entry(id: "a2", title: "Describe the limits", parents: ["a3"], age: "5h", size: (60, 4)),
        Entry(id: "a3", title: "Merge pull request #12 from sample/webhooks", parents: ["a4", "b1"], age: "1d", size: (0, 0)),
        Entry(id: "b1", title: "Answer a duplicate with 200", parents: ["b2"], age: "1d", size: (30, 4)),
        Entry(id: "c0", title: "Merge branch 'usage-card'", parents: ["a5", "c1"], age: "2d", size: (0, 0)),
        Entry(id: "b2", title: "Key retries on the event's id", parents: ["a5"], age: "2d", size: (200, 90)),
        Entry(id: "c1", title: "Show plan limits on the usage card", parents: ["c2"], age: "2d", size: (900, 310)),
        Entry(id: "c2", title: "Read the plan once", parents: ["a6"], age: "3d", size: (40, 2)),
        Entry(id: "a5", title: "Bump the client to 14.2", parents: ["a6"], age: "3d", size: (12, 12)),
        Entry(id: "a6", title: "Reorganize routes by domain", parents: ["a7"], age: "4d", size: (2_400, 7_000)),
        Entry(id: "a7", title: "Use one package manager in CI", parents: ["a8"], age: "5d", size: (80, 200)),
        Entry(id: "a8", title: "Start", parents: ["a9"], age: "6d", size: (1_500, 0)),
    ]

    var body: some View {
        // The first merge's own line goes on to the second.
        let commits = entries.map { GitCommit(hash: $0.id, parents: $0.parents.map { $0 == "a4" ? "c0" : $0 }, subject: $0.title, body: "", author: "Sam Example",
                                              email: "sam@example.com", date: Date(), refs: []) }
        let graph = GitGraph.layout(commits, head: "a1", maxLanes: 5), step: CGFloat = 14, text = 46 + step * CGFloat(graph.lanes - 1)
        VStack(spacing: 0) {
            HStack(spacing: 10) { Branch(); Spacer(); RoundButton(symbol: "magnifyingglass"); RoundButton(symbol: "line.3.horizontal.decrease") }
                .padding(.horizontal, 16).frame(height: 46)
            ForEach(Array(zip(entries, graph.rows).enumerated()), id: \.offset) { _, item in
                let (entry, row) = item, rail = GitRail(row: row, lanes: graph.lanes, x: 24, step: step, trunk: false)
                let sized = SizeDot(commit: Repo.Commit(id: entry.id, title: entry.title, message: "", date: Date(),
                                                        files: [Repo.File(path: "x", letter: "M", added: entry.size.0, removed: entry.size.1)]))
                let side = rail.other ? 8 : sized.height
                HStack {
                    Text(entry.title).font(.system(size: 14.5)).foregroundStyle(p.ink).lineLimit(1)
                    Spacer(minLength: 8)
                    Text(entry.age).font(t.font(.body)).foregroundStyle(p.muted)
                }
                .padding(.leading, text).padding(.trailing, 16).frame(height: 42)
                .background(alignment: .topLeading) {
                    ZStack(alignment: .topLeading) {
                        rail.part(.commit(y: 21, side: side))
                        Group { if rail.other { Circle().fill(rail.color).frame(width: side, height: side) } else { sized } }
                            .offset(x: rail.dot - side / 2, y: 21 - side / 2)
                    }
                }
            }
            Spacer(minLength: 0)
        }
    }
}
