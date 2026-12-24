import DispatchCore
import XCTest

final class StatisticsHistoryTests: XCTestCase {
    private func merge(_ recorded: [Int], into seen: [Int]) -> [Int] {
        StatisticsHistory.merge(recorded, into: seen) { Date(timeIntervalSince1970: Double(abs($0))) }
    }

    /// The host's record stands for the time it covers (negative here), what the app saw for the rest.
    func testTheRecordReplacesWhatWasSeenOverItsTime() {
        XCTAssertEqual(merge([-15, -30, -45], into: [5, 20, 30, 45, 50]), [5, -15, -30, -45, 50])
        XCTAssertEqual(merge([-40], into: [10, 20, 30]), [10, 20, 30, -40], "a recorder that just started takes nothing away")
        XCTAssertEqual(merge([], into: [10, 20]), [10, 20], "no recorder")
        XCTAssertEqual(merge([-10, -20], into: []), [-10, -20])
    }
}
