import DispatchWire
import Foundation
import Synchronization
import XCTest
@testable import DispatchMobile

/// The Tabs commands against a scripted helper over `Pipe()`: what the production client sends and how the replies
/// are taken, including the Mac's close policy.
@MainActor
final class TabsCommandTests: RecordedCase {

    func testAvailableMultiplexersLeaveOutNativeAndTheUninstalled() async throws {
        var kinds = [TabsMultiplexer(mux: 0, name: "native", external: false),
                     TabsMultiplexer(mux: 1, name: "tmux", external: true, installed: true, version: "3.7"),
                     TabsMultiplexer(mux: 2, name: "herdr", external: true, installed: true)]
        let backends = [HelperBackend(mux: 0, key: "native", label: "native", isDefault: true),
                        HelperBackend(mux: 1, key: "tmux", label: "tmux", isDefault: true),
                        HelperBackend(mux: 2, key: "herdr", label: "herdr", isDefault: true)]
        XCTAssertEqual(MultiplexerChoice.available(multiplexers: kinds, backends: backends).map(\.name), ["herdr", "tmux"])
        kinds[2].installed = false
        XCTAssertEqual(MultiplexerChoice.available(multiplexers: kinds, backends: backends).map(\.name), ["tmux"])
        XCTAssertEqual(MultiplexerChoice.available(multiplexers: kinds, backends: Array(backends.prefix(1))), [])

        let helper = ScriptedHelper.scripted { request in
            switch request.method {
            case "multiplexers.list": Self.multiplexers([(0, "native", false), (1, "tmux", true), (2, "herdr", true)])
            case "backends.list": Self.backends([(0, "native", true), (1, "tmux", true), (2, "herdr", true)])
            default: nil
            }
        }
        defer { helper.close() }
        let workspace = TabsFixtures.workspace(client: helper.client)
        try await workspace.detect(override: "tmux")
        XCTAssertEqual(workspace.choice?.name, "tmux")
        XCTAssertEqual(workspace.multiplexers.map(\.name), ["herdr", "tmux"])
    }

    /// The command policy is the same for every backend: a real native tree supplies the node ids, and its actual
    /// updates feed the workspace. Each fixture's route, process and subscription belong to this case.
    @MainActor private final class Native {
        let terminal: TestSupport.Terminal
        let workspace: MobileWorkspace
        private var observer: AppHelper.Objects.Key?
        private var reader: Task<Void, Never>?
        private var finish: AsyncStream<Api.MuxTree>.Continuation?

        init() async throws {
            let terminal = try await TestSupport.fixtureTerminal()
            self.terminal = terminal
            let workspace = TabsFixtures.workspace(route: terminal.feed.route)
            self.workspace = workspace
            let backends = try await Mux.backends(route: terminal.feed.route)
            let backend = try XCTUnwrap(backends.backends.first { $0.kind == .native })
            let (trees, more) = AsyncStream<Api.MuxTree>.makeStream()
            finish = more
            observer = try await Mux.tree(backend.id, route: terminal.feed.route) {
                if case .state(let tree) = $0 { more.yield(tree) }
            }
            reader = Task { @MainActor in
                for await tree in trees {
                    guard !Task.isCancelled else { break }
                    workspace.apply(Mux.Tree(tree, backend: backend.id))
                }
            }
            try await TestSupport.eventually { workspace.tab(containing: terminal.feed.terminal) != nil }
        }

        func stop() {
            reader?.cancel()
            reader = nil
            finish?.finish()
            finish = nil
            if let observer { Mux.close(observer, route: terminal.feed.route) }
            observer = nil
        }

        func mutations(since start: Int) -> [Api.Command] {
            AppHelper.asked.withLock { Array($0.dropFirst(start)) }.compactMap {
                guard $0.route == terminal.feed.route else { return nil }
                switch $0.command {
                case .mux(.create), .mux(.rename), .mux(.detach), .mux(.kill), .mux(.dismiss): return $0.command
                default: return nil
                }
            }
        }
    }

    private func native() async throws -> Native {
        let fixture = try await Native()
        addTeardownBlock { @MainActor in fixture.stop() }
        return fixture
    }

    func testNewTabCreatesUnderTheSpace() async throws {
        let fixture = try await native(), workspace = fixture.workspace
        let existing = try XCTUnwrap(workspace.tab(containing: fixture.terminal.feed.terminal))
        let space = try XCTUnwrap(workspace.space(of: existing))
        let before = Set(workspace.tabs.map(\.node))
        let start = AppHelper.asked.withLock { $0.count }
        let tab = try await workspace.newTab(in: space)
        let created = Set(workspace.tabs.map(\.node)).subtracting(before)
        XCTAssertEqual(created.count, 1)
        XCTAssertEqual(tab.node, try XCTUnwrap(created.first), "The actual new window's tab")
        XCTAssertEqual(fixture.mutations(since: start), [.mux(.create(.init(parent: UInt16(space.node))))])
    }

    func testNewTabTimesOut() async throws {
        let fixture = try await native(), workspace = fixture.workspace
        let tab = try XCTUnwrap(workspace.tab(containing: fixture.terminal.feed.terminal))
        let space = try XCTUnwrap(workspace.space(of: tab))
        // The helper really creates it, but this workspace receives no later tree: creation cannot wait forever
        // for a window the host has not shown the model.
        fixture.stop()
        do {
            _ = try await workspace.newTab(in: space, timeout: .milliseconds(200))
            XCTFail("no tab appeared")
        } catch { XCTAssertNotNil(error as? TabsFailure) }
    }

    func testRename() async throws {
        let fixture = try await native(), workspace = fixture.workspace
        let tab = try XCTUnwrap(workspace.tab(containing: fixture.terminal.feed.terminal))
        let space = try XCTUnwrap(workspace.space(of: tab))
        let start = AppHelper.asked.withLock { $0.count }
        try await workspace.rename(tab: tab, to: "server")
        try await workspace.rename(space: space, to: "web")
        XCTAssertEqual(fixture.mutations(since: start), [
            .mux(.rename(.init(node: UInt16(tab.node), name: "server"))),
            .mux(.rename(.init(node: UInt16(space.node), name: "web"))),
        ])
    }

    /// A rename shows before the topology does, in every list (the workspace's own name), until a snapshot after the
    /// answer names it otherwise (the server's name wins); a lost connection puts the server's name back (upstream
    /// 678d023). The server's other name is another client's rename of the same window; the connection is lost with no
    /// tree after the rename. A refusal: `testARefusedRenameShowsTheServersNameAgain`.
    func testRenameShowsTheNewNameUntilTheServerNamesIt() async throws {
        let fixture = try await native(), workspace = fixture.workspace
        let route = fixture.terminal.feed.route
        let dev = try XCTUnwrap(workspace.tab(containing: fixture.terminal.feed.terminal))
        let space = try XCTUnwrap(workspace.space(of: dev))
        try await workspace.rename(tab: dev, to: "server")
        XCTAssertEqual(dev.name, "server", "the new name shows")
        _ = try await AppHelper.call(Api.Commands.MuxRename.self, .init(node: try Mux.node(dev.node), name: "server-1"), route: route)
        try await TestSupport.eventually { dev.name == "server-1" }
        let named = space.name
        fixture.stop()
        try await workspace.rename(space: space, to: "web")
        XCTAssertEqual(space.name, "web")
        workspace.connect(nil)
        XCTAssertEqual(space.name, named, "the connection gone: the server's last name")
    }

    /// A refused rename puts the server's name back (upstream 678d023). The refusal is real: the shell grant withdrawn,
    /// which a connection cannot get back (its grant only narrows, and routed calls need it), so this is its own fixture.
    func testARefusedRenameShowsTheServersNameAgain() async throws {
        let fixture = try await native(), workspace = fixture.workspace
        let route = fixture.terminal.feed.route
        let dev = try XCTUnwrap(workspace.tab(containing: fixture.terminal.feed.terminal))
        _ = try await AppHelper.call(Api.Commands.MuxRename.self, .init(node: try Mux.node(dev.node), name: "server-1"), route: route)
        try await TestSupport.eventually { dev.name == "server-1" }
        _ = try await AppHelper.call(Api.Commands.PermissionSet.self,
                                    .init(capabilities: HelperGrant.capabilities.filter { $0 != Api.PermissionCapabilityNames.shellLifecycle }), route: route)
        do {
            try await workspace.rename(tab: dev, to: "taken")
            XCTFail("refused")
        } catch {}
        XCTAssertEqual(dev.name, "server-1", "refused: the server's name back")
    }

    func testCloseSpaceAlwaysDetaches() async throws {
        let fixture = try await native(), workspace = fixture.workspace
        let tab = try XCTUnwrap(workspace.tab(containing: fixture.terminal.feed.terminal))
        let space = try XCTUnwrap(workspace.space(of: tab))
        let start = AppHelper.asked.withLock { $0.count }
        let outcome = try await workspace.close(space: space, .close)
        XCTAssertEqual(outcome, .detached)
        XCTAssertEqual(fixture.mutations(since: start), [.mux(.detach(.init(node: UInt16(space.node), detached: true)))])
    }

    func testDetachAndTerminateAreDirect() async throws {
        let fixture = try await native(), workspace = fixture.workspace
        let tab = try XCTUnwrap(workspace.tab(containing: fixture.terminal.feed.terminal))
        let space = try XCTUnwrap(workspace.space(of: tab))
        let start = AppHelper.asked.withLock { $0.count }
        let detached = try await workspace.close(tab: tab, .detach)
        let terminated = try await workspace.close(space: space, .terminate)
        XCTAssertEqual(detached, .detached)
        XCTAssertEqual(terminated, .terminated)
        XCTAssertEqual(fixture.mutations(since: start), [
            .mux(.detach(.init(node: UInt16(tab.node), detached: true))),
            .mux(.kill(.init(node: UInt16(space.node)))),
        ])
    }

    /// A closing tab leaves the list at once; a refused close brings it back, the same object (upstream
    /// testClosingHidesAndFailureReveals, on the real helper: the tab's pane is gone on the host while this workspace,
    /// fed no later tree, still lists it, so the helper refuses the close).
    func testClosingHidesAndFailureReveals() async throws {
        let fixture = try await native(), workspace = fixture.workspace
        let tab = try XCTUnwrap(workspace.tab(containing: fixture.terminal.feed.terminal))
        fixture.stop()
        try await AppHelper.call(Api.Commands.MuxKill.self, .init(node: UInt16(tab.node)), route: fixture.terminal.feed.route)
        let closing = Task { try await workspace.close(tab: tab, .detach) }
        // The close runs up to its request (which needs the host's answer): the tab has left the list already.
        await Task.yield()
        XCTAssertNil(workspace.tab(containing: fixture.terminal.feed.terminal), "a closing tab leaves the list at once")
        do {
            _ = try await closing.value
            XCTFail("the close was refused")
        } catch {}
        XCTAssertTrue(workspace.tab(containing: fixture.terminal.feed.terminal) === tab)
    }

    /// M7a's recent folders (upstream 0.1.6 testRecentProjectsNeedTheFeature, on the real helper's `chat.projects`): the
    /// folder a Claude Code conversation on the host worked in comes first, with its agent; only existing folders are
    /// offered, and the workspace keeps what it found for New space.
    func testRecentProjectsComeFromTheAgentsOwnSessions() async throws {
        let route = try await TestSupport.open().route
        let workspace = TabsFixtures.workspace(route: route)
        _ = try await TestSupport.claude("recent projects", route: route)
        let work = try await TestSupport.work()
        // The helper's own answer first: a refusal surfaces here, where the workspace keeps what it had.
        var answered: [String] = []
        // The folder as the agent recorded it: its real path (/tmp is /private/tmp on the Mac).
        let folder = try await AppReplay.call("test.projects.folder", work) { () -> String in
            guard let real = realpath(work, nil) else { return work }
            defer { free(real) }
            return String(cString: real)
        }
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: "projects \(answered), folder \(folder)") {
            answered = try await AppHelper.call(Api.Commands.ChatProjects.self, .init(limit: 12), route: route).projects
                .map { String(decoding: $0.path, as: UTF8.self) }
            return answered.contains(folder)
        }
        let rows = await workspace.recentProjects(limit: 12)
        XCTAssertEqual(rows.first?.path, folder)
        XCTAssertEqual(rows.first.map { $0.agents.contains("claude") }, true)
        XCTAssertNotNil(rows.first?.time)
        XCTAssertTrue(rows.allSatisfy(\.exists))
        XCTAssertLessThanOrEqual(rows.count, 12)
        XCTAssertEqual(workspace.recents, rows)
    }

    func testChoiceNeedsAServerOwnedMultiplexerWithABackend() {
        let kinds: [Api.MuxMultiplexer] = [.init(kind: .native, version: "", external: false),
                                         .init(kind: .tmux, version: "", external: true),
                                         .init(kind: .herdr, version: "", external: true)]
        let native: [Api.MuxBackend] = [.init(id: 0, kind: .native, name: "native", default: true)]
        XCTAssertNil(MultiplexerChoice.choose(.init(multiplexers: kinds, backends: native)), "native sessions die with the connection")
        let tmuxOnly = native + [Api.MuxBackend(id: 1, kind: .tmux, name: "a", target: "a.sock", default: false),
                                Api.MuxBackend(id: 2, kind: .tmux, name: "tmux", target: "tmux", default: true)]
        let choice = MultiplexerChoice.choose(.init(multiplexers: kinds, backends: tmuxOnly), override: "herdr")
        XCTAssertEqual(choice?.name, "tmux", "an override the host cannot serve falls back")
        XCTAssertEqual(choice?.backend, 2, "the default backend")
        XCTAssertNil(choice?.warning)
    }

    /// New space's Multiplexer lists the server-owned multiplexers with a backend, herdr first; never the helper's native
    /// one (its sessions end with the connection). (Upstream testAvailableMultiplexersLeaveOutNativeAndTheUninstalled: a
    /// multiplexer this helper finds no program for is not listed at all, so "uninstalled" has no row to leave out.)
    func testAvailableMultiplexersLeaveOutNativeAndThoseWithoutABackend() {
        let kinds: [Api.MuxMultiplexer] = [.init(kind: .native, version: "", external: false),
                                         .init(kind: .tmux, version: "3.7", external: true),
                                         .init(kind: .herdr, version: "", external: true)]
        let backends: [Api.MuxBackend] = [.init(id: 0, kind: .native, name: "native", default: true),
                                          .init(id: 1, kind: .tmux, name: "tmux", default: true),
                                          .init(id: 2, kind: .herdr, name: "herdr", default: true)]
        XCTAssertEqual(MultiplexerChoice.available(.init(multiplexers: kinds, backends: backends)).map(\.name), ["herdr", "tmux"])
        XCTAssertEqual(MultiplexerChoice.available(.init(multiplexers: kinds, backends: Array(backends.prefix(2)))).map(\.name), ["tmux"])
        XCTAssertEqual(MultiplexerChoice.available(.init(multiplexers: kinds, backends: Array(backends.prefix(1)))), [])
    }

    func testOldTmuxGetsTheMacWarning() {
        let list: [Api.MuxBackend] = [.init(id: 1, kind: .tmux, name: "tmux", default: true)]
        let old = MultiplexerChoice.choose(.init(multiplexers: [.init(kind: .tmux, version: "3.6a", external: true)], backends: list))
        XCTAssertEqual(old?.warning, MultiplexerChoice.tmuxWarning)
        XCTAssertNil(MultiplexerChoice.choose(.init(multiplexers: [.init(kind: .tmux, version: "3.7", external: true)], backends: list))?.warning)
        XCTAssertNil(MultiplexerChoice.choose(.init(multiplexers: [.init(kind: .tmux, version: "", external: true)], backends: list))?.warning)
        XCTAssertTrue(MultiplexerChoice.tmuxSupported("next-3.8"))
        XCTAssertTrue(MultiplexerChoice.tmuxSupported("4.0"))
        XCTAssertFalse(MultiplexerChoice.tmuxSupported("2.9a"))
    }

    func testNewTabCloseTabAndCloseSpaceOnAPlainHost() async throws {
        let shells = try await TestSupport.shell()
        let model = ShellFixtures.model()
        model.shellSessions = { _ in shells }
        model.sync([ShellFixtures.input(shells)])
        shells.changed = { model.sync([ShellFixtures.input(shells)]) }
        let navigator = SpacesNavigator(model: model)
        let space = try XCTUnwrap(model.workspace(ShellFixtures.host.id)?.shellSpace)
        navigator.newTab(in: space)
        try await TestSupport.eventually { navigator.path.last?.tab != nil }
        let ref = try XCTUnwrap(navigator.path.last?.tab)
        XCTAssertEqual(model.tab(ref)?.isShell, true)
        XCTAssertEqual(model.segments[ref], .terminal)
        let first = try XCTUnwrap(shells.tabs.first)
        let presence = try XCTUnwrap(shells.presences.presence(shells.presenceKey(first.id)))
        try await TestSupport.eventually { presence.attached }
        navigator.path = [.space(space.ref)]
        var enabled = navigator.enabledCommands(presenting: false)
        XCTAssertTrue(enabled.isSuperset(of: [.newTab, .closeSpace]))
        XCTAssertTrue(enabled.isDisjoint(with: [.renameSpace, .detachSpace]))
        navigator.newTabHere()
        try await TestSupport.eventually { shells.tabs.count == 2 && navigator.path.last?.tab != nil }
        XCTAssertEqual(navigator.path.last?.tab, model.workspace(ShellFixtures.host.id)?.shellSpace?.tabs.last?.ref)
        let second = try XCTUnwrap(shells.tabs.last)
        let remaining = try XCTUnwrap(shells.presences.presence(shells.presenceKey(second.id)))
        try await TestSupport.eventually { remaining.attached }
        navigator.path = [.space(space.ref), .tab(ref)]
        enabled = navigator.enabledCommands(presenting: false)
        XCTAssertTrue(enabled.isSuperset(of: [.closeTab, .previousTab, .nextTab]))
        XCTAssertTrue(enabled.isDisjoint(with: [.renameTab, .switchSegment, .attach]))
        navigator.actions.close(.tab(ref), .close)
        XCTAssertNil(model.tab(ref))
        XCTAssertEqual(navigator.path, [.space(space.ref)])
        XCTAssertFalse(presence.attached)
        XCTAssertTrue(remaining.attached)
        navigator.actions.close(.space(space.ref), .close)
        XCTAssertEqual(navigator.actions.closingShells, space.ref)
        XCTAssertTrue(navigator.presenting)
        XCTAssertEqual(shells.tabs.count, 1)
        navigator.actions.closeShells(space.ref)
        XCTAssertNil(navigator.actions.closingShells)
        XCTAssertTrue(shells.tabs.isEmpty)
        XCTAssertEqual(model.workspace(ShellFixtures.host.id)?.shellSpace?.tabs.count, 0)
        XCTAssertEqual(navigator.path, [])
        XCTAssertFalse(remaining.attached)
    }

    func testLeavingAShellsScreenKeepsItAndCloseTabEndsIt() async throws {
        let shells = try await TestSupport.shell()
        let made = try await shells.newTab()
        let tab = try XCTUnwrap(made)
        let key = shells.presenceKey(tab.id)
        let presence = try XCTUnwrap(shells.presences.presence(key))
        try await TestSupport.eventually { presence.attached }
        for _ in 0..<2 {
            shells.presences.retain(key)
            shells.presences.release(key)
        }
        XCTAssertTrue(presence.attached)
        presence.feed.send(Data("printf '\\156\\157\\164\\055\\143\\154\\157\\163\\145\\144\\n'\r".utf8))
        try await TestSupport.eventually {
            presence.session.locked { String(decoding: presence.session.surface.readText(.viewport), as: UTF8.self).contains("not-closed") }
        }
        XCTAssertEqual(shells.tab(tab.id)?.state, .live)
        shells.close(tab.id)
        XCTAssertNil(shells.presences.presence(key))
        XCTAssertTrue(shells.tabs.isEmpty)
        XCTAssertFalse(presence.attached)
    }

    func testCommandsNeedAConnection() async {
        let workspace = TabsFixtures.workspace()
        workspace.apply(TabsFixtures.app().topology)
        do {
            try await workspace.close(tab: workspace.tab("herdr:app:2")!, .close)
            XCTFail("closed while disconnected")
        } catch { XCTAssertEqual(error as? TabsFailure, .disconnected) }
        XCTAssertNotNil(workspace.tab("herdr:app:2"))
    }

    /// The Mac's words for Terminate, verbatim.
    func testTerminateCopyIsTheMacs() {
        XCTAssertEqual(TabsTerminateCopy.title(tab: "dev"), "Terminate tab “dev”?")
        XCTAssertEqual(TabsTerminateCopy.title(space: "app"), "Terminate space “app”?")
        XCTAssertEqual(TabsTerminateCopy.message,
                       "This ends its server windows or panes and the processes running inside them. To keep work running, use Detach.")
    }
}

/// Holds the scripted peer's reply until the test opens it.
private final class Gate: @unchecked Sendable {
    private let semaphore = DispatchSemaphore(value: 0)
    func wait() { semaphore.wait() }
    func open() { semaphore.signal() }
}

/// tmux with several sessions attached refuses a new space under its backend; the phone then makes a window in one
/// of its spaces and places it into a new space. The helper names a placed space after its folder (the label only
/// while the folder is unknown), so a typed name is set once the window shows in its own space.
@MainActor
final class TabsCreateFallbackTests: RecordedCase {

    /// The topology once the helper placed the new window (the anchor's last tab) into a space of its own, named after
    /// its folder.
    private func placed(_ grown: TopologySketch, name: String) -> TopologySketch {
        var spaces = grown.spaces
        let moved = spaces[0].tabs.removeLast()
        spaces.append(.init(key: "$1:group:new", name: name, tabs: [moved]))
        return TopologySketch(backend: grown.backend, first: grown.first, spaces: spaces)
    }

}

/// What `follow` was called with.
@MainActor
private final class Followed {
    var hosts: [UUID] = []
    var names: [String] = []
    var sent: [String] = []
}

/// Plain SSH (docs/ios.md): New tab, Close tab and Close space in a Shell space act on the phone's shells, from the
/// screens, the ⌘ commands and the rows' menus alike.
extension TabsCommandTests {
    /// Offline (the Helper switch off): New tab opens nothing and says why; ⌘T falls back to the picker; the cards
    /// still close, a space of ended cards at once.
    func testAPlainHostOfflineOpensNoShellAndClosesItsCards() throws {
        let shells = ShellFixtures.sessions(opener: nil)
        shells.restore([ShellTabEntry(id: UUID(), number: 1, title: nil, created: Date(timeIntervalSince1970: 1_800_000_000))])
        let model = ShellFixtures.model()
        model.shellSessions = { _ in shells }
        model.sync([ShellFixtures.input(shells, state: .offline)])
        let navigator = SpacesNavigator(model: model)
        let space = try XCTUnwrap(model.workspace(ShellFixtures.host.id)?.shellSpace)
        navigator.newTab(in: space)
        XCTAssertEqual(navigator.actions.failure, TabsFailure.disconnected.message)
        XCTAssertEqual(shells.tabs.count, 1)
        navigator.actions.failure = nil
        navigator.path = [.space(space.ref)]
        XCTAssertTrue(navigator.enabledCommands(presenting: false).contains(.closeSpace), "closing needs no connection")
        navigator.newTabHere()
        XCTAssertTrue(navigator.picking, "no space here takes a tab: the picker")
        navigator.picking = false
        navigator.actions.close(.space(space.ref), .close)
        XCTAssertNil(navigator.actions.closingShells, "no live shell: nothing to ask")
        XCTAssertTrue(shells.tabs.isEmpty)
    }
}

extension TabsCommandTests {
    /// No herdr or tmux: no space, and nothing is sent.
    func testCreateSpaceWithoutMultiplexerFails() async {
        let workspace = TabsFixtures.workspace(route: 1)
        let start = AppHelper.asked.withLock { $0.count }
        do {
            _ = try await workspace.createSpace(name: "x", directory: nil)
            XCTFail("created without a multiplexer")
        } catch { XCTAssertEqual(error as? TabsFailure, .noMultiplexer) }
        XCTAssertEqual(AppHelper.asked.withLock { $0.count }, start)
    }
}


extension TabsCreateFallbackTests {
    func testNewOnTheBarOpensNewSpaceAndTheSpaceOpensWithItsTab() throws {
        let model = TabsSample.spacesMockup(variant: "P1")
        let navigator = SpacesNavigator(model: model)
        let tabs = model.workspaces.flatMap(\.tabs).count
        navigator.newSpaceFromBar()
        XCTAssertNotNil(navigator.newSpace, "New space's form")
        XCTAssertEqual(navigator.newSpace?.host, model.recentSpace?.ref.host)
        XCTAssertEqual(model.workspaces.flatMap(\.tabs).count, tabs, "no tab made")
        XCTAssertFalse(navigator.picking)
        let tab = try XCTUnwrap(model.workspaces.first?.tabs.first)
        navigator.openNewSpace(tab)
        XCTAssertEqual(navigator.path, [.space(tab.space), .tab(tab.ref)])
        XCTAssertEqual(model.segments[tab.ref], .terminal)
    }
}


extension TabsCommandTests {
    /// Rename starts from what the tab shows: an agent's conversation title, not the window's automatic name (tmux names
    /// it after the running command, the agent's launcher `dispatch-helper`); a tab the user named, from that name.
    /// A real Claude tab on the fixture's host; nothing is renamed when the name is left unchanged.
    func testRenameStartsFromTheShownTitle() async throws {
        let (f, model, _, _, _) = try await agentClosing()
        let actions = TabsActions(model: model)
        model.conversationTitle = { _, _ in "Fix the invoice rounding" }
        actions.rename(.tab(f.tab.ref))
        XCTAssertEqual(actions.name, "Fix the invoice rounding")
        XCTAssertEqual(actions.name, model.label(of: try XCTUnwrap(model.tab(f.tab.ref)), host: nil))
        let start = AppHelper.asked.withLock { $0.count }
        actions.commitRename()
        try await Task.sleep(for: .milliseconds(200))
        let renames = AppHelper.asked.withLock { $0.dropFirst(start).filter { if case .mux(.rename) = $0.command { return true }; return false } }
        XCTAssertTrue(renames.isEmpty, "Unchanged: the tab keeps following its conversation, nothing is renamed")
    }

    func testCloseQuestionNamesWhatRuns() {
        let tail = " " + TabsCloseCopy.consequence
        XCTAssertEqual(TabsCloseCopy.message(agent: "Codex", state: .waiting, program: nil), "Codex is waiting for you." + tail)
        XCTAssertEqual(TabsCloseCopy.message(agent: "Pi", state: nil, program: nil), "Pi is still running." + tail)
        XCTAssertEqual(TabsCloseCopy.message(agent: nil, state: nil, program: "vite"), "vite is still running." + tail)
        XCTAssertEqual(TabsCloseCopy.message(agent: nil, state: nil, program: "zsh"), "Something is still running in it." + tail)
        XCTAssertEqual(TabsCloseCopy.title(tab: "Rate limiter for the API"), "Close “Rate limiter for the API”?")
    }
}


extension TabsCommandTests {
    private struct RealClosing {
        let route: UInt64
        let workspace: MobileWorkspace
        let tab: MobileTab
        let start: Int
        let topology: Mux.Tree
        var dismissals: [Api.MuxDismissParams] {
            let route = route, start = start
            return AppHelper.asked.withLock { $0.dropFirst(start).compactMap {
                guard $0.route == route, case .mux(.dismiss(let params)) = $0.command else { return nil }
                return params
            } }
        }
    }

    /// A Python foreground process is busy; a login shell at its prompt is idle. The tree and every close answer are
    /// read from the real helper. ShellSessions/TestSupport own the processes and reap them at teardown.
    private func realClosing(busy: Bool) async throws -> RealClosing {
        let route: UInt64, pane: UInt64
        if busy {
            let terminal = try await TestSupport.fixtureTerminal()
            route = terminal.feed.route
            pane = terminal.feed.terminal
        } else {
            let shells = try await TestSupport.shell()
            let made = try await shells.newTab()
            let shell = try XCTUnwrap(made)
            let presence = try XCTUnwrap(shells.presences.presence(shells.presenceKey(shell.id)))
            let feed = try XCTUnwrap(presence.feed as? MobilePaneFeed)
            route = feed.route
            pane = feed.terminal
            try await TestSupport.eventually {
                presence.current && presence.session.locked {
                    String(decoding: presence.session.surface.readText(.viewport), as: UTF8.self).contains("user@hostname")
                }
            }
        }
        return try await realClosing(route: route, pane: pane)
    }

    private func realClosing(route: UInt64, pane: UInt64, agent: Bool = false) async throws -> RealClosing {
        let backends = try await Mux.backends(route: route)
        let native = try XCTUnwrap(backends.backends.first { $0.kind == .native })
        let latest = Mutex<Api.MuxTree?>(nil)
        let object = try await Mux.tree(native.id, route: route) { heard in
            if case .state(let tree) = heard { latest.withLock { $0 = tree } }
        }
        addTeardownBlock { @MainActor in Mux.close(object, route: route) }
        let workspace = TabsFixtures.workspace(route: route)
        var tab: MobileTab?
        try await TestSupport.eventually {
            if let tree = latest.withLock({ $0 }) { workspace.apply(Mux.Tree(tree, backend: native.id)) }
            tab = workspace.tabs.first { $0.panes.contains { $0.id == pane } }
            return tab != nil && (!agent || tab?.agentPane?.agent != nil)
        }
        return RealClosing(route: route, workspace: workspace, tab: try XCTUnwrap(tab),
                           start: AppHelper.asked.withLock { $0.count },
                           topology: Mux.Tree(try XCTUnwrap(latest.withLock { $0 }), backend: native.id))
    }








}


extension TabsCommandTests {

}


extension TabsCommandTests {
    private enum CloseCall: Equatable {
        case check(UInt16), terminate(UInt16)
    }

    private func closeCalls(_ f: RealClosing) -> [CloseCall] {
        let route = f.route, start = f.start
        return AppHelper.asked.withLock { $0.dropFirst(start).compactMap { ask in
            guard ask.route == route else { return nil }
            switch ask.command {
            case .mux(.dismiss(let p)) where p.check: return .check(p.node)
            case .mux(.kill(let p)): return .terminate(p.node)
            default: return nil
            }
        } }
    }

    /// Real Claude is held by the local fixture's model endpoint. The list reads its verified state from the helper;
    /// releasing that response makes a genuine unseen reply, and marking it read makes the idle variant.
    private func agentClosing() async throws -> (RealClosing, MobileTabs, ChatConversations, ChatConversationKey, String) {
        let route = try await TestSupport.open().route
        let barrier = TestSupport.barrier()
        let row = try await TestSupport.claude(barrier + " Say hello for the close case", route: route)
        try await TestSupport.held(barrier)
        let f = try await realClosing(route: route, pane: UInt64(try XCTUnwrap(row.terminal)), agent: true)
        let model = ShellFixtures.model()
        model.insert(f.workspace)
        let conversations = ChatConversations(source: ChatListOperation(), markers: ChatMarkers(store: ChatMarkerMemoryStore()),
                                              outbox: ChatOutbox(store: ChatOutboxMemoryStore()),
                                              drafts: ChatDraftRepository(store: ChatDraftMemoryStore()))
        let host = f.workspace.id
        conversations.update(ChatHostSnapshot(id: host, name: "fixture", link: .connected, route: route, topology: f.topology))
        let key = try XCTUnwrap(conversations.key(host: host, terminal: UInt64(try XCTUnwrap(row.terminal))))
        // The list supplies liveness; unread markers come from the real conversation's timestamped records.
        _ = try await TestSupport.open(conversations.session(for: key), row, route: route)
        try await TestSupport.eventually(timeout: .seconds(30)) {
            await conversations.refresh(host: host)
            let current = conversations.conversation(key)
            return current?.urgency == .running && current?.summary.lastActivity != nil
        }
        let seen = try XCTUnwrap(conversations.conversation(key)?.summary.lastActivity)
        XCTAssertTrue(conversations.markSeen(key, through: seen))
        model.agentState = { host, terminal in
            guard let key = conversations.key(host: host, terminal: terminal),
                  let row = conversations.conversation(key), !row.stale else { return nil }
            return row.urgency
        }
        return (f, model, conversations, key, barrier)
    }




}


extension TabsCommandTests {
    func testBusyTabIsNotIdle() async throws {
        let f = try await realClosing(busy: true)
        let idle = try await f.workspace.idle(tab: f.tab)
        XCTAssertFalse(idle)
        XCTAssertEqual(f.dismissals, [.init(node: try Mux.node(f.tab.node), check: true)])
        XCTAssertNotNil(f.workspace.tab(f.tab.ref.key))
    }
}


extension TabsCommandTests {
    func testCloseIdleTabTerminates() async throws {
        let f = try await realClosing(busy: false)
        let idle = try await f.workspace.idle(tab: f.tab)
        XCTAssertTrue(idle)
        let outcome = try await f.workspace.close(tab: f.tab, .close)
        XCTAssertEqual(outcome, .terminated)
        XCTAssertEqual(f.dismissals, [.init(node: try Mux.node(f.tab.node), check: true),
                                      .init(node: try Mux.node(f.tab.node), check: false)])
    }
}


extension TabsCommandTests {
    func testFailedCheckIsNotIdle() async throws {
        let f = try await realClosing(busy: true)
        _ = try await AppHelper.call(Api.Commands.MuxKill.self, .init(node: try Mux.node(f.tab.node)), route: f.route)
        let idle = try await f.workspace.idle(tab: f.tab)
        XCTAssertFalse(idle, "The real helper cannot inspect a window that ended after the snapshot")
        XCTAssertEqual(f.dismissals, [.init(node: try Mux.node(f.tab.node), check: true)])
    }
}


extension TabsCommandTests {
    func testTabTurningBusyAfterTheCheckStays() async throws {
        let f = try await realClosing(busy: true)
        let dev = f.tab
        let outcome = try await f.workspace.close(tab: dev, .close)
        XCTAssertEqual(outcome, .busy)
        XCTAssertEqual(f.dismissals, [.init(node: try Mux.node(dev.node), check: false)])
        XCTAssertTrue(f.workspace.tab(dev.ref.key) === dev)
    }
}


extension TabsCommandTests {
    func testCloseOfAnIdleTabTerminatesAfterTheCheck() async throws {
        let f = try await realClosing(busy: false)
        let model = ShellFixtures.model()
        model.insert(f.workspace)
        let actions = TabsActions(model: model)
        var closed: [TabsActions.Target] = []
        actions.closed = { closed.append($0) }
        let dev = f.tab.ref
        actions.close(.tab(dev), .close)
        XCTAssertNil(actions.model.tab(dev), "the row leaves at once, before the check answers")
        XCTAssertEqual(closed, [.tab(dev)])
        try await TestSupport.eventually { f.dismissals.count == 2 }
        XCTAssertNil(actions.closing)
        XCTAssertEqual(f.dismissals, [.init(node: try Mux.node(f.tab.node), check: true),
                                      .init(node: try Mux.node(f.tab.node), check: false)])
    }
}


extension TabsCommandTests {
    /// A check that fails cannot say it is idle: the row comes back for the question, and nothing is terminated
    /// (upstream 678d023: the host gone mid-request; here the real helper cannot inspect a window that ended after the
    /// snapshot, as testFailedCheckIsNotIdle).
    func testAFailedCloseCheckBringsTheTabBackToAsk() async throws {
        let f = try await realClosing(busy: true)
        _ = try await AppHelper.call(Api.Commands.MuxKill.self, .init(node: try Mux.node(f.tab.node)), route: f.route)
        let model = ShellFixtures.model()
        model.insert(f.workspace)
        let actions = TabsActions(model: model)
        var closed: [TabsActions.Target] = []
        actions.closed = { closed.append($0) }
        let dev = f.tab.ref
        actions.close(.tab(dev), .close)
        XCTAssertNil(actions.model.tab(dev))
        try await TestSupport.eventually { actions.closing == dev }
        XCTAssertNotNil(actions.model.tab(dev))
        XCTAssertEqual(closed, [.tab(dev)])
        XCTAssertEqual(f.dismissals, [.init(node: try Mux.node(f.tab.node), check: true)], "nothing is terminated")
    }
}


extension TabsCommandTests {
    func testCloseOfAFinishedAgentTerminatesAtOnce() async throws {
        for state in [PaneUrgency.idle, .unread] {
            let (f, model, conversations, key, barrier) = try await agentClosing()
            try await TestSupport.release(barrier)
            try await TestSupport.eventually(timeout: .seconds(30)) {
                await conversations.refresh(host: f.workspace.id)
                return conversations.conversation(key)?.urgency == .unread
            }
            if state == .idle {
                let latest = try XCTUnwrap(conversations.conversation(key)?.summary.lastActivity)
                XCTAssertTrue(conversations.markSeen(key, through: latest))
            }
            XCTAssertEqual(conversations.conversation(key)?.urgency, state)
            let actions = TabsActions(model: model)
            var closed: [TabsActions.Target] = []
            actions.closed = { closed.append($0) }
            let claude = f.tab.ref
            actions.close(.tab(claude), .close)
            XCTAssertNil(actions.closing)
            XCTAssertEqual(closed, [.tab(claude)])
            try await TestSupport.eventually { self.closeCalls(f).count == 1 }
            XCTAssertEqual(closeCalls(f), [.terminate(try Mux.node(f.tab.node))])
        }
    }
}


extension TabsCommandTests {
    func testCloseOfAWorkingAgentAsksThenTerminates() async throws {
        let (f, model, _, _, _) = try await agentClosing()
        let actions = TabsActions(model: model)
        var closed: [TabsActions.Target] = []
        actions.closed = { closed.append($0) }
        let claude = f.tab.ref
        let pane = try XCTUnwrap(f.tab.panes.first?.key)
        actions.close(.tab(claude), .close)
        XCTAssertNil(actions.model.tab(claude), "the row leaves at once, before the check answers")
        XCTAssertTrue(f.workspace.closes(pane: pane), "Agents leaves its row out too")
        XCTAssertEqual(closed, [.tab(claude)])
        try await TestSupport.eventually { actions.closing == claude }
        XCTAssertNotNil(actions.model.tab(claude), "busy: back in the lists for the question")
        XCTAssertFalse(f.workspace.closes(pane: pane), "and in Agents'")
        XCTAssertEqual(actions.model.closeMessage(try XCTUnwrap(actions.model.tab(claude))),
                       "Claude Code is still working. Terminating ends it. To keep it running, detach it from the tab’s menu.")
        actions.confirmClose(claude)
        XCTAssertNil(actions.closing)
        XCTAssertEqual(closed, [.tab(claude), .tab(claude)])
        try await TestSupport.eventually { self.closeCalls(f).count == 2 }
        let node = try Mux.node(f.tab.node)
        XCTAssertEqual(closeCalls(f), [.check(node), .terminate(node)])
    }
}

extension TabsCreateFallbackTests {
    final class SpaceTrees: @unchecked Sendable {
        nonisolated let value = Mutex<Api.MuxTree?>(nil)
        nonisolated let snapshots = Mutex(0)
    }

    @MainActor final class RealSpaces {
        let route: UInt64
        let choice: MultiplexerChoice
        let workspace: MobileWorkspace
        let latest: SpaceTrees
        var created: [UInt16] = []

        init(route: UInt64, backend: UInt16, latest: SpaceTrees) {
            self.route = route
            self.choice = MultiplexerChoice(name: "tmux", backend: backend)
            self.workspace = TabsFixtures.workspace(route: route)
            self.workspace.choice = choice
            self.latest = latest
        }

        func apply() {
            if let tree = latest.value.withLock({ $0 }) { workspace.apply(Mux.Tree(tree, backend: choice.backend)) }
        }

        func create(name: String = "", directory: String, on multiplexer: MultiplexerChoice? = nil,
                    follow: @escaping @MainActor (String) -> Void = { _ in }) async throws -> MobileTab {
            var answer: Result<MobileTab, any Error>?
            let creation = Task { @MainActor in
                do { answer = .success(try await workspace.createSpace(name: name, directory: directory, on: multiplexer, follow: follow)) }
                catch { answer = .failure(error) }
            }
            defer { creation.cancel() }
            try await TestSupport.eventually(timeout: .seconds(15)) {
                self.apply()
                return answer != nil
            }
            let tab = try XCTUnwrap(answer).get()
            let space = try XCTUnwrap(workspace.space(of: tab))
            created.append(try Mux.node(space.node))
            return tab
        }
    }

    /// Borrow the fixture's real private tmux server from an owned terminal, as the shipping host driver does.
    static func realSpaces(in test: RecordedCase) async throws -> RealSpaces {
        let route = try await TestSupport.open().route
        let initial = try await Mux.backends(route: route)
        let native = try XCTUnwrap(initial.backends.first { $0.kind == .native })
        let pane = try await AppHelper.call(Api.Commands.MuxCreate.self, .init(parent: native.id), route: route).pane
        let feed = MobilePaneFeed(route: route, terminal: UInt64(pane))
        _ = feed.attach(TerminalFeedSize(columns: 100, rows: 30))
        _ = try await AppHelper.call(Api.Commands.MuxClaim.self, .init(kind: .tmux, enabled: true), route: route)
        test.addTeardownBlock { @MainActor in
            _ = try? await AppHelper.call(Api.Commands.MuxClaim.self, .init(kind: .tmux, enabled: false), route: route)
            feed.detach()
            _ = try? await AppHelper.call(Api.Commands.MuxKill.self, .init(node: pane), route: route)
        }
        let catalog = Mutex<Api.MuxBackends?>(nil)
        let listing = try await Mux.backends(route: route) { heard in
            if case .state(let value) = heard { catalog.withLock { $0 = value } }
        }
        test.addTeardownBlock { @MainActor in Mux.close(listing, route: route) }
        feed.send(Data("tmux -CC attach -t fixture\r".utf8))
        var backend: UInt16?
        try await TestSupport.eventually(timeout: .seconds(15)) {
            backend = catalog.withLock { $0?.backends.first { $0.kind == .tmux && $0.target != nil }?.id }
            return backend != nil
        }
        let latest = SpaceTrees()
        let id = try XCTUnwrap(backend)
        let tree = try await Mux.tree(id, route: route) { heard in
            if case .state(let value) = heard { latest.value.withLock { $0 = value }; latest.snapshots.withLock { $0 += 1 } }
        }
        let fixture = RealSpaces(route: route, backend: id, latest: latest)
        test.addTeardownBlock { @MainActor in
            for node in fixture.created.reversed() {
                _ = try? await AppHelper.call(Api.Commands.MuxKill.self, .init(node: node), route: route)
            }
            Mux.close(tree, route: route)
        }
        try await TestSupport.eventually {
            fixture.apply()
            return !fixture.workspace.spaces.isEmpty
        }
        return fixture
    }

    /// Detached work comes back (upstream 0.1.6 TabsSpacesTreeTests testRestoreAndRemoveDetachedWork, on the fixture's real
    /// tmux server through the helper): a restored tab leaves the Detached list at once and is back in its space once the
    /// tree says; a restore the helper refuses (the work is gone on the server while this workspace, fed no later tree,
    /// still lists it) leaves it listed; Remove from list of a retained view (tmux's detached tabs have no parent) ends it, and a
    /// refused one stays listed. As upstream's,
    /// the work was detached elsewhere: a tab this workspace closed stays in its `closing` set until it reconnects (upstream
    /// MobileWorkspace prunes it only then), so its restore here would bring it back hidden.
    func testRestoreAndRemoveDetachedWork() async throws {
        let folder = try await TestSupport.work()
        let f = try await Self.realSpaces(in: self)
        // A request the host answers once the tree shows its result: this workspace hears trees only through apply().
        func settled<T>(_ request: @escaping @MainActor () async throws -> T) async throws -> T {
            var answer: Result<T, any Error>?
            let task = Task { @MainActor in
                do { answer = .success(try await request()) } catch { answer = .failure(error) }
            }
            defer { task.cancel() }
            try await TestSupport.eventually(timeout: .seconds(15)) { f.apply(); return answer != nil }
            return try XCTUnwrap(answer).get()
        }
        let first = try await f.create(directory: folder)
        let space = try XCTUnwrap(f.workspace.space(of: first))
        let two = try await settled { try await f.workspace.newTab(in: space) }
        let three = try await settled { try await f.workspace.newTab(in: space) }
        // Detached elsewhere (another device's Close, as upstream's test starts from a topology with detached work): this
        // workspace's own close would keep the node hidden as closing until it reconnects (upstream's closing set too).
        for tab in [two, three] {
            var outcome: TabsCloseOutcome?, refusal = ""
            try await TestSupport.eventually(timeout: .seconds(15), diagnostic: "detach \(tab.ref.key): \(refusal)") {
                f.apply()
                do { outcome = try await TabCommands(route: f.route).close(tab.node, .detach) } catch { refusal = "\(error)" }
                return outcome != nil
            }
            XCTAssertEqual(outcome, .detached)
        }
        // A detached window moves to the server's hidden work under its own key (a new node there), as upstream's keys.
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: "detached \(f.workspace.detached.map(\.key)), tabs \([two.ref.key, three.ref.key])") {
            f.apply()
            return Set(f.workspace.detached.map(\.key)).isSuperset(of: [two.ref.key, three.ref.key])
        }
        let item = try XCTUnwrap(f.workspace.detached.first { $0.key == two.ref.key })
        let asked = AppHelper.asked.withLock { $0.count }
        func treeText() -> String {
            guard let tree = f.latest.value.withLock({ $0 }) else { return "none" }
            var parts: [String] = []
            for session in tree.sessions {
                let windows: [String] = session.windows.map { window in
                    let panes: [String] = window.panes.map { pane in "\(pane.id)" + (pane.detached ? "d" : "") + (pane.hidden ? "h" : "") }
                    return "\(window.id)" + (window.detached ? "d" : "") + "[" + panes.joined(separator: ",") + "]"
                }
                parts.append("\(session.id)" + (session.detached ? "d" : "") + ":" + windows.joined(separator: ","))
            }
            let detached: [String] = tree.detached.map { window in "\(window.id)" }
            return parts.joined(separator: " | ") + " detached " + detached.joined(separator: ",")
        }
        var restored: Result<Void, any Error>?
        let restoring = Task { @MainActor in
            do { try await f.workspace.restore(item); restored = .success(()) } catch { restored = .failure(error) }
        }
        defer { restoring.cancel() }
        await Task.yield()
        XCTAssertFalse(f.workspace.detached.contains { $0.key == two.ref.key }, "out of the list at once")
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: "restore \(String(describing: restored)), space tabs \(f.workspace.space(of: first)?.tabs.map(\.ref.key) ?? []), detached \(f.workspace.detached.map(\.key)), wanted \(two.ref.key), all \(f.workspace.spaces.map { "\($0.name)\($0.ref.key):\($0.tabs.map(\.ref.key))" }), tree \(treeText())") {
            f.apply()
            guard case .success = restored else { return false }
            return f.workspace.space(of: first)?.tabs.contains { $0.ref.key == two.ref.key } == true
        }
        let restore = AppHelper.asked.withLock { asks in asks.dropFirst(asked).compactMap { ask -> Api.MuxDetachParams? in
            guard ask.route == f.route, case .mux(.detach(let params)) = ask.command else { return nil }
            return params
        } }
        XCTAssertEqual(restore, [.init(node: UInt16(item.node), detached: false)])
        XCTAssertFalse(f.workspace.detached.contains { $0.key == two.ref.key }, "back in its space, not listed again")

        // The work goes on the server while this workspace hears no later tree: the helper refuses its restore.
        let gone = try XCTUnwrap(f.workspace.detached.first { $0.key == three.ref.key })
        _ = try await AppHelper.call(Api.Commands.MuxKill.self, .init(node: UInt16(gone.node)), route: f.route)
        do {
            try await f.workspace.restore(gone)
            XCTFail("the restore was refused")
        } catch {}
        XCTAssertTrue(f.workspace.detached.contains { $0.key == three.ref.key }, "a refused restore leaves it listed")
        // A tmux detached tab is a retained view (no parent): Remove from list ends it on the server, and a refused one
        // (the work is gone) leaves it listed, never hidden first.
        XCTAssertNil(gone.parent)
        do {
            try await f.workspace.forget(gone)
            XCTFail("the remove was refused")
        } catch {}
        XCTAssertTrue(f.workspace.detached.contains { $0.key == three.ref.key }, "a refused remove leaves it listed")
        let four = try await settled { try await f.workspace.newTab(in: space) }
        var detached: TabsCloseOutcome?
        try await TestSupport.eventually(timeout: .seconds(15)) {
            f.apply()
            detached = try? await TabCommands(route: f.route).close(four.node, .detach)
            return detached != nil
        }
        var live: MobileDetached?
        try await TestSupport.eventually(timeout: .seconds(15)) {
            f.apply()
            live = f.workspace.detached.first { $0.key == four.ref.key }
            return live != nil
        }
        let retained = try XCTUnwrap(live)
        let removed = AppHelper.asked.withLock { $0.count }
        try await f.workspace.forget(retained)
        XCTAssertFalse(f.workspace.detached.contains { $0.key == four.ref.key })
        let kills = AppHelper.asked.withLock { asks in asks.dropFirst(removed).compactMap { ask -> UInt16? in
            guard ask.route == f.route, case .mux(.kill(let params)) = ask.command else { return nil }
            return params.node
        } }
        XCTAssertEqual(kills, [UInt16(retained.node)], "the descriptor is forgotten: its work ends on the server")
    }

    func testATmuxSpaceWithTheSameNameAndFolderIsItsOwn() async throws {
        let folder = try await TestSupport.work() + "/" + System.uuid().uuidString + "/app"
        try await TestSupport.keep(try await TestSupport.work())
        _ = try await AppReplay.call("test.tabs.folder", folder) {
            try FileManager.default.createDirectory(atPath: folder, withIntermediateDirectories: true)
            return AppReplay.Nothing()
        }
        let f = try await Self.realSpaces(in: self)
        let asked = AppHelper.asked.withLock { $0.count }
        let first = try await f.create(directory: folder)
        let anchor = try XCTUnwrap(f.workspace.space(of: first))
        XCTAssertEqual(anchor.name, "app")
        let second = try await f.create(directory: folder)
        XCTAssertNotEqual(second.space, anchor.ref)
        XCTAssertEqual(f.workspace.spaces.filter { $0.name == "app" }.count, 2)
        XCTAssertEqual(f.workspace.space(of: second)?.tabs.count, 1, "one shell tab")
        let route = f.route
        let renamed = AppHelper.asked.withLock { asks in asks.dropFirst(asked).contains { ask in
            guard ask.route == route, case .mux(.rename) = ask.command else { return false }
            return true
        } }
        XCTAssertFalse(renamed)
    }
}


extension TabsCreateFallbackTests {
    func testAmbiguousTmuxWithoutANameLabelsItWithTheFolder() async throws {
        let folder = try await TestSupport.work() + "/" + System.uuid().uuidString + "/billing"
        try await TestSupport.keep(try await TestSupport.work())
        _ = try await AppReplay.call("test.tabs.folder", folder) {
            try FileManager.default.createDirectory(atPath: folder, withIntermediateDirectories: true)
            return AppReplay.Nothing()
        }
        let f = try await Self.realSpaces(in: self)
        _ = try await f.create(directory: folder)
        let before = Set(f.workspace.spaces.map(\.ref))
        let asked = AppHelper.asked.withLock { $0.count }
        let tab = try await f.create(name: " ", directory: folder)
        let space = try XCTUnwrap(f.workspace.space(of: tab))
        XCTAssertFalse(before.contains(tab.space), "in the new space")
        XCTAssertEqual(space.name, "billing", "the helper labels the new space with its folder")
        XCTAssertEqual(space.tabs.count, 1)
        let renamed = AppHelper.asked.withLock { asks in asks.dropFirst(asked).contains { ask in
            guard ask.route == f.route, case .mux(.rename) = ask.command else { return false }
            return true
        } }
        XCTAssertFalse(renamed, "without a typed name, the folder keeps naming the space")
    }
}


extension TabsCreateFallbackTests {
    func testASwitchToAmbiguousTmuxRenamesTheNewSpaceNotTheAnchor() async throws {
        let folder = try await TestSupport.work() + "/" + System.uuid().uuidString + "/billing"
        try await TestSupport.keep(try await TestSupport.work())
        _ = try await AppReplay.call("test.tabs.folder", folder) {
            try FileManager.default.createDirectory(atPath: folder, withIntermediateDirectories: true)
            return AppReplay.Nothing()
        }
        let f = try await Self.realSpaces(in: self)
        _ = try await f.create(directory: folder)
        let anchors = Dictionary(uniqueKeysWithValues: f.workspace.spaces.map { ($0.ref, $0.name) })
        let backends = try await Mux.backends(route: f.route)
        let previous = try XCTUnwrap(backends.backends.first { $0.kind == .native })
        f.workspace.choice = MultiplexerChoice(name: "native", backend: previous.id)
        var followed: [String] = []
        let asked = AppHelper.asked.withLock { $0.count }
        let tab = try await f.create(name: "billing", directory: folder, on: f.choice) { followed.append($0) }
        let space = try XCTUnwrap(f.workspace.space(of: tab))
        XCTAssertEqual(followed, ["tmux"])
        XCTAssertFalse(anchors.keys.contains(space.ref), "the new space, never the anchor")
        let renamed = AppHelper.asked.withLock { asks in asks.dropFirst(asked).compactMap { ask -> UInt16? in
            guard ask.route == f.route, case .mux(.rename(let params)) = ask.command else { return nil }
            return params.node
        } }
        XCTAssertEqual(renamed, [try Mux.node(space.node)], "a typed name stops following the folder, even when it reads the same")
        for (ref, name) in anchors {
            XCTAssertEqual(f.workspace.spaces.first { $0.ref == ref }?.name, name, "the anchor keeps its name")
        }
    }
}


extension TabsCommandTests {
    private func spaceFolder(_ name: String) async throws -> (home: String, directory: String) {
        let work = try await TestSupport.work()
        try await TestSupport.keep(work)
        let home = work + "/" + System.uuid().uuidString
        let directory = home + "/" + name
        _ = try await AppReplay.call("test.tabs.folder", directory) {
            try FileManager.default.createDirectory(atPath: directory, withIntermediateDirectories: true)
            return AppReplay.Nothing()
        }
        return (home, directory)
    }

    private func spaceMutations(route: UInt64, since start: Int) -> [Api.Command] {
        AppHelper.asked.withLock { Array($0.dropFirst(start)) }.compactMap {
            guard $0.route == route else { return nil }
            switch $0.command {
            case .mux(.create), .mux(.rename): return $0.command
            default: return nil
            }
        }
    }

    func testCreateSpaceCreatesNamesAndOpens() async throws {
        let folder = try await spaceFolder("billing")
        let fixture = try await TabsCreateFallbackTests.realSpaces(in: self)
        var host = fixture.workspace.host
        host.home = folder.home
        fixture.workspace.update(host: host)
        let start = AppHelper.asked.withLock { $0.count }
        let tab = try await fixture.create(name: " billing ", directory: "~/billing")
        let space = try XCTUnwrap(fixture.workspace.space(of: tab))
        XCTAssertTrue(space.tabs.contains { $0 === tab }, "The actual created window's tab")
        XCTAssertEqual(spaceMutations(route: fixture.route, since: start), [
            .mux(.create(.init(parent: fixture.choice.backend, directory: Array(folder.directory.utf8)))),
            .mux(.rename(.init(node: try Mux.node(space.node), name: "billing"))),
        ])
        try await TestSupport.eventually {
            fixture.apply()
            return fixture.workspace.space(of: tab)?.name == "billing"
        }
    }

    func testCreateSpaceWithoutANameLeavesTheNameToTheServer() async throws {
        let folder = try await spaceFolder("alex")
        let fixture = try await TabsCreateFallbackTests.realSpaces(in: self)
        var host = fixture.workspace.host
        host.home = folder.home
        fixture.workspace.update(host: host)
        let start = AppHelper.asked.withLock { $0.count }
        let tab = try await fixture.create(name: "", directory: "~/alex")
        let space = try XCTUnwrap(fixture.workspace.space(of: tab))
        XCTAssertEqual(space.name, "alex")
        XCTAssertEqual(spaceMutations(route: fixture.route, since: start), [
            .mux(.create(.init(parent: fixture.choice.backend, directory: Array(folder.directory.utf8)))),
        ], "The server owns the automatic name; no rename is sent")
    }

    func testCreateSpaceOnTheShownMultiplexerFollowsNothing() async throws {
        let folder = try await spaceFolder("space")
        let fixture = try await TabsCreateFallbackTests.realSpaces(in: self)
        var followed: [String] = []
        let start = AppHelper.asked.withLock { $0.count }
        let tab = try await fixture.create(name: "space", directory: folder.directory, on: fixture.choice,
                                           follow: { followed.append($0) })
        XCTAssertEqual(followed, [])
        XCTAssertEqual(fixture.workspace.choice, fixture.choice)
        let space = try XCTUnwrap(fixture.workspace.space(of: tab))
        // A typed name stops following the folder, even when the helper already displays that name.
        XCTAssertEqual(spaceMutations(route: fixture.route, since: start), [
            .mux(.create(.init(parent: fixture.choice.backend, directory: Array(folder.directory.utf8)))),
            .mux(.rename(.init(node: try Mux.node(space.node), name: "space"))),
        ])
    }
}


extension TabsCreateFallbackTests {
    func testAmbiguousTmuxPlacesANewWindowIntoANewSpace() async throws {
        let root = try await TestSupport.work()
        try await TestSupport.keep(root)
        let folder = root + "/" + System.uuid().uuidString + "/billing"
        _ = try await AppReplay.call("test.tabs.folder", folder) {
            try FileManager.default.createDirectory(atPath: folder, withIntermediateDirectories: true)
            return AppReplay.Nothing()
        }
        let fixture = try await Self.realSpaces(in: self)
        _ = try await fixture.create(directory: folder)
        let anchors = Set(fixture.workspace.spaces.map(\.ref))
        let start = AppHelper.asked.withLock { $0.count }
        let tab = try await fixture.create(name: "billing", directory: folder)
        let space = try XCTUnwrap(fixture.workspace.space(of: tab))
        XCTAssertFalse(anchors.contains(space.ref), "the created window is in its own new space")
        XCTAssertEqual(space.tabs.map(\.ref), [tab.ref])
        let calls = AppHelper.asked.withLock { $0.dropFirst(start).compactMap { ask -> Api.Command? in
            guard ask.route == fixture.route else { return nil }
            switch ask.command { case .mux(.create), .mux(.rename): return ask.command; default: return nil }
        } }
        // Typed creation owns placement in the helper: one atomic create replaces the old app fallback sequence.
        XCTAssertEqual(calls, [
            .mux(.create(.init(parent: fixture.choice.backend, directory: Array(folder.utf8)))),
            .mux(.rename(.init(node: try Mux.node(space.node), name: "billing"))),
        ], "renamed though it reads the same: the typed name stops following the folder")
    }
}


extension TabsCommandTests {
    func testDetectPrefersHerdrOverTmux() async throws {
        try await TestSupport.ask("herdr-fixture", text: "start")
        addTeardownBlock { try await TestSupport.ask("herdr-fixture", text: "stop") }
        let route = try await TestSupport.open().route
        // Upstream supplies an opened Herdr backend; attach this real existing server before detection.
        _ = try await AppHelper.call(Api.Commands.MuxFind.self, .init(kind: .herdr, key: ""), route: route)
        let workspace = TabsFixtures.workspace(route: route)
        try await TestSupport.eventually {
            try await workspace.detect()?.name == "herdr"
        }
        let choice = try XCTUnwrap(workspace.choice)
        let backends = try await Mux.backends(route: route)
        XCTAssertEqual(choice.name, "herdr")
        XCTAssertTrue(backends.backends.contains { $0.kind == .herdr && $0.id == choice.backend })
        XCTAssertEqual(workspace.choice, choice)
        let start = AppHelper.asked.withLock { $0.count }
        let tmux = try await workspace.detect(override: "tmux")
        XCTAssertEqual(tmux?.name, "tmux")
        XCTAssertEqual(workspace.choice, tmux)
        let calls = AppHelper.asked.withLock { Array($0.dropFirst(start)) }.filter { $0.route == route }
        let opened = calls.compactMap { call -> Api.MuxKey? in
            guard case .mux(.open(let params)) = call.command else { return nil }
            return params.key
        }
        XCTAssertEqual(opened, [.backends], "detection reads the helper's backend catalog")
        XCTAssertFalse(calls.contains { if case .mux(.create) = $0.command { true } else { false } }, "detect never starts work")
    }

    func testOpenFeedsTopology() async throws {
        let fixture = try await TabsCreateFallbackTests.realSpaces(in: self)
        let folder = try await spaceFolder("open-feed")
        _ = try await fixture.create(directory: folder.directory)
        let workspace = TabsFixtures.workspace(route: fixture.route)
        let latest = TabsCreateFallbackTests.SpaceTrees()
        let start = AppHelper.asked.withLock { $0.count }
        let observer = try await Mux.tree(fixture.choice.backend, route: fixture.route) {
            if case .state(let tree) = $0 { latest.value.withLock { $0 = tree } }
        }
        addTeardownBlock { @MainActor in Mux.close(observer, route: fixture.route) }
        try await TestSupport.eventually {
            if let tree = latest.value.withLock({ $0 }) { workspace.apply(Mux.Tree(tree, backend: fixture.choice.backend)) }
            return workspace.spaces.count == 2
        }
        XCTAssertEqual(workspace.spaces.count, 2)
        XCTAssertTrue(workspace.spaces.allSatisfy { $0.backend == UInt64(fixture.choice.backend) })
        let opened = AppHelper.asked.withLock { Array($0.dropFirst(start)) }.compactMap { call -> Api.MuxKey? in
            guard call.route == fixture.route, case .mux(.open(let params)) = call.command else { return nil }
            return params.key
        }
        XCTAssertEqual(opened, [.backend(.init(id: fixture.choice.backend))])
    }
}

extension TabsCommandTests {
    /// Which tmux reports bracketed-paste state decides the warning; the row carries its version (upstream
    /// testVersionedRowsDecideInstallVersionAndWarning: the helper's catalog as `MultiplexerChoice.available` reads it).
    func testVersionedRowsDecideInstallVersionAndWarning() {
        let kinds: [Api.MuxMultiplexer] = [.init(kind: .tmux, version: "3.6a", external: true), .init(kind: .herdr, version: "", external: true)]
        let backends: [Api.MuxBackend] = [.init(id: 3, kind: .tmux, name: "tmux", default: true)]
        XCTAssertEqual(MultiplexerChoice.available(.init(multiplexers: kinds, backends: backends)),
                       [MultiplexerChoice(name: "tmux", backend: 3, version: "3.6a", warning: MultiplexerChoice.tmuxWarning)],
                       "herdr has no server here: no row")
        let current: [Api.MuxMultiplexer] = [.init(kind: .tmux, version: "3.7", external: true)]
        XCTAssertNil(MultiplexerChoice.available(.init(multiplexers: current, backends: backends)).first?.warning)
    }

    /// New space on another multiplexer than the host follows: the host follows that one (its saved preference) once its
    /// server runs, then the space is made there and named (upstream testCreateSpaceOnAnotherMultiplexerSwitchesTheHost,
    /// from the fixture's real tmux to its real herdr through the app's composition).
    func testCreateSpaceOnAnotherMultiplexerSwitchesTheHost() async throws {
        try await TestSupport.ask("herdr-fixture", text: "start")
        addTeardownBlock { try await TestSupport.ask("herdr-fixture", text: "stop") }
        var studio = ResilienceFixture.host("studio")
        studio.multiplexer = .tmux
        let hosts = try await TestSupport.fixtureSessions([studio], active: true)
        let app = ResilienceFixture.composition(hosts)
        let session = try XCTUnwrap(hosts.session(studio.id))
        try await TestSupport.eventually(timeout: .seconds(30)) { session.link == .connected && session.following == "tmux" && session.topologyIsLive }
        let workspace = try XCTUnwrap(app.tabs.workspace(studio.id))
        // herdr's server runs and the helper serves it (a backend), though the host follows tmux.
        let route = try XCTUnwrap(session.route)
        _ = try await AppHelper.call(Api.Commands.MuxFind.self, .init(kind: .herdr, key: ""), route: route)
        var herdr: MultiplexerChoice?
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: "\(workspace.multiplexers.map(\.name))") {
            _ = try await workspace.detect(override: "tmux")
            herdr = workspace.multiplexers.first { $0.name == "herdr" }
            return herdr != nil
        }
        XCTAssertEqual(workspace.choice?.name, "tmux")
        let tab = try await app.tabs.createSpace(on: studio.id, name: "notes", directory: "~", multiplexer: try XCTUnwrap(herdr))
        let space = try XCTUnwrap(workspace.space(of: tab))
        addTeardownBlock { @MainActor in _ = try? await AppHelper.call(Api.Commands.MuxKill.self, .init(node: try Mux.node(space.node)), route: route) }
        XCTAssertEqual(hosts.store.record(studio.id)?.multiplexer, .herdr, "the host follows herdr now")
        XCTAssertEqual(workspace.choice?.name, "herdr")
        try await TestSupport.eventually(timeout: .seconds(10)) { session.following == "herdr" && workspace.space(of: tab)?.name == "notes" }
    }

    /// A host that follows tmux also offers its running herdr (New space's Multiplexer, Host detail), found by the app
    /// itself: else a herdr workspace the Mac made on the same host never reached the phone (herdr not offered, only
    /// "tmux").
    func testAHostFollowingTmuxOffersItsRunningHerdr() async throws {
        try await TestSupport.ask("herdr-fixture", text: "start")
        addTeardownBlock { try await TestSupport.ask("herdr-fixture", text: "stop") }
        var studio = ResilienceFixture.host("studio")
        studio.multiplexer = .tmux
        let hosts = try await TestSupport.fixtureSessions([studio], active: true)
        let app = ResilienceFixture.composition(hosts)
        let session = try XCTUnwrap(hosts.session(studio.id))
        try await TestSupport.eventually(timeout: .seconds(30)) { session.link == .connected && session.following == "tmux" && session.topologyIsLive }
        let workspace = try XCTUnwrap(app.tabs.workspace(studio.id))
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: "\(workspace.multiplexers.map(\.name))") {
            workspace.multiplexers.contains { $0.name == "herdr" }
        }
        XCTAssertEqual(workspace.choice?.name, "tmux", "offering herdr does not switch the host")
    }

    /// The host's tmux server ends and a new one runs on the same socket: the host shows the running server's spaces, and
    /// a new space shows up in them. Else the ended server's backend, still in the helper's catalog, stayed followed (its
    /// tree gone): no tmux spaces at all, and New space's window, made in the running server, failed with "The space was
    /// created, but the host has not shown it yet".
    func testANewSpaceShowsAfterTheTmuxServerWasReplaced() async throws {
        let work = try await TestSupport.work()
        var studio = ResilienceFixture.host("studio")
        studio.multiplexer = .tmux
        let hosts = try await TestSupport.fixtureSessions([studio], active: true)
        let app = ResilienceFixture.composition(hosts)
        let session = try XCTUnwrap(hosts.session(studio.id))
        try await TestSupport.eventually(timeout: .seconds(30)) { session.link == .connected && session.following == "tmux" && session.topologyIsLive && session.topology != nil }
        let ended = try XCTUnwrap(session.topology?.backend)
        let route = try XCTUnwrap(session.route)
        let catalog = try await Mux.backends(route: route)
        let native = try XCTUnwrap(catalog.backends.first { $0.kind == .native })
        let pane = try await AppHelper.call(Api.Commands.MuxCreate.self, .init(parent: native.id), route: route).pane
        let feed = MobilePaneFeed(route: route, terminal: UInt64(pane))
        _ = feed.attach(TerminalFeedSize(columns: 100, rows: 30))
        addTeardownBlock { @MainActor in
            feed.detach()
            _ = try? await AppHelper.call(Api.Commands.MuxKill.self, .init(node: pane), route: route)
        }
        // The fixture's own server, made again as the fixture makes it (scripts/mobile-live-fixture.py).
        let hooks = ["after-new-session", "after-new-window", "after-split-window"].map { "tmux set-hook -g \($0) 'select-pane -T hostname'" }
        let replace = ["tmux kill-server", "tmux new-session -d -s fixture -n zsh -c '\(work)'"] + hooks + ["tmux select-pane -T hostname"]
        feed.send(Data((replace.joined(separator: "; ") + "\r").utf8))
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: "followed \(String(describing: session.topology?.backend)), ended \(ended)") {
            session.topologyIsLive && session.topology.map { $0.backend != ended } == true
        }
        let workspace = try XCTUnwrap(app.tabs.workspace(studio.id))
        let chosen = try await workspace.detect(override: "tmux")
        let tmux = try XCTUnwrap(chosen)
        let tab = try await app.tabs.createSpace(on: studio.id, name: "", directory: "~", multiplexer: tmux)
        let space = try XCTUnwrap(workspace.space(of: tab))
        addTeardownBlock { @MainActor in _ = try? await AppHelper.call(Api.Commands.MuxKill.self, .init(node: try Mux.node(space.node)), route: route) }
    }
}

private extension TabsCommandTests {
    static func multiplexers(_ rows: [(UInt64, String, Bool)]) -> ScriptedHelper.Reply {
        .result(rows.map { id, _, external in Api.MuxMultiplexer(kind: .init(rawValue: UInt16(id)), external: external) })
    }

    static func backends(_ rows: [(UInt64, String, Bool)]) -> ScriptedHelper.Reply {
        .result(rows.map { id, key, isDefault in
            Api.MuxBackend(id: UInt16(id), kind: .init(rawValue: UInt16(id)), name: key, default: isDefault)
        })
    }
}
