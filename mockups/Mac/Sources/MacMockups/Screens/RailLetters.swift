import SwiftUI

/// The compact sidebar with a letter per space beside its host's icon: today's (`Rail`) and three ways to mix the two.
enum RailLetters {
    static let screens: [Screen] = [
        Screen("R1-rail-letters", group: "rail", "Compact sidebar, proposals: today, then a letter with the host's icon in three ways") {
            HStack(alignment: .top, spacing: 26) { ForEach(Idea.allCases, id: \.self) { column($0) } }
        },
    ]

    enum Idea: String, CaseIterable {
        case today = "Today", corner = "1  Icon in the corner", capsule = "2  Icon and letter in one", group = "3  Icon once per host"
        var note: String {
            switch self {
            case .today: "The host's icon alone: spaces on one host look the same."
            case .corner: "The letter leads. The host is a small icon on the circle's corner."
            case .capsule: "Side by side in a capsule. Activity takes the icon's place."
            case .group: "The host's icon heads its spaces, which are letters alone."
            }
        }
    }

    static let spaces: [(item: SpaceItem, letter: String)] = [
        (SpaceItem(name: "app", activity: .finished, selected: true), "AP"),
        (SpaceItem(name: "api-refactor"), "AR"),
        (SpaceItem(name: "docs"), "D"),
        (SpaceItem(name: "billing", host: Hosts.buildBox, activity: .waiting), "BI"),
        (SpaceItem(name: "bench", host: Hosts.buildBox), "BE"),
        (SpaceItem(name: "e2e", host: Hosts.buildBox, activity: .working), "E"),
        (SpaceItem(name: "release", host: Hosts.studio), "R"),
    ]

    @MainActor private static func column(_ idea: Idea) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            MacWindow(width: 232, height: 470) {
                HStack(spacing: 0) {
                    if idea == .today { Rail(model: SidebarModel(spaces: spaces.map(\.item)), letters: false) } else { LetterRail(idea: idea) }
                    Chrome.palette.sidebarDivider.frame(width: 1).padding(.top, Mock.typography.expanded(38))
                    Color.clear
                }
                .background(Chrome.palette.terminal)
            }
            VStack(alignment: .leading, spacing: 3) {
                Text(idea.rawValue).font(.system(size: 13, weight: .semibold)).foregroundStyle(Chrome.ink)
                Text(idea.note).font(.system(size: 12)).foregroundStyle(Chrome.palette.secondary).fixedSize(horizontal: false, vertical: true)
            }
            .frame(width: 232, alignment: .leading)
        }
    }
}

private struct LetterRail: View {
    let idea: RailLetters.Idea
    private var t: AppTypography { Mock.typography }
    private var p: SidebarPalette { Chrome.palette }
    @Environment(\.sidebarFollowsTerminal) private var follows
    private var fill: Color { follows ? TerminalScheme.current.background : Mock.glass ? GlassTone.sidebar : Chrome.sidebar }
    private var disc: CGFloat { Rail.disc }

    var body: some View {
        VStack(spacing: 0) {
            Color.clear.frame(height: t.expanded(38))
            VStack(spacing: idea == .group ? 7 : 0) {
                if idea == .group {
                    ForEach([Hosts.local, Hosts.buildBox, Hosts.studio], id: \.self) { group($0) }
                } else {
                    ForEach(RailLetters.spaces, id: \.item.id) { space in
                        Group { if idea == .corner { corner(space.item, space.letter) } else { capsule(space.item, space.letter) } }
                            .frame(height: disc + 10)
                    }
                }
                button("plus", 13).frame(height: disc + 10)
            }
            .padding(.vertical, 4)
            Spacer(minLength: 0)
            button("gauge.with.dots.needle.33percent", 16).padding(.bottom, 10)
        }
        .frame(width: Rail.width)
        .background(alignment: .bottom) { fill.padding(.top, t.expanded(38)) }
    }

    private func letter(_ text: String, _ space: SpaceItem, size: CGFloat) -> some View {
        Text(text).font(.system(size: text.count > 1 ? size - 2 : size, weight: space.selected ? .bold : .semibold, design: .rounded))
            .foregroundStyle(space.host.tint?.foreground ?? (space.selected ? p.ink : p.secondary))
    }

    /// A disc's ground, as the app's: the shown space's stronger.
    private func ground<S: InsettableShape>(_ space: SpaceItem, _ shape: S) -> some View {
        ZStack {
            if space.selected { shape.fill(p.ink.opacity(0.16)) }
            else if Mock.glass { shape.fill(GlassTone.track); shape.strokeBorder(GlassTone.trackEdge, lineWidth: 1) }
            else { shape.fill(p.hover) }
            shape.fill(space.host.tint?.glassWash ?? .clear)
        }
    }

    @ViewBuilder private func badge(_ activity: Activity, over: Color = .clear) -> some View {
        if activity != .none {
            // Smaller than today's and further out, clear of the second letter.
            activity.glyph(size: 11).frame(width: 12, height: 12).background { Circle().fill(fill); Circle().fill(over) }
        }
    }

    // MARK: 1

    private func corner(_ space: SpaceItem, _ text: String) -> some View {
        let side = space.selected ? disc + 4 : disc
        return letter(text, space, size: 15).frame(width: side, height: side).background { ground(space, Circle()) }
            .overlay {
                MockHostGlyph(system: space.host.system, size: 11).foregroundStyle(space.host.foreground)
                    .frame(width: 15, height: 15).background(Circle().fill(fill))
                    .offset(x: -4, y: -4).frame(width: disc, height: disc, alignment: .topLeading)
            }
            .overlay { badge(space.activity).offset(x: 6, y: 5).frame(width: disc, height: disc, alignment: .bottomTrailing) }
    }

    // MARK: 2

    private func capsule(_ space: SpaceItem, _ text: String) -> some View {
        HStack(spacing: 3) {
            // What the space is doing takes the icon's place: the colour still says the host.
            if space.activity == .none {
                MockHostGlyph(system: space.host.system, size: 12).foregroundStyle(space.host.foreground.opacity(space.selected ? 1 : 0.75))
            } else { space.activity.glyph(size: 12).frame(width: 12) }
            letter(text, space, size: 14).fixedSize()
        }
        .frame(width: 41, height: space.selected ? disc + 2 : disc - 2)
        .background { ground(space, Capsule()) }
    }

    // MARK: 3

    private func group(_ host: MockHost) -> some View {
        let tone = host.tint?.foreground.opacity(0.1) ?? p.ink.opacity(0.05)
        return VStack(spacing: 0) {
            MockHostGlyph(system: host.system, size: 13).foregroundStyle(host.foreground).frame(height: 20)
            ForEach(RailLetters.spaces.filter { $0.item.host == host }, id: \.item.id) { space in
                let side = space.item.selected ? disc : disc - 2
                letter(space.letter, space.item, size: 15).frame(width: side, height: side)
                    .background { if space.item.selected { Circle().fill(p.ink.opacity(0.18)) } }
                    .overlay { badge(space.item.activity, over: tone).offset(x: 6, y: 4).frame(width: disc - 2, height: disc - 2, alignment: .bottomTrailing) }
                    .frame(height: disc + 3)
            }
        }
        .padding(.top, 3).padding(.bottom, 2)
        .frame(width: Rail.width - 8)
        .background { RoundedRectangle(cornerRadius: 14, style: .continuous).fill(tone) }
    }

    private func button(_ symbol: String, _ size: CGFloat) -> some View {
        Image(systemName: symbol).font(.system(size: size, weight: symbol == "plus" ? .medium : .regular)).foregroundStyle(p.secondary)
            .frame(width: disc, height: disc)
            .background {
                if Mock.glass { Circle().fill(GlassTone.track).overlay(Circle().strokeBorder(GlassTone.trackEdge, lineWidth: 1)) } else { Circle().fill(p.hover) }
            }
    }
}
