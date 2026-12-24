import AppKit
import SwiftUI

/// The rail's footer (docs/mac_ui.md, Sidebar rail): where the column's footer has a cell per host, one disc with
/// a gauge, a warning dot on it while a host is disconnected. Resting the
/// pointer on it shows every host beside the rail, each with its CPU and memory (`RailHostsCard`); a click there opens
/// that host's widget (`HostWidget`) from the disc. A click on the disc shows the list at once and keeps it until a
/// click elsewhere or Escape.
struct RailHostsButton: View {
    let workspace: Workspace
    /// The footer's hosts, in its order: This Mac, each live host and each with detached work.
    let hosts: [HostRecord]
    let size: CGFloat
    @Environment(\.appTypography) private var typography
    @State private var presenter = RailHostsPresenter()
    @State private var hovered = false
    /// The host whose widget a row's click opened.
    @State private var widget: HostRecord?

    private var others: Int { hosts.filter { $0.id != .local }.count }
    private var disconnected: Int { hosts.filter { $0.id != .local && workspace.hosts.state($0.id) == .disconnected }.count }
    private var alert: Bool { disconnected > 0 }
    /// The disc shows no count, so VoiceOver says what the old "+N" badge did, and the warning dot's reason.
    private var label: String {
        (others > 0 ? "Host stats: local and \(others) more" : "Host stats: local")
            + (disconnected > 0 ? ", \(disconnected) disconnected" : "")
    }

    var body: some View {
        Image(systemName: "gauge.with.dots.needle.33percent")
            .font(.system(size: typography.hostIconSize, weight: .medium))
            .foregroundStyle(hovered ? Chrome.ink : Chrome.palette.secondary)
            .frame(width: size, height: size)
            .background { if hovered { Circle().fill(Chrome.palette.hover) } }
            .liquidGlass(in: Circle(), fallback: Chrome.palette.hover)
            .overlay(alignment: .bottomTrailing) { badge.offset(x: 3, y: 2) }
            .frame(maxWidth: .infinity)
            .overlay {
                RailHostsAnchor(presenter: presenter, hovered: $hovered, card: { dismiss in
                    RailHostsCard(workspace: workspace, hosts: hosts, typography: typography) { host in
                        dismiss()
                        widget = host
                    }
                })
                .frame(width: size, height: size)
            }
            .popover(item: $widget, arrowEdge: .trailing) { host in
                HostWidget(host: host.id, workspace: workspace) { widget = nil }
            }
            // No tooltip: the card the pointer brings up says it all, and a tooltip would show beside it.
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(label)
            .accessibilityAddTraits(.isButton)
            .accessibilityAction { presenter.click() }
            .accessibilityIdentifier("rail-hosts")
            .onDisappear { presenter.dismiss() }
    }

    /// A disconnected host: a warning dot on the disc's lower trailing corner, cut out of the rail's colour as a space
    /// disc's activity badge is.
    @ViewBuilder private var badge: some View {
        if alert {
            Circle().fill(Chrome.palette.warning).frame(width: 9, height: 9)
                .padding(2)
                .background(Circle().fill(SidebarFill.color ?? (LiquidGlassStore.shared.active ? Chrome.window : Chrome.sidebar)))
                .accessibilityHidden(true)
        }
    }
}

/// The list the rail's hosts disc shows: a row per host, its icon, its name (and its state while not connected), and
/// its CPU, memory and disk (its first volume, as the widget's) as bars with their share; a click opens that host's
/// widget.
struct RailHostsCard: View {
    let workspace: Workspace
    let hosts: [HostRecord]
    let typography: AppTypography
    let open: (HostRecord) -> Void
    private var glass: Bool { LiquidGlassStore.shared.active }

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text("HOSTS").interfaceFont(size: typography.size(.micro), weight: .semibold)
                .foregroundStyle(Chrome.palette.sidebarHostLabel)
                .padding(.horizontal, 8).padding(.top, 2).padding(.bottom, 2)
            ForEach(hosts) { host in
                RailHostRow(workspace: workspace, host: host, typography: typography) { open(host) }
            }
        }
        .padding(6)
        .frame(width: typography.expanded(270))
        .modifier(SpaceHoverSurface(glass: glass, below: false, above: false, arrow: false))
        .environment(\.appTypography, typography)
        .preferredColorScheme(Chrome.colorScheme)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("rail-hosts-card")
    }
}

private struct RailHostRow: View {
    let workspace: Workspace
    let host: HostRecord
    let typography: AppTypography
    let open: () -> Void
    @State private var hovered = false

    private var store: HostStatisticsStore { .shared }
    private var source: HostStatisticsStore.Source {
        store.source(host: host.id, preferred: TerminalRuntime.shared.ssh.statisticsConnection(for: workspace.activeSurfaceID))
    }

    var body: some View {
        let state = workspace.hosts.state(host.id)
        let sample = store.snapshot(source, includingHistory: false)
        let connected = host.id == .local || state == .connected
        Button(action: open) {
            HStack(spacing: 9) {
                HostGlyph(host: host, size: typography.hostIconSize)
                    .foregroundStyle(host.tint?.foreground ?? Chrome.palette.secondary)
                    .frame(width: typography.hostIconSize + 4)
                VStack(alignment: .leading, spacing: 1) {
                    Text(host.id == .local ? "local" : host.name)
                        .interfaceFont(size: typography.size(.label))
                        .foregroundStyle(host.id == .local ? Chrome.ink : host.tint?.foreground ?? Chrome.ink)
                        .lineLimit(1).truncationMode(.middle)
                    if !connected {
                        Text(state.shownShortLabel).interfaceFont(size: typography.size(.micro)).foregroundStyle(Chrome.muted)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                if connected {
                    VStack(alignment: .trailing, spacing: 3) {
                        RailHostMeter(label: "CPU", value: sample.cpu, typography: typography)
                        RailHostMeter(label: "MEM", value: sample.memoryPercent, typography: typography)
                        RailHostMeter(label: "DISK", value: sample.diskPercent, typography: typography)
                    }
                }
            }
            .padding(.horizontal, 8).padding(.vertical, 6)
            .background(hovered ? Chrome.palette.hover : .clear, in: RoundedRectangle(cornerRadius: 8))
            .contentShape(RoundedRectangle(cornerRadius: 8))
        }
        .buttonStyle(.plain)
        .onHover { hovered = $0 }
        .accessibilityLabel(host.id == .local ? "local" : host.name)
        .accessibilityValue(accessibilityValue(sample: sample, connected: connected, state: state))
        .accessibilityIdentifier("rail-host-\(host.id.rawValue)")
        // Samples while the card shows, as the widget does; the card's hosting view goes with the card.
        .task(id: connected ? source : nil) {
            guard connected, let subscription = store.subscribe(source) else { return }
            defer { store.unsubscribe(subscription) }
            do { while !Task.isCancelled { try await Task.sleep(for: .seconds(3600)) } } catch {}
        }
    }

    private func accessibilityValue(sample: HostStatisticsSnapshot, connected: Bool, state: HostConnectionState) -> String {
        guard connected else { return state.shownLabel }
        let parts = [sample.cpu.map { "CPU \(Int($0.rounded())) percent" }, sample.memoryPercent.map { "memory \(Int($0.rounded())) percent" },
                     sample.diskPercent.map { "disk \(Int($0.rounded())) percent" }]
        return parts.compactMap { $0 }.joined(separator: ", ")
    }
}

/// One of a row's meters: its label, a short bar and the share, or a dash before the first sample.
private struct RailHostMeter: View {
    let label: String
    let value: Double?
    let typography: AppTypography

    var body: some View {
        let size = typography.size(.micro)
        HStack(spacing: 5) {
            Text(label).font(.system(size: size - 1, weight: .semibold)).foregroundStyle(Chrome.muted)
            Capsule().fill(Chrome.ink.opacity(0.1))
                .overlay(alignment: .leading) {
                    GeometryReader { bar in
                        Capsule().fill(tone).frame(width: bar.size.width * min(1, max(0, (value ?? 0) / 100)))
                    }
                }
                .frame(width: typography.expanded(44), height: 4)
            Text(value.map { "\(Int($0.rounded()))%" } ?? "–")
                .font(.system(size: size).monospacedDigit()).foregroundStyle(Chrome.palette.secondary)
                .frame(width: size * 2.6, alignment: .trailing)
        }
    }

    private var tone: Color {
        guard let value else { return .clear }
        return value >= 90 ? Chrome.palette.warning : value >= 70 ? Chrome.accent : Chrome.palette.green
    }
}

/// The disc's AppKit side: its tracking area tells the presenter the pointer arrived or left, and a click shows the
/// card at once.
private struct RailHostsAnchor<Card: View>: NSViewRepresentable {
    let presenter: RailHostsPresenter
    @Binding var hovered: Bool
    let card: (@escaping () -> Void) -> Card

    func makeNSView(context: Context) -> RailHostsAnchorView { RailHostsAnchorView() }
    func updateNSView(_ view: RailHostsAnchorView, context: Context) {
        view.presenter = presenter
        view.hovering = { hovered = $0 }
        presenter.content = { [presenter] in AnyView(card { presenter.dismiss() }) }
        presenter.anchor = view
        presenter.refresh()
    }
}

final class RailHostsAnchorView: NSView {
    weak var presenter: RailHostsPresenter?
    var hovering: (Bool) -> Void = { _ in }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        trackingAreas.forEach(removeTrackingArea)
        addTrackingArea(NSTrackingArea(rect: bounds, options: [.mouseEnteredAndExited, .activeInKeyWindow, .inVisibleRect],
                                       owner: self))
    }
    override func mouseEntered(with event: NSEvent) { hovering(true); presenter?.schedule() }
    override func mouseExited(with event: NSEvent) { hovering(false) }
    override func mouseDown(with event: NSEvent) { presenter?.click() }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
}

/// The card's child panel, as the space cards' (`SpaceHoverPresenter`) but taking clicks: it opens once the pointer has
/// rested on the disc, beside the rail with its bottom at the disc's, and stays while the pointer is on the disc, on
/// the card or crossing the gap between them; it closes a moment after the pointer leaves both. A click on the disc
/// pins it (or opens it pinned): then it stays until a click outside the disc and the card, or Escape. Either way it
/// closes when the window stops being key or a row opens its host's widget.
@MainActor @Observable final class RailHostsPresenter {
    @ObservationIgnored weak var anchor: NSView?
    @ObservationIgnored var content: () -> AnyView = { AnyView(EmptyView()) }
    @ObservationIgnored private var task: Task<Void, Never>?
    @ObservationIgnored private(set) var panel: NSPanel?
    /// Opened or kept by a click: the pointer leaving does not close it.
    @ObservationIgnored private(set) var pinned = false
    @ObservationIgnored private var monitor: Any?
    static let delay: Duration = .milliseconds(200)
    static let grace: Duration = .milliseconds(300)

    private var anchorFrame: NSRect? {
        guard let anchor, let window = anchor.window, !anchor.isHiddenOrHasHiddenAncestor else { return nil }
        return window.convertToScreen(anchor.convert(anchor.bounds, to: nil))
    }

    func schedule() {
        guard panel == nil else { return }
        task?.cancel()
        task = Task { [weak self] in
            do { try await Task.sleep(for: Self.delay) } catch { return }
            guard let self, let frame = self.anchorFrame, frame.contains(NSEvent.mouseLocation),
                  NSEvent.pressedMouseButtons == 0 else { return }
            self.present()
        }
    }

    /// The disc's click: opens the card pinned, pins one the pointer opened, or closes a pinned one.
    func click() {
        if panel == nil { present(pinned: true) } else if !pinned { pin() } else { dismiss() }
    }

    func toggle() {
        if panel == nil { present(pinned: true) } else { dismiss() }
    }

    private func pin() {
        pinned = true
        // A click elsewhere (not on the disc, whose own click closes it) or Escape closes a pinned card.
        monitor = NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .rightMouseDown, .keyDown]) { [weak self] event in
            guard let self, let panel = self.panel else { return event }
            if event.type == .keyDown {
                if event.keyCode == 53 { self.dismiss(); return nil }
                return event
            }
            let inDisc = self.anchorFrame?.contains(NSEvent.mouseLocation) == true
            if event.window !== panel && !inDisc { self.dismiss() }
            return event
        }
    }

    func present(pinned: Bool = false) {
        task?.cancel()
        guard panel == nil, let anchor, let window = anchor.window, window.isKeyWindow, let frame = anchorFrame else { return }
        let hosting = RailHostsHostingView(rootView: content())
        let size = hosting.fittingSize
        let screen = window.screen?.visibleFrame ?? window.frame
        // Past the rail's edge, its bottom level with the disc's (the footer sits at the window's foot).
        let railEdge = window.convertToScreen(anchor.superview.map { $0.convert($0.bounds, to: nil) } ?? anchor.convert(anchor.bounds, to: nil)).maxX
        let origin = NSPoint(x: min(max(screen.minX + 10, max(railEdge, frame.maxX) + 6), screen.maxX - size.width - 10),
                             y: min(max(screen.minY + 10, frame.minY - 6), screen.maxY - size.height - 10))
        let panel = NSPanel(contentRect: NSRect(origin: origin, size: size), styleMask: [.borderless, .nonactivatingPanel],
                            backing: .buffered, defer: false)
        panel.isReleasedWhenClosed = false
        panel.backgroundColor = .clear; panel.isOpaque = false
        panel.hasShadow = !LiquidGlassStore.shared.active
        panel.hidesOnDeactivate = true
        panel.contentView = hosting
        self.panel = panel
        window.addChildWindow(panel, ordered: .above)
        if pinned { pin() }
        task = Task { [weak self] in await self?.watch(window: window) }
    }

    /// A host's sample or state changed the card's size: keep its bottom where it was.
    func refresh() {
        guard let panel, let hosting = panel.contentView as? RailHostsHostingView else { return }
        hosting.rootView = content()
        let size = hosting.fittingSize
        guard size != panel.frame.size else { return }
        var frame = panel.frame
        frame.size = size
        panel.setFrame(frame, display: true)
    }

    func dismiss() {
        task?.cancel(); task = nil
        if let monitor { NSEvent.removeMonitor(monitor) }
        monitor = nil; pinned = false
        guard let panel else { return }
        panel.parent?.removeChildWindow(panel)
        panel.orderOut(nil)
        panel.contentView = nil
        self.panel = nil
    }

    private func watch(window: NSWindow) async {
        var away: ContinuousClock.Instant?
        while !Task.isCancelled {
            do { try await Task.sleep(for: .milliseconds(100)) } catch { return }
            guard let panel, window.isVisible, window.isKeyWindow || panel.isKeyWindow, let disc = anchorFrame else { dismiss(); return }
            if pinned { away = nil; continue }
            let mouse = NSEvent.mouseLocation
            // The disc, the card and the strip between them, so the pointer can cross the gap.
            let bridge = NSRect(x: disc.maxX, y: min(disc.minY, panel.frame.minY),
                                width: max(0, panel.frame.minX - disc.maxX), height: max(disc.maxY, panel.frame.maxY) - min(disc.minY, panel.frame.minY))
            let inside = disc.insetBy(dx: -4, dy: -4).contains(mouse) || panel.frame.insetBy(dx: -4, dy: -4).contains(mouse)
                || bridge.contains(mouse)
            if inside || NSEvent.pressedMouseButtons != 0 { away = nil; continue }
            let now = ContinuousClock.now
            if let away, now - away >= Self.grace { dismiss(); return }
            if away == nil { away = now }
        }
    }
}

/// The card's hosting view takes the first click: its panel never becomes key, so a row's button acts at once.
final class RailHostsHostingView: NSHostingView<AnyView> {
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
}
