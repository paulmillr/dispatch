import AppKit
import XCTest
@testable import DispatchApp

@MainActor
final class SSHConsumerCleanupTests: RecordedCase {
    private var supervisors: [AgentProcess] = []
    func testResetAllDetachesHerdrAndPreservesRemoteServer() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        let source = try XCTUnwrap(app.workspace.activeTab?.id)
        let connection = try await connect(app, server: server, source: source)
        let owned = try await processes(connection)
        let socket = server.root.appendingPathComponent("herdr.sock").path
        defer { await AppReplay.retire { _ = try? await HerdrSocket(path: socket).request("server.stop") } }
        TerminalTestSupport.send(launch(server: server, socket: socket), to: try XCTUnwrap(app.runtime.views[source]))
        try await TestSupport.eventually(timeout: .seconds(15)) { app.workspace.current?.shows("herdr") == true }
        try await app.controller.resetSSHState()
        // Nothing local remained, so reset opened a local space: its terminal starts once it is shown.
        try await app.wait { app.workspace.activeTab.map { $0.terminal != nil && app.runtime.views[$0.id]?.surface != nil } == true }
        try await assertReleased(connection, processes: owned, app: app)
        XCTAssertEqual(Array(app.runtime.helpers.keys), [.local], "Reset leaves no remote helper workspace")
        XCTAssertTrue(app.runtime.helpers.values.allSatisfy { $0.error == nil })
        // The herdr space leaves when the helper's topology says so, after the release.
        try await TestSupport.eventually { app.workspace.spaces.allSatisfy { !$0.shows("herdr") && $0.hostID == .local } }
        let snapshot = try await HerdrRPC.snapshot(from: HerdrSocket(path: socket).request("session.snapshot"))
        XCTAssertFalse(snapshot.panes.isEmpty, "Reset detaches the client and preserves the remote terminal")
    }

    func testResetAllAwaitsMasterAndHelperCleanupAndKeepsLocalShell() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        let source = try XCTUnwrap(app.workspace.activeTab?.id)
        let connection = try await connect(app, server: server, source: source)
        let processes = try await processes(connection)
        app.workspace.newLocalSpace()
        let local = try XCTUnwrap(app.workspace.activeTab?.id)
        try await app.wait { app.runtime.views[local]?.surface != nil }
        let terminal = try XCTUnwrap(app.runtime.views[local])
        let surface = terminal.surface
        try await app.controller.resetSSHState()
        try await assertReleased(connection, processes: processes, app: app)
        XCTAssertTrue(app.workspace.allTabIDs.contains(local))
        XCTAssertFalse(app.workspace.allTabIDs.contains(source))
        XCTAssertTrue(app.runtime.views[local] === terminal)
        XCTAssertTrue(terminal.surface === surface)
        TerminalTestSupport.send("printf 'RESET_LOCAL_%s\\n' READY", to: terminal)
        try await app.wait { TerminalTestSupport.screen(terminal: terminal).contains("RESET_LOCAL_READY") }
    }

    func testApplicationQuitRepliesAfterMasterHelperAndMailboxCleanup() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        let source = try XCTUnwrap(app.workspace.activeTab?.id)
        let mailbox = try await startup(app, source: source)
        let connection = try await connect(app, server: server, source: source)
        let processes = try await processes(connection)
        let answerer = CloseConfirmationAnswerer(); defer { AppReplay.retire { answerer.stop() } }
        var replies = 0
        // Exercise the delegate's real shutdown path with a captured AppKit
        // reply, so the test host itself is never asked to terminate.
        let response = app.controller.requestTermination { allowed in
            XCTAssertTrue(allowed)
            XCTAssertNil(app.runtime.ssh.links[connection.launch.connectionID])
            // Read here, in the reply (synchronous): the helper-owned startup files are gone by then.
            XCTAssertFalse(FileManager.default.fileExists(atPath: mailbox.path))
            XCTAssertTrue(processes.allSatisfy { !$0.alive }, "Quit must finish private master/helper cleanup before replying")
            XCTAssertTrue(self.supervisors.allSatisfy { !$0.alive }, "Quit must finish login supervisor cleanup before replying")
            replies += 1
        }
        XCTAssertEqual(response, .terminateLater)
        XCTAssertEqual(replies, 0)
        let got = await System.exists(mailbox)
        XCTAssertTrue(got)
        XCTAssertEqual(app.controller.requestTermination { _ in XCTFail("Repeated Quit must share the pending termination") }, .terminateLater)
        try await TestSupport.eventually(timeout: .seconds(15)) { replies == 1 }
        try await assertReleased(connection, processes: processes, app: app)
    }

    func testRuntimeStopReleasesActiveMasterAndHelperBeforeRemovingMailbox() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        let source = try XCTUnwrap(app.workspace.activeTab?.id)
        let mailbox = try await startup(app, source: source)
        let connection = try await connect(app, server: server, source: source)
        let processes = try await processes(connection)
        app.window.orderOut(nil); app.window.contentView = nil
        app.runtime.stop()
        let got2 = await System.exists(mailbox)
        XCTAssertTrue(got2,
                      "The helper startup files must remain while asynchronous SSH cleanup is pending")
        try await assertReleased(connection, processes: processes, app: app)
        try await TestSupport.eventually { !(await System.exists(mailbox)) }
    }

    func testFailedHerdrLaunchDoesNotRetainMasterAfterOriginExit() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        let source = try XCTUnwrap(app.workspace.activeTab?.id)
        let connection = try await connect(app, server: server, source: source)
        let processes = try await processes(connection)
        let original = try XCTUnwrap(app.runtime.views[source])
        // A regular file cannot contain a Unix socket. Exercise a real herdr
        // server-start failure after the endpoint has already been registered.
        let blocked = server.root.appendingPathComponent("not-a-directory")
        try await System.write(Data("blocked".utf8), to: blocked)
        let socket = blocked.appendingPathComponent("herdr.sock").path
        TerminalTestSupport.send(launch(server: server, socket: socket) + "; printf 'FAILED_HERDR_%s\\n' \"$?\"", to: original)
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: TerminalTestSupport.screen(terminal: original)) {
            TerminalTestSupport.screen(terminal: original).contains("FAILED_HERDR_1")
        }
        XCTAssertTrue(app.workspace.spaces.allSatisfy { !$0.shows("herdr") })
        XCTAssertTrue(app.runtime.helpers.values.contains { $0.error?.contains("remote herdr server") == true })
        try await exitOrigin(app, source: source, terminal: original)
        try await assertReleased(connection, processes: processes, app: app)
    }

    func testUpstreamFinalWorkspaceCloseReleasesRetainedMasterAndHelper() async throws {
        let app = try await TmuxWalkthrough(autoClose: false); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        let source = try XCTUnwrap(app.workspace.activeTab?.id)
        let connection = try await connect(app, server: server, source: source)
        let processes = try await processes(connection)
        let original = try XCTUnwrap(app.runtime.views[source])
        let socket = server.root.appendingPathComponent("herdr.sock").path
        defer { await AppReplay.retire { _ = try? await HerdrSocket(path: socket).request("server.stop") } }
        TerminalTestSupport.send(launch(server: server, socket: socket), to: original)
        try await TestSupport.eventually(timeout: .seconds(15)) { app.workspace.current?.shows("herdr") == true }
        let space = try XCTUnwrap(app.workspace.current), workspaceID = try XCTUnwrap(space.key)
        let nativeID = try XCTUnwrap(app.workspace.activeSurfaceID)
        try await app.wait { app.runtime.views[nativeID]?.surface != nil }
        let native = try XCTUnwrap(app.runtime.views[nativeID])
        TerminalTestSupport.send("printf 'CLEANUP_NATIVE_%s\\n' READY", to: native)
        try await app.wait { TerminalTestSupport.screen(terminal: native).contains("CLEANUP_NATIVE_READY") }
        app.workspace.selectTab(source)
        try await app.wait { original.isPresented && original.window === app.window }
        try await exitOrigin(app, source: source, terminal: original)
        XCTAssertNotNil(app.runtime.ssh.links[connection.launch.connectionID])
        XCTAssertTrue(processes.allSatisfy(\.alive), "Native views must retain both the helper and master")
        // Close directly through the real server API, without the app's explicit
        // detach path, so observer reconciliation must release the final client.
        let params = try JSONSerialization.data(withJSONObject: ["workspace_id": workspaceID])
        _ = try await HerdrSocket(path: socket).request("workspace.close", params: params)
        try await TestSupport.eventually(timeout: .seconds(15)) {
            !app.workspace.spaces.contains { $0.hostID == space.hostID && $0.shows("herdr") }
        }
        try await assertReleased(connection, processes: processes, app: app)
    }

    private func launch(server: SSHTestServer, socket: String) -> String {
        "export PATH=\(TestSupport.path):$PATH; export XDG_CONFIG_HOME=" + HerdrLaunch.quote(server.root.path) +
            "; export HERDR_SOCKET_PATH=" + HerdrLaunch.quote(socket) + "; herdr"
    }

    /// Observe the startup files owned by the actual terminal helper, before SSH replaces its foreground shell.
    private func startup(_ app: TmuxWalkthrough, source: UUID) async throws -> URL {
        try await app.wait { app.runtime.views[source].map { !TerminalTestSupport.screen(terminal: $0).isEmpty } == true }
        let terminal = try XCTUnwrap(app.runtime.views[source])
        TerminalTestSupport.send("printf 'RESTART_MAILBOX_'; printf '%s' \"$DISPATCH_SSH_STARTUP\" | /usr/bin/base64; printf '_END\\n'", to: terminal)
        var directory: URL?
        try await app.wait {
            let text = TerminalTestSupport.screen(terminal: terminal).components(separatedBy: .whitespacesAndNewlines).joined()
            directory = text.components(separatedBy: "RESTART_MAILBOX_").dropFirst().compactMap { output -> URL? in
                guard let end = output.range(of: "_END"), let data = Data(base64Encoded: String(output[..<end.lowerBound])),
                      let path = String(data: data, encoding: .utf8), path.hasPrefix("/") else { return nil }
                return URL(fileURLWithPath: path)
            }.first
            return directory != nil
        }
        return try XCTUnwrap(directory)
    }

    private func connect(_ app: TmuxWalkthrough, server: SSHTestServer, source: UUID) async throws -> SSHCoordinator.Link {
        try await app.wait { app.runtime.views[source].map { !TerminalTestSupport.screen(terminal: $0).isEmpty } == true }
        let terminal = try XCTUnwrap(app.runtime.views[source])
        TerminalTestSupport.send("ssh " + (server.options + [server.destination]).map(HerdrLaunch.quote).joined(separator: " ") +
            "; printf 'CLEANUP_STATUS_%s\\n' \"$?\"", to: terminal)
        try await TestSupport.eventually(timeout: .seconds(20)) {
            TerminalTestSupport.loggedIn(app.runtime, source)
        }
        return try XCTUnwrap(app.runtime.ssh.links.values.first { $0.launch.tabID == source })
    }

    private func exitOrigin(_ app: TmuxWalkthrough, source: UUID, terminal: TerminalView) async throws {
        // Herdr ran in this shell: what it left unread reaches the shell first.
        try await TerminalTestSupport.settle(terminal)
        TerminalTestSupport.send("exit 19", to: terminal)
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
            app.runtime.ssh.machine(for: source) == nil && TerminalTestSupport.screen(terminal: terminal).contains("CLEANUP_STATUS_19")
        }
    }

    private func processes(_ connection: SSHCoordinator.Link) async throws -> [AgentProcess] {
        // Loopback fixture, the session's processes: the pane's `dispatch-helper ssh` (the login supervisor: the
        // link's pid) and the host's helper it talks to, udp.open's UDP server. Both sockets are unconnected (the client
        // sends to its server, the server answers whoever spoke), so the server is the one other dispatch-helper with a
        // UDP socket on this Mac (tests run one at a time; a leftover from an earlier test is a leak this finds too).
        let frontend = try XCTUnwrap(connection.launch.origin)
        supervisors = [try XCTUnwrap(AgentProcess.capture(frontend.pid))]
        XCTAssertEqual(supervisors, [frontend])
        var servers = [Int32]()
        try await TestSupport.eventually(timeout: .seconds(15), interval: .milliseconds(200),
                                         diagnostic: "The loopback session must have one helper login (its UDP server), found \(servers)") {
            let sockets = try await SSHCommand.run(executable: "/usr/sbin/lsof", arguments: ["-nP", "+c", "0", "-iUDP", "-Fpc"])
            var pid: Int32?
            servers = String(decoding: sockets.output, as: UTF8.self).split(separator: "\n").compactMap { line -> Int32? in
                if line.hasPrefix("p") { pid = Int32(line.dropFirst()); return nil }
                return line == "cdispatch-helper" && pid != frontend.pid ? pid : nil
            }
            return servers.count == 1
        }
        return try servers.map { try XCTUnwrap(AgentProcess.capture($0)) }
    }

    private func assertReleased(_ connection: SSHCoordinator.Link, processes: [AgentProcess], app: TmuxWalkthrough) async throws {
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: "Master/helper processes survived the final consumer") {
            app.runtime.ssh.links[connection.launch.connectionID] == nil && processes.allSatisfy { !$0.alive } &&
                self.supervisors.allSatisfy { !$0.alive }
        }
    }
}
