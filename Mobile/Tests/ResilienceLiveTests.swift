import DispatchCore
import XCTest
@testable import DispatchMobile

/// Resilience against this Mac's fixture sshd (`scripts/mobile-live-fixture.py start` and `serve`, passed as
/// `TEST_RUNNER_DISPATCH_LIVE_FIXTURE=/tmp/sim-…/live.json`; skipped without it): a first run fills the cache file, a
/// second launch shows the cached spaces before it connects and keeps the same rows when the live data arrives, the
/// sshd going away turns the thread's banner to M4c's "Reconnecting", and a network change after it returns reconnects
/// at once. Full suite: it needs the fixture.
@MainActor
final class ResilienceLiveTests: RecordedCase {
    private struct Live: Decodable {
        let host: String
        let port: Int
        let user: String
        let keyFile: String
        let root: String
    }

    private func live() throws -> Live {
        guard let path = ProcessInfo.processInfo.environment["DISPATCH_LIVE_FIXTURE"] else {
            throw XCTSkip("No live fixture (TEST_RUNNER_DISPATCH_LIVE_FIXTURE)")
        }
        return try JSONDecoder().decode(Live.self, from: Data(contentsOf: URL(fileURLWithPath: path)))
    }

    private func ask(_ command: String, live: Live) async throws {
        let requests = URL(fileURLWithPath: live.root).appendingPathComponent("requests")
        let name = "\(Int(Date().timeIntervalSince1970 * 1000))-\(command)"
        try Data().write(to: requests.appendingPathComponent(name))
        try await TestSupport.eventually(timeout: .seconds(15)) {
            FileManager.default.fileExists(atPath: requests.appendingPathComponent(name + ".done").path)
        }
    }

    /// Upstream testTheCacheAndAReconnectAgainstTheFixture: a first run fills the cache file; a second launch shows the
    /// cached spaces before it connects and keeps the same rows once live; the sshd going away turns the thread's banner
    /// to "Reconnecting", and a network change after it returns reconnects at once.
    func testTheCacheAndAReconnectAgainstTheFixture() async throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("live-cache-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        addTeardownBlock { try await AppReplay.retire { try? FileManager.default.removeItem(at: folder) } }
        let file = folder.appendingPathComponent("cache.sqlite")
        var record = ResilienceFixture.host("this-mac")
        // This case interrupts SSH; a UDP route intentionally survives the SSH session ending (spec "Server over server").
        record.udp = false

        // First run: connect, and the cache file gets the host's live state.
        let first = try await TestSupport.fixtureSessions([record], active: true)
        let firstApp = ResilienceFixture.composition(first, cache: HostCache(store: try SQLiteKeyValueStore(url: file, disposable: true)))
        try await TestSupport.eventually(timeout: .seconds(30)) {
            first.session(record.id)?.link == .connected && first.session(record.id)?.topologyIsLive == true
        }
        try await TestSupport.eventually { firstApp.tabs.workspace(record.id)?.spaces.isEmpty == false }
        let spaces = try XCTUnwrap(firstApp.tabs.workspace(record.id)).spaces.map(\.name)
        firstApp.scenePhaseChanged(.background)
        XCTAssertEqual(first.session(record.id)?.link, .disconnected)
        XCTAssertTrue(FileManager.default.fileExists(atPath: file.path), "written when the app went to the background")

        // A second launch: the first frame shows the cached spaces, stale; connecting keeps the same rows.
        let second = try await TestSupport.fixtureSessions([record], active: false)
        let app = ResilienceFixture.composition(second, cache: HostCache(store: try SQLiteKeyValueStore(url: file, disposable: true)))
        let workspace = try XCTUnwrap(app.tabs.workspace(record.id))
        XCTAssertEqual(workspace.spaces.map(\.name), spaces, "from the cache, before any connection")
        XCTAssertNotEqual(workspace.host.state, .connected)
        XCTAssertEqual(second.session(record.id)?.multiplexerLine?.hasPrefix("tmux"), true)
        let rows = workspace.tabs.map(ObjectIdentifier.init)
        second.setActive(true)
        let session = try XCTUnwrap(second.session(record.id))
        try await TestSupport.eventually(timeout: .seconds(30)) { session.link == .connected && workspace.host.state == .connected }
        XCTAssertEqual(workspace.tabs.map(ObjectIdentifier.init), rows, "the cached rows became the live ones in place")

        // The sshd goes away: M4c's banner; back, a network change reconnects at once.
        let thread = app.conversations.session(for: ChatConversationKey(host: record.id, node: workspace.tabs.first?.panes.first?.key ?? "x"))
        XCTAssertNil(ChatLinkBanner.title(thread.link, host: "this-mac"))
        addTeardownBlock { try await TestSupport.ask("start-sshd") }
        try await TestSupport.ask("stop-sshd")
        try await TestSupport.eventually(timeout: .seconds(10), diagnostic: "link \(session.link)") { if case .reconnecting = session.link { true } else { false } }
        XCTAssertEqual(ChatLinkBanner.title(thread.link, host: "this-mac"), "Reconnecting to this-mac")
        XCTAssertEqual(workspace.tabs.map(ObjectIdentifier.init), rows, "the rows stay while reconnecting")
        try await TestSupport.ask("start-sshd")
        second.networkChanged()
        try await TestSupport.eventually(timeout: .seconds(30)) { session.link == .connected }
        XCTAssertNil(ChatLinkBanner.title(thread.link, host: "this-mac"))
        XCTAssertEqual(workspace.tabs.map(ObjectIdentifier.init), rows)
        // A live connection checks itself on a network change and stays up.
        second.networkChanged()
        try await Task.sleep(for: .seconds(1))
        XCTAssertEqual(session.link, .connected)
        second.setActive(false)
    }
}
