import SwiftUI

/// The iPad's sidebar folded (I10c, after the Mac's `SpaceSidebar.railBody`): a disc per space with its host's glyph and
/// its name under it, a gap between hosts, and "+" under them. A finger has no hover to name a disc, so the names stay.
/// Its button unfolds the sidebar; at the foot Agents, with the needs-you count, unfolds it on Agents, and the gauge
/// shows a host's stats. Held, a space opens its card: its host, its tabs and its menu. Every online host's spaces show,
/// whatever the tree filters or has folded: the rail has no room to say what it leaves out.
struct PadRail: View {
    let navigator: SpacesNavigator
    /// Agents in the unfolded sidebar.
    let showAgents: () -> Void
    /// Conversations waiting for the user.
    let needsYou: Int
    /// The window controls' height in a windowed app: the rail's button stands under them. Zero full screen, where the
    /// inset is the display's rounded corner (18 points on a mini), which the button clears.
    @State private var controls: CGFloat = 0

    static let disc: CGFloat = 44

    private var model: MobileTabs { navigator.model }

    var body: some View {
        let hosts = model.sections(filter: .all).filter { !$0.offline }
        let shown = navigator.shownSplitSpace
        VStack(spacing: 0) {
            // On the strip's row beside it.
            PadSidebarButton(navigator: navigator, rail: true)
                .padding(.top, max(3, controls)).padding(.bottom, 8)
            ScrollViewReader { scroll in
                ScrollView {
                    VStack(spacing: 18) {
                        ForEach(hosts.filter { !$0.spaces.isEmpty }) { section in
                            VStack(spacing: 10) {
                                ForEach(section.spaces) { row in
                                    PadRailSpace(navigator: navigator, row: row, host: section.host, selected: shown == row.space.ref)
                                        .modifier(SpaceDrag(row: row.space, visible: section.spaces.map(\.id.key), model: model, on: true))
                                        .id(row.space.ref)
                                }
                            }
                        }
                        PadRailButton(symbol: "plus", label: "New space") { navigator.newSpaceFromSidebar() }
                    }
                    .padding(.vertical, 6)
                    .frame(maxWidth: .infinity)
                }
                .scrollIndicators(.hidden)
                .onChange(of: shown, initial: true) { _, space in
                    if let space { scroll.scrollTo(space) }
                }
            }
            VStack(spacing: 10) {
                PadRailButton(symbol: MobileSection.agents.symbol, label: "Agents", action: showAgents)
                    .overlay(alignment: .topTrailing) { PadRailCount(count: needsYou).offset(x: 4, y: -3) }
                    .accessibilityValue(needsYou > 0 ? "\(needsYou) need you" : "")
                PadRailHosts(hosts: model.workspaces.map(\.host)) { navigator.statsHost = $0 }
            }
            .padding(.top, 8).padding(.bottom, 8)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .background(Color.canvas)
        .onGeometryChange(for: CGFloat.self) { $0.containerCornerInsets.topLeading.height } action: { controls = $0 > 30 ? $0 : 0 }
        .dynamicTypeSize(...DynamicTypeSize.xxLarge)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("pad-rail")
    }
}

/// The sidebar's button: a tap folds the column to the rail or unfolds it; held, it hides the sidebar, which needs no
/// keyboard's ⌃⌘S.
struct PadSidebarButton: View {
    let navigator: SpacesNavigator
    /// On the rail (it unfolds), else in the column's bar.
    let rail: Bool

    var body: some View {
        Menu {
            Button("Hide sidebar", systemImage: "arrow.left.to.line") { navigator.toggleSidebar() }
        } label: {
            Image(systemName: "sidebar.leading")
                .font(.system(size: 18, weight: .medium))
                .foregroundStyle(Color.dispatchPink)
                .frame(width: 44, height: 44)
                .contentShape(Circle())
        } primaryAction: {
            navigator.foldSidebar(!rail)
        }
        .menuStyle(.button)
        .buttonStyle(.plain)
        .glassEffect(.regular.interactive(), in: Circle())
        .contentShape(.hoverEffect, Circle())
        .hoverEffect(.highlight)
        .disabled(!navigator.canToggleSidebar)
        .accessibilityLabel(rail ? "Expand sidebar" : "Compact sidebar")
        .accessibilityHint("Hold to hide it")
    }
}

/// A space on the rail: its host's glyph on a disc in the host's colour, the shown one on the lens in a ring; its name;
/// on the corner what waits in it, as the tree's row has it: the unread count, else the amber dot while something works.
private struct PadRailSpace: View {
    let navigator: SpacesNavigator
    let row: SpacesSpaceRow
    let host: TabsHost
    let selected: Bool

    private var model: MobileTabs { navigator.model }

    var body: some View {
        Button { navigator.selectSpace(row.space.ref) } label: {
            VStack(spacing: 3) {
                HostGlyph(host: host.glyphRecord, size: 20)
                    .foregroundStyle(host.tint)
                    .frame(width: PadRail.disc, height: PadRail.disc)
                    .background { Circle().fill(selected ? Color.lens : host.tint.opacity(0.1)) }
                    .overlay {
                        Circle().strokeBorder(selected ? host.tint : Color.chipBorder, lineWidth: selected ? 2 : 0.5)
                    }
                    .overlay(alignment: .bottomTrailing) { badge.offset(x: 4, y: 2) }
                Text(row.space.name)
                    .font(.caption2.weight(selected ? .semibold : .regular))
                    .foregroundStyle(selected ? Color.primary : .secondary)
                    .lineLimit(1)
                    .frame(maxWidth: .infinity)
                    .padding(.horizontal, 4)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .contentShape(.hoverEffect, RoundedRectangle(cornerRadius: 14))
        .hoverEffect(.highlight)
        .contextMenu {
            Section(SpaceMenuItems.label(row.space, host: host)) {
                ForEach(row.space.tabs) { tab in
                    Button { navigator.select(tab.ref) } label: {
                        Text(model.label(of: tab, host: host))
                        if let state = PadTabPill.spoken(model.urgency(of: tab)) { Text(state) }
                        Image(systemName: tab.isShell ? "terminal" : "bubble.left")
                    }
                }
            }
            SpaceMenuItems(navigator: navigator, space: row.space,
                           edit: ("Rename", { navigator.actions.rename(.space(row.space.ref)) }))
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(row.space.name)
        .accessibilityValue([host.name, SpacesSpaceLine.value(unread: row.unread, workers: row.workers)]
            .filter { !$0.isEmpty }.joined(separator: ", "))
        .accessibilityAddTraits(selected ? [.isButton, .isSelected] : .isButton)
        .accessibilityIdentifier("rail-space")
    }

    @ViewBuilder private var badge: some View {
        if row.unread > 0 {
            PadRailCount(count: row.unread)
        } else if row.working {
            Circle().fill(Color.stateWorking).frame(width: 11, height: 11)
                .padding(2.5).background(Color.canvas, in: Circle())
        }
    }
}

/// A count on a rail disc's corner, cut out of the rail; nothing at zero.
private struct PadRailCount: View {
    let count: Int

    var body: some View {
        if count > 0 {
            Text("\(count)")
                .font(.caption2.weight(.bold)).monospacedDigit()
                .foregroundStyle(.white)
                .padding(.horizontal, 5)
                .frame(minWidth: 16, minHeight: 16)
                .background(Color.stateUnread, in: Capsule())
                .overlay(Capsule().stroke(Color.canvas, lineWidth: 1.5))
                .allowsHitTesting(false)
                .accessibilityHidden(true)
        }
    }
}

/// The rail's glass discs: "+" and Agents.
private struct PadRailButton: View {
    let symbol: String
    let label: String
    let action: () -> Void

    var body: some View {
        Button(action: action) { PadRailGlyph(symbol: symbol) }
            .buttonStyle(.plain)
            .glassEffect(.regular.interactive(), in: Circle())
            .contentShape(.hoverEffect, Circle())
            .hoverEffect(.highlight)
            .accessibilityLabel(label)
    }
}

private struct PadRailGlyph: View {
    let symbol: String

    var body: some View {
        Image(systemName: symbol)
            .font(.system(size: 17, weight: .medium))
            .foregroundStyle(.primary)
            .frame(width: PadRail.disc, height: PadRail.disc)
            .contentShape(Circle())
    }
}

/// The hosts in one disc: the only host's stats, or a menu of them.
private struct PadRailHosts: View {
    let hosts: [TabsHost]
    let stats: (UUID) -> Void

    var body: some View {
        if let host = hosts.first, hosts.count == 1 {
            PadRailButton(symbol: Self.symbol, label: "\(host.name) stats") { stats(host.id) }
        } else {
            Menu {
                ForEach(hosts) { host in
                    Button { stats(host.id) } label: {
                        Text(host.name)
                        if host.state != .connected { Text(host.state == .connecting ? "Connecting" : "Offline") }
                    }
                }
            } label: {
                PadRailGlyph(symbol: Self.symbol)
            }
            .menuOrder(.fixed)
            .menuStyle(.button)
            .buttonStyle(.plain)
            .glassEffect(.regular.interactive(), in: Circle())
            .contentShape(.hoverEffect, Circle())
            .hoverEffect(.highlight)
            .accessibilityLabel("Host stats")
        }
    }

    private static let symbol = "gauge.with.dots.needle.33percent"
}

/// The sidebar's edge, in a band a drag takes: past halfway between the rail and the column it goes over to the other
/// (the Mac's snap), while the finger is still down.
struct PadSidebarEdge: View {
    let navigator: SpacesNavigator
    let columns: MobileSplit.Columns

    static let space = "pad-split"

    /// Whether a drag to `x` leaves the rail.
    static func folds(at x: CGFloat, columns: MobileSplit.Columns) -> Bool {
        x < (MobileSplit.padRail + columns.sidebar) / 2
    }

    var body: some View {
        Color.clear
            .frame(width: PadPaneDivider.reach * 2)
            .frame(maxHeight: .infinity)
            .contentShape(Rectangle())
            .hoverEffect(.highlight)
            .gesture(
                DragGesture(minimumDistance: 4, coordinateSpace: .named(Self.space))
                    .onChanged { navigator.foldSidebar(Self.folds(at: $0.location.x, columns: columns)) }
            )
            .accessibilityHidden(true)
    }
}
