import Foundation
import XCTest
@testable import DispatchMobile

/// XCTest instantiates the test bundle's principal class before running any cases: each case's app capture or replay
/// (AppCase, as the Mac's DispatchTestObserver begins and ends its cases).
@objc(DispatchMobileTestObserver)
final class DispatchMobileTestObserver: NSObject, XCTestObservation {
    /// The checkout this bundle was built from: the simulator sees the Mac's files.
    static let checkout = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
    static let corpus = Corpus(sources: ["Mobile/Tests", "DispatchTests"].map { checkout.appendingPathComponent($0) }, checkout: checkout)

    override init() {
        super.init()
        XCTestObservationCenter.shared.addTestObserver(self)
        RecordedCase.prepare = Self.prepare
    }

    /// The case that ran last: a helper running before the next one begins was started by what it left behind.
    nonisolated(unsafe) private static var previous = "the bundle's start"

    private static func prepare(_ testCase: XCTestCase) async throws -> (() async -> Void) {
        let identifier = AppCase.identifier(testCase, bundle: "DispatchMobileTests")
        // Something a case made still calls the helper after its end (it started one outside any case): that case is
        // named here, once, and the helper ends, so the cases after it begin as their own.
        let stray = await AppHelper.shared.running()
        if stray { await AppHelper.shared.stop() }
        if stray { XCTFail("A helper started outside any case, after \(Self.previous): something that case made still calls the helper") }
        Self.previous = identifier
        let begun = try await AppCase.begin(identifier, corpus: Self.corpus)
        if let folder = begun.folder { AppCase.journals[identifier] = folder.path }
        return { @MainActor in
            // What the case made ends with it (TestSupport.owned), before its helper does.
            await AppReplay.retire { await TestSupport.end(); TestSupport.restoreCaseInputs() }
            await Task.yield(); await Task.yield()
            do { try await AppReplay.teardown().value }
            catch { AppReplay.fail(error); XCTFail("App teardown barrier failed: \(error)") }
            await AppCase.finish(identifier, begun)
        }
    }

    func testCaseWillStart(_ testCase: XCTestCase) {
        AppCase.log(testCase, AppCase.identifier(testCase, bundle: "DispatchMobileTests"), "start")
    }

    func testCaseDidFinish(_ testCase: XCTestCase) {
        AppCase.log(testCase, AppCase.identifier(testCase, bundle: "DispatchMobileTests"), "end")
    }
}
