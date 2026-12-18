import DispatchCore
import DispatchWire
import Foundation
import XCTest

final class HostGrantLifecycleTests: XCTestCase {
    func testMobileCapabilitiesMatchCanonical26CapabilityList() {
        let expected = "agent.events,agent.inspect,agent.pi,agent.pi.configure,agent.queue,agent.side,agent.submit,agent.version,backend.register,cancel,events,file.read,file.text,git.read,herdr.rpc,herdr.start,herdr.terminal,hooks.configure,host.identity,input.window,shell.lifecycle,stats.ping,stats.processes,stats.sample,tmux.pane,udp"
        XCTAssertEqual(HostGrant.mobileAllCapabilities.joined(separator: ","), expected)
        XCTAssertFalse(HostGrant.mobileAllCapabilities.contains(Api.PermissionCapabilityNames.fileWrite))
        XCTAssertTrue(HostGrant.mobileAllCapabilities.contains(Api.PermissionCapabilityNames.gitRead))

        // Default iOS host switches: chat on, files on, UDP off
        let defaultMobile = HostGrant.mobileCapabilities(chat: true, files: true, udp: false)
        XCTAssertFalse(defaultMobile.contains(Api.PermissionCapabilityNames.udp))
        XCTAssertTrue(defaultMobile.contains(Api.PermissionCapabilityNames.hooksConfigure))
        XCTAssertTrue(defaultMobile.contains(Api.PermissionCapabilityNames.gitRead))

        // Chat off removes agent.* and hooks.configure while keeping files/git/stats/mux
        let chatOff = HostGrant.mobileCapabilities(chat: false, files: true, udp: false)
        XCTAssertTrue(chatOff.allSatisfy { !HostGrant.isChatCapability($0) })
        XCTAssertTrue(chatOff.contains(Api.PermissionCapabilityNames.tmuxPane))
        XCTAssertTrue(chatOff.contains(Api.PermissionCapabilityNames.fileRead))

        // Files off removes file.read, file.text, git.read
        let filesOff = HostGrant.mobileCapabilities(chat: true, files: false, udp: false)
        XCTAssertFalse(filesOff.contains(Api.PermissionCapabilityNames.fileRead))
        XCTAssertFalse(filesOff.contains(Api.PermissionCapabilityNames.fileText))
        XCTAssertFalse(filesOff.contains(Api.PermissionCapabilityNames.gitRead))
        XCTAssertTrue(filesOff.contains(Api.PermissionCapabilityNames.agentInspect))

        XCTAssertEqual(HostGrant.mobileSummary([]), "Restricted · SSH only")
        XCTAssertEqual(
            HostGrant.mobileSummary(Set(HostGrant.mobileAllCapabilities)),
            "Stats, tmux, herdr, Chat, Hooks, File reads, Git, UDP"
        )
    }

    func testScopeKeyUsesLengthFramingAndSHA256() {
        // Verify RFC 6234 SHA-256 behavior indirectly via deterministic scope key and collision resistance.
        let scopeA = HostIntegrationScope(executable: "/usr/bin/ssh", destination: "web", configuration: "user alice\nhostname 10.0.0.1\n")
        let scopeB = HostIntegrationScope(executable: "/usr/bin/ssh", destination: "web", configuration: "user alice\r\nhostname 10.0.0.1\r\n")
        let scopeC = HostIntegrationScope(executable: "/usr/bin/ssh", destination: "web", configuration: "user root\nhostname 10.0.0.1\n")

        XCTAssertNotNil(scopeA)
        XCTAssertEqual(scopeA, scopeB, "CRLF normalization must produce identical scope fingerprints")
        XCTAssertEqual(scopeA?.key, scopeB?.key)
        XCTAssertEqual(scopeA?.key.count, 64)
        XCTAssertNotEqual(scopeA?.key, scopeC?.key, "Different accounts must never share a scope key")

        // Length framing prevents concatenation collisions ("ab" + "c" vs "a" + "bc").
        let s1 = HostIntegrationScope(executable: "/ab", destination: "c", configurationFingerprint: "f", account: "u")
        let s2 = HostIntegrationScope(executable: "/a", destination: "bc", configurationFingerprint: "f", account: "u")
        XCTAssertNotEqual(s1.key, s2.key)

        // Rejects non-absolute executables or ambiguous/missing user lines.
        XCTAssertNil(HostIntegrationScope(executable: "ssh", destination: "web", configuration: "user alice\n"))
        XCTAssertNil(HostIntegrationScope(executable: "/usr/bin/ssh", destination: "web", configuration: "hostname 10.0.0.1\n"))
        XCTAssertNil(HostIntegrationScope(executable: "/usr/bin/ssh", destination: "web", configuration: "user a\nuser b\n"))
    }

    func testLiveGrantChangeEnforcesCeilingPlainSSHAndCarrierInvariants() {
        let fullNoUDP = HostGrant(helperEnabled: true, features: HostIntegrationDraft.defaultFeatures)
        let fullWithUDP = HostGrant(helperEnabled: true, features: HostIntegrationDraft.defaultFeatures.union([.udp]))
        let reducedNoFiles = HostGrant(helperEnabled: true, features: HostIntegrationDraft.defaultFeatures.subtracting([.files, .filesWrite, .git]))
        let ordinary = HostGrant(profile: .ordinary)

        // Reduction within ceiling succeeds live
        XCTAssertTrue(fullNoUDP.permitsLiveChange(to: reducedNoFiles, current: fullNoUDP))
        // Restoring back up to originally authorized ceiling succeeds live
        XCTAssertTrue(fullNoUDP.permitsLiveChange(to: fullNoUDP, current: reducedNoFiles))
        // Escalating past login ceiling requires reconnect
        XCTAssertFalse(reducedNoFiles.permitsLiveChange(to: fullNoUDP, current: reducedNoFiles))
        // Toggling UDP carrier in EITHER direction requires reconnect
        XCTAssertFalse(fullWithUDP.permitsLiveChange(to: fullNoUDP, current: fullWithUDP))
        XCTAssertFalse(fullNoUDP.permitsLiveChange(to: fullWithUDP, current: fullNoUDP))
        // Switching to/from ordinary SSH requires reconnect
        XCTAssertFalse(fullNoUDP.permitsLiveChange(to: ordinary, current: fullNoUDP))
        XCTAssertFalse(fullNoUDP.permitsLiveChange(to: fullNoUDP, current: ordinary))

        // Immediate withdrawal intersection
        let withdrawn = fullNoUDP.reduced(to: reducedNoFiles)
        XCTAssertFalse(withdrawn.capabilities.contains(Api.PermissionCapabilityNames.fileRead))
        XCTAssertFalse(withdrawn.capabilities.contains(Api.PermissionCapabilityNames.fileWrite))
        XCTAssertTrue(withdrawn.capabilities.contains(Api.PermissionCapabilityNames.tmuxPane))
    }

    func testHostGrantRevision1And2MigrationNeverAddsUDP() throws {
        // Simulate a stored revision-1 grant with all features previously saved.
        let legacyJSON = """
        {
          "profile": "full",
          "hooks": true,
          "revision": 1,
          "capabilities": ["host.identity", "stats.sample", "file.read", "file.text", "file.write", "udp"],
          "features": ["statistics", "files", "filesWrite", "chat", "hooks", "git", "tmux", "herdr", "udp"]
        }
        """
        let decoded = try JSONDecoder().decode(HostGrant.self, from: Data(legacyJSON.utf8))
        XCTAssertEqual(decoded.revision, HostGrant.currentRevision)
        XCTAssertFalse(decoded.capabilities.contains(Api.PermissionCapabilityNames.udp))
        XCTAssertFalse(decoded.selectedFeatures.contains(.udp))
        XCTAssertTrue(decoded.capabilities.contains(Api.PermissionCapabilityNames.statsPing))
    }

    func testHostIntegrationDraftFilesWriteDependencyAndReconnectCheck() {
        var draft = HostIntegrationDraft(current: nil, agents: [:])
        XCTAssertTrue(draft.isDefault)
        XCTAssertTrue(draft.helper)
        XCTAssertFalse(draft.checked.contains(.udp))

        // Turning Files off automatically turns FilesWrite off.
        draft.toggle(.files)
        XCTAssertFalse(draft.checked.contains(.files))
        XCTAssertFalse(draft.checked.contains(.filesWrite))

        // Turning FilesWrite back on automatically turns Files back on.
        draft.toggle(.filesWrite)
        XCTAssertTrue(draft.checked.contains(.files))
        XCTAssertTrue(draft.checked.contains(.filesWrite))

        let active = HostGrant(helperEnabled: true, features: [.statistics, .chat, .tmux, .herdr])
        XCTAssertTrue(draft.needsReconnect([active]), "Adding Files/Hooks beyond active grant needs reconnect")

        draft.useRestricted()
        XCTAssertFalse(draft.helper)
        XCTAssertEqual(draft.grant.profile, .ordinary)
        XCTAssertFalse(draft.needsReconnect([active]))
    }

    func testHostSessionStateLifecycleHardStopsAndLiveGrantEvaluation() {
        let t0 = Date(timeIntervalSince1970: 1_000)
        let t1 = Date(timeIntervalSince1970: 1_010)
        let t2 = Date(timeIntervalSince1970: 1_020)
        var session = HostSessionState()

        let baseCaps = Set(HostGrant.mobileCapabilities(chat: true, files: true, udp: false))
        XCTAssertTrue(session.beginConnect(authorizedCapabilities: baseCaps, at: t0))
        XCTAssertEqual(session.link, .connecting)

        session.didBecomeHelper(route: 5, epoch: 1, capabilities: baseCaps, at: t1)
        XCTAssertTrue(session.link.isConnected)
        XCTAssertEqual(session.mode, .helper)
        XCTAssertNil(session.droppedAt)

        // Reducing files off is allowed live
        let noFiles = Set(HostGrant.mobileCapabilities(chat: true, files: false, udp: false))
        XCTAssertEqual(session.evaluateLiveGrantChange(requested: noFiles), .applyLive(noFiles.sorted()))
        XCTAssertTrue(session.confirmLiveGrant(requested: noFiles, applied: noFiles))
        XCTAssertEqual(session.activeCapabilities, noFiles)

        // Turning UDP on exceeds ceiling & changes carrier -> requiresReconnect
        let withUDP = Set(HostGrant.mobileCapabilities(chat: true, files: false, udp: true))
        XCTAssertEqual(session.evaluateLiveGrantChange(requested: withUDP), .requiresReconnect)

        // Dropping from connected records droppedAt
        session.didChangeLink(.reconnecting(attempt: 1, since: t2, reason: "EOF"), at: t2)
        XCTAssertEqual(session.droppedAt, t2)
        XCTAssertNil(session.route)
        XCTAssertEqual(session.problem(deviceName: "iPhone"), "EOF")

        session.networkUnavailable = true
        XCTAssertEqual(session.problem(deviceName: "iPhone"), "This iPhone is offline. Dispatch reconnects when the network is back.")

        // Host key mismatch is a hard stop against auto-reconnect
        session.didDetectHostKeyMismatch(expected: "SHA256:aaa", presented: "SHA256:bbb", reason: "Host key changed", at: t2)
        XCTAssertFalse(session.canAutoReconnect)
        XCTAssertTrue(session.link.isFailed)
        XCTAssertFalse(session.beginConnect(authorizedCapabilities: baseCaps, at: t2), "A mismatch is a hard stop until cleared")
        XCTAssertTrue(session.trust.isMismatch)
        XCTAssertTrue(session.link.isFailed)
        session.clearHostKeyMismatch()
        XCTAssertTrue(session.canAutoReconnect)

        // Parking blocks auto-reconnect until unparked
        session.park(at: t2)
        XCTAssertFalse(session.canAutoReconnect)
        XCTAssertFalse(session.beginConnect(authorizedCapabilities: baseCaps, at: t2))
        session.unpark()
        XCTAssertTrue(session.canAutoReconnect)
    }

    func testReconnectBackoffBounds() {
        let backoff = ReconnectBackoff(base: .seconds(1), cap: .seconds(30))
        XCTAssertEqual(backoff.delay(attempt: 1), .seconds(1))
        XCTAssertEqual(backoff.delay(attempt: 2), .seconds(2))
        XCTAssertEqual(backoff.delay(attempt: 3), .seconds(4))
        XCTAssertEqual(backoff.delay(attempt: 5), .seconds(16))
        XCTAssertEqual(backoff.delay(attempt: 6), .seconds(30))
        XCTAssertEqual(backoff.delay(attempt: 100), .seconds(30))
    }

    func testANewConnectionDropsTheRouteOfTheOneItReplaces() {
        var session = HostSessionState()
        let now = Date(timeIntervalSince1970: 0)
        XCTAssertTrue(session.beginConnect(authorizedCapabilities: [], at: now))
        session.didBecomeHelper(route: 7, epoch: 3, capabilities: [], at: now)
        XCTAssertTrue(session.beginConnect(authorizedCapabilities: [], at: now))
        XCTAssertNil(session.route)
        XCTAssertNil(session.epoch)
        XCTAssertNil(session.mode)
    }

    func testReconnectBackoffSaturatesInsteadOfTrapping() {
        XCTAssertEqual(ReconnectBackoff(base: .seconds(Int64.max), cap: .seconds(Int64.max)).delay(attempt: 3), .nanoseconds(Int64.max))
        XCTAssertEqual(ReconnectBackoff(base: .seconds(1), cap: .seconds(Int64.max)).delay(attempt: 2), .seconds(2))
    }
}
