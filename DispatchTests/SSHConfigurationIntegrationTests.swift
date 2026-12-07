import AppKit
import XCTest
@testable import DispatchApp

/// ssh_config features over the loopback test server, typed in a terminal: rules that depend on the command or session
/// type, SendEnv and agent forwarding on the login's, helper and resumed channels, and relative paths across reconnect.
@MainActor
final class SSHConfigurationIntegrationTests: RecordedCase {
    /// A user's configured persistent master already owns this connection. As upstream, typing the alias must
    /// reuse it without waiting for helper installation or authenticating a second private connection.
    func testExistingPersistentMasterWithoutHelperReachesUsableTerminalPromptly() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        try await app.ready()
        let server = try await SSHTestServer(transportOnly: true)
        defer { await AppReplay.retire { await server.stop() } }
        let socket = server.root.appendingPathComponent("persistent-master").path
        let arguments = try await configure(server, "dispatch-test-persistent", after: """
              ControlMaster auto
              ControlPath \(socket)
              ControlPersist yes

            """)
        let master = SSHMaster(executable: "/usr/bin/ssh", controlPath: socket, destination: "dispatch-test-persistent")
        defer { await AppReplay.retire { await master.exit().value } }
        let opened = try await SSHCommand.run(executable: "/usr/bin/ssh", arguments: ["-MNf"] + arguments, timeout: 5)
        XCTAssertEqual(opened.status, 0)
        let connection = try await SSHCommand.run(executable: "/usr/bin/ssh",
            arguments: arguments + ["printf '%s' \"$SSH_CONNECTION\""], timeout: 5)
        XCTAssertEqual(connection.status, 0)
        let expected = String(decoding: connection.output, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
        XCTAssertEqual(expected.split(separator: " ").count, 4, "The fixture's existing master owns a real TCP connection")
        let installed = await System.exists(server.root.appendingPathComponent("home/.dispatch/bin/dispatch-helper"))
        XCTAssertFalse(installed)
        try await server.authorize(.init(profile: .statistics), arguments: arguments)
        let source = try XCTUnwrap(app.workspace.activeTab?.id)
        let terminal = try await origin(app, id: source)
        let started = ContinuousClock.now
        TerminalTestSupport.send(command(arguments), to: terminal)
        try await TestSupport.eventually(timeout: .seconds(10), diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
            let text = TerminalTestSupport.screen(terminal: terminal)
            return text.contains("fixture% ") || text.contains("fixture$ ")
        }
        TerminalTestSupport.send("printf 'PERSISTENT_READY_%s\\n' \"$SSH_CONNECTION\"", to: terminal)
        try await TestSupport.eventually(timeout: .seconds(5), diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
            TerminalTestSupport.screen(terminal: terminal).contains("PERSISTENT_READY_127.0.0.1 ")
        }
        print("Persistent-master usable terminal: \(started.duration(to: .now))")
        _ = try await PresentationTestSupport.capture(app.window, named: "f66-persistent-master", in: "f66-validation")
        XCTAssertTrue(TerminalTestSupport.screen(terminal: terminal).contains("PERSISTENT_READY_" + expected),
            "The configured master's TCP connection must be reused, not replaced by a new helper login: " + TerminalTestSupport.screen(terminal: terminal))
        TerminalTestSupport.send("exit", to: terminal)
        try await app.wait { app.runtime.ssh.machine(for: source) == nil }
        let check = try await SSHCommand.run(executable: "/usr/bin/ssh", arguments: ["-F", "/dev/null", "-S", socket, "-O", "check", "dispatch-test-persistent"], timeout: 3)
        XCTAssertEqual(check.status, 0, "Ending the typed session must not terminate the user's persistent master")
    }

    /// A Match on the session type gives the helper's -N login master (no session) another port: the helper stays off,
    /// the terminal says why, and plain ssh logs in to the approved server.
    func testMatchOnTheSessionTypeKeepsTheLoginPlainAndSaysWhy() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        try await app.ready()
        let server = try await SSHTestServer(grant: .init(profile: .statistics)); defer { await AppReplay.retire { await server.stop() } }
        let arguments = try await configure(server, "dispatch-test-match", before: "Match sessiontype none\n  Port 1\n")
        try await server.authorize(.init(profile: .statistics), arguments: arguments)
        let source = try XCTUnwrap(app.workspace.activeTab?.id)
        let terminal = try await origin(app, id: source)
        TerminalTestSupport.send(command(arguments) + "; printf 'LOCAL_EXIT_%s\\n' \"$?\"", to: terminal)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
            TerminalTestSupport.screen(terminal: terminal).contains("opening plain SSH.")
        }
        XCTAssertTrue(TerminalTestSupport.screen(terminal: terminal).contains("Dispatch SSH integration unavailable"))
        XCTAssertTrue(TerminalTestSupport.screen(terminal: terminal).contains("(port)"), TerminalTestSupport.screen(terminal: terminal))
        TerminalTestSupport.send("printf 'PLAIN_%s_%s\\n' \"${SSH_CONNECTION##* }\" \"${DISPATCH_SSH_HELPER:-none}\"", to: terminal)
        try await app.wait { TerminalTestSupport.screen(terminal: terminal).contains("PLAIN_\(server.port)_none") }
        XCTAssertFalse(app.runtime.ssh.links.values.contains { $0.launch.tabID == source }, "No helper over a connection consent did not cover")
        TerminalTestSupport.send("exit", to: terminal)
        try await app.wait { TerminalTestSupport.screen(terminal: terminal).contains("LOCAL_EXIT_0") }
    }

    /// The initial -N login succeeds. Then a Match changes only a new -N master: the approved shell still resolves
    /// alike, but reconnect stops before logging in, saying why.
    func testMatchOnTheSessionTypeStopsAReconnectBeforeItLogsIn() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        try await app.ready()
        let server = try await SSHTestServer(grant: .init(profile: .statistics)); defer { await AppReplay.retire { await server.stop() } }
        let arguments = try await configure(server, "dispatch-test-transport")
        try await server.authorize(.init(profile: .statistics), arguments: arguments)
        let source = try XCTUnwrap(app.workspace.activeTab?.id)
        let terminal = try await origin(app, id: source)
        TerminalTestSupport.send(command(arguments), to: terminal)
        try await connected(app, source: source)
        _ = try await configure(server, "dispatch-test-transport", before: "Match sessiontype none\n  Port 1\n")
        let host = try XCTUnwrap(app.workspace.hosts.terminals[source]).host
        app.runtime.hosts.disconnect(host)
        try await app.wait { app.runtime.hosts.reconnect.state(for: source) != nil }
        app.runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: source)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: String(describing: app.runtime.hosts.reconnect.state(for: source))) {
            app.runtime.hosts.reconnect.state(for: source)?.error != nil
        }
        let error = try XCTUnwrap(app.runtime.hosts.reconnect.state(for: source)?.error)
        XCTAssertTrue(error.contains("cannot reconnect") && error.contains("port"), error)
        XCTAssertFalse(app.runtime.ssh.links.values.contains { $0.launch.tabID == source })
    }

    /// `ssh host -l user`: OpenSSH reads options after the destination, so Dispatch must too. The configuration names
    /// no user here: the login, its helper and a new tab's clone all take it from the `-l` typed after the host.
    func testOptionsTypedAfterTheHostAreFollowed() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        try await app.ready()
        let server = try await SSHTestServer(grant: .init(profile: .statistics)); defer { await AppReplay.retire { await server.stop() } }
        let arguments = try await configure(server, "dispatch-test-late-user", user: false) + ["-l", System.machine.name]
        try await server.authorize(.init(profile: .statistics), arguments: arguments)
        let source = try XCTUnwrap(app.workspace.activeTab?.id)
        let terminal = try await origin(app, id: source)
        TerminalTestSupport.send(command(arguments), to: terminal)
        try await connected(app, source: source)
        let link = try XCTUnwrap(app.runtime.ssh.links.values.first { $0.launch.tabID == source })
        XCTAssertEqual(link.launch.shell.destination, "dispatch-test-late-user")
        XCTAssertEqual(Array(link.launch.shell.options.suffix(2)), ["-l", System.machine.name])
        TerminalTestSupport.send("printf 'LATE_%s\\n' \"${DISPATCH_SSH_HELPER:+helper}\"", to: terminal)
        try await app.wait { TerminalTestSupport.screen(terminal: terminal).contains("LATE_helper") }
    }

    func testSendEnvAndRequestedAgentForwardingReachHelperAndResumedChannels() async throws {
        try await checkSessionOptions(forwardAgent: true)
    }

    func testResumedShellForwardsNoAgentTheConnectionDidNotRequest() async throws {
        try await checkSessionOptions(forwardAgent: false)
    }

    /// The login sends `SAMPLE_SENT` (SendEnv, accepted by the server) and, when asked, forwards a disposable agent.
    /// Helper channels over its master carry the same variable and no forwarding of their own; after a reconnect the
    /// shell resumed over the fresh master carries the variable and forwards the agent exactly when the login did.
    private func checkSessionOptions(forwardAgent: Bool) async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        try await app.ready()
        let server = try await SSHTestServer(grant: .init(profile: .statistics), accepting: ["SAMPLE_SENT"]); defer { await AppReplay.retire { await server.stop() } }
        let agent = try await SSHAgentFixture(root: server.root, key: server.root.appendingPathComponent("key")); defer { await AppReplay.retire { await agent.stop() } }
        let arguments = try await configure(server, "dispatch-test-session",
                                      after: "  SendEnv SAMPLE_SENT\n" + (forwardAgent ? "  ForwardAgent " + agent.socket + "\n" : ""))
        try await server.authorize(.init(profile: .statistics), arguments: arguments)
        let source = try XCTUnwrap(app.workspace.activeTab?.id)
        let terminal = try await origin(app, id: source)
        TerminalTestSupport.send("export SAMPLE_SENT=sent-by-sam; " + command(arguments), to: terminal)
        try await connected(app, source: source)
        let first = try XCTUnwrap(app.runtime.ssh.links.values.first { $0.launch.tabID == source })
        let firstEnvironment = try await sessionEnvironment(first)
        XCTAssertEqual(Array(firstEnvironment.keys).sorted(), ["SAMPLE_SENT"])
        // The helper reads the verified original launcher; this fixture observes that source, while the channel and shell below prove delivery.
        if !AppReplay.replaying { XCTAssertEqual(firstEnvironment, ["SAMPLE_SENT": "sent-by-sam"]) }

        func session(_ label: String) async throws -> String {
            let terminal = try XCTUnwrap(app.runtime.views[source])
            TerminalTestSupport.send("clear; printf '\(label)_%s\\n' \"$SAMPLE_SENT\"; ssh-add -l; printf '%s_LISTED\\n' \(label)", to: terminal)
            try await TestSupport.eventually(timeout: .seconds(10), diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
                TerminalTestSupport.screen(terminal: terminal).contains("\(label)_LISTED")
            }
            return TerminalTestSupport.screen(terminal: terminal)
        }
        func helper(_ link: SSHCoordinator.Link, _ label: String) async throws {
            // The master is helper-owned and ends on UDP. Inspect the actual remote helper that owns this shell,
            // through the fixture's ordinary SSH login, rather than opening an app-owned channel beside it.
            let shell = try XCTUnwrap(link.shellPID)
            let channel = try await SSHTestCommand.run(destination: link.launch.shell.destination, argv: ["/bin/sh", "-c",
                "p=$(ps -o ppid= -p \"$1\" | tr -d ' '); ps -E -ww -o command= -p \"$p\"", "sh", String(shell)])
            XCTAssertEqual(channel.status, 0)
            let started = String(decoding: channel.output, as: UTF8.self)
            let value = started.split(whereSeparator: \.isWhitespace).first { $0.hasPrefix("SAMPLE_SENT=") }.map { String($0.dropFirst("SAMPLE_SENT=".count)) }
            XCTAssertEqual(value, "sent-by-sam", label)
            XCTAssertTrue(started.contains("SAMPLE_SENT=sent-by-sam"), label + ": " + started)
            XCTAssertFalse(started.contains("SSH_AUTH_SOCK="), "The helper channel asks for no agent: " + started)
        }

        let original = try await session("ORIGINAL")
        XCTAssertTrue(original.contains("ORIGINAL_sent-by-sam"), original)
        XCTAssertEqual(original.contains(agent.fingerprint), forwardAgent, original)
        try await helper(first, "login's master")

        let host = try XCTUnwrap(app.workspace.hosts.terminals[source]).host
        app.runtime.hosts.disconnect(host)
        try await app.wait { app.runtime.hosts.reconnect.state(for: source) != nil }
        app.runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: source)
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: String(describing: app.runtime.hosts.reconnect.state(for: source))) {
            app.runtime.hosts.reconnect.state(for: source) == nil && app.runtime.views[source]?.inputParked == false
                && app.runtime.ssh.links.values.contains { $0.launch.tabID == source && $0.launch.connectionID != first.launch.connectionID && $0.shellPID != nil }
        }
        let second = try XCTUnwrap(app.runtime.ssh.links.values.first { $0.launch.tabID == source && $0.launch.connectionID != first.launch.connectionID })
        let secondEnvironment = try await sessionEnvironment(second)
        XCTAssertEqual(Array(secondEnvironment.keys).sorted(), ["SAMPLE_SENT"], "The fresh master's channels send what the login sent")
        if !AppReplay.replaying { XCTAssertEqual(secondEnvironment, ["SAMPLE_SENT": "sent-by-sam"]) }
        let resumed = try await session("RESUMED")
        XCTAssertTrue(resumed.contains("RESUMED_sent-by-sam"), resumed)
        XCTAssertEqual(resumed.contains(agent.fingerprint), forwardAgent, "The resumed shell forwards the agent exactly when the login did: " + resumed)
        try await helper(second, "reconnect's master")
    }

    /// The production helper reads selected values from this verified local launcher. Record only the fixture's
    /// selected variable; replay does no process inspection.
    private func sessionEnvironment(_ link: SSHCoordinator.Link) async throws -> [String: String] {
        let origin = try XCTUnwrap(link.launch.origin)
        return try await TestSupport.fixture("ssh.session.environment", input: origin) {
            guard origin.alive else { throw HerdrFailure("The original SSH launcher ended") }
            let process = Process()
            process.executableURL = URL(fileURLWithPath: "/bin/ps")
            process.arguments = ["-E", "-ww", "-o", "command=", "-p", String(origin.pid)]
            process.standardInput = FileHandle.nullDevice
            let result = try TestSupport.live(process)
            guard result.status == 0, origin.alive else { throw HerdrFailure("The original SSH launcher changed") }
            let values = String(decoding: result.output, as: UTF8.self).split(whereSeparator: \.isWhitespace)
                .filter { $0.hasPrefix("SAMPLE_SENT=") }.map { ("SAMPLE_SENT", String($0.dropFirst("SAMPLE_SENT=".count))) }
            return Dictionary(values, uniquingKeysWith: { _, last in last })
        }
    }

    /// `cd folder; ssh -F ./config host`, with the configuration's identity and known hosts relative too: the reconnect's
    /// configuration check and login run from that folder, and so does an automatic reconnect's silent login.
    func testRelativeConfigurationReconnectsFromTheFolderSSHWasTypedIn() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        try await app.ready()
        let server = try await SSHTestServer(grant: .init(profile: .statistics)); defer { await AppReplay.retire { await server.stop() } }
        let folder = server.root.appendingPathComponent("relative")
        _ = try await TestSupport.fixture("ssh.relative.folder", input: folder.path) { () -> Bool in
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
            return true
        }
        try await System.write(Data("""
            Host dispatch-test-relative
              HostName 127.0.0.1
              Port \(server.port)
              User \(System.machine.name)
              IdentityFile ../key
              UserKnownHostsFile ../known_hosts
              StrictHostKeyChecking yes
              IdentitiesOnly yes
              BatchMode yes
              LogLevel ERROR

            """.utf8), to: folder.appendingPathComponent("config"))
        let arguments = ["-F", "./config", "dispatch-test-relative"]
        try await server.authorize(.init(profile: .statistics), arguments: arguments, directory: folder.path)
        let source = try XCTUnwrap(app.workspace.activeTab?.id)
        let terminal = try await origin(app, id: source)
        TerminalTestSupport.send("cd " + HerdrLaunch.quote(folder.path) + " && " + command(arguments), to: terminal)
        try await connected(app, source: source)
        let first = try XCTUnwrap(app.runtime.ssh.links.values.first { $0.launch.tabID == source })
        XCTAssertTrue(first.launch.shell.directory?.hasSuffix("/relative") == true, first.launch.shell.directory ?? "no folder")

        let host = try XCTUnwrap(app.workspace.hosts.terminals[source]).host
        app.runtime.hosts.disconnect(host)
        try await app.wait { app.runtime.hosts.reconnect.state(for: source) != nil }
        app.runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: source)
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: String(describing: app.runtime.hosts.reconnect.state(for: source))) {
            app.runtime.hosts.reconnect.state(for: source) == nil && app.runtime.views[source]?.inputParked == false
        }
        let recovered = try XCTUnwrap(app.runtime.views[source])
        TerminalTestSupport.send("printf 'RELATIVE_%s\\n' RECOVERED", to: recovered)
        try await app.wait { TerminalTestSupport.screen(terminal: recovered).contains("RELATIVE_RECOVERED") }

        // A new tab on that host clones the connection from the same folder (DISPATCH_SSH_DIRECTORY).
        app.workspace.selectTab(source)
        app.workspace.newTab()
        let clone = try XCTUnwrap(app.workspace.activeSurfaceID)
        XCTAssertNotEqual(clone, source)
        try await connected(app, source: clone)
        let cloned = try XCTUnwrap(app.runtime.ssh.links.values.first { $0.launch.tabID == clone })
        XCTAssertEqual(cloned.launch.shell.directory, first.launch.shell.directory)

        let master = SSHMaster(executable: first.launch.shell.executable, controlPath: server.root.appendingPathComponent("silent").path,
                               destination: first.launch.shell.destination)
        try await SSHReconnectLogin.authenticateSilently(shell: first.launch.shell, master: master)
        await master.exit().value
    }

    /// A configuration for `name` on `server` in its root, with `before` ahead of the host's block (a Match there wins:
    /// OpenSSH keeps the first value) and `after` inside it. Returns the ssh arguments.
    private func configure(_ server: SSHTestServer, _ name: String, before: String = "", after: String = "",
                           user: Bool = true) async throws -> [String] {
        let configuration = server.root.appendingPathComponent(name + ".config")
        try await System.write(Data((before + """
            Host \(name)
              HostName 127.0.0.1
              Port \(server.port)
            \(user ? "  User \(System.machine.name)\n" : "")\
              IdentityFile \(server.root.appendingPathComponent("key").path)
              UserKnownHostsFile \(server.root.appendingPathComponent("known_hosts").path)
              StrictHostKeyChecking yes
              IdentitiesOnly yes
              BatchMode yes
              LogLevel ERROR

            """ + after).utf8), to: configuration)
        return ["-F", configuration.path, name]
    }
    private func command(_ arguments: [String]) -> String { "ssh " + arguments.map(HerdrLaunch.quote).joined(separator: " ") }
    private func origin(_ app: TmuxWalkthrough, id: UUID) async throws -> TerminalView {
        try await app.wait { app.runtime.views[id].map { !TerminalTestSupport.screen(terminal: $0).isEmpty } == true }
        return try XCTUnwrap(app.runtime.views[id])
    }
    private func connected(_ app: TmuxWalkthrough, source: UUID) async throws {
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: app.runtime.views[source].map { TerminalTestSupport.screen(terminal: $0) } ?? "") {
            app.runtime.ssh.links.values.contains { $0.launch.tabID == source && $0.shellPID != nil }
        }
    }
}

/// A disposable ssh-agent holding the test server's key, at a socket in the server's root.
@MainActor
private final class SSHAgentFixture {
    let socket: String
    /// The key's SHA256 fingerprint, as `ssh-add -l` lists it.
    let fingerprint: String
    private let process = Process()

    init(root: URL, key: URL) async throws {
        let socket = root.appendingPathComponent("agent.sock").path, process = self.process
        self.socket = socket
        fingerprint = try await TestSupport.fixture("ssh.agent.start", input: [socket, key.path]) { () -> String in
            func run(_ path: String, _ arguments: [String]) throws -> String {
                let child = Process()
                child.executableURL = URL(fileURLWithPath: path); child.arguments = arguments
                child.environment = ["SSH_AUTH_SOCK": socket, "PATH": "/usr/bin:/bin"]
                child.standardInput = FileHandle.nullDevice; child.standardError = FileHandle.nullDevice
                let exit = try TestSupport.live(child)
                guard exit.status == 0 else { throw HerdrFailure(path + " failed with \(exit.status)") }
                return String(decoding: exit.output, as: UTF8.self)
            }
            process.executableURL = URL(fileURLWithPath: "/usr/bin/ssh-agent")
            process.arguments = ["-D", "-a", socket]
            process.standardInput = FileHandle.nullDevice; process.standardOutput = FileHandle.nullDevice; process.standardError = FileHandle.nullDevice
            try TestSupport.start(process)
            for _ in 0..<500 where !FileManager.default.fileExists(atPath: socket) { usleep(10_000) }
            _ = try run("/usr/bin/ssh-add", [key.path])
            let listed = try run("/usr/bin/ssh-keygen", ["-l", "-f", key.path + ".pub"])
            guard let fingerprint = listed.split(separator: " ").dropFirst().first else { throw HerdrFailure("No fingerprint: " + listed) }
            return String(fingerprint)
        }
    }

    func stop() async {
        _ = try? await TestSupport.fixture("ssh.agent.stop", input: socket) { () -> Bool in
            if process.isRunning { process.terminate(); process.wait() }
            try? FileManager.default.removeItem(atPath: socket)
            return true
        }
    }
}
