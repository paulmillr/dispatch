import XCTest
@testable import DispatchApp

@MainActor
final class HostLinuxIntegrationTests: RecordedCase {
    func testLinuxIdentityAndCreationInPlainSSH() async throws { try await walkthrough("plain") }
    func testLinuxIdentityAndCreationInRemoteTmux() async throws { try await walkthrough("tmux") }
    /// test/suites.json runs this case with UDP required (`transports`): its host is granted UDP, as a user turns it on.
    func testLinuxIdentityAndCreationInRemoteHerdr() async throws { try await walkthrough("herdr", udp: true) }

    private func walkthrough(_ backend: String, udp: Bool = false) async throws {
        // UDP is no profile's: without it a helper asked for UDP only refuses the login ("UDP required: pipe was requested").
        let full = SSHIntegrationGrant(profile: .full)
        let grant = udp ? SSHIntegrationGrant(helperEnabled: true, features: full.selectedFeatures.union([.udp])) : full
        guard await System.exists(SSHLinuxTestProfile.url(hostOnly: true)) else { throw XCTSkip("Run test/host-linux.py for the isolated Linux host tests") }
        let profile = try await SSHLinuxTestProfile.load(hostOnly: true)
        let app = try await TmuxWalkthrough(autoClose: true); defer { await AppReplay.retire { await app.close() } }
        let sidebar = app.sidebarShown()
        let source = try XCTUnwrap(app.workspace.activeTab).id
        try await app.wait { app.runtime.views[source]?.surface != nil }
        let view = app.runtime.views[source]!
        try await SSHTestServer.authorize(arguments: profile.options + [profile.destination], grant: grant)
        TerminalTestSupport.send("ssh " + (profile.options + [profile.destination]).map(HerdrLaunch.quote).joined(separator: " "), to: view)
        try await TestSupport.eventually(timeout: .seconds(25), diagnostic: "Linux SSH helper greeting: " + TerminalTestSupport.loginState(app.runtime, source)) {
            TerminalTestSupport.loggedIn(app.runtime, source)
        }
        let session = try XCTUnwrap(app.runtime.ssh.links.values.first { $0.launch.tabID == source })
        let host = HostID.authenticated(session.greeting.host, uid: session.greeting.uid)
        let record = app.workspace.hosts.record(host)
        XCTAssertEqual(record.system?.os, "Linux")
        XCTAssertEqual(record.system?.distribution, profile.distribution ?? "ubuntu")
        XCTAssertTrue(record.system?.label.contains(profile.label ?? "Ubuntu 26.04") == true)
        XCTAssertEqual(record.name, profile.destination.split(separator: "@").last.map(String.init))
        XCTAssertNotNil(record.hostname)
        XCTAssertEqual(app.workspace.current?.hostID, host)
        let path = "/tmp/dispatch-host-" + System.uuid().uuidString.prefix(8)
        var herdr = false
        func cleanup() async {
            if backend == "tmux" {
                // The login shell started its tmux; ssh's plain shell may find another tmux that cannot talk
                // to that server. Say why, and stop the server by its socket path ([/] keeps pkill's own
                // shell from matching) so no run leaves one behind.
                let destination = session.launch.shell.destination
                let stop = try? await SSHTestCommand.run(destination: destination, argv: ["tmux", "-S", path, "kill-server"], errors: true)
                if stop?.status != 0 {
                    print("HostLinux tmux kill-server failed (status \(stop?.status ?? -1)): \(String(decoding: stop?.errors ?? Data(), as: UTF8.self))")
                    // pkill: 0 stopped it, 1 nothing left to stop.
                    let killed = try? await SSHTestCommand.run(destination: destination, argv: ["pkill", "-f", "--", "[/]" + path.dropFirst()])
                    if ![0, 1].contains(killed?.status) { XCTFail("Cannot stop the remote tmux server at \(path) (pkill status \(killed?.status ?? -1))") }
                }
            }
            if herdr {
                do { try await SSHTestCommand.stopHerdr(destination: session.launch.shell.destination, socket: path) }
                catch { XCTFail("Cannot stop the Linux herdr fixture: " + error.localizedDescription) }
            }
            _ = try? await SSHTestCommand.run(destination: session.launch.shell.destination, argv: ["/bin/rm", "-rf", "--", path + "-config"])
        }
        do {
        if backend == "tmux" {
            TerminalTestSupport.send("tmux -u -S \(path) -f /dev/null -CC new-session -s host-test /bin/bash", to: view)
            try await TestSupport.eventually(timeout: .seconds(10)) { app.workspace.current?.structured == true }
        } else if backend == "herdr" {
            TerminalTestSupport.send("export PATH=\(HerdrLaunch.quote(profile.path)); export HERDR_SOCKET_PATH=\(path); export XDG_CONFIG_HOME=\(path)-config; herdr", to: view)
            try await TestSupport.eventually(timeout: .seconds(15)) { app.workspace.current?.shows("herdr") == true }
            herdr = true
        }
        try await TestSupport.eventually { app.workspace.current?.hostID == host && app.workspace.activeTab?.isConnecting == false }
        if backend != "plain" {
            try await TestSupport.eventually { app.workspace.retiringLaunchers.isEmpty && app.workspace.current?.shows(backend) == true }
        }
        // A fresh window's one space stays one through the login and any multiplexer's handoff.
        XCTAssertEqual(app.workspace.spaces.count, 1)
        XCTAssertFalse(sidebar.withLock { $0 }, "The sidebar that one space hides must not show during the \(backend) login")
        XCTAssertFalse(app.workspace.followsDetectedSSH, "A backend already on this host retains contextual Shift-Command-N")
        let original = app.workspace.selectedSpace
        if backend == "plain" {
            // Contextual shells clear forwarding options. Their resolved
            // configuration requires its own explicit integration grant.
            try await SSHTestServer.authorize(arguments: session.launch.shell.arguments,
                executable: session.launch.shell.executable, grant: grant)
        }
        app.controller.newSpace()
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: "backend=\(backend), selected=\(String(describing: app.workspace.selectedSpace)), host=\(String(describing: app.workspace.current?.hostID)), connecting=\(String(describing: app.workspace.activeTab?.isConnecting)), machine=\(app.workspace.currentMachine)") {
            app.workspace.selectedSpace != original && app.workspace.current?.hostID == host && app.workspace.activeTab?.isConnecting == false
        }
        if backend == "plain" {
            let created = try XCTUnwrap(app.workspace.activeTab).id
            XCTAssertNotEqual(app.workspace.hosts.terminals[created]?.generation, app.workspace.hosts.terminals[source]?.generation)
            try await TestSupport.eventually(timeout: .seconds(20)) { app.workspace.hosts.terminals[created]?.authenticated == true }
            XCTAssertEqual(app.workspace.liveHosts.filter { $0.id != .local }.count, 1)
        } else {
            XCTAssertEqual(app.workspace.current?.shows("tmux") == true, backend == "tmux")
            XCTAssertEqual(app.workspace.current?.shows("herdr") == true, backend == "herdr")
        }
        // The host menu creates a fresh plain SSH shell even from a tmux/herdr
        // space, so authorize its normalized configuration in every backend.
        try await SSHTestServer.authorize(arguments: session.launch.shell.arguments,
            executable: session.launch.shell.executable, grant: grant)
        try await PresentationTestSupport.chooseNewSpace(in: app.workspace, host: host)
        try await TestSupport.eventually { app.workspace.current?.hostID == host && app.workspace.currentMachine != .local }
        XCTAssertNotEqual(app.workspace.current?.shows("tmux"), true); XCTAssertNotEqual(app.workspace.current?.shows("herdr"), true)
        } catch { await cleanup(); throw error }
        await cleanup()
    }
}
