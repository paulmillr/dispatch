import AppKit
import Darwin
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
    var diskUsed: UInt64 { diskTotal - min(diskFree, diskTotal) }
    var memoryPercent: Double { memoryTotal > 0 ? Double(memoryUsed) / Double(memoryTotal) * 100 : 0 }
    var diskPercent: Double { diskTotal > 0 ? Double(diskUsed) / Double(diskTotal) * 100 : 0 }
    var topCPU: [HostProcess] { Array(processes.filter { $0.cpu != nil }.sorted { ($0.cpu ?? 0) > ($1.cpu ?? 0) }.prefix(5)) }
    var topMemory: [HostProcess] { Array(processes.sorted { $0.memory > $1.memory }.prefix(5)) }
    static func bytes(_ bytes: UInt64) -> String { String(format: "%.1f GiB", Double(bytes) / 1_073_741_824) }
    var uptimeText: String { "up \(Int(uptime) / 86400)d \(Int(uptime) / 3600 % 24)h" }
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
/// The helper pushes by time since stats.get (mosh.md:222-234); Stats.viewing sends that command on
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
    private var sampled = false
    private let reader = Stats.Reader()

    mutating func sample(includeStorage: Bool = true, includeProcesses: Bool = true) async throws -> HostSample {
        var value = try await HelperStatistics.sample(reader: reader, includeStorage: includeStorage, includeProcesses: includeProcesses)
        if !sampled {
            value.cpuAvailable = false; value.networkAvailable = false
            sampled = true
        }
        return value
    }
}

@MainActor @Observable
final class HostStats {
    static let shared = HostStats()
    var latest = HostSample()
    var history: [HostSample] = []
    var state = SSHStatisticsStore.State.loading
    var disksStale = true
    @ObservationIgnored private var task: Task<Void, Never>?
    @ObservationIgnored private var disksTask: Task<Void, Never>?
    @ObservationIgnored private var viewingTask: Task<Void, Never>?
    @ObservationIgnored private var retiredViewing: Task<Void, Never>?
    @ObservationIgnored private var retired: Task<Void, Never>?
    @ObservationIgnored private var retiredDisks: Task<Void, Never>?
    @ObservationIgnored private var subscriptions: Set<UUID> = []
    @ObservationIgnored private var generation = System.uuid()
    @ObservationIgnored private var tracksHistoryInBackground = false
    @ObservationIgnored private let worker = HostSamplingWorker()
    @ObservationIgnored private let diskWorker = HostDiskSamplingWorker()
    @ObservationIgnored private let historyExpiry = StatisticsHistoryExpiry()
    @ObservationIgnored private let historyRetention: TimeInterval
    @ObservationIgnored private let backgroundCadence: @MainActor () -> Duration
    @ObservationIgnored private let viewedCadence: @MainActor () -> Duration

    /// Presentation waits with no viewer and with one; neither issues stats.get (StatisticsCadence).
    init(historyRetention: TimeInterval = 3600, backgroundCadence: @escaping @MainActor () -> Duration = { StatisticsCadence.background },
         viewedCadence: @escaping @MainActor () -> Duration = { StatisticsCadence.viewed }) {
        self.historyRetention = historyRetention.isFinite ? min(3600, max(0.001, historyRetention)) : 3600
        self.backgroundCadence = backgroundCadence
        self.viewedCadence = viewedCadence
    }
    private func trimHistory() {
        let cutoff = System.date().addingTimeInterval(-historyRetention)
        history.removeAll { $0.date <= cutoff }
        if history.isEmpty { history = [] }
        // An hour of 1 s samples (StatisticsCadence.viewed) and the one that closes it.
        if history.count > 3601 { history.removeFirst(history.count - 3601) }
        historyExpiry.schedule(at: history.lazy.map(\.date).min()?.addingTimeInterval(historyRetention), grid: historyRetention / 240) { [weak self] in self?.trimHistory() }
    }

    func subscribe() -> UUID {
        let token = System.uuid(), first = subscriptions.isEmpty
        subscriptions.insert(token)
        // The first viewer consumes pushes without a background wait. start() separately starts
        // Stats.viewing, which sends stats.get immediately and every minute (mosh.md:222-234).
        if first, let task {
            task.cancel(); retired = task; self.task = nil
            start(resettingSampler: false)
        } else { start() }
        startDisks()
        return token
    }
    func unsubscribe(_ token: UUID) {
        subscriptions.remove(token)
        if subscriptions.isEmpty {
            viewingTask?.cancel(); retiredViewing = viewingTask ?? retiredViewing; viewingTask = nil
            if tracksHistoryInBackground {
                disksTask?.cancel(); retiredDisks = disksTask ?? retiredDisks; disksTask = nil
                disksStale = true
            } else { stop() }
        }
    }
    /// Keep the rolling chart populated for the app lifetime, even with no views open.
    func startBackgroundHistory() {
        tracksHistoryInBackground = true
        start()
    }
    func start() { start(resettingSampler: true) }
    private func start(resettingSampler: Bool) {
        if !subscriptions.isEmpty, viewingTask == nil {
            let previous = retiredViewing
            retiredViewing = nil
            viewingTask = Task { await previous?.value; guard !Task.isCancelled else { return }; await Stats.viewing() }
        }
        guard task == nil else { return }
        let generation = generation, retired = retired
        self.retired = nil
        task = Task { [weak self, worker] in
            await retired?.value
            if resettingSampler { await worker.reset() }
            while !Task.isCancelled {
                do {
                    let sample = try await worker.sample(includeProcesses: self?.subscriptions.isEmpty == false)
                    guard let self, !Task.isCancelled, self.generation == generation else { return }
                    var value = sample
                    value.diskTotal = latest.diskTotal; value.diskFree = latest.diskFree; value.volumes = latest.volumes
                    latest = value; state = .ready
                    // Keep chart values only, never an hour of process tables.
                    var point = sample; point.processes = []; point.volumes = []; point.cores = []; point.load = []
                    history.append(point)
                    trimHistory()
                } catch {
                    guard let self, !Task.isCancelled, self.generation == generation else { return }
                    state = state == .ready || state == .stale ? .stale : .unavailable
                    var point = HostSample()
                    point.cpuAvailable = false; point.networkAvailable = false
                    point.memoryAvailable = false; point.swapAvailable = false
                    history.append(point)
                    trimHistory()
                }
                guard let self else { return }
                // With a viewer the chart moves every second (2 s in Low Power Mode). Without one the history only
                // pre-fills the chart for the next popover, at the background cadence of this wait.
                let interval: Duration = subscriptions.isEmpty ? backgroundCadence() : viewedCadence()
                do { try await System.sleep(every: interval, "sample") } catch { return }
            }
        }
        if !subscriptions.isEmpty { startDisks() }
    }
    private func startDisks() {
        guard disksTask == nil else { return }
        let generation = generation, retiredDisks = retiredDisks
        self.retiredDisks = nil
        disksTask = Task { [weak self, diskWorker] in
            await retiredDisks?.value
            while !Task.isCancelled {
                do {
                    let sample = try await diskWorker.sample()
                    guard let self, !Task.isCancelled, self.generation == generation else { return }
                    latest.diskTotal = sample.diskTotal; latest.diskFree = sample.diskFree; latest.volumes = sample.volumes
                    disksStale = sample.diskTotal == 0
                } catch {
                    guard let self, !Task.isCancelled, self.generation == generation else { return }
                    disksStale = true
                }
                do { try await System.sleep(every: .seconds(15), "disks") } catch { return }
            }
        }
    }
    func stop() {
        tracksHistoryInBackground = false
        generation = System.uuid()
        task?.cancel(); retired = task ?? retired; task = nil
        disksTask?.cancel(); retiredDisks = disksTask ?? retiredDisks; disksTask = nil
        viewingTask?.cancel(); retiredViewing = viewingTask ?? retiredViewing; viewingTask = nil
        if state == .ready { state = .stale }
        disksStale = true
        trimHistory()
    }
    func close() async {
        stop()
        let expiry = historyExpiry.stop()
        await retiredViewing?.value
        for task in [retired, retiredDisks, expiry] { await task?.value }
    }
}

/// Expiry only removes chart points; it cannot sample or own any connection.
/// One sleeping timer per history is rescheduled only when its oldest point
/// changes, and disappears once the history is empty. Last samples are separate.
@MainActor
final class StatisticsHistoryExpiry {
    private var deadline: Date?
    private var task: Task<Void, Never>?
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
private actor HostSamplingWorker {
    var sampler = HostSampler()
    func reset() { sampler = HostSampler() }
    func sample(includeProcesses: Bool) async throws -> HostSample {
        // HostStats waits for its retired sampler before resetting or starting another loop.
        var value = sampler
        defer { sampler = value }
        return try await value.sample(includeStorage: false, includeProcesses: includeProcesses)
    }
}
private actor HostDiskSamplingWorker {
    private let reader = Stats.Reader()
    func sample() async throws -> HostSample {
        try await HelperStatistics.storage(reader: reader)
    }
}
