import DispatchCore
import AppKit
import CryptoKit
import XCTest
@testable import DispatchApp

@MainActor
final class SSHHostIsolationIntegrationTests: RecordedCase {
    func testDistinctAuthenticatedHostsIsolateCollidingTmuxAndCodexIdentities() async throws {
        let profile = try await SSHLinuxTestProfile.load()
        // The same canonical path on both hosts (macOS's /private/tmp, not its /tmp link), inside the run's root: the Mac
        // host's helper is a test's, which installs Codex's hooks nowhere else (helper process.rs `contained`); under
        // /private/tmp itself the install was refused and the Mac's Codex never bound.
        // (URL's symlink resolution gives /tmp back for /private/tmp: the canonical spelling is written out.)
        let temporary = System.temporary.path.hasPrefix("/tmp/") ? "/private" + System.temporary.path : System.temporary.path
        let root = URL(fileURLWithPath: temporary).appendingPathComponent("hhi-" + System.uuid().uuidString.prefix(8)), state = root.appendingPathComponent("state")
        let fixture = try await CodexEndpointFixture(prefix: "unused", delay: 0.01, hooks: false, state: state)
        var passed = false
        defer { await AppReplay.retire {
            await fixture.stop(removeState: passed)
            if passed { try? FileManager.default.removeItem(at: root) }
        } }
        try await fixture.start(timeout: .seconds(15))
        let runtime = TerminalRuntime.shared, previous = runtime.chat
        runtime.chat = ChatCoordinator(enabled: true)
        defer { AppReplay.retire { runtime.chat = previous } }
        try await TestSupport.integrations(["codex"], enabled: true, chat: runtime.chat)
        let app = try await TmuxWalkthrough(autoClose: true); defer { await AppReplay.retire { await app.close() } }
        let sshd = try await SSHTestServer(); defer { await AppReplay.retire { await sshd.stop() } }
        let socket = root.appendingPathComponent("tmux.sock").path
        defer { await AppReplay.retire { _ = try? await SSHCommand.run(executable: TestSupport.tool("tmux"), arguments: ["-S", socket, "kill-server"]) } }

        func connect(_ destination: String, options: [String]) async throws -> SSHCoordinator.Link {
            app.workspace.newLocalSpace()
            let id = try XCTUnwrap(app.workspace.activeTab?.id)
            try await app.wait { runtime.views[id].map { !TerminalTestSupport.screen(terminal: $0).isEmpty } == true }
            let terminal = try XCTUnwrap(runtime.views[id])
            try await SSHTestServer.authorize(arguments: options + [destination])
            TerminalTestSupport.send("ssh " + (options + [destination]).map(ShellQuoting.quote).joined(separator: " "), to: terminal)
            try await TestSupport.eventually(timeout: .seconds(25), diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
                TerminalTestSupport.loggedIn(runtime, id)
            }
            return try XCTUnwrap(runtime.ssh.links.values.first { $0.launch.tabID == id })
        }
        func attach(_ connection: SSHCoordinator.Link, tmux: String) async throws -> (TerminalView, ChatSession, Space) {
            let origin = try XCTUnwrap(runtime.views[connection.launch.tabID])
            TerminalTestSupport.send("export PATH=\(TestSupport.path):/usr/local/bin:/usr/bin:/bin; " + [tmux, "-u", "-S", socket, "-f", "/dev/null", "-CC", "new-session", "-s", "isolation", "/bin/bash"]
                .map(ShellQuoting.quote).joined(separator: " "), to: origin)
            try await TestSupport.eventually(timeout: .seconds(15), diagnostic: TerminalTestSupport.screen(terminal: origin)) {
                app.workspace.current?.shows("tmux") == true && app.workspace.current?.remote == connection.launch.connectionID
            }
            let id = try XCTUnwrap(app.workspace.activeSurfaceID)
            try await app.wait { runtime.views[id]?.surface != nil }
            return (try XCTUnwrap(runtime.views[id]), runtime.chat.session(for: id), try XCTUnwrap(app.workspace.current))
        }
        let mac = try await connect(sshd.destination, options: sshd.options)
        let (macTerminal, macSession, macSpace) = try await attach(mac, tmux: TestSupport.tool("tmux"))
        let command = CodexTestSupport.command(state: state, binary: fixture.binary)
        TerminalTestSupport.send(command, to: macTerminal)
        try await SSHChatTestSupport.trustHooks(state: state, command: command, session: macSession, terminal: macTerminal)
        runtime.chat.chooseChat(true, session: macSession)
        macSession.draft = "common seed on both hosts"
        runtime.chat.submit(macSession)
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: macSession.status ?? "No seed conversation") {
            !macSession.busy && macSession.sessionID != nil && macSession.turns.flatMap(\.items).contains { $0.text == "Local fixture reply: common seed on both hosts" }
        }
        let conversation = try XCTUnwrap(macSession.sessionID), transcript = try XCTUnwrap(macSession.transcriptPath)
        // Through the app, which waits for Codex to take input: an Enter typed 100 ms after the text could land in
        // Codex's paste burst over SSH and tmux and leave "/quit" in its composer.
        macSession.draft = "/quit"; runtime.chat.sendFromComposer(macSession)
        try await TestSupport.eventually(timeout: .seconds(10), diagnostic: "Codex still active after /quit:\n" + TerminalTestSupport.screen(terminal: macTerminal)) { !macSession.active }
        runtime.chat.chooseChat(false, session: macSession)

        let linux = try await connect(profile.destination, options: profile.options)
        XCTAssertNotEqual(mac.greeting.hostID, linux.greeting.hostID, "The identities must come from genuinely different authenticated hosts")
        XCTAssertNotEqual(mac.greeting.boot, linux.greeting.boot)
        @discardableResult func remote(_ argv: [String], input: Data = Data()) async throws -> Data {
            do {
                let result = try await SSHTestCommand.run(destination: linux.launch.shell.destination, argv: argv, input: input)
                guard result.status == 0 else {
                    throw ShownFailure("Remote fixture command \(argv) exited \(result.status): " + String(decoding: result.output, as: UTF8.self))
                }
                return result.output
            } catch {
                print("Host isolation remote command \(argv), input bytes \(input.count): \(String(reflecting: type(of: error))) \(String(reflecting: error))")
                throw error
            }
        }
        var remoteFixture: SSHTestDaemon?, linuxAttached = false
        func cleanup() async {
            // Ending tmux control mode closes this SSH session: stop the fixture first.
            await remoteFixture?.stop()
            if linuxAttached { _ = try? await remote([profile.supportedTmuxPath, "-S", socket, "kill-server"]) }
            if passed { _ = try? await remote(["/bin/rm", "-rf", "--", root.path]) }
            else { print("Host isolation Linux fixture retained at " + root.path) }
        }
        var stage = "probe Linux platform"
        do {
            let platform = try await remote(["/usr/bin/uname", "-s"])
            XCTAssertEqual(String(decoding: platform, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines), "Linux")
            // Match macOS's canonical temporary path, not its /tmp symlink.
            // The private VM permits creating this empty fixture parent.
            try await remote(["/bin/sh", "-c", "if [ ! -d /private/tmp ]; then sudo -n mkdir -p /private/tmp && sudo -n chmod 1777 /private/tmp; fi"])
            try await remote(["/bin/mkdir", "-p", state.path])
            stage = "archive macOS seed conversation"
            let archive = root.appendingPathComponent("seed.tar")
            let packed = try await SSHCommand.run(executable: "/usr/bin/tar", arguments: ["-cf", archive.path, "-C", state.path, "."])
            XCTAssertEqual(packed.status, 0)
            stage = "copy seed conversation to Linux"
            try await remote(["/bin/tar", "-xf", "-", "-C", state.path], input: await System.read(archive))
            stage = "copy and start Linux model fixture"
            let script = root.appendingPathComponent("codex_fixture.py").path
            for name in CodexTestSupport.scripts {
                try await remote(["/usr/bin/tee", root.appendingPathComponent(name).path],
                    input: Data(contentsOf: CodexTestSupport.root.appendingPathComponent("scripts/" + name)))
            }
            let daemon = try await SSHTestDaemon(destination: linux.launch.shell.destination,
                argv: ["/usr/bin/python3", script, "serve", "--state", state.path, "--delay", "0.01", "--no-hooks"], pidFile: root.appendingPathComponent("model.pid").path)
            remoteFixture = daemon
            try await daemon.waitUntilReady()
            stage = "attach Linux tmux and resume colliding conversation"
            let (linuxTerminal, linuxSession, linuxSpace) = try await attach(linux, tmux: profile.supportedTmuxPath)
            linuxAttached = true
            // Both servers use the same socket path and colliding ids; each space belongs to its own host's helper.
            XCTAssertNotEqual(linuxSpace.remote, macSpace.remote)
            XCTAssertNotEqual(linuxSpace.id, macSpace.id)
            let linuxTab = try XCTUnwrap(app.workspace.activeTab), macTab = try XCTUnwrap(app.workspace.spaces.flatMap(\.tabs).first { $0.surfaceIDs.contains(macSession.id) })
            XCTAssertEqual(app.target(linuxTab), app.target(macTab), "The fresh servers deliberately use colliding pane IDs")
            XCTAssertNotEqual(linuxTab.surfaceIDs, macTab.surfaceIDs)
            let linuxCommand = ["python3", script, "launch", "--state", state.path, "--codex", profile.codexPath, "--resume", conversation].map(ShellQuoting.quote).joined(separator: " ")
            TerminalTestSupport.send(linuxCommand, to: linuxTerminal)
            try await SSHChatTestSupport.trustHooks(state: state, command: linuxCommand, session: linuxSession, terminal: linuxTerminal) { path in
                String(decoding: try await remote(["/bin/cat", path]), as: UTF8.self)
            }
            app.workspace.selectSurface(macSession.id)
            let resumed = CodexTestSupport.command(state: state, binary: fixture.binary, resume: conversation)
            TerminalTestSupport.send(resumed, to: macTerminal)
            try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "mac=\(macSession.status ?? "nil") linux=\(linuxSession.status ?? "nil")") {
                macSession.active && linuxSession.active && macSession.sessionID == conversation && linuxSession.sessionID == conversation &&
                    !macSession.loadingHistory && !linuxSession.loadingHistory && !macSession.busy && !linuxSession.busy
            }
            XCTAssertEqual(macSession.transcriptPath, transcript)
            XCTAssertEqual(linuxSession.transcriptPath, transcript, "Identical paths must still resolve through each host's connection")
            XCTAssertNotEqual(macSession.remoteAgent?.key, linuxSession.remoteAgent?.key)
            stage = "verify independent histories and source previews"
            let macMarker = "MAC_ONLY_" + System.uuid().uuidString, linuxMarker = "LINUX_ONLY_" + System.uuid().uuidString
            for (session, prompt) in [(macSession, macMarker), (linuxSession, linuxMarker)] {
                app.workspace.selectSurface(session.id); runtime.chat.chooseChat(true, session: session)
                session.draft = prompt; runtime.chat.submit(session)
                try await TestSupport.eventually(timeout: .seconds(20), diagnostic: session.status ?? "No isolated reply") {
                    !session.busy && session.turns.flatMap(\.items).contains { $0.text == "Local fixture reply: " + prompt }
                }
            }
            XCTAssertFalse(macSession.turns.flatMap(\.items).contains { $0.text.contains(linuxMarker) })
            XCTAssertFalse(linuxSession.turns.flatMap(\.items).contains { $0.text.contains(macMarker) })
            let macHelper = try XCTUnwrap(macSession.helper), linuxHelper = try XCTUnwrap(linuxSession.helper)
            let source = state.appendingPathComponent("work/collision.txt")
            try await System.write(Data(macMarker.utf8), to: source)
            try await remote(["/usr/bin/tee", source.path], input: Data(linuxMarker.utf8))
            let preview = ToolDocument(path: "collision.txt", diff: ""), directory = source.deletingLastPathComponent().path
            let localPreview = try await preview.source(in: directory, endpoint: macHelper.endpoint)
            let remotePreview = try await preview.source(in: directory, endpoint: linuxHelper.endpoint)
            XCTAssertEqual(localPreview, macMarker); XCTAssertEqual(remotePreview, linuxMarker)
            // Cross-host input has no address: each chat is a terminal of its own host's helper connection.
            XCTAssertNotEqual(macHelper.endpoint, linuxHelper.endpoint)

            stage = "verify independent hook decisions"
            for session in [macSession, linuxSession] {
                app.workspace.selectSurface(session.id)
                session.draft = "same approval on both hosts"; runtime.chat.submit(session)
                try await TestSupport.eventually(timeout: .seconds(20), diagnostic: session.status ?? "No isolated hook") { session.approvals.contains(where: \.pending) }
            }
            let macApproval = try XCTUnwrap(macSession.approvals.first(where: \.pending)), linuxApproval = try XCTUnwrap(linuxSession.approvals.first(where: \.pending))
            XCTAssertEqual(macApproval.operation, linuxApproval.operation)
            macApproval.resolve(.allow)
            try await TestSupport.eventually(timeout: .seconds(20)) {
                !macSession.busy && macSession.turns.flatMap(\.items).contains { $0.kind == .tool && $0.output.contains("DISPATCH_LOCAL_TOOL_OK") }
            }
            XCTAssertTrue(linuxApproval.pending, "Granting the same tool on one host must not resolve the other host's hook")
            XCTAssertFalse(linuxSession.turns.flatMap(\.items).contains { $0.kind == .tool && $0.output.contains("DISPATCH_LOCAL_TOOL_OK") })
            linuxApproval.resolve(.deny)
            try await TestSupport.eventually(timeout: .seconds(20)) { !linuxSession.busy && !linuxApproval.pending }
            XCTAssertFalse(linuxSession.turns.flatMap(\.items).contains { $0.kind == .tool && $0.output.contains("DISPATCH_LOCAL_TOOL_OK") })
            _ = try await PresentationTestSupport.capture(app.window, named: "two-host-collisions", in: "ssh-recovery-validation")
            passed = testRun?.failureCount == 0
            await cleanup()
        } catch {
            print("Host isolation failed during \(stage): \(String(reflecting: type(of: error))) \(String(reflecting: error))")
            await cleanup(); throw error
        }
    }
}
