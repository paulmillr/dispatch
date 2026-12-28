import SwiftUI

// The iPad's sidebar folded to a rail (`PadRail`): a disc per space with its name under it, a gap between hosts, New space,
// and at the foot Agents and the hosts' stats. The toggle unfolds it.

struct PadRailSpace: Identifiable {
    let name: String
    var unread = 0
    var working = false
    var id: String { name }
}

struct PadRailHost: Identifiable {
    let name: String
    let spaces: [PadRailSpace]
    var id: String { name }

    static let all: [PadRailHost] = [
        .init(name: "mba2", spaces: [.init(name: "app", unread: 1), .init(name: "e2e")]),
        .init(name: "studio", spaces: [.init(name: "docs", unread: 1), .init(name: "billing", working: true)]),
        .init(name: "ai", spaces: [.init(name: "train")]),
    ]
}

struct PadRail: View {
    var selected = "app"
    static let disc: CGFloat = 44, width: CGFloat = 84

    var body: some View {
        VStack(spacing: 0) {
            // On the strip's row beside it.
            button("sidebar.leading", size: 18, tint: .dispatchPink).padding(.top, 3).padding(.bottom, 14)
            VStack(spacing: 18) {
                ForEach(PadRailHost.all) { host in
                    VStack(spacing: 10) { ForEach(host.spaces) { cell($0, host.name) } }
                }
                button("plus", size: 17)
            }
            Spacer(minLength: 0)
            VStack(spacing: 10) {
                button("bubble.left.and.bubble.right", size: 16).overlay(alignment: .topTrailing) { count(2).offset(x: 4, y: -3) }
                button("gauge.with.dots.needle.33percent", size: 18)
            }
            .padding(.bottom, 4)
        }
        .frame(width: Self.width)
        .frame(maxHeight: .infinity, alignment: .top)
        .background(Color.canvas)
    }

    private func button(_ symbol: String, size: CGFloat, tint: Color = .primary) -> some View {
        Image(systemName: symbol).font(.system(size: size, weight: .medium)).foregroundStyle(tint)
            .frame(width: Self.disc, height: Self.disc).glassEffect(.regular.interactive(), in: Circle())
    }

    private func count(_ value: Int) -> some View {
        Text("\(value)").font(.caption2.weight(.bold)).foregroundStyle(.white)
            .padding(.horizontal, 5).frame(minWidth: 16, minHeight: 16).background(Color.stateUnread, in: Capsule())
            .overlay(Capsule().stroke(Color.canvas, lineWidth: 1.5))
    }

    private func cell(_ space: PadRailSpace, _ host: String) -> some View {
        let on = space.name == selected, tint = HostGlyphMock.tint(host)
        return VStack(spacing: 3) {
            HostGlyphMock(host: host, size: 23)
                .frame(width: Self.disc, height: Self.disc)
                .background { if on { Circle().fill(Color.lens) } else { Circle().fill(tint.opacity(0.1)) } }
                // The shown space: the lens the strip's selected pill has, in a ring of its host's colour.
                .overlay { Circle().strokeBorder(on ? AnyShapeStyle(tint) : AnyShapeStyle(Color.chipBorder), lineWidth: on ? 2 : 0.5) }
                .overlay(alignment: .topTrailing) {
                    if space.unread > 0 { count(space.unread).offset(x: 4, y: -2) } else if space.working {
                        Circle().fill(Color.stateWorking).frame(width: 11, height: 11).padding(2.5).background(Color.canvas, in: Circle()).offset(x: 3, y: -2)
                    }
                }
            Text(space.name).font(.caption2.weight(on ? .semibold : .regular)).foregroundStyle(on ? Color.primary : .secondary)
                .lineLimit(1).frame(width: Self.width - 8)
        }
    }
}

/// I10c: the rail beside the chat; its trailing hairline starts under the status bar, or it would run through the clock.
struct PadRailScreen: View {
    var body: some View {
        HStack(spacing: 0) {
            PadRail()
            Rectangle().fill(Color(uiColor: .separator)).frame(width: 0.5).ignoresSafeArea(edges: .bottom)
            PadStripChat().frame(maxWidth: .infinity)
        }
        .background(Color.canvas)
    }
}
