import DispatchWire
import Foundation
import XCTest
@testable import DispatchMobile

/// A conversation as a watch thread page (docs/watch.md, Behaviour, Thread), from a real helper conversation.
@MainActor
final class WatchThreadBuilderTests: RecordedCase {
    private let conversation = "00000000-0000-4000-8000-000000000201"

    func testPhasesAndNotes() async throws {
        let route = try await TestSupport.open().route
        let row = try await TestSupport.claude("Say hello for the case", route: route)
        let presence = ChatTerminalPresenceStub()
        presence.publishes = false
        let chat = MobileChatSession(key: ChatConversationKey(host: UUID(), node: "native:\(row.terminal ?? 0)"), hostName: "fixture",
                                     presence: presence, drafts: ChatDraftRepository(store: ChatDraftMemoryStore()),
                                     outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        let start = AppHelper.asked.withLock { $0.count }
        try await TestSupport.open(chat, row, route: route)
        var page = WatchThreadBuilder.page(chat, row: nil)
        XCTAssertEqual(page.notes, ["Attaching the terminal… messages wait in the queue until it shows."])
        XCTAssertEqual(page.route, .queue)

        chat.update(link: .reconnecting(attempt: 2, since: Date(), reason: "Connection refused"), route: nil, problem: "Connection refused")
        page = WatchThreadBuilder.page(chat, row: nil)
        XCTAssertEqual(page.phase, .offline)
        XCTAssertEqual(page.reason, "Connection refused")
        XCTAssertEqual(page.route, .outbox)
        XCTAssertFalse(page.canStop)
        let blocked = WatchFailure.openPhone(host: "fixture").message
        page = WatchThreadBuilder.page(chat, row: nil, offline: blocked)
        XCTAssertEqual(page.reason, blocked)

        chat.update(link: .connected, route: route)
        try await TestSupport.eventually {
            AppHelper.asked.withLock { Array($0.dropFirst(start)) }.filter {
                if $0.route == route, case .chat(.open(let params)) = $0.command,
                   case .chat(let key) = params.key { return key.chat == row.chat }
                return false
            }.count == 2
        }
        chat.update(terminal: nil, chat: nil)
        page = WatchThreadBuilder.page(chat, row: nil)
        XCTAssertEqual(page.phase, .paused)
        XCTAssertEqual(page.reason, "Claude Code exited. This transcript is read-only.")
        XCTAssertEqual(page.notes, [], "the reason is the page's own, not a note too")
    }

    /// The fixture's recorded Claude conversation ("claude-thread": two ended turns with patches, runs and reads) in a
    /// real Claude terminal, read through the helper as the phone reads it.
    private func recordedThread() async throws -> MobileChatSession {
        let route = try await TestSupport.open().route
        let row = try await TestSupport.claude("Say hello for the case", route: route)
        let seed = MobileChatSession(key: ChatConversationKey(host: UUID(), node: "native:\(row.terminal ?? 0)"), hostName: "fixture",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        try await TestSupport.open(seed, row, route: route)
        try await TestSupport.eventually { seed.transcript.rows.count == 2 && !seed.working }
        let session = try XCTUnwrap(seed.conversation)
        @Sendable func thread(_ action: String) async throws {
            struct Request: Encodable { let session: String, action: String; let answered: Bool, busy: Bool }
            let encoder = JSONEncoder()
            encoder.outputFormatting = [.sortedKeys]
            let request = Request(session: session, action: action, answered: true, busy: false)
            try await TestSupport.ask("chat-thread", text: String(decoding: encoder.encode(request), as: UTF8.self))
        }
        addTeardownBlock { try await thread("restore") }
        seed.update(link: .disconnected, route: nil)
        try await thread("open")
        try await thread("end")
        let chat = MobileChatSession(key: ChatConversationKey(host: UUID(), node: ChatFixture.node), hostName: "fixture",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        try await TestSupport.open(chat, row, route: route)
        try await TestSupport.eventually { chat.transcript.rows.count == 4 && !chat.working }
        return chat
    }

    /// A real Claude conversation opened on the phone, as `ChatSessionTests` opens one.
    private func opened(_ prompt: String) async throws -> MobileChatSession {
        let route = try await TestSupport.open().route
        let row = try await TestSupport.claude(prompt, route: route)
        let chat = MobileChatSession(key: ChatConversationKey(host: UUID(), node: "native:\(row.terminal ?? 0)"), hostName: "fixture",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        return try await TestSupport.open(chat, row, route: route)
    }

    /// A real Claude turn held at a barrier (released at the case's end), working on the phone.
    private func working() async throws -> MobileChatSession {
        let barrier = TestSupport.barrier()
        let chat = try await opened("\(barrier) Plan the migration")
        try await TestSupport.held(barrier)
        addTeardownBlock { try await TestSupport.release(barrier) }
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.working && chat.phase == .verified }
        return chat
    }

    func testTheRealTranscriptBecomesRowsAndCaptions() async throws {
        let chat = try await recordedThread()
        let page = WatchThreadBuilder.page(chat, row: nil)
        XCTAssertEqual(page.items.map(\.kind), [.user, .agent, .user, .agent])
        XCTAssertTrue(page.items.allSatisfy { $0.tool == nil && $0.detail == nil }, "no tool lines")
        XCTAssertEqual(page.items.compactMap(\.caption), ["5 steps · 1m 26s", "4 steps · 52s"])
        XCTAssertEqual(page.items.filter { $0.kind == .agent }.map(\.caption), ["5 steps · 1m 26s", "4 steps · 52s"],
                       "on the ended turn's last agent message")
        // The phone's rows, ids and all, so the watch's cache keys hold across pages.
        let rows = chat.transcript.rows
        XCTAssertEqual(page.items.map(\.id), rows.map(\.id))
        XCTAssertEqual(Set(page.items.map(\.id)).count, page.items.count, "ids are unique")
        XCTAssertEqual(page.items.first?.text, rows.first?.item.text)
        XCTAssertTrue(page.items.allSatisfy { $0.turn != nil })
        XCTAssertEqual(page.phase, .live)
        XCTAssertEqual(page.agent, "Claude Code")
        XCTAssertEqual(page.model, chat.modelLabel)
        XCTAssertEqual(page.route, .send)
        XCTAssertFalse(page.canStop)
        XCTAssertFalse(page.earlier)
        XCTAssertEqual(page.title, ChatFixture.node, "no row: the key")
        XCTAssertEqual(page.lastActivity, chat.transcript.lastActivity)

        // The cards' summaries (K2): the caption's steps and time, and the files the turn's patches changed with their
        // lines, as the turn's own patch steps add up.
        let agents = page.items.filter { $0.kind == .agent }
        XCTAssertEqual(agents.compactMap(\.summary).map(\.steps), [5, 4])
        XCTAssertEqual(agents.compactMap(\.summary).map { $0.seconds.map { Int($0.rounded()) } }, [86, 52])
        XCTAssertTrue(agents.contains { ($0.summary?.files ?? 0) > 0 }, "the transcript's patches count without tool lines")
        for (agent, turn) in zip(agents, chat.transcript.turns) {
            let summary = try XCTUnwrap(agent.summary)
            XCTAssertEqual(agent.turn, turn.id)
            let patches = ChatTurnSummary(turn).steps.map { ChatStep($0, directory: nil) }.filter { $0.kind == .patch && !$0.failed }
            XCTAssertEqual(summary.additions, patches.map(\.additions).reduce(0, +))
            XCTAssertEqual(summary.deletions, patches.map(\.deletions).reduce(0, +))
            XCTAssertEqual(summary.files > 0, !patches.isEmpty)
            XCTAssertLessThanOrEqual(summary.files, patches.count * 4)
        }
    }

    /// The open turn's step as a verb and what it acts on (Spaces' detail line); while the agent waits, its approval's
    /// command (upstream testTheRowsStepAndQuestionComeFromTheSession: the recorded transcript's steps, a real held turn,
    /// a real approval).
    func testTheRowsStepAndQuestionComeFromTheSession() async throws {
        let chat = try await recordedThread()
        let steps = chat.transcript.turns.flatMap { ChatStep.steps($0, directory: nil, reasoning: false) }
        let patch = try XCTUnwrap(steps.first { $0.kind == .patch })
        XCTAssertTrue(WatchSnapshotBuilder.phrase(patch).hasPrefix("Editing "))
        XCTAssertFalse(WatchSnapshotBuilder.phrase(patch).contains("/"), "a file by its name")
        let run = try XCTUnwrap(steps.first { $0.kind == .run })
        XCTAssertEqual(WatchSnapshotBuilder.phrase(run), "Running " + run.title)
        let read = try XCTUnwrap(steps.first { $0.kind == .read })
        XCTAssertTrue(WatchSnapshotBuilder.phrase(read).hasPrefix("Reading "))
        XCTAssertNil(WatchSnapshotBuilder.waiting(chat))

        // An operation the line cannot name (no command, file, URL or pattern): the approval's own words, never its JSON.
        func line(_ operation: String, header: String = "WebSearch") throws -> String {
            let interaction = try JSONDecoder().decode(HelperChat.Interaction.self, from: JSONSerialization.data(withJSONObject: [
                "id": "a", "key": NSNull(), "approval": true, "blocking": true, "turn": NSNull(), "record": NSNull(),
                "questions": [["id": "q", "header": header, "text": operation, "secret": false, "multiple": false, "custom": false,
                               "blocks": NSNull(), "options": [["id": "allow", "label": "Allow", "detail": NSNull()]]]]]))
            return WatchSnapshotBuilder.approvalLine(interaction)
        }
        XCTAssertEqual(try line(#"{"query":"swift actors","allowed_domains":["example.com"]}"#), "Allow WebSearch?")
        XCTAssertEqual(try line(#"{"command":"cargo test --workspace\nmore"}"#, header: "Bash"), "Allow cargo test --workspace?")
        XCTAssertEqual(try line(#"{"url":"https://example.com/docs"}"#, header: "WebFetch"), "Allow https://example.com/docs?")
        XCTAssertEqual(try line(#"{"query":"x"}"#, header: ""), "Allow a tool call?")
    }

    /// While an agent works with no step yet, its row says the agent's activity word, counted from the turn's start
    /// (upstream testTheRowsStepAndQuestionComeFromTheSession's working half, on its own conversation).
    func testTheRowsStepIsTheActivityWordBeforeAnyStep() async throws {
        let working = try await working()
        XCTAssertNil(working.transcript.openTurn.flatMap { ChatStep.steps($0, directory: nil, reasoning: false).last })
        // Upstream 82d7d1c: the row's words are the session's (its step, else its activity word), counted from the turn's start.
        XCTAssertNil(working.currentStep, "no step yet: the activity word, when the agent gives one")
        XCTAssertNotNil(working.submittedAt ?? working.openTurnStarted ?? working.workingSince)
    }

    /// While an agent waits, its row says its approval's command (upstream testTheRowsStepAndQuestionComeFromTheSession's
    /// waiting half, on its own: one conversation per case replays deterministically).
    func testTheRowsQuestionIsItsApprovalsCommand() async throws {
        let asking = try await opened(ChatFixture.permissionPrompt)
        try await TestSupport.eventually(timeout: .seconds(30)) { asking.approvals.contains { $0.pending.pending } }
        XCTAssertEqual(WatchSnapshotBuilder.waiting(asking), "Allow \(ChatFixture.permissionCommand)?")
        XCTAssertEqual(WatchThreadBuilder.page(asking, row: nil).approvals.first?.verb, .run, "a command: Claude wants to run")
    }

    /// Spaces' tab line (P2) reads the session's cached step and the turn's start, the same reads as the watch's rows:
    /// its words never carry the running time (the rows count it), and the cached step is the transcript's (upstream
    /// testTheSpacesLineIsTheWatchsStepWithoutTheTime, the busy session a real held turn).
    func testTheSpacesLineIsTheWatchsStepWithoutTheTime() async throws {
        let chat = try await recordedThread()
        let expected = chat.transcript.openTurn.flatMap { turn in
            let steps = ChatStep.steps(turn, directory: nil, reasoning: false)
            return (steps.last(where: \.running) ?? steps.last).map(WatchSnapshotBuilder.phrase)
        }
        XCTAssertEqual(chat.currentStep, expected, "cached from the transcript")

        let working = try await working()
        let row = ChatConversation(key: ChatConversationKey(host: UUID(), node: "p:x"), terminal: 7, hostName: "mba2", name: "claude",
                                   space: "app", spaceNode: nil, cwd: nil, chat: try XCTUnwrap(working.chat), agent: nil,
                                   summary: ChatConversationSummary(busy: true), urgency: PaneUrgency(waiting: false, working: true, unread: false),
                                   muted: false, unread: false)
        let status = try XCTUnwrap(MobileComposition.status(row, session: working))
        // The agent's activity word starts the line, so it is capitalized; it may arrive after the turn's start.
        let word = working.activity.map { $0.prefix(1).uppercased() + $0.dropFirst() }
        XCTAssertEqual(status.text, working.currentStep ?? word ?? "working", "the words: no time in them")
        XCTAssertFalse(status.text.contains(" · "))
        XCTAssertEqual(status.since, working.submittedAt ?? working.openTurnStarted ?? working.workingSince,
                       "counted from the turn's start, as the watch's workingSince")
        let since = try XCTUnwrap(status.since)
        XCTAssertEqual(TabsStatusText.text(status, now: since.addingTimeInterval(48)), status.text + " · 48s")
        XCTAssertEqual(TabsStatusText.text(status, now: since.addingTimeInterval(49)), status.text + " · 49s", "ticks")
        XCTAssertEqual(TabsStatusText.text(TabsStatus(text: "Allow cargo test?"), now: Date()), "Allow cargo test?")
        XCTAssertEqual(TabsTime.elapsed(3 * 60 + 5), "3m")
        XCTAssertEqual(TabsTime.elapsed(3600 + 5 * 60), "1h 5m")
        // Without a session: the row's summary.
        XCTAssertEqual(MobileComposition.status(row, session: nil), TabsStatus(text: "working"))
        // Agents: the step's kind only, never the command or file.
        XCTAssertEqual(MobileComposition.status(row, session: working, detail: false)?.text, working.currentStepGist ?? "working")
        XCTAssertEqual(WatchSnapshotBuilder.gist(.run, title: "rm -f /srv/app/cache"), "Running shell command…")
        XCTAssertEqual(WatchSnapshotBuilder.gist(.read, title: "Sources/a.swift"), "Reading file…")
        XCTAssertEqual(WatchSnapshotBuilder.gist(.read, title: "a.swift, b.swift"), "Reading files…")
    }

    /// Approvals with the phone's chips in its order, question forms with their parts, the queue with Send now where the
    /// phone allows it, and the composer's route (upstream testRequestsQueueAndRoute on real agents: a Claude approval
    /// with a message queued behind it, a Claude question form; side questions are
    /// WatchRequestServerTests.testQuestionFormsAndSideQuestionsAnswerPerPart's, a stopped queue
    /// testAMirroredRowPausedAfterStopIsNotQueuedTwice's).
    func testRequestsQueueAndRoute() async throws {
        let chat = try await opened(ChatFixture.permissionPrompt)
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.approvals.contains { $0.pending.pending } }
        XCTAssertNotNil(chat.send(text: "Then run the suite", steer: false))
        try await TestSupport.eventually { chat.queueItems.first?.helperID != nil && !chat.queueBusy }

        let page = WatchThreadBuilder.page(chat, row: nil)
        let interaction = try XCTUnwrap(chat.approvals.first).interaction
        let approval = try XCTUnwrap(page.approvals.first)
        XCTAssertEqual(page.approvals.count, 1)
        XCTAssertEqual(approval.id, interaction.id)
        XCTAssertEqual(approval.detail, ChatFixture.permissionCommand)
        let chips = MobileChatSession.choices(for: interaction)
        XCTAssertEqual(Set(approval.choices.map(\.index)), Set(chips.map(\.index)), "the phone's chips")
        XCTAssertEqual(approval.choices.first?.role, .deny, "Deny first")
        XCTAssertEqual(approval.choices.last?.role, .allow, "Allow last")

        XCTAssertEqual(page.queue.map(\.text), ["Then run the suite"])
        XCTAssertEqual(page.queue.map(\.canSendNow), [chat.canSendNow(try XCTUnwrap(chat.queueRows.first))])
        XCTAssertFalse(page.queueStopped)
        XCTAssertTrue(page.working)
        XCTAssertNotNil(page.workingSince)
        XCTAssertTrue(page.canStop)
        XCTAssertEqual(page.route, .queue)
        XCTAssertTrue(page.needsYou)
    }

    /// A question form's parts with their options (upstream testRequestsQueueAndRoute's form half, on its own).
    func testRequestsFormPartsComeWithTheirOptions() async throws {
        let asking = try await opened("Ask multiple questions for the case")
        try await TestSupport.eventually(timeout: .seconds(30)) { asking.approvals.contains { $0.pending.questions != nil } }
        let questions = WatchThreadBuilder.page(asking, row: nil).questions
        let form = try XCTUnwrap(questions.first)
        XCTAssertEqual(questions.count, 1)
        XCTAssertTrue(form.blocking)
        let checks = try XCTUnwrap(form.parts.first { $0.text == "Which checks should be included?" })
        XCTAssertEqual(checks.options.map(\.label), ["Tests", "Documentation"])
        XCTAssertEqual(checks.options.first?.detail, "Run the focused tests.")
        XCTAssertTrue(checks.multiple)
        XCTAssertFalse(checks.custom, "the phone's form offers its options only")
        XCTAssertEqual(form.parts.filter(\.multiple).count, 1)
    }

    /// Claude's thinking is an item of its own (an agent bubble on the watch); the prompt being sent comes last
    /// (upstream testThinkingAndTheSendingPromptAreItems on a real Claude transcript; the other agents' hidden reasoning
    /// has no Claude record).
    func testThinkingAndTheSendingPromptAreItems() async throws {
        let records: [[String: Any]] = [
            ["type": "user", "uuid": "u1", "promptId": "t1", "timestamp": "2000-01-01T09:30:00.000Z",
             "message": ["role": "user", "content": "Fix it"]],
            ["type": "assistant", "uuid": "r1", "timestamp": "2000-01-01T09:30:00.100Z",
             "message": ["role": "assistant", "model": "fable-5.1", "stop_reason": NSNull(),
                         "content": [["type": "thinking", "thinking": "Checking the **retry** path", "signature": "fixture"]]]],
            // A turn still open, as 0.1.9's: one that ended on a reply moves its thinking to message details.
            ["type": "assistant", "uuid": "a1", "timestamp": "2000-01-01T09:30:00.300Z",
             "message": ["role": "assistant", "model": "fable-5.1", "stop_reason": NSNull(),
                         "content": [["type": "text", "text": "Done."]]]],
        ]
        let chat = try await openedThread(records, rows: 3)
        XCTAssertNotNil(chat.send(text: "And add a test", steer: false))
        let page = WatchThreadBuilder.page(chat, row: nil)
        XCTAssertEqual(page.items.map(\.kind), [.user, .thinking, .agent, .user])
        XCTAssertEqual(page.items[1].text, "Checking the retry path")
        XCTAssertEqual(page.items.last?.text, "And add a test")
        XCTAssertEqual(page.items.last?.id, chat.optimisticPrompt?.id)
    }
}

extension WatchThreadBuilderTests {
    /// Native Claude rows are read and projected by the helper before the watch builds its reply.
    private func openedThread(_ records: [[String: Any]], rows: Int) async throws -> MobileChatSession {
        let route = try await TestSupport.open().route
        let row = try await TestSupport.claude("Say hello for the case", route: route)
        let key = ChatConversationKey(host: UUID(), node: "native:\(row.terminal ?? 0)")
        let seed = MobileChatSession(key: key, hostName: "fixture",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        try await TestSupport.open(seed, row, route: route)
        try await TestSupport.eventually { seed.transcript.rows.count == 2 && !seed.working }
        let session = try XCTUnwrap(seed.conversation)
        let native = Set(seed.transcript.rows.map(\.id))
        addTeardownBlock { try await TestSupport.thread(session, "restore") }
        seed.update(link: .disconnected, route: nil)
        try await TestSupport.thread(session, "open")
        let request: [String: Any] = ["session": session, "action": "transcript", "records": records]
        let text = String(decoding: try JSONSerialization.data(withJSONObject: request, options: [.sortedKeys]), as: UTF8.self)
        try await TestSupport.ask("chat-thread", text: text)
        try await TestSupport.thread(session, "idle")
        let chat = MobileChatSession(key: key, hostName: "fixture",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        try await TestSupport.open(chat, row, route: route)
        // The helper may answer the open with the thread it read before the write (the native rows, no earlier page);
        // the written thread replaces it right after. Its earlier pages are asked for only once it is the one shown.
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: "the native rows stayed: \(chat.transcript.rows.count)") {
            !chat.transcript.rows.isEmpty && native.isDisjoint(with: chat.transcript.rows.map(\.id))
        }
        while chat.hasEarlier {
            chat.loadEarlier()
            try await TestSupport.eventually { !chat.loadingEarlier }
            XCTAssertNil(chat.earlierError)
        }
        try await TestSupport.eventually(diagnostic: "rows \(chat.transcript.rows.count), expected \(rows), busy \(chat.working)") {
            chat.transcript.rows.count == rows && !chat.working
        }
        return chat
    }

    /// A reply's leading quote is its own field, shown as a card on the bubble as the phone shows it; the text is the
    /// user's words alone. A message that only starts with "> " lines and nothing after stays as it is.
    func testAReplysQuoteIsApartFromTheUsersWords() {
        let reply = ChatItem(id: "u", kind: .user, text: ChatReplyQuote.compose(quote: "Tests pass.", text: "Now **the docs**"))
        XCTAssertEqual(WatchThreadBuilder.quote(reply), "Tests pass.")
        XCTAssertEqual(WatchThreadBuilder.userText(reply), "Now the docs")
        let plain = ChatItem(id: "p", kind: .user, text: "> just a quote")
        XCTAssertNil(WatchThreadBuilder.quote(plain))
        XCTAssertEqual(WatchThreadBuilder.userText(plain), "just a quote")
    }

    func testTheNewestItemsFitAReply() async throws {
        let long = String(repeating: "A **long** answer with `code`. ", count: 400)
        var records: [[String: Any]] = []
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        for turn in 0..<80 {
            let time = Date(timeIntervalSince1970: 946_719_000 + Double(turn))
            records.append(["type": "user", "uuid": "u\(turn)", "promptId": "t\(turn)", "timestamp": formatter.string(from: time),
                            "message": ["role": "user", "content": "Question \(turn)"]])
            records.append(["type": "assistant", "uuid": "a\(turn)", "timestamp": formatter.string(from: time.addingTimeInterval(0.5)),
                            "message": ["role": "assistant", "model": "fable-5.1", "stop_reason": "end_turn",
                                        "content": [["type": "text", "text": "Answer \(turn): " + long]]]])
        }
        let chat = try await openedThread(records, rows: 160)
        let page = WatchThreadBuilder.page(chat, row: nil, limit: 10)
        XCTAssertEqual(page.items.count, 10)
        XCTAssertTrue(page.earlier)
        XCTAssertEqual(page.items.last?.text.hasSuffix("…"), true, "clipped to WatchLimits.itemText")
        XCTAssertFalse(page.items.last?.text.contains("**") ?? true, "Markdown flattened")
        XCTAssertEqual(page.items.first?.text, "Question 75")

        let full = WatchThreadBuilder.page(chat, row: nil, limit: 200)
        let reply = WatchReply(id: "r1", .thread(full))
        let message = try WatchCodec.message(reply)
        XCTAssertLessThanOrEqual(WatchCodec.size(reply), WatchLimits.replyBytes + 64)
        XCTAssertLessThanOrEqual(WatchCodec.size(full), WatchLimits.replyBytes)
        let decoded = try XCTUnwrap(try WatchCodec.value(WatchReply.self, in: message))
        XCTAssertEqual(decoded, reply)
        guard case .thread(let back) = decoded.result else { return XCTFail("a thread reply") }
        XCTAssertTrue(back.earlier, "older items left out to fit")
        XCTAssertEqual(back.items.last?.id, full.items.last?.id, "the newest kept")
    }
}

extension WatchThreadBuilderTests {
    func testAttachmentsBecomeATextLineOnTheWatch() async throws {
        let route = try await TestSupport.open().route
        let notes = try await AppHelper.call(Api.Commands.ChatAttachmentPut.self,
                                            .init(name: "notes.txt", bytes: Array("Notes for the case".utf8)), route: route)
        let image: [String: Any] = ["type": "image", "source": ["type": "base64", "media_type": "image/png",
            "data": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aX2UAAAAASUVORK5CYII="]]
        let records: [[String: Any]] = [
            ["type": "user", "uuid": "user-a", "timestamp": "2000-01-01T09:32:00.000Z", "promptId": "a",
             "message": ["role": "user", "content": [image, ["type": "text", "text": "Why is this grey?"]]]],
            ["type": "user", "uuid": "user-b", "timestamp": "2000-01-01T09:33:40.000Z", "promptId": "b",
             "message": ["role": "user", "content": [image, image, ["type": "text", "text": String(decoding: notes.path, as: UTF8.self)]]]],
            ["type": "assistant", "uuid": "answer", "timestamp": "2000-01-01T09:33:41.000Z",
             "message": ["role": "assistant", "model": "fable-5.1", "stop_reason": "end_turn",
                         "content": [["type": "text", "text": "Done."]]]],
        ]
        let chat = try await openedThread(records, rows: 3)
        let users = WatchThreadBuilder.page(chat, row: nil).items.filter { $0.kind == .user }
        XCTAssertEqual(users.map(\.text), ["📎 Image\nWhy is this grey?", "📎 2 images, 1 file"])
    }
}

extension WatchThreadBuilderTests {
    /// A session holding `records` as the helper's live records brought them (the link's path), each turn's thinking
    /// folded as it is once the turn is read.
    private func received(_ records: [[String: Any]]) throws -> MobileChatSession {
        let chat = MobileChatSession(key: ChatConversationKey(host: UUID(), node: "native:7"), hostName: "fixture",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        chat.receive(live: try records.map { try JSONDecoder().decode(HelperChat.Record.self, from: JSONSerialization.data(withJSONObject: $0)) })
        for turn in Set(records.compactMap { $0["turn"] as? String }) { chat.attemptThinkingFold(turn) }
        return chat
    }

    /// A finished turn's thinking leaves the page with its reply; a turn stopped before replying keeps it, its only
    /// account.
    func testAFinishedTurnsThinkingLeavesThePage() throws {
        var thinking = ChatFixture.record("claude-r1", "reasoning", turn: "t1", text: "Checking the retry path", time: 946_719_000_100)
        thinking["inline_reasoning"] = true
        let opening = [ChatFixture.record("t1:started", "turn_started", turn: "t1", time: 946_719_000_000),
                       ChatFixture.record("u1", "user", turn: "t1", text: "Fix it", time: 946_719_000_000), thinking]
        let finished = try received(opening + [
            ChatFixture.record("a1", "assistant", turn: "t1", text: "Done.", time: 946_719_000_300),
            ChatFixture.record("t1:ended", "turn_ended", turn: "t1", time: 946_719_000_400),
        ])
        XCTAssertEqual(WatchThreadBuilder.page(finished, row: nil).items.map(\.kind), [.user, .agent])
        let stopped = try received(opening + [ChatFixture.record("t1:ended", "turn_ended", turn: "t1", time: 946_719_000_400)])
        XCTAssertEqual(WatchThreadBuilder.page(stopped, row: nil).items.map(\.kind), [.user, .thinking], "No reply: its thinking is the only account")
    }

    /// A background agent's repeated reports are one item, as on the phone, timed by the newest so "seen" covers them all.
    func testRepeatedNoticesAreOneItemWithTheNewestTime() throws {
        let waiting = "Agent \"Fixture run\" is waiting on its own background work"
        let chat = try received([1, 2, 3].flatMap { (n: Int64) -> [[String: Any]] in
            [ChatFixture.record("t\(n):started", "turn_started", turn: "t\(n)", time: 946_719_000_000 + n),
             ChatFixture.record("notice-\(n)", "notice", turn: "t\(n)", text: waiting, time: 946_719_000_000 + n * 1000)]
        })
        let page = WatchThreadBuilder.page(chat, row: nil)
        XCTAssertEqual(page.items.map(\.text), [waiting + " ×3"])
        XCTAssertEqual(page.items.first?.id, chat.transcript.rows.first?.id, "The phone's row, so the watch's cache keys hold")
        XCTAssertEqual(page.items.first?.time, Date(timeIntervalSince1970: 946_719_003))
    }
}
