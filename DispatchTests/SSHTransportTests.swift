import Foundation
import DispatchLink
import DispatchWire
import XCTest
@testable import DispatchApp

@MainActor
final class SSHTransportTests: RecordedCase {
    func testRemoteTranscriptPagingMatchesLocalAndDetectsReplacement() async throws {
        try await remote { app, server, _ in
            let link = try XCTUnwrap(app.runtime.ssh.links.values.first)
            // Where Codex keeps a session's transcript on the host (its CODEX_HOME's sessions): the helper reads no
            // transcript outside the agents' session roots unless a live session names it (parts/chat.rs
            // `transcript_allowed`).
            let id = System.uuid().uuidString
            let sessions = server.agents.appendingPathComponent("codex/sessions/2000/01/01")
            try await System.directory(sessions)
            let path = sessions.appendingPathComponent("rollout-2000-01-01T00-00-00-\(id).jsonl")
            func line(_ type: String, _ payload: [String: String]) throws -> Data {
                try JSONSerialization.data(withJSONObject: ["type": type, "timestamp": "2000-01-01T00:00:00Z", "payload": payload], options: [.sortedKeys]) + Data([10])
            }
            let header = try line("session_meta", ["id": id, "cli_version": "99.0.0"])
            var history = header
            for index in 0..<800 {
                history += try line("event_msg", ["type": "task_started", "turn_id": "turn-\(index)"])
                history += try line("event_msg", ["type": "user_message", "turn_id": "turn-\(index)", "message": "Message \(index)"])
                history += try line("event_msg", ["type": "task_complete", "turn_id": "turn-\(index)"])
            }
            try await System.write(history, to: path)
            let source = HelperChat.Transcript(key: "codex", path: path.path, session: id)
            let local = HelperChat(archive: source), remote = HelperChat(archive: source, endpoint: .remote(link.launch.connectionID))
            var localPage = try await local.page(earlier: nil), remotePage = try await remote.page(earlier: nil)
            let oldCursor = try XCTUnwrap(remotePage.earlier)
            var records: [HelperChat.Record] = []
            for _ in 0..<30 {
                XCTAssertEqual(remotePage.records, localPage.records)
                records = remotePage.records + records
                guard let a = localPage.earlier, let b = remotePage.earlier else {
                    XCTAssertNil(localPage.earlier); XCTAssertNil(remotePage.earlier)
                    break
                }
                localPage = try await local.page(earlier: a)
                remotePage = try await remote.page(earlier: b)
            }
            XCTAssertEqual(records.filter { $0.kind == "user" }.map(\.text), (0..<800).map { "Message \($0)" })
            let appended = try line("event_msg", ["type": "user_message", "turn_id": "new", "message": "Incremental"])
            _ = try await System.act("file.append", [path.path, String(decoding: appended, as: UTF8.self)]) {
                let file = try FileHandle(forWritingTo: path)
                try file.seekToEnd(); try file.write(contentsOf: appended); try file.close()
                return true
            }
            let liveA = try await local.page(earlier: nil), liveB = try await remote.page(earlier: nil)
            XCTAssertEqual(liveB.records, liveA.records)
            XCTAssertTrue(liveB.records.contains { $0.text == "Incremental" })
            try await System.write(header + appended, to: path)
            do {
                let stale = try await remote.page(earlier: oldCursor)
                XCTAssertTrue(stale.records.isEmpty)
            } catch let failure as HelperFailure { XCTAssertEqual(failure.code, "history") }
            let replaced = try await remote.page(earlier: nil)
            XCTAssertEqual(replaced.records.filter { $0.kind == "user" }.map(\.text), ["Incremental"])
        }
    }

    func testMasterCommandPreservesSSHChildIdentityWithShellExitTrap() async throws {
        let master = SSHMaster(executable: "/usr/bin/ssh", controlPath: "/tmp/unused-control", destination: "fixture")
        let command = try XCTUnwrap(master.arguments(command: "printf '%s\\n' \"$$\"").last)
        // A login-shell cleanup trap prevents implicit tail-command exec.
        // The helper must still inherit sshd's original child PID, since its
        // authentication checks require sshd to be its direct parent.
        let script = "printf '%s\\n' \"$$\"; trap ':' EXIT; " + command
        let result = try await SSHCommand.run(executable: "/bin/bash", arguments: ["-c", script])
        XCTAssertEqual(result.status, 0)
        let pids = String(decoding: result.output, as: UTF8.self).split(whereSeparator: \.isNewline)
        XCTAssertEqual(pids.count, 2)
        XCTAssertEqual(pids.first, pids.last)
    }

    func testInvocationPreservesOptionsAndOpenSSHCommandJoining() throws {
        let parsed = try XCTUnwrap(SSHInvocation.parse(["-vv", "-p2222", "-i", "/tmp/key with spaces", "-J", "jump", "-tt", "--", "user@host", "printf", "'%s'", "hello"], isTerminal: true))
        XCTAssertEqual(parsed.options, ["-v", "-v", "-p", "2222", "-i", "/tmp/key with spaces", "-J", "jump"])
        XCTAssertEqual(parsed.destination, "user@host")
        XCTAssertEqual(parsed.command, "printf '%s' hello")
        XCTAssertTrue(parsed.forcedTTY)
        XCTAssertEqual(SSHInvocation.parse(["-t", "host", "ls", "-la"], isTerminal: true)?.command, "ls -la")
        // OpenSSH reads options after the destination too, until `--`.
        XCTAssertEqual(SSHInvocation.parse(["-t", "host", "-l", "alice"], isTerminal: true)?.options, ["-l", "alice"])
        XCTAssertEqual(SSHInvocation.parse(["-t", "host", "--", "top"], isTerminal: true)?.command, "top")
        XCTAssertNotNil(SSHInvocation.parse(["host"], isTerminal: true))
        XCTAssertNil(SSHInvocation.parse(["host"], isTerminal: false))
    }

    func testUnsupportedInvocationsPassThrough() {
        for args in [["-N", "host"], ["-T", "host"], ["-f", "host"], ["-s", "host", "sftp"], ["-G", "host"], ["-O", "check", "host"],
                     ["-S", "/tmp/control", "host"], ["-M", "host"], ["host", "uptime"], ["-W", "host:80", "jump"],
                     ["-o", "RemoteCommand=top", "host"], ["-oControlMaster=auto", "host"], ["-o", "controlpath /tmp/socket", "host"],
                     ["-t", "-o", "SessionType=none", "host"], ["-p"], ["--"], ["-Z", "host"]] {
            XCTAssertNil(SSHInvocation.parse(args, isTerminal: true), args.description)
        }
    }

    func testResolvedConfigurationHonorsUserOverrides() async throws {
        let parsed = try XCTUnwrap(SSHInvocation.parse(["host"], isTerminal: true))
        let normal = "hostname host\nuser user\ncontrolmaster false\ncontrolpersist no\nremotecommand none\nrequesttty auto\n"
        XCTAssertTrue(parsed.supports(configuration: normal))
        XCTAssertFalse(parsed.supports(configuration: ""))
        for extra in ["controlmaster auto", "controlpath /tmp/existing", "remotecommand tmux attach", "requesttty no", "sessiontype none", "forkafterauthentication yes"] {
            XCTAssertFalse(parsed.supports(configuration: normal + extra + "\n"), extra)
        }
        let actual = try await SSHCommand.run(executable: "/usr/bin/ssh", arguments: ["-G", "-F", "/dev/null", "example.invalid"])
        XCTAssertEqual(actual.status, 0)
        XCTAssertTrue(parsed.supports(configuration: String(decoding: actual.output, as: UTF8.self)))
    }

    // The old exec-stream cases on the host's route over a real
    // SSH login: one large, cancelled or stalled call never blocks or poisons the other calls on the route, and bytes
    // and exit status arrive exactly. The files are the host's as the files tab reaches them.
    private func remote(_ body: (TmuxWalkthrough, SSHTestServer, HelperFilesSource) async throws -> Void) async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        let link = try await app.login(server, surface: XCTUnwrap(app.workspace.activeSurfaceID))
        let id = link.launch.connectionID
        try await TestSupport.eventually(timeout: .seconds(20)) { AppHelper.routes.withLock { $0[id] } != nil }
        try await body(app, server, HelperFilesSource(endpoint: .remote(id), home: nil, hostLabel: nil))
    }

    private func pattern(_ count: Int) -> Data { Data((0..<count).map { UInt8(truncatingIfNeeded: $0 &* 31 &+ 7) }) }

    /// S-8, S-601: a large read streams while independent calls on the same route keep answering.
    func testLargeRemoteReadDoesNotBlockIndependentRequests() async throws {
        try await remote { _, server, files in
            let bytes = pattern(8 << 20), file = server.root.appendingPathComponent("large.bin")
            // Too large a recorded write's input for a replayed link: the fixture writes it, recorded by its size.
            _ = try await TestSupport.fixture("file.pattern", input: [file.path, String(bytes.count)]) { () throws -> Bool in
                try bytes.write(to: file, options: .atomic)
                return true
            }
            async let large = files.read(file.path, offset: 0, length: UInt64(bytes.count), revision: nil)
            var listings: [[String]] = []
            for _ in 0..<20 { listings.append(try await files.list(server.root.path, hidden: true).entries.map(\.name)) }
            XCTAssertEqual(Set(listings).count, 1, "Every independent call answers, the same each time")
            let read = try await large
            XCTAssertEqual(read.revision.size, UInt64(bytes.count))
            XCTAssertEqual(read.data, bytes, "Every byte of the large read arrives exactly")
        }
    }

    /// S-41, S-217: cancelling one large read ends only that call; a concurrent read completes exactly and the route
    /// keeps answering.
    func testCancelledRemoteReadLeavesOtherStreamsAndTheConnectionUsable() async throws {
        try await remote { _, server, files in
            let bytes = pattern(32 << 20), file = server.root.appendingPathComponent("cancelled.bin")
            // Past the link's envelope limit as a recorded write's input: the fixture writes it, recorded by its size.
            _ = try await TestSupport.fixture("file.pattern", input: [file.path, String(bytes.count)]) { () throws -> Bool in
                try bytes.write(to: file, options: .atomic)
                return true
            }
            let before = try await files.list(server.root.path, hidden: true)
            let cancelled = Task { try await files.read(file.path, offset: 0, length: UInt64(bytes.count), revision: nil) }
            async let other = files.read(file.path, offset: 0, length: 1 << 20, revision: nil)
            cancelled.cancel()
            do {
                _ = try await cancelled.value
                XCTFail("The cancelled read ends as cancelled, not with data")
            } catch FilesSourceError.cancelled {}
            let read = try await other
            XCTAssertEqual(read.data, bytes.prefix(1 << 20), "The concurrent read is exact")
            let after = try await files.list(server.root.path, hidden: true)
            XCTAssertEqual(after.entries.map(\.name), before.entries.map(\.name), "The route answers after the cancel")
        }
    }

    /// S-442: a persistent stream (an open folder, whose listing keeps coming) is abandoned while the host is still
    /// there; the other calls and a later read keep working.
    func testStalledRemoteRequestDoesNotPoisonTheConnection() async throws {
        try await remote { _, server, files in
            let route = try XCTUnwrap(files.route)
            let (updates, more) = AsyncStream<Bool>.makeStream()
            let object = AppHelper.objects.open(route: route) { _, value in more.yield(value != nil) }
            _ = try await AppHelper.call(Api.Commands.FilesOpen.self, .init(object: object.id, path: Array(server.root.path.utf8), deep: false), route: route)
            var iterator = updates.makeAsyncIterator()
            let first = await iterator.next()
            XCTAssertEqual(first, true, "The open folder sends its listing")
            let listing = try await files.list(server.root.path, hidden: true)
            XCTAssertFalse(listing.entries.isEmpty, "An open stream never blocks the route")
            AppHelper.objects.close(object)
            _ = try await AppHelper.call(Api.Commands.FilesClose.self, .init(object: object.id), route: route)
            let bytes = pattern(4096), file = server.root.appendingPathComponent("after.bin")
            try await System.write(bytes, to: file)
            let read = try await files.read(file.path, offset: 0, length: 4096, revision: nil)
            XCTAssertEqual(read.data, bytes)
        }
    }

    /// S-62, S-456: a remote command that finishes while its input is still open keeps its exact output and
    /// exit status.
    func testRemoteCommandExitKeepsOutputAndStatusWhileInputIsOpen() async throws {
        try await remote { app, _, _ in
            let terminal = try XCTUnwrap(app.runtime.views[XCTUnwrap(app.workspace.activeSurfaceID)])
            TerminalTestSupport.send("sh -c 'printf \"OUTPUT_%s\\n\" BEFORE_EXIT; exit 23'; printf 'STATUS_%s\\n' \"$?\"", to: terminal)
            try await app.wait { TerminalTestSupport.screen(terminal: terminal).contains("STATUS_23") }
            XCTAssertTrue(TerminalTestSupport.screen(terminal: terminal).contains("OUTPUT_BEFORE_EXIT"))
        }
    }

    /// SSHHookSetupTests on the helper route: rapid integration toggles end in the last choice on this Mac and on
    /// the SSH host's helper (an older toggle never overtakes a newer one).
    func testRapidIntegrationTogglesEndInTheLastChoiceOverSSH() async throws {
        try await remote { app, _, _ in
            let chat = app.runtime.chat
            let link = try XCTUnwrap(app.runtime.ssh.links.values.first)
            func status(_ endpoint: HelperWorkspace.Endpoint) async throws -> String? {
                try await HelperChat.setup(endpoint, key: "codex", enabled: nil, terminal: nil)?.status
            }
            defer { chat.setHelperIntegration("codex", enabled: true) }
            chat.localHooks["codex"] = true
            for (index, last) in [false, true].enumerated() {
                for enabled in [true, false, true, false, true, false, true] + [last] { chat.setHelperIntegration("codex", enabled: enabled) }
                await chat.integrationChanges?.value
                for endpoint in [HelperWorkspace.Endpoint.local, .remote(link.launch.connectionID)] {
                    let current = try await status(endpoint)
                    XCTAssertEqual(current == "off", !last, "round \(index): \(endpoint) ends in the last choice")
                }
            }
        }
    }

    /// The remote half of hook setup (old ssh-hooks-rust managed install): installing over SSH merges into the
    /// SSH account's hooks.json, keeping the user's handlers and keys; a second install changes nothing.
    func testRemoteHookSetupKeepsTheUsersHandlers() async throws {
        try await remote { app, server, _ in
            let link = try XCTUnwrap(app.runtime.ssh.links.values.first)
            let endpoint = HelperWorkspace.Endpoint.remote(link.launch.connectionID)
            let hooks = server.agents.appendingPathComponent("codex/hooks.json")
            try await System.write(Data(#"{"description":"Mine","future":true,"hooks":{"Stop":[{"matcher":".*","hooks":[{"type":"command","command":"echo mine","timeout":7}]}]}}"#.utf8), to: hooks)
            _ = try await HelperChat.setup(endpoint, key: "codex", enabled: true, terminal: nil)
            let first = try await System.read(hooks)
            _ = try await HelperChat.setup(endpoint, key: "codex", enabled: true, terminal: nil)
            let got = try await System.read(hooks)
            XCTAssertEqual(got, first, "A second install changes nothing")
            let root = try XCTUnwrap(JSONSerialization.jsonObject(with: first) as? [String: Any])
            XCTAssertEqual(root["description"] as? String, "Mine")
            XCTAssertEqual(root["future"] as? Bool, true)
            let stop = try XCTUnwrap((root["hooks"] as? [String: [[String: Any]]])?["Stop"]?.flatMap { $0["hooks"] as? [[String: Any]] ?? [] })
            XCTAssertEqual(stop.filter { $0["command"] as? String == "echo mine" }.map { $0["timeout"] as? Int }, [7])
            XCTAssertTrue(String(decoding: first, as: UTF8.self).contains("dispatch-helper"), "The helper's own handler is installed")
        }
    }

    func testGreetingCancellationAndLateCallbacksStayWithTheirConnection() async throws {
        // A host's greeting as the app keeps it (typed() builds it from ssh.opened's host): malformed reported
        // identities fail. (The old link's hello handshake is gone: the new link has none.)
        let valid = SSHGreeting(version: 4, host: "fixture", boot: "boot", uid: getuid(), home: "/tmp", capabilities: ["stats.sample"])
        XCTAssertNoThrow(try valid.validate())
        let incompatible = [
            SSHGreeting(version: valid.version, host: "", boot: "boot", uid: getuid(), home: "/tmp", capabilities: []),
            SSHGreeting(version: valid.version, host: "fixture", boot: "", uid: getuid(), home: "/tmp", capabilities: []),
            SSHGreeting(version: valid.version, host: "fixture", boot: "boot", uid: getuid(), home: "relative", capabilities: []),
            SSHGreeting(version: valid.version, host: "fixture\n", boot: "boot", uid: getuid(), home: "/tmp", capabilities: []),
            SSHGreeting(version: valid.version, host: "fixture", boot: "boot", uid: getuid(), home: "/tmp", capabilities: ["exec", "exec"]),
        ]
        for greeting in incompatible { XCTAssertThrowsError(try greeting.validate(), "Incompatible greeting must fail") }
    }
}

extension SSHTransportTests {
    /// The master's keepalive comes after the connection's own options, so OpenSSH (first value wins) keeps a user's own,
    /// and is left out when the connection's configuration sets one. `ssh -G` resolves without connecting.
    /// Upstream's (2dc162c9 DispatchTests/SSHTransportTests.swift:601-647) less its `SSHInvocation.masterArguments` part:
    /// the launcher's master is the helper's now (b55f0c19), tested in helper/bin/src/ssh.test.rs
    /// (master_keepalive_follows_the_connections_own_options).
    func testMasterKeepaliveFollowsTheConnectionsOwnOptions() async throws {
        func resolved(_ arguments: [String]) async throws -> [String: String] {
            let result = try await SSHCommand.run(executable: "/usr/bin/ssh", arguments: ["-G"] + arguments)
            XCTAssertEqual(result.status, 0)
            var fields: [String: String] = [:]
            for line in String(decoding: result.output, as: UTF8.self).split(separator: "\n") {
                let parts = line.split(maxSplits: 1, whereSeparator: \.isWhitespace)
                if parts.count == 2, parts[0].hasPrefix("serveralive") { fields[String(parts[0])] = String(parts[1]) }
            }
            return fields
        }
        let control = "/tmp/dispatch-keepalive-test/master"
        let configured = String(decoding: try await SSHCommand.run(executable: "/usr/bin/ssh",
            arguments: ["-G", "-F", "/dev/null", "-o", "ServerAliveInterval=60", "example.invalid"]).output, as: UTF8.self)
        XCTAssertEqual(SSHKeepalive.options(configuration: configured), [])
        // One from ssh_config (ssh -G prints it the same way): the user's file decides.
        XCTAssertEqual(SSHKeepalive.options(configuration: "user sam\nserveraliveinterval 30\nserveralivecountmax 3\n"), [])
        XCTAssertEqual(SSHKeepalive.options(configuration: "user sam\nserveraliveinterval 0\n").count, 4)

        // The automatic reconnect's login: BatchMode first, the keepalive after the connection's options.
        let shell = SSHShell(destination: "example.invalid", options: ["-F", "/dev/null", "-o", "ServerAliveCountMax=2"])
        let master = SSHMaster(executable: "/usr/bin/ssh", controlPath: control, destination: "example.invalid")
        let silent = SSHReconnectLogin.silentArguments(shell: shell, master: master, configuration: nil)
        XCTAssertEqual(Array(silent.prefix(2)), ["-o", "BatchMode=yes"])
        XCTAssertEqual(Array(silent.suffix(6)), ["-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=8", "--", "example.invalid"])
        let login = try await resolved(silent)
        XCTAssertEqual(login, ["serveraliveinterval": "15", "serveralivecountmax": "2"])
    }
}
