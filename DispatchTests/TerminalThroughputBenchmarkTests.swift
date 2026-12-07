import XCTest
@testable import DispatchApp

/// scripts/benchmark-terminal-throughput.py measures any terminal from inside it. Its self-test
/// plays the terminal under a pty: every line must arrive whole and in order per stream, and
/// every end check (the cursor column after the sentinel) must pass.
@MainActor
final class TerminalThroughputBenchmarkTests: RecordedCase {
    func testSelfTestSeesEveryLineInOrder() throws {
        let python = Process()
        python.executableURL = URL(fileURLWithPath: "/usr/bin/python3")
        python.arguments = ["-B", CodexTestSupport.root.appendingPathComponent("scripts/benchmark-terminal-throughput.py").path, "--self-test", "--mib", "1"]
        // A self-test that stops making progress fails with what it printed instead of holding the run.
        let exit = try TestSupport.live(python, input: Data(), timeout: 300), text = String(decoding: exit.output, as: UTF8.self)
        XCTAssertFalse(exit.timedOut, text + String(decoding: exit.errors, as: UTF8.self))
        XCTAssertEqual(exit.status, 0, text + String(decoding: exit.errors, as: UTF8.self))
        XCTAssertTrue(text.hasSuffix("self-test: ok\n"), text)
    }
}
