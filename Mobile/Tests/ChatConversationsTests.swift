import DispatchCore
import DispatchWire
import Foundation
import Synchronization
import XCTest
@testable import DispatchMobile

/// The Agents list (M3a): rows from topology bindings, urgency, seen markers, mutes and the providers Hosts and Tabs read.
@MainActor
final class ChatConversationsTests: RecordedCase {
    final class Source: ChatConversationSource, @unchecked Sendable {
        private let lock = NSLock()
        private var values: [UInt64: ChatConversationSummary] = [:]
        private(set) var calls = 0
        func set(_ terminal: UInt64, _ summary: ChatConversationSummary) { lock.withLock { values[terminal] = summary } }
        private var failing = false
        private var delay = Duration.zero
        /// Requests fail (nil) until set back.
        func fail(_ on: Bool) { lock.withLock { failing = on } }
        /// Each request takes `delay` to answer.
        func slow(_ delay: Duration) { lock.withLock { self.delay = delay } }
        func summaries(_ terminals: [UInt64], route: UInt64) async -> [UInt64: ChatConversationSummary] {
            lock.withLock { calls += 1; return values.filter { terminals.contains($0.key) } }
        }
        func fetch(_ terminals: [UInt64], route: UInt64) async -> [UInt64: ChatConversationSummary]? {
            let (failing, delay) = lock.withLock { (self.failing, self.delay) }
            if delay > .zero { try? await Task.sleep(for: delay) }
            if failing {
                lock.withLock { calls += 1 }
                return nil
            }
            return await summaries(terminals, route: route)
        }
    }

    private let host = UUID()
    /// The chats bound in the e2e and app tabs' claude panes.
    private static let e2e: UInt32 = 21, app: UInt32 = 22

    /// `offset` renumbers every node as a new helper would (same keys, other ids); `agents`: the chat bound in each pane.
    private func topology(agents: [UInt64: UInt32] = [3: ChatConversationsTests.e2e, 5: ChatConversationsTests.app], offset: Int = 0) throws -> Mux.Tree {
        func id(_ n: UInt16) -> UInt16 { n + UInt16(offset) }
        func pane(_ n: UInt16, _ title: String) -> Api.MuxPane {
            Api.MuxPane(id: id(n), title: title, directory: title == "claude" ? Array("/work/app".utf8) : nil, chat: agents[UInt64(n)],
                        target: "tmux:s:$0:%\(n)")
        }
        let session = Api.MuxSession(id: id(1), name: "app", windows: [
            Api.MuxWindow(id: id(2), name: "e2e", panes: [pane(3, "claude")], target: "tmux:s:$0:@0"),
            Api.MuxWindow(id: id(4), name: "app", panes: [pane(5, "claude"), pane(6, "zsh")], target: "tmux:s:$0:@1"),
        ], target: "tmux:s:$0")
        return Mux.Tree(Api.MuxTree(sessions: [session]), backend: 9)
    }

    private func list(_ source: Source, markers: ChatMarkers = ChatMarkers(store: ChatMarkerMemoryStore())) -> ChatConversations {
        ChatConversations(source: source, markers: markers, outbox: ChatOutbox(store: ChatOutboxMemoryStore()),
                          drafts: ChatDraftRepository(store: ChatDraftMemoryStore()))
    }

    private func snapshot(_ topology: Mux.Tree?, link: HostLinkState = .connected) -> ChatHostSnapshot {
        ChatHostSnapshot(id: host, name: "mba2", link: link, route: link == .connected ? 1 : nil, topology: topology)
    }

    private func fixtureConversations() async throws -> (ChatConversations, UInt64, UInt64, UInt64) {
        let route = try await TestSupport.open().route
        let question = try await TestSupport.claude("Ask a question for the case", route: route)
        let barrier = TestSupport.barrier()
        let running = try await TestSupport.claude(barrier + " Say hello for the case", route: route)
        try await TestSupport.held(barrier)
        let waiting = try XCTUnwrap(question.terminal), busy = try XCTUnwrap(running.terminal)
        let first = max(waiting, busy) + 1
        let shell = first + 3
        let tree = Mux.Tree(Api.MuxTree(sessions: [Api.MuxSession(id: first, name: "app", windows: [
            Api.MuxWindow(id: first + 1, name: "e2e", panes: [
                Api.MuxPane(id: waiting, title: "claude", chat: question.chat, target: "tmux:s:$0:%3"),
            ], target: "tmux:s:$0:@0"),
            Api.MuxWindow(id: first + 2, name: "app", panes: [
                Api.MuxPane(id: busy, title: "claude", chat: running.chat, target: "tmux:s:$0:%5"),
                Api.MuxPane(id: shell, title: "zsh", target: "tmux:s:$0:%6"),
            ], target: "tmux:s:$0:@1"),
        ], target: "tmux:s:$0")]), backend: 9)
        let source = ChatListOperation()
        try await TestSupport.eventually(timeout: .seconds(30)) {
            let found = await source.summaries([UInt64(waiting), UInt64(busy)], route: route)
            return found[UInt64(waiting)]?.attention != nil && found[UInt64(busy)]?.busy == true
        }
        let conversations = ChatConversations(source: source, markers: ChatMarkers(store: ChatMarkerMemoryStore()),
                                              outbox: ChatOutbox(store: ChatOutboxMemoryStore()),
                                              drafts: ChatDraftRepository(store: ChatDraftMemoryStore()))
        conversations.update(ChatHostSnapshot(id: host, name: "mba2", link: .connected, route: route, topology: tree))
        return (conversations, UInt64(waiting), UInt64(busy), UInt64(shell))
    }

    private lazy var now = System.date()
    /// A summary whose newest record is `record` seconds after `now`.
    private func summary(busy: Bool = false, attention: String? = nil, record: Int, finished: Bool = true,
                         preview: String = "Moving the check into a shared middleware.") -> ChatConversationSummary {
        ChatConversationSummary(busy: busy, attention: attention, preview: preview, finished: finished,
                                lastActivity: now.addingTimeInterval(TimeInterval(record)))
    }
    private func milliseconds(_ record: Int) -> Int64 { ChatConversations.milliseconds(now.addingTimeInterval(TimeInterval(record))) }

    /// The Mac's urgency for a row not open on the phone: an open approval (`chat.list` `waiting`) needs you, and
    /// subagents left running after the turn ended do not hold back its unseen result. An unrenamed tab's row takes the
    /// conversation's title, as the Mac's automatic tab names do.
    func testAnOpenApprovalNeedsYouAndLeftoverSubagentsDoNotCountAsWorking() async throws {
        let source = Source()
        var waiting = summary(record: 1)
        waiting.waiting = true
        waiting.title = "Fix the retry loop"
        source.set(3, waiting)
        var subagents = summary(record: 9)
        subagents.subagents = 2
        source.set(5, subagents)
        let markers = ChatMarkers(store: ChatMarkerMemoryStore())
        markers.markSeen(host: host, conversation: ChatConversations.conversation(Self.app), through: milliseconds(1))
        let conversations = list(source, markers: markers)
        conversations.update(snapshot(try topology()))
        try await TestSupport.eventually { conversations.dot(host: host, terminal: 3) != nil && conversations.dot(host: host, terminal: 5) != nil }
        XCTAssertEqual(conversations.conversations.first { $0.terminal == 3 }?.urgency, .waiting)
        XCTAssertEqual(conversations.conversations.first { $0.terminal == 5 }?.urgency, .unread)
        XCTAssertEqual(conversations.needsYouCount, 1)
        XCTAssertEqual(conversations.conversations.first { $0.terminal == 3 }?.name, "Fix the retry loop")
        XCTAssertEqual(conversations.conversations.first { $0.terminal == 5 }?.name, "app")
    }

    /// The Agents rows come from one chat list per refresh: no per-conversation reads (upstream
    /// testAHelperWithTheChatListFeatureAnswersInOneRequest, on real Claude conversations: one waiting on a question,
    /// one working).
    func testAHelperWithTheChatListFeatureAnswersInOneRequest() async throws {
        let (conversations, waiting, busy, _) = try await fixtureConversations()
        try await TestSupport.eventually { conversations.dot(host: host, terminal: busy) == .working }
        let start = AppHelper.asked.withLock { $0.count }
        await conversations.refresh(host: host)
        XCTAssertEqual(conversations.dot(host: host, terminal: busy), .working)
        XCTAssertEqual(conversations.dot(host: host, terminal: waiting), .unread)
        XCTAssertNotNil(conversations.conversations.first { $0.terminal == waiting }?.summary.attention, "its question, from the same list")
        let asked = AppHelper.asked.withLock { Array($0.dropFirst(start)) }.map(\.command)
        XCTAssertEqual(asked.filter { if case .chat(.open(let params)) = $0, case .list = params.key { true } else { false } }.count, 1)
        XCTAssertFalse(asked.contains { if case .chat(.open(let params)) = $0, case .chat = params.key { true } else { false } },
                       "No per-conversation reads")
        XCTAssertFalse(asked.contains { if case .chat(.get) = $0 { true } else { false } }, "No per-conversation probes")
    }

    /// New chat keeps its space by key across a reconnect that renumbers every node, and starts in it by the id on the
    /// current connection (upstream testNewChatStartsInItsSpaceByKeyAfterARenumbering; the create itself is
    /// NewChatSheet's `MobileParts.create`, run against the real helper by the New chat tests).
    func testNewChatStartsInItsSpaceByKeyAfterARenumbering() throws {
        let conversations = list(Source())
        conversations.update(snapshot(try topology()))
        let space = try XCTUnwrap(conversations.spaces.first)
        XCTAssertEqual(space.key, "tmux:s:$0")
        XCTAssertEqual(conversations.node(of: space), 1)
        conversations.update(snapshot(try topology(offset: 10)))
        XCTAssertEqual(conversations.spaces, [space], "the same choice across the reconnect")
        XCTAssertEqual(conversations.node(of: space), 11, "the space's id on this connection")
    }

    func testRowsComeFromAgentBoundTerminalsWithTheirUrgency() async throws {
        let (conversations, waiting, busy, shell) = try await fixtureConversations()
        try await TestSupport.eventually { conversations.conversations.count == 2 && conversations.dot(host: host, terminal: busy) != nil }
        XCTAssertEqual(Set(conversations.conversations.map(\.name)), ["e2e", "app"], "Rows are named by their tab")
        XCTAssertEqual(conversations.conversations.first?.space, "app")
        XCTAssertEqual(conversations.dot(host: host, terminal: waiting), .unread)
        XCTAssertEqual(conversations.dot(host: host, terminal: busy), .working)
        XCTAssertNil(conversations.dot(host: host, terminal: shell), "A shell is no conversation")
        XCTAssertEqual(conversations.dot(host: host), .unread, "A host shows its most urgent conversation")
        XCTAssertEqual(conversations.needsYouCount, 1)
        XCTAssertNil(conversations.dot(host: UUID()))
    }

    func testAResultIsUnreadUntilSeenAndTheFirstSightIsTheBaseline() async throws {
        let source = Source(), markers = ChatMarkers(store: ChatMarkerMemoryStore())
        source.set(3, summary(record: 1))
        let conversations = list(source, markers: markers)
        conversations.update(snapshot(try topology(agents: [3: Self.e2e])))
        try await TestSupport.eventually { source.calls == 1 && conversations.conversations.first?.summary.preview != nil }
        XCTAssertNil(conversations.dot(host: host, terminal: 3), "What a conversation already held when first seen is not news")
        // A new result arrives while the phone is elsewhere.
        source.set(3, summary(record: 2))
        await conversations.refresh(host: host)
        XCTAssertEqual(conversations.dot(host: host, terminal: 3), .unread)
        XCTAssertTrue(conversations.conversations[0].unread)
        // Still working on it: amber wins until the turn ends.
        source.set(3, summary(busy: true, record: 3, finished: false))
        await conversations.refresh(host: host)
        XCTAssertEqual(conversations.dot(host: host, terminal: 3), .working)
        source.set(3, summary(record: 3))
        await conversations.refresh(host: host)
        XCTAssertEqual(conversations.dot(host: host, terminal: 3), .unread)
        markers.markSeen(host: host, conversation: ChatConversations.conversation(Self.e2e), through: milliseconds(3))
        await conversations.refresh(host: host)
        XCTAssertNil(conversations.dot(host: host, terminal: 3))
        XCTAssertEqual(ChatMarkers(store: markersStore(markers)).seen(host: host, conversation: ChatConversations.conversation(Self.e2e)), milliseconds(3), "Seen markers persist")
    }

    private func markersStore(_ markers: ChatMarkers) -> ChatMarkerMemoryStore {
        let store = ChatMarkerMemoryStore()
        store.document = markers.document
        return store
    }

    func testMutingKeepsOnlyNeedsYouAndTheUnreadFilterKeepsRowsWithADot() async throws {
        let (conversations, waiting, busy, _) = try await fixtureConversations()
        try await TestSupport.eventually { conversations.dot(host: host, terminal: busy) == .working }
        for row in conversations.conversations { conversations.setMuted(true, row) }
        XCTAssertEqual(conversations.dot(host: host, terminal: waiting), .unread, "An agent blocked on the user stays visible")
        XCTAssertNil(conversations.dot(host: host, terminal: busy))
        XCTAssertTrue(conversations.conversations.allSatisfy(\.muted))
        conversations.filter = .unread
        XCTAssertEqual(conversations.visible.map(\.terminal), [waiting])
        conversations.setMuted(false, conversations.conversations.first { $0.terminal == busy }!)
        XCTAssertEqual(conversations.visible.map(\.terminal), [waiting], "Working is not unread")
        conversations.filter = .needsYou
        XCTAssertEqual(conversations.visible.map(\.terminal), [waiting])
        conversations.filter = .all
        XCTAssertEqual(Set(conversations.visible.map(\.terminal)), [waiting, busy])
    }

    /// An older `chat-markers.json` without mutes (or with a key this build does not know) keeps its seen markers.
    // MARK: Freshness (docs/ios.md, Agents)

    /// Pull to refresh, the foreground and the timer read the rows again (`refreshAll`); a request that fails keeps the
    /// rows as they were, stale, never live with old data.
    func testRowsAreReadAgainAndAFailedReadLeavesThemStale() async throws {
        let source = Source()
        source.set(3, summary(busy: true, record: 1, finished: false))
        let conversations = list(source)
        conversations.update(snapshot(try topology(agents: [3: Self.e2e])))
        try await TestSupport.eventually { conversations.dot(host: self.host, terminal: 3) == .working }
        XCTAssertFalse(conversations.conversations[0].stale)
        source.set(3, summary(record: 2))
        await conversations.refreshAll()
        XCTAssertEqual(conversations.dot(host: host, terminal: 3), .unread, "The finished turn shows without opening the thread")
        source.fail(true)
        conversations.update(snapshot(try topology(agents: [3: Self.e2e]), link: .reconnecting(attempt: 1, since: now)))
        XCTAssertTrue(conversations.conversations[0].stale)
        // A new connection (another route) whose first read fails: still the previous connection's rows, stale.
        conversations.update(ChatHostSnapshot(id: host, name: "mba2", link: .connected, route: 2,
                                              topology: try topology(agents: [3: Self.e2e])))
        try await TestSupport.eventually { source.calls >= 3 }
        XCTAssertTrue(conversations.conversations[0].stale, "Rows stay stale until a read over this connection answers")
        source.fail(false)
        await conversations.refreshAll()
        XCTAssertFalse(conversations.conversations[0].stale)
    }

    /// A refresh asked while one is on its way runs again when it ends, instead of being dropped.
    func testARefreshAskedDuringAReadRunsAgain() async throws {
        let source = Source()
        source.set(3, summary(record: 1))
        let conversations = list(source)
        conversations.update(snapshot(try topology(agents: [3: Self.e2e])))
        try await TestSupport.eventually { source.calls == 1 }
        source.slow(.milliseconds(300))
        source.set(3, summary(record: 2))
        let host = host
        let first = Task { await conversations.refresh(host: host) }
        try await Task.sleep(for: .milliseconds(50))
        source.set(3, summary(record: 3))
        await conversations.refresh(host: host)
        await first.value
        XCTAssertEqual(source.calls, 3)
        XCTAssertEqual(conversations.conversations[0].summary.lastActivity, now.addingTimeInterval(3))
    }

    /// A state the helper could not read (`state_error`) keeps the row's state; a read without a message keeps its
    /// message and time; Claude waiting at a prompt in its terminal (`activity` "waiting") needs the user.
    func testAPartialReadKeepsWhatTheRowHadAndAWaitingAgentNeedsYou() throws {
        let previous = summary(busy: true, record: 5, finished: false)
        let unknown = Api.ChatRow(terminal: 3, preview: "Later text", timeMs: milliseconds(6), stateError: "registry changed").summary
        XCTAssertTrue(unknown.partial)
        let merged = unknown.merged(over: previous)
        XCTAssertTrue(merged.busy, "Not turned idle (and so unread) by a state it could not read")
        XCTAssertEqual(merged.preview, "Later text")
        let empty = Api.ChatRow(terminal: 3, historyError: "changed").summary
        let kept = empty.merged(over: summary(record: 4))
        XCTAssertEqual(kept.preview, "Moving the check into a shared middleware.")
        XCTAssertEqual(kept.lastActivity, now.addingTimeInterval(4))
        let blocked = Api.ChatRow(terminal: 3, busy: true, preview: "Run it?", timeMs: milliseconds(7), activity: "waiting",
                                  replyMs: milliseconds(6)).summary
        XCTAssertTrue(blocked.needsYou)
        XCTAssertFalse(blocked.busy)
        XCTAssertEqual(blocked.replied.map(ChatConversations.milliseconds), milliseconds(6))
    }

    /// A conversation first seen now whose newest message came after the phone last heard from the host is unread (it
    /// arrived while the phone was away); one that had said nothing yet makes its first result unread.
    func testResultsWhileAwayAndFirstResultsAreUnread() async throws {
        let source = Source()
        source.set(3, summary(record: 10))
        source.set(5, summary(record: -10))
        let conversations = list(source)
        conversations.restore(host: host, summaries: [:], heard: now)
        conversations.update(snapshot(try topology()))
        try await TestSupport.eventually { conversations.conversations.count == 2 && !conversations.conversations[0].stale }
        XCTAssertEqual(conversations.dot(host: host, terminal: 3), .unread, "Written after the phone last heard from the host")
        XCTAssertNil(conversations.dot(host: host, terminal: 5), "Older than that: the baseline")

        let fresh = Source()
        fresh.set(3, ChatConversationSummary(busy: true))
        let later = list(fresh)
        later.update(snapshot(try topology(agents: [3: 31])))
        try await TestSupport.eventually { fresh.calls == 1 }
        fresh.set(3, summary(record: 1))
        await later.refresh(host: host)
        XCTAssertEqual(later.dot(host: host, terminal: 3), .unread, "A new conversation's first result is news")
    }

    /// A busy row with no open thread says what the agent wrote in this turn (`workingNote`): the host's newest message
    /// once it is newer than the turn's start as the list saw it, never the previous turn's answer; the time counts
    /// from that start only when the list saw the row idle first.
    func testABusyRowsNoteIsWhatItWroteInThisTurn() async throws {
        let source = Source()
        source.set(3, summary(record: 1, preview: "Done: the guard is in."))
        let conversations = list(source)
        conversations.update(snapshot(try topology(agents: [3: Self.e2e])))
        try await TestSupport.eventually { conversations.conversations.first.map { !$0.stale } == true }
        XCTAssertNil(conversations.conversations[0].workingNote)

        // The next turn begins: the newest record is the prompt; the preview is still the last turn's answer.
        var begun = summary(busy: true, record: 5, finished: false, preview: "Done: the guard is in.")
        begun.reply = now.addingTimeInterval(1)
        source.set(3, begun)
        await conversations.refresh(host: host)
        var row = try XCTUnwrap(conversations.conversations.first)
        XCTAssertNil(row.workingNote, "the previous turn's answer is no progress")
        XCTAssertEqual(row.workingSince, now.addingTimeInterval(5), "seen idle first: the turn's start")
        XCTAssertEqual(MobileComposition.status(row, session: nil, detail: false), TabsStatus(text: "working", since: now.addingTimeInterval(5)))

        // It writes: a message newer than the start.
        var wrote = summary(busy: true, record: 9, finished: false, preview: "**Tests pass**, now updating the docs.\n\nMore.")
        wrote.reply = now.addingTimeInterval(8)
        source.set(3, wrote)
        await conversations.refresh(host: host)
        row = try XCTUnwrap(conversations.conversations.first)
        XCTAssertEqual(row.workingNote, "Tests pass, now updating the docs.", "its first line")
        XCTAssertEqual(MobileComposition.status(row, session: nil, detail: false)?.note, row.workingNote)

        // A row first seen busy: no start to count from, and only what it writes after it was seen.
        let fresh = Source()
        var busy = summary(busy: true, record: 4, finished: false, preview: "Old answer")
        busy.reply = now.addingTimeInterval(2)
        fresh.set(5, busy)
        let other = list(fresh)
        other.update(snapshot(try topology(agents: [5: Self.app])))
        try await TestSupport.eventually { other.conversations.first.map { !$0.stale } == true }
        XCTAssertNil(other.conversations[0].workingSince)
        XCTAssertNil(other.conversations[0].workingNote)
    }

    /// An agent that has written nothing yet sorts by when it appeared: at the top, not under every other row.
    func testANewAgentWithNothingWrittenSortsByWhenItAppeared() async throws {
        let source = Source()
        source.set(3, summary(record: -3600))
        let conversations = list(source)
        conversations.update(snapshot(try topology(agents: [3: Self.e2e])))
        try await TestSupport.eventually { conversations.conversations.first?.summary.lastActivity != nil }
        conversations.update(snapshot(try topology()))
        try await TestSupport.eventually { conversations.conversations.count == 2 }
        XCTAssertEqual(conversations.conversations.map(\.terminal), [5, 3])
    }

    /// Threads not on screen beyond the last few shown give their sessions up; their rows read `chat.list` again.
    func testThreadsNoLongerShownReleaseTheirSessions() async throws {
        let source = Source()
        source.set(3, summary(record: 1))
        // The real helper's route: the session's `chat.open` of a chat it does not have is refused, which ends nothing here.
        let route = try await TestSupport.open().route
        let conversations = list(source)
        conversations.keptSessions = 0
        conversations.update(ChatHostSnapshot(id: host, name: "mba2", link: .connected, route: route, topology: try topology(agents: [3: Self.e2e])))
        try await TestSupport.eventually { source.calls == 1 }
        let key = ChatConversationKey(host: host, node: "tmux:s:$0:%3")
        _ = conversations.session(for: key)
        conversations.shown(key)
        conversations.hidden(key)
        XCTAssertNil(conversations.sessions[key])
        try await TestSupport.eventually { source.calls >= 2 }
    }

    /// A host whose helper pushes its list is not read for its rows: the push is their first read. A thread released
    /// before any list was pushed over the connection still reads its row (its subscription may be down); one released
    /// after a push takes the pushed row, read nowhere.
    func testAPushingHostsReleasedThreadReadsItsRowUntilAListIsPushed() async throws {
        let source = Source()
        source.set(3, summary(record: 1))
        let route = try await TestSupport.open().route
        let conversations = list(source)
        conversations.keptSessions = 0
        conversations.update(ChatHostSnapshot(id: host, name: "mba2", link: .connected, route: route,
                                              topology: try topology(agents: [3: Self.e2e]), pushesList: true))
        let key = ChatConversationKey(host: host, node: "tmux:s:$0:%3")
        func showAndRelease() {
            _ = conversations.session(for: key)
            conversations.shown(key)
            conversations.hidden(key)
        }
        showAndRelease()
        XCTAssertNil(conversations.sessions[key])
        try await TestSupport.eventually { source.calls == 1 }
        conversations.receive(host: host, route: route, list: Api.ChatList(chats: [
            Api.ChatRow(chat: Self.e2e, terminal: 3, harness: "claude", busy: true, preview: "Reading the routes.", timeMs: milliseconds(2)),
        ]))
        XCTAssertEqual(conversations.conversation(key)?.summary.busy, true, "the pushed row")
        showAndRelease()
        XCTAssertNil(conversations.sessions[key])
        await mainQueueTurn()
        XCTAssertEqual(source.calls, 1, "a list was pushed: nothing read")
        XCTAssertEqual(conversations.conversation(key)?.summary.busy, true)
    }

    func testMarkersOfAnOlderShapeKeepWhatTheyHave() throws {
        let file = Data(#"{"version":2,"seen":{"h:c":1700000000000,"h:bad":"x"},"extra":true}"#.utf8)
        let document = try JSONDecoder().decode(ChatMarkers.Document.self, from: file)
        XCTAssertEqual(document.seen, ["h:c": 1_700_000_000_000], "the unreadable entry alone is left out")
        XCTAssertEqual(document.muted, [])
        XCTAssertEqual(document.version, 2)
        let store = ChatMarkerMemoryStore()
        store.document = document
        XCTAssertEqual(ChatMarkers(store: store).document.seen["h:c"], 1_700_000_000_000)
    }

    /// An older `chat-models.json` (no last agent, an agent without menus, a choice without a label, a last model and
    /// effort) keeps its menus; the last model goes (a new chat starts on the agent's own default).
    func testModelMemoryOfAnOlderShapeKeepsItsChoices() throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("models-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: folder) } }
        let url = folder.appendingPathComponent("chat-models.json")
        try Data(#"{"agents":{"claude":{"model":"opus","efforts":{"opus":[{"id":"high"}]}},"codex":{"models":[{"id":"gpt"},{"label":"no id"}]}}}"#.utf8)
            .write(to: url)
        let memory = ChatModelMemory(store: try SQLiteKeyValueStore.inMemory(disposable: true), legacyURL: url)
        XCTAssertNil(memory.lastAgent)
        XCTAssertEqual(memory.agent("claude").efforts["opus"], [.init(id: "high", label: "high")])
        XCTAssertEqual(memory.agent("codex").models, [.init(id: "gpt", label: "gpt")], "the choice without an id alone goes")
    }

    /// Picking another model keeps the previous model's efforts on screen, not choosable, and Done waits, until the new
    /// model's efforts load.
    func testEffortsBelongToTheirModelWhileAnotherLoads() {
        let high = AgentModelMenu.Choice(number: 1, name: "high", detail: "", current: true, isDefault: true)
        var efforts = ChatEffortChoices()
        XCTAssertTrue(efforts.loading(for: "opus"), "before the first load")
        XCTAssertTrue(efforts.shown(for: "opus"), "a loading state, not nothing")
        XCTAssertFalse(efforts.shown(for: nil))
        efforts = ChatEffortChoices(choices: [high], model: "opus")
        XCTAssertFalse(efforts.loading(for: "opus"))
        XCTAssertTrue(efforts.loading(for: "sonnet"), "opus's efforts stay shown while sonnet's load")
        XCTAssertTrue(efforts.shown(for: "sonnet"))
        efforts = ChatEffortChoices(choices: [], model: "haiku")
        XCTAssertFalse(efforts.shown(for: "haiku"), "a model without efforts has no section")
    }

    /// The model sheet opens on the lists last seen for the agent: remembered choices read back as the menus' rows, and
    /// the agent's reported model finds its row among them.
    func testTheModelSheetOpensOnTheRememberedLists() {
        let memory = ChatModelMemory()
        memory.remember(agent: "claude", models: [
            AgentModelMenu.Choice(number: 1, name: "Opus 5.5", detail: "", current: true, isDefault: true),
            AgentModelMenu.Choice(number: 2, name: "Sonnet 5.5", detail: "Sonnet 5.5 · fast", current: false, isDefault: false),
        ])
        let rows = ChatSettingsSheet.choices(memory.agent("claude").models)
        XCTAssertEqual(rows.map(\.name), ["Opus 5.5", "Sonnet 5.5"])
        XCTAssertEqual(rows.map(\.detail), ["", "Sonnet 5.5 · fast"])
        XCTAssertEqual(AgentModelMenu.row(for: "claude-opus-5-5", in: rows)?.name, "Opus 5.5")
        XCTAssertTrue(ChatSettingsSheet.choices(memory.agent("codex").models).isEmpty, "nothing seen: the spinner")
    }

    func testTimeLabelsFollowMessages() {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "UTC")!
        let now = Date(timeIntervalSince1970: 946_719_000) // 2000-01-01 09:30 UTC, a Saturday
        // M3a's rows write times as Spaces' do (`TabsTime`).
        XCTAssertEqual(TabsTime.label(now.addingTimeInterval(-20), now: now, calendar: calendar), "now")
        XCTAssertEqual(TabsTime.label(now.addingTimeInterval(-24 * 3600), now: now, calendar: calendar), "Yesterday")
        XCTAssertFalse(TabsTime.label(now.addingTimeInterval(-3600), now: now, calendar: calendar)?.isEmpty ?? true)
        XCTAssertNotEqual(TabsTime.label(now.addingTimeInterval(-5 * 24 * 3600), now: now, calendar: calendar), "Yesterday")
    }

    func testPreviewsCollapseToOneParagraph() {
        XCTAssertEqual(ChatConversationSummary.preview("Done.\n\n```swift\nlet a = 1\n```\nTests   green."),
                       "Done. Tests green.", "Code is left out of a line that says something else")
        XCTAssertEqual(ChatConversationSummary.preview("```sh\ncargo test\n```"), "cargo test", "Unless the code is all there is")
    }

    /// Previews read as text: the Agents rows and Spaces lines showed `**bold**`, backticks and a table's pipes as typed.
    func testPreviewsDropTheirMarkdown() {
        XCTAssertEqual(ChatConversationSummary.preview("Done. Retries are keyed on the Stripe **event id**, see `idempotency_keys`."),
                       "Done. Retries are keyed on the Stripe event id, see idempotency_keys.")
        XCTAssertEqual(ChatConversationSummary.preview("## Plan\n- Add a **theme** column\n1. Read [the docs](https://example.com)\n> Quoted"),
                       "Plan Add a theme column Read the docs Quoted")
        XCTAssertEqual(ChatConversationSummary.preview("**run-0412 vs run-0411**\n\n| suite | metric |\n|---|---|\n| held-out | `val_loss` |"),
                       "run-0412 vs run-0411 suite · metric held-out · val_loss")
        XCTAssertEqual(ChatConversationSummary.preview("snake_case_names and a_b stay"), "snake_case_names and a_b stay",
                       "Intraword underscores are not emphasis")
    }

    // MARK: Opening ahead of the thread (0.1.9's warm sessions and kept transcripts, on the real helper)

    private func k3(_ host: UUID) -> ChatConversationKey { ChatConversationKey(host: host, node: "tmux:s:$0:%3") }
    private func k5(_ host: UUID) -> ChatConversationKey { ChatConversationKey(host: host, node: "tmux:s:$0:%5") }

    /// Two real Claude conversations on the fixture's host, bound in the fixture topology's e2e (k3) and app (k5) panes
    /// by their real terminals and chats: every `chat.open` of the list goes to the real helper, which answers with what
    /// each conversation wrote (the prompt and the fixture's reply).
    private struct Live {
        let route: UInt64
        let terminals: [UInt64: UInt64]
        let chats: [UInt64: UInt32]
        let conversations: [UInt64: String]
        /// The topology, `bound` replacing the chat a pane binds (nil: none named there).
        func tree(_ bound: [UInt64: UInt32?] = [:]) -> Mux.Tree {
            let first = UInt16(terminals.values.max() ?? 0) + 1
            func pane(_ n: UInt64) -> Api.MuxPane {
                Api.MuxPane(id: UInt16(terminals[n] ?? 0), title: "claude", chat: bound.keys.contains(n) ? bound[n] ?? nil : chats[n],
                            target: "tmux:s:$0:%\(n)")
            }
            return Mux.Tree(Api.MuxTree(sessions: [Api.MuxSession(id: first, name: "app", windows: [
                Api.MuxWindow(id: first + 1, name: "e2e", panes: [pane(3)], target: "tmux:s:$0:@0"),
                Api.MuxWindow(id: first + 2, name: "app", panes: [pane(5)], target: "tmux:s:$0:@1"),
            ], target: "tmux:s:$0")]), backend: 9)
        }
    }

    private func live() async throws -> Live {
        let route = try await TestSupport.open().route
        var terminals: [UInt64: UInt64] = [:], chats: [UInt64: UInt32] = [:], conversations: [UInt64: String] = [:]
        for n: UInt64 in [3, 5] {
            let (row, conversation) = try await claudeConversation("Say hello for pane \(n)", route: route)
            terminals[n] = UInt64(try XCTUnwrap(row.terminal))
            chats[n] = row.chat
            conversations[n] = conversation
        }
        return Live(route: route, terminals: terminals, chats: chats, conversations: conversations)
    }

    private func snapshot(_ live: Live, _ tree: Mux.Tree? = nil, link: HostLinkState = .connected, route: UInt64? = nil) -> ChatHostSnapshot {
        ChatHostSnapshot(id: host, name: "mba2", link: link, route: link == .connected ? route ?? live.route : nil, topology: tree ?? live.tree())
    }

    /// A list over the real helper, terminals counted as attached once retained.
    private func opening(_ source: Source = Source(), presence: ChatTerminalPresenceStub = ChatTerminalPresenceStub(),
                         markers: ChatMarkers = ChatMarkers(store: ChatMarkerMemoryStore()),
                         outbox: ChatOutbox = ChatOutbox(store: ChatOutboxMemoryStore())) -> ChatConversations {
        ChatConversations(source: source, presence: presence, markers: markers, outbox: outbox,
                          drafts: ChatDraftRepository(store: ChatDraftMemoryStore()))
    }

    /// The objects `chat`'s `chat.open`s opened on `route` since `start`, in order: its subscriptions.
    private func opens(_ chat: UInt32?, route: UInt64, since start: Int) -> [UInt32] {
        AppHelper.asked.withLock { $0.dropFirst(start).compactMap { ask in
            guard ask.route == route, case .chat(.open(let params)) = ask.command, case .chat(let key) = params.key,
                  key.chat == chat else { return nil }
            return params.object
        } }
    }

    /// The `count`th subscription of `chat`, once it is on its way.
    private func subscription(_ chat: UInt32?, route: UInt64, since start: Int, count: Int = 1) async throws -> UInt32 {
        try await TestSupport.eventually(timeout: .seconds(30)) { self.opens(chat, route: route, since: start).count >= count }
        return opens(chat, route: route, since: start)[count - 1]
    }

    /// The subscription was closed (its `chat.close`).
    private func closed(_ object: UInt32, route: UInt64) -> Bool {
        AppHelper.asked.withLock { $0.contains { ask in
            guard ask.route == route, case .chat(.close(let params)) = ask.command else { return false }
            return params.object == object
        } }
    }

    private var asked: Int { AppHelper.asked.withLock { $0.count } }

    /// A shown thread let go keeps what it read; the conversation's next session shows it before its `chat.open`
    /// answers. A kept transcript of a conversation the pane no longer runs (/clear, a new agent) is dropped instead.
    func testAReleasedThreadsTranscriptOpensItsNextSessionAtOnce() async throws {
        let live = try await live()
        let conversations = opening()
        conversations.keptSessions = 0
        let start = asked
        conversations.update(snapshot(live))
        let key = k3(host)
        let first = conversations.session(for: key)
        try await TestSupport.eventually(timeout: .seconds(30)) {
            first.phase == .verified && !first.loadingHistory && first.transcript.rows.count == 2
        }
        let rows = first.transcript.rows
        let one = try await subscription(live.chats[3], route: live.route, since: start)
        conversations.shown(key)
        conversations.hidden(key)
        XCTAssertNil(conversations.sessions[key])
        XCTAssertEqual(conversations.transcripts.keys, [key])
        try await TestSupport.eventually { self.closed(one, route: live.route) }

        let next = conversations.session(for: key)
        XCTAssertFalse(next === first)
        XCTAssertEqual(next.transcript.rows.map(\.id), rows.map(\.id), "its first frame")
        XCTAssertTrue(next.seeded)
        XCTAssertTrue(conversations.transcripts.keys.isEmpty, "the session holds it now")
        _ = try await subscription(live.chats[3], route: live.route, since: start, count: 2)
        try await TestSupport.eventually(timeout: .seconds(30)) { next.phase == .verified && !next.seeded }
        XCTAssertEqual(next.transcript.rows.map(\.id), rows.map(\.id))

        conversations.shown(key)
        conversations.hidden(key)
        XCTAssertEqual(conversations.transcripts.keys, [key])
        conversations.update(snapshot(live, live.tree([3: live.chats[5]])))
        let cleared = conversations.session(for: key)
        XCTAssertTrue(cleared.transcript.isEmpty, "another conversation's rows never show")
        XCTAssertFalse(cleared.seeded)
        XCTAssertTrue(conversations.transcripts.keys.isEmpty, "and are not kept")
    }

    /// Kept transcripts are bounded by their estimated bytes, the least recently kept going first; one larger than the
    /// whole store is not kept; a host's go with it.
    func testKeptTranscriptsAreBoundedByBytesOldestFirst() throws {
        let store = ChatTranscriptStore(limit: 1_000)
        let other = UUID()
        func kept(_ bytes: Int) -> MobileChatSession.Kept {
            .init(transcript: MobileTranscript(), conversation: "conv", earlier: nil, readingPosition: nil, bytes: bytes)
        }
        let a = ChatConversationKey(host: host, node: "a"), b = ChatConversationKey(host: host, node: "b")
        let c = ChatConversationKey(host: other, node: "c"), d = ChatConversationKey(host: host, node: "d")
        store.keep(kept(400), for: a)
        store.keep(kept(400), for: b)
        XCTAssertEqual(store.bytes, 800)
        store.keep(kept(400), for: c)
        XCTAssertEqual(store.keys, [b, c], "the oldest went")
        XCTAssertEqual(store.bytes, 800)
        store.keep(kept(300), for: b)
        store.keep(kept(400), for: a)
        XCTAssertEqual(store.keys, [b, a], "b kept again is newer than c")
        XCTAssertEqual(store.bytes, 700)
        store.keep(kept(1_001), for: d)
        XCTAssertEqual(store.keys, [b, a], "too large for the store")
        XCTAssertNotNil(store.take(b))
        XCTAssertNil(store.take(b), "taken out")
        XCTAssertEqual(store.bytes, 400)
        store.keep(kept(100), for: c)
        store.remove(host: host)
        XCTAssertEqual(store.keys, [c], "another host's stays")
        store.removeAll()
        XCTAssertEqual(store.bytes, 0)

        // The estimate follows what the transcript holds: each text about once (an item shares its record's strings).
        var transcript = MobileTranscript()
        let empty = transcript.estimatedBytes
        let record = ChatFixture.record("r", "assistant", turn: "t", text: String(repeating: "x", count: 100_000))
        transcript.apply([try JSONDecoder().decode(HelperChat.Record.self, from: JSONSerialization.data(withJSONObject: record))],
                         historical: true)
        XCTAssertGreaterThan(transcript.estimatedBytes - empty, 100_000)
        XCTAssertLessThan(transcript.estimatedBytes - empty, 200_000)
    }

    /// Removing a host ends its sessions and forgets what they read; another host's kept transcripts stay.
    func testRemovingAHostForgetsItsKeptTranscripts() async throws {
        let live = try await live()
        let conversations = opening()
        conversations.update(snapshot(live))
        let key = k3(host)
        let session = conversations.session(for: key)
        try await TestSupport.eventually(timeout: .seconds(30)) { session.phase == .verified && !session.loadingHistory }
        let elsewhere = ChatConversationKey(host: UUID(), node: "tmux:s:$1:%1")
        conversations.transcripts.keep(try XCTUnwrap(session.kept()), for: elsewhere)
        conversations.remove(host: host)
        XCTAssertNil(conversations.sessions[key])
        XCTAssertEqual(conversations.transcripts.keys, [elsewhere], "the released session's is gone with its host")
    }

    /// The Agents list's first rows open ahead of a tap, in its order and one at a time, without counting as shown: no
    /// terminal attached, the rows stay `chat.list`'s (no state of the session's, no seen marker moved, a new result
    /// still arrives as one, for the banners), and nothing else sees the session.
    func testTheListsFirstRowsWarmOneAtATimeWithoutBeingShown() async throws {
        let live = try await live()
        // The app pane's agent works (its registry says so): what the warm session reads, not what the row shows.
        try await writeTranscript(try XCTUnwrap(live.conversations[5]), ChatThreads.turns(1))
        try await TestSupport.thread(try XCTUnwrap(live.conversations[5]), "busy")
        let three = try XCTUnwrap(live.terminals[3]), five = try XCTUnwrap(live.terminals[5])
        let source = Source()
        source.set(three, summary(record: 1))
        source.set(five, summary(record: 2))
        let presence = ChatTerminalPresenceStub()
        let markers = ChatMarkers(store: ChatMarkerMemoryStore())
        let conversations = opening(source, presence: presence, markers: markers)
        conversations.update(snapshot(live))
        try await TestSupport.eventually {
            conversations.conversation(self.k3(self.host))?.summary.preview != nil
                && conversations.conversation(self.k5(self.host))?.summary.preview != nil
        }
        let seen = markers.document
        var arrivals: [ChatConversationKey] = []
        conversations.arrived = { _, current in if let current { arrivals.append(current.key) } }

        let start = asked
        conversations.agentsListShown([k5(host), k3(host)])
        // Opening is decided in the call: the second row has no session while the first is opening.
        XCTAssertEqual(Set(conversations.warm.keys), [k5(host)], "one at a time, the list's first first")
        XCTAssertEqual(conversations.warm[k5(host)]?.phase, .opening)
        XCTAssertNil(conversations.warm[k3(host)])
        _ = try await subscription(live.chats[5], route: live.route, since: start)
        _ = try await subscription(live.chats[3], route: live.route, since: start)
        XCTAssertEqual(conversations.warm[k5(host)]?.phase, .verified, "the second opened once the first was open")
        try await TestSupport.eventually(timeout: .seconds(30)) {
            conversations.warm.values.allSatisfy { $0.phase == .verified } && conversations.warm.count == 2
        }
        try await TestSupport.eventually(timeout: .seconds(30)) { conversations.warm[self.k5(self.host)]?.busy == true }

        XCTAssertTrue(conversations.sessions.isEmpty, "no one else sees them")
        XCTAssertTrue(presence.retained.isEmpty, "no terminal attached")
        await conversations.refresh(host: host)
        conversations.rebuild()
        XCTAssertEqual(conversations.conversation(k5(host))?.summary.busy, false, "the row is chat.list's, not the session's")
        XCTAssertNotEqual(conversations.dot(k5(host)), .working)
        XCTAssertEqual(markers.document, seen, "nothing marked seen")
        source.set(five, summary(record: 9))
        await conversations.refresh(host: host)
        XCTAssertEqual(arrivals, [k5(host)], "a new result still arrives (its banner)")
        XCTAssertTrue(conversations.conversation(k5(host))?.unread == true)
    }

    /// A warm session outlives its row's place among the first rows, or the list on screen, by `prewarmLinger`, then
    /// goes as any session does (what it read kept); in the background it goes at once, and comes back seeded.
    func testWarmSessionsFollowTheListAndGoAfterItLeaves() async throws {
        let live = try await live()
        let (c3, c5, route) = (live.chats[3], live.chats[5], live.route)
        let conversations = opening()
        let clock = LifecycleClock()
        conversations.now = { clock.now }
        let start = asked
        conversations.update(snapshot(live))
        conversations.agentsListShown([k5(host)])
        let five = try await subscription(c5, route: route, since: start)
        try await TestSupport.eventually(timeout: .seconds(30)) { conversations.warm[self.k5(self.host)]?.phase == .verified }

        conversations.agentsListShown([k3(host)])
        XCTAssertNotNil(conversations.warm[k5(host)], "cooling, not gone")
        _ = try await subscription(c3, route: route, since: start)
        try await TestSupport.eventually(timeout: .seconds(30)) { conversations.warm[self.k3(self.host)]?.phase == .verified }
        clock.advance(by: 9)
        conversations.tick()
        XCTAssertNotNil(conversations.warm[k5(host)], "9 s: still cooling")
        clock.advance(by: 2)
        conversations.tick()
        XCTAssertNil(conversations.warm[k5(host)], "past the linger")
        try await TestSupport.eventually { self.closed(five, route: route) }
        XCTAssertTrue(conversations.transcripts.keys.contains(k5(host)), "what it read is kept")
        XCTAssertEqual(conversations.warm[k3(host)]?.phase, .verified)

        // The released row comes back seeded from what it read; the other, back among the first rows before its linger
        // ended, stays warm: nothing opens it again.
        conversations.agentsListShown([k5(host)])
        conversations.agentsListShown([k3(host), k5(host)])
        try await TestSupport.eventually { conversations.warm[self.k5(self.host)] != nil }
        XCTAssertTrue(conversations.warm[k5(host)]?.seeded == true, "seeded from what it read")
        XCTAssertEqual(opens(c3, route: route, since: start).count, 1)
        _ = try await subscription(c5, route: route, since: start, count: 2)
        try await TestSupport.eventually(timeout: .seconds(30)) { conversations.warm.values.allSatisfy { $0.phase == .verified } }
        let opened = opens(c3, route: route, since: start).count

        conversations.agentsListHidden()
        clock.advance(by: 5)
        conversations.tick()
        XCTAssertEqual(conversations.warm.count, 2, "the list left a moment ago")
        clock.advance(by: 6)
        conversations.tick()
        XCTAssertTrue(conversations.warm.isEmpty)

        conversations.agentsListShown([k3(host)])
        try await TestSupport.eventually { conversations.warm[self.k3(self.host)] != nil }
        conversations.foreground = false
        XCTAssertTrue(conversations.warm.isEmpty, "the background lets them go at once")
        conversations.foreground = true
        XCTAssertNotNil(conversations.warm[k3(host)], "back in the foreground with the list still shown")
        try await TestSupport.eventually { self.opens(c3, route: route, since: start).count >= opened + 2 }
    }

    /// Rows on a host not reached, and rows with messages in the device's queue (a warm session would send them), are
    /// not warmed; the host's connection warms its rows.
    func testWarmingSkipsHostsNotReachedAndRowsWithQueuedMessages() async throws {
        let live = try await live()
        let outbox = ChatOutbox(store: ChatOutboxMemoryStore())
        let conversations = opening(outbox: outbox)
        XCTAssertTrue(outbox.add(ChatOutboxItem(key: k3(host), conversation: live.conversations[3], text: "Run the suite")))
        let start = asked
        conversations.update(snapshot(live, link: .reconnecting(attempt: 1, since: Date())))
        conversations.agentsListShown([k3(host), k5(host)])
        XCTAssertTrue(conversations.warm.isEmpty)
        conversations.update(snapshot(live))
        _ = try await subscription(live.chats[5], route: live.route, since: start)
        try await TestSupport.eventually(timeout: .seconds(30)) { conversations.warm[self.k5(self.host)]?.phase == .verified }
        // Its verification asked the queue again, in the same turn: k3 would be warm now.
        XCTAssertNil(conversations.warm[k3(host)], "its queued message waits for its thread")
        XCTAssertTrue(opens(live.chats[3], route: live.route, since: start).isEmpty)
    }

    /// A tap takes the warm session over: verified, its rows in the first frame, its terminal attached and its row
    /// rebuild run as the thread's first frame is committed; the row follows it from then on.
    func testATapTakesOverAWarmSessionAndAttachesItsTerminalAsItShows() async throws {
        let live = try await live()
        let presence = ChatTerminalPresenceStub()
        let conversations = opening(presence: presence)
        let start = asked
        conversations.update(snapshot(live))
        conversations.agentsListShown([k5(host)])
        try await TestSupport.eventually(timeout: .seconds(30)) { conversations.warm[self.k5(self.host)]?.phase == .verified }
        let warm = try XCTUnwrap(conversations.warm[k5(host)])
        try await TestSupport.eventually { !conversations.rebuildPending }
        conversations.opening(k5(host))
        XCTAssertTrue(conversations.sessions[k5(host)] === warm)
        XCTAssertFalse(conversations.rebuildPending, "the row's rebuild waits for the first frame, out of the push")
        XCTAssertTrue(conversations.warm.isEmpty)
        XCTAssertFalse(warm.holding, "verified already: nothing to hold")
        XCTAssertTrue(warm.waitsForFirstFrame, "row rebuild waits for the first frame")
        XCTAssertTrue(presence.retained.isEmpty, "not on screen yet")
        XCTAssertTrue(conversations.session(for: k5(host)) === warm, "the screen's own ask keeps it waiting")
        XCTAssertTrue(warm.waitsForFirstFrame)
        XCTAssertTrue(presence.retained.isEmpty)
        conversations.agentsListHidden()
        conversations.shown(k5(host))
        // Its appearance may come before the push's layout: whatever it scheduled has run now, and rebuild still waits.
        await mainQueueTurn()
        XCTAssertTrue(warm.waitsForFirstFrame, "not inside the push")
        XCTAssertTrue(presence.retained.isEmpty, "not inside the push")
        XCTAssertTrue(conversations.session(for: k5(host)) === warm)
        XCTAssertTrue(warm.waitsForFirstFrame, "nor when the screen asks for its session again")
        XCTAssertTrue(presence.retained.isEmpty, "nor when the screen asks for its session again")
        warm.firstFrameShown()
        XCTAssertFalse(warm.waitsForFirstFrame, "after the first frame")
        XCTAssertEqual(presence.retained[k5(host)], live.terminals[5], "after the first frame")
        XCTAssertTrue(conversations.rebuildPending, "and the row follows it from then")
        XCTAssertTrue(conversations.pending.isEmpty)
        XCTAssertEqual(opens(live.chats[5], route: live.route, since: start).count, 1, "nothing opened again")
    }

    /// The thread the user opened comes first: while it is being pushed or on screen and still opening, the list (an
    /// iPad's sidebar beside it) warms nothing; once it is open, the list's first rows warm.
    func testNothingWarmsWhileTheUsersThreadOpens() async throws {
        let live = try await live()
        let conversations = opening()
        conversations.holdLimit = .seconds(3600)
        let start = asked
        conversations.update(snapshot(live))
        conversations.opening(k3(host))
        conversations.agentsListShown([k3(host), k5(host)])
        XCTAssertTrue(conversations.warm.isEmpty, "the user's thread is opening")
        try await TestSupport.eventually(timeout: .seconds(30)) { (conversations.sessions[self.k3(self.host)]?.heldUpdates ?? 0) >= 1 }
        XCTAssertTrue(conversations.warm.isEmpty, "held for its first frame, still opening")
        conversations.shown(k3(host))
        conversations.sessions[k3(host)]?.firstFrameShown()
        try await TestSupport.eventually { conversations.sessions[self.k3(self.host)]?.phase == .verified }
        _ = try await subscription(live.chats[5], route: live.route, since: start)
        XCTAssertNotNil(conversations.warm[k5(host)])
        XCTAssertNil(conversations.warm[k3(host)], "open already")
    }

    /// A tap's session is kept until its thread shows, and what the helper answers meanwhile waits for the thread's
    /// first frame; a push that never shows it makes it an ordinary session, trimmed as one.
    func testATappedThreadIsKeptUntilShownAndAnAbandonedOneGoes() async throws {
        let live = try await live()
        let conversations = opening()
        conversations.keptSessions = 0
        conversations.holdLimit = .seconds(3600)
        let start = asked
        conversations.update(snapshot(live))
        conversations.opening(k3(host))
        let session = try XCTUnwrap(conversations.sessions[k3(host)])
        XCTAssertTrue(session.holding)
        XCTAssertEqual(session.phase, .opening)
        try await TestSupport.eventually(timeout: .seconds(30)) { session.heldUpdates >= 1 }
        XCTAssertEqual(session.phase, .opening, "held for the first frame")
        conversations.trimSessions()
        XCTAssertTrue(conversations.sessions[k3(host)] === session, "never trimmed before it shows")
        conversations.shown(k3(host))
        // Its appearance can come before its view is in a window: what it scheduled has run, and the hold stands.
        await mainQueueTurn()
        XCTAssertTrue(session.holding, "until the first frame is committed")
        session.firstFrameShown()
        XCTAssertFalse(session.holding)
        XCTAssertEqual(session.phase, .verified)

        conversations.opening(k5(host))
        let abandoned = try XCTUnwrap(conversations.sessions[k5(host)])
        let id = try await subscription(live.chats[5], route: live.route, since: start)
        conversations.abandoned(k5(host))
        XCTAssertNil(conversations.sessions[k5(host)], "trimmed as any session not shown")
        XCTAssertFalse(abandoned.holding)
        try await TestSupport.eventually(timeout: .seconds(30)) { self.closed(id, route: live.route) }
        XCTAssertTrue(conversations.pending.isEmpty)
        XCTAssertNotNil(conversations.sessions[k3(host)], "the shown one stays")
    }

    /// A thread shown without its view entering a window (no first frame reported) still gets its held answers and
    /// its deferred terminal and row rebuild, after `holdLimit` from its showing.
    func testAThreadShownWithoutItsFirstFrameGetsItAfterTheLimit() async throws {
        let live = try await live()
        let presence = ChatTerminalPresenceStub()
        let conversations = opening(presence: presence)
        conversations.holdLimit = .milliseconds(100)
        conversations.update(snapshot(live))
        conversations.agentsListShown([k5(host)])
        try await TestSupport.eventually(timeout: .seconds(30)) { conversations.warm[self.k5(self.host)]?.phase == .verified }
        let warm = try XCTUnwrap(conversations.warm[k5(host)])
        conversations.opening(k5(host))
        conversations.agentsListHidden()
        conversations.shown(k5(host))
        XCTAssertTrue(warm.waitsForFirstFrame)
        XCTAssertTrue(presence.retained.isEmpty)
        try await TestSupport.eventually { !warm.waitsForFirstFrame && presence.retained[self.k5(self.host)] == live.terminals[5] }
    }

    /// A push whose thread never shows (its tab opened on another segment, say) stops protecting its session after
    /// `pendingLimit`: it is trimmed as any other.
    func testAPushWhoseThreadNeverShowsIsLetGoAfterItsLimit() async throws {
        let live = try await live()
        let conversations = opening()
        let clock = LifecycleClock()
        conversations.now = { clock.now }
        let start = asked
        conversations.update(snapshot(live))
        conversations.opening(k3(host))
        let id = try await subscription(live.chats[3], route: live.route, since: start)
        clock.advance(by: 4)
        conversations.tick()
        XCTAssertTrue(conversations.pending.contains(k3(host)), "a push takes well under a second, but 4 s are allowed")
        clock.advance(by: 2)
        conversations.tick()
        XCTAssertTrue(conversations.pending.isEmpty)
        XCTAssertNil(conversations.sessions[k3(host)], "trimmed: never shown")
        try await TestSupport.eventually(timeout: .seconds(30)) { self.closed(id, route: live.route) }
    }

    /// A reconnect (or a pane rebound) while Agents shows does not reopen every warm session at once: they are let go
    /// and warmed again through the queue, one at a time and only once the user's own thread has opened again.
    func testANewConnectionWarmsTheRowsAgainThroughTheQueue() async throws {
        let live = try await live()
        let conversations = opening()
        conversations.update(snapshot(live))
        conversations.agentsListShown([k5(host), k3(host)])
        try await TestSupport.eventually(timeout: .seconds(30)) {
            conversations.warm.count == 2 && conversations.warm.values.allSatisfy { $0.phase == .verified }
        }

        // Another login to the host, its helper held: its answers would come between the steps checked here.
        let other = try await TestSupport.open().route
        try await TestSupport.ask("fixture-helper", text: "pause")
        addTeardownBlock { try await TestSupport.ask("fixture-helper", text: "resume") }
        conversations.update(snapshot(live, route: other))
        XCTAssertEqual(conversations.warm.count, 1, "one opens again, through the queue")
        XCTAssertTrue(conversations.warm.values.allSatisfy { $0.route == other && $0.phase == .opening })
        XCTAssertTrue(conversations.transcripts.keys.contains(k3(host)), "the other waits with what it read")

        // The user's thread first: on screen, it opens again with the next connection, and nothing warms meanwhile.
        conversations.opening(k3(host))
        conversations.shown(k3(host))
        try await TestSupport.eventually { conversations.sessions[self.k3(self.host)]?.phase == .opening }
        let third = try await TestSupport.open().route
        conversations.update(snapshot(live, route: third))
        XCTAssertTrue(conversations.warm.isEmpty, "nothing warms while the user's thread opens")
        XCTAssertEqual(conversations.sessions[k3(host)]?.phase, .opening)
    }

    /// A warm `chat.open` the helper refuses (here: a chat it does not have) is let go and the queue moves on; a tap on
    /// that row opens it afresh instead of showing the old failure.
    func testAFailedWarmOpenIsLetGoAndATapOpensAfresh() async throws {
        let live = try await live()
        let unknown = UInt32.max - 7
        let conversations = opening()
        let start = asked
        conversations.update(snapshot(live, live.tree([5: unknown])))
        conversations.agentsListShown([k5(host), k3(host)])
        try await TestSupport.eventually(timeout: .seconds(30)) {
            conversations.warm[self.k5(self.host)] == nil && conversations.warm[self.k3(self.host)] != nil
        }
        conversations.opening(k5(host))
        let tapped = try XCTUnwrap(conversations.sessions[k5(host)])
        XCTAssertEqual(tapped.phase, .opening, "a fresh open, not the failure")
        _ = try await subscription(unknown, route: live.route, since: start, count: 2)
    }

    /// A warm `chat.open` that never answers (the host's helper held) is let go after `warmOpenLimit`, its row given up
    /// on this connection, and the queue moves on; one tapped after the limit is let go and the tap opens the row afresh.
    func testAWarmOpenThatNeverAnswersIsLetGoAndATapOpensAfresh() async throws {
        let live = try await live()
        let (c3, c5, route) = (live.chats[3], live.chats[5], live.route)
        try await TestSupport.ask("fixture-helper", text: "pause")
        addTeardownBlock { try await TestSupport.ask("fixture-helper", text: "resume") }
        let conversations = opening()
        let clock = LifecycleClock()
        conversations.now = { clock.now }
        let start = asked
        conversations.update(snapshot(live))
        conversations.agentsListShown([k5(host), k3(host)])
        _ = try await subscription(c5, route: route, since: start)
        clock.advance(by: 9)
        conversations.tick()
        XCTAssertNotNil(conversations.warm[k5(host)], "still within the limit")
        XCTAssertNil(conversations.warm[k3(host)])
        clock.advance(by: 2)
        conversations.tick()
        XCTAssertNil(conversations.warm[k5(host)], "unanswered past the limit")
        XCTAssertEqual(conversations.warm[k3(host)]?.phase, .opening, "the queue moved on")
        conversations.agentsListShown([k5(host), k3(host)])
        XCTAssertNil(conversations.warm[k5(host)], "given up on this connection")

        // k3 never answers either; tapped after the limit, the tap opens it afresh.
        _ = try await subscription(c3, route: route, since: start)
        let waiting = try XCTUnwrap(conversations.warm[k3(host)])
        clock.advance(by: 11)
        conversations.opening(k3(host))
        let tapped = try XCTUnwrap(conversations.sessions[k3(host)])
        XCTAssertFalse(tapped === waiting)
        XCTAssertEqual(tapped.phase, .opening)
        _ = try await subscription(c3, route: route, since: start, count: 2)
    }

    /// With history kept, a thread let go is saved on the phone; after a relaunch (a new list, nothing in memory) the chat
    /// opens on it while its host is offline, with when it was saved, and its host's history replaces it when reached;
    /// a removed host's saved chats go.
    func testASavedThreadOpensWhileItsHostIsOffline() async throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent("chat-history-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: directory) }
        let live = try await live()
        let conversations = opening()
        let archive = ChatHistoryArchive(directory: directory)
        conversations.archive = archive
        conversations.keptSessions = 0
        conversations.update(snapshot(live))
        let key = k3(host)
        let first = conversations.session(for: key)
        try await TestSupport.eventually(timeout: .seconds(30)) {
            first.phase == .verified && !first.loadingHistory && !first.transcript.rows.isEmpty
        }
        let rows = first.transcript.rows
        conversations.shown(key)
        conversations.hidden(key)
        await withCheckedContinuation { done in archive.flush { done.resume() } }
        XCTAssertTrue(FileManager.default.fileExists(atPath: archive.file(key).path), "saved as it was let go")

        // A relaunch: a new list, the host offline with its last topology.
        let relaunched = opening()
        let reread = ChatHistoryArchive(directory: directory)
        relaunched.archive = reread
        relaunched.update(snapshot(live, link: .disconnected))
        let offline = relaunched.session(for: key)
        XCTAssertTrue(relaunched.readingArchive.contains(key), "being read: a watch's thread request waits for it")
        try await TestSupport.eventually { offline.seeded }
        try await TestSupport.eventually { !relaunched.readingArchive.contains(key) }
        XCTAssertEqual(offline.transcript.rows.map(\.id), rows.map(\.id), "what it showed")
        XCTAssertNotNil(offline.savedAt)
        relaunched.remove(host: host)
        await withCheckedContinuation { done in reread.flush { done.resume() } }
        XCTAssertFalse(FileManager.default.fileExists(atPath: reread.file(key).path), "gone with its host")
    }

    /// A saved chat larger than its share loses its oldest turns, not the newest; the copy then no longer reaches the
    /// conversation's start. Off, nothing is written or read.
    func testASavedChatOverItsShareKeepsItsNewestTurns() async throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent("chat-history-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: directory) }
        var transcript = MobileTranscript()
        transcript.apply(try JSONDecoder().decode([HelperChat.Record].self, from: JSONSerialization.data(
            withJSONObject: try ChatFixture.records("claude-thread"))), historical: true)
        let turns = transcript.turns.filter { !$0.items.isEmpty }
        XCTAssertGreaterThan(turns.count, 1)
        let kept = MobileChatSession.Kept(transcript: transcript, conversation: "c", earlier: nil, readingPosition: nil,
                                          bytes: transcript.estimatedBytes)
        // The size as saved (same time, same turns); a share well under it, so the time's digits cannot decide.
        let whole = try XCTUnwrap(ChatHistoryArchive.encode(
            ChatHistoryArchive.Saved(node: "n", conversation: "c", reachedStart: true, saved: kept.saved, turns: transcript.saved.turns,
                                     index: transcript.saved.index), limit: .max))
        let archive = ChatHistoryArchive(directory: directory, chatLimit: whole.count * 3 / 4)
        let key = ChatConversationKey(host: host, node: "n")
        archive.save(kept, for: key)
        let maybe = await archive.load(key)
        let loaded = try XCTUnwrap(maybe)
        XCTAssertLessThan(loaded.transcript.turns.count, transcript.turns.count)
        XCTAssertEqual(loaded.transcript.turns.last?.id, transcript.turns.last?.id, "the newest turn stays")
        XCTAssertNotNil(loaded.earlier, "no longer from the start")

        let off = ChatHistoryArchive(directory: directory.appendingPathComponent("off"))
        off.enabled = { false }
        off.save(kept, for: key)
        await withCheckedContinuation { done in off.flush { done.resume() } }
        XCTAssertFalse(FileManager.default.fileExists(atPath: off.file(key).path))
        let none = await off.load(key)
        XCTAssertNil(none)
    }

    /// A kept transcript waits while the topology names no conversation for its pane (a new helper's first snapshots,
    /// a provisional binding): only another named conversation drops it.
    func testAKeptTranscriptWaitsWhileThePaneNamesNoConversation() async throws {
        let live = try await live()
        let conversations = opening()
        conversations.keptSessions = 0
        conversations.update(snapshot(live))
        let key = k3(host)
        let first = conversations.session(for: key)
        try await TestSupport.eventually(timeout: .seconds(30)) { first.phase == .verified && !first.loadingHistory }
        conversations.shown(key)
        conversations.hidden(key)
        XCTAssertEqual(conversations.transcripts.keys, [key])
        conversations.update(snapshot(live, live.tree([3: nil])))
        let unnamed = conversations.session(for: key)
        XCTAssertFalse(unnamed.seeded)
        conversations.shown(key)
        conversations.hidden(key)
        XCTAssertEqual(conversations.transcripts.keys, [key], "kept for when the conversation is named again")
        conversations.update(snapshot(live))
        XCTAssertTrue(conversations.session(for: key).seeded)
    }

    /// The store's estimate counts what a transcript holds: tool output blocks, diffs, a tool's input and the records
    /// nested in it, and the thumbnails merged into sent messages, each about once.
    func testTheByteEstimateCountsWhatTheTranscriptHolds() throws {
        let big = String(repeating: "x", count: 100_000)
        func record(_ extra: [String: Any], kind: String = "tool", id: String = "r") throws -> HelperChat.Record {
            var value = ChatFixture.record(id, kind, turn: "t", text: "", time: 946_719_000_000)
            value.merge(extra) { $1 }
            return try JSONDecoder().decode(HelperChat.Record.self, from: JSONSerialization.data(withJSONObject: value))
        }
        let tool: [String: Any] = ["kind": "shell", "title": "Run", "symbol": "terminal", "summary": "", "input": big,
                                   "language": "sh", "directory": NSNull(), "failed": false, "read": NSNull(),
                                   "search": NSNull(), "shell": NSNull(), "orchestration": false, "patch": false,
                                   "confirmed_result": NSNull(), "additions": 0, "deletions": 0,
                                   "children": [ChatFixture.record("child", "tool", turn: "t", text: big)]]
        let cases: [(String, HelperChat.Record)] = [
            ("blocks", try record(["blocks": [["kind": "code", "language": "text", "text": big, "path": NSNull()]]])),
            ("diffs", try record(["documents": [["path": "/work/a.swift", "kind": NSNull(), "diff": big, "workdir": NSNull()]]])),
            ("tool", try record(["tool": tool])),
        ]
        for (name, heavy) in cases {
            var transcript = MobileTranscript()
            let empty = transcript.estimatedBytes
            transcript.apply([heavy], historical: true)
            let grown = transcript.estimatedBytes - empty
            XCTAssertGreaterThan(grown, 100_000, name)
            XCTAssertLessThan(grown, 260_000, "\(name): about once, not twice or more")
        }
        // A sent message's thumbnail, merged into its row.
        var transcript = MobileTranscript()
        let thumbnail = ChatAttachment(id: "a1", name: "shot.png", kind: .image, size: 2048, path: "/stored/shot.png",
                                       thumbnail: Data(count: 100_000))
        let prompt = try record([:], kind: "user", id: "u")
        let before = transcript.estimatedBytes
        transcript.apply([prompt], historical: false, prepare: { item, _ in
            var item = item
            item.attachments = [thumbnail]
            return item
        })
        XCTAssertGreaterThan(transcript.estimatedBytes - before, 100_000, "thumbnails")
    }

    /// A host's chat-list times near `Int64.max` neither trap nor become the newest activity.
    func testHostTimesPastAnyClockNeverTrap() {
        XCTAssertEqual(ChatConversations.milliseconds(Date(timeIntervalSince1970: 9.3e15)), .max)
        XCTAssertEqual(ChatConversations.milliseconds(Date(timeIntervalSince1970: -9.3e15)), .min)
        XCTAssertEqual(ChatConversations.milliseconds(Date(timeIntervalSince1970: 1_800_000_000)), 1_800_000_000_000)
        XCTAssertNil(ChatConversations.date(milliseconds: .max))
        XCTAssertNil(ChatConversations.date(milliseconds: .min))
        let row = Api.ChatRow(timeMs: .max, replyMs: .max - 400)
        XCTAssertNil(row.summary.lastActivity)
        XCTAssertNil(row.summary.reply)
    }
}

/// Runs the main queue once: what was queued on it before has run.
@MainActor private func mainQueueTurn() async {
    await withCheckedContinuation { (done: CheckedContinuation<Void, Never>) in DispatchQueue.main.async { done.resume() } }
}

/// A clock the lifecycle's deadlines read (`ChatConversations.now`), moved by the test.
private final class LifecycleClock {
    var now = Date(timeIntervalSince1970: 946_719_000)
    func advance(by seconds: TimeInterval) { now = now.addingTimeInterval(seconds) }
}

extension ChatConversationsTests {
    /// An agent's change on a connected host (its turn starts) reaches the app directly as a pushed `Api.ChatList`
    /// over the route's shared `.list` subscription, without polling or re-fetching.
    func testAnAgentsChangeOnAConnectedHostIsPushedToTheApp() async throws {
        let record = ResilienceFixture.host("fixture")
        let prepared = try await TestSupport.fixtureSessions([record])
        let hosts = TestSupport.owned(HostSessions(store: prepared.store, keys: prepared.keys, knownHosts: prepared.knownHosts,
                                                  driver: MobileHostSessionDriver(), active: true))
        addTeardownBlock { @MainActor in
            for session in hosts.all { await session.disconnect().value }
        }
        let pushed = Mutex<[Api.ChatList]>([])
        hosts.chatList = { _, list in pushed.withLock { $0.append(list) } }
        let host = try XCTUnwrap(hosts.session(record.id))
        try await TestSupport.eventually { host.following == "tmux" && host.topologyIsLive }
        let route = try XCTUnwrap(host.route)
        let row = try await TestSupport.claude("Say hello for the push", route: route, mux: .tmux)
        let seed = MobileChatSession(key: ChatConversationKey(host: record.id, node: "push"), hostName: record.name,
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        _ = try await TestSupport.open(seed, row, route: route)
        try await TestSupport.eventually { seed.transcript.rows.count == 2 && !seed.working }
        let conversation = try XCTUnwrap(seed.conversation)
        addTeardownBlock { try await TestSupport.thread(conversation, "restore") }
        let before = pushed.withLock { $0.count }
        // Its registry says it works now (chat-thread "open": the agent paused, its status working).
        try await TestSupport.thread(conversation, "open")
        try await TestSupport.eventually(timeout: .seconds(5)) {
            let lists = pushed.withLock { Array($0.dropFirst(before)) }
            return lists.contains { $0.chats.contains { $0.terminal == row.terminal && $0.busy } }
        }
    }

    func testAnOpenSessionsLiveStateReplacesTheProbe() async throws {
        let record = ResilienceFixture.host("fixture")
        let prepared = try await TestSupport.fixtureSessions([record])
        let opened = Mutex<[AppHelper.Host]>([])
        let driver = MobileHostSessionDriver(open: { host, context in
            let value = try await MobileHostSessionDriver.login(host, context: context)
            opened.withLock { $0.append(value) }
            return value
        })
        let hosts = TestSupport.owned(HostSessions(store: prepared.store, keys: prepared.keys,
                                                  knownHosts: prepared.knownHosts, driver: driver, active: true))
        addTeardownBlock { @MainActor in
            for session in hosts.all { await session.disconnect().value }
        }
        let host = try XCTUnwrap(hosts.session(record.id))
        try await TestSupport.eventually { host.following == "tmux" && host.topologyIsLive }
        let route = try XCTUnwrap(host.route)
        let row = try await TestSupport.claude("Say hello for the case", route: route, mux: .tmux)
        let terminal = try XCTUnwrap(row.terminal)
        let seed = MobileChatSession(key: ChatConversationKey(host: record.id, node: "seed"), hostName: record.name,
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        _ = try await TestSupport.open(seed, row, route: route)
        try await TestSupport.eventually { seed.transcript.rows.count == 2 && !seed.working }
        let conversation = try XCTUnwrap(seed.conversation)
        addTeardownBlock { try await TestSupport.thread(conversation, "restore") }
        seed.update(link: .disconnected, route: nil)
        for action in ["open", "end", "idle"] { try await TestSupport.thread(conversation, action) }
        let topology = try XCTUnwrap(host.topology)
        let node = try XCTUnwrap(topology.order.first { $0.id == UInt64(terminal) && $0.kind == .pane })
        let key = ChatConversationKey(host: record.id, node: node.key)
        let conversations = ChatConversations(source: ChatListOperation(), markers: ChatMarkers(store: ChatMarkerMemoryStore()),
                                              outbox: ChatOutbox(store: ChatOutboxMemoryStore()), drafts: ChatDraftRepository(store: ChatDraftMemoryStore()))
        let start = AppHelper.asked.withLock { $0.count }
        conversations.update(ChatHostSnapshot(id: record.id, name: record.name, link: host.link, route: route, topology: topology))
        try await TestSupport.eventually {
            let requests = AppHelper.asked.withLock { Array($0.dropFirst(start)) }
            let lists = requests.compactMap { request -> UInt32? in
                guard request.route == route, case .chat(.open(let params)) = request.command, case .list = params.key else { return nil }
                return params.object
            }
            return lists.count == 1 && requests.contains { request in
                guard request.route == route, case .chat(.close(let params)) = request.command else { return false }
                return params.object == lists.first
            }
        }
        let session = conversations.session(for: key)
        addTeardownBlock { @MainActor in session.update(link: .disconnected, route: nil) }
        XCTAssertTrue(session === conversations.session(for: key))
        try await TestSupport.eventually { session.phase == .verified }
        XCTAssertTrue(conversations.conversation(key)?.summary.preview?.hasPrefix("Right, the invoice.paid path") == true)
        try await TestSupport.thread(conversation, "busy")
        try await TestSupport.eventually { conversations.dot(host: record.id, terminal: UInt64(terminal)) == .working }
        let connection = try XCTUnwrap(opened.withLock { $0.first })
        try await AppHelper.shared.close(connection)
        var offline: ChatHostSnapshot?
        try await TestSupport.eventually {
            guard case .reconnecting = host.link else { return false }
            offline = ChatHostSnapshot(id: record.id, name: record.name, link: host.link, route: host.route,
                                       topology: host.topology, live: host.topologyIsLive)
            return true
        }
        conversations.update(try XCTUnwrap(offline))
        XCTAssertEqual(session.phase, .detached)
        XCTAssertEqual(session.transcript.rows.count, 4)
    }
}
