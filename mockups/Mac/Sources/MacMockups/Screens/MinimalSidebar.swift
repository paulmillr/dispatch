import SwiftUI

/// The sidebar at its rail, as the app ships it (docs/mac_ui.md, Sidebar rail; SpaceSidebar.railBody): dragged
/// under halfway between the rail and its minimum the sidebar snaps to a disc per space, the title row running across the
/// window with the traffic lights, the sidebar toggle and the strip; the activity a badge on the disc's corner; under
/// the pointer a card names the space over its host and folder.
enum MinimalSidebar {
    static let screens: [Screen] = [
        Screen("R1-browser-rail", group: "minimal-sidebar", "The sidebar's rail: title row across, host discs, corner badges, the space's card") {
            BrowserRail.window
        },
        Screen("R2-rail-tabs", group: "minimal-sidebar", "Vertical tabs on the rail: the selected space's tabs in a tray under its disc, a tab's card") {
            RailTabs.window
        },
        Screen("R2b-rail-tabs-states", group: "minimal-sidebar", "The tray's cases: one tab, a split, a drag to another space, many tabs; the push it is not") {
            RailTabs.states
        },
    ]
}

// MARK: Shared

/// A space as the rail needs it: what the popup names (name, host · folder) and what the rail marks.
struct RailSpace: Identifiable {
    var id: String { name }
    var name: String
    var host = Hosts.local
    /// The folder most of its tabs are in, by name; nil where it is the space's own name (SpaceHoverDetails.distinct).
    var folder: String?
    var activity = Activity.none
    var shortcut: Int?
    var selected = false
    var hovered = false

    var hostName: String { host.local ? "Local" : host.name }
}

enum RailSample {
    /// Seven spaces, four Local: on R1 those four are the same disc.
    static let spaces: [RailSpace] = [
        RailSpace(name: "app", folder: nil, activity: .finished, shortcut: 1, selected: true),
        RailSpace(name: "docs", folder: nil, shortcut: 2),
        RailSpace(name: "notes", folder: "Notes", shortcut: 3),
        RailSpace(name: "billing", host: Hosts.buildBox, folder: "invoices", activity: .waiting, shortcut: 4, hovered: true),
        RailSpace(name: "e2e", host: Hosts.buildBox, folder: "invoices", activity: .working, shortcut: 5),
        RailSpace(name: "release", host: Hosts.studio, folder: nil, shortcut: 6),
        RailSpace(name: "model-eval", host: Hosts.ai, folder: "eval", activity: .failed, shortcut: 7),
    ]

    static var strip: [TabItem] {
        [TabItem(title: "app", shortcut: 1, selected: true),
         TabItem(title: "tests", activity: .working, shortcut: 2),
         TabItem(title: "~", shortcut: 3)]
    }
}

extension Activity {
    /// The state's colour (AgentActivityGlyph's tones); nil where the badge shows nothing.
    @MainActor var tone: Color? {
        let p = Chrome.palette
        switch self {
        case .none, .quiet: return nil
        case .finished: return p.accent
        case .failed: return p.warning
        case .waiting: return p.green
        case .working: return p.ink
        case .offline: return p.muted
        }
    }
}

/// The rail's surface: the sidebar matching the terminal (as the app always draws it), a hairline before the content.
private struct RailColumn<Content: View>: View {
    let width: CGFloat
    @ViewBuilder let content: Content
    var body: some View {
        HStack(spacing: 0) {
            content.frame(width: width).frame(maxHeight: .infinity, alignment: .top)
                .background(TerminalScheme.current.background)
                .environment(\.glassBackdrop, TerminalScheme.current.backgroundNS)
            Rectangle().fill(TerminalScheme.current.hairline).frame(width: 1)
        }
    }
}

/// The minimal popup's text: the name, and host · folder under it (the folder in the code font, as paths are).
private struct PopupText: View {
    let space: RailSpace
    var body: some View {
        let p = Chrome.palette
        VStack(alignment: .leading, spacing: 1) {
            Text(space.name).interfaceFont(size: 14).fontWeight(.semibold).foregroundStyle(p.ink)
            // SpaceTabPlaceText: the host in its colour, then the folder's name, dimmed.
            HStack(spacing: 0) {
                Text(space.hostName).foregroundStyle(space.host.tint?.foreground ?? p.secondary)
                if let folder = space.folder {
                    Text(" · ").foregroundStyle(p.sidebarDetail)
                    Text(folder).foregroundStyle(p.sidebarDetail)
                }
            }
            .interfaceFont(size: 12.5)
        }
        .lineLimit(1)
    }
}

/// Glass as the kit draws it offscreen, lifted: the track's tone, its rim, a soft shadow.
private struct LiftedGlass<S: InsettableShape>: View {
    let shape: S
    var body: some View {
        // A popover's glass is lighter than the rail's controls (the browser's hover capsule): opaque offscreen.
        let backdrop = TerminalScheme.current.backgroundNS
        let fill = Color(nsColor: backdrop.blended(withFraction: Chrome.palette.isDark ? 0.13 : 0.85, of: .white) ?? backdrop)
        shape.fill(fill)
            .overlay(shape.strokeBorder(GlassTone.trackEdge(over: TerminalScheme.current.backgroundNS), lineWidth: 1))
            .shadow(color: .black.opacity(Chrome.palette.isDark ? 0.5 : 0.18), radius: 14, y: 6)
    }
}

/// The window with a title row across (R1, R3): the strip leads after the lights and the sidebar toggle (the strip's
/// own `titleRow`, as with the sidebar hidden), the rail under it beside the content; the popup over both.
private struct TitleRowWindow<Rail: View, Popup: View>: View {
    let railWidth: CGFloat
    @ViewBuilder let rail: Rail
    @ViewBuilder let popup: Popup
    var body: some View {
        MacWindow {
            VStack(spacing: 0) {
                // The title row in the window's colour, across the rail as behind the strip.
                TabStrip(model: StripModel(tabs: RailSample.strip, titleRow: true))
                HStack(spacing: 0) {
                    RailColumn(width: railWidth) { rail }
                    TerminalScreen(lines: Sample.gitLog).frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                        .background(Chrome.palette.terminal)
                }
                .overlay(alignment: .topLeading) { popup }
            }
        }
    }
}

/// The rail's New Space: a plus in a glass circle (NewSpaceCircle), right-click for the hosts.
private struct RailPlus: View {
    var side: CGFloat = 30
    var body: some View {
        let backdrop = TerminalScheme.current.backgroundNS
        Image(systemName: "plus").font(.system(size: 13, weight: .medium)).foregroundStyle(Chrome.palette.secondary)
            .frame(width: side, height: side)
            .background(Circle().fill(GlassTone.track(over: backdrop)).overlay(Circle().strokeBorder(GlassTone.trackEdge(over: backdrop), lineWidth: 1)))
    }
}

// MARK: R1 Browser rail

/// Today's host discs at 32 points, 8 apart; the selected one on a lighter, larger glass disc (as the browser's
/// selected favicon); activity a 12-point badge on the disc's lower trailing corner, cut out of the rail's colour.
/// The hovered disc takes the hover fill; the popup floats 10 points past the rail, centred on it.
enum BrowserRail {
    static let width: CGFloat = 52
    static let pitch: CGFloat = 42
    static let top: CGFloat = 10

    @MainActor static var window: some View {
        let hovered = RailSample.spaces.firstIndex { $0.hovered } ?? 0
        return TitleRowWindow(railWidth: width) {
            VStack(spacing: 0) {
                ForEach(RailSample.spaces) { Disc(space: $0).frame(height: pitch) }
                RailPlus().frame(height: pitch)
                Spacer()
            }
            .padding(.top, top)
        } popup: {
            HStack(spacing: 0) {
                PopupText(space: RailSample.spaces[hovered])
                    .padding(.leading, 18).padding(.trailing, 22).frame(height: 46)
                    .background(LiftedGlass(shape: Capsule()))
            }
            .offset(x: width + 10, y: top + CGFloat(hovered) * pitch + pitch / 2 - 23)
        }
    }

    struct Disc: View {
        let space: RailSpace
        var body: some View {
            let p = Chrome.palette, backdrop = TerminalScheme.current.backgroundNS
            let side: CGFloat = space.selected ? 36 : 32
            ZStack {
                if space.selected {
                    Circle().fill(p.ink.opacity(0.2)).overlay(Circle().fill(space.host.tint?.glassWash ?? .clear))
                        .overlay(Circle().strokeBorder(GlassTone.trackEdge(over: backdrop), lineWidth: 1))
                } else if space.hovered {
                    Circle().fill(space.host.tint?.glassWash ?? .clear).background(Circle().fill(p.ink.opacity(0.1)))
                } else {
                    Circle().fill(space.host.tint?.glassWash ?? .clear).background(Circle().fill(GlassTone.track(over: backdrop)))
                        .overlay(Circle().strokeBorder(GlassTone.trackEdge(over: backdrop), lineWidth: 1))
                }
                MockHostGlyph(system: space.host.system, size: 17)
                    .foregroundStyle(space.host.tint?.foreground ?? (space.selected ? p.ink : p.secondary))
            }
            .frame(width: side, height: side)
            .overlay(alignment: .bottomTrailing) { Badge(activity: space.activity).offset(x: 3, y: 2) }
        }
    }

    /// The activity glyph on a disc of the rail's colour, so it reads cut out of the host disc.
    struct Badge: View {
        let activity: Activity
        var body: some View {
            if activity.tone != nil {
                activity.glyph(size: 15, frame: 12)
                    .frame(width: 15, height: 15)
                    .background(Circle().fill(TerminalScheme.current.background))
            }
        }
    }
}

// MARK: R2 Vertical tabs on the rail

/// A tab as the rail's tray shows it: its kind, its activity, where it shows.
struct RailTab: Identifiable {
    var id: String { title }
    var title: String
    var agent = false
    var activity = Activity.none
    var shortcut: Int?
    /// Focused in its pane (filled), shown in another pane (the hover tone), or not shown.
    var focused = false
    var shown = false
    var hovered = false
    /// The tab being dragged: its place in the tray left as a gap.
    var lifted = false
    /// What its card says under the title (SpaceHoverDetails.activity).
    var status: String?
}

/// Vertical tabs with the sidebar at its rail (docs/mac_ui.md, Sidebar rail; RailTabsTray):
/// the selected space's disc opens a tray of its tabs under it, rounded squares where spaces are circles, every other
/// space staying where it is. The tray is a faint well inset under its disc; its tabs carry their own badges, so the
/// space's disc drops its own while the tray shows. A split's panes are groups in the tray, each led by the layout
/// with that pane filled. "+" at the tray's foot is New Tab; a space with one tab still has its tray. No ⌘ digits on
/// the chips: the tab's card says it.
enum RailTabs {
    static let width: CGFloat = 52
    static let pitch: CGFloat = 42
    static let chip: CGFloat = 28
    static let chipPitch: CGFloat = 34
    static let top: CGFloat = 10
    /// The title row's height over the rail outside full screen (MainView.railTopInset).
    static let titleRow: CGFloat = 38

    static let spaces: [RailSpace] = [
        RailSpace(name: "app", folder: nil, activity: .working, shortcut: 1, selected: true),
        RailSpace(name: "docs", folder: nil, shortcut: 2),
        RailSpace(name: "billing", host: Hosts.buildBox, folder: "invoices", activity: .waiting, shortcut: 3),
        RailSpace(name: "e2e", host: Hosts.buildBox, folder: "invoices", activity: .working, shortcut: 4),
        RailSpace(name: "release", host: Hosts.studio, folder: nil, shortcut: 5),
        RailSpace(name: "model-eval", host: Hosts.ai, folder: "eval", activity: .failed, shortcut: 6),
    ]

    static let tabs: [RailTab] = [
        RailTab(title: "app", shortcut: 1, focused: true, status: nil),
        RailTab(title: "Fix the invoice rounding", agent: true, activity: .working, shortcut: 2, hovered: true,
                status: "Claude Code · Working"),
        RailTab(title: "tests", activity: .finished, shortcut: 3, status: "cargo test · Finished"),
        RailTab(title: "Review the parser", agent: true, activity: .waiting, shortcut: 4, status: "Codex · Needs approval"),
    ]

    /// The tray's well over the rail's colour, opaque so badges cut out of it.
    @MainActor static var wellColor: NSColor {
        let backdrop = TerminalScheme.current.backgroundNS
        let dark = Chrome.palette.isDark
        return backdrop.blended(withFraction: dark ? 0.07 : 0.06, of: dark ? .white : .black) ?? backdrop
    }

    // MARK: The window

    @MainActor static var window: some View {
        let hoveredTab = tabs.firstIndex { $0.hovered } ?? 0
        // The hovered chip's centre: the title row, the rail's top padding, the selected disc, the tray's inset.
        let trayTop = titleRow + top + pitch + 4
        let cardY = trayTop + 6 + CGFloat(hoveredTab) * chipPitch + chipPitch / 2
        return VerticalTabsRailWindow(railWidth: width) {
            Rail(spaces: spaces, tray: Tray(groups: [TrayGroup(tabs: tabs)]), height: 740 - titleRow)
        } content: {
            ChatPane(items: Sample.chat, composer: ComposerModel(draft: "Also cover the zero-amount case"))
        } popup: {
            TabCard(title: tabs[hoveredTab].title, host: Hosts.local, folder: "app", status: tabs[hoveredTab].status,
                    shortcut: tabs[hoveredTab].shortcut)
                .offset(x: width + 10, y: cardY - 40)
        }
    }

    // MARK: The cases

    @MainActor static var states: some View {
        let split = Tray(groups: [
            TrayGroup(pane: "rectangle.lefthalf.filled", focused: true, tabs: [
                RailTab(title: "app", focused: true),
                RailTab(title: "Fix the invoice rounding", agent: true, activity: .working),
            ]),
            TrayGroup(pane: "rectangle.righthalf.filled", tabs: [
                RailTab(title: "tests", activity: .finished, shown: true),
                RailTab(title: "server"),
            ]),
        ])
        var dragging = tabs.map { var tab = $0; tab.hovered = false; return tab }
        dragging[3].lifted = true
        let many = Tray(groups: [TrayGroup(tabs: (1...11).map { index in
            RailTab(title: "tab \(index)", agent: index % 3 == 2, activity: index == 5 ? .working : index == 9 ? .waiting : .none,
                    focused: index == 7)
        })])
        return HStack(alignment: .top, spacing: 28) {
            Case(number: 1, title: "One tab", note: "Still a tray: its one chip, and \"+\" for New Tab where it always is.") {
                Rail(spaces: spaces, tray: Tray(groups: [TrayGroup(tabs: [RailTab(title: "app", focused: true)])]))
            }
            Case(number: 2, title: "A split", note: "A group per pane, led by the layout with it filled; the focused pane's in the accent. Tests shows in the right pane.") {
                Rail(spaces: spaces, tray: split)
            }
            Case(number: 3, title: "Drag to a space", note: "A chip dropped on a disc moves the tab there, as a row does today.") {
                Rail(spaces: spaces, tray: Tray(groups: [TrayGroup(tabs: dragging)]), dropTarget: "e2e",
                     dragged: dragging[3])
            }
            Case(number: 4, title: "Many tabs", note: "The rail scrolls; the shown tab is kept in view.") {
                Rail(spaces: Array(spaces.prefix(3)), tray: many, height: 560)
            }
            Case(number: 5, title: "Not this: a push", note: "As the column: Back (2 waiting) over the space's tabs. Switching takes two clicks.") {
                PushRail(tabs: tabs.map { var tab = $0; tab.hovered = false; return tab })
            }
        }
        .padding(24)
        .background(Chrome.window)
        .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))
    }

    // MARK: Pieces

    struct TrayGroup {
        /// A split's pane: the layout glyph with it filled; nil for an unsplit space.
        var pane: String?
        var focused = false
        var tabs: [RailTab]
    }

    struct Tray {
        var groups: [TrayGroup]
    }

    /// A rail: the spaces' discs, the selected one's tray under it, "+", the hosts' disc at the foot.
    struct Rail: View {
        let spaces: [RailSpace]
        let tray: Tray?
        var dropTarget: String?
        var dragged: RailTab?
        var height: CGFloat = 640
        var body: some View {
            VStack(spacing: 0) {
                ForEach(spaces) { space in
                    // The selected space's badge is its tabs' while its tray shows.
                    var shown = space
                    let _ = (shown.activity = space.selected && tray != nil ? .none : space.activity)
                    BrowserRail.Disc(space: shown).frame(height: pitch)
                        .overlay {
                            if space.name == dropTarget {
                                Circle().strokeBorder(Chrome.palette.accent, lineWidth: 2).frame(width: 38, height: 38)
                            }
                        }
                        .overlay {
                            if space.name == dropTarget, let dragged {
                                Chip(tab: RailTab(title: dragged.title, agent: dragged.agent, activity: dragged.activity, focused: true))
                                    .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(Color(nsColor: wellColor)))
                                    .shadow(color: .black.opacity(0.5), radius: 8, y: 4)
                                    .offset(x: 6, y: 16)
                            }
                        }
                    if space.selected, let tray { TrayView(tray: tray).padding(.top, 2).padding(.bottom, 6) }
                }
                RailPlus().frame(height: pitch)
                Spacer(minLength: 0)
                HostsDisc().padding(.bottom, 10)
            }
            .padding(.top, top)
            .frame(width: width, height: height, alignment: .top)
            .clipped()
            .background(TerminalScheme.current.background)
            .environment(\.glassBackdrop, TerminalScheme.current.backgroundNS)
        }
    }

    struct TrayView: View {
        let tray: Tray
        var body: some View {
            VStack(spacing: 0) {
                ForEach(Array(tray.groups.enumerated()), id: \.offset) { index, group in
                    if let pane = group.pane {
                        Image(systemName: pane).font(.system(size: 11, weight: .medium))
                            .foregroundStyle(group.focused ? Chrome.palette.accent : Chrome.palette.muted)
                            .frame(height: 18)
                            .padding(.top, index == 0 ? 4 : 6)
                    }
                    ForEach(group.tabs) { tab in
                        Chip(tab: tab).frame(height: chipPitch)
                    }
                    if index + 1 < tray.groups.count {
                        Rectangle().fill(Chrome.palette.ink.opacity(0.12)).frame(width: 22, height: 1).padding(.top, 4)
                    }
                }
                Image(systemName: "plus").font(.system(size: 11, weight: .medium)).foregroundStyle(Chrome.palette.secondary)
                    .frame(width: 24, height: 24).frame(height: 30)
            }
            .padding(.vertical, 4)
            .frame(width: 40)
            .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(Color(nsColor: wellColor)))
        }
    }

    /// A tab's chip: its kind on a rounded square; focused, the selection's fill; activity a badge on the lower trailing
    /// corner, cut out of the well.
    struct Chip: View {
        let tab: RailTab
        var body: some View {
            let p = Chrome.palette
            let shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
            ZStack {
                if tab.lifted {
                    shape.strokeBorder(p.ink.opacity(0.18), style: StrokeStyle(lineWidth: 1, dash: [3, 3]))
                } else {
                    if tab.focused {
                        shape.fill(p.ink.opacity(0.2))
                            .overlay(shape.strokeBorder(GlassTone.trackEdge(over: TerminalScheme.current.backgroundNS), lineWidth: 1))
                    } else if tab.shown || tab.hovered {
                        shape.fill(p.ink.opacity(0.1))
                    }
                    Image(systemName: tab.agent ? "text.bubble" : "terminal").font(.system(size: 13, weight: tab.focused ? .semibold : .regular))
                        .foregroundStyle(tab.focused ? p.ink : p.secondary)
                }
            }
            .frame(width: chip, height: chip)
            .overlay(alignment: .bottomTrailing) {
                if !tab.lifted, tab.activity.tone != nil {
                    tab.activity.glyph(size: 13, frame: 10)
                        .frame(width: 13, height: 13)
                        .background(Circle().fill(Color(nsColor: wellColor)))
                        .offset(x: 3, y: 2)
                }
            }
        }
    }

    /// RailHostsButton: the gauge on a disc.
    struct HostsDisc: View {
        var body: some View {
            let backdrop = TerminalScheme.current.backgroundNS
            Image(systemName: "gauge.with.dots.needle.33percent").font(.system(size: 14)).foregroundStyle(Chrome.palette.secondary)
                .frame(width: 32, height: 32)
                .background(Circle().fill(GlassTone.track(over: backdrop)).overlay(Circle().strokeBorder(GlassTone.trackEdge(over: backdrop), lineWidth: 1)))
        }
    }

    /// A tab's card past the rail (SpaceHoverCard's railCard): a ✕ that closes the tab, its title, host · folder with
    /// its ⌘ digit at the line's end, and its program's state (SpaceTabLabel.hover).
    struct TabCard: View {
        let title: String
        let host: MockHost
        let folder: String?
        let status: String?
        let shortcut: Int?
        var body: some View {
            let p = Chrome.palette
            HStack(alignment: .firstTextBaseline, spacing: 10) {
                Image(systemName: "xmark.circle.fill").font(.system(size: 20)).symbolRenderingMode(.hierarchical)
                    .foregroundStyle(p.secondary)
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).interfaceFont(size: 14).fontWeight(.semibold).foregroundStyle(p.ink)
                    HStack(alignment: .firstTextBaseline, spacing: 0) {
                        Text(host.local ? "Local" : host.name).foregroundStyle(host.tint?.foreground ?? p.secondary)
                        if let folder {
                            Text(" · ").foregroundStyle(p.sidebarDetail)
                            Text(folder).foregroundStyle(p.sidebarDetail)
                        }
                        if let shortcut {
                            Spacer(minLength: 14)
                            Text("⌘\(shortcut)").font(Mock.typography.shortcut(offset: -2)).foregroundStyle(p.muted)
                        }
                    }
                    .interfaceFont(size: 12.5)
                    if let status { Text(status).interfaceFont(size: 12.5).foregroundStyle(p.secondary) }
                }
            }
            .lineLimit(1)
            .padding(.leading, 12).padding(.trailing, 20).padding(.vertical, 10)
            .background(LiftedGlass(shape: RoundedRectangle(cornerRadius: 20, style: .continuous)))
        }
    }

    /// The column's push on a rail, for comparison: Back with the count of spaces waiting, the space's disc, its tabs.
    struct PushRail: View {
        let tabs: [RailTab]
        var body: some View {
            let p = Chrome.palette, backdrop = TerminalScheme.current.backgroundNS
            VStack(spacing: 0) {
                Image(systemName: "chevron.left").font(.system(size: 13, weight: .semibold)).foregroundStyle(p.secondary)
                    .frame(width: 32, height: 32)
                    .background(Circle().fill(GlassTone.track(over: backdrop)).overlay(Circle().strokeBorder(GlassTone.trackEdge(over: backdrop), lineWidth: 1)))
                    .overlay(alignment: .topTrailing) {
                        Text("2").font(.system(size: 9, weight: .bold)).foregroundStyle(.white)
                            .frame(width: 15, height: 15).background(Circle().fill(p.green)).offset(x: 4, y: -3)
                    }
                    .frame(height: pitch)
                BrowserRail.Disc(space: RailSpace(name: "app", selected: true)).frame(height: pitch)
                Rectangle().fill(p.ink.opacity(0.12)).frame(width: 26, height: 1).padding(.vertical, 4)
                ForEach(tabs) { Chip(tab: $0).frame(height: chipPitch) }
                Image(systemName: "plus").font(.system(size: 11, weight: .medium)).foregroundStyle(p.secondary)
                    .frame(height: 30)
                Spacer(minLength: 0)
                HostsDisc().padding(.bottom, 10)
            }
            .padding(.top, top)
            .frame(width: width, height: 640, alignment: .top)
            .background(TerminalScheme.current.background)
            .environment(\.glassBackdrop, backdrop)
        }
    }

    /// A case: its rail, numbered, with a note under it.
    struct Case<Rail: View>: View {
        let number: Int
        let title: String
        let note: String
        @ViewBuilder let rail: Rail
        var body: some View {
            VStack(alignment: .leading, spacing: 10) {
                HStack(spacing: 6) {
                    Callout(number: number)
                    Text(title).interfaceFont(size: 13).fontWeight(.semibold).foregroundStyle(Chrome.palette.ink)
                }
                rail
                    .overlay(alignment: .trailing) { Rectangle().fill(TerminalScheme.current.hairline).frame(width: 1) }
                    .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                Text(note).interfaceFont(size: 11.5).foregroundStyle(Chrome.palette.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .frame(width: 128, alignment: .leading)
        }
    }
}

/// The window with Vertical tabs and the rail: no strip; the traffic lights and the floating sidebar toggle in the
/// title row over the rail (MainView.floatingSidebarToggle), the rail under it; the content the window's full height
/// beside it, its corner under the toggle left out (PaneView.lightsNotch); the mode switch and layout picker floating
/// at the pane's top right (TerminalContentView.floatingLayout).
private struct VerticalTabsRailWindow<Rail: View, Content: View, Popup: View>: View {
    let railWidth: CGFloat
    @ViewBuilder let rail: Rail
    @ViewBuilder let content: Content
    @ViewBuilder let popup: Popup
    var body: some View {
        let backdrop = TerminalScheme.current.backgroundNS
        let notch = Mock.controlsInset + 36 - railWidth
        MacWindow {
            HStack(spacing: 0) {
                VStack(spacing: 0) {
                    Color.clear.frame(height: RailTabs.titleRow)
                    rail
                }
                .frame(width: railWidth)
                .background(TerminalScheme.current.background)
                Rectangle().fill(TerminalScheme.current.hairline).frame(width: 1).padding(.top, RailTabs.titleRow)
                content.frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                    .padding(.top, 6)
                    .background(TerminalScheme.current.background)
                    .overlay(alignment: .topLeading) {
                        TerminalScheme.current.background.frame(width: notch, height: RailTabs.titleRow)
                    }
                    .overlay(alignment: .topTrailing) {
                        HStack(spacing: 0) {
                            Image(systemName: "text.bubble").font(.system(size: 13.5)).foregroundStyle(ChatColors.current.accent)
                                .padding(.horizontal, 7)
                            Image(systemName: "square.split.2x2").font(.system(size: Mock.typography.tabSize)).foregroundStyle(Chrome.muted)
                                .padding(.horizontal, 7)
                        }
                        .frame(height: StripTab.glassTrackHeight(Mock.typography))
                        .background(Capsule().fill(GlassTone.track(over: backdrop))
                            .overlay(Capsule().strokeBorder(GlassTone.trackEdge(over: backdrop), lineWidth: 0.5)))
                        .padding(.top, 8).padding(.trailing, 10)
                    }
            }
            .overlay(alignment: .topLeading) {
                Image(systemName: "sidebar.left").font(.system(size: 14)).foregroundStyle(Chrome.muted)
                    .frame(width: 22, height: 20).offset(x: Mock.controlsInset, y: 11)
            }
            .overlay(alignment: .topLeading) { popup }
        }
    }
}
