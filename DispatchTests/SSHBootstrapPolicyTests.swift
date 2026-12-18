import Foundation
import XCTest
@testable import DispatchApp

final class SSHBootstrapPolicyTests: RecordedCase {
    func testDeadlineReapsAnAuxiliaryCommandIgnoringTermination() async throws {
        let started = ContinuousClock.now
        do {
            _ = try await SSHCommand.run(executable: "/bin/sh", arguments: ["-c", "trap '' TERM; while :; do :; done"], timeout: 0.05)
            XCTFail("The command must time out")
        } catch { }
        XCTAssertLessThan(started.duration(to: .now), .seconds(2))
    }
}
