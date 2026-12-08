import DispatchWire
import XCTest
@testable import DispatchMobile

/// The iPhone's own consumers of a host's values (`HostileValueTests` has the shared ones): its trees into the
/// tab list and New space's completion, its records into the thread and the Watch's cards, its stats into the stats
/// screens' numbers.
@MainActor
final class HostileMobileValueTests: RecordedCase {
    /// A tree the views cannot take changes nothing; one they can is applied, and New space completes from it.
    func testAHostsTreesApplyWholeOrNotAtAll() {
        let workspace = MobileWorkspace(host: TabsFixtures.host, activity: TabActivityStore(url: nil), now: { Date() })
        workspace.apply(TabsFixtures.app().topology)
        hostile("mobile.tree", seed: 0x0B11_E5EED, cases: 300) { v in (HostileValueTests.tree(&v), v.pick([UInt16(1), 9, .max])) } feed: { tree, backend in
            let topology = Mux.Tree(tree, backend: backend)
            let before = workspace.spaces.map(\.id)
            workspace.apply(topology)
            if !topology.valid { XCTAssertEqual(workspace.spaces.map(\.id), before, "an invalid tree changed the spaces") }
            _ = NewSpaceSheet.complete("/", in: workspace)
            _ = MobileWorkspace.detached(in: topology, host: TabsFixtures.host.id)
        }
    }

    /// A host's records into the thread, each turn's steps and the Watch's card for it.
    func testAHostsRecordsBecomeTheThreadAndTheWatchsCards() {
        let link = ChatLink(route: 0, pane: nil, chat: nil)
        hostile("mobile.records", seed: 0x0B11_E5EEE, cases: 150) { v in v.list(many: 60) { HostileValueTests.record(&$0) } } feed: { records in
            var transcript = MobileTranscript()
            transcript.apply(link.converted(records), historical: true)
            _ = transcript.rows(foldingThinking: true)
            for turn in transcript.turns { _ = WatchThreadBuilder.summary(ChatTurnSummary(turn), directory: "/fixture") }
        }
    }

    /// A host's stats as the stats screens write them: percentages, shares and sizes of any number.
    func testAHostsStatsFormat() {
        hostile("mobile.stats", seed: 0x0B11_E5EEF, cases: 400) { v in (v.double(), v.int(UInt64.self), v.maybe { $0.int(UInt64.self) }) } feed: { percent, total, size in
            _ = HostStatsFormat.percent(percent)
            _ = HostStatsFormat.share(total, percent: percent)
            _ = HostStatsFormat.size(size)
            _ = HostStatsFormat.sizeText(size)
        }
    }
}
