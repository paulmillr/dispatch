import SwiftUI

// iPad, the sidebar folded to a rail of icons, after the Mac's (docs/mac_ui.md, Sidebar rail; mockups/Mac R1): a disc
// per space, its activity a badge on the disc's corner, "+" under them. The names (I10c) shipped as the app's `PadRail`. What touch changes:
// - 44-point discs (the Mac's are 32) in a 68-point rail, a gap between hosts.
// - No pointer, so no card names the disc under it. Three answers to "which Apple logo is billing?": the host's icon
//   alone, as the Mac's (I10a); the space's letter in its host's colour, the host's icon once over its group (I10b);
//   the icon with the name under it, in a wider rail (I10c). Touch and hold opens the space's card (I10d).
// - The strip beside the rail leads with the shown space's capsule, as with the sidebar hidden (I8); not beside the
//   names, which say it, so the tabs get its room. Panes have no capsule: only the names tell the spaces there (I10e).
// - The hairline starts under the status bar, whose clock is wider than the rail.
// - The toggle unfolds the rail to the sidebar. The foot holds what the sidebar's title and host glyphs open: Agents
//   with the needs-you count, and the hosts' stats.

enum PadRailStyle {
    case discs, letters, names

    var width: CGFloat { self == .names ? 84 : 68 }
    var pitch: CGFloat { self == .names ? 68 : 54 }
}

struct PadRailSpace: Identifiable {
    let name: String
    var badge: Color? = nil
    var id: String { name }
}

struct PadRailHost: Identifiable {
    let name: String
    let glyph: String
    let tint: Color
    let spaces: [PadRailSpace]
    var id: String { name }

    /// The tree's hosts, with `ai` connected: three hosts show what tells their discs apart.
    static let all: [PadRailHost] = [
        .init(name: "mba2", glyph: "apple.logo", tint: hostTint,
              spaces: [.init(name: "app", badge: .stateWorking), .init(name: "e2e")]),
        .init(name: "studio", glyph: "apple.logo", tint: .primary,
              spaces: [.init(name: "docs", badge: .stateUnread), .init(name: "billing")]),
        .init(name: "ai", glyph: "point.3.connected.trianglepath.dotted", tint: .codeType,
              spaces: [.init(name: "eval", badge: .stateWorking), .init(name: "datasets")]),
    ]
}

extension EnvironmentValues {
    /// The detail column stands beside the rail: its strip leads with the space's capsule, without the sidebar pill.
    @Entry var padBesideRail = false
}

struct PadRail: View {
    var style = PadRailStyle.discs
    var selected = "app"
    /// The disc touched and held (I10d).
    var held: String? = nil

    static let disc: CGFloat = 44

    var body: some View {
        VStack(spacing: 0) {
            // Centred on the strip's row.
            Image(systemName: "sidebar.leading").font(.system(size: 18, weight: .medium)).foregroundStyle(Color.dispatchPink)
                .frame(width: Self.disc, height: Self.disc).glassEffect(.regular.interactive(), in: Circle())
                .padding(.top, 3).padding(.bottom, 14)
            VStack(spacing: 14) {
                ForEach(PadRailHost.all) { host in
                    VStack(spacing: 0) {
                        if style == .letters {
                            Image(systemName: host.glyph).font(.footnote).foregroundStyle(host.tint).frame(height: 22)
                        }
                        ForEach(host.spaces) { space in cell(space, host).frame(height: style.pitch) }
                    }
                }
                Image(systemName: "plus").font(.body.weight(.semibold))
                    .frame(width: Self.disc, height: Self.disc).glassEffect(.regular.interactive(), in: Circle())
            }
            Spacer(minLength: 0)
            VStack(spacing: 10) {
                Image(systemName: "bubble.left.and.bubble.right").font(.system(size: 16, weight: .medium))
                    .frame(width: Self.disc, height: Self.disc).glassEffect(.regular.interactive(), in: Circle())
                    .overlay(alignment: .topTrailing) {
                        Text("2").font(.caption2.weight(.bold)).foregroundStyle(.white)
                            .padding(.horizontal, 5).frame(height: 16).background(Color.stateUnread, in: Capsule())
                            .overlay(Capsule().stroke(Color.canvas, lineWidth: 1.5))
                            .offset(x: 4, y: -3)
                    }
                Image(systemName: "gauge.with.dots.needle.33percent").font(.system(size: 18, weight: .medium))
                    .frame(width: Self.disc, height: Self.disc).glassEffect(.regular.interactive(), in: Circle())
            }
            .padding(.bottom, 4)
        }
        .frame(width: style.width)
        .frame(maxHeight: .infinity, alignment: .top)
        .background(Color.canvas)
    }

    private func cell(_ space: PadRailSpace, _ host: PadRailHost) -> some View {
        let on = space.name == selected
        return VStack(spacing: 3) {
            face(space, host, on: on)
            if style == .names {
                Text(space.name).font(.caption2.weight(on ? .semibold : .regular))
                    .foregroundStyle(on ? Color.primary : .secondary)
                    .lineLimit(1).frame(width: style.width - 8)
            }
        }
    }

    private func face(_ space: PadRailSpace, _ host: PadRailHost, on: Bool) -> some View {
        Group {
            if style == .letters {
                Text(space.name.prefix(1).uppercased()).font(.system(size: 19, weight: .semibold, design: .rounded))
            } else {
                Image(systemName: host.glyph).font(.system(size: 19))
            }
        }
        .foregroundStyle(host.tint)
        .frame(width: Self.disc, height: Self.disc)
        .background { if on { Circle().fill(Color.lens) } else { Circle().fill(host.tint.opacity(0.1)) } }
        // The shown space: the lens the strip's selected pill has, in a ring of its host's colour.
        .overlay { Circle().strokeBorder(on ? AnyShapeStyle(host.tint) : AnyShapeStyle(Color.chipBorder), lineWidth: on ? 2 : 0.5) }
        .overlay(alignment: .bottomTrailing) {
            if let badge = space.badge {
                Circle().fill(badge).frame(width: 11, height: 11)
                    .padding(2.5).background(Color.canvas, in: Circle())
                    .offset(x: 3, y: 2)
            }
        }
        .scaleEffect(held == space.name ? 1.12 : 1)
    }
}

/// The rail's card, on touch and hold: the space's name over its host and folder (what the Mac's hover card says), its
/// tabs to open one directly, then the space's menu.
private struct PadRailCard: View {
    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: 1) {
                Text("docs").font(.headline)
                HStack(spacing: 0) {
                    Text("studio")
                    Text(" · ~/src/docs").foregroundStyle(.secondary)
                }
                .font(.subheadline)
            }
            .padding(.horizontal, 18).padding(.bottom, 8)
            Hairline(inset: 18).padding(.trailing, 18)
            tab("Docs site migration", "claude", dot: .stateUnread)
            tab("starlight dev", "terminal")
            Hairline(inset: 18).padding(.trailing, 18).padding(.vertical, 4)
            item("New tab", "plus")
            item("Rename", "pencil")
            item("Detach", "eject")
            item("Terminate", "xmark", tint: .destructive)
        }
        .padding(.vertical, 14)
        .frame(width: 290)
        .glassEffect(.regular, in: RoundedRectangle(cornerRadius: 28))
    }

    private func tab(_ title: String, _ kind: String, dot: Color? = nil) -> some View {
        HStack(spacing: 10) {
            AgentGlyph(kind: kind)
            Text(title).font(.body).lineLimit(1)
            Spacer(minLength: 8)
            if let dot { Circle().fill(dot).frame(width: 9, height: 9) }
        }
        .padding(.horizontal, 18).frame(height: 44)
    }

    private func item(_ title: String, _ symbol: String, tint: Color = .primary) -> some View {
        HStack(spacing: 10) {
            Image(systemName: symbol).font(.body).frame(width: 26)
            Text(title).font(.body)
            Spacer()
        }
        .foregroundStyle(tint)
        .padding(.horizontal, 18).frame(height: 42)
    }
}

/// The rail's trailing edge: from under the status bar, or it would run through the clock.
struct PadRailHairline: View {
    var body: some View {
        Rectangle().fill(Color(uiColor: .separator)).frame(width: 0.5).ignoresSafeArea(edges: .bottom)
    }
}

/// The split with the rail: rail + hairline + the chat.
struct PadRailScreen: View {
    var style = PadRailStyle.discs
    var card = false

    var body: some View {
        HStack(spacing: 0) {
            PadRail(style: style, held: card ? "docs" : nil)
            PadRailHairline()
            PadStripChat().frame(maxWidth: .infinity)
                .environment(\.padBesideRail, style != .names)
        }
        .background(Color.canvas)
        .overlay(alignment: .topLeading) {
            // Its top is level with the held disc's: the toggle's row, then mba2's two discs and the gap.
            if card { PadRailCard().offset(x: style.width + 10, y: 61 + 2 * style.pitch + 14) }
        }
    }
}
