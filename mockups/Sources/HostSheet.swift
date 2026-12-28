import SwiftUI

// The host's sheet (`HostStatsSheet`, `HostStatsBody`): a strip of three stats over their 15-minute chart, the top
// processes, the connection, and one action. Edit is the bar's pencil.

struct Card<Content: View>: View {
    var title: String? = nil
    var trailing: String? = nil
    @ViewBuilder var content: Content
    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if let title {
                HStack {
                    Text(title).font(.headline)
                    Spacer()
                    if let trailing { Text(trailing).font(.subheadline).foregroundStyle(.secondary) }
                }
            }
            content
        }
        .padding(16)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.groupedRow, in: RoundedRectangle(cornerRadius: 20))
    }
}

struct ProcessRow: View {
    let name: String
    let value: String
    let fraction: Double
    var color: Color = hostTint
    var body: some View {
        HStack(spacing: 12) {
            Text(name).font(.body).lineLimit(1).truncationMode(.middle)
            Spacer()
            Capsule().fill(color.opacity(0.25)).frame(width: 70, height: 6)
                .overlay(alignment: .leading) { Capsule().fill(color).frame(width: 70 * fraction) }
            Text(value).font(.body).monospacedDigit().foregroundStyle(.secondary).frame(width: 56, alignment: .trailing)
        }
    }
}

struct HostSheet: View {
    enum Mode { case cpu, mem, scrub }
    enum State { case live, stale, plain, lowPower }
    var mode: Mode = .cpu
    var state: State = .live
    private var live: Bool { state == .live || state == .lowPower }
    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 14) {
                    if state == .lowPower {
                        HStack(spacing: 8) {
                            Image(systemName: "battery.25percent")
                            Text("Low Power Mode · sampling every 30 s")
                            Spacer()
                        }
                        .font(.subheadline).foregroundStyle(Color.caution)
                        .padding(.horizontal, 16).padding(.vertical, 10)
                        .background(Color.caution.opacity(0.12), in: RoundedRectangle(cornerRadius: 14))
                    }
                    if state == .stale {
                        HStack(spacing: 8) {
                            Image(systemName: "wifi.slash")
                            Text("Offline · last sample 2:02 PM")
                            Spacer()
                        }
                        .font(.subheadline).foregroundStyle(.secondary)
                        .padding(.horizontal, 16).padding(.vertical, 10)
                        .background(Color.groupedRow, in: RoundedRectangle(cornerRadius: 14))
                    }
                    if state == .plain {
                        Card {
                            HStack(alignment: .top, spacing: 14) {
                                Image(systemName: "shippingbox").font(.system(size: 28)).foregroundStyle(.secondary)
                                VStack(alignment: .leading, spacing: 4) {
                                    Text("Stats need the helper").font(.headline)
                                    Text("This login is plain SSH. Install the helper on mba2 to see CPU, memory, disk and processes.")
                                        .font(.subheadline).foregroundStyle(.secondary)
                                    Text("Install helper…").font(.subheadline.weight(.semibold)).foregroundStyle(Color.dispatchPink).padding(.top, 4)
                                }
                            }
                        }
                    } else {
                    StatStripCard(selected: mode == .mem ? 1 : 0, scrub: mode == .scrub)
                        .opacity(state == .stale ? 0.5 : 1)
                    // Processes.
                    Card(title: "Top processes", trailing: mode == .mem ? "by memory" : "by CPU") {
                        VStack(spacing: 12) {
                            if mode == .mem {
                                ProcessRow(name: "fixture-helper", value: "2.3 GB", fraction: 1)
                                ProcessRow(name: "postgres", value: "1.9 GB", fraction: 0.83)
                                ProcessRow(name: "rust-analyzer", value: "1.4 GB", fraction: 0.61)
                            } else {
                                ProcessRow(name: "node", value: "50%", fraction: 1)
                                ProcessRow(name: "cargo", value: "41%", fraction: 0.82)
                                ProcessRow(name: "rust-analyzer", value: "32%", fraction: 0.64)
                            }
                        }
                    }

                    }
                    ConnectionList(plain: state == .plain)

                    Color.clear.frame(height: 56)
                }
                .padding(.horizontal, 16).padding(.top, 4)
            }
            .scrollEdgeEffectStyle(.soft, for: .bottom)
            .safeAreaBar(edge: .bottom) {
                HostAction(connect: state == .stale)
                .padding(.horizontal, 16).padding(.bottom, 4)
            }
            .background(Color.canvas)
            .toolbar {
                ToolbarItem(placement: .principal) {
                    HostIdentity(line: state == .stale ? "macOS 26.1 · offline" : state == .plain ? "macOS 26.1 · Plain SSH" : "macOS 26.1 · 18 ms", live: live)
                }
                ToolbarItem(placement: .topBarLeading) { Button {} label: { Image(systemName: "xmark") } }
                ToolbarItem(placement: .topBarTrailing) { Button {} label: { Image(systemName: "pencil") } }
            }
            .navigationBarTitleDisplayMode(.inline)
        }
    }
}

/// Address, Key, Multiplexer (`HostConnectionList`).
struct ConnectionList: View {
    var plain = false
    var body: some View {
        VStack(spacing: 0) {
            row("Address", "alex@mba2.tail3f.ts.net")
            Hairline()
            row("Key", "ED25519")
            Hairline()
            row("Multiplexer", plain ? "—" : "tmux 3.8a")
        }
        .background(Color.groupedRow, in: RoundedRectangle(cornerRadius: 20))
    }

    private func row(_ label: String, _ value: String) -> some View {
        HStack(spacing: 8) {
            Text(label).font(.body)
            Spacer()
            Text(value).font(.body).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
        }
        .padding(.horizontal, 16).padding(.vertical, 12)
    }
}

/// The sheet's one action: Disconnect, or Connect while offline.
struct HostAction: View {
    var connect = false
    var body: some View {
        if connect {
            Label("Connect", systemImage: "bolt.fill").font(.body.weight(.semibold)).foregroundStyle(Color.onAccent)
                .frame(maxWidth: .infinity).frame(height: 50).glassEffect(.regular.tint(.dispatchPink).interactive(), in: Capsule())
        } else {
            Text("Disconnect").font(.body.weight(.semibold))
                .frame(maxWidth: .infinity).frame(height: 50).glassEffect(.regular.interactive(), in: Capsule())
        }
    }
}

/// The host in the sheet's bar: its glyph on a disc of its colour, the name, the state.
struct HostIdentity: View {
    let line: String
    let live: Bool
    var body: some View {
        HStack(spacing: 10) {
            HostGlyphMock(size: 17).frame(width: 34, height: 34).background(hostTint.opacity(0.15), in: Circle())
            VStack(alignment: .leading, spacing: 0) {
                Text("mba2").font(.headline)
                HStack(spacing: 5) {
                    Circle().fill(live ? Color.stateConnected : Color.secondary.opacity(0.5)).frame(width: 6, height: 6)
                    Text(line).font(.caption).foregroundStyle(.secondary)
                }
            }
        }
    }
}

/// The sheet at its small detent: the strip, or offline the connection, and the action. Dragged up, the rest follows.
struct HostStatsCompact: View {
    var state: HostSheet.State = .live
    var body: some View {
        NavigationStack {
            VStack(spacing: 14) {
                if state == .stale { ConnectionList() } else { StatStripCard() }
                HostAction(connect: state == .stale)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 16).padding(.top, 4)
            .background(Color.canvas)
            .toolbar {
                ToolbarItem(placement: .principal) {
                    HostIdentity(line: state == .stale ? "Offline since 2:02 PM" : "macOS 26.1 · 18 ms", live: state != .stale)
                }
                ToolbarItem(placement: .topBarLeading) { Button {} label: { Image(systemName: "xmark") } }
                ToolbarItem(placement: .topBarTrailing) { Button {} label: { Image(systemName: "pencil") } }
            }
            .navigationBarTitleDisplayMode(.inline)
        }
    }
}

struct HostStatsCompactHost: View {
    var state: HostSheet.State = .live
    /// A mid-drag frame: the sheet between the detents.
    var dragging = false
    var body: some View {
        SpacesRootScreen.folded()
            .sheet(isPresented: .constant(true)) {
                if dragging {
                    HostSheet(mode: .cpu, state: state)
                        .presentationDetents([.fraction(0.62)])
                        .presentationDragIndicator(.visible)
                } else {
                    HostStatsCompact(state: state)
                        .presentationDetents([.height(372)])
                        .presentationDragIndicator(.visible)
                        .presentationBackgroundInteraction(.enabled(upThrough: .height(372)))
                }
            }
    }
}

struct HostSheetHost: View {
    var mode: HostSheet.Mode = .cpu
    var state: HostSheet.State = .live
    var body: some View {
        SpacesRootScreen.folded()
            .sheet(isPresented: .constant(true)) {
                HostSheet(mode: mode, state: state)
                    .presentationDetents([.large])
                    .presentationDragIndicator(.visible)
            }
    }
}
