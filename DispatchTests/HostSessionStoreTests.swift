import DispatchCore
import AppKit
import XCTest
@testable import DispatchApp

@MainActor
final class HostSessionStoreTests: RecordedCase {
    func testResetOneHostClearsSavedTabsAndRecipesAndKeepsOtherHosts() throws {
        let runtime = TerminalRuntime.shared, previous = runtime.workspace
        let root = System.temporary.appendingPathComponent(System.uuid().uuidString)
        let store = HostSessionStore(url: root.appendingPathComponent("host-session.json"))
        let controller = AppDelegate(settings: SettingsStore(file: root.appendingPathComponent("settings.json")), hostSessionStore: store)
        let workspace = controller.workspace; runtime.workspace = workspace
        workspace.onCloseTabs = { runtime.close($0) }
        defer { AppReplay.retire { runtime.hosts.stop(); runtime.workspace = previous; try? FileManager.default.removeItem(at: root) } }
        workspace.newLocalSpace()
        let local = try XCTUnwrap(workspace.current)
        let host = HostID.authenticated("reset-one"), other = HostID.authenticated("keep-other")
        for id in [host, host, other] {
            let tab = TerminalTab(directory: "/tmp")
            var space = Space(name: id.rawValue, tab: tab); space.hostID = id
            workspace.spaces.append(space)
            runtime.hosts.restore(.init(connection: SSHConnectionID(), host: id, shell: .init(destination: id.rawValue),
                scope: nil, origin: tab.id, surfaces: [tab.id], restored: true))
        }
        workspace.selectedSpace = local.id
        controller.persistHostSession()
        XCTAssertFalse(runtime.hosts.canReset(.local))
        runtime.hosts.reset(.local)
        XCTAssertEqual(workspace.spaces.count, 4)
        runtime.hosts.reset(host)
        XCTAssertEqual(workspace.spaces.map(\.hostID), [.local, other])
        XCTAssertEqual(workspace.selectedSpace, local.id)
        XCTAssertEqual(workspace.spaces.first, local)
        XCTAssertNil(workspace.hosts.records[host])
        XCTAssertTrue(runtime.hosts.reconnect.recipes.values.allSatisfy { $0.host == other })
        let snapshot = try JSONDecoder().decode(HostSessionStore.Snapshot.self, from: Data(contentsOf: store.url))
        XCTAssertEqual(snapshot.connections.map(\.host), [other])
        XCTAssertEqual(snapshot.spaces.map(\.hostID), [.local, other], "Resetting a host keeps the local space")
        runtime.hosts.reset(host)
        XCTAssertEqual(workspace.spaces.map(\.hostID), [.local, other])
    }

    func testResetClearsOfflineHostsAndSavedSessionWhileKeepingLocalStateAndPreferences() async throws {
        let runtime = TerminalRuntime.shared, previous = runtime.workspace
        let root = System.temporary.appendingPathComponent(System.uuid().uuidString)
        let store = HostSessionStore(url: root.appendingPathComponent("host-session.json"))
        let settings = SettingsStore(file: root.appendingPathComponent("settings.json"))
        let controller = AppDelegate(settings: settings, hostSessionStore: store)
        let workspace = controller.workspace
        runtime.workspace = workspace
        defer { AppReplay.retire { runtime.hosts.stop(); runtime.workspace = previous; try? FileManager.default.removeItem(at: root) } }
        workspace.newLocalSpace()
        let local = try XCTUnwrap(workspace.current)
        settings.values.fontSize = 19
        let preferences = settings.values, runtimePreferences = runtime.preferences
        let connection = SSHConnectionID(), host = HostID.authenticated("reset-fixture")
        let tab = TerminalTab(directory: "/remote/project")
        var space = Space(name: "Offline", tab: tab); space.hostID = host
        workspace.spaces.append(space)
        runtime.hosts.restore(.init(connection: connection, host: host, shell: .init(destination: "fixture"),
            scope: nil, origin: tab.id, surfaces: [tab.id]))
        try store.save(runtime: runtime)
        XCTAssertFalse(runtime.hasActiveSSHConnections)
        try await controller.resetSSHState()
        XCTAssertEqual(workspace.spaces, [local])
        XCTAssertEqual(Set(workspace.hosts.records.keys), [.local])
        XCTAssertTrue(workspace.hosts.terminals.isEmpty)
        XCTAssertTrue(runtime.hosts.reconnect.recipes.isEmpty)
        XCTAssertTrue(runtime.hosts.reconnect.states.isEmpty)
        XCTAssertEqual(settings.values, preferences)
        XCTAssertEqual(runtime.preferences, runtimePreferences)
        XCTAssertFalse(FileManager.default.fileExists(atPath: store.url.path))
        // No visible hosts is still a valid reset, including a stale disk snapshot.
        try store.save(runtime: runtime)
        try await controller.resetSSHState()
        XCTAssertFalse(FileManager.default.fileExists(atPath: store.url.path))
        XCTAssertEqual(workspace.spaces, [local])
    }

    func testRoundTripRestoresOfflineTabsWithoutStartingConnectionsAndOverwritesOneFile() async throws {
        let runtime = TerminalRuntime.shared, previous = runtime.workspace
        let root = System.temporary.appendingPathComponent(System.uuid().uuidString)
        let store = HostSessionStore(url: root.appendingPathComponent("host-session.json"))
        defer { AppReplay.retire {
            runtime.hosts.stop(); runtime.workspace = previous
            try? FileManager.default.removeItem(at: root)
        } }
        let workspace = Workspace(); runtime.workspace = workspace
        workspace.newLocalSpace()
        let local = try XCTUnwrap(workspace.current)
        let localTab = try XCTUnwrap(local.activeTab)
        workspace.updateTab(localTab.id, title: "zsh", directory: "/tmp/local-project", customTitle: "Local work")
        let localSpaceIndex = try XCTUnwrap(workspace.spaces.firstIndex { $0.id == local.id })
        workspace.spaces[localSpaceIndex].panes[0].tabs[0].launchCommand = "LOCAL_MUST_NOT_REPLAY"
        // A local multiplexer's pane: a helper terminal of a structured space.
        let localSplit = TerminalTab(directory: "/tmp/local-other")
        var multiplexed = Space(name: "tmux", directory: "/tmp")
        await multiplexed.structure([localSplit], selected: 0)
        workspace.spaces.append(multiplexed)
        var expected: [Space] = []
        for number in 1...2 {
            let connection = SSHConnectionID(), host = HostID.authenticated("host-\(number)")
            let shell = SSHShell(destination: "user@host-\(number)", options: ["-p", "2222"])
            var first = TerminalTab(directory: "/remote/project")
            first.title = "editor"; first.customTitle = "Work \(number)"; first.launchCommand = "MUST_NOT_REPLAY"
            var space = Space(name: "Project \(number)", tab: first); space.hostID = host
            let second = TerminalTab(directory: "/remote/other")
            space.panes[0].tabs.append(second); space.panes[0].selected = second.id
            workspace.spaces.append(space); expected.append(space)
            for tab in space.tabs {
                workspace.hosts.associate(tab.id, context: .init(host: host, generation: connection.rawValue, state: .connected, authenticated: true))
            }
            runtime.hosts.reconnect.retain(.init(connection: connection, host: host, shell: shell, scope: nil,
                origin: first.id, surfaces: Set(space.tabs.map(\.id))))
        }
        workspace.selectedSpace = expected[1].id
        // A tab not shown since its own restore carries its text into the next snapshot.
        runtime.restoredHistory = [localTab.id: "$ make\nok \u{1B}]52;c;x\u{7}\u{9B}2Jdone é\u{A0}\n$ ", expected[0].tabs[0].id: "remote"]
        defer { AppReplay.retire { runtime.restoredHistory = [:] } }
        try store.save(runtime: runtime, history: true)
        runtime.restoredHistory = [:]
        let contents = try String(contentsOf: store.url, encoding: .utf8)
        XCTAssertFalse(contents.contains("make"), "Output is kept apart from the session")
        for url in [store.url, store.terminalHistory.url] {
            XCTAssertEqual(try FileManager.default.attributesOfItem(atPath: url.path)[.posixPermissions] as? Int, 0o600)
        }
        XCTAssertEqual(try store.terminalHistory.url.resourceValues(forKeys: [.isExcludedFromBackupKey]).isExcludedFromBackup, true)
        XCTAssertFalse(contents.contains("MUST_NOT_REPLAY"))
        XCTAssertTrue(contents.contains(local.id.uuidString), "Plain local spaces are remembered too")
        XCTAssertFalse(contents.contains(localSplit.id.uuidString), "Local tmux panes are not restored as shells")
        runtime.hosts.stop()
        let restored = Workspace(); runtime.workspace = restored
        var attempts = 0
        runtime.hosts.reconnect.attempt = { _ in attempts += 1 }
        defer { AppReplay.retire { runtime.hosts.reconnect.attempt = nil } }
        XCTAssertTrue(store.restore(runtime: runtime))
        try await Task.sleep(for: .milliseconds(30))
        XCTAssertEqual(attempts, 0)
        XCTAssertEqual(restored.spaces.map(\.id), [local.id] + expected.map(\.id))
        XCTAssertEqual(restored.spaces.dropFirst().map(\.name), expected.map(\.name))
        XCTAssertEqual(restored.spaces.dropFirst().flatMap(\.tabs).map(\.label), expected.flatMap(\.tabs).map(\.label))
        let restoredLocal = try XCTUnwrap(restored.spaces.first?.tabs)
        XCTAssertEqual(restoredLocal.map(\.id), [localTab.id])
        XCTAssertEqual(restoredLocal.first?.label, "Local work")
        XCTAssertEqual(restoredLocal.first?.directory, "/tmp/local-project")
        XCTAssertEqual(restoredLocal.first?.machine, .local)
        XCTAssertNil(restoredLocal.first?.launchCommand)
        XCTAssertNil(restored.hosts.terminals[localTab.id], "Local shells carry no host context")
        let history = store.terminalHistory.take()
        XCTAssertEqual(Set(history.keys), [localTab.id, expected[0].tabs[0].id], "Plain local and SSH tabs keep their output")
        XCTAssertEqual(history[expected[0].tabs[0].id], "remote")
        XCTAssertTrue(store.terminalHistory.take().isEmpty, "Saved output is read once")
        let replay = String(decoding: TerminalHistoryStore.replay(try XCTUnwrap(history[localTab.id])), as: UTF8.self)
        XCTAssertEqual(replay, "\u{1B}[0;2m$ make\r\nok ]52;c;x2Jdone é\u{A0}\r\n$ \r\n\u{1B}[0m", "Faint text only; saved control characters never reach the terminal")
        XCTAssertEqual(restored.selectedSpace, expected[1].id)
        XCTAssertEqual(restored.activeTab?.id, expected[1].activeTab?.id)
        for surface in restored.allSurfaceIDs where surface != localTab.id {
            XCTAssertEqual(restored.hosts.terminals[surface]?.state, .disconnected)
            XCTAssertNotNil(runtime.hosts.reconnect.state(for: surface))
            XCTAssertTrue(runtime.hosts.reconnect.awaitingRestore(surface))
        }
        // A second quit while still offline must keep the same tabs/recipes.
        try store.save(runtime: runtime)
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: root.path), ["host-session.json"])
        runtime.hosts.stop()
        let secondRestore = Workspace(); runtime.workspace = secondRestore
        defer { AppReplay.retire { _ = secondRestore.spaces } }
        XCTAssertTrue(store.restore(runtime: runtime))
        XCTAssertEqual(secondRestore.allSurfaceIDs, restored.allSurfaceIDs)
        // Closing all remembered tabs replaces the snapshot, preventing resurrection.
        runtime.workspace?.spaces = []
        try store.save(runtime: runtime)
        runtime.hosts.stop()
        let emptyRestore = Workspace(); runtime.workspace = emptyRestore
        defer { AppReplay.retire { _ = emptyRestore.spaces } }
        XCTAssertFalse(store.restore(runtime: runtime))
        XCTAssertTrue(emptyRestore.spaces.isEmpty)
        try FileManager.default.removeItem(at: store.url)
        XCTAssertFalse(store.restore(runtime: runtime))
    }

    func testRemoteBackendPresentationSurvivesSessionSaveAndRestore() async throws {
        let runtime = TerminalRuntime.shared, previous = runtime.workspace
        let root = System.temporary.appendingPathComponent(System.uuid().uuidString)
        let store = HostSessionStore(url: root.appendingPathComponent("host-session.json"))
        let workspace = Workspace(); runtime.workspace = workspace
        defer { AppReplay.retire { runtime.hosts.stop(); runtime.workspace = previous; try? FileManager.default.removeItem(at: root) } }
        let host = HostID.authenticated("retained-server"), connection = SSHConnectionID()
        let origin = TerminalTab(directory: "/remote")
        var login = Space(name: "Login", tab: origin); login.hostID = host
        var backend = Space(name: "Server", directory: "/remote/project")
        await backend.structure([TerminalTab(directory: "/remote/project")], selected: 0, backend: 1)
        backend.remote = connection; backend.hostID = host
        workspace.spaces = [login, backend]; workspace.selectedSpace = backend.id
        let surfaces = Set(workspace.allSurfaceIDs)
        for surface in surfaces {
            workspace.hosts.associate(surface, context: .init(host: host, generation: connection.rawValue, state: .connected, authenticated: true))
        }
        let retained = HelperWorkspace.Detached(route: .init(mux: 1, key: "tmux/0a0b"), presentation: [backend],
                                               nodes: ["server/terminal": backend.tabs[0].id])
        runtime.hosts.reconnect.retain(.init(connection: connection, host: host, shell: .init(destination: "fixture"),
            scope: nil, origin: origin.id, surfaces: surfaces, backends: [retained]))
        try store.save(runtime: runtime)
        runtime.hosts.stop(); workspace.spaces = []
        XCTAssertTrue(store.restore(runtime: runtime))
        XCTAssertEqual(workspace.spaces.last, backend)
        XCTAssertEqual(runtime.hosts.reconnect.recipes[connection]?.backends, [retained])
        XCTAssertEqual(workspace.selectedSpace, backend.id)
        XCTAssertTrue(backend.tabs.allSatisfy { runtime.hosts.reconnect.awaitingRestore($0.id) })
        try store.save(runtime: runtime)
        let snapshot = try JSONDecoder().decode(HostSessionStore.Snapshot.self, from: Data(contentsOf: store.url))
        XCTAssertEqual(snapshot.spaces.last, backend)
        XCTAssertEqual(snapshot.connections.first?.backends, [retained])
    }

    /// A session saved while Dispatch supported herdr (multiplexer 2) loads without its herdr spaces: the host, its
    /// shell tab and its tmux space stay.
    func testASavedSessionLoadsWithoutItsHerdrSpaces() async throws {
        let runtime = TerminalRuntime.shared, previous = runtime.workspace
        let root = System.temporary.appendingPathComponent(System.uuid().uuidString)
        let store = HostSessionStore(url: root.appendingPathComponent("host-session.json"))
        let workspace = Workspace(); runtime.workspace = workspace
        defer { AppReplay.retire { runtime.hosts.stop(); runtime.workspace = previous; try? FileManager.default.removeItem(at: root) } }
        let host = HostID.authenticated("example-server"), connection = SSHConnectionID()
        let origin = TerminalTab(directory: "/home/alex")
        var login = Space(name: "Login", tab: origin); login.hostID = host
        func served(_ name: String, backend: UInt64) async -> Space {
            var space = Space(name: name, directory: "/srv/app")
            await space.structure([TerminalTab(directory: "/srv/app")], selected: 0, backend: backend)
            space.remote = connection; space.hostID = host
            return space
        }
        let herdr = await served("herdr", backend: 2), tmux = await served("tmux", backend: 1)
        let surfaces = Set((login.tabs + herdr.tabs + tmux.tabs).flatMap(\.surfaceIDs))
        let kept = HelperWorkspace.Detached(route: .init(mux: 1, key: "tmux/0a0b"), presentation: [tmux], nodes: ["%1": tmux.tabs[0].id])
        let retired = HelperWorkspace.Detached(route: .init(mux: 2, key: "herdr.sock"), presentation: [herdr], nodes: ["term_1": herdr.tabs[0].id])
        let context = TerminalHostContext(host: host, generation: connection.rawValue, state: .connected, authenticated: true)
        let snapshot = HostSessionStore.Snapshot(
            hosts: [HostRecord(id: host, name: "example", destinations: ["alex@example.test"], order: 1)],
            spaces: [login, herdr, tmux], selectedSpace: herdr.id,
            contexts: Dictionary(surfaces.map { ($0, context) }, uniquingKeysWith: { first, _ in first }),
            connections: [.init(.init(connection: connection, host: host, shell: .init(destination: "alex@example.test"), scope: nil,
                                      origin: origin.id, surfaces: surfaces, backends: [retired, kept]))])
        try PrivateFile.write(JSONEncoder().encode(snapshot), to: store.url)
        workspace.spaces = []

        XCTAssertTrue(store.restore(runtime: runtime))
        XCTAssertEqual(workspace.spaces.map(\.id), [login.id, tmux.id])
        XCTAssertEqual(workspace.selectedSpace, login.id, "The dropped space was the selected one")
        XCTAssertEqual(workspace.hosts.record(host).name, "example")
        let recipe = try XCTUnwrap(runtime.hosts.reconnect.recipes[connection])
        XCTAssertEqual(recipe.backends, [kept])
        XCTAssertEqual(recipe.surfaces, Set((login.tabs + tmux.tabs).flatMap(\.surfaceIDs)))
        XCTAssertNil(workspace.hosts.terminals[herdr.tabs[0].id])

        // Only herdr spaces saved: nothing to reopen, as for an empty session.
        var alone = snapshot
        alone.spaces = [herdr]; alone.connections[0].backends = [retired]
        alone.dropUnsupported()
        XCTAssertTrue(alone.spaces.isEmpty)
        XCTAssertEqual(alone.hosts.map(\.id), [host])
    }

    func testAVersionOneSnapshotSplitsAMachineIntoItsLogins() throws {
        let machine = HostID.authenticated("machine"), color = try XCTUnwrap(HostColor.allCases.first)
        var alice = Space(name: "alice", directory: "/home/alice"), root = Space(name: "root", directory: "/root")
        alice.hostID = machine; root.hostID = machine
        let aliceTab = try XCTUnwrap(alice.tabs.first).id, rootTab = try XCTUnwrap(root.tabs.first).id
        func connection(_ destination: String, uid: UInt32, surface: UUID) -> HostSessionStore.Connection {
            .init(.init(connection: SSHConnectionID(), host: machine, shell: SSHShell(destination: destination), scope: nil,
                        accountUID: uid, origin: surface, surfaces: [surface]))
        }
        let connections = [connection("alice@build", uid: 501, surface: aliceTab), connection("root@build", uid: 0, surface: rootTab)]
        func context(_ connection: HostSessionStore.Connection) -> TerminalHostContext {
            .init(host: machine, generation: connection.id.rawValue, state: .connected, authenticated: true)
        }
        var snapshot = HostSessionStore.Snapshot(
            version: 1, hosts: [HostRecord(id: machine, name: "build", destinations: ["alice@build", "root@build"], order: 2, colorName: color.rawValue)],
            spaces: [alice, root], selectedSpace: nil,
            contexts: [aliceTab: context(connections[0]), rootTab: context(connections[1])], connections: connections)

        XCTAssertEqual(snapshot.splitLogins(), [machine])

        let aliceLogin = HostID.authenticated("machine", uid: 501), rootLogin = HostID.authenticated("machine", uid: 0)
        XCTAssertEqual(snapshot.connections.map(\.host), [aliceLogin, rootLogin])
        XCTAssertEqual(snapshot.spaces.map(\.hostID), [aliceLogin, rootLogin])
        XCTAssertEqual(snapshot.contexts[aliceTab]?.host, aliceLogin)
        XCTAssertEqual(snapshot.contexts[rootTab]?.host, rootLogin)
        XCTAssertEqual(Set(snapshot.hosts.map(\.id)), [aliceLogin, rootLogin], "The machine's record is gone")
        let record = try XCTUnwrap(snapshot.hosts.first { $0.id == rootLogin })
        XCTAssertEqual(record.destinations, ["root@build"])
        XCTAssertEqual(record.account, "root")
        XCTAssertEqual(record.order, 2)
        XCTAssertEqual(record.color, color)
    }

    func testASnapshotConnectionWithoutAnAccountStaysOnItsMachine() throws {
        let machine = HostID.authenticated("machine")
        var space = Space(name: "plain", directory: "/tmp")
        space.hostID = machine
        let tab = try XCTUnwrap(space.tabs.first).id
        let connection = HostSessionStore.Connection(.init(connection: SSHConnectionID(), host: machine, shell: SSHShell(destination: "build"),
                                                           scope: nil, origin: tab, surfaces: [tab]))
        var snapshot = HostSessionStore.Snapshot(version: 1, hosts: [HostRecord(id: machine, name: "build", destinations: ["build"], order: 0)],
                                                 spaces: [space], selectedSpace: nil,
                                                 contexts: [tab: .init(host: machine, generation: connection.id.rawValue, state: .connected, authenticated: true)],
                                                 connections: [connection])
        XCTAssertEqual(snapshot.splitLogins(), [])
        XCTAssertEqual(snapshot.connections.map(\.host), [machine])
        XCTAssertEqual(snapshot.spaces.map(\.hostID), [machine])
        XCTAssertEqual(snapshot.hosts.map(\.id), [machine])
    }

    /// `mini` whose ssh_config gives the account (`User alice`), saved without it; then `ssh bob@mini` logs in: bob's
    /// card says the account, and the one `ssh mini` reaches stays `mini`.
    func testASavedLoginLearnsItsAccountFromItsConnection() throws {
        let alice = HostID.authenticated("machine", uid: 501), legacy = HostID.authenticated("legacy")
        let scope = try XCTUnwrap(HostIntegrationScope(executable: "/usr/bin/ssh", destination: "mini", configuration: "hostname mini\nuser alice\nport 22\n"))
        func connection(_ host: HostID, _ destination: String, scope: HostIntegrationScope?) -> HostSessionStore.Connection {
            let tab = System.uuid()
            return .init(.init(connection: SSHConnectionID(), host: host, shell: SSHShell(destination: destination), scope: scope,
                               accountUID: nil, origin: tab, surfaces: [tab]))
        }
        let snapshot = HostSessionStore.Snapshot(
            hosts: [HostRecord(id: alice, name: "mini", destinations: ["mini"], order: 0),
                    HostRecord(id: legacy, name: "box", destinations: ["box"], order: 1)],
            spaces: [], selectedSpace: nil, contexts: [:],
            connections: [connection(alice, "mini", scope: scope), connection(legacy, "carol@box", scope: nil),
                          connection(legacy, "dave@box", scope: nil)])
        XCTAssertEqual(snapshot.accounts(), [alice: "alice"], "Connections that disagree name no account")

        let hosts = HostRegistry(defaults: nil)
        hosts.restore(snapshot.hosts)
        hosts.learn(accounts: snapshot.accounts())
        XCTAssertEqual(hosts.record(alice).name, "mini", "A login alone on its machine needs no account")
        let terminal = System.uuid(), generation = System.uuid()
        hosts.begin(terminal, generation: generation, destination: "bob@mini")
        hosts.update(terminal, generation: generation, destination: "bob@mini",
                     greeting: SSHGreeting(version: 1, host: "machine", boot: "boot", uid: 502, home: "/Users/bob", capabilities: []),
                     state: .connected)
        XCTAssertEqual(hosts.record(.authenticated("machine", uid: 502)).name, "bob@mini")
        XCTAssertEqual(hosts.record(alice).name, "mini")
        XCTAssertEqual(hosts.record(alice).account, "alice")
    }

    func testRestoredBackendInheritsAuthenticatedEndpointWithoutAFrontend() async {
        let workspace = Workspace(), host = HostID.authenticated("restored")
        let connections = [SSHConnectionID(), SSHConnectionID()]
        var expected: [UUID: TerminalHostContext] = [:]
        var helpers: [HelperWorkspace] = []
        defer { AppReplay.retire { helpers.forEach { $0.stop() } } }
        for connection in connections {
            var space = Space(name: "Restored", directory: "/remote")
            await space.structure([TerminalTab(directory: "/remote"), TerminalTab(directory: "/inner")], selected: 0, backend: 2)
            space.remote = connection; space.hostID = host
            workspace.spaces.append(space)
            let nested = TerminalHostContext(host: .authenticated("inner"), generation: System.uuid(), state: .connected, authenticated: true)
            workspace.hosts.associate(space.tabs[1].id, context: nested)
            expected[space.tabs[1].id] = nested
            expected[space.tabs[0].id] = .init(host: host, generation: connection.rawValue, state: .connected, authenticated: true)
            helpers.append(HelperWorkspace(workspace: workspace, endpoint: .remote(connection), host: host))
        }
        var local = Space(name: "Local", directory: "/local")
        await local.structure([TerminalTab(directory: "/local")], selected: 0, backend: 2)
        workspace.spaces.append(local)
        helpers.append(HelperWorkspace(workspace: workspace))
        for _ in 0..<2 { helpers.forEach { $0.inherit(2) } }
        XCTAssertEqual(workspace.hosts.terminals, expected)
    }

    func testNativeReferencesAndLayoutsSurviveDiskRoundTrip() async throws {
        // Multiplexer sessions as the helper presents them: backends, nodes, containers, presentation.
        var remote = Space(name: "remote", directory: "/remote/project")
        await remote.structure([TerminalTab(directory: "/remote/project")], selected: 0, backend: 2)
        remote.remote = SSHConnectionID()
        var tmux = Space(name: "tmux", directory: "/remote/tmux")
        await tmux.structure([TerminalTab(directory: "/remote/tmux"), TerminalTab(directory: "/remote/other")], selected: 1, name: "Window")
        tmux.presentation = TabPresentation(windows: tmux.containers.map(\.id), selected: tmux.containers[1].id, preset: .columns)
        let spaces = [remote, tmux]
        let restored = try JSONDecoder().decode([Space].self, from: JSONEncoder().encode(spaces))
        XCTAssertEqual(restored, spaces)
        XCTAssertEqual(restored[0].tabs[0].terminal, 1)
        XCTAssertEqual(restored[1].containers.map(\.node), [1, 2])
        XCTAssertEqual(restored[1].activeWindow?.name, "Window")
    }

    func testAMutedPlainSpaceComesBackMuted() throws {
        let runtime = TerminalRuntime.shared, previous = runtime.workspace
        let root = System.temporary.appendingPathComponent(System.uuid().uuidString)
        let store = HostSessionStore(url: root.appendingPathComponent("host-session.json"))
        let first = Workspace(), second = Workspace()
        defer { AppReplay.retire { runtime.workspace = previous; try? FileManager.default.removeItem(at: root) } }
        runtime.workspace = first
        first.newLocalSpace(); first.newLocalSpace()
        let muted = try XCTUnwrap(first.spaces.first?.id)
        first.setMuted(true, space: muted)
        try store.save(runtime: runtime)
        runtime.workspace = second
        XCTAssertTrue(store.restore(runtime: runtime))
        XCTAssertEqual(second.spaces.map(\.muted), [true, false])
        XCTAssertEqual(second.spaces.first?.id, muted)
    }

    func testQuitSavesBeforeRuntimeCleanupAndDoesNotOverwriteOnTerminationNotification() async throws {
        let runtime = TerminalRuntime.shared, previous = runtime.workspace
        let root = System.temporary.appendingPathComponent(System.uuid().uuidString)
        let store = HostSessionStore(url: root.appendingPathComponent("host-session.json"))
        let settings = SettingsStore(file: root.appendingPathComponent("settings.json"))
        settings.values.restoreTerminalOutput = true
        let controller = AppDelegate(settings: settings, hostSessionStore: store)
        runtime.workspace = controller.workspace
        defer { AppReplay.retire { runtime.workspace = previous; runtime.restoredHistory = [:]; try? FileManager.default.removeItem(at: root) } }
        controller.workspace.newLocalSpace()
        let local = try XCTUnwrap(controller.workspace.activeSurfaceID)
        runtime.restoredHistory = [local: "$ make"]
        controller.workspace.newLocalSpace()
        let surface = try XCTUnwrap(controller.workspace.activeSurfaceID)
        let connection = SSHConnectionID(), host = HostID.authenticated("quit-fixture")
        controller.workspace.hosts.associate(surface, context: .init(host: host, generation: connection.rawValue, state: .connected, authenticated: true))
        runtime.hosts.reconnect.retain(.init(connection: connection, host: host, shell: .init(destination: "fixture"),
                                           scope: nil, origin: surface, surfaces: [surface]))
        controller.persistHostSession()
        XCTAssertFalse(FileManager.default.fileExists(atPath: store.terminalHistory.url.path), "Output is never saved mid-session")
        let finished = await withCheckedContinuation { continuation in
            let response = controller.requestTermination { continuation.resume(returning: $0) }
            XCTAssertEqual(response, .terminateLater)
            if response != .terminateLater { continuation.resume(returning: response == .terminateNow) }
        }
        XCTAssertTrue(finished)
        XCTAssertEqual(store.terminalHistory.take(), [local: "$ make"])
        let saved = try Data(contentsOf: store.url)
        let snapshot = try JSONDecoder().decode(HostSessionStore.Snapshot.self, from: saved)
        XCTAssertEqual(snapshot.connections.count, 1)
        XCTAssertEqual(snapshot.spaces.flatMap(\.tabs).map(\.id), [local, surface])
        XCTAssertTrue(controller.workspace.hosts.terminals.isEmpty)
        controller.applicationWillTerminate(Notification(name: NSApplication.willTerminateNotification))
        XCTAssertEqual(try Data(contentsOf: store.url), saved)
    }

    func testReconnectRestoredUnshownTabDoesNotRemainConnectingWithoutSSH() async throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        let runtime = TerminalRuntime.shared
        let root = System.temporary.appendingPathComponent(System.uuid().uuidString)
        let store = HostSessionStore(url: root.appendingPathComponent("host-session.json"))
        let original = Workspace(); runtime.workspace = original
        original.newLocalSpace()
        let tab = try XCTUnwrap(original.activeTab)
        let recipe = SSHReconnectController.Recipe(connection: SSHConnectionID(), host: .authenticated("unshown-fixture"),
            shell: .init(destination: "unavailable", options: ["-o", "BatchMode=yes", "-o", "ProxyCommand=/usr/bin/false"]),
            scope: nil, origin: tab.id, surfaces: [tab.id], restored: true)
        runtime.hosts.restore(recipe)
        try store.save(runtime: runtime)
        runtime.hosts.stop()
        let workspace = Workspace(); runtime.workspace = workspace
        workspace.onCloseTabs = { runtime.close($0) }
        defer { AppReplay.retire {
            runtime.stop(); runtime.close([tab.id]); runtime.hosts.stop()
            try? FileManager.default.removeItem(at: root)
        } }
        XCTAssertTrue(store.restore(runtime: runtime))
        XCTAssertNil(runtime.views[tab.id], "A restored background tab has never mounted a view")
        runtime.start(preferences: Preferences())
        try await TestSupport.eventually { runtime.helpers[.local] != nil }
        runtime.hosts.reconnect.reconnect(hostID: recipe.host, sourceSurfaceID: tab.id)
        try await TestSupport.eventually(diagnostic: "The saved recipe did not enter its actual restored reconnect path") {
            workspace.hosts.terminals[tab.id]?.generation != recipe.connection.rawValue
        }
        try await TestSupport.eventually(diagnostic: "The unshown restored shell neither launched nor left Connecting") {
            workspace.spaces.flatMap(\.tabs).first(where: { $0.id == tab.id })?.terminal != nil
                || workspace.hosts.state(recipe.host) != .connecting
        }
        XCTAssertNil(runtime.views[tab.id], "Reconnecting a background tab must not require mounting its UI")
        print("Unshown reconnect launched: terminal=\(String(describing: workspace.liveTab(tab.id)?.terminal)), machine=\(String(describing: workspace.liveTab(tab.id)?.machine)), host=\(workspace.hosts.state(recipe.host)), helperFailure=\(String(describing: runtime.helpers[.local]?.failure))")
        try await TestSupport.eventually(diagnostic: "Failed SSH without a view left a permanent Connecting host; terminal=\(String(describing: workspace.liveTab(tab.id)?.terminal)), host=\(workspace.hosts.state(recipe.host))") {
            workspace.hosts.state(recipe.host) == .disconnected
        }
        XCTAssertTrue(workspace.allTabIDs.contains(tab.id), "A failed restored login keeps its tab and saved output for retry")
        XCTAssertNotNil(runtime.hosts.reconnect.state(for: tab.id), "An unsuccessful login retains normal Reconnect")
    }

    /// A login tab whose space its own connection's helper hosted (the ssh-only route's carrier, a Mac '+') is saved
    /// with that space still the connection's. After a relaunch its Reconnect logs in again in that tab, not leaving it
    /// dead ("Could not start the shell"): that helper ended with the connection.
    func testReconnectRestoredLoginInItsConnectionsSpaceLogsInAgain() async throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        let runtime = TerminalRuntime.shared
        let root = System.temporary.appendingPathComponent(System.uuid().uuidString)
        let store = HostSessionStore(url: root.appendingPathComponent("host-session.json"))
        let original = Workspace(); runtime.workspace = original
        original.newLocalSpace()
        let tab = try XCTUnwrap(original.activeTab)
        let recipe = SSHReconnectController.Recipe(connection: SSHConnectionID(), host: .authenticated("carrier-fixture"),
            shell: .init(destination: "unavailable", options: ["-o", "BatchMode=yes", "-o", "ProxyCommand=/usr/bin/false"]),
            scope: nil, origin: tab.id, surfaces: [tab.id], restored: true)
        original.updateLayout { next in
            for index in next.spaces.indices where next.spaces[index].tabs.contains(where: { $0.id == tab.id }) {
                next.spaces[index].remote = recipe.connection
                next.spaces[index].updateTabs { $0.terminal = 4 }
            }
        }
        runtime.hosts.restore(recipe)
        try store.save(runtime: runtime)
        runtime.hosts.stop()
        let workspace = Workspace(); runtime.workspace = workspace
        workspace.onCloseTabs = { runtime.close($0) }
        defer { AppReplay.retire {
            runtime.stop(); runtime.close([tab.id]); runtime.hosts.stop()
            try? FileManager.default.removeItem(at: root)
        } }
        XCTAssertTrue(store.restore(runtime: runtime))
        runtime.start(preferences: Preferences())
        try await TestSupport.eventually { runtime.helpers[.local] != nil }
        runtime.hosts.reconnect.reconnect(hostID: recipe.host, sourceSurfaceID: tab.id)
        try await TestSupport.eventually(diagnostic: "The login in its connection's space did not log in again") {
            workspace.hosts.terminals[tab.id]?.generation != recipe.connection.rawValue
        }
        let space = try XCTUnwrap(workspace.spaces.first { $0.tabs.contains { $0.id == tab.id } })
        XCTAssertNil(space.remote, "The ended connection's helper no longer hosts the space")
    }

    func testFailedRestoredShellKeepsTabAndReconnectControl() throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        let runtime = TerminalRuntime.shared, previous = runtime.workspace
        let workspace = Workspace(); runtime.workspace = workspace
        workspace.newLocalSpace()
        let tab = try XCTUnwrap(workspace.activeTab)
        defer { AppReplay.retire { runtime.close([tab.id]); runtime.hosts.stop(); runtime.workspace = previous; runtime.restoredHistory = [:] } }
        let recipe = SSHReconnectController.Recipe(connection: SSHConnectionID(), host: .authenticated("fixture"),
            shell: .init(destination: "unavailable"), scope: nil, origin: tab.id, surfaces: [tab.id], restored: true)
        runtime.hosts.restore(recipe)
        runtime.restoredHistory[tab.id] = "$ make"
        // Before it reconnects, the tab shows its saved output with nothing running.
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 400, height: 300), styleMask: [.titled], backing: .buffered, defer: false)
        defer { AppReplay.retire { window.contentView = nil; window.close() } }
        window.isReleasedWhenClosed = false
        runtime.start(preferences: Preferences())
        defer { AppReplay.retire { runtime.stop() } }
        window.contentView = runtime.view(for: tab)
        let preview = try XCTUnwrap(runtime.views[tab.id]?.surface)
        XCTAssertTrue(preview.readHistory().hasPrefix("$ make"))
        XCTAssertEqual(preview.foregroundPID, 0)
        // Its copy, find, scrollbar and links reach the view as a live pane's do.
        let session = try XCTUnwrap((preview as? SwiftBackend)?.session)
        XCTAssertNotNil(session.locked { session.surface.host }, "the saved output's surface has the view's host")
        XCTAssertEqual(runtime.restoredHistory[tab.id], "$ make", "Kept for the next quit until the shell starts")
        runtime.hosts.reconnect.forget(recipe.connection)
        runtime.hosts.reconnect.launchingRestoredShell(tab.id, recipe: recipe)
        // The launching shell takes its saved output once.
        runtime.restoredHistory[tab.id] = nil
        let view = runtime.view(for: tab)
        view.didExit()
        XCTAssertTrue(workspace.allTabIDs.contains(tab.id))
        XCTAssertEqual(runtime.restoredHistory[tab.id], "$ make", "A retry shows the saved output again")
        XCTAssertEqual(workspace.hosts.state(recipe.host), .disconnected)
        XCTAssertTrue(runtime.hosts.reconnect.awaitingRestore(tab.id))
        XCTAssertNotNil(runtime.hosts.reconnect.state(for: tab.id)?.error)
        XCTAssertNil(runtime.views[tab.id])
        // Once authenticated, an intentional shell exit closes normally.
        runtime.hosts.reconnect.launchingRestoredShell(tab.id, recipe: recipe)
        runtime.hosts.reconnect.shellAuthenticated(tab.id)
        XCTAssertFalse(runtime.hosts.reconnect.restoredShellExited(tab.id))
    }

    func testRememberHostsDefaultsAndDisablingClearsSnapshotWithoutClosingTabs() async throws {
        XCTAssertTrue(try JSONDecoder().decode(Preferences.self, from: Data("{}".utf8)).rememberHosts)
        XCTAssertFalse(try JSONDecoder().decode(Preferences.self, from: Data("{}".utf8)).restoreTerminalOutput)
        let runtime = TerminalRuntime.shared, previous = runtime.workspace
        let root = System.temporary.appendingPathComponent(System.uuid().uuidString)
        let store = HostSessionStore(url: root.appendingPathComponent("host-session.json"))
        let settings = SettingsStore(file: root.appendingPathComponent("settings.json"))
        let controller = AppDelegate(settings: settings, hostSessionStore: store)
        runtime.workspace = controller.workspace
        defer { AppReplay.retire { runtime.hosts.stop(); runtime.workspace = previous; try? FileManager.default.removeItem(at: root) } }
        controller.workspace.newLocalSpace()
        let tab = try XCTUnwrap(controller.workspace.activeTab)
        let recipe = SSHReconnectController.Recipe(connection: SSHConnectionID(), host: .authenticated("fixture"),
            shell: .init(destination: "fixture"), scope: nil, origin: tab.id, surfaces: [tab.id], restored: true)
        runtime.hosts.restore(recipe)
        controller.persistHostSession()
        XCTAssertTrue(FileManager.default.fileExists(atPath: store.url.path))
        try store.terminalHistory.save([tab.id: "$ make"])
        var preferences = settings.values; preferences.restoreTerminalOutput = false
        try settings.save(preferences)
        XCTAssertFalse(FileManager.default.fileExists(atPath: store.terminalHistory.url.path), "Turning output off deletes it")
        preferences.rememberHosts = false
        try settings.save(preferences)
        XCTAssertFalse(SettingsStore(file: root.appendingPathComponent("settings.json")).values.rememberHosts)
        XCTAssertFalse(FileManager.default.fileExists(atPath: store.url.path))
        XCTAssertTrue(controller.workspace.allTabIDs.contains(tab.id))
        XCTAssertNotNil(runtime.hosts.reconnect.state(for: tab.id))
        // A stale snapshot cannot override the disabled startup preference; saved output is
        // deleted at launch even when unused.
        try store.save(runtime: runtime)
        try store.terminalHistory.save([tab.id: "$ make"])
        XCTAssertFalse(controller.restoreHostSession())
        XCTAssertFalse(FileManager.default.fileExists(atPath: store.url.path))
        XCTAssertFalse(FileManager.default.fileExists(atPath: store.terminalHistory.url.path))
        preferences.rememberHosts = true
        try settings.save(preferences)
        controller.persistHostSession()
        XCTAssertTrue(FileManager.default.fileExists(atPath: store.url.path))
        preferences.rememberHosts = false
        try settings.save(preferences)
        let terminated = await withCheckedContinuation { continuation in
            let reply = controller.requestTermination { continuation.resume(returning: $0) }
            if reply != .terminateLater { continuation.resume(returning: reply == .terminateNow) }
        }
        XCTAssertTrue(terminated)
        XCTAssertFalse(FileManager.default.fileExists(atPath: store.url.path))
    }

    func testForgetHostRemovesOnlyThatHostAndUpdatesSnapshotImmediately() throws {
        let runtime = TerminalRuntime.shared, previous = runtime.workspace
        let root = System.temporary.appendingPathComponent(System.uuid().uuidString)
        let store = HostSessionStore(url: root.appendingPathComponent("host-session.json"))
        let controller = AppDelegate(settings: SettingsStore(file: root.appendingPathComponent("settings.json")), hostSessionStore: store)
        let workspace = controller.workspace; runtime.workspace = workspace
        workspace.onCloseTabs = { runtime.close($0) }
        defer { AppReplay.retire { runtime.hosts.stop(); runtime.workspace = previous; try? FileManager.default.removeItem(at: root) } }
        let host = HostID.authenticated("forget"), other = HostID.authenticated("keep")
        var tabs: [UUID] = []
        for id in [host, host, other] {
            let tab = TerminalTab(directory: "/tmp"); tabs.append(tab.id)
            var space = Space(name: id.rawValue, tab: tab); space.hostID = id
            workspace.spaces.append(space)
            runtime.hosts.restore(.init(connection: SSHConnectionID(), host: id, shell: .init(destination: id.rawValue),
                scope: nil, origin: tab.id, surfaces: [tab.id], restored: true))
        }
        // A host tab still sitting in a local space beside a local tab closes too; the local tab stays.
        let local = TerminalTab(directory: "/tmp"), stray = TerminalTab(directory: "/tmp")
        var mixed = Space(name: "local", tab: local); mixed.panes[0].tabs.append(stray)
        workspace.spaces.append(mixed)
        runtime.hosts.restore(.init(connection: SSHConnectionID(), host: host, shell: .init(destination: host.rawValue),
            scope: nil, origin: stray.id, surfaces: [stray.id], restored: true))
        workspace.selectedSpace = workspace.spaces[2].id
        let selected = workspace.selectedSpace
        controller.persistHostSession()
        XCTAssertTrue(runtime.hosts.canForget(host))
        XCTAssertFalse(runtime.hosts.canForget(.local))
        runtime.hosts.forget(host)
        XCTAssertEqual(workspace.allTabIDs, [tabs[2], local.id])
        XCTAssertEqual(workspace.selectedSpace, selected)
        XCTAssertFalse(workspace.liveHosts.contains { $0.id == host })
        XCTAssertNil(workspace.hosts.records[host])
        XCTAssertTrue(runtime.hosts.reconnect.recipes.values.allSatisfy { $0.host == other })
        let snapshot = try JSONDecoder().decode(HostSessionStore.Snapshot.self, from: Data(contentsOf: store.url))
        XCTAssertEqual(snapshot.connections.map(\.host), [other])
        XCTAssertEqual(snapshot.spaces.flatMap(\.tabs).map(\.id), [tabs[2], local.id])
        runtime.hosts.forget(host) // Repeating the action cannot affect another host.
        let generation = try XCTUnwrap(workspace.hosts.terminals[tabs[2]]?.generation)
        workspace.hosts.setState(.connected, generation: generation)
        XCTAssertFalse(runtime.hosts.canForget(other))
        runtime.hosts.forget(other)
        XCTAssertEqual(workspace.allTabIDs, [tabs[2], local.id])
    }

    func testMissingInvalidAndFutureSnapshotsAreIgnored() throws {
        let runtime = TerminalRuntime.shared, previous = runtime.workspace
        let workspace = Workspace(); runtime.workspace = workspace
        defer { AppReplay.retire { _ = workspace.spaces } }
        let root = System.temporary.appendingPathComponent(System.uuid().uuidString)
        let store = HostSessionStore(url: root.appendingPathComponent("host-session.json"))
        defer { AppReplay.retire { runtime.workspace = previous; try? FileManager.default.removeItem(at: root) } }
        XCTAssertFalse(store.restore(runtime: runtime))
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        try Data("invalid".utf8).write(to: store.url)
        XCTAssertFalse(store.restore(runtime: runtime))
        let snapshot = HostSessionStore.Snapshot(version: 99, hosts: [], spaces: [], contexts: [:], connections: [])
        try JSONEncoder().encode(snapshot).write(to: store.url)
        XCTAssertFalse(store.restore(runtime: runtime))
        // Saved output older than a week, from another version, shorter than its header says, or
        // left half-written by a killed quit is never shown, and none of it stays on disk.
        let history = store.terminalHistory, tab = System.uuid()
        let leftover = root.appendingPathComponent(".terminal-history.json.tmp-killed")
        for header in [TerminalHistoryStore.Header(saved: Date(timeIntervalSinceNow: -8 * 24 * 60 * 60), tabs: [.init(id: tab, bytes: 3)]),
                       TerminalHistoryStore.Header(version: 2, saved: Date(), tabs: [.init(id: tab, bytes: 3)]),
                       TerminalHistoryStore.Header(saved: Date(), tabs: [.init(id: tab, bytes: 4)])] {
            try Data("partial".utf8).write(to: leftover)
            try (JSONEncoder().encode(header) + Data("\nold".utf8)).write(to: history.url)
            XCTAssertEqual(history.take(), [:])
            XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: root.path).filter { $0.contains("terminal-history") }, [])
        }
        try history.save([tab: "recent", System.uuid(): ""])
        XCTAssertEqual(history.take(), [tab: "recent"])
    }
}
