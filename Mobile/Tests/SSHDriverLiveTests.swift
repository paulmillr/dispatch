import Foundation
import XCTest
@preconcurrency import Term
@testable import DispatchMobile

@MainActor
final class SSHDriverLiveTests: RecordedCase {
    func testAHostWithoutTheHelperOpensShells() async throws {
        var record = ResilienceFixture.host("this-mac")
        record.helper = false
        let sessions = try await TestSupport.fixtureSessions([record], trusted: false)
        let probe = sessions.probe(sessions.ordered[0].host)
        probe.connect()
        try await TestSupport.eventually(timeout: .seconds(15)) { sessions.trustRequest != nil }
        sessions.resolve(try XCTUnwrap(sessions.trustRequest), trust: true)
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: "link: \(probe.link)") { probe.link == .connected }
        XCTAssertEqual(probe.mode, .plain(reason: nil))
        XCTAssertNil(probe.route)
        XCTAssertNil(probe.machine)
        XCTAssertNil(probe.multiplexerLine)

        let opener = try XCTUnwrap(probe.shellOpener)
        let pane = try await opener.open()
        let feed = MobilePaneFeed(route: opener.route, terminal: UInt64(pane), clipboardWrite: true)
        let presence = TerminalPresence(feed: feed, grid: (columns: 91, rows: 27), configuration: TerminalConfiguration())
        presence.start()
        defer { presence.stop() }
        try await TestSupport.eventually { presence.attached }
        let seen = { presence.session.locked { String(decoding: presence.session.surface.readText(.viewport), as: UTF8.self) } }
        feed.send(Data("stty size; echo dispatch-$((40 + 2))\n".utf8))
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: seen()) {
            seen().contains("dispatch-42") && seen().contains("27 91")
        }
        feed.send(Data("exit 3\n".utf8))
        try await TestSupport.eventually { presence.ended != nil }
        XCTAssertEqual(presence.ended, .exited(3))
        presence.stop()
        await opener.close(pane)
        probe.disconnect()
    }

    func testAnUntrustedHostKeyFailsWithoutRetrying() async throws {
        let sessions = try await TestSupport.fixtureSessions([ResilienceFixture.host("this-mac")], trusted: false)
        let probe = sessions.probe(sessions.ordered[0].host)
        probe.connect()
        try await TestSupport.eventually(timeout: .seconds(15)) { sessions.trustRequest != nil }
        sessions.resolve(try XCTUnwrap(sessions.trustRequest), trust: false)
        try await TestSupport.eventually(timeout: .seconds(10), diagnostic: "link: \(probe.link)") {
            if case .failed = probe.link { true } else { false }
        }
        XCTAssertNil(probe.route)
    }

}


extension SSHDriverLiveTests {
    /// Typed ssh.open identity and the mux catalogue replace upstream's removed old-wire hello/features.
    /// The connection, trust, installed helper, private tmux tree and recovery assertions stay on real I/O.
    func testConnectsTrustsInstallsAndFollowsTheTopology() async throws {
        var record = ResilienceFixture.host("this-mac")
        record.multiplexer = .tmux
        // This test interrupts the SSH carrier; the default UDP route deliberately survives that interruption.
        record.udp = false
        let sessions = try await TestSupport.fixtureSessions([record], trusted: false)
        let saved = try XCTUnwrap(sessions.store.record(record.id))
        let probe = sessions.probe(saved)
        probe.connect()
        try await TestSupport.eventually(timeout: .seconds(15)) { sessions.trustRequest != nil }
        let request = try XCTUnwrap(sessions.trustRequest)
        XCTAssertEqual(request.kind, .unknown)
        XCTAssertEqual(request.offer.algorithm, "ssh-ed25519")
        sessions.resolve(request, trust: true)
        try await TestSupport.eventually(timeout: .seconds(30)) { probe.link == .connected && probe.topologyIsLive }
        let machine = try XCTUnwrap(probe.machine)
        XCTAssertEqual(machine.identity?.os, "Darwin")
        XCTAssertTrue(machine.identity?.osLabel?.hasPrefix("macOS ") == true)
        let world = try await TestSupport.world()
        XCTAssertEqual(machine.account?.uid, world.live.uid)
        XCTAssertEqual(probe.mode, .helper)
        XCTAssertTrue(probe.multiplexers.contains { $0.kind == .tmux })
        XCTAssertEqual(probe.following, "tmux", "Follow the running private server, never start Herdr")
        XCTAssertNotNil(probe.multiplexers.first { $0.kind == .tmux }?.version)
        let spaces = Set(probe.topology?.nodes.values.filter { $0.kind == .session }.map(\.key) ?? [])
        XCTAssertFalse(spaces.isEmpty, "The private tmux server's spaces arrived")
        try await TestSupport.eventually { probe.latency != nil }
        sessions.add(saved, probe: probe)
        XCTAssertTrue(sessions.session(saved.id) === probe)
        let firstRoute = try XCTUnwrap(probe.route)
        addTeardownBlock { try await TestSupport.ask("start-sshd") }
        try await TestSupport.ask("stop-sshd")
        try await TestSupport.eventually(timeout: .seconds(15)) {
            if case .reconnecting = probe.link { return true }; return false
        }
        XCTAssertNil(probe.route)
        XCTAssertNotNil(probe.topology, "Spaces remain listed while reconnecting")
        try await TestSupport.ask("start-sshd")
        probe.retryNow()
        try await TestSupport.eventually(timeout: .seconds(30)) { probe.link == .connected && probe.topologyIsLive }
        XCTAssertNotNil(probe.route)
        XCTAssertNotEqual(probe.route, firstRoute, "A new helper connection")
        XCTAssertEqual(Set(probe.topology?.nodes.values.filter { $0.kind == .session }.map(\.key) ?? []), spaces,
                       "The same server spaces, by key, through the new helper")
        probe.disconnect()
    }

    /// Disconnect is explicit (user 19264): the host's helper ends (ssh.close), its UDP port with it, as on the Mac
    /// (HostDisconnectTests.testDisconnectEndsTheHostsHelper). Only a lost connection keeps it for a reconnect.
    func testDisconnectEndsTheHostsUDPHelper() async throws {
        var record = ResilienceFixture.host("this-mac")
        record.udp = true // UDP is the user's choice per host, off until chosen.
        let before = try await TestSupport.udpHelpers()
        let sessions = try await TestSupport.fixtureSessions([record], active: true)
        let session = try XCTUnwrap(sessions.session(record.id))
        try await TestSupport.eventually(timeout: .seconds(30)) { session.link == .connected }
        let started = try await TestSupport.udpHelpers().subtracting(before)
        XCTAssertFalse(started.isEmpty, "The connection started a UDP helper on the host")
        await session.disconnect().value
        var left = started
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: "helpers left \(left)") {
            left = try await TestSupport.udpHelpers().intersection(started); return left.isEmpty
        }
    }
}


extension SSHDriverLiveTests {
    func testAKeyTheHostDoesNotKnowIsRefused() async throws {
        let sessions = try await TestSupport.fixtureSessions([ResilienceFixture.host("this-mac")], trusted: false)
        let stranger = try await sessions.keys.generateED25519(label: "stranger")
        var record = try XCTUnwrap(sessions.ordered.first?.host)
        record.auth = .key(stranger.id)
        let probe = sessions.probe(record)
        probe.connect()
        try await TestSupport.eventually(timeout: .seconds(15)) { sessions.trustRequest != nil }
        sessions.resolve(try XCTUnwrap(sessions.trustRequest), trust: true)
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: "link: \(probe.link)") {
            if case .failed = probe.link { return true }; return false
        }
        guard case .failed(let reason) = probe.link else { return XCTFail("The unknown key must be refused") }
        // Upstream's app-side SSH text is replaced by the real refusal: the helper owns SSH errors now.
        XCTAssertEqual(reason, "SSH authentication refused")
        XCTAssertNil(probe.route)
    }
}
