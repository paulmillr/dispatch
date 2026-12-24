import DispatchCore
import AppKit
import SwiftUI

extension View {
    @ViewBuilder func fittedPopoverPresentation() -> some View {
        if #available(macOS 15, *) {
            presentationSizing(.fitted)
        } else {
            self
        }
    }
}

private struct FittingPopoverHeightKey: PreferenceKey {
    static let defaultValue: CGFloat = 0
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) { value = max(value, nextValue()) }
}

struct FittingPopoverContent<Content: View>: View {
    let maxHeight: CGFloat
    let content: Content
    @State private var idealHeight: CGFloat = 0

    init(maxHeight: CGFloat, @ViewBuilder content: () -> Content) {
        self.maxHeight = maxHeight
        self.content = content()
    }

    var body: some View {
        Group {
            if idealHeight > maxHeight + 0.5 {
                overflowContent.frame(height: maxHeight)
            } else {
                measuredContent
            }
        }.frame(maxHeight: maxHeight)
        .onPreferenceChange(FittingPopoverHeightKey.self) { height in
            if abs(height - idealHeight) > 0.5 { idealHeight = height }
        }
    }

    private var measuredContent: some View {
        content.fixedSize(horizontal: false, vertical: true)
            .background {
                GeometryReader { geometry in
                    Color.clear.preference(key: FittingPopoverHeightKey.self, value: geometry.size.height)
                }
            }
    }

    @ViewBuilder private var overflowContent: some View {
        if #available(macOS 26, *) {
            ScrollView { measuredContent }
                .scrollEdgeEffectHidden()
        } else {
            ScrollView { measuredContent }
        }
    }
}

/// Whether the view's window is on screen. A closed SwiftUI popover keeps its content in a hidden window, and with it
/// the content's `.task`s: a subscription a popover's view holds (2 s stats) must also end when this
/// turns false, or it outlives the popover for as long as its anchor (a sidebar host row) stays.
struct WindowShownReader: NSViewRepresentable {
    let changed: @MainActor (Bool) -> Void
    func makeNSView(context: Context) -> WindowShownView { WindowShownView() }
    func updateNSView(_ view: WindowShownView, context: Context) { view.changed = changed }
}

final class WindowShownView: NSView {
    var changed: (@MainActor (Bool) -> Void)? { didSet { if oldValue == nil { report() } } }
    private var shown: Bool?
    private var observers: [NSObjectProtocol] = []

    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        observers.forEach(NotificationCenter.default.removeObserver); observers = []
        if let window {
            // Ordering a window in or out changes its occlusion; a popover also says when it shows and closes.
            let own: [Notification.Name] = [NSWindow.didChangeOcclusionStateNotification, NSWindow.didBecomeKeyNotification,
                                            NSWindow.willCloseNotification]
            for name in own {
                let closing = name == NSWindow.willCloseNotification
                observers.append(NotificationCenter.default.addObserver(forName: name, object: window, queue: .main) { [weak self] _ in
                    MainActor.assumeIsolated { self?.report(closing: closing) }
                })
            }
            for name in [NSPopover.didShowNotification, NSPopover.didCloseNotification] {
                observers.append(NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                    MainActor.assumeIsolated { self?.report() }
                })
            }
        }
        report()
    }

    // A window ordered in lays its views out, whether or not its occlusion changed.
    override func layout() {
        super.layout()
        report()
    }

    private func report(closing: Bool = false) {
        guard let changed else { return }
        let now = !closing && window?.isVisible == true
        guard now != shown else { return }
        shown = now
        // Never inside SwiftUI's update of this view.
        Task { @MainActor in changed(now) }
    }
}

/// Local and authorized SSH statistics share the same presentation and sampler.
struct HostStatsView: View {
    var host: HostRecord = .local
    var preferred: SSHConnectionID? = nil
    @State private var selected: SSHStatisticsStore.Key?
    var stats = HostStats.shared
    var samplesAutomatically = true
    var showsIdentity = true
    var sourceChanged: ((HostStatisticsStore.Source) -> Void)? = nil
    @State private var onScreen = false
    private struct Sampling: Hashable { let source: HostStatisticsStore.Source; let onScreen: Bool }

    private var store: HostStatisticsStore { HostStatisticsStore(local: stats) }
    private var source: HostStatisticsStore.Source { store.source(host: host.id, preferred: preferred, selected: selected) }
    private var accounts: [SSHStatisticsStore.Key] { store.remote.keys(for: host.id) }

    var body: some View {
        // Materialize once per update. Each label and chart then reads the same
        // snapshot without repeatedly copying an hour of history.
        HostStatsPresentation(host: host, sample: store.snapshot(source), source: source, accounts: accounts,
            accountLabels: Dictionary(accounts.compactMap { key in
                store.remote.series[key].map { (key, "\($0.scope.account) · \($0.scope.destination)") }
            }, uniquingKeysWith: { first, _ in first }), selected: $selected, showsIdentity: showsIdentity)
        .onChange(of: source, initial: true) { _, source in sourceChanged?(source) }
        .background(WindowShownReader { onScreen = $0 })
        .task(id: Sampling(source: source, onScreen: onScreen)) {
            // Keep the chosen account after its terminal disconnects. A new
            // account is selected only by the user, never as failover.
            if case .ssh(let key) = source { selected = key }
            // Samples every 2 s only while on screen: a closed popover's view lives on hidden.
            guard samplesAutomatically, onScreen, let subscription = store.subscribe(source, preferred: preferred) else { return }
            defer { store.unsubscribe(subscription) }
            // The host records its last 15 minutes itself, a point every 15 s: read as the view opens and on.
            do { while !Task.isCancelled { await store.readHistory(source); try await Task.sleep(for: .seconds(15)) } } catch {}
        }
    }
}

struct LocalHostStatsPopover: View {
    @Environment(\.appTypography) private var typography
    var stats = HostStats.shared
    var samplesAutomatically = true

    var body: some View {
        HostStatsView(stats: stats, samplesAutomatically: samplesAutomatically)
            .frame(width: typography.expanded(356))
            .preferredColorScheme(Chrome.colorScheme)
            .fittedPopoverPresentation()
    }
}

private struct HostStatsPresentation: View {
    @Environment(\.appTypography) private var typography
    @MotionReduced private var reduceMotion
    let host: HostRecord
    let sample: HostStatisticsSnapshot
    let source: HostStatisticsStore.Source
    let accounts: [SSHStatisticsStore.Key]
    let accountLabels: [SSHStatisticsStore.Key: String]
    @Binding var selected: SSHStatisticsStore.Key?
    let showsIdentity: Bool
    private typealias Metric = HostStatisticsSnapshot.Metric
    @State private var selectedMetric: Metric?
    @State private var hoveredMetric: Metric?
    private var memorySelected: Bool { selectedMetric == .memory }
    private var shownMetric: Metric { selectedMetric ?? .cpu }
    private let accent = Color(red: 126/255, green: 166/255, blue: 201/255)
    var body: some View {
        Group {
            if showsIdentity {
                FittingPopoverContent(maxHeight: typography.popoverHeight(620)) { popoverContent }
            } else {
                popoverContent.fixedSize(horizontal: false, vertical: true)
            }
        }
            .font(typography.font(.label))
            .foregroundStyle(Chrome.ink)
            .statsPopoverBackground()
            .accessibilityIdentifier("host-stats-popover")
    }

    private var popoverContent: some View {
        VStack(alignment: .leading, spacing: 14) {
            if showsIdentity {
                HostIdentityHeader(host: host, state: sample.state == .ready ? .connected : .disconnected,
                    latency: { if case .ssh(let key) = source { SSHStatisticsStore.shared.series[key]?.latency } else { nil } }())
            }
            statusAndAccount
            if showsIdentity { HStack {
                StatsFieldName("host").foregroundStyle(StatsStyle.muted)
                Spacer()
                Text(sample.host).textSelection(.enabled)
            }.font(typography, .label).padding(.vertical, 8)
                .overlay(alignment: .top) { if !StatsStyle.glass { Rectangle().fill(StatsStyle.track).frame(height: 1) } } }
            if sample.state == .unavailable {
                statisticsContent.hidden().overlay {
                    // Why, and where to change it: a remote host's own choices in Settings › Hosts.
                    VStack(spacing: 8) {
                        Text("Stats unavailable")
                            .font(typography, offset: 3.5, weight: .medium)
                            .accessibilityIdentifier("stats-unavailable")
                        if host.id != .local {
                            Text(TerminalRuntime.shared.ssh.statisticsUnavailable(host: host.id))
                                .font(typography, .body)
                                .fixedSize(horizontal: false, vertical: true)
                                .accessibilityIdentifier("stats-unavailable-reason")
                            Button("Open Hosts Settings") {
                                SettingsNavigation.shared.hosts(host.id.rawValue)
                                (NSApp.delegate as? AppDelegate)?.showSettings()
                            }.accessibilityIdentifier("stats-open-host-settings")
                        }
                    }
                    .foregroundStyle(StatsStyle.muted)
                    .multilineTextAlignment(.center)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            } else {
                statisticsContent
            }
        }.padding(.horizontal, showsIdentity ? 18 : 0).padding(.vertical, showsIdentity ? 16 : 0)
    }

    private var statisticsContent: some View {
        VStack(alignment: .leading, spacing: 14) {
            if SidebarThemeStore.shared.current == .nautical {
                Text("ENGINE ROOM").font(HarbourType.heading(typography.size(offset: -1))).tracking(2.4)
                    .foregroundStyle(Chrome.accent).accessibilityIdentifier("stats-engine-room")
            }
            HStack(alignment: .top, spacing: 12) {
                metricButton(.cpu, title: "cpu", value: sample.cpu,
                    detail: sample.load?.first.map { String(format: "%.2f load", $0) } ?? "load unavailable")
                metricButton(.memory, title: "memory", value: sample.memoryPercent,
                    detail: "\(gib(sample.memoryUsed)) / \(gib(sample.memoryTotal)) GB")
                metricButton(.disk, title: "disk", value: sample.diskPercent,
                    detail: "\(gib(sample.diskFree)) GB free", warning: (sample.diskPercent ?? 0) > 80)
            }
            // No process list by disk: only its history.
            if let selectedMetric, selectedMetric != .disk {
                topProcesses
                    .transition(.opacity.combined(with: .move(edge: .top)))
            }
            metricHistory
        }
    }

    private var topProcesses: some View {
        VStack(alignment: .leading, spacing: 4) {
            let rows = Array((memorySelected ? sample.topMemory : sample.topCPU).prefix(3))
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                StatsFieldName("top processes")
                if sample.processesPartial {
                    Text("· partial").font(typography, .body).accessibilityIdentifier("stats-processes-partial")
                }
            }.foregroundStyle(StatsStyle.muted)
            processes(rows).overlay(alignment: .topLeading) {
                if rows.isEmpty {
                    Text(sample.processes?.isEmpty == false ? "Measuring process CPU…" : "Process data unavailable")
                        .font(typography, .body).foregroundStyle(StatsStyle.muted)
                        .padding(.vertical, 4)
                }
            }
        }.frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder
    private var statusAndAccount: some View {
        if accounts.count > 1 {
            Picker("Account", selection: Binding(get: {
                if case .ssh(let key) = source { return key }
                return accounts[0]
            }, set: { selected = $0 })) {
                ForEach(accounts, id: \.self) { key in
                    Text(accountLabels[key] ?? key.host).tag(key)
                }
            }.pickerStyle(.menu).accessibilityIdentifier("stats-account")
        }
        if sample.state != .unavailable, let status = sample.statusText {
            Text(status).font(typography, .body).foregroundStyle(StatsStyle.muted)
                .accessibilityIdentifier("stats-status")
        }
    }

    private func gib(_ bytes: UInt64?) -> String { HostStatisticsSnapshot.gib(bytes) }

    private func processes(_ rows: [HostProcess]) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            // Keep three real text-line slots, including before the first sample.
            // Hidden blank lines use the same font and padding as populated rows.
            ForEach(0..<3) { index in
                HStack(spacing: 8) {
                    if index < rows.count {
                        let process = rows[index]
                        Text(process.name).lineLimit(1).truncationMode(.middle).help(process.name)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        Text(memorySelected ? "\(gib(process.memory)) GB" : process.cpu.map { String(format: "%.1f%%", $0) } ?? "—")
                            .foregroundStyle(StatsStyle.secondary)
                            .fixedSize()
                    } else {
                        Text(" ").frame(maxWidth: .infinity, alignment: .leading).hidden()
                    }
                }
                .font(typography, .body).monospacedDigit()
                .padding(.vertical, 4)
                .overlay(alignment: .top) {
                    if index < rows.count { Rectangle().fill(StatsStyle.track).frame(height: 1) }
                }
                .accessibilityHidden(index >= rows.count)
            }
        }
    }

    private func metricButton(_ metric: Metric, title: String, value: Double?, detail: String, warning: Bool = false) -> some View {
        let (name, order) = switch metric {
        case .cpu: ("CPU", "Show the top processes by CPU and CPU's 15-minute history")
        case .memory: ("memory", "Show the top processes by memory and memory's 15-minute history")
        case .disk: ("disk", "Show disk use's 15-minute history")
        }
        return Button {
            withAnimation(InterfaceMotion.animation(reduce: reduceMotion)) {
                selectedMetric = selectedMetric == metric ? nil : metric
            }
        } label: {
            HostMetricSummary(title: title, value: value, detail: detail, warning: warning,
                              selectionColor: selectedMetric == metric ? accent : nil)
                .contentShape(Rectangle())
        }.buttonStyle(.plain)
            .background {
                RoundedRectangle(cornerRadius: 6).fill(hoveredMetric == metric ? Chrome.palette.hover : .clear).padding(-5)
            }
            .onHover { inside in
                if inside { hoveredMetric = metric } else if hoveredMetric == metric { hoveredMetric = nil }
            }
            .help(selectedMetric != metric ? order : metric == .disk ? "Show CPU's 15-minute history again" : "Hide the top processes and history")
            .accessibilityLabel(metric == .disk ? "Show disk history" : "Show \(name) processes and history")
            .accessibilityIdentifier("stats-select-\(name.lowercased())")
            .accessibilityAddTraits(selectedMetric == metric ? .isSelected : [])
    }

    private var metricHistory: some View {
        TimelineView(.periodic(from: .distantPast, by: 2)) { timeline in
            let bars = sample.historyBars(shownMetric, at: timeline.date)
            VStack(alignment: .leading, spacing: 5) {
                StatsFieldName("15-min history").foregroundStyle(StatsStyle.muted)
                Canvas { context, size in
                    // One bar per 15-second bucket; missing samples stay empty.
                    let count = bars.count
                    let width = size.width / Double(count)
                    for (index, value) in bars.enumerated() {
                        guard let value else { continue }
                        let height = max(1, size.height * value / 100)
                        let rect = CGRect(x: Double(index) * width, y: size.height - height,
                                          width: max(1, width - 1), height: height)
                        context.fill(Path(roundedRect: rect, cornerRadius: 1),
                                     with: .color(index == count - 1 ? StatsStyle.secondary : accent.opacity(0.45)))
                    }
                }.frame(height: 28)
                    .accessibilityLabel("\(shownMetric == .cpu ? "CPU" : shownMetric == .memory ? "Memory" : "Disk") history, last 15 minutes")
            }
        }.accessibilityIdentifier("stats-\(shownMetric)-history")
    }

}

private struct HostMetricSummary: View {
    @Environment(\.appTypography) private var typography
    let title: String
    let value: Double?
    let detail: String
    var warning = false
    var selectionColor: Color? = nil
    private var valueColor: Color { warning ? StatsStyle.warning : selectionColor ?? Chrome.ink }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            StatsFieldName(title).foregroundStyle(warning ? StatsStyle.warning : selectionColor ?? StatsStyle.muted)
            HStack(alignment: .firstTextBaseline, spacing: 3) {
                Text(value.map { String(format: "%.0f", $0) } ?? "—").font(typography, offset: 13.5, weight: .medium)
                    .tracking(-0.52).foregroundStyle(valueColor)
                Text("%").font(typography, .body).foregroundStyle(StatsStyle.muted)
            }.monospacedDigit().fixedSize()
            if SidebarThemeStore.shared.current == .nautical {
                // Nautical's engine room reads each metric off a dial.
                HarbourGauge(fraction: min(100, max(0, value ?? 0)) / 100,
                             tint: warning ? StatsStyle.warning : selectionColor ?? Chrome.accent)
                    .frame(height: typography.expanded(26)).accessibilityHidden(true)
            } else {
                GeometryReader { geometry in
                    RoundedRectangle(cornerRadius: 2).fill(warning ? StatsStyle.warning : selectionColor ?? StatsStyle.secondary)
                        .frame(width: geometry.size.width * min(100, max(0, value ?? 0)) / 100)
                }.frame(height: 3).background(StatsStyle.track, in: RoundedRectangle(cornerRadius: 2))
                    .accessibilityHidden(true)
            }
            detailText
        }.frame(maxWidth: .infinity, alignment: .leading)
    }

    private var detailText: some View {
        Text(detail).font(typography, .body)
            .foregroundStyle(StatsStyle.muted)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// A stats field's name (HOST, CPU, TOP PROCESSES): caps at the caption size, tracked as Settings' section headings
/// ("OTHER LOGINS"), so the names step back from the values they head.
struct StatsFieldName: View {
    @Environment(\.appTypography) private var typography
    let name: String
    init(_ name: String) { self.name = name }
    var body: some View {
        Text(name.uppercased()).font(typography, .caption, weight: .medium).tracking(1)
    }
}

@MainActor enum StatsStyle {
    /// The host popovers sit on the system popover's own glass: no ground of their own, the system's label colors
    /// (tuned for glass) instead of grays picked for the flat card, and capsules rather than small rounded rects.
    static var glass: Bool { LiquidGlassStore.shared.active }
    static var muted: Color {
        if glass { return Color(nsColor: .tertiaryLabelColor) }
        return Chrome.palette.theme == .dark ? Color(red: 111/255, green: 111/255, blue: 120/255) : Chrome.muted
    }
    static var secondary: Color {
        if glass { return Color(nsColor: .secondaryLabelColor) }
        return Chrome.palette.theme == .dark ? Color(red: 154/255, green: 154/255, blue: 162/255) : Chrome.palette.secondary
    }
    static var faint: Color { Chrome.palette.faint }
    static var warning: Color { Chrome.palette.isDark ? Color(red: 224/255, green: 123/255, blue: 123/255) : .red }
    static var track: Color {
        if glass { return Color(nsColor: .quaternaryLabelColor) }
        return Chrome.palette.theme == .dark ? Color(red: 38/255, green: 38/255, blue: 43/255) : Chrome.palette.control
    }
    static var rowBorder: Color { Chrome.palette.separator }
    static var popover: Color { Chrome.palette.theme == .dark ? Color(red: 26/255, green: 26/255, blue: 30/255) : Chrome.window }
    /// Badges and hover highlights inside the popovers; on glass the radius clamps to half the height, a capsule.
    static func chip(radius: CGFloat) -> RoundedRectangle {
        RoundedRectangle(cornerRadius: glass ? 999 : radius)
    }
}

extension View {
    /// A host popover's ground: the flat card, or nothing on Liquid Glass so the popover's glass (and its arrow)
    /// reads as one piece.
    @ViewBuilder func statsPopoverBackground() -> some View {
        if StatsStyle.glass { self } else { background(StatsStyle.popover) }
    }
}

/// An engine-room dial: a half circle of ticks with the reading's arc and needle, in the radar's green.
struct HarbourGauge: View {
    let fraction: Double
    let tint: Color

    var body: some View {
        Canvas { context, size in
            let radius = min(size.width / 2, size.height) - 2
            guard radius > 4 else { return }
            let center = CGPoint(x: size.width / 2, y: size.height - 1)
            func point(_ f: Double, _ r: CGFloat) -> CGPoint {
                let angle = Double.pi * (1 - f)
                return CGPoint(x: center.x + cos(angle) * r, y: center.y - sin(angle) * r)
            }
            var track = Path()
            track.addArc(center: center, radius: radius, startAngle: .degrees(180), endAngle: .degrees(360), clockwise: false)
            context.stroke(track, with: .color(Chrome.palette.control), lineWidth: 3)
            if fraction > 0 {
                var reading = Path()
                reading.addArc(center: center, radius: radius, startAngle: .degrees(180), endAngle: .degrees(180 + 180 * fraction),
                               clockwise: false)
                context.stroke(reading, with: .color(tint.opacity(0.55)), lineWidth: 3)
            }
            var ticks = Path()
            for step in 0...10 {
                let f = Double(step) / 10
                ticks.move(to: point(f, radius - 5)); ticks.addLine(to: point(f, radius - (step % 5 == 0 ? 10 : 7)))
            }
            context.stroke(ticks, with: .color(Chrome.palette.faint), lineWidth: 1)
            var needle = Path()
            needle.move(to: center); needle.addLine(to: point(fraction, radius - 4))
            context.stroke(needle, with: .color(tint), style: StrokeStyle(lineWidth: 1.5, lineCap: .round))
            context.fill(Path(ellipseIn: CGRect(x: center.x - 2.5, y: center.y - 2.5, width: 5, height: 5)), with: .color(tint))
        }
    }
}
