import SwiftUI
import AppKit

struct PaneView: View {
    @Environment(\.appTypography) private var typography
    let pane: Pane
    let space: Space
    let workspace: Workspace
    let settings: SettingsStore
    let controller: AppDelegate
    var isPresented = true
    /// Native panes put their strip in the title row; tmux panes leave it to the window strip.
    var titlebar: TitlebarPlacement?
    private var inTitlebar: Bool { titlebar != nil }
    /// Height of an outer tmux window strip laid over this pane's top edge (Liquid Glass).
    var stripInset: CGFloat = 0
    @MotionReduced private var reduceMotion
    /// This pane's strip shows its ⌘N badge, which marks focus in place of the accent border.
    @State private var shortcutBadgeShown = false
    private var hostTint: HostTint? { pane.activeTab.flatMap { TerminalRuntime.shared.ssh.tint(for: $0) } }
    /// Tabs take the host color with Liquid Glass; flat chrome keeps just the pane's top border.
    private var tabTint: HostTint? { RemoteTabHighlight.current == .fade ? hostTint : nil }
    private var window: Space.Window? { space.windows.first { $0.arrangement.panes.contains { $0.id == pane.id } } }
    /// Live: a title change re-renders the views that show it, not the window (`Workspace.liveTab`).
    private func label(_ tab: TerminalTab) -> String {
        TerminalRuntime.shared.label(for: workspace.liveTab(tab.id) ?? tab, automatic: settings.values.automaticTabNames)
    }
    private var activeLabel: String? { pane.activeTab.map(label) }
    private var tabStyle: StripTab.Style { .current(controller.windowState) }
    /// Off the title row (full screen), the strip shows only when there are tabs or panes to choose between. Vertical
    /// tabs (the sidebar lists them) never shows one: the pane's content takes its whole height, its mode switch (and
    /// the top-right pane's layout picker) floating at its corner.
    static func showsTabs(pane: Pane, space: Space, verticalTabs: Bool) -> Bool {
        !verticalTabs && !space.structured && (pane.tabs.count > 1 || space.panes.count > 1)
    }
    private var showTabs: Bool {
        (!space.structured && inTitlebar && !workspace.verticalTabs)
            || Self.showsTabs(pane: pane, space: space, verticalTabs: workspace.verticalTabs)
    }
    /// A server window's pane header; vertical tabs lists the window's panes in the sidebar instead.
    private var hasTmuxHeader: Bool { !workspace.verticalTabs && space.structured && (window?.arrangement.panes.count ?? 0) > 1 }
    /// With Liquid Glass the strip lies over the content, so the glass has the terminal or chat behind it.
    private var glassStrip: Bool { LiquidGlassStore.shared.active }
    private var overlaidStrip: Bool { glassStrip && showTabs && !hasTmuxHeader }
    /// How much of the content's top a glass strip covers: this pane's own, or an outer tmux strip's.
    private var contentInset: CGFloat { overlaidStrip ? tabBarHeight : hasTmuxHeader ? 0 : stripInset }
    private var tabBarHeight: CGFloat {
        StripTab.barHeight(titlebar: titlebar, style: tabStyle, split: space.numberedPaneIDs.count > 1, typography: typography)
    }

    private var floatingChatSwitch: Bool {
        if workspace.verticalTabs { return true }
        guard let window else { return !showTabs }
        return !inTitlebar && window.arrangement.panes.count == 1 && !WindowTabBar.showsTabs(space: space, verticalTabs: false)
    }
    /// Vertical tabs with the sidebar hidden (its tabs' tray holds the picker otherwise): the top-right pane's floating switch
    /// has the layout picker beside it, as its strip would. In a server window, the window's top-right pane, in the
    /// top-right window group when the windows are split.
    private var floatingLayout: Space? {
        guard workspace.verticalTabs, !controller.sidebarVisible, space.layoutTabCount > 1 else { return nil }
        guard let window else { return pane.id == space.layout.topRightPaneID ? space : nil }
        guard window.arrangement.layout.topRightPaneID == pane.id else { return nil }
        if let presentation = space.windowPresentation, presentation.groups.count > 1,
           presentation.groups.first(where: { $0.selected == window.id })?.id != presentation.layout.topRightPaneID {
            return nil
        }
        return space
    }
    private var placement: TabBarPlacement {
        TabBarPlacement(titlebar: titlebar,
                        sidebarSlot: controller.windowState.isFullScreen && !controller.sidebarVisible && pane.id == space.layout.paneIDs.first
                            && (!space.structured || space.windows.count <= 1))
    }
    private var stripLeading: CGFloat { placement.leading(controller.windowState, sidebarVisible: controller.sidebarVisible) }
    /// Beside the rail the title row runs across the window, the traffic lights over the rail and the top-left pane's
    /// corner: there the pane's edge leaves out the row up to its strip, so the lights never sit on its border (it starts
    /// under the row, as the sidebar's divider does).
    private var lightsNotch: CGSize? {
        guard titlebar?.leading == true, controller.sidebarRail, !controller.windowState.isFullScreen else { return nil }
        return CGSize(width: stripLeading, height: tabBarHeight)
    }

    var body: some View {
        // Under a glass strip the banner floats just below it instead of pushing the content down.
        let floatsBanner = overlaidStrip || (stripInset > 0 && !hasTmuxHeader)
        VStack(spacing: 0) {
            if hasTmuxHeader {
                tmuxPaneHeader.padding(.leading, stripLeading - Chrome.stripInset).padding(.top, stripInset)
            } else if showTabs && !overlaidStrip {
                tabBar
            }
            if !floatsBanner, space.focusedPane == pane.id { AttentionBanner(controller: controller) }
            if let tab = pane.activeTab {
                Group {
                    if tab.isConnecting {
                        VStack(spacing: 10) {
                            ProgressView().controlSize(.small)
                            Text("Connecting…").foregroundStyle(Chrome.muted)
                        }.frame(maxWidth: .infinity, maxHeight: .infinity).padding(.top, contentInset)
                    } else { tabContent(tab).environment(\.glassStripInset, contentInset) }
                }
            }
        }
        .overlay(alignment: .top) {
            if floatsBanner {
                VStack(spacing: 0) {
                    if overlaidStrip { tabBar }
                    if space.focusedPane == pane.id { AttentionBanner(controller: controller) }
                }.padding(.top, overlaidStrip ? 0 : stripInset)
            }
        }
        // The host's edge across the pane's top only where nothing else marks it: the sidebar shows the host, and with
        // two tabs or more their strip is tinted already.
        .hostTintBorder(!space.structured && !controller.sidebarVisible && pane.tabs.count <= 1 ? hostTint : nil,
                        surfaceID: pane.activeTab?.focusedSurfaceID,
                        stripHeight: showTabs ? tabBarHeight : 0)
        .frame(minWidth: 180, maxWidth: .infinity, minHeight: 120, maxHeight: .infinity)
        .font(typography.font(.label))
        .foregroundStyle(Chrome.ink)
        .onPreferenceChange(PaneShortcutBadgeShown.self) { shortcutBadgeShown = $0 }
        // The strip's accent-colored shortcut badge marks the focused pane when it shows; otherwise this border does.
        .overlay {
            if space.panes.count > 1 && !shortcutBadgeShown {
                Rectangle().strokeBorder(Chrome.accent.opacity(space.focusedPane == pane.id ? 0.35 : 0), lineWidth: 1)
                    .mask(NotchedRectangle(notch: lightsNotch))
                    .allowsHitTesting(false)
                    .animation(InterfaceMotion.animation(reduce: reduceMotion, duration: 0.14), value: space.focusedPane)
            }
        }
        .modifier(PaneFocusHighlight(workspace: workspace,
                                     paneID: !space.structured && space.focusedPane == pane.id && !shortcutBadgeShown ? pane.id : nil,
                                     notch: lightsNotch))
        .overlay {
            LocalReorder(edge: .pane, accepts: { item in
                guard case .tab(let id) = item else { return false }
                return workspace.canMoveTab(id, to: pane.id) && space.panes.contains { $0.id != pane.id && $0.tabs.contains { $0.id == id } }
            }) { item, _ in
                guard case .tab(let id) = item else { return }
                workspace.moveTab(id, to: pane.id)
            }
        }
        .environment(\.remoteTabHighlight, .current)
    }

    private func tabHoverDetails(_ tab: TerminalTab) -> SpaceHoverDetails {
        let host = workspace.hosts.terminals[tab.focusedSurfaceID]?.host ?? space.hostID
        return SpaceHoverDetails.make(tab: workspace.liveTab(tab.id) ?? tab, host: workspace.hosts.record(host), runtime: TerminalRuntime.shared)
    }

    private var tmuxPaneHeader: some View {
        HStack(spacing: 8) {
            tmuxPaneTitle
            // Every pane switches between its terminal, chat and files; a plain SSH login's switch dims instead.
            let chat = TerminalRuntime.shared.chat
            ChatModeSwitch(session: chat.session(for: pane.activeTab?.focusedSurfaceID ?? pane.selected), coordinator: chat).fixedSize()
            Button { controller.closeTab(pane.selected) } label: {
                CloseGlyph()
                    .frame(width: 24, height: glassStrip ? StripTab.glassTrackHeight(typography) : typography.expanded(26))
                    .contentShape(Rectangle())
            }.accessibilityLabel("Close pane").help("Close pane · asks first if something runs there")
        }
        // On glass a split pane's capsule like a native pane's strip, the strip's margin above it and none below; its
        // chat switch sits on the capsule's glass. Leading the window in full screen, it starts with the sidebar
        // button's slot, as a native strip does.
        .padding(.leading, placement.sidebarSlot ? Chrome.sidebarSlotWidth(typography) : glassStrip ? 12 : 0)
        .padding(.trailing, glassStrip ? 4 : 0)
        .stripCapsule(glassStrip, tint: tabTint)
        .padding(.horizontal, Chrome.stripInset)
        .frame(height: glassStrip ? StripTab.barHeight(titlebar: nil, style: .outlined, split: true, typography: typography)
                                  : typography.expanded(26), alignment: .bottom)
            .buttonStyle(.plain)
            // A container, so its switch and close button keep their own identifiers.
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("tmux-pane-header-\(pane.id)")
            .contextMenu {
                Button("Rename Pane…") { controller.rename(title: "Rename pane", value: activeLabel ?? "") { workspace.updateTab(pane.selected, customTitle: $0) } }
                Button("Move Pane to New Space") { workspace.moveTabToNewSpace(pane.selected) }
                Divider()
                Button("Detach") { controller.detachTab(pane.selected) }.help(MoveTargetsSection.detachHelp)
                Button("Terminate…") { controller.terminatePane(pane.selected) }
                Button("Close Pane") { controller.closeTab(pane.selected) }.help(MoveTargetsSection.closeHelp)
            }
    }

    private var tmuxPaneTitle: some View {
        HStack(spacing: 8) {
            AgentActivityGlyph(tabIDs: pane.tabs.flatMap(\.surfaceIDs), connecting: pane.tabs.flatMap(\.surfaceIDs).contains { workspace.hostMoveMotion.connecting.contains($0) })
            Text(window?.name ?? activeLabel ?? "Terminal").lineLimit(1).truncationMode(.middle)
            if (window?.terminals.count ?? 0) > 1 {
                Text(activeLabel ?? "").foregroundStyle(Chrome.muted).lineLimit(1).truncationMode(.middle)
            }
            Spacer(minLength: 0)
        }.frame(maxHeight: .infinity)
            .contentShape(Rectangle())
            .onTapGesture { workspace.selectTab(pane.selected) }
            .overlay {
                LocalReorder(item: .tab(pane.selected), edge: .horizontal,
                             spaceHover: pane.activeTab.map { tabHoverDetails($0) }, hoverFontSize: typography.tabSize,
                             dragLabel: activeLabel, select: { workspace.selectTab(pane.selected) },
                             accepts: { if case .tab(let id) = $0 { return workspace.canMoveTab(id, to: pane.id) }; return false }) { item, _ in
                    if case .tab(let id) = item { workspace.moveTab(id, to: pane.id) }
                }
            }
    }

    private var tabBar: some View {
        let chat = TerminalRuntime.shared.chat
        let session = chat.session(for: pane.activeTab?.focusedSurfaceID ?? pane.selected)
        return TabBar(ids: pane.tabs.map(\.id), selected: pane.selected, space: space, workspace: workspace, controller: controller,
                      placement: placement, paneID: pane.id, paneFocused: space.focusedPane == pane.id,
                      // Files are possible on every tab, so each one has the switch.
                      chatSession: session, reservesChatSwitch: true,
                      showsLayoutPicker: pane.id == space.layout.topRightPaneID && space.layoutTabCount > 1, hostTint: hostTint,
                      host: TerminalRuntime.shared.ssh.stripHost(active: pane.activeTab, among: pane.tabs),
                      overflowItems: { pane.tabs.map { .init(id: $0.id, title: label($0), surfaceIDs: $0.surfaceIDs) } },
                      select: { workspace.selectTab($0) },
                      newTab: { workspace.selectTab(pane.selected); workspace.newTab() },
                      listOverlay: AnyView(LocalReorder(edge: .pane, accepts: { if case .tab(let id) = $0 { return workspace.canMoveTab(id, to: pane.id) }; return false }) { item, _ in
                          guard case .tab(let id) = item, let last = pane.tabs.last else { return }
                          workspace.moveTab(id, to: pane.id, relativeTo: last.id, after: true)
                      })) { id, width, hovered in
            if let tab = pane.tabs.first(where: { $0.id == id }) { tabRow(tab, width: width, hovered: hovered) }
        }
    }

    private func tabRow(_ tab: TerminalTab, width: CGFloat, hovered: Bool) -> some View {
        let connecting = tab.surfaceIDs.contains { workspace.hostMoveMotion.connecting.contains($0) }
        return StripTab(title: label(tab), activityIDs: tab.surfaceIDs, connecting: connecting, shortcut: space.tabShortcut(for: tab.id),
                        width: width, selected: pane.selected == tab.id, hovered: hovered, hostTint: tabTint,
                        closeHelp: "Close tab",
                        select: { workspace.selectTab(tab.id) }, close: { controller.closeTab(tab.id) }, style: tabStyle,
                        divider: tabStyle == .outlined && StripTab.divider(after: tab.id, in: pane.tabs.map(\.id), selected: pane.selected),
                        alone: pane.tabs.count == 1)
        .accessibilityIdentifier("tab-\(tab.id)")
        .overlay { HostMoveMarker(motion: workspace.hostMoveMotion, item: .tab(tab.id)).allowsHitTesting(false) }
        .overlay {
            LocalReorder(item: .tab(tab.id), edge: .horizontal, leadingButtonWidth: StripTab.closeSlotWidth, spaceHover: tabHoverDetails(tab),
                         hoverFontSize: typography.tabSize, dragLabel: label(tab),
                         select: { workspace.selectTab(tab.id) },
                         accepts: { if case .tab(let id) = $0 { return workspace.canMoveTab(id, to: pane.id) }; return false }) { item, after in
                guard case .tab(let id) = item else { return }
                workspace.moveTab(id, to: pane.id, relativeTo: tab.id, after: after)
            }
        }
        .contextMenu {
            Button("Rename…") { controller.rename(title: "Rename tab", value: label(tab)) { workspace.updateTab(tab.id, customTitle: $0) } }
            MoveTargetsSection(
                panes: space.panes.filter { $0.id != pane.id }.map { target in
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

    private func tabContent(_ tab: TerminalTab) -> some View {
        TerminalContentView(tab: tab, workspace: workspace, spaceID: space.id, windowTabID: window?.id, paneID: pane.id, focused: isPresented && space.focusedPane == pane.id,
                            isPresented: isPresented, floatingSwitch: floatingChatSwitch, floatingLayout: floatingLayout,
                            revealOverTerminal: workspace.verticalTabs,
                            switchRow: floatingChatSwitch && placement.sidebarSlot ? Chrome.bareLeadingRowHeight(typography) : nil)
            .overlay { SplitDropZones(pane: pane, workspace: workspace) }
    }

}

extension PaneLayout {
    var topRightPaneID: UUID {
        switch self {
        case .pane(let id): id
        case .split(_, let axis, let first, let second):
            (axis == .columns ? second : first).topRightPaneID
        }
    }

    /// Panes whose top edge is the layout's top edge.
    var topPaneIDs: Set<UUID> {
        switch self {
        case .pane(let id): [id]
        case .split(_, let axis, let first, let second):
            axis == .columns ? first.topPaneIDs.union(second.topPaneIDs) : first.topPaneIDs
        }
    }
}

struct TerminalHost: NSViewRepresentable {
    let tab: TerminalTab
    let spaceID: UUID
    let windowTabID: UUID?
    let paneID: UUID
    let focusRequest: UUID
    let focused: Bool
    let visible: Bool

    private var ownsPresentation: Bool {
        guard let space = TerminalRuntime.shared.workspace?.current else { return false }
        let currentWindow = space.windows.first { $0.terminals.contains { $0.id == tab.id } }?.id
        return space.id == spaceID && currentWindow == windowTabID && space.layout.paneIDs.contains(paneID)
            && space.panes.first(where: { $0.id == paneID })?.activeTab?.surfaceIDs.contains(tab.id) == true
            && TerminalRuntime.shared.workspace?.isSurfacePresented(tab.id) == true
    }

    func makeNSView(context: Context) -> NSView {
        let container = Container()
        container.coordinator = context.coordinator
        (context.coordinator.host, context.coordinator.container) = (self, container)
        Coordinator.live.append(context.coordinator)
        return container
    }

    func updateNSView(_ container: NSView, context: Context) {
        // Outgoing SwiftUI trees can update after the terminal's new host has
        // mounted. Only its current model owner may reparent the retained view.
        context.coordinator.host = self
        guard ownsPresentation else {
            for case let terminal as TerminalView in container.subviews {
                terminal.isPresented = false
                terminal.removeFromSuperview()
            }
            return
        }
        guard container.window != nil else { return }
        let terminal = attach(to: container)
        terminal.isPresented = visible
        let becameFocused = focused && !context.coordinator.focused
        context.coordinator.focused = focused
        guard focused, becameFocused || context.coordinator.request != focusRequest else { return }
        context.coordinator.request = focusRequest
        DispatchQueue.main.async {
            let active = TerminalRuntime.shared.workspace?.activeTab
            guard active?.id == tab.id else { return }
            TerminalRuntime.shared.focusActive()
        }
    }

    private func attach(to container: NSView) -> TerminalView {
        let terminal = TerminalRuntime.shared.view(for: tab)
        if terminal.superview !== container {
            container.subviews.forEach { $0.removeFromSuperview() }
            terminal.removeFromSuperview()
            terminal.frame = container.bounds
            terminal.autoresizingMask = [.width, .height]
            container.addSubview(terminal)
        }
        return terminal
    }

    static func dismantleNSView(_ container: NSView, coordinator: Coordinator) {
        // The registry retains the terminal; detaching only changes visibility.
        let held = container.subviews.contains { $0 is TerminalView }
        container.subviews.forEach { $0.removeFromSuperview() }
        Coordinator.live.removeAll { $0 === coordinator }
        if held, let tab = coordinator.host?.tab.id { handOff(tab, from: coordinator) }
    }

    /// SwiftUI may mount a pane's next host before it dismantles this one and update them in any order: the terminal a
    /// host gives up goes to a live, shown host that owns it now, not only on that host's next update.
    @MainActor private static func handOff(_ tab: UUID, from coordinator: Coordinator) {
        guard let next = Coordinator.live.first(where: { $0 !== coordinator && $0.host?.tab.id == tab
                  && $0.host?.ownsPresentation == true && $0.container?.window != nil }),
              let host = next.host, let target = next.container else { return }
        host.attach(to: target).isPresented = host.visible
    }

    /// Takes the terminal only once it is in a window: SwiftUI can build a host in a tree it never shows (beside the
    /// shown one, owning the same pane), and which of them the terminal ends in must not depend on their update order.
    final class Container: NSView {
        weak var coordinator: Coordinator?
        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            guard let coordinator, let host = coordinator.host else { return }
            if window == nil {
                if subviews.contains(where: { $0 is TerminalView }) { TerminalHost.handOff(host.tab.id, from: coordinator) }
            } else if host.ownsPresentation {
                host.attach(to: self).isPresented = host.visible
            }
        }
    }

    func makeCoordinator() -> Coordinator { Coordinator() }
    final class Coordinator {
        var request: UUID?, focused = false, host: TerminalHost?
        weak var container: NSView?
        @MainActor static var live: [Coordinator] = []
    }
}
