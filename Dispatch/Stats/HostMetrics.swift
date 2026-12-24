import AppKit
import DispatchCore
import Observation

struct HostProcess: Identifiable, Codable, Sendable {
    let id: Int
    let name: String
    let cpu: Double?
    let memory: UInt64
}
struct HostVolume: Codable, Sendable {
    let path: String
    let total: UInt64
    let free: UInt64
}
struct HostSample: Codable, Sendable {
    var date = System.date()
    var cpuAvailable = true
    var networkAvailable = true
    var memoryAvailable = true
    var swapAvailable = true
    var cpu: Double = 0
    var cores: [Double] = []
    var load: [Double] = []
    var memoryUsed: UInt64 = 0
    var memoryTotal: UInt64 = 0
    var swapUsed: UInt64 = 0
    var diskTotal: UInt64 = 0
    var diskFree: UInt64 = 0
    var processes: [HostProcess] = []
    var processesPartial = false
    var volumes: [HostVolume] = []
    var receivedPerSecond: Double = 0
    var sentPerSecond: Double = 0
    var uptime: Double = 0
    var memoryPercent: Double { memoryTotal > 0 ? Double(memoryUsed) / Double(memoryTotal) * 100 : 0 }
    /// What the chart keeps of it.
    var point: HostStatisticsSnapshot.Point {
        .init(date: date, cpu: cpuAvailable ? cpu : nil, memoryPercent: memoryAvailable ? memoryPercent : nil,
              diskPercent: diskTotal > 0 ? Double(diskTotal - min(diskFree, diskTotal)) / Double(diskTotal) * 100 : nil)
    }
}

/// Whether the user can see Dispatch: it is the active app and one of its windows is on screen, not wholly covered.
/// Background work that only feeds what a window shows slows down otherwise. Without an application (a tool), shown.
@MainActor
enum AppPresence {
    static var shown: Bool {
        guard let app = NSApp else { return true }
        return app.isActive && app.windows.contains { $0.isVisible && $0.occlusionState.contains(.visible) }
    }
}

/// Presentation waits between pushed values, not helper requests or the helper's sampling cadence.
/// The helper pushes by time since stats.get (spec "Stats"); Stats.viewing sends that command on
/// opening a stats surface and once a minute while open. Readers only consume its newest notifications.
/// These waits coalesce chart updates; the 15 s chart grid and history expiry do not change the push rate.
enum StatisticsCadence {
    static func background(shown: Bool, lowPower: Bool) -> Duration { shown && !lowPower ? .seconds(15) : .seconds(60) }
    @MainActor static var background: Duration {
        background(shown: AppPresence.shown, lowPower: ProcessInfo.processInfo.isLowPowerModeEnabled)
    }
    /// Presentation updates while viewed: 1 s on the adapter, 2 s otherwise. Reading the next
    /// pushed value neither asks the helper to sample nor changes the independent stats.get keepalive.
    static func viewed(adapter: Bool = true, lowPower: Bool) -> Duration { adapter && !lowPower ? .seconds(1) : .seconds(2) }
    @MainActor static var viewed: Duration {
        viewed(adapter: MotionRate.adapter, lowPower: ProcessInfo.processInfo.isLowPowerModeEnabled)
    }
}

/// This Mac's counters from the helper's pushed stats notifications.
struct HostSampler: Sendable {
    private let reader = Stats.Reader()

    func sample(includeStorage: Bool = true, includeProcesses: Bool = true) async throws -> HostSample {
        Stats.host(try await reader.next(), storage: includeStorage, processes: includeProcesses)
    }
}

@MainActor @Observable
final class HostStats {
    static let shared = HostStats()
    var latest = HostSample()
    var history: [HostStatisticsSnapshot.Point] = []
    var state = HostStatisticsSnapshot.State.loading
    var disksStale = true
    @ObservationIgnored private var task: Task<Void, Never>?
    @ObservationIgnored private var viewingTask: Task<Void, Never>?
    @ObservationIgnored private var detailTask: Task<Void, Never>?
    @ObservationIgnored private var retiredViewing: Task<Void, Never>?
    @ObservationIgnored private var retiredDetail: Task<Void, Never>?
    @ObservationIgnored private var retired: Task<Void, Never>?
    @ObservationIgnored private var subscriptions: Set<UUID> = []
    @ObservationIgnored private var generation = System.uuid()
    @ObservationIgnored private var tracksHistoryInBackground = false
    @ObservationIgnored private var reader = Stats.Reader(topic: .sample)
    @ObservationIgnored private let historyExpiry = StatisticsHistoryExpiry()
    @ObservationIgnored private let historyRetention: TimeInterval
    @ObservationIgnored private let backgroundCadence: @MainActor () -> Duration
    @ObservationIgnored private let viewedCadence: @MainActor () -> Duration

    /// Presentation waits with no viewer and with one; neither issues stats.get (StatisticsCadence).
    init(historyRetention: TimeInterval = 3600, backgroundCadence: @escaping @MainActor () -> Duration = { StatisticsCadence.background },
         viewedCadence: @escaping @MainActor () -> Duration = { StatisticsCadence.viewed }) {
        self.historyRetention = StatisticsHistoryExpiry.clampedRetention(historyRetention)
        self.backgroundCadence = backgroundCadence
        self.viewedCadence = viewedCadence
    }
    private func trimHistory() {
        // An hour of 1 s samples (StatisticsCadence.viewed) and the one that closes it.
        historyExpiry.trim(&history, retention: historyRetention, limit: 3601, date: \.date) { [weak self] in self?.trimHistory() }
    }
    private var samplingInterval: Duration { subscriptions.isEmpty ? backgroundCadence() : viewedCadence() }

    func subscribe() -> UUID {
        let token = System.uuid(), first = subscriptions.isEmpty
        subscriptions.insert(token)
        // The first viewer consumes pushes without a background wait. start() separately starts
        // Stats.viewing, which sends stats.get immediately and every minute (spec "Stats").
        if first, let task {
            task.cancel(); retired = task; self.task = nil
            start(resettingReader: false)
        } else { start() }
        return token
    }
    func unsubscribe(_ token: UUID) {
        subscriptions.remove(token)
        if subscriptions.isEmpty {
            viewingTask?.cancel(); retiredViewing = viewingTask ?? retiredViewing; viewingTask = nil
            detailTask?.cancel(); retiredDetail = detailTask ?? retiredDetail; detailTask = nil
            disksStale = true
            if !tracksHistoryInBackground { stop() }
        }
    }
    /// The 15 minutes this Mac recorded itself, also while Dispatch was not running (`HostStatisticsStore.readHistory`).
    func readHistory() async {
        guard let recorded = try? await Stats.history(route: 0), !Task.isCancelled else { return }
        history = StatisticsHistory.merge(recorded.map(HostStatisticsSnapshot.Point.init), into: history, date: \.date)
        trimHistory()
    }
    /// Keep the newest numbers at hand for the app lifetime, even with no views open.
    func startBackgroundHistory() {
        tracksHistoryInBackground = true
        start()
    }
    func start() { start(resettingReader: true) }
    private func start(resettingReader: Bool) {
        if !subscriptions.isEmpty, viewingTask == nil {
            let previous = retiredViewing
            retiredViewing = nil
            viewingTask = Task { await previous?.value; guard !Task.isCancelled else { return }; await Stats.viewing() }
        }
        // Hydrate cached disk/process pushes immediately on popover open and track subsequent disk/process pushes
        // independently so a slow or hung `stats.disks` worker never stalls sample/history updates.
        if !subscriptions.isEmpty, detailTask == nil {
            let previous = retiredDetail, generation = generation
            retiredDetail = nil
            detailTask = Task { [weak self] in
                await previous?.value
                let details = Stats.Reader(topic: .all)
                while !Task.isCancelled {
                    do {
                        let pushed = try await details.next()
                        guard let self, !Task.isCancelled, self.generation == generation, !self.subscriptions.isEmpty else { return }
                        var updated = self.latest
                        if pushed.disk != nil {
                            let sampled = Stats.host(pushed, storage: true, processes: false)
                            updated.diskTotal = sampled.diskTotal
                            updated.diskFree = sampled.diskFree
                            updated.volumes = sampled.volumes
                            self.disksStale = sampled.diskTotal == 0
                        }
                        if let p = pushed.processes {
                            updated.processes = Stats.processes(p)
                            updated.processesPartial = p.truncated
                        }
                        self.latest = updated
                    } catch { return }
                }
            }
        }
        guard task == nil else { return }
        let generation = generation, retired = retired
        self.retired = nil
        let reader = resettingReader ? Stats.Reader(topic: .sample) : self.reader
        self.reader = reader
        task = Task { [weak self] in
            await retired?.value
            while !Task.isCancelled {
                do {
                    let pushed = try await reader.next()
                    guard let self, !Task.isCancelled, self.generation == generation else { return }
                    let viewed = !subscriptions.isEmpty
                    var value = Stats.host(pushed, storage: viewed, processes: viewed)
                    if viewed {
                        if pushed.disk != nil {
                            disksStale = value.diskTotal == 0
                        } else {
                            value.diskTotal = latest.diskTotal; value.diskFree = latest.diskFree; value.volumes = latest.volumes
                        }
                        if pushed.processes == nil {
                            value.processes = latest.processes; value.processesPartial = latest.processesPartial
                        }
                    } else {
                        value.diskTotal = latest.diskTotal; value.diskFree = latest.diskFree; value.volumes = latest.volumes
                    }
                    latest = value; state = .ready
                    history.append(value.point)
                    trimHistory()
                } catch {
                    guard let self, !Task.isCancelled, self.generation == generation else { return }
                    state = state == .ready || state == .stale ? .stale : .unavailable
                    disksStale = true
                    history.append(.init(date: System.date()))
                    trimHistory()
                }
                // With a viewer the chart moves every second (2 s in Low Power Mode). Without one the numbers are only kept
                // at hand for the next popover, at the background cadence of this wait.
                guard let interval = self?.samplingInterval else { return }
                do { try await System.sleep(every: interval, "sample") } catch { return }
            }
        }
    }
    func stop() {
        tracksHistoryInBackground = false
        generation = System.uuid()
        task?.cancel(); retired = task ?? retired; task = nil
        viewingTask?.cancel(); retiredViewing = viewingTask ?? retiredViewing; viewingTask = nil
        detailTask?.cancel(); retiredDetail = detailTask ?? retiredDetail; detailTask = nil
        if state == .ready { state = .stale }
        disksStale = true
        trimHistory()
    }
    func close() async {
        stop()
        let expiry = historyExpiry.stop()
        await retiredViewing?.value
        await retiredDetail?.value
        for task in [retired, expiry] { await task?.value }
    }
}

/// Expiry only removes chart points; it cannot sample or own any connection.
/// One sleeping timer per history is rescheduled only when its oldest point
/// changes, and disappears once the history is empty. Last samples are separate.
@MainActor
final class StatisticsHistoryExpiry {
    private var deadline: Date?
    private var task: Task<Void, Never>?

    nonisolated static func clampedRetention(_ retention: TimeInterval) -> TimeInterval {
        retention.isFinite ? min(3600, max(0.001, retention)) : 3600
    }

    func trim<T>(_ history: inout [T], retention: TimeInterval, limit: Int, date: (T) -> Date,
                 onExpire: @escaping @MainActor () -> Void) {
        let cutoff = System.date().addingTimeInterval(-retention)
        history.removeAll { date($0) <= cutoff }
        if history.isEmpty { history = [] }
        if history.count > limit { history.removeFirst(history.count - limit) }
        schedule(at: history.lazy.map(date).min()?.addingTimeInterval(retention), grid: retention / 240, action: onExpire)
    }

    func schedule(at date: Date?, grid: TimeInterval = 0, action: @escaping @MainActor () -> Void) {
        guard date != deadline else { return }
        let previous = task
        previous?.cancel(); deadline = date
        task = Task { [weak self] in
            await previous?.value
            guard let date else { return }
            do { try await System.sleep(for: .seconds(max(0, date.timeIntervalSinceNow)), on: .seconds(max(0, grid)), "schedule") }
            catch { return }
            guard !Task.isCancelled, let self else { return }
            deadline = nil; task = nil
            action()
        }
    }
    func stop() -> Task<Void, Never>? {
        let previous = task
        previous?.cancel(); task = nil; deadline = nil
        return previous
    }
    deinit { task?.cancel() }
}
