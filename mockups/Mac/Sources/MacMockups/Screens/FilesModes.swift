import AppKit
import SwiftUI

// Files mode's two tabs, Files and Commits, as the Mac app draws them, the sidebar hidden. Files (FilesView, FilesHeader,
// FilesOutline, FilePreviewPane, FileTextPreview, FileTransferRows): the files header over a list | detail split, the list
// 35% of it (FilesView.layout). On Liquid Glass there are no bars: the header sits on the content's own ground, its controls
// on their glass, and the rows fade in under it (FilesScrollEdge); flat (`--flat`), fills and rules. Commits is
// `WideScreen` (GitDirections.swift) over `history`. Fictional repository: `app` (in ~/src) on `dark-mode`; its working tree has
// Sources/Theme/Palette.swift, Sources/Views/Sidebar.swift and docs/theming.md modified, and Sources/Theme/Contrast.swift
// untracked.

enum FilesModes {
    static let screens: [Screen] = [
        Screen("J1-files", group: "files", "Files: the tree with columns, a file's preview, a transfer") {
            // FilesTab.tabName: a file's parent folder and its name.
            window(tab: "Theme/Palette.swift") { FilesTab() }
        },
        Screen("J2-editing", group: "files", "Files: editing the previewed file, unsaved") {
            window(tab: "Theme/Palette.swift") { FilesTab(transferring: false, editing: true) }
        },
        Screen("J3-commits", group: "files", "Commits: the history, a commit unfolded in it with its files in columns") {
            commits(open: 1)
        },
        Screen("J3b-commits-uncommitted", group: "files", "Commits: what is not committed, over the history") {
            commits(open: 0)
        },
    ]

    /// Commits over a fictional history, as wide as `WideScreen` draws it.
    @MainActor static func commits(open: Int) -> some View {
        DispatchWindow(width: 1180, height: 780, sidebar: nil) {
            Pane(strip: StripModel(tabs: [
                TabItem(title: open == 0 ? "Commits dark-mode" : history[open].title, shortcut: 1, selected: true),
                TabItem(title: "Theme contrast", activity: .finished, shortcut: 2),
            ], mode: .files, titleRow: true, modeSymbol: "scroll")) {
                WideScreen(open: open, code: false, history: history, place: ("app", "dark-mode"), base: "5f0c9e2")
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                    .background(ChatColors.current.terminal)
            }
        }
    }

    static let history: [Repo.Commit] = {
        func file(_ path: String, _ letter: String, _ added: Int, _ removed: Int) -> Repo.File { Repo.File(path: path, letter: letter, added: added, removed: removed) }
        func commit(_ id: String, _ hours: Double, _ title: String, _ files: [Repo.File], message: String = "", main: Bool = false) -> Repo.Commit {
            Repo.Commit(id: id, title: title, message: message, date: Date(timeIntervalSinceNow: -hours * 3600), files: files, main: main)
        }
        return [
            commit("", 0, "Not committed", [file("Sources/Theme/Palette.swift", "M", 4, 2), file("Sources/Theme/Contrast.swift", "U", 27, 0),
                                            file("Sources/Views/Sidebar.swift", "M", 6, 1), file("docs/theming.md", "M", 3, 0)]),
            commit("a41c7d9", 0.6, "Theme: high-contrast sidebar rows",
                   [file("Sources/Theme/Palette.swift", "M", 18, 6), file("Sources/Theme/SidebarColors.swift", "A", 41, 0),
                    file("Sources/Views/Sidebar.swift", "M", 22, 9), file("Sources/Views/SidebarRow.swift", "M", 14, 11),
                    file("Sources/Views/HostDisc.swift", "M", 7, 3), file("Tests/Theme/ContrastTests.swift", "A", 52, 0),
                    file("Tests/Theme/PaletteTests.swift", "M", 9, 2), file("docs/theming.md", "M", 12, 4)],
                   message: "Selected and unread rows keep 4.5:1 on every scheme: the palette names a colour for each role, and the sidebar asks for the role rather than a grey of its own."),
            commit("0d92be4", 2, "Palette: name colours by role", [file("Sources/Theme/Palette.swift", "M", 310, 120)]),
            commit("c7735fa", 29, "Sidebar: host discs in group headings", [file("Sources/Views/HostDisc.swift", "A", 88, 0)]),
            commit("e18ab06", 50, "Theme: start the dark mode", [file("Sources/Theme/Palette.swift", "A", 640, 12)]),
            commit("5f0c9e2", 53, "Billing: round once, half-even", [file("Sources/Billing/Invoice.swift", "M", 31, 44)], main: true),
            commit("b6643d1", 56, "Docs: theming guide", [file("docs/theming.md", "A", 190, 0)], main: true),
            commit("72ae0f5", 60, "Billing: invoice totals in minor units", [file("Sources/Billing/Invoice.swift", "M", 420, 310)], main: true),
            commit("19c5d88", 120, "Files: drop folders onto hosts", [file("Sources/Files/Drop.swift", "A", 1400, 90)], main: true),
            commit("d3f7a20", 146, "Tests: cover the empty invoice", [file("Tests/Billing/InvoiceTests.swift", "M", 36, 0)], main: true),
            commit("8810bce", 190, "Settings: one page per topic", [file("Sources/Views/Settings.swift", "M", 900, 870)], main: true),
            commit("4be6e17", 215, "Hosts: reconnect when the network returns", [file("Sources/Hosts/Link.swift", "M", 130, 41)], main: true),
        ]
    }()

    @MainActor static func window<Content: View>(tab: String,
                                                 width: CGFloat = 1180, height: CGFloat = 780,
                                                 @ViewBuilder content: () -> Content) -> some View {
        DispatchWindow(width: width, height: height, sidebar: nil) {
            Pane(strip: StripModel(tabs: [
                TabItem(title: tab, shortcut: 1, selected: true),
                TabItem(title: "Theme contrast", activity: .finished, shortcut: 2),
            ], mode: .files, titleRow: true, modeSymbol: "folder")) {
                VStack(spacing: 0) {
                    FilesHeader()
                    content().frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                        .overlay(alignment: .top) { ScrollEdge() }
                }
                .background(ChatColors.current.terminal)
            }
        }
    }
}

// MARK: Shared

@MainActor private var p: SidebarPalette { Chrome.palette }
@MainActor private var t: AppTypography { Mock.typography }
@MainActor private var theme: ChatColors { ChatColors.current }
/// Selected rows everywhere: the ink at 8% (FilesOutlineStyle.wash).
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

/// Files' header (FilesHeader): the tab's name, where you are (crumbs and the follow link) and the views toggle on its
/// glass pill. A list's search is with the list. The files tabs are the strip's mode button's.
struct FilesHeader: View {
    /// FilesHeader.height: expanded(34).
    static var height: CGFloat { t.expanded(34) }
    var body: some View {
        HStack(spacing: 12) {
            // FilesHeader.tabName: the tab's glyph in the accent and its name in semibold ink.
            HStack(spacing: 5) {
                Image(systemName: "folder").font(t.symbol(.caption)).foregroundStyle(p.accent)
                Text("Files").foregroundStyle(p.ink)
            }
            .font(t.font(.label, weight: .semibold)).fixedSize()
            HStack(spacing: 6) {
                Crumbs()
                // followToggle: lit while the view follows the shell's cd (FilesSession.followsShell, the default).
                HeaderButton(symbol: "link", on: true)
            }
            Spacer(minLength: 0)
            // FilesViewsToggle: one view, or the list and its detail; lit while one shows.
            HeaderButton(symbol: "arrow.up.left.and.arrow.down.right").modifier(GlassControlGroup())
        }
        .padding(.horizontal, 12)
        .frame(height: Self.height)
        .font(t.font(.label)).foregroundStyle(p.muted)
        .background(Mock.glass ? Color.clear : Chrome.window)
        .overlay(alignment: .bottom) { if !Mock.glass { p.separator.frame(height: 1) } }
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

/// FilesSplit at FilesView.layout's widths: the list 35% of the view, 320 to 520, its 1-point `Chrome.border` inside the
/// detail; one view under 900.
struct FilesSplit<List: View, Detail: View>: View {
    @ViewBuilder let list: List
    @ViewBuilder let detail: Detail
    var body: some View {
        GeometryReader { geometry in
            let width = geometry.size.width
            let preview: CGFloat? = width < 900 ? nil : width - min(max((width * 0.35).rounded(), 320), 520)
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
            if added > 0 || totals { Text("+\(added)").foregroundStyle(Chrome.content.green) }
            if removed > 0 || totals { Text("−\(removed)").foregroundStyle(Chrome.content.isDark ? Color(hex: 0xeca19a) : Color(hex: 0xab2f3a)) }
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

// MARK: Files

struct FileNode {
    let name: String
    var depth = 0
    var folder = false
    var open = false
    var modified = ""
    var size = ""
    var selected = false
}

struct FilesTab: View {
    /// ~/src/app with Sources and Sources/Theme open; ages as FilesFormatting.age ("6m", "2h", "13d"), sizes as
    /// FilesFormatting.size, folders "—".
    var nodes = Self.tree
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
    /// The preview's editor (FileEditorView): the header with the unsaved dot, Cancel, Save and Done.
    var editing = false
    var body: some View { barsBody }

    /// FilesColumns.shown: a list this narrow hides Size; its sorts stay in the menu at the end.
    static func showsSize(_ width: CGFloat) -> Bool { width >= t.expanded(460) }

    /// FilesColumnHeader: Name, hidden files' eye (lit while they show) and the search, then the sorts.
    private func columnHeader(size: Bool) -> some View {
        HStack(spacing: 0) {
            HStack(spacing: 2) {
                Text("Name")
                Spacer(minLength: 4)
                HeaderButton(symbol: "eye", on: true)
                HeaderButton(symbol: "magnifyingglass")
            }
            Text("Modified").frame(width: t.expanded(64), alignment: .trailing)
            if size { Text("Size").frame(width: t.expanded(72), alignment: .trailing) }
            else { Image(systemName: "arrow.up.arrow.down").font(t.symbol(.caption)).foregroundStyle(p.muted).frame(width: t.expanded(26), alignment: .trailing) }
        }
        .font(t.font(.caption)).foregroundStyle(p.detail)
        .padding(.leading, 14).padding(.trailing, 12)
        .frame(height: Self.headerHeight + 1)
        .overlay(alignment: .bottom) { if !Mock.glass { p.separator.frame(height: 1) } }
    }

    /// FilePreviewDetail.header: the name (a dot after it while edits are unsaved), Copy path, the view options, the meta
    /// (FilesFormatting.meta), and at the end the pencil, or while editing Done, Cancel and Save in its place with something to save.
    private var previewTitle: some View {
        HStack(spacing: 10) {
            HStack(spacing: 7) {
                Text("Palette.swift").font(t.font(.content)).foregroundStyle(theme.ink).lineLimit(1)
                if editing { Circle().fill(Chrome.accent).frame(width: 7, height: 7) }
            }
            .layoutPriority(1)
            IconButton { Image(systemName: "doc.on.doc").font(.system(size: 11)) }
            IconButton { Image(systemName: "ellipsis").font(.system(size: 11)) }
            Text(editing ? "Edited" : "572 B · modified 6m ago").font(t.font(.body)).foregroundStyle(theme.muted).lineLimit(1)
                .frame(maxWidth: .infinity, alignment: .leading)
            if editing {
                word("Cancel", ink: theme.ink)
                word("Save", ink: theme.terminal, fill: theme.accent)
            } else {
                IconButton { Image(systemName: "pencil").font(.system(size: 12)) }
            }
        }
        .padding(.horizontal, 14)
        .frame(height: Self.headerHeight)
    }

    private func word(_ title: String, ink: Color, fill: Color? = nil) -> some View {
        Text(title).font(t.font(.body, weight: .semibold)).foregroundStyle(ink).fixedSize()
            .padding(.horizontal, 9).frame(height: 22)
            .background { if Mock.glass { GlassCapsule(fill: fill ?? GlassTone.track) } else { RoundedRectangle(cornerRadius: 5).fill(fill ?? p.control) } }
    }

    private var barsBody: some View {
        FilesSplit {
            GeometryReader { list in
            let size = Self.showsSize(list.size.width)
            VStack(spacing: 0) {
                columnHeader(size: size)
                ForEach(Array(nodes.enumerated()), id: \.offset) { _, node in row(node, size: size) }
                Spacer(minLength: 0)
                if transferring { transfer }
                // FilesFooter: the root level's entries and the selected rows, expanded(24) tall; on glass on
                // the list's own ground.
                HStack(spacing: 0) {
                    Text("7 items · 1 selected")
                    Spacer(minLength: 12)
                }
                .lineLimit(1)
                .padding(.leading, 14).padding(.trailing, 12)
                .frame(height: t.expanded(24))
                .font(t.font(.caption)).foregroundStyle(p.detail)
                .background(Mock.glass ? Color.clear : Chrome.window)
                .overlay(alignment: .top) { if !Mock.glass { p.separator.frame(height: 1) } }
            }
            }
        } detail: {
            VStack(spacing: 0) {
                previewTitle
                if Mock.glass { Color.clear.frame(height: 1) } else { theme.border.frame(height: 1) }
                SourcePreview(lines: editing ? Self.edited : Self.palette, caret: editing ? 21 : nil)
            }
        }
    }

    /// FilesColumns.headerHeight: max(40, expanded(34)), rounded.
    static var headerHeight: CGFloat { max(40, t.expanded(34)).rounded() }

    /// FilesOutlineView's row: the native disclosure at 14 − 3 + level × indent, the name cell at 14 + level × indent +
    /// (indent − 3); in it the icon (expanded(14), the symbol at 86%) and 7 on the name (its label 2 in); Modified and
    /// Size right-aligned (FilesOutlineStyle's fonts and inks).
    func row(_ node: FileNode, size: Bool) -> some View {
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
                    Text(node.name).font(t.font(.content)).foregroundStyle(node.selected ? p.ink : p.secondary)
                        .lineLimit(1).padding(.leading, 7 + 2)
                }
                .padding(.leading, 14 + level * indent + indent - 3)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            Group {
                Text(node.modified).frame(width: t.expanded(64), alignment: .trailing)
                if size { Text(node.size).frame(width: t.expanded(72), alignment: .trailing) }
                else { Color.clear.frame(width: t.expanded(26), height: 1) }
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
            Text("31 of 48 MB").foregroundStyle(p.muted).lineLimit(1)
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
        .background {
            // On glass a rounded panel over the list's foot, flat a bar with a rule.
            if Mock.glass {
                let shape = RoundedRectangle(cornerRadius: 14, style: .continuous)
                shape.fill(GlassTone.track).overlay(shape.strokeBorder(GlassTone.trackEdge, lineWidth: 0.5))
                    .shadow(color: GlassTone.shadow, radius: 2, y: 1)
            } else {
                p.window.overlay(alignment: .top) { p.separator.frame(height: 1) }
            }
        }
        .padding(.horizontal, Mock.glass ? 8 : 0).padding(.vertical, Mock.glass ? 3 : 0)
    }

    /// Palette.swift being edited: the high palette's details a step stronger.
    static let edited: [Code] = palette.enumerated().map { index, line in
        index == 20 ? Code(pl("        detail: .primary."), fn("opacity"), pl("("), nu("0.85"), pl("),")) : line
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
    /// The line the editor's caret ends.
    var caret: Int?
    var body: some View {
        let gutter = CGFloat(max(2, String(lines.count).count)) * CodeMetrics.digitWidth
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(lines.enumerated()), id: \.offset) { index, line in
                HStack(alignment: .top, spacing: 0) {
                    Text("\(index + 1)").foregroundStyle(theme.muted)
                        .frame(width: gutter, alignment: .trailing)
                        .padding(.trailing, 10 + 14)
                    line.text.lineLimit(1).fixedSize()
                    if caret == index + 1 { Rectangle().fill(Chrome.accent).frame(width: 2, height: CodeMetrics.lineHeight) }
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

/// FilesScrollEdge: on glass the first rows fade in under the header.
struct ScrollEdge: View {
    var body: some View {
        if Mock.glass {
            LinearGradient(colors: [theme.terminal.opacity(0.9), theme.terminal.opacity(0)], startPoint: .top, endPoint: .bottom)
                .frame(height: 10).allowsHitTesting(false)
        }
    }
}
