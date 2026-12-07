import DispatchWire
import XCTest
@testable import DispatchMobile

/// The simulator demo's scenario (`./build.sh --ios --demo`) and its fixtures (`test/mobile-demo-fixtures.py`): every
/// agent tab has a conversation the real helper recorded, every shell a screen, every live tab its lines.
@MainActor
final class DemoScenarioTests: RecordedCase {
    func testEveryTabHasItsFixture() {
        let hosts = DemoScenario.hosts()
        XCTAssertEqual(hosts.map(\.record.name), ["mba2", "studio", "ai"])
        for host in hosts {
            XCTAssertEqual(host.terminals.count, host.content.count, "\(host.record.name): every pane is in the topology")
            for (key, content) in host.content {
                switch content {
                case .agent(let chat, _, _, _):
                    XCTAssertGreaterThan(DemoScenario.records(chat).count, 5, "\(key): \(chat)")
                case .shell(let name, let live):
                    let screen = String(decoding: DemoScenario.terminal(name), as: UTF8.self)
                    XCTAssertFalse(screen.contains("is missing"), "\(key): \(name)")
                    XCTAssertTrue(screen.contains("\r\n"), "\(key): CRLF, as a pane replays")
                    if live { XCTAssertGreaterThan(DemoScenario.liveLines(name).count, 10, "\(key): live lines") }
                }
            }
        }
        for agent in ["claude", "codex"] {
            XCTAssertFalse(String(decoding: DemoScenario.terminal("agent-\(agent)"), as: UTF8.self).contains("is missing"))
        }
    }

    private static func state(_ chat: MobileChatSession) -> String {
        "phase \(chat.phase), rows \(chat.transcript.rows.count), approvals \(chat.approvals.map { "\($0.interaction.id):\($0.pending.pending)" }), failure \(chat.failure ?? "none")"
    }

    /// A demo host's tab shows its recorded screen, a live tab keeps appending its lines, and a shell echoes what is typed
    /// with a fresh prompt on Return (0.1.9 DemoHelper's terminals).
    func testDemoTerminalsPlayTheirScreens() async throws {
        let hosts = DemoScenario.hosts()
        let index = try XCTUnwrap(hosts.firstIndex { $0.record.name == "mba2" })
        let route = DemoScenario.route(index)
        let terminals = hosts[index].terminals
        func terminal(_ name: String) throws -> UInt64 {
            try XCTUnwrap(terminals.first { if case .shell(name, _) = $0.value { true } else { false } }?.key)
        }
        let presences = TerminalPresences()
        let live = presences.open(.init(host: hosts[index].record.id, node: "p:web:dev"), feed: ScriptedTerminalFeed([]),
                                  terminal: try terminal("web-dev"), route: route)
        presences.retain(.init(host: hosts[index].record.id, node: "p:web:dev"))
        let first = try XCTUnwrap(DemoScenario.liveLines("web-dev").first)
        try await TestSupport.eventually(timeout: .seconds(10)) {
            let text = live.screen.text
            return text.contains(String(first.prefix(20))) && !text.contains("is missing")
        }
        let shell = presences.open(.init(host: hosts[index].record.id, node: "p:web:zsh"), feed: ScriptedTerminalFeed([]),
                                   terminal: try terminal("web-git"), route: route)
        presences.retain(.init(host: hosts[index].record.id, node: "p:web:zsh"))
        try await TestSupport.eventually { shell.attached }
        shell.feed.send(Data("echo demo-typed".utf8))
        try await TestSupport.eventually { shell.screen.text.contains("echo demo-typed") }
    }

    /// The Chat demo's screens (`DISPATCH_MOBILE_CHAT_DEMO`, the Spaces sample's agent tabs) show the real helper's recorded
    /// thread, M4b its first turn with the approval it waits on (0.1.9 ChatDemo's peer).
    func testChatDemoThreadsShowTheRecordedThread() async throws {
        let conversations = ChatDemo.conversations(screen: "M4b")
        let chat = conversations.session(for: ChatConversationKey(host: ChatDemo.host, node: "tmux:s:$0:%0"))
        try await TestSupport.eventually(diagnostic: Self.state(chat)) { chat.transcript.rows.count > 1 && chat.approvals.contains { $0.pending.pending } }
        XCTAssertEqual(chat.approvals.first?.interaction.id, "approval-1")
    }

    /// A demo agent's thread is its recorded conversation, its row in the host's chat list says what it waits on, and the
    /// approval it waits on is the thread's (0.1.9 DemoHelper's chats). Nothing reaches a helper.
    func testDemoChatsShowTheirConversations() async throws {
        let hosts = DemoScenario.hosts()
        let index = try XCTUnwrap(hosts.firstIndex { $0.record.name == "studio" })
        let route = DemoScenario.route(index), host = hosts[index]
        let terminal = try XCTUnwrap(host.terminals.first { if case .agent("api-rate-limit", _, _, _) = $0.value { true } else { false } }?.key)
        XCTAssertEqual(DemoHelper.chat(route: route, terminal: terminal)?.records.count, DemoScenario.records("api-rate-limit").count,
                       "every recorded record reads")
        let rows = try await MobileParts.chats(route)
        let row = try XCTUnwrap(rows.first { $0.terminal == UInt16(terminal) })
        XCTAssertEqual(row.harness, "codex")
        XCTAssertTrue(row.summary.waiting || row.summary.attention != nil, "the row says it waits for an approval")
        let before = AppHelper.asked.withLock { $0.count }
        let chat = MobileChatSession(key: ChatConversationKey(host: host.record.id, node: "p:api:codex"), hostName: "studio",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        chat.update(terminal: terminal, chat: UInt32(terminal))
        chat.update(link: .connected, route: route)
        try await TestSupport.eventually(diagnostic: Self.state(chat)) { chat.transcript.rows.count > 1 && chat.approvals.contains { $0.pending.pending } }
        XCTAssertEqual(AppHelper.asked.withLock { $0.count }, before, "nothing asked of a helper")
        XCTAssertNotNil(chat.send(text: "Go ahead", steer: false))
        try await TestSupport.eventually { chat.failure != nil || !chat.queueItems.isEmpty }
        XCTAssertEqual(AppHelper.asked.withLock { asks in asks.dropFirst(before).filter { $0.route == route }.count }, 0, "a demo host takes no input")
    }

    // MARK: The Chat demo's host answers as 0.1.9's demo peer did (audit D13)

    private func app() async throws -> Api.ChatRow {
        ChatDemo.shown = "M3a"
        let rows = try await MobileParts.chats(ChatDemo.route)
        return try XCTUnwrap(rows.first { $0.terminal == 11 })
    }

    /// M3a: the Agents list's first agent (app) works, as 0.1.9's chat.state said (`busy: terminal == 11`): its row is
    /// under Working, not in Recent.
    func testTheChatDemosFirstAgentWorks() async throws {
        let row = try await app()
        XCTAssertTrue(row.busy, "app is working")
    }

    /// M3a: that row is dated now (0.1.9's chat.page dated its preview at the request), not by its fixture's records
    /// (2000-01-01, shown as 1/1/2000).
    func testTheChatDemosFirstAgentIsDatedNow() async throws {
        let row = try await app()
        let age = Date().timeIntervalSince1970 - Double(row.timeMs ?? 0) / 1000
        XCTAssertLessThan(abs(age), 60, "dated \(Date(timeIntervalSince1970: Double(row.timeMs ?? 0) / 1000))")
    }

    /// M9a: New chat on a demo host offers its agents (0.1.9's launches.list: Claude Code and Codex), so an agent is
    /// picked and Start is enabled; refused, the sheet had no agent and said "This is a demo host.".
    func testADemoHostOffersItsAgentsForANewChat() async throws {
        let launches = try await ChatLink.launches(route: ChatDemo.route)
        XCTAssertEqual(launches.map(\.key), ["claude", "codex"])
        XCTAssertEqual(launches.map(\.label), ["Claude Code", "Codex"])
    }

    /// A demo host's space offers New chat beside New tab, as 0.1.9's (its launches.list answered Claude Code and Codex,
    /// read when the space screen shows): mba2's web space showed New tab only.
    func testADemoSpaceOffersNewChat() async throws {
        let app = ResilienceFixture.composition(TestSupport.owned(DemoScenario.sessions()))
        let host = try XCTUnwrap(app.hosts.ordered.first { $0.host.name == "mba2" }).id
        try await TestSupport.eventually { app.tabs.workspace(host)?.spaces.contains { $0.name == "web" } == true }
        let space = try XCTUnwrap(app.tabs.workspace(host)?.spaces.first { $0.name == "web" })
        await app.navigator.loadAgents(host: host)
        XCTAssertEqual(app.navigator.agentChoices[host]?.map(\.label), ["Claude Code", "Codex"])
        XCTAssertTrue(SpaceNewChatButton.offered(navigator: app.navigator, space: space), "New chat is offered in web")
    }

    /// C3: a side question on a demo host is answered (0.1.9's chat.side and its side conversation: the question, three
    /// reads and the answer); refused, the side sheet said "This is a demo host.".
    func testASideQuestionOnADemoHostIsAnswered() async throws {
        let conversations = ChatDemo.conversations(screen: "C3")
        let chat = conversations.session(for: ChatConversationKey(host: ChatDemo.host, node: "tmux:s:$0:%0"))
        try await TestSupport.eventually(diagnostic: Self.state(chat)) { chat.transcript.rows.count > 1 && chat.phase == .verified }
        XCTAssertTrue(chat.openSide(.btw, question: ChatDemo.sideQuestion))
        try await TestSupport.eventually(diagnostic: "failure=\(chat.side?.failure ?? "nil") answer=\(chat.side?.lastAnswer ?? "nil")") {
            chat.side?.lastAnswer?.contains("src/routes/invoices.ts") == true && chat.side?.busy == false
        }
        XCTAssertNil(chat.side?.failure)
    }
}
