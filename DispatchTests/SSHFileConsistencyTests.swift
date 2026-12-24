import DispatchCore
import Foundation
import XCTest
@testable import DispatchApp

@MainActor
final class SSHFileConsistencyTests: RecordedCase {
    func testSameInodeMiddleRewriteInvalidatesRemoteHistoryAndLiveGeneration() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        let link = try await app.login(server, surface: XCTUnwrap(app.workspace.activeSurfaceID))
        let id = link.launch.connectionID
        try await TestSupport.eventually(timeout: .seconds(20)) { AppHelper.routes.withLock { $0[id] } != nil }
        // Where Codex keeps a session's transcript on the host (its CODEX_HOME's sessions): the helper reads no transcript
        // outside the agents' session roots unless a live session names it (parts/chat.rs `transcript_allowed`).
        let session = System.uuid().uuidString
        let sessions = server.agents.appendingPathComponent("codex/sessions/2000/01/01")
        try await System.directory(sessions)
        let path = sessions.appendingPathComponent("rollout-2000-01-01T00-00-00-\(session).jsonl")
        func line(_ type: String, _ payload: [String: String]) throws -> Data {
            try JSONSerialization.data(withJSONObject: ["type": type, "timestamp": "2000-01-01T00:00:00Z", "payload": payload], options: .sortedKeys) + Data([10])
        }
        var bytes = try line("session_meta", ["id": session, "cli_version": "0.153.4"])
        for index in 0..<300 {
            bytes += try line("event_msg", ["type": "task_started", "turn_id": "turn-\(index)"])
            bytes += try line("event_msg", ["type": "user_message", "message": "ORIGINAL_\(index)", "turn_id": "turn-\(index)"])
            bytes += try line("event_msg", ["type": "task_complete", "turn_id": "turn-\(index)"])
        }
        try await System.write(bytes, to: path)
        let chat = HelperChat(archive: .init(key: "codex", path: path.path, session: session), endpoint: .remote(link.launch.connectionID))
        let initial = try await chat.page(earlier: nil), cursor = try XCTUnwrap(initial.earlier)
        let range = try XCTUnwrap(bytes.range(of: Data("ORIGINAL_280".utf8)))
        XCTAssertGreaterThan(range.lowerBound, 256); XCTAssertLessThan(range.upperBound, bytes.count - 256)
        // The rewrite in place (modification date kept) is one recorded action on the fixture's file: its outcome is
        // the file's identity (inode, size) before and after.
        let identities = try await System.act("file.rewrite", [path.path, String(range.lowerBound), "REPLACED_280"]) { () -> [[UInt64?]] in
            let before = try FileManager.default.attributesOfItem(atPath: path.path)
            let file = try FileHandle(forWritingTo: path)
            try file.seek(toOffset: UInt64(range.lowerBound)); try file.write(contentsOf: Data("REPLACED_280".utf8)); try file.close()
            try FileManager.default.setAttributes([.modificationDate: XCTUnwrap(before[.modificationDate])], ofItemAtPath: path.path)
            let after = try FileManager.default.attributesOfItem(atPath: path.path)
            return [before, after].map { [$0[.systemFileNumber] as? UInt64, $0[.size] as? UInt64] }
        }
        XCTAssertEqual(identities.last, identities.first)
        do {
            let stale = try await chat.page(earlier: cursor)
            XCTAssertTrue(stale.records.isEmpty, "A rewritten file cannot answer the old generation")
        } catch let failure as HelperFailure { XCTAssertEqual(failure.code, "history") }
        let fresh = try await chat.page(earlier: nil)
        XCTAssertTrue(fresh.records.contains { $0.text == "REPLACED_280" })
        XCTAssertFalse(fresh.records.contains { $0.text == "ORIGINAL_280" })
    }
    func testConcurrentFileRangesAndPreviewsShareTheBoundedWorker() async throws {
        let app = try await TmuxWalkthrough(autoClose: true); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        let origin = try XCTUnwrap(app.workspace.activeSurfaceID)
        try await app.wait { app.runtime.views[origin]?.surface != nil }
        TerminalTestSupport.send("ssh " + (server.options + [server.destination]).map(ShellQuoting.quote).joined(separator: " "),
                                 to: try XCTUnwrap(app.runtime.views[origin]))
        try await TestSupport.eventually(timeout: .seconds(20)) {
            TerminalTestSupport.loggedIn(app.runtime, origin)
        }
        let endpoint = HelperWorkspace.Endpoint.remote(try XCTUnwrap(app.runtime.link(of: origin)).launch.connectionID)
        let path = server.root.appendingPathComponent("ssh-concurrent-" + System.uuid().uuidString + ".txt")
        let contents = String(repeating: "Stable remote content · λ\n", count: 4096)
        try await System.write(Data(contents.utf8), to: path)
        let responses = try await withThrowingTaskGroup(of: String.self, returning: [String].self) { group in
            for _ in 0..<24 {
                group.addTask { try await ToolDocument(path: path.path, diff: "").source(in: "/", endpoint: endpoint) }
            }
            var result: [String] = []
            for try await response in group { result.append(response) }
            return result
        }
        XCTAssertEqual(responses, Array(repeating: contents, count: 24), "Concurrent previews through one remote helper must not collide or mix their responses")
    }
}
