import SwiftUI
import UIKit
import XCTest
@testable import DispatchMobile

/// The host sheet's states (W1a–W7) and the popover's content (I5), read through
/// what VoiceOver gets, on real helper hosts with the upstream demo seed.
@MainActor
final class HostStatsSheetTests: RecordedCase {
    private func registry(helper: Bool = true, password: Bool = false) async throws -> (HostSessions, HostSession) {
        var record = ResilienceFixture.host("mba2")
        record.helper = helper
        let sessions = try await TestSupport.fixtureSessions([record], active: true, password: password)
        let session = try XCTUnwrap(sessions.ordered.first)
        HostStatsDemo.seed(session.stats, host: "mba2", home: "/Users/alex")
        return (sessions, session)
    }

    private func spoken(_ view: some View, sessions: HostSessions, height: CGFloat = 1400,
                        until: @escaping ([NSObject]) -> Bool) async throws -> [NSObject] {
        AccessibilityLabelTests.enableAccessibility()
        let found = await TestSupport.windowScene()
        let scene = try XCTUnwrap(found)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 402, height: height)
        window.rootViewController = UIHostingController(rootView: view.environment(sessions).tint(.dispatchPink))
        window.isHidden = false
        addTeardownBlock { @MainActor in window.isHidden = true }
        var elements: [NSObject] = []
        try await TestSupport.eventually(diagnostic: "Elements: \(Self.labels(elements))") {
            var seen: Set<ObjectIdentifier> = []
            elements = AccessibilityLabelTests.elements(in: window).filter { seen.insert(ObjectIdentifier($0)).inserted }
            return until(elements)
        }
        return elements
    }

    private static func labels(_ elements: [NSObject]) -> [String] { elements.compactMap(\.accessibilityLabel) }
    private static func element(_ label: String, in elements: [NSObject]) -> NSObject? {
        elements.first { $0.accessibilityLabel == label }
    }

    func testHintReconnectLiftsDisconnect() async throws {
        let (sessions, session) = try await registry()
        try await TestSupport.eventually { session.link.isConnected }
        session.park()
        let elements = try await spoken(NavigationStack { MultiplexerHint(hostID: session.id) }, sessions: sessions) {
            Self.labels($0).contains("Reconnect")
        }
        _ = Self.element("Reconnect", in: elements)?.accessibilityActivate()
        try await TestSupport.eventually { !session.parked && session.link.isConnected }
    }

    func testSmallSheetLive() async throws {
        let (sessions, session) = try await registry()
        try await TestSupport.eventually { session.link.isConnected }
        let labels = Self.labels(try await spoken(HostStatsSheet(hostID: session.id), sessions: sessions) {
            Self.labels($0).contains("Disconnect")
        })
        XCTAssertTrue(labels.contains("CPU"), "\(labels)")
        XCTAssertTrue(labels.contains("Edit"), "the pencil at both detents: \(labels)")
        XCTAssertFalse(labels.contains("Top processes"), "\(labels)")
        XCTAssertFalse(labels.contains { $0.hasPrefix("Address") }, "\(labels)")
    }

    func testOfflineSheets() async throws {
        let (sessions, session) = try await registry()
        try await TestSupport.eventually { session.link.isConnected }
        session.park()
        let small = Self.labels(try await spoken(HostStatsSheet(hostID: session.id), sessions: sessions) {
            Self.labels($0).contains("Connect")
        })
        for prefix in ["Address", "Key", "Multiplexer"] {
            XCTAssertTrue(small.contains { $0.hasPrefix(prefix) }, "\(prefix) in \(small)")
        }
        XCTAssertTrue(small.contains("Edit"), "the pencil: \(small)")
        XCTAssertTrue(small.contains { $0.contains("Offline since") }, "\(small)")
        XCTAssertFalse(small.contains("CPU"), "no stale numbers on the small sheet: \(small)")

        let sample = try XCTUnwrap(session.stats.sample)
        let large = try await spoken(HostStatsSheet(hostID: session.id, launch: HostStatsLaunch(detent: .large)), sessions: sessions) {
            Self.labels($0).contains("Top processes") && Self.labels($0).contains("Connect")
        }
        let labels = Self.labels(large)
        XCTAssertTrue(labels.contains("Offline · last sample \(HostStatsFormat.time(sample.date))"), "\(labels)")
        XCTAssertTrue(labels.contains("CPU"), "\(labels)")
        XCTAssertTrue(labels.contains("Edit"), "the pencil: \(labels)")
        XCTAssertFalse(labels.contains("Forget host"), "\(labels)")
        _ = Self.element("Connect", in: large)?.accessibilityActivate()
        try await TestSupport.eventually { !session.parked && session.link.isConnected }
    }

    func testPlainSheet() async throws {
        let (sessions, session) = try await registry(helper: false)
        try await TestSupport.eventually { session.isPlain }
        let presentation = HostStatsPresentation(session: session)
        XCTAssertEqual(presentation.phase, .plain)
        XCTAssertEqual(presentation.line, "Plain SSH", "no OS: no helper ever reported one")
        let elements = try await spoken(HostStatsSheet(hostID: session.id, launch: HostStatsLaunch(detent: .large)), sessions: sessions) {
            Self.labels($0).contains("Install helper…")
        }
        let labels = Self.labels(elements)
        XCTAssertTrue(labels.contains("Stats need the helper"), "\(labels)")
        XCTAssertFalse(labels.contains("CPU"), "\(labels)")
        XCTAssertTrue(labels.contains("Disconnect"), "\(labels)")
        XCTAssertFalse(labels.contains(HostPlainStatsCard.usePlainSSH), "plain by choice already: \(labels)")
        _ = Self.element("Install helper…", in: elements)?.accessibilityActivate()
        try await TestSupport.eventually { session.host.helper && session.mode == .helper }
        XCTAssertEqual(HostStatsPresentation(session: session).phase, .live)
    }


    func testPopoverContent() async throws {
        let (sessions, session) = try await registry()
        try await TestSupport.eventually { session.link.isConnected }
        let labels = Self.labels(try await spoken(HostStatsPopoverContent(hostID: session.id), sessions: sessions) {
            Self.labels($0).contains("Disconnect")
        })
        for label in ["CPU", "Top processes", "Edit", "Disconnect"] { XCTAssertTrue(labels.contains(label), "\(label) in \(labels)") }
        XCTAssertEqual(labels.filter { $0 == "Edit" }.count, 1, "the pencil alone: \(labels)")
        XCTAssertTrue(labels.contains { $0.hasPrefix("Key") }, "the sheet's list: \(labels)")
        XCTAssertFalse(labels.contains { $0.hasPrefix("Helper") }, "\(labels)")
        XCTAssertFalse(labels.contains { $0.hasPrefix("Latency") }, "the popover's list is shorter: \(labels)")
    }
}

extension HostStatsSheetTests {
    func testViewerFollowsAReplacedSession() async throws {
        let (sessions, session) = try await registry()
        try await TestSupport.eventually { session.link.isConnected }
        _ = try await spoken(HostStatsSheet(hostID: session.id, launch: HostStatsLaunch(detent: .large)), sessions: sessions) {
            Self.labels($0).contains("Disconnect")
        }
        try await TestSupport.eventually { session.stats.viewing }
        var edited = session.host
        edited.address = "localhost"
        sessions.update(edited)
        let replacement = try XCTUnwrap(sessions.session(session.id))
        XCTAssertFalse(replacement === session)
        try await TestSupport.eventually { replacement.stats.viewing && !session.stats.viewing }
        XCTAssertEqual(replacement.stats.cadence, .seconds(2))
    }

    func testLowPowerBanner() async throws {
        let (sessions, session) = try await registry()
        try await TestSupport.eventually { session.link.isConnected }
        session.stats.readFrugal = { .lowData }
        session.stats.frugalChanged()
        XCTAssertEqual(HostStatsPresentation(session: session).frugalBanner, "Low Data Mode · sampling every 30 s")
        session.stats.readFrugal = { .lowPower }
        session.stats.frugalChanged()
        XCTAssertEqual(session.stats.cadence, .seconds(30))
        XCTAssertEqual(HostStatsPresentation(session: session).frugalBanner, "Low Power Mode · sampling every 30 s")
        let labels = Self.labels(try await spoken(HostStatsSheet(hostID: session.id, launch: HostStatsLaunch(detent: .large)),
                                                  sessions: sessions) { Self.labels($0).contains("Disconnect") })
        XCTAssertTrue(labels.contains("Low Power Mode · sampling every 30 s"), "\(labels)")
    }

}

extension HostStatsSheetTests {
    private static func identityLine(_ session: HostSession) throws -> String {
        let os = try XCTUnwrap(session.machine?.identity?.osLabel)
        XCTAssertFalse(os.isEmpty)
        let latency = try XCTUnwrap(session.latency)
        let parts = latency.components
        let ms = Double(parts.seconds) * 1000 + Double(parts.attoseconds) / 1e15
        XCTAssertTrue(ms.isFinite && ms >= 0)
        let text = ms < 10 ? String(format: "%.1f ms", max(ms, 0.1)) : "\(Int(ms.rounded())) ms"
        return os + " · " + text
    }

    func testStatusLines() async throws {
        let (_, session) = try await registry()
        try await TestSupport.eventually(timeout: .seconds(30)) { session.latency != nil }
        XCTAssertEqual(HostStatsPresentation(session: session).line, try Self.identityLine(session))
        XCTAssertEqual(HostStatsPresentation(session: session).address, session.host.user + "@" + session.host.address + ":" + String(session.host.port))
        let mux = try XCTUnwrap(session.multiplexers.first)
        XCTAssertEqual(HostStatsPresentation(session: session).multiplexer, [mux.name, mux.version].compactMap { $0 }.joined(separator: " "))
        XCTAssertNil(HostStatsPresentation(session: session).offlineBanner)
        let os = try XCTUnwrap(session.machine?.identity?.osLabel)
        session.park()
        XCTAssertEqual(HostStatsPresentation(session: session).line, os + " · offline")
        let updated = try XCTUnwrap(session.updated)
        XCTAssertEqual(HostStatsPresentation(session: session).offlineLine, "Offline since \(HostStatsFormat.time(updated))")
    }

}

extension HostStatsSheetTests {
    // Expectations come from the real sample that is held on screen by the stepped sleeper.
    private static func cpuText(_ sample: HostStatistics.Sample) -> String {
        guard let cpu = sample.cpu, let load = sample.load else { return "No CPU sample" }
        return "\(Int(cpu.rounded())) %, " + String(format: "%.2f load", load)
    }

    func testProcessMemoryLabelsRoundHalfMiBAwayFromZero() {
        let mib: UInt64 = 1_048_576
        XCTAssertEqual(Self.byteText(904 * mib + mib / 2), "905 MB")
        XCTAssertEqual(Self.byteText(904 * mib + mib / 4), "904 MB")
    }

    private static func byteText(_ bytes: UInt64) -> String {
        HostStatsFormat.sizeText(bytes)
    }

    /// The CPU chart's text as the sheet draws it: at the timeline's present, or the newest sample's when that is later
    /// (StatStripCard.chartDate), read on this device's clock as the sheet reads it. A replay's samples carry the
    /// recording's host times, hours before its clock: its chart, the sheet's and this, has no recent sample.
    private static func chartText(_ stats: HostStatistics) -> String {
        let now = StatStripCard.chartDate(Date(), stats: stats)
        return StatStripCard.chartValue(stats.bars(.cpu, at: now), peak: stats.peak(.cpu, at: now), average: stats.average(.cpu, at: now))
    }

    private static func sample(_ stats: HostStatistics) throws -> HostStatistics.Sample {
        let value = try XCTUnwrap(stats.sample)
        let cpu = try XCTUnwrap(value.cpu), load = try XCTUnwrap(value.load)
        XCTAssertTrue(cpu.isFinite && (0...100).contains(cpu), "CPU percent: \(cpu)")
        XCTAssertTrue(load.isFinite && load >= 0, "load: \(load)")
        let used = try XCTUnwrap(value.memoryUsed), total = try XCTUnwrap(value.memoryTotal)
        XCTAssertGreaterThan(total, 0)
        XCTAssertLessThanOrEqual(used, total)
        return value
    }

    private func liveSheet(_ session: HostSession, sessions: HostSessions, sleeper: SteppedSleeper) async throws -> [NSObject] {
        try await spoken(HostStatsSheet(hostID: session.id, launch: HostStatsLaunch(detent: .large)), sessions: sessions) { elements in
            if !session.stats.live && sleeper.pending > 0 { sleeper.step() }
            guard session.stats.live, sleeper.pending == 1, let sample = session.stats.sample else { return false }
            return Self.element("CPU", in: elements)?.accessibilityValue == Self.cpuText(sample)
        }
    }

    private func shownWindow() async throws -> UIWindow {
        let scene = await TestSupport.windowScene()
        return try XCTUnwrap(scene?.windows.last { !$0.isHidden && $0.frame.height == 1400 })
    }

    func testLargeSheetLive() async throws {
        let (sessions, session) = try await registry(password: true)
        let sleeper = SteppedSleeper()
        session.stats.sleep = { try await sleeper.sleep($0) }
        try await TestSupport.eventually(timeout: .seconds(30)) { session.link.isConnected && session.latency != nil }
        var elements = try await liveSheet(session, sessions: sessions, sleeper: sleeper)
        let window = try await shownWindow()
        var identity = ""
        try await TestSupport.eventually {
            guard let expected = try? Self.identityLine(session) else { return false }
            let shown = AccessibilityLabelTests.elements(in: window)
            guard Self.labels(shown).contains(where: { $0.contains("mba2") && $0.contains(expected) }) else { return false }
            elements = shown
            identity = expected
            return true
        }
        let labels = Self.labels(elements)
        for label in ["Close", "CPU", "Memory", "Disk", "Top processes", "Edit", "Disconnect", "CPU, last 15 minutes"] {
            XCTAssertTrue(labels.contains(label), "\(label) in \(labels)")
        }
        XCTAssertTrue(labels.contains { $0.contains("mba2") && $0.contains(identity) }, "\(labels)")
        let sample = try Self.sample(session.stats)
        XCTAssertEqual(Self.element("CPU", in: elements)?.accessibilityValue, Self.cpuText(sample))
        let disk = try XCTUnwrap(session.stats.disk)
        XCTAssertGreaterThan(disk.total, 0)
        XCTAssertLessThanOrEqual(disk.free, disk.total)
        let used = Int((Double(disk.total - disk.free) / Double(disk.total) * 100).rounded())
        XCTAssertEqual(Self.element("Disk", in: elements)?.accessibilityValue, "\(Self.byteText(disk.free)), free · \(used)% used")
        let process = try XCTUnwrap(session.stats.top(.cpu).first)
        let cpu = try XCTUnwrap(process.cpu)
        XCTAssertTrue(cpu.isFinite && cpu >= 0)
        XCTAssertTrue(labels.contains { $0.hasPrefix(process.name) && $0.contains("\(Int(cpu.rounded()))%") }, "\(labels)")
        let address = session.host.user + "@" + session.host.address
        XCTAssertTrue(labels.contains { $0.hasPrefix("Address") && $0.contains(address) }, "\(labels)")
        XCTAssertTrue(labels.contains { $0.hasPrefix("Key") && $0.contains("Password") }, "\(labels)")
        let multiplexer = try XCTUnwrap(session.multiplexerLine)
        XCTAssertTrue(labels.contains { $0.hasPrefix("Multiplexer") && $0.contains(multiplexer) }, "\(labels)")
        for gone in ["Latency", "Helper", "Color", "Forget host"] {
            XCTAssertFalse(labels.contains { $0.hasPrefix(gone) }, "\(gone) is the title's or Edit host's: \(labels)")
        }
        XCTAssertTrue(session.stats.viewing, "the sheet asks for 2 s samples")

        _ = Self.element("Memory", in: elements)?.accessibilityActivate()
        var byMemory: [String] = []
        try await TestSupport.eventually(diagnostic: "\(byMemory)") {
            byMemory = Self.labels(AccessibilityLabelTests.elements(in: window))
            return byMemory.contains("by memory")
        }
        let memory = try XCTUnwrap(session.stats.top(.memory).first)
        XCTAssertLessThanOrEqual(memory.memory, try XCTUnwrap(sample.memoryTotal))
        XCTAssertTrue(byMemory.contains { $0.hasPrefix(memory.name) && $0.contains(Self.byteText(memory.memory)) }, "\(byMemory)")
        _ = Self.element("Disconnect", in: elements)?.accessibilityActivate()
        try await TestSupport.eventually { session.parked && session.link == .disconnected }
    }

}

extension HostStatsSheetTests {
    /// A connection that fell back says why, tries again, or turns the Helper switch off ("Use plain SSH").
    func testFallbackSaysWhy() async throws {
        addTeardownBlock { try await TestSupport.ask("platform") }
        try await TestSupport.ask("platform", text: "Unknown")
        let reason = "the helper runs on Linux or macOS on ARM64 or x86-64"
        let (sessions, session) = try await registry()
        try await TestSupport.eventually { session.isPlain }
        let presentation = HostStatsPresentation(session: session)
        XCTAssertEqual(presentation.phase, .plain)
        XCTAssertEqual(presentation.plainText, "The helper could not start on mba2: \(reason)")
        XCTAssertEqual(presentation.plainAction, "Try again")
        let elements = try await spoken(HostStatsSheet(hostID: session.id, launch: HostStatsLaunch(detent: .large)), sessions: sessions) {
            Self.labels($0).contains(HostPlainStatsCard.usePlainSSH)
        }
        XCTAssertTrue(Self.labels(elements).contains("Try again"), "\(Self.labels(elements))")
        let action = try XCTUnwrap(Self.element(HostPlainStatsCard.usePlainSSH, in: elements))
        XCTAssertEqual(action.accessibilityHint, "Turns the helper off: mba2 connects with plain SSH from now on")
        let opener = try XCTUnwrap(session.shellOpener)
        _ = action.accessibilityActivate()
        try await TestSupport.eventually { sessions.store.record(session.id)?.helper == false }
        XCTAssertEqual(sessions.store.record(session.id)?.chat, false, "Chat goes with the helper")
        XCTAssertEqual(session.shellOpener?.route, opener.route, "the plain connection stays, and so do its shells")
        XCTAssertFalse(HostSummary(session: session).offersPlainSSH, "plain by choice: no reason, no action")
    }

    /// While reconnecting the sheet offers Disconnect, not a disabled Connecting…; it stops the retries and is saved.
    func testDisconnectWhileReconnecting() async throws {
        var record = ResilienceFixture.host("mba2")
        // This case interrupts SSH; the UDP route is meant to survive an SSH session ending.
        record.udp = false
        let sessions = try await TestSupport.fixtureSessions([record], active: true)
        let session = try XCTUnwrap(sessions.ordered.first)
        try await TestSupport.eventually { session.link.isConnected }
        addTeardownBlock { try await TestSupport.ask("start-sshd") }
        try await TestSupport.ask("stop-sshd")
        try await TestSupport.eventually { if case .reconnecting = session.link { true } else { false } }
        let sheet = HostStatsSheet(hostID: session.id, launch: HostStatsLaunch(detent: .large))
        let elements = try await spoken(sheet, sessions: sessions) { Self.labels($0).contains("Disconnect") }
        let labels = Self.labels(elements)
        XCTAssertFalse(labels.contains("Connecting"), "\(labels)")
        XCTAssertFalse(labels.contains("Connect"), "\(labels)")
        _ = Self.element("Disconnect", in: elements)?.accessibilityActivate()
        try await TestSupport.eventually { session.parked && session.link == .disconnected }
        XCTAssertEqual(sessions.store.record(record.id)?.parked, true)
    }
}


extension HostStatsSheetTests {
    /// Upstream's scripted CPU literals are replaced by the real host's captured sample.
    func testLiveNumbersReplaceTheSeed() async throws {
        let (sessions, session) = try await registry()
        try await TestSupport.eventually { session.link.isConnected }
        let seed = try XCTUnwrap(session.stats.sample)
        XCTAssertEqual(seed.cpu, 34, "the seed")
        let elements = try await spoken(HostStatsSheet(hostID: session.id, launch: HostStatsLaunch(detent: .large)), sessions: sessions) {
            session.stats.live && session.stats.sample?.cpu != nil
                && Self.element("CPU", in: $0)?.accessibilityValue == session.stats.sample.map(Self.cpuText)
                && Self.element("CPU, last 15 minutes", in: $0)?.accessibilityValue == Self.chartText(session.stats)
        }
        let sample = try Self.sample(session.stats)
        XCTAssertNotEqual(sample.date, seed.date, "The captured host sample replaced the demo")
        XCTAssertTrue(session.stats.live)
        XCTAssertEqual(Self.element("CPU", in: elements)?.accessibilityValue, Self.cpuText(sample))
    }

    /// The chart uses each captured sample's time, even between the fifteen-second timeline ticks.
    func testChartFollowsTwoSecondSamples() async throws {
        let (sessions, session) = try await registry()
        try await TestSupport.eventually { session.link.isConnected }
        AccessibilityLabelTests.enableAccessibility()
        let found = await TestSupport.windowScene()
        let scene = try XCTUnwrap(found)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 402, height: 1400)
        window.rootViewController = UIHostingController(rootView:
            HostStatsSheet(hostID: session.id, launch: HostStatsLaunch(detent: .large)).environment(sessions).tint(.dispatchPink))
        window.isHidden = false
        defer { window.isHidden = true }
        func chart() -> String? {
            Self.element("CPU, last 15 minutes", in: AccessibilityLabelTests.elements(in: window))?.accessibilityValue
        }
        try await TestSupport.eventually { session.stats.live && session.stats.sample?.cpu != nil && chart() != nil }
        let first = try XCTUnwrap(session.stats.sample)
        let count = session.stats.history.count
        try await TestSupport.eventually {
            session.stats.history.count > count && session.stats.sample?.date != first.date
        }
        let sample = try Self.sample(session.stats)
        XCTAssertGreaterThan(sample.date, first.date)
        XCTAssertLessThan(sample.date.timeIntervalSince(first.date), HostStatistics.barSpan, "A sample, not the chart's fifteen-second tick")
        XCTAssertGreaterThanOrEqual(StatStripCard.chartDate(.distantPast, stats: session.stats), sample.date)
        try await TestSupport.eventually { chart() == Self.chartText(session.stats) }
    }
}
