import DispatchCore
import XCTest
import DispatchWire
@testable import DispatchApp

final class SSHIntegrationPolicyTests: RecordedCase {
    /// What herdr's feature gave while Dispatch supported it.
    private static let retired = ["herdr.start", "herdr.rpc", "herdr.terminal"]

    func testEveryConsentCombinationAndUpgrade() throws {
        let choices = HostIntegrationDraft.Choice.all
        for mask in 0..<(1 << choices.count) {
            var draft = HostIntegrationDraft(current: .init(helperEnabled: false, features: []), agents: [:])
            draft.toggleHelper()
            let chosen = Set(choices.enumerated().compactMap { mask & (1 << $0.offset) != 0 ? $0.element : nil })
            for choice in choices where chosen.contains(choice) { draft.toggle(choice) }
            let grant = draft.grant
            let files = chosen.contains(.files) || chosen.contains(.filesWrite)
            for capability in ["file.read", "file.text", "git.read"] {
                XCTAssertEqual(grant.capabilities.contains(capability), files)
            }
            XCTAssertEqual(grant.capabilities.contains("file.write"), chosen.contains(.filesWrite))
            XCTAssertEqual(grant.capabilities.contains("udp"), chosen.contains(.udp))
            XCTAssertEqual(grant.capabilities.contains("stats.sample"), chosen.contains(.stats))
            XCTAssertEqual(grant.capabilities.contains("agent.inspect"), grant.hooks || chosen.contains(.chat), "Hooks need Chat")
            XCTAssertEqual(grant.hooks, HostHookAgent.allCases.contains { chosen.contains(.agent($0)) })
            for agent in HostHookAgent.allCases { XCTAssertEqual(draft.selection.agents[agent], chosen.contains(.agent(agent))) }
            for revision in 1...HostGrant.currentRevision {
                var old = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(grant)) as? [String: Any])
                old["revision"] = revision
                var features = grant.selectedFeatures
                var capabilities = grant.capabilities
                if revision < 3 { capabilities.formUnion(["file.read", "file.text"]) }
                if revision == 1 { features.remove(.udp); capabilities.remove("udp") }
                // Every grant saved then had herdr, implied like tmux.
                old["features"] = features.map(\.rawValue) + ["herdr"]
                old["capabilities"] = Array(capabilities) + Self.retired
                let upgraded = try JSONDecoder().decode(HostGrant.self, from: JSONSerialization.data(withJSONObject: old))
                if revision == 2 && features == Set(HostIntegrationFeature.allCases) { features.remove(.udp) }
                XCTAssertEqual(upgraded, HostGrant(helperEnabled: true, features: features))
                XCTAssertTrue(upgraded.isCurrent)
            }
            draft.toggleHelper()
            XCTAssertTrue(draft.grant.capabilities.isEmpty)
            XCTAssertTrue(draft.selection.agents.isEmpty)
            XCTAssertEqual(draft.grant.accessSummary, "Restricted · SSH only")
            XCTAssertTrue(HostIntegrationDraft(current: draft.grant, agents: [.pi: true]).checked.isEmpty)
        }
    }

    func testRestoringALiveFeatureStaysWithinLoginConsent() {
        let login = HostGrant(helperEnabled: true, features: [.statistics, .files])
        let reduced = HostGrant(helperEnabled: true, features: [.statistics])
        XCTAssertTrue(login.permitsLiveChange(to: login, current: reduced))
        XCTAssertFalse(reduced.permitsLiveChange(to: login, current: reduced))
        let udp = HostGrant(helperEnabled: true, features: [.statistics, .udp])
        XCTAssertFalse(udp.permitsLiveChange(to: udp, current: reduced))
    }

    /// UDP is a per-host choice. A full profile is every capability but UDP; choosing UDP adds it.
    @MainActor
    func testFullGrantUsesTheRegistryAndUDPIsTheUsersChoice() {
        let full = HostGrant(profile: .full, hooks: true)
        let selected = HostGrant(helperEnabled: true, features: Set(HostIntegrationFeature.allCases))
        let without = HostGrant(helperEnabled: true, features: selected.selectedFeatures.subtracting([.udp]))
        let all = Set(Api.PermissionCapabilityNames.all).subtracting(Self.retired), noUDP = all.subtracting([Api.PermissionCapabilityNames.udp])
        XCTAssertEqual([full.capabilities, selected.capabilities, without.capabilities], [noUDP, all, noUDP])
        XCTAssertFalse(full.selectedFeatures.contains(.udp))
        XCTAssertFalse(HostGrant(profile: .statistics).capabilities.contains(Api.PermissionCapabilityNames.udp))
        XCTAssertTrue(selected.isCurrent, "a grant whose user turned UDP on stays current")
        XCTAssertFalse(HostIntegrationDraft(current: nil, agents: [:]).features.contains(.udp), "a new host's sheet starts without UDP")
        XCTAssertTrue(HostIntegrationDraft(current: nil, agents: [:]).isDefault)
        XCTAssertEqual(SSHCoordinator.fullFeatures.grant.capabilities, noUDP)
    }

    @MainActor
    func testOlderGrantsOnlyLoseAmbiguousPermissions() throws {
        func upgrade(_ features: Set<HostIntegrationFeature>, extras: [String] = []) throws -> HostGrant {
            let grant = HostGrant(helperEnabled: true, features: features)
            var json = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(grant)) as? [String: Any])
            json["revision"] = 2
            json["features"] = features.map(\.rawValue) + ["herdr"]
            json["capabilities"] = Array(grant.capabilities) + Self.retired + extras
            return try JSONDecoder().decode(HostGrant.self, from: JSONSerialization.data(withJSONObject: json))
        }
        XCTAssertEqual(try upgrade(Set(HostIntegrationFeature.allCases)), SSHCoordinator.fullFeatures.grant)
        XCTAssertEqual(try upgrade([.chat], extras: ["file.text", "file.read"]),
                       HostGrant(helperEnabled: true, features: [.chat]))
        XCTAssertTrue(try upgrade([.statistics, .udp]).capabilities.contains("udp"))
    }

    /// A grant 0.1.11 saved (revision 1, which had no UDP) gains none, and is current, so no sheet asks again.
    func testOlderGrantsGainNoUDP() throws {
        func migrated(_ grant: HostGrant) throws -> HostGrant {
            var old = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(grant)) as? [String: Any])
            old["revision"] = 1
            if var capabilities = old["capabilities"] as? [String] {
                capabilities.removeAll { $0 == Api.PermissionCapabilityNames.udp }
                old["capabilities"] = capabilities
            }
            return try JSONDecoder().decode(HostGrant.self, from: JSONSerialization.data(withJSONObject: old))
        }
        let chosen = HostGrant(helperEnabled: true, features: [.statistics, .files])
        XCTAssertEqual(try migrated(chosen), chosen)
        for profile in [HostGrant(profile: .full, hooks: true), HostGrant(profile: .statistics)] {
            let old = try migrated(profile)
            XCTAssertFalse(old.capabilities.contains(Api.PermissionCapabilityNames.udp))
            XCTAssertFalse(old.selectedFeatures.contains(.udp))
            XCTAssertTrue(old.isCurrent, "\(profile.profile)")
        }
        let saved = try JSONDecoder().decode(HostGrant.self, from: JSONEncoder().encode(chosen))
        XCTAssertEqual(saved, chosen)
    }
    @MainActor
    func testAgentSetupChoicesPersistBothAnswersWithoutTreatingAbsenceAsRefusal() async throws {
        let name = "SSHAgentSetupTests." + System.uuid().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        defer { AppReplay.retire { defaults.removePersistentDomain(forName: name) } }
        let store = SSHIntegrationPermissions(defaults: defaults), target = scope()
        let grant = HostGrant(profile: .full, hooks: true)
        store.save(grant, for: target)
        XCTAssertEqual(HostHookAgent.allCases.map { store.hooks(target, agent: $0) }, [nil, nil, nil, nil, nil])
        for (agent, answer) in [(HostHookAgent.codex, true), (.claude, false)] {
            let result = await store.chooseHooks(target, agent: agent) { answer }
            XCTAssertEqual(result, answer)
        }
        let canceled = await store.chooseHooks(target, agent: .pi) { nil }
        XCTAssertNil(canceled)
        store.save(grant, for: target)
        let restored = SSHIntegrationPermissions(defaults: defaults)
        XCTAssertEqual(HostHookAgent.allCases.map { restored.hooks(target, agent: $0) }, [true, false, nil, nil, nil])
        for agent in [HostHookAgent.codex, .claude] {
            let result = await restored.chooseHooks(target, agent: agent) { XCTFail("A saved decision must not prompt again"); return nil }
            XCTAssertEqual(result, agent == .codex)
        }
        XCTAssertEqual(HostHookAgent.allCases.map { restored.hooks(scope(user: "bob"), agent: $0) }, [nil, nil, nil, nil, nil])
        let installedLater = await restored.chooseHooks(target, agent: .pi) { true }
        XCTAssertEqual(installedLater, true)
        restored.reset(target)
        XCTAssertEqual(HostHookAgent.allCases.map { restored.hooks(target, agent: $0) }, [nil, nil, nil, nil, nil])
    }

    @MainActor
    func testCanceledAgentSetupWaitersCannotSaveLateAnswers() async {
        for remaining in [false, true] {
            let store = SSHIntegrationPermissions(defaults: nil), target = scope()
            store.save(.init(profile: .full, hooks: true), for: target)
            var finish: CheckedContinuation<Bool?, Never>?
            var prompts = 0
            let present: @MainActor () async -> Bool? = {
                prompts += 1
                return await withCheckedContinuation { finish = $0 }
            }
            let first = Task { await store.chooseHooks(target, agent: .pi, present: present) }
            while finish == nil { await Task.yield() }
            var started = false
            let second = remaining ? Task { started = true; return await store.chooseHooks(target, agent: .pi, present: present) } : nil
            while remaining && !started { await Task.yield() }
            first.cancel()
            finish?.resume(returning: true)
            let canceled = await first.value
            let answer = await second?.value
            XCTAssertNil(canceled)
            XCTAssertEqual(answer, remaining ? true : nil)
            XCTAssertEqual(store.hooks(target, agent: .pi), remaining ? true : nil)
            XCTAssertEqual(prompts, 1)
        }
    }

    @MainActor
    func testConcurrentAgentSetupChoicesCannotUndoRevocationOrReset() async {
        for reset in [false, true] {
            let store = SSHIntegrationPermissions(defaults: nil), target = scope()
            store.save(.init(profile: .full, hooks: true), for: target)
            var finish: CheckedContinuation<Bool?, Never>?
            var prompts = 0
            let present: @MainActor () async -> Bool? = {
                prompts += 1
                return await withCheckedContinuation { finish = $0 }
            }
            let first = Task { await store.chooseHooks(target, agent: .pi, present: present) }
            while finish == nil { await Task.yield() }
            var started = false
            let second = Task { started = true; return await store.chooseHooks(target, agent: .pi, present: present) }
            while !started { await Task.yield() }
            if reset { store.resetAll() }
            else { store.save(.init(profile: .full, hooks: false), for: target) }
            finish?.resume(returning: true)
            let answers = await [first.value, second.value]
            XCTAssertEqual(answers, [nil, nil])
            XCTAssertEqual(prompts, 1)
            XCTAssertNil(store.hooks(target, agent: .pi))
        }
    }

    func testStatsPermissionDisclosesProcessEnumeration() {
        XCTAssertTrue(HostIntegrationFeature.statistics.detail.contains("processes"))
        XCTAssertTrue(HostIntegrationFeature.statistics.capabilities.contains("stats.processes"))
    }

    /// Settings › Hosts sums a login up in a few chips: parts show only where they differ from the defaults.
    @MainActor func testAHostsChipsSumUpItsPermissions() {
        var draft = HostIntegrationDraft(current: nil, agents: [:])
        func chips() -> [String] { SSHHostsSettings.summary(draft).map { $0.on ? $0.title : "-" + $0.title } }
        XCTAssertEqual(chips(), ["Stats", "Files", "Chat"], "the defaults")
        draft.toggle(.filesWrite); draft.toggle(.agent(.pi)); draft.toggle(.udp)
        let agents = HostHookAgent.allCases.count
        XCTAssertEqual(chips(), ["Stats", "Files · read-only", "Chat · \(agents - 1) of \(agents) agents", "UDP"])
        for agent in HostHookAgent.allCases where agent != .pi { draft.toggle(.agent(agent)) }
        XCTAssertEqual(chips()[2], "Chat · no hooks")
        for choice in [HostIntegrationDraft.Choice.stats, .files, .chat, .udp] { draft.toggle(choice) }
        XCTAssertEqual(chips(), ["-Stats", "-Files", "-Chat"])
    }

    /// Files lists, reads and copies out; writing is Edit and copy in files, on by default and nested under Files: turning
    /// Files off turns it off, turning it on turns Files on. Saved grants keep what they allowed and stay current.
    func testCopyFilesInIsItsOwnFeatureUnderFiles() throws {
        XCTAssertFalse(HostIntegrationFeature.files.capabilities.contains("file.write"))
        XCTAssertTrue(HostIntegrationFeature.filesWrite.capabilities.contains("file.write"))
        var draft = HostIntegrationDraft(current: nil, agents: [:])
        XCTAssertTrue(draft.checked.contains(.filesWrite), "On for new hosts")
        XCTAssertTrue(draft.grant.capabilities.contains("file.write"))
        XCTAssertTrue(draft.isDefault)
        draft.toggle(.filesWrite)
        XCTAssertTrue(draft.features.contains(.files))
        XCTAssertFalse(draft.features.contains(.filesWrite))
        XCTAssertFalse(draft.grant.capabilities.contains("file.write"))
        XCTAssertTrue(draft.grant.capabilities.contains("file.read"), "Read-only still lists and copies out")
        XCTAssertFalse(draft.isDefault)
        draft.toggle(.filesWrite)
        draft.toggle(.files)
        XCTAssertFalse(draft.checked.contains(.filesWrite), "Writing needs Files")
        XCTAssertTrue(draft.features.isDisjoint(with: [.files, .filesWrite, .git]))
        draft.toggle(.filesWrite)
        XCTAssertTrue(draft.checked.isSuperset(of: [.files, .filesWrite]), "Copying in turns Files on")
        XCTAssertTrue(HostGrant(profile: .full).selectedFeatures.contains(.filesWrite))

        func decode(_ capabilities: [String]) throws -> HostGrant {
            let base = ["host.identity", "shell.lifecycle", "cancel", "events", "input.window", "stats.sample", "stats.ping",
                        "stats.processes", "file.read", "file.text", "git.read"]
            let json: [String: Any] = ["profile": "full", "hooks": false, "revision": HostGrant.currentRevision,
                                       "capabilities": base + capabilities, "features": ["statistics", "files", "git"]]
            return try JSONDecoder().decode(HostGrant.self, from: JSONSerialization.data(withJSONObject: json))
        }
        let writing = try decode(["file.write"])
        XCTAssertTrue(writing.selectedFeatures.contains(.filesWrite), "Files that wrote keeps writing")
        XCTAssertTrue(writing.isCurrent)
        let reading = try decode([])
        XCTAssertFalse(reading.selectedFeatures.contains(.filesWrite))
        XCTAssertTrue(reading.isCurrent, "Files from before writing existed is current, not asked again")
        XCTAssertEqual(HostIntegrationDraft(current: reading, agents: [:]).checked.contains(.filesWrite), false)
    }

    func testIndividualFeaturesRoundTripAndNeverEnableUnselectedOperations() throws {
        for mask in 0..<(1 << HostIntegrationFeature.allCases.count) {
            let selected = Set(HostIntegrationFeature.allCases.enumerated().compactMap { index, feature in
                mask & (1 << index) == 0 ? nil : feature
            })
            let grant = HostGrant(helperEnabled: true, features: selected)
            XCTAssertTrue(grant.isCurrent)
            XCTAssertEqual(try JSONDecoder().decode(HostGrant.self, from: JSONEncoder().encode(grant)), grant)
            XCTAssertEqual(grant.capabilities.contains("stats.sample"), selected.contains(.statistics))
            XCTAssertEqual(grant.capabilities.contains("tmux.pane"), selected.contains(.tmux))
            XCTAssertFalse(grant.capabilities.contains { $0.hasPrefix("herdr.") }, "No grant gives the retired capabilities")
            XCTAssertEqual(grant.capabilities.contains("agent.inspect"), selected.contains(.chat))
            XCTAssertEqual(grant.capabilities.contains("agent.side"), selected.contains(.chat))
            let reads = selected.contains(.files) || selected.contains(.filesWrite)
            XCTAssertEqual(grant.capabilities.contains("file.read"), reads)
            XCTAssertEqual(grant.capabilities.contains("file.text"), reads)
            XCTAssertEqual(grant.capabilities.contains("file.write"), selected.contains(.filesWrite))
            XCTAssertEqual(grant.hooks, selected.contains(.hooks))
            let reduced = HostGrant(profile: .full, hooks: true).reduced(to: grant)
            // A full profile has no UDP (the user's choice per host), and a reduction adds none.
            XCTAssertEqual(reduced, HostGrant(helperEnabled: true, features: selected.subtracting([.udp])))
            XCTAssertTrue(grant.reduced(to: .init(profile: .full, hooks: true)).capabilities.isSubset(of: grant.capabilities))
        }
        let plain = HostGrant(helperEnabled: false, features: Set(HostIntegrationFeature.allCases))
        XCTAssertTrue(plain.capabilities.isEmpty)
        XCTAssertEqual(plain.profile, .ordinary)
    }

    private func scope(user: String = "alice", destination: String = "build", executable: String = "/usr/bin/ssh", suffix: String = "") -> HostIntegrationScope {
        HostIntegrationScope(executable: executable, destination: destination, configuration: "hostname machine\nuser \(user)\n" + suffix)!
    }

    func testGrantsDoNotTransferBetweenAccountsAliasesExecutablesOrConfigurations() {
        let base = scope()
        for other in [scope(user: "bob"), scope(destination: "alias"), scope(executable: "/opt/bin/ssh"), scope(suffix: "identityfile /new/key\n")] {
            XCTAssertNotEqual(base.key, other.key)
        }
        XCTAssertEqual(base.key, scope().key)
        XCTAssertNil(HostIntegrationScope(executable: "/usr/bin/ssh", destination: "host", configuration: "hostname host"))
        XCTAssertNil(HostIntegrationScope(executable: "/usr/bin/ssh", destination: "host", configuration: "user a\nuser b"))
    }

    @MainActor
    func testNativeSSHClonesReusePersistedConsentWithoutDuplicatingForwarding() async throws {
        let suite = "SSHCloneConsentTests." + System.uuid().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { AppReplay.retire { defaults.removePersistentDomain(forName: suite) } }
        for forwarding in [[], ["-L", "19001:localhost:22", "-R", "19002:localhost:22", "-D", "19003"]] {
            let original = try XCTUnwrap(SSHInvocation.parse(
                ["-F", "/dev/null", "-l", "dispatch-test"] + forwarding + ["example.invalid"], isTerminal: true))
            // Use real OpenSSH -G to represent a choice saved before this fix.
            // It resolves locally and never connects to example.invalid.
            let previous = try await SSHCommand.run(executable: "/usr/bin/ssh", arguments:
                ["-G"] + original.options + ["--", original.destination])
            XCTAssertEqual(previous.status, 0)
            let originalScope = try XCTUnwrap(HostIntegrationScope(executable: "/usr/bin/ssh", destination: original.destination,
                configuration: String(decoding: previous.output, as: UTF8.self)))
            for profile in HostIntegrationProfile.allCases {
                let grant = HostGrant(profile: profile, hooks: profile == .full)
                SSHIntegrationPermissions(defaults: defaults).save(grant, for: originalScope)
                let store = SSHIntegrationPermissions(defaults: defaults)
                var invocation = original
                var prompts = 0
                for _ in 0..<3 {
                    // SSHLaunchRequest retains these original options; Command-N
                    // turns its SSHShell into a fresh native terminal command.
                    let shell = SSHShell(destination: invocation.destination, options: invocation.options)
                    invocation = try XCTUnwrap(SSHInvocation.parse(shell.arguments, isTerminal: true))
                    let resolved = try await SSHCommand.run(executable: shell.executable,
                        arguments: ["-G", "-o", "ClearAllForwardings=no"] + invocation.options + ["--", invocation.destination])
                    XCTAssertEqual(resolved.status, 0)
                    let config = String(decoding: resolved.output, as: UTF8.self)
                    let cloneScope = try XCTUnwrap(HostIntegrationScope(executable: shell.executable, destination: shell.destination, configuration: config))
                    XCTAssertEqual(cloneScope, originalScope)
                    let remembered = await store.choose(cloneScope) { _ in prompts += 1; return nil }
                    XCTAssertEqual(remembered, grant)
                    // Verify the actual connection still suppresses forwarded
                    // listeners, independently of consent normalization.
                    let actual = try await SSHCommand.run(executable: shell.executable,
                        arguments: ["-G"] + invocation.options + ["--", invocation.destination])
                    let effective = String(decoding: actual.output, as: UTF8.self)
                    XCTAssertTrue(effective.contains("clearallforwardings yes\n"))
                    XCTAssertFalse(effective.contains("localforward "))
                    XCTAssertFalse(effective.contains("remoteforward "))
                }
                XCTAssertEqual(prompts, 0, "Command-N must reuse the persisted choice for this account and configuration")
            }
        }
    }

    func testCloneConsentStillDistinguishesResolvedAccountRouteAndIdentity() async throws {
        func resolved(_ options: [String]) async throws -> HostIntegrationScope {
            let invocation = try XCTUnwrap(SSHInvocation.parse(
                ["-F", "/dev/null", "-o", "ClearAllForwardings=yes"] + options + ["example.invalid"], isTerminal: true))
            let result = try await SSHCommand.run(executable: "/usr/bin/ssh",
                arguments: ["-G", "-o", "ClearAllForwardings=no"] + invocation.options + ["--", invocation.destination])
            XCTAssertEqual(result.status, 0)
            let config = String(decoding: result.output, as: UTF8.self)
            return try XCTUnwrap(HostIntegrationScope(executable: "/usr/bin/ssh", destination: invocation.destination, configuration: config))
        }
        let base = try await resolved(["-l", "alice"])
        for options in [["-l", "bob"], ["-l", "alice", "-p", "2222"],
                        ["-l", "alice", "-o", "IdentityFile=/tmp/different-key"],
                        ["-l", "alice", "-o", "HostName=other.invalid"],
                        ["-l", "alice", "-o", "ProxyCommand=/usr/bin/false"]] {
            let other = try await resolved(options)
            XCTAssertNotEqual(other, base)
        }
    }

    func testCapabilitiesAndLiveReductions() {
        let full = HostGrant(profile: .full, hooks: true)
        for profile in HostIntegrationProfile.allCases {
            let grant = HostGrant(profile: profile)
            XCTAssertTrue(grant.isCurrent)
            XCTAssertFalse(grant.hooks)
            XCTAssertEqual(grant.capabilities.contains("stats.ping"), profile != .ordinary)
            XCTAssertTrue(grant.capabilities.isDisjoint(with: ["exec", "socket", "file.replace"]))
        }
        XCTAssertEqual(full.reduced(to: .init(profile: .statistics)).profile, .statistics)
        XCTAssertFalse(full.reduced(to: .init(profile: .full)).hooks)
        XCTAssertTrue(full.capabilities.isSuperset(of: ["agent.inspect", "agent.pi", "agent.pi.configure"]))
        XCTAssertTrue(HostGrant(profile: .full).capabilities.isDisjoint(with: ["agent.pi", "agent.pi.configure"]))
        XCTAssertEqual(HostGrant(profile: .statistics).reduced(to: full).profile, .statistics)
        XCTAssertEqual(HostGrant(profile: .ordinary).reduced(to: full).profile, .ordinary)
    }

    func testRememberedStatisticsChoiceIncludesLatencyWithoutChangingItsProfile() throws {
        for profile in HostIntegrationProfile.allCases {
            let grant = HostGrant(profile: profile)
            var stored = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(grant)) as? [String: Any])
            stored["capabilities"] = grant.capabilities.subtracting(["stats.ping"]).sorted()
            let restored = try JSONDecoder().decode(HostGrant.self, from: JSONSerialization.data(withJSONObject: stored))
            XCTAssertEqual(restored, grant)
            XCTAssertTrue(restored.isCurrent)
            XCTAssertFalse(restored.reduced(to: .init(profile: .ordinary)).capabilities.contains("stats.ping"))
        }
    }

    func testRemoteSideCapabilityDoesNotSilentlyUpgradeSavedChatGrants() throws {
        for current in [HostGrant(profile: .full), .init(helperEnabled: true, features: [.chat])] {
            var stored = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(current)) as? [String: Any])
            stored["capabilities"] = current.capabilities.subtracting(["agent.side"]).sorted()
            let previous = try JSONDecoder().decode(HostGrant.self, from: JSONSerialization.data(withJSONObject: stored))
            XCTAssertFalse(previous.isCurrent)
            XCTAssertFalse(previous.capabilities.contains("agent.side"))
            XCTAssertFalse(previous.reduced(to: current).capabilities.contains("agent.side"))
        }
    }

    func testNewCapabilitiesRequireConsentAndNeverEnterLiveReductions() throws {
        let current = HostGrant(profile: .full)
        var stored = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(current)) as? [String: Any])
        stored["capabilities"] = current.capabilities.subtracting(["tmux.pane"]).sorted()
        let previous = try JSONDecoder().decode(HostGrant.self, from: JSONSerialization.data(withJSONObject: stored))
        XCTAssertFalse(previous.isCurrent)
        XCTAssertFalse(previous.reduced(to: current).capabilities.contains("tmux.pane"))
        XCTAssertFalse(current.reduced(to: previous).capabilities.contains("tmux.pane"))
        XCTAssertFalse(previous.reduced(to: current).isCurrent)
        XCTAssertTrue(previous.reduced(to: .init(profile: .statistics)).isCurrent)
        stored["revision"] = 0
        let oldRevision = try JSONDecoder().decode(HostGrant.self, from: JSONSerialization.data(withJSONObject: stored))
        XCTAssertFalse(oldRevision.reduced(to: current).isCurrent)
    }

    @MainActor
    func testRememberingCancellationAndConcurrentPromptDeduplication() async {
        let store = SSHIntegrationPermissions(defaults: nil), target = scope()
        var prompts = 0
        let present: @MainActor (HostIntegrationScope) async -> HostIntegrationSelection? = { _ in
            prompts += 1
            try? await Task.sleep(for: .milliseconds(20))
            return nil
        }
        async let first = store.choose(target, present: present)
        async let second = store.choose(target, present: present)
        let results = await [first, second]
        XCTAssertEqual(prompts, 1)
        XCTAssertTrue(results.allSatisfy { $0 == nil })
        XCTAssertNil(store.remembered(target))
        store.save(.init(profile: .statistics), for: target)
        let remembered = await store.choose(target, present: present)
        XCTAssertEqual(remembered?.profile, .statistics)
        XCTAssertEqual(prompts, 1)
        XCTAssertNil(store.remembered(scope(user: "bob")))
    }

    @MainActor
    func testSettingsChoiceSupersedesAnOpenConsentPromptForEveryWaiter() async {
        let store = SSHIntegrationPermissions(defaults: nil), target = scope()
        var finish: CheckedContinuation<HostIntegrationSelection?, Never>?
        var prompts = 0
        var changes: [HostIntegrationProfile] = []
        store.onChange = { _, grant in changes.append(grant.profile) }
        let present: @MainActor (HostIntegrationScope) async -> HostIntegrationSelection? = { _ in
            prompts += 1
            return await withCheckedContinuation { finish = $0 }
        }
        let first = Task { await store.choose(target, present: present) }
        while finish == nil { await Task.yield() }
        var secondStarted = false
        let second = Task {
            secondStarted = true
            return await store.choose(target, present: present)
        }
        while !secondStarted { await Task.yield() }
        store.save(.init(profile: .ordinary), for: target)
        // A presenter may complete despite cancellation (for example a native
        // sheet callback already queued). Its obsolete Full result must lose.
        finish?.resume(returning: .init(grant: .init(profile: .full, hooks: true)))
        let results = await [first.value, second.value]
        XCTAssertEqual(prompts, 1)
        XCTAssertTrue(results.allSatisfy { $0?.profile == .ordinary && $0?.hooks == false })
        XCTAssertEqual(store.remembered(target)?.profile, .ordinary)
        XCTAssertEqual(changes, [.ordinary])
        let next = await store.choose(target, present: present)
        XCTAssertEqual(next?.profile, .ordinary)
        XCTAssertEqual(prompts, 1)
    }

    @MainActor
    func testConcurrentConsentWaitersShareOnePersistedGrant() async {
        let store = SSHIntegrationPermissions(defaults: nil), target = scope()
        var finish: CheckedContinuation<HostIntegrationSelection?, Never>?
        var prompts = 0, changes = 0
        store.onChange = { _, _ in changes += 1 }
        let present: @MainActor (HostIntegrationScope) async -> HostIntegrationSelection? = { _ in
            prompts += 1
            return await withCheckedContinuation { finish = $0 }
        }
        let first = Task { await store.choose(target, present: present) }
        while finish == nil { await Task.yield() }
        var secondStarted = false
        let second = Task {
            secondStarted = true
            return await store.choose(target, present: present)
        }
        while !secondStarted { await Task.yield() }
        let grant = HostGrant(profile: .full, hooks: true)
        finish?.resume(returning: .init(grant: grant))
        let results = await [first.value, second.value]
        XCTAssertEqual(results, [grant, grant])
        XCTAssertEqual(prompts, 1)
        XCTAssertEqual(changes, 1)
        XCTAssertEqual(store.remembered(target), grant)
    }

    /// A host whose platform has no helper is remembered so its logins go plain without trying again; saving a choice
    /// for it (Settings › Hosts) tries again. Other logins and a login without a saved choice are never marked.
    @MainActor
    func testUnsupportedPlatformIsRememberedUntilAChoiceChanges() throws {
        let name = "SSHUnsupportedTests." + System.uuid().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        defer { defaults.removePersistentDomain(forName: name) }
        let store = SSHIntegrationPermissions(defaults: defaults), target = scope(), other = scope(user: "bob")
        store.markUnsupported(target)
        XCTAssertFalse(store.unsupported(target), "nothing saved, nothing marked")
        let grant = HostGrant(profile: .full, hooks: true)
        store.save(grant, for: target); store.save(grant, for: other)
        store.markUnsupported(target)
        XCTAssertTrue(store.unsupported(target))
        XCTAssertFalse(store.unsupported(other))
        XCTAssertTrue(SSHIntegrationPermissions(defaults: defaults).unsupported(target), "kept across launches")
        store.save(HostGrant(profile: .statistics), for: target)
        XCTAssertFalse(store.unsupported(target), "a changed choice tries the helper again")
    }

    /// A pane login whose host has no helper for its platform is remembered from its end (ssh.ended) even when the end
    /// comes before any tree shows the pane's ssh: its ssh.connecting named the login (a run
    /// ended at 504 ms, the pane's ssh first in a tree at 746 ms).
    @MainActor
    func testAPaneLoginEndedBeforeItsTreeIsRememberedAsUnsupported() throws {
        let ssh = TerminalRuntime.shared.ssh, id = System.uuid().uuidString
        let login = Api.SshDestination(executable: "/usr/bin/ssh", destination: "admin@unsupported-" + id, account: "admin",
                                       configurationFingerprint: id)
        let target = HostIntegrationScope(executable: login.executable, destination: login.destination, configurationFingerprint: id, account: "admin")
        ssh.permissions.save(HostGrant(profile: .full, hooks: true), for: target)
        defer { ssh.permissions.reset(target) }
        let route = UInt64.random(in: 1_000_000...2_000_000)
        ssh.connecting(route: route, scope: login)
        ssh.ended(route: route, why: SSHSetupFailure.unsupportedPlatform)
        XCTAssertTrue(ssh.permissions.unsupported(target), "its next login goes plain without asking")
    }

    /// A login that stops waiting (its consent timed out) leaves the shared prompt; the last one to leave closes it, and
    /// nothing is saved.
    @MainActor
    func testPromptClosesOnlyWhenEveryWaitingLoginGaveUp() async throws {
        let store = SSHIntegrationPermissions(defaults: nil), target = scope()
        var started = false, cancelled = false
        // Open until cancelled, as the sheet is.
        let present: @MainActor (HostIntegrationScope) async -> HostIntegrationSelection? = { _ in
            started = true
            do { try await Task.sleep(for: .seconds(3600)) } catch {}
            cancelled = true
            return nil
        }
        let first = Task { await store.choose(target, present: present) }
        try await TestSupport.eventually { started }
        var secondStarted = false
        let second = Task { secondStarted = true; return await store.choose(target, present: present) }
        try await TestSupport.eventually { secondStarted }
        for _ in 0..<20 { await Task.yield() }
        first.cancel()
        for _ in 0..<20 { await Task.yield() }
        XCTAssertFalse(cancelled, "another login still waits for the sheet")
        second.cancel()
        try await TestSupport.eventually { cancelled }
        let results = await [first.value, second.value]
        XCTAssertEqual(results, [nil, nil])
        XCTAssertNil(store.remembered(target), "a sheet nobody waits for saves nothing")
    }

    @MainActor
    func testPersistenceIsSeparateFromHostRegistry() {
        let name = "SSHIntegrationPolicyTests." + System.uuid().uuidString
        let defaults = UserDefaults(suiteName: name)!
        defer { AppReplay.retire { defaults.removePersistentDomain(forName: name) } }
        let store = SSHIntegrationPermissions(defaults: defaults)
        store.save(.init(profile: .full), for: scope())
        XCTAssertEqual(SSHIntegrationPermissions(defaults: defaults).remembered(scope())?.profile, .full)
        XCTAssertNil(defaults.data(forKey: "HostRegistry.v1"))
    }

    @MainActor
    func testResetForgetsOnlyTheSelectedScopeAndPublishesRevocation() throws {
        let name = "SSHResetTests." + System.uuid().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        defer { AppReplay.retire { defaults.removePersistentDomain(forName: name) } }
        let store = SSHIntegrationPermissions(defaults: defaults), target = scope(), other = scope(user: "bob")
        store.save(.init(profile: .full, hooks: true), for: target)
        store.save(.init(profile: .statistics), for: other)
        var revoked: HostGrant?
        store.onChange = { changed, grant in XCTAssertEqual(changed, target); revoked = grant }
        store.reset(target)
        XCTAssertNil(store.remembered(target))
        XCTAssertNil(SSHIntegrationPermissions(defaults: defaults).remembered(target))
        XCTAssertEqual(store.remembered(other)?.profile, .statistics)
        XCTAssertEqual(revoked?.profile, .ordinary)
        XCTAssertEqual(revoked?.hooks, false)
    }

    @MainActor
    func testResetInvalidatesAnOpenPromptAndNextLoginPromptsAgain() async {
        let store = SSHIntegrationPermissions(defaults: nil), target = scope()
        var finish: CheckedContinuation<HostIntegrationSelection?, Never>?
        let choice = Task { await store.choose(target, present: { _ in
            await withCheckedContinuation { finish = $0 }
        }) }
        while finish == nil { await Task.yield() }
        store.reset(target)
        finish?.resume(returning: .init(grant: .init(profile: .full, hooks: true)))
        let obsolete = await choice.value
        XCTAssertNil(obsolete)
        XCTAssertNil(store.remembered(target))
        var presented = false
        let next = await store.choose(target, present: { _ in presented = true; return .init(grant: .init(profile: .ordinary)) })
        XCTAssertTrue(presented)
        XCTAssertEqual(next?.profile, .ordinary)
    }

    @MainActor
    func testResetAllClearsEveryHostAndAccountPersistsAndRevokesLiveGrants() throws {
        let name = "SSHResetAllTests." + System.uuid().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        defer { AppReplay.retire { defaults.removePersistentDomain(forName: name) } }
        let store = SSHIntegrationPermissions(defaults: defaults)
        let scopes = [scope(), scope(user: "bob"), scope(destination: "archive"), scope(suffix: "identityfile /other/key\n")]
        for (index, target) in scopes.enumerated() {
            store.save(.init(profile: index == 2 ? .ordinary : (index == 1 ? .statistics : .full), hooks: index == 0), for: target)
        }
        var revoked: Set<String> = []
        store.onChange = { target, grant in
            XCTAssertTrue(store.entries.isEmpty, "Clear the list before publishing revocations")
            XCTAssertTrue(SSHIntegrationPermissions(defaults: defaults).entries.isEmpty)
            XCTAssertEqual(grant.profile, .ordinary)
            XCTAssertTrue(grant.capabilities.isEmpty)
            revoked.insert(target.key)
        }
        store.resetAll()
        XCTAssertEqual(revoked, Set(scopes.map(\.key)))
        XCTAssertTrue(store.entries.isEmpty)
        XCTAssertTrue(SSHIntegrationPermissions(defaults: defaults).entries.isEmpty)
        store.resetAll()
        XCTAssertEqual(revoked.count, scopes.count)
    }

    @MainActor
    func testResetAllCancelsPendingChoicesWithoutRestoringOldPermissions() async {
        let store = SSHIntegrationPermissions(defaults: nil)
        var finishes: [CheckedContinuation<HostIntegrationSelection?, Never>] = []
        let scopes = [scope(), scope(destination: "archive")]
        let choices = scopes.map { target in Task { await store.choose(target, present: { _ in
            await withCheckedContinuation { finishes.append($0) }
        }) } }
        while finishes.count < 2 { await Task.yield() }
        store.resetAll()
        for finish in finishes { finish.resume(returning: .init(grant: .init(profile: .full, hooks: true))) }
        for choice in choices { let result = await choice.value; XCTAssertNil(result) }
        XCTAssertTrue(store.entries.isEmpty)
        var prompts = 0
        _ = await store.choose(scopes[0], present: { _ in prompts += 1; return .init(grant: .init(profile: .statistics)) })
        XCTAssertEqual(prompts, 1)
    }

}

extension SSHIntegrationPolicyTests {
    func testProcessCapabilityRenewsBothEnhancedGrantsWithoutUpgradingLiveConnections() throws {
        for profile in [HostIntegrationProfile.statistics, .full] {
            let current = HostGrant(profile: profile)
            var json = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(current)) as? [String: Any])
            json["capabilities"] = current.capabilities.subtracting(["stats.processes"]).sorted()
            let previous = try JSONDecoder().decode(HostGrant.self, from: JSONSerialization.data(withJSONObject: json))
            XCTAssertFalse(previous.isCurrent)
            XCTAssertFalse(previous.reduced(to: current).capabilities.contains("stats.processes"))
            XCTAssertTrue(current.capabilities.contains("stats.processes"))
        }
        XCTAssertTrue(HostGrant(profile: .ordinary).isCurrent)
        XCTAssertTrue(HostGrant(profile: .ordinary).capabilities.isEmpty)
    }
}
