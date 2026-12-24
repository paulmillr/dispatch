import Foundation
import XCTest
@testable import DispatchMobile

/// The phone's periodic traffic on one clock (docs/ios.md, Traffic): the stats' samples and the branch poll end their
/// waits on the same 15 s ticks (upstream HostTrafficTests; its liveness ping now belongs to the helper's link).
@MainActor
final class HostTrafficTests: XCTestCase {
    private static let tick = Date(timeIntervalSinceReferenceDate: 800_000_010)

    func testTheSharedClock() {
        XCTAssertEqual(HostStatistics.cadence(viewing: false, frugal: false), HostTraffic.interval)
        XCTAssertEqual(SpaceGitFacts.branchInterval, HostTraffic.interval)
        let tick = Self.tick
        XCTAssertEqual(HostTraffic.tick(after: tick.addingTimeInterval(-14), minimum: .seconds(1)), tick)
        XCTAssertEqual(HostTraffic.tick(after: tick.addingTimeInterval(-0.5), minimum: .seconds(1)), tick.addingTimeInterval(15),
                       "at most a second late, never two ticks a moment apart")
        // A loop's next tick is at least half a cadence away: a read just off the grid moves onto it.
        XCTAssertEqual(HostTraffic.wait(every: .seconds(15), from: tick.addingTimeInterval(-8)).tick, tick)
        XCTAssertEqual(HostTraffic.wait(every: .seconds(15), from: tick.addingTimeInterval(-7)).tick, tick.addingTimeInterval(15))
        XCTAssertEqual(HostTraffic.wait(every: .seconds(15), from: tick.addingTimeInterval(-8)).delay, .seconds(8))
        // Low Power Mode's 30 s ticks are ticks of the 15 s clock: every other one.
        let slow = HostTraffic.wait(every: .seconds(30), from: tick).tick
        XCTAssertEqual(slow.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy: 15), 0)
        XCTAssertGreaterThanOrEqual(slow.timeIntervalSince(tick), 15)
    }

    /// Frugal mode: Low Power Mode or Low Data Mode (a constrained path; cellular alone is not), posted when it changes;
    /// the polls' cadence doubles under it.
    func testFrugalModeFollowsThePathAndPostsItsChanges() throws {
        guard !System.lowPowerMode else { throw XCTSkip("Low Power Mode is on") }
        Frugal.path(constrained: false)
        defer { Frugal.unpin(); Frugal.path(constrained: false) }
        XCTAssertFalse(Frugal.active)
        let posts = Recorder<Int>()
        let observer = NotificationCenter.default.addObserver(forName: Frugal.changed, object: nil, queue: nil) { _ in posts.append(1) }
        defer { NotificationCenter.default.removeObserver(observer) }
        Frugal.path(constrained: true)
        XCTAssertEqual(Frugal.reason, .lowData)
        Frugal.path(constrained: true)
        XCTAssertEqual(posts.values.count, 1, "only changes post")
        Frugal.pin(nil)
        XCTAssertFalse(Frugal.active, "pinned by a test")
        Frugal.unpin()
        XCTAssertTrue(Frugal.active)
        Frugal.path(constrained: false)
        XCTAssertFalse(Frugal.active)
        XCTAssertEqual(posts.values.count, 4)
        XCTAssertEqual(HostTraffic.cadence(.seconds(15), frugal: true), .seconds(30))
        XCTAssertEqual(HostTraffic.cadence(.seconds(15), frugal: false), .seconds(15))
        XCTAssertEqual(HostTraffic.cadence(.seconds(60), frugal: true), .seconds(60))
    }
}
