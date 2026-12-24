import AppKit
import XCTest
@testable import DispatchApp

@MainActor
final class TabCloseSelectionTests: RecordedCase {
    func testNativeCloseSelection() async throws { try await exercise(.native) }
    func testSSHCloseSelection() async throws {
        try await exercise(.native, remote: true)
    }
    func testTmuxCloseSelection() async throws { try await exercise(.tmux) }
    func testRemoteTmuxCloseSelection() async throws {
        try await exercise(.tmux, remote: true)
    }
    func testHerdrCloseSelection() async throws {
        try await exercise(.herdr)
    }
    func testRemoteHerdrCloseSelection() async throws {
        try await exercise(.herdr, remote: true)
    }

    func testCloseConfirmationTracksLiveCommandsAndIdleShells() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let id = try XCTUnwrap(app.workspace.activeTab?.id)
        try await app.wait { app.runtime.views[id]?.surface != nil }
        let terminal = try XCTUnwrap(app.runtime.views[id])
        TerminalTestSupport.send("printf 'CLOSE_%s\\n' READY", to: terminal)
        try await app.wait { TerminalTestSupport.screen(terminal: terminal).contains("CLOSE_READY") }
        try await app.wait { !app.controller.needsCloseConfirmation([id]) }
        TerminalTestSupport.send("sleep 60", to: terminal)
        try await app.wait { app.controller.needsCloseConfirmation([id]) }
        XCTAssertTrue(app.controller.needsCloseConfirmation([id], detaching: true), "Window close and Quit still protect local commands")
        TerminalTestSupport.key(8, "c", terminal, modifiers: .control)
        try await app.wait { !app.controller.needsCloseConfirmation([id]) }
        app.controller.closeTab(id)
        XCTAssertFalse(app.workspace.allTabIDs.contains(id))
    }

    /// At a prompt with a job in the background, or one stopped with ⌃Z, closing still asks, and names the job.
    func testCloseConfirmationCountsBackgroundAndStoppedJobs() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let id = try XCTUnwrap(app.workspace.activeTab?.id)
        try await app.wait { app.runtime.views[id]?.surface != nil }
        let terminal = try XCTUnwrap(app.runtime.views[id])
        TerminalTestSupport.send("printf 'JOBS_%s\\n' READY", to: terminal)
        try await app.wait { TerminalTestSupport.screen(terminal: terminal).contains("JOBS_READY") }
        try await app.wait { app.controller.runningPrograms([id]) == nil }
        TerminalTestSupport.send("sleep 60 &", to: terminal)
        try await app.wait { app.controller.runningPrograms([id]) == ["sleep"] }
        XCTAssertNotNil(app.controller.runningPrograms([id], detaching: true), "Window close and Quit protect background jobs")
        TerminalTestSupport.send("kill %1; printf 'JOBS_%s\\n' GONE", to: terminal)
        try await app.wait { TerminalTestSupport.screen(terminal: terminal).contains("JOBS_GONE") && app.controller.runningPrograms([id]) == nil }
        TerminalTestSupport.send("sleep 61", to: terminal)
        try await app.wait { app.controller.needsCloseConfirmation([id]) }
        TerminalTestSupport.key(6, "z", terminal, modifiers: .control)
        try await app.wait { app.runtime.views[id]?.surface?.needsConfirmQuit == false && app.controller.runningPrograms([id]) == ["sleep"] }
        TerminalTestSupport.send("kill -9 %1; printf 'JOBS_%s\\n' DONE", to: terminal)
        try await app.wait { TerminalTestSupport.screen(terminal: terminal).contains("JOBS_DONE") && app.controller.runningPrograms([id]) == nil }
    }

    /// Right-click's menu: the edit items, Clear Screen and splitting, and no modes (the strip's mode button has them);
    /// Clear Screen is off while a full-screen program shows.
    func testTerminalContextMenuOffersEditingClearAndModes() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let id = try XCTUnwrap(app.workspace.activeTab?.id)
        try await app.wait { app.runtime.views[id]?.surface != nil }
        let terminal = try XCTUnwrap(app.runtime.views[id])
        TerminalTestSupport.send("printf 'MENU_%s\\n' READY", to: terminal)
        try await app.wait { TerminalTestSupport.screen(terminal: terminal).contains("MENU_READY") }
        let titles = terminal.contextMenu().items.map(\.title)
        for title in ["Copy", "Paste", "Select All", "Clear Screen", "Split Right", "Split Down"] {
            XCTAssertTrue(titles.contains(title), "\(title) in \(titles)")
        }
        for title in ["Terminal", "Chat", "Files", "Review", "Commits"] {
            XCTAssertFalse(titles.contains(title), "\(title) in \(titles)")
        }
        XCTAssertFalse(terminal.contextMenu().allowsContextMenuPlugIns, "No Services")
        XCTAssertTrue(terminal.canClearScreen)
        TerminalTestSupport.send("printf '\\033[?1049h'; sleep 30", to: terminal)
        try await app.wait { terminal.surface?.alternateScreen == true }
        XCTAssertFalse(terminal.canClearScreen)
        XCTAssertEqual(terminal.contextMenu().items.first { $0.title == "Clear Screen" }?.isEnabled, false)
        TerminalTestSupport.key(8, "c", terminal, modifiers: .control)
    }

    func testTmuxDetachDoesNotRequireConfirmation() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        try await app.attach(); try await app.ready()
        let tab = try XCTUnwrap(app.workspace.activeTab)
        let before = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        XCTAssertFalse(app.controller.needsCloseConfirmation([tab.id], detaching: true))
        app.controller.detachTab(tab.id)
        try await app.wait { !app.workspace.allTabIDs.contains(tab.id) }
        let got = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        XCTAssertEqual(try got, before)
    }

    func testDetachPendingTmuxTabKeepsItDetachedAfterCreationAndRestoresSameProcess() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        try await app.attach(); try await app.ready()
        app.workspace.newTab()
        let pending = try XCTUnwrap(app.workspace.current?.activeWindow)
        XCTAssertEqual(app.workspace.activeTab?.isConnecting, true, "The window is still being created")
        let shown = Set(app.visiblePanes)
        app.controller.closeWindow(pending.id)
        XCTAssertFalse(app.workspace.current?.windows.contains { $0.id == pending.id } ?? true)
        try await app.wait { !app.workspace.detached.isEmpty }
        let detached = try XCTUnwrap(app.workspace.detached.first?.id)
        // The server created its window anyway; it stays detached, not shown.
        try await TestSupport.eventually(diagnostic: "panes=\(app.peek(["list-panes", "-a", "-F", "#{session_name}:#{window_id}:#{pane_id}"])) shown=\(shown) detached=\(app.workspace.detached.map(\.name))") {
            await (try? await app.server(["list-panes", "-a", "-F", "#{pane_id}"]).split(separator: "\n").count) == shown.count + 1
        }
        XCTAssertEqual(Set(app.visiblePanes), shown)
        let processes = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        app.workspace.restoreDetached([detached])
        try await app.wait { app.workspace.detached.allSatisfy { $0.id != detached } && app.visiblePanes.count == shown.count + 1 }
        let got2 = try await app.server(["list-panes", "-a", "-F", "#{pane_id}:#{pane_pid}"])
        XCTAssertEqual(try got2, processes)
        XCTAssertTrue(shown.isStrictSubset(of: Set(app.visiblePanes)))
    }

    private enum Backend { case native, tmux, herdr }
    private func exercise(_ backend: Backend, remote: Bool = false) async throws {
        let app = try await TmuxWalkthrough(autoClose: true)
        defer { await AppReplay.retire { await app.close() } }
        let answerer = CloseConfirmationAnswerer(); defer { AppReplay.retire { answerer.stop() } }
        app.window.delegate = app.controller
        try await TestSupport.eventually(diagnostic: "Test window activation: key=\(app.window.isKeyWindow), active=\(NSApp.isActive), policy=\(NSApp.activationPolicy().rawValue), visible=\(app.window.isVisible), onSpace=\(app.window.isOnActiveSpace)") {
            NSRunningApplication.current.activate(options: [.activateAllWindows, .activateIgnoringOtherApps])
            NSApp.activate(ignoringOtherApps: true)
            app.window.makeKeyAndOrderFront(nil)
            return app.window.isKeyWindow && NSApp.isActive
        }
        let server = remote ? try await SSHTestServer() : nil
        defer { await AppReplay.retire { await server?.stop() } }
        let root = URL(fileURLWithPath: "/tmp/hc-\(System.uuid().uuidString.prefix(8))")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        let socket = root.appendingPathComponent("herdr.sock").path
        defer { await AppReplay.retire {
            if backend == .herdr { _ = try? await HerdrSocket(path: socket).request("server.stop") }
            try? FileManager.default.removeItem(at: root)
        } }
        let gateway = try XCTUnwrap(app.workspace.activeTab?.id)
        try await app.wait { app.runtime.views[gateway].map { !TerminalTestSupport.screen(terminal: $0).isEmpty } == true }
        let terminal = try XCTUnwrap(app.runtime.views[gateway])
        if let server {
            TerminalTestSupport.send("ssh " + (server.options + [server.destination]).map(HerdrLaunch.quote).joined(separator: " "), to: terminal)
            try await TestSupport.eventually(timeout: .seconds(20)) {
                TerminalTestSupport.loggedIn(app.runtime, gateway)
            }
        }
        if backend == .tmux { try await app.attach(); try await app.ready() }
        if backend == .herdr {
            let launch = "export PATH=\(TestSupport.path):$PATH; export XDG_CONFIG_HOME=\(HerdrLaunch.quote(root.path)); export XDG_STATE_HOME=\(HerdrLaunch.quote(root.path)); export HERDR_SOCKET_PATH=\(HerdrLaunch.quote(socket)); herdr"
            TerminalTestSupport.send(launch, to: terminal)
            try await TestSupport.eventually(timeout: .seconds(15)) { app.workspace.current?.shows("herdr") == true }
        }
        let space = try XCTUnwrap(app.workspace.current?.id)
        func tabs() -> [UUID] { app.workspace.currentTabs.map(\.id) }
        func close(_ id: UUID) throws {
            // A multiplexer window (structured space) closes as a window, a native tab as a tab.
            if app.workspace.current?.structured == true {
                let window = try XCTUnwrap(app.workspace.spaces.flatMap(\.windows).first { $0.terminals.contains { $0.id == id } })
                app.controller.closeWindow(window.id)
            } else { app.controller.closeTab(id) }
        }
        var check = 0
        func settled(on id: UUID) async throws {
            check += 1
            try await TestSupport.eventually(diagnostic: "Close-selection stage \(check): expected \(id), selected \(String(describing: app.workspace.activeTab?.id)), tabs \(tabs()), spaces \(app.workspace.spaces.map { ($0.name, $0.tabs.map(\.id)) })") {
                app.workspace.activeTab?.id == id
            }
            let tab = try XCTUnwrap(app.workspace.activeTab)
            if backend == .tmux, app.workspace.current?.shows("tmux") == true {
                try await TestSupport.eventually { app.workspace.current?.activeWindow.flatMap(app.target) != nil }
                let window = try XCTUnwrap(app.workspace.current?.activeWindow.flatMap(app.target))
                let actual = try await app.query("#{window_id}").trimmingCharacters(in: .whitespacesAndNewlines)
                XCTAssertEqual(actual, window, "The server must agree with native selection")
            } else if backend == .herdr, app.workspace.current?.shows("herdr") == true {
                struct Result: Decodable { let snapshot: HerdrSnapshot }
                try await TestSupport.eventually {
                    guard let window = app.workspace.activeWindowKey, !window.hasPrefix("pending:") else { return false }
                    return try await JSONDecoder().decode(Result.self, from: HerdrSocket(path: socket).request("session.snapshot")).snapshot.focused_tab_id == window
                }
            }
            try await TestSupport.eventually(diagnostic: "Stage \(check), selected \(String(describing: app.workspace.activeTab?.id)), expected \(id), window \(String(describing: app.workspace.current?.selectedContainer)), refs \(app.workspace.currentTabs.map { String(describing: app.target($0)) + ":connecting=\($0.isConnecting)" }), tabs \(tabs()), target \(String(describing: app.runtime.views[tab.focusedSurfaceID])), mounted \(app.runtime.views[tab.focusedSurfaceID]?.window === app.window), presented \(String(describing: app.runtime.views[tab.focusedSurfaceID]?.isPresented)), first responder \(String(describing: app.window.firstResponder))") {
                guard let current = app.workspace.activeTab, current.id == id,
                      let view = app.runtime.views[current.focusedSurfaceID] else { return false }
                return app.window.firstResponder === view && view.window === app.window
            }
        }
        // A new tab starts its terminal once its view is shown: wait for that, so selecting or closing it next never
        // races a view the next frame may or may not mount. And for the helper's terminal it made (the tab's `terminal`):
        // a Close before that reply reached the tab is a local close whose created pane is killed (mux.kill), after it
        // the helper's own close (mux.dismiss), so which one a run sent depended on that reply's timing.
        func add(_ count: Int) async throws {
            app.workspace.newTab()
            let id = try XCTUnwrap(app.workspace.activeTab?.id)
            try await app.wait {
                tabs().count == count && app.runtime.views[id]?.surface != nil
                    && app.workspace.currentTabs.first { $0.id == id }?.terminal != nil
            }
        }
        for count in 2...4 { try await add(count) }
        let original = tabs()
        // Visit a non-neighbor last to reproduce tmux's history-based fallback.
        app.workspace.selectTab(original[2]); app.workspace.selectTab(original[0])
        try await settled(on: original[0])
        app.controller.closeCurrentTab()
        try await app.wait { tabs().count == 3 }
        try await settled(on: original[1])

        if backend == .tmux {
            let windows = try XCTUnwrap(app.workspace.current?.windows)
            guard windows.count >= 3 else { return XCTFail("Expected 3 windows, the app shows \(windows.count)") }
            let moved = try XCTUnwrap(windows.first { $0.terminals.contains { $0.id == original[3] } })
            let target = try XCTUnwrap(windows.first { $0.terminals.contains { $0.id == original[2] } })
            XCTAssertTrue(app.workspace.moveWindow(moved.id, beside: target.id))
        } else {
            XCTAssertTrue(app.workspace.moveTab(original[3], to: try XCTUnwrap(app.workspace.current?.focusedPane), relativeTo: original[1], after: true))
        }
        try await app.wait { tabs() == [original[1], original[3], original[2]] }
        app.workspace.selectTab(original[1])
        try await settled(on: original[1])
        try close(original[1])
        try await app.wait { tabs().count == 2 }
        try await settled(on: original[3])
        try close(original[2])
        try await app.wait { tabs() == [original[3]] }
        try await settled(on: original[3])

        for count in 2...4 { try await add(count) }
        let final = tabs()
        app.workspace.selectTab(final[3]); app.controller.closeCurrentTab()
        try await app.wait { tabs().count == 3 }
        try await settled(on: final[2])
        app.workspace.selectTab(final[0])
        app.controller.closeCurrentTab()
        try await app.wait { tabs().count == 2 }
        try await settled(on: final[1])
        app.controller.closeCurrentTab()
        try await app.wait { tabs() == [final[2]] }
        try await settled(on: final[2])

        // Closing a selected tab in another space must not steal native focus.
        app.workspace.newTab()
        try await app.wait { tabs().count == 2 }
        let background = try XCTUnwrap(tabs().last)
        // A remote snapshot can list a new tab before its focus reply arrives.
        try await settled(on: background)
        app.workspace.newLocalSpace()
        let local = try XCTUnwrap(app.workspace.activeTab?.id)
        try await settled(on: local)
        try close(background)
        try await app.wait { app.workspace.spaces.first { $0.id == space }?.tabs.count == 1 }
        XCTAssertEqual(app.workspace.activeTab?.id, local)
        app.workspace.selectSpace(space)
        try await settled(on: final[2])
        XCTAssertTrue(app.runtime.helpers.values.allSatisfy { $0.error == nil },
                      "helper errors: \(app.runtime.helpers.compactMap { key, helper in helper.error.map { "\(key): \($0)" } })")
    }
}
