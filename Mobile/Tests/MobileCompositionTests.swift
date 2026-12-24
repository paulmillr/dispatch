import SwiftUI
import XCTest
@testable import DispatchMobile

/// The composition root: one `HostSessions` (here over the scripted driver) drives the Spaces model and the conversation
/// list, Spaces edits hosts through it, and Chat's urgency flows back into the Spaces rows.
@MainActor
final class MobileCompositionTests: RecordedCase {
    private func composition(hosts records: [HostRecord], driver: any HostSessionDriver = ScriptedHostSessionDriver(),
                             active: Bool = true) -> MobileComposition {
        let hosts = TestSupport.owned(HostSessions(store: HostStore(url: nil, hosts: records),
                                 keys: KeyStore(url: nil, vault: MemoryVault(), keyProtection: .none, secureEnclaveAvailable: false),
                                 knownHosts: KnownHostStore(url: nil), driver: driver, active: active))
        let defaults = UserDefaults(suiteName: "composition-\(UUID().uuidString)")!
        return MobileComposition(hosts: hosts, tabs: MobileTabs(activity: TabActivityStore(), defaults: defaults),
                                 presences: TerminalPresences(), markers: ChatMarkers(store: ChatMarkerMemoryStore()),
                                 outbox: ChatOutbox(store: ChatOutboxMemoryStore()),
                                 drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), settings: MobileSettings(defaults: defaults), modelMemory: ChatModelMemory())
    }

    private func host(_ name: String, order: Int = 0) -> HostRecord {
        HostRecord(name: name, address: name + ".local", user: "alex", auth: .password, order: order, tintSeed: name)
    }

    /// Two hosts reaching one machine and account (a LAN and a Tailscale address) show its spaces and agents once, under
    /// the first in the list, as the Mac keys a host by machine and uid; the other names it.
    func testTheSameMachineShowsItsSpacesOnce() async throws {
        let lan = HostRecord(name: "studio", address: "studio.local", user: "alex", auth: .password, order: 0, tintSeed: "machine")
        let tailnet = HostRecord(name: "studio-ts", address: "studio.ts.net", user: "alex", auth: .password, order: 1, tintSeed: "machine")
        let hosts = try await TestSupport.fixtureSessions([lan, tailnet], active: true)
        let app = ResilienceFixture.composition(hosts)
        try await TestSupport.eventually { app.hosts.ordered.allSatisfy { $0.link == .connected } }
        let route = try XCTUnwrap(hosts.session(lan.id)?.route)
        _ = try await TestSupport.claude("Say hello for the shared machine", route: route, mux: .tmux)
        try await TestSupport.eventually { app.tabs.workspace(lan.id)?.spaces.isEmpty == false }
        try await TestSupport.eventually { !app.conversations.conversations.isEmpty }
        XCTAssertEqual(app.tabs.workspace(tailnet.id)?.spaces.count, 0)
        XCTAssertEqual(app.tabs.workspace(tailnet.id)?.host.sameMachine, "studio")
        XCTAssertNil(app.tabs.workspace(lan.id)?.host.sameMachine)
        XCTAssertEqual(Set(app.conversations.conversations.map(\.key.host)), [lan.id], "Its agents once")
    }

    func testAConnectingHostFeedsSpacesAndAgents() async throws {
        let studio = host("studio")
        let hosts = try await TestSupport.fixtureSessions([studio], active: true)
        let app = ResilienceFixture.composition(hosts)
        let workspace = try XCTUnwrap(app.tabs.workspace(studio.id), "listed at once, before it connects")
        XCTAssertEqual(workspace.host.state, .connecting)
        XCTAssertEqual(workspace.host.name, "studio")
        let session = try XCTUnwrap(app.hosts.session(studio.id))
        try await TestSupport.eventually { session.link == .connected }
        let route = try XCTUnwrap(session.route)
        _ = try await TestSupport.claude("Say hello for the first composition row", route: route, mux: .tmux)
        _ = try await TestSupport.claude("Say hello for the second composition row", route: route, mux: .tmux)
        try await TestSupport.eventually { app.conversations.conversations.count == 2 }
        let topology = try XCTUnwrap(session.topology)
        let names = topology.tree.sessions.map(\.name)
        // Same turn: the areas already show what the session shows.
        XCTAssertEqual(workspace.host.state, .connected)
        XCTAssertEqual(workspace.route, session.route)
        XCTAssertEqual(workspace.host.home, try XCTUnwrap(session.machine?.account?.home), "the account's home, for ~ in paths")
        XCTAssertEqual(workspace.host.system, session.host.system)
        XCTAssertEqual(workspace.spaces.map(\.name), names)
        XCTAssertEqual(app.conversations.hosts[studio.id]?.route, session.route)
        XCTAssertEqual(app.conversations.conversations.count, 2, "one per agent-bound terminal")

        session.disconnect()
        XCTAssertEqual(workspace.host.state, .offline)
        XCTAssertNil(workspace.route)
        XCTAssertNil(app.conversations.hosts[studio.id]?.route)
        XCTAssertEqual(workspace.spaces.map(\.name), names, "the last spaces stay listed offline")
    }

    /// A connection whose first topology has not come yet: the kept rows show last-known data and their node ids (the
    /// previous helper's) never go out; Agents waits; the first live topology makes them live (upstream
    /// testAStaleTopologyWithholdsNodeIdsUntilTheFirstLiveOne on a scripted link over a real route; the presence's
    /// reattach is MobileCompositionTests.testATerminalSegmentKeepsItsViewAcrossADrop's, on real panes).
    func testAStaleTopologyWithholdsNodeIdsUntilTheFirstLiveOne() async throws {
        let studio = host("studio")
        let live = HostFixture.topology()
        let ready: @Sendable (Mux.Tree?) -> ScriptedHostSessionDriver.Step = { topology in
            .ready(machine: HostFixture.machine(), backends: HostFixture.backends(["tmux"]), topology: topology)
        }
        let driver = try await TestSupport.linked(ScriptedHostSessionDriver { _ in
            [ready(live), .awaitRetry, .event(.link(.reconnecting(attempt: 1, since: Date()))), .awaitRetry,
             ready(nil), .awaitRetry, .event(.topology(live)), .hold]
        }, hosts: [studio])
        let app = composition(hosts: [studio], driver: driver)
        let session = try XCTUnwrap(app.hosts.session(studio.id))
        try await TestSupport.eventually { session.link == .connected }
        let workspace = try XCTUnwrap(app.tabs.workspace(studio.id))
        session.retryNow()
        try await TestSupport.eventually { if case .reconnecting = session.link { true } else { false } }
        session.retryNow()
        try await TestSupport.eventually { session.link == .connected }

        XCTAssertNotNil(workspace.route, "the route is there for New space")
        XCTAssertFalse(workspace.host.live)
        XCTAssertTrue(workspace.host.stale, "the rows show last-known data")
        let tab = try XCTUnwrap(workspace.tabs.first)
        do {
            try await workspace.rename(tab: tab, to: "x")
            XCTFail("a stale node id went out")
        } catch let failure as TabsFailure {
            XCTAssertEqual(failure, .loading)
        }
        XCTAssertNil(app.conversations.hosts[studio.id]?.route, "Agents waits for the live topology")
        XCTAssertTrue(app.conversations.conversations.allSatisfy(\.stale))

        session.retryNow()
        try await TestSupport.eventually { session.topologyIsLive }
        XCTAssertTrue(workspace.host.live)
        XCTAssertFalse(workspace.host.stale)
        XCTAssertEqual(app.conversations.hosts[studio.id]?.route, session.route)
    }

    /// Every connection with Chat on installs Claude Code's and Codex's hooks and Pi's extension, installed before or not,
    /// as the Mac does for a newly connected host. Chat off changes nothing.
    func testIntegrationsAreEnabledOnEachConnection() async throws {
        for chat in [true, false] {
            let route = try await TestSupport.open().route
            var record = host("pi")
            record.chat = chat
            let session = HostSession(host: record, driver: ScriptedHostSessionDriver()) { _ in
                HostSessionContext(verifyHostKey: { _ in true }, key: { nil }, password: { nil }, retries: AsyncStream { $0.finish() })
            }
            let expected = Set(try await ChatLink.launches(route: route).map(\.key))
            let start = AppHelper.asked.withLock { $0.count }
            await MobileComposition.enableIntegrations(session, route)
            let setups = AppHelper.asked.withLock { $0.dropFirst(start).compactMap { if case .chat(.setup(let params)) = $0.command { params } else { nil } } }
            if chat {
                XCTAssertEqual(Set(setups.filter { $0.enabled == true }.map(\.harness)), expected)
                XCTAssertTrue(expected.contains("claude"), "Claude Code's hooks are set up")
            } else {
                XCTAssertTrue(setups.isEmpty, "Chat off: nothing changes")
            }
        }
    }

    func testTheFollowedMultiplexerIsWhereNewSpaceGoes() async throws {
        let studio = host("studio")
        let app = ResilienceFixture.composition(try await TestSupport.fixtureSessions([studio], active: true))
        try await TestSupport.eventually { app.hosts.session(studio.id)?.link == .connected }
        let session = try XCTUnwrap(app.hosts.session(studio.id))
        XCTAssertEqual(session.following, "tmux")
        XCTAssertEqual(MobileComposition.input(session).multiplexer, "tmux")
        var record = session.host
        record.multiplexer = .herdr
        app.hosts.update(record)
        XCTAssertEqual(MobileComposition.input(app.hosts.session(studio.id)!).multiplexer, "tmux",
                       "the followed one wins until the driver follows another")
    }

    /// Spaces marks where a host's spaces come from (the followed multiplexer, `TabsHost.multiplexer`), and New chat's
    /// quick menu offers the connected hosts' multiplexers, the shown one first, as holding New space does in Spaces.
    func testTheSpacesMarkAndNewChatsQuickMenu() async throws {
        let studio = host("studio")
        let app = composition(hosts: [studio], driver: try await TestSupport.linked(hosts: [studio]))
        let session = try XCTUnwrap(app.hosts.session(studio.id))
        try await TestSupport.eventually { session.link == .connected }
        let workspace = try XCTUnwrap(app.tabs.workspace(studio.id))
        XCTAssertEqual(workspace.host.multiplexer, "tmux")
        let tmux = MultiplexerChoice(name: "tmux", backend: 1)
        let herdr = MultiplexerChoice(name: "herdr", backend: 2)
        workspace.multiplexers = [herdr, tmux]
        workspace.choice = tmux
        let entries = app.newChatSpaces.destinations()
        XCTAssertEqual(entries.map(\.id), ["\(studio.id.uuidString):tmux", "\(studio.id.uuidString):herdr"])
        XCTAssertEqual(entries.map { $0.title(host: nil) }, ["studio", "studio"])
        XCTAssertEqual(entries.map { $0.subtitle(host: nil) }, ["tmux", "Switches studio to herdr"])
        session.disconnect()
        XCTAssertEqual(app.newChatSpaces.destinations(), [], "nothing to make a space on offline")
        XCTAssertEqual(workspace.host.multiplexer, "tmux", "the spaces kept offline are still tmux's")
    }

    func testSpacesRemovesAndReordersHostsThroughTheStore() async throws {
        let a = host("a", order: 0), b = host("b", order: 1), c = host("c", order: 2)
        let app = composition(hosts: [a, b, c], active: false)
        let actions: SpacesHostActions = app.hosts
        XCTAssertEqual(app.tabs.workspaces.map(\.host.name), ["a", "b", "c"])

        actions.reorderHosts([c.id, a.id, b.id])
        XCTAssertEqual(app.hosts.store.hosts.map(\.name), ["c", "a", "b"])
        XCTAssertEqual(app.tabs.workspaces.map(\.host.name), ["c", "a", "b"])
        XCTAssertEqual(app.tabs.workspaces.map(\.host.order), [0, 1, 2])

        let question = try XCTUnwrap(actions.removalConfirmation(for: a.id))
        XCTAssertEqual(question.title, "Remove a?")
        XCTAssertEqual(question.button, "Remove host")
        XCTAssertEqual(question.message, HostSessions.removalMessage)
        actions.removeHost(a.id)
        XCTAssertEqual(app.hosts.store.hosts.map(\.name), ["c", "b"])
        XCTAssertEqual(app.tabs.workspaces.map(\.host.name), ["c", "b"])
        XCTAssertNil(app.conversations.hosts[a.id])
    }

    func testChatUrgencyBecomesTheSpacesDots() throws {
        func row(_ urgency: PaneUrgency, muted: Bool = false) -> ChatConversation {
            ChatConversation(key: ChatConversationKey(host: UUID(), node: "n"), terminal: 1, hostName: "h", name: "t", space: nil,
                             spaceNode: nil, cwd: nil, chat: 1, summary: ChatConversationSummary(),
                             urgency: urgency, muted: muted, unread: urgency == .unread)
        }
        XCTAssertEqual(TabUrgency(row(.waiting)), .needsYou)
        XCTAssertEqual(TabUrgency(row(.waiting, muted: true)), .needsYou, "muted keeps only needs you")
        XCTAssertEqual(TabUrgency(row(.running)), .working)
        XCTAssertNil(TabUrgency(row(.running, muted: true)))
        XCTAssertEqual(TabUrgency(row(.unread)), .unseen)
        XCTAssertNil(TabUrgency(row(.idle)))
        XCTAssertEqual(TabUrgency(row(.waiting))?.rowDot, row(.waiting).dot)
    }

    /// The Terminal segment keeps its view when the host drops and comes back: online and offline are one branch, so
    /// the host view (and with it the keyboard, the capsule's latches and the drawn screen) is not made again.
    func testATerminalSegmentKeepsItsViewAcrossADrop() async throws {
        let studio = host("studio")
        let app = composition(hosts: [studio], driver: try await TestSupport.linked(hosts: [studio]))
        let session = try XCTUnwrap(app.hosts.session(studio.id))
        try await TestSupport.eventually { session.link == .connected }
        let tab = try XCTUnwrap(app.tabs.workspace(studio.id)?.tabs.first)
        let pane = try XCTUnwrap(tab.activePane)
        let found = await TestSupport.windowScene()
        let scene = try XCTUnwrap(found)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 402, height: 600)
        window.rootViewController = UIHostingController(rootView: app.content.terminal(tab, pane))
        window.isHidden = false
        defer { AppReplay.retire { window.isHidden = true } }
        // Laid out here, before the wait: the terminal (and its pty.open) is made by the test, not inside a check.
        window.layoutIfNeeded()
        func hostView() -> TerminalHostView? {
            window.layoutIfNeeded()
            var queue: [UIView] = [window]
            while !queue.isEmpty {
                let view = queue.removeFirst()
                if let found = view as? TerminalHostView { return found }
                queue += view.subviews
            }
            return nil
        }
        try await TestSupport.eventually { hostView() != nil }
        let shown = try XCTUnwrap(hostView())
        session.disconnect()
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertTrue(hostView() === shown, "Offline: the same view keeps showing the last screen")
        session.connect()
        try await TestSupport.eventually { session.link == .connected }
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertTrue(hostView() === shown, "Back online: still the same view")
    }

    func testAgentsOpensTheConversationsTabOnChat() async throws {
        let studio = host("studio")
        let hosts = try await TestSupport.fixtureSessions([studio], active: true)
        let app = ResilienceFixture.composition(hosts)
        let session = try XCTUnwrap(hosts.session(studio.id))
        try await TestSupport.eventually { session.link == .connected }
        _ = try await TestSupport.claude("Say hello for the composition", route: try XCTUnwrap(session.route), mux: .tmux)
        try await TestSupport.eventually { !app.conversations.conversations.isEmpty }
        let conversation = try XCTUnwrap(app.conversations.conversations.first)
        let ref = try XCTUnwrap(app.tab(for: conversation.key))
        app.openChat(conversation.key, keyboard: false)
        XCTAssertEqual(app.navigator.path, [.tab(ref)])
        XCTAssertEqual(app.tabs.segments[ref], .chat)
        XCTAssertEqual(app.tabs.needsYou(excluding: ref), app.conversations.needsYouCount)
    }

}

extension MobileCompositionTests {
    func testChatHoldsOneUseOfItsPresence() async throws {
        let terminal = try await TestSupport.fixtureTerminal()
        let presences = TerminalPresences()
        let chat = TerminalChatPresence(presences: presences)
        let key = ChatConversationKey(host: UUID(), node: "native:\(terminal.feed.terminal)")
        let node = TerminalPresences.Key(host: key.host, node: key.node)
        chat.retain(key, terminal: terminal.feed.terminal, route: terminal.feed.route)
        chat.retain(key, terminal: terminal.feed.terminal, route: terminal.feed.route)
        XCTAssertTrue(chat.attached(key))
        presences.retain(node)  // the Terminal segment shows it too
        chat.release(key)
        XCTAssertTrue(chat.attached(key), "the segment still uses it")
        presences.release(node)
        XCTAssertFalse(chat.attached(key), "nobody uses it: detached")
        XCTAssertNotNil(presences.presence(node), "kept with its last screen")
        chat.release(key)
        presences.close(node)
    }

    /// A chat's terminal whose attachment failed (here a command on a view the helper no longer has) attaches again by
    /// itself, on the same connection, instead of saying it attaches for good; a chat opened again tries at once.
    func testAChatsTerminalAttachesAgainAfterAFailure() async throws {
        let terminal = try await TestSupport.fixtureTerminal()
        let presences = TerminalPresences()
        let chat = TerminalChatPresence(presences: presences)
        let key = ChatConversationKey(host: UUID(), node: "native:\(terminal.feed.terminal)")
        let node = TerminalPresences.Key(host: key.host, node: key.node)
        chat.retain(key, terminal: terminal.feed.terminal, route: terminal.feed.route)
        let presence = try XCTUnwrap(presences.presence(node)), feed = try XCTUnwrap(presence.feed as? MobilePaneFeed)
        func fail() async throws {
            let attachment = presence.attachments
            try await TestSupport.eventually { presence.current }
            let view = try XCTUnwrap(AppHelper.asked.withLock { asked in
                asked.compactMap { ask -> UInt32? in
                    guard ask.route == feed.route, case .pty(.open(let open)) = ask.command, UInt64(open.pane) == feed.terminal else { return nil }
                    return open.object
                }.last
            })
            _ = try await AppHelper.call(Api.Commands.PtyClose.self, .init(object: view), route: feed.route)
            feed.send(Data("x".utf8))
            try await TestSupport.eventually { presence.ended != nil || presence.attachments > attachment }
        }
        try await fail()
        try await TestSupport.eventually { chat.attached(key) && presence.current }
        XCTAssertNil(presence.ended)
        XCTAssertNil(chat.failure(key), "one failure is not worth a word")

        try await fail()
        chat.release(key)
        let attachments = presence.attachments
        try await Task.sleep(for: .seconds(1.5))
        XCTAssertEqual(presence.attachments, attachments, "nobody uses it: it does not attach")
        chat.retain(key, terminal: terminal.feed.terminal, route: terminal.feed.route)
        XCTAssertTrue(chat.attached(key), "opened again, it tries at once")
        chat.release(key)
        presences.close(node)
    }
}

import DispatchWire

extension MobileCompositionTests {
    func testAPresenceGoesWhenItsTerminalLeavesTheTopology() async throws {
        let studio = host("studio")
        let hosts = try await TestSupport.fixtureSessions([studio], active: true)
        let app = ResilienceFixture.composition(hosts)
        let session = try XCTUnwrap(app.hosts.session(studio.id))
        try await TestSupport.eventually { session.link == .connected }
        let route = try XCTUnwrap(session.route)
        let first = try await TestSupport.claude("Say hello for the kept presence", route: route, mux: .tmux)
        let second = try await TestSupport.claude("Say hello for the closed presence", route: route, mux: .tmux)
        let firstID = UInt64(try XCTUnwrap(first.terminal)), secondID = UInt64(try XCTUnwrap(second.terminal))
        try await TestSupport.eventually { session.topology?.panes[firstID] != nil && session.topology?.panes[secondID] != nil }
        let topology = try XCTUnwrap(session.topology)
        let kept = try XCTUnwrap(topology.nodes[firstID]), closed = try XCTUnwrap(topology.nodes[secondID])
        for node in [kept, closed] {
            _ = app.presences.open(.init(host: studio.id, node: node.key), feed: MobilePaneFeed(route: route, terminal: node.id),
                                   terminal: node.id, route: route)
        }
        _ = try await AppHelper.call(Api.Commands.MuxKill.self, .init(node: try Mux.node(closed.id)), route: route)
        try await TestSupport.eventually { session.topology?.panes[closed.id] == nil && session.topology?.panes[kept.id] != nil }
        XCTAssertNil(app.presences.presence(.init(host: studio.id, node: closed.key)))
        XCTAssertNotNil(app.presences.presence(.init(host: studio.id, node: kept.key)))
    }
}

extension MobileCompositionTests {
    /// A tab pushed on Chat (here a space's tab, as its link appends it) opens its conversation in the push's turn: the
    /// session exists and `chat.open` is on its way before anything else runs, its thread kept until it shows. A push
    /// replaced before its thread showed lets the session go; a tab opened on Terminal opens none.
    func testATabPushedOnChatOpensItsConversationInThePushsTurn() async throws {
        let studio = host("studio")
        let hosts = try await TestSupport.fixtureSessions([studio], active: true)
        let app = ResilienceFixture.composition(hosts)
        let session = try XCTUnwrap(app.hosts.session(studio.id))
        try await TestSupport.eventually { session.link == .connected }
        let route = try XCTUnwrap(session.route)
        let rows = [try await TestSupport.claude("Say hello for the first push", route: route, mux: .tmux),
                    try await TestSupport.claude("Say hello for the second push", route: route, mux: .tmux)]
        let chats = Dictionary(uniqueKeysWithValues: rows.compactMap { row in row.terminal.map { (UInt64($0), row.chat) } })
        var agents: [MobileTab] = []
        try await TestSupport.eventually(timeout: .seconds(30)) {
            agents = app.tabs.workspace(studio.id)?.tabs.filter { $0.isChat && chats[$0.agentPane?.id ?? 0] != nil } ?? []
            return agents.count == 2
        }
        let (first, second) = (agents[0], agents[1])
        let key = ChatConversationKey(host: studio.id, node: try XCTUnwrap(first.agentPane).key)
        let chat = try XCTUnwrap(chats[try XCTUnwrap(first.agentPane).id])
        XCTAssertNil(app.conversations.sessions[key])
        let start = AppHelper.asked.withLock { $0.count }
        func opens() -> Int {
            AppHelper.asked.withLock { $0.dropFirst(start).filter { ask in
                guard ask.route == route, case .chat(.open(let params)) = ask.command, case .chat(let opened) = params.key else { return false }
                return opened.chat == chat
            }.count }
        }

        app.navigator.path.append(.tab(first.ref))
        XCTAssertNotNil(app.conversations.sessions[key], "opened in the push's turn")
        XCTAssertTrue(app.conversations.pending.contains(key))
        XCTAssertTrue(app.conversations.agentsListCovered, "a phone's stack covers Agents")
        // The main thread blocked from here on: only a request already on its way can reach the helper. The bound only
        // ends a broken run.
        let deadline = Date().addingTimeInterval(60)
        while opens() == 0, Date() < deadline { usleep(5_000) }
        XCTAssertEqual(opens(), 1, "chat.open left in the push's turn")

        // Another tab replaces it before its thread showed: the first lets go.
        app.navigator.path = [.tab(second.ref)]
        XCTAssertNil(app.conversations.sessions[key], "trimmed as a session never shown")
        XCTAssertFalse(app.conversations.pending.contains(key))
        let other = ChatConversationKey(host: studio.id, node: try XCTUnwrap(second.agentPane).key)
        XCTAssertTrue(app.conversations.pending.contains(other))

        // Opened on Terminal: nothing opens.
        app.navigator.path = []
        XCTAssertFalse(app.conversations.agentsListCovered)
        app.tabs.segments[first.ref] = .terminal
        app.navigator.path.append(.tab(first.ref))
        XCTAssertNil(app.conversations.sessions[key])
        XCTAssertTrue(app.conversations.pending.isEmpty)

        // On Chat again, but its thread shows another pane's conversation (the pane rebound meanwhile): the one the push
        // opened goes now, not when the tab leaves the path.
        app.navigator.path = []
        app.tabs.segments[first.ref] = .chat
        app.navigator.path.append(.tab(first.ref))
        XCTAssertTrue(app.conversations.pending.contains(key))
        app.pushed(first.ref, ChatConversationKey(host: studio.id, node: "tmux:fixture:rebound"))
        XCTAssertFalse(app.conversations.pending.contains(key))
    }
}
