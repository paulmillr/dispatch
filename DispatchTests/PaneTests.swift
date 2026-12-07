import AppKit
import SwiftUI
import XCTest
@testable import DispatchApp

/// A local terminal through the new helper: the tab's view is a pane (pty.open, no pty or parser in the app), the
/// command typed into it runs in the helper's shell, and its output is what the view draws from pty.state.
@MainActor
final class PaneTests: RecordedCase {
    func testTypedCommandsOutputIsDrawnFromThePanesState() async throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        let (workspace, close) = try start()
        defer { AppReplay.retire { close() } }
        try await typed(42, in: try XCTUnwrap(workspace.activeSurfaceID))
    }

    /// 019's terminal events on a pane: the pointer a program asks for (OSC 22) is the view's pointer, the pointing hand
    /// for `pointer` and the I-beam for `text`.
    func testAProgramsPointerIsTheViewsPointer() async throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        let (workspace, close) = try start()
        defer { AppReplay.retire { close() } }
        let id = try XCTUnwrap(workspace.activeSurfaceID)
        try await typed(7, in: id)
        let terminal = try XCTUnwrap(TerminalRuntime.shared.views[id])
        TerminalTestSupport.send("printf '\\033]22;pointer\\033\\\\'", to: terminal)
        try await TestSupport.eventually(timeout: .seconds(10)) { terminal.pointer == .pointingHand }
        TerminalTestSupport.send("printf '\\033]22;text\\033\\\\'", to: terminal)
        try await TestSupport.eventually(timeout: .seconds(10)) { terminal.pointer == .iBeam }
    }

    /// The local helper ending under a running workspace (a crash) brings the workspace back on the next helper: its
    /// mux objects open there again, and a new tab's pane draws what its shell prints.
    func testTheWorkspaceComesBackWhenTheLocalHelperEnds() async throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        let (workspace, close) = try start()
        defer { AppReplay.retire { close() } }
        let first = try XCTUnwrap(workspace.activeSurfaceID)
        try await typed(42, in: first)
        try await restarted()
        // As the old app: the ended pane's tab keeps its last screen, and the error says why its shell is gone.
        XCTAssertEqual(TerminalRuntime.shared.helpers[.local]?.error, "Helper connection closed.")
        XCTAssertTrue(TerminalTestSupport.screen(terminal: try XCTUnwrap(TerminalRuntime.shared.views[first])).contains("PANE_42"))
        workspace.newLocalSpace()
        try await typed(43, in: try XCTUnwrap(workspace.activeSurfaceID))
    }

    /// A local helper that keeps ending is restarted a few times, then shown as failed instead of restarted forever.
    func testALocalHelperThatKeepsEndingIsShownAsFailed() async throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        let (workspace, close) = try start()
        defer { AppReplay.retire { close() } }
        try await typed(42, in: try XCTUnwrap(workspace.activeSurfaceID))
        for _ in 0..<TerminalRuntime.restarts.limit { try await restarted() }
        let last = try XCTUnwrap(TerminalRuntime.shared.helpers[.local])
        try await end()
        let failed = "The local helper keeps ending (3 restarts within a minute). Quit and reopen Dispatch to start it again."
        try await TestSupport.eventually(timeout: .seconds(10), diagnostic: last.error ?? "no error") { last.error == failed }
        XCTAssertTrue(TerminalRuntime.shared.helpers[.local] === last, "No restart past the limit")
    }

    /// The runtime stopping ends its helper with its panes still there (as at a test's teardown): none opens a new
    /// object then, so the next link numbers its objects from the first (a recorded test's ids never depend on the
    /// test before it).
    func testAStoppingRuntimeOpensNoObjectForTheNextHelper() async throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        let (workspace, close) = try start()
        let id = try XCTUnwrap(workspace.activeSurfaceID)
        try await typed(42, in: id)
        let pane = try XCTUnwrap(TerminalRuntime.shared.views[id]?.surface as? PaneBackend)
        close()
        await TerminalRuntime.shared.shutdown?.value
        let first = AppHelper.objects.open(route: 0) { _, _ in }
        AppHelper.objects.close(first)
        withExtendedLifetime(pane) { XCTAssertEqual(first.id, 1) }
    }

    /// What is typed into a view whose pane's route is gone (a typed host's route ended, its tab not yet bound to its
    /// local pane again) never left the app: it goes to the pane the view is bound to next, as upstream's local pane,
    /// where its ssh ran, got what was typed after the remote end. Both ways it stays in the app: typed before the pane
    /// was bound on that route, and refused by the route (a route this app never opened refuses as an ended one does).
    func testInputAnEndedRouteDidNotTakeGoesToTheNextPane() async throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        let (workspace, close) = try start()
        defer { AppReplay.retire { close() } }
        let id = try XCTUnwrap(workspace.activeSurfaceID)
        try await typed(42, in: id)
        let terminal = try XCTUnwrap(TerminalRuntime.shared.views[id])
        let pane = try XCTUnwrap(terminal.surface as? PaneBackend)
        let local = UInt64(try XCTUnwrap(pane.pane)), epoch = AppHelper.objects.epoch, gone: UInt64 = 7
        for (n, bound) in [(43, false), (44, true)] {
            pane.open(local, route: gone, epoch: epoch)
            if bound { try await TestSupport.eventually(timeout: .seconds(10)) { pane.pane != nil } }
            TerminalTestSupport.send("printf 'PANE_%s\\n' \(n)", to: terminal)
            pane.open(local, route: 0, epoch: epoch)
            try await TestSupport.eventually(timeout: .seconds(10), diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
                TerminalTestSupport.screen(terminal: terminal).contains("PANE_\(n)")
            }
        }
    }

    /// Ends the local helper and waits for the workspace on the next one.
    private func restarted() async throws {
        let runtime = TerminalRuntime.shared, before = try XCTUnwrap(runtime.helpers[.local])
        try await end()
        try await TestSupport.eventually(timeout: .seconds(10)) {
            runtime.helpers[.local].map { $0 !== before && !$0.backends.isEmpty } == true
        }
    }

    /// The helper is this test host's child ("dispatch-helper local"): end exactly it.
    private func end() async throws {
        let pgrep = Process()
        pgrep.executableURL = URL(fileURLWithPath: "/usr/bin/pgrep")
        // This run's process id: a replay asks for the recorded one, as its pgrep and signal were.
        let host = System.process("identifier", "test host") { ProcessInfo.processInfo.processIdentifier }
        pgrep.arguments = ["-P", String(host), "-f", "dispatch-helper local"]
        let pids = String(decoding: try await System.run(pgrep).output, as: UTF8.self).split(separator: "\n").compactMap { Int32($0) }
        XCTAssertEqual(pids.count, 1, "One local helper runs: \(pids)")
        let got = await System.signal(try XCTUnwrap(pids.first), SIGKILL)
        XCTAssertEqual(got, 0)
    }

    /// The app's runtime with one local space in a window; the closure ends both.
    private func start() throws -> (Workspace, () -> Void) {
        try DesktopTestSupport.requireUnlocked()
        let runtime = TerminalRuntime.shared
        let controller = AppDelegate(), workspace = controller.workspace
        runtime.workspace = workspace
        runtime.start(preferences: Preferences())
        runtime.chat.stop()
        workspace.onCloseTabs = { runtime.close($0) }
        workspace.newLocalSpace()
        let window = MainWindow(contentRect: NSRect(x: 0, y: 0, width: 900, height: 650),
            styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
        controller.window = window; window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: MainView(workspace: workspace, settings: controller.settings, controller: controller))
        NSApp.activate(ignoringOtherApps: true); window.makeKeyAndOrderFront(nil)
        return (workspace, { window.orderOut(nil); window.contentView = nil; window.close(); runtime.stop() })
    }

    /// The tab's view is a pane whose state came, and a command typed into it prints `PANE_<n>` (text its typed line lacks).
    private func typed(_ n: Int, in id: UUID) async throws {
        let runtime = TerminalRuntime.shared
        try await TestSupport.eventually(timeout: .seconds(10)) { runtime.views[id]?.surface != nil }
        let terminal = try XCTUnwrap(runtime.views[id])
        let pane = try XCTUnwrap(terminal.surface as? PaneBackend, "A local tab draws its pane's state")
        try await TestSupport.eventually(timeout: .seconds(10), diagnostic: TerminalTestSupport.screen(terminal: terminal)) { pane.state != nil }
        TerminalTestSupport.send("printf 'PANE_%s\\n' \(n)", to: terminal)
        try await TestSupport.eventually(timeout: .seconds(10), diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
            TerminalTestSupport.screen(terminal: terminal).contains("PANE_\(n)")
        }
    }
}
