import DispatchCore
import DispatchWire
import os
import XCTest
@testable import DispatchApp

@MainActor
final class HostStatisticsStoreTests: RecordedCase {
    private final class Provider: SSHStatisticsSampling {
        let id = SSHConnectionID()
        let host = "remote-host"
        let uid: UInt32 = 1000
        let supportsStatistics = true
        let scope: HostIntegrationScope
        var samples = 0
        init(account: String = "alice", destination: String = "build") {
            scope = HostIntegrationScope(executable: "/usr/bin/ssh", destination: destination, configuration: "hostname host\nuser \(account)\n")!
        }
        func measuredSample() async throws -> SSHStatisticsSample? {
            samples += 1
            return SSHStatisticsSample(date: System.date(), counters: .init(memoryTotal: 100, memoryUsed: 42, uptime: 123))
        }
        func disks() async throws -> [SSHStatisticsDisk] {
            [.init(paths: ["/", "/home/alice"], identity: "same-fs", total: 1000, free: 900)]
        }
    }

    func testUnknownRemoteNeverInheritsLocalMachineValues() async throws {
        let remote = SSHStatisticsStore(), provider = Provider()
        let host = HostID.authenticated("machine")
        let key = try XCTUnwrap(remote.register(provider, grant: .init(profile: .statistics), hostID: host))
        let store = HostStatisticsStore(local: HostStats(), remote: remote)
        let unknown = store.snapshot(.ssh(key))
        XCTAssertEqual(unknown.host, "remote-host")
        XCTAssertEqual(unknown.account, "alice")
        XCTAssertEqual(unknown.state, .loading)
        XCTAssertNil(unknown.memoryTotal); XCTAssertNil(unknown.uptime); XCTAssertNil(unknown.cpu)
        XCTAssertNil(unknown.receivedPerSecond); XCTAssertNil(unknown.processes); XCTAssertNil(unknown.volumes)
        let token = try XCTUnwrap(store.subscribe(.ssh(key)))
        defer { AppReplay.retire { store.unsubscribe(token) } }
        try await TestSupport.pause(for: .milliseconds(30))
        let value = store.snapshot(.ssh(key))
        XCTAssertEqual(value.memoryPercent, 42)
        XCTAssertEqual(value.uptime, 123)
        XCTAssertNil(value.cpu); XCTAssertNil(value.receivedPerSecond)
        XCTAssertEqual(value.volumes?.count, 1)
        XCTAssertEqual(value.volumes?.first?.path, "/ · /home/alice")
    }

    func testHostGroupingDoesNotMergeAccountsOrAuthorizationAndPrefersCurrentTerminal() throws {
        let remote = SSHStatisticsStore(), store = HostStatisticsStore(local: HostStats(), remote: remote)
        let a = Provider(), b = Provider(account: "bob"), alias = Provider(destination: "other-alias")
        let host = HostID.authenticated("shared-display-machine")
        let alice = try XCTUnwrap(remote.register(a, grant: .init(profile: .statistics), hostID: host))
        let bob = try XCTUnwrap(remote.register(b, grant: .init(profile: .statistics), hostID: host))
        let other = try XCTUnwrap(remote.register(alias, grant: .init(profile: .statistics), hostID: host))
        XCTAssertEqual(remote.keys(for: host).count, 3)
        XCTAssertNotEqual(alice, bob); XCTAssertNotEqual(alice, other)
        XCTAssertEqual(store.source(host: host, preferred: b.id), .ssh(bob))
        XCTAssertEqual(store.source(host: host, preferred: b.id, selected: alice), .ssh(alice))
        XCTAssertEqual(store.source(host: .local, preferred: b.id), .local)
        let different = HostID.authenticated("unrelated")
        XCTAssertEqual(store.source(host: different, preferred: b.id, selected: alice), .unavailable(different))
        XCTAssertEqual(a.samples + b.samples + alias.samples, 0)
    }

    func testDefaultSourceUsesAvailableConnectionsBeforeRetainedHistory() throws {
        let remote = SSHStatisticsStore(), store = HostStatisticsStore(local: HostStats(), remote: remote)
        defer { AppReplay.retire { remote.reset() } }
        let host = HostID.authenticated("shared-machine"), a = Provider(destination: "a"), b = Provider(destination: "b")
        let first = try XCTUnwrap(remote.register(a, grant: .init(profile: .statistics), hostID: host))
        let second = try XCTUnwrap(remote.register(b, grant: .init(profile: .statistics), hostID: host))
        var sources = [store.source(host: host)]
        remote.remove(a.id)
        sources += [store.source(host: host), store.source(host: host, preferred: b.id),
                    store.source(host: host, preferred: b.id, selected: first)]
        try XCTUnwrap(remote.series[second]).failed.insert(b.id)
        sources.append(store.source(host: host))
        remote.register(b, grant: .init(profile: .statistics), hostID: host)
        sources.append(store.source(host: host))
        remote.remove(b.id)
        sources.append(store.source(host: host))
        XCTAssertEqual(sources, [.ssh(first), .ssh(second), .ssh(second), .ssh(first),
                                 .ssh(first), .ssh(second), .ssh(first)])
    }

    func testUnsubscribeKeepsSamplingAndOnlyDisconnectCreatesGap() async throws {
        let remote = SSHStatisticsStore(interval: .milliseconds(10), backgroundInterval: .milliseconds(20)), provider = Provider()
        let key = try XCTUnwrap(remote.register(provider, grant: .init(profile: .statistics)))
        let store = HostStatisticsStore(local: HostStats(), remote: remote)
        let token = try XCTUnwrap(store.subscribe(.ssh(key)))
        try await TestSupport.pause(for: .milliseconds(30))
        store.unsubscribe(token)
        let count = provider.samples
        try await TestSupport.eventually { provider.samples > count }
        XCTAssertEqual(store.snapshot(.ssh(key)).state, .ready)
        XCTAssertNotNil(store.snapshot(.ssh(key)).history.last?.memoryPercent)
        remote.remove(provider.id)
        let value = store.snapshot(.ssh(key))
        XCTAssertEqual(value.state, .stale); XCTAssertEqual(value.memoryPercent, 42)
        XCTAssertNil(value.history.last?.memoryPercent)
        XCTAssertTrue(value.disksStale)
    }

    func testChartBarsStayOnAFixedGridAndHoldOnlyEmptyBars() {
        // A minute boundary (60 000 × 15 s), plus 7 s into the newest bar.
        let base = Date(timeIntervalSinceReferenceDate: 900_000), now = base.addingTimeInterval(7)
        var snapshot = HostStatisticsSnapshot(host: "local", account: nil, remote: false, state: .ready, date: now)
        // Every 5 s: each bar's peak is its own samples'.
        snapshot.history = stride(from: -60.0, through: 5, by: 5).map { .init(date: base.addingTimeInterval($0), cpu: 50 + $0) }
        let bars = snapshot.historyBars(.cpu, at: now)
        XCTAssertEqual(Array(bars.suffix(6)), [nil, 0, 15, 30, 45, 55])
        // The clock moving inside the newest bar changes no bar; crossing into the next shifts them all by one.
        XCTAssertEqual(snapshot.historyBars(.cpu, at: now.addingTimeInterval(6)), bars)
        XCTAssertEqual(Array(snapshot.historyBars(.cpu, at: now.addingTimeInterval(8)).suffix(6)), [0, 15, 30, 45, 55, nil])
        // A 15 s cadence drifting past a bar, or the 60 s cadence while Dispatch is not shown: the missed bars take
        // the next sample. A gap past 65 s, a failed sample between them or a non-finite value leaves bars empty.
        func last(_ count: Int, _ points: [(TimeInterval, Double?)]) -> [Double?] {
            snapshot.history = points.map { .init(date: base.addingTimeInterval($0.0), cpu: $0.1) }
            return Array(snapshot.historyBars(.cpu, at: now).suffix(count))
        }
        XCTAssertEqual(last(4, [(-31, 60), (-14, 70)]), [60, 70, 70, nil])
        XCTAssertEqual(last(7, [(-76, 60), (-14, 70)]), [60, 70, 70, 70, 70, 70, nil])
        XCTAssertEqual(last(7, [(-81, 60), (-14, 70)]), [60, nil, nil, nil, nil, 70, nil])
        XCTAssertEqual(last(4, [(-31, 60), (-22, nil), (-14, 70), (1, .infinity)]), [60, nil, 70, nil])
    }

    func testAllHistoryAppendPathsAreBounded() {
        let entry = SSHStatisticsStore.Series(scope: Provider().scope)
        let now = System.date()
        entry.append(.init(date: now.addingTimeInterval(-3601), cpu: 12))
        entry.append(.init(date: now, cpu: 13))
        XCTAssertEqual(entry.history.count, 1)
        for _ in 0..<2000 { entry.append(.init(date: now)) }
        XCTAssertEqual(entry.history.count, 1801)
        XCTAssertNil(entry.history.last?.cpu)
    }

    func testInactiveHistoryExpiresWithoutSamplingAndPreservesLastStaleSample() async throws {
        let remote = SSHStatisticsStore(interval: .milliseconds(10), historyRetention: 0.05), provider = Provider()
        let key = try XCTUnwrap(remote.register(provider, grant: .init(profile: .statistics)))
        let token = try XCTUnwrap(remote.subscribe(key))
        try await TestSupport.eventually { provider.samples > 0 }
        remote.unsubscribe(token, from: key); remote.remove(provider.id)
        let entry = try XCTUnwrap(remote.series[key]), sampled = provider.samples
        XCTAssertFalse(entry.history.isEmpty)
        try await TestSupport.eventually(timeout: .seconds(1)) { entry.history.isEmpty }
        XCTAssertEqual(entry.history.capacity, 0, "Expired chart points must release their backing storage")
        XCTAssertEqual(provider.samples, sampled, "History expiry must not poll or reopen SSH")
        XCTAssertEqual(entry.state, .stale)
        XCTAssertEqual(entry.latest?.counters.memoryUsed, 42)
        let local = HostStats(historyRetention: 0.025)
        local.latest.memoryTotal = 100; local.latest.memoryUsed = 42; local.state = .ready
        local.history = [local.latest.point]; local.stop()
        try await TestSupport.eventually(timeout: .seconds(1)) { local.history.isEmpty }
        XCTAssertEqual(local.history.capacity, 0)
        XCTAssertEqual(local.latest.memoryUsed, 42); XCTAssertEqual(local.state, .stale)
    }

    func testLocalBackgroundHistoryContinuesAfterLastViewerCloses() async throws {
        let local = HostStats()
        defer { AppReplay.retire { local.stop() } }
        local.startBackgroundHistory()
        try await TestSupport.eventually { !local.history.isEmpty }
        XCTAssertTrue(local.latest.processes.isEmpty)
        XCTAssertTrue(local.disksStale)
        // The view takes its sample (which its stats.get asked for) before it closes: unviewed, the helper pushes at its
        // slow rate, which background history only reads (spec "Stats").
        let viewer = local.subscribe()
        try await TestSupport.eventually { !local.latest.processes.isEmpty }
        local.unsubscribe(viewer)
        let count = local.history.count
        try await TestSupport.eventually(timeout: .seconds(8)) { local.history.count > count }
        XCTAssertEqual(local.state, .ready)
        XCTAssertTrue(local.latest.cpuAvailable, "Opening and closing a view must not reset the CPU baseline")
        XCTAssertTrue(local.latest.processes.isEmpty)
        local.stop()
        XCTAssertEqual(local.state, .stale)
        let stoppedCount = local.history.count
        try await TestSupport.pause(for: .milliseconds(100))
        XCTAssertEqual(local.history.count, stoppedCount)
    }

    func testLocalFirstRatesAreUnknownAndMemoryIsExplicitlyCollected() async throws {
        let initial = Stats.host(Stats.Pushed(sample: Api.StatsSample(memoryTotal: 100, memoryUsed: 42)), storage: false, processes: false)
        XCTAssertFalse(initial.cpuAvailable); XCTAssertFalse(initial.networkAvailable)
        XCTAssertTrue(initial.memoryAvailable); XCTAssertEqual(initial.memoryTotal, 100)
        let sampler = HostSampler()
        let value = try await sampler.sample(includeStorage: false)
        XCTAssertGreaterThan(value.memoryTotal, 0)
        XCTAssertEqual(HostSample().memoryTotal, 0)
        XCTAssertEqual(HostSample().uptime, 0)
    }
}

extension HostStatisticsStoreTests {
    func testRemoteProcessSortingUnknownCPUAndPartialSnapshot() throws {
        let remote = SSHStatisticsStore(), provider = Provider()
        let key = try XCTUnwrap(remote.register(provider, grant: .init(profile: .statistics)))
        let entry = try XCTUnwrap(remote.series[key])
        entry.processes = [
            .init(id: 7, name: "memory first", cpu: nil, memory: 900),
            .init(id: 8, name: "cpu first", cpu: 250, memory: 100),
            .init(id: 9, name: "second", cpu: 20, memory: 200),
        ]
        entry.processesPartial = true; entry.state = .stale
        let snapshot = HostStatisticsStore(local: HostStats(), remote: remote).snapshot(.ssh(key))
        XCTAssertEqual(snapshot.topCPU.map(\.id), [8, 9])
        XCTAssertEqual(snapshot.topMemory.map(\.id), [7, 9, 8])
        XCTAssertTrue(snapshot.processesPartial); XCTAssertEqual(snapshot.state, .stale)
        XCTAssertTrue(snapshot.history.isEmpty)
    }

    func testLocalPartialProcessListSaysSoLikeARemoteOne() {
        // This Mac's list comes from the same helper rows, with the same 4096-row budget.
        let local = HostStats()
        var sample = HostSample()
        sample.processes = [.init(id: 7, name: "worker", cpu: 12.5, memory: 4096)]
        sample.processesPartial = true
        local.latest = sample; local.state = .ready
        let snapshot = HostStatisticsStore(local: local, remote: SSHStatisticsStore()).snapshot(.local)
        XCTAssertEqual(snapshot.processes?.map(\.id), [7])
        XCTAssertTrue(snapshot.processesPartial)
    }
}

// At the end of the file: replays mark test steps by source line, so lines added above a recorded step stall it.
extension HostStatisticsStoreTests {
    /// The local background wait is up to a minute: the first viewer must not wait for it, nor lose the CPU baseline.
    /// Upstream's, 2dc162c9 DispatchTests/HostStatisticsStoreTests.swift:240-257 (spec "Stats": opening stats sends
    /// current stats immediately).
    func testLocalFirstViewerSamplesAtOnceDuringALongBackgroundWait() async throws {
        let local = HostStats(backgroundCadence: { .seconds(3600) })
        defer { AppReplay.retire { local.stop() } }
        local.startBackgroundHistory()
        try await TestSupport.eventually { local.history.count == 1 }
        XCTAssertTrue(local.latest.processes.isEmpty)
        try await TestSupport.pause(for: .milliseconds(100))
        XCTAssertEqual(local.history.count, 1, "The background wait is the cadence's")
        let viewer = local.subscribe()
        try await TestSupport.eventually(timeout: .seconds(5)) { local.history.count >= 2 && !local.latest.processes.isEmpty }
        XCTAssertTrue(local.latest.cpuAvailable, "Waking the sampler keeps its baseline")
        local.unsubscribe(viewer)
        XCTAssertTrue(local.disksStale)
    }

    /// Upstream testThisMacIsSampledEverySecondOnlyOnTheAdapter, on the spec's rule (spec "Stats": 1 s while
    /// viewed; low-power mode halves the rate) instead of upstream's power-adapter split.
    func testViewedStatisticsSampleEverySecondUnlessLowPower() {
        XCTAssertEqual(StatisticsCadence.viewed(lowPower: false), .seconds(1))
        XCTAssertEqual(StatisticsCadence.viewed(lowPower: true), .seconds(2))
    }

    /// This Mac's stats.get asks so far (DEBUG's record of the app's calls).
    private static func statsGets() -> Int {
        AppHelper.asked.withLock { $0.filter { if case .stats(.get) = $0.command { return $0.route == 0 }; return false }.count }
    }

    /// Only an open stats view asks for the helper's faster rate (spec "Stats"); the chart's history
    /// reads what the helper pushes on its own, as upstream's background sampling skips what only a viewer needs
    /// (upstream HostTrafficTests.testOnlyAViewerAsksForTheProcessList).
    func testBackgroundStatsReadsDoNotAskForTheFasterRate() async throws {
        let before = Self.statsGets()
        let local = HostStats()
        defer { AppReplay.retire { local.stop() } }
        local.startBackgroundHistory()
        try await TestSupport.eventually { !local.history.isEmpty }
        XCTAssertEqual(Self.statsGets(), before, "Background history reads pushes without asking")
        let viewer = local.subscribe()
        try await TestSupport.eventually { Self.statsGets() == before + 1 }
        local.unsubscribe(viewer)
        try await TestSupport.pause(for: .milliseconds(100))
        XCTAssertEqual(Self.statsGets(), before + 1, "A closed view asks no more")
    }

    /// A stats view asks at once, then once a minute to keep the rate (spec "Stats"), until it closes.
    func testAStatsViewAsksAtOnceThenEveryMinuteUntilItCloses() async throws {
        let before = Self.statsGets()
        let waits = OSAllocatedUnfairLock(initialState: [Duration]())
        // The second wait ends the view.
        await Stats.viewing(sleep: { duration in
            let count = waits.withLock { $0.append(duration); return $0.count }
            if count > 1 { throw CancellationError() }
        })
        XCTAssertEqual(Self.statsGets(), before + 2)
        XCTAssertEqual(waits.withLock { $0 }, [.seconds(60), .seconds(60)])
    }
}

extension HostStatisticsStoreTests {
    func testStatisticsWaitsEndOnTheSharedClock() {
        func tick(_ now: Double, _ minimum: Double, _ grid: Double) -> Duration {
            System.tick(after: .milliseconds(Int(now * 1000)), minimum: .milliseconds(Int(minimum * 1000)),
                        grid: .milliseconds(Int(grid * 1000)))
        }
        // A 2 s loop that sampled late (0.3 s, 4.9 s) still wakes on the grid's next even second; one just past a tick
        // skips the tick less than half an interval away.
        XCTAssertEqual(tick(0.3, 1, 2), .seconds(2))
        XCTAssertEqual(tick(4.9, 1, 2), .seconds(6))
        XCTAssertEqual(tick(1.2, 1, 2), .seconds(4))
        XCTAssertEqual(tick(0, 1, 2), .seconds(2))
        // Loops of different hosts that drifted apart wake together, and a 60 s probe on a 15 s and a 2 s sample's tick.
        XCTAssertEqual(tick(13.1, 7.5, 15), tick(14.6, 7.5, 15))
        XCTAssertEqual(tick(50, 30, 60), .seconds(120))
        XCTAssertEqual(tick(112.4, 7.5, 15), .seconds(120))
        XCTAssertEqual(tick(118.5, 1, 2), .seconds(120))
        // Chart expiry: a point that expires off the grid goes at the next 15 s tick, at most one tick late.
        XCTAssertEqual(tick(100, 3.2, 15), .seconds(105))
        XCTAssertEqual(tick(0, 0, 0.0002), .zero)
    }

    func testThisMacIsSampledEverySecondOnlyOnTheAdapter() {
        XCTAssertEqual(StatisticsCadence.viewed(adapter: true, lowPower: false), .seconds(1))
        XCTAssertEqual(StatisticsCadence.viewed(adapter: false, lowPower: false), .seconds(2))
        XCTAssertEqual(StatisticsCadence.viewed(adapter: true, lowPower: true), .seconds(2))
        // The 1 s ticks are a subset of every other stats grid (2 s hosts, 15 s background, 60 s probes).
        XCTAssertEqual(System.tick(after: .seconds(117.4), minimum: .milliseconds(500), grid: .seconds(1)), .seconds(118))
    }
}

extension HostStatisticsStoreTests {
    private final class Recording: SSHStatisticsSampling {
        let id = SSHConnectionID(), host = "remote-host", uid: UInt32 = 1000, supportsStatistics = true
        let scope = HostIntegrationScope(executable: "/usr/bin/ssh", destination: "build", configuration: "hostname host\nuser alice\n")!
        var points: [Stats.Recorded]?
        func measuredSample() async throws -> SSHStatisticsSample? { nil }
        func disks() async throws -> [SSHStatisticsDisk] { [] }
        func history() async throws -> [Stats.Recorded] {
            guard let points else { throw ShownFailure("no recorder") }
            return points
        }
    }

    /// The host's own record fills the chart from its first draw, with all three numbers; what this app saw since stays,
    /// and a host without a recorder leaves the chart as it was.
    func testTheHostsOwnRecordFillsTheChart() async throws {
        let remote = SSHStatisticsStore(backgroundInterval: .seconds(3600)), store = HostStatisticsStore(local: HostStats(), remote: remote)
        defer { AppReplay.retire { remote.reset() } }
        let provider = Recording()
        let key = try XCTUnwrap(remote.register(provider, grant: .init(profile: .statistics)))
        let entry = try XCTUnwrap(remote.series[key]), now = System.date()
        entry.stop()
        entry.history = [.init(date: now.addingTimeInterval(-40), cpu: 99), .init(date: now, cpu: 7)]
        await store.readHistory(.ssh(key))
        XCTAssertEqual(entry.history.map(\.cpu), [99, 7], "no recorder there")
        provider.points = (0..<60).map { .init(date: now.addingTimeInterval(Double($0 - 60) * 15), cpu: Double($0), memory: 40, disk: 80) }
        await store.readHistory(.ssh(key))
        let snapshot = store.snapshot(.ssh(key))
        XCTAssertEqual(snapshot.history.map(\.cpu), (0..<60).map(Double.init) + [7], "the record in place of what was seen, then the sample since")
        XCTAssertEqual(snapshot.historyBars(.disk, at: now).compactMap { $0 }.count, 59)
        XCTAssertEqual(Set(snapshot.historyBars(.memory, at: now).dropLast()), [40])
    }
}
