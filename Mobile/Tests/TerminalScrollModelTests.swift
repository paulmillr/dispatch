import Foundation
import XCTest
@testable import DispatchMobile

/// Finger scrolling: points accumulate into whole lines with the remainder carried across updates, and the helper's
/// reported history position clamps to its maximum and resets on reattach.
final class TerminalScrollModelTests: RecordedCase {
    func testPointsBecomeWholeLinesWithTheRemainderCarried() {
        var model = TerminalScrollModel()
        XCTAssertEqual(model.lines(points: 10, lineHeight: 16), 0)
        XCTAssertEqual(model.lines(points: 10, lineHeight: 16), 1)
        XCTAssertEqual(model.pending, 4, accuracy: 1e-9)
        XCTAssertEqual(model.lines(points: -36, lineHeight: 16), -2)
        model.endGesture()
        XCTAssertEqual(model.pending, 0)
        XCTAssertEqual(model.lines(points: 5, lineHeight: 0), 0)
        model.history(.init(offset: 10, maximum: 5, viewport: 20))
        XCTAssertEqual(model.serverOffset, 5)
        XCTAssertEqual(model.serverMaximum, 5)
        model.reattached()
        XCTAssertEqual(model.serverOffset, 0)
        XCTAssertNil(model.serverMaximum)
        XCTAssertEqual(model.pending, 0)
    }
}
