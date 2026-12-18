import DispatchCore
import AppKit
import XCTest
@testable import DispatchApp

@MainActor
final class NativeTabCloseTests: RecordedCase {
    /// As the phone's Close: a tab whose every pane runs an agent with its turn over closes without asking; a pane
    /// without one, an agent working or waiting, or one that exited leaves it to the helper's check. A busy server
    /// tab's question names the agent and its state, else nothing.
    func testFinishedAgentsCloseWithoutAskingAndTheQuestionNamesWhatRuns() {
        let chat = TerminalRuntime.shared.chat
        let first = System.uuid(), second = System.uuid()
        defer { chat.close(first); chat.close(second) }
        XCTAssertFalse(AppDelegate.agentsFinished([]))
        XCTAssertFalse(AppDelegate.agentsFinished([first]), "No agent")
        let agent = chat.session(for: first)
        agent.active = true
        XCTAssertTrue(AppDelegate.agentsFinished([first]))
        agent.busy = true
        XCTAssertFalse(AppDelegate.agentsFinished([first]), "Working")
        agent.busy = false
        XCTAssertFalse(AppDelegate.agentsFinished([first, second]), "Every pane")
        let other = chat.session(for: second)
        other.active = true
        XCTAssertTrue(AppDelegate.agentsFinished([first, second]))
        other.agentExited = true
        XCTAssertFalse(AppDelegate.agentsFinished([first, second]), "Exited")

        let tail = " Terminating ends it; Detach keeps it running on the server."
        XCTAssertEqual(AppDelegate.closeQuestion(agent: "Codex", working: true, waiting: false), "Codex is still working." + tail)
        XCTAssertEqual(AppDelegate.closeQuestion(agent: "Claude Code", working: false, waiting: true), "Claude Code is waiting for you." + tail)
        XCTAssertEqual(AppDelegate.closeQuestion(agent: "Pi", working: false, waiting: false), "Pi is still running." + tail)
        XCTAssertEqual(AppDelegate.closeQuestion(agent: nil, working: false, waiting: false), "Something is still running in it." + tail)
    }

    /// ⌘W's neighbor (docs/architecture.md, Closing): an emptied pane hands focus to the pane beside it in pane order,
    /// next or else previous, never back to the first.
    func testAnEmptiedPaneHandsFocusToItsNeighbor() throws {
        let a = TerminalTab(directory: "/"), b = TerminalTab(directory: "/"), c = TerminalTab(directory: "/")
        var space = Space(name: "panes", tab: a)
        space.panes[0].tabs += [b, c]
        var layout = WorkspaceLayout(spaces: [space], selectedSpace: space.id)
        let first = layout.spaces[0].panes[0].id
        layout.splitTab(b.id, beside: first, edge: .right)
        let middle = try XCTUnwrap(layout.location(ofTab: b.id).map { layout.spaces[0].panes[$0.pane].id })
        layout.splitTab(c.id, beside: middle, edge: .right)
        let last = try XCTUnwrap(layout.location(ofTab: c.id).map { layout.spaces[0].panes[$0.pane].id })
        XCTAssertEqual(layout.spaces[0].layout.paneIDs, [first, middle, last])
        layout.spaces[0].focusedPane = middle
        _ = layout.detachTab(b.id)
        XCTAssertEqual(layout.spaces[0].focusedPane, last, "the next pane")
        _ = layout.detachTab(c.id)
        XCTAssertEqual(layout.spaces[0].focusedPane, first, "the last one's neighbor is the one before")
    }

    /// An emptied space's selection goes to the space beside it as the sidebar lists them: by host in tree order (here
    /// This Mac's spaces before the host's, whatever the stored order), in stored order when flat.
    func testAnEmptiedSpaceSelectsItsNeighborInTheSidebarsOrder() {
        for order in [SpaceOrder.tree, .flat] {
            let workspace = Workspace()
            workspace.spaceOrder = order
            var local = Space(name: "first", directory: "/"), remote = Space(name: "remote", directory: "/")
            let other = Space(name: "second", directory: "/")
            remote.hostID = HostID(rawValue: "ssh:fictional-host")
            local.usesDirectoryName = false
            workspace.updateLayout { $0 = WorkspaceLayout(spaces: [local, remote, other], selectedSpace: local.id) }
            workspace.updateLayout { $0.removeSpace(at: 0) }
            XCTAssertEqual(workspace.selectedSpace, order == .tree ? other.id : remote.id, "\(order)")
        }
    }

    func testPreparedNativeCloseRestoresOnDisconnect() async throws {
        let app = try await TmuxWalkthrough(server: false); defer { await AppReplay.retire { await app.close() } }
        try await app.wait { app.workspace.activeTab?.terminal != nil }
        app.workspace.newTab()
        try await app.wait { app.workspace.currentTabs.count == 2 && app.workspace.currentTabs.allSatisfy { $0.terminal != nil } }
        let tab = try XCTUnwrap(app.workspace.activeTab)
        let helper = try XCTUnwrap(app.workspace.helper(containing: tab.id))
        var finish: CheckedContinuation<Void, Never>?
        let task = helper.close(try XCTUnwrap(tab.terminal), policy: .prompt) {
            await withCheckedContinuation { finish = $0 }
        }
        let neighbor = app.workspace.activeSurfaceID
        XCTAssertFalse(app.workspace.allTabIDs.contains(tab.id))
        XCTAssertEqual(helper.tab(of: try XCTUnwrap(tab.terminal)), tab.id,
                       "A hidden native chat keeps the helper's terminal binding for its quit checks")
        XCTAssertNotNil(app.runtime.views[tab.id], "A hidden native chat still receives its helper-owned screen")
        try await TestSupport.eventually { finish != nil }
        let stopped = helper.stop(retaining: true)
        XCTAssertTrue(app.workspace.allTabIDs.contains(tab.id), "An unconfirmed quit must remain recoverable offline")
        XCTAssertEqual(app.workspace.activeSurfaceID, neighbor)
        XCTAssertNil(helper.closingSpace(containing: tab.id))
        finish?.resume()
        await task.value
        await stopped.value
        XCTAssertTrue(app.workspace.allTabIDs.contains(tab.id))
    }

    func testPreparedCloseHidesImmediatelyAndRestoresAfterFailure() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        _ = try await app.server(["new-window", "-d", "-n", "keeper", "/bin/sh"])
        try await app.attach(); try await app.ready()
        let tab = try XCTUnwrap(app.workspace.activeTab)
        let helper = try XCTUnwrap(app.workspace.helper(containing: tab.id))
        let node = try XCTUnwrap(tab.terminal)
        var finish: CheckedContinuation<Void, any Error>?
        let task = helper.close(node, policy: .prompt) {
            try await withCheckedThrowingContinuation { finish = $0 }
        }
        XCTAssertFalse(app.workspace.allTabIDs.contains(tab.id), "The close publishes before any async work")
        let neighbor = try XCTUnwrap(app.workspace.activeTab?.id)
        XCTAssertNotEqual(neighbor, tab.id)
        XCTAssertNotNil(app.runtime.views[tab.id], "The quitting agent must keep its terminal")
        XCTAssertEqual(app.workspace.space(containingTab: tab.id)?.tabs.first { $0.id == tab.id }?.terminal, node)
        try await TestSupport.eventually { finish != nil }
        // Another topology must not flash the closing tab back into the strip.
        _ = try await app.server(["new-window", "-d", "-n", "topology-during-quit", "/bin/sh"])
        try await app.wait { app.workspace.current?.windows.contains { $0.name == "topology-during-quit" } == true }
        XCTAssertFalse(app.workspace.allTabIDs.contains(tab.id))
        finish?.resume(throwing: HerdrFailure("Quit refused"))
        await task.value
        XCTAssertTrue(app.workspace.allTabIDs.contains(tab.id))
        XCTAssertEqual(app.workspace.activeTab?.id, neighbor, "Recovery must not steal focus")
        XCTAssertEqual(helper.error, "Quit refused")
        XCTAssertNil(helper.closingSpace(containing: tab.id))
        XCTAssertNotNil(app.runtime.views[tab.id])
    }

    func testPreparedCloseWaitsBeforeEndingTerminalAndReleasesItAfterward() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        _ = try await app.server(["new-window", "-d", "-n", "keeper", "/bin/sh"])
        try await app.attach(); try await app.ready()
        let tab = try XCTUnwrap(app.workspace.activeTab)
        let pane = try XCTUnwrap(app.target(tab))
        let helper = try XCTUnwrap(app.workspace.helper(containing: tab.id))
        var finish: CheckedContinuation<Void, Never>?
        let task = helper.close(try XCTUnwrap(tab.terminal), policy: .prompt) {
            await withCheckedContinuation { finish = $0 }
        }
        XCTAssertFalse(app.workspace.allTabIDs.contains(tab.id))
        try await TestSupport.eventually { finish != nil }
        let before = try await app.server(["list-panes", "-a", "-F", "#{pane_id}"])
        XCTAssertTrue(before.split(separator: "\n").contains(Substring(pane)))
        finish?.resume()
        await task.value
        XCTAssertNil(app.runtime.views[tab.id])
        let after = try await app.server(["list-panes", "-a", "-F", "#{pane_id}"])
        XCTAssertFalse(after.split(separator: "\n").contains(Substring(pane)))
        XCTAssertNil(helper.error)
    }

    func testPreparedCloseReleasesAnExitedTerminalWhenItsDeliveryReplyFails() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        _ = try await app.server(["new-window", "-d", "-n", "keeper", "/bin/sh"])
        try await app.attach(); try await app.ready()
        let tab = try XCTUnwrap(app.workspace.activeTab)
        let pane = try XCTUnwrap(app.target(tab))
        let helper = try XCTUnwrap(app.workspace.helper(containing: tab.id))
        var finish: CheckedContinuation<Void, any Error>?
        let task = helper.close(try XCTUnwrap(tab.terminal), policy: .prompt) {
            try await withCheckedThrowingContinuation { finish = $0 }
        }
        try await TestSupport.eventually { finish != nil }
        _ = try await app.server(["kill-pane", "-t", pane])
        _ = try await app.server(["rename-window", "-t", "edge:keeper", "after-exit"])
        try await app.wait { app.workspace.current?.windows.contains { $0.name == "after-exit" } == true }
        finish?.resume(throwing: HerdrFailure("The quit reply arrived after the terminal exited"))
        await task.value
        XCTAssertFalse(app.workspace.allTabIDs.contains(tab.id))
        XCTAssertNil(app.runtime.views[tab.id], "An exited terminal must not retain a view waiting for another topology")
        XCTAssertNil(helper.closingSpace(containing: tab.id))
        XCTAssertNil(helper.error, "A terminal already confirmed absent needs no failed-close recovery")
    }

    func testCommandWTerminatesIdleTmuxWindowAndAllItsPanes() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        _ = try await app.server(["new-window", "-d", "-n", "keeper", "/bin/sh"])
        _ = try await app.server(["split-window", "-d", "-t", "edge:0", "/bin/sh"])
        try await app.attach(); try await app.ready()
        let tab = try XCTUnwrap(app.workspace.current?.activeWindow)
        XCTAssertEqual(tab.terminals.count, 2)
        let window = try XCTUnwrap(app.target(tab))
        app.controller.closeCurrentTab()
        try await app.wait { !app.workspace.spaces.flatMap(\.windows).contains { $0.id == tab.id } }
        try await app.wait { await (try? await app.server(["list-windows", "-F", "#{window_id}"]).split(separator: "\n").contains(Substring(window))) == false }
        XCTAssertTrue(app.workspace.detached.isEmpty)
    }

    /// ⌘W on a busy tmux window asks, as the phone's Close; Detach keeps every kind of job running.
    func testCommandWPreservesForegroundBackgroundAndStoppedTmuxJobs() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let answerer = CloseConfirmationAnswerer(server: CloseConfirmationAnswerer.detach); defer { answerer.stop() }
        _ = try await app.server(["new-window", "-d", "-n", "keeper", "/bin/sh"])
        try await app.attach(); try await app.ready()
        for command in ["sleep 120", "sleep 120 &", "sleep 120 & kill -STOP $!"] {
            let pane = try await app.server(["new-window", "-P", "-F", "#{pane_id}", "/bin/sh"]).trimmingCharacters(in: .whitespacesAndNewlines)
            _ = try await app.server(["split-window", "-d", "-t", pane, "/bin/sh"])
            _ = try await app.server(["send-keys", "-t", pane, command, "Enter"])
            try await app.wait { app.workspace.spaces.flatMap(\.windows).contains { $0.terminals.count == 2 && $0.terminals.contains { app.target($0) == pane } } }
            let tab = try XCTUnwrap(app.workspace.spaces.flatMap(\.windows).first { $0.terminals.contains { app.target($0) == pane } })
            let window = try XCTUnwrap(app.target(tab))
            let original = try await app.server(["list-panes", "-t", window, "-F", "#{pane_id}:#{pane_pid}"])
            app.workspace.selectWindow(tab.id)
            let asked = answerer.serverAnswered
            app.controller.closeCurrentTab()
            // Gone at once; the question comes with the helper's answer.
            try await app.wait { answerer.serverAnswered == asked + 1 }
            try await app.wait { !app.workspace.spaces.flatMap(\.windows).contains { $0.id == tab.id } }
            let got = try await app.server(["list-panes", "-t", window, "-F", "#{pane_id}:#{pane_pid}"])
            XCTAssertEqual(try got, original)
        }
        XCTAssertTrue(answerer.questions.allSatisfy { $0.contains("Detach keeps it running") }, "\(answerer.questions)")
    }

    /// The same question's other answers: Cancel shows the tab again with its work; Terminate ends the window.
    func testCommandWOnABusyTmuxWindowCancelsOrTerminates() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        _ = try await app.server(["new-window", "-d", "-n", "keeper", "/bin/sh"])
        try await app.attach(); try await app.ready()
        let pane = try await app.server(["new-window", "-P", "-F", "#{pane_id}", "/bin/sh"]).trimmingCharacters(in: .whitespacesAndNewlines)
        _ = try await app.server(["send-keys", "-t", pane, "sleep 120", "Enter"])
        try await app.wait { (try? await app.server(["display-message", "-p", "-t", pane, "#{pane_current_command}"]))?.hasPrefix("sleep") == true }
        try await app.wait { app.workspace.spaces.flatMap(\.windows).contains { $0.terminals.contains { app.target($0) == pane } } }
        let tab = try XCTUnwrap(app.workspace.spaces.flatMap(\.windows).first { $0.terminals.contains { app.target($0) == pane } })
        let window = try XCTUnwrap(app.target(tab))
        app.workspace.selectWindow(tab.id)
        let cancel = CloseConfirmationAnswerer(server: CloseConfirmationAnswerer.cancel)
        app.controller.closeCurrentTab()
        try await app.wait { cancel.serverAnswered == 1 }
        cancel.stop()
        try await app.wait { app.workspace.spaces.flatMap(\.windows).contains { $0.id == tab.id } }
        XCTAssertTrue(app.workspace.detached.isEmpty, "Cancel neither detaches nor ends it")
        let windows = try await app.server(["list-windows", "-F", "#{window_id}"])
        XCTAssertTrue(windows.split(separator: "\n").contains(Substring(window)))
        let terminate = CloseConfirmationAnswerer(server: CloseConfirmationAnswerer.terminate); defer { terminate.stop() }
        app.workspace.selectWindow(tab.id)
        app.controller.closeCurrentTab()
        try await app.wait { (try? await app.server(["list-windows", "-F", "#{window_id}"]).split(separator: "\n").contains(Substring(window))) == false }
        XCTAssertEqual(terminate.serverAnswered, 1)
        XCTAssertTrue(app.workspace.detached.isEmpty)
    }

    func testLocalHerdrCloseTerminatesIdleButDetachesBackgroundJob() async throws {
        try await checkHerdr(remote: false)
    }

    func testClosingIdlePanePreservesHiddenSiblingWork() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        _ = try await app.server(["new-window", "-d", "-n", "keeper", "/bin/sh"])
        _ = try await app.server(["split-window", "-d", "-t", "edge:0", "/bin/sh"])
        _ = try await app.server(["split-window", "-d", "-t", "edge:0", "/bin/sh"])
        try await app.attach(); try await app.ready()
        let tab = try XCTUnwrap(app.workspace.current?.activeWindow)
        XCTAssertEqual(tab.terminals.count, 3)
        let hidden = tab.terminals[0], idle = tab.terminals[1]
        let pane = try XCTUnwrap(app.target(hidden)), window = try XCTUnwrap(app.target(tab))
        _ = try await app.server(["send-keys", "-t", pane, "sleep 120 &", "Enter"])
        app.controller.detachTab(hidden.id)
        app.controller.closeTab(idle.id)
        try await app.wait { await (try? await app.server(["list-panes", "-t", window, "-F", "#{pane_id}"]).split(separator: "\n").count) == 2 }
        // The window with the hidden pane's job asks; Detach keeps that work.
        let answerer = CloseConfirmationAnswerer(); defer { answerer.stop() }
        app.controller.closeWindow(tab.id)
        try await app.wait { answerer.serverAnswered == 1 }
        try await app.wait { !app.workspace.spaces.flatMap(\.windows).contains { $0.id == tab.id } }
        let got2 = try await app.server(["list-panes", "-t", window, "-F", "#{pane_id}"])
        XCTAssertEqual(try got2.split(separator: "\n").count, 2)
    }

    func testRemoteTmuxCloseTerminatesIdleAndPreservesBackgroundJob() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        _ = try await app.server(["new-window", "-d", "-n", "keeper", "/bin/sh"])
        let source = try XCTUnwrap(app.workspace.activeSurfaceID)
        try await app.wait { app.runtime.views[source]?.surface != nil }
        let origin = try XCTUnwrap(app.runtime.views[source])
        TerminalTestSupport.send("ssh " + (server.options + [server.destination]).map(HerdrLaunch.quote).joined(separator: " "), to: origin)
        try await TestSupport.eventually(timeout: .seconds(20)) {
            TerminalTestSupport.loggedIn(app.runtime, source)
        }
        try await app.attach(); try await app.ready()
        let tab = try XCTUnwrap(app.workspace.current?.activeWindow), window = try XCTUnwrap(app.target(tab))
        app.controller.closeCurrentTab()
        try await app.wait { await (try? await app.server(["list-windows", "-F", "#{window_id}"]).split(separator: "\n").contains(Substring(window))) == false }
        let busy = try XCTUnwrap(app.workspace.current?.activeWindow), busyWindow = try XCTUnwrap(app.target(busy))
        let pane = try XCTUnwrap(busy.terminals.first.flatMap { app.target($0) })
        _ = try await app.server(["send-keys", "-t", pane, "sleep 120 & printf 'JOB_%s\\n' STARTED", "Enter"])
        try await app.wait { await (try? await app.server(["capture-pane", "-p", "-t", pane]).contains("JOB_STARTED")) == true }
        let answerer = CloseConfirmationAnswerer(server: CloseConfirmationAnswerer.detach); defer { answerer.stop() }
        app.controller.closeCurrentTab()
        try await app.wait { answerer.serverAnswered == 1 }
        try await app.wait { !app.workspace.spaces.flatMap(\.windows).contains { $0.id == busy.id } }
        let got3 = try await app.server(["list-windows", "-F", "#{window_id}"])
        XCTAssertTrue(try got3.split(separator: "\n").contains(Substring(busyWindow)))
    }

    /// ⌘W on a remote tmux space whose control client a `tmux detach` typed in its pane ended removes that space; it must
    /// not only move the selection and leave the space listed (only Terminate removed it).
    func testCommandWRemovesRemoteTmuxSpaceAfterTypedDetach() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        let source = try XCTUnwrap(app.workspace.activeSurfaceID)
        try await app.wait { app.runtime.views[source]?.surface != nil }
        let origin = try XCTUnwrap(app.runtime.views[source])
        TerminalTestSupport.send("ssh " + (server.options + [server.destination]).map(HerdrLaunch.quote).joined(separator: " "), to: origin)
        try await TestSupport.eventually(timeout: .seconds(20)) {
            TerminalTestSupport.loggedIn(app.runtime, source)
        }
        try await app.attach(); try await app.ready()
        // The helpers holding UDP sockets on this Mac (the loopback login's viewer and its host's server).
        func udpHelpers() async throws -> Set<Int32> {
            let sockets = try await SSHCommand.run(executable: "/usr/sbin/lsof", arguments: ["-nP", "+c", "0", "-iUDP", "-Fpc"])
            var pid: Int32?
            return Set(String(decoding: sockets.output, as: UTF8.self).split(separator: "\n").compactMap { line -> Int32? in
                if line.hasPrefix("p") { pid = Int32(line.dropFirst()); return nil }
                return line == "cdispatch-helper" ? pid : nil
            })
        }
        let udp = try await udpHelpers()
        XCTAssertFalse(udp.isEmpty, "the login runs over UDP")
        let space = try XCTUnwrap(app.workspace.current?.id)
        let child = try XCTUnwrap(app.workspace.activeTab?.id)
        let pane = try XCTUnwrap(app.runtime.views[child])
        TerminalTestSupport.send(HerdrLaunch.quote(TestSupport.tool("tmux")) + " detach", to: pane)
        try await TestSupport.eventually(timeout: .seconds(10)) { try await app.controlClients() == 0 }
        // User ruling (main 309): a typed `tmux detach` is not a disconnect. Only its tmux space goes; the login, its
        // helper connection and its UDP helpers stay (an explicit Disconnect or Quit ends those).
        XCTAssertTrue(TerminalTestSupport.loggedIn(app.runtime, source), "a typed detach ended the login")
        XCTAssertNotNil(app.runtime.ssh.links.values.first { $0.launch.tabID == source }, "a typed detach ended the login's helper link")
        let kept = try await udpHelpers()
        XCTAssertTrue(udp.isSubset(of: kept), "a typed detach ended UDP helpers: \(udp) -> \(kept)")
        // Kept difference from 0.1.9 (main 27622): a typed detach ends only its tmux space; the login stays in its tab,
        // whose Close asks as 0.1.9's (AppDelegate.closeServerTab) while its ssh runs; Terminate ends it.
        let answerer = CloseConfirmationAnswerer(server: CloseConfirmationAnswerer.terminate); defer { answerer.stop() }
        app.workspace.selectTab(child)
        app.controller.closeCurrentTab()
        func listed() -> Bool { app.workspace.spaces.contains { $0.id == space } }
        try await app.wait { !listed() }
        // A refused close shows the space again once the helper answers; give that answer time to arrive.
        try await TestSupport.pause(for: .milliseconds(1500))
        _ = try await PresentationTestSupport.capture(app.window, named: "f14-command-w-after-typed-detach")
        XCTAssertFalse(listed(), "Close Tab left the detached tmux space listed: \(app.workspace.spaces.map(\.name)), error=\(app.error ?? "none")")
    }

    func testRemoteHerdrCloseTerminatesIdleButDetachesBackgroundJob() async throws {
        try await checkHerdr(remote: true)
    }

    private func checkHerdr(remote: Bool) async throws {
        let app = try await TmuxWalkthrough(autoClose: true); defer { await AppReplay.retire { await app.close() } }
        let server = remote ? try await SSHTestServer() : nil
        defer { await AppReplay.retire { await server?.stop() } }
        let root = server?.root ?? URL(fileURLWithPath: "/tmp/close-herdr-\(System.uuid().uuidString.prefix(8))")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        let socket = root.appendingPathComponent("herdr.sock").path
        defer { await AppReplay.retire {
            _ = try? await HerdrSocket(path: socket).request("server.stop")
            if server == nil { try? FileManager.default.removeItem(at: root) }
        } }
        let source = try XCTUnwrap(app.workspace.activeSurfaceID)
        try await app.wait { app.runtime.views[source]?.surface != nil }
        let origin = try XCTUnwrap(app.runtime.views[source])
        if let server {
            TerminalTestSupport.send("ssh " + (server.options + [server.destination]).map(HerdrLaunch.quote).joined(separator: " "), to: origin)
            try await TestSupport.eventually(timeout: .seconds(20)) {
                TerminalTestSupport.loggedIn(app.runtime, source)
            }
        }
        TerminalTestSupport.send("export PATH=\(TestSupport.path):$PATH; export XDG_CONFIG_HOME=" + HerdrLaunch.quote(root.path)
            + "; export XDG_STATE_HOME=" + HerdrLaunch.quote(root.path) + "; export HERDR_SOCKET_PATH=" + HerdrLaunch.quote(socket) + "; herdr", to: origin)
        try await app.wait { app.workspace.current?.shows("herdr") == true }
        let busy = try XCTUnwrap(app.workspace.activeTab), busyTab = try XCTUnwrap(app.workspace.activeWindowKey)
        let got4 = try await HerdrTestSupport.panes(app.workspace, socket: socket)
        let surface = try XCTUnwrap(got4.first)
        try await app.wait { app.runtime.views[surface.id]?.surface != nil }
        let view = try XCTUnwrap(app.runtime.views[surface.id])
        TerminalTestSupport.send("sleep 120 & printf 'JOB_%s\\n' STARTED", to: view)
        try await app.wait { TerminalTestSupport.screen(terminal: view).contains("JOB_STARTED") }
        app.workspace.newTab()
        try await app.wait {
            let panes = try? await HerdrTestSupport.panes(app.workspace, socket: socket)
            return app.workspace.activeWindowKey != busyTab && app.workspace.activeTab?.isConnecting == false && panes?.isEmpty == false
        }
        let idle = try XCTUnwrap(app.workspace.activeTab), idleTab = try XCTUnwrap(app.workspace.activeWindowKey)
        let got5 = try await HerdrTestSupport.panes(app.workspace, socket: socket)
        let idleSurface = try XCTUnwrap(got5.first)
        try await app.wait { app.runtime.views[idleSurface.id]?.surface != nil }
        let idleView = try XCTUnwrap(app.runtime.views[idleSurface.id])
        TerminalTestSupport.send("printf 'IDLE_%s\\n' READY", to: idleView)
        try await app.wait { TerminalTestSupport.screen(terminal: idleView).contains("IDLE_READY") }
        app.controller.closeCurrentTab()
        try await app.wait { !app.workspace.allTabIDs.contains(idle.id) }
        // Remote controls update the sidebar optimistically before the server replies.
        try await app.wait {
            guard let data = try? await HerdrSocket(path: socket).request("session.snapshot"),
                  let snapshot = try? HerdrRPC.snapshot(from: data) else { return false }
            return !snapshot.tabs.contains { $0.tab_id == idleTab }
        }
        app.workspace.selectTab(busy.id)
        let answerer = CloseConfirmationAnswerer(server: CloseConfirmationAnswerer.detach); defer { answerer.stop() }
        app.controller.closeCurrentTab()
        try await app.wait { answerer.serverAnswered == 1 }
        try await app.wait { !app.workspace.allTabIDs.contains(busy.id) }
        let retained = try await HerdrRPC.snapshot(from: HerdrSocket(path: socket).request("session.snapshot"))
        XCTAssertTrue(retained.tabs.contains { $0.tab_id == busyTab })
    }
}
