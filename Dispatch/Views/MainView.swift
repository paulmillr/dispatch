import SwiftUI
import AppKit

struct MainView: View {
    private var typography: AppTypography { AppTypography(contentSize: settings.values.fontSize) }
    @Bindable var workspace: Workspace
    @Bindable var settings: SettingsStore
    let controller: AppDelegate
    @Environment(\.terminalRuntime) private var environmentRuntime
    private var runtime: TerminalRuntime { environmentRuntime ?? controller.runtime }

    @MotionReduced private var reduceMotion
    /// The full-screen edge reveal is showing its host mark.
    @State private var revealShown = false
    /// The panes' area and a terminal cell at the current font, for `Workspace.layoutRoom`.
    @State private var paneArea: CGSize?
    @State private var terminalCell: CGSize?
    private var sidebarVisible: Bool { controller.sidebarVisible }
    /// The sidebar as its column. Beside the rail (`controller.sidebarRail`) the content lays out as with the sidebar
    /// hidden: the title row leads with the window's controls and the sidebar toggle, after the rail.
    private var sidebarExpanded: Bool { controller.sidebarExpanded }
    private var railWidth: CGFloat { SpaceSidebar.railWidth(typography) }
    private var showTmuxTabs: Bool {
        guard let space = workspace.current, space.structured else { return false }
        return (space.windowPresentation?.groups.count ?? 1) <= 1
            && (titlebarTabs || WindowTabBar.showsTabs(space: space, verticalTabs: workspace.verticalTabs))
    }

    /// Outside full screen, the strips along the top edge are the title row, as pills. Vertical tabs has no strips:
    /// the sidebar lists the tabs and the content takes the window's full height.
    private var titlebarTabs: Bool {
        !controller.windowState.isFullScreen && runtime.error == nil && workspace.current != nil
            && !workspace.verticalTabs
    }

    /// The title-row placement for a pane or tmux group, if its strip touches the top edge. With the
    /// sidebar hidden, the top-left strip leads with the window controls and the top-right one ends with its actions.
    private func titlebar(for id: UUID, in layout: PaneLayout) -> TitlebarPlacement? {
        guard titlebarTabs, layout.topPaneIDs.contains(id) else { return nil }
        return TitlebarPlacement(leading: !sidebarExpanded && id == layout.paneIDs.first)
    }

    /// The window header row exists only when no tab strip carries the window controls:
    /// a visible sidebar does, and so does the title row. Vertical tabs has none: the sidebar toggle floats
    /// beside the window's controls (`floatingSidebarToggle`).
    private var showsHeader: Bool {
        !controller.windowState.isFullScreen && !sidebarExpanded && !titlebarTabs && !workspace.verticalTabs
    }

    /// Vertical tabs with the sidebar hidden, outside full screen: the toggle over the content after the traffic
    /// lights, where the title row would carry it, the content keeping its full height.
    private var floatingSidebarToggle: Bool {
        workspace.verticalTabs && !sidebarExpanded && !controller.windowState.isFullScreen
    }

    /// Beside the rail outside full screen, the title row runs across the window: the header above the split, or the
    /// strip leading the window (its row reaching over the rail, where the traffic lights are) or the floating toggle.
    /// The rail starts under that row, and the sidebar's divider with it.
    private var railTopInset: CGFloat {
        guard controller.sidebarRail, !controller.windowState.isFullScreen, !showsHeader else { return 0 }
        return StripTab.titleRowHeight(typography)
    }

    private var hasLeadingTabRow: Bool {
        guard let space = workspace.current,
              let pane = space.panes.first(where: { $0.id == space.layout.paneIDs.first }) else { return false }
        if space.structured { return showTmuxTabs || (!workspace.verticalTabs && space.panes.count > 1) }
        return PaneView.showsTabs(pane: pane, space: space, verticalTabs: workspace.verticalTabs)
    }

    /// In full screen without a tab row, the edge reveal shows the host mark in place of the sidebar button, whenever a
    /// strip would lead with one: the active tab's host, or the Mac with other spaces to switch to. Its click shows the
    /// sidebar, as the button would.
    private var revealHost: StripHost? {
        guard controller.windowState.isFullScreen, !sidebarVisible, !hasLeadingTabRow,
              let space = workspace.current else { return nil }
        if let host = runtime.ssh.stripHost(active: space.activeTab, among: space.tabs) { return host }
        return workspace.spaces.count > 1 ? StripHost(record: .local, tint: nil) : nil
    }

    private var leadingRowHeight: CGFloat {
        // Glass strips are 38 points in full screen too, and a split pane's shorter strip keeps its capsule level with a
        // lone strip's track, so the sidebar header and button follow 38 points in every layout and backend.
        if glassStrips { return Chrome.bareLeadingRowHeight(typography) }
        guard let space = workspace.current, space.structured else { return Chrome.bareLeadingRowHeight(typography) }
        if showTmuxTabs || (space.windowPresentation?.groups.count ?? 1) > 1 { return tmuxStripHeight }
        return typography.expanded(hasLeadingTabRow ? 26 : 30)
    }

    // Native traffic-light spacing varies by macOS; keep the mockup gap.
    private var sidebarToggleLeadingSpace: CGFloat {
        // Less the header padding and HStack gap.
        max(0, controller.windowState.controlsInset - 14 - 12)
    }

    var body: some View {
        workspaceContent
            .onChange(of: settings.values.appTheme, initial: true) { _, _ in
                SidebarThemeStore.shared.current = settings.values.resolvedSidebarTheme
                controller.applySidebarTheme(settings.values.resolvedSidebarTheme)
            }
            .onChange(of: SidebarThemeStore.shared.current) { _, theme in
                controller.applySidebarTheme(theme)
            }

    }

    private var workspaceContent: some View {
        VStack(spacing: 0) {
            if showsHeader {
                titleBar()
                Rectangle().fill(Chrome.border).frame(height: 1)
            }
            NativeSplit(first: AnyView(spaceSidebar.accessibilityHidden(!sidebarVisible)), second: AnyView(contentColumn),
                        axis: .columns, sidebar: true, sidebarDivider: controller.windowState.showsRail ? SidebarFill.railDivider : SidebarFill.divider, firstHidden: !sidebarVisible, sidebarWidth: Binding(get: { controller.windowState.sidebarWidth },
                                                                                set: { controller.windowState.sidebarWidth = $0 }),
                        railWidth: railWidth,
                        rail: Binding(get: { controller.windowState.showsRail }, set: { controller.windowState.sidebarRail = $0 }),
                        squeezed: { controller.windowState.sidebarSqueezed = $0 },
                        dividerTopInset: railTopInset,
                        firstMinimumSize: CGSize(width: typography.expanded(200), height: 120),
                        secondMinimumSize: minimumTerminalSize)
                .animation(InterfaceMotion.animation(reduce: reduceMotion, duration: InterfaceMotion.sidebarDuration), value: sidebarVisible)
        }
        .font(typography.font(.label))
        .environment(\.appTypography, typography)
        .foregroundStyle(Chrome.ink)
        .backgroundPreferenceValue(MainBackdrop.ContentFrame.self) { content in
            MainBackdrop(hole: settings.values.terminalOpacity < 1 ? content : nil)
        }
        .preferredColorScheme(Chrome.colorScheme)
        .ignoresSafeArea()
        .overlay { HostMoveCanvas(motion: workspace.hostMoveMotion).allowsHitTesting(false) }
        .overlay(alignment: .top) { VStack(spacing: 0) { VoiceNavigationNote(); WindowNote() } }
        .overlay(alignment: .topLeading) {
            if floatingSidebarToggle {
                HStack(spacing: 12) {
                    Color.clear.frame(width: sidebarToggleLeadingSpace)
                    SidebarToggle(controller: controller)
                }
                .padding(.horizontal, 14).frame(height: StripTab.titleRowHeight(typography))
                .environment(\.appTypography, typography)
                .ignoresSafeArea()
            }
        }
        .overlay(alignment: .leading) {
            if controller.windowState.isFullScreen {
                let host = revealHost
                // The rail leads with its own toggle (SpaceSidebar.railBody): the reveal's would sit on it.
                FullScreenSidebarReveal(theme: SidebarThemeStore.shared.current, sidebarVisible: sidebarVisible,
                                        suppressed: controller.sidebarRail || TabBarPlacement.markReplacesSidebarToggle(
                                            space: workspace.current, workspace: workspace, sidebarVisible: sidebarVisible,
                                            fullScreen: true),
                                        hosted: host != nil,
                                        pinned: sidebarVisible || hasLeadingTabRow, rowHeight: leadingRowHeight,
                                        buttonSize: StripHostMark.size(typography).height,
                                        revealed: { revealShown = $0 }) { controller.toggleSidebar() }
                    .frame(width: 48).frame(maxHeight: .infinity)
                    .overlay(alignment: .topLeading) {
                        // The reveal tracks the pointer; the mark shows where a strip leading the window puts it (at the
                        // strip's inset, as it replaces the button there).
                        if let host, revealShown {
                            StripHostMark(host: host, controller: controller)
                                // The overlay sits outside the content's environment: without the text size the mark
                                // drew at the default size while its offset and the strips' marks followed the setting.
                                .environment(\.appTypography, typography)
                                .offset(x: Chrome.stripInset,
                                        y: (leadingRowHeight - StripHostMark.size(typography).height) / 2)
                                .transition(reduceMotion ? .opacity : .scale(scale: 0.4).combined(with: .opacity))
                        }
                    }
                    .animation(InterfaceMotion.animation(reduce: reduceMotion, duration: 0.15), value: revealShown)
                    // Over the same area as the content, which ignores the safe area: measured from the window's top.
                    .ignoresSafeArea()
            }
        }
        .onChange(of: workspace.focusRequest) { _, _ in
            let runtime = self.runtime
            DispatchQueue.main.async { runtime.focusActive() }
        }
        .background(WindowTitleSync(workspace: workspace, settings: settings, controller: controller))
        .onChange(of: StripTab.titleRowHeight(typography), initial: true) { _, height in
            (controller.window as? MainWindow)?.titleBarHeight = height
        }
        .onChange(of: settings.values.hideSingleSpace) { _, _ in controller.windowState.chooseSidebar(nil) }
        .onChange(of: railWidth, initial: true) { _, width in controller.windowState.railWidth = width }
        .onChange(of: sidebarColumnRoom, initial: true) { _, width in controller.windowState.sidebarColumnRoom = width }
        // The runtime mirrors a saved choice as it applies it; this covers a value set without saving (tests).
        .onChange(of: settings.values.verticalTabs, initial: true) { _, vertical in workspace.verticalTabs = vertical }
        .onChange(of: minimumContentSize, initial: true) { _, size in controller.updateMinimumContentSize(size) }
        .onChange(of: "\(settings.values.fontFamily) \(settings.values.fontSize)", initial: true) { _, _ in
            terminalCell = TerminalFontScale.cell(settings.values.fontSize, family: settings.values.fontFamily)
            measureLayoutRoom()
        }
        // A display connected, disconnected or rearranged moves and resizes the window, which the content's size
        // follows; these cover a move to a screen of another size, and a screen's own resolution changing.
        .onReceive(NotificationCenter.default.publisher(for: NSWindow.didChangeScreenNotification)) { note in
            if note.object as? NSWindow === controller.window { measureLayoutRoom() }
        }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didChangeScreenParametersNotification)) { _ in
            measureLayoutRoom()
        }
    }

    /// The window's room for layouts of more than four panes (`Workspace.layoutRoom`): the panes' area, and that area
    /// grown by what the window could still grow on its screen. Nothing it measures changes a layout already applied.
    private func measureLayoutRoom() {
        guard let area = paneArea, area.width > 0, area.height > 0, let cell = terminalCell else { return }
        var screen = area
        if let window = controller.window, let visible = window.screen?.visibleFrame {
            screen.width += max(0, visible.width - window.frame.width)
            screen.height += max(0, visible.height - window.frame.height)
        }
        // Whole points: a live resize writes only when the room changes by one.
        func whole(_ size: CGSize) -> CGSize { CGSize(width: size.width.rounded(.down), height: size.height.rounded(.down)) }
        let room = LayoutRoom(window: whole(area), screen: whole(screen), cell: cell)
        if workspace.layoutRoom != room { workspace.layoutRoom = room }
    }

    private var spaceSidebar: SpaceSidebar {
        SpaceSidebar(workspace: workspace, settings: settings, controller: controller, headerRowHeight: leadingRowHeight,
                     windowControls: !controller.windowState.isFullScreen, rail: controller.sidebarRail,
                     railTopInset: railTopInset)
    }

    /// The content width the sidebar's column needs (`TerminalSplitView.squeezed`).
    private var sidebarColumnRoom: CGFloat {
        max(TerminalSplitView.sidebarContent, minimumTerminalSize.width) + max(200, typography.expanded(200)) + 1
    }

    private var minimumContentSize: CGSize {
        let panes = minimumTerminalSize
        // Beside the rail, which a window without room for the column has: the same for both, or the window would grow
        // under the pointer as the sidebar turns into it.
        return CGSize(width: panes.width + (sidebarVisible ? railWidth + 1 : 0),
                      height: max(400, panes.height + (showsHeader ? StripTab.titleRowHeight(typography) + 1 : 0)))
    }

    /// With Liquid Glass, tmux strips lie over the panes instead of taking their own row, in full screen too.
    private var glassStrips: Bool { LiquidGlassStore.shared.active }

    private func groupedTmux(_ space: Space) -> Bool { (space.windowPresentation?.groups.count ?? 1) > 1 }
    private func tmuxTint(_ space: Space) -> HostTint? { space.activeTab.flatMap { runtime.ssh.tint(for: $0) } }

    /// Matches `WindowTabBar`'s frame, so tmux and native rows line up.
    private var tmuxStripHeight: CGFloat {
        StripTab.barHeight(titlebar: titlebarTabs ? TitlebarPlacement() : nil, style: glassStrips ? .outlined : .strip,
                           split: (workspace.current?.numberedPaneIDs.count ?? 1) > 1, typography: typography)
    }

    private var minimumTerminalSize: CGSize {
        let panes = workspace.current?.layout.minimumSize ?? PaneLayout.minimumPaneSize
        return CGSize(width: panes.width, height: panes.height + (showTmuxTabs ? tmuxStripHeight : 0))
    }

    private var contentColumn: some View { content }

    /// The row leads the window, after the traffic lights, with the sidebar toggle.
    private func titleBar() -> some View {
        HStack(spacing: 12) {
            Color.clear.frame(width: sidebarToggleLeadingSpace)
            SidebarToggle(controller: controller)
            Spacer(minLength: 0)
            MainTitleText(workspace: workspace, settings: settings, offline: activeHostOffline).font(typography, .title).lineLimit(1).truncationMode(.middle)
                .id(workspace.selectedSpace)
                .transition(reduceMotion ? .identity : .asymmetric(insertion: .offset(y: 8).combined(with: .opacity), removal: .offset(y: -8).combined(with: .opacity)))
                .animation(InterfaceMotion.animation(reduce: reduceMotion, duration: InterfaceMotion.spaceSwitchDuration), value: workspace.selectedSpace)
            Spacer(minLength: 0)
        }
        .buttonStyle(.plain)
        .animation(InterfaceMotion.animation(reduce: reduceMotion, duration: InterfaceMotion.spaceSwitchDuration), value: workspace.selectedSpace)
        .padding(.horizontal, 14).frame(height: StripTab.titleRowHeight(typography))
        .background(Chrome.window)
        .accessibilityIdentifier("main-title-bar")
    }

    private var activeHostOffline: Bool {
        workspace.activeSurfaceID.map { runtime.hosts.reconnect.state(for: $0) != nil } ?? false
    }

    private var content: some View {
        Group {
            if let error = runtime.error {
                ContentUnavailableView("Terminal unavailable", systemImage: "exclamationmark.triangle", description: Text(error))
            } else if let space = workspace.current {
                GlassStripStack(overlaid: showTmuxTabs && glassStrips) {
                    if showTmuxTabs {
                        WindowTabBar(space: space, workspace: workspace, controller: controller,
                                   titlebar: titlebarTabs ? TitlebarPlacement(leading: !sidebarVisible) : nil)
                    }
                } content: {
                    MotionContent(content: layout(space.layout, space: space, stripInset: showTmuxTabs && glassStrips ? tmuxStripHeight : 0),
                                  identity: "\(space.id):\(space.layout)",
                                  spaceID: space.id, layout: space.layout, hostID: space.hostID, selectedTabID: space.activeWindow?.id)
                }
                // As a pane's (PaneView.edgeTint): split tmux windows give each group its own strip, and with glass its edge.
                .hostTintBorder(!space.structured || (glassStrips && (showTmuxTabs || groupedTmux(space))) || sidebarVisible || space.windows.count > 1
                                ? nil : tmuxTint(space),
                                surfaceID: space.activeTab?.focusedSurfaceID)
                .modifier(PaneFocusHighlight(workspace: workspace,
                    paneID: space.structured && space.numberedPaneIDs.count == 1 ? space.numberedPaneIDs.first : nil))
            } else {
                VStack(spacing: 16) {
                    Image(nsImage: NSApp.applicationIconImage)
                        .resizable().interpolation(.high).frame(width: 72, height: 72)
                        .accessibilityHidden(true)
                    Text("A space to work.").font(typography, offset: 4.5)
                    HStack(spacing: 10) {
                        Button { workspace.newNativeSpace() } label: {
                            EmptyStateAction(symbol: "plus", title: "New Space", shortcut: "⌘N")
                        }.keyboardShortcut("n")
                        Button { workspace.newTab() } label: {
                            EmptyStateAction(symbol: "macwindow.badge.plus", title: "New Tab", shortcut: "⌘T")
                        }.keyboardShortcut("t")
                    }
                    .buttonStyle(.plain)
                    .glassGroup(spacing: 10)
                }.frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        // Translucent terminals paint their own backgrounds over the desktop; chat and files paint theirs. With no
        // space (or no terminal) there is nothing to see through.
        .background(settings.values.terminalOpacity < 1 && workspace.current != nil && runtime.error == nil
                    ? Color.clear : Chrome.palette.terminal)
        .anchorPreference(key: MainBackdrop.ContentFrame.self, value: .bounds) { $0 }
        .onGeometryChange(for: CGSize.self, of: { $0.size }) { size in paneArea = size; measureLayoutRoom() }
        .overlay(alignment: .bottom) {
            // Over the panes' bottom edge, so the title row keeps the top edge.
            if let helper = workspace.helpers.values.first(where: { $0.error != nil }), let error = helper.error {
                HelperErrorBar(error: error) { helper.dismissError() }
            }
        }
        .overlay(alignment: .top) {
            // With the sidebar hidden, ⌘/ has no chip to open from; the tab bar is hidden for single tabs too.
            Color.clear.frame(width: 1, height: 1)
                .popover(isPresented: Binding(get: { controller.windowState.shortcutsPresented && !controller.sidebarExpanded },
                                              set: { controller.windowState.shortcutsPresented = $0 }),
                         arrowEdge: .top) { WorkspaceShortcutSheet() }
        }
        .font(typography.font(.label))
        .foregroundStyle(Chrome.ink)
        .preferredColorScheme(Chrome.colorScheme)
    }

    /// `stripInset`: the height of a glass strip laid over this node's top edge, for the panes along it.
    private func layout(_ node: PaneLayout, space: Space, groupHeaders: Bool = true, stripInset: CGFloat = 0) -> AnyView {
        if groupHeaders, let presentation = space.windowPresentation, presentation.groups.count > 1,
           let group = presentation.groups.first(where: { group in
               space.windows.first(where: { $0.id == group.selected })?.arrangement.layout == node
           }) {
            // Vertical tabs lists the windows in the sidebar: each group keeps its place and focus ring, without a strip.
            let strip = !workspace.verticalTabs
            return AnyView(GlassStripStack(overlaid: glassStrips) {
                if strip {
                    WindowTabBar(space: space, workspace: workspace, controller: controller, group: group,
                               titlebar: titlebar(for: group.id, in: presentation.layout))
                }
            } content: {
                layout(node, space: space, groupHeaders: false, stripInset: glassStrips && strip ? tmuxStripHeight : 0)
            }.hostTintBorder(glassStrips && strip && !sidebarVisible ? tmuxTint(space) : nil, surfaceID: group.selected)
                .id(group.id)
                .modifier(PaneFocusHighlight(workspace: workspace, paneID: group.selected == space.activeWindow?.id ? group.id : nil)))
        }
        switch node {
        case .pane(let id):
            guard let pane = space.panes.first(where: { $0.id == id }) else { return AnyView(EmptyView()) }
            return AnyView(PaneView(pane: pane, space: space, workspace: workspace, settings: settings, controller: controller,
                                    // tmux panes sit under their window strip, which is always shown in the title row.
                                    titlebar: !space.structured ? titlebar(for: id, in: space.layout) : titlebarTabs ? TitlebarPlacement() : nil,
                                    stripInset: stripInset).id(id))
        case .split(let id, let axis, let first, let second):
            let serverWindow = space.containers.contains { $0.arrangement.layout.splitIDs.contains(id) }
            // Side by side, both children share the top edge; stacked, only the first does.
            return AnyView(NativeSplit(first: layout(first, space: space, groupHeaders: groupHeaders, stripInset: stripInset),
                                      second: layout(second, space: space, groupHeaders: groupHeaders, stripInset: axis == .columns ? stripInset : 0),
                                      axis: axis, initialFraction: space.splitRatios[id].map { CGFloat($0) } ?? space.splitFractions[id] ?? 0.5,
                                      controlledFraction: space.splitFractions[id], onDividerChange: { fraction in
                                          if serverWindow { workspace.resizeDivider(id, in: space.id, fraction: fraction) }
                                      },
                                      firstMinimumSize: first.minimumSize, secondMinimumSize: second.minimumSize,
                                      fractionChanged: serverWindow ? nil : { workspace.resizeDivider(id, in: space.id, fraction: $0) }).id(id))
        }
    }
}

/// An empty window's action, drawn like the sidebar's new-space capsules: on Liquid Glass a glass capsule with a faint
/// capsule nested inside it under the pointer; otherwise a filled tile.
private struct EmptyStateAction: View {
    @Environment(\.appTypography) private var typography
    let symbol: String
    let title: String
    let shortcut: String
    @State private var hovered = false

    var body: some View {
        let glass = LiquidGlassStore.shared.active
        let shortcutSize = typography.size(offset: -1.5)
        HStack(spacing: 6) {
            Image(systemName: symbol).font(.system(size: (typography.hostIconSize * 0.82).rounded(), weight: .semibold))
                .foregroundStyle(Chrome.palette.secondary).accessibilityHidden(true)
            Text(title)
            Text(shortcut).font(.system(size: shortcutSize).monospacedDigit()).tracking(shortcutSize * 0.06)
                .foregroundStyle(Chrome.palette.secondary.opacity(0.7)).padding(.leading, 4)
        }
        .lineLimit(1)
        .interfaceFont(size: typography.tabSize)
        .foregroundStyle(hovered ? Chrome.ink : Chrome.palette.detail)
        .padding(.horizontal, 14).frame(height: StripTab.glassTrackHeight(typography))
        .modifier(EmptyStateActionSurface(glass: glass, hovered: hovered))
        .onHover { hovered = $0 }
    }
}

private struct EmptyStateActionSurface: ViewModifier {
    let glass: Bool
    let hovered: Bool

    func body(content: Content) -> some View {
        if glass {
            content.background(hovered ? Chrome.palette.hover : .clear, in: Capsule().inset(by: 2))
                .liquidGlass(in: Capsule())
                .contentShape(Capsule())
        } else {
            content.background(Chrome.palette.sidebarAction, in: RoundedRectangle(cornerRadius: 8))
                .opacity(hovered ? 1 : 0.85)
                .contentShape(RoundedRectangle(cornerRadius: 8))
        }
    }
}

/// A helper's error over the panes' bottom edge: a full-width bar, or on Liquid Glass a glass panel floating in from
/// the edges like the find bar, its Dismiss on the panel's glass with the strip buttons' hover capsule.
private struct HelperErrorBar: View {
    @Environment(\.appTypography) private var typography
    let error: String
    let dismiss: () -> Void

    var body: some View {
        if LiquidGlassStore.shared.active {
            HStack {
                message
                Spacer()
                Button(action: dismiss) {
                    Text("Dismiss").padding(.horizontal, 10).padding(.vertical, 4)
                        .modifier(StripActionHover()).contentShape(Capsule())
                }.buttonStyle(.plain)
            }
            .padding(.leading, 14).padding(.trailing, 6).padding(.vertical, 6)
            .liquidGlass(in: RoundedRectangle(cornerRadius: 12, style: .continuous))
            .padding(8)
        } else {
            HStack {
                message
                Spacer()
                Button("Dismiss", action: dismiss)
            }.padding(8).background(Chrome.sidebar)
        }
    }

    private var message: some View { Text(error).font(typography, .body).textSelection(.enabled) }
}

/// A tab strip in the title row. `leading` carries the traffic-light inset, sidebar toggle, and space
/// name; a visible sidebar carries them instead.
struct TitlebarPlacement: Equatable {
    var leading = false
}

/// The sidebar toggle that leads the title row.
struct TitleRowLeading: View {
    let controller: AppDelegate
    /// The strip's host mark follows the toggle.
    var marked = false

    var body: some View {
        // Before the host mark, the mark's own gap, so toggle, mark and track sit evenly apart.
        SidebarToggle(controller: controller).padding(.trailing, marked ? StripHostMark.gap : 14)
    }
}

struct SidebarToggle: View {
    let controller: AppDelegate
    /// Leading the rail (full screen): a plain control like the glass panel header's, so it never reads as a space's disc.
    var onRail = false

    var body: some View {
        let visible = controller.sidebarVisible
        Button { controller.toggleSidebar() } label: {
            // Beside the rail outside full screen the toggle is in the title row, on glass like the strip's buttons.
            if LiquidGlassStore.shared.active && (controller.sidebarExpanded || onRail) {
                // Inside the glass panel: one of the header's matching controls.
                Image(systemName: "sidebar.left").modifier(GlassPanelControl())
            } else {
                Image(systemName: "sidebar.left").font(.system(size: 14))
                    .frame(width: 22, height: 20)
                    .modifier(SidebarToggleGlass())
                    .foregroundStyle(visible ? Chrome.ink : Chrome.muted)
            }
        }
        .buttonStyle(.plain)
        .help("Toggle sidebar · ⌘\\")
        .accessibilityLabel(visible ? "Hide sidebar" : "Show sidebar")
        .accessibilityIdentifier("sidebar-toggle")
    }
}

/// With Liquid Glass, outside the sidebar the toggle is a glass circle like the strips' buttons; on a split pane's glass
/// capsule it is a circle on the capsule. (Inside the glass sidebar panel it is a GlassPanelControl, so there is no glass on
/// glass.)
private struct SidebarToggleGlass: ViewModifier {
    @Environment(\.appTypography) private var typography
    @Environment(\.stripActionsMerged) private var onCapsule

    func body(content: Content) -> some View {
        if LiquidGlassStore.shared.active {
            let size = StripTab.glassTrackHeight(typography)
            if onCapsule {
                content.frame(minWidth: size, minHeight: size).modifier(StripActionHover()).contentShape(Capsule())
            } else {
                content.frame(minWidth: size, minHeight: size).liquidGlass(in: Capsule(), interactive: true).glassHover(Capsule())
                    .contentShape(Capsule())
            }
        } else {
            content.contentShape(Rectangle())
        }
    }
}

/// Tracking-only edge region: terminal input passes through everywhere except
/// the revealed button. Revealing it never changes the split or terminal size.
private struct FullScreenSidebarReveal: NSViewRepresentable {
    let theme: SidebarTheme
    let sidebarVisible: Bool
    /// The leading strip's host mark stands in for the button (TabBarPlacement.markReplacesSidebarToggle), or the
    /// rail's own toggle does.
    let suppressed: Bool
    /// A host mark laid over the button shows instead of it; the view still tracks the pointer and reports `revealed`.
    let hosted: Bool
    let pinned: Bool
    let rowHeight: CGFloat
    /// The button's circle: the host mark's size (StripHostMark.size).
    let buttonSize: CGFloat
    var revealed: (Bool) -> Void = { _ in }
    let toggle: () -> Void
    func makeNSView(context: Context) -> FullScreenSidebarRevealView { FullScreenSidebarRevealView() }
    func updateNSView(_ view: FullScreenSidebarRevealView, context: Context) {
        view.toggle = toggle
        let palette = SidebarPalette(theme: theme)
        view.button.contentTintColor = NSColor(palette.ink)
        // Match LayoutPicker over a header; floating over terminal content needs a fill, or glass with Liquid Glass.
        // Inside the glass sidebar panel it is a plain icon like the header's others: no glass on glass, no box.
        let liquid = LiquidGlassStore.shared.active
        view.size = buttonSize
        view.glass = liquid && !sidebarVisible
        view.button.layer?.backgroundColor = (pinned || view.glass ? NSColor.clear : NSColor(palette.window).withAlphaComponent(0.95)).cgColor
        view.button.layer?.borderColor = (liquid ? NSColor.clear : NSColor(palette.border)).cgColor
        view.button.appearance = NSAppearance(named: palette.isDark ? .darkAqua : .aqua)
        view.revealed = revealed
        view.hosted = hosted
        view.suppressed = suppressed
        view.pinned = pinned
        view.rowHeight = rowHeight
        view.button.toolTip = "Toggle sidebar · ⌘\\"
        view.button.setAccessibilityLabel(sidebarVisible ? "Hide sidebar" : "Show sidebar")
    }
}

final class FullScreenSidebarRevealView: NSView {
    let button = NSButton()
    var toggle: (() -> Void)?
    var rowHeight: CGFloat = 30 {
        didSet {
            guard rowHeight != oldValue else { return }
            alignButton()
            updateTrackingAreas()
        }
    }
    /// The button is a circle this size (the host mark's), whether or not its glass shows, so it keeps its frame as
    /// the sidebar slides over it.
    var size: CGFloat = 26 {
        didSet {
            guard size != oldValue else { return }
            alignButton()
            updateTrackingAreas()
        }
    }
    /// With Liquid Glass the button floats on a glass capsule behind it, shown and hidden with it. The capsule
    /// fades with the sidebar's slide instead of popping in, so the button doesn't flicker as the sidebar toggles.
    var glass = false {
        didSet {
            guard glass != oldValue else { return }
            if glass, glassView == nil, #available(macOS 26, *) {
                let effect = NSGlassEffectView()
                effect.alphaValue = 0
                addSubview(effect, positioned: .below, relativeTo: button)
                glassView = effect
                alignButton(); buttonHidden = button.isHidden
            }
            transition { self.glassView?.alphaValue = self.glassAlpha }
        }
    }
    /// Runs changes over the sidebar's own duration (immediately with Reduce Motion or before the view shows).
    private func transition(_ changes: @escaping () -> Void) {
        guard window != nil, !MotionStore.reduced else { changes(); return }
        NSAnimationContext.runAnimationGroup { context in
            context.duration = InterfaceMotion.sidebarDuration
            context.allowsImplicitAnimation = true
            changes()
        }
    }
    private var glassView: NSView?
    private var buttonHidden: Bool {
        get { button.isHidden }
        set {
            button.isHidden = newValue; glassView?.isHidden = newValue
            // Reported after the update that changed it, which may be SwiftUI's own.
            let shown = !newValue
            DispatchQueue.main.async { [weak self] in self?.revealed?(shown) }
        }
    }
    var revealed: ((Bool) -> Void)?
    /// A host mark shows in the button's place: the button turns invisible and leaves clicks to the mark.
    var hosted = false {
        didSet {
            guard hosted != oldValue else { return }
            // Crossfades with the mark scaling in or out over it.
            transition { self.button.alphaValue = self.buttonAlpha; self.glassView?.alphaValue = self.glassAlpha }
        }
    }
    var pinned = false {
        didSet {
            guard pinned != oldValue else { return }
            dismissal?.cancel(); dismissal = nil
            if pinned { buttonHidden = suppressed }
            else if let window { updatePointer(at: convert(window.mouseLocationOutsideOfEventStream, from: nil)) }
        }
    }
    /// Hidden for good, edge included, while the strip's host mark or the rail's toggle stands in for it. It fades out
    /// as the mark scales in, and back in as the mark goes.
    var suppressed = false {
        didSet {
            guard suppressed != oldValue else { return }
            dismissal?.cancel(); dismissal = nil
            fadeButton(shown: !suppressed && pinned)
        }
    }
    /// The button's and its glass's resting opacity.
    private var buttonAlpha: CGFloat { hosted ? 0 : 1 }
    private var glassAlpha: CGFloat { glass && !hosted ? 1 : 0 }
    private func fadeButton(shown: Bool) {
        guard window != nil, !MotionStore.reduced else { buttonHidden = !shown; return }
        if shown && buttonHidden {
            button.alphaValue = 0; glassView?.alphaValue = 0
            buttonHidden = false
        }
        NSAnimationContext.runAnimationGroup({ context in
            context.duration = InterfaceMotion.viewDuration
            context.allowsImplicitAnimation = true
            button.animator().alphaValue = shown ? buttonAlpha : 0
            glassView?.animator().alphaValue = shown ? glassAlpha : 0
        }, completionHandler: { [weak self] in
            MainActor.assumeIsolated {
                // A later change may have shown it again meanwhile.
                guard let self, !shown, self.suppressed || !self.pinned else { return }
                self.buttonHidden = true
                self.button.alphaValue = self.buttonAlpha; self.glassView?.alphaValue = self.glassAlpha
            }
        })
    }
    private var areas: [NSTrackingArea] = []
    private var dismissal: DispatchWorkItem?
    override var isFlipped: Bool { true }
    override var isOpaque: Bool { false }

    init() {
        super.init(frame: .zero)
        alignButton()
        button.title = ""; button.isBordered = false
        button.image = NSImage(systemSymbolName: "sidebar.left", accessibilityDescription: nil)?
            .withSymbolConfiguration(NSImage.SymbolConfiguration(pointSize: 14, weight: .regular))
        button.wantsLayer = true
        button.layer?.borderWidth = 1
        button.focusRingType = .none
        button.setAccessibilityIdentifier("fullscreen-sidebar-toggle")
        button.target = self; button.action = #selector(clicked)
        button.isHidden = true
        addSubview(button)
    }
    required init?(coder: NSCoder) { fatalError("init(coder:) is unsupported") }
    private func alignButton() {
        // Match the tab controls as font size and native/tmux row heights change.
        button.frame = NSRect(x: Chrome.sidebarButtonInset, y: (rowHeight - size) / 2, width: size, height: size)
        button.layer?.cornerRadius = size / 2
        glassView?.frame = button.frame
        if #available(macOS 26, *) { (glassView as? NSGlassEffectView)?.cornerRadius = button.frame.height / 2 }
    }
    override func hitTest(_ point: NSPoint) -> NSView? {
        let local = convert(point, from: superview)
        guard !hosted, !button.isHidden, button.frame.contains(local) else { return nil }
        return button
    }
    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        areas.forEach(removeTrackingArea)
        areas = [NSRect(x: 0, y: 0, width: 14, height: bounds.height), button.frame.insetBy(dx: -6, dy: -6)].map {
            NSTrackingArea(rect: $0, options: [.mouseEnteredAndExited, .activeInKeyWindow], owner: self)
        }
        areas.forEach(addTrackingArea)
    }
    override func mouseEntered(with event: NSEvent) { updatePointer(at: convert(event.locationInWindow, from: nil)) }
    override func mouseExited(with event: NSEvent) { updatePointer(at: convert(event.locationInWindow, from: nil)) }
    func updatePointer(at point: NSPoint) {
        dismissal?.cancel(); dismissal = nil
        guard !suppressed else { buttonHidden = true; return }
        let edge = NSRect(x: 0, y: 0, width: 14, height: bounds.height)
        if pinned || edge.contains(point) || button.frame.insetBy(dx: -6, dy: -6).contains(point) {
            buttonHidden = false
        } else {
            let task = DispatchWorkItem { [weak self] in self?.buttonHidden = true; self?.dismissal = nil }
            dismissal = task
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.2, execute: task)
        }
    }
    override func viewWillMove(toWindow newWindow: NSWindow?) {
        dismissal?.cancel(); dismissal = nil; buttonHidden = suppressed || !pinned
        super.viewWillMove(toWindow: newWindow)
    }
    @objc private func clicked() { toggle?() }
}

/// The window's title follows the active tab's label. Leaf views read it, so a title change re-renders them
/// instead of MainView and everything below it.
@MainActor private func windowTitle(_ workspace: Workspace, settings: SettingsStore, runtime: TerminalRuntime = .shared) -> String {
    guard let space = workspace.current else { return "Dispatch" }
    let automatic = settings.values.automaticTabNames
    let tab = space.containers.first { $0.id == space.selectedContainer }.map { runtime.label(for: $0, automatic: automatic) }
        ?? space.activeTab.map { runtime.label(for: workspace.liveTab($0.id) ?? $0, automatic: automatic) }
    return "\(tab ?? "Terminal") — \(workspace.liveName(space))"
}

private struct MainTitleText: View {
    let workspace: Workspace
    let settings: SettingsStore
    let offline: Bool
    @Environment(\.terminalRuntime) private var environmentRuntime

    var body: some View {
        Text(windowTitle(workspace, settings: settings, runtime: environmentRuntime ?? .shared))
            + Text(offline ? " · offline" : "").foregroundColor(Color(red: 217/255, green: 179/255, blue: 106/255))
    }
}

private struct WindowTitleSync: View {
    let workspace: Workspace
    let settings: SettingsStore
    let controller: AppDelegate

    var body: some View {
        Color.clear.onChange(of: windowTitle(workspace, settings: settings, runtime: controller.runtime)) { _, title in controller.window.title = title }
    }
}

/// The window color behind everything, with a hole where the terminals are while they are translucent, so the desktop
/// shows through terminals only and the sidebar's glass still sees the window color.
private struct MainBackdrop: View {
    let hole: Anchor<CGRect>?

    struct ContentFrame: PreferenceKey {
        static let defaultValue: Anchor<CGRect>? = nil
        static func reduce(value: inout Anchor<CGRect>?, nextValue: () -> Anchor<CGRect>?) { value = nextValue() ?? value }
    }

    var body: some View {
        GeometryReader { proxy in
            Path { path in
                path.addRect(CGRect(origin: .zero, size: proxy.size))
                if let hole { path.addRect(proxy[hole]) }
            }.fill(Chrome.window, style: FillStyle(eoFill: true))
        }
    }
}
