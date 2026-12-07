import Foundation
import XCTest
@testable import DispatchApp

@MainActor
final class PiDiscoveryTests: RecordedCase {
    /// Pi's setup home from PI_CODING_AGENT_DIR as the helper sees it: unset or empty is the default ~/.pi/agent,
    /// `~/x` and `~` are under the home. The app's helper starts with each value (its home is the test home).
    func testPiSetupHomeTreatsEmptyEnvironmentAsDefault() async throws {
        let home = System.home
        for value in [nil, "", "~/private-pi", "~"] as [String?] {
            let expected = home.appendingPathComponent(value == "~" ? "" : value == "~/private-pi" ? "private-pi" : ".pi/agent")
            let restore = await TestSupport.helper(environment: ["PI_CODING_AGENT_DIR": value])
            let setup = try await HelperChat.setup(.local, key: "pi", enabled: true, terminal: nil)
            let installed = try XCTUnwrap(setup, "the helper lists pi")
            let script = expected.appendingPathComponent("extensions/dispatch-chat.js")
            XCTAssertEqual(installed.edits.filter { $0.path.hasSuffix("extensions/dispatch-chat.js") }.map(\.path), [script.path])
            let got = await System.exists(script)
            XCTAssertTrue(got)
            _ = try await HelperChat.setup(.local, key: "pi", enabled: false, terminal: nil)
            let got2 = await System.exists(script)
            XCTAssertFalse(got2)
            await restore()
        }
    }
}
