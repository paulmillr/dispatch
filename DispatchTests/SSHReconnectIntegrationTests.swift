import DispatchCore
import AppKit
import SwiftUI
import Term
import XCTest
import Vision
@testable import DispatchApp

@MainActor
final class SSHReconnectIntegrationTests: RecordedCase {
    func testOfflineSpaceGroupingAndNameArePersistedAfterReconnect() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        let source = try XCTUnwrap(app.workspace.activeSurfaceID)
        _ = try await connect(app, server: server, surface: source)
        try await app.attach(); try await app.ready()
        app.workspace.newTab()
        try await app.wait { app.workspace.current?.containers.count == 2 && app.workspace.activeTab?.isConnecting == false }
        let tab = try XCTUnwrap(app.workspace.activeTab)
        let original = try XCTUnwrap(app.workspace.current)
        let window = try XCTUnwrap(original.containers.first { $0.terminals.contains { $0.id == tab.id } })
        let host = try XCTUnwrap(app.workspace.hosts.terminals[tab.id]).host
        let processes = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        app.runtime.hosts.disconnect(host)
        try await app.wait { app.runtime.hosts.reconnect.state(for: tab.id) != nil }
        app.workspace.moveWindowToNewSpace(window.id)
        let moved = try XCTUnwrap(app.workspace.current)
        XCTAssertNotEqual(moved.id, original.id)
        XCTAssertEqual(moved.containers.map(\.id), [window.id])
        app.workspace.renameSpace(moved.id, to: "Offline research")
        app.runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: tab.id)
        try await TestSupport.eventually(timeout: .seconds(30)) { app.runtime.hosts.reconnect.state(for: tab.id) == nil }
        try await TestSupport.eventually {
            app.workspace.spaces.first { $0.id == moved.id }?.name == "Offline research"
                && app.workspace.spaces.first { $0.id == moved.id }?.containers.map(\.id) == [window.id]
        }
        let got = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        XCTAssertEqual(try got, processes)
    }

    func testStoppingDisconnectedTmuxClearsRetainedSessionsWithoutKillingServer() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        let source = try XCTUnwrap(app.workspace.activeSurfaceID)
        _ = try await connect(app, server: server, surface: source)
        try await app.attach(); try await app.ready()
        let tab = try XCTUnwrap(app.workspace.activeTab)
        let host = try XCTUnwrap(app.workspace.hosts.terminals[tab.id]).host
        let processes = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        app.runtime.hosts.disconnect(host)
        try await app.wait { app.runtime.hosts.reconnect.state(for: tab.id) != nil }
        var preferences = app.runtime.preferences
        preferences.spaces[on: "tmux"] = false
        try app.runtime.apply(preferences)
        XCTAssertFalse(app.workspace.spaces.contains(where: \.structured))
        XCTAssertTrue(app.workspace.spaces.allSatisfy { !$0.shows("tmux") })
        let got2 = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        XCTAssertEqual(try got2, processes)
    }

    func testTmuxSuspensionDropsInputAndPreservesBackendState() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        _ = try await connect(app, server: server, surface: XCTUnwrap(app.workspace.activeSurfaceID))
        try await app.attach(); try await app.ready()
        let tab = try XCTUnwrap(app.workspace.activeTab), view = try XCTUnwrap(app.runtime.views[tab.id])
        let host = try XCTUnwrap(app.workspace.hosts.terminals[tab.id]?.host)
        let panes = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        app.runtime.hosts.disconnect(host)
        try await app.wait { app.runtime.hosts.reconnect.state(for: tab.id) != nil }
        TerminalTestSupport.send("printf 'NEVER_%s\\n' REPLAY", to: view)
        let got3 = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        XCTAssertEqual(try got3, panes)
        app.runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: tab.id)
        try await TestSupport.eventually(timeout: .seconds(30)) {
            app.runtime.hosts.reconnect.state(for: tab.id) == nil && app.workspace.activeTab?.id == tab.id
        }
        try await app.ready()
        TerminalTestSupport.send("printf 'RESUMED_%s\\n' READY", to: try XCTUnwrap(app.runtime.views[tab.id]))
        try await app.wait { app.runtime.views[tab.id].map { TerminalTestSupport.screen(terminal: $0).contains("RESUMED_READY") } == true }
        let screen = TerminalTestSupport.screen(terminal: try XCTUnwrap(app.runtime.views[tab.id]))
        XCTAssertFalse(screen.contains("NEVER_REPLAY"))
        let got4 = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        XCTAssertEqual(try got4, panes)
    }
    func testResetSSHInsideLocalTmuxKeepsNativePaneAndReturnsToLocalShell() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        try await app.attach(); try await app.ready()
        let pane = try XCTUnwrap(app.workspace.activeTab)
        let terminal = try XCTUnwrap(app.runtime.views[pane.id])
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        // The fixture server predates Dispatch; invoke the `--ssh-launch` shim explicitly.
        let arguments: [String] = [System.executable.path, "--ssh-launch"] + server.options + [server.destination]
        let command = arguments.map(ShellQuoting.quote).joined(separator: " ")
        TerminalTestSupport.send(command + "; printf 'LOCAL_EXIT_%s\\n' \"$?\"", to: terminal)
        try await TestSupport.eventually(timeout: .seconds(20)) {
            TerminalTestSupport.loggedIn(app.runtime, pane.id)
        }
        try await app.runtime.resetSSHState()
        XCTAssertTrue(app.attached, "Reset keeps the local tmux session")
        XCTAssertTrue(app.workspace.allSurfaceIDs.contains(pane.id))
        XCTAssertTrue(app.runtime.views[pane.id] === terminal)
        try await app.wait { TerminalTestSupport.screen(terminal: terminal).contains("LOCAL_EXIT_130") }
        TerminalTestSupport.send("printf 'RESET_TMUX_%s\\n' LOCAL", to: terminal)
        try await app.wait { TerminalTestSupport.screen(terminal: terminal).contains("RESET_TMUX_LOCAL") }
        // The reset's connection teardown finishes on its own: the shell may print first.
        try await app.wait { !app.runtime.hasActiveSSHConnections }
    }

    func testResetAllDisconnectsSSHAndForgetsTmuxWithoutKillingRemoteJobs() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        _ = try await connect(app, server: server, surface: XCTUnwrap(app.workspace.activeSurfaceID))
        try await app.attach(); try await app.ready()
        let processes = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        let preferences = app.runtime.preferences
        XCTAssertTrue(app.runtime.hasActiveSSHConnections)
        try await app.controller.resetSSHState()
        XCTAssertFalse(app.runtime.hasActiveSSHConnections)
        XCTAssertTrue(app.runtime.ssh.links.isEmpty)
        XCTAssertTrue(app.runtime.ssh.permissions.entries.isEmpty)
        XCTAssertTrue(!app.workspace.spaces.contains(where: \.structured))
        XCTAssertTrue(app.workspace.detached.isEmpty)
        XCTAssertTrue(app.runtime.hosts.reconnect.recipes.isEmpty)
        XCTAssertTrue(SSHStatisticsStore.shared.series.isEmpty)
        XCTAssertEqual(Set(app.workspace.hosts.records.keys), [.local])
        XCTAssertTrue(app.workspace.spaces.allSatisfy { $0.hostID == .local && !$0.structured })
        XCTAssertEqual(app.runtime.preferences, preferences)
        let got5 = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        XCTAssertEqual(try got5, processes)
        try await TestSupport.pause(for: .seconds(1))
        XCTAssertEqual(Set(app.workspace.hosts.records.keys), [.local], "Late discovery must not restore reset hosts")
    }

    func testForgettingDisconnectedTmuxHostPreservesRemoteJobs() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        _ = try await connect(app, server: server, surface: XCTUnwrap(app.workspace.activeSurfaceID))
        try await app.attach(); try await app.ready()
        let tab = try XCTUnwrap(app.workspace.activeTab)
        let host = try XCTUnwrap(app.workspace.hosts.terminals[tab.id]?.host)
        let processes = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        app.runtime.hosts.disconnect(host)
        try await TestSupport.eventually { app.runtime.hosts.canForget(host) }
        app.runtime.hosts.forget(host)
        XCTAssertFalse(app.workspace.liveHosts.contains { $0.id == host })
        XCTAssertFalse(app.workspace.allTabIDs.contains(tab.id))
        XCTAssertFalse(app.workspace.detached.contains { $0.host == host })
        let got6 = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        XCTAssertEqual(try got6, processes)
    }

    func testQuitAndRelaunchKeepsShellOfflineUntilReconnect() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        let source = try XCTUnwrap(app.workspace.activeSurfaceID)
        _ = try await connect(app, server: server, surface: source)
        let host = try XCTUnwrap(app.workspace.hosts.terminals[source]?.host)
        let store = HostSessionStore(url: server.root.appendingPathComponent("host-session.json"))
        try store.save(runtime: app.runtime)
        app.window.contentView = nil
        await app.runtime.stop().value
        app.workspace.spaces = []
        app.runtime.start(preferences: app.controller.settings.values)
        XCTAssertTrue(store.restore(runtime: app.runtime))
        app.window.contentView = NSHostingView(rootView: MainView(workspace: app.workspace, settings: app.controller.settings, controller: app.controller))
        try await app.wait { app.runtime.views[source]?.window != nil }
        XCTAssertNil(app.runtime.views[source]?.surface)
        XCTAssertNil(app.window.attachedSheet)
        XCTAssertTrue(app.runtime.ssh.links.isEmpty)
        app.runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: source)
        try await TestSupport.eventually(timeout: .seconds(30)) {
            TerminalTestSupport.loggedIn(app.runtime, source)
        }
        XCTAssertEqual(app.workspace.hosts.state(host), .connected)
        let terminal = try XCTUnwrap(app.runtime.views[source])
        TerminalTestSupport.send("printf 'RELAUNCH_%s\\n' READY", to: terminal)
        try await app.wait { TerminalTestSupport.screen(terminal: terminal).contains("RELAUNCH_READY") }
        // The renderer's login prints the banner; the restarted ssh command's login must not repeat it.
        let screen = TerminalTestSupport.screen(terminal: terminal)
        XCTAssertLessThanOrEqual(screen.components(separatedBy: "Last login").count - 1, 1, screen)
    }

    func testQuitAndRelaunchRestoresSixTmuxSpaces() async throws {
        try await relaunchTmuxSpaces(.unchanged)
    }

    func testQuitAndRelaunchAfterOriginalTmuxWindowClosed() async throws {
        try await relaunchTmuxSpaces(.oldestClosed)
    }

    func testQuitAndRelaunchRetriesAnIncompleteTmuxRestore() async throws {
        try await relaunchTmuxSpaces(.retry)
    }

    /// Another client joined two spaces' windows while the app was away: the server's spaces show, without a timeout.
    func testQuitAndRelaunchAfterTmuxSpacesWereJoined() async throws {
        try await relaunchTmuxSpaces(.joined)
    }

    /// Another client gave a window of a space a space of its own while the app was away: the saved space keeps the rest.
    func testQuitAndRelaunchAfterATmuxSpaceWasSplit() async throws {
        try await relaunchTmuxSpaces(.split)
    }

    /// 0.1.11 named servers and panes in a way this helper cannot read: what it saved stays, read-only, the server's
    /// sessions show as they are, and the message saying so does not fail the reconnect.
    func testRelaunchWithSpacesSavedByAnOlderBuildReconnects() async throws {
        try await relaunchTmuxSpaces(.older)
    }

    /// A host that stops answering while its spaces restore: Cancel ends the attempt, and the next Reconnect logs in.
    func testReconnectWorksAfterCancellingARestoreTheHostStoppedAnswering() async throws {
        try await relaunchTmuxSpaces(.silent(cancel: true))
    }

    /// The same without Cancel: the attempt ends by itself, saying why, and the next Reconnect logs in.
    func testReconnectWorksAfterARestoreTheHostStoppedAnsweringTimesOut() async throws {
        try await relaunchTmuxSpaces(.silent(cancel: false))
    }

    private enum Relaunch: Equatable { case unchanged, oldestClosed, retry, joined, split, older, silent(cancel: Bool) }

    private func relaunchTmuxSpaces(_ scenario: Relaunch) async throws {
        let app = try await TmuxWalkthrough(autoClose: true); defer { await AppReplay.retire { await app.close() } }
        // What an older build saved reopens on the host's default server: the fixture's own.
        let server = try await SSHTestServer(ownTmux: scenario == .older); defer { await AppReplay.retire { await server.stop() } }
        _ = try await connect(app, server: server, surface: XCTUnwrap(app.workspace.activeSurfaceID))
        let socket = try await app.socketPath()
        try await app.attach(command: "\(ShellQuoting.quote(TestSupport.tool("tmux"))) -u -S \(ShellQuoting.quote(socket)) -CC attach -t edge"); try await app.ready()
        for count in 2...6 {
            app.workspace.newSpace()
            try await app.wait {
                app.workspace.spaces.filter(\.structured).count == count && app.workspace.activeTab?.isConnecting == false && app.settled
            }
        }
        // The helper uses the native session key for the oldest group. On relaunch it changes hands.
        if scenario == .oldestClosed {
            _ = try await app.server(["kill-window", "-t", "@0"])
            try await app.wait { app.workspace.spaces.filter(\.structured).count == 5 && app.settled }
        }
        if scenario == .split {
            app.workspace.newTab()
            try await app.wait { app.workspace.current?.tabs.count == 2 && app.workspace.activeTab?.isConnecting == false && app.settled }
        }
        let spaces = app.workspace.spaces.map(\.id)
        let tabs = app.workspace.spaces.flatMap(\.tabs).map(\.id)
        let tab = try XCTUnwrap(app.workspace.activeTab)
        let moved = try XCTUnwrap(app.workspace.current?.windows.last.flatMap(app.target))
        let host = try XCTUnwrap(app.workspace.hosts.terminals[tab.id]?.host)
        let processes = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        let store = HostSessionStore(url: server.root.appendingPathComponent("host-session.json"))
        try store.save(runtime: app.runtime)
        app.window.contentView = nil
        await app.runtime.stop().value
        app.workspace.spaces = []
        switch scenario {
        case .joined:
            let other = try await app.server(["show-options", "-wv", "-t", "@2", TmuxSpaceAffinity.option])
            _ = try await app.server(["set-option", "-w", "-t", "@1", TmuxSpaceAffinity.option, other.trimmingCharacters(in: .newlines)])
        case .split:
            let own = TmuxSpaceAffinity(group: System.uuid(), name: "Moved", order: 0, usesDirectoryName: false)
            _ = try await app.server(["set-option", "-w", "-t", moved, TmuxSpaceAffinity.option, own.encoded])
        case .older:
            try Self.saveAsOlderBuild(store.url)
            _ = try await app.server(["-S", server.defaultTmux, "-f", "/dev/null", "new-session", "-d", "-s", "now", "-x", "100", "-y", "35", "/bin/sh"])
        default: break
        }
        app.runtime.start(preferences: app.controller.settings.values)
        XCTAssertTrue(store.restore(runtime: app.runtime))
        app.window.contentView = NSHostingView(rootView: MainView(workspace: app.workspace, settings: app.controller.settings, controller: app.controller))
        try await app.wait { app.runtime.views[tab.id]?.window != nil }
        let controller = app.runtime.hosts.reconnect
        if case .silent(let cancel) = scenario {
            let stop = Task { @MainActor in
                while controller.logs[host]?.contains(where: { $0.text == "restoring spaces" }) != true { try await Task.sleep(for: .milliseconds(1)) }
                try await server.signalHelpers("STOP")
            }
            controller.reconnect(hostID: host, sourceSurfaceID: tab.id)
            try await stop.value
            if cancel {
                try await Task.sleep(for: .milliseconds(200))
                XCTAssertEqual(controller.state(for: tab.id)?.reconnecting, true, "The host fell silent before its spaces were back")
                controller.cancel(hostID: host)
            } else {
                try await TestSupport.eventually(timeout: .seconds(60), diagnostic: "The silent restore never ended") {
                    controller.state(for: tab.id)?.reconnecting == false
                }
                XCTAssertNotNil(controller.state(for: tab.id)?.error)
            }
            XCTAssertEqual(app.workspace.spaces.map(\.id), spaces)
        }
        if scenario == .retry {
            // Two windows temporarily report the same group. The first tree has all the panes but only
            // five spaces. Fail that attempt after the tree arrives, then retry with the full set.
            let option = TmuxSpaceAffinity.option
            let original = try await app.server(["show-options", "-wv", "-t", "@1", option])
            let other = try await app.server(["show-options", "-wv", "-t", "@2", option])
            _ = try await app.server(["set-option", "-w", "-t", "@1", option, other.trimmingCharacters(in: .newlines)])
            controller.reconnect(hostID: host, sourceSurfaceID: tab.id)
            // Once: the wait looks again after it held, and the interrupted attempt's helper is gone by then.
            var interrupted = false
            try await TestSupport.eventually(timeout: .seconds(30), diagnostic: "Incomplete tmux tree") {
                if interrupted { return true }
                guard let id = app.workspace.current?.remote, let helper = app.runtime.helpers[.remote(id)],
                      helper.trees.values.contains(where: { $0.tree.sessions.count == 5 }) else { return false }
                helper.fail(ShownFailure("Interrupted restore"))
                interrupted = true
                return true
            }
            try await app.wait { controller.state(for: tab.id)?.error == "Interrupted restore" }
            XCTAssertEqual(app.workspace.spaces.map(\.id), spaces)
            XCTAssertEqual(app.workspace.spaces.flatMap(\.tabs).map(\.id), tabs)
            _ = try await app.server(["set-option", "-w", "-t", "@1", option, original.trimmingCharacters(in: .newlines)])
        }
        controller.reconnect(hostID: host, sourceSurfaceID: tab.id)
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: "Relaunched tmux reconnect") {
            controller.state(for: tab.id)?.reconnecting != true
        }
        if case .silent = scenario { try await server.signalHelpers("CONT") }
        XCTAssertNil(controller.state(for: tab.id)?.error)
        XCTAssertTrue(controller.recipes.isEmpty)
        let after = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        XCTAssertEqual(after, processes)
        if scenario == .older {
            // Counted in the wait: a replay can close the server's space, as the end of this test does, right after it.
            try await app.wait {
                app.workspace.spaces.count == spaces.count + 1
                    && app.workspace.spaces.contains { $0.structured && $0.name == "now" && $0.tabs.allSatisfy { !$0.isConnecting && !$0.isGone } }
            }
            XCTAssertTrue(tabs.allSatisfy(app.workspace.isGone), "What the older build saved stays, read-only")
            XCTAssertTrue(app.runtime.helpers.values.contains { $0.error?.contains("earlier version") == true }, "It says so")
            // Saved by this build now: the next launch finds the server by its own key.
            let keys = app.runtime.ssh.savedConnections().flatMap { $0.backends ?? [] }.map(\.route.key)
            XCTAssertEqual(keys.count, 1)
            XCTAssertTrue(keys.allSatisfy { $0.hasPrefix("tmux/") }, "\(keys)")
            _ = try await app.server(["-S", server.defaultTmux, "kill-server"])
            return
        }
        try await app.ready()
        let shown = app.workspace.spaces.map(\.id)
        switch scenario {
        case .joined:
            XCTAssertEqual(shown.count, spaces.count - 1)
            XCTAssertTrue(Set(shown).isSubset(of: spaces), "The joined space keeps one of its saved identities")
            XCTAssertEqual(app.workspace.spaces.flatMap(\.tabs).map(\.id).sorted { $0.uuidString < $1.uuidString },
                           tabs.sorted { $0.uuidString < $1.uuidString }, "Every tab shows once")
        case .split:
            XCTAssertEqual(shown.count, spaces.count + 1)
            XCTAssertTrue(Set(spaces).isSubset(of: shown), "Every saved space keeps its identity")
            XCTAssertEqual(app.workspace.spaces.flatMap(\.tabs).map(\.id).sorted { $0.uuidString < $1.uuidString },
                           tabs.sorted { $0.uuidString < $1.uuidString }, "Every tab shows once")
        default:
            XCTAssertEqual(shown, spaces)
            XCTAssertEqual(app.workspace.spaces.flatMap(\.tabs).map(\.id), tabs)
            XCTAssertEqual(app.workspace.activeTab?.id, tab.id)
        }
        XCTAssertTrue(app.workspace.spaces.flatMap(\.tabs).allSatisfy { !$0.isConnecting && !$0.isGone })
    }

    /// The saved session as 0.1.11 named things: its server by `control:pid:start`, each node by its server's whole path.
    private static func saveAsOlderBuild(_ url: URL) throws {
        var snapshot = try JSONDecoder().decode(HostSessionStore.Snapshot.self, from: Data(contentsOf: url))
        for index in snapshot.connections.indices {
            snapshot.connections[index].backends = snapshot.connections[index].backends?.map { entry in
                HelperWorkspace.Detached(route: .init(mux: entry.route.mux, key: "control:123:456"), presentation: entry.presentation,
                    nodes: Dictionary(entry.nodes.map { ("tmux:server:501:1:2:/tmp/s:" + $0.key, $0.value) }, uniquingKeysWith: { first, _ in first }))
            }
        }
        try JSONEncoder().encode(snapshot).write(to: url)
    }

    func testQuitAndRelaunchRetainsTmuxUntilExplicitReconnect() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        _ = try await connect(app, server: server, surface: XCTUnwrap(app.workspace.activeSurfaceID))
        try await app.attach(); try await app.ready()
        let tab = try XCTUnwrap(app.workspace.activeTab)
        let host = try XCTUnwrap(app.workspace.hosts.terminals[tab.id]?.host)
        let processes = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        let store = HostSessionStore(url: server.root.appendingPathComponent("host-session.json"))
        try store.save(runtime: app.runtime)
        app.window.contentView = nil
        await app.runtime.stop().value
        app.workspace.spaces = []
        app.runtime.start(preferences: app.controller.settings.values)
        XCTAssertTrue(store.restore(runtime: app.runtime))
        app.window.contentView = NSHostingView(rootView: MainView(workspace: app.workspace, settings: app.controller.settings, controller: app.controller))
        try await app.wait { app.runtime.views[tab.id]?.window != nil }
        XCTAssertNil(app.runtime.views[tab.id]?.surface, "Restored tabs must not launch a process on mount")
        XCTAssertNil(app.window.attachedSheet)
        XCTAssertTrue(app.runtime.ssh.links.isEmpty)
        XCTAssertEqual(app.workspace.hosts.state(host), .disconnected)
        XCTAssertEqual(app.workspace.activeTab?.id, tab.id)
        // No login asks consent after a relaunch: the host's widget finds its helper choice through the saved connection
        // offline, and through the private login's connection once reconnected (else it says "helper unavailable").
        let choices = app.runtime.ssh.integrationEntries(for: host).map(\.id)
        XCTAssertEqual(choices.count, 1, "Offline after a relaunch")
        let spaces = app.workspace.spaces.map(\.id), selected = app.workspace.selectedSpace
        var added = false
        app.runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: tab.id)
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: "Restored tmux reconnect") {
            // The login runs in a private terminal: no space shows for it, not even for a moment.
            if app.workspace.spaces.contains(where: { !spaces.contains($0.id) }) { added = true }
            return app.runtime.hosts.reconnect.state(for: tab.id) == nil && app.attached
        }
        try await app.ready()
        XCTAssertFalse(added, "reconnect adds no space")
        XCTAssertEqual(app.runtime.ssh.integrationEntries(for: host).map(\.id), choices, "Reconnected")
        XCTAssertEqual(app.workspace.spaces.map(\.id), spaces)
        XCTAssertEqual(app.workspace.selectedSpace, selected)
        let got7 = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        XCTAssertEqual(try got7, processes)
        XCTAssertEqual(app.workspace.activeTab?.id, tab.id)
    }

    /// A Reconnect brings a dropped host's spaces back where they are: the space the user is in stays selected (0.1.9).
    func testReconnectAfterLiveDropKeepsTheSelection() async throws {
        let app = try await TmuxWalkthrough(autoClose: true); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        app.controller.settings.values.hideSingleSpace = false
        _ = try await connect(app, server: server, surface: XCTUnwrap(app.workspace.activeSurfaceID))
        try await app.attach(); try await app.ready()
        let remote = try XCTUnwrap(app.workspace.current)
        let retained = try XCTUnwrap(remote.tabs.first)
        let host = try XCTUnwrap(app.workspace.hosts.terminals[retained.id]).host
        app.runtime.hosts.disconnect(host)
        try await app.wait { app.runtime.hosts.reconnect.state(for: retained.id) != nil }
        app.workspace.newLocalSpace()
        let local = try XCTUnwrap(app.workspace.selectedSpace)
        XCTAssertNotEqual(local, remote.id)
        let controller = app.runtime.hosts.reconnect
        controller.reconnect(hostID: host, sourceSurfaceID: retained.id)
        try await TestSupport.eventually(timeout: .seconds(45), diagnostic: controller.state(for: retained.id)?.error ?? "Reconnect pending") {
            controller.state(for: retained.id) == nil
        }
        XCTAssertEqual(app.workspace.hosts.state(host), .connected)
        XCTAssertEqual(app.workspace.selectedSpace, local, "reconnect keeps the selection")
    }

    func testRemovingTmuxPermissionRetainsRecovery() async throws {
        try await checkRemovingTmuxPermission(grant: .init(profile: .statistics))
    }

    func testRestoringTmuxOnTheSameTransportReusesTheLogin() async throws {
        try await checkRemovingTmuxPermission(grant: .init(helperEnabled: true, features: [.statistics, .udp]), sameRoute: true)
    }

    func testDisablingHelperRetainsNativeTmuxRecovery() async throws {
        try await checkRemovingTmuxPermission(grant: .init(profile: .ordinary))
    }

    private func checkRemovingTmuxPermission(grant: HostGrant, sameRoute: Bool = false) async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        let login = try await connect(app, server: server, surface: XCTUnwrap(app.workspace.activeSurfaceID))
        try await app.attach(); try await app.ready()
        let surface = try XCTUnwrap(app.workspace.activeSurfaceID)
        let host = try XCTUnwrap(app.workspace.hosts.terminals[surface]?.host)
        let processes = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        app.runtime.ssh.permissions.save(grant, for: login.scope)
        if grant.profile == .ordinary {
            try await app.wait { app.runtime.ssh.links[login.launch.connectionID] == nil }
        }
        _ = try XCTUnwrap(app.runtime.hosts.reconnect.state(for: surface), "Revoked native integration must remain recoverable")
        app.runtime.ssh.permissions.save(login.grant, for: login.scope)
        app.runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: surface)
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: "Reconnect after permission change") {
            app.runtime.hosts.reconnect.state(for: surface) == nil && app.attached
        }
        try await app.ready()
        let got8 = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        XCTAssertEqual(try got8, processes)
        if sameRoute {
            XCTAssertEqual(app.runtime.ssh.links[login.launch.connectionID]?.control.route, login.control.route)
        }
        XCTAssertEqual(app.workspace.spaces.filter { $0.structured }.count, 1)
    }

    func testDisablingRemoteChatKeepsDraftAndConnectedShell() async throws {
        try await checkDisablingRemoteChat(grant: .init(profile: .statistics))
    }

    func testDisablingHelperKeepsChatDraftAndConnectedShell() async throws {
        try await checkDisablingRemoteChat(grant: .init(profile: .ordinary))
    }

    func testRepeatedHelperDisableAndExitReturnsToLocalShell() async throws {
        let iterations = 0..<20
        for index in iterations {
            try await AppReplay.lifetime(index == iterations.last) { try await checkDisablingRemoteChat(grant: .init(profile: .ordinary)) }
        }
    }

    func testHelperDisableThenControlDReturnsToLocalShell() async throws {
        try await checkDisablingRemoteChat(grant: .init(profile: .ordinary), controlD: true)
    }

    private func checkDisablingRemoteChat(grant: HostGrant, controlD: Bool = false) async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        let login = try await connect(app, server: server, surface: XCTUnwrap(app.workspace.activeSurfaceID))
        let source = login.launch.tabID, shell = try XCTUnwrap(login.shellPID)
        let chat = app.runtime.chat.session(for: source)
        // A chat bound by the SSH host's helper (the app's state for it; no agent runs).
        chat.helper = HelperChat(terminal: 0, endpoint: .remote(login.launch.connectionID))
        chat.active = true; chat.busy = true
        chat.draft = "Unsent remote draft"
        app.runtime.ssh.permissions.save(grant, for: login.scope)
        if grant.profile == .ordinary {
            // The helper gone, the tab's pane goes back to this Mac's helper (the ssh's own pty, pty.open on route 0):
            // wait for that too, so the keys below go to that pane in every run, not to the remote one by timing.
            try await app.wait {
                app.runtime.ssh.links[login.launch.connectionID] == nil
                    && (app.runtime.views[source]?.surface as? PaneBackend)?.route == 0
            }
        }
        XCTAssertFalse(chat.active); XCTAssertFalse(chat.busy)
        XCTAssertEqual(chat.draft, "Unsent remote draft")
        XCTAssertEqual(chat.status, "Chat integration is disabled for this SSH configuration. This transcript is read-only.")
        let terminal = try XCTUnwrap(app.runtime.views[source])
        TerminalTestSupport.send("printf 'STILL_SSH_%s\\n' \"$$\"", to: terminal)
        try await app.wait { TerminalTestSupport.screen(terminal: terminal).contains("STILL_SSH_\(shell)") }
        if grant.profile != .ordinary { XCTAssertNotNil(app.runtime.ssh.links[login.launch.connectionID]) }
        XCTAssertEqual(app.workspace.hosts.terminals[source]?.state, .connected)
        XCTAssertNil(app.runtime.hosts.reconnect.state(for: source))
        if controlD { TerminalTestSupport.key(2, "d", terminal, modifiers: .control) }
        else { TerminalTestSupport.send("exit 255", to: terminal) }
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: "Host: \(String(describing: app.workspace.hosts.terminals[source])); reconnect: \(String(describing: app.runtime.hosts.reconnect.state(for: source))); foreground: \(terminal.foregroundPID); launcher alive: \(login.launch.origin?.alive == true)\n" + TerminalTestSupport.screen(terminal: terminal)) {
            TerminalTestSupport.screen(terminal: terminal).contains("LOCAL_EXIT_\(controlD ? 0 : 255)") && app.workspace.hosts.terminals[source] == nil
        }
        XCTAssertNil(app.runtime.hosts.reconnect.state(for: source))
        TerminalTestSupport.send("printf 'LOCAL_AFTER_REDUCTION_%s\\n' OK", to: terminal)
        try await app.wait { TerminalTestSupport.screen(terminal: terminal).contains("LOCAL_AFTER_REDUCTION_OK") }
    }

    func testGranularTmuxGrantPublishesShellLifecycle() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(grant: .init(helperEnabled: true, features: [.statistics, .tmux])); defer { await AppReplay.retire { await server.stop() } }
        let login = try await connect(app, server: server, surface: XCTUnwrap(app.workspace.activeSurfaceID))
        XCTAssertNotNil(login.shellPID)
        XCTAssertEqual(login.grant.selectedFeatures, [.statistics, .tmux])
        let terminal = try XCTUnwrap(app.runtime.views[login.launch.tabID])
        TerminalTestSupport.send("if typeset -f codex >/dev/null; then printf 'UNEXPECTED_CODEX_%s\\n' WRAPPER; else printf 'NO_CODEX_%s\\n' WRAPPER; fi", to: terminal)
        try await TestSupport.eventually(diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
            TerminalTestSupport.screen(terminal: terminal).contains("NO_CODEX_WRAPPER")
        }
        let processes = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        try await app.attach(); try await app.ready()
        let got9 = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        XCTAssertEqual(try got9, processes)
    }

    func testIntegrationReconnectIncludesConnectionsStartedWhileSheetWasOpen() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(grant: .init(profile: .statistics)); defer { await AppReplay.retire { await server.stop() } }
        let first = try await connect(app, server: server, surface: XCTUnwrap(app.workspace.activeSurfaceID))
        XCTAssertEqual(first.grant.selectedFeatures, [.statistics], "a stats profile has no UDP")
        try await TestSupport.eventually {
            NSRunningApplication.current.activate(options: [.activateAllWindows, .activateIgnoringOtherApps])
            NSApp.activate(ignoringOtherApps: true)
            app.window.makeKeyAndOrderFront(nil)
            return NSApp.keyWindow === app.window
        }
        app.runtime.ssh.editIntegration(first.scope)
        defer { AppReplay.retire { if let sheet = app.window.attachedSheet { sheet.cancelOperation(nil) } } }
        try await TestSupport.eventually { app.window.attachedSheet != nil }
        app.workspace.newLocalSpace()
        let second = try await connect(app, server: server, surface: XCTUnwrap(app.workspace.activeSurfaceID))
        XCTAssertEqual(second.scope, first.scope)
        let sheet = try XCTUnwrap(app.window.attachedSheet)
        let root = try XCTUnwrap(sheet.contentView)
        try XCTUnwrap(PresentationTestSupport.views(of: NSButton.self, in: root).first { $0.title == "Use defaults" }).performClick(nil)
        var attempted: Set<SSHConnectionID> = []
        let reconnect = app.runtime.hosts.reconnect
        let previousAttempt = reconnect.attempt
        reconnect.attempt = { attempted.insert($0.connection) }
        defer { AppReplay.retire { reconnect.attempt = previousAttempt } }
        try XCTUnwrap(PresentationTestSupport.views(of: NSButton.self, in: root).first { $0.title == "Save & reconnect" }).performClick(nil)
        try await TestSupport.eventually(diagnostic: "attempted=\(attempted), expected=\([first.launch.connectionID, second.launch.connectionID])") {
            attempted == [first.launch.connectionID, second.launch.connectionID]
        }
    }

    /// A detached remote space restores, detaches again and restores cleanly: same panes, same processes,
    /// no leftover entry or error.
    func testClosingRemoteDetachedRestoreAfterSSHStartsAllowsCleanRetry() async throws {
        let app = try await TmuxWalkthrough(autoClose: true); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        _ = try await connect(app, server: server, surface: XCTUnwrap(app.workspace.activeSurfaceID))
        try await app.attach(); try await app.ready()
        let processes = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        let panes = Set(app.visiblePanes)
        for _ in 0..<2 {
            app.workspace.detachSpace(try XCTUnwrap(app.workspace.spaces.first(where: \.structured)).id)
            try await app.wait { !app.workspace.spaces.contains(where: \.structured) && app.workspace.detached.count == 1 }
            app.workspace.restoreDetached([try XCTUnwrap(app.workspace.detached.first).id])
            try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "errors=\(app.runtime.helpers.values.compactMap(\.error))") {
                app.workspace.spaces.contains { $0.structured && $0.tabs.allSatisfy { !$0.isConnecting } }
            }
        }
        XCTAssertEqual(app.runtime.helpers.values.compactMap(\.error), [], "A clean retry reports no failed restore")
        XCTAssertEqual(app.workspace.spaces.filter { $0.structured }.count, 1)
        XCTAssertEqual(Set(app.visiblePanes), panes)
        XCTAssertTrue(app.workspace.detached.isEmpty)
        let got10 = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        XCTAssertEqual(try got10, processes)
    }

    func testDetachedSSHRestoreRejectsMissingAndReplacementServers() async throws {
        let app = try await TmuxWalkthrough(autoClose: true); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        _ = try await connect(app, server: server, surface: XCTUnwrap(app.workspace.activeSurfaceID))
        try await app.attach(); try await app.ready()
        let got11 = try await app.server(["display-message", "-p", "#{pid}"])
        let original = try XCTUnwrap(Int32(got11.trimmingCharacters(in: .whitespacesAndNewlines)))
        let socket = try await app.socketPath()
        app.workspace.detachSpace(try XCTUnwrap(app.workspace.current).id)
        try await app.wait { !app.workspace.spaces.contains(where: \.structured) }
        let entry = try XCTUnwrap(app.workspace.detached.first)
        _ = try await app.server(["kill-server"])
        try await TestSupport.eventually { AgentProcess.capture(original) == nil }
        // tmux may leave its socket file after exiting. Remove this fixture's
        // stale socket so an unexpected replacement is observable below.
        if FileManager.default.fileExists(atPath: socket) { try FileManager.default.removeItem(atPath: socket) }
        func errors() -> [String] { app.runtime.helpers.values.compactMap(\.error) }
        for replacement in [false, true] {
            var processes: String?
            if replacement {
                _ = try await app.server(["-f", "/dev/null", "new-session", "-d", "-s", "edge", "/bin/sh"])
                let pid = try await app.server(["display-message", "-p", "#{pid}"]).trimmingCharacters(in: .whitespacesAndNewlines)
                XCTAssertNotEqual(pid, String(original))
                processes = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
            }
            app.workspace.restoreDetached([entry.id])
            try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "Restore of a missing server must fail visibly") { !errors().isEmpty }
            try await TestSupport.eventually {
                // OCR reads monospaced "tmux" as "tux" at times; the banner's leading words identify it.
                try await PresentationTestSupport.capture(app.window).text().contains("Could not restore detached")
            }
            for helper in app.runtime.helpers.values { helper.dismissError() }
            XCTAssertEqual(errors(), [])
            XCTAssertEqual(app.workspace.detached.map(\.id), [entry.id])
            XCTAssertTrue(!app.workspace.spaces.contains(where: \.structured))
            XCTAssertTrue(app.workspace.spaces.allSatisfy { !$0.shows("tmux") })
            if let processes {
                let got12 = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
                XCTAssertEqual(try got12, processes)
            } else {
                let got13 = await System.exists(URL(fileURLWithPath: socket))
                XCTAssertFalse(got13, "Restore must never start a replacement server")
            }
        }
    }

    func testFilteredRestoreAllLeavesUnmatchedDetachedSpaceAndProcessesUntouched() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        _ = try await connect(app, server: server, surface: XCTUnwrap(app.workspace.activeSurfaceID))
        try await app.attach(); try await app.ready()
        app.controller.settings.values.hideSingleSpace = false
        var panes: [String: Set<String>] = [:]
        for name in ["Research match", "Unrelated archive"] {
            app.workspace.newSpace()
            try await app.wait { app.workspace.activeTab?.isConnecting == false }
            let space = try XCTUnwrap(app.workspace.current)
            app.workspace.renameSpace(space.id, to: name)
            try await app.wait { app.workspace.current?.name == name }
            panes[name] = Set(space.tabs.compactMap(app.target))
            app.workspace.detachSpace(space.id)
        }
        try await app.wait { app.workspace.detached.count == 2 }
        let unrelated = try XCTUnwrap(app.workspace.detached.first { $0.name == "Unrelated archive" })
        let matching = try XCTUnwrap(app.workspace.detached.first { $0.name == "Research match" })
        let processes = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        let root = try XCTUnwrap(app.window.contentView)
        let input = try await PresentationTestSupport.openSpaceSearch(app.controller, in: root)
        for mode in [SpaceOrder.flat, .tree] {
            app.controller.settings.values.spaceOrder = mode
            app.window.makeFirstResponder(input)
            input.stringValue = "Research match"
            NotificationCenter.default.post(name: NSControl.textDidChangeNotification, object: input)
            try await Task.sleep(for: .milliseconds(250))
            var button: CGRect?
            try await TestSupport.eventually {
                let labels = try await PresentationTestSupport.capture(app.window)
                    .recognizedText(in: CGRect(x: 0, y: 0, width: 264 / root.bounds.width, height: 1))
                guard !labels.contains(where: { $0.topCandidates(1).first?.string.contains("Unrelated archive") == true }) else { return false }
                // macOS 26's Vision reads the monospaced "Restore all" as two observations, "Restore" and "all";
                // the first word lies inside the button either way.
                button = try labels.compactMap { label -> CGRect? in
                    guard let text = label.topCandidates(1).first,
                          let range = text.string.range(of: "Restore", options: .caseInsensitive) else { return nil }
                    return try text.boundingBox(for: range)?.boundingBox
                }.first
                return button != nil
            }
            let box = try XCTUnwrap(button), y = box.midY * root.bounds.height
            // Vision's substring box is normalized to the requested sidebar ROI.
            let point = root.convert(NSPoint(x: box.midX * 264, y: root.isFlipped ? root.bounds.height - y : y), to: nil)
            _ = try await PresentationTestSupport.capture(app.window, named: "filtered-restore-" + mode.rawValue, in: "sidebar-validation")
            try PresentationTestSupport.click(app.window, at: point)
            try await TestSupport.eventually(diagnostic: "mode=\(mode.rawValue) point=\(point) remaining=\(app.workspace.detached.map(\.name)) visible=\(app.workspace.spaces.map(\.name))") {
                app.workspace.detached.map(\.id) == [unrelated.id]
            }
            let restored = try XCTUnwrap(app.workspace.spaces.first { $0.structured && $0.name == matching.name })
            XCTAssertEqual(Set(restored.tabs.compactMap(app.target)), panes[matching.name])
            let got14 = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
            XCTAssertEqual(try got14, processes)
            if mode == .flat {
                app.workspace.detachSpace(restored.id)
                try await app.wait { app.workspace.detached.count == 2 }
            }
        }
    }

    func testDetachedRemoteSpaceCanBeFilteredBySSHDestination() async throws {
        // Reads the sidebar through offscreen captures, which cannot draw Liquid Glass.
        let app = try await TmuxWalkthrough(liquidGlass: false); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        _ = try await connect(app, server: server, surface: XCTUnwrap(app.workspace.activeSurfaceID))
        try await app.attach(); try await app.ready()
        app.controller.settings.values.hideSingleSpace = false
        app.workspace.renameSpace(try XCTUnwrap(app.workspace.current).id, to: "Research")
        // A tmux space takes its new name when Dispatch reconciles the server's window metadata;
        // detaching earlier would remember the old name.
        try await app.wait { app.workspace.current?.name == "Research" }
        let space = try XCTUnwrap(app.workspace.current)
        let processes = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        app.workspace.detachSpace(space.id)
        try await app.wait { app.workspace.detached.count == 1 }
        let entry = try XCTUnwrap(app.workspace.detached.first)
        XCTAssertFalse(app.workspace.hosts.record(entry.host).name.localizedStandardContains(server.destination))
        let root = try XCTUnwrap(app.window.contentView)
        // The sidebar column alone; OCR through the shared retries (no language correction, enlarged pixels).
        let sidebar = CGRect(x: 0, y: 0, width: 264 / root.bounds.width, height: 1)
        var seen = "", rows: Data?
        func sidebarReads(_ text: String) async throws -> Bool {
            let snapshot = try await PresentationTestSupport.capture(app.window)
            seen = try snapshot.text(in: sidebar)
            if seen.contains(text) { return true }
            // WindowServer shows a commit a frame later, so a capture right after typing can hold the previous frame.
            // The OCR retries (seconds per miss) run only on rows (above the blinking caret) unchanged since the last capture.
            let image = try XCTUnwrap(snapshot.bitmap.cgImage)
            let shown = image.cropping(to: CGRect(x: 0, y: 0, width: CGFloat(image.width) * sidebar.width, height: CGFloat(image.height) * 0.8))
                .flatMap { NSBitmapImageRep(cgImage: $0).tiffRepresentation }
            defer { rows = shown }
            return try shown == rows && snapshot.reads([text], in: sidebar)
        }
        let input = try await PresentationTestSupport.openSpaceSearch(app.controller, in: root)
        // Types as the keyboard does, into the key window through the field editor: setting a field that is being
        // edited leaves the editor's old text on screen and in the query, and a background window's field doesn't
        // reach the query at all.
        func search(_ text: String) async throws {
            try await TestSupport.eventually(timeout: .seconds(10)) {
                NSApp.activate(ignoringOtherApps: true); app.window.makeKeyAndOrderFront(nil)
                return app.window.isKeyWindow && NSApp.isActive
            }
            app.window.makeFirstResponder(input); rows = nil
            guard let editor = input.currentEditor() as? NSTextView else {
                input.stringValue = text
                NotificationCenter.default.post(name: NSControl.textDidChangeNotification, object: input)
                return
            }
            editor.selectAll(nil)
            editor.insertText(text, replacementRange: editor.selectedRange())
        }
        for mode in [SpaceOrder.flat, .tree] {
            app.controller.settings.values.spaceOrder = mode
            try await search("no-such-detached-space")
            try await TestSupport.eventually(diagnostic: "Sidebar OCR: \(seen)") { try await sidebarReads("No matching spaces") }
            try await search(server.destination)
            try await TestSupport.eventually(diagnostic: "Sidebar OCR: \(seen)") {
                try await sidebarReads("Research") && !seen.contains("No matching spaces")
            }
        }
        XCTAssertEqual(app.workspace.detached.map(\.id), [entry.id])
        let got15 = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        XCTAssertEqual(try got15, processes)
    }

    func testNewLocalTmuxTabFollowsFocusedPaneDirectory() async throws {
        try await newTmuxTabDirectories(remote: false)
    }

    func testNewRemoteTmuxTabFollowsFocusedPaneDirectoryAcrossReconnect() async throws {
        try await newTmuxTabDirectories(remote: true, reconnect: true)
    }

    /// One tmux session covers every directory case in sequence: literal tmux format
    /// and shell characters, Unicode with a backslash, a focused split pane, and
    /// (remote only) that split pane again after a reconnect. Every created tab must
    /// start in the directory of the pane focused when it was created, and no
    /// existing pane process may be replaced along the way.
    private func newTmuxTabDirectories(remote: Bool, reconnect: Bool = false) async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        if remote {
            _ = try await connect(app, server: server, surface: XCTUnwrap(app.workspace.activeSurfaceID))
        }
        try await app.attach(); try await app.ready()
        let firstTab = try XCTUnwrap(app.workspace.activeTab)
        let first = try XCTUnwrap(app.target(firstTab).flatMap { Int($0.dropFirst()) })
        var expectedPanes = 1

        func directory(named name: String) throws -> String {
            // tmux reports the physical macOS path; URL resolution can retain /tmp.
            let url = URL(fileURLWithPath: "/private/tmp")
                .appendingPathComponent(server.root.lastPathComponent)
                .appendingPathComponent(name)
            try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
            return url.path
        }

        func currentPath(of pane: Int) async throws -> String {
            try await app.server(["display-message", "-p", "-t", "%\(pane)", "#{pane_current_path}"], observing: true)
                .trimmingCharacters(in: .whitespacesAndNewlines)
        }

        func changeDirectory(of pane: Int, to name: String) async throws -> String {
            let path = try directory(named: name)
            // The fixture's /bin/sh can start in the C locale and discard Unicode
            // typed through readline. Construct the exact UTF-8 path after parsing.
            let octalPath = path.utf8.map { String(format: "\\%03o", $0) }.joined()
            _ = try await app.server(["send-keys", "-t", "%\(pane)", "cd -- \"$(printf '" + octalPath + "')\"", "Enter"])
            try await TestSupport.eventually(diagnostic: "Expected cwd \(path); pane: \(app.peek(["capture-pane", "-p", "-t", "%\(pane)"]))") {
                try await currentPath(of: pane) == path
            }
            return path
        }

        func createTab(from pane: Int, expecting path: String) async throws {
            XCTAssertEqual(app.workspace.activeTab.flatMap(app.target), "%\(pane)")
            let processes = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
            app.workspace.newTab()
            try await app.wait { app.workspace.activeTab?.isConnecting == false }
            let created = try XCTUnwrap(app.workspace.activeTab.flatMap(app.target).flatMap { Int($0.dropFirst()) })
            XCTAssertNotEqual(created, pane)
            let got27 = try await currentPath(of: created)
            XCTAssertEqual(try got27, path)
            let got16 = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
            XCTAssertTrue(Set(processes.split(separator: "\n")).isSubset(of: Set(got16.split(separator: "\n"))))
            expectedPanes += 1
            let got17 = try await app.server(["list-panes", "-a", "-F", "#{pane_id}"])
            XCTAssertEqual(try got17.split(separator: "\n").count, expectedPanes)
        }

        // Literal format/shell characters, then Unicode and a backslash, from the first pane.
        var firstPath = try await currentPath(of: first)
        for name in ["project #{pane_id} ## $ ' quoted", "café 日本語 \\notes #{pane_id}"] {
            app.workspace.selectSurface(firstTab.id)
            firstPath = try await changeDirectory(of: first, to: name)
            try await createTab(from: first, expecting: firstPath)
        }

        // A focused split pane supplies the directory; the first pane keeps its own.
        let pane = try await app.server(["split-window", "-d", "-h", "-t", "%\(first)", "-P", "-F", "#{pane_id}", "/bin/sh"])
            .trimmingCharacters(in: .whitespacesAndNewlines)
        let split = try XCTUnwrap(Int(pane.dropFirst()))
        expectedPanes += 1
        try await app.wait { app.workspace.current?.tabs.contains { app.target($0) == "%\(split)" } == true }
        let splitTab = try XCTUnwrap(app.workspace.current?.tabs.first { app.target($0) == "%\(split)" })
        app.workspace.selectSurface(splitTab.id)
        let splitPath = try await changeDirectory(of: split, to: "split pane")
        try await createTab(from: split, expecting: splitPath)
        let got28 = try await currentPath(of: first)
        XCTAssertEqual(try got28, firstPath)

        if reconnect {
            app.workspace.selectSurface(splitTab.id)
            let host = try XCTUnwrap(app.workspace.hosts.terminals[splitTab.id]).host
            app.runtime.hosts.disconnect(host)
            try await app.wait { app.runtime.hosts.reconnect.state(for: splitTab.id) != nil }
            app.runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: splitTab.id)
            try await TestSupport.eventually(timeout: .seconds(30)) {
                app.runtime.hosts.reconnect.state(for: splitTab.id) == nil
            }
            XCTAssertEqual(app.workspace.activeTab.flatMap(app.target), "%\(split)")
            try await createTab(from: split, expecting: splitPath)
        }
    }

    /// SSH recovery keeps a remote multiplexer's tabs: the same tab ids come back under the new link and
    /// no server pane is retired (helper route of the parked SSHConnectionLifetimeTests
    /// .testNativeSurfaceTransferPreservesRelayAndRetiresOnlyOwnedChannels).
    func testRecoveryKeepsRemoteTmuxTabsAndServerPanes() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        _ = try await app.server(["new-window", "-d", "/bin/sh"])
        _ = try await connect(app, server: server, surface: XCTUnwrap(app.workspace.activeSurfaceID))
        try await app.attach(); try await app.ready()
        let space = try XCTUnwrap(app.workspace.current)
        let tabs = Set(space.tabs.map(\.id)), tab = try XCTUnwrap(space.tabs.first?.id)
        let panes = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        let host = try XCTUnwrap(app.workspace.hosts.terminals[tab]?.host)
        app.runtime.hosts.disconnect(host)
        try await app.wait { app.runtime.hosts.reconnect.state(for: tab) != nil }
        app.runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: tab)
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: "spaces: \(app.workspace.spaces.map { ($0.structured, $0.tabs.map(\.id)) })") {
            app.runtime.hosts.reconnect.state(for: tab) == nil && app.workspace.spaces.contains { $0.id == space.id && Set($0.tabs.map(\.id)) == tabs }
        }
        let got18 = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        XCTAssertEqual(try got18, panes, "Recovery retires no server pane")
    }

    func testDisconnectDuringReplacementShellStartupCanRetry() async throws {
        try await replacementShellStartup(interruption: .disconnect)
    }

    func testPermissionRevocationDuringReplacementShellStartupCanRetry() async throws {
        try await replacementShellStartup(interruption: .permissions)
    }

    private enum StartupInterruption { case disconnect, permissions }

    private func replacementShellStartup(interruption: StartupInterruption) async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        // A host on UDP, whose replacement goes on while its launcher is stopped (UDP is chosen per host).
        let server = try await SSHTestServer(grant: .init(helperEnabled: true, features: [.statistics, .udp])); defer { await AppReplay.retire { await server.stop() } }
        let surface = try XCTUnwrap(app.workspace.activeSurfaceID)
        let initial = try await connect(app, server: server, surface: surface)
        let launcher = try XCTUnwrap(initial.launch.origin)
        let host = try XCTUnwrap(app.workspace.hosts.terminals[surface]).host
        app.runtime.hosts.disconnect(host)
        try await app.wait { app.runtime.hosts.reconnect.state(for: surface) != nil }
        let disconnectedAt = app.runtime.hosts.reconnect.state(for: surface)?.disconnectedAt
        let got19 = await System.signal(launcher.pid, SIGSTOP)
        XCTAssertEqual(got19, 0)
        defer { await AppReplay.retire { if launcher.alive { await System.signal(launcher.pid, SIGCONT) } } }
        app.runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: surface)
        try await TestSupport.eventually(timeout: .seconds(30)) {
            app.workspace.hosts.terminals[surface]?.generation != initial.launch.connectionID.rawValue
        }
        let replacement = try XCTUnwrap(app.workspace.hosts.terminals[surface]).generation
        XCTAssertEqual(app.runtime.hosts.reconnect.state(for: surface)?.reconnecting, true)
        XCTAssertEqual(app.runtime.hosts.reconnect.state(for: surface)?.attempts, 1)
        XCTAssertEqual(app.runtime.hosts.reconnect.state(for: surface)?.disconnectedAt, disconnectedAt)
        XCTAssertNil(app.runtime.ssh.links[SSHConnectionID(replacement)]?.shellPID)
        if interruption == .permissions { app.runtime.ssh.permissions.save(.init(profile: .ordinary), for: initial.scope) }
        if interruption != .disconnect {
            try await TestSupport.eventually(timeout: .seconds(20)) {
                app.runtime.hosts.reconnect.state(for: surface)?.error?.contains("shell did not start") == true
            }
        } else { app.runtime.hosts.disconnect(host) }
        try await app.wait { app.runtime.hosts.reconnect.state(for: surface)?.reconnecting == false }
        XCTAssertEqual(app.runtime.hosts.reconnect.state(for: surface)?.attempts, 1)
        XCTAssertEqual(app.runtime.hosts.reconnect.state(for: surface)?.disconnectedAt, disconnectedAt)
        XCTAssertTrue(app.runtime.hosts.reconnect.contains(replacement))
        if interruption == .permissions { app.runtime.ssh.permissions.save(initial.grant, for: initial.scope) }
        // SIGSTOP lets the outer zsh reclaim the PTY. Foreground the test job
        // through the terminal directly; normal app input is correctly blocked here.
        let native = try XCTUnwrap(app.runtime.views[surface]?.surface)
        native.text("fg")
        var enter = TerminalKey(action: .press, keycode: 36, mods: [])
        _ = native.key(enter)
        enter.action = .release
        _ = native.key(enter)
        app.runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: surface)
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: "Retry after startup cancellation: \(app.runtime.hosts.reconnect.state(for: surface)?.error ?? "pending"); screen=\(app.runtime.views[surface].map { TerminalTestSupport.screen(terminal: $0) } ?? "missing"); launcherAlive=\(launcher.alive)") {
            app.runtime.hosts.reconnect.state(for: surface) == nil
        }
        let receipt = server.root.appendingPathComponent("startup-cancel-retry")
        let recovered = try XCTUnwrap(app.runtime.views[surface])
        TerminalTestSupport.send("printf ready > " + ShellQuoting.quote(receipt.path), to: recovered)
        try await TestSupport.eventually(diagnostic:
            "Input after startup retry: parked=\(recovered.inputParked) foreground=\(recovered.foregroundPID) currentView=\(app.runtime.views[surface] === recovered) reconnect=\(String(describing: app.runtime.hosts.reconnect.state(for: surface))) shells=\(app.runtime.ssh.links.values.map { "\($0.launch.tabID):\(String(describing: $0.shellPID))" })\n\(TerminalTestSupport.screen(terminal: recovered))") {
            (try? String(decoding: await System.read(receipt), as: UTF8.self)) == "ready"
        }
    }

    func testInputImmediatelyAfterShellRecoveryReachesRemoteShell() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(grant: .init(profile: .statistics)); defer { await AppReplay.retire { await server.stop() } }
        let surface = try XCTUnwrap(app.workspace.activeSurfaceID)
        _ = try await connect(app, server: server, surface: surface)
        let host = try XCTUnwrap(app.workspace.hosts.terminals[surface]).host
        let terminal = try XCTUnwrap(app.runtime.views[surface])
        for attempt in 0..<5 {
            app.runtime.hosts.disconnect(host)
            try await app.wait { app.runtime.hosts.reconnect.state(for: surface) != nil }
            app.runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: surface)
            let deadline = ContinuousClock.now.advanced(by: .seconds(30))
            while app.runtime.hosts.reconnect.state(for: surface) != nil && ContinuousClock.now < deadline {
                try await Task.sleep(for: .milliseconds(1))
            }
            XCTAssertNil(app.runtime.hosts.reconnect.state(for: surface))
            let receipt = server.root.appendingPathComponent("immediate-recovery-\(attempt)")
            TerminalTestSupport.send("printf ready > " + ShellQuoting.quote(receipt.path), to: terminal)
            try await TestSupport.eventually(timeout: .seconds(5), diagnostic: "Input after reconnect was lost on attempt \(attempt)") {
                (try? String(decoding: await System.read(receipt), as: UTF8.self)) == "ready"
            }
        }
    }

    /// A network loss over SSH (the server's side of the connection gone, no shell exit, no Disconnect) keeps the host: its
    /// tab stays, offline, for a reconnect, and Reconnect brings the shell back in the same view (spec "Server over server", "helper interfaces";
    /// replaces 0.1.9's launcher receipt `exit-status`, SSHCoordinator.swift:370 there).
    func testANetworkLossOverSSHKeepsTheHostOfflineAndReconnectBringsTheShellBack() async throws {
        try await networkLoss(automatic: false)
    }

    /// With automatic reconnect on, a network loss over SSH logs back in by itself (0.1.9 SSHCoordinator.swift:390
    /// `reconnect.lost`).
    func testANetworkLossOverSSHReconnectsByItselfWhenAutomaticReconnectIsOn() async throws {
        try await networkLoss(automatic: true)
    }

    /// Over UDP a network loss (the host's UDP helper silent for a while) ends nothing: the same session goes on and input
    /// reaches its shell once packets flow again (spec "Server over server", net loss keeps all).
    func testANetworkLossOverUDPKeepsTheSessionAndItsInputGoesOn() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        // UDP is the user's choice per host: this host's grant has it.
        let server = try await SSHTestServer(grant: .init(helperEnabled: true, features: [.statistics, .udp])); defer { await AppReplay.retire { await server.stop() } }
        let surface = try XCTUnwrap(app.workspace.activeSurfaceID)
        let link = try await connect(app, server: server, surface: surface)
        let view = try XCTUnwrap(app.runtime.views[surface])
        try await server.silenceUDP(for: .seconds(5))
        let receipt = server.root.appendingPathComponent("after-udp-loss")
        TerminalTestSupport.send("printf ready > " + ShellQuoting.quote(receipt.path), to: view)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: TerminalTestSupport.screen(terminal: view)) {
            (try? String(decoding: await System.read(receipt), as: UTF8.self)) == "ready"
        }
        XCTAssertEqual(app.runtime.link(of: surface)?.launch.connectionID, link.launch.connectionID, "The same session")
        XCTAssertNil(app.runtime.hosts.reconnect.state(for: surface))
        XCTAssertNil(TerminalTestSupport.screen(terminal: view).range(of: "LOCAL_EXIT_[0-9]", options: .regularExpression), "The login never ended")
    }

    private func networkLoss(automatic: Bool) async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        // Without UDP the login's own SSH connection carries the session.
        let server = try await SSHTestServer(grant: .init(helperEnabled: true, features: [.statistics]))
        defer { await AppReplay.retire { await server.stop() } }
        let surface = try XCTUnwrap(app.workspace.activeSurfaceID)
        let link = try await connect(app, server: server, surface: surface)
        let host = try XCTUnwrap(app.workspace.hosts.terminals[surface]).host
        let view = try XCTUnwrap(app.runtime.views[surface])
        TerminalTestSupport.send("printf 'BEFORE_%s\\n' LOSS", to: view)
        try await app.wait { TerminalTestSupport.screen(terminal: view).contains("BEFORE_LOSS") }
        app.runtime.hosts.reconnect.automatic = automatic
        try await server.cut()
        if !automatic {
            try await TestSupport.eventually(timeout: .seconds(30), diagnostic: TerminalTestSupport.screen(terminal: view)) {
                app.runtime.hosts.reconnect.state(for: surface) != nil
            }
            XCTAssertTrue(app.workspace.allSurfaceIDs.contains(surface), "The tab stays")
            XCTAssertTrue(app.runtime.views[surface] === view)
            app.runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: surface)
        }
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: app.runtime.hosts.reconnect.state(for: surface)?.error ?? "Reconnect pending") {
            app.runtime.link(of: surface)?.launch.connectionID != link.launch.connectionID
                && app.runtime.hosts.reconnect.state(for: surface) == nil && TerminalTestSupport.loggedIn(app.runtime, surface)
        }
        XCTAssertNil(TerminalTestSupport.screen(terminal: view).range(of: "LOCAL_EXIT_[0-9]", options: .regularExpression), "A network loss is not a shell exit")
        XCTAssertTrue(app.runtime.views[surface] === view)
        XCTAssertTrue(TerminalTestSupport.screen(terminal: view).contains("BEFORE_LOSS"))
        TerminalTestSupport.send("printf 'AFTER_%s\\n' LOSS", to: view)
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: TerminalTestSupport.screen(terminal: view)) {
            TerminalTestSupport.screen(terminal: view).contains("AFTER_LOSS")
        }
        guard automatic else { return }
        // The login it reconnected through is lost too, once that attempt ended (a loss during one is its own, 0.1.9
        // SSHReconnect.lost): again by itself.
        try await app.wait { app.runtime.hosts.reconnect.logs[host] == nil }
        let reconnected = try XCTUnwrap(app.runtime.link(of: surface)?.launch.connectionID)
        try await server.cut()
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: app.runtime.hosts.reconnect.state(for: surface)?.error ?? "Reconnect pending") {
            app.runtime.link(of: surface).map { $0.launch.connectionID != reconnected } == true
                && app.runtime.hosts.reconnect.state(for: surface) == nil && TerminalTestSupport.loggedIn(app.runtime, surface)
        }
        TerminalTestSupport.send("printf 'AGAIN_%s\\n' LOSS", to: view)
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: TerminalTestSupport.screen(terminal: view)) {
            TerminalTestSupport.screen(terminal: view).contains("AGAIN_LOSS")
        }
    }

    func testShellRecoveryPreservesSurfacesAndHealthyConnectionsAcrossSpaces() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(grant: .init(profile: .statistics)); defer { await AppReplay.retire { await server.stop() } }
        let first = try XCTUnwrap(app.workspace.activeSurfaceID)
        let a = try await connect(app, server: server, surface: first)
        app.workspace.newLocalSpace()
        let second = try XCTUnwrap(app.workspace.activeSurfaceID)
        let b = try await connect(app, server: server, surface: second)
        let host = try XCTUnwrap(app.workspace.hosts.terminals[first]).host
        let surfaces = app.workspace.allSurfaceIDs, spaces = app.workspace.spaces.map(\.id)
        let selected = app.workspace.selectedSpace
        let view = try XCTUnwrap(app.runtime.views[first])
        TerminalTestSupport.send("printf 'HISTORY_%s\\n' BEFORE", to: view)
        try await app.wait { TerminalTestSupport.screen(terminal: view).contains("HISTORY_BEFORE") }
        // Drop one private master. The same host still has a healthy login.
        let master = try XCTUnwrap(a.launch.controlMaster)
        _ = try await SSHCommand.run(executable: master.executable, arguments: master.controlArguments("exit"))
        try await app.wait { app.runtime.hosts.reconnect.state(for: first) != nil }
        XCTAssertNil(app.runtime.hosts.reconnect.state(for: second))
        XCTAssertNotNil(app.runtime.ssh.links[b.launch.connectionID])
        let recipe = try XCTUnwrap(app.runtime.hosts.reconnect.recipes[a.launch.connectionID])
        var wrongAccount = recipe
        wrongAccount.accountUID = (try XCTUnwrap(recipe.accountUID)) &+ 1
        app.runtime.hosts.reconnect.retain(wrongAccount)
        app.runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: first)
        try await TestSupport.eventually(timeout: .seconds(30)) { app.runtime.hosts.reconnect.state(for: first)?.error != nil }
        XCTAssertEqual(app.workspace.hosts.terminals[first]?.generation, a.launch.connectionID.rawValue, "An account mismatch must not transfer any retained surfaces")
        XCTAssertNotNil(app.runtime.ssh.links[b.launch.connectionID])
        app.runtime.hosts.reconnect.retain(recipe)
        for _ in 0..<5 { app.runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: first) }
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: "Shell retry: \(app.runtime.hosts.reconnect.state(for: first)?.error ?? "pending")") {
            app.runtime.link(of: first)?.launch.connectionID != a.launch.connectionID && TerminalTestSupport.loggedIn(app.runtime, first)
        }
        XCTAssertEqual(app.workspace.allSurfaceIDs, surfaces)
        XCTAssertEqual(app.workspace.spaces.map(\.id), spaces)
        XCTAssertEqual(app.workspace.selectedSpace, selected)
        XCTAssertTrue(app.runtime.views[first] === view)
        XCTAssertNotNil(app.runtime.ssh.links[b.launch.connectionID])
        XCTAssertTrue(TerminalTestSupport.screen(terminal: view).contains("HISTORY_BEFORE"))
        XCTAssertFalse(TerminalTestSupport.screen(terminal: view).contains("LOCAL_EXIT_255"))
        app.runtime.hosts.disconnect(host)
        try await app.wait { app.runtime.hosts.reconnect.state(for: first) != nil && app.runtime.hosts.reconnect.state(for: second) != nil }
        app.runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: second)
        try await TestSupport.eventually(timeout: .seconds(40)) {
            app.runtime.hosts.reconnect.state(for: first) == nil && app.runtime.hosts.reconnect.state(for: second) == nil
        }
        XCTAssertEqual(app.workspace.allSurfaceIDs, surfaces)
        XCTAssertEqual(app.workspace.selectedSpace, selected)
        for (index, surface) in [first, second].enumerated() {
            try await TestSupport.eventually(timeout: .seconds(15)) {
                TerminalTestSupport.loggedIn(app.runtime, surface)
            }
            let terminal = try XCTUnwrap(app.runtime.views[surface])
            TerminalTestSupport.send("printf 'RECONNECTED_\(index)_%s\\n' READY", to: terminal)
            try await TestSupport.eventually(timeout: .seconds(15), diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
                TerminalTestSupport.screen(terminal: terminal).contains("RECONNECTED_\(index)_READY")
            }
            XCTAssertFalse(TerminalTestSupport.screen(terminal: terminal).contains("SSH login origin could not be verified"))
        }
    }
    func testDisconnectedShellClosesWithoutConfirmationButOtherCommandsRemainProtected() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(grant: .init(profile: .statistics)); defer { await AppReplay.retire { await server.stop() } }
        let source = try XCTUnwrap(app.workspace.activeSurfaceID)
        _ = try await connect(app, server: server, surface: source)
        let host = try XCTUnwrap(app.workspace.hosts.terminals[source]).host
        app.runtime.hosts.disconnect(host)
        try await app.wait { app.runtime.hosts.reconnect.state(for: source) != nil }
        XCTAssertFalse(app.controller.needsCloseConfirmation([source]))
        XCTAssertFalse(app.controller.needsCloseConfirmation([source], detaching: true))
        app.workspace.newLocalSpace()
        let local = try XCTUnwrap(app.workspace.activeSurfaceID)
        try await app.wait { app.runtime.views[local]?.surface != nil }
        let terminal = try XCTUnwrap(app.runtime.views[local])
        TerminalTestSupport.send("sleep 60", to: terminal)
        try await app.wait { app.controller.needsCloseConfirmation([local]) }
        XCTAssertTrue(app.controller.needsCloseConfirmation([source, local], detaching: true))
        app.controller.closeTab(source)
        XCTAssertFalse(app.workspace.allTabIDs.contains(source))
        XCTAssertTrue(app.workspace.allTabIDs.contains(local))
    }

    func testExitAndControlDReturnToAnEditableLocalShell() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(grant: .init(profile: .statistics)); defer { await AppReplay.retire { await server.stop() } }
        let surface = try XCTUnwrap(app.workspace.activeSurfaceID)
        for controlD in [false, true] {
            _ = try await connect(app, server: server, surface: surface)
            let terminal = try XCTUnwrap(app.runtime.views[surface])
            TerminalTestSupport.send("printf 'REMOTE_READY_%s\\n' \(controlD ? "EOF" : "EXIT")", to: terminal)
            try await app.wait { TerminalTestSupport.screen(terminal: terminal).contains("REMOTE_READY_" + (controlD ? "EOF" : "EXIT")) }
            if controlD { TerminalTestSupport.key(2, "d", terminal, modifiers: .control) }
            else { TerminalTestSupport.send("exit", to: terminal) }
            try await TestSupport.eventually(timeout: .seconds(15), diagnostic: "controlD=\(controlD) " + TerminalTestSupport.screen(terminal: terminal)) { app.workspace.hosts.terminals[surface] == nil }
            XCTAssertNil(app.runtime.hosts.reconnect.state(for: surface))
            XCTAssertTrue(app.runtime.views[surface] === terminal)
            let marker = controlD ? "LOCAL_AFTER_EOF" : "LOCAL_AFTER_EXIT"
            TerminalTestSupport.send("printf '\(marker)_%s\\n' OK", to: terminal)
            try await app.wait { TerminalTestSupport.screen(terminal: terminal).contains(marker + "_OK") }
        }
    }

    func testAuthenticatedExit255ReturnsToLocalShellWithoutReconnect() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(grant: .init(profile: .statistics)); defer { await AppReplay.retire { await server.stop() } }
        let surface = try XCTUnwrap(app.workspace.activeSurfaceID)
        _ = try await connect(app, server: server, surface: surface)
        let terminal = try XCTUnwrap(app.runtime.views[surface])
        TerminalTestSupport.send("exit 255", to: terminal)
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
            TerminalTestSupport.screen(terminal: terminal).contains("LOCAL_EXIT_255") && app.workspace.hosts.terminals[surface] == nil
        }
        XCTAssertNil(app.runtime.hosts.reconnect.state(for: surface))
    }
    func testRepeatedDetachFreshSSHAttachAndReconnectKeepDetachedAndVisibleDisjoint() async throws {
        let app = try await TmuxWalkthrough(autoClose: true); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        let processes = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        for cycle in 0..<3 {
            if cycle > 0 { app.workspace.newLocalSpace() }
            let origin = try XCTUnwrap(app.workspace.activeSurfaceID)
            _ = try await connect(app, server: server, surface: origin)
            let terminal = try XCTUnwrap(app.runtime.views[origin])
            TerminalTestSupport.send("\(ShellQuoting.quote(TestSupport.tool("tmux"))) -u -L \(app.socket) -CC attach -t edge", to: terminal)
            try await app.wait { app.workspace.current?.structured == true && app.workspace.current?.tabs.allSatisfy { !$0.isConnecting } == true }
            let tab = try XCTUnwrap(app.workspace.activeTab)
            let host = try XCTUnwrap(app.workspace.hosts.terminals[tab.id]).host
            XCTAssertTrue(app.workspace.detached.isEmpty, "Fresh attachment must retire the old detached entry (cycle \(cycle))")
            for _ in 0..<2 {
                app.runtime.hosts.disconnect(host)
                try await app.wait { app.runtime.hosts.reconnect.state(for: tab.id) != nil }
                app.runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: tab.id)
                try await TestSupport.eventually(timeout: .seconds(30)) { app.runtime.hosts.reconnect.state(for: tab.id) == nil }
                XCTAssertEqual(app.workspace.spaces.filter { $0.structured }.count, 1)
                XCTAssertTrue(app.workspace.detached.isEmpty)
            }
            app.workspace.detachSpace(try XCTUnwrap(app.workspace.current).id)
            try await app.wait { !app.workspace.spaces.contains(where: \.structured) }
            XCTAssertEqual(app.workspace.detached.count, 1)
            XCTAssertTrue(app.workspace.spaces.allSatisfy { !$0.shows("tmux") })
            let got20 = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
            XCTAssertEqual(try got20, processes)
        }
    }

    func testTypingInRemainingRemoteSpaceAfterDetachingShownSpace() async throws {
        try await typingAfterDetachingRemoteSpace(shown: true)
    }

    func testTypingInRemainingRemoteSpaceAfterDetachingBackgroundSpace() async throws {
        try await typingAfterDetachingRemoteSpace(shown: false)
    }

    /// Two tmux spaces of one server over SSH; the sidebar's Detach of one leaves typing in the other working, also
    /// after the detached one is restored. Seen: every keystroke there failed with "Invalid or missing input
    /// subscription" (two input windows of one terminal on the helper connection) until reconnect.
    private func typingAfterDetachingRemoteSpace(shown: Bool) async throws {
        let app = try await TmuxWalkthrough(autoClose: true); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        let origin = try XCTUnwrap(app.workspace.activeSurfaceID)
        _ = try await connect(app, server: server, surface: origin)
        let login = try XCTUnwrap(app.runtime.views[origin])
        TerminalTestSupport.send("\(ShellQuoting.quote(TestSupport.tool("tmux"))) -u -L \(app.socket) -CC attach -t edge", to: login)
        try await app.wait { app.workspace.current?.structured == true && app.workspace.current?.tabs.allSatisfy { !$0.isConnecting } == true }
        let first = try XCTUnwrap(app.workspace.current)
        let host = try XCTUnwrap(app.workspace.activeTab.flatMap { app.workspace.hosts.terminals[$0.id] }).host
        try await PresentationTestSupport.chooseNewSpace("New tmux space", in: app.workspace, host: host)
        try await app.wait {
            app.workspace.spaces.filter { $0.structured }.count == 2 && app.workspace.current?.id != first.id
                && app.workspace.activeTab?.isConnecting == false
        }
        let second = try XCTUnwrap(app.workspace.current)
        let typed = { (space: UUID, marker: String) async throws in
            app.workspace.selectSpace(space)
            try await app.wait { app.workspace.current?.id == space && app.workspace.activeTab?.isConnecting == false }
            let tab = try XCTUnwrap(app.workspace.activeTab?.id)
            try await app.wait { app.runtime.views[tab] != nil }
            let view = try XCTUnwrap(app.runtime.views[tab])
            TerminalTestSupport.send("printf 'TYPED_%s\\n' \(marker)", to: view)
            try await app.wait {
                TerminalTestSupport.screen(terminal: view).contains("TYPED_\(marker)")
                    || app.runtime.helpers.values.contains { $0.error != nil }
            }
            for helper in app.runtime.helpers.values { XCTAssertNil(helper.error, "\(marker): \(helper.endpoint)") }
            XCTAssertTrue(TerminalTestSupport.screen(terminal: view).contains("TYPED_\(marker)"), marker)
        }
        try await typed(first.id, "FIRST")
        try await typed(second.id, "BEFORE")
        app.workspace.selectSpace(shown ? first.id : second.id)
        app.workspace.detachSpace(first.id)
        try await app.wait { !app.workspace.spaces.contains { $0.id == first.id } && app.workspace.detached.count == 1 }
        try await typed(second.id, "AFTER")
        app.workspace.restoreDetached(Set(app.workspace.detached.map(\.id)))
        try await app.wait { app.workspace.spaces.filter { $0.structured }.count == 2 && app.workspace.detached.isEmpty }
        try await typed(second.id, "RESTORED")
        let restored = try XCTUnwrap(app.workspace.spaces.first { $0.structured && $0.id != second.id })
        try await typed(restored.id, "BACK")
    }

    func testClosingSpaceWithAGoneTabDetachesItWithoutHiddenView() async throws {
        let (app, server, missing, retained) = try await relaunchWithMissingPane(); defer { await AppReplay.retire { await app.close(); await server.stop() } }
        let panes = try await app.server(["list-panes", "-a", "-F", "#{pane_id}"])
        let space = try XCTUnwrap(app.workspace.spaces.first { $0.tabs.contains { $0.id == retained.id } })
        app.controller.closeSpace(space.id)
        try await app.wait { !app.workspace.spaces.contains { $0.id == space.id } && app.workspace.detached.count == 1 }
        try await app.wait { await (try? app.controlClients()) == 0 }
        let got21 = try await app.server(["list-panes", "-a", "-F", "#{pane_id}"])
        XCTAssertEqual(try got21, panes, "Closing a saved view must not reach the server")
        XCTAssertFalse(app.workspace.allSurfaceIDs.contains(missing.id))
        try await newWindowAddsNoSpace(app)
    }

    /// Closing a gone tab (its pane was closed on the server while the app was away) closes it here only: its old id
    /// must not reach the server, where it could name a live pane now.
    func testClosingAGoneTabKillsNothing() async throws {
        let (app, server, missing, retained) = try await relaunchWithMissingPane(); defer { await AppReplay.retire { await app.close(); await server.stop() } }
        let panes = try await app.server(["list-panes", "-a", "-F", "#{pane_id}"])
        app.controller.closeTab(missing.id)
        try await app.wait { !app.workspace.allSurfaceIDs.contains(missing.id) }
        try await app.wait { app.runtime.helpers.values.allSatisfy { $0.operations == 0 } }
        let got201 = try await app.server(["list-panes", "-a", "-F", "#{pane_id}"])
        XCTAssertEqual(got201, panes, "The gone pane's old id must not kill a live pane")
        XCTAssertTrue(app.workspace.spaces.contains { $0.structured && $0.tabs.contains { $0.id == retained.id } })
        XCTAssertEqual(app.visiblePanes.count, Set(app.visiblePanes).count)
        try await newWindowAddsNoSpace(app)
    }

    /// The user's sequence: a relaunch restore finds a pane gone, its tab is closed, the session is attached
    /// again by typing in a new SSH tab, and a new tab there (Cmd+T) is a tab only: never also a space, not for a frame.
    func testTypedAttachAfterAGoneTabNewTabAddsNoSpace() async throws {
        let (app, server, missing, _) = try await relaunchWithMissingPane(); defer { await AppReplay.retire { await app.close(); await server.stop() } }
        let panes = try await app.server(["list-panes", "-a", "-F", "#{pane_id}"])
        app.controller.closeTab(missing.id)
        try await app.wait { app.runtime.helpers.values.allSatisfy { $0.operations == 0 && $0.error == nil } }
        let got24 = try await app.server(["list-panes", "-a", "-F", "#{pane_id}"])
        XCTAssertEqual(try got24, panes)
        app.workspace.newLocalSpace()
        let origin = try XCTUnwrap(app.workspace.activeSurfaceID)
        _ = try await connect(app, server: server, surface: origin)
        let terminal = try XCTUnwrap(app.runtime.views[origin])
        TerminalTestSupport.send("\(ShellQuoting.quote(TestSupport.tool("tmux"))) -u -L \(app.socket) -CC attach -t edge", to: terminal)
        try await app.wait { app.workspace.current?.structured == true && app.workspace.current?.tabs.allSatisfy { !$0.isConnecting } == true }
        try await app.ready()
        let attached = try XCTUnwrap(app.workspace.current)
        let spaces = app.workspace.spaces.map(\.id)
        var seen: [[UUID]] = []
        let sampler = Task { @MainActor in
            while !Task.isCancelled {
                let ids = app.workspace.spaces.map(\.id)
                if seen.last != ids { seen.append(ids) }
                try? await Task.sleep(for: .milliseconds(5))
            }
        }
        app.workspace.newTab()
        try await app.wait { (app.workspace.spaces.first { $0.id == attached.id }?.windows.count ?? 0) > attached.windows.count }
        try await app.ready()
        try await Task.sleep(for: .seconds(1))
        sampler.cancel()
        XCTAssertEqual(app.workspace.spaces.map(\.id), spaces, "The new tab must not add a space")
        XCTAssertEqual(seen.filter { $0 != spaces }, [], "No frame may show another space")
    }

    /// A relaunch restore whose server closed a pane meanwhile: one reconnect brings back what the server has, and the
    /// missing pane's tab stays where it was, gone: a window of its own with no server node, no terminal, read-only,
    /// its strip saying so with Close tab and no Reconnect. Nothing on the server changes.
    func testRelaunchReconnectKeepsAGoneTabReadOnly() async throws {
        let (app, server, missing, retained) = try await relaunchWithMissingPane(); defer { await AppReplay.retire { await app.close(); await server.stop() } }
        let panes = try await app.server(["list-panes", "-a", "-F", "#{pane_id}"])
        let controller = app.runtime.hosts.reconnect
        let space = try XCTUnwrap(app.workspace.spaces.first { $0.tabs.contains { $0.id == missing.id } })
        XCTAssertTrue(space.tabs.contains { $0.id == retained.id }, "The gone tab stays in its space")
        let window = try XCTUnwrap(space.containers.first { $0.terminals.contains { $0.id == missing.id } })
        XCTAssertTrue(window.gone)
        XCTAssertNil(window.terminals.first { $0.id == missing.id }?.terminal)
        XCTAssertNil(controller.state(for: missing.id))
        let state = try XCTUnwrap(controller.presentationState(for: missing.id))
        XCTAssertTrue(state.gone)
        let presentation = SSHReconnectControl.Presentation(state: state, hostName: "Fixture")
        XCTAssertEqual(presentation.label, "no longer on Fixture")
        XCTAssertFalse(presentation.offersReconnect)
        XCTAssertEqual(presentation.detailTitle, "Close tab")
        let view = try XCTUnwrap(app.runtime.views[missing.id])
        XCTAssertTrue(view.inputParked, "A gone tab takes no input")
        let got202 = try await app.server(["list-panes", "-a", "-F", "#{pane_id}"])
        XCTAssertEqual(got202, panes)
        let shown = Set(app.workspace.spaces.filter(\.structured).flatMap(\.tabs).filter { !$0.isGone }.compactMap(app.target))
        XCTAssertEqual(shown, Set(panes.split(separator: "\n").map(String.init)), "Every pane the server has is shown")
        XCTAssertEqual(app.visiblePanes.count, Set(app.visiblePanes).count)
        try await newWindowAddsNoSpace(app)
        XCTAssertTrue(app.workspace.isGone(missing.id), "A later topology keeps the gone tab")
    }

    /// A dropped connection while a pane of one space and every window of another were closed on the server: one
    /// reconnect restores what the server has and keeps the rest, gone: the pane's tab in its space, the other space
    /// whole, both showing what they showed, read-only. Closing them changes nothing on the server.
    func testLiveDropReconnectKeepsGoneTabsAndSpaces() async throws {
        let app = try await TmuxWalkthrough(autoClose: true); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        app.controller.settings.values.hideSingleSpace = false
        _ = try await app.server(["split-window", "-h", "-t", "edge"])
        _ = try await connect(app, server: server, surface: XCTUnwrap(app.workspace.activeSurfaceID))
        try await app.attach(); try await app.ready()
        try await app.wait { app.workspace.current?.tabs.count == 2 && app.workspace.current?.tabs.allSatisfy { !$0.isConnecting } == true }
        let kept = try XCTUnwrap(app.workspace.current)
        let missing = kept.tabs[0], retained = kept.tabs[1]
        let missingPane = try XCTUnwrap(app.target(missing))
        let missingView = try XCTUnwrap(app.runtime.views[missing.id])
        TerminalTestSupport.send("printf 'BEFORE_%s\\n' GONE", to: missingView)
        try await app.wait { TerminalTestSupport.screen(terminal: missingView).contains("BEFORE_GONE") }
        app.workspace.newSpace()
        try await app.wait { app.workspace.current?.id != kept.id && app.workspace.activeTab?.isConnecting == false }
        let gone = try XCTUnwrap(app.workspace.current)
        let windows = gone.windows.compactMap(app.target)
        XCTAssertFalse(windows.isEmpty)
        let host = try XCTUnwrap(app.workspace.hosts.terminals[retained.id]).host
        app.runtime.hosts.disconnect(host)
        try await app.wait { app.runtime.hosts.reconnect.state(for: retained.id) != nil }
        _ = try await app.server(["kill-pane", "-t", missingPane])
        for window in windows { _ = try await app.server(["kill-window", "-t", window]) }
        let panes = try await app.server(["list-panes", "-a", "-F", "#{pane_id}"])
        let controller = app.runtime.hosts.reconnect
        controller.reconnect(hostID: host, sourceSurfaceID: retained.id)
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: controller.state(for: retained.id)?.error ?? "Reconnect pending") {
            controller.state(for: retained.id) == nil
        }
        try await app.wait {
            app.workspace.spaces.flatMap(\.tabs).allSatisfy { !$0.isConnecting } && app.runtime.helpers.values.allSatisfy { $0.error == nil }
        }
        XCTAssertTrue(app.workspace.isGone(missing.id), "The pane's tab stays, gone")
        XCTAssertTrue(app.workspace.spaces.contains { $0.id == kept.id && $0.tabs.contains { $0.id == retained.id } })
        let goneSpace = try XCTUnwrap(app.workspace.spaces.first { $0.id == gone.id }, "The space whose windows all went stays")
        XCTAssertTrue(goneSpace.tabs.allSatisfy(\.isGone))
        XCTAssertNil(goneSpace.node)
        XCTAssertTrue(TerminalTestSupport.screen(terminal: missingView).contains("BEFORE_GONE"), "The gone tab still shows its output")
        XCTAssertTrue(missingView.inputParked)
        let got203 = try await app.server(["list-panes", "-a", "-F", "#{pane_id}"])
        XCTAssertEqual(got203, panes, "The reconnect must not close a live pane")
        let terminal = try XCTUnwrap(app.runtime.views[retained.id])
        TerminalTestSupport.send("printf 'KEPT_%s\\n' RUNNING", to: terminal)
        try await app.wait { TerminalTestSupport.screen(terminal: terminal).contains("KEPT_RUNNING") }
        // Closing them is local: nothing on the server changes.
        app.controller.closeSpace(gone.id)
        app.controller.closeTab(missing.id)
        try await app.wait { !app.workspace.spaces.contains { $0.id == gone.id } && !app.workspace.allSurfaceIDs.contains(missing.id) }
        try await app.wait { app.runtime.helpers.values.allSatisfy { $0.operations == 0 } }
        XCTAssertFalse(app.workspace.detached.contains { $0.id == gone.id }, "A space gone from the server is not listed as detached")
        let got204 = try await app.server(["list-panes", "-a", "-F", "#{pane_id}"])
        XCTAssertEqual(got204, panes)
    }

    /// A dropped connection to a server that kept everything: the first Reconnect restores every space, window and pane,
    /// including tabs made just before the drop, and marks none gone.
    func testReconnectAfterLiveDropRestoresEverySpaceAtOnce() async throws {
        let app = try await TmuxWalkthrough(autoClose: true); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        app.controller.settings.values.hideSingleSpace = false
        _ = try await app.server(["split-window", "-h", "-t", "edge"])
        _ = try await app.server(["new-window", "-d", "-t", "edge", "/bin/sh"])
        _ = try await connect(app, server: server, surface: XCTUnwrap(app.workspace.activeSurfaceID))
        try await app.attach(); try await app.ready()
        try await app.wait { app.workspace.current?.tabs.count == 3 && app.workspace.current?.tabs.allSatisfy { !$0.isConnecting } == true }
        let first = try XCTUnwrap(app.workspace.current)
        app.workspace.newSpace()
        try await app.wait { app.workspace.current?.id != first.id && app.workspace.activeTab?.isConnecting == false }
        app.workspace.newTab()
        try await app.wait { app.workspace.current?.tabs.count == 2 && app.workspace.activeTab?.isConnecting == false }
        try await app.wait { app.runtime.helpers.values.allSatisfy { $0.operations == 0 } }
        let tabs = Set(app.workspace.spaces.flatMap(\.tabs).map(\.id))
        let spaces = app.workspace.spaces.map(\.id)
        let retained = try XCTUnwrap(first.tabs.first)
        let host = try XCTUnwrap(app.workspace.hosts.terminals[retained.id]).host
        let panes = try await app.server(["list-panes", "-a", "-F", "#{pane_id}"])
        app.runtime.hosts.disconnect(host)
        try await app.wait { app.runtime.hosts.reconnect.state(for: retained.id) != nil }
        let controller = app.runtime.hosts.reconnect
        controller.reconnect(hostID: host, sourceSurfaceID: retained.id)
        try await TestSupport.eventually(timeout: .seconds(45), diagnostic: controller.state(for: retained.id)?.error ?? "Reconnect pending") {
            controller.state(for: retained.id) == nil || controller.state(for: retained.id)?.reconnecting == false
        }
        XCTAssertNil(controller.state(for: retained.id)?.error)
        try await app.wait {
            app.workspace.spaces.flatMap(\.tabs).allSatisfy { !$0.isConnecting }
                && app.runtime.helpers.values.allSatisfy { $0.error == nil }
        }
        XCTAssertEqual(app.workspace.spaces.map(\.id), spaces)
        XCTAssertEqual(Set(app.workspace.spaces.flatMap(\.tabs).map(\.id)), tabs)
        let after = try await app.server(["list-panes", "-a", "-F", "#{pane_id}"])
        XCTAssertEqual(after, panes)
    }

    /// A tmux space restored by a relaunch whose reconnect finds one of its panes gone: the session is attached
    /// again (its control client is live) and the space stays offline. Returns the missing pane's tab and a kept one.
    private func relaunchWithMissingPane() async throws -> (TmuxWalkthrough, SSHTestServer, TerminalTab, TerminalTab) {
        let app = try await TmuxWalkthrough()
        let server: SSHTestServer
        do { server = try await SSHTestServer() } catch { await app.close(); throw error }
        do { return try await relaunchWithMissingPane(app, server) } catch { await app.close(); await server.stop(); throw error }
    }

    private func relaunchWithMissingPane(_ app: TmuxWalkthrough, _ server: SSHTestServer) async throws -> (TmuxWalkthrough, SSHTestServer, TerminalTab, TerminalTab) {
        _ = try await app.server(["split-window", "-h", "-t", "edge"])
        _ = try await app.server(["new-window", "-d", "-t", "edge", "/bin/sh"])
        _ = try await connect(app, server: server, surface: XCTUnwrap(app.workspace.activeSurfaceID))
        try await app.attach(); try await app.ready()
        try await app.wait { app.workspace.current?.tabs.count == 3 && app.workspace.current?.tabs.allSatisfy { !$0.isConnecting } == true }
        let tabs = try XCTUnwrap(app.workspace.current).tabs
        let missing = tabs[0], retained = tabs[1]
        let missingPane = try XCTUnwrap(app.target(missing))
        let host = try XCTUnwrap(app.workspace.hosts.terminals[retained.id]?.host)
        let store = HostSessionStore(url: server.root.appendingPathComponent("host-session.json"))
        try store.save(runtime: app.runtime)
        app.window.contentView = nil
        await app.runtime.stop().value
        app.workspace.spaces = []
        _ = try await app.server(["kill-pane", "-t", missingPane])
        app.runtime.start(preferences: app.controller.settings.values)
        XCTAssertTrue(store.restore(runtime: app.runtime))
        app.window.contentView = NSHostingView(rootView: MainView(workspace: app.workspace, settings: app.controller.settings, controller: app.controller))
        try await app.wait { app.runtime.views[retained.id]?.window != nil }
        app.runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: retained.id)
        // One reconnect: what the server still has comes back, the missing pane's tab stays, gone.
        try await TestSupport.eventually(timeout: .seconds(45), diagnostic: app.runtime.hosts.reconnect.state(for: retained.id)?.error ?? "Reconnect pending") {
            app.runtime.hosts.reconnect.state(for: retained.id) == nil
        }
        try await app.wait {
            app.workspace.spaces.flatMap(\.tabs).allSatisfy { !$0.isConnecting } && app.runtime.helpers.values.allSatisfy { $0.error == nil }
        }
        let got25 = try await app.controlClients()
        XCTAssertEqual(try got25, 1, "The reconnect attaches the session again")
        // The tree that marks the missing pane's tab gone comes on its own time, after the reconnect ends: wait for it.
        try await app.wait { app.workspace.isGone(missing.id) }
        return (app, server, missing, retained)
    }

    /// A window made on the server later is never a new space.
    private func newWindowAddsNoSpace(_ app: TmuxWalkthrough) async throws {
        try await app.wait { app.runtime.helpers.values.allSatisfy { $0.operations == 0 } }
        let spaces = app.workspace.spaces.map(\.id)
        _ = try await app.server(["new-window", "-d", "/bin/sh"])
        try await Task.sleep(for: .seconds(2))
        XCTAssertEqual(app.workspace.spaces.map(\.id), spaces, "A window made on the server must not become a space")
    }

    func testOfflineTmuxPaneClosureNeverRecreatesCommandsAndAClosedPaneStaysGone() async throws {
        let app = try await TmuxWalkthrough(autoClose: true); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        _ = try await app.server(["split-window", "-h", "-t", "edge"])
        let origin = try XCTUnwrap(app.workspace.activeSurfaceID)
        _ = try await connect(app, server: server, surface: origin)
        let terminal = try XCTUnwrap(app.runtime.views[origin])
        TerminalTestSupport.send("\(ShellQuoting.quote(TestSupport.tool("tmux"))) -u -L \(app.socket) -CC attach -t edge", to: terminal)
        try await app.wait { app.workspace.current?.structured == true && app.workspace.current?.tabs.count == 2 }
        try await app.wait { app.workspace.current?.tabs.allSatisfy { !$0.isConnecting } == true }
        let tabs = try XCTUnwrap(app.workspace.current).tabs
        let removed = tabs[0], retained = tabs[1]
        let retainedPane = try XCTUnwrap(app.target(retained))
        let host = try XCTUnwrap(app.workspace.hosts.terminals[retained.id]).host
        let serverPanes = try await app.server(["list-panes", "-a", "-F", "#{pane_id}"])
        app.runtime.hosts.disconnect(host)
        try await app.wait { app.runtime.hosts.reconnect.state(for: retained.id) != nil }
        app.workspace.closeTab(removed.id, policy: .terminate)
        XCTAssertFalse(app.workspace.allSurfaceIDs.contains(removed.id))
        XCTAssertNil(app.runtime.views[removed.id])
        let view = try XCTUnwrap(app.runtime.views[retained.id])
        app.runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: retained.id)
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: app.runtime.hosts.reconnect.state(for: retained.id)?.error ?? "Reconnect pending") {
            app.runtime.hosts.reconnect.state(for: retained.id) == nil
        }
        XCTAssertFalse(app.workspace.allSurfaceIDs.contains(removed.id))
        XCTAssertTrue(app.runtime.views[retained.id] === view)
        let offlinePanes = try await app.server(["list-panes", "-a", "-F", "#{pane_id}"])
        XCTAssertEqual(offlinePanes, serverPanes, "Offline closure must not replay a kill-pane command")
        app.runtime.hosts.disconnect(host)
        try await app.wait { app.runtime.hosts.reconnect.state(for: retained.id) != nil }
        _ = try await app.server(["kill-pane", "-t", retainedPane])
        app.runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: retained.id)
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: app.runtime.hosts.reconnect.state(for: retained.id)?.error ?? "Reconnect pending") {
            app.runtime.hosts.reconnect.state(for: retained.id) == nil
        }
        // Its pane closed on the server: the tab stays, gone, with its view; nothing else on the server changes.
        XCTAssertTrue(app.workspace.isGone(retained.id))
        XCTAssertTrue(app.runtime.views[retained.id] === view)
        XCTAssertFalse(app.workspace.allSurfaceIDs.contains(removed.id))
        let left = serverPanes.split(separator: "\n").map(String.init).filter { $0 != retainedPane }
        let got205 = try await app.server(["list-panes", "-a", "-F", "#{pane_id}"])
        XCTAssertEqual(got205.split(separator: "\n").map(String.init), left)
    }

    func testBrokerOnlyFailureRetiresOldMasterBeforeResumingLauncher() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(grant: .init(helperEnabled: true, features: [.statistics])); defer { await AppReplay.retire { await server.stop() } }
        let surface = try XCTUnwrap(app.workspace.activeSurfaceID)
        let old = try await connect(app, server: server, surface: surface)
        let host = try XCTUnwrap(app.workspace.hosts.terminals[surface]).host
        try await SSHChatTestSupport.dropHelper(app.runtime.ssh, old.launch.connectionID, reason: "Broker test: helper channel closed")
        try await app.wait { app.runtime.hosts.reconnect.state(for: surface) != nil }
        let owner = try XCTUnwrap(old.launch.controlMaster, "The broker-only failure contract requires a surviving OpenSSH master")
        let master = try await SSHCommand.run(executable: owner.executable, arguments: owner.controlArguments("check"))
        XCTAssertEqual(master.status, 0, "Only the broker has disconnected")
        app.runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: surface)
        try await TestSupport.eventually(timeout: .seconds(30)) {
            app.runtime.ssh.links.values.contains { $0.launch.connectionID != old.launch.connectionID && $0.shellPID != nil }
        }
        let terminal = try XCTUnwrap(app.runtime.views[surface])
        try await app.wait { app.runtime.hosts.reconnect.state(for: surface) == nil && !terminal.inputParked }
        TerminalTestSupport.send("printf 'RECOVERED_%s\\n' BROKER", to: terminal)
        try await app.wait { TerminalTestSupport.screen(terminal: terminal).contains("RECOVERED_BROKER") }
        XCTAssertNil(app.runtime.hosts.reconnect.state(for: surface))
    }

    /// A repository of two commits and an uncommitted change in `repo`, made live with the real git; returns how the
    /// test writes another file there.
    private static func makeRepository(_ repo: URL, home: URL) throws -> (String, String) throws -> Void {
        func git(_ arguments: String...) throws {
            let process = Process()
            process.executableURL = URL(fileURLWithPath: "/usr/bin/git")
            process.arguments = ["-c", "user.name=Alex Rivera", "-c", "user.email=alex@example.com", "-c", "init.defaultBranch=main",
                                 "-c", "commit.gpgsign=false", "-C", repo.path] + arguments
            process.environment = ["PATH": "/usr/bin:/bin", "HOME": home.path, "GIT_CONFIG_NOSYSTEM": "1",
                                   "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_AUTHOR_DATE": "1760000000 +0000",
                                   "GIT_COMMITTER_DATE": "1760000000 +0000"]
            process.standardError = FileHandle.nullDevice
            XCTAssertEqual(try TestSupport.live(process).status, 0, "git " + arguments.joined(separator: " "))
        }
        func write(_ path: String, _ text: String) throws {
            _ = try AppReplay.live {
                try FileManager.default.createDirectory(at: repo, withIntermediateDirectories: true)
                try Data(text.utf8).write(to: repo.appendingPathComponent(path), options: .atomic)
            }
        }
        try write("billing.ts", "a\nb\n")
        try git("init", "-q"); try git("add", "-A"); try git("commit", "-q", "-m", "Initial billing route")
        try write("billing.ts", "a\nb\nc\n")
        try git("commit", "-q", "-a", "-m", "Round once per invoice")
        try write("billing.ts", "a\nB\nc\n")
        return write
    }

    /// Files views come back after a quit and relaunch: a local tab's (Files on Commits, a commit open) at once, a
    /// remote tmux tab's (Files on Commits' uncommitted changes, a change open) once its host reconnected; offline it shows
    /// its terminal.
    func testFilesViewsComeBackAfterRelaunchWithTheUncommittedChanges() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await server.stop() }
        let repo = server.root.appendingPathComponent("api")
        _ = try Self.makeRepository(repo, home: server.root)
        _ = try await connect(app, server: server, surface: XCTUnwrap(app.workspace.activeSurfaceID))
        try await app.attach(); try await app.ready()
        let remote = try XCTUnwrap(app.workspace.activeTab).id
        let host = try XCTUnwrap(app.workspace.hosts.terminals[remote]).host
        let files = app.runtime.files
        files.switchMode(remote, to: .files)
        var review = files.session(for: remote)
        review.pinnedRoot = repo.path; review.tab = .commits; review.selectedCommit = FilesSession.uncommitted
        try await TestSupport.eventually(timeout: .seconds(20)) { review.status?.changes.isEmpty == false }
        let change = try XCTUnwrap(review.status?.changes.first?.id)
        review.changesSelection = change
        review.fileOpened = true
        app.workspace.newLocalSpace()
        let local = try XCTUnwrap(app.workspace.activeSurfaceID)
        try await app.wait { app.runtime.views[local].map { !TerminalTestSupport.screen(terminal: $0).isEmpty } == true }
        files.switchMode(local, to: .files)
        var commits = files.session(for: local)
        commits.pinnedRoot = repo.path; commits.tab = .commits
        try await TestSupport.eventually(timeout: .seconds(20)) { commits.log?.commits.count == 2 }
        let commit = try XCTUnwrap(commits.log?.commits.last?.hash)
        commits.selectedCommit = commit
        try await TestSupport.eventually(timeout: .seconds(20)) { commits.commitDetail?.commit.hash == commit }

        let store = HostSessionStore(url: server.root.appendingPathComponent("host-session.json"))
        try store.save(runtime: app.runtime)
        app.window.contentView = nil
        await app.runtime.stop().value
        app.workspace.spaces = []
        app.runtime.start(preferences: app.controller.settings.values)
        XCTAssertTrue(store.restore(runtime: app.runtime))
        app.window.contentView = NSHostingView(rootView: MainView(workspace: app.workspace, settings: app.controller.settings, controller: app.controller))
        app.workspace.selectTab(local)
        commits = files.session(for: local)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "mode=\(files.mode(for: local)) tab=\(commits.tab) commit=\(commits.selectedCommit ?? "nil")") {
            files.mode(for: local) == .files && commits.tab == .commits && commits.commitDetail?.commit.hash == commit
        }
        XCTAssertEqual(commits.pinnedRoot, repo.path)
        XCTAssertEqual(files.mode(for: remote), .terminal, "Offline, the remote tab's view waits for its host")
        app.workspace.selectTab(remote)
        app.runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: remote)
        try await TestSupport.eventually(timeout: .seconds(45), diagnostic: app.runtime.hosts.reconnect.state(for: remote)?.error ?? "Reconnect pending") {
            app.runtime.hosts.reconnect.state(for: remote) == nil && app.attached
        }
        review = files.session(for: remote)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "mode=\(files.mode(for: remote)) tab=\(review.tab) change=\(review.changesSelection ?? "nil")") {
            files.mode(for: remote) == .files && review.tab == .commits && review.selectedCommit == FilesSession.uncommitted
                && review.changesSelection == change && review.changesDiff != nil
        }
    }

    /// Remote tmux tabs showing Files on Commits, one with a commit open and one with the uncommitted changes (a change
    /// open), keep those views across a dropped connection and its reconnect: the strip goes above them, they stay shown,
    /// and they load again from the new helper with the same commit and change selected. No space or tab is added.
    func testFilesCommitsAndUncommittedViewsSurviveReconnect() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await server.stop() }
        let repo = server.root.appendingPathComponent("api")
        let write = try Self.makeRepository(repo, home: server.root)

        _ = try await connect(app, server: server, surface: XCTUnwrap(app.workspace.activeSurfaceID))
        try await app.attach(); try await app.ready()
        app.workspace.newTab()
        try await app.wait { app.workspace.current?.tabs.count == 2 && app.workspace.current?.tabs.allSatisfy { !$0.isConnecting } == true }
        try await app.wait { app.runtime.helpers.values.allSatisfy { $0.operations == 0 } }
        let tabs = try XCTUnwrap(app.workspace.current).tabs.map(\.id)
        let files = app.runtime.files
        for (index, id) in tabs.enumerated() {
            files.switchMode(id, to: .files)
            let session = files.session(for: id)
            session.pinnedRoot = repo.path
            session.tab = .commits
            if index == 1 { session.selectedCommit = FilesSession.uncommitted }
        }
        let commits = files.session(for: tabs[0]), review = files.session(for: tabs[1])
        func describe(_ session: FilesSession) -> String {
            "tab=\(session.tab) git=\(session.git) availability=\(session.availability) log=\(session.log?.commits.count ?? -1) "
                + "status=\(session.status?.changes.count ?? -1) root=\(session.pinnedRoot ?? "nil")"
        }
        // Files reads only what shows: each tab in turn.
        app.workspace.selectTab(tabs[0])
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: describe(commits)) { commits.log?.commits.count == 2 }
        let commit = try XCTUnwrap(commits.log?.commits.last?.hash)
        commits.selectedCommit = commit
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: describe(commits)) { commits.commitDetail?.commit.hash == commit }
        app.workspace.selectTab(tabs[1])
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: describe(review)) { review.status?.changes.isEmpty == false }
        let change = try XCTUnwrap(review.status?.changes.first?.id)
        review.changesSelection = change
        review.fileOpened = true
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: describe(review)) { review.changesDiff != nil }
        let spaces = app.workspace.spaces.map(\.id), selected = app.workspace.selectedSpace
        let host = try XCTUnwrap(app.workspace.hosts.terminals[tabs[0]]).host
        app.runtime.hosts.disconnect(host)
        try await app.wait { app.runtime.hosts.reconnect.state(for: tabs[0]) != nil }
        // Offline the views stay as they were, under the strip.
        XCTAssertEqual(files.mode(for: tabs[0]), .files)
        XCTAssertEqual(files.mode(for: tabs[1]), .files)
        XCTAssertEqual(commits.selectedCommit, commit)
        XCTAssertEqual(review.changesSelection, change)
        let controller = app.runtime.hosts.reconnect
        controller.reconnect(hostID: host, sourceSurfaceID: tabs[0])
        try await TestSupport.eventually(timeout: .seconds(45), diagnostic: controller.state(for: tabs[0])?.error ?? "Reconnect pending") {
            controller.state(for: tabs[0]) == nil
        }
        try await app.wait {
            app.workspace.spaces.flatMap(\.tabs).allSatisfy { !$0.isConnecting } && app.runtime.helpers.values.allSatisfy { $0.error == nil }
        }
        XCTAssertEqual(app.workspace.spaces.map(\.id), spaces)
        XCTAssertEqual(app.workspace.selectedSpace, selected)
        XCTAssertEqual(files.mode(for: tabs[0]), .files)
        XCTAssertEqual(files.mode(for: tabs[1]), .files)
        XCTAssertEqual(commits.tab, .commits)
        XCTAssertEqual(review.tab, .commits)
        XCTAssertEqual(review.selectedCommit, FilesSession.uncommitted)
        XCTAssertEqual(commits.selectedCommit, commit)
        XCTAssertEqual(review.changesSelection, change)
        // The new helper answers: the uncommitted changes are read again over the new connection, and the commit.
        try write("notes.md", "follow-up\n")
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: describe(review)) {
            review.status?.changes.contains { $0.path == "notes.md" } == true
        }
        app.workspace.selectTab(tabs[0])
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: describe(commits)) {
            commits.availability.isAvailable && commits.commitDetail?.commit.hash == commit
        }
    }

    /// A key with a passphrase, no agent: real OpenSSH against the test sshd. The first login asks in its terminal; the
    /// reconnect asks through askpass, in the strip, with no sheet, tab or space. A wrong passphrase brings OpenSSH's
    /// retry prompt, the right one reconnects and the shell resumes.
    func testPassphraseKeyAsksInTheStripOnReconnect() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await server.stop() }
        let passphrase = "fixture-passphrase"
        // The server's own key (sshd authorizes its public half), locked with a passphrase.
        // The server's root is the fixture's (recorded): replay has none, so the key is locked as a recorded fixture step.
        let locked = server.root.appendingPathComponent("locked")
        let root = server.root
        let locking = try await TestSupport.fixture("ssh.key.lock", input: locked.path) { () throws -> Int32 in
            try FileManager.default.copyItem(at: root.appendingPathComponent("key"), to: locked)
            try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: locked.path)
            let keygen = Process()
            keygen.executableURL = URL(fileURLWithPath: "/usr/bin/ssh-keygen")
            keygen.arguments = ["-q", "-p", "-P", "", "-N", passphrase, "-f", locked.path]
            keygen.standardError = FileHandle.nullDevice
            return try TestSupport.live(keygen).status
        }
        XCTAssertEqual(locking, 0)
        // As typed by someone whose key needs its passphrase: no BatchMode, no agent.
        var options = server.options
        if let batch = options.firstIndex(of: "BatchMode=yes") { options.removeSubrange((batch - 1)...batch) }
        if let identity = options.firstIndex(of: "-i") { options[identity + 1] = locked.path }
        options += ["-o", "IdentityAgent=none"]
        try await SSHTestServer.authorize(arguments: options + [server.destination])

        let surface = try XCTUnwrap(app.workspace.activeSurfaceID)
        try await app.wait { app.runtime.views[surface].map { !TerminalTestSupport.screen(terminal: $0).isEmpty } == true }
        let terminal = try XCTUnwrap(app.runtime.views[surface])
        TerminalTestSupport.send("ssh " + (options + [server.destination]).map(ShellQuoting.quote).joined(separator: " "), to: terminal)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
            TerminalTestSupport.screen(terminal: terminal).contains("Enter passphrase for key")
        }
        TerminalTestSupport.send(passphrase, to: terminal)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
            app.runtime.ssh.links.values.contains { $0.launch.tabID == surface && $0.shellPID != nil }
        }
        let host = try XCTUnwrap(app.workspace.hosts.terminals[surface]).host
        let spaces = app.workspace.spaces.map(\.id), selected = app.workspace.selectedSpace
        app.runtime.hosts.disconnect(host)
        try await app.wait { app.runtime.hosts.reconnect.state(for: surface) != nil }

        let controller = app.runtime.hosts.reconnect
        controller.reconnect(hostID: host, sourceSurfaceID: surface)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "log: \(controller.logs[host]?.map(\.text) ?? [])") {
            controller.prompts[host] != nil
        }
        let first = try XCTUnwrap(controller.prompts[host])
        XCTAssertEqual(first.kind, .secret)
        // A prompt's text is a secret field of the protocol (ssh_prompt.text): recordings hold an empty marker for it.
        if !AppReplay.replaying {
            XCTAssertTrue(first.text.hasPrefix("Enter passphrase for key"), first.text)
            XCTAssertTrue(first.text.contains(locked.lastPathComponent), first.text)
        }
        XCTAssertFalse(first.retry)
        XCTAssertEqual(controller.sources[host], surface)
        XCTAssertNil(app.window.attachedSheet, "the login asks in the strip, not a sheet")
        XCTAssertEqual(app.workspace.spaces.map(\.id), spaces, "the login adds no space")
        XCTAssertEqual(app.workspace.selectedSpace, selected)
        XCTAssertTrue(app.workspace.allSurfaceIDs.contains(surface))

        controller.answer(host, "not-the-passphrase")
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "log: \(controller.logs[host]?.map(\.text) ?? [])") {
            controller.prompts[host].map { $0.request.id != first.request.id } == true
        }
        let again = try XCTUnwrap(controller.prompts[host])
        XCTAssertEqual(again.kind, .secret)
        XCTAssertTrue(again.retry, "OpenSSH asking again after a wrong passphrase: \(again.text)")

        controller.answer(host, passphrase)
        try await TestSupport.eventually(timeout: .seconds(45), diagnostic: controller.state(for: surface)?.error ?? "Reconnect pending") {
            controller.state(for: surface) == nil
        }
        XCTAssertNil(controller.prompts[host])
        try await TestSupport.eventually(timeout: .seconds(20)) {
            app.runtime.ssh.links.values.contains { $0.launch.tabID == surface && $0.shellPID != nil }
        }
        TerminalTestSupport.send("printf 'PASSPHRASE_%s\\n' RESUMED", to: terminal)
        try await app.wait { TerminalTestSupport.screen(terminal: terminal).contains("PASSPHRASE_RESUMED") }
        XCTAssertEqual(app.workspace.spaces.map(\.id), spaces)
        XCTAssertEqual(app.workspace.selectedSpace, selected)
    }

    /// The account's password, against an sshd that takes passwords (PAM): the first login uses a key; once that key is
    /// no longer authorized, the reconnect falls back to the password, which OpenSSH asks through askpass, in the strip.
    /// A wrong one is asked again as a retry, the right one reconnects and the shell resumes. The password is typed only
    /// into the strip, whose answer no recording keeps. Live it needs the account's password (the test VM's, which
    /// `vm.py` passes as DISPATCH_TEST_SSH_PASSWORD); without one it is skipped.
    func testPasswordAsksInTheStripOnReconnect() async throws {
        let password = AppReplay.replaying ? "replayed" : System.environment("DISPATCH_TEST_SSH_PASSWORD") ?? ""
        if password.isEmpty { throw XCTSkip("No account password (DISPATCH_TEST_SSH_PASSWORD): run it in the test VM.") }
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(passwords: true); defer { await server.stop() }
        // A key of the client's own, authorized for the first login only.
        // The server's root is the fixture's (recorded): replay has none, so its keys change as recorded fixture steps.
        let client = server.root.appendingPathComponent("client"), authorized = server.authorizedKeys
        let generated = try await TestSupport.fixture("ssh.key.client", input: client.path) { () throws -> Int32 in
            let keygen = Process()
            keygen.executableURL = URL(fileURLWithPath: "/usr/bin/ssh-keygen")
            keygen.arguments = ["-q", "-t", "ed25519", "-N", "", "-f", client.path]
            keygen.standardError = FileHandle.nullDevice
            let status = try TestSupport.live(keygen).status
            try FileManager.default.copyItem(at: client.appendingPathExtension("pub"), to: authorized)
            return status
        }
        XCTAssertEqual(generated, 0)
        var options = server.options
        if let batch = options.firstIndex(of: "BatchMode=yes") { options.removeSubrange((batch - 1)...batch) }
        if let identity = options.firstIndex(of: "-i") { options[identity + 1] = client.path }
        options += ["-o", "IdentityAgent=none", "-o", "PreferredAuthentications=publickey,password"]
        try await SSHTestServer.authorize(arguments: options + [server.destination])

        let surface = try XCTUnwrap(app.workspace.activeSurfaceID)
        try await app.wait { app.runtime.views[surface].map { !TerminalTestSupport.screen(terminal: $0).isEmpty } == true }
        let terminal = try XCTUnwrap(app.runtime.views[surface])
        TerminalTestSupport.send("ssh " + (options + [server.destination]).map(ShellQuoting.quote).joined(separator: " "), to: terminal)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
            app.runtime.ssh.links.values.contains { $0.launch.tabID == surface && $0.shellPID != nil }
        }
        // The key no longer opens the account: the reconnect has to log in with the password.
        _ = try await TestSupport.fixture("ssh.keys.revoke", input: authorized.path) { () throws -> Bool in
            try Data().write(to: authorized); return true
        }
        let host = try XCTUnwrap(app.workspace.hosts.terminals[surface]).host
        let spaces = app.workspace.spaces.map(\.id), selected = app.workspace.selectedSpace
        app.runtime.hosts.disconnect(host)
        try await app.wait { app.runtime.hosts.reconnect.state(for: surface) != nil }

        let controller = app.runtime.hosts.reconnect
        controller.reconnect(hostID: host, sourceSurfaceID: surface)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "log: \(controller.logs[host]?.map(\.text) ?? [])") {
            controller.prompts[host] != nil
        }
        let first = try XCTUnwrap(controller.prompts[host])
        XCTAssertEqual(first.kind, .secret)
        // A prompt's text is a secret field of the protocol (ssh_prompt.text): recordings hold an empty marker for it.
        if !AppReplay.replaying { XCTAssertTrue(first.text.lowercased().contains("password"), first.text) }
        XCTAssertFalse(first.retry)
        XCTAssertEqual(controller.sources[host], surface)
        XCTAssertNil(app.window.attachedSheet, "the login asks in the strip, not a sheet")
        XCTAssertEqual(app.workspace.spaces.map(\.id), spaces, "the login adds no space")

        controller.answer(host, "not-the-password")
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "log: \(controller.logs[host]?.map(\.text) ?? [])") {
            controller.prompts[host].map { $0.request.id != first.request.id } == true
        }
        let again = try XCTUnwrap(controller.prompts[host])
        XCTAssertEqual(again.text, first.text)
        XCTAssertTrue(again.retry, "OpenSSH asking the same password again")

        controller.answer(host, password)
        try await TestSupport.eventually(timeout: .seconds(45), diagnostic: controller.state(for: surface)?.error ?? "Reconnect pending") {
            controller.state(for: surface) == nil
        }
        try await TestSupport.eventually(timeout: .seconds(20)) {
            app.runtime.ssh.links.values.contains { $0.launch.tabID == surface && $0.shellPID != nil }
        }
        TerminalTestSupport.send("printf 'PASSWORD_%s\\n' RESUMED", to: terminal)
        try await app.wait { TerminalTestSupport.screen(terminal: terminal).contains("PASSWORD_RESUMED") }
        XCTAssertEqual(app.workspace.spaces.map(\.id), spaces)
        XCTAssertEqual(app.workspace.selectedSpace, selected)
    }

    private func connect(_ app: TmuxWalkthrough, server: SSHTestServer, surface: UUID) async throws -> SSHCoordinator.Link {
        try await app.login(server, surface: surface)
    }
}
