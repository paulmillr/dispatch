import Foundation
import XCTest
@testable import DispatchApp

@MainActor
final class TerminalScrollbarTests: RecordedCase {
    func testHistoryRangeClampsEmptyShrinkingAndExtremeValues() throws {
        XCTAssertFalse(TerminalScrollState().canScroll)
        XCTAssertFalse(TerminalScrollState(total: 20, offset: 100, visible: 30).canScroll)
        let state = TerminalScrollState(total: 120, offset: 999, visible: 20)
        XCTAssertEqual(state.offset, 100)
        XCTAssertEqual(state.row(at: 0.5), 50)
        XCTAssertEqual(state.row(at: -1), 0)
        XCTAssertEqual(state.row(at: 2), 100)
        XCTAssertEqual(state.row(at: .nan), 100)
        let huge = TerminalScrollState(total: .max, visible: 1)
        XCTAssertEqual(huge.row(at: 1), UInt64.max - 1)
        XCTAssertLessThan(huge.row(at: Double(1).nextDown), huge.maximum)
    }
}
