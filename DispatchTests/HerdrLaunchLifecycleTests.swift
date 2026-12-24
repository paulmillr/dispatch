import AppKit
import XCTest
@testable import DispatchApp

@MainActor
final class HerdrLaunchLifecycleTests: RecordedCase {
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
            TerminalTestSupport.send("ssh " + (["-tt"] + server.options + [server.destination, command]).map(HerdrLaunch.quote).joined(separator: " ") +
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
}
