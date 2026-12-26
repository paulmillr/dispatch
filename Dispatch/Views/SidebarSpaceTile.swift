import SwiftUI

/// The sidebar's measures: its space rows. Vertical tabs' rows and the rail take theirs from here too.
struct SidebarMetrics: Equatable, Sendable {
    let nameSize: CGFloat
    let detailSize: CGFloat
    let shortcutSize: CGFloat
    let rowHeight: CGFloat
    let rowSpacing: CGFloat
    let groupSpacing: CGFloat
    let activitySize: CGFloat
    let hostIconSize: CGFloat
    let cornerRadius: CGFloat
    let headerSize: CGFloat
    let headerHeight: CGFloat
    /// The host icon's disc that leads a row.
    var discSize: CGFloat = 0
    /// Grouped by host (SpaceSidebar): each host's mark once, at the end of its group's heading (HostHeadingMark);
    /// rows, and each line of a split, lead with their activity in a `markColumn` wide column.
    var hostInHeader = false
    var markColumn: CGFloat = 0

    /// How far a row's jump shortcut text ends from the row's trailing edge: the row's padding. Tree headers end their
    /// new-space shortcut here too, so the keys share a column.
    var shortcutInset: CGFloat { 10 }
    /// A row's jump shortcut against the secondary tone: it stays under the names.
    var shortcutOpacity: Double { 0.5 }

    /// On Liquid Glass the rows nest in the panel with corners concentric to it.
    func nested(cornerRadius: CGFloat) -> SidebarMetrics {
        SidebarMetrics(nameSize: nameSize, detailSize: detailSize, shortcutSize: shortcutSize,
                       rowHeight: rowHeight, rowSpacing: rowSpacing,
                       groupSpacing: groupSpacing, activitySize: activitySize, hostIconSize: hostIconSize,
                       cornerRadius: cornerRadius, headerSize: headerSize, headerHeight: headerHeight,
                       discSize: discSize, hostInHeader: hostInHeader, markColumn: markColumn)
    }

    /// The host's icon in its group's heading (`hostInHeader`; mockups/Mac, D8 B″): the heading ends in the host's
    /// mark, with about 3 points (at the default size) above and below its disc so it stays off the first row's fill;
    /// rows keep their height and lead with their activity in a 16-point column under the heading's name.
    func hostInHeaders(contentSize: CGFloat) -> SidebarMetrics {
        let scale = max(1, contentSize / 12.5)
        return SidebarMetrics(nameSize: nameSize, detailSize: detailSize, shortcutSize: shortcutSize,
                              rowHeight: rowHeight, rowSpacing: rowSpacing, groupSpacing: groupSpacing,
                              activitySize: activitySize, hostIconSize: hostIconSize, cornerRadius: cornerRadius,
                              headerSize: headerSize, headerHeight: discSize + (6 * scale).rounded(),
                              discSize: discSize, hostInHeader: true, markColumn: (14 * scale).rounded())
    }

    /// Names at the sidebar font, half a point under the content's, each row led by its host's icon on a disc and
    /// ending with its activity and shortcut. Rows sit 2 points apart and host groups 10; sizes grow
    /// with the font like the tab strip's and never shrink below their defaults.
    static func icons(contentSize: CGFloat) -> SidebarMetrics {
        let name = max(8, contentSize - 0.5), scale = max(1, contentSize / 12.5)
        func scaled(_ value: CGFloat) -> CGFloat { (value * scale).rounded() }
        let disc = scaled(22)
        return SidebarMetrics(nameSize: name, detailSize: max(8, name - 2.5), shortcutSize: max(8, name - 2),
                              rowHeight: disc + 8, rowSpacing: 2, groupSpacing: scaled(10),
                              activitySize: max(8, contentSize - 3), hostIconSize: AppTypography(contentSize: contentSize).hostIconSize,
                              cornerRadius: scaled(12), headerSize: max(8, contentSize - 3), headerHeight: scaled(18),
                              discSize: disc)
    }
}

/// What a sidebar row draws: a space.
struct SidebarEntry: Equatable {
    let id: UUID
    let name: String
    /// Its terminals, whose agents and programs make its activity.
    let surfaceIDs: [UUID]
    /// A space's tabs.
    var tabCount: Int? = nil
    var muted = false

    init(id: UUID, name: String, surfaceIDs: [UUID], tabCount: Int? = nil, muted: Bool = false) {
        self.id = id; self.name = name; self.surfaceIDs = surfaceIDs; self.tabCount = tabCount; self.muted = muted
    }

    init(space: Space) {
        self.init(id: space.id, name: space.name, surfaceIDs: space.tabs.flatMap(\.surfaceIDs), tabCount: space.tabs.count,
                  muted: space.muted)
    }
}

/// The host's icon, bare in a disc's room: a row is its own ground.
/// A row leads with it in flat order; grouped by host, its group's heading has HostHeadingMark.
struct HostDisc: View {
    let host: HostRecord
    let metrics: SidebarMetrics
    var body: some View {
        HostGlyph(host: host, size: metrics.hostIconSize)
            .foregroundStyle(host.tint?.foreground ?? Chrome.palette.secondary)
            .frame(width: metrics.discSize, height: metrics.discSize)
    }
}

/// The end of a host's tree heading, the button that opens its widget: its icon dimmed, so New Space is the sidebar's
/// one raised circle; under the pointer the icon brightens on a glass circle, which is the button's area either way.
struct HostHeadingMark: View {
    let host: HostRecord
    let metrics: SidebarMetrics
    @State private var hovering = false

    private var tone: Color {
        if let foreground = host.tint?.foreground { return hovering ? foreground : foreground.opacity(0.75) }
        return hovering ? Chrome.palette.secondary : Chrome.palette.detailText
    }

    var body: some View {
        HostGlyph(host: host, size: metrics.hostIconSize)
            .foregroundStyle(tone)
            .frame(width: metrics.discSize, height: metrics.discSize)
            .liquidGlass(in: Circle(), fallback: Chrome.palette.hover, tint: host.tint?.glassWash, enabled: hovering)
            .contentShape(Circle())
            .onHover { hovering = $0 }
    }
}

/// The heading's +, beside the mark and alike under the pointer: it brightens on the same glass circle.
struct HostHeadingPlus: View {
    let host: HostRecord
    let metrics: SidebarMetrics
    @State private var hovering = false

    var body: some View {
        Image(systemName: "plus").font(.system(size: metrics.shortcutSize, weight: .semibold))
            .foregroundStyle(hovering ? Chrome.ink : Chrome.palette.secondary.opacity(0.7))
            .frame(width: metrics.discSize, height: metrics.discSize)
            .liquidGlass(in: Circle(), fallback: Chrome.palette.hover, tint: host.tint?.glassWash, enabled: hovering)
            .allowsHitTesting(false)
            // The new-space control over it takes the pointer from SwiftUI's onHover.
            .background(PointerTracker { hovering = $0 })
    }
}

/// One space in the sidebar.
struct SidebarSpaceTile: View {
    let entry: SidebarEntry
    let host: HostRecord
    let mixedHost: HostRecord?
    let selected: Bool
    var pending = false
    let shortcut: String
    let connecting: Bool
    var metrics = SidebarMetrics.icons(contentSize: 14)
    var selection: Namespace.ID?
    /// Vertical tabs: its tabs are open under it. They carry the activity, and the tray they share the selection's fill.
    var open = false
    /// Leaves room before the shortcut for this many controls (New Tab, the layout picker), which the row lays over it
    /// (`SpaceSidebar.rowContent`): the row's own click and drag would take theirs.
    var controls = 0
    @State private var hovered = false
    @Environment(\.pointerOver) private var pointerOver

    /// Where the name starts: under it, vertical tabs' rows put their kind's glyph.
    static func nameInset(_ metrics: SidebarMetrics) -> CGFloat {
        metrics.hostInHeader ? 10 + metrics.markColumn + 8 : 5 + metrics.discSize + 9
    }
    private var selectedFill: Color { host.tint.map { $0.foreground.opacity(0.16) } ?? Chrome.palette.selection }
    private func glyph(_ host: HostRecord) -> some View {
        HostGlyph(host: host, size: metrics.hostIconSize)
            .frame(width: metrics.hostIconSize)
            .foregroundStyle(host.tint?.foreground ?? Chrome.muted)
    }

    private func mixedGlyph(_ mixedHost: HostRecord) -> some View {
        glyph(mixedHost)
            .help("This terminal is connected to \(mixedHost.name). Its backend placement could not be changed.")
            .accessibilityLabel("Terminal connected to \(mixedHost.name)")
    }

    private var shortcutLabel: some View {
        Text(shortcut.isEmpty ? "·" : shortcut)
            .font(.system(size: metrics.shortcutSize).monospacedDigit()).tracking(metrics.shortcutSize * 0.06)
            .foregroundStyle(Chrome.palette.secondary.opacity(metrics.shortcutOpacity))
            .accessibilityLabel(shortcut.isEmpty ? "No jump shortcut" : "Jump to space: \(shortcut)")
    }

    /// A space: its host's icon on a disc, the name, then any
    /// other host its terminals reach, its activity and its jump shortcut. Grouped by host, the icon is in its group's
    /// heading instead (`hostInHeader`) and the activity leads the row in the disc's place.
    private var iconsRow: some View {
        HStack(spacing: metrics.hostInHeader ? 8 : 9) {
            if metrics.hostInHeader {
                // A stack keeps the empty column's width, so the name stays where it was as the tabs open.
                ZStack { if !open { activity } }.frame(width: metrics.markColumn)
            } else {
                disc
            }
            HStack(spacing: 5) {
                Text(entry.name).fontWeight(open ? .semibold : nil).lineLimit(1)
                if entry.muted { MutedMark(size: metrics.detailSize - 1) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if let mixedHost { mixedGlyph(mixedHost) }
            if !metrics.hostInHeader, !open {
                activity
            }
            if controls > 0 {
                Color.clear.frame(width: Self.controlSide * CGFloat(controls), height: Self.controlSide)
                    .anchorPreference(key: ControlSlot.self, value: .bounds) { $0 }
            }
            shortcutLabel.fixedSize()
        }
    }

    static let controlSide: CGFloat = 24
    /// Where the row's controls go.
    struct ControlSlot: PreferenceKey {
        static let defaultValue: Anchor<CGRect>? = nil
        static func reduce(value: inout Anchor<CGRect>?, nextValue: () -> Anchor<CGRect>?) { value = value ?? nextValue() }
    }

    private var activity: some View {
        AgentActivityGlyph(tabIDs: entry.surfaceIDs, connecting: connecting, size: metrics.activitySize, showsQuiet: false,
                           muted: entry.muted)
            .fixedSize()
    }

    /// The host's icon.
    private var disc: some View {
        HostDisc(host: host, metrics: metrics)
            .help(host.id == .local ? "Local" : host.details)
            .accessibilityLabel(host.id == .local ? "Local" : "\(host.name) · \(host.system?.label ?? "Remote host, OS unavailable")")
    }

    var body: some View {
        iconsRow
        .interfaceFont(size: metrics.nameSize)
        .foregroundStyle(selected ? Chrome.ink : Chrome.palette.secondary)
        // The activity column starts where the heading's name does (SpaceSidebar.hostHeading, 10 in).
        .padding(.leading, metrics.hostInHeader ? 10 : 5).padding(.trailing, metrics.shortcutInset)
        .frame(height: metrics.rowHeight)
        .background {
            let shape = RoundedRectangle(cornerRadius: metrics.cornerRadius)
            if open {
                EmptyView()
            } else if selected {
                if let selection {
                    shape.fill(selectedFill).matchedGeometryEffect(id: "space-selection", in: selection)
                } else {
                    shape.fill(selectedFill)
                }
            } else if hovered || pointerOver {
                shape.fill(Chrome.palette.hover)
            }
        }
        .contentShape(RoundedRectangle(cornerRadius: metrics.cornerRadius))
        .modifier(AttentionMotion(pending: pending, cornerRadius: metrics.cornerRadius))
        .onHover { hovered = $0 }
    }
}


/// A split's layout in miniature with one pane filled: where a pane sits on screen, for vertical tabs' pane headings
/// and a window's pane lines. The focused pane's, lit, is filled with the accent, another's dimly.
struct SidebarPaneGlyph: View {
    let cells: [CGRect]
    let cell: Int
    let lit: Bool
    let size: CGFloat

    var body: some View {
        Canvas { context, canvas in
            let bounds = CGRect(origin: .zero, size: canvas).insetBy(dx: 0.75, dy: 0.75)
            func place(_ unit: CGRect) -> CGRect {
                CGRect(x: bounds.minX + unit.minX * bounds.width, y: bounds.minY + unit.minY * bounds.height,
                       width: unit.width * bounds.width, height: unit.height * bounds.height)
            }
            if cells.indices.contains(cell) {
                context.fill(Path(place(cells[cell])), with: .color(lit ? Chrome.accent : Chrome.palette.secondary.opacity(0.45)))
            }
            for unit in cells {
                context.stroke(Path(roundedRect: place(unit), cornerRadius: 1),
                               with: .color(Chrome.palette.secondary.opacity(lit ? 0.85 : 0.55)), lineWidth: 1)
            }
        }
        .frame(width: (size * 1.05).rounded(), height: (size * 0.78).rounded())
        .accessibilityHidden(true)
    }
}
