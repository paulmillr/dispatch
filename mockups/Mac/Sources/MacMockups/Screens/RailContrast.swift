import SwiftUI

/// Exploration: the rail's tray of tabs (RailTabs) is hard to read in light themes. The shipped fills are within 1.13:1
/// of each other, three chats show the same bubble, and a split's two panes run together. Today beside three ideas, on
/// one case: a split, two chats on the left, a terminal and the focused chat on the right.
enum RailContrast {
    static let screens: [Screen] = [
        Screen("R4-rail-contrast", group: "rail-contrast", "The rail's tabs, easier to tell apart: today and three ideas", staged: false) { board },
        Screen("R5-rail-cards", group: "rail-contrast", "A card per pane: three variations, in a split and in a plain local space", staged: false) { RailCards.board },
        Screen("R6-column-split", group: "rail-contrast", "The full sidebar with a five-pane split: today and three calmer lists", staged: false) { ColumnSplit.board },
    ]

    enum Idea { case today, solid, named, cards }

    struct Item {
        var title: String, word: String, agent = true, focused = false, shown = false
        var activity = Activity.none
    }
    static let left = [Item(title: "Fix the invoice rounding", word: "invoice", shown: true),
                       Item(title: "Review the parser", word: "parser", activity: .working)]
    static let right = [Item(title: "tests", word: "tests", agent: false),
                        Item(title: "Write the release notes", word: "release", focused: true)]
    static let green = MockHost(name: "build", system: .debian, color: .green)
    static let red = MockHost(name: "mini", system: .mac, color: .red)

    @MainActor static var board: some View {
        HStack(alignment: .top, spacing: 26) {
            column(.today, "Today", "Fills differ by 5–13%. Three equal bubbles. Which pane is which?")
            column(.solid, "1 · One loud tab", "The tab you're in is solid. The other pane's tab is only outlined. The rest is plain.")
            column(.named, "2 · Tabs with names", "A word from each title under its icon. A bar marks the tab you're in. The rail is 16 pt wider.")
            column(.cards, "3 · A card per pane", "Each pane is its own card, the focused one framed. The tray takes the space's color.")
        }
        .padding(26).background(Chrome.window)
    }

    @MainActor static func column(_ idea: Idea, _ title: String, _ note: String) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            VStack(alignment: .leading, spacing: 4) {
                Text(title).font(.system(size: 14, weight: .semibold)).foregroundStyle(Chrome.ink)
                Text(note).font(.system(size: 11.5)).foregroundStyle(Chrome.palette.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }.frame(width: 150, height: 92, alignment: .topLeading)
            rail(idea)
                .background(TerminalScheme.current.background)
                .overlay(alignment: .trailing) { Rectangle().fill(Chrome.border).frame(width: 1) }
                .environment(\.glassBackdrop, TerminalScheme.current.backgroundNS)
                .frame(width: 150)
        }
    }

    @MainActor static func rail(_ idea: Idea) -> some View {
        let width: CGFloat = idea == .named ? 68 : 52
        return VStack(spacing: 0) {
            BrowserRail.Disc(space: RailSpace(name: "a", host: green)).frame(height: 42)
            if idea == .cards {
                VStack(spacing: 4) { disc(selected: true); tray(idea) }
                    .padding(.top, 3).padding(.bottom, 2).frame(width: 46)
                    .background(RoundedRectangle(cornerRadius: 18, style: .continuous).fill((green.tint?.foreground ?? .clear).opacity(0.2)))
                    .padding(.vertical, 3)
            } else {
                BrowserRail.Disc(space: RailSpace(name: "b", host: green, selected: true)).frame(height: 42)
                tray(idea).padding(.top, 2).padding(.bottom, 6)
            }
            BrowserRail.Disc(space: RailSpace(name: "c", host: red)).frame(height: 42)
            BrowserRail.Disc(space: RailSpace(name: "d", host: red, activity: .finished)).frame(height: 42)
            Image(systemName: "plus").font(.system(size: 13, weight: .medium)).foregroundStyle(Chrome.palette.secondary)
                .frame(width: 32, height: 32)
                .background(Circle().fill(GlassTone.track(over: TerminalScheme.current.backgroundNS))
                    .overlay(Circle().strokeBorder(GlassTone.trackEdge(over: TerminalScheme.current.backgroundNS), lineWidth: 1)))
                .frame(height: 42)
        }
        .padding(.vertical, 10).frame(width: width)
    }

    @MainActor static func disc(selected: Bool) -> some View {
        MockHostGlyph(system: green.system, size: 17).foregroundStyle(green.tint?.foreground ?? Chrome.ink).frame(width: 36, height: 34)
    }

    @MainActor @ViewBuilder static func tray(_ idea: Idea) -> some View {
        let p = Chrome.palette
        let well = Color(nsColor: RailTabs.wellColor)
        switch idea {
        case .today, .solid, .named:
            VStack(spacing: 0) {
                pane("rectangle.lefthalf.filled", focused: false).padding(.top, 4)
                ForEach(left, id: \.title) { chip($0, idea, well: well) }
                Rectangle().fill(p.ink.opacity(idea == .today ? 0.12 : 0.22)).frame(width: idea == .named ? 40 : 24, height: 1).padding(.vertical, 4)
                pane("rectangle.righthalf.filled", focused: true)
                ForEach(right, id: \.title) { chip($0, idea, well: well) }
                plus
            }
            .padding(.vertical, 4).frame(width: idea == .named ? 60 : 40)
            .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(well))
        case .cards:
            VStack(spacing: 5) {
                card(left, focused: false); card(right, focused: true); plus
            }
        }
    }

    @MainActor static func card(_ tabs: [Item], focused: Bool) -> some View {
        let p = Chrome.palette, surface = p.isDark ? Color(white: 0.13) : .white
        let shape = RoundedRectangle(cornerRadius: 11, style: .continuous)
        return VStack(spacing: 0) { ForEach(tabs, id: \.title) { chip($0, .cards, well: surface) } }
            .padding(.vertical, 2).frame(width: 38)
            .background(shape.fill(surface).shadow(color: .black.opacity(p.isDark ? 0 : 0.12), radius: 1.5, y: 0.5))
            .overlay(shape.strokeBorder(focused ? p.accent : p.ink.opacity(0.14), lineWidth: focused ? 1.5 : 0.5))
    }

    @MainActor static func pane(_ symbol: String, focused: Bool) -> some View {
        Image(systemName: symbol).font(.system(size: 11, weight: .medium))
            .foregroundStyle(focused ? Chrome.palette.accent : Chrome.palette.muted).frame(height: 18)
    }

    @MainActor static var plus: some View {
        Image(systemName: "plus").font(.system(size: 11, weight: .medium)).foregroundStyle(Chrome.palette.secondary).frame(height: 28)
    }

    @MainActor static func chip(_ tab: Item, _ idea: Idea, well: Color) -> some View {
        let p = Chrome.palette, shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
        let onAccent = p.isDark ? Color.black : Color.white
        let icon = Image(systemName: tab.agent ? (tab.focused && idea != .today ? "text.bubble.fill" : "text.bubble") : "terminal")
            .font(.system(size: 13, weight: tab.focused ? .semibold : .regular))
        return Group {
            switch idea {
            case .today:
                // The shipped fills, as measured in the app's light theme.
                icon.foregroundStyle(tab.focused ? p.ink : p.secondary).frame(width: 28, height: 28)
                    .background(shape.fill(tab.focused ? p.selection : tab.shown ? p.hover : .clear))
            case .solid, .cards:
                icon.foregroundStyle(tab.focused ? onAccent : tab.shown ? p.ink : p.secondary).frame(width: 28, height: 28)
                    .background(shape.fill(tab.focused ? p.accent : .clear))
                    .overlay { if tab.shown { shape.strokeBorder(p.ink.opacity(0.45), lineWidth: 1.25) } }
            case .named:
                VStack(spacing: 2) {
                    icon
                    Text(tab.word).font(.system(size: 10, weight: tab.focused ? .semibold : .regular)).lineLimit(1)
                }
                .foregroundStyle(tab.focused ? p.accent : tab.shown ? p.ink : p.secondary)
                .frame(width: 52, height: 38)
                .background(shape.fill(tab.focused ? p.accent.opacity(0.14) : .clear))
                .overlay(alignment: .leading) {
                    if tab.focused || tab.shown {
                        Capsule().fill(tab.focused ? p.accent : p.ink.opacity(0.35)).frame(width: 3, height: tab.focused ? 24 : 12).offset(x: -3)
                    }
                }
            }
        }
        .overlay(alignment: .bottomTrailing) {
            if tab.activity.tone != nil {
                tab.activity.glyph(size: 13, frame: 10).frame(width: 13, height: 13).background(Circle().fill(well))
                    .offset(x: idea == .named ? -4 : 3, y: idea == .named ? -14 : 2)
            }
        }
        .frame(height: idea == .named ? 42 : 34)
    }
}

/// Idea 3, a card per pane, varied: what marks the focused card and tab, and how tabs and sides are told apart.
enum RailCards {
    enum Look { case raised, oneColor, letters }
    typealias Item = RailContrast.Item
    static let plain = [Item(title: "app", word: "app", agent: false), Item(title: "Fix the invoice rounding", word: "", focused: true),
                        Item(title: "server", word: "", agent: false, activity: .finished)]

    @MainActor static var board: some View {
        HStack(alignment: .top, spacing: 30) {
            column(.raised, "3A · Raised card", "No frame. The active pane's card is lifted, the other lies flat. Purple is only on the tab you're in.")
            column(.oneColor, "3B · The space's color", "Frame and tab take the host's color, black for local ones. Purple is left for finished work.")
            column(.letters, "3C · Letters and sides", "Each chat shows its title's first letter. A bar shows if the card is the left or right pane.")
        }
        .padding(26).background(Chrome.window)
    }

    @MainActor static func column(_ look: Look, _ title: String, _ note: String) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            VStack(alignment: .leading, spacing: 4) {
                Text(title).font(.system(size: 14, weight: .semibold)).foregroundStyle(Chrome.ink)
                Text(note).font(.system(size: 11.5)).foregroundStyle(Chrome.palette.secondary).fixedSize(horizontal: false, vertical: true)
            }.frame(width: 172, height: 82, alignment: .topLeading)
            HStack(alignment: .top, spacing: 34) {
                sample("Split", rail(look, host: RailContrast.green, panes: [RailContrast.left, RailContrast.right]))
                sample("Local, no split", rail(look, host: Hosts.local, panes: [plain]))
            }
        }
    }

    @MainActor static func sample(_ title: String, _ rail: some View) -> some View {
        VStack(spacing: 6) {
            Text(title).font(.system(size: 10.5)).foregroundStyle(Chrome.palette.secondary).fixedSize()
            rail.background(TerminalScheme.current.background)
                .overlay(alignment: .trailing) { Rectangle().fill(Chrome.border).frame(width: 1) }
                .environment(\.glassBackdrop, TerminalScheme.current.backgroundNS)
        }.frame(width: 69)
    }

    @MainActor static func rail(_ look: Look, host: MockHost, panes: [[Item]]) -> some View {
        let p = Chrome.palette
        return VStack(spacing: 0) {
            BrowserRail.Disc(space: RailSpace(name: "a", host: host)).frame(height: 42)
            VStack(spacing: 5) {
                MockHostGlyph(system: host.system, size: 17).foregroundStyle(host.tint?.foreground ?? p.ink).frame(width: 36, height: 32)
                ForEach(Array(panes.enumerated()), id: \.offset) { index, tabs in
                    card(tabs, look, host: host, split: panes.count > 1, left: index == 0)
                }
                Image(systemName: "plus").font(.system(size: 11, weight: .medium)).foregroundStyle(p.secondary).frame(height: 26)
            }
            .padding(.top, 3).padding(.bottom, 2).frame(width: 46)
            .background(RoundedRectangle(cornerRadius: 18, style: .continuous)
                .fill(host.tint?.foreground.opacity(look == .oneColor ? 0.16 : 0.2) ?? p.ink.opacity(p.isDark ? 0.13 : 0.1)))
            .padding(.vertical, 3)
            BrowserRail.Disc(space: RailSpace(name: "c", host: RailContrast.red)).frame(height: 42)
            BrowserRail.Disc(space: RailSpace(name: "d", host: RailContrast.red, activity: .finished)).frame(height: 42)
        }
        .padding(.vertical, 10).frame(width: 52)
    }

    @MainActor static func card(_ tabs: [Item], _ look: Look, host: MockHost, split: Bool, left: Bool) -> some View {
        let p = Chrome.palette, focused = tabs.contains(where: \.focused)
        let mark = look == .oneColor ? host.tint?.foreground ?? p.ink : p.accent
        let surface = p.isDark ? Color(white: 0.13) : Color.white
        let flat = look == .raised && split && !focused
        let shape = RoundedRectangle(cornerRadius: 11, style: .continuous)
        return VStack(spacing: 0) { ForEach(tabs, id: \.title) { chip($0, look, mark: mark, well: flat ? .clear : surface) } }
            .padding(.vertical, 2).frame(width: 38)
            .background {
                if flat { shape.fill(p.ink.opacity(p.isDark ? 0.05 : 0.04)) }
                else {
                    shape.fill(surface).shadow(color: .black.opacity(p.isDark ? 0.5 : look == .raised ? 0.28 : 0.12),
                                               radius: look == .raised ? 3 : 1.5, y: look == .raised ? 1.5 : 0.5)
                }
            }
            .overlay {
                if look == .oneColor, focused, split { shape.strokeBorder(mark, lineWidth: 1.5) }
                else if look == .raised, !flat, p.isDark { shape.strokeBorder(p.ink.opacity(0.28), lineWidth: 0.75) }
            }
            .overlay(alignment: left ? .leading : .trailing) {
                if look == .letters, split {
                    Capsule().fill(focused ? mark : p.ink.opacity(0.35)).frame(width: 3).padding(.vertical, 9).offset(x: left ? -1.5 : 1.5)
                }
            }
    }

    @MainActor static func chip(_ tab: Item, _ look: Look, mark: Color, well: Color) -> some View {
        let p = Chrome.palette, shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
        let ink = tab.focused ? (p.isDark ? Color.black : .white) : tab.shown ? p.ink : p.secondary
        return Group {
            if look == .letters, tab.agent {
                Image(systemName: "bubble.left").font(.system(size: 17, weight: tab.focused ? .medium : .regular))
                    .overlay { Text(String(tab.title.prefix(1))).font(.system(size: 9.5, weight: .bold, design: .rounded)).offset(y: -1.5) }
            } else {
                Image(systemName: tab.agent ? (tab.focused ? "text.bubble.fill" : "text.bubble") : "terminal")
                    .font(.system(size: 13, weight: tab.focused ? .semibold : .regular))
            }
        }
        .foregroundStyle(ink).frame(width: 28, height: 28)
        .background(shape.fill(tab.focused ? mark : .clear))
        .overlay { if tab.shown { shape.strokeBorder(p.ink.opacity(0.4), lineWidth: 1.25) } }
        .overlay(alignment: .bottomTrailing) {
            if tab.activity.tone != nil {
                tab.activity.glyph(size: 13, frame: 10).frame(width: 13, height: 13).background(Circle().fill(well)).offset(x: 3, y: 2)
            }
        }
        .frame(height: 34)
    }
}

/// The column's tray for a space of many panes: today a heading per pane and a fill per shown tab, and three calmer lists.
enum ColumnSplit {
    enum Look { case today, cards, folded, inline }
    struct Tab { var title: String, agent = false, shown = true, focused = false, activity = Activity.none }
    struct Pane { var cell: Int, place: String, tabs: [Tab]; var focused: Bool { tabs.contains(where: \.focused) } }
    static let panes = [
        Pane(cell: 0, place: "Top left", tabs: [Tab(title: "Invoice picker for the new form", agent: true)]),
        Pane(cell: 1, place: "Top middle", tabs: [Tab(title: "Mark payments as read and mute", agent: true, focused: true, activity: .working)]),
        Pane(cell: 2, place: "Top right", tabs: [Tab(title: "Commits", shown: false), Tab(title: "zsh")]),
        Pane(cell: 3, place: "Bottom left", tabs: [Tab(title: "server", shown: false), Tab(title: "Minimal editor for notes", agent: true, activity: .finished)]),
        Pane(cell: 4, place: "Bottom right", tabs: [Tab(title: "tests")]),
    ]
    static let cells = [CGRect(x: 0, y: 0, width: 1/3, height: 0.5), CGRect(x: 1/3, y: 0, width: 1/3, height: 0.5),
                        CGRect(x: 2/3, y: 0, width: 1/3, height: 0.5), CGRect(x: 0, y: 0.5, width: 0.5, height: 0.5),
                        CGRect(x: 0.5, y: 0.5, width: 0.5, height: 0.5)]
    static let host = MockHost(name: "mini", system: .mac, color: .red)

    @MainActor static var board: some View {
        HStack(alignment: .top, spacing: 26) {
            column(.today, "Today", "Five headings for seven tabs, and five gray boxes.")
            column(.cards, "A · Cards", "As the compact sidebar: a card per pane, the active one lifted. No headings; the key sits on the visible tab.")
            column(.folded, "B · One row per pane", "Each pane shows the tab you'd see there. Only the active pane lists its other tabs; the rest say +1.")
            column(.inline, "C · One plain list", "The pane's icon leads its visible tab. Hidden tabs are indented under it. One highlight.")
        }.padding(26).background(Chrome.window)
    }

    @MainActor static func column(_ look: Look, _ title: String, _ note: String) -> some View {
        let p = Chrome.palette
        return VStack(alignment: .leading, spacing: 12) {
            VStack(alignment: .leading, spacing: 4) {
                Text(title).font(.system(size: 14, weight: .semibold)).foregroundStyle(p.ink)
                Text(note).font(.system(size: 11.5)).foregroundStyle(p.secondary).fixedSize(horizontal: false, vertical: true)
            }.frame(width: 240, height: 66, alignment: .topLeading)
            VStack(spacing: 2) {
                space("todo", key: "⇧⌘4")
                VStack(spacing: 0) {
                    space("billing", key: "⇧⌘5", open: true)
                    list(look).padding([.horizontal, .bottom], 3)
                }
                .background(RoundedRectangle(cornerRadius: 12).fill((host.tint?.foreground ?? p.ink).opacity(look == .today ? 0.08 : 0.1)))
                space("docs", key: "⇧⌘6")
            }
            .padding(8).frame(width: 256).background(TerminalScheme.current.background)
            .overlay(alignment: .trailing) { Rectangle().fill(Chrome.border).frame(width: 1) }
        }
    }

    @MainActor static func space(_ name: String, key: String, open: Bool = false) -> some View {
        HStack { Text(name).font(.system(size: 13.5, weight: open ? .semibold : .regular)).foregroundStyle(open ? Chrome.ink : Chrome.palette.secondary)
            Spacer(); shortcut(key) }
            .padding(.leading, 34).padding(.trailing, 10).frame(height: 33)
    }

    @MainActor static func shortcut(_ key: String, on: Bool = false) -> some View {
        Text(key).font(.system(size: 11.5).monospacedDigit()).foregroundStyle(on ? Chrome.palette.accent : Chrome.palette.secondary.opacity(0.5))
    }

    @MainActor static func glyph(_ pane: Pane) -> some View {
        Canvas { context, size in
            let b = CGRect(origin: .zero, size: size).insetBy(dx: 0.75, dy: 0.75)
            func r(_ c: CGRect) -> CGRect { CGRect(x: b.minX + c.minX * b.width, y: b.minY + c.minY * b.height, width: c.width * b.width, height: c.height * b.height) }
            context.fill(Path(r(cells[pane.cell])), with: .color(pane.focused ? Chrome.palette.accent : Chrome.palette.secondary.opacity(0.45)))
            for c in cells { context.stroke(Path(roundedRect: r(c), cornerRadius: 1), with: .color(Chrome.palette.secondary.opacity(0.6)), lineWidth: 1) }
        }.frame(width: 15, height: 11)
    }

    @MainActor static func kind(_ tab: Tab) -> some View {
        Image(systemName: tab.agent ? "text.bubble" : "terminal").font(.system(size: 12.5)).foregroundStyle(Chrome.palette.muted).frame(width: 18)
    }

    @MainActor static func title(_ tab: Tab, quiet: Bool, lines: Int = 1) -> some View {
        Text(tab.title).font(.system(size: 13.5, weight: tab.focused ? .semibold : .regular)).lineLimit(lines)
            .fixedSize(horizontal: false, vertical: lines > 1)
            .foregroundStyle(tab.focused ? Chrome.ink : quiet ? Chrome.palette.muted : Chrome.palette.secondary)
            .frame(maxWidth: .infinity, alignment: .leading)
    }

    @MainActor static var footer: some View {
        HStack(spacing: 7) {
            Image(systemName: "plus").font(.system(size: 11.5, weight: .medium)).frame(width: 18); Text("New tab").font(.system(size: 13.5)); Spacer()
            Image(systemName: "rectangle.split.2x1").font(.system(size: 13))
        }.foregroundStyle(Chrome.palette.muted).padding(.leading, 30).padding(.trailing, 9).frame(height: 32)
    }

    @MainActor @ViewBuilder static func list(_ look: Look) -> some View {
        let p = Chrome.palette, shape = RoundedRectangle(cornerRadius: 9)
        switch look {
        case .today:
            VStack(spacing: 2) {
                ForEach(panes, id: \.cell) { pane in
                    HStack(spacing: 7) { glyph(pane); Text(pane.place).font(.system(size: 11, weight: .semibold)).foregroundStyle(p.secondary); Spacer()
                        shortcut("⌘\(pane.cell + 1)", on: pane.focused) }.padding(.leading, 10).padding(.trailing, 7).frame(height: 28)
                    ForEach(pane.tabs, id: \.title) { tab in
                        HStack(alignment: .firstTextBaseline, spacing: 7) { tab.activity.glyph().frame(width: 14); kind(tab); title(tab, quiet: false, lines: 2) }
                            .padding(.leading, 9).padding(.trailing, 7).padding(.vertical, 8.5)
                            .background(shape.fill(tab.focused ? p.selection : tab.shown ? p.hover : .clear))
                    }
                }
                footer
            }
        case .cards:
            VStack(spacing: 4) {
                ForEach(panes, id: \.cell) { pane in
                    VStack(spacing: 0) {
                        ForEach(pane.tabs, id: \.title) { tab in
                            HStack(spacing: 7) { tab.activity.glyph().frame(width: 14); kind(tab).foregroundStyle(tab.focused ? p.accent : p.muted)
                                title(tab, quiet: !tab.shown); if tab.shown { shortcut("⌘\(pane.cell + 1)", on: tab.focused) } }
                                .padding(.leading, 9).padding(.trailing, 7).frame(height: 30)
                        }
                    }
                    .background {
                        if pane.focused {
                            shape.fill(p.isDark ? Color(white: 0.24) : .white).shadow(color: .black.opacity(p.isDark ? 0 : 0.22), radius: 2.5, y: 1)
                        } else { shape.fill((p.isDark ? Color.white : .black).opacity(0.035)) }
                    }
                }
                footer
            }.padding(.horizontal, 2)
        case .folded:
            VStack(spacing: 1) {
                ForEach(panes, id: \.cell) { pane in
                    let shown = pane.tabs.first(where: \.shown)!
                    HStack(spacing: 7) { shown.activity.glyph().frame(width: 14); glyph(pane).frame(width: 18); title(shown, quiet: false)
                        if pane.tabs.count > 1 { Text("+\(pane.tabs.count - 1)").font(.system(size: 11)).foregroundStyle(p.muted) }
                        shortcut("⌘\(pane.cell + 1)", on: pane.focused) }
                        .padding(.leading, 9).padding(.trailing, 7).frame(height: 31)
                        .background(shape.fill(pane.focused ? p.ink.opacity(0.1) : .clear))
                }
                footer
            }
        case .inline:
            VStack(spacing: 1) {
                ForEach(panes, id: \.cell) { pane in
                    ForEach(pane.tabs.sorted { $0.shown && !$1.shown }, id: \.title) { tab in
                        HStack(spacing: 7) { tab.activity.glyph().frame(width: 14)
                            if tab.shown { glyph(pane).frame(width: 18) } else { Color.clear.frame(width: 18, height: 1); kind(tab) }
                            title(tab, quiet: !tab.shown); if tab.shown { shortcut("⌘\(pane.cell + 1)", on: tab.focused) } }
                            .padding(.leading, 9).padding(.trailing, 7).frame(height: tab.shown ? 31 : 26)
                            .background(shape.fill(tab.focused ? p.ink.opacity(0.1) : .clear))
                    }
                }
                footer
            }
        }
    }
}
