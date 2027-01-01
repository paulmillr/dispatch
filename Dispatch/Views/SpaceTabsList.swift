import SwiftUI

/// Vertical tabs in the sidebar's column (Preferences.verticalTabs): the shown space's tabs under its row, a row each,
/// in the tray the two share (`SpaceSidebar.spaceGroup`), as `RailTabsTray` does on the rail; every other space keeps
/// its row. A split has a row per pane, the tab it shows, led by the layout with that pane filled; the focused pane opens to
/// its other tabs, the rest count theirs ("+1", `PaneMark`). So does a tmux space whose windows are split side by side,
/// a row per group; a window's panes are a line each. New Tab and the layout picker are the space's row's. A row's
/// close button shows under the pointer. Rows are presentation only: they select, reorder and close what the strips did.
struct SpaceTabsList: View {
    let space: Space
    let workspace: Workspace
    let settings: SettingsStore
    let controller: AppDelegate
    let metrics: SidebarMetrics
    /// How far a tab's row starts past its own inset, so its kind's glyph stands under the space's name.
    var indent: CGFloat = 0
    /// New Tab and the layout picker on a line of their own at the end: Nautical's, whose rows have no room for them.
    var footer = false
    @MotionReduced private var reduceMotion
    @State private var lead = PaneLead()

    /// The tray's margin around the tabs' rows.
    static let margin: CGFloat = 3

    var body: some View {
        let space = workspace.liveSpace(space)
        let tabs = workspace.sidebarTabs(in: space)
        let panes = space.usesPaneShortcuts ? Self.panes(of: space, tabs: tabs) : []
        // The keyboard steps through the rows as they stand.
        let _ = controller.windowState.sidebarKeyboard.tabs = (space.id, panes.isEmpty ? tabs.map(\.id) : panes.flatMap { pane in
            Self.rows(of: pane, in: space, lead: pane.focused ? lead.tab(of: pane, in: space) : nil).tabs.map(\.id)
        })
        VStack(spacing: 2) {
            if space.usesPaneShortcuts {
                ForEach(Array(panes.enumerated()), id: \.element.id) { index, pane in
                    let rows = Self.rows(of: pane, in: space, lead: pane.focused ? lead.tab(of: pane, in: space) : nil)
                    VStack(spacing: 0) {
                        ForEach(rows.tabs) { tab in
                            row(tab, in: space, pane: tab.id != rows.shown ? nil : PaneMark(
                                cells: panes.map(\.cell), index: index, focused: pane.focused,
                                key: settings.values.keyGroups.shortcut(\.tabs, String(index + 1)) ?? "", hidden: rows.hidden))
                            // The panes below make room, then the opened tabs show; folding, they go at once: no text
                            // crosses another's.
                            .transition(.asymmetric(insertion: .opacity.animation(.easeOut(duration: 0.1).delay(reduceMotion ? 0 : 0.08)),
                                                    removal: .identity))
                        }
                    }
                    // The open pane's tabs read as one group.
                    .background {
                        if rows.tabs.count > 1 { RoundedRectangle(cornerRadius: metrics.cornerRadius).fill(Chrome.palette.hover) }
                    }
                }
            } else {
                ForEach(tabs) { row($0, in: space) }
            }
            if footer {
                HStack(spacing: 4) {
                    SidebarNewTabButton(workspace: workspace, metrics: metrics, indent: indent)
                    if space.layoutTabCount > 1 {
                        LayoutPicker(space: space, workspace: workspace, plainSide: 24).padding(.trailing, 2)
                    }
                }
            }
        }
        .padding([.horizontal, .bottom], Self.margin)
        .animation(InterfaceMotion.animation(reduce: reduceMotion, duration: InterfaceMotion.spaceSwitchDuration), value: space.focusedPane)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("sidebar-space-tabs")
    }

    @ViewBuilder private func row(_ tab: SidebarTab, in space: Space, pane: PaneMark? = nil) -> some View {
        let selection = selection(tab, in: space)
        let shortcut = shortcut(tab, in: space)
        SpaceTabRow(tab: tab, space: space, workspace: workspace, settings: settings, controller: controller,
                    metrics: metrics, selection: selection, shortcut: shortcut, pane: pane, indent: indent)
            .id(tab.id)
    }

    private func selection(_ tab: SidebarTab, in space: Space) -> SpaceTabRow.Selection { Self.selection(tab, in: space) }
    private func shortcut(_ tab: SidebarTab, in space: Space) -> String {
        Self.shortcut(tab, in: space, keys: settings.values.keyGroups)
    }

    /// Shown in the focused pane (the window's own selection), shown in another pane, or not shown.
    static func selection(_ tab: SidebarTab, in space: Space) -> SpaceTabRow.Selection {
        if tab.window {
            if space.selectedContainer == tab.id { return .focused }
            return space.presentation?.groups.contains { $0.selected == tab.id } == true ? .shown : .none
        }
        guard let pane = space.panes.first(where: { $0.id == tab.pane }), pane.selected == tab.id else { return .none }
        return pane.id == space.focusedPane ? .focused : .shown
    }

    /// The tab's ⌘ digit as its strip advertised it: none while the digits focus panes (the pane headings show them).
    static func shortcut(_ tab: SidebarTab, in space: Space, keys: KeyGroups) -> String {
        guard let number = space.tabShortcutNumber(for: tab.id) else { return "" }
        return keys.shortcut(\.tabs, String(number)) ?? ""
    }

    /// A pane of a split, or a group of a server's windows split side by side: its frame in the unit square, whether
    /// it has focus, and the listed tabs (windows) it holds, in order.
    struct SplitPane: Identifiable {
        let id: UUID
        let cell: CGRect
        let focused: Bool
        let tabs: [SidebarTab]
    }

    /// The space's panes (window groups) in reading order, as the pane digits number them.
    static func panes(of space: Space, tabs: [SidebarTab]) -> [SplitPane] {
        let order = space.numberedPaneIDs
        if space.structured, let presentation = space.windowPresentation {
            let frames = presentation.layout.paneFrames(fractions: space.paneFractions)
            return order.compactMap { id in
                presentation.groups.first { $0.id == id }.map { group in
                    SplitPane(id: id, cell: frames.first { $0.id == id }?.frame ?? .zero,
                              focused: group.windows.contains { $0 == space.selectedContainer },
                              tabs: group.windows.compactMap { window in tabs.first { $0.id == window } })
                }
            }
        }
        let frames = space.layout.paneFrames(fractions: space.paneFractions)
        return order.map { id in
            SplitPane(id: id, cell: frames.first { $0.id == id }?.frame ?? .zero, focused: space.focusedPane == id,
                      tabs: tabs.filter { $0.pane == id })
        }
    }

    /// A pane's rows: every tab of the focused pane, from `lead` on and round to the one before it (as ⌘[ and ⌘] step);
    /// of another pane the one it shows, the rest counted on it.
    static func rows(of pane: SplitPane, in space: Space, lead: UUID? = nil) -> (tabs: [SidebarTab], shown: UUID?, hidden: [SidebarTab]) {
        guard let shown = shown(in: pane, of: space) else { return ([], nil, []) }
        guard pane.focused else { return ([shown], shown.id, pane.tabs.filter { $0.id != shown.id }) }
        let start = pane.tabs.firstIndex { $0.id == lead ?? shown.id } ?? 0
        return (Array(pane.tabs[start...] + pane.tabs[..<start]), shown.id, [])
    }

    private static func shown(in pane: SplitPane, of space: Space) -> SidebarTab? {
        pane.tabs.first { selection($0, in: space) != .none } ?? pane.tabs.first
    }

    /// The tab the focused pane's rows start from: the one it showed as it took focus, whose row so stays where it was as
    /// the others open under it. Choosing among them moves nothing; focus leaving and coming back starts anew. Read and
    /// set in the list's body, unobserved, so the first frame of a switch has the order already.
    @MainActor final class PaneLead {
        private var pane: UUID?
        private var tab: UUID?

        func tab(of focused: SplitPane, in space: Space) -> UUID? {
            if pane != focused.id || !focused.tabs.contains(where: { $0.id == tab }) {
                pane = focused.id
                tab = SpaceTabsList.shown(in: focused, of: space)?.id
            }
            return tab
        }
    }

    /// What the row of a pane's shown tab says of the pane: where it sits, its ⌘ digit, the tabs it holds unlisted.
    struct PaneMark {
        let cells: [CGRect]
        let index: Int
        let focused: Bool
        let key: String
        let hidden: [SidebarTab]
        var place: String { SpaceTabsList.place(cells[index], among: cells, index: index) }
    }

    /// A pane's place among its split's `cells` (`place`), or "Pane 3" by its digit when another cell shares the name,
    /// as the two inner columns of four do: every pane then numbers, so none reads as a place and another as a count.
    static func place(_ frame: CGRect, among cells: [CGRect], index: Int) -> String {
        let names = cells.map(place)
        return Set(names).count == names.count ? place(frame) : "Pane \(index + 1)"
    }

    /// Where a pane sits in its space's frame: Left or Right, Top or Bottom, or both ("Top left").
    static func place(_ frame: CGRect) -> String {
        let column = frame.width > 0.99 ? nil : frame.minX < 0.01 ? "left" : frame.maxX > 0.99 ? "right" : "middle"
        let row = frame.height > 0.99 ? nil : frame.minY < 0.01 ? "top" : frame.maxY > 0.99 ? "bottom" : "middle"
        switch (row, column) {
        case let (row?, column?): return row.capitalized + " " + column
        case let (row?, nil): return row.capitalized
        case let (nil, column?): return column.capitalized
        case (nil, nil): return "Pane"
        }
    }
}

/// Nautical's last line: New Tab (⌘T) in the shown space, its plus and words where the tabs' glyphs and titles are.
private struct SidebarNewTabButton: View {
    let workspace: Workspace
    let metrics: SidebarMetrics
    let indent: CGFloat
    @State private var hovered = false

    var body: some View {
        Button { workspace.newTab() } label: {
            HStack(spacing: 7) {
                Image(systemName: "plus").font(.system(size: metrics.nameSize - 2, weight: .medium)).frame(width: 18)
                Text("New tab").interfaceFont(size: metrics.nameSize).lineLimit(1)
                Spacer(minLength: 0)
            }
            .foregroundStyle(hovered ? Chrome.ink : Chrome.palette.detailText)
            .padding(.leading, SpaceTabRow.titleInset - 18 - 7 + indent)
            .frame(height: metrics.rowHeight)
            .background(hovered ? Chrome.palette.hover : .clear, in: RoundedRectangle(cornerRadius: metrics.cornerRadius))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hovered = $0 }
        .help("New Tab · ⌘T")
        .accessibilityLabel("New tab")
        .accessibilityIdentifier("sidebar-new-tab")
    }
}

/// What a space's menus say about its marks and alerts, as the phone's Agents rows do: Mark as Read while something is
/// unread, then Mute or Unmute.
struct SpaceReadItems: View {
    let space: Space
    let workspace: Workspace

    var body: some View {
        let surfaces = space.tabs.flatMap(\.surfaceIDs)
        if TerminalRuntime.shared.unread(surfaces) {
            Button("Mark as Read") { TerminalRuntime.shared.markRead(surfaces) }
        }
        Button(space.muted ? "Unmute" : "Mute") { workspace.setMuted(!space.muted, space: space.id) }
            .help(space.muted ? "Show this space's activity again" : "No marks or alerts for results; approvals and questions still show")
    }
}

/// A tab's row inside a space (the compact and icons styles): its activity, its kind (the chat bubble for an agent, the
/// terminal for a shell), its title on one line or two, and its ⌘ digit; a window's panes a line each under its title.
/// As tall as a space's row on one line. A click shows the tab; it drags among the tabs (to another pane too) as its
/// strip tab did, and its menu renames, moves and closes it.
struct SpaceTabRow: View {
    enum Selection { case none, shown, focused }
    let tab: SidebarTab
    let space: Space
    let workspace: Workspace
    let settings: SettingsStore
    let controller: AppDelegate
    let metrics: SidebarMetrics
    let selection: Selection
    let shortcut: String
    /// Its pane's, on the row of the tab a split's pane shows: it leads with the pane in place of the tab's kind.
    var pane: SpaceTabsList.PaneMark?
    /// How far its content starts past the row's inset (`SpaceTabsList.indent`); its fill spans the tray.
    var indent: CGFloat = 0
    @State private var hovered = false

    /// Where a row's title starts: its inset, the activity column and the kind's glyph, with their gaps.
    static let titleInset: CGFloat = 6 + 14 + 7 + 18 + 7

    var body: some View {
        let name = SpaceTabLabel.name(tab, in: workspace, settings: settings)
        let selected = selection == .focused
        let line = NSLayoutManager().defaultLineHeight(for: AppFont.native(size: metrics.nameSize))
        let host = workspace.hosts.record(tab.host)
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .top, spacing: 7) {
                // Under the pointer the close button takes the activity's place, as a strip tab's does.
                Group {
                    if hovered {
                        Button { close() } label: { CloseGlyph() }
                            .buttonStyle(.plain)
                            .help(tab.window ? "Close tab · asks first if something runs there" : "Close tab")
                            .accessibilityLabel("Close \(name)")
                    } else {
                        AgentActivityGlyph(tabIDs: tab.surfaceIDs, connecting: connecting, size: metrics.activitySize, showsQuiet: false)
                            .fixedSize()
                    }
                }
                .frame(width: 14, height: line)
                Group {
                    if let pane {
                        SidebarPaneGlyph(cells: pane.cells, cell: pane.index, lit: pane.focused, size: metrics.detailSize + 2)
                            .accessibilityElement().accessibilityLabel(pane.place + " pane")
                    } else {
                        SpaceTabLabel.kind(tab, in: workspace).font(.system(size: metrics.nameSize - 1)).foregroundStyle(Chrome.muted)
                    }
                }
                .frame(width: 18, height: line)
                // Semibold while selected, at its regular width (`AppFont.semiboldTracking`), as a strip tab's: the title
                // neither shifts nor wraps differently as the selection moves.
                VStack(alignment: .leading, spacing: 2) {
                    Text(name).font(Font(AppFont.native(size: metrics.nameSize, semibold: selected)))
                        .tracking(selected ? AppFont.semiboldTracking(name, size: metrics.nameSize) : 0)
                        .lineLimit(1).truncationMode(.tail)
                    // Only a tab that is not where its space is says where it is (mockups/Mac U11 B); a split's rows
                    // keep to one line, their cards saying it.
                    if !space.usesPaneShortcuts, let place = SpaceTabPlace.elsewhere(tab, in: space, workspace: workspace, title: name) {
                        SpaceTabPlaceText(host: place.host, folder: place.folder, size: metrics.detailSize)
                            .help(place.path ?? "")
                            .accessibilityIdentifier("sidebar-tab-place-\(tab.id)")
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                if let hidden = pane?.hidden, !hidden.isEmpty { more(hidden).frame(height: line) }
                let key = pane?.key ?? shortcut
                if !key.isEmpty {
                    Text(key).font(.system(size: metrics.shortcutSize).monospacedDigit()).tracking(metrics.shortcutSize * 0.06)
                        .foregroundStyle(pane?.focused == true ? Chrome.accent : Chrome.palette.secondary.opacity(metrics.shortcutOpacity))
                        .fixedSize().frame(height: line)
                }
            }
            // The row's padding is inside the reorder view, so its hover and drop marks span the row; it leaves the close
            // button's corner to the button.
            .padding(.leading, 6 + indent).padding(.trailing, metrics.shortcutInset - SpaceTabsList.margin)
            .padding(.vertical, max(0, (metrics.rowHeight - line) / 2))
            .frame(minHeight: metrics.rowHeight)
            .contentShape(Rectangle())
            .overlay {
                LocalReorder(item: tab.window ? .window(tab.id) : .tab(tab.id), edge: .vertical,
                             leadingButtonWidth: hovered ? 6 + indent + 14 + 3 : 0,
                             spaceHover: SpaceTabLabel.hover(tab, name: name, host: host, in: workspace, space: space),
                             hoverFontSize: metrics.nameSize, dragLabel: name, hovering: { hovered = $0 }, select: { select() },
                             accepts: accepts, drop: drop)
            }
            if tab.members.count > 1, pane?.focused != false {
                VStack(alignment: .leading, spacing: 3) {
                    ForEach(tab.members) { member in paneLine(member) }
                }
                .padding(.leading, Self.titleInset + indent).padding(.trailing, metrics.shortcutInset - SpaceTabsList.margin)
                .padding(.bottom, max(0, (metrics.rowHeight - line) / 2))
            }
        }
        .foregroundStyle(selected ? Chrome.ink : Chrome.palette.secondary)
        .background {
            let shape = RoundedRectangle(cornerRadius: metrics.cornerRadius)
            shape.fill(selection == .focused ? Chrome.ink.opacity(0.1) : hovered ? Chrome.palette.hover : .clear)
        }
        .sidebarCursor(controller.windowState.sidebarKeyboard.cursor == tab.id, cornerRadius: metrics.cornerRadius)
        .modifier(AttentionMotion(pending: SpaceSidebar.needsAttention(tab.surfaceIDs + (pane?.hidden ?? []).flatMap(\.surfaceIDs)),
                                  cornerRadius: metrics.cornerRadius))
        .onHover { hovered = $0 }
        .contextMenu { SpaceTabMenu(tab: tab, space: space, workspace: workspace, controller: controller, name: name) }
        // A window's pane lines stay controls of their own.
        .accessibilityElement(children: tab.members.count > 1 ? .contain : .combine)
        .accessibilityAddTraits(selected ? [.isButton, .isSelected] : .isButton)
        // The close button shows only under the pointer: VoiceOver and Full Keyboard Access close from here.
        .accessibilityAction(named: "Close") { close() }
        .accessibilityIdentifier("sidebar-tab-\(tab.id)")
    }

    /// A pane's unlisted tabs: their count, after the most urgent mark among them, so none finishes or waits unseen.
    private func more(_ hidden: [SidebarTab]) -> some View {
        let surfaces = hidden.flatMap(\.surfaceIDs), activity = AgentActivity(tabIDs: surfaces)
        return HStack(spacing: 3) {
            if activity.reconnecting || activity.offline || activity.blocked || activity.finished || activity.working {
                AgentActivityGlyph(tabIDs: surfaces, connecting: false, size: metrics.activitySize - 1, showsQuiet: false).fixedSize()
            }
            Text("+\(hidden.count)").font(.system(size: metrics.shortcutSize).monospacedDigit()).foregroundStyle(Chrome.palette.detailText)
                .accessibilityLabel("\(hidden.count) more tab\(hidden.count == 1 ? "" : "s")")
        }
        .fixedSize()
    }

    private var connecting: Bool { tab.surfaceIDs.contains { workspace.hostMoveMotion.connecting.contains($0) } }

    private func select() { SidebarTabActions.select(tab, in: workspace) }
    private func close() { SidebarTabActions.close(tab, controller: controller) }
    private func accepts(_ item: ReorderItem) -> Bool { SidebarTabActions.accepts(item, beside: tab, in: workspace) }
    private func drop(_ item: ReorderItem, after: Bool) { SidebarTabActions.drop(item, beside: tab, after: after, in: workspace) }

    /// A window's pane: the window's layout with the pane filled, and its terminal's name; the focused pane's bright
    /// on the shown window. A click focuses the pane.
    private func paneLine(_ member: SidebarSplitMember) -> some View {
        let bright = selection == .focused && member.focused
        let name = SpaceTabLabel.name(ofTab: member.id, in: workspace, settings: settings)
        return Button { workspace.selectTab(member.id) } label: {
            HStack(spacing: 6) {
                SidebarPaneGlyph(cells: tab.cells, cell: member.cell, lit: bright, size: metrics.detailSize)
                Text(name).interfaceFont(size: metrics.detailSize).lineLimit(1).truncationMode(.middle)
                    .foregroundStyle(bright ? Chrome.ink : Chrome.palette.sidebarDetail)
                Spacer(minLength: 0)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier("sidebar-pane-line-\(member.id)")
    }
}

/// What a listed tab does, its row's in the column and its chip's on the rail alike.
@MainActor enum SidebarTabActions {
    static func select(_ tab: SidebarTab, in workspace: Workspace) {
        if tab.window { workspace.selectWindow(tab.id) } else { workspace.selectTab(tab.id) }
    }

    /// As the strip tab's close: a window asks first if something runs there.
    static func close(_ tab: SidebarTab, controller: AppDelegate) {
        if tab.window { controller.closeWindow(tab.id) } else { controller.closeTab(tab.id) }
    }

    /// A tab dropped beside a tab lands in its pane; a window beside a window moves there on the server.
    static func accepts(_ item: ReorderItem, beside tab: SidebarTab, in workspace: Workspace) -> Bool {
        switch item {
        case .tab(let id): return !tab.window && tab.pane.map { workspace.canMoveTab(id, to: $0) } == true
        case .window(let id): return tab.window && workspace.canMoveWindow(id, beside: tab.id)
        case .space, .host, .queued, .quickMessage: return false
        }
    }

    static func drop(_ item: ReorderItem, beside tab: SidebarTab, after: Bool, in workspace: Workspace) {
        switch item {
        case .tab(let id): if let pane = tab.pane { workspace.moveTab(id, to: pane, relativeTo: tab.id, after: after) }
        case .window(let id): workspace.moveContainer(id, beside: tab.id, edge: nil, after: after)
        case .space, .host, .queued, .quickMessage: break
        }
    }
}

/// A listed tab's actions, as its strip tab offers them: rename, the "Move to" submenu (another pane, a new space,
/// another space), close; a window detaches or terminates.
struct SpaceTabMenu: View {
    let tab: SidebarTab
    let space: Space
    let workspace: Workspace
    let controller: AppDelegate
    let name: String

    var body: some View {
        Button("Rename…") {
            controller.rename(title: "Rename tab", value: name) { value in
                if tab.window { workspace.renameWindow(tab.id, to: value) } else { workspace.updateTab(tab.id, customTitle: value) }
            }
        }
        if tab.window {
            MoveTargetsSection(newSpace: { workspace.moveWindowToNewSpace(tab.id) },
                               spaces: workspace.spaces.filter { target in
                target.id != space.id && target.windows.first.map { workspace.canMoveWindow(tab.id, beside: $0.id) } == true
            }.map { target in
                // The window goes beside the target space's last one.
                MoveTarget(id: target.id, title: workspace.liveName(target)) {
                    if let last = target.windows.last { workspace.moveWindow(tab.id, beside: last.id) }
                }
            })
            Divider()
            Button("Detach") { controller.detachWindow(tab.id) }.help(MoveTargetsSection.detachHelp)
            Button("Terminate…") { controller.terminateWindow(tab.id) }
            Button("Close Tab") { controller.closeWindow(tab.id) }.help(MoveTargetsSection.closeHelp)
        } else {
            MoveTargetsSection(
                panes: space.panes.filter { $0.id != tab.pane }.map { target in
                    MoveTarget(id: target.id, title: "Pane \(space.paneShortcutNumber(for: target.id) ?? 1)") { workspace.moveTab(tab.id, to: target.id) }
                },
                newSpace: { workspace.moveTabToNewSpace(tab.id) },
                spaces: workspace.spaces.filter { $0.id != space.id && workspace.canMoveTab(tab.id, to: $0.focusedPane) }.map { target in
                    MoveTarget(id: target.id, title: workspace.liveName(target)) { workspace.moveTab(tab.id, to: target.focusedPane) }
                })
            Divider()
            Button("Close Tab") { controller.closeTab(tab.id) }
        }
    }
}

/// Names, glyphs and hover cards of listed tabs, live (`Workspace.liveTab`) so a title change re-renders the row.
@MainActor enum SpaceTabLabel {
    static func name(_ tab: SidebarTab, in workspace: Workspace, settings: SettingsStore) -> String {
        guard tab.window else { return name(ofTab: tab.id, in: workspace, settings: settings) }
        guard let window = workspace.spaces.lazy.flatMap(\.containers).first(where: { $0.id == tab.id }) else { return "Terminal" }
        return TerminalRuntime.shared.label(for: window, automatic: settings.values.automaticTabNames)
    }

    static func name(ofTab id: UUID, in workspace: Workspace, settings: SettingsStore) -> String {
        guard let live = workspace.liveTab(id) else { return "Terminal" }
        return TerminalRuntime.shared.label(for: live, automatic: settings.values.automaticTabNames)
    }

    /// The chat bubble while an agent leads the tab's terminal (its mode switch opens chat), else the terminal.
    static func kind(_ tab: SidebarTab, in workspace: Workspace) -> Image {
        let chat = TerminalRuntime.shared.chat
        let agent = tab.surfaceIDs.contains { chat.sessions[$0].map { chat.chatLeads($0) } == true }
        return Image(systemName: agent ? "text.bubble" : "terminal")
    }

    static func hover(_ tab: SidebarTab, name: String, host: HostRecord, in workspace: Workspace, space: Space) -> SpaceHoverDetails? {
        let terminal: TerminalTab? = tab.window
            ? space.containers.first { $0.id == tab.id }?.focusedTerminal.map { workspace.liveTab($0.id) ?? $0 }
            : workspace.liveTab(tab.id)
        return terminal.map { SpaceHoverDetails.make(tab: $0, host: host, runtime: .shared, title: name) }
    }
}

/// Where a tab is against its space, for vertical tabs (mockups/Mac U11 B): the space's folder is where most of its tabs
/// are, and only a tab elsewhere (another folder, or another host for a plain SSH tab) gets a line saying where.
enum SpaceTabPlace {
    /// The terminal whose folder a row stands for: a window's focused pane, else the tab.
    @MainActor static func terminal(_ tab: SidebarTab, in space: Space) -> UUID {
        guard tab.window, let terminal = space.containers.first(where: { $0.id == tab.id })?.focusedTerminal else { return tab.id }
        return terminal.id
    }

    /// The folder most of the space's tabs are in (the first such tab's on a tie), with its host's home.
    @MainActor static func spaceDirectory(_ space: Space, in workspace: Workspace) -> (path: String, home: String?)? {
        let runtime = TerminalRuntime.shared
        let folders = space.tabs.compactMap { SpaceHoverDetails.liveDirectory($0.id, runtime: runtime) }
        guard let first = folders.first else { return nil }
        let counts = Dictionary(folders.map { ($0.path, 1) }, uniquingKeysWith: +)
        return folders.first { counts[$0.path] == counts.values.max() } ?? first
    }

    struct Line: Equatable {
        /// Another host than the space's (a plain SSH tab's), named in its colour.
        var host: HostRecord?
        var folder: String?
        var path: String?
    }

    /// A row's line: nil where the tab is where its space is, or where its title already names its folder (an automatic
    /// tab name).
    @MainActor static func elsewhere(_ tab: SidebarTab, in space: Space, workspace: Workspace, title: String? = nil) -> Line? {
        let own = SpaceHoverDetails.liveDirectory(terminal(tab, in: space), runtime: .shared)
        let host = tab.host != space.hostID ? workspace.hosts.record(tab.host) : nil
        return line(own: own, space: spaceDirectory(space, in: workspace), otherHost: host, title: title)
    }

    static func line(own: (path: String, home: String?)?, space: (path: String, home: String?)?, otherHost: HostRecord?,
                     title: String? = nil) -> Line? {
        let folder = own.flatMap { own in own.path == space?.path ? nil : SpaceHoverDetails.folderName(own.path, home: own.home) }
            .flatMap { SpaceHoverDetails.distinct($0, from: title) }
        guard otherHost != nil || folder != nil else { return nil }
        return Line(host: otherHost, folder: folder, path: folder == nil ? nil : own?.path)
    }
}

/// "build-box · billing": a host's name in its colour (none: the folder alone), then the folder's name, dimmed.
struct SpaceTabPlaceText: View {
    let host: HostRecord?
    let folder: String?
    let size: CGFloat

    var body: some View {
        let dim = Chrome.palette.sidebarDetail
        let name = host.map { Text($0.name).foregroundColor($0.tint?.foreground ?? Chrome.palette.secondary) } ?? Text("")
        let separator = host != nil && folder != nil ? Text(" · ").foregroundColor(dim) : Text("")
        (name + separator + Text(folder ?? "").foregroundColor(dim))
            .interfaceFont(size: size).lineLimit(1).truncationMode(.middle)
    }
}
