import Foundation
import DispatchLink
import XCTest
@testable import DispatchApp

/// A host left idle on ssh's channel, then used. The paced link says nothing while nothing happens (helper surface.rs
/// `Paced`: no heartbeat without news), so a session that only woke on the heartbeat would hang here. Disabled in every
/// suite (it waits two idle periods); run by name, its transport ssh (test/suites.json). The runner bounds a test to 300 s
/// (test/xcode.py), so each idle period is 110 s here, a hundred times the old heartbeat's interval; the helper's
/// process test `energy::udp::idle_host_answers_after_long_idle` idles six minutes twice.
@MainActor
final class SSHIdleLinkTests: RecordedCase {
    /// After each idle period (`DISPATCH_TEST_IDLE_SECONDS`, 110 by default), both ways and in normal time: a typed
    /// command's output, a 2 MB host file read (the read that once stalled when only heartbeats went one way), a 1 MB
    /// file written to the host, and a listing.
    func testAnIdleHostAnswersEverythingAfterwards() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        let link = try await app.login(server, surface: XCTUnwrap(app.workspace.activeSurfaceID))
        let id = link.launch.connectionID
        try await TestSupport.eventually(timeout: .seconds(20)) { AppHelper.routes.withLock { $0[id] } != nil }
        let files = HelperFilesSource(endpoint: .remote(id), home: nil, hostLabel: nil)
        let terminal = try XCTUnwrap(app.runtime.views[XCTUnwrap(app.workspace.activeSurfaceID)])
        let bytes = pattern(2 << 20, seed: 7), file = server.root.appendingPathComponent("idle.bin")
        // Too large a recorded write's input for a replayed link: the fixture writes it, recorded by its size.
        _ = try await TestSupport.fixture("file.pattern", input: [file.path, String(bytes.count)]) { () throws -> Bool in
            try bytes.write(to: file, options: .atomic)
            return true
        }
        let idle = Duration.seconds(System.environment("DISPATCH_TEST_IDLE_SECONDS").flatMap { Int($0) } ?? 110)
        for round in 1...2 {
            try await System.sleep(for: idle, "idle host link")
            let started = ContinuousClock.now
            TerminalTestSupport.send("printf 'IDLE_ROUND_%s_%s\\n' \(round) DONE", to: terminal)
            try await app.wait { TerminalTestSupport.screen(terminal: terminal).contains("IDLE_ROUND_\(round)_DONE") }
            let typed = ContinuousClock.now - started
            let read = try await files.read(file.path, offset: 0, length: UInt64(bytes.count), revision: nil)
            XCTAssertEqual(read.data, bytes, "round \(round): every byte of the host file arrives")
            let folder = try await files.list(server.root.path, hidden: true)
            let upload = pattern(1 << 20, seed: UInt8(round)), target = server.root.appendingPathComponent("upload-\(round).bin")
            let written = try await files.write(target.path, data: upload, mode: nil, replace: false, parent: XCTUnwrap(folder.identity), replaced: nil)
            XCTAssertEqual(written.size, UInt64(upload.count), "round \(round): the upload is whole")
            let after = try await files.list(server.root.path, hidden: true)
            XCTAssertTrue(after.entries.map(\.name).contains("upload-\(round).bin"), "round \(round): the host lists the upload")
            let elapsed = ContinuousClock.now - started
            print("SSHIdleLinkTests round \(round): typed command \(typed), all four \(elapsed)")
            XCTAssertLessThan(elapsed, .seconds(30), "round \(round): the link answered in normal time after its idle period")
        }
    }

    private func pattern(_ count: Int, seed: UInt8) -> Data { Data((0..<count).map { UInt8(truncatingIfNeeded: $0 &* 31 &+ Int(seed)) }) }
}
