import DispatchCore
import AppKit
import Darwin
import DispatchWire
import XCTest
@testable import DispatchApp

@MainActor
final class SSHConnectionStateTests: RecordedCase {
    func testRetirementCancelsOnlyItsOwnWorkAndKeepsCleanupAwaitable() async throws {
        let origin = System.uuid()
        func owner() -> SSHConnectionState {
            let id = SSHConnectionID()
            return SSHConnectionState(request: .init(tabID: origin, connectionID: id,
                shell: .init(destination: "fixture")))
        }
        let retired = owner(), replacement = owner()
        let launch = Task<Void, Never> { try? await Task.sleep(for: .seconds(30)) }
        let replacementLaunch = Task<Void, Never> { try? await Task.sleep(for: .seconds(30)) }
        let cleanup = Task<Void, Never> { try? await Task.sleep(for: .seconds(30)) }
        defer { AppReplay.retire { launch.cancel(); replacementLaunch.cancel(); cleanup.cancel() } }
        retired.launchTask = launch
        retired.cleanupTask = cleanup
        replacement.launchTask = replacementLaunch

        XCTAssertTrue(retired.beginFinishing())
        XCTAssertFalse(retired.beginFinishing(), "Repeated close must not schedule another master cleanup")
        retired.retireOrigin()
        XCTAssertTrue(launch.isCancelled)
        XCTAssertFalse(replacementLaunch.isCancelled, "A reused origin keeps its own work")
        XCTAssertFalse(replacement.isFinishing)
        XCTAssertFalse(cleanup.isCancelled, "Shutdown must await master cleanup instead of cancelling it")
        XCTAssertNotNil(retired.cleanupTask)
        await launch.value
    }
}

@MainActor
final class SSHConnectionLifetimeTests: RecordedCase {

    func testOriginShellExitWithoutNativeConsumersReleasesMaster() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        let source = try XCTUnwrap(app.workspace.activeTab?.id)
        let connection = try await connect(app, server: server, source: source)
        let terminal = try XCTUnwrap(app.runtime.views[source])
        TerminalTestSupport.send("exit 17", to: terminal)
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
            app.runtime.ssh.machine(for: source) == nil && TerminalTestSupport.screen(terminal: terminal).contains("LIFETIME_STATUS_17")
        }
        try await assertReleased(connection, app: app)
    }

    func testRuntimeRetryClearsErrorAndRealSSHUsesEachRestartedMailbox() async throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        try DesktopTestSupport.requireUnlocked()
        let runtime = TerminalRuntime.shared
        runtime.stop(); defer { AppReplay.retire { runtime.stop() } }
        var invalid = Preferences(); invalid.fontSize = 0
        runtime.start(preferences: invalid)
        XCTAssertNotNil(runtime.error)
        XCTAssertNil(runtime.engine)
        var previous: URL?
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        for index in 0..<2 {
            let app = try await TmuxWalkthrough(); defer { await app.close() }
            XCTAssertNil(runtime.error); XCTAssertNotNil(runtime.engine)
            let source = try XCTUnwrap(app.workspace.activeTab?.id)
            try await app.wait { runtime.views[source].map { !TerminalTestSupport.screen(terminal: $0).isEmpty } == true }
            let terminal = try XCTUnwrap(runtime.views[source])
            TerminalTestSupport.send("printf 'RESTART_MAILBOX_'; printf '%s' \"$DISPATCH_SSH_STARTUP\" | /usr/bin/base64; printf '_END\\n'", to: terminal)
            var observed: URL?
            try await app.wait {
                let text = TerminalTestSupport.screen(terminal: terminal).components(separatedBy: .whitespacesAndNewlines).joined()
                observed = text.components(separatedBy: "RESTART_MAILBOX_").dropFirst().compactMap { output -> URL? in
                    guard let end = output.range(of: "_END"), let data = Data(base64Encoded: String(output[..<end.lowerBound])),
                          let path = String(data: data, encoding: .utf8), path.hasPrefix("/") else { return nil }
                    return URL(fileURLWithPath: path)
                }.first
                return observed != nil
            }
            let directory = try XCTUnwrap(observed)
            XCTAssertNotEqual(directory, previous); previous = directory
            let exists = await System.exists(directory)
            XCTAssertTrue(exists)
            let command = "printf 'RESTART_INTEGRATION_%s_\(index)\\n' \"${DISPATCH_SSH_HELPER:+yes}\"; exit 23"
            TerminalTestSupport.send("ssh " + (["-tt"] + server.options + [server.destination, command]).map(ShellQuoting.quote).joined(separator: " ") +
                "; printf 'RESTART_STATUS_%s_\(index)\\n' \"$?\"", to: terminal)
            try await TestSupport.eventually(timeout: .seconds(20), diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
                let screen = TerminalTestSupport.screen(terminal: terminal)
                return screen.contains("RESTART_INTEGRATION_yes_\(index)") && screen.contains("RESTART_STATUS_23_\(index)")
            }
            // The connection's helper turns the case's disabled integrations off on its host, one key after another
            // (installHelperIntegrations): closing meanwhile raced that loop's next call, either order live.
            await runtime.chat.integrationChanges?.value
            await app.close()
            try await TestSupport.eventually { !(await System.exists(directory)) }
        }
    }

    private func connect(_ app: TmuxWalkthrough, server: SSHTestServer, source: UUID) async throws -> SSHCoordinator.Link {
        try await app.wait { app.runtime.views[source].map { !TerminalTestSupport.screen(terminal: $0).isEmpty } == true }
        let terminal = try XCTUnwrap(app.runtime.views[source])
        TerminalTestSupport.send("ssh " + (server.options + [server.destination]).map(ShellQuoting.quote).joined(separator: " ") +
            "; printf 'LIFETIME_STATUS_%s\\n' \"$?\"", to: terminal)
        try await TestSupport.eventually(timeout: .seconds(20)) {
            app.runtime.link(of: source) != nil
        }
        // Resolve the shell through its active context instead of dictionary ordering.
        return try XCTUnwrap(app.runtime.link(of: source))
    }

    /// Released: the link gone, and its ssh: the app's own master (its control socket and that socket's folder), or for a
    /// login typed in the pane (no app master) the pane's SSH as the helper reports it.
    private func assertReleased(_ connection: SSHCoordinator.Link, app: TmuxWalkthrough) async throws {
        let path = connection.launch.controlPath
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: "link=\(app.runtime.ssh.links[connection.launch.connectionID] != nil)") {
            guard app.runtime.ssh.links[connection.launch.connectionID] == nil else { return false }
            guard let path else { return !app.held(connection) }
            let folder = URL(fileURLWithPath: path).deletingLastPathComponent().path
            let master = await System.exists(URL(fileURLWithPath: path)), directory = await System.exists(URL(fileURLWithPath: folder))
            return !master && !directory
        }
    }
}
