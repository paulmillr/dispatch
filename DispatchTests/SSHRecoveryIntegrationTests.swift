import DispatchCore
import AppKit
import Darwin
import Term
import DispatchWire
import XCTest
@testable import DispatchApp

@MainActor
final class SSHRecoveryIntegrationTests: RecordedCase {
    func testRemoteShellExitDrainsOutputAndRejectsForgedLifecycleEvents() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        let id = try XCTUnwrap(app.workspace.activeTab?.id)
        try await app.wait { app.runtime.views[id].map { !TerminalTestSupport.screen(terminal: $0).isEmpty } == true }
        let terminal = try XCTUnwrap(app.runtime.views[id])
        let command = "ssh " + (server.options + [server.destination]).map(HerdrLaunch.quote).joined(separator: " ")
        TerminalTestSupport.send(command + "; printf 'DIRECT_STATUS_%s\\n' \"$?\"", to: terminal)
        try await TestSupport.eventually(timeout: .seconds(20)) {
            TerminalTestSupport.loggedIn(app.runtime, id)
        }
        let connection = try XCTUnwrap(app.runtime.ssh.links.values.first { $0.launch.tabID == id })
        let owner = try XCTUnwrap(connection.launch.origin)
        let shell = try XCTUnwrap(AgentProcess.capture(pid_t(try XCTUnwrap(connection.shellPID))))
        let endpoint = server.root.appendingPathComponent("lifecycle-endpoint")
        let reply = server.root.appendingPathComponent("lifecycle-reply")
        defer { await AppReplay.retire { try? await System.remove(endpoint); try? await System.remove(reply) } }
        func frame(_ envelope: Api.Envelope) -> Data {
            var writer = WireWriter()
            writer.sized { envelope.write(&$0) }
            return Data(writer.out)
        }
        let call = frame(.call(.init(call: 5151, part: Api.Commands.MuxProcess.part,
            command: Api.Commands.MuxProcess.id, params: Api.MuxProcessParams().encoded())))
        let expected = frame(.result(.init(call: 5151, outcome: .unsupported)))
        let notice = Api.Notify.ssh(.ended(.init(route: 0, why: "forged lifecycle")))
        let forged = frame(.notify(.init(part: notice.id.part, notify: notice.id.id, data: notice.encoded())))
        // The current child ingress authenticates the same account by full process ancestry.
        // A public endpoint path alone cannot authorize a separate SSH process.
        let probe = """
        import base64,os,pathlib,socket,sys
        endpoint,reply,origin,payload=sys.argv[1:]
        if origin=='child':
            address=os.environ['DISPATCH_HELPER_ENDPOINT']
            fd=os.open(endpoint,os.O_WRONLY|os.O_CREAT|os.O_TRUNC,0o600)
            with os.fdopen(fd,'w') as f:f.write(address)
        else:address=pathlib.Path(endpoint).read_text()
        s=socket.socket(socket.AF_UNIX);s.settimeout(4)
        os.chdir(os.path.dirname(address));s.connect(os.path.basename(address));s.sendall(base64.b64decode(payload))
        try:data=s.recv(65536)
        except ConnectionResetError:data=b''
        s.close()
        if origin=='child':
            fd=os.open(reply,os.O_WRONLY|os.O_CREAT|os.O_TRUNC,0o600)
            with os.fdopen(fd,'wb') as f:f.write(data)
        else:sys.stdout.buffer.write(data)
        """
        for (payload, response) in [(call, expected), (forged, Data())] {
            try? await System.remove(reply)
            let arguments = ["python3", "-c", probe, endpoint.path, reply.path, "child", payload.base64EncodedString()]
            TerminalTestSupport.send(TerminalTestSupport.command(arguments), to: terminal)
            try await TestSupport.eventually { await System.exists(reply) }
            let received = try await System.read(reply)
            XCTAssertEqual(received, response)
            let rejected = try await SSHTestCommand.run(destination: connection.launch.shell.destination,
                argv: Array(arguments.dropLast(2)) + ["external", payload.base64EncodedString()])
            XCTAssertEqual(rejected.status, 0)
            XCTAssertTrue(rejected.output.isEmpty, "A process outside the shell tree receives no accepted reply")
            XCTAssertEqual(app.runtime.ssh.links[connection.launch.connectionID]?.launch.origin, owner)
            XCTAssertEqual(AgentProcess.capture(shell.pid), shell)
            XCTAssertEqual(app.runtime.ssh.links[connection.launch.connectionID]?.shellPID, UInt64(shell.pid))
            XCTAssertFalse(terminal.inputParked)
        }
        // Protocol-shaped program output is still terminal bytes, never a lifecycle notification.
        let output = "import base64,os;os.write(1,base64.b64decode('" + forged.base64EncodedString() + "'));print('FORGED_'+'OUTPUT_DRAINED')"
        TerminalTestSupport.send(TerminalTestSupport.command(["python3", "-c", output]), to: terminal)
        try await TestSupport.eventually { TerminalTestSupport.screen(terminal: terminal).contains("FORGED_OUTPUT_DRAINED") }
        XCTAssertEqual(app.runtime.ssh.links[connection.launch.connectionID]?.launch.origin, owner)
        XCTAssertEqual(AgentProcess.capture(shell.pid), shell)
        XCTAssertFalse(terminal.inputParked)
        let environment = """
        import os
        assert 'DISPATCH_SSH_TOKEN' not in os.environ
        assert 'DISPATCH_SSH_SOCKET' not in os.environ
        assert 'DISPATCH_SSH_SESSION' not in os.environ
        print('PRIVATE_SESSION_'+'VERIFIED')
        """
        TerminalTestSupport.send("python3 -c " + HerdrLaunch.quote(environment), to: terminal)
        try await TestSupport.eventually(timeout: .seconds(10), diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
            TerminalTestSupport.screen(terminal: terminal).contains("PRIVATE_SESSION_VERIFIED")
        }
        XCTAssertNotNil(app.runtime.ssh.links[connection.launch.connectionID])
        TerminalTestSupport.send("printf 'FINAL_REMOTE_%s\\n' OUTPUT; exit 17", to: terminal)
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
            let screen = TerminalTestSupport.screen(terminal: terminal)
            return app.runtime.ssh.machine(for: id) == nil && screen.contains("FINAL_REMOTE_OUTPUT") && screen.contains("DIRECT_STATUS_17")
        }
        let explicit = "printf 'EXPLICIT_REMOTE_%s\\n' OUTPUT; exit 23"
        TerminalTestSupport.send("ssh -tt " + (server.options + [server.destination, explicit]).map(HerdrLaunch.quote).joined(separator: " ") +
            "; printf 'EXPLICIT_STATUS_%s\\n' \"$?\"", to: terminal)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
            let screen = TerminalTestSupport.screen(terminal: terminal)
            return app.runtime.ssh.machine(for: id) == nil && screen.contains("EXPLICIT_REMOTE_OUTPUT") && screen.contains("EXPLICIT_STATUS_23")
        }
    }

    func testRemoteHerdrMasterLossPreservesDraftLayoutAndPendingApprovalWithoutReplay() async throws {
        try await recovery("herdr")
    }

    func testRemoteTmuxMasterLossPreservesDraftLayoutAndPendingApprovalWithoutReplay() async throws {
        try await recovery("tmux")
    }

    func testRemoteTmuxReconnectPreservesDraftBeforeFirstTurn() async throws {
        let fixture = try await CodexEndpointFixture(prefix: "dispatch-ssh-first-draft-", delay: 0.01, hooks: false)
        var passed = false
        defer { await AppReplay.retire { await fixture.stop(removeState: passed) } }
        try await fixture.start(timeout: .seconds(15))
        let runtime = TerminalRuntime.shared, previous = runtime.chat
        runtime.chat = ChatCoordinator(enabled: true)
        defer { AppReplay.retire { runtime.chat = previous } }
        let app = try await TmuxWalkthrough(autoClose: true); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(grant: .init(helperEnabled: true, features: Set(HostIntegrationFeature.allCases).subtracting([.hooks, .udp]))); defer { await AppReplay.retire { await server.stop() } }
        let sshCommand = "ssh " + (server.options + [server.destination]).map(HerdrLaunch.quote).joined(separator: " ")
        func connect() async throws -> SSHCoordinator.Link {
            let source = try XCTUnwrap(app.workspace.activeTab?.id)
            try await app.wait { runtime.views[source].map { !TerminalTestSupport.screen(terminal: $0).isEmpty } == true }
            let terminal = try XCTUnwrap(runtime.views[source])
            TerminalTestSupport.send(sshCommand, to: terminal)
            try await TestSupport.eventually(timeout: .seconds(20)) {
                TerminalTestSupport.loggedIn(runtime, source)
            }
            let connection = try XCTUnwrap(runtime.ssh.links.values.first { $0.launch.tabID == source })
            TerminalTestSupport.send("\(HerdrLaunch.quote(TestSupport.tool("tmux"))) -u -L \(app.socket) -CC attach -t edge", to: terminal)
            try await app.wait { app.workspace.current?.structured == true }
            return connection
        }
        func requests() async -> Data { (try? await System.read(fixture.state.appendingPathComponent("requests.jsonl"))) ?? Data() }
        let connection = try await connect()
        let originalID = try XCTUnwrap(app.workspace.activeSurfaceID)
        try await app.wait { runtime.views[originalID]?.surface != nil }
        let terminal = try XCTUnwrap(runtime.views[originalID]), session = runtime.chat.session(for: originalID)
        TerminalTestSupport.send(CodexTestSupport.command(state: fixture.state, binary: fixture.binary), to: terminal)
        try await TestSupport.eventually(timeout: .seconds(15)) { session.active && session.remoteAgent != nil }
        XCTAssertNil(session.sessionID)
        let got6 = await requests()
        XCTAssertTrue(got6.isEmpty, "Discovery must precede the first model request")
        let identity = try XCTUnwrap(session.remoteAgent), process = try XCTUnwrap(AgentProcess.capture(identity.pid))
        runtime.chat.chooseChat(true, session: session)
        let draft = "Unsent first prompt \(System.uuid().uuidString)\nSecond line"
        session.draft = draft
        try await interruptMaster(connection)
        try await TestSupport.eventually(timeout: .seconds(15)) {
            runtime.ssh.links[connection.launch.connectionID] == nil && !session.active && app.workspace.allSurfaceIDs.contains(originalID)
        }
        XCTAssertTrue(process.alive)
        XCTAssertEqual(session.draft, draft)
        let got7 = await requests()
        XCTAssertTrue(got7.isEmpty)
        let host = try XCTUnwrap(app.workspace.hosts.terminals[session.id]).host
        runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: session.id)
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: runtime.hosts.reconnect.state(for: session.id)?.error ?? "Host recovery did not complete") { runtime.hosts.reconnect.state(for: session.id) == nil }
        let reconnected = try XCTUnwrap(runtime.ssh.links.values.first { $0.launch.connectionID != connection.launch.connectionID })
        XCTAssertNotEqual(reconnected.launch.connectionID, connection.launch.connectionID)
        let restoredID = try XCTUnwrap(app.workspace.activeSurfaceID)
        XCTAssertEqual(restoredID, originalID, "Recovery must retain the native tmux surface")
        let restored = runtime.chat.session(for: restoredID)
        try await TestSupport.eventually(timeout: .seconds(15)) { restored.active && restored.remoteAgent == identity }
        XCTAssertNil(restored.sessionID)
        XCTAssertEqual(restored.draft, draft)
        XCTAssertTrue(restored.showChat)
        XCTAssertTrue(restored.manualViewChoice)
        let got8 = await requests()
        XCTAssertTrue(got8.isEmpty, "Reattaching must leave the first draft unsent")
        runtime.chat.submit(restored)
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: restored.status ?? "First restored prompt did not finish") {
            !restored.busy && restored.turns.flatMap(\.items).contains { $0.text == "Local fixture reply: " + draft }
        }
        XCTAssertEqual(restored.turns.flatMap(\.items).filter { $0.kind == .user && $0.text == draft }.count, 1)
        passed = testRun?.failureCount == 0
    }

    private func interruptMaster(_ connection: SSHCoordinator.Link) async throws {
        let control = try XCTUnwrap(connection.launch.controlMaster, "The master-interruption simulation requires an actual OpenSSH master")
        let command = "exec " + ([control.executable] + control.controlArguments("check")).map(HerdrLaunch.quote).joined(separator: " ") + " 2>&1"
        let checked = try await SSHCommand.run(executable: "/bin/sh", arguments: ["-c", command])
        let output = String(decoding: checked.output, as: UTF8.self)
        XCTAssertEqual(checked.status, 0, output)
        let marker = try XCTUnwrap(output.range(of: "pid="), output)
        let pid = try XCTUnwrap(Int32(output[marker.upperBound...].prefix(while: \.isNumber)), output)
        let master = try XCTUnwrap(AgentProcess.capture(pid))
        XCTAssertEqual(master.executable, control.executable)
        // ControlPersist rewrites the background process's argv. Its private
        // socket reports the actual owner PID even while a foreground client
        // has the original command line and shares the same control path.
        let attributes = try await System.observe("file.attributes", control.controlPath) { () -> [String] in
            let attributes = try FileManager.default.attributesOfItem(atPath: control.controlPath)
            return [(attributes[.type] as? FileAttributeType)?.rawValue ?? "", "\((attributes[.ownerAccountID] as? NSNumber)?.uint32Value ?? 0)"]
        }
        // The owner as recorded: the account the recording's run had (System.uid), not this machine's.
        XCTAssertEqual(attributes, [FileAttributeType.typeSocket.rawValue, "\(System.uid)"])
        XCTAssertTrue(master.alive)
        let got = await System.signal(master.pid, SIGKILL)
        XCTAssertEqual(got, 0)
    }

    private func recovery(_ backend: String) async throws {
        let fixture = try await CodexEndpointFixture(prefix: "dispatch-ssh-recovery-", delay: 0.01, hooks: false)
        var passed = false
        defer { await AppReplay.retire { await fixture.stop(removeState: passed) } }
        try await fixture.start(timeout: .seconds(15))
        let runtime = TerminalRuntime.shared, previous = runtime.chat
        runtime.chat = ChatCoordinator(enabled: true)
        defer { AppReplay.retire { runtime.chat = previous } }
        try await TestSupport.integrations(["codex"], enabled: true, chat: runtime.chat)
        let app = try await TmuxWalkthrough(autoClose: true); defer { await AppReplay.retire { await app.close() } }
        let sshd = try await SSHTestServer(grant: .init(helperEnabled: true, features: Set(HostIntegrationFeature.allCases).subtracting([.udp]))); defer { await AppReplay.retire { await sshd.stop() } }
        let socket = sshd.root.appendingPathComponent("herdr.sock").path
        defer { await AppReplay.retire { _ = try? await HerdrSocket(path: socket).request("server.stop") } }
        let sshCommand = "ssh " + (sshd.options + [sshd.destination]).map(HerdrLaunch.quote).joined(separator: " ")
        let backendCommand = backend == "tmux"
            ? "\(HerdrLaunch.quote(TestSupport.tool("tmux"))) -u -L \(app.socket) -CC attach -t edge"
            : "export PATH=\(TestSupport.path):$PATH; export XDG_CONFIG_HOME=" + HerdrLaunch.quote(sshd.root.path) +
                "; export HERDR_SOCKET_PATH=" + HerdrLaunch.quote(socket) + "; herdr"

        func connect() async throws -> SSHCoordinator.Link {
            let id = try XCTUnwrap(app.workspace.activeTab?.id)
            try await app.wait { runtime.views[id].map { !TerminalTestSupport.screen(terminal: $0).isEmpty } == true }
            let view = try XCTUnwrap(runtime.views[id])
            TerminalTestSupport.send(sshCommand, to: view)
            try await TestSupport.eventually(timeout: .seconds(20), diagnostic: TerminalTestSupport.screen(terminal: view)) {
                TerminalTestSupport.loggedIn(runtime, id)
            }
            let connection = try XCTUnwrap(runtime.ssh.links.values.first { $0.launch.tabID == id })
            TerminalTestSupport.send(backendCommand, to: view)
            try await TestSupport.eventually(timeout: .seconds(15), diagnostic: TerminalTestSupport.screen(terminal: view)) {
                backend == "tmux" ? app.workspace.current?.structured == true : app.workspace.current?.shows("herdr") == true
            }
            return connection
        }

        let connection = try await connect()
        let originalSpace = try XCTUnwrap(app.workspace.current)
        let id = try XCTUnwrap(app.workspace.activeSurfaceID)
        try await app.wait { runtime.views[id]?.surface != nil }
        let terminal = try XCTUnwrap(runtime.views[id]), chat = runtime.chat
        let session = chat.session(for: id)
        let command = CodexTestSupport.command(state: fixture.state, binary: fixture.binary)
        TerminalTestSupport.send(command, to: terminal)
        try await SSHChatTestSupport.trustHooks(state: fixture.state, command: command, session: session, terminal: terminal)
        chat.chooseChat(true, session: session)
        session.draft = "history before \(backend) interruption"
        chat.submit(session)
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: session.status ?? "No recovery history") {
            !session.busy && session.sessionID != nil && session.turns.flatMap(\.items).contains { $0.text == "Local fixture reply: history before \(backend) interruption" }
        }
        let identity = try XCTUnwrap(session.remoteAgent), conversation = try XCTUnwrap(session.sessionID)
        let process = try XCTUnwrap(AgentProcess.capture(identity.pid))
        XCTAssertEqual(process.executable, identity.executable, "The private SSH daemon runs in this test VM")
        // The chat of this connection generation; nothing may reach the agent through it after the loss.
        let oldHelper = try XCTUnwrap(session.helper)

        if backend == "tmux" {
            app.workspace.newTab()
            try await app.wait { app.workspace.current?.tabs.count == 2 && app.workspace.current?.tabs.allSatisfy({ !$0.isConnecting }) == true }
            app.workspace.split(.columns)
            try await app.wait { app.workspace.current?.panes.count == 2 }
            app.workspace.selectTab(id)
        } else {
            app.workspace.newTab()
            try await app.wait { app.workspace.current?.tabs.count == 2 && app.workspace.current?.tabs.allSatisfy({ !$0.isConnecting }) == true }
            XCTAssertTrue(app.workspace.applyLayout(.columns))
            app.workspace.selectSurface(id)
        }
        app.workspace.renameSpace(try XCTUnwrap(app.workspace.current?.id), to: "Recovery \(backend)")
        try await app.wait { app.workspace.current?.name == "Recovery \(backend)" }
        let layout = try XCTUnwrap(app.workspace.current?.layout)
        let serverPanes = await backend == "tmux" ? try app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"]) : ""
        session.draft = "\(backend) approval before interruption"
        chat.submit(session)
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: session.status ?? "No pending recovery approval") {
            session.approvals.contains(where: \.pending)
        }
        let approval = try XCTUnwrap(session.approvals.first(where: \.pending))
        let draft = "UNSENT_\(backend)_\(System.uuid().uuidString)"
        session.draft = draft
        let requests = try await System.read(fixture.state.appendingPathComponent("requests.jsonl"))
        let before = try await System.read(URL(fileURLWithPath: try XCTUnwrap(session.transcriptPath)))
        try await interruptMaster(connection)
        try await TestSupport.eventually(timeout: .seconds(15)) {
            !runtime.ssh.links.keys.contains(connection.launch.connectionID) && !session.active && !approval.pending
        }
        XCTAssertEqual(session.draft, draft)
        XCTAssertNotEqual(approval.decision, .allow)
        approval.resolve(.allow)
        XCTAssertNotEqual(approval.decision, .allow, "An abandoned approval cannot be granted after disconnect")
        do {
            let sent = try await oldHelper.linked().send("MUST_NOT_REPLAY", mode: .prompt, attachments: nil, session: oldHelper.route.session)
            try sent.confirmed()
            XCTFail("The disconnected generation accepted an operation")
        } catch { }
        XCTAssertTrue(process.alive)
        let got2 = try await System.read(fixture.state.appendingPathComponent("requests.jsonl"))
        XCTAssertEqual(got2, requests)
        let got3 = try await System.read(URL(fileURLWithPath: try XCTUnwrap(session.transcriptPath)))
        XCTAssertFalse(String(decoding: got3, as: UTF8.self).contains(draft))
        if backend == "herdr" {
            XCTAssertEqual(app.workspace.spaces.first(where: { $0.id == originalSpace.id })?.layout, layout)
            XCTAssertNotEqual(originalSpace.hostID, .local)
            XCTAssertEqual(app.workspace.spaces.first(where: { $0.id == originalSpace.id })?.hostID, originalSpace.hostID)
            XCTAssertEqual(app.workspace.hosts.terminals[id]?.host, originalSpace.hostID)
            XCTAssertEqual(app.workspace.hosts.state(originalSpace.hostID), .disconnected)
        } else {
            XCTAssertTrue(app.workspace.allSurfaceIDs.contains(id))
            let got4 = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
            XCTAssertEqual(try got4, serverPanes)
        }

        let host = try XCTUnwrap(app.workspace.hosts.terminals[session.id]).host
        runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: session.id)
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: runtime.hosts.reconnect.state(for: session.id)?.error ?? "Host recovery did not complete") { runtime.hosts.reconnect.state(for: session.id) == nil }
        let reconnected = try XCTUnwrap(runtime.ssh.links.values.first { $0.launch.connectionID != connection.launch.connectionID })
        XCTAssertNotEqual(reconnected.launch.connectionID, connection.launch.connectionID)
        func restoredSurface() -> UUID? {
            app.workspace.current?.tabs.flatMap(\.surfaceIDs).first { candidate in
                runtime.link(of: candidate) != nil && (backend == "tmux" ? app.workspace.current?.tabs.first { $0.id == candidate }.flatMap { app.target($0) } == "%0" : candidate == id)
            }
        }
        try await TestSupport.eventually(timeout: .seconds(15)) { restoredSurface() != nil }
        let restoredID = try XCTUnwrap(restoredSurface())
        app.workspace.selectSurface(restoredID)
        try await app.wait { runtime.views[restoredID]?.surface != nil }
        let restored = chat.session(for: restoredID)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: restored.status ?? "No restored remote agent") {
            restored.active && restored.remoteAgent == identity && restored.sessionID == conversation && !restored.loadingHistory
        }
        XCTAssertEqual(restoredID, id)
        XCTAssertTrue(runtime.views[restoredID] === terminal)
        XCTAssertEqual(restored.draft, draft, "Reconnect preserves the existing draft")
        XCTAssertTrue(restored.showChat, "Reattach restores the selected chat presentation")
        XCTAssertEqual(app.workspace.current?.name, "Recovery \(backend)")
        XCTAssertEqual(app.workspace.current?.layout.paneIDs.count, 2)
        XCTAssertFalse(restored.approvals.contains(where: \.pending))
        XCTAssertTrue(restored.turns.flatMap(\.items).contains { $0.text == "Local fixture reply: history before \(backend) interruption" })
        let got5 = try await System.read(fixture.state.appendingPathComponent("requests.jsonl"))
        XCTAssertEqual(got5, requests, "Reattachment never replays a prompt or permission")
        let after = try await System.read(URL(fileURLWithPath: try XCTUnwrap(restored.transcriptPath)))
        XCTAssertTrue(after.starts(with: before), "Recovery must retain the existing transcript")
        XCTAssertFalse(String(decoding: after, as: UTF8.self).contains(draft))
        XCTAssertFalse(restored.turns.flatMap(\.items).contains { $0.kind == .tool && $0.output.contains("DISPATCH_LOCAL_TOOL_OK") })
        _ = try await PresentationTestSupport.capture(app.window, named: "recovery-" + backend, in: "ssh-recovery-validation")
        passed = testRun?.failureCount == 0
    }

}

@MainActor
enum SSHChatTestSupport {
    /// Lose only this login's local observer; the login and its transport keep running. A typed login is its pane's
    /// one process (spec "helper interfaces": one-process login): its Door is run/<login pid>/ssh.sock.
    static func dropHelper(_ ssh: SSHCoordinator, _ id: SSHConnectionID, reason: String) async throws {
        let link = try XCTUnwrap(ssh.links[id])
        let login = try XCTUnwrap(link.launch.origin)
        guard link.control.epoch == AppHelper.objects.epoch, AppHelper.routes.withLock({ $0[id] }) == link.control.route else { throw CancellationError() }
        _ = try await System.act("ssh.helper.disconnect", ["process": login.executable,
            "pid": String(login.pid), "seconds": String(login.startedSeconds), "microseconds": String(login.startedMicroseconds), "reason": reason]) {
            let group = System.process("group", login.pid) { getpgid(login.pid) }
            guard login.alive, group > 1, AgentProcess.info(login.pid)?.uid == System.uid, login.owns(foreground: UInt64(group)),
                  let home = processHome(login) else {
                throw HerdrFailure("The SSH login does not own its terminal.")
            }
            let directory = URL(fileURLWithPath: home).appendingPathComponent(".dispatch/run/\(login.pid)")
            let held = Darwin.open(directory.path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
            guard held >= 0 else { throw HerdrFailure("Could not pin the SSH login's directory.") }
            defer { Darwin.close(held) }
            var info = stat()
            guard fstat(held, &info) == 0, info.st_uid == getuid(), info.st_mode & 0o077 == 0, login.alive else {
                throw HerdrFailure("The SSH login changed.")
            }
            let current = { () -> Bool in
                var path = stat()
                return lstat(directory.path, &path) == 0 && path.st_dev == info.st_dev && path.st_ino == info.st_ino && login.alive
                    && login.owns(foreground: UInt64(group))
                    && link.control.epoch == AppHelper.objects.epoch && AppHelper.routes.withLock({ $0[id] }) == link.control.route
            }
            guard current() else { throw HerdrFailure("The SSH login's directory changed.") }
            let peer = try HerdrSocket.open(directory.appendingPathComponent("ssh.sock").path)
            defer { Darwin.close(peer) }
            var pid: pid_t = 0, size = socklen_t(MemoryLayout<pid_t>.size), uid: uid_t = 0, gid: gid_t = 0
            guard getsockopt(peer, SOL_LOCAL, LOCAL_PEERPID, &pid, &size) == 0,
                  size == MemoryLayout<pid_t>.size, pid == login.pid, getpeereid(peer, &uid, &gid) == 0, uid == getuid(), current() else {
                throw HerdrFailure("The SSH observer belongs to another process.")
            }
            return true
        }
    }

    static func launch(_ command: String, session: ChatSession, terminal: TerminalView,
                       replacing previousIdentity: String? = nil) async throws {
        let generation = System.uuid().uuidString
        let marker = "DISPATCH_AGENT_LAUNCH_" + generation
        // The command's echo cannot contain the complete marker. Observing it
        // proves the old editor and scrollback were cleared before this launch.
        let clear = "printf '\\033[2J\\033[3J\\033[H%s%s\\n' DISPATCH_AGENT_LAUNCH_ " + HerdrLaunch.quote(generation)
        TerminalTestSupport.send(clear, to: terminal)
        try await TestSupport.eventually(diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
            TerminalTestSupport.screen(terminal: terminal).contains(marker)
        }
        TerminalTestSupport.send(command, to: terminal)
        try await TestSupport.eventually(timeout: .seconds(25), diagnostic: "\(session.status ?? "No remote agent")\nPrevious: \(previousIdentity ?? "none")\nCurrent: \(session.remoteAgent?.key ?? "none")\n\(TerminalTestSupport.screen(terminal: terminal))") {
            session.active && session.remoteAgent != nil && session.remoteAgent?.key != previousIdentity
        }
    }

    static func quitAndRelaunch(_ command: String, session: ChatSession, terminal: TerminalView) async throws {
        let previousIdentity = try XCTUnwrap(session.remoteAgent)
        try await sendToAgent("/quit", terminal: terminal)
        try await TestSupport.eventually { !session.active }
        // The chat retains its old identity for draft recovery. Ask the helper for the live
        // foreground binding before sending the next shell command.
        let helper = try XCTUnwrap(session.helper)
        let process = try XCTUnwrap(session.binding?.process)
        try await eventually {
            do {
                let current = try await helper.linked().refresh(session: nil)
                return current.binding.process != process
            } catch let failure as HelperFailure where failure.code == "unavailable" {
                return true
            }
        }
        try await launch(command, session: session, terminal: terminal, replacing: previousIdentity.key)
    }

    static func waitForEditor(session: ChatSession, terminal: TerminalView) async throws {
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: "\(session.status ?? "No remote editor") active=\(session.active) agent=\(session.remoteAgent != nil) blocked=\(session.discoveryBlocked) loading=\(session.loadingHistory) busy=\(session.busy)\n\(TerminalTestSupport.viewport(terminal: terminal))") {
            session.active && session.remoteAgent != nil &&
                AgentModelMenu.containsModel(TerminalTestSupport.viewport(terminal: terminal), slug: "dispatch-fixture default", name: "Dispatch fixture default") &&
                !session.discoveryBlocked && !session.loadingHistory && !session.busy
        }
    }

    private nonisolated static func processHome(_ process: AgentProcess) -> String? {
        System.process("environment", [String(process.pid), "HOME"]) { () -> String? in
            guard process.alive else { return nil }
            var mib: [Int32] = [CTL_KERN, KERN_PROCARGS2, process.pid]
            var size = 262_144
            var bytes = [UInt8](repeating: 0, count: size)
            guard sysctl(&mib, 3, &bytes, &size, nil, 0) == 0, size > 4 else { return nil }
            let argc = bytes.withUnsafeBytes { $0.loadUnaligned(as: Int32.self) }
            guard argc > 0, argc < 8192 else { return nil }
            var offset = 4
            while offset < size && bytes[offset] != 0 { offset += 1 }
            while offset < size && bytes[offset] == 0 { offset += 1 }
            for _ in 0..<argc {
                while offset < size && bytes[offset] != 0 { offset += 1 }
                offset += 1
            }
            let prefix = Array("HOME=".utf8)
            while offset < size {
                while offset < size && bytes[offset] == 0 { offset += 1 }
                let start = offset
                while offset < size && bytes[offset] != 0 { offset += 1 }
                let value = bytes[start..<offset]
                if value.starts(with: prefix), process.alive {
                    return String(decoding: value.dropFirst(prefix.count), as: UTF8.self)
                }
            }
            return nil
        }
    }

    /// `integrations`: the relaunched agent's hook install and the chat reopen after it (installHelperIntegration) end
    /// before the editor wait. Without it that wait's step can fall inside the reopen, and its check then reads a state the
    /// reopen's listing is about to change (history pending), which a replay applies before the check.
    static func trustHooks(state: URL, command: String, session: ChatSession, terminal: TerminalView,
                           read: ((String) async throws -> String)? = nil, integrations: ChatCoordinator? = nil) async throws {
        func contents(_ relative: String) async throws -> String {
            let path = state.appendingPathComponent(relative).path
            if let read { return try await read(path) }
            return String(decoding: try await System.read(URL(fileURLWithPath: path)), as: UTF8.self)
        }
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: session.status ?? "No remote recovery agent") {
            session.active && session.remoteAgent != nil
        }
        try await eventually {
            (try? await contents("codex-home/hooks.json").contains(".dispatch/bin/dispatch-helper")) == true
        }
        try await TestSupport.eventually(timeout: .seconds(10), diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
            let screen = TerminalTestSupport.viewport(terminal: terminal)
            return screen.contains("Hooks need review") || AgentModelMenu.containsModel(screen, slug: "dispatch-fixture default", name: "Dispatch fixture default")
        }
        if !TerminalTestSupport.viewport(terminal: terminal).contains("Hooks need review") {
            try await quitAndRelaunch(command, session: session, terminal: terminal)
        }
        try await TestSupport.eventually(diagnostic: TerminalTestSupport.viewport(terminal: terminal)) { TerminalTestSupport.viewport(terminal: terminal).contains("Hooks need review") }
        try await Task.sleep(for: .milliseconds(250)); TerminalTestSupport.key(36, "\r", terminal)
        try await TestSupport.eventually(diagnostic: TerminalTestSupport.viewport(terminal: terminal)) { TerminalTestSupport.viewport(terminal: terminal).contains("trust all") }
        try await Task.sleep(for: .milliseconds(250)); TerminalTestSupport.key(17, "t", terminal)
        try await eventually {
            let config = try? await contents("codex-home/config.toml")
            return (config?.components(separatedBy: "trusted_hash").count ?? 0) == 4  // PermissionRequest, SubagentStart, SubagentStop
        }
        TerminalTestSupport.key(53, "\u{1b}", terminal)
        try await TestSupport.eventually { AgentModelMenu.containsModel(TerminalTestSupport.viewport(terminal: terminal), slug: "dispatch-fixture default", name: "Dispatch fixture default") }
        TerminalTestSupport.key(32, "u", terminal, modifiers: .control)
        try await Task.sleep(for: .milliseconds(150))
        try await quitAndRelaunch(command, session: session, terminal: terminal)
        await integrations?.integrationChanges?.value
        try await waitForEditor(session: session, terminal: terminal)
    }

    static func sendToAgent(_ text: String, terminal: TerminalView) async throws {
        let surface = try XCTUnwrap(terminal.surface)
        surface.text(text)
        try await Task.sleep(for: .milliseconds(100)); TerminalTestSupport.key(36, "\r", terminal)
    }

    static func eventually(timeout: Duration = .seconds(15), file: StaticString = #filePath, line: UInt = #line,
                           _ condition: () async throws -> Bool) async throws {
        try await TestSupport.eventually(timeout: timeout, interval: .milliseconds(50), file: file, line: line,
                                         diagnostic: "Remote condition timed out", condition)
    }
}
