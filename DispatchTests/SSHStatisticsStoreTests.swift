import DispatchCore
import XCTest
import os
@testable import DispatchApp

@MainActor
final class SSHStatisticsStoreTests: RecordedCase {
    func testResetOneHostClearsHistoryAndPreservesOtherProviders() throws {
        let store = SSHStatisticsStore(), host = HostID.authenticated("reset-one"), other = HostID.authenticated("keep-other")
        defer { AppReplay.retire { store.reset() } }
        let first = Provider(), second = Provider(account: "bob")
        let key = try XCTUnwrap(store.register(first, grant: .init(profile: .statistics), hostID: host))
        let otherKey = try XCTUnwrap(store.register(second, grant: .init(profile: .statistics), hostID: other))
        store.remove(first.id)
        XCTAssertNotNil(store.series[key])
        store.reset(host)
        XCTAssertNil(store.series[key])
        XCTAssertEqual(store.key(for: second.id), otherKey)
        XCTAssertEqual(store.keys(for: other), [otherKey])
    }

    private final class Provider: SSHStatisticsSampling {
        let id = SSHConnectionID()
        let scope: HostIntegrationScope
        let host = "authenticated-machine"
        let uid: UInt32 = 1000
        var supportsStatistics = true
        var samples = 0
        var repeatsCounters = false
        var counter = 0
        var diskSamples = 0
        var failing = false
        var pending = 0
        var maximumPending = 0
        var supportsLatency = false
        var tripSubscriptions = 0
        let activeTripSubscriptions = OSAllocatedUnfairLock(initialState: 0)
        private var tripContinuations: [AsyncStream<UInt32?>.Continuation] = []
        var initialTrip: UInt32?
        init(account: String = "alice") {
            scope = HostIntegrationScope(executable: "/usr/bin/ssh", destination: "build", configuration: "hostname host\nuser \(account)\n")!
        }
        // Outcomes are decided when called: a flag the test flips while a call is in flight changes only later calls.
        // A call takes its time through System.sleep, as the helper round trip it stands in for is recorded: on wall time
        // the providers' calls end in another order in replay, and identical timers take their recorded wakes in recorded
        // order (one account's 20 ms metrics loop then got another's 15 s timer and never sampled again).
        func measuredSample() async throws -> SSHStatisticsSample? {
            samples += 1; pending += 1; maximumPending = max(maximumPending, pending)
            defer { pending -= 1 }
            let fails = failing
            try await System.sleep(for: .milliseconds(5), "sample")
            if fails { throw HerdrFailure("Disconnected") }
            let cpu: Double?
            if repeatsCounters {
                cpu = nil
            } else {
                counter += 1
                cpu = counter > 1 ? 50 : nil
            }
            return SSHStatisticsSample(date: System.date(), counters: .init(), cpu: cpu)
        }
        func disks() async throws -> [SSHStatisticsDisk] {
            diskSamples += 1
            // Simulate a filesystem slower than the fast counter sampler.
            try await System.sleep(for: .milliseconds(150), "disks")
            return []
        }
        func trips() -> AsyncStream<UInt32?>? {
            guard supportsLatency else { return nil }
            tripSubscriptions += 1
            let active = activeTripSubscriptions
            active.withLock { $0 += 1 }
            return AsyncStream(bufferingPolicy: .bufferingNewest(1)) { continuation in
                tripContinuations.append(continuation)
                continuation.onTermination = { _ in active.withLock { $0 -= 1 } }
                if let initialTrip { continuation.yield(initialTrip) }
            }
        }
        func yieldTrip(_ ms: UInt32?) {
            for continuation in tripContinuations { continuation.yield(ms) }
        }
        func finishTrips() {
            let current = tripContinuations
            tripContinuations.removeAll()
            for continuation in current { continuation.finish() }
        }
    }

    func testBackgroundSamplingSlowsWithoutSubscribersAndOneSamplerServesMultipleViews() async throws {
        let store = SSHStatisticsStore(interval: .milliseconds(10), backgroundInterval: .milliseconds(40)), provider = Provider()
        let key = store.register(provider, grant: .init(profile: .statistics))!
        // Each wait is for what the sampler does, not for a duration: a replay does not wait on wall time (no recorded
        // clock), so a count read after a pause would read whatever the replay reached.
        try await TestSupport.eventually { provider.samples > 0 }
        XCTAssertEqual(provider.diskSamples, 0)
        let background = provider.samples
        try await TestSupport.eventually { provider.samples > background }
        let first = store.subscribe(key)!, second = store.subscribe(key)!
        try await TestSupport.eventually { provider.samples > 2 && provider.diskSamples > 0 }
        XCTAssertEqual(provider.maximumPending, 1)
        XCTAssertEqual(provider.diskSamples, 1)
        store.unsubscribe(first, from: key)
        let previous = provider.samples
        try await TestSupport.eventually { provider.samples > previous }
        store.unsubscribe(second, from: key)
        try await TestSupport.pause(for: .milliseconds(20))
        let slowed = provider.samples
        try await TestSupport.eventually { provider.samples > slowed }
        try await TestSupport.eventually { provider.pending == 0 }
    }

    /// An unanswered latency probe ends at its limit instead of waiting for the reply
    /// (ported from SSHProtocolV2Tests' latency timeout).
    func testTimeoutEndsAnUnansweredOperationWithoutWaitingForIt() async throws {
        let started = ContinuousClock.now
        let unanswered = await Task { try await SSHTimeout.run(.milliseconds(100), "unanswered") { try await Task.sleep(for: .seconds(60)); return 0 } }.result
        XCTAssertThrowsError(try unanswered.get())
        XCTAssertLessThan(started.duration(to: .now), .seconds(5))
        let answered = try await SSHTimeout.run(.seconds(5), "answered") { 42 }
        XCTAssertEqual(answered, 42)
    }

    func testResetClearsRetainedSamplesAndCancelsInFlightLatency() async throws {
        let store = SSHStatisticsStore(interval: .milliseconds(10), backgroundInterval: .milliseconds(10))
        let provider = Provider(); provider.supportsLatency = true; provider.initialTrip = 14
        let key = try XCTUnwrap(store.register(provider, grant: .init(profile: .statistics)))
        let entry = try XCTUnwrap(store.series[key])
        try await TestSupport.eventually { entry.latest != nil && entry.latency.milliseconds == 14 }
        _ = store.subscribe(key)
        store.reset()
        XCTAssertTrue(store.series.isEmpty)
        XCTAssertNil(entry.latest)
        XCTAssertTrue(entry.history.isEmpty)
        XCTAssertNil(entry.latency.milliseconds)
        XCTAssertNil(entry.latency.date)
        provider.yieldTrip(99)
        try await TestSupport.eventually { provider.activeTripSubscriptions.withLock { $0 } == 0 }
        try await TestSupport.pause(for: .milliseconds(50))
        XCTAssertNil(entry.latest)
        XCTAssertNil(entry.disks)
        XCTAssertNil(entry.latency.milliseconds)
        XCTAssertTrue(entry.history.isEmpty)
        XCTAssertTrue(entry.providers.isEmpty)
        XCTAssertEqual(provider.pending, 0)
    }

    func testBackgroundHistoryKeepsCPUBaselineAcrossPopupCadenceChanges() async throws {
        let store = SSHStatisticsStore(interval: .milliseconds(10), backgroundInterval: .milliseconds(30)), provider = Provider()
        let key = try XCTUnwrap(store.register(provider, grant: .init(profile: .statistics)))
        let entry = try XCTUnwrap(store.series[key])
        try await TestSupport.eventually { entry.latest?.cpu == 50 }

        let beforeOpen = provider.samples
        let popup = try XCTUnwrap(store.subscribe(key))
        try await TestSupport.eventually { provider.samples > beforeOpen }
        XCTAssertEqual(entry.latest?.cpu, 50)

        provider.repeatsCounters = true
        let beforeRepeatedCounter = provider.samples
        try await TestSupport.eventually { provider.samples > beforeRepeatedCounter }
        XCTAssertNil(entry.history.last?.cpu)
        XCTAssertEqual(entry.latest?.cpu, 50, "A missing fresh rate must keep the last same-boot CPU value visible")
        provider.repeatsCounters = false
        try await TestSupport.eventually { entry.history.last?.cpu == 50 }

        store.unsubscribe(popup, from: key)
        XCTAssertEqual(entry.state, .ready)
        XCTAssertNotNil(entry.history.last?.cpu, "Closing the popup must not insert a chart gap")
        let beforeBackground = provider.samples
        try await TestSupport.eventually { provider.samples > beforeBackground }
        XCTAssertEqual(entry.latest?.cpu, 50)
    }

    func testFailoverUsesOnlyAlreadyLiveSameAccountConnections() async throws {
        let store = SSHStatisticsStore(interval: .milliseconds(10))
        let first = Provider(), second = Provider(), other = Provider(account: "bob")
        first.failing = true
        let key = store.register(first, grant: .init(profile: .statistics))!
        XCTAssertEqual(store.register(second, grant: .init(profile: .statistics)), key)
        XCTAssertNotEqual(store.register(other, grant: .init(profile: .statistics)), key)
        try await TestSupport.eventually { other.samples > 0 }
        let independentAccountSamples = other.samples
        let token = store.subscribe(key, preferred: first.id)!
        try await TestSupport.pause(for: .milliseconds(80))
        XCTAssertEqual(first.samples, 1)
        XCTAssertGreaterThan(second.samples, 0)
        XCTAssertEqual(other.samples, independentAccountSamples)
        XCTAssertEqual(store.series[key]?.state, .ready)
        store.remove(second.id)
        XCTAssertEqual(store.series[key]?.state, .stale)
        XCTAssertNotNil(store.series[key]?.latest)
        XCTAssertNil(store.series[key]?.history.last?.cpu)
        store.unsubscribe(token, from: key)
    }

    func testOrdinaryAndIncompatibleConnectionsCannotRegister() {
        let store = SSHStatisticsStore(), provider = Provider()
        XCTAssertNil(store.register(provider, grant: .init(profile: .ordinary)))
        provider.supportsStatistics = false
        XCTAssertNil(store.register(provider, grant: .init(profile: .statistics)))
        XCTAssertTrue(store.series.isEmpty)
    }

    func testLatencyStreamsPushedRoundTripsWithoutPollingOrAcceleratingMetrics() async throws {
        let store = SSHStatisticsStore(backgroundInterval: .seconds(3600)), provider = Provider()
        provider.supportsLatency = true; provider.initialTrip = 11
        let key = try XCTUnwrap(store.register(provider, grant: .init(profile: .statistics)))
        defer { AppReplay.retire { store.remove(provider.id) } }
        let latency = try XCTUnwrap(store.series[key]?.latency)
        try await TestSupport.eventually { latency.state == .ready && latency.milliseconds == 11 }
        XCTAssertEqual(provider.tripSubscriptions, 1)
        let one = try XCTUnwrap(store.subscribeLatency(key)), two = try XCTUnwrap(store.subscribeLatency(key))
        let metricSamples = provider.samples
        provider.yieldTrip(27)
        try await TestSupport.eventually { latency.milliseconds == 27 }
        XCTAssertEqual(provider.tripSubscriptions, 1, "Multiple latency subscribers share one push stream")
        store.unsubscribeLatency(one, from: key)
        provider.yieldTrip(19)
        try await TestSupport.eventually { latency.milliseconds == 19 }
        store.unsubscribeLatency(two, from: key)
        try await TestSupport.pause(for: .milliseconds(80))
        XCTAssertEqual(provider.tripSubscriptions, 1)
        XCTAssertEqual(provider.samples, metricSamples, "Latency updates must not accelerate background metrics collection")
    }

    func testBackgroundLatencyPausesForSleepAndDisconnectAndRefreshesOnWake() async throws {
        let store = SSHStatisticsStore(), provider = Provider()
        provider.supportsLatency = true; provider.initialTrip = 12
        let key = try XCTUnwrap(store.register(provider, grant: .init(profile: .full)))
        let latency = try XCTUnwrap(store.series[key]?.latency)
        try await TestSupport.eventually { latency.state == .ready && latency.milliseconds == 12 }
        store.setSleeping(true)
        XCTAssertEqual(latency.state, .stale)
        try await TestSupport.eventually { provider.activeTripSubscriptions.withLock { $0 } == 0 }
        provider.yieldTrip(99)
        try await TestSupport.pause(for: .milliseconds(30))
        XCTAssertEqual(latency.milliseconds, 12)
        provider.initialTrip = 25
        store.setSleeping(false)
        try await TestSupport.eventually { latency.state == .ready && latency.milliseconds == 25 }
        store.remove(provider.id)
        XCTAssertEqual(latency.state, .stale)
        XCTAssertNotNil(latency.date)
        try await TestSupport.eventually { provider.activeTripSubscriptions.withLock { $0 } == 0 }
    }

    func testLatencyFailureRecoversWithoutStoppingMetricsOrUsingAnotherAccount() async throws {
        let store = SSHStatisticsStore(interval: .milliseconds(20))
        let provider = Provider(), other = Provider(account: "bob")
        provider.supportsLatency = true
        let key = try XCTUnwrap(store.register(provider, grant: .init(profile: .statistics)))
        let otherKey = try XCTUnwrap(store.register(other, grant: .init(profile: .statistics)))
        let latency = try XCTUnwrap(store.series[key]?.latency)
        let metrics = try XCTUnwrap(store.subscribe(key)), popup = try XCTUnwrap(store.subscribeLatency(key))
        defer { AppReplay.retire {
            store.unsubscribe(metrics, from: key); store.unsubscribeLatency(popup, from: key)
            store.remove(provider.id); store.remove(other.id)
        } }
        try await TestSupport.eventually { provider.samples > 2 }
        XCTAssertEqual(latency.state, .loading)
        XCTAssertNil(latency.milliseconds)
        XCTAssertEqual(store.series[key]?.state, .ready)
        XCTAssertEqual(other.tripSubscriptions, 0, "Providers without latency never open a stream")
        XCTAssertEqual(store.series[otherKey]?.latency.state, .unavailable)
        XCTAssertNil(store.series[otherKey]?.latency.milliseconds)
        provider.yieldTrip(18)
        try await TestSupport.eventually { latency.state == .ready && latency.milliseconds == 18 }
        let last = latency.date
        provider.finishTrips()
        try await TestSupport.eventually { latency.state == .stale }
        XCTAssertEqual(latency.date, last)
        XCTAssertEqual(store.series[key]?.state, .ready)
    }

    func testReconnectDiscardsLateProbeAndPrefersThePopupConnection() async throws {
        let store = SSHStatisticsStore()
        let old = Provider(), replacement = Provider()
        old.supportsLatency = true
        replacement.supportsLatency = true
        let key = try XCTUnwrap(store.register(old, grant: .init(profile: .statistics)))
        let latency = try XCTUnwrap(store.series[key]?.latency)
        try await TestSupport.eventually { old.tripSubscriptions == 1 }
        store.remove(old.id)
        XCTAssertEqual(store.register(replacement, grant: .init(profile: .statistics)), key)
        let popup = try XCTUnwrap(store.subscribeLatency(key, preferred: replacement.id))
        old.yieldTrip(42)
        try await TestSupport.pause(for: .milliseconds(30))
        XCTAssertNil(latency.milliseconds, "A value from the retired connection must not become a reading")
        replacement.yieldTrip(17)
        try await TestSupport.eventually { latency.state == .ready && latency.milliseconds == 17 }
        XCTAssertEqual(store.register(old, grant: .init(profile: .statistics)), key)
        let oldSubscriptions = old.tripSubscriptions
        replacement.yieldTrip(23)
        try await TestSupport.eventually { latency.milliseconds == 23 }
        XCTAssertEqual(old.tripSubscriptions, oldSubscriptions, "The popup's preferred connection wins over background selection")
        store.unsubscribeLatency(popup, from: key)
        store.remove(old.id); store.remove(replacement.id)
    }
}

extension SSHStatisticsStoreTests {
    @MainActor private final class ProcessProvider: SSHStatisticsSampling {
        let id = SSHConnectionID()
        let scope = HostIntegrationScope(executable: "/usr/bin/ssh", destination: "stats", configuration: "user test")!
        let host = "host"
        let uid: UInt32 = 1000
        let supportsStatistics = true
        var supportsProcesses = true
        var processCalls = 0
        var aggregateCalls = 0
        var failing = false
        var invalid = false
        var slow = false
        func measuredSample() async throws -> SSHStatisticsSample? {
            aggregateCalls += 1
            return SSHStatisticsSample(date: System.date(), counters: .init(memoryTotal: 1024, memoryUsed: 512))
        }
        func disks() async throws -> [SSHStatisticsDisk] { [] }
        func measuredProcesses() async throws -> (processes: [HostProcess], partial: Bool)? {
            processCalls += 1
            if slow { try await System.sleep(for: .milliseconds(150), "processes") }
            if failing { throw HerdrFailure("Process permission denied") }
            if invalid { throw HerdrFailure("Invalid remote process statistics.") }
            return (processes: [.init(id: 7, name: "worker", cpu: 200, memory: 100)], partial: true)
        }
    }
    func testProcessesShareSubscriptionsFailIndependentlyRecoverAndStayStale() async throws {
        let store = SSHStatisticsStore(interval: .milliseconds(20)), provider = ProcessProvider()
        let key = try XCTUnwrap(store.register(provider, grant: .init(profile: .statistics)))
        XCTAssertEqual(provider.processCalls, 0)
        let one = try XCTUnwrap(store.subscribe(key)), two = try XCTUnwrap(store.subscribe(key))
        let entry = try XCTUnwrap(store.series[key])
        try await TestSupport.eventually { entry.processes?.first?.cpu == 200 }
        XCTAssertTrue(entry.processesPartial)
        XCTAssertEqual(entry.subscriptions.count, 2)
        provider.failing = true
        try await TestSupport.eventually { entry.processes == nil }
        XCTAssertEqual(entry.state, .ready)
        let count = provider.aggregateCalls
        try await TestSupport.eventually { provider.aggregateCalls > count + 1 }
        provider.failing = false
        try await TestSupport.eventually { entry.processes?.first?.cpu == 200 }
        provider.invalid = true
        try await TestSupport.eventually { entry.processes == nil }
        provider.invalid = false
        try await TestSupport.eventually { entry.processes != nil }
        store.unsubscribe(one, from: key)
        let calls = provider.processCalls
        try await TestSupport.eventually { provider.processCalls > calls }
        store.unsubscribe(two, from: key)
        XCTAssertEqual(entry.state, .ready); XCTAssertNotNil(entry.processes)
        let stopped = provider.processCalls
        try await TestSupport.pause(for: .milliseconds(60)); XCTAssertEqual(provider.processCalls, stopped)
        store.remove(provider.id); XCTAssertNotNil(entry.processes)
    }
    func testOlderHelperAndBlockedProcessesKeepAggregateSampling() async throws {
        let store = SSHStatisticsStore(interval: .milliseconds(20)), old = ProcessProvider()
        old.supportsProcesses = false
        let key = try XCTUnwrap(store.register(old, grant: .init(profile: .statistics)))
        let token = try XCTUnwrap(store.subscribe(key))
        try await TestSupport.eventually { old.aggregateCalls > 2 }
        XCTAssertEqual(old.processCalls, 0); XCTAssertNil(store.series[key]?.processes)
        store.unsubscribe(token, from: key)
        old.supportsProcesses = true; old.slow = true
        let next = try XCTUnwrap(store.subscribe(key))
        let baseline = old.aggregateCalls
        try await TestSupport.eventually { old.aggregateCalls > baseline + 3 }
        XCTAssertEqual(old.processCalls, 1)
        store.unsubscribe(next, from: key)
    }
}

// At the end of the file: replays mark test steps by source line, so lines added above a recorded step stall it.
extension SSHStatisticsStoreTests {
    func testBackgroundCadenceIsAChartBarWhileShownAndAMinuteOtherwise() {
        XCTAssertEqual(StatisticsCadence.background(shown: true, lowPower: false), .seconds(15), "one sample per 15 s chart bar")
        XCTAssertEqual(StatisticsCadence.background(shown: false, lowPower: false), .seconds(60), "inactive or every window covered")
        XCTAssertEqual(StatisticsCadence.background(shown: true, lowPower: true), .seconds(60), "Low Power Mode")
        XCTAssertEqual(StatisticsCadence.background(shown: false, lowPower: true), .seconds(60))
    }
}

extension SSHStatisticsStoreTests {
    @MainActor private final class Cadence { var value: Duration; init(_ value: Duration) { self.value = value } }

    func testBackgroundCadenceChangeAppliesFromTheNextSampleAndOpeningSamplesAtOnce() async throws {
        let cadence = Cadence(.milliseconds(10)), provider = Provider()
        let store = SSHStatisticsStore(interval: .milliseconds(10), backgroundCadence: { cadence.value })
        let key = try XCTUnwrap(store.register(provider, grant: .init(profile: .statistics)))
        defer { store.remove(provider.id) }
        try await TestSupport.eventually { provider.samples >= 3 }
        // Hidden: the wait in progress ends as it began, the one after the next sample takes the new cadence.
        cadence.value = .seconds(3600)
        try await TestSupport.pause(for: .milliseconds(100))
        try await TestSupport.eventually { provider.pending == 0 }
        let napping = provider.samples
        try await TestSupport.pause(for: .milliseconds(150))
        XCTAssertEqual(provider.samples, napping, "The hour-long cadence applies from the next sample")
        // Opening the stats view samples at once, not after the background wait.
        let viewer = try XCTUnwrap(store.subscribe(key))
        try await TestSupport.eventually(timeout: .seconds(2)) { provider.samples > napping }
        try await TestSupport.eventually { provider.samples > napping + 3 }
        XCTAssertEqual(provider.maximumPending, 1)
        // Shown again and closed: background sampling resumes at the cadence read for that wait.
        cadence.value = .milliseconds(10)
        store.unsubscribe(viewer, from: key)
        let closed = provider.samples
        try await TestSupport.eventually { provider.samples > closed + 2 }
    }
}
