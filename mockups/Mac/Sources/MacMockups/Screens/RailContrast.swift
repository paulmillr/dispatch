import SwiftUI

/// Exploration: the rail's tray of tabs (RailTabs) is hard to read in light themes. The shipped fills are within 1.13:1
/// of each other, three chats show the same bubble, and a split's two panes run together. Today beside three ideas, on
/// one case: a split, two chats on the left, a terminal and the focused chat on the right.
enum RailContrast {
    static let screens: [Screen] = [
        Screen("R4-rail-contrast", group: "rail-contrast", "The rail's tabs, easier to tell apart: today and three ideas", staged: false) { board },
        Screen("R5-rail-cards", group: "rail-contrast", "A card per pane: three variations, in a split and in a plain local space", staged: false) { RailCards.board },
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
