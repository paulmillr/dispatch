import DispatchWire
import XCTest
@testable import DispatchApp

/// The Mac's own consumers of a host's values (`HostileValueTests` has the shared ones): a host's mux trees
/// through `HelperWorkspace`, its stats into the stats panel's model, its chat records into the transcript.
@MainActor
final class HostileMacValueTests: RecordedCase {
    /// Every tree a host may send, taken the way a pushed tree is: one the views cannot take changes nothing (no tree
    /// kept, no space made); one they can is applied without a trap or a hang.
    func testAHostsTreesApplyWholeOrNotAtAll() async throws {
        let restore = TestSupport.preserveRuntime()
        let runtime = TerminalRuntime.shared
        let workspace = Workspace(); runtime.workspace = workspace
        let connection = SSHConnectionID()
        AppHelper.routes.withLock { $0[connection] = 7 }
        let helper = HelperWorkspace(workspace: workspace, endpoint: .remote(connection), host: .authenticated("fixture"))
        workspace.helpers[.remote(connection)] = helper
        defer { AppReplay.retire {
            helper.stop(); AppHelper.routes.withLock { $0[connection] = nil }; restore()
        } }
        let route = HelperWorkspace.Route(mux: UInt64(Api.MuxKind.tmux.rawValue), key: "tmux/fixture")
        var applied = 0
        hostile("helper.tree", seed: 0x0DD5_EED5, cases: 300) { v in (HostileValueTests.tree(&v), v.pick([UInt16(9), 0, .max])) } feed: { tree, backend in
            let before = (helper.trees[route], workspace.spaces.count)
            helper.hear(tree, backend: backend, route: route)
            if helper.trees[route]?.tree == Mux.Tree(tree, backend: backend).tree { applied += 1 }
            if !Mux.Tree(tree, backend: backend).valid {
                XCTAssertEqual(helper.trees[route]?.tree, before.0?.tree, "an invalid tree was kept")
                XCTAssertEqual(workspace.spaces.count, before.1, "an invalid tree changed the spaces")
            }
        }
        XCTAssertGreaterThan(applied, 50, "few trees reached apply")
    }

    /// A host's statistics as the stats panel shows them: percentages, sizes, uptime and the top processes take any
    /// number.
    func testAHostsStatisticsFormat() {
        hostile("stats", seed: 0x57A7_5EED, cases: 100) { v -> Stats.Pushed in
            var pushed = Stats.Pushed()
            pushed.sample = Api.StatsSample(cpu: v.maybe { $0.double() }, load: v.maybe { $0.double() },
                                            memory: v.maybe { Api.StatsAmount(total: $0.int(), used: $0.int()) }, cores: v.list { $0.double() },
                                            received: v.maybe { $0.double() }, sent: v.maybe { $0.double() }, loads: v.maybe { $0.list { $0.double() } },
                                            swapTotal: v.maybe { $0.int() }, swapUsed: v.maybe { $0.int() }, uptime: v.maybe { $0.double() },
                                            memoryTotal: v.maybe { $0.int() }, memoryUsed: v.maybe { $0.int() })
            pushed.processes = Api.StatsProcesses(rows: v.list(many: 500) { Api.StatsProcess(pid: $0.id(), name: $0.string(long: 500), cpu: $0.maybe { $0.double() }, rss: $0.maybe { $0.int() }) },
                                                  truncated: v.bool())
            pushed.disk = Api.StatsDisk(total: v.int(), available: v.int(),
                                        volumes: v.maybe { $0.list { Api.StatsVolume(paths: $0.list { $0.string() }, identity: $0.key("v"), total: $0.int(), available: $0.int()) } })
            return pushed
        } feed: { pushed in
            let sample = Stats.host(pushed, storage: true, processes: true)
            _ = (sample.memoryPercent, sample.diskPercent, sample.diskUsed, sample.topCPU, sample.topMemory)
            var snapshot = HostStatisticsSnapshot(host: "fixture", account: nil, remote: true, state: .ready, date: System.date())
            snapshot.cpu = pushed.sample?.cpu; snapshot.cores = pushed.sample?.cores; snapshot.load = pushed.sample?.loads
            snapshot.memoryUsed = pushed.sample?.memoryUsed; snapshot.memoryTotal = pushed.sample?.memoryTotal
            snapshot.uptime = pushed.sample?.uptime; snapshot.receivedPerSecond = pushed.sample?.received
            snapshot.volumes = sample.volumes; snapshot.processes = sample.processes
            snapshot.history = (pushed.sample?.cores ?? []).map { .init(date: System.date(), cpu: $0, memoryPercent: $0) }
            _ = (snapshot.peakCPU, snapshot.diskUsed, snapshot.memoryPercent, snapshot.diskPercent, snapshot.topCPU, snapshot.topMemory,
                 snapshot.uptimeText, snapshot.statusText, HostStatisticsSnapshot.gib(snapshot.memoryUsed), HostStatisticsSnapshot.rate(snapshot.receivedPerSecond))
            _ = snapshot.historySegments(memory: true, at: System.date())
        }
    }
}
