import AppKit
import Darwin
import XCTest

@testable import DispatchApp

@MainActor
final class HelperRendererIntegrationTests: XCTestCase {
}

extension HelperRendererIntegrationTests {
    /// A retained tab can keep a terminal id an earlier helper process gave another pane. Output
    /// goes to the tab that attached the terminal (its renderer had the snapshot), not the first
    /// tab with that id; a tab that moved on to another terminal falls back to the tab showing it.
    func testOutputGoesToTheTabThatAttachedTheTerminal() {
        let stale = System.uuid(), attaching = System.uuid()
        var showing: [UUID: UInt64] = [stale: 5, attaching: 5]
        func receiver(_ connected: Set<UUID>) -> UUID? {
            HelperWorkspace.receiver(of: 5, attached: [5: attaching], connected: connected, shown: stale) { showing[$0] }
        }
        XCTAssertEqual(receiver([stale, attaching]), attaching)
        XCTAssertEqual(receiver([stale]), stale, "Without the attaching renderer, the tab showing it")
        showing[attaching] = 6
        XCTAssertEqual(receiver([stale, attaching]), stale, "The attaching tab shows another terminal now")
        XCTAssertNil(HelperWorkspace.receiver(of: 7, attached: [5: attaching], connected: [attaching], shown: nil) { showing[$0] })
    }
}

extension HelperRendererIntegrationTests {
}
