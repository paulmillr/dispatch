import DispatchCore
import SwiftUI
import UniformTypeIdentifiers

/// The 34 pt bar over the tab (F2a, F4a), laid out the same on every tab: the tab's name, where you are, and at the
/// trailing end the Single view toggle (where two views fit: one view or both). What acts on a list is with the list:
/// Files' search and hidden files in its column header, Commits' search and filter in its footer. The mode's label keeps its width drilled or not (`FilesBackButton.label`).
/// Where you are is the path as crumbs on Files (a right click offering Finder's folder menu and, in
/// another folder, following the shell again; the host first), and on Commits the repository and its branch. The Files tab shows nothing of git. The
/// files tabs are not here: the strip's mode button names the one shown and its menu switches (and ⌃⌘1–4).
/// On one column with a row's detail in the list's place (`FilesSession.drilled`) the name is a button back to the list
/// and the trail to what is open follows it (Commits: the repository, the commit, its file), and ↑ ↓ step to the next
/// commit or file. A file opened from Files has the preview's bar in the header's place, with the same crumbs.
struct FilesHeader: View {
    @Bindable var session: FilesSession
    let root: String?
    @Environment(\.appTypography) private var typography
    @Environment(\.chatTheme) private var theme
    /// Room for the floating mode switch over the header's trailing end.
    @Environment(\.filesHeaderAccessory) private var accessory
    private var glass: Bool { LiquidGlassStore.shared.active }
    @State private var infoShown = false
    /// The bar's height.
    static func height(_ typography: AppTypography) -> CGFloat { typography.expanded(34) }

    var body: some View {
        let palette = Chrome.palette
        HStack(spacing: 12) {
            tabName.layoutPriority(1)
            // Where you are: the crumbs fold and clip rather than push the controls out.
            Group {
                if session.drilled {
                    opened
                } else if session.tab == .files {
                    if let root { FilesCrumbs(session: session, folder: root) { session.pin($0) } }
                } else {
                    repositoryLine
                }
            }
            .frame(minWidth: 0, alignment: .leading)
            .clipped()
            .layoutPriority(0.5)
            if session.tab == .files, session.source?.readOnly == true { FilesReadOnlyTag() }
            // Why cd Here typed nothing: here, so it shows whichever pane is shown or hidden.
            if let notice = FilesTerminalNotices.shared.notice(for: session.id) {
                Text(verbatim: notice)
                    .font(typography, .body)
                    .foregroundStyle(theme.yellow)
                    .lineLimit(1)
                    .fixedSize()
                    .transition(.opacity)
                    .accessibilityIdentifier("files-notice")
            }
            Spacer(minLength: 0)
            if session.drilled, session.tab != .files {
                HStack(spacing: 4) {
                    stepButton(-1)
                    stepButton(1)
                    if let file = GitOpenedFile(session) {
                        FileInfoButton(shown: $infoShown) { GitFileInfo(session: session, file: file) }
                    }
                }
                .layoutPriority(1)
            }
            // Nothing to switch where two views do not fit. With a detail in the list's place the way back leads to it.
            if session.canShowBoth, !session.drilled { FilesViewsToggle(session: session).layoutPriority(1) }
            if let accessory { accessory.fixedSize().layoutPriority(1) }
        }
        .padding(.leading, 12)
        .padding(.trailing, 12)
        .frame(height: Self.height(typography))
        .frame(maxWidth: .infinity)
        .font(typography, .label)
        .foregroundStyle(palette.muted)
        // On glass there is no bar: the header sits on the content's own background, its way back on its glass, and
        // the list and preview fade in under it (FilesScrollEdge), as macOS 26 draws a toolbar over content. The flat
        // bar keeps its fill and rule.
        .background(glass ? Color.clear : Chrome.window)
        .overlay(alignment: .bottom) { if !glass { palette.separator.frame(height: 1) } }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("files-header")
    }

    /// The files tab's name as the header leads with it.
    static func title(_ tab: FilesTab) -> String {
        switch tab {
        case .files: "Files"
        case .commits: "Commits"
        }
    }

    // MARK: Tab, back, opened

    /// The tab's name; on one column with a detail shown, a button back to the list: "‹", the tab's glyph, its name.
    /// The mode's label (its glyph and name), the way back once drilled: as wide either way (`FilesBackButton.label`).
    @ViewBuilder private var tabName: some View {
        if session.drilled {
            FilesBackButton(session: session)
        } else {
            FilesBackButton.label(session.tab, typography: typography, back: false)
                .fixedSize()
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(Self.title(session.tab))
                .accessibilityAddTraits(.isHeader)
                .accessibilityIdentifier("files-tab-title")
        }
    }

    /// Commits on one column: where the detail in the log's place is, each step before it a way back there: the
    /// repository, the commit, the commit's file and its counts, then beside the arrows where it is among the files. That
    /// gives way first where they do not fit, then the repository, then the file's name is cut in its middle.
    /// (Files' opened file has its own bar, `FilePreviewPane`, with the same crumbs as the list.)
    private var opened: some View {
        let file = GitOpenedFile(session)
        return ViewThatFits(in: .horizontal) {
            openedTrail(file, repository: true, position: true)
            openedTrail(file, repository: true)
            openedTrail(file, repository: false)
        }
        .font(typography, .label)
        .lineLimit(1)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("files-trail")
    }

    @ViewBuilder private func openedTrail(_ file: GitOpenedFile?, repository: Bool, position: Bool = false) -> some View {
        let palette = Chrome.palette
        HStack(spacing: 6) {
            if repository, let root = session.git.repository?.root {
                Button { session.showList() } label: {
                    Text(verbatim: FilesPath.name(root)).foregroundStyle(palette.sidebarDetail)
                }
                .buttonStyle(.plain)
                .fixedSize()
                .help("Back to the commits · \(root)")
                .accessibilityIdentifier("files-trail-repository")
                trailSeparator
            }
            let shown = GitCommitsText.selected(session)
            let name = session.showsUncommitted ? "Uncommitted changes" : shown?.short ?? ""
            if session.drilledFile {
                Button {
                    session.goBack()
                    session.focusRequest = System.uuid()
                } label: { Text(verbatim: name).foregroundStyle(palette.sidebarDetail) }
                    .buttonStyle(.plain)
                    .fixedSize()
                    .help("Back to \(shown?.subject ?? "the uncommitted changes") · esc")
                    .accessibilityIdentifier("files-trail-commit")
                trailSeparator
            } else {
                Text(verbatim: name)
                    .foregroundStyle(palette.ink)
                    .help(shown?.subject ?? name)
                    .accessibilityIdentifier("files-opened")
            }
            if let file {
                Text(verbatim: FilesPath.name(file.change.path))
                    .foregroundStyle(palette.ink)
                    .truncationMode(.middle)
                    .help(file.change.path)
                    .contextMenu { Button("Copy Path") { GitPasteboard.copy(file.change.path) } }
                    .accessibilityIdentifier("files-opened")
                file.counts(session).font(typography, .body).padding(.leading, 2)
                if position, file.count > 1 {
                    Spacer(minLength: 8)
                    Text(verbatim: "\(file.index + 1)/\(file.count)")
                        .font(typography, .caption)
                        .monospacedDigit()
                        .foregroundStyle(palette.detail)
                        .fixedSize()
                        .accessibilityLabel("\(file.index + 1) of \(file.count)")
                        .accessibilityIdentifier("files-opened-position")
                }
            }
        }
    }

    private var trailSeparator: some View {
        Text("/").foregroundStyle(Chrome.palette.faint).accessibilityHidden(true)
    }

    /// ↑ or ↓ on one column: the previous or next change or commit, in the list's order.
    private func stepButton(_ delta: Int) -> some View {
        let noun = session.drilledFile ? "file" : "commit"
        return Button { session.step(by: delta) } label: {
            Image(systemName: delta < 0 ? "chevron.up" : "chevron.down")
                .font(.system(size: 11)).frame(width: 14, height: 14)
        }
        .buttonStyle(FilePreviewIconButtonStyle(on: false))
        .help(delta < 0 ? "Previous \(noun)" : "Next \(noun)")
        .accessibilityLabel(delta < 0 ? "Previous \(noun)" : "Next \(noun)")
        .accessibilityIdentifier(delta < 0 ? "files-step-previous" : "files-step-next")
    }

    // MARK: Place

    /// "main · 2 ahead of origin/main · 4 files uncommitted · Commits ⌃⌘4".
    /// Commits' place: the repository's name, its branch and how far it is from its upstream. No host and
    /// no path: on these tabs neither changes what they show, and the crumbs' clicks are the Files tab's.
    private var repositoryLine: some View {
        let palette = Chrome.palette
        let name = session.git.repository.map { FilesPath.name($0.root) } ?? ""
        let status = session.git.repository == nil ? nil : session.status
        return HStack(spacing: 6) {
            Text(verbatim: name).foregroundStyle(palette.secondary)
            if let status {
                Image(systemName: "arrow.triangle.branch")
                    .font(typography.symbol(.caption))
                    .foregroundStyle(palette.faint)
                Text(verbatim: GitChangesText.branch(status)).truncationMode(.middle)
                if status.ahead > 0 { Text(verbatim: "↑\(status.ahead)").foregroundStyle(palette.green) }
                if status.behind > 0 { Text(verbatim: "↓\(status.behind)").foregroundStyle(palette.warning) }
            }
        }
        .font(typography, .label)
        .lineLimit(1)
        .help(session.git.repository?.root ?? "")
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Self.repositoryLabel(name: name, status: status))
        .accessibilityIdentifier("files-location")
    }

    /// "api · main · 2 ahead of origin/main", as VoiceOver reads the repository line.
    static func repositoryLabel(name: String, status: GitStatus?) -> String {
        ([name] + (status.map { [branchHelp($0)] } ?? [])).joined(separator: " · ")
    }

    static func branchHelp(_ status: GitStatus) -> String {
        var parts = [GitChangesText.branch(status)]
        if let upstream = status.upstream {
            let moves = [status.ahead > 0 ? "\(status.ahead) ahead" : nil, status.behind > 0 ? "\(status.behind) behind" : nil]
                .compactMap { $0 }
            parts.append(moves.isEmpty ? "up to date with \(upstream)" : moves.joined(separator: ", ") + " of \(upstream)")
        }
        return parts.joined(separator: " · ")
    }

    /// A folder's name in the title menu; "/" is this Mac's startup disk, or the host.
    static func menuTitle(_ folder: String, local: Bool, host: String?) -> String {
        guard folder == "/" else { return FilesPath.name(folder) }
        return local ? FileManager.default.displayName(atPath: "/") : host ?? "/"
    }

    /// Finder's own icon on this Mac; on a host, a folder, the home folder or the disk drawn as Finder does.
    /// Generic icons only, on this Mac as on a host: SwiftUI builds a context menu's items with the view, so every
    /// header update would otherwise ask the file system about each folder above the shown one, once per crumb
    /// (`NSWorkspace.icon(forFile:)` reads the folder and can trip the privacy prompts of protected ones).
    static func menuIcon(_ folder: String, local: Bool, home: String?) -> NSImage {
        let image: NSImage
        if local, folder != "/", folder != home.map(FilesPath.normalized) {
            image = NSWorkspace.shared.icon(for: .folder)
        } else {
            let symbol = folder == "/" ? (local ? "internaldrive" : "externaldrive") : folder == home.map(FilesPath.normalized) ? "house" : "folder"
            image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil) ?? NSImage()
        }
        let sized = image.copy() as? NSImage ?? image
        sized.size = NSSize(width: 16, height: 16)
        return sized
    }

}

/// A folder's path as crumbs, each a way to that folder and with Finder's folder menu on a right click: the folder the
/// list shows, in the files header, and with `leadsToFile` the opened file's, before its name in the bar that takes the
/// header's place on one column (`FilePreviewPane`).
struct FilesCrumbs: View {
    let session: FilesSession
    let folder: String
    var leadsToFile = false
    let open: (String) -> Void
    @Environment(\.appTypography) private var typography
    @Environment(\.chatTheme) private var theme

    private var spoken: String { FilesPath.crumbLine(root: folder, home: session.home, host: session.hostLabel) }
    private var identifier: String { leadsToFile ? "file-preview-location" : "files-crumbs" }

    var body: some View {
        let all = session.crumbs(root: folder)
        // Long paths keep their first crumb and as many of the last as fit; the middle folds into "…".
        ViewThatFits(in: .horizontal) {
            row(all, keepingLast: nil)
            ForEach([4, 3, 2, 1], id: \.self) { last in
                if all.count > last + 1 { row(all, keepingLast: last) }
            }
            row(all, keepingLast: 0)
            // Too narrow even for "… / api": the folder's name alone, else nothing, rather than a row clipped to a dot.
            if let last = all.last, !leadsToFile {
                Text(verbatim: last.title)
                    .foregroundStyle(Chrome.palette.secondary)
                    .lineLimit(1)
                    .fixedSize()
                    .help(last.path)
                    .accessibilityLabel(spoken)
                    .accessibilityIdentifier(identifier)
            }
            Color.clear.frame(width: 0, height: 0)
        }
        .font(typography, .label)
    }

    private func row(_ all: [FilesCrumb], keepingLast last: Int?) -> some View {
        let palette = Chrome.palette
        // (index in `all`, crumb); nil marks the fold.
        var shown: [(Int, FilesCrumb)?] = Array(all.enumerated()).map { $0 }
        if let last, all.count > last + 1 {
            shown = last == 0 ? [nil, (all.count - 1, all[all.count - 1])]
                : [(0, all[0]), nil] + all.indices.suffix(last).map { ($0, all[$0]) }
        }
        return HStack(spacing: 6) {
            if let host = session.hostLabel {
                Text(host).foregroundStyle(theme.blue)
                Text(":").foregroundStyle(palette.faint)
            }
            ForEach(Array(shown.enumerated()), id: \.offset) { position, item in
                // No separator after the file system root's own "/".
                if position > 0, shown[position - 1]?.1.title != "/" {
                    Text("/").foregroundStyle(palette.faint)
                }
                if let item {
                    let index = item.0, crumb = item.1
                    let current = index == all.count - 1 && !leadsToFile
                    Button { open(crumb.path) } label: {
                        Text(verbatim: TextRendering.visible(crumb.title)).foregroundStyle(current ? palette.secondary : palette.sidebarDetail)
                    }
                    .buttonStyle(.plain)
                    .help(current ? "\(crumb.path) · shown" : "Show \(crumb.path)")
                    .contextMenu { menu(crumb.path) }
                    .accessibilityIdentifier("files-crumb-\(index)")
                } else {
                    // The folded folders, as Finder's title menu lists a window's enclosing folders.
                    let folded = all.filter { crumb in !shown.contains { $0?.1.path == crumb.path } }
                    Menu {
                        ForEach(folded.reversed(), id: \.path) { crumb in
                            Button(crumb.title) { open(crumb.path) }
                        }
                    } label: {
                        Text("…").foregroundStyle(palette.sidebarDetail)
                    }
                    .menuStyle(.borderlessButton)
                    .menuIndicator(.hidden)
                    .fixedSize()
                    .help("Folders in between")
                    .accessibilityIdentifier("files-crumb-folded")
                }
            }
            if leadsToFile, all.last?.title != "/" { Text("/").foregroundStyle(palette.faint).padding(.trailing, 6) }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(spoken)
        .accessibilityIdentifier(identifier)
        .lineLimit(1)
        .fixedSize()
    }

    /// A crumb's right click, as Finder's title menu: the shown folder, then each one enclosing it down to "/", each
    /// with its icon (choosing one shows it); then copy, reveal in Finder (this Mac) and cd for the crumb clicked.
    @ViewBuilder private func menu(_ path: String) -> some View {
        let local = session.source?.endpoint.isLocal == true
        ForEach(FilesPath.ancestors(folder), id: \.self) { enclosing in
            Button {
                if enclosing != folder || leadsToFile { open(enclosing) }
            } label: {
                Label { Text(FilesHeader.menuTitle(enclosing, local: local, host: session.hostLabel)) } icon: {
                    Image(nsImage: FilesHeader.menuIcon(enclosing, local: local, home: session.home))
                }
            }
        }
        Divider()
        // The way back from a folder chosen here to wherever the shell goes.
        if !session.followsShell { Button("Follow the Shell’s Folder") { session.followShell() } }
        Button("Copy Path") {
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(path, forType: .string)
        }
        if local {
            Button("Reveal in Finder") { NSWorkspace.shared.selectFile(nil, inFileViewerRootedAtPath: path) }
        }
        Button("cd Here") { _ = TerminalRuntime.shared.files.changeDirectory(session.id, to: path) }
    }
}

/// A list's search, with its list: Files' in the column header, Commits' in the footer. Its glyph until clicked or ⌘F,
/// then the field, which folds back once it is empty and loses the keyboard.
struct FilesSearchSlot: View {
    @Bindable var session: FilesSession
    /// The tab whose list this is.
    let tab: FilesTab
    @Environment(\.appTypography) private var typography
    @FocusState private var focused: Bool
    @State private var searching = false

    private var text: String { tab == .files ? session.filter : session.logFilter }

    var body: some View {
        Group {
            if searching || !text.isEmpty {
                if tab == .files { filterField }
                else { GitCommitsFilterField(session: session, focusOnAppear: searching, fold: { searching = false }) }
            } else {
                button
            }
        }
        .onChange(of: session.findRequest) { _, _ in find() }
        .onChange(of: focused) { _, focused in
            if !focused, text.isEmpty { searching = false }
        }
        .onChange(of: text) { _, text in
            if text.isEmpty, !focused { searching = false }
        }
    }

    /// ⌘F goes to the preview's find while the preview has focus and shows text (that pane answers it), and on Commits to
    /// the diff's while the diff has the keyboard (`GitDiffView`); else here. A detail in the list's place gives way to
    /// the log it is searched in; a file there stays, its list being out of sight.
    private func find() {
        guard session.tab == tab else { return }
        if tab == .files {
            if session.drilled || (session.previewFocused && session.preview?.findable == true) { return }
        } else {
            if session.diffFocused { return }
            if session.drilled { session.narrowDetail = false }
        }
        open()
    }

    /// The field mounts in this turn and takes focus in the next, once it is in the window.
    private func open() {
        searching = true
        DispatchQueue.main.async { focused = true }
    }

    private var button: some View {
        Button(action: open) {
            Image(systemName: "magnifyingglass")
                .font(typography.symbol(.body))
                .frame(minWidth: typography.expanded(22), minHeight: typography.expanded(22))
                .contentShape(Rectangle())
        }
        .buttonStyle(FilesHeaderButtonStyle())
        .help(tab == .files ? "Filter by name · ⌘F" : "Search messages and authors · ⌘F")
        .accessibilityLabel(tab == .files ? "Filter" : "Search")
        .accessibilityIdentifier("files-search")
    }

    private var filterField: some View {
        let palette = Chrome.palette
        return HStack(spacing: 6) {
            Image(systemName: "magnifyingglass").font(typography.symbol(.caption))
            TextField("Filter", text: $session.filter, prompt: Text("Filter").foregroundStyle(palette.detail))
                .textFieldStyle(.plain)
                .foregroundStyle(palette.ink)
                .focused($focused)
                .onSubmit { session.focusRequest = System.uuid() }
                .onExitCommand {
                    session.filter = ""
                    searching = false
                    session.focusRequest = System.uuid()
                }
                .onKeyPress(.downArrow) {
                    session.focusRequest = System.uuid()
                    return .handled
                }
                .accessibilityIdentifier("files-filter")
            if !session.filter.isEmpty {
                Button { session.filter = "" } label: { Image(systemName: "xmark.circle.fill") }
                    .buttonStyle(.plain)
                    .help("Clear the search · esc")
                    .accessibilityIdentifier("files-filter-clear")
            }
        }
        .modifier(FilesSearchWell(minimum: 96))
        .help("Filter this folder’s list by name · ⌘F")
    }
}

/// The search field's well, the same over both lists.
struct FilesSearchWell: ViewModifier {
    let minimum: CGFloat
    @Environment(\.appTypography) private var typography

    func body(content: Content) -> some View {
        let palette = Chrome.palette, height = typography.expanded(22)
        content
            .font(typography, .label)
            .foregroundStyle(palette.detail)
            .padding(.horizontal, 8)
            .frame(minWidth: typography.expanded(minimum), maxWidth: typography.expanded(170), minHeight: height, maxHeight: height)
            .background(RoundedRectangle(cornerRadius: 5).fill(palette.control))
            .overlay { RoundedRectangle(cornerRadius: 5).strokeBorder(palette.controlBorder) }
    }
}

/// ⌥⌘P: Single view, one view at a time, or the list with its detail (the preview, the commit's
/// detail) beside or under it. Arrows drawn in while one view shows (lit), drawn out while both do, on every tab. In the
/// files header while it shows a list; an opened file's bar has none.
struct FilesViewsToggle: View {
    let session: FilesSession

    var body: some View {
        let single = session.splitNarrow
        let pane = session.tab == .files ? "preview" : "details"
        return Button {
            session.toggleViews()
        } label: {
            // As small and plain as an opened file's buttons (`FilePreviewPane`).
            Image(systemName: single ? "arrow.down.right.and.arrow.up.left" : "arrow.up.left.and.arrow.down.right")
                .font(.system(size: 11)).frame(width: 14, height: 14)
        }
        .buttonStyle(FilePreviewIconButtonStyle(on: single))
        .help("Single view · ⌥⌘P")
        .accessibilityLabel(single ? "Show list and \(pane)" : "Show one view")
        .accessibilityValue(single ? "on" : "off")
        .accessibilityIdentifier("files-views-toggle")
    }
}

/// One column with a detail in the list's place: back to the list ("‹" and the tab's name on a pill), from a commit's
/// file too, where esc goes back to the commit. It leads the files header on Commits, and the preview's own header on Files, which then stands for both.
struct FilesBackButton: View {
    let session: FilesSession
    @Environment(\.appTypography) private var typography

    var body: some View {
        let title = FilesHeader.title(session.tab)
        Button {
            session.showList()
        } label: {
            Self.label(session.tab, typography: typography, back: true)
                .glassSegmentPill(true, fallback: Chrome.palette.selectedControl)
                .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .fixedSize()
        .help("Back to \(title)" + (session.drilledFile ? "" : " · esc"))
        .accessibilityLabel("Back to \(title)")
        .accessibilityIdentifier("files-split-back")
    }

    /// The mode's label: on the list its glyph and name; drilled (`back`), "‹" in the glyph's slot, on the pill. The
    /// slot is one width and the padding the same either way, so the label never changes width and what follows it
    /// never moves; nothing is reserved that isn't drawn. The pill shows only where the label is a button.
    @MainActor static func label(_ tab: FilesTab, typography: AppTypography, back: Bool) -> some View {
        HStack(spacing: 5) {
            Group {
                if back { Image(systemName: "chevron.left").font(typography.symbol(.caption, weight: .bold)) }
                else { Image(systemName: ModeSwitchState.glyph(tab)).font(typography.symbol(.caption)) }
            }
            .frame(width: typography.expanded(14))
            Text(verbatim: FilesHeader.title(tab)).foregroundStyle(Chrome.palette.ink)
        }
        .font(typography, .label, weight: .semibold)
        .foregroundStyle(Chrome.palette.accent)
        .lineLimit(1)
        .padding(.horizontal, 9)
        .frame(height: typography.expanded(22))
    }
}

/// The header's small buttons (`.hb`): muted, lit with a faint wash while on or hovered.
struct FilesHeaderButtonStyle: ButtonStyle {
    var on = false

    func makeBody(configuration: Configuration) -> some View {
        FilesHeaderButton(configuration: configuration, on: on)
    }

    private struct FilesHeaderButton: View {
        let configuration: Configuration
        let on: Bool
        @State private var hovering = false

        var body: some View {
            let palette = Chrome.palette
            // Capsules on a glass pill, as a strip's buttons; rounded squares on the flat bar.
            let fill = on || configuration.isPressed ? palette.ink.opacity(0.06) : hovering ? palette.hover : .clear
            configuration.label
                .foregroundStyle(on ? palette.ink : palette.muted)
                .glassChipBackground(fill)
                .onHover { hovering = $0 }
        }
    }
}

/// The column names over the list (`.cols`); a click sorts by that column, again flips the order. Before them, at the
/// names' end, hidden files and the search.
struct FilesColumnHeader: View {
    let session: FilesSession
    @Environment(\.appTypography) private var typography

    var body: some View {
        let palette = Chrome.palette
        // The outline hides the same columns at the same widths (`FilesColumns.shown`).
        GeometryReader { geometry in
            let shown = FilesColumns.shown(width: geometry.size.width, typography: typography)
            HStack(spacing: 0) {
                HStack(spacing: 2) {
                    column("Name", .name).lineLimit(1)
                    Spacer(minLength: 4)
                    hiddenToggle.layoutPriority(1)
                    FilesSearchSlot(session: session, tab: .files).layoutPriority(1)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                if shown.modified {
                    column("Modified", .modified).frame(width: FilesColumns.modified(typography), alignment: .trailing)
                }
                if shown.size { column("Size", .size).frame(width: FilesColumns.size(typography), alignment: .trailing) }
                // A narrow list hides Size, then Modified: their sorts stay reachable here.
                if !shown.modified || !shown.size { sortMenu(hidden: !shown.modified ? [.modified, .size] : [.size]) }
            }
            .padding(.leading, FilesColumns.leading)
            .padding(.trailing, FilesColumns.trailing)
            .frame(maxHeight: .infinity)
        }
        // Every sort, at any width.
        .contextMenu { sortItems }
        // As tall as the preview's header beside it, its rule included (on glass, the rule's room without the rule).
        .frame(height: FilesColumns.headerHeight(typography) + 1)
        .font(typography, .caption)
        .foregroundStyle(palette.detail)
        .flatHairline(.bottom, color: palette.separator)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("files-columns")
    }

    static func title(_ key: FilesSort) -> String {
        switch key {
        case .name: "Name"
        case .modified: "Modified"
        case .size: "Size"
        }
    }

    /// Lit while the list shows hidden files (dotfiles, ignored folders): this tab's choice, as ⇧⌘. makes it, else
    /// shown (`FilesView.hiddenSetting`).
    private var hiddenToggle: some View {
        let shown = session.showsHidden(default: FilesView.hiddenSetting)
        return Button { session.toggleHidden(settingHidden: FilesView.hiddenSetting) } label: {
            Image(systemName: shown ? "eye" : "eye.slash")
                .font(typography.symbol(.body))
                .frame(minWidth: typography.expanded(22), minHeight: typography.expanded(22))
                .contentShape(Rectangle())
        }
        .buttonStyle(FilesHeaderButtonStyle(on: shown))
        .help(shown ? "Hide hidden files · ⇧⌘." : "Show hidden files · ⇧⌘.")
        .accessibilityLabel("Show hidden files")
        .accessibilityValue(shown ? "On" : "Off")
        .accessibilityIdentifier("files-show-hidden")
    }

    /// Name, Modified and Size; the current one marked with its direction. Choosing it again flips the order, as a
    /// column's click does (`FilesSession.chooseSort`).
    @ViewBuilder private var sortItems: some View {
        ForEach(FilesSort.allCases, id: \.self) { key in
            Button { session.chooseSort(key) } label: {
                if session.sort == key {
                    Label(Self.title(key), systemImage: session.sortDescending ? "chevron.down" : "chevron.up")
                } else {
                    Text(Self.title(key))
                }
            }
        }
    }

    /// At the header's end while columns are hidden: the sort glyph, or, while the list is sorted by a hidden column,
    /// that column's name and direction, so the order it shows is explained.
    private func sortMenu(hidden: Set<FilesSort>) -> some View {
        // One text, in the column titles' color: a menu's label otherwise leads with its image and takes the ink.
        let detail = Chrome.palette.detail
        let arrow = Text(Image(systemName: session.sortDescending ? "chevron.down" : "chevron.up"))
            .font(.system(size: typography.size(offset: -5), weight: .semibold))
        return Menu { sortItems } label: {
            (hidden.contains(session.sort)
                ? Text(Self.title(session.sort) + " ").font(typography.font(.caption)) + arrow
                : Text(Image(systemName: "arrow.up.arrow.down")).font(.system(size: typography.size(offset: -3))))
                .foregroundColor(detail)
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .fixedSize()
        .padding(.leading, 8)
        // At least the room the outline leaves after Modified (`FilesColumns.sortMenuRoom`), so its title stays over
        // its values; a hidden column's name as the label may take more.
        .frame(minWidth: FilesColumns.sortMenuRoom(typography), alignment: .trailing)
        .help("Sort by")
        .accessibilityLabel("Sort by \(Self.title(session.sort).lowercased())")
        .accessibilityIdentifier("files-sort-menu")
    }

    private func column(_ title: String, _ key: FilesSort) -> some View {
        // The default order (names A to Z) carries no arrow, as in the mockup.
        let marked = session.sort == key && (key != .name || session.sortDescending)
        return Button { session.chooseSort(key) } label: {
            HStack(spacing: 3) {
                Text(title)
                if marked {
                    Image(systemName: session.sortDescending ? "chevron.down" : "chevron.up")
                        .font(.system(size: typography.size(offset: -5), weight: .semibold))
                }
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help("Sort by \(title.lowercased())")
    }
}
