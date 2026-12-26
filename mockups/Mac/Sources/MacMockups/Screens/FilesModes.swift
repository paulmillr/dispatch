import AppKit
import SwiftUI

// Files mode's two tabs, Files and Commits, as the Mac app draws them, the sidebar hidden (FilesView, FilesHeader,
// FilesOutline, FilePreviewPane, FileTextPreview, FileTransferRows, GitDiffView, GitCommitsView, GitUncommittedView):
// the files header over a list | detail split, the detail 560 points wide once the view is 1,000 wide
// (FilesView.layout). Fictional repository: `app` (in ~/src) on `dark-mode`, up to date with origin/dark-mode; its
// working tree has Sources/Theme/Palette.swift staged, Sources/Views/Sidebar.swift and README.md modified, and
// Sources/Theme/Contrast.swift untracked.

enum FilesModes {
    static let screens: [Screen] = [
        Screen("J1-files", group: "files", "Files: the tree with columns, a file's preview, a transfer") {
            // FilesTab.tabName: a file's parent folder and its name.
            window(tab: "Theme/Palette.swift", segment: .files) { FilesTab() }
        },
        Screen("J1g-files-glass", group: "files", "Files on Liquid Glass: today's bars, and the proposal at rest and scrolled") {
            FilesGlassBoard()
        },
        Screen("J3-commits", group: "files", "Commits: the graph, a commit's summary, files and diff") {
            // FilesTab.tabName: the open commit's subject.
            window(tab: CommitsTab.commits[0].subject, segment: .commits) { CommitsTab() }
        },
        Screen("J3b-commits-uncommitted", group: "files", "Commits: the uncommitted changes selected, their files by area and a diff") {
            // FilesTab.tabName: no commit open, "Commits" and the branch.
            window(tab: "Commits dark-mode", segment: .commits) { CommitsTab(uncommitted: true) }
        },
    ]

    @MainActor static func window<Content: View>(tab: String, segment: FilesSegment,
                                                 width: CGFloat = 1180, height: CGFloat = 780, floating: Bool = false,
                                                 @ViewBuilder content: () -> Content) -> some View {
        DispatchWindow(width: width, height: height, sidebar: nil) {
            Pane(strip: StripModel(tabs: [
                TabItem(title: tab, shortcut: 1, selected: true),
                TabItem(title: "Theme contrast", activity: .finished, shortcut: 2),
            ], mode: .files, titleRow: true, modeSymbol: segment.symbol)) {
                Group {
                    if floating {
                        // Proposal (J1g): no bar. The content runs to the top, under the header and the column
                        // headers it pins there, behind one soft scroll edge, as macOS 26's toolbars over content.
                        // The content draws the edge under the rows it pins (FilesTab.floatingBody).
                        ZStack(alignment: .top) {
                            content().frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                            FilesHeader(segment: segment, floating: true)
                        }
                    } else {
                        VStack(spacing: 0) {
                            FilesHeader(segment: segment)
                            content().frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                        }
                    }
                }
                .background(ChatColors.current.terminal)
            }
        }
    }
}

enum FilesSegment { case files, commits }

// MARK: Shared

@MainActor private var p: SidebarPalette { Chrome.palette }
@MainActor private var t: AppTypography { Mock.typography }
@MainActor private var theme: ChatColors { ChatColors.current }
/// Selected rows everywhere: the ink at 8% (FilesOutlineStyle.wash, GitChangeRow, GitCommitRow).
@MainActor private var selection: Color { p.ink.opacity(0.08) }

/// The code font as the preview and diffs draw it (ChatTypography.codeFont): Source Code Pro at Settings › Font size
/// (`Preferences.fontSize`, 14), unscaled.
@MainActor enum CodeMetrics {
    static var size: CGFloat { Mock.contentSize }
    static func font(_ offset: CGFloat = 0) -> Font { AppFont.code(size: size + offset) }
    /// FilePreviewMetrics.metrics: TextKit's line for the code font, rounded up.
    static var lineHeight: CGFloat { ceil(AppFont.lineHeight(size: size)) }
    /// FilePreviewMetrics.metrics: one line's row, max(line + 4, size × 1.6).
    static var rowHeight: CGFloat { max(lineHeight + 4, (size * 1.6).rounded()) }
    /// FilePreviewMetrics.metrics: a "0"'s advance.
    static var digitWidth: CGFloat {
        _ = AppFont.lineHeight(size: size)  // registers the bundled fonts
        let font = NSFont(name: "SourceCodePro-Regular", size: size) ?? .monospacedSystemFont(ofSize: size, weight: .regular)
        return ("0" as NSString).size(withAttributes: [.font: font]).width
    }
}

/// A glass capsule (`liquidGlass(in: Capsule())`, `glassEffect(.regular, in: Capsule())`) as the kit draws glass
/// offscreen: GlassTone's track and rim, the strip's soft shadow (Kit/Strip.swift).
struct GlassCapsule: View {
    var fill: Color = GlassTone.track
    var body: some View {
        Capsule().fill(fill)
            .overlay(Capsule().strokeBorder(GlassTone.trackEdge, lineWidth: 0.5))
            .shadow(color: GlassTone.shadow, radius: 2, y: 1)
    }
}

/// The files header (FilesHeader): the tab's name (FilesPill), where you are (crumbs and the follow link on Files; the
/// repository line on Commits), the search and the pane's toggle on one glass pill. The files tabs are the strip's mode button's (its glyph names the one shown, its menu switches).
struct FilesHeader: View {
    let segment: FilesSegment
    /// One column with a commit open in the log's place (FilesSession.drilled): "‹ Commits", back to the log, then the
    /// commit's subject; ↑ ↓ step through the log.
    var commit: String?
    /// Proposal (J1g): no fill of its own; it floats over the content's scroll edge.
    var floating = false
    /// FilesHeader.height: expanded(34).
    static var height: CGFloat { t.expanded(34) }
    var body: some View {
        HStack(spacing: 12) {
            FilesPill(segment: segment, back: commit != nil)
            if segment == .files {
                HStack(spacing: 6) {
                    Crumbs()
                    // followToggle: lit while the view follows the shell's cd (FilesSession.followsShell, the default).
                    HeaderButton(symbol: "link", on: true)
                }
            } else if let commit {
                Text(commit).font(t.font(.label, weight: .semibold)).foregroundStyle(p.ink).lineLimit(1)
            } else {
                RepositoryLine()
            }
            Spacer(minLength: 0)
            if commit != nil {
                // stepButton: the previous and next commit.
                HStack(spacing: Mock.glass ? 2 : 12) {
                    HeaderButton(symbol: "chevron.up")
                    HeaderButton(symbol: "chevron.down")
                }
                .modifier(GlassControlGroup())
            }
            // searchSlot and paneToggle (lit while the pane shows), `glassControlGroup()`: spacing 2 on glass, 12 flat.
            HStack(spacing: Mock.glass ? 2 : 12) {
                HeaderButton(symbol: "magnifyingglass")
                HeaderButton(symbol: "rectangle.righthalf.inset.filled", on: true)
            }
            .modifier(GlassControlGroup())
        }
        .padding(.horizontal, 12)
        .frame(height: Self.height)
        .font(t.font(.label)).foregroundStyle(p.muted)
        .background(floating ? Color.clear : Chrome.window)
        .overlay(alignment: .bottom) { if !Mock.glass && !floating { p.separator.frame(height: 1) } }
    }
}

/// GlassControlGroup: the buttons on one glass capsule, 3 × 2 inside it; flat chrome leaves them bare.
struct GlassControlGroup: ViewModifier {
    func body(content: Content) -> some View {
        if Mock.glass {
            content.padding(.horizontal, 3).padding(.vertical, 2).background(GlassCapsule())
        } else {
            content
        }
    }
}

/// FilesHeaderButtonStyle: muted, the ink and a 6% wash while on; a capsule on glass, a 4-point square flat. The symbol
/// at the body size in an expanded(22) square (searchButton, paneToggle, followToggle).
struct HeaderButton: View {
    let symbol: String
    var on = false
    var body: some View {
        let fill = on ? p.ink.opacity(0.06) : Color.clear
        Image(systemName: symbol).font(t.symbol(.body))
            .frame(minWidth: t.expanded(22), minHeight: t.expanded(22))
            .foregroundStyle(on ? p.ink : p.muted)
            .background {
                if Mock.glass { Capsule().fill(fill) } else { RoundedRectangle(cornerRadius: 4).fill(fill) }
            }
    }
}

/// crumbRow: FilesPath.crumbs from home ("~ / src / app"), the shown folder in `secondary`, the others `sidebarDetail`,
/// the "/" between them `faint`.
struct Crumbs: View {
    let crumbs = ["~", "src", "app"]
    var body: some View {
        HStack(spacing: 6) {
            ForEach(Array(crumbs.enumerated()), id: \.offset) { index, crumb in
                if index > 0 { Text("/").foregroundStyle(p.faint) }
                Text(crumb).foregroundStyle(index == crumbs.count - 1 ? p.secondary : p.sidebarDetail)
            }
        }
        .font(t.font(.label)).lineLimit(1).fixedSize()
    }
}

/// repositoryLine: the repository's name in `secondary`, the branch glyph `faint`, the branch; no ↑/↓ while it is up to
/// date with its upstream (the kit's `git status`).
struct RepositoryLine: View {
    var name = true
    var body: some View {
        HStack(spacing: 6) {
            if name { Text("app").foregroundStyle(p.secondary) }
            Image(systemName: "arrow.triangle.branch").font(t.symbol(.caption)).foregroundStyle(p.faint)
            Text("dark-mode")
        }
        .font(t.font(.label)).lineLimit(1)
    }
}

/// FilesSplit at FilesView.layout's widths: the detail 560 once the view is 1,000 wide (else half, within the list's
/// 320 and the preview's 240), its 1-point `Chrome.border` inside that width; none under 900.
struct FilesSplit<List: View, Detail: View>: View {
    @ViewBuilder let list: List
    @ViewBuilder let detail: Detail
    var body: some View {
        GeometryReader { geometry in
            let width = geometry.size.width
            // FilesView.layout: under columnsWidth (900) no column beside the list (the stacked and
            // one-column shapes); else the preview within the minima (list 320, preview 240).
            let preview: CGFloat? = width < 900 ? nil
                : min(max(width >= 1_000 ? 560 : width / 2, 240), max(240, width - 320)).rounded()
            let height = geometry.size.height
            HStack(spacing: 0) {
                list.frame(width: width - (preview ?? 0), height: height, alignment: .topLeading).clipped()
                if let preview {
                    Chrome.border.frame(width: 1)
                    detail.frame(width: preview - 1, height: height, alignment: .topLeading).clipped()
                }
            }
            .frame(width: width, height: height, alignment: .topLeading)
        }
    }
}

/// GitChangeBadge: the status letter in its kind's colour, plain at the body size semibold (the diff's header), or at the
/// caption size on its tint at 12% (14% deleted) on a 5-point corner (the commit's files).
struct Badge: View {
    let letter: String
    var side: CGFloat = 20
    var plain = false
    /// GitChangeBadge.color: M and T `warning`, A, U and C `green`, D and X #eca19a, R SyntaxHighlight.function.
    var color: Color {
        switch letter {
        case "M", "T": p.warning
        case "A", "U", "C": p.green
        case "D", "X": Color(red: 236 / 255, green: 161 / 255, blue: 154 / 255)
        case "R": Color(red: 0.49, green: 0.72, blue: 0.89)
        default: p.detail
        }
    }
    var body: some View {
        Text(letter).font(t.font(plain ? .body : .caption, weight: plain ? .semibold : .regular)).foregroundStyle(color)
            .frame(width: side, height: side)
            .background(RoundedRectangle(cornerRadius: 5).fill(plain ? .clear : color.opacity(letter == "D" ? 0.14 : 0.12)))
    }
}

/// GitCounts: "+8 −5" 4 apart in GitChangeBadge's added and deleted colours; `totals` shows both signs. The caller sets
/// the font.
struct Counts: View {
    let added: Int
    var removed = 0
    var totals = false
    var body: some View {
        HStack(spacing: 4) {
            if added > 0 || totals { Text("+\(added)").foregroundStyle(p.green) }
            if removed > 0 || totals { Text("−\(removed)").foregroundStyle(Color(red: 236 / 255, green: 161 / 255, blue: 154 / 255)) }
        }
        .monospacedDigit().lineLimit(1).fixedSize()
    }
}

/// FilePreviewIconButtonStyle: the ink at 60%, 5 in, at least 22 × 22; lit (the ink, an 8% wash) while on.
struct IconButton<Label: View>: View {
    var on = false
    @ViewBuilder let label: Label
    var body: some View {
        let fill = on ? theme.ink.opacity(0.08) : Color.clear
        label.font(t.font(.body))
            .foregroundStyle(on ? theme.ink : theme.ink.opacity(0.6))
            .fixedSize()
            .padding(.horizontal, 5)
            .frame(minWidth: 22, minHeight: 22)
            .background { if Mock.glass { Capsule().fill(fill) } else { RoundedRectangle(cornerRadius: 4).fill(fill) } }
    }
}

/// FileWrapGlyph: three lines, the middle one turning back under itself, on a 14-point grid.
struct WrapGlyph: View {
    var body: some View {
        Canvas { context, size in
            let unit = min(size.width, size.height) / 14
            func point(_ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: x * unit, y: y * unit) }
            var path = Path()
            path.move(to: point(2, 3.5)); path.addLine(to: point(12, 3.5))
            path.move(to: point(2, 7)); path.addLine(to: point(9.5, 7))
            path.addCurve(to: point(9.5, 11), control1: point(12.17, 7), control2: point(12.17, 11))
            path.addLine(to: point(8, 11))
            path.move(to: point(2, 10.5)); path.addLine(to: point(5, 10.5))
            path.move(to: point(9.5, 9.5)); path.addLine(to: point(8, 11)); path.addLine(to: point(9.5, 12.5))
            context.stroke(path, with: .foreground, style: StrokeStyle(lineWidth: 1.2 * unit, lineCap: .round, lineJoin: .round))
        }
        .frame(width: 14, height: 14)
    }
}

// MARK: Code

/// A run of code coloured by an ANSI index of the terminal scheme (nil: the foreground).
struct Code {
    var spans: [(String, Int?)]
    init(_ spans: (String, Int?)...) { self.spans = spans }
    init(plain: String) { spans = [(plain, nil)] }
    @MainActor var text: Text {
        let scheme = TerminalScheme.current
        return spans.reduce(Text("")) { result, span in
            result + Text(span.0).foregroundColor(span.1.map { scheme.palette[$0] } ?? scheme.foreground)
        }
    }
}

// SyntaxHighlight.tokens on the desktop profile (SyntaxScanner), in ChatTheme's colours: keywords `keyword` (palette 5),
// capitalised names and calls `blue` (4), strings `string` (2), numbers `number` (3), comments `comment` (8). `some` is
// not a desktop keyword; "@State" is a plain "@" and a capitalised name.
func kw(_ s: String) -> (String, Int?) { (s, 5) }
func ty(_ s: String) -> (String, Int?) { (s, 4) }
func fn(_ s: String) -> (String, Int?) { (s, 4) }
func st(_ s: String) -> (String, Int?) { (s, 2) }
func nu(_ s: String) -> (String, Int?) { (s, 3) }
func cm(_ s: String) -> (String, Int?) { (s, 8) }
func pl(_ s: String) -> (String, Int?) { (s, nil) }

enum DiffRow {
    case hunk(String, String)
    case line(old: Int?, new: Int?, Code)
    /// GitDiffView.gapRow: the lines between two hunks, opened from the file.
    case gap(Int)
}

/// GitDiffView.rowsView in Diff mode: hunk headers, two number gutters, the sign column and the code, green and red
/// washes, gaps.
struct DiffBody: View {
    let rows: [DiffRow]
    /// How far the diff is scrolled down.
    var scroll: CGFloat = 0
    /// Proposed for narrow panes: one number column (the new line's, a deleted line's old number in `faint`).
    var oneGutter = false
    /// Long lines wrap under their code's start instead of running off the pane.
    var wrap = false

    /// GitDiffView.gutterWidth: two digits of the numbers' font, + 12, at least 34.
    private var gutter: CGFloat {
        max(34, (2 * CodeMetrics.digitWidth * (CodeMetrics.size - 1.5) / CodeMetrics.size + 12).rounded(.up))
    }
    private var codeLeading: CGFloat { gutter * (oneGutter ? 1 : 2) + 14 }

    var body: some View {
        GeometryReader { geometry in
            VStack(alignment: .leading, spacing: 0) {
                ForEach(Array(rows.enumerated()), id: \.offset) { _, row in rowView(row, pane: geometry.size.width) }
            }
            .padding(.top, 4)
            // Rows that wrap keep their height when the diff runs past the pane.
            .fixedSize(horizontal: false, vertical: true)
            .frame(width: geometry.size.width, alignment: .topLeading)
            .offset(y: -scroll)
        }
        .clipped()
    }

    @ViewBuilder private func rowView(_ row: DiffRow, pane: CGFloat) -> some View {
        switch row {
        case .hunk(let range, let section):
            HStack(spacing: 10) {
                Text(range).foregroundStyle(theme.blue)
                Text(section).foregroundStyle(theme.muted)
            }
            .font(CodeMetrics.font(-1)).lineLimit(1)
            .padding(.horizontal, 14)
            .frame(maxWidth: .infinity, minHeight: 22, maxHeight: 22, alignment: .leading)
            .background(theme.blue.opacity(0.07))
            .padding(.vertical, 4)
        case .line(let old, let new, let code):
            let tint: Color = old == nil ? theme.green.opacity(0.10) : new == nil ? theme.red.opacity(0.10) : .clear
            HStack(alignment: .firstTextBaseline, spacing: 0) {
                if oneGutter {
                    number(new ?? old, faint: new == nil)
                } else {
                    number(old)
                    number(new)
                }
                Text(old == nil ? "+" : new == nil ? "−" : "").foregroundStyle(old == nil ? theme.green : theme.red)
                    .frame(width: 14)
                if wrap {
                    code.text.lineSpacing(CodeMetrics.rowHeight - CodeMetrics.lineHeight)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading).padding(.trailing, 10)
                } else {
                    code.text.lineLimit(1).fixedSize()
                    Spacer(minLength: 0)
                }
            }
            .font(CodeMetrics.font())
            .padding(.vertical, wrap ? (CodeMetrics.rowHeight - CodeMetrics.lineHeight) / 2 : 0)
            .frame(maxWidth: .infinity, minHeight: CodeMetrics.rowHeight, maxHeight: wrap ? nil : CodeMetrics.rowHeight,
                   alignment: .leading)
            .background(tint)
        case .gap(let count):
            HStack(spacing: 8) {
                Image(systemName: "chevron.down").font(.system(size: 8, weight: .semibold))
                // GitChangesText.unmodified.
                Text("\(count) unmodified \(count == 1 ? "line" : "lines")")
            }
            .font(t.font(.body)).foregroundStyle(theme.muted).lineLimit(1)
            .padding(.horizontal, 14)
            .frame(maxWidth: .infinity, minHeight: 22, maxHeight: 22, alignment: .leading)
            .background(Chrome.window)
            .overlay(alignment: .top) { theme.border.frame(height: 1) }
            .overlay(alignment: .bottom) { theme.border.frame(height: 1) }
        }
    }

    /// GitDiffView.number: the code font 1.5 smaller, muted, right-aligned 8 in from the gutter's end.
    private func number(_ value: Int?, faint: Bool = false) -> some View {
        Text(value.map(String.init) ?? "").font(CodeMetrics.font(-1.5)).foregroundStyle(faint ? theme.muted.opacity(0.5) : theme.muted)
            .frame(width: gutter - 8, alignment: .trailing).padding(.trailing, 8)
    }
}

/// GitDiffView.header: 40 tall, 14 in, 10 apart: the status letter (an uncommitted change's; GitCommitDiff passes no
/// kind), the path, the counts at the body size, then Copy the diff, wrap (FileWrapGlyph, off: `diffWrap`) and
/// Diff | Source; a 1-point `border` under it.
struct DiffHeader: View {
    var letter: String?
    let path: String
    let added: Int
    let removed: Int
    /// A compact split (FilesView.columnsWidth): Diff | Source as glyphs, wrap on (`FilesSession.wraps`).
    var compact = false
    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 10) {
                if let letter { Badge(letter: letter, side: 18, plain: true) }
                Text(path).font(t.font(.content)).foregroundStyle(theme.ink).lineLimit(1).truncationMode(.middle)
                    .layoutPriority(1)
                Counts(added: added, removed: removed).font(t.font(.body))
                Spacer(minLength: 0)
                // Copy the diff (`doc.on.clipboard`), then wrap.
                IconButton { Image(systemName: "doc.on.clipboard").font(.system(size: 11)).frame(width: 14, height: 14) }
                IconButton(on: compact) { WrapGlyph() }
                if compact { GlyphModePicker() } else { ModePicker() }
            }
            .padding(.horizontal, 14)
            .frame(height: 40)
            theme.border.frame(height: 1)
        }
    }
}

/// GitDiffModePicker: Diff | Source 1 apart on the track (inset 1, a 5-point corner flat), each at the body size, 8 in,
/// 20 tall, Diff (`diffMode`'s default) raised.
struct ModePicker: View {
    var body: some View {
        HStack(spacing: 1) {
            segment("Diff", on: true)
            segment("Source", on: false)
        }
        .padding(1)
        .background { if Mock.glass { GlassCapsule() } else { RoundedRectangle(cornerRadius: 5).fill(p.control) } }
        .fixedSize()
    }

    private func segment(_ title: String, on: Bool) -> some View {
        Text(title).font(t.font(.body)).foregroundStyle(on ? p.ink : p.muted)
            .padding(.horizontal, 8).frame(height: 20)
            .background {
                if on {
                    if Mock.glass { Capsule().fill(GlassTone.selected) } else { RoundedRectangle(cornerRadius: 4).fill(p.selectedControl) }
                }
            }
    }
}

// MARK: Files

struct FileNode {
    let name: String
    var depth = 0
    var folder = false
    var open = false
    var modified = ""
    var size = ""
    var selected = false
    /// Unsaved edits (FileEditor.swift): a dot after the name.
    var edited = false
    /// A new file's row, its name being typed (FileEditor.swift).
    var naming = false
}

struct FilesTab: View {
    /// ~/src/app with Sources and Sources/Theme open; ages as FilesFormatting.age ("6m", "2h", "13d"), sizes as
    /// FilesFormatting.size, folders "—".
    var nodes = Self.tree
    /// In the preview's place (FileEditor.swift).
    var detail: AnyView?
    var transferring = true
    static let tree = [
        FileNode(name: "Sources", folder: true, open: true, modified: "6m", size: "—"),
        FileNode(name: "Billing", depth: 1, folder: true, modified: "2d", size: "—"),
        FileNode(name: "Theme", depth: 1, folder: true, open: true, modified: "6m", size: "—"),
        FileNode(name: "Contrast.swift", depth: 2, modified: "6m", size: "812 B"),
        FileNode(name: "Palette.swift", depth: 2, modified: "6m", size: "572 B", selected: true),
        FileNode(name: "Typography.swift", depth: 2, modified: "40m", size: "2.6 KB"),
        FileNode(name: "Views", depth: 1, folder: true, modified: "6m", size: "—"),
        FileNode(name: "Tests", folder: true, modified: "1h", size: "—"),
        FileNode(name: "docs", folder: true, modified: "2d", size: "—"),
        FileNode(name: "assets", folder: true, modified: "5d", size: "—"),
        FileNode(name: ".gitignore", modified: "13d", size: "84 B"),
        FileNode(name: "Package.swift", modified: "3d", size: "1.2 KB"),
        FileNode(name: "README.md", modified: "2d", size: "3.4 KB"),
    ]
    /// Proposal (J1g): the rows and the code run under the files header and the pinned column headers, `scrolled`
    /// points past the top; no fills or rules on the headers, the footer and the transfer.
    var floating = false
    var scrolled: CGFloat = 0
    var body: some View {
        if floating { floatingBody } else { barsBody }
    }

    private var columns: some View {
        HStack(spacing: 0) {
            Text("Name").frame(maxWidth: .infinity, alignment: .leading)
            Text("Modified").frame(width: t.expanded(64), alignment: .trailing)
            Text("Size").frame(width: t.expanded(72), alignment: .trailing)
        }
        .font(t.font(.caption)).foregroundStyle(p.detail)
        .padding(.leading, 14).padding(.trailing, 12)
        .frame(height: Self.headerHeight)
    }

    private var previewTitle: some View {
        HStack(spacing: 10) {
            Text("Palette.swift").font(t.font(.content)).foregroundStyle(theme.ink).lineLimit(1).layoutPriority(1)
            IconButton { Image(systemName: "doc.on.doc").font(.system(size: 11)) }
            Text("572 B · modified 6m ago").font(t.font(.body)).foregroundStyle(theme.muted).lineLimit(1)
                .frame(maxWidth: .infinity, alignment: .leading)
            IconButton { WrapGlyph() }
        }
        .padding(.horizontal, 14)
        .frame(height: Self.headerHeight)
    }

    private var floatingBody: some View {
        let top = FilesHeader.height
        return FilesSplit {
            ZStack(alignment: .top) {
                VStack(spacing: 0) {
                    ForEach(Array(nodes.enumerated()), id: \.offset) { _, node in row(node) }
                    Spacer(minLength: 0)
                }
                .padding(.top, top + Self.headerHeight - scrolled)
                ScrollEdge(solid: top + Self.headerHeight)
                columns.padding(.top, top)
                // The transfer and the count float over the rows' bottom edge: a glass capsule, and words on it.
                VStack(spacing: 6) {
                    Spacer(minLength: 0)
                    transferCapsule
                    HStack(spacing: 0) { Text("7 items · 1 selected"); Spacer(minLength: 12) }
                        .lineLimit(1).font(t.font(.caption)).foregroundStyle(p.detail)
                        .padding(.leading, 14).padding(.trailing, 12).frame(height: t.expanded(24))
                }
                .background(alignment: .bottom) { ScrollEdge(solid: t.expanded(24), bottom: true) }
            }
        } detail: {
            ZStack(alignment: .top) {
                SourcePreview(lines: Self.palette).padding(.top, top + Self.headerHeight - scrolled)
                ScrollEdge(solid: top + Self.headerHeight)
                previewTitle.padding(.top, top)
            }
        }
    }

    private var transferCapsule: some View {
        HStack(spacing: 10) {
            Image(systemName: "arrow.up").font(.system(size: 9.5, weight: .semibold)).foregroundStyle(p.accent)
            Text("Sending").foregroundStyle(p.secondary).lineLimit(1)
            Text("31 of 48 MB · 12 MB/s").foregroundStyle(p.muted).lineLimit(1)
            Spacer(minLength: 0)
            Image(systemName: "xmark").font(t.symbol(.caption, weight: .semibold)).foregroundStyle(p.sidebarDetail)
        }
        .font(t.font(.label))
        .padding(.horizontal, 14)
        .frame(height: 32)
        .background(GlassCapsule())
        .padding(.horizontal, 10)
    }

    private var barsBody: some View {
        FilesSplit {
            VStack(spacing: 0) {
                // FilesColumnHeader: the caption size `detail`, as tall as the preview's header with its rule
                // (FilesColumns.headerHeight + 1), a `separator` rule.
                HStack(spacing: 0) {
                    Text("Name").frame(maxWidth: .infinity, alignment: .leading)
                    Text("Modified").frame(width: t.expanded(64), alignment: .trailing)
                    Text("Size").frame(width: t.expanded(72), alignment: .trailing)
                }
                .font(t.font(.caption)).foregroundStyle(p.detail)
                .padding(.leading, 14).padding(.trailing, 12)
                .frame(height: Self.headerHeight + 1)
                .overlay(alignment: .bottom) { p.separator.frame(height: 1) }
                ForEach(Array(nodes.enumerated()), id: \.offset) { _, node in row(node) }
                Spacer(minLength: 0)
                if transferring { transfer }
                // FilesFooter: the root level's entries and the selected rows, expanded(24) tall.
                HStack(spacing: 0) {
                    Text("7 items · 1 selected")
                    Spacer(minLength: 12)
                }
                .lineLimit(1)
                .padding(.leading, 14).padding(.trailing, 12)
                .frame(height: t.expanded(24))
                .font(t.font(.caption)).foregroundStyle(p.detail)
                .background(Chrome.window)
                .overlay(alignment: .top) { p.separator.frame(height: 1) }
            }
        } detail: {
            if let detail { detail } else { VStack(spacing: 0) {
                // FilePreviewDetail.header: one line, 10 apart: the name, Copy path, the meta (FilesFormatting.meta),
                // then wrap (off: Settings › Files › Wrap lines); a `border` rule under it.
                HStack(spacing: 10) {
                    Text("Palette.swift").font(t.font(.content)).foregroundStyle(theme.ink).lineLimit(1).layoutPriority(1)
                    IconButton { Image(systemName: "doc.on.doc").font(.system(size: 11)) }
                    Text("572 B · modified 6m ago").font(t.font(.body)).foregroundStyle(theme.muted).lineLimit(1)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    IconButton { WrapGlyph() }
                }
                .padding(.horizontal, 14)
                .frame(height: Self.headerHeight)
                theme.border.frame(height: 1)
                SourcePreview(lines: Self.palette)
            } }
        }
    }

    /// FilesColumns.headerHeight: max(40, expanded(34)), rounded.
    static var headerHeight: CGFloat { max(40, t.expanded(34)).rounded() }

    /// FilesOutlineView's row: the native disclosure at 14 − 3 + level × indent, the name cell at 14 + level × indent +
    /// (indent − 3); in it the icon (expanded(14), the symbol at 86%) and 7 on the name (its label 2 in); Modified and
    /// Size right-aligned (FilesOutlineStyle's fonts and inks).
    func row(_ node: FileNode) -> some View {
        let indent = t.expanded(20), iconSize = t.expanded(14)
        let level = CGFloat(node.depth)
        return HStack(spacing: 0) {
            ZStack(alignment: .leading) {
                if node.folder {
                    // NSOutlineView's own disclosure button.
                    Image(systemName: node.open ? "chevron.down" : "chevron.right")
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(Color(nsColor: .secondaryLabelColor))
                        .frame(width: 13)
                        .padding(.leading, 14 - 3 + level * indent)
                }
                HStack(spacing: 0) {
                    Image(systemName: node.folder ? "folder" : "doc").font(.system(size: iconSize * 0.86))
                        .foregroundStyle(p.muted).frame(width: iconSize, height: iconSize)
                    if node.naming {
                        FileNameField(name: node.name).padding(.leading, 7 - 3)
                    } else {
                        Text(node.name).font(t.font(.content)).foregroundStyle(node.selected ? p.ink : p.secondary)
                            .lineLimit(1).padding(.leading, 7 + 2)
                    }
                    if node.edited { Circle().fill(p.accent).frame(width: 6, height: 6).padding(.leading, 8) }
                }
                .padding(.leading, 14 + level * indent + indent - 3)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            Group {
                Text(node.modified).frame(width: t.expanded(64), alignment: .trailing)
                Text(node.size).frame(width: t.expanded(72), alignment: .trailing)
            }
            .font(t.font(.body)).foregroundStyle(node.selected ? p.sidebarHostLabel : p.sidebarDetail)
        }
        .padding(.trailing, 12)
        .frame(height: t.expanded(24))
        .background(node.selected ? selection : .clear)
    }

    /// FileTransferRow while it sends 3 items (packed): the arrow, "Sending" and its progress (FileTransferText), the
    /// stage dots and Cancel; 34 tall at the label size, on `window` under a `separator` rule. Its 2-point bar
    /// (`fraction`, 62% here) sits at y −1…1 under that rule, and FileTransferRows clips its stack at 0: the code draws
    /// it, but it doesn't show.
    private var transfer: some View {
        HStack(spacing: 10) {
            Image(systemName: "arrow.up").font(.system(size: 9.5, weight: .semibold)).foregroundStyle(p.accent)
            Text("Sending").foregroundStyle(p.secondary).lineLimit(1)
            Text("31 of 48 MB · 12 MB/s").foregroundStyle(p.muted).lineLimit(1)
            Spacer(minLength: 0)
            // StageDots: pack done (green), send running (accent), unpack ahead (`controlBorder`).
            HStack(spacing: 5) {
                ForEach(Array(["pack", "send", "unpack"].enumerated()), id: \.offset) { index, name in
                    Circle().fill(index < 1 ? p.green : index == 1 ? p.accent : p.controlBorder).frame(width: 5, height: 5)
                    Text(name)
                }
            }
            .font(t.font(.caption)).foregroundStyle(p.detail)
            Image(systemName: "xmark").font(t.symbol(.caption, weight: .semibold))
                .frame(minWidth: 22, minHeight: 22)
                .foregroundStyle(p.sidebarDetail)
        }
        .font(t.font(.label))
        .padding(.leading, 14).padding(.trailing, 12)
        .frame(height: 34)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(p.window)
        .overlay(alignment: .top) { p.separator.frame(height: 1) }
    }

    /// Palette.swift as it is now (572 bytes).
    static let palette: [Code] = [
        Code(kw("import"), pl(" "), ty("SwiftUI")),
        Code(plain: ""),
        Code(cm("/// The sidebar's colours by role, for each contrast level.")),
        Code(kw("struct"), pl(" "), ty("Palette"), pl(" {")),
        Code(pl("    "), kw("var"), pl(" text: "), ty("Color")),
        Code(pl("    "), kw("var"), pl(" detail: "), ty("Color")),
        Code(pl("    "), kw("var"), pl(" selection: "), ty("Color")),
        Code(plain: ""),
        Code(pl("    "), kw("static"), pl(" "), kw("func"), pl(" "), fn("sidebar"), pl("("), kw("for"), pl(" scheme: "), ty("ColorScheme"), pl(") -> "), ty("Color"), pl(" {")),
        Code(pl("        scheme == .dark ? "), ty("Color"), pl("("), st("\"SidebarDark\""), pl(") : .clear")),
        Code(pl("    }")),
        Code(plain: ""),
        Code(pl("    "), kw("static"), pl(" "), kw("let"), pl(" standard = "), ty("Palette"), pl("(")),
        Code(pl("        text: .primary,")),
        Code(pl("        detail: .secondary,")),
        Code(pl("        selection: .accentColor."), fn("opacity"), pl("("), nu("0.18"), pl(")")),
        Code(pl("    )")),
        Code(plain: ""),
        Code(pl("    "), kw("static"), pl(" "), kw("let"), pl(" high = "), ty("Palette"), pl("(")),
        Code(pl("        text: .primary,")),
        Code(pl("        detail: .primary."), fn("opacity"), pl("("), nu("0.8"), pl("),")),
        Code(pl("        selection: .accentColor."), fn("opacity"), pl("("), nu("0.32"), pl(")")),
        Code(pl("    )")),
        Code(pl("}")),
    ]
}

/// FileTextPreview with line numbers (Settings › Files, on): numbers right-aligned in two digits' room, 24 before the
/// code, in the code font and `muted`; rows FilePreviewMetrics' height, 10 down; a 1-point `border` rule 10 after them.
struct SourcePreview: View {
    let lines: [Code]
    var body: some View {
        let gutter = CGFloat(max(2, String(lines.count).count)) * CodeMetrics.digitWidth
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(lines.enumerated()), id: \.offset) { index, line in
                HStack(alignment: .top, spacing: 0) {
                    Text("\(index + 1)").foregroundStyle(theme.muted)
                        .frame(width: gutter, alignment: .trailing)
                        .padding(.trailing, 10 + 14)
                    line.text.lineLimit(1).fixedSize()
                    Spacer(minLength: 0)
                }
                .padding(.vertical, (CodeMetrics.rowHeight - CodeMetrics.lineHeight) / 2)
                .frame(minHeight: CodeMetrics.rowHeight, alignment: .topLeading)
                .padding(.horizontal, 14)
            }
            Spacer(minLength: 0)
        }
        .padding(.vertical, 10)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(alignment: .topLeading) {
            theme.border.frame(width: 1).padding(.leading, 14 + gutter + 10)
        }
        .font(CodeMetrics.font())
        .clipped()
    }
}

// MARK: Commits

struct Commit {
    let subject: String
    var lane = 0
    var refs: [Ref] = []
    var signed = false
    let author: String
    let age: String
    var selected = false
}

struct Ref {
    enum Kind { case current, branch, remote, tag }
    let name: String
    let kind: Kind
}

/// One row of the graph (GitGraph.Row as GitGraphCell draws it): lines through it, from the row above into its dot, out
/// of its dot to the row below; `current` lines are HEAD's first parents.
struct GraphRow {
    enum Kind { case pass, into, out }
    struct Line { let kind: Kind; let from: Int; let to: Int; var current = true }
    let lane: Int
    var current = true
    let lines: [Line]
}

struct CommitsTab: View {
    static let commits = [
        Commit(subject: "Theme: high-contrast sidebar rows",
               refs: [Ref(name: "dark-mode", kind: .current), Ref(name: "origin/dark-mode", kind: .remote)],
               signed: true, author: "Alex Rivera", age: "35m", selected: true),
        Commit(subject: "Palette: name colours by role", signed: true, author: "Alex Rivera", age: "2h"),
        Commit(subject: "Merge branch 'main' into dark-mode", author: "Alex Rivera", age: "3h"),
        Commit(subject: "Billing: round once, half-even", lane: 1,
               refs: [Ref(name: "main", kind: .branch), Ref(name: "v0.4.2", kind: .tag)],
               signed: true, author: "Sam Example", age: "5h"),
        Commit(subject: "Sidebar: host discs in group headings", author: "Alex Rivera", age: "1d"),
        Commit(subject: "Docs: theming guide", lane: 1, author: "Priya Example", age: "1d"),
        Commit(subject: "Theme: start the dark mode", author: "Alex Rivera", age: "2d"),
        Commit(subject: "Billing: invoice totals in minor units", lane: 1, author: "Sam Example", age: "2d"),
        Commit(subject: "Release 0.4.1", refs: [Ref(name: "v0.4.1", kind: .tag)], signed: true, author: "Sam Example", age: "4d"),
        Commit(subject: "Files: drop folders onto hosts", author: "Priya Example", age: "5d"),
        Commit(subject: "Tests: cover the empty invoice", author: "Sam Example", age: "6d"),
    ]

    /// The uncommitted row, then the commits: dark-mode on lane 0, main's commits merged from lane 1 back down to
    /// v0.4.1, where dark-mode left it.
    static let graph: [GraphRow] = {
        typealias L = GraphRow.Line
        let straight = [L(kind: .into, from: 0, to: 0), L(kind: .out, from: 0, to: 0)]
        let side = [L(kind: .into, from: 1, to: 1, current: false), L(kind: .out, from: 1, to: 1, current: false)]
        return [
            GraphRow(lane: 0, lines: [L(kind: .out, from: 0, to: 0)]),
            GraphRow(lane: 0, lines: straight),
            GraphRow(lane: 0, lines: straight),
            GraphRow(lane: 0, lines: straight + [L(kind: .out, from: 0, to: 1, current: false)]),
            GraphRow(lane: 1, current: false, lines: [L(kind: .pass, from: 0, to: 0)] + side),
            GraphRow(lane: 0, lines: straight + [L(kind: .pass, from: 1, to: 1, current: false)]),
            GraphRow(lane: 1, current: false, lines: [L(kind: .pass, from: 0, to: 0)] + side),
            GraphRow(lane: 0, lines: straight + [L(kind: .pass, from: 1, to: 1, current: false)]),
            GraphRow(lane: 1, current: false, lines: [L(kind: .pass, from: 0, to: 0), L(kind: .into, from: 1, to: 1, current: false),
                                                      L(kind: .out, from: 1, to: 0, current: false)]),
            GraphRow(lane: 0, lines: straight),
            GraphRow(lane: 0, lines: straight),
            GraphRow(lane: 0, lines: straight),
        ]
    }()

    /// J3b: the uncommitted row is selected (FilesSession.uncommitted) and the detail shows the working tree's changes.
    var uncommitted = false

    var body: some View {
        FilesSplit {
            VStack(spacing: 0) {
                GeometryReader { geometry in rows(width: geometry.size.width) }
                footer
            }
        } detail: {
            if uncommitted { UncommittedDetail() } else { CommitDetail() }
        }
    }

    /// GitCommitsList.rows: expanded(28) rows, the graph `GitGraphCell.width` wide (two lanes, × expanded(1)), the author
    /// column by the list's width (GitAuthorColumn.style).
    func rows(width: CGFloat) -> some View {
        let height = t.expanded(28), scale = t.expanded(1)
        let graphWidth = max(56, 42 + 14 * CGFloat(2 - 1)) * scale
        let author: AuthorStyle = width >= t.expanded(760) ? .name : width >= t.expanded(460) ? .initials : .hidden
        return VStack(spacing: 0) {
            // GitUncommittedRow: the hollow dot, "Uncommitted changes" in `sidebarHostLabel` (the ink while selected),
            // the changed files; selected, the row's wash, as a commit's.
            HStack(spacing: 0) {
                GraphCell(row: Self.graph[0], hollow: true, width: graphWidth, height: height)
                HStack(spacing: 8) {
                    Text("Uncommitted changes").font(t.font(.content))
                        .foregroundStyle(uncommitted ? p.ink : p.sidebarHostLabel)
                    Spacer(minLength: 8)
                    Text("\(UncommittedDetail.changes.count) files").font(t.font(.caption)).foregroundStyle(p.detail)
                }
                .lineLimit(1).padding(.trailing, 12)
            }
            .frame(height: height)
            .background(uncommitted ? selection : .clear)
            ForEach(Array(Self.commits.enumerated()), id: \.offset) { index, commit in
                commitRow(commit, selected: commit.selected && !uncommitted, graph: Self.graph[index + 1],
                          graphWidth: graphWidth, height: height, refsWidth: max(64, (width / 3).rounded()), author: author)
            }
            Spacer(minLength: 0)
        }
    }

    enum AuthorStyle { case hidden, initials, name }

    /// GitCommitRow: the subject at the content size, its refs (GitRefChips, a third of the list at most), the seal, then
    /// the author column and the age at the caption size.
    private func commitRow(_ commit: Commit, selected: Bool, graph: GraphRow, graphWidth: CGFloat, height: CGFloat, refsWidth: CGFloat,
                           author: AuthorStyle) -> some View {
        // GitAuthorColumn.width and ageWidth: 0.6 em of the size 2 under content, 3 or 20 characters, and 4.
        let character = t.size(offset: -2) * 0.6
        return HStack(spacing: 0) {
            GraphCell(row: graph, hollow: false, width: graphWidth, height: height)
            HStack(spacing: 8) {
                Text(commit.subject).font(t.font(.content)).foregroundStyle(selected ? p.ink : p.secondary)
                    .truncationMode(.tail)
                if !commit.refs.isEmpty { RefChips(refs: commit.refs).frame(maxWidth: refsWidth, alignment: .leading).fixedSize().layoutPriority(1) }
                if commit.signed {
                    // GitSignatureSeal: `seal` in `detail` until checked; selecting a commit checks it (a good,
                    // certified signature: `checkmark.seal.fill` in green).
                    Image(systemName: selected ? "checkmark.seal.fill" : "seal").font(t.symbol(.body))
                        .foregroundStyle(selected ? p.green : p.detail)
                }
                Spacer(minLength: 8)
                if author != .hidden {
                    Text(author == .name ? commit.author : initials(commit.author))
                        .font(t.font(.caption)).foregroundStyle(selected ? p.muted : p.detail)
                        .frame(width: (character * (author == .name ? 20 : 3)).rounded(.up), alignment: .leading)
                }
                Text(commit.age).font(t.font(.caption)).foregroundStyle(selected ? p.muted : p.detail)
                    .fixedSize()
                    .frame(minWidth: author == .hidden ? nil : (character * 4).rounded(.up), alignment: .trailing)
            }
            .lineLimit(1).padding(.trailing, 12)
        }
        .frame(height: height)
        .background(selected ? selection : .clear)
    }

    /// GitAuthorColumn.initials: the first letters of the first and last words.
    private func initials(_ name: String) -> String {
        let words = name.split(separator: " ").compactMap(\.first)
        return words.count > 1 ? "\(words[0])\(words[words.count - 1])" : words.first.map(String.init) ?? ""
    }

    /// GitCommitsFooter: how much of the log is loaded, and the scope (FilesSession.logScope, "This branch") as a
    /// borderless menu; expanded(24) tall at the caption size.
    var footer: some View {
        HStack(spacing: 8) {
            Text("200 loaded · scroll for more")
            Spacer(minLength: 0)
            Menu {
                Button("This branch") {}
                Button("All branches") {}
            } label: {
                (Text("This branch ") + Text(Image(systemName: "chevron.down"))
                    .font(.system(size: t.size(offset: -5), weight: .semibold)))
                    .font(t.font(.caption)).foregroundStyle(p.muted)
            }
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .fixedSize()
        }
        .lineLimit(1)
        .padding(.leading, 14).padding(.trailing, 12)
        .frame(height: t.expanded(24))
        .font(t.font(.caption)).foregroundStyle(p.detail)
        .background(Chrome.window)
        .overlay(alignment: .top) { p.separator.frame(height: 1) }
    }
}

/// GitRefChip: the checked-out branch green on its 18% capsule; tags `warning`, other branches and remotes `muted`, in a
/// `selectedControl` outline; the caption size, 6 in, expanded(16) tall, 6 apart (GitRefChips).
struct RefChips: View {
    let refs: [Ref]
    var body: some View {
        HStack(spacing: 6) {
            ForEach(Array(refs.enumerated()), id: \.offset) { _, ref in
                let filled = ref.kind == .current
                Text(ref.name).font(t.font(.caption))
                    .foregroundStyle(filled ? p.green : ref.kind == .tag ? p.warning : p.muted)
                    .lineLimit(1)
                    .padding(.horizontal, 6).frame(height: t.expanded(16))
                    .background { if filled { Capsule().fill(p.green.opacity(0.18)) } }
                    .overlay { if !filled { Capsule().strokeBorder(p.selectedControl) } }
            }
        }
    }
}

/// GitGraphCell: lanes on a 14-point grid from x 22, × expanded(1); 2-point lines, 4.5-point dots, `graphCurrent` for
/// HEAD's first parents and `graphMerged` for the rest; the uncommitted dot hollow on the terminal's ground.
struct GraphCell: View {
    let row: GraphRow
    let hollow: Bool
    let width: CGFloat
    let height: CGFloat
    var body: some View {
        let green = p.graphCurrent, slate = p.graphMerged, background = theme.terminal
        let scale = t.expanded(1)
        Canvas { context, size in
            func x(_ lane: Int) -> CGFloat { (22 + 14 * CGFloat(lane)) * scale }
            let middle = size.height / 2
            for line in row.lines {
                let from = x(line.from), to = x(line.to)
                var path = Path()
                switch line.kind {
                case .pass:
                    path.move(to: CGPoint(x: from, y: 0))
                    path.addLine(to: CGPoint(x: from, y: size.height))
                case .into:
                    path.move(to: CGPoint(x: from, y: 0))
                    let end = CGPoint(x: to, y: middle)
                    if from == to { path.addLine(to: end) } else {
                        path.addCurve(to: end, control1: CGPoint(x: from, y: middle), control2: CGPoint(x: from, y: middle))
                    }
                case .out:
                    path.move(to: CGPoint(x: from, y: middle))
                    let end = CGPoint(x: to, y: size.height)
                    if from == to { path.addLine(to: end) } else {
                        path.addCurve(to: end, control1: CGPoint(x: to, y: middle), control2: CGPoint(x: to, y: middle))
                    }
                }
                context.stroke(path, with: .color(line.current ? green : slate), lineWidth: 2 * scale)
            }
            let radius = 4.5 * scale
            let dot = Path(ellipseIn: CGRect(x: x(row.lane) - radius, y: middle - radius, width: radius * 2, height: radius * 2))
            if hollow {
                context.fill(dot, with: .color(background))
                context.stroke(dot, with: .color(row.current ? green : slate), lineWidth: 2 * scale)
            } else {
                context.fill(dot, with: .color(row.current ? green : slate))
            }
        }
        .frame(width: width, height: height)
    }
}

/// GitCommitDetailPane: the summary and the files at their own height (GitCommitDetailStack), then the picked file's
/// diff under a `controlBorder` rule.
struct CommitDetail: View {
    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            summary
            files
            p.controlBorder.frame(height: 1)
            DiffHeader(path: "Sources/Theme/Palette.swift", added: 6, removed: 0)
            DiffBody(rows: Self.diff)
        }
    }

    /// GitCommitSummary: the subject (system face, 1.5 over content, semibold), the meta line with the refs while they
    /// fit, the body (system face, 0.5 under content, `secondary`, 3 between lines, expanded(480) at most); 14 · 16 · 12 ·
    /// 16 in, 8 apart, a `separator` rule.
    private var summary: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(CommitsTab.commits[0].subject)
                .font(.system(size: t.size(offset: 1.5), weight: .semibold)).foregroundStyle(p.ink)
                .fixedSize(horizontal: false, vertical: true)
            ViewThatFits(in: .horizontal) {
                metaLine(refs: true)
                VStack(alignment: .leading, spacing: 8) {
                    metaLine(refs: false)
                    RefChips(refs: CommitsTab.commits[0].refs)
                }
            }
            Text("Adds the high-contrast palette: details at 80% and a stronger selection, so the sidebar stays readable over bright wallpapers.")
                .font(.system(size: t.size(offset: -0.5))).lineSpacing(3).foregroundStyle(p.secondary)
                .frame(maxWidth: t.expanded(480), alignment: .leading)
                .fixedSize(horizontal: false, vertical: true)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(EdgeInsets(top: 14, leading: 16, bottom: 12, trailing: 16))
        .overlay(alignment: .bottom) { p.separator.frame(height: 1) }
    }

    /// GitCommitSummary.metaLine: the hash and its copy glyph in green, the author with GitSignatureBadge (checked: good),
    /// the age (GitCommitsText.ago), the refs; 10 apart, "·" `faint`, the body size `muted`.
    private func metaLine(refs: Bool) -> some View {
        HStack(spacing: 10) {
            HStack(spacing: 5) {
                Text("a41c9e2")
                Image(systemName: "doc.on.doc").font(t.symbol(.caption))
            }
            .foregroundStyle(p.green).fixedSize()
            Text("·").foregroundStyle(p.faint)
            HStack(spacing: 6) {
                Text("Alex Rivera")
                HStack(spacing: 4) {
                    Image(systemName: "checkmark.seal.fill").font(t.symbol(.caption))
                    Text("Signed")
                }
                .foregroundStyle(p.green).fixedSize()
            }
            .layoutPriority(1)
            Text("·").foregroundStyle(p.faint)
            Text("35 min ago").fixedSize()
            if refs {
                Text("·").foregroundStyle(p.faint)
                RefChips(refs: CommitsTab.commits[0].refs).fixedSize()
            }
            Spacer(minLength: 0)
        }
        .font(t.font(.body)).foregroundStyle(p.muted).lineLimit(1)
    }

    /// GitCommitFiles: "CHANGED FILES" and its count, the totals; each file a GitCommitFileRow; 6 under them.
    var files: some View {
        VStack(spacing: 0) {
            ChangedFilesHeader(count: 2, added: 9, removed: 1)
            CommitFileRow(letter: "M", path: "Sources/Theme/Palette.swift", added: 6, removed: 0, selected: true)
            CommitFileRow(letter: "M", path: "Sources/Theme/Typography.swift", added: 3, removed: 1)
        }
        .padding(.bottom, 6)
    }

    /// Palette.swift in the commit: the high-contrast palette added (4 → 10 lines, +6).
    static let diff: [DiffRow] = [
        .hunk("@@ -15,4 +15,10 @@", "struct Palette {"),
        .line(old: 15, new: 15, Code(pl("        detail: .secondary,"))),
        .line(old: 16, new: 16, Code(pl("        selection: .accentColor."), fn("opacity"), pl("("), nu("0.18"), pl(")"))),
        .line(old: 17, new: 17, Code(pl("    )"))),
        .line(old: nil, new: 18, Code(plain: "")),
        .line(old: nil, new: 19, Code(pl("    "), kw("static"), pl(" "), kw("let"), pl(" high = "), ty("Palette"), pl("("))),
        .line(old: nil, new: 20, Code(pl("        text: .primary,"))),
        .line(old: nil, new: 21, Code(pl("        detail: .primary."), fn("opacity"), pl("("), nu("0.8"), pl("),"))),
        .line(old: nil, new: 22, Code(pl("        selection: .accentColor."), fn("opacity"), pl("("), nu("0.32"), pl(")"))),
        .line(old: nil, new: 23, Code(pl("    )"))),
        .line(old: 18, new: 24, Code(pl("}"))),
    ]
}

/// GitCommitFiles' header: "CHANGED FILES" and its count, the totals (the uncommitted files show both signs); the
/// caption size `detail`, 16 in, expanded(28) tall.
struct ChangedFilesHeader: View {
    let count: Int
    let added: Int
    let removed: Int
    var totals = false
    var body: some View {
        HStack(spacing: 0) {
            Text("CHANGED FILES").tracking(0.4)
            Text(" \(count)").foregroundStyle(p.muted)
            Spacer(minLength: 8)
            Counts(added: added, removed: removed, totals: totals).font(t.font(.body))
        }
        .font(t.font(.caption)).foregroundStyle(p.detail)
        .padding(.horizontal, 16)
        .frame(height: t.expanded(28))
    }
}

/// GitCommitFileRow: the tinted letter, the path at the content size, the counts; 10 apart, 16 · 12 in, expanded(32)
/// tall, the selection's wash.
struct CommitFileRow: View {
    let letter: String
    let path: String
    let added: Int
    var removed = 0
    var selected = false
    var body: some View {
        HStack(spacing: 10) {
            Badge(letter: letter)
            Text(path).font(t.font(.content)).foregroundStyle(p.ink).truncationMode(.middle)
                .frame(maxWidth: .infinity, alignment: .leading)
            Counts(added: added, removed: removed).font(t.font(.body))
        }
        .lineLimit(1)
        .padding(.leading, 16).padding(.trailing, 12)
        .frame(height: t.expanded(32))
        .background(selected ? selection : .clear)
    }
}

/// The uncommitted row's detail (GitCommitDetailPane with GitUncommittedSummary, GitUncommittedFiles and
/// GitUncommittedDiff): "Uncommitted changes", the branch in green and the files; "CHANGED FILES" with both totals;
/// the working tree's files under Staged, Unstaged and Untracked (headers only while more than one area has files),
/// each a commit's file row; then the picked file's diff, its status letter in the header.
struct UncommittedDetail: View {
    struct Change {
        let area: String
        let letter: String
        let path: String
        let added: Int
        var removed = 0
        var selected = false
    }

    static let changes = [
        Change(area: "Staged", letter: "M", path: "Sources/Theme/Palette.swift", added: 4, removed: 2),
        Change(area: "Unstaged", letter: "M", path: "Sources/Views/Sidebar.swift", added: 6, removed: 1, selected: true),
        Change(area: "Unstaged", letter: "M", path: "README.md", added: 3),
        Change(area: "Untracked", letter: "U", path: "Sources/Theme/Contrast.swift", added: 27),
    ]
    static let areas = ["Staged", "Unstaged", "Untracked"]

    var body: some View {
        let picked = Self.changes.first(where: \.selected)!
        VStack(alignment: .leading, spacing: 0) {
            summary
            files
            p.controlBorder.frame(height: 1)
            DiffHeader(letter: picked.letter, path: picked.path, added: picked.added, removed: picked.removed)
            DiffBody(rows: Self.diff)
        }
    }

    /// GitUncommittedSummary: the title as a commit's subject, then the branch glyph and name in green, "·" `faint`,
    /// the files; the body size `muted`, 10 apart; 14 · 16 · 12 · 16 in, a `separator` rule.
    private var summary: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Uncommitted changes")
                .font(.system(size: t.size(offset: 1.5), weight: .semibold)).foregroundStyle(p.ink)
            HStack(spacing: 10) {
                HStack(spacing: 5) {
                    Image(systemName: "arrow.triangle.branch").font(t.symbol(.caption))
                    Text("dark-mode")
                }
                .foregroundStyle(p.green)
                Text("·").foregroundStyle(p.faint)
                Text("\(Self.changes.count) files")
                Spacer(minLength: 0)
            }
            .font(t.font(.body)).foregroundStyle(p.muted).lineLimit(1)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(EdgeInsets(top: 14, leading: 16, bottom: 12, trailing: 16))
        .overlay(alignment: .bottom) { p.separator.frame(height: 1) }
    }

    /// GitUncommittedFiles: the header with both totals, then each area's files under its name (semibold ink, the
    /// count `detail`, 16 in, expanded(26) tall, 4 down); 6 under them.
    private var files: some View {
        let grouped = Self.areas.filter { area in Self.changes.contains { $0.area == area } }.count > 1
        return VStack(spacing: 0) {
            ChangedFilesHeader(count: Self.changes.count, added: Self.changes.reduce(0) { $0 + $1.added },
                               removed: Self.changes.reduce(0) { $0 + $1.removed }, totals: true)
            ForEach(Self.areas, id: \.self) { area in
                let changes = Self.changes.filter { $0.area == area }
                if !changes.isEmpty {
                    if grouped {
                        HStack {
                            Text(area).fontWeight(.semibold).foregroundStyle(p.ink)
                            Spacer(minLength: 8)
                            Text("\(changes.count)").foregroundStyle(p.detail)
                        }
                        .font(t.font(.body))
                        .padding(.horizontal, 16)
                        .frame(height: t.expanded(26))
                        .padding(.top, 4)
                    }
                    ForEach(Array(changes.enumerated()), id: \.offset) { _, change in
                        CommitFileRow(letter: change.letter, path: change.path, added: change.added,
                                      removed: change.removed, selected: change.selected)
                    }
                }
            }
        }
        .padding(.bottom, 6)
    }

    /// Sidebar.swift against the index: two hunks (9 → 11 and 8 → 11 lines, +6 −1) a line apart.
    static let diff: [DiffRow] = [
        .hunk("@@ -12,9 +12,11 @@", "struct Sidebar: View {"),
        .line(old: 12, new: 12, Code(pl("    @"), ty("Environment"), pl("(\\.colorScheme) "), kw("private"), pl(" "), kw("var"), pl(" scheme"))),
        .line(old: 13, new: 13, Code(pl("    "), kw("let"), pl(" spaces: ["), ty("Space"), pl("]"))),
        .line(old: 14, new: 14, Code(pl("    "), kw("let"), pl(" selection: "), ty("Space"), pl("."), ty("ID"), pl("?"))),
        .line(old: nil, new: 15, Code(pl("    @"), ty("State"), pl(" "), kw("private"), pl(" "), kw("var"), pl(" contrast = "), ty("Contrast"), pl(".standard"))),
        .line(old: 15, new: 16, Code(plain: "")),
        .line(old: 16, new: 17, Code(pl("    "), kw("var"), pl(" body: some "), ty("View"), pl(" {"))),
        .line(old: 17, new: nil, Code(pl("        "), ty("List"), pl("(spaces) { "), ty("SpaceRow"), pl("(space: $"), nu("0"), pl(") }"))),
        .line(old: nil, new: 18, Code(pl("        "), ty("List"), pl("(spaces) { "), ty("SpaceRow"), pl("(space: $"), nu("0"), pl(", contrast: contrast) }"))),
        .line(old: nil, new: 19, Code(pl("            ."), fn("background"), pl("("), ty("Palette"), pl("."), fn("sidebar"), pl("("), kw("for"), pl(": scheme))"))),
        .line(old: 18, new: 20, Code(pl("    }"))),
        .line(old: 19, new: 21, Code(pl("}"))),
        .line(old: 20, new: 22, Code(plain: "")),
        .gap(1),
        .hunk("@@ -22,8 +24,11 @@", "struct Sidebar: View {"),
        .line(old: 22, new: 24, Code(plain: "")),
        .line(old: 23, new: 25, Code(kw("struct"), pl(" "), ty("SpaceRow"), pl(": "), ty("View"), pl(" {"))),
        .line(old: 24, new: 26, Code(pl("    "), kw("let"), pl(" space: "), ty("Space"))),
        .line(old: nil, new: 27, Code(pl("    "), kw("var"), pl(" contrast: "), ty("Contrast"), pl(" = .standard"))),
        .line(old: 25, new: 28, Code(plain: "")),
        .line(old: 26, new: 29, Code(pl("    "), kw("var"), pl(" body: some "), ty("View"), pl(" {"))),
        .line(old: 27, new: 30, Code(pl("        "), ty("Text"), pl("(space.name)"))),
        .line(old: nil, new: 31, Code(pl("            ."), fn("foregroundStyle"), pl("(contrast.text)"))),
        .line(old: nil, new: 32, Code(pl("            ."), fn("fontWeight"), pl("(contrast == .high ? .semibold : .regular)"))),
        .line(old: 28, new: 33, Code(pl("    }"))),
        .line(old: 29, new: 34, Code(pl("}"))),
    ]
}

// MARK: Pieces

extension FilesSegment {
    /// ModeSwitchState.glyph: the folder, Commits the clock.
    var symbol: String {
        switch self {
        case .files: "folder"
        case .commits: "clock.arrow.circlepath"
        }
    }

    /// FilesHeader.title.
    var title: String {
        switch self {
        case .files: "Files"
        case .commits: "Commits"
        }
    }
}

/// FilesHeader.tabName: the tab's name in semibold ink; one column with a detail shown, the way back: "‹", the tab's
/// glyph in the accent, the name, on a raised pill.
struct FilesPill: View {
    let segment: FilesSegment
    var back = false
    var body: some View {
        if back {
            HStack(spacing: 5) {
                Image(systemName: "chevron.left").font(t.symbol(.micro, weight: .bold))
                Image(systemName: segment.symbol).font(t.symbol(.caption))
                Text(segment.title).foregroundStyle(p.ink)
            }
            .font(t.font(.label, weight: .semibold))
            .foregroundStyle(p.accent)
            .lineLimit(1)
            .padding(.horizontal, 9).frame(height: t.expanded(22))
            .background(Capsule().fill(Mock.glass ? GlassTone.selected : p.selectedControl))
            .fixedSize()
        } else {
            Text(segment.title).font(t.font(.label, weight: .semibold)).foregroundStyle(p.ink).fixedSize()
        }
    }
}

/// GitDiffModePicker with `glyphs`: Diff | Source as two glyphs on the picker's track.
struct GlyphModePicker: View {
    var body: some View {
        HStack(spacing: 1) {
            segment("plus.forwardslash.minus", on: true)
            segment("doc.plaintext", on: false)
        }
        .padding(1)
        .background { if Mock.glass { GlassCapsule() } else { RoundedRectangle(cornerRadius: 5).fill(p.control) } }
        .fixedSize()
    }

    private func segment(_ symbol: String, on: Bool) -> some View {
        Image(systemName: symbol).font(.system(size: t.size(offset: -2.5), weight: .medium)).foregroundStyle(on ? p.ink : p.muted)
            .frame(width: t.expanded(16)).padding(.horizontal, 8).frame(height: 20)
            .background {
                if on {
                    if Mock.glass { Capsule().fill(GlassTone.selected) } else { RoundedRectangle(cornerRadius: 4).fill(p.selectedControl) }
                }
            }
    }
}


// MARK: J1g, Files on Liquid Glass

/// macOS 26's soft scroll edge, as the kit draws glass offscreen (materials do not render): the content's background
/// almost solid behind the pinned rows (`solid` points from the top, or the bottom), then fading out over `fade`, so
/// what scrolls under the header dims and blurs away rather than meeting a bar's edge.
struct ScrollEdge: View {
    let solid: CGFloat
    var fade: CGFloat = 18
    var bottom = false
    var body: some View {
        let bg = ChatColors.current.terminal, height = solid + fade
        LinearGradient(stops: [.init(color: bg.opacity(0.96), location: 0), .init(color: bg.opacity(0.9), location: solid / height),
                               .init(color: bg.opacity(0), location: 1)],
                       startPoint: bottom ? .bottom : .top, endPoint: bottom ? .top : .bottom)
            .frame(height: height).allowsHitTesting(false)
            .frame(maxHeight: .infinity, alignment: bottom ? .bottom : .top)
    }
}

/// Today's three bars (the header, the column and preview headers, each with its fill and rule; the transfer and the
/// footer as bars) beside the proposal: one glass band, at rest and with the list and the code scrolled under it.
struct FilesGlassBoard: View {
    var body: some View {
        let colors = ChatColors.current
        VStack(alignment: .leading, spacing: 28) {
            HStack(alignment: .top, spacing: 28) {
                tile("Today", "Three opaque bands with hard edges: the header, then the list's and the preview's own header rows; the transfer and the count are bars too.") {
                    FilesModes.window(tab: "Theme/Palette.swift", segment: .files, width: 1000, height: 560) { FilesTab() }
                }
                tile("Proposed, at rest", "One band: the header and the pinned column headers float on the content, no fills or rules; the transfer is a glass capsule.") {
                    FilesModes.window(tab: "Theme/Palette.swift", segment: .files, width: 1000, height: 560, floating: true) {
                        FilesTab(floating: true)
                    }
                }
            }
            tile("Proposed, scrolled", "The rows and the code pass under the band and fade into its soft edge, as in Finder and Xcode on macOS 26.") {
                FilesModes.window(tab: "Theme/Palette.swift", segment: .files, width: 1000, height: 560, floating: true) {
                    FilesTab(floating: true, scrolled: 46)
                }
            }
        }
        .padding(32)
        .background(colors.terminal.opacity(0.6), in: RoundedRectangle(cornerRadius: 16, style: .continuous))
    }

    private func tile(_ title: String, _ note: String, @ViewBuilder _ content: () -> some View) -> some View {
        let colors = ChatColors.current
        return VStack(alignment: .leading, spacing: 10) {
            VStack(alignment: .leading, spacing: 3) {
                Text(title).font(.system(size: 14, weight: .semibold)).foregroundStyle(colors.ink)
                Text(note).font(.system(size: 12)).foregroundStyle(colors.muted)
                    .lineLimit(2, reservesSpace: true).frame(maxWidth: 900, alignment: .leading)
            }
            content()
        }
        .fixedSize()
    }
}
