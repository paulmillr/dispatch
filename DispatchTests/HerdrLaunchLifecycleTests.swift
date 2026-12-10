import AppKit
import XCTest
@testable import DispatchApp

@MainActor
final class HerdrLaunchLifecycleTests: RecordedCase {

    func testRestartIsolatesLateWritersAndWaitsForRetiredControlCleanup() async throws {
        let launch = HerdrLaunch()
        try launch.start()
        let old = launch.directory, tab = System.uuid()
        let files = ["bin/ssh", "native/zsh/.zshrc"]
        var wrappers: [Data] = []
        for file in files { wrappers.append(try await System.read(old.appendingPathComponent(file))) }
        let oldToken = try XCTUnwrap(launch.environment(for: tab)["DISPATCH_HERDR_TOKEN"])
        let gate = AsyncStream<Void>.makeStream()
        let cleanup = Task { for await _ in gate.stream { break } }
        defer { AppReplay.retire { gate.continuation.finish(); launch.stop() } }
        launch.stop(after: cleanup)
        let got = await System.exists(old)
        XCTAssertTrue(got, "Pending SSH cleanup still needs the retired generation's control sockets")
        let repeated = launch.stop()
        var repeatFinished = false
        let completion = Task { await repeated.value; repeatFinished = true }

        try launch.start()
        let current = launch.directory
        XCTAssertNotEqual(current, old)
        var rewritten: [Data] = []
        for file in files { rewritten.append(try await System.read(current.appendingPathComponent(file))) }
        XCTAssertEqual(rewritten, wrappers)
        let got2 = await System.exists(old)
        XCTAssertTrue(got2)
        let token = try XCTUnwrap(launch.environment(for: tab)["DISPATCH_HERDR_TOKEN"])
        XCTAssertNotEqual(token, oldToken)
        var received: [SSHConnectionID] = [], closed: [SSHConnectionID] = []
        launch.sshHandler = { received.append($0.connectionID) }
        launch.sshClosed = { id, _ in closed.append(id) }
        func request(_ id: SSHConnectionID, token: String, at directory: URL) async throws {
            let request = SSHLaunchRequest(tabID: tab, token: token, connectionID: id, credential: System.uuid().uuidString,
                master: .init(executable: "/usr/bin/ssh", controlPath: directory.path + "/s-" + id.rawValue.uuidString + "/master", destination: "unused"),
                shell: .init(destination: "unused"))
            try await System.write(JSONEncoder().encode(request), to: directory.appendingPathComponent(id.rawValue.uuidString + ".sshrequest"))
        }
        // Complete the atomic writes used by retired launcher processes after restart.
        try await request(SSHConnectionID(System.uuid()), token: oldToken, at: old)
        let notice = SSHCloseNotice(credential: System.uuid().uuidString, status: 0, recoverable: false)
        try await System.write(JSONEncoder().encode(notice), to: old.appendingPathComponent(System.uuid().uuidString + ".sshclosed"))
        try await request(SSHConnectionID(System.uuid()), token: oldToken, at: current)
        let fresh = SSHConnectionID(System.uuid())
        try await request(fresh, token: token, at: current)
        try await TestSupport.eventually { received == [fresh] }
        XCTAssertTrue(closed.isEmpty)
        XCTAssertFalse(repeatFinished, "A second stop must still wait for earlier retired generations")
        gate.continuation.yield(()); gate.continuation.finish()
        await completion.value
        XCTAssertTrue(repeatFinished)
        let got3 = await System.exists(old)
        XCTAssertFalse(got3)
        let got4 = await System.exists(current)
        XCTAssertTrue(got4, "Retired cleanup must never delete the restarted mailbox")
        do { try await System.write(Data("late".utf8), to: old.appendingPathComponent("late.sshclosed")); XCTFail("A retired mailbox takes no late writes") } catch {}
    }

    func testFailedStartupCleansPartialGenerationAndCanRetry() async throws {
        let launch = HerdrLaunch()
        let helper = System.environment("DISPATCH_HELPER_EXECUTABLE")
        func restore() {
            if let helper { setenv("DISPATCH_HELPER_EXECUTABLE", helper, 1) }
            else { unsetenv("DISPATCH_HELPER_EXECUTABLE") }
        }
        defer { AppReplay.retire { restore(); launch.stop() } }
        try launch.start()
        try launch.install([.helper(program: "codex", key: "codex")])
        let missing = launch.directory.appendingPathComponent("missing-helper")
        launch.stop()
        setenv("DISPATCH_HELPER_EXECUTABLE", missing.path, 1)
        XCTAssertThrowsError(try launch.start(), "Missing shell integration dependencies must fail startup")
        let failed = launch.directory
        let got6 = await System.exists(failed)
        XCTAssertFalse(got6)
        await restore()
        try launch.start()
        XCTAssertNotEqual(launch.directory, failed)
        let got7 = await System.exists(launch.directory)
        XCTAssertTrue(got7)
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
