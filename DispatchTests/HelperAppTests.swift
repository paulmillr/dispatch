import DispatchCore
import Foundation
import os
import Darwin
import DispatchLink
import DispatchWire
import XCTest
@testable import DispatchApp

/// The app's packaged helper (rewritten from upstream Helper2Tests for this helper). Each harness's hook payload
/// normalization moved into the helper: helper/bin/tests/hooks.rs bundled_native_hook_round and
/// the harness hook tests cover it.
final class HelperAppTests: RecordedCase {
    /// Presentation handoff never closes a live carrier; only its actual owner may release it.
    @MainActor
    func testHiddenCarrierSurvivesAdoptionAndEndsWithItsPhysicalOwner() {
        var carriers = HelperWorkspace.Carriers()
        let id = UUID(uuidString: "00000000-0000-0000-0000-000000000001")!
        let tab = TerminalTab(id: id, directory: "/")
        let key = HelperWorkspace.Carriers.Key(epoch: 1, backend: 1, pane: 3)
        XCTAssertEqual(carriers.update(epoch: 1, backend: 1, panes: [(3, false)], tabs: [3: tab]), [])
        XCTAssertEqual(carriers.values, [:])
        XCTAssertEqual(carriers.update(epoch: 1, backend: 1, panes: [(3, true)], tabs: [3: tab]), [])
        XCTAssertEqual(carriers.values, [key: tab])
        XCTAssertTrue(carriers.retains(id, epoch: 1))
        XCTAssertFalse(carriers.retains(id, epoch: 0))
        XCTAssertEqual(carriers.update(epoch: 0, backend: 1, panes: [], tabs: [:]), [])
        XCTAssertEqual(carriers.update(epoch: 1, backend: 5, panes: [(8, false)], tabs: [:]), [])
        XCTAssertEqual(carriers.values, [key: tab])
        XCTAssertEqual(carriers.update(epoch: 1, backend: 1, panes: [(3, false)], tabs: [:]), [])
        XCTAssertEqual(carriers.values, [:], "An unhidden carrier returns to its existing presentation")
        _ = carriers.update(epoch: 1, backend: 1, panes: [(3, true)], tabs: [3: tab])
        XCTAssertEqual(carriers.update(epoch: 1, backend: 1, panes: [], tabs: [:]), [id])
        XCTAssertEqual(carriers.values, [:])
        _ = carriers.update(epoch: 1, backend: 1, panes: [(3, true)], tabs: [3: tab])
        XCTAssertEqual(carriers.end(), [id])
        XCTAssertEqual(carriers.values, [:])
        XCTAssertFalse(carriers.retains(id, epoch: 1))
    }

    /// Whole native-key maps from recorded tmux trees and the helper's own; each fixture carries its source, hash and
    /// record. The keys are the workspace's (HelperWorkspace.Tree): the nodes the app shows (a collapsed window's panes sit in its
    /// session), each by its server's own key.
    @MainActor
    func testMuxNativeKeysAreIndependentOfOpaqueNodeNumbers() throws {
        struct Record: Decodable {
            let name: String
            let backend: UInt16
            let native: Bool
            let tree: Data
            let keys: [String: String]
        }
        let url = System.checkout.appendingPathComponent("DispatchTests/HelperClient/Fixtures/mux-native-keys.json")
        for record in try JSONDecoder().decode([Record].self, from: Data(contentsOf: url)) {
            let value = try XCTUnwrap(Api.MuxTree.decode(Array(record.tree)))
            let tree = HelperWorkspace.Tree(value, backend: record.backend)
            let collapsed = Set(value.sessions.flatMap(\.windows).filter(\.collapsed).map { UInt64($0.id) })
            let shown = tree.nodes.filter { !collapsed.contains($0.key) && !(record.native && $0.value.kind == .window) }
            XCTAssertEqual(Dictionary(uniqueKeysWithValues: shown.map { (String($0.key), $0.value.key) }), record.keys, record.name)
        }
    }

    /// A workspace's commands go out in the order they were made, each once the one before it went out, whatever order
    /// their tasks resume in (Mux.send's turns); a turn that ends before going out lets the next one go.
    /// A pane is opened at its view's cells (pty.open's grid) only when the view shows at least one of each, as the Mac
    /// pane's resized() asks: a view with less (a split being made, an animation) opens with none, at the pane's own size.
    func testAPaneOpensAtItsViewsGridOnlyWhenItShowsCells() {
        let grids = [(0, 38), (129, 0), (-3, 4), (129, 38), (70_000, 2)].map { Api.PtyGrid(columns: $0.0, rows: $0.1) }
        XCTAssertEqual(grids, [nil, nil, nil, Api.PtyGrid(cols: 129, rows: 38), Api.PtyGrid(cols: 65_535, rows: 2)])
    }

    func testTurnsKeepTheOrderCommandsWereMadeIn() async throws {
        let turns = Turns()
        let order = OSAllocatedUnfairLock(initialState: [UInt64]())
        let taken = (0..<4).map { _ in turns.take() }
        var waiting: [Task<Void, Never>] = []
        for turn in taken.reversed() {
            waiting.append(Task {
                await turns.wait(turn)
                order.withLock { $0.append(turn) }
                turns.out(turn)
            })
        }
        for task in waiting { await task.value }
        XCTAssertEqual(order.withLock { $0 }, taken)
    }

    /// Every request, from any feature, borrows the one helper process and link.
    func testPackagedHelperIsStartedOnceAndReusedByEveryRequest() async throws {
        let first = try await AppHelper.shared.helper()
        var answers: [[String]] = []
        for _ in 0..<3 {
            let helper = try await AppHelper.shared.helper()
            XCTAssertTrue(helper === first)
            answers.append(try await helper.call(Api.Commands.ChatLaunches.self, .init()).launches.map(\.key))
        }
        let again = try await AppHelper.shared.helper()
        XCTAssertTrue(again === first)
        XCTAssertEqual(Set(answers).count, 1, "The same helper answers every round")
    }

    /// ssh.open installs the host's helper from the payload the app names: every named file is one the build shipped
    /// (scripts/build-ssh-helper.py), else the host falls back to plain SSH without a helper.
    func testEveryPayloadTheAppNamesIsShipped() async throws {
        var missing: [String] = []
        for payload in AppHelper.payload where !(await System.exists(URL(fileURLWithPath: String(decoding: payload.path, as: UTF8.self)))) {
            missing.append(payload.platform)
        }
        XCTAssertEqual(missing, [])
    }

    /// A call the helper refuses leaves the process and link in place for the next one.
    func testRejectedRequestDoesNotReplaceOrRestartTheConnection() async throws {
        let helper = try await AppHelper.shared.helper()
        let missing = System.temporary.appendingPathComponent("missing-" + System.uuid().uuidString).path
        do {
            _ = try await helper.call(Api.Commands.FilesSummary.self, .init(path: Array(missing.utf8), limit: 0))
            XCTFail("A summary of a missing folder must be refused")
        } catch LinkError.outcome {}
        _ = try await helper.call(Api.Commands.ChatLaunches.self, .init())
        let again = try await AppHelper.shared.helper()
        XCTAssertTrue(again === helper)
    }

    /// Reconnect owns the transport-end notice; a refusal is still shown in the helper error bar.
    @MainActor
    func testRetainedStopDropsTheDisconnectErrorAndKeepsARefusal() async {
        let disconnect = HelperWorkspace(workspace: nil, endpoint: .remote(SSHConnectionID()), host: .authenticated("remote"))
        disconnect.fail(LinkError.lost)
        XCTAssertNotNil(disconnect.error)
        let ended = disconnect.stop(retaining: true)
        XCTAssertNil(disconnect.error)
        disconnect.fail(LinkError.lost)
        XCTAssertNil(disconnect.error, "A late connection end is also owned by Reconnect")
        await ended.value

        let refusal = HelperWorkspace(workspace: nil, endpoint: .remote(SSHConnectionID()), host: .authenticated("remote"))
        refusal.fail(HelperFailure(code: "unsupported", message: "No multiplexers here."))
        let stopped = refusal.stop(retaining: true)
        XCTAssertEqual(refusal.error, "No multiplexers here.")
        await stopped.value
    }

    /// A wait after one of the app's helpers ended (a repeated fixture's lifetime stopped it) goes on: the helpers a
    /// check holds and advances are the ones still running; an ended one takes no control calls any more. Replay threw
    /// `lost` at the second lifetime's first wait (SSHSpaceTests' connecting spinner, its first helper ended).
    @MainActor
    func testAWaitAfterAHelperEndedGoesOn() async throws {
        var helpers: [Helper] = []
        for last in [false, true] {
            try await AppReplay.lifetime(last) {
                let helper = try await AppHelper.shared.helper()
                _ = try await helper.call(Api.Commands.ChatLaunches.self, .init())
                helpers.append(helper)
                try await TestSupport.eventually { true }
            }
        }
        XCTAssertEqual(helpers.map(\.source.running), [false, true], "The second lifetime's wait ran with the first lifetime's helper ended")
    }

    /// Native partial writes report uncertain; preserve the old app warning against retrying them.
    func testErrorPreservesUncertainMutationOutcome() throws {
        let failure = try JSONDecoder().decode(HelperFailure.self, from: Data(#"{"code":"uncertain","message":"Cancelled"}"#.utf8))
        XCTAssertEqual(failure.code, "uncertain")
        XCTAssertTrue(failure.localizedDescription.contains("not retried"))
    }

    /// Submissions retain their order; a later result and cancellation do not wait for the first response.
    func testSubmittedRequestsKeepOrderAndCompleteIndependently() async throws {
        var peer = await HelperClientTests.Peer()
        defer { peer.input.finish(); peer.output.finish() }
        let helper = peer.helper
        let stopped = Task {
            withUnsafeCurrentTask { $0?.cancel() }
            return try await helper.call(Api.Commands.SshOpen.self, .init(destination: "cancelled"))
        }
        do { _ = try await stopped.value; XCTFail("A cancelled submission returned a value") }
        catch { XCTAssertTrue(error is CancellationError) }
        let params = ["first", "second", "third"].map { Api.SshOpenParams(destination: $0) }
        let first = Task { try await helper.call(Api.Commands.SshOpen.self, params[0], route: 1) }
        guard case .call(let one) = try await peer.read() else { return XCTFail("Missing first request") }
        let second = Task { try await helper.call(Api.Commands.SshOpen.self, params[1], route: 2) }
        guard case .call(let two) = try await peer.read() else { return XCTFail("Missing second request") }
        let third = Task { try await helper.call(Api.Commands.SshOpen.self, params[2], route: 3) }
        guard case .call(let three) = try await peer.read() else { return XCTFail("Missing third request") }
        XCTAssertEqual([Api.Envelope.call(one), .call(two), .call(three)], [HelperClientTests.Peer.call(.ssh(.open(params[0])), number: one.call, route: 1), HelperClientTests.Peer.call(.ssh(.open(params[1])), number: two.call, route: 2), HelperClientTests.Peer.call(.ssh(.open(params[2])), number: three.call, route: 3)])
        XCTAssertLessThan(one.call, two.call)
        XCTAssertLessThan(two.call, three.call)
        peer.write([.result(.init(route: 2, call: two.call, outcome: .ok(Api.SshRoute(route: 42).encoded())))])
        let value = try await second.value
        XCTAssertEqual(value, .init(route: 42), "The first request remains pending while the second completes")
        let refused = Api.Outcome.error("refused: first refused")
        peer.write([.result(.init(route: 1, call: one.call, outcome: refused))])
        do { _ = try await first.value; XCTFail("The first request must fail independently") }
        catch { XCTAssertEqual(error as? LinkError, .outcome(refused)) }
        third.cancel()
        let cancel = try await peer.read()
        XCTAssertEqual(cancel, .cancel(.init(route: 3, call: three.call)))
        do { _ = try await third.value; XCTFail("Cancelled request returned a value") }
        catch { XCTAssertTrue(error is CancellationError) }
        await helper.close()
    }

    /// `uninstall-hooks` removes Dispatch's handlers from any helper path (older helpers' too) and
    /// keeps the user's handlers, other settings, file mode and a symlinked settings file.
    func testUninstallHooksRemovesOnlyDispatchHandlers() throws {
        let manager = FileManager.default
        let home = System.temporary.appendingPathComponent("uninstall-\(System.uuid().uuidString.prefix(8))")
        defer { AppReplay.retire { try? manager.removeItem(at: home) } }
        for folder in [".claude", ".codex", "dotfiles"] {
            try manager.createDirectory(at: home.appendingPathComponent(folder), withIntermediateDirectories: true)
        }
        let claude = home.appendingPathComponent("dotfiles/claude-settings.json")
        try Data(#"""
        {"model":"opus","hooks":{
          "PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"guard.sh"},
                                                   {"type":"command","command":"'/Users/a/.dispatch/bin/dispatch-helper' hook claude"}]},
                        {"matcher":"AskUserQuestion","hooks":[{"type":"command","command":"'/Users/a/.dispatch/h4/bin/dispatch-helper4' hook claude"}]}],
          "Stop":[{"hooks":[{"type":"command","command":"echo dispatch-helper hook claude"},
                            {"type":"command","command":"'/x/dispatch-helper' hook claude; rm -rf ~"}]}]}}
        """#.utf8).write(to: claude)
        try manager.createSymbolicLink(at: home.appendingPathComponent(".claude/settings.json"), withDestinationURL: claude)
        let codex = home.appendingPathComponent(".codex/hooks.json")
        try Data(#"{"hooks":{"PermissionRequest":[{"hooks":[{"command":"'/Users/a/.dispatch/bin/dispatch-helper' hook codex","timeout":60,"type":"command"}]}],"Stop":[{"hooks":[{"command":"notify.sh","type":"command"}]}]}}"#.utf8).write(to: codex)
        try manager.setAttributes([.posixPermissions: 0o640], ofItemAtPath: codex.path)

        func run(_ arguments: [String]) throws -> (status: Int32, output: String) {
            let process = Process(), pipe = Pipe()
            process.executableURL = try XCTUnwrap(AppHelper.executable)
            process.arguments = ["uninstall-hooks"] + arguments
            var environment = System.inherited
            environment["HOME"] = home.path
            environment["CLAUDE_CONFIG_DIR"] = nil; environment["CODEX_HOME"] = nil
            process.environment = environment
            process.standardOutput = pipe; process.standardError = pipe
            let exit = try TestSupport.live(process)
            return (exit.status, String(decoding: exit.output, as: UTF8.self))
        }
        func hooks(_ file: URL) throws -> [String: [[String: Any]]] {
            let root = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: file)) as? [String: Any])
            return try XCTUnwrap(root["hooks"] as? [String: [[String: Any]]])
        }
        func commands(_ groups: [[String: Any]]?) -> [String] {
            (groups ?? []).flatMap { ($0["hooks"] as? [[String: Any]] ?? []).compactMap { $0["command"] as? String } }
        }

        let preview = try run(["--dry-run"])
        XCTAssertEqual(preview.status, 0, preview.output)
        XCTAssertTrue(preview.output.contains("would remove 2 Dispatch hooks"), preview.output)
        XCTAssertEqual(commands(try hooks(codex)["PermissionRequest"]).count, 1, "A dry run changes nothing")

        let removal = try run([])
        XCTAssertEqual(removal.status, 0, removal.output)
        XCTAssertTrue(removal.output.contains("removed 2 Dispatch hooks"), removal.output)
        XCTAssertTrue(removal.output.contains("removed 1 Dispatch hook\n"), removal.output)
        let settings = try hooks(claude)
        XCTAssertEqual(commands(settings["PreToolUse"]), ["guard.sh"], "The user's handler keeps its group; the emptied group goes")
        XCTAssertEqual(settings["PreToolUse"]?.first?["matcher"] as? String, "Bash")
        XCTAssertEqual(commands(settings["Stop"]).count, 2, "Commands that only look like the hook stay")
        let root = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: claude)) as? [String: Any])
        XCTAssertEqual(root["model"] as? String, "opus")
        XCTAssertEqual(try manager.destinationOfSymbolicLink(atPath: home.appendingPathComponent(".claude/settings.json").path), claude.path)
        let events = try hooks(codex)
        XCTAssertNil(events["PermissionRequest"], "An event left empty is dropped")
        XCTAssertEqual(commands(events["Stop"]), ["notify.sh"])
        XCTAssertEqual(try manager.attributesOfItem(atPath: codex.path)[.posixPermissions] as? Int, 0o640)

        let again = try run([])
        XCTAssertEqual(again.status, 0)
        XCTAssertEqual(again.output.components(separatedBy: "no Dispatch hooks").count - 1, 2, again.output)
        XCTAssertEqual(try run(["--force"]).status, 2, "Unknown options are refused")
    }
}

extension HelperAppTests {
    @MainActor
    func testSubagentsRequireStructuredIdentities() throws {
        let decoder = JSONDecoder()
        let data = Data(#"[{"id":"a1","kind":"Explore"},{"id":"a2","kind":"Explore","name":"Review files","tokens":120}]"#.utf8)
        let agents = try decoder.decode([HelperChat.Agent].self, from: data)
        XCTAssertEqual(agents.map(\.id), ["a1", "a2"], "The same kind can have distinct running agents")
        XCTAssertEqual(agents[1].name, "Review files")
        XCTAssertEqual(agents[1].tokens, 120)
        XCTAssertThrowsError(try decoder.decode([HelperChat.Agent].self, from: Data(#"["Explore"]"#.utf8)))
    }
}
