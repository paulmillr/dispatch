import DispatchCore
import DispatchWire
import Foundation
import XCTest

final class HostGrantLifecycleTests: XCTestCase {
    func testMobileCapabilitiesMatchCanonicalCapabilityList() {
        let expected = "agent.events,agent.inspect,agent.pi,agent.pi.configure,agent.queue,agent.side,agent.submit,agent.version,backend.register,cancel,events,file.read,file.text,file.write,git.read,hooks.configure,host.identity,input.window,shell.lifecycle,stats.ping,stats.processes,stats.sample,tmux.pane,udp"
        XCTAssertEqual(HostGrant.mobileAllCapabilities.joined(separator: ","), expected)
        XCTAssertTrue(HostGrant.mobileAllCapabilities.contains(Api.PermissionCapabilityNames.fileWrite))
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

        // Files off removes file.read, file.text, file.write, git.read
        let filesOff = HostGrant.mobileCapabilities(chat: true, files: false, udp: false)
        XCTAssertFalse(filesOff.contains(Api.PermissionCapabilityNames.fileRead))
        XCTAssertFalse(filesOff.contains(Api.PermissionCapabilityNames.fileText))
        XCTAssertFalse(filesOff.contains(Api.PermissionCapabilityNames.fileWrite))
        XCTAssertFalse(filesOff.contains(Api.PermissionCapabilityNames.gitRead))
        XCTAssertTrue(filesOff.contains(Api.PermissionCapabilityNames.agentInspect))

        XCTAssertEqual(HostGrant.mobileSummary([]), "Restricted · SSH only")
        XCTAssertEqual(
            HostGrant.mobileSummary(Set(HostGrant.mobileAllCapabilities)),
            "Stats, tmux, Chat, Hooks, File reads, File edits, Git, UDP"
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

    /// Grants saved while Dispatch supported herdr load as the same grants without it, still current.
    func testASavedGrantWithTheRetiredFeatureStaysCurrentWithoutIt() throws {
        let retired = ["herdr.start", "herdr.rpc", "herdr.terminal"]
        func saved(_ grant: HostGrant, adding capabilities: [String]) throws -> HostGrant {
            var object = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(grant)) as? [String: Any])
            object["capabilities"] = try XCTUnwrap(object["capabilities"] as? [String]) + capabilities
            if let features = object["features"] as? [String] { object["features"] = features + ["herdr"] }
            return try JSONDecoder().decode(HostGrant.self, from: JSONSerialization.data(withJSONObject: object))
        }
        let chosen = HostGrant(helperEnabled: true, features: HostIntegrationDraft.defaultFeatures)
        let alone = HostGrant(helperEnabled: true, features: [.statistics, .files])
        let profile = HostGrant(profile: .full, hooks: true)
        XCTAssertEqual(try saved(chosen, adding: retired), chosen)
        XCTAssertEqual(try saved(profile, adding: retired), profile)
        // Only the retired feature brought this capability here, so it goes too.
        XCTAssertEqual(try saved(alone, adding: retired + ["backend.register"]), alone)
        XCTAssertTrue([chosen, alone, profile].allSatisfy { $0.isCurrent && $0.capabilities.isDisjoint(with: retired) })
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

        let active = HostGrant(helperEnabled: true, features: [.statistics, .chat, .tmux])
        XCTAssertTrue(draft.needsReconnect([active]), "Adding Files/Hooks beyond active grant needs reconnect")

        draft.toggleHelper()
        XCTAssertFalse(draft.helper)
        XCTAssertEqual(draft.grant.profile, .ordinary)
        XCTAssertFalse(draft.needsReconnect([active]))
    }

    func testReconnectBackoffBounds() {
        let backoff = ReconnectBackoff(base: .seconds(1), cap: .seconds(30))
        XCTAssertEqual(backoff.delay(attempt: 1), .seconds(1))
        XCTAssertEqual(backoff.delay(attempt: 2), .seconds(2))
        XCTAssertEqual(backoff.delay(attempt: 3), .seconds(4))
        XCTAssertEqual(backoff.delay(attempt: 5), .seconds(16))
        XCTAssertEqual(backoff.delay(attempt: 6), .seconds(30))
        XCTAssertEqual(backoff.delay(attempt: 100), .seconds(30))
        // The Mac's and the phone's host reconnects: 2, 4, 8… seconds, at most a minute.
        XCTAssertEqual((1...8).map(ReconnectBackoff.hostReconnect.delay(attempt:)), [2, 4, 8, 16, 32, 60, 60, 60].map { .seconds($0) })
    }

    func testReconnectBackoffSaturatesInsteadOfTrapping() {
        XCTAssertEqual(ReconnectBackoff(base: .seconds(Int64.max), cap: .seconds(Int64.max)).delay(attempt: 3), .nanoseconds(Int64.max))
        XCTAssertEqual(ReconnectBackoff(base: .seconds(1), cap: .seconds(Int64.max)).delay(attempt: 2), .seconds(2))
    }

    /// The consent sheet's one box for Files and one for Chat with every agent's hooks: a differing answer reads as nil
    /// and stays until the box is used.
    func testMergedConsentAnswersKeepDifferingChoicesUntilUsed() {
        let reading = HostGrant(helperEnabled: true, features: HostIntegrationDraft.defaultFeatures.subtracting([.filesWrite]))
        let stored: [HostHookAgent: Bool] = [.codex: true, .claude: false, .pi: true, .agy: true, .grok: true]
        var draft = HostIntegrationDraft(current: reading, agents: stored)
        XCTAssertNil(draft.fileAccess)
        XCTAssertNil(draft.agentAccess)
        XCTAssertEqual(draft.selection, HostIntegrationSelection(grant: reading, agents: stored))
        draft.toggleFileAccess(); draft.toggleAgentAccess()
        XCTAssertEqual([draft.fileAccess, draft.agentAccess], [true, true])
        XCTAssertTrue(draft.isDefault)
        draft.toggleFileAccess(); draft.toggleAgentAccess()
        XCTAssertEqual([draft.fileAccess, draft.agentAccess], [false, false])
        XCTAssertEqual(draft.features, [.statistics, .tmux])
        draft.toggleFileAccess(); draft.toggleAgentAccess()
        XCTAssertTrue(draft.isDefault)

        // Chat without hooks, as unticking every agent once saved it.
        let chatting = HostGrant(helperEnabled: true, features: HostIntegrationDraft.defaultFeatures.subtracting([.hooks]))
        draft = HostIntegrationDraft(current: chatting, agents: [:])
        XCTAssertNil(draft.agentAccess)
        XCTAssertEqual(draft.grant, chatting)
        // Settings › Hosts: an agent's hooks turn Chat on, and Chat off turns every agent's hooks off.
        draft.toggle(.chat)
        XCTAssertTrue(draft.features.isDisjoint(with: [.chat, .hooks]))
        draft.toggle(.agent(.pi))
        XCTAssertTrue(draft.features.isSuperset(of: [.chat, .hooks]))
        draft.toggle(.chat)
        XCTAssertEqual(draft.selection.agents, [.codex: false, .claude: false, .pi: false, .agy: false, .grok: false])
    }
}
