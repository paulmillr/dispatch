import SwiftUI

/// Where a tab strip sits in the window; shared by the strip and a tmux pane's header so they line up.
struct TabBarPlacement {
    var titlebar: TitlebarPlacement?
    /// Full screen without a sidebar: this strip leads the window and makes room for the floating sidebar button.
    var sidebarSlot = false

    /// Where the strip's content starts: after the window controls, past the full-screen sidebar button, or at the
    /// strip inset. Only the strip leading the window makes that room; the strips below it keep the full width.
    /// Beside the sidebar's rail the lights reach over the rail into the strip's row, so it starts the rail sooner.
    @MainActor func leading(_ window: WindowState, sidebarVisible: Bool) -> CGFloat {
        if sidebarSlot { return 0 }
        if titlebar?.leading == true {
            let rail = sidebarVisible && window.sidebarRail && !window.isFullScreen ? window.railWidth + 1 : 0
            return max(Chrome.stripInset, window.controlsInset - rail)
        }
        return Chrome.stripInset
    }
}

extension TabBarPlacement {
    /// With the sidebar hidden, the strip leading the window stands in its host mark for the sidebar toggle whenever
    /// it has one (remote tabs, or other spaces to switch to): the mark's click shows the sidebar. Full screen asks
    /// whether that strip is a tab strip at all (a tmux pane header has no mark); the title row always is one.
    @MainActor static func markReplacesSidebarToggle(space: Space?, workspace: Workspace, sidebarVisible: Bool,
                                                     fullScreen: Bool) -> Bool {
        guard !sidebarVisible, let space else { return false }
        guard workspace.lastingSpaceCount > 1 || leadingStripHost(space) != nil else { return false }
        // Vertical tabs has no strip: the toggle floats beside the window's controls (MainView).
        guard fullScreen else { return !workspace.verticalTabs }
        if space.structured { return WindowTabBar.showsTabs(space: space, verticalTabs: workspace.verticalTabs) }
        guard let pane = space.panes.first(where: { $0.id == space.layout.paneIDs.first }) else { return false }
        return PaneView.showsTabs(pane: pane, space: space, verticalTabs: workspace.verticalTabs)
    }

    /// The host the strip leading the window shows for its own tabs, as PaneView and WindowTabBar ask for it.
    @MainActor private static func leadingStripHost(_ space: Space) -> StripHost? {
        let ssh = TerminalRuntime.shared.ssh
        if space.structured {
            let first = space.windowPresentation?.layout.paneIDs.first
            let windows = space.windowPresentation?.groups.first { $0.id == first }
                .map { group in group.windows.compactMap { id in space.windows.first { $0.id == id } } } ?? space.windows
            return ssh.stripHost(active: space.activeTab, among: windows.flatMap(\.terminals))
        }
        guard let pane = space.panes.first(where: { $0.id == space.layout.paneIDs.first }) else { return nil }
        return ssh.stripHost(active: pane.activeTab, among: pane.tabs)
    }
}

extension StripTab.Style {
    /// Flat chrome is the ruled strip in a window and full screen alike; Liquid Glass has its own outlined pills.
    @MainActor static func current(_ window: WindowState) -> Self {
        LiquidGlassStore.shared.active ? .outlined : .strip
    }
}

extension StripTab {
    /// The window's title row, which the traffic lights center in (MainWindow.titleBarHeight): 38 points on Liquid
    /// Glass, room for the glass track and for the lights inside the sidebar panel's corner; 30 for flat chrome, its
    /// strip's height in a window and full screen alike.
    @MainActor static func titleRowHeight(_ typography: AppTypography) -> CGFloat {
        typography.expanded(LiquidGlassStore.shared.active ? 38 : 30)
    }

    /// Every strip is the title row's height, in a window and full screen, and on every row. A split pane's glass
    /// capsule keeps a lone strip's margin above its track but none below, so the content starts right under it while
    /// the track stays level with the traffic lights and the other rows.
    @MainActor static func barHeight(titlebar: TitlebarPlacement?, style: Style, split: Bool = false,
                                     typography: AppTypography) -> CGFloat {
        let height = typography.expanded(style == .outlined ? 38 : 30)
        guard style == .outlined && split else { return height }
        return (height + glassTrackHeight(typography)) / 2
    }
}

/// The strip above a native pane or a tmux window group: the pane badge, the scrolling tabs, the new-tab button,
/// the mode switch (terminal, chat, files) and the layout picker. Callers supply each tab's row and what selecting and creating tabs means.
struct TabBar<Row: View>: View {
    @Environment(\.appTypography) private var typography
    @MotionReduced private var reduceMotion
    let ids: [UUID]
    let selected: UUID?
    let space: Space
    let workspace: Workspace
    let controller: AppDelegate
    let placement: TabBarPlacement
    /// The pane the shortcut badge focuses, and whether it is the focused one.
    let paneID: UUID
    let paneFocused: Bool
    /// The active terminal's chat session, whose tab the mode switch acts on; nil when the selected tab has no switch
    /// of its own (a server window split into panes switches each pane in its header).
    let chatSession: ChatSession?
    /// Some tab in the strip has a switch, so it keeps its place on the others.
    let reservesChatSwitch: Bool
    let showsLayoutPicker: Bool
    let hostTint: HostTint?
    /// Leads a lone strip's tabs (StripHostMark).
    var host: StripHost?
    /// Built only while the overflow control shows.
    let overflowItems: () -> [TabOverflowControl.Item]
    let select: (UUID) -> Void
    let newTab: () -> Void
    /// Laid over the tab list, behind the tabs' own overlays: e.g. a drop target appending to the strip.
    var listOverlay: AnyView?
    @ViewBuilder let row: (_ id: UUID, _ width: CGFloat, _ hovered: Bool) -> Row

    @State private var barWidth: CGFloat = 0
    @State private var stripWidth: CGFloat = 0
    /// The tabs' glass track, with the host mark, pane badge and overflow control before it.
    @State private var trackWidth: CGFloat = 0
    /// The overflow control's width while it shows, which the tabs' viewport leaves to it.
    @State private var overflowWidth: CGFloat = 0
    @State private var frames: [UUID: CGRect] = [:]
    @State private var scrollOffset: CGFloat = 0
    @State private var hovered: UUID?
    /// The space's panes (or window groups) each have a strip.
    private var split: Bool { space.numberedPaneIDs.count > 1 }
    private var glass: Bool { LiquidGlassStore.shared.active && style == .outlined }
    /// A split pane's glass strip is one capsule holding its badge, tabs and buttons (StripCapsule). A lone glass
    /// strip draws separate shapes: the tab track, the new-tab circle and a pill for the pane's buttons
    /// (StripActionsPill).
    private var capsule: Bool { glass && split }
    private var pill: Bool { glass && !split }
    /// Whether the lone strip's button pill has anything in it.
    private var hasPaneActions: Bool { chatSession != nil || reservesChatSwitch || showsLayoutPicker }

    private var style: StripTab.Style { .current(controller.windowState) }
    private var height: CGFloat { StripTab.barHeight(titlebar: placement.titlebar, style: style, split: split, typography: typography) }
    /// The tabs' row: the strip's height, or inside a split pane's capsule the capsule's.
    private var rowHeight: CGFloat { capsule ? StripTab.glassTrackHeight(typography) : height }
    /// Tabs take the host color with Liquid Glass; flat chrome keeps just the pane's top border.
    private var tabTint: HostTint? { RemoteTabHighlight.current == .fade ? hostTint : nil }
    private var edges: TabStripEdges {
        TabStripEdges(frames: frames, scroll: scrollOffset, viewport: tabViewport)
    }
    /// The host mark: a lone strip's, or in a split layout only the first pane's; the others show their host by tint
    /// alone. With other spaces to switch to, a local strip leads with the Mac's muted mark, in a window and full screen
    /// alike. A visible sidebar already lists the spaces under their hosts, so it takes the mark's place.
    private var mark: StripHost? {
        guard !controller.sidebarVisible else { return nil }
        // The strip leading the window always carries it, so it can stand in for the sidebar toggle.
        guard !split || space.numberedPaneIDs.first == paneID || placement.sidebarSlot || placement.titlebar?.leading == true
        else { return nil }
        if let host { return host }
        guard workspace.lastingSpaceCount > 1 else { return nil }
        return StripHost(record: .local, tint: nil)
    }
    /// A window's title row with a lone strip of one tab: just the tab's title, like a window title, without the track.
    private var bareTitle: Bool { pill && placement.titlebar != nil && ids.count == 1 }
    /// The mark's circle and gap before the track, or none.
    private var markWidth: CGFloat { mark == nil ? 0 : StripHostMark.width(typography) }
    /// The pane's tab-digit key, which a split pane's strip shows after the host mark, so the mark keeps the place of
    /// the sidebar toggle it stands in for. None in the title row, which leads with the window's controls, in a narrow
    /// strip, or with tabs unbound (the pane border marks focus then).
    private var badgeNumber: Int? {
        guard placement.titlebar?.leading != true, barWidth >= 260, space.usesPaneShortcuts,
              !KeyGroupsStore.shared.current.tabs.isEmpty else { return nil }
        return space.paneShortcutNumber(for: paneID)
    }
    /// The badge and its gap before the tabs, or none. Glass tabs outline from their edge, so it leaves them 2 more.
    private var badgeWidth: CGFloat {
        badgeNumber.map { PaneShortcutBadge.width(number: $0, glass: capsule, typography: typography) + (style == .strip ? 0 : 2) } ?? 0
    }
    /// Whenever the tabs overflow, however narrow the strip: a split pane's strip has no other way to the hidden tabs.
    /// Except where the control would leave the selected tab no room to be closed: the selected tab comes first.
    private var showsOverflow: Bool { ids.count > 1 && overflowing && roomBesideOverflow }
    /// The selected tab's close target (the strip's minimum, `tabStrip`) fits beside the control. Its width is
    /// estimated until measured, so the control never shows for one frame only to give way.
    private var roomBesideOverflow: Bool {
        let control = overflowWidth > 0 ? overflowWidth : typography.expanded(72)
        return stripWidth - markWidth - badgeWidth - control >= Self.closableTabWidth
    }
    /// The narrowest a selected tab still shows its close button at.
    static var closableTabWidth: CGFloat { 48 }
    /// This strip leads the window with its host mark in place of the sidebar toggle (markReplacesSidebarToggle).
    private var replacesToggle: Bool {
        mark != nil && (placement.sidebarSlot || placement.titlebar?.leading == true)
            && TabBarPlacement.markReplacesSidebarToggle(space: space, workspace: workspace,
                                                         sidebarVisible: controller.sidebarVisible,
                                                         fullScreen: controller.windowState.isFullScreen)
    }
    /// The mark, and the sidebar toggle it stands in for, scale in and out. The animation rides on the transition, so
    /// it moves only them.
    private var markTransition: AnyTransition {
        (reduceMotion ? AnyTransition.opacity : .scale(scale: 0.4).combined(with: .opacity))
            .animation(InterfaceMotion.animation(reduce: reduceMotion))
    }
    /// The full-screen sidebar button's slot; just the strip inset once the mark replaces the button. Before the host mark it ends the mark's gap after the button's
    /// circle (the mark's size), so button, mark and track sit evenly apart.
    private var sidebarSlotWidth: CGFloat {
        if replacesToggle { return Chrome.stripInset }
        return mark == nil ? Chrome.sidebarSlotWidth(typography)
            : Chrome.sidebarButtonInset + StripHostMark.size(typography).width + StripHostMark.gap
    }
    /// The tabs' scroll viewport: the track less the mark, badge and overflow control before the tabs. The mark's and
    /// badge's widths apply in the same update that shows them, so the tabs never lay out for a frame at the width they
    /// had without them.
    private var tabViewport: CGFloat { max(0, trackWidth - markWidth - badgeWidth - (showsOverflow ? overflowWidth : 0)) }
    /// Measured against the whole strip, not the viewport the overflow control narrows: tab widths follow the
    /// viewport, so showing the control could otherwise end the overflow that showed it, looping layout.
    private var overflowing: Bool {
        // Tabs shrink to fit the strip, so only their floor can overflow it.
        CGFloat(ids.count) * StripTab.minimumWidth(typography) > stripWidth - markWidth - badgeWidth
    }

    var body: some View {
        HStack(spacing: 0) {
            if placement.sidebarSlot { Color.clear.frame(width: sidebarSlotWidth) }
            if placement.titlebar?.leading == true {
                if !replacesToggle {
                    TitleRowLeading(controller: controller, marked: markWidth > 0)
                        .transition(markTransition)
                }
            }
            // Preserve the selected tab's close target in minimum-width panes.
            tabStrip.frame(minWidth: Self.closableTabWidth)
            // Tabs always fill the strip (or scroll), so the button simply follows it: no offset from measured
            // tab frames, which lag a resize or a tmux window update and slid the button over the tabs.
            // On a split pane's capsule the buttons sit on its glass. On a lone glass strip new tab acts on the strip, so
            // it is its own circle beside the track; the mode switch and layout act on the pane and space and share a pill
            // after it. Flat strips keep plain buttons with their own gaps.
            Button(action: newTab) { NewTabLabel(style: style) }
                .help("New Tab · ⌘T").accessibilityLabel("Create new tab")
            // Nautical's top-right strip keeps the harbour's clock, in UTC as a vessel traffic service logs.
            if showsLayoutPicker && SidebarThemeStore.shared.current == .nautical {
                HarbourClock().padding(.leading, 8)
            }
            HStack(spacing: glass ? 0 : 6) {
                if let chatSession {
                    ChatModeSwitch(session: chatSession, coordinator: TerminalRuntime.shared.chat).fixedSize()
                } else if reservesChatSwitch {
                    ChatModeSwitchSlot(dimmed: pill)
                }
                // The top-right strip only, so the picker keeps its place across spaces; one tab has no layout to choose.
                if showsLayoutPicker { LayoutPicker(space: space, workspace: workspace) }
            }
            // No pill when the strip has neither control: an empty one would draw a stray glass dot.
            .stripActionsPill(pill && hasPaneActions)
            .padding(.leading, glass ? 0 : 6)
        }
        // A split pane's capsule spans the strip inside its padding and sits at its bottom: a lone strip's margin
        // above it, none below.
        .stripCapsule(capsule, tint: tabTint)
        .padding(.leading, placement.leading(controller.windowState, sidebarVisible: controller.sidebarVisible))
        .padding(.trailing, Chrome.stripInset)
        // A split pane's capsule clips what it holds, so its mark's ripple and pulse are drawn over it instead.
        .overlayPreferenceValue(HostMarkEffectsAnchor.self) { effects in
            if let effects {
                GeometryReader { proxy in
                    let frame = proxy[effects.bounds]
                    HostMarkEffects(trigger: effects.trigger, color: effects.color, connecting: effects.connecting)
                        .frame(width: frame.width, height: frame.height)
                        .position(x: frame.midX, y: frame.midY)
                }
                .allowsHitTesting(false)
            }
        }
        .buttonStyle(.plain).frame(height: height, alignment: .bottom)
        .foregroundStyle(tabTint?.tabControl ?? Chrome.ink)
        .glassBar(style)
        .hostTintStrip(hostTint, surface: LiquidGlassStore.shared.active ? .none : .solid)
        .background(GeometryReader { proxy in
            Color.clear.onAppear { barWidth = proxy.size.width }
                .onChange(of: proxy.size.width) { _, value in barWidth = value }
        })
    }

    private var tabStrip: some View {
        ScrollViewReader { scroll in
            GeometryReader { available in
                tabList(width: available.size.width, scroll: scroll)
            }.background(GeometryReader { proxy in
                Color.clear.onAppear { stripWidth = proxy.size.width }
                    .onChange(of: proxy.size.width) { _, value in stripWidth = value }
            })
            .onAppear { scrollToSelected(scroll) }
            .onChange(of: selected) { _, _ in scrollToSelected(scroll) }
            .onChange(of: ids) { _, _ in scrollToSelected(scroll) }
        }
    }

    private func tabList(width: CGFloat, scroll: ScrollViewProxy) -> some View {
        let tabWidth = StripTab.width(count: ids.count, viewport: tabViewport, typography: typography)
        let list = ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 0) {
                ForEach(ids, id: \.self) { id in
                    row(id, tabWidth, hovered == id)
                        .tabStripEdge(id)
                        .onHover { inside in
                            if inside { hovered = id }
                            else if hovered == id { hovered = nil }
                        }
                }
                Spacer(minLength: 0)
            }.frame(minWidth: max(0, width - markWidth - badgeWidth - (showsOverflow ? overflowWidth : 0)),
                    minHeight: rowHeight, alignment: .leading)
                .tabStripContent()
        }
        .tabStripGeometry(frames: $frames, scroll: $scrollOffset)
        .onAppear { trackWidth = width }
        .onChange(of: width) { _, width in trackWidth = width; scrollToSelected(scroll) }
        .tabStripFade(edges)
        // The host mark leads, where the sidebar toggle it stands in for would be, then the pane's badge and the overflow
        // control; the viewport already left room for them. Badge and control ease aside as the mark comes or goes, as
        // the tabs do.
        return HStack(spacing: 0) {
            if let mark {
                StripHostMark(host: mark, controller: controller)
                    .transition(markTransition)
            }
            Group {
                if let number = badgeNumber {
                    PaneShortcutBadge(number: number, focused: paneFocused,
                                      feedbackID: workspace.paneFocusFeedback?.paneID == paneID ? workspace.paneFocusFeedback?.id : nil,
                                      glass: capsule) {
                        workspace.selectPane(at: number - 1)
                    }
                    .padding(.trailing, style == .strip ? 0 : 2)
                }
                if showsOverflow {
                    TabOverflowControl(items: overflowItems(), selected: selected, edges: edges, scroll: scroll, select: select)
                        .padding(.trailing, 6)
                        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { overflowWidth = $0 }
                }
            }
            .animation(nil, value: typography)
            .animation(InterfaceMotion.animation(reduce: reduceMotion), value: mark != nil)
            list.tabStripGlass(pill, tint: tabTint, bare: bareTitle)
                // The tabs ease to their new width as the mark comes or goes. Keyed to that alone and scoped to the
                // tabs, so nothing else changing in the same update (a font size, the sidebar) animates with it. The
                // mark follows the sidebar, so a font size landing with a sidebar toggle snaps the tabs instead.
                .animation(nil, value: typography)
                .animation(InterfaceMotion.animation(reduce: reduceMotion), value: mark != nil)
        }
        .frame(maxHeight: .infinity)
        .overlay { listOverlay }
    }

    private func scrollToSelected(_ scroll: ScrollViewProxy) {
        if let selected { scroll.scrollTo(selected) }
    }
}

/// Nautical's UTC clock in the strip.
struct HarbourClock: View {
    @Environment(\.appTypography) private var typography
    private static let format = Date.VerbatimFormatStyle(
        format: "\(hour: .twoDigits(clock: .twentyFourHour, hourCycle: .zeroBased)):\(minute: .twoDigits):\(second: .twoDigits)",
        timeZone: TimeZone(identifier: "UTC")!, calendar: Calendar(identifier: .gregorian))
    var body: some View {
        TimelineView(.periodic(from: .now, by: 1)) { timeline in
            HStack(spacing: 4) {
                Text(timeline.date, format: Self.format).monospacedDigit().foregroundStyle(Chrome.muted)
                Text("UTC").foregroundStyle(Chrome.palette.detail)
            }
        }
        .font(HarbourType.mono(typography.size(offset: -2))).fixedSize()
        .accessibilityIdentifier("harbour-clock")
    }
}
