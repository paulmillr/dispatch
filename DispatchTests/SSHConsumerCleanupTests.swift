import AppKit
import XCTest
@testable import DispatchApp

@MainActor
final class SSHConsumerCleanupTests: RecordedCase {
    private var supervisors: [AgentProcess] = []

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
        TerminalTestSupport.send("ssh " + (server.options + [server.destination]).map(ShellQuoting.quote).joined(separator: " ") +
            "; printf 'CLEANUP_STATUS_%s\\n' \"$?\"", to: terminal)
        try await TestSupport.eventually(timeout: .seconds(20)) {
            TerminalTestSupport.loggedIn(app.runtime, source)
        }
        return try XCTUnwrap(app.runtime.ssh.links.values.first { $0.launch.tabID == source })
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
