import SwiftUI

// The sidebar folded to its rail (SpaceSidebar.railBody): a disc per space with its activity as a badge, New Space under
// them, and one disc for the hosts at the foot. With Vertical tabs the shown space's tabs are chips under its disc
// (RailTabsTray). The window's title row runs across it (`RailWindow`), the strip leading with the sidebar toggle.

struct Rail: View {
    let model: SidebarModel
    /// A host's spaces by letter where it has several; off only for the proposals' "before".
    var letters = true
    @Environment(\.sidebarFollowsTerminal) private var follows
    /// SidebarFill: the terminal's background, else the glass panel or the flat fill.
    private var fill: Color { follows ? TerminalScheme.current.background : Mock.glass ? GlassTone.sidebar : Chrome.sidebar }
    private var t: AppTypography { Mock.typography }
    private var p: SidebarPalette { Chrome.palette }
    /// SpaceSidebar.railDisc, railWidth.
    static var disc: CGFloat { Mock.typography.expanded(28).rounded() }
    static var width: CGFloat { disc + 2 * Mock.typography.expanded(10).rounded() }

    var body: some View {
        let pitch = Self.disc + t.expanded(10).rounded()
        VStack(spacing: 0) {
            Color.clear.frame(height: t.expanded(38))
            VStack(spacing: 0) {
                ForEach(model.spaces) { space in
                    let tray = space.selected ? model.tabs : nil
                    VStack(spacing: 0) {
                        disc(space, open: tray != nil).frame(height: pitch)
                        if let tray { tabs(tray) }
                    }
                    // As wide as the rail, as the app's rows are: the ground spans it but for its padding.
                    .frame(maxWidth: .infinity)
                    .background {
                        if tray != nil {
                            RoundedRectangle(cornerRadius: t.expanded(16).rounded(), style: .continuous).fill(ground(space.host))
                                .padding(.horizontal, t.expanded(3).rounded())
                        }
                    }
                    .padding(.bottom, tray == nil ? 0 : t.expanded(6).rounded())
                }
                glass(Image(systemName: "plus").font(.system(size: 13, weight: .medium)).foregroundStyle(p.ink)).frame(height: pitch)
            }
            .padding(.vertical, t.expanded(4).rounded())
            Spacer(minLength: 0)
            // RailHostsButton.
            glass(Image(systemName: "gauge.with.dots.needle.33percent").font(.system(size: 16)).foregroundStyle(p.secondary))
                .padding(.bottom, t.expanded(10).rounded())
        }
        .frame(width: Self.width)
        .frame(maxHeight: .infinity, alignment: .top)
        .background(alignment: .bottom) {
            fill.padding(.top, t.expanded(38))
        }
    }

    private func glass(_ label: some View) -> some View {
        label.frame(width: Self.disc, height: Self.disc)
            .background {
                if Mock.glass { Circle().fill(GlassTone.track).overlay(Circle().strokeBorder(GlassTone.trackEdge, lineWidth: 1)) }
                else { Circle().fill(p.hover) }
            }
    }

    /// SpaceRailDisc: the shown space's 4 larger on the ink at 16%; over its open tray no circle of its own, the badge
    /// then on the tabs' chips. One of several spaces of its host is its letter.
    private func disc(_ space: SpaceItem, open: Bool) -> some View {
        let tint = space.host.tint, side = space.selected ? Self.disc + 4 : Self.disc
        let several = letters && model.spaces.filter { $0.host == space.host }.count > 1
        let letter = several ? space.name.first { $0.isLetter || $0.isNumber }.map { String($0.uppercased().prefix(1)) } : nil
        return Group {
            if let letter {
                Text(letter).font(.system(size: t.expanded(15), weight: space.selected ? .bold : .semibold, design: .rounded))
            } else { MockHostGlyph(system: space.host.system, size: t.hostIconSize) }
        }
            .foregroundStyle(tint?.foreground ?? (space.selected ? p.ink : p.secondary))
            .frame(width: side, height: side)
            .background {
                if open { EmptyView() } else if space.selected {
                    Circle().fill(tint?.glassWash ?? .clear).background(Circle().fill(p.ink.opacity(0.16)))
                } else if Mock.glass {
                    Circle().fill(tint?.glassWash ?? .clear).background(Circle().fill(GlassTone.track))
                        .overlay(Circle().strokeBorder(GlassTone.trackEdge, lineWidth: 1))
                } else { Circle().fill(p.hover) }
            }
            .overlay {
                if !open {
                    if letter == nil { badge(space.activity, size: t.size(.label), side: Self.disc) }
                    else { badge(space.activity, size: t.size(.label) - 2, side: Self.disc, out: CGSize(width: t.expanded(6), height: t.expanded(5))) }
                }
            }
    }

    /// RailActivityBadge: the mark on the disc's corner, ringed in the rail's tone.
    @ViewBuilder private func badge(_ activity: Activity, size: CGFloat, side: CGFloat, over: [Color] = [],
                                    out: CGSize = CGSize(width: 3, height: 2)) -> some View {
        if activity != .none && activity != .quiet {
            activity.glyph(size: size + 3).frame(width: size + 4, height: size + 4)
                .background {
                    Circle().fill(fill)
                    ForEach(Array(over.enumerated()), id: \.offset) { Circle().fill($0.element) }
                }
                .offset(out).frame(width: side, height: side, alignment: .bottomTrailing)
        }
    }

    private func ground(_ host: MockHost) -> Color {
        host.tint?.foreground.opacity(0.2) ?? p.ink.opacity(p.isDark ? 0.13 : 0.1)
    }

    /// RailTabsTray: the tabs as chips on a lifted card, the focused one filled in the accent; under a hairline the
    /// layout picker, then New Tab.
    private func tabs(_ tabs: [SidebarTabItem]) -> some View {
        let chip = t.expanded(24).rounded(), pitch = chip + t.expanded(6).rounded()
        let card = RoundedRectangle(cornerRadius: t.expanded(10).rounded(), style: .continuous)
        let tone: Color = p.isDark ? .white.opacity(0.12) : .white
        return VStack(spacing: t.expanded(4).rounded()) {
            VStack(spacing: 0) {
                ForEach(tabs) { tab in
                    Image(systemName: tab.agent ? "text.bubble" : "terminal").symbolVariant(tab.selected ? .fill : .none)
                        .font(.system(size: t.size(.label), weight: tab.selected ? .semibold : .regular))
                        .foregroundStyle(tab.selected ? (p.isDark ? Color.black : .white) : p.secondary)
                        .frame(width: chip, height: chip)
                        .background { RoundedRectangle(cornerRadius: (chip * 0.3).rounded(), style: .continuous).fill(tab.selected ? Chrome.accent : .clear) }
                        .overlay { badge(tab.activity, size: t.size(.label) - 2, side: chip, over: [tone]) }
                        .frame(height: pitch)
                }
            }
            .padding(.vertical, 2)
            .frame(width: chip + t.expanded(9).rounded())
            .background {
                card.fill(tone).shadow(color: .black.opacity(p.isDark ? 0 : 0.28), radius: 3, y: 1.5)
                    .overlay { if p.isDark { card.strokeBorder(Color.white.opacity(0.22), lineWidth: 0.75) } }
            }
            if tabs.count > 1 {
                Rectangle().fill(p.ink.opacity(0.18)).frame(width: chip - 4, height: 1).padding(.top, t.expanded(3).rounded())
                Image(systemName: PaneLayout.single.symbol).font(.system(size: t.tabSize)).foregroundStyle(p.muted).frame(width: chip, height: chip)
            }
            Image(systemName: "plus").font(.system(size: 13, weight: .medium)).foregroundStyle(p.secondary).frame(width: chip, height: chip)
        }
        .padding(.bottom, t.expanded(4).rounded())
    }
}

/// Dispatch's main window with the sidebar on its rail: the content beside it under a title row across both, the strip
/// starting after the traffic lights.
struct RailWindow<Content: View>: View {
    var width: CGFloat = 1180
    var height: CGFloat = 740
    let sidebar: SidebarModel
    /// Nil with Vertical tabs: no pane has a strip.
    let strip: StripModel?
    @ViewBuilder let content: Content
    var body: some View {
        let side = StripTab.glassTrackHeight(Mock.typography)
        MacWindow(width: width, height: height) {
            ZStack(alignment: .topLeading) {
                VStack(spacing: 0) {
                    if let strip { TabStrip(model: strip) }
                    HStack(spacing: 0) {
                        Color.clear.frame(width: Rail.width)
                        Chrome.palette.sidebarDivider.frame(width: 1)
                        content.frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                    }
                }
                Rail(model: sidebar)
                if strip == nil {
                    // MainView.floatingSidebarToggle: over the content, which keeps its full height.
                    Image(systemName: "sidebar.left").font(.system(size: 14)).foregroundStyle(Chrome.ink)
                        .frame(width: side, height: side)
                        .background(Circle().fill(GlassTone.track).overlay(Circle().strokeBorder(GlassTone.trackEdge, lineWidth: 0.5)))
                        .padding(.leading, Mock.controlsInset).padding(.top, (Mock.typography.expanded(38) - side) / 2)
                }
            }
            .background(Chrome.palette.terminal)
        }
    }
}

/// A pane with Vertical tabs: no strip, its mode switch floating at its top-right corner.
struct VerticalTabsPane<Content: View>: View {
    var mode = PaneMode.terminal
    @ViewBuilder let content: Content
    var body: some View {
        let t = Mock.typography, side = StripTab.glassTrackHeight(t)
        content.frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .overlay(alignment: .topTrailing) {
                Image(systemName: mode == .chat ? "text.bubble" : "folder").font(.system(size: 13.5))
                    .foregroundStyle(mode == .terminal ? ChatColors.current.muted : ChatColors.current.accent)
                    .frame(width: side, height: side)
                    .background(Circle().fill(GlassTone.track).overlay(Circle().strokeBorder(GlassTone.trackEdge, lineWidth: 0.5)))
                    .padding(.top, (t.expanded(38) - side) / 2).padding(.trailing, Chrome.stripInset)
            }
    }
}
