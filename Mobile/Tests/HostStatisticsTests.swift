import Foundation
import XCTest
@testable import DispatchMobile

/// A sleep the test lets end: each call is recorded and waits for `step()` (or its task's cancellation).
final class SteppedSleeper: @unchecked Sendable {
    private let lock = NSLock()
    private var waiting: [(id: Int, continuation: CheckedContinuation<Void, any Error>)] = []
    private var log: [Duration] = []
    private var serial = 0

    var durations: [Duration] { lock.withLock { log } }
    var pending: Int { lock.withLock { waiting.count } }

    func sleep(_ duration: Duration) async throws {
        let id = lock.withLock { () -> Int in
            serial += 1
            log.append(duration)
            return serial
        }
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, any Error>) in
                let cancelled = lock.withLock { () -> Bool in
                    if Task.isCancelled { return true }
                    waiting.append((id, continuation))
                    return false
                }
                if cancelled { continuation.resume(throwing: CancellationError()) }
            }
        } onCancel: {
            let found = lock.withLock { () -> CheckedContinuation<Void, any Error>? in
                guard let index = waiting.firstIndex(where: { $0.id == id }) else { return nil }
                return waiting.remove(at: index).continuation
            }
            found?.resume(throwing: CancellationError())
        }
    }

    /// Ends the oldest waiting sleep.
    func step() {
        let next = lock.withLock { waiting.isEmpty ? nil : waiting.removeFirst().continuation }
        next?.resume()
    }
}

@MainActor
final class HostStatisticsTests: RecordedCase {
    func testPeakAverageAndSummary() async throws {
        let sleeper = SteppedSleeper()
        let stats = HostStatistics()
        stats.now = { [unowned self] in self.clock }
        stats.readFrugal = { [unowned self] in self.frugal }
        stats.sleep = { try await sleeper.sleep($0) }
        HostStatsDemo.seed(stats, host: "mba2", home: "/Users/alex", now: clock)
        let values = stats.history.compactMap(\.cpu)
        XCTAssertEqual(stats.history.count, 56, "60 bars less the 4-bar gap")
        XCTAssertEqual(stats.peak(.cpu, at: clock), values.max())
        XCTAssertEqual(try XCTUnwrap(stats.average(.cpu, at: clock)), values.reduce(0, +) / Double(values.count), accuracy: 0.001)
        XCTAssertNil(stats.peak(.cpu, at: clock.addingTimeInterval(3600)), "nothing in the last 15 minutes")
        let bars = stats.bars(.cpu, at: clock)
        XCTAssertEqual(bars.filter { $0 == nil }.count, 4, "the sleep gap")
        XCTAssertEqual(bars.last, 34)

        let summary = try XCTUnwrap(stats.summary(at: clock))
        XCTAssertTrue(summary.stale, "seeded, not live")
        XCTAssertEqual(summary.cpu, 34)
        XCTAssertFalse(summary.cpuHigh)
        XCTAssertFalse(summary.memoryHigh)
        XCTAssertTrue(summary.diskHigh, "90 % used")
        XCTAssertEqual(summary.bars, bars)
    }

    private var clock = Date(timeIntervalSinceReferenceDate: 800_000_000)
    private var frugal: Frugal.Reason?

    func testCadence() {
        XCTAssertEqual(HostStatistics.cadence(viewing: false, frugal: false), .seconds(15), "one sample per 15 s bar")
        XCTAssertEqual(HostStatistics.cadence(viewing: true, frugal: false), .seconds(2), "a sheet or popover shows it")
        XCTAssertEqual(HostStatistics.cadence(viewing: true, frugal: true), .seconds(30), "frugal mode wins")
        XCTAssertEqual(HostStatistics.cadence(viewing: false, frugal: true), .seconds(30))
        XCTAssertGreaterThan(HostStatistics.barHold, 30, "Low Power Mode's bars between samples take the later one")
        XCTAssertLessThan(HostStatistics.barHold, 45, "a missed sample is still a gap")
    }

    /// 60 bars of 15 s on a wall-clock grid: a bar is the peak of its samples, a bar between two samples at most
    /// `barHold` apart takes the later one, and a longer silence is a gap.
    func testBarsBucketsAndGaps() {
        let now = Date(timeIntervalSinceReferenceDate: 15 * 1000 + 14)
        let start = HostStatistics.barStart(0, at: now)
        XCTAssertEqual(HostStatistics.barStart(59, at: now), Date(timeIntervalSinceReferenceDate: 15 * 1000))
        func at(_ bar: Int, _ offset: TimeInterval = 1) -> Date { start.addingTimeInterval(Double(bar) * 15 + offset) }
        let history = [
            HostStatistics.Point(date: at(0), cpu: 10, memory: 40),
            HostStatistics.Point(date: at(0, 6), cpu: 30, memory: 41),
            HostStatistics.Point(date: at(1, 14), cpu: 20, memory: nil),
            // 17 s later, past bar 2: bar 2 takes this one's value.
            HostStatistics.Point(date: at(3, 1), cpu: 50, memory: 42),
            // Then a minute of nothing: a gap.
            HostStatistics.Point(date: at(8), cpu: 70, memory: 43),
            HostStatistics.Point(date: at(59), cpu: 120, memory: 44),
        ]
        let bars = HostStatistics.bars(history, metric: .cpu, at: now)
        XCTAssertEqual(bars.count, 60)
        XCTAssertEqual(bars[0], 30, "the peak of its samples")
        XCTAssertEqual(bars[1], 20)
        XCTAssertEqual(bars[2], 50, "held from the next sample")
        XCTAssertEqual(bars[3], 50)
        XCTAssertNil(bars[4], "a gap")
        XCTAssertNil(bars[7])
        XCTAssertEqual(bars[8], 70)
        XCTAssertEqual(bars[59], 100, "clamped")
        let memory = HostStatistics.bars(history, metric: .memory, at: now)
        XCTAssertEqual(memory[0], 41)
        XCTAssertNil(memory[1], "no memory in that sample")
        XCTAssertEqual(memory[2], 42)
        XCTAssertEqual(Sparkline.segments(Array(bars.prefix(10)), size: CGSize(width: 90, height: 100)).map(\.count), [4, 1],
                       "the line breaks at the gap")
    }

    func testFormats() {
        let gib = UInt64(HostStatsDemo.gib)
        XCTAssertEqual(HostStatsFormat.size(11 * gib).value, "11")
        XCTAssertEqual(HostStatsFormat.size(gib * 74 / 10).value, "7.4")
        XCTAssertEqual(HostStatsFormat.size(1229 * gib).unit, "TB")
        XCTAssertEqual(HostStatsFormat.size(1229 * gib).value, "1.2")
        XCTAssertEqual(HostStatsFormat.sizeText(gib / 2), "512 MB")
        XCTAssertEqual(HostStatsFormat.sizeText(2 * gib), "2 GB")
        XCTAssertEqual(HostStatsFormat.size(nil).value, "—")
        XCTAssertEqual(HostStatsFormat.percent(33.6), "34")
        XCTAssertEqual(HostStatsFormat.load(2.714), "2.71 load")
        XCTAssertEqual(HostStatsFormat.peakLine(peak: 82.2, average: 31.4), "peak 82% · avg 31%")
        XCTAssertNil(HostStatsFormat.peakLine(peak: nil, average: nil))
        XCTAssertTrue(HostStatsFormat.diskHigh(81))
        XCTAssertFalse(HostStatsFormat.diskHigh(80))
        XCTAssertTrue(HostStatsFormat.cpuHigh(90))
        XCTAssertFalse(HostStatsFormat.memoryHigh(90))
        XCTAssertEqual(Sparkline.index(at: 0, width: 590, count: 60), 0)
        XCTAssertEqual(Sparkline.index(at: 590, width: 590, count: 60), 59)
        XCTAssertEqual(Sparkline.index(at: 300, width: 590, count: 60), 30)
    }

    // MARK: Sessions

    private func registry(_ record: HostRecord, steps: @escaping @Sendable (HostRecord) -> [ScriptedHostSessionDriver.Step])
        -> (HostSessions, ScriptedHostSessionDriver) {
        let driver = ScriptedHostSessionDriver(script: steps)
        let sessions = TestSupport.owned(HostSessions(store: HostStore(url: nil, hosts: [record]),
                                    keys: KeyStore(url: nil, vault: MemoryVault(), keyProtection: .none, secureEnclaveAvailable: false),
                                    knownHosts: KnownHostStore(url: nil), driver: driver, active: true))
        return (sessions, driver)
    }

    /// Disconnect in the stats keeps the host off through everything that reconnects (the foreground, a network change,
    /// pull to refresh, an edit) until Connect.
    func testDisconnectStaysOffUntilConnect() async throws {
        let record = HostRecord(name: "mba2", address: "mba2.tail3f.ts.net", user: "alex", auth: .password)
        let start = AppHelper.asked.withLock { $0.count }
        let sessions = try await TestSupport.fixtureSessions([record], active: true)
        let session = try XCTUnwrap(sessions.session(record.id))
        try await TestSupport.eventually { session.link.isConnected }
        session.park()
        XCTAssertTrue(session.parked)
        XCTAssertEqual(session.link, .disconnected)
        sessions.setActive(true)
        sessions.networkChanged()
        sessions.setActive(false)
        sessions.setActive(true)
        await sessions.refresh(timeout: .milliseconds(100))
        var edited = sessions.store.hosts[0]
        edited.address = "localhost"
        let hostKey = try await TestSupport.fixtureHostKey()
        sessions.knownHosts.trust(host: edited.address, port: edited.port, algorithm: hostKey.algorithm, key: hostKey.key)
        sessions.update(edited)
        let replacement = try XCTUnwrap(sessions.session(record.id))
        XCTAssertTrue(replacement.parked, "an edit that reconnects keeps it off")
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(replacement.link, .disconnected)
        XCTAssertEqual(AppHelper.asked.withLock { Array($0.dropFirst(start)) }.filter { if case .ssh(.open) = $0.command { true } else { false } }.count, 1)

        replacement.connectByUser()
        XCTAssertFalse(replacement.parked)
        try await TestSupport.eventually { replacement.link.isConnected }
        XCTAssertEqual(AppHelper.asked.withLock { Array($0.dropFirst(start)) }.filter { if case .ssh(.open) = $0.command { true } else { false } }.count, 2)
    }

    /// New host's verifying connection samples nothing; the session it becomes does.
    func testProbesSampleNothing() async throws {
        let record = HostRecord(name: "mba2", address: "mba2.tail3f.ts.net", user: "alex", auth: .password)
        let fixture = try await TestSupport.fixtureSessions([record])
        let sessions = TestSupport.owned(HostSessions(store: HostStore(url: nil), keys: fixture.keys, knownHosts: fixture.knownHosts,
                                                    driver: MobileHostSessionDriver(), active: true))
        var new = fixture.store.hosts[0]
        new.name = "studio"
        let probe = sessions.probe(new)
        probe.connect()
        try await TestSupport.eventually { probe.link == .connected }
        XCTAssertFalse(probe.stats.active)
        sessions.add(new, probe: probe)
        XCTAssertTrue(sessions.session(new.id) === probe)
        XCTAssertTrue(probe.stats.active)
    }

    /// Edit host's Color: a colour is the user's; Automatic gives back the colour the fewest other hosts show.
    func testColorChoice() throws {
        var other = HostRecord(name: "studio", address: "studio.local", user: "alex", auth: .password)
        other.color = .blue
        var record = HostRecord(name: "mba2", address: "mba2.local", user: "alex", auth: .password)
        record.color = .blue
        let (sessions, _) = registry(record) { _ in [.hold] }
        sessions.add(other)
        XCTAssertEqual(sessions.automaticColor(of: record.id), .blue, "not picked: the colour it has")
        XCTAssertNil(sessions.colorOwner(of: record.id))
        var edited = record
        sessions.setColor(nil, in: &edited)
        XCTAssertEqual(edited, record, "Automatic on a host not picked: nothing changes")
        sessions.setColor(.green, in: &edited)
        sessions.update(edited)
        let automatic = try XCTUnwrap(sessions.automaticColor(of: record.id))
        XCTAssertNotEqual(automatic, .blue, "what Automatic would give: the colour the fewest other hosts show")
        XCTAssertEqual(sessions.store.record(record.id)?.color, .green)
        XCTAssertEqual(sessions.store.record(record.id)?.colorPicked, true)
        var back = try XCTUnwrap(sessions.store.record(record.id))
        sessions.setColor(nil, in: &back)
        sessions.update(back)
        back = try XCTUnwrap(sessions.store.record(record.id))
        XCTAssertFalse(back.colorPicked)
        XCTAssertEqual(back.color, automatic, "the colour the Automatic row showed")

        // No color: gray wherever the host is drawn, the watch included, and Automatic never gives it.
        sessions.setColor(.uncolored, in: &back)
        sessions.update(back)
        back = try XCTUnwrap(sessions.store.record(record.id))
        XCTAssertEqual(try JSONDecoder().decode(HostRecord.self, from: JSONEncoder().encode(back)).color, .uncolored)
        let gray = try XCTUnwrap(WatchTint.components(WatchSnapshotBuilder.tint(back.tint)))
        XCTAssertEqual(gray.red, gray.green, accuracy: 0.005)
        XCTAssertEqual(gray.green, gray.blue, accuracy: 0.005)
        XCTAssertNotEqual(sessions.automaticColor(of: record.id), .uncolored)

        // A second host of the same machine shows the first's colour: its picker names it.
        let twin = HostRecord(name: "mba2-lan", address: "192.168.1.20", user: "alex", auth: .password, tintSeed: record.tintSeed)
        sessions.add(twin)
        XCTAssertEqual(sessions.colorOwner(of: twin.id)?.id, record.id)
        XCTAssertNil(sessions.colorOwner(of: record.id))

        // Saved and read back; a record from before the picker reads as Automatic.
        let data = try JSONEncoder().encode(sessions.store.record(record.id))
        XCTAssertEqual(try JSONDecoder().decode(HostRecord.self, from: data), sessions.store.record(record.id))
        var object = try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
        object["colorPicked"] = nil
        let old = try JSONDecoder().decode(HostRecord.self, from: JSONSerialization.data(withJSONObject: object))
        XCTAssertFalse(old.colorPicked)
    }

    /// Low Power Mode samples every 30 s, so every other bar has no sample of its own: it takes the later one (as the Mac's
    /// 15 s cadence drifting past a bar does), and the chart has no holes; a minute of nothing is still a gap.
    func testLowPowerCadenceFillsEveryBar() {
        let now = Date(timeIntervalSinceReferenceDate: 15 * 1000 + 14)
        let start = HostStatistics.barStart(0, at: now)
        // Every 30 s, each landing a little later than the last (the requests' own time).
        let history = (0..<20).map { index in
            HostStatistics.Point(date: start.addingTimeInterval(Double(index) * 30 + 1 + Double(index) * 0.2), cpu: Double(index), memory: 50)
        }
        let bars = HostStatistics.bars(history, metric: .cpu, at: now)
        XCTAssertEqual(bars.prefix(39).filter { $0 == nil }.count, 0, "\(bars)")
        XCTAssertEqual(bars[1], 1, "the bar between two samples takes the later one")
        let gapped = history.filter { $0.cpu != 10 && $0.cpu != 11 }
        XCTAssertNil(HostStatistics.bars(gapped, metric: .cpu, at: now)[21], "90 s without a sample is a gap")
    }

    /// A host's percentages and totals past any real value never trap the formatting.
    func testFormatsTakeAnyHostValue() {
        XCTAssertEqual(HostStatsFormat.percent(1e300), "1000000000")
        XCTAssertEqual(HostStatsFormat.percent(-1e300), "-1000000000")
        XCTAssertEqual(HostStatsFormat.percent(.nan), "—")
        XCTAssertEqual(HostStatsFormat.share(.max, percent: 100), .max)
        XCTAssertEqual(HostStatsFormat.share(1_000, percent: 1e300), 1_000)
        XCTAssertEqual(HostStatsFormat.share(1_000, percent: -5), 0)
        XCTAssertEqual(HostStatsFormat.share(1_000, percent: .nan), 0)
        XCTAssertEqual(HostStatsFormat.share(1_000, percent: 50), 500)
    }
}

extension HostStatisticsTests {
    func testSessionsDriveTheirStats() async throws {
        let record = ResilienceFixture.host("mba2")
        let sessions = try await TestSupport.fixtureSessions([record], active: true)
        let session = try XCTUnwrap(sessions.session(record.id))
        XCTAssertTrue(session.stats.active, "the registry is in the foreground")
        try await TestSupport.eventually { session.link.isConnected }
        XCTAssertFalse(session.stats.live, "the first sample waits for a viewer or a cadence")
        let token = session.stats.beginViewing()
        try await TestSupport.eventually { session.stats.live && session.stats.sample != nil }
        sessions.setActive(false)
        XCTAssertFalse(session.stats.active)
        XCTAssertFalse(session.stats.live)
        XCTAssertTrue(session.stats.stale)
        session.stats.endViewing(token)
    }

    func testNothingSamplesInTheBackgroundAndTheLastSampleStays() async throws {
        let route = try await TestSupport.open().route
        let sleeper = SteppedSleeper()
        let stats = HostStatistics()
        stats.now = { [unowned self] in self.clock }
        stats.readFrugal = { [unowned self] in self.frugal }
        stats.sleep = { try await sleeper.sleep($0) }
        addTeardownBlock { await MainActor.run { stats.attach(nil) } }
        let requests = { AppHelper.asked.withLock { $0.filter { if case .stats(.get) = $0.command { return $0.route == route }; return false }.count } }
        stats.attach(route)
        _ = stats.beginViewing()
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertFalse(stats.live, "not in the foreground")
        XCTAssertTrue(sleeper.durations.isEmpty)
        XCTAssertEqual(requests(), 0)
        stats.active = true
        try await TestSupport.eventually { stats.sample != nil }
        XCTAssertTrue(stats.live)
        XCTAssertFalse(stats.stale)
        let sample = stats.sample
        stats.attach(nil)
        XCTAssertFalse(stats.live)
        XCTAssertTrue(stats.stale)
        XCTAssertEqual(stats.sample, sample, "kept, with its time")
        stats.attach(route)
        try await TestSupport.eventually { stats.live && requests() == 2 }
        stats.active = false
        XCTAssertTrue(stats.stale)
        let count = requests()
        clock += 30
        sleeper.step()
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(requests(), count, "the background samples nothing")
    }

    /// Only a viewer asks for the helper's faster rate (spec "Stats"): an unviewed host in the
    /// foreground takes what its helper pushes on its own (upstream : only a viewer asks for the process list).
    func testAnUnviewedHostReadsPushesWithoutAsking() async throws {
        let route = try await TestSupport.open().route
        let sleeper = SteppedSleeper()
        let stats = HostStatistics()
        stats.sleep = { try await sleeper.sleep($0) }
        addTeardownBlock { await MainActor.run { stats.attach(nil) } }
        let requests = { AppHelper.asked.withLock { $0.filter { if case .stats(.get) = $0.command { return $0.route == route }; return false }.count } }
        stats.attach(route)
        stats.active = true
        // Unviewed, the first read waits for the next tick of the shared clock.
        try await TestSupport.eventually { sleeper.pending == 1 }
        sleeper.step()
        try await TestSupport.eventually { stats.sample != nil }
        XCTAssertEqual(requests(), 0, "no viewer, no ask")
        let viewer = stats.beginViewing()
        try await TestSupport.eventually { requests() == 1 }
        stats.endViewing(viewer)
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(requests(), 1, "a closed view asks no more")
    }

}


extension HostStatisticsTests {
    /// Real routes replace the scripted connection and CPU literals; the connection's stale boundary is unchanged.
    func testANewConnectionIsStaleUntilItsFirstSample() async throws {
        let first = try await TestSupport.open()
        let stats = HostStatistics()
        HostStatsDemo.seed(stats, host: "fixture", home: "/Users/alex")
        addTeardownBlock { @MainActor in stats.attach(nil) }
        XCTAssertTrue(stats.stale)
        stats.attach(first.route)
        XCTAssertFalse(stats.live)
        XCTAssertEqual(stats.summary(at: System.date())?.stale, true, "Old numbers are not current")
        stats.active = true
        let viewer = stats.beginViewing()
        defer { stats.endViewing(viewer) }
        try await TestSupport.eventually { stats.live && stats.sample?.cpu != nil }
        XCTAssertEqual(stats.summary(at: System.date())?.stale, false)
        let previous = try XCTUnwrap(stats.sample)
        let second = try await TestSupport.open()
        stats.attach(second.route)
        XCTAssertFalse(stats.live, "another connection: stale again")
        XCTAssertEqual(stats.sample, previous, "Keep the last reading until the new route sends one")
        try await TestSupport.eventually { stats.live && stats.sample?.date != previous.date }
        XCTAssertEqual(stats.summary(at: System.date())?.stale, false)
        XCTAssertNotNil(stats.sample?.cpu)
    }
}


extension HostStatisticsTests {
    /// The real helper's first counter read has no CPU interval. Unlike upstream's indefinitely nil scripted
    /// CPU, its next read measures an actual interval; process rows likewise come from the real worker.
    func testFirstSampleWithoutCPUKeepsTheLastOne() async throws {
        Stats.listen()
        let host = try await TestSupport.open()
        let first = try await Stats.next(route: host.route)
        XCTAssertNil(try XCTUnwrap(first.sample).cpu, "The first read has no previous counter")
        let stats = HostStatistics()
        HostStatsDemo.seed(stats, host: "fixture", home: "/Users/alex")
        let previous = try XCTUnwrap(stats.sample)
        let count = stats.history.count
        addTeardownBlock { @MainActor in stats.attach(nil) }
        stats.active = true
        let viewer = stats.beginViewing()
        defer { stats.endViewing(viewer) }
        stats.attach(host.route)
        try await TestSupport.eventually { stats.history.count > count }
        XCTAssertEqual(stats.sample, previous, "The last sample stays")
        XCTAssertFalse(stats.live, "The first counter has not measured an interval")
        XCTAssertTrue(stats.stale)
        XCTAssertNil(stats.history.last?.cpu, "No made-up CPU value")
        let processes = first.processes?.rows.map { HostStatistics.Process(id: $0.pid, name: $0.name, cpu: $0.cpu, memory: $0.rss ?? 0) } ?? []
        XCTAssertEqual(stats.processes, processes)
        try await TestSupport.eventually { stats.live && stats.sample?.date != previous.date }
        let cpu = try XCTUnwrap(stats.sample?.cpu)
        XCTAssertTrue(cpu.isFinite && (0...100).contains(cpu))
        XCTAssertEqual(stats.history.last?.cpu, cpu, "The next measured value belongs to this connection")
    }
}


extension HostStatisticsTests {
    /// Upstream's testCadenceSwitchesWithViewersAndLowPowerMode through the real helper, which pushes its readings
    /// (sample, processes, disk) at its own rate: the app's cadence is when it takes the next push. Nothing reads before
    /// the shared clock's tick at least half a cadence after the connection came up; a viewer reads within 2 s of the last
    /// read and asks the helper's faster rate; Low Power Mode every 30 s; back unviewed, on the shared clock again.
    func testCadenceSwitchesWithViewersAndLowPowerMode() async throws {
        let route = try await TestSupport.open().route
        let sleeper = SteppedSleeper()
        let stats = HostStatistics()
        stats.now = { [unowned self] in self.clock }
        stats.readFrugal = { [unowned self] in self.frugal }
        stats.sleep = { try await sleeper.sleep($0) }
        addTeardownBlock { await MainActor.run { stats.attach(nil) } }
        let asks = { AppHelper.asked.withLock { $0.filter { if case .stats(.get) = $0.command { return $0.route == route }; return false }.count } }
        stats.active = true
        stats.attach(route)
        XCTAssertFalse(stats.live, "no sample of this connection yet")
        try await TestSupport.eventually { sleeper.pending == 1 }
        // The clock is 5 s past a tick: the first at least 7.5 s away is 10 s on.
        XCTAssertEqual(sleeper.durations, [.seconds(10)], "nothing shows it yet")

        clock += 10
        sleeper.step()
        try await TestSupport.eventually(timeout: .seconds(20)) { stats.sample != nil && sleeper.pending == 1 }
        XCTAssertTrue(stats.live)
        XCTAssertEqual(sleeper.durations.last, .seconds(15), "the next tick")
        XCTAssertEqual(asks(), 0, "no viewer, no ask for the faster rate")

        // A sheet opens a second later: the next read within 2 s of the last, and the helper's faster rate asked.
        clock += 1
        let token = stats.beginViewing()
        try await TestSupport.eventually { asks() == 1 && sleeper.pending == 1 }
        XCTAssertEqual(sleeper.durations.last, .seconds(1), "2 s after the last read")
        clock += 1
        sleeper.step()
        try await TestSupport.eventually(timeout: .seconds(20)) { sleeper.pending == 1 && sleeper.durations.count == 4 }
        XCTAssertEqual(sleeper.durations.last, .seconds(2))

        frugal = .lowPower
        stats.frugalChanged()
        XCTAssertEqual(stats.frugal, .lowPower)
        try await TestSupport.eventually { sleeper.durations.last == .seconds(30) && sleeper.pending == 1 }

        frugal = nil
        stats.frugalChanged()
        stats.endViewing(token)
        // 2 s past a tick: back on the shared clock, at the first tick at least 7.5 s away.
        try await TestSupport.eventually { sleeper.durations.last == .seconds(13) && sleeper.pending == 1 }
        XCTAssertNil(stats.frugal)
    }

    /// A demo host's stats are live, as in 0.1.9 (its DemoHelper answered stats.sample, stats.processes and stats.disks):
    /// a read on its route takes its machine's numbers, a newer push each time. Without them the stats sheet and the
    /// popover of a demo host stayed dimmed (stale), with only the seeded history.
    func testADemoHostPushesItsMachinesStats() async throws {
        HostStatsDemo.install()
        let route = DemoScenario.route(0)
        let machine = HostStatsDemo.machine(try XCTUnwrap(DemoHelper.host(route: route)).record.name)
        let reader = Stats.Reader(route: route, topic: .sample)
        let read = Task { [try await reader.next(), try await reader.next()] }
        let timeout = Task { try await Task.sleep(for: .seconds(5)); read.cancel() }
        defer { timeout.cancel() }
        let pushes = try await read.value
        XCTAssertEqual(pushes[0].sample?.cpu, machine.cpu)
        XCTAssertEqual(pushes[0].processes?.rows.map(\.name), machine.processes.map(\.0))
        XCTAssertEqual(pushes[0].disk?.total, UInt64(machine.diskTotal * HostStatsDemo.gib))
        XCTAssertGreaterThan(pushes[1].versions[.sample] ?? 0, pushes[0].versions[.sample] ?? 0)
    }
}
