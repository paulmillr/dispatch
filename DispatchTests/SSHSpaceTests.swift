import AppKit
import Darwin
import XCTest
@testable import DispatchApp

@MainActor
final class SSHSpaceTests: RecordedCase {
    /// A host-scoped plain-space action must keep the actual SSH destination, not just the sidebar host label.
    func testNewPlainSpaceOnRemoteHostRunsOnThatHost() async throws {
        let app = try await TmuxWalkthrough(autoClose: true)
        defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer()
        defer { await AppReplay.retire { await server.stop() } }
        let origin = try XCTUnwrap(app.workspace.activeTab?.id)
        let login = try await app.login(server, surface: origin)
        let host = try XCTUnwrap(app.workspace.current?.hostID)
        XCTAssertNotEqual(host, .local)
        let previous = app.workspace.selectedSpace
        _ = try await PresentationTestSupport.capture(app.window, named: "remote-plain-before", in: "new-space-validation")
        do {
            // This is the menu's real option action, including its host and native backend.
            try await PresentationTestSupport.chooseNewSpace(in: app.workspace, host: host)
            try await app.wait { app.workspace.selectedSpace != previous }
            let tab = try XCTUnwrap(app.workspace.activeTab)
            XCTAssertEqual(app.workspace.current?.hostID, host)
            XCTAssertEqual(tab.machine, .ssh(login.launch.shell),
                "Workspace.newSpace must not launch a local shell for a remote host; launch=\(String(describing: tab.launchCommand))")
            XCTAssertEqual(app.runtime.owningMachine(for: tab), .ssh(login.launch.shell))
            try await app.wait {
                app.runtime.views[tab.id]?.surface != nil && app.workspace.activeTab?.isConnecting == false
            }
            let terminal = try XCTUnwrap(app.runtime.views[tab.id])
            // The fixture's SSH port proves execution on its server; input echo cannot contain the expanded marker.
            TerminalTestSupport.send("printf 'NEW_PLAIN_%s_%s\\n' REMOTE \"${SSH_CONNECTION##* }\"", to: terminal)
            try await TestSupport.eventually(timeout: .seconds(10), diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
                TerminalTestSupport.screen(terminal: terminal).contains("NEW_PLAIN_REMOTE_\(server.port)")
            }
            _ = try await PresentationTestSupport.capture(app.window, named: "remote-plain-usable", in: "new-space-validation")
        } catch {
            _ = try? await PresentationTestSupport.capture(app.window, named: "remote-plain-failed", in: "new-space-validation")
            throw error
        }
    }

    /// Live: after an explicit Disconnect the host's tmux space stays, offline, on
    /// its stopped helper; once the host is back on a new login, New tmux space must open a space there, not ask the
    /// stopped helper (whose create does nothing).
    func testNewTmuxSpaceOpensAfterDisconnectAndANewLogin() async throws {
        let app = try await TmuxWalkthrough(autoClose: true)
        defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer()
        defer { await AppReplay.retire { await server.stop() } }
        let origin = try XCTUnwrap(app.workspace.activeTab?.id)
        _ = try await app.login(server, surface: origin)
        let host = try XCTUnwrap(app.workspace.current?.hostID)
        // The host menu's New tmux space action (NewSpaceMenu: Workspace.newSpace(on:backend:)).
        app.workspace.newSpace(on: host, backend: .tmux)
        try await app.wait { app.workspace.current?.structured == true && app.workspace.current?.hostID == host }
        app.runtime.hosts.disconnect(host)
        try await app.wait { !app.runtime.hosts.canDisconnect(host) }
        app.workspace.newLocalSpace()
        let again = try XCTUnwrap(app.workspace.activeTab?.id)
        _ = try await app.login(server, surface: again)
        try await app.wait { app.workspace.current?.hostID == host }
        let before = Set(app.workspace.spaces.map(\.id))
        app.workspace.newSpace(on: host, backend: .tmux)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "spaces: \(app.workspace.spaces.map { ($0.name, $0.hostID, $0.structured) })") {
            app.workspace.spaces.contains { !before.contains($0.id) && $0.structured && $0.hostID == host }
        }
    }

    /// A host-scoped action must use that host's live route even if its selected source has lost its terminal binding.
    func testNewPlainSpaceOnRemoteHostIgnoresLocalSourceMachine() async throws {
        let app = try await TmuxWalkthrough(autoClose: true)
        defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer()
        defer { await AppReplay.retire { await server.stop() } }
        let origin = try XCTUnwrap(app.workspace.activeTab?.id)
        let login = try await app.login(server, surface: origin)
        let host = try XCTUnwrap(app.workspace.current?.hostID)
        XCTAssertNotEqual(host, .local)
        // Reproduce the captured state: a remote-labelled selected source whose unbound tab defaults to local.
        // The real login above leaves an authorized remote helper available for this host.
        var source = Space(name: "Unbound remote source", directory: app.workspace.defaultDirectory)
        source.hostID = host
        app.workspace.addSpace(source)
        XCTAssertEqual(app.workspace.activeTab?.machine, .local)
        let previous = app.workspace.selectedSpace
        do {
            try await PresentationTestSupport.chooseNewSpace(in: app.workspace, host: host)
            try await app.wait { app.workspace.selectedSpace != previous }
            let tab = try XCTUnwrap(app.workspace.activeTab)
            XCTAssertEqual(app.workspace.current?.hostID, host)
            XCTAssertEqual(app.runtime.owningMachine(for: tab), .ssh(login.launch.shell),
                "A remote host's New Space must not inherit a stale local source machine")
            try await app.wait {
                app.runtime.views[tab.id]?.surface != nil && app.workspace.activeTab?.isConnecting == false
            }
            let terminal = try XCTUnwrap(app.runtime.views[tab.id])
            TerminalTestSupport.send("printf 'HOST_ROUTE_%s_%s\\n' REMOTE \"${SSH_CONNECTION##* }\"", to: terminal)
            try await TestSupport.eventually(timeout: .seconds(10), diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
                TerminalTestSupport.screen(terminal: terminal).contains("HOST_ROUTE_REMOTE_\(server.port)")
            }
            _ = try await PresentationTestSupport.capture(app.window, named: "host-route-remote", in: "new-space-validation")
        } catch {
            _ = try? await PresentationTestSupport.capture(app.window, named: "host-route-failed", in: "new-space-validation")
            throw error
        }
    }

    /// Begin on an imported remote tmux pane, then repeat the host-menu plain action from each new remote native pane.
    func testNewPlainSpaceFromImportedRemotePaneStaysRemote() async throws {
        let app = try await TmuxWalkthrough(autoClose: true)
        defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer()
        defer { await AppReplay.retire { await server.stop() } }
        let origin = try XCTUnwrap(app.workspace.activeTab?.id)
        _ = try await app.login(server, surface: origin)
        try await app.attach(); try await app.ready()
        let host = try XCTUnwrap(app.workspace.current?.hostID)
        XCTAssertNotEqual(host, .local)
        XCTAssertNotNil(app.workspace.current?.backend, "Begin from a helper-imported remote tmux pane")
        for iteration in 1...3 {
            let previous = app.workspace.selectedSpace
            _ = try await PresentationTestSupport.capture(app.window, named: "imported-plain-before-\(iteration)", in: "new-space-validation")
            do {
                try await PresentationTestSupport.chooseNewSpace(in: app.workspace, host: host)
                try await app.wait { app.workspace.selectedSpace != previous }
                // Native SSH panes have no structured backend; wait until the remote helper owns their surface.
                try await app.wait {
                    guard let space = app.workspace.current, space.remote != nil,
                          let tab = space.activeTab, tab.terminal != nil, !tab.isConnecting else { return false }
                    return TerminalTestSupport.loggedIn(app.runtime, tab.id)
                }
                let tab = try XCTUnwrap(app.workspace.activeTab)
                XCTAssertEqual(app.workspace.current?.hostID, host)
                guard case .ssh(let shell) = app.runtime.owningMachine(for: tab) else {
                    _ = try? await PresentationTestSupport.capture(app.window, named: "imported-plain-local-\(iteration)", in: "new-space-validation")
                    return XCTFail("Imported remote pane lost its owning SSH host; raw=\(tab.machine), launch=\(String(describing: tab.launchCommand))")
                }
                XCTAssertEqual(shell.destination, server.destination)
                try await app.wait { app.runtime.views[tab.id]?.surface != nil }
                let terminal = try XCTUnwrap(app.runtime.views[tab.id])
                let marker = "PLAIN \(iteration) REMOTE PORT \(server.port)"
                TerminalTestSupport.send("printf 'PLAIN %s REMOTE PORT %s\\n' \(iteration) \"${SSH_CONNECTION##* }\"", to: terminal)
                try await TestSupport.eventually(timeout: .seconds(10), diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
                    TerminalTestSupport.screen(terminal: terminal).contains(marker)
                }
                // Model text may precede a compositor frame: await the actual pixels, not an arbitrary delay.
                try await TestSupport.eventually(timeout: .seconds(10)) {
                    let snapshot = try await PresentationTestSupport.capture(app.window,
                        named: "imported-plain-usable-\(iteration)", in: "new-space-validation", published: true)
                    return try snapshot.reads([marker])
                }
            } catch {
                _ = try? await PresentationTestSupport.capture(app.window, named: "imported-plain-failed-\(iteration)", in: "new-space-validation")
                throw error
            }
        }
    }

    func testConnectingSpinnerPrecedesAuthenticationAndClearsOnFailure() async throws {
        let pointer = try parkPointer(); defer { if let pointer { CGWarpMouseCursorPosition(pointer) } }
        let iterations = [false, true]
        for tmux in iterations {
            try await AppReplay.lifetime(tmux == iterations.last) {
            let app = try await TmuxWalkthrough(autoClose: true)
            defer { await AppReplay.retire { await app.close() } }
            app.controller.settings.values.hideSingleSpace = false
            if tmux { try await app.attach(); try await app.ready() }
            let terminalID = try XCTUnwrap(app.workspace.activeSurfaceID)
            try await app.wait { app.runtime.views[terminalID].map { !TerminalTestSupport.screen(terminal: $0).isEmpty } == true }
            let terminal = try XCTUnwrap(app.runtime.views[terminalID])
            // TCP connects, but this listener never sends the SSH banner. No
            // privileged daemon, remote helper or credentials are needed.
            var listener = socket(AF_INET, SOCK_STREAM, 0)
            guard listener >= 0 else { throw POSIXError(.EIO) }
            defer { if listener >= 0 { Darwin.close(listener) } }
            var address = sockaddr_in()
            address.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
            address.sin_family = sa_family_t(AF_INET); address.sin_addr.s_addr = inet_addr("127.0.0.1")
            // The port is the OS's choice: recorded (replay's ssh never connects to it).
            let port = try await System.act("test.listener", "127.0.0.1") {
                try withUnsafeMutablePointer(to: &address) { pointer in
                    try pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) { address in
                        var length = socklen_t(MemoryLayout<sockaddr_in>.size)
                        guard Darwin.bind(listener, address, length) == 0, getsockname(listener, address, &length) == 0,
                              listen(listener, 1) == 0 else { throw POSIXError(.EIO) }
                        return UInt16(bigEndian: pointer.pointee.sin_port)
                    }
                }
            }
            let arguments = ["-F", "/dev/null", "-o", "BatchMode=yes", "-o", "ConnectTimeout=20", "-p", String(port), "127.0.0.1"]
            try await SSHTestServer.authorize(arguments: arguments, grant: .init(profile: .statistics))
            let command: String
            if tmux {
                // This externally created /bin/sh pane predates Dispatch's
                // shell integration; invoke `--ssh-launch` explicitly.
                command = ([System.executable.path, "--ssh-launch"] + arguments)
                    .map(ShellQuoting.quote).joined(separator: " ")
            } else { command = "ssh " + arguments.map(ShellQuoting.quote).joined(separator: " ") }
            TerminalTestSupport.send(command + "; printf 'SSH_SPINNER_%s\\n' FINISHED", to: terminal)
            try await TestSupport.eventually(timeout: .seconds(5), diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
                app.workspace.hostMoveMotion.connecting.contains(terminalID)
            }
            XCTAssertTrue(app.runtime.ssh.links.isEmpty)
            XCTAssertNil(app.runtime.ssh.machine(for: terminalID), "Progress must not start auxiliary helper channels before authentication")
            try await Task.sleep(for: .milliseconds(150))
            let first = try await PresentationTestSupport.capture(app.window, named: tmux ? "ssh-connecting-tmux" : "ssh-connecting-plain", in: "motion-validation")
            try await Task.sleep(for: .milliseconds(220))
            let second = try await PresentationTestSupport.capture(app.window)
            let before = amberPixels(first.bitmap), after = amberPixels(second.bitmap)
            XCTAssertGreaterThan(before.count, 20, "The amber connection arcs must be visible")
            XCTAssertNotEqual(before, after, "The connection arcs must visibly rotate")
            let sidebarEdge = Int(250 * app.window.backingScaleFactor)
            XCTAssertTrue(before.contains { $0 % first.bitmap.pixelsWide < sidebarEdge }, "Space row spinner")
            XCTAssertTrue(before.contains { $0 % first.bitmap.pixelsWide > sidebarEdge }, "Tab header spinner")
            Darwin.close(listener); listener = -1
            try await TestSupport.eventually(timeout: .seconds(5), diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
                !app.workspace.hostMoveMotion.connecting.contains(terminalID)
                    && TerminalTestSupport.screen(terminal: terminal).contains("SSH_SPINNER_FINISHED")
            }
        }
        }
    }

    private func amberPixels(_ bitmap: NSBitmapImageRep) -> Set<Int> {
        var result: Set<Int> = []
        // Chrome occupies the top of this fixture; exclude the terminal text.
        for y in 0..<min(bitmap.pixelsHigh, 250) {
            for x in 0..<bitmap.pixelsWide {
                guard let color = bitmap.colorAt(x: x, y: y)?.usingColorSpace(.deviceRGB) else { continue }
                if color.redComponent > 0.65, color.greenComponent > 0.5,
                   color.redComponent - color.greenComponent > 0.08,
                   color.greenComponent - color.blueComponent > 0.15 { result.insert(y * bitmap.pixelsWide + x) }
            }
        }
        return result
    }

    /// sshd starts the helper with the system PATH. Only the interactive shell adds the tmux installation.
    func testSSHTmuxAttachWithTmuxOnlyOnTheShellPath() async throws {
        let app = try await TmuxWalkthrough(autoClose: true); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(grant: .init(profile: .full), systemPathOnly: true)
        defer { await AppReplay.retire { await server.stop() } }
        let login = try XCTUnwrap(app.workspace.activeTab?.id)
        _ = try await app.login(server, surface: login)
        _ = try await app.server(["new-session", "-d", "-s", "other", "/bin/sh"])
        let tools = (TestSupport.tool("tmux") as NSString).deletingLastPathComponent
        try await app.attach(command: "export PATH=\(ShellQuoting.quote(tools)):$PATH; tmux -L \(app.socket) -CC attach -t edge")
        try await app.ready()
        try await app.wait { !app.workspace.allTabIDs.contains(login) }
        let space = try XCTUnwrap(app.workspace.current)
        let helper = try XCTUnwrap(app.workspace.helper(space))
        let tmux = try XCTUnwrap(helper.multiplexers.first { $0.kind == .tmux })
        XCTAssertNil(tmux.program, "Only the interactive shell can find tmux")
        let clients = try await app.server(["list-clients", "-F", "#{session_name}"])
        XCTAssertEqual(clients.split(separator: "\n"), ["edge"])
        XCTAssertEqual(app.workspace.spaces.count, 1)
    }

    /// The same host and session attached from a second ssh login: one space, not two. The new attach selects the space
    /// there is, its own client leaves the server and its login closes.
    func testAttachingAShownSessionFromAnotherLoginSelectsItsSpace() async throws {
        let app = try await TmuxWalkthrough(autoClose: true); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        _ = try await app.server(["new-window", "-d", "/bin/sh"])
        _ = try await app.login(server, surface: try XCTUnwrap(app.workspace.activeTab?.id))
        try await app.attach(); try await app.ready()
        let space = try XCTUnwrap(app.workspace.current), tabs = space.tabs.map(\.id)
        app.workspace.newLocalSpace()
        let login = try XCTUnwrap(app.workspace.activeTab?.id)
        _ = try await app.login(server, surface: login)
        try await app.attach()
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: "spaces: \(app.workspace.spaces.map { ($0.id, $0.name, $0.remote) })") {
            app.runtime.views[login] == nil && app.settled && app.runtime.ssh.links.count == 1
        }
        XCTAssertEqual(app.workspace.spaces.map(\.id), [space.id], "The session shows once")
        XCTAssertEqual(app.workspace.selectedSpace, space.id)
        XCTAssertEqual(app.workspace.current?.remote, space.remote)
        XCTAssertEqual(app.workspace.current?.tabs.map(\.id), tabs)
        XCTAssertTrue(app.workspace.detached.isEmpty)
        try await app.ready()
        let clients = try await app.controlClients()
        XCTAssertEqual(clients, 1, "The second client left the server")
    }

    /// Another session of the same server from a second login is its own space.
    func testAttachingAnotherSessionFromAnotherLoginAddsItsSpace() async throws {
        let app = try await TmuxWalkthrough(autoClose: true); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        _ = try await app.server(["new-session", "-d", "-s", "other", "/bin/sh"])
        _ = try await app.login(server, surface: try XCTUnwrap(app.workspace.activeTab?.id))
        try await app.attach(); try await app.ready()
        let space = try XCTUnwrap(app.workspace.selectedSpace)
        app.workspace.newLocalSpace()
        _ = try await app.login(server, surface: try XCTUnwrap(app.workspace.activeTab?.id))
        try await app.attach(command: "\(ShellQuoting.quote(TestSupport.tool("tmux"))) -u -L \(app.socket) -CC attach -t other")
        try await app.ready()
        XCTAssertEqual(app.workspace.spaces.count, 2)
        XCTAssertNotEqual(app.workspace.selectedSpace, space)
        XCTAssertTrue(app.workspace.spaces.allSatisfy(\.structured))
        let clients = try await app.controlClients()
        XCTAssertEqual(clients, 2)
    }

    /// A second login because the first one's link fell silent, before the app noticed: the connection that does not
    /// answer keeps nothing back, and the session opens over the new one.
    func testAttachingAgainWhileTheFirstConnectionIsStalledShowsTheSession() async throws {
        let app = try await TmuxWalkthrough(autoClose: true); defer { await AppReplay.retire { await app.close() } }
        // Without UDP: each login has a helper of its own on the host.
        let server = try await SSHTestServer(grant: .init(profile: .full)); defer { await AppReplay.retire { await server.stop() } }
        _ = try await app.login(server, surface: try XCTUnwrap(app.workspace.activeTab?.id))
        try await app.attach(); try await app.ready()
        let stalled = try XCTUnwrap(app.workspace.current), helper = try XCTUnwrap(app.workspace.helper(stalled))
        app.workspace.newLocalSpace()
        let login = try XCTUnwrap(app.workspace.activeTab?.id)
        try await app.wait { app.settled }
        try await server.signalHelpers("STOP")
        var silent = true
        defer { if silent { await AppReplay.retire { try? await server.signalHelpers("CONT") } } }
        _ = try await app.login(server, surface: login)
        let terminal = try XCTUnwrap(app.runtime.views[login])
        TerminalTestSupport.send(app.attachCommand(), to: terminal)
        try await TestSupport.eventually(timeout: .seconds(45), diagnostic: "spaces: \(app.workspace.spaces.map { ($0.id, $0.name, $0.remote) })") {
            app.workspace.current.map { $0.structured && $0.remote != nil && $0.remote != stalled.remote } == true
        }
        XCTAssertFalse(helper.stopped)
        XCTAssertFalse(helper.offline(stalled), "The app had not noticed that the first link fell silent")
        XCTAssertTrue(app.workspace.spaces.contains { $0.id == stalled.id })
        // What the app sent to the silent link is answered before the test ends: the order would depend on timing.
        try await server.signalHelpers("CONT")
        silent = false
        try await app.ready()
        try await app.wait { app.settled }
    }

    /// The SSH login running tmux -CC becomes the remote helper's hidden gateway while its own shell stays in this
    /// Mac's topology. A later local topology (a new local space) must not show that login again: neither while it
    /// carries tmux, nor after the last tmux space closes and the gateway ends.
    func testSSHTmuxHandoffLoginNeverReturnsAsASpace() async throws {
        let app = try await TmuxWalkthrough(autoClose: true); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        let login = try XCTUnwrap(app.workspace.activeTab?.id)
        let sidebar = app.sidebarShown()
        _ = try await app.login(server, surface: login)
        try await app.attach(); try await app.ready()
        try await app.wait { !app.workspace.allTabIDs.contains(login) }
        XCTAssertFalse(sidebar.withLock { $0 }, "One space throughout: the SSH login's handoff to tmux must not show the sidebar")
        let tmux = try XCTUnwrap(app.workspace.selectedSpace)
        func newLocalSpace() async throws -> UUID {
            app.workspace.newLocalSpace()
            let created = try XCTUnwrap(app.workspace.selectedSpace)
            // This Mac's helper adopts the space once its topology shows the new terminal.
            try await app.wait { app.workspace.spaces.first { $0.id == created }?.backend != nil }
            return created
        }
        let first = try await newLocalSpace()
        XCTAssertEqual(app.workspace.spaces.map(\.id), [tmux, first], "The hidden SSH login must not return as a space")
        app.controller.closeSpace(tmux)
        try await app.wait { app.runtime.views[login] == nil && !app.workspace.spaces.contains(where: \.structured) }
        let second = try await newLocalSpace()
        XCTAssertEqual(app.workspace.spaces.map(\.id), [first, second], "The ended gateway's SSH login must not return as a space")
    }

    /// A reconnect replaces the remote helper whose gateway hid the SSH login. The replacement carries the hidden
    /// login on: a later local topology (a new local space) must not show it with its tmux -CC history, and closing
    /// the last tmux space still ends it.
    func testSSHTmuxHandoffLoginStaysHiddenAcrossReconnect() async throws {
        let app = try await TmuxWalkthrough(autoClose: true); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        let login = try XCTUnwrap(app.workspace.activeTab?.id)
        _ = try await app.login(server, surface: login)
        try await app.attach(); try await app.ready()
        try await app.wait { !app.workspace.allTabIDs.contains(login) }
        let tmux = try XCTUnwrap(app.workspace.selectedSpace)
        let tab = try XCTUnwrap(app.workspace.activeTab?.id)
        let host = try XCTUnwrap(app.workspace.hosts.terminals[tab]?.host)
        app.runtime.hosts.disconnect(host)
        try await app.wait { app.runtime.hosts.reconnect.state(for: tab) != nil }
        app.runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: tab)
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: "spaces: \(app.workspace.spaces.map { ($0.id, $0.structured, $0.remote) })") {
            app.runtime.hosts.reconnect.state(for: tab) == nil
                && app.workspace.spaces.contains { $0.id == tmux && $0.structured && $0.remote != nil && !app.workspace.helper($0)!.stopped }
        }
        func newLocalSpace() async throws -> UUID {
            app.workspace.newLocalSpace()
            let created = try XCTUnwrap(app.workspace.selectedSpace)
            try await app.wait { app.workspace.spaces.first { $0.id == created }?.backend != nil }
            return created
        }
        let first = try await newLocalSpace()
        XCTAssertEqual(app.workspace.spaces.map(\.id), [tmux, first], "The reconnected SSH login must stay hidden")
        app.controller.closeSpace(tmux)
        try await app.wait { app.runtime.views[login] == nil && !app.workspace.spaces.contains(where: \.structured) }
        let second = try await newLocalSpace()
        XCTAssertEqual(app.workspace.spaces.map(\.id), [first, second], "The ended gateway's SSH login must not return as a space")
    }

    /// An explicit Disconnect ends the hidden login with the route it carried: it never comes back as a local space.
    func testDisconnectAfterAnSSHTmuxHandoffBringsNoHiddenLoginBack() async throws {
        let app = try await TmuxWalkthrough(autoClose: true); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        let login = try XCTUnwrap(app.workspace.activeTab?.id)
        _ = try await app.login(server, surface: login)
        try await app.attach(); try await app.ready()
        try await app.wait { !app.workspace.allTabIDs.contains(login) }
        let host = try XCTUnwrap(app.workspace.current?.hostID)
        app.runtime.hosts.disconnect(host)
        try await app.wait { !app.runtime.hosts.canDisconnect(host) }
        try await TestSupport.pause(for: .seconds(3))
        XCTAssertFalse(app.workspace.allTabIDs.contains(login), "The hidden SSH login must not return as a space")
        XCTAssertFalse(app.workspace.spaces.contains { $0.hostID == .local }, "no local space appears: \(app.workspace.spaces.map { ($0.name, $0.hostID) })")
    }

    /// The hidden SSH login's launcher ends while offline, so recovery logs in through a temporary tab: the login's
    /// leftover shell ends with the replaced helper's gateway instead of returning as a space.
    func testSSHTmuxHandoffLoginEndsWhenRecoveryLogsInElsewhere() async throws {
        let app = try await TmuxWalkthrough(autoClose: true); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        let login = try XCTUnwrap(app.workspace.activeTab?.id)
        _ = try await app.login(server, surface: login)
        try await app.attach(); try await app.ready()
        try await app.wait { !app.workspace.allTabIDs.contains(login) }
        let tmux = try XCTUnwrap(app.workspace.selectedSpace)
        let tab = try XCTUnwrap(app.workspace.activeTab?.id)
        let host = try XCTUnwrap(app.workspace.hosts.terminals[tab]?.host)
        app.runtime.hosts.disconnect(host)
        try await app.wait { app.runtime.hosts.reconnect.state(for: tab) != nil }
        app.runtime.ssh.closeTab(login)
        app.runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: tab)
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: "spaces: \(app.workspace.spaces.map { ($0.id, $0.name, $0.structured, $0.remote) })") {
            app.runtime.hosts.reconnect.state(for: tab) == nil && app.workspace.spaces.map(\.id) == [tmux]
                && !app.workspace.helper(app.workspace.spaces[0])!.stopped
        }
        try await app.wait { app.runtime.views[login] == nil }
        app.workspace.newLocalSpace()
        let created = try XCTUnwrap(app.workspace.selectedSpace)
        try await app.wait { app.workspace.spaces.first { $0.id == created }?.backend != nil }
        XCTAssertEqual(app.workspace.spaces.map(\.id), [tmux, created], "The ended SSH login must not return as a space")
    }

    func testRemoteTmuxPopupCreatesBackendAndLocalSpaces() async throws {
        let app = try await TmuxWalkthrough(autoClose: true)
        defer { await AppReplay.retire { await app.close() } }
        let root = URL(fileURLWithPath: "/tmp/hs-\(System.uuid().uuidString.prefix(8))")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: root) } }
        let key = root.appendingPathComponent("key").path
        try TestSupport.testKey(to: key)
        let port = try await System.observe("port.available", root.path) { try availablePort() }
        let config = root.appendingPathComponent("sshd_config")
        try """
        ListenAddress 127.0.0.1
        Port \(port)
        HostKey \(key)
        AuthorizedKeysFile \(key).pub
        PidFile \(root.path)/pid
        StrictModes no
        UsePAM no
        PasswordAuthentication no
        KbdInteractiveAuthentication no
        PubkeyAuthentication yes
        LogLevel ERROR
        """.write(to: config, atomically: true, encoding: .utf8)
        let daemon = Process()
        daemon.executableURL = URL(fileURLWithPath: "/usr/sbin/sshd")
        daemon.arguments = ["-D", "-e", "-f", config.path]
        daemon.standardOutput = FileHandle.nullDevice; daemon.standardError = FileHandle.nullDevice
        let child = try await System.Child(daemon)
        defer { await AppReplay.retire { await child.stop() } }
        try await TestSupport.eventually(diagnostic: "Test SSH server did not start") {
            System.process("port.accepting", port) { self.acceptingConnections(port) }
        }
        let sourceID = try XCTUnwrap(app.workspace.activeTab?.id)
        try await app.wait { app.runtime.views[sourceID].map { !TerminalTestSupport.screen(terminal: $0).isEmpty } == true }
        let options = ["-F", "/dev/null", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=/dev/null",
                       "-o", "LogLevel=ERROR", "-o", "IdentitiesOnly=yes", "-i", key, "-p", String(port)]
        let host = System.machine.name + "@127.0.0.1"
        let command = ["/usr/bin/ssh"] + options + ["-tt", host, "\(ShellQuoting.quote(TestSupport.tool("tmux"))) -u -L \(app.socket) -CC attach -t edge"]
        try await app.attach(command: "TERM=xterm-256color " + command.map(ShellQuoting.quote).joined(separator: " "))
        try await app.ready()
        try await app.wait { if case .ssh = app.workspace.currentMachine { return true }; return false }
        try await TestSupport.eventually(timeout: .seconds(10)) {
            app.workspace.current?.hostID != .local
        }
        let remoteSpace = try XCTUnwrap(app.workspace.selectedSpace), backend = try XCTUnwrap(app.workspace.current?.backend)
        try await PresentationTestSupport.chooseNewSpace("New tmux space", in: app.workspace, host: try XCTUnwrap(app.workspace.current?.hostID))
        try await app.wait { app.workspace.selectedSpace != remoteSpace && app.workspace.current?.structured == true }
        XCTAssertEqual(app.workspace.current?.backend, backend, "The new space belongs to the same tmux session")
        XCTAssertEqual(app.workspace.spaces.filter { $0.structured }.count, 2)
        guard case .ssh(let shell) = app.workspace.currentMachine else { return XCTFail("Expected the original SSH host") }
        XCTAssertEqual(shell.destination, host)
        XCTAssertTrue(app.attached)
        app.workspace.selectSpace(remoteSpace)
        try await app.ready()
        try await SSHTestServer.authorize(arguments: shell.arguments, executable: shell.executable,
            grant: .init(profile: .ordinary))
        try await PresentationTestSupport.chooseNewSpace(in: app.workspace, host: try XCTUnwrap(app.workspace.current?.hostID))
        try await app.wait { app.workspace.selectedSpace != remoteSpace && app.workspace.current?.shows("tmux") != true }
        let tab = try XCTUnwrap(app.workspace.activeTab)
        XCTAssertEqual(tab.machine, .ssh(shell))
        XCTAssertEqual(app.workspace.current?.structured, false)
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: "Host=\(String(describing: app.workspace.hosts.terminals[tab.id])), sheet=\(app.window.attachedSheet != nil), foreground=\(String(describing: app.runtime.views[tab.id]?.foregroundPID)), viewMachine=\(String(describing: app.runtime.views[tab.id]?.machine))\n" + (app.runtime.views[tab.id].map { TerminalTestSupport.screen(terminal: $0) } ?? "missing shell")) {
            app.workspace.hosts.terminals[tab.id]?.state == .unverified
        }
        try await app.wait { app.runtime.views[tab.id].map { !TerminalTestSupport.screen(terminal: $0).isEmpty } == true }
        let plain = try XCTUnwrap(app.runtime.views[tab.id])
        TerminalTestSupport.send("printf 'LOCAL_PLAIN_%s\\n' \"${TMUX-unset}\"", to: plain)
        try await TestSupport.eventually(diagnostic: TerminalTestSupport.screen(terminal: plain)) {
            TerminalTestSupport.screen(terminal: plain).contains("LOCAL_PLAIN_unset")
        }
        XCTAssertTrue(app.attached, "The tmux session stays attached")
        XCTAssertNil(app.runtime.helpers[.local]?.error)
    }

    private func availablePort() throws -> UInt16 {
        let fd = socket(AF_INET, SOCK_STREAM, 0)
        guard fd >= 0 else { throw POSIXError(.EIO) }
        defer { Darwin.close(fd) }
        var address = sockaddr_in()
        address.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        address.sin_family = sa_family_t(AF_INET)
        address.sin_addr.s_addr = inet_addr("127.0.0.1")
        return try withUnsafeMutablePointer(to: &address) { pointer in
            try pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) { address in
                var length = socklen_t(MemoryLayout<sockaddr_in>.size)
                guard Darwin.bind(fd, address, length) == 0, getsockname(fd, address, &length) == 0 else { throw POSIXError(.EIO) }
                return UInt16(bigEndian: pointer.pointee.sin_port)
            }
        }
    }

    private func acceptingConnections(_ port: UInt16) -> Bool {
        let fd = socket(AF_INET, SOCK_STREAM, 0)
        guard fd >= 0 else { return false }
        defer { Darwin.close(fd) }
        var address = sockaddr_in()
        address.sin_len = UInt8(MemoryLayout<sockaddr_in>.size); address.sin_family = sa_family_t(AF_INET)
        address.sin_addr.s_addr = inet_addr("127.0.0.1"); address.sin_port = port.bigEndian
        return withUnsafePointer(to: &address) { pointer in
            pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) { Darwin.connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) == 0 }
        }
    }
}

extension SSHSpaceTests {
    /// The physical pointer, wherever an earlier test left it, can rest on the tab header, whose hover shows the close
    /// button instead of the spinner. Park it right of the walkthrough's 1120-point window (at the screen's origin).
    func parkPointer() throws -> CGPoint? {
        let previous = CGEvent(source: nil)?.location
        let desktop = try XCTUnwrap(NSScreen.screens.first).frame
        XCTAssertEqual(CGWarpMouseCursorPosition(CGPoint(x: min(desktop.maxX - 20, desktop.minX + 1220), y: desktop.height / 2)), .success)
        return previous
    }
}
