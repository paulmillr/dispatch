import DispatchCore
import SwiftUI

#if canImport(AppKit)
extension HostRecord {
    var tint: HostTint? {
        id == .local ? nil : HostTint(hostID: id.rawValue.hasPrefix("ssh:") ? String(id.rawValue.dropFirst(4)) : id.rawValue)
    }
}
#endif

/// A host's operating system as a glyph in a square `size` frame. Every kind draws the same visible size, its longer
/// side filling `fill` of the frame: each is drawn at the scale that brings its own artwork there.
struct HostGlyph: View {
    let host: HostRecord
    var size: CGFloat = 15
    /// The share of the frame each glyph's longer side fills: about the text's size at AppTypography.hostIconSize.
    static let fill: CGFloat = 0.82

    /// How much of its drawing box each kind's artwork fills along its longer side, measured from the rendered
    /// glyphs (HostRegistryTests.testHostGlyphsDrawOneSizeAtEveryFontSize): the asset artwork leaves margins in its
    /// 14-point viewBox, the Apple logo is narrower than tall, and the server rack fills its box edge to edge.
    private enum Extent {
        static let ubuntu: CGFloat = 0.95
        static let debian: CGFloat = 0.745
        static let freeBSD: CGFloat = 0.83
        static let apple: CGFloat = 0.965
        static let server: CGFloat = 1
    }

    var body: some View {
        Group {
            if host.system?.distribution == "ubuntu" {
                Canvas { context, size in Self.ubuntu(context, size: size) }.frame(width: box(Extent.ubuntu), height: box(Extent.ubuntu))
            } else if host.system?.distribution == "debian" {
                Image("HostDebian").resizable().scaledToFit().frame(width: box(Extent.debian), height: box(Extent.debian))
            } else if host.system?.os == "FreeBSD" {
                Image("HostFreeBSD").resizable().scaledToFit().frame(width: box(Extent.freeBSD), height: box(Extent.freeBSD))
            } else if host.system?.os == "Darwin" {
                Image(systemName: "apple.logo").resizable().scaledToFit().frame(width: box(Extent.apple), height: box(Extent.apple))
            } else {
                Image(systemName: "server.rack").resizable().scaledToFit().frame(width: box(Extent.server), height: box(Extent.server))
            }
        }.frame(width: size, height: size).accessibilityLabel(host.system?.label ?? "Remote host, OS unavailable")
    }

    /// The drawing box that brings artwork filling `extent` of it to `fill` of the frame.
    private func box(_ extent: CGFloat) -> CGFloat { size * Self.fill / extent }

    private static func ubuntu(_ context: GraphicsContext, size: CGSize) {
        let center = CGPoint(x: size.width / 2, y: size.height / 2)
        let radius = min(size.width, size.height) * 0.28
        let scale = min(size.width, size.height) / 15
        for index in 0..<3 {
            let angle = Double(index) * 120 + 180
            var arc = Path()
            arc.addArc(center: center, radius: radius, startAngle: .degrees(angle + 24), endAngle: .degrees(angle + 96), clockwise: false)
            context.stroke(arc, with: .foreground, lineWidth: 1.7 * scale)
            let x = center.x + CGFloat(cos(angle * .pi / 180)) * radius * 1.5
            let y = center.y + CGFloat(sin(angle * .pi / 180)) * radius * 1.5
            let dot = Path(ellipseIn: CGRect(x: x - 1.6 * scale, y: y - 1.6 * scale, width: 3.2 * scale, height: 3.2 * scale))
            context.fill(dot, with: .foreground)
        }
    }
}

// The Mac app's host popovers and its AppKit secondary click.
#if canImport(AppKit)
struct HostInformationView: View {
    @Environment(\.appTypography) private var typography
    let host: HostRecord
    let state: HostConnectionState
    var disconnect: (() -> Void)? = nil
    var reconnect: (() -> Void)? = nil
    var forget: (() -> Void)? = nil
    var preferred: SSHConnectionID? = nil
    var machine: TerminalMachine? = nil
    var attachedBackends: Set<SpaceBackend> = []
    @State private var footerHovered: String?
    @State private var selectedStatistics: SSHStatisticsStore.Key?
    /// A closed popover keeps this view alive in a hidden window: its probes run only while it is on screen.
    @State private var onScreen = false

    private struct BackendRequest: Equatable {
        let host: HostID
        let machine: TerminalMachine?
    }
    private var backendRequest: BackendRequest {
        .init(host: host.id, machine: state == .connected && onScreen ? machine : nil)
    }
    private struct LatencyRequest: Hashable {
        let source: HostStatisticsStore.Source
        let onScreen: Bool
    }
    private var backends: Set<SpaceBackend>? {
        var detected = HostBackendCache.shared.cached(for: host.id)
        // An attached backend is direct evidence even if a separate SSH probe
        // cannot authenticate or has not finished yet.
        if !attachedBackends.isEmpty { detected = (detected ?? [.native]).union(attachedBackends) }
        return detected
    }

    private var statisticsSource: HostStatisticsStore.Source {
        HostStatisticsStore().source(host: host.id, preferred: preferred, selected: selectedStatistics)
    }
    private var latency: SSHLatency? {
        guard case .ssh(let key) = statisticsSource else { return nil }
        return SSHStatisticsStore.shared.series[key]?.latency
    }

    private func hasStats(at now: Date) -> Bool {
        guard case .ssh(let key) = statisticsSource,
              let entry = SSHStatisticsStore.shared.series[key] else { return false }
        guard state == .disconnected else { return true }
        guard let date = entry.latest?.date else { return false }
        return now.timeIntervalSince(date) <= 5 * 60
    }

    var body: some View {
        TimelineView(.periodic(from: .now, by: 1)) { timeline in
            content(at: timeline.date)
        }
        .background(WindowShownReader { onScreen = $0 })
        .task(id: LatencyRequest(source: statisticsSource, onScreen: onScreen)) {
            // The header shows the latency: measured every 2 s only while this view (a host popover) is on screen.
            // Nothing else subscribes (sidebar glyphs and rows show the connection state only), so otherwise a host's
            // latency runs at its 60 s background cadence.
            guard onScreen, case .ssh(let key) = statisticsSource,
                  let token = SSHStatisticsStore.shared.subscribeLatency(key, preferred: preferred) else { return }
            defer { SSHStatisticsStore.shared.unsubscribeLatency(token, from: key) }
            do { while !Task.isCancelled { try await Task.sleep(for: .seconds(3600)) } } catch {}
        }
        .task(id: backendRequest) {
            let request = backendRequest
            guard let machine = request.machine else { return }
            let cache = HostBackendCache.shared
            do {
                while !Task.isCancelled {
                    _ = await cache.installed(for: request.host, on: machine)
                    try Task.checkCancellation()
                    try await Task.sleep(for: cache.refreshDelay(for: request.host))
                }
            } catch {}
        }
    }

    private func content(at now: Date) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            // Keep connection actions reachable even with many saved accounts.
            FittingPopoverContent(maxHeight: typography.popoverHeight(1000) - 32 - footerHeight) {
                details(at: now)
            }
            let actions = footerActions
            // On glass the actions share one row, like a popover's buttons; otherwise each is a full-width row.
            if StatsStyle.glass, !actions.isEmpty {
                HStack(spacing: 8) { ForEach(actions) { footerButton($0) } }
            } else {
                ForEach(actions) { footerButton($0) }
            }
        }.font(typography.font(.label)).foregroundStyle(Chrome.ink)
            .padding(.horizontal, 18).padding(.vertical, 16).frame(width: typography.expanded(356))
            .statsPopoverBackground().preferredColorScheme(Chrome.colorScheme)
            .accessibilityIdentifier("host-information-popover")
    }

    private struct FooterAction: Identifiable {
        let id: String
        let title: String
        let help: String
        var destructive = false
        let action: () -> Void
    }

    private var footerActions: [FooterAction] {
        var actions: [FooterAction] = []
        if state == .disconnected, let reconnect {
            actions.append(.init(id: "host-reconnect", title: "Reconnect", help: "Reconnect SSH spaces on \(host.name)", action: reconnect))
        } else if let disconnect {
            actions.append(.init(id: "host-disconnect", title: "Disconnect", help: "Disconnect all SSH spaces on \(host.name)", action: disconnect))
        }
        if state == .disconnected, let forget {
            actions.append(.init(id: "host-forget", title: "Forget host",
                                 help: "Remove this host and its saved tabs. Remote processes keep running.", destructive: true, action: forget))
        }
        return actions
    }

    private var footerHeight: CGFloat {
        let rows = StatsStyle.glass ? min(footerActions.count, 1) : footerActions.count
        return CGFloat(rows) * (typography.expanded(28) + 18)
    }

    private func details(at now: Date) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            HostIdentityHeader(host: host, state: state, latency: latency)
            // On glass, spacing alone separates the connection facts; only the stats keep a rule.
            HostConnectionDetails(host: host, backends: backends,
                checkingBackends: state == .connected && machine != nil && !HostBackendCache.shared.probeFailed(for: host.id),
                integrations: TerminalRuntime.shared.ssh.integrationEntries(for: host.id),
                changeIntegration: { TerminalRuntime.shared.ssh.editIntegration($0.scope) },
                resetIntegration: { TerminalRuntime.shared.ssh.permissions.reset($0.scope) },
                tint: host.id.isProvisional ? nil : host.tint)
                .padding(.top, 8).padding(.bottom, 4)
                .overlay(alignment: .top) { if !StatsStyle.glass { Rectangle().fill(StatsStyle.track).frame(height: 1) } }
            if host.id.isProvisional {
                Text("Machine identity unavailable").foregroundStyle(Chrome.muted)
            }
            if hasStats(at: now) {
                HostStatsView(host: host, preferred: preferred, showsIdentity: false, sourceChanged: { source in
                    if case .ssh(let key) = source { selectedStatistics = key }
                })
                    .padding(.top, 12)
                    .overlay(alignment: .top) { Rectangle().fill(StatsStyle.track).frame(height: 1) }
            }
        }
    }

    @ViewBuilder private func footerButton(_ action: FooterAction) -> some View {
        Group {
            if StatsStyle.glass {
                // The system's capsule buttons; Forget host takes the destructive role's red.
                Button(role: action.destructive ? .destructive : nil, action: action.action) {
                    // The popover's inherited ink would otherwise override the role's red.
                    Text(action.title).font(typography, .label).frame(maxWidth: .infinity)
                        .foregroundStyle(action.destructive ? Color(nsColor: .systemRed) : Chrome.ink)
                }.buttonStyle(.bordered).controlSize(.large)
                    // The bordered button shows no hover of its own.
                    .overlay { Capsule().fill(Chrome.ink.opacity(footerHovered == action.title ? 0.06 : 0)).allowsHitTesting(false) }
                    .onHover { footerHovered = $0 ? action.title : (footerHovered == action.title ? nil : footerHovered) }
                    .padding(.top, 4)
            } else {
                flatFooterButton(action.title, action: action.action)
            }
        }
        .help(action.help)
        .accessibilityIdentifier(action.id)
    }

    private func flatFooterButton(_ title: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(title)
                .font(typography, .label)
                .foregroundStyle(Chrome.ink)
                .padding(.horizontal, 12)
                .frame(maxWidth: .infinity)
                .frame(minHeight: typography.expanded(28))
                .background(footerHovered == title ? Chrome.palette.controlBorder : Chrome.palette.control,
                            in: RoundedRectangle(cornerRadius: 6))
                .overlay {
                    RoundedRectangle(cornerRadius: 6)
                        .strokeBorder(Chrome.palette.controlBorder, lineWidth: 1)
                }
                .contentShape(RoundedRectangle(cornerRadius: 6))
        }.buttonStyle(.plain)
            .onHover { footerHovered = $0 ? title : nil }
            .padding(.top, 4)
    }

}

/// Connection facts as a label column, like the stats' muted labels over plain values. Only the helper rows act:
/// each opens its login's integration chooser.
struct HostConnectionDetails: View {
    @Environment(\.appTypography) private var typography
    let host: HostRecord
    let backends: Set<SpaceBackend>?
    let checkingBackends: Bool
    let integrations: [SSHIntegrationPermissions.Entry]
    let changeIntegration: (SSHIntegrationPermissions.Entry) -> Void
    let resetIntegration: (SSHIntegrationPermissions.Entry) -> Void
    var tint: HostTint? = nil
    @State private var hoveredIntegration: String?

    private var destinations: [String] {
        host.destinations.isEmpty ? [host.hostname ?? host.name] : host.destinations
    }
    private var backendNames: [String] {
        SpaceBackend.allCases.filter { $0 != .native && backends?.contains($0) == true }.map(\.rawValue)
    }
    private var backendHelp: String {
        if backends == nil { return checkingBackends ? "Checking available backends…" : "Backend availability unknown" }
        return backendNames.isEmpty ? "No tmux backend detected" : "Available backends: " + backendNames.joined(separator: ", ")
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            ForEach(Array(destinations.enumerated()), id: \.element) { index, destination in
                row(index == 0 ? (host.id == .local ? "local" : "ssh") : nil) {
                    ConnectionRouteView.address(destination).lineLimit(1).truncationMode(.middle)
                        .textSelection(.enabled).help(destination)
                }
            }
            row("backends") { backendsValue }
                .help(backendHelp)
                .accessibilityElement(children: .ignore).accessibilityLabel(backendHelp)
                .accessibilityIdentifier("host-available-backends")
            if integrations.isEmpty {
                row("helper") { Text("unavailable").foregroundStyle(StatsStyle.muted) }
            } else {
                ForEach(Array(integrations.enumerated()), id: \.element.id) { index, entry in helperRow(entry, first: index == 0) }
            }
            if let tint {
                row("color", alignment: .center) { HostColorPicker(tint: tint) }
            }
        }.font(typography.font(.label)).frame(maxWidth: .infinity, alignment: .leading)
    }

    /// One fact: its label in a column as wide as the widest label, so every value starts on the same edge.
    private func row<Value: View>(_ label: String?, alignment: VerticalAlignment = .firstTextBaseline,
                                  @ViewBuilder value: () -> Value) -> some View {
        HStack(alignment: alignment, spacing: typography.expanded(10)) {
            // The stats' field names (StatsFieldName): caps, so the facts and the metrics under them read as one table.
            ZStack(alignment: .leading) {
                StatsFieldName("backends").hidden()
                if let label { StatsFieldName(label) }
            }.foregroundStyle(StatsStyle.muted)
            value().frame(maxWidth: .infinity, alignment: .leading)
        }.frame(minHeight: typography.expanded(22))
    }

    private var backendsValue: Text {
        if backends == nil { return Text(checkingBackends ? "checking…" : "—").foregroundColor(StatsStyle.muted) }
        if backendNames.isEmpty { return Text("no tmux").foregroundColor(Chrome.palette.warning) }
        return backendNames.dropFirst().reduce(Text(backendNames[0]).foregroundColor(StatsStyle.secondary)) {
            $0 + Text(" · ").foregroundColor(StatsStyle.muted) + Text($1).foregroundColor(StatsStyle.secondary)
        }
    }

    private func address(_ entry: SSHIntegrationPermissions.Entry) -> String {
        let destination = entry.scope.destination.replacingOccurrences(of: "ssh://", with: "")
        return entry.scope.account + "@" + (destination.split(separator: "@").last.map(String.init) ?? destination)
    }

    /// With several logins each row names its own: the account alone when that tells them apart.
    private func login(_ entry: SSHIntegrationPermissions.Entry) -> String? {
        guard integrations.count > 1 else { return nil }
        let accounts = integrations.map(\.scope.account)
        return Set(accounts).count == accounts.count ? entry.scope.account : address(entry)
    }

    private func helperRow(_ entry: SSHIntegrationPermissions.Entry, first: Bool) -> some View {
        let address = address(entry), hovered = hoveredIntegration == entry.id
        let logins = integrations.compactMap(login)
        return Button { changeIntegration(entry) } label: {
            row(first ? "helper" : nil) {
                HStack(spacing: 8) {
                    if let name = login(entry) {
                        // Every login takes the longest's width, so the choices line up.
                        ZStack(alignment: .leading) {
                            Text(logins.max { $0.count < $1.count } ?? name).hidden()
                            Text(name).lineLimit(1).truncationMode(.middle)
                        }.foregroundStyle(StatsStyle.muted)
                    }
                    Text(entry.grant.shortLabel).lineLimit(1)
                        .foregroundStyle(entry.grant.profile == .ordinary ? Chrome.palette.warning
                            : hovered ? Chrome.ink : StatsStyle.secondary)
                    Spacer(minLength: 4)
                    Image(systemName: "chevron.right")
                        .font(typography.symbol(.micro, weight: .semibold))
                        .foregroundStyle(hovered ? StatsStyle.secondary : StatsStyle.muted)
                        .accessibilityHidden(true)
                }
            }
            // A capsule highlight needs more room at its ends to clear the text.
            .padding(.horizontal, StatsStyle.glass ? 10 : 6)
            .background(Chrome.ink.opacity(hovered ? 0.04 : 0), in: StatsStyle.chip(radius: 5))
            .contentShape(Rectangle())
            .padding(.horizontal, StatsStyle.glass ? -10 : -6)
        }.buttonStyle(.plain)
            .onHover { hoveredIntegration = $0 ? entry.id : nil }
            .help("Change SSH integration for \(address). Right-click to reset." + (entry.grant.profile == .ordinary ? "" : " Helper: ~/.dispatch/bin/versions/<digest>/dispatch-helper"))
            .accessibilityLabel("SSH integration: \(entry.grant.shortLabel). Change settings for \(address)")
            .accessibilityIdentifier("host-integration-settings")
            .contextMenu {
                Button("Reset integration") { resetIntegration(entry) }
                    .help("Forget this SSH config's helper choice and stop its integrations. Asked again on next connect.")
                    .accessibilityIdentifier("host-reset-permissions")
            }
    }
}

/// Automatic, one fixed color for this machine in every theme, or no color, in one row.
struct HostColorPicker: View {
    let tint: HostTint
    @State private var hovered: HostColor??
    var body: some View {
        HStack(spacing: 4) {
            swatch(nil)
            ForEach(HostColor.allCases, id: \.self) { swatch($0) }
            swatch(.uncolored)
        }
    }

    private func swatch(_ color: HostColor?) -> some View {
        let selected = tint.choice == color, title = color?.title ?? "Automatic (\(tint.automatic.title))"
        let pointed = hovered == .some(color)
        return Button { HostColorStore.shared.choose(color, for: tint.machine) } label: {
            Circle().fill(tint.showing(color).edge)
                .frame(width: 14, height: 14)
                .overlay {
                    // The automatic swatch is marked so it never reads as a fixed color.
                    if color == nil { Image(systemName: "wand.and.stars").font(.system(size: 7, weight: .bold)).foregroundStyle(.white) }
                    // A gray circle alone could pass for a color.
                    if color == .uncolored { Image(systemName: "line.diagonal").font(.system(size: 9, weight: .bold)).foregroundStyle(.white) }
                }
                .padding(2)
                // The pointer's swatch gets a fainter ring than the chosen one's.
                .overlay { Circle().strokeBorder(selected ? Chrome.ink : pointed ? Chrome.muted : .clear, lineWidth: 1.5) }
                .contentShape(Circle())
        }
        .buttonStyle(.plain)
        .onHover { inside in
            if inside { hovered = .some(color) } else if hovered == .some(color) { hovered = nil }
        }
        .help(title)
        .accessibilityLabel(color == .uncolored ? "No host color" : "\(title) host color")
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityIdentifier("host-color-\(color?.rawValue ?? "automatic")")
    }
}

struct HostIdentityHeader: View {
    @Environment(\.appTypography) private var typography
    let host: HostRecord
    let state: HostConnectionState
    var latency: SSHLatency? = nil
    private var visibleLatency: SSHLatency? {
        host.id != .local && state != .disconnected ? latency : nil
    }

    var body: some View {
        HStack(spacing: 10) {
            HostGlyph(host: host, size: typography.hostIconSize)
                .foregroundStyle(host.tint?.foreground ?? Chrome.ink)
                .frame(width: typography.expanded(28), height: typography.expanded(28))
                .background((host.tint?.foreground ?? Chrome.muted).opacity(0.15),
                            in: StatsStyle.glass ? AnyShape(Circle()) : AnyShape(RoundedRectangle(cornerRadius: 7)))
            VStack(alignment: .leading, spacing: 2) {
                Text(host.id == .local ? "local" : host.name).font(typography, .title, weight: .semibold)
                Text(host.system?.label ?? "Operating system unavailable")
                    .font(typography, .body).foregroundStyle(StatsStyle.muted)
            }
            Spacer(minLength: 4)
            HStack(spacing: 6) {
                Circle().fill(state == .connected ? Chrome.palette.green : Chrome.muted)
                    .frame(width: 5, height: 5)
                if let latency = visibleLatency {
                    Text(latency.state == .stale ? "\(latency.label) · stale" : latency.label)
                        .lineLimit(1).minimumScaleFactor(0.8)
                        .foregroundStyle(latency.state == .ready ? StatsStyle.secondary : StatsStyle.muted)
                        .help(latency.help)
                        .accessibilityLabel("\(state.shownLabel). \(latency.help) \(latency.label)")
                        .accessibilityIdentifier("host-ssh-latency")
                } else {
                    Text(host.id == .local ? "local" : state.shownLabel)
                }
            }.font(typography, .body).foregroundStyle(StatsStyle.secondary)
                .frame(width: visibleLatency != nil ? typography.expanded(112) : nil, alignment: .trailing)
        }
    }
}

/// Tree headings and the host strip share the same information and actions.
struct HostInformationButton<Label: View>: View {
    @Environment(\.appTypography) private var typography
    let host: HostRecord
    let workspace: Workspace
    let label: Label
    var rowAlignment: VerticalAlignment = .center
    /// Shows the ✕ that removes an offline host. Off where another button for the same host beside it has one.
    var removable = true
    /// Drag the header onto another host header to reorder (tree sidebar only).
    var reorder: ((HostID, Bool) -> Void)?
    @State private var presented = false

    var body: some View {
        HStack(alignment: rowAlignment, spacing: 0) {
            informationButton
            if removable, TerminalRuntime.shared.hosts.canForget(host.id) {
                Button {
                    presented = false
                    TerminalRuntime.shared.hosts.forget(host.id)
                } label: {
                    Image(systemName: "xmark")
                        .font(typography, .micro).foregroundStyle(Chrome.muted)
                        .frame(width: 24, height: 24).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help("Remove host and all its cached spaces from the sidebar; keep remote processes running")
                .accessibilityLabel("Remove \(host.name) and its cached spaces from sidebar")
                .accessibilityIdentifier("remove-host-\(host.id.rawValue)")
                .padding(.top, rowAlignment == .top ? 4 : 0)
            }
        }
    }

    private var informationButton: some View {
        Button { presented = true } label: { label }
            .overlay { HostSecondaryClick(identifier: "host-card-" + host.id.rawValue) { presented = true } }
            .overlay {
                if let reorder {
                    LocalReorder(item: .host(host.id), edge: .vertical,
                                 dragLabel: host.id == .local ? "local" : host.name,
                                 select: { presented = true },
                                 accepts: { if case .host = $0 { return true }; return false }) { item, after in
                        if case .host(let dragged) = item { reorder(dragged, after) }
                    }
                }
            }
            // A bottom attachment keeps the card's top fixed as processes expand,
            // while AppKit can still place it above when screen space is limited.
            .popover(isPresented: $presented, arrowEdge: .bottom) {
                HostWidget(host: host.id, workspace: workspace) { presented = false }
            }
    }
}

/// A host's widget, as its popover shows it: This Mac's stats, or a remote host's information (its stats, connection,
/// and Disconnect, Reconnect or Remove). `dismiss` closes the popover before an action that changes the sidebar.
struct HostWidget: View {
    let host: HostID
    let workspace: Workspace
    let dismiss: () -> Void

    private var reconnectAction: (() -> Void)? {
        guard workspace.hosts.state(host) == .disconnected else { return nil }
        let controller = TerminalRuntime.shared.hosts.reconnect
        let surfaces = workspace.hosts.terminals.filter { $0.value.host == host }.keys
        guard !surfaces.contains(where: { controller.state(for: $0)?.reconnecting == true }),
              let surface = surfaces.first(where: { controller.state(for: $0) != nil }) else { return nil }
        return {
            dismiss()
            controller.reconnect(hostID: host, sourceSurfaceID: surface)
        }
    }

    var body: some View {
        if host == .local {
            LocalHostStatsPopover()
        } else {
            HostInformationView(host: workspace.hosts.record(host), state: workspace.hosts.state(host),
                disconnect: TerminalRuntime.shared.hosts.canDisconnect(host) ? {
                    dismiss()
                    TerminalRuntime.shared.hosts.disconnect(host)
                } : nil,
                reconnect: reconnectAction,
                forget: TerminalRuntime.shared.hosts.canForget(host) ? {
                    dismiss()
                    TerminalRuntime.shared.hosts.forget(host)
                } : nil,
                preferred: TerminalRuntime.shared.ssh.statisticsConnection(for: workspace.activeSurfaceID),
                machine: workspace.newSpaceMachine(on: host),
                attachedBackends: Set(workspace.spaces.filter { $0.hostID == host && $0.structured }.compactMap { space in
                    space.backend.flatMap { workspace.helper(space)?.multiplexer(of: $0) }.flatMap(SpaceBackend.init(rawValue:))
                }))
                .fittedPopoverPresentation()
        }
    }
}

/// Leave primary clicks to SwiftUI, while secondary clicks open the same popover.
struct HostSecondaryClick: NSViewRepresentable {
    let identifier: String
    let action: () -> Void
    func makeNSView(context: Context) -> HostSecondaryClickView { HostSecondaryClickView() }
    func updateNSView(_ view: HostSecondaryClickView, context: Context) {
        view.action = action
        view.setAccessibilityIdentifier(identifier)
    }
}

final class HostSecondaryClickView: NSView {
    var action: () -> Void = {}
    override func hitTest(_ point: NSPoint) -> NSView? {
        guard let event = NSApp.currentEvent,
              event.type == .rightMouseDown || (event.type == .leftMouseDown && event.modifierFlags.contains(.control)) else { return nil }
        return super.hitTest(point)
    }
    override func rightMouseDown(with event: NSEvent) { action() }
    override func mouseDown(with event: NSEvent) { action() }
}
#endif
