import DispatchWire
import Foundation
import Synchronization
import XCTest
@testable import DispatchMobile

/// Open in Terminal on the real host: the pending attach is held by pausing only the fixture's own helper.
@MainActor
final class FilesOpenInTerminalTests: RecordedCase {
    private func shellTab(herdr: Bool = false) async throws -> (MobileComposition, MobileTab, UInt64) {
        if herdr {
            try await TestSupport.ask("herdr-fixture", text: "start")
            addTeardownBlock { try await TestSupport.ask("herdr-fixture", text: "stop") }
        }
        var record = ResilienceFixture.host("studio")
        record.multiplexer = herdr ? .herdr : .tmux
        // `pause` holds the host's UDP helper: UDP is the user's choice per host, off until chosen.
        record.udp = true
        let hosts = try await TestSupport.fixtureSessions([record], active: true)
        let app = ResilienceFixture.composition(hosts)
        let session = try XCTUnwrap(hosts.session(record.id))
        try await TestSupport.eventually { session.link.isConnected && session.topologyIsLive && session.following == (herdr ? "herdr" : "tmux") }
        let route = try XCTUnwrap(session.route)
        let workspace = try XCTUnwrap(app.tabs.workspace(record.id))
        try await workspace.detect(override: herdr ? "herdr" : "tmux")
        let tab: MobileTab
        if herdr {
            let directory = try await TestSupport.work()
            tab = try await workspace.createSpace(name: "files", directory: directory)
        } else {
            tab = try await workspace.newTab(in: XCTUnwrap(workspace.spaces.first))
        }
        let pane = try XCTUnwrap(tab.activePane)
        addTeardownBlock { @MainActor in
            try await TestSupport.ask("fixture-helper", text: "resume")
            _ = try await AppHelper.call(Api.Commands.MuxKill.self, .init(node: try XCTUnwrap(UInt16(exactly: pane.id))), route: route)
            try await TestSupport.eventually { app.tabs.tab(tab.ref) == nil }
        }
        // Real Herdr numbers windows, also excluded by upstream atShell (MobileWorkspace.swift:174-176); the Herdr guard is not isolated.
        try await TestSupport.eventually {
            if !herdr { return tab.atShell }
            guard let observed = session.topology?.panes[pane.id] else { return false }
            return observed.foreground.count == 1 && observed.foreground.contains { MobileTab.isShell($0.name) }
        }
        return (app, tab, route)
    }

    private func pause() async throws {
        // Register before STOP: every failure resumes it, and the fixture runner has a ten-second safety resume too.
        addTeardownBlock { try await TestSupport.ask("fixture-helper", text: "resume") }
        try await TestSupport.ask("fixture-helper", text: "pause")
    }

    private func requests(since start: Int, route: UInt64) -> (attached: Int, inputs: Int) {
        AppHelper.asked.withLock { requests in
            let calls = requests.dropFirst(start).filter { $0.route == route }
            return (calls.filter { if case .pty(.open) = $0.command { true } else { false } }.count,
                    calls.filter { if case .pty(.send) = $0.command { true } else { false } }.count)
        }
    }

    func testNotOfferedOnHerdr() async throws {
        let (app, tab, _) = try await shellTab(herdr: true)
        XCTAssertNil(app.filesOpenInTerminal(tab, folder: "/Users/alex/src/docs"))
    }

    func testNothingIsTypedOnceThePreviewIsGone() async throws {
        let (app, tab, route) = try await shellTab()
        let ref = tab.ref, pane = try XCTUnwrap(tab.activePane)
        let key = TerminalPresences.Key(host: ref.host, node: pane.key)
        let folder = try await TestSupport.work() + "/files/web"
        app.navigator.path = [.tab(ref), .files(ref, .preview(folder + "/README.md"))]
        let open = try XCTUnwrap(app.filesOpenInTerminal(tab, folder: folder))
        try await pause()
        let start = AppHelper.asked.withLock { $0.count }
        let typing = Task { await open() }
        defer { typing.cancel() }
        try await TestSupport.eventually { self.requests(since: start, route: route).attached == 1 }
        app.navigator.path = [.tab(ref)]
        try await TestSupport.ask("fixture-helper", text: "resume")
        let result = await typing.value
        XCTAssertEqual(result, FilesTerminalTyping.busy)
        XCTAssertEqual(requests(since: start, route: route).inputs, 0)
        XCTAssertFalse(app.presences.inUse(key))
    }

    func testTypesThenShowsTerminalAndLetsThePresenceGo() async throws {
        let (app, tab, route) = try await shellTab()
        let ref = tab.ref, pane = try XCTUnwrap(tab.activePane)
        let key = TerminalPresences.Key(host: ref.host, node: pane.key)
        let folder = try await TestSupport.work() + "/files/web"
        app.navigator.path = [.tab(ref), .files(ref, .preview(folder + "/README.md"))]
        let switched = Mutex<TabSegment?>(nil)
        let observer = NotificationCenter.default.addObserver(forName: TabSegment.switchRequested, object: nil, queue: nil) { note in
            if TabSegment.switchRequest(note) == ref { switched.withLock { $0 = TabSegment.switchTarget(note) } }
        }
        defer { NotificationCenter.default.removeObserver(observer) }
        let open = try XCTUnwrap(app.filesOpenInTerminal(tab, folder: folder))
        try await pause()
        let start = AppHelper.asked.withLock { $0.count }
        let typing = Task { await open() }
        defer { typing.cancel() }
        try await TestSupport.eventually { self.requests(since: start, route: route).attached == 1 }
        XCTAssertTrue(app.presences.inUse(key), "Held while it types")
        XCTAssertEqual(app.navigator.path.count, 2, "Nothing shown before the input was taken")
        XCTAssertEqual(requests(since: start, route: route).inputs, 0)
        try await TestSupport.ask("fixture-helper", text: "resume")
        let result = await typing.value
        XCTAssertNil(result)
        XCTAssertEqual(requests(since: start, route: route).inputs, 1)
        XCTAssertEqual(switched.withLock { $0 }, .terminal)
        XCTAssertEqual(app.navigator.path, [.tab(ref)])
        XCTAssertTrue(app.presences.inUse(key), "Kept for the Terminal segment to take over")
        try await TestSupport.eventually { !app.presences.inUse(key) }
    }
}
