import DispatchCore
import DispatchWire
import Foundation
import Observation

/// One host's stats (docs/ios.md, Host stats): CPU, load, memory, the home volume's disk and the top processes from its
/// helper, and the last 15 minutes of CPU and memory as 60 bars of 15 s. Owned by the `HostSession`, which hands it
/// each helper connection's client (`attach`). Those 15 minutes are the host's own record, kept there also while no app
/// is connected (`Stats.history`); the samples seen here since go on from it. It samples only while `active` (the app in
/// the foreground) and a helper client is attached: every 2 s while a stats sheet or popover shows it (`beginViewing`), else every 15 s, every 30 s
/// under Low Power Mode. It reads what the helper pushes at its own rate (spec "Stats"); only a viewer asks for the
/// faster one (stats.get, at once and once a minute while viewed), so a host nobody looks at stays at its slow rate. A
/// plain SSH connection, the background and a dropped link sample nothing; the last sample stays (`stale`, with its
/// time) and so does the history, whose missing bars are gaps.
///
/// The API other areas read (the watch's snapshot, the stats views): `sample`, `disk`, `processes`, `bars(_:at:)`,
/// `peak(_:at:)`, `average(_:at:)`, `live`, `stale`, `summary(at:)`.
@MainActor @Observable
final class HostStatistics {
    struct Sample: Equatable, Sendable {
        var date: Date
        /// Percent of all cores; nil when the helper could not measure it yet (the first sample of a connection).
        var cpu: Double?
        /// The 1-minute load average.
        var load: Double?
        var memoryUsed: UInt64?
        var memoryTotal: UInt64?

        var memoryPercent: Double? {
            guard let used = memoryUsed, let total = memoryTotal, total > 0, used <= total else { return nil }
            return Double(used) / Double(total) * 100
        }
    }

    struct Process: Identifiable, Equatable, Sendable {
        let id: UInt32
        let name: String
        let cpu: Double?
        let memory: UInt64
    }

    /// The home folder's volume (the helper lists it first).
    struct Disk: Equatable, Sendable {
        let total: UInt64
        let free: UInt64
        var used: UInt64 { total - min(free, total) }
        var usedPercent: Double? { total > 0 ? Double(used) / Double(total) * 100 : nil }
    }

    /// A sample in the history, in percent.
    struct Point: Equatable, Sendable {
        let date: Date
        let cpu: Double?
        let memory: Double?
        var disk: Double?

        func value(_ metric: Metric) -> Double? {
            switch metric {
            case .cpu: cpu
            case .memory: memory
            case .disk: disk
            }
        }
    }

    enum Metric: String, CaseIterable, Sendable {
        case cpu, memory, disk
        var title: String {
            switch self {
            case .cpu: "CPU"
            case .memory: "Memory"
            case .disk: "Disk"
            }
        }
    }

    nonisolated static let window: TimeInterval = 15 * 60
    nonisolated static let barCount = 60
    nonisolated static var barSpan: TimeInterval { window / Double(barCount) }

    /// How often to sample: 2 s while a sheet or popover shows the stats, 15 s otherwise, 30 s under frugal mode
    /// (`Frugal`: Low Power Mode, Low Data Mode; the phone samples only in the foreground; the Mac's `StatisticsCadence`
    /// keeps 15 s while shown, 60 s otherwise). Every 15 s bar gets a sample, or under frugal mode every other one and
    /// the bar between takes the later sample (`barHold`). What goes over the link is the helper's rate (spec "Stats",
    /// "Low-power mode": `local.power`, sent by `HostSessions.frugalChanged`), not this one.
    nonisolated static func cadence(viewing: Bool, frugal: Bool) -> Duration {
        frugal ? HostTraffic.frugalInterval : viewing ? .seconds(2) : HostTraffic.interval
    }

    /// The longest gap between two samples whose empty bars take the later one (`bars`): Low Power Mode's 30 s cadence
    /// leaves every other bar without a sample of its own, plus the requests' own time.
    nonisolated static let barHold: TimeInterval = 35

    private(set) var sample: Sample?
    private(set) var processes: [Process] = []
    /// The helper cut the process list short.
    private(set) var processesPartial = false
    private(set) var disk: Disk?
    /// Oldest first, the last 15 minutes and a little more.
    private(set) var history: [Point] = []
    /// The current connection has sampled (a helper client is attached, the app is in the foreground and a sample of
    /// this connection is in): the numbers are current. Until a new connection's first sample they stay stale.
    private(set) var live = false
    /// Why the phone is frugal as last read, nil when it is not (the W7 banner).
    private(set) var frugal: Frugal.Reason?
    /// How many stats sheets or popovers show this host now.
    private(set) var viewers: Set<UUID> = []

    /// The app is in the foreground (`HostSessions.setActive`): nothing samples in the background.
    var active = false {
        didSet { if active != oldValue { reschedule() } }
    }

    var viewing: Bool { !viewers.isEmpty }
    var cadence: Duration { Self.cadence(viewing: viewing, frugal: frugal != nil) }
    /// The last sample is not current: the link dropped, the app went to the background or the connection is plain.
    var stale: Bool { !live && sample != nil }

    @ObservationIgnored var now: @MainActor () -> Date = { System.date() }
    @ObservationIgnored var sleep: @Sendable (Duration) async throws -> Void = { try await Task.sleep(for: $0) }
    @ObservationIgnored var readFrugal: @MainActor () -> Frugal.Reason? = { Frugal.reason }
    @ObservationIgnored private var route: UInt64?
    /// This connection's reader of its helper's pushes, and the last sample it put in the history.
    @ObservationIgnored private var reader: Stats.Reader?
    @ObservationIgnored private var received = Stats.Revision()
    @ObservationIgnored private var attached: Date?
    /// This connection's last sample and disks reading.
    @ObservationIgnored private var sampled: Date?
    @ObservationIgnored private var samples = 0
    @ObservationIgnored private var task: Task<Void, Never>?
    /// While viewed: keeps the helper's faster rate (`Stats.viewing`).
    @ObservationIgnored private var viewingTask: Task<Void, Never>?
    @ObservationIgnored private var generation = 0
    /// When the host's own record was last asked for over this connection (`readHistory`).
    @ObservationIgnored private var recorded: Date?

    init() {}

    /// Each connection's route, nil when it goes (a drop, a disconnect, a plain SSH connection).
    func attach(_ route: UInt64?) {
        guard route != self.route else { return }
        self.route = route
        reader = route.map { Stats.Reader(route: $0) }
        received = .init()
        attached = route == nil ? nil : now()
        sampled = nil
        recorded = nil
        samples = 0
        // A new connection's numbers are not in yet.
        if live { live = false }
        reschedule()
    }

    /// A stats view appeared; end it with `endViewing`. The first viewer samples now (unless a sample is under 2 s old)
    /// and every 2 s from then.
    func beginViewing() -> UUID {
        let token = System.uuid()
        viewers.insert(token)
        if viewers.count == 1 {
            recorded = nil
            reschedule()
        }
        return token
    }

    func endViewing(_ token: UUID) {
        guard viewers.remove(token) != nil, viewers.isEmpty else { return }
        reschedule()
    }

    /// Frugal mode changed (`Frugal.changed`).
    func frugalChanged() {
        guard readFrugal() != frugal else { return }
        reschedule()
    }

    /// What an edit that replaced the session keeps: the samples and history.
    func adopt(_ other: HostStatistics) {
        sample = other.sample
        processes = other.processes
        processesPartial = other.processesPartial
        disk = other.disk
        history = other.history
    }

    // MARK: Sampling

    private func reschedule() {
        task?.cancel()
        task = nil
        let previous = viewingTask
        previous?.cancel()
        viewingTask = nil
        generation += 1
        let reading = readFrugal()
        if frugal != reading { frugal = reading }
        guard active, let route else {
            if live { live = false }
            return
        }
        if viewing {
            viewingTask = Task {
                await previous?.value
                guard !Task.isCancelled else { return }
                await Stats.viewing(route: route)
            }
        }
        let generation = generation
        let sleep = sleep
        task = Task { [weak self] in
            while !Task.isCancelled {
                guard let delay = self?.delay(generation) else { return }
                if delay > .zero {
                    do { try await sleep(delay) } catch { return }
                }
                guard let self, self.generation == generation else { return }
                await self.tick(route, generation: generation)
            }
        }
    }

    /// Until the next sample: a cadence after this connection's last one; without one, now for a viewer, else a cadence
    /// after the connection came up (no sample is needed before anything shows it).
    private func delay(_ generation: Int) -> Duration? {
        guard self.generation == generation else { return nil }
        if !viewing { return HostTraffic.wait(every: cadence, from: now()).delay }
        let start = sampled ?? (viewing ? nil : attached)
        guard let start else { return .zero }
        let seconds = Double(cadence.components.seconds) - now().timeIntervalSince(start)
        return seconds > 0 ? .milliseconds(Int((seconds * 1000).rounded(.up))) : .zero
    }

    /// The helper's next push for this connection (any of its sample, processes and disk); a cancelled loop (another
    /// connection, the background, a new cadence) keeps nothing, and only a new sample adds to the history.
    private func tick(_ route: UInt64, generation: Int) async {
        guard let reader else { return }
        let pushed = try? await reader.next()
        // Another connection, a disconnect or the background since: not this connection's any more.
        guard !Task.isCancelled, self.generation == generation, self.route == route else { return }
        let date = now()
        sampled = date
        // Before the sample, whose point in the history says it.
        if let home = pushed?.disk {
            let next = Disk(total: home.total, free: home.available)
            if disk != next { disk = next }
        }
        if let pushed, let sample = pushed.sample,
           received.epoch != pushed.epoch || received.value != (pushed.versions[.sample] ?? 0) {
            received = Stats.Revision(epoch: pushed.epoch, value: pushed.versions[.sample] ?? 0)
            apply(sample, at: date)
            // With a sample that came anyway: every bar's while viewed, else as rarely as the host sends unasked.
            if recorded.map({ date.timeIntervalSince($0) >= Self.barSpan }) ?? true { readHistory(route) }
        }
        if let rows = pushed?.processes {
            // A process's CPU passes 100 % on several cores, but no real one is near a million percent.
            let next = rows.rows.map { Process(id: $0.pid, name: $0.name, cpu: $0.cpu.flatMap { $0.isFinite ? min(max($0, 0), 1e6) : nil }, memory: $0.rss ?? 0) }
            if processes != next { processes = next }
            if processesPartial != rows.truncated { processesPartial = rows.truncated }
        }
    }

    /// The host's own last 15 minutes in place of what was seen of them here. Without an answer (an older helper, a host
    /// that lets nothing run on) the chart keeps the samples seen.
    private func readHistory(_ route: UInt64) {
        recorded = now()
        Task { [weak self] in
            guard let points = try? await Stats.history(route: route), let self, self.route == route else { return }
            self.history = StatisticsHistory.merge(points.map { Point(date: $0.date, cpu: $0.cpu, memory: $0.memory, disk: $0.disk) },
                                                   into: self.history, date: \.date)
        }
    }

    private func apply(_ wire: Api.StatsSample, at date: Date) {
        let cpu = wire.cpu.flatMap { $0.isFinite ? min(100, max(0, $0)) : nil }
        let next = Sample(date: date, cpu: cpu, load: wire.load, memoryUsed: wire.memory?.used,
                          memoryTotal: wire.memory?.total)
        history.append(Point(date: date, cpu: cpu, memory: next.memoryPercent, disk: disk?.usedPercent))
        defer {
            let cutoff = date.addingTimeInterval(-Self.window - 60)
            if let first = history.firstIndex(where: { $0.date >= cutoff }), first > 0 { history.removeFirst(first) }
        }
        samples += 1
        // A connection's first CPU has no interval to measure over: until the next sample the last one stays, stale,
        // rather than a current line without CPU (or an earlier connection's CPU shown as current).
        if cpu == nil, samples == 1, sample?.cpu != nil { return }
        sample = next
        if !live { live = true }
    }

    // MARK: Reading

    /// The chart's bars, oldest first: one per 15 s on a fixed wall-clock grid, so only the newest bar changes as samples
    /// land and the chart steps one bar left every 15 s (the Mac's `HostStatisticsSnapshot.historyBars`). A bar is the
    /// peak of its own samples; one without, between two samples at most `hold` apart, takes the later one (the 15 s
    /// cadence drifts past a bar now and then, Low Power Mode's 30 s skips every other one). Nil is a gap: no sample
    /// (offline, the background).
    func bars(_ metric: Metric, at now: Date, count: Int = HostStatistics.barCount, hold: TimeInterval = HostStatistics.barHold) -> [Double?] {
        Self.bars(history, metric: metric, at: now, count: count, hold: hold)
    }

    nonisolated static func bars(_ history: [Point], metric: Metric, at now: Date, count: Int = barCount,
                                 hold: TimeInterval = barHold) -> [Double?] {
        StatisticsHistory.bars(history, at: now, window: window, count: count, hold: hold,
                               date: { $0.date }, value: { $0.value(metric) })
    }

    /// When bar `index` of `bars(_:at:)` starts.
    nonisolated static func barStart(_ index: Int, at now: Date, count: Int = barCount) -> Date {
        let span = window / Double(count)
        let slot = Int((now.timeIntervalSinceReferenceDate / span).rounded(.down)) - (count - 1) + index
        return Date(timeIntervalSinceReferenceDate: Double(slot) * span)
    }

    /// The highest sample of the last 15 minutes (percent).
    func peak(_ metric: Metric, at now: Date) -> Double? { values(metric, at: now).max() }

    /// The mean of the last 15 minutes' samples (percent).
    func average(_ metric: Metric, at now: Date) -> Double? {
        let values = values(metric, at: now)
        return values.isEmpty ? nil : values.reduce(0, +) / Double(values.count)
    }

    private func values(_ metric: Metric, at now: Date) -> [Double] {
        history.filter { $0.date > now.addingTimeInterval(-Self.window) && $0.date <= now }
            .compactMap { $0.value(metric) }.filter(\.isFinite)
    }

    /// The top processes by memory, else by CPU (nothing is known of a process's disk).
    func top(_ metric: Metric, count: Int = 3) -> [Process] {
        switch metric {
        case .cpu, .disk:
            Array(processes.filter { $0.cpu?.isFinite == true }
                .sorted { ($0.cpu ?? 0, -Int64($0.id)) > ($1.cpu ?? 0, -Int64($1.id)) }.prefix(count))
        case .memory:
            Array(processes.sorted { ($0.memory, -Int64($0.id)) > ($1.memory, -Int64($1.id)) }.prefix(count))
        }
    }

    /// Everything a compact surface shows at once (the watch's host screen): nil before the first sample.
    func summary(at now: Date) -> HostStatsSummary? {
        guard let sample else { return nil }
        return HostStatsSummary(date: sample.date, stale: stale, cpu: sample.cpu, load: sample.load,
                                memoryUsed: sample.memoryUsed, memoryTotal: sample.memoryTotal,
                                diskFree: disk?.free, diskTotal: disk?.total, bars: bars(.cpu, at: now),
                                peak: peak(.cpu, at: now), average: average(.cpu, at: now))
    }

    #if DEBUG
    /// The simulator demo's earlier 15 minutes (`DemoScenario`): a host that has been connected a while.
    func seed(sample: Sample, history: [Point], processes: [Process], disk: Disk?) {
        self.sample = sample
        self.history = history
        self.processes = processes
        self.disk = disk
    }
    #endif
}

/// A host's stats at a glance, from `HostStatistics.summary(at:)`: what the watch's host screen and other compact
/// surfaces draw. Values are bytes and percent; `bars` are the 60 × 15 s CPU bars, nil for a gap.
struct HostStatsSummary: Equatable, Sendable {
    let date: Date
    let stale: Bool
    let cpu: Double?
    let load: Double?
    let memoryUsed: UInt64?
    let memoryTotal: UInt64?
    let diskFree: UInt64?
    let diskTotal: UInt64?
    let bars: [Double?]
    let peak: Double?
    let average: Double?

    var cpuHigh: Bool { HostStatsFormat.cpuHigh(cpu) }
    var memoryHigh: Bool {
        guard let used = memoryUsed, let total = memoryTotal, total > 0 else { return false }
        return HostStatsFormat.memoryHigh(Double(used) / Double(total) * 100)
    }
    var diskHigh: Bool {
        guard let free = diskFree, let total = diskTotal, total > 0 else { return false }
        return HostStatsFormat.diskHigh(Double(total - min(free, total)) / Double(total) * 100)
    }
}

/// The words and numbers of the stats views, in one place for the views and the tests.
enum HostStatsFormat {
    /// A value in red: CPU at 90 % or more, memory over 90 % used, a disk over 80 % used (the Mac's disk warning).
    static func cpuHigh(_ percent: Double?) -> Bool { (percent ?? 0) >= 90 }
    static func memoryHigh(_ percent: Double?) -> Bool { (percent ?? 0) > 90 }
    static func diskHigh(_ percent: Double?) -> Bool { (percent ?? 0) > 80 }

    /// "34" (whole percent), "—" without one.
    static func percent(_ value: Double?) -> String {
        guard let value, value.isFinite else { return "—" }
        // A host's number past any real percentage would trap the conversion.
        return String(Int(min(max(value, -1e9), 1e9).rounded()))
    }

    /// `percent` of `total` bytes, as a whole count: the share clamped to 0-100 and the result to UInt64's range (a
    /// host's peak or total can be any number).
    static func share(_ total: UInt64, percent: Double) -> UInt64 {
        guard percent.isFinite else { return 0 }
        let bytes = Double(total) * min(max(percent, 0), 100) / 100
        return bytes < 0x1p64 ? UInt64(bytes) : .max
    }

    /// Bytes as a number and its unit (binary, as the Mac's stats): "11" "GB", "7.4" "GB", "1.2" "TB", "512" "MB".
    static func size(_ bytes: UInt64?) -> (value: String, unit: String) {
        guard let bytes else { return ("—", "GB") }
        let gib = Double(bytes) / 1_073_741_824
        if gib >= 1000 { return (one(gib / 1024), "TB") }
        if gib < 1 { return (String(Int((gib * 1024).rounded())), "MB") }
        return (gib < 10 ? one(gib) : String(Int(gib.rounded())), "GB")
    }

    /// "2.3 GB".
    static func sizeText(_ bytes: UInt64?) -> String {
        let size = size(bytes)
        return "\(size.value) \(size.unit)"
    }

    /// "2.71 load".
    static func load(_ value: Double?) -> String {
        guard let value, value.isFinite else { return "no load" }
        return String(format: "%.2f load", value)
    }

    /// "peak 82% · avg 31%".
    static func peakLine(peak: Double?, average: Double?) -> String? {
        guard let peak, let average else { return nil }
        return "peak \(percent(peak))% · avg \(percent(average))%"
    }

    /// "2:02 PM".
    static func time(_ date: Date) -> String { date.formatted(date: .omitted, time: .shortened) }

    private static func one(_ value: Double) -> String {
        let text = String(format: "%.1f", value)
        return text.hasSuffix(".0") ? String(text.dropLast(2)) : text
    }
}
