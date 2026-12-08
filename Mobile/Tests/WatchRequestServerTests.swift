import DispatchWire
import Foundation
import XCTest
@testable import DispatchMobile

@MainActor
final class WatchRequestServerTests: RecordedCase {
    private var record = ResilienceFixture.host("studio")
    private let node = "tmux:fixture:5"
    private var app: MobileComposition!
    private var server: WatchRequestServer!
    private var holds: [UUID] = []
    private var shown: [ChatConversationKey] = []
    private var locked = false
    private var blocked: WatchHostBlock?

    private func start(active: Bool = true, password: Bool = false, quiet: Bool = false) async throws {
        let hosts = try await TestSupport.fixtureSessions([record], active: active, password: password)
        app = ResilienceFixture.composition(hosts)
        server = WatchRequestServer(composition: app, hold: { [unowned self] id in
            holds.append(id)
            if quiet { await app.hosts.hold(id); return }
            guard let session = app.hosts.session(id), !session.parked else { return }
            session.retryNow()
            let deadline = ContinuousClock.now.advanced(by: .seconds(2))
            while session.link.isPending || session.link == .disconnected, ContinuousClock.now < deadline {
                try? await Task.sleep(for: .milliseconds(10))
            }
        }, show: { [unowned self] key in shown.append(key); return .shown })
        server.grace = .milliseconds(300)
        server.budget = .seconds(5)
    }

    private func snapshot() -> WatchSnapshot {
        WatchSnapshot(generated: Date(), phone: WatchPhone(locked: locked),
                      hosts: [WatchHost(id: record.id.uuidString, name: record.name, order: 0, state: .offline, blocked: blocked)])
    }

    private func serve(_ action: WatchAction, id: String = UUID().uuidString) async -> WatchReply {
        await server.serve(WatchRequest(action, id: id)) { self.snapshot() }
    }

    private func page(_ reply: WatchReply, file: StaticString = #filePath, line: UInt = #line) throws -> WatchThread {
        guard case .thread(let page) = reply.result else {
            XCTFail("Expected a thread page, got \(reply.result)", file: file, line: line)
            throw CancellationError()
        }
        return page
    }

    private func readyThread() async throws -> (WatchConversationKey, MobileChatSession) {
        let chatKey = try await realThread()
        let key = WatchConversationKey(host: record.id.uuidString, node: chatKey.node)
        _ = try page(await serve(.thread(key, limit: WatchLimits.threadItems)))
        let chat = app.conversations.session(for: chatKey)
        // The hello turn answered and over: before its turn starts the chat also reads idle, and a send then queues.
        try await TestSupport.eventually {
            chat.phase == .verified && !chat.loadingHistory && !chat.working
                && chat.transcript.rows.last?.item.text == "Local Claude fixture reply: Say hello for the case"
        }
        return (key, chat)
    }

    private func failure(_ reply: WatchReply) -> WatchFailure? {
        if case .failure(let failure) = reply.result { return failure }
        return nil
    }

    /// The real agent and topology supply the row upstream's scripted helper supplied.
    private func realThread() async throws -> ChatConversationKey {
        let route = try await liveRoute()
        let row = try await TestSupport.claude("Say hello for the case", route: route, mux: .tmux)
        // Its reply in before the phone first sees it: what a conversation holds at first sight is the baseline.
        try await TestSupport.eventually(timeout: .seconds(30)) {
            try await MobileParts.chats(route).first { $0.terminal == row.terminal }?.summary.finished == true
        }
        return try await listed(row)
    }

    /// The host's route once its connection and topology are live: the conversations the phone lists (and mirrors)
    /// are its spaces' agents, so the agents go in a tmux space.
    private func liveRoute() async throws -> UInt64 {
        let host = try XCTUnwrap(app.hosts.session(record.id))
        try await TestSupport.eventually { host.link.isConnected && host.topologyIsLive }
        return try XCTUnwrap(host.route)
    }

    /// `row`'s conversation once the phone lists it.
    private func listed(_ row: Api.ChatRow) async throws -> ChatConversationKey {
        let terminal = UInt64(try XCTUnwrap(row.terminal))
        try await TestSupport.eventually {
            await self.app.conversations.refresh(host: self.record.id)
            return self.app.conversations.conversations.contains { $0.terminal == terminal }
        }
        return try XCTUnwrap(app.conversations.conversations.first { $0.terminal == terminal }).key
    }

    /// A real Claude turn held at `barrier` (released at the case's end), its conversation live on the phone.
    private func heldThread(_ barrier: String, route: UInt64) async throws -> (WatchConversationKey, MobileChatSession) {
        let row = try await TestSupport.claude("\(barrier) Plan the migration", route: route, mux: .tmux)
        try await TestSupport.held(barrier)
        addTeardownBlock { try await TestSupport.release(barrier) }
        let chatKey = try await listed(row)
        let chat = app.conversations.session(for: chatKey)
        try await TestSupport.eventually { chat.phase == .verified && chat.working && chat.terminalAttached }
        return (WatchConversationKey(host: record.id.uuidString, node: chatKey.node), chat)
    }

    /// What the phone asked the helper on `route`, as `pick` reads it; `accepted`: only what the helper did not refuse.
    private func asked<T>(on route: UInt64, accepted: Bool = false, _ pick: (Api.Command) -> T?) -> [T] {
        AppHelper.asked.withLock { $0 }.filter { $0.route == route && !(accepted && $0.refused) }.compactMap { pick($0.command) }
    }

    /// Allow and Deny answer their own interaction with the chip's option; an approval answered already, or one never
    /// asked, is `requestEnded` and sends nothing (upstream testApproveAndDenyAnswerTheirOwnRequests, on real Claude Code
    /// approvals: a tool call it asks to run).
    func testApproveAndDenyAnswerTheirOwnRequests() async throws {
        try await start()
        let route = try await liveRoute()
        func approval(_ prompt: String) async throws -> (WatchConversationKey, MobileChatSession, String) {
            let chatKey = try await listed(try await TestSupport.claude(prompt, route: route, mux: .tmux))
            let key = WatchConversationKey(host: record.id.uuidString, node: chatKey.node)
            _ = try page(await serve(.thread(key, limit: WatchLimits.threadItems)))
            let chat = app.conversations.session(for: chatKey)
            try await TestSupport.eventually(timeout: .seconds(30), diagnostic: """
                phase \(chat.phase), approvals \(chat.approvals.count), waiting \(chat.waitingForUser), working \(chat.working), \
                attached \(chat.terminalAttached), row \(String(describing: self.app.conversations.conversations.first { $0.key == chatKey }?.summary)), \
                rows \(chat.transcript.rows.map(\.item.text))
                """) { chat.approvals.contains { $0.pending.pending } }
            let id = try XCTUnwrap(chat.approvals.first { $0.pending.pending }).interaction.id
            return (key, chat, id)
        }
        func answers(since start: Int) -> [Api.ChatAnswerParams] {
            AppHelper.asked.withLock { Array($0.dropFirst(start)) }.compactMap { if case .chat(.answer(let params)) = $0.command { params } else { nil } }
        }
        let start = AppHelper.asked.withLock { $0.count }
        let (allowKey, allowed, allowID) = try await approval(ChatFixture.permissionPrompt)
        var thread = try page(await serve(.answer(allowKey, request: allowID, WatchAnswer(choice: 0))))
        XCTAssertFalse(thread.approvals.contains { $0.id == allowID }, "the answered card leaves the page")
        try await TestSupport.eventually { !allowed.approvals.contains { $0.pending.pending } }
        // Local card resolution precedes the asynchronous helper answer.
        try await TestSupport.eventually { answers(since: start).count >= 1 }
        XCTAssertEqual(answers(since: start).map(\.interaction), [allowID])
        XCTAssertEqual(answers(since: start).first?.answers.first?.reply, .options(.init(indices: [0])), "Allow is option 0")

        let (denyKey, denied, denyID) = try await approval("Use the tool once more with permission to write the fixture marker")
        thread = try page(await serve(.answer(denyKey, request: denyID, WatchAnswer(choice: 1))))
        XCTAssertFalse(thread.approvals.contains { $0.id == denyID })
        try await TestSupport.eventually { !denied.approvals.contains { $0.pending.pending } }
        try await TestSupport.eventually { answers(since: start).count >= 2 }
        XCTAssertEqual(answers(since: start).last?.interaction, denyID)
        XCTAssertEqual(answers(since: start).last?.answers.first?.reply, .options(.init(indices: [1])), "Deny is option 1")

        let answeredAgain = await serve(.answer(allowKey, request: allowID, WatchAnswer(choice: 1)))
        XCTAssertEqual(failure(answeredAgain)?.code, .requestEnded)
        let neverAsked = await serve(.answer(allowKey, request: "approval-9", WatchAnswer(choice: 0)))
        XCTAssertEqual(failure(neverAsked)?.code, .requestEnded)
        XCTAssertEqual(answers(since: start).count, 2, "a stale answer sends nothing")
    }

    /// A question form answers by option index per question, nothing until every part is answered (upstream
    /// testQuestionFormsAndSideQuestionsAnswerPerPart's form half, on Claude Code's real question form; its side-question
    /// half needs Codex's optional question, which the iOS fixture's Codex resolves itself: audit-e6a6 classification).
    func testQuestionFormsAndSideQuestionsAnswerPerPart() async throws {
        try await start()
        let route = try await liveRoute()
        func answers(_ interaction: String) -> [Api.ChatAnswerParams] {
            asked(on: route) { if case .chat(.answer(let params)) = $0, params.interaction == interaction { params } else { nil } }
        }
        let formKey = try await listed(try await TestSupport.claude("Ask multiple questions for the case", route: route, mux: .tmux))
        let key = WatchConversationKey(host: record.id.uuidString, node: formKey.node)
        _ = try page(await serve(.thread(key, limit: WatchLimits.threadItems)))
        let chat = app.conversations.session(for: formKey)
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.approvals.contains { $0.pending.questions != nil && $0.pending.pending } }
        let form = try XCTUnwrap(chat.approvals.first { $0.pending.questions != nil }).interaction
        func part(_ text: String) throws -> HelperChat.Question { try XCTUnwrap(form.questions.first { $0.text == text }) }
        let detail = try part("How much detail should the reply include?"), checks = try part("Which checks should be included?")
        let language = try part("Which language should the example use?")

        let incomplete = await serve(.answer(key, request: form.id, WatchAnswer(options: [checks.id: [1, 0]])))
        XCTAssertEqual(failure(incomplete)?.code, .invalid, "nothing goes until every part is answered")
        XCTAssertTrue(answers(form.id).isEmpty)
        let page = try page(await serve(.answer(key, request: form.id,
                                                WatchAnswer(options: [detail.id: [1], checks.id: [1, 0], language.id: [0]]))))
        XCTAssertFalse(page.approvals.contains { $0.id == form.id }, "the answered form leaves the page")
        try await TestSupport.eventually { answers(form.id).count == 1 }
        let sent = try XCTUnwrap(answers(form.id).first)
        func reply(_ question: HelperChat.Question) -> Api.ChatReply? { sent.answers.first { $0.question == question.id }?.reply }
        XCTAssertEqual(reply(detail), .options(.init(indices: [1])))
        XCTAssertEqual(reply(checks), .options(.init(indices: [0, 1])), "a multiple choice by index, in order")
        XCTAssertEqual(reply(language), .options(.init(indices: [0])))
    }

    /// Idle, a message goes at once (`chat.send`); while the agent works it is queued (`queue.add`); steer goes into the
    /// running turn. The phone's own draft is never read or cleared (upstream testSendRoutesAsTheComposerAndLeavesTheDraft,
    /// the busy turn a real one held at a barrier).
    func testSendRoutesAsTheComposerAndLeavesTheDraft() async throws {
        try await start()
        let route = try await liveRoute()
        let (key, chat) = try await readyThread()
        let chatID = try XCTUnwrap(chat.chat)
        func sends() -> [Api.ChatSendParams] {
            asked(on: route, accepted: true) { if case .chat(.send(let params)) = $0, params.chat == chatID { params } else { nil } }
        }
        func queued() -> [Api.ChatQueueAddParams] {
            asked(on: route) { if case .chat(.queueAdd(let params)) = $0, params.chat == chatID { params } else { nil } }
        }
        chat.drafts.edit(text: "half typed on the phone")

        let barrier = TestSupport.barrier()
        let prompt = "\(barrier) Run the suite"
        var page = try page(await serve(.send(key, text: prompt, steer: false)))
        try await TestSupport.eventually { sends().count == 1 }
        XCTAssertEqual(sends().last?.text, prompt)
        XCTAssertEqual(sends().last?.mode, .prompt)
        XCTAssertEqual(page.items.last?.text, prompt, "the prompt being sent shows last")
        XCTAssertEqual(chat.drafts.current.text, "half typed on the phone")

        try await TestSupport.held(barrier)
        addTeardownBlock { try await TestSupport.release(barrier) }
        try await TestSupport.eventually { chat.busy && !chat.sending }
        page = try self.page(await serve(.send(key, text: "Also lint", steer: false)))
        XCTAssertEqual(page.queue.map(\.text), ["Also lint"])
        XCTAssertEqual(page.route, .queue)
        try await TestSupport.eventually { queued().count == 1 && !chat.queueBusy }
        XCTAssertEqual(queued().last?.text, "Also lint")

        _ = try self.page(await serve(.send(key, text: "keep it short", steer: true)))
        try await TestSupport.eventually { sends().count == 2 }
        XCTAssertEqual(sends().last?.mode, .steer)
        XCTAssertEqual(chat.drafts.current.text, "half typed on the phone")
        let blank = await serve(.send(key, text: "  ", steer: false))
        XCTAssertEqual(failure(blank)?.code, .invalid)
    }

    /// Stop interrupts the turn and pauses the queue; Resume restores the helper's stopped queue (upstream
    /// testStopAndResume, on a real turn held at a barrier).
    func testStopAndResume() async throws {
        try await start()
        let route = try await liveRoute()
        let (key, chat) = try await heldThread(TestSupport.barrier(), route: route)
        let chatID = try XCTUnwrap(chat.chat)
        let opened = try page(await serve(.thread(key, limit: WatchLimits.threadItems)))
        XCTAssertTrue(opened.canStop)
        _ = try page(await serve(.send(key, text: "Then lint", steer: false)))
        try await TestSupport.eventually { chat.queueItems.first?.helperID != nil }

        _ = try page(await serve(.stop(key)))
        try await TestSupport.eventually {
            asked(on: route) { if case .chat(.stop(let params)) = $0, params.chat == chatID { params } else { nil } }.count == 1
        }
        try await TestSupport.eventually { chat.queueStopped }
        _ = try page(await serve(.resume(key)))
        try await TestSupport.eventually {
            asked(on: route) { if case .chat(.queueResume(let params)) = $0, params.chat == chatID { params } else { nil } }.count == 1
        }
    }

    /// Remove and Send now address the queue's rows by their stable ids; Send now refuses a row no longer queued
    /// (upstream testQueueRemoveAndSendNow on a real held turn; its helper-paused row's refusal is
    /// testAMirroredRowPausedAfterStopIsNotQueuedTwice's).
    func testQueueRemoveAndSendNow() async throws {
        try await start()
        let route = try await liveRoute()
        let (key, chat) = try await heldThread(TestSupport.barrier(), route: route)
        let chatID = try XCTUnwrap(chat.chat)
        for text in ["First", "Second"] { _ = try page(await serve(.send(key, text: text, steer: false))) }
        try await TestSupport.eventually { chat.queueItems.count == 2 && chat.queueItems.allSatisfy { $0.helperID != nil } && !chat.queueBusy }
        let first = try XCTUnwrap(chat.queueRows.first { $0.text == "First" }), second = try XCTUnwrap(chat.queueRows.first { $0.text == "Second" })
        let firstHelper = try XCTUnwrap(chat.queueItems.first { $0.text == "First" }?.helperID)
        let secondHelper = try XCTUnwrap(chat.queueItems.first { $0.text == "Second" }?.helperID)

        _ = try page(await serve(.removeQueued(key, item: first.id)))
        let removed = { self.asked(on: route) { if case .chat(.queueEdit(let params)) = $0, params.chat == chatID, params.text == nil { params } else { nil } } }
        try await TestSupport.eventually { removed().count == 1 }
        XCTAssertEqual(removed().last?.item, firstHelper)

        let started = { self.asked(on: route) { if case .chat(.queueSend(let params)) = $0, params.chat == chatID { params } else { nil } } }
        _ = try page(await serve(.sendQueuedNow(key, item: second.id)))
        try await TestSupport.eventually { started().count == 1 }
        XCTAssertEqual(started().last?.item, secondHelper)
        XCTAssertEqual(started().last?.mode, .steer)

        let gone = await serve(.sendQueuedNow(key, item: first.id))
        XCTAssertEqual(failure(gone)?.code, .notSent)
        XCTAssertEqual(started().count, 1)
    }

    /// Upstream's full redaction equalities, with its real transport's refusal text instead of the scripted abbreviation.
    func testTheHostsAddressStaysOnThePhone() async throws {
        try await start(quiet: true)
        let chatKey = try await realThread()
        let key = WatchConversationKey(host: record.id.uuidString, node: chatKey.node)
        let host = try XCTUnwrap(app.hosts.session(record.id))
        app.hosts.setActive(false)
        await host.disconnect().value
        addTeardownBlock {
            await host.disconnect().value
            try await TestSupport.ask("start-sshd")
        }
        try await TestSupport.ask("stop-sshd")
        let said = "studio refused the connection on its SSH port. Check that SSH (Remote Login on a Mac) is on and the port is right."
        let stop = await serve(.stop(key))
        XCTAssertEqual(failure(stop), WatchFailure(.hostOffline, said))
        guard case .thread(let thread) = await serve(.thread(key, limit: 40)).result else { return XCTFail("Expected a thread page") }
        XCTAssertEqual(thread.reason, said)
    }

    /// The cached row comes from a real helper connection; only the upstream keychain protection fixture is simulated.
    func testABackgroundHostBehindFaceIDAndALockedPhone() async throws {
        try await start(quiet: true)
        let chatKey = try await realThread()
        let key = WatchConversationKey(host: record.id.uuidString, node: chatKey.node)
        guard case .thread = await serve(.thread(key, limit: 40)).result else { return XCTFail("Expected a thread page") }
        let host = try XCTUnwrap(app.hosts.session(record.id))
        guard case .key(let id) = host.host.auth else { return XCTFail("Expected the real fixture key") }
        let vault = try XCTUnwrap(app.hosts.keys.vault as? MemoryVault)
        vault.protect(KeyStore.privateAccount(id), .biometry)
        app.hosts.setActive(false)
        await host.disconnect().value
        holds = []
        XCTAssertEqual(app.conversations.conversations.map(\.key), [chatKey])
        blocked = .faceID
        let first = AppHelper.asked.withLock { $0.count }

        let stop = await serve(.stop(key))
        let refused = try XCTUnwrap(failure(stop))
        XCTAssertEqual(refused, .openPhone(host: "studio"))
        XCTAssertEqual(holds, [record.id])
        guard case .thread(let page) = await serve(.thread(key, limit: 40)).result else { return XCTFail("Expected a thread page") }
        XCTAssertEqual(page.phase, .offline)
        XCTAssertEqual(page.reason, WatchFailure.openPhone(host: "studio").message)

        blocked = nil
        let offline = await serve(.answer(key, request: "approval-1", WatchAnswer(choice: 0)))
        XCTAssertEqual(failure(offline)?.code, .hostOffline)

        locked = true
        vault.locked = true
        blocked = .faceID
        holds = []
        let lockedStop = await serve(.stop(key))
        XCTAssertEqual(failure(lockedStop), .openPhone(host: "studio"))
        guard case .thread(let lockedPage) = await serve(.thread(key, limit: 40)).result else { return XCTFail("Expected a thread page") }
        XCTAssertEqual(lockedPage.phase, .offline)
        XCTAssertEqual(lockedPage.reason, WatchFailure.openPhone(host: "studio").message)
        XCTAssertEqual(holds, [record.id, record.id], "locked, the host is still attempted")
        let requests = AppHelper.asked.withLock { requests in requests.dropFirst(first).filter {
            if $0.route != 0 { return true }
            if case .ssh(.open(_)) = $0.command { return true }
            return false
        } }
        XCTAssertTrue(requests.isEmpty)
    }

    /// Upstream's password-host assertions, with a real quiet login and agent instead of a scripted launch cache.
    func testALockedPhoneServesAPasswordHost() async throws {
        try await start(active: false, password: true)
        locked = true
        // Discover the real conversation before addressing it from the watch; no synthetic cached topology.
        await app.hosts.hold(record.id)
        let chatKey = try await realThread()
        let key = WatchConversationKey(host: record.id.uuidString, node: chatKey.node)
        guard case .thread(let opened) = await serve(.thread(key, limit: 40)).result else { return XCTFail("Expected a thread page") }
        XCTAssertEqual(holds, [record.id], "held though the phone is locked")
        XCTAssertEqual(opened.phase, .live)
        let session = try XCTUnwrap(app.conversations.sessions[chatKey])
        try await TestSupport.eventually(timeout: .seconds(30)) {
            session.terminalAttached && session.transcript.rows.count >= 2 && !session.working
        }
        let route = try XCTUnwrap(app.hosts.session(record.id)?.route)
        let chat = try XCTUnwrap(session.chat)
        let first = AppHelper.asked.withLock { $0.count }
        let sent = await serve(.send(key, text: "Ship it", steer: false))
        XCTAssertNil(failure(sent))
        try await TestSupport.eventually {
            AppHelper.asked.withLock { requests in
                requests.dropFirst(first).filter {
                    guard $0.route == route, case .chat(.send(let params)) = $0.command else { return false }
                    return params.chat == chat
                }.count == 1
            }
        }
    }

    /// Upstream's forward-only marker assertions, with timestamps from two real Claude turns instead of scripted records.
    func testSeenMovesThePhonesMarkerForwardOnly() async throws {
        try await start()
        let chatKey = try await realThread()
        // The app's own activity refresh may list the chat while Claude sits idle before its prompt: a conversation that
        // has said nothing, so its reply is news (0.1.9 `saidNothing`). Upstream's case is a phone that first sees the
        // conversation once it holds a reply: this phone forgets that earlier sight.
        app.conversations.markers.removeAll(host: record.id)
        let key = WatchConversationKey(host: record.id.uuidString, node: chatKey.node)
        guard case .thread = await serve(.thread(key, limit: 40)).result else { return XCTFail("Expected a thread page") }
        try await TestSupport.eventually {
            await self.app.conversations.refresh(host: self.record.id)
            return self.app.conversations.conversations.first { $0.key == chatKey }?.summary.finished == true
        }
        let row = try XCTUnwrap(app.conversations.conversations.first { $0.key == chatKey })
        let first = Int64((try XCTUnwrap(row.summary.lastActivity).timeIntervalSince1970 * 1000).rounded())
        let conversation = ChatConversations.conversation(row.chat)
        let markers = app.conversations.markers
        // First sight is the baseline: what the phone held then, so nothing shows unread. (The list names a row's newest
        // record of any kind, the open thread its newest message: the two times can differ by a record.)
        XCTAssertNotNil(markers.seen(host: record.id, conversation: conversation), "first sight is the baseline")
        XCTAssertFalse(row.unread, "nothing unread at first sight")
        guard case .thread = await serve(.send(key, text: "Also fixed the retry.", steer: false)).result else { return XCTFail("Expected the sent thread") }
        try await TestSupport.eventually(timeout: .seconds(30)) {
            await self.app.conversations.refresh(host: self.record.id)
            guard let row = self.app.conversations.conversations.first(where: { $0.key == chatKey }),
                  let time = row.summary.lastActivity else { return false }
            return row.summary.finished && row.unread && time.timeIntervalSince1970 * 1000 > Double(first)
        }
        let secondRow = try XCTUnwrap(app.conversations.conversations.first { $0.key == chatKey })
        let second = Int64((try XCTUnwrap(secondRow.summary.lastActivity).timeIntervalSince1970 * 1000).rounded())
        let later = Date(timeIntervalSince1970: Double(second) / 1000 + 600)
        guard case .done = await serve(.markSeen(key, through: later)).result else { return XCTFail("done") }
        XCTAssertEqual(markers.seen(host: record.id, conversation: conversation), second, "never past what the phone holds")
        XCTAssertEqual(app.conversations.conversations.first { $0.key == chatKey }?.unread, false)
        _ = await serve(.markSeen(key, through: Date(timeIntervalSince1970: Double(first) / 1000)))
        XCTAssertEqual(markers.seen(host: record.id, conversation: conversation), second, "never back")
    }

    func testOpenShowsTheConversationOnThePhone() async throws {
        try await start()
        let chatKey = try await realThread()
        let key = WatchConversationKey(host: record.id.uuidString, node: chatKey.node)
        let reply = await serve(.openOnPhone(key))
        XCTAssertEqual(reply.result, .opened(.shown))
        XCTAssertEqual(shown, [chatKey])
        let unknown = await serve(.openOnPhone(WatchConversationKey(host: record.id.uuidString, node: "tmux:fixture:99")))
        XCTAssertEqual(failure(unknown)?.code, .noConversation)
        XCTAssertEqual(shown, [chatKey])
    }

    func testOpenShowsNotifiesOrSaysItCannot() async throws {
        try await start()
        let chatKey = try await realThread()
        let node = chatKey.node
        var posted: [RefreshNotification] = [], asked = 0
        func notifications(allowed: Bool, posts: Bool = true) -> WatchBridge.Notifications {
            WatchBridge.Notifications(authorized: { asked += 1; return allowed }, post: { posted.append($0); return posts })
        }
        var opened: [ChatConversationKey] = []
        NotificationRoute.shared.open = { opened.append($0) }
        defer { NotificationRoute.shared.open = nil }

        let shown = await WatchBridge.show(chatKey, in: app, notifications: notifications(allowed: true))
        XCTAssertEqual(shown, .shown)
        XCTAssertEqual(opened, [chatKey])
        XCTAssertEqual(asked, 0, "the foreground needs no notification")

        app.hosts.setActive(false)
        let notified = await WatchBridge.show(chatKey, in: app, notifications: notifications(allowed: true))
        XCTAssertEqual(notified, .notified)
        XCTAssertEqual(posted.map(\.key), [chatKey])
        XCTAssertEqual(posted.first?.id, "watch-open:\(record.id.uuidString):\(node)")
        XCTAssertEqual(posted.first?.body, "Opened from your Apple Watch.")

        let off = await WatchBridge.show(chatKey, in: app, notifications: notifications(allowed: false))
        XCTAssertEqual(off, .unavailable)
        XCTAssertEqual(posted.count, 1, "nothing posted without permission")
        let failed = await WatchBridge.show(chatKey, in: app, notifications: notifications(allowed: true, posts: false))
        XCTAssertEqual(failed, .unavailable)
        XCTAssertEqual(opened, [chatKey], "the background opens nothing by itself")
    }

    func testARetriedRequestSendsOnce() async throws {
        try await start()
        let (key, _) = try await readyThread()
        let start = AppHelper.asked.withLock { $0.count }
        let send = WatchAction.send(key, text: "Deploy it", steer: false)
        let first = Task { await self.serve(send, id: "request-1") }
        let during = Task { await self.serve(send, id: "request-1") }
        let replies = [await first.value, await during.value]
        XCTAssertEqual(replies[0], replies[1])
        let after = await serve(send, id: "request-1")
        XCTAssertEqual(after, replies[0])
        try await TestSupport.eventually {
            AppHelper.asked.withLock { $0.dropFirst(start).filter { if case .chat(.send) = $0.command { true } else { false } }.count } == 1
        }
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertEqual(AppHelper.asked.withLock {
            $0.dropFirst(start).filter { if case .chat(.send) = $0.command { true } else { false } }.count
        }, 1)
        XCTAssertEqual(after.id, "request-1")
    }

    func testARequestThatLostToTheBudgetChangesNothing() async throws {
        try await start()
        let (key, chat) = try await readyThread()
        let start = AppHelper.asked.withLock { $0.count }
        let late = Task { await self.serve(.send(key, text: "Too late", steer: false), id: "late-1") }
        late.cancel()
        let abandoned = await late.value
        XCTAssertEqual(failure(abandoned)?.code, .timedOut)
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertTrue(AppHelper.asked.withLock {
            $0.dropFirst(start).filter { if case .chat(.send) = $0.command { true } else { false } }.isEmpty
        })
        XCTAssertNil(chat.optimisticPrompt)

        _ = try page(await serve(.send(key, text: "Too late", steer: false), id: "late-1"))
        try await TestSupport.eventually {
            AppHelper.asked.withLock { $0.dropFirst(start).filter { if case .chat(.send) = $0.command { true } else { false } }.count } == 1
        }
    }

    func testHelloAndAThreadPageThatFitsAReply() async throws {
        try await start()
        guard case .snapshot(let snapshot) = await serve(.hello).result else { return XCTFail("a snapshot") }
        XCTAssertEqual(snapshot.hosts.map(\.name), ["studio"])

        let host = try XCTUnwrap(app.hosts.session(record.id))
        try await TestSupport.eventually { host.link.isConnected }
        let route = try XCTUnwrap(host.route)
        let row = try await TestSupport.claude("Say hello for the case", route: route, mux: .tmux)
        let terminal = try XCTUnwrap(row.terminal)
        let seed = MobileChatSession(key: ChatConversationKey(host: record.id, node: "native:\(terminal)"), hostName: "studio",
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
        try await TestSupport.eventually { host.topology?.nodes[UInt64(terminal)] != nil }
        let tab = try XCTUnwrap(host.topology?.nodes[UInt64(terminal)]?.parent)
        try await Mux.send(Api.Commands.MuxRename.self, .init(node: try Mux.node(tab), name: "zsh"), route: route)
        try await TestSupport.eventually {
            await self.app.conversations.refresh(host: self.record.id)
            return self.app.conversations.conversations.contains { $0.terminal == UInt64(terminal) && $0.name == "zsh" }
        }
        let conversation = try XCTUnwrap(app.conversations.conversations.first { $0.terminal == UInt64(terminal) })
        let key = WatchConversationKey(host: record.id.uuidString, node: conversation.key.node)
        let result = await serve(.thread(key, limit: WatchLimits.threadItems))
        guard case .thread(let page) = result.result else { return XCTFail("a thread: \(result.result)") }
        XCTAssertEqual(holds, [record.id], "held before its session was touched")
        XCTAssertEqual(page.key, key)
        XCTAssertEqual(page.phase, .live)
        XCTAssertEqual(page.title, "zsh", "the Agents row's name")
        XCTAssertEqual(page.items.filter { $0.kind == .agent }.compactMap(\.caption), ["5 steps · 1m 26s", "4 steps · 52s"])
        XCTAssertEqual(page.items.map(\.kind), [.user, .agent, .user, .agent], "the messages, no tool lines")

        let reply = WatchReply(id: "r1", .thread(page))
        XCTAssertLessThanOrEqual(WatchCodec.size(reply), WatchLimits.replyBytes)
        XCTAssertEqual(try WatchCodec.value(WatchReply.self, in: WatchCodec.message(reply)), reply)
    }

    /// Upstream : a row the helper paused after Stop is mirrored to the watch without a Send, and neither the
    /// watch's Send now nor the phone's resend queues it a second time, on a real Claude turn held at a barrier.
    func testAMirroredRowPausedAfterStopIsNotQueuedTwice() async throws {
        try await start()
        let route = try await liveRoute()
        let (key, chat) = try await heldThread(TestSupport.barrier(), route: route)
        let chatID = try XCTUnwrap(chat.chat)
        func queuedCalls() -> Int {
            asked(on: route) { if case .chat(.queueAdd(let params)) = $0, params.chat == chatID { params } else { nil } }.count
        }
        guard case .thread = await serve(.send(key, text: "Then lint", steer: false)).result else { return XCTFail("a thread") }
        try await TestSupport.eventually { queuedCalls() == 1 && chat.queueItems.first?.helperID != nil }
        let held = try XCTUnwrap(chat.queueItems.first?.helperID)
        guard case .thread = await serve(.stop(key)).result else { return XCTFail("a thread") }
        try await TestSupport.eventually {
            asked(on: route) { if case .chat(.stop(let params)) = $0, params.chat == chatID { params } else { nil } }.count == 1
                && !chat.stopping
        }
        try await TestSupport.eventually { chat.queueRows.first?.status == "Paused after Stop." }
        let row = try XCTUnwrap(chat.queueRows.first)
        XCTAssertFalse(chat.canResend(row), "the helper's pause, not the device's")
        guard case .thread(let listed) = await serve(.thread(key, limit: WatchLimits.threadItems)).result else { return XCTFail("a thread") }
        XCTAssertEqual(listed.queue.first?.canSendNow, false, "no swipe Send on the watch")
        let refused = await serve(.sendQueuedNow(key, item: row.id))
        XCTAssertEqual(failure(refused)?.code, .notSent)
        chat.resendQueued(row)
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertEqual(queuedCalls(), 1, "queued once")
        XCTAssertEqual(chat.queueItems.first?.helperID, held)
    }

    func testUnknownConversationsAndKinds() async throws {
        try await start()
        let unknownNode = await serve(.thread(WatchConversationKey(host: record.id.uuidString, node: "tmux:fixture:99"), limit: 40))
        XCTAssertEqual(failure(unknownNode)?.code, .noConversation)
        let badHost = await serve(.stop(WatchConversationKey(host: "not-a-host", node: node)))
        XCTAssertEqual(failure(badHost)?.code, .noConversation)
        let unknownSeen = await serve(.markSeen(WatchConversationKey(host: UUID().uuidString, node: node), through: Date()))
        XCTAssertEqual(failure(unknownSeen)?.code, .noConversation)
        let unknownKind = await serve(.unknown("terminal.screen"))
        XCTAssertEqual(failure(unknownKind)?.code, .unsupported)
        let newer = await server.serve(WatchRequest(.hello, version: WatchProtocol.version + 1)) { self.snapshot() }
        XCTAssertEqual(failure(newer)?.code, .unsupported)
    }

    func testConnectLiftsADisconnectInTheForeground() async throws {
        try await start()
        let host = try XCTUnwrap(app.hosts.session(record.id))
        try await TestSupport.eventually { host.link == .connected }
        host.park()
        XCTAssertEqual(host.link, .disconnected)

        _ = await serve(.refresh(host: nil))
        XCTAssertTrue(host.parked, "pull to refresh is not Connect")
        XCTAssertEqual(host.link, .disconnected)

        let reply = await serve(.refresh(host: record.id.uuidString))
        guard case .snapshot = reply.result else { return XCTFail("Expected the lists, got \(reply.result)") }
        XCTAssertFalse(host.parked)
        try await TestSupport.eventually { host.link == .connected }
        XCTAssertTrue(holds.isEmpty, "the foreground connects the live session")
    }

    func testUndoTakesAReviewBackOnlyInItsWindow() async throws {
        var now = Date(timeIntervalSince1970: 1_800_000_000)
        let reviews = WatchReviewEvents(clock: { now })
        let chatKey = ChatConversationKey(host: record.id, node: node)
        let composition = ResilienceFixture.composition(ResilienceFixture.sessions([], active: false))
        server = WatchRequestServer(composition: composition, hold: { _ in }, reviews: reviews)
        var undone = 0
        let id = reviews.post(key: chatKey, agent: "claude", title: "Docs", comments: 3, files: 2, window: 8) { undone += 1; return true }
        XCTAssertEqual(reviews.open(at: now).map(\.id), [id])
        let undo = await serve(.undoReview(id: id))
        XCTAssertEqual(undo.result, .done)
        XCTAssertEqual(undone, 1)
        XCTAssertTrue(reviews.open(at: now).isEmpty)
        let again = await serve(.undoReview(id: id))
        XCTAssertEqual(failure(again)?.code, .requestEnded, "gone after its undo")

        let late = reviews.post(key: chatKey, agent: "claude", title: "Docs", comments: 1, files: 1, window: 8) { undone += 1; return true }
        now = now.addingTimeInterval(9)
        XCTAssertTrue(reviews.open(at: now).isEmpty, "the snapshot leaves it out once its window closed")
        let tooLate = await serve(.undoReview(id: late))
        XCTAssertEqual(failure(tooLate), WatchRequestServer.reviewRead)
        XCTAssertEqual(undone, 1)

        let refused = reviews.post(key: chatKey, agent: "claude", title: "Docs", comments: 1, files: 1, window: 8) { false }
        let refusal = await serve(.undoReview(id: refused))
        XCTAssertEqual(failure(refusal)?.code, .requestEnded, "the agent had it already")
        reviews.finished(refused)
        XCTAssertFalse(reviews.events.contains { $0.id == refused })
    }

}

extension WatchRequestServerTests {
    func testConnectLiftsADisconnectInTheBackground() async throws {
        try await start(active: false)
        let host = try XCTUnwrap(app.hosts.session(record.id))
        host.park()

        _ = await serve(.refresh(host: nil))
        XCTAssertEqual(holds, [record.id])
        XCTAssertTrue(host.parked)
        XCTAssertEqual(host.link, .disconnected, "the hold skips a disconnected host")

        _ = await serve(.refresh(host: record.id.uuidString))
        XCTAssertEqual(holds, [record.id, record.id])
        XCTAssertFalse(host.parked)
        try await TestSupport.eventually { host.link == .connected }
    }
}

extension WatchRequestServerTests {
    func testAMessageTheAgentRefusedStaysQueuedOnThePhone() async throws {
        try await start()
        let host = try XCTUnwrap(app.hosts.session(record.id))
        try await TestSupport.eventually { host.link.isConnected }
        let route = try XCTUnwrap(host.route)
        let native = try await TestSupport.claude("Say hello for the case", route: route, mux: .tmux)
        let terminal = try XCTUnwrap(native.terminal)
        try await TestSupport.eventually {
            await self.app.conversations.refresh(host: self.record.id)
            return self.app.conversations.conversations.contains { $0.terminal == UInt64(terminal) }
        }
        let conversation = try XCTUnwrap(app.conversations.conversations.first { $0.terminal == UInt64(terminal) })
        let key = WatchConversationKey(host: record.id.uuidString, node: conversation.key.node)
        let chat = app.conversations.session(for: conversation.key)
        try await TestSupport.eventually {
            chat.phase == .verified && chat.terminalAttached && chat.transcript.rows.count >= 2 && !chat.working
        }
        let chatID = try XCTUnwrap(chat.chat)
        func sends() -> [Api.ChatSendParams] {
            AppHelper.asked.withLock { requests in requests.compactMap {
                guard $0.route == route, case .chat(.send(let params)) = $0.command, params.chat == chatID else { return nil }
                return params
            } }
        }
        func queued() -> [Api.ChatQueueAddParams] {
            AppHelper.asked.withLock { requests in requests.compactMap {
                guard $0.route == route, case .chat(.queueAdd(let params)) = $0.command, params.chat == chatID else { return nil }
                return params
            } }
        }
        try await TestSupport.openModelMenu(chat, pane: terminal, route: route)
        let refused = "Then run the tests"
        guard case .thread = await serve(.send(key, text: refused, steer: false)).result else { return XCTFail("a thread") }
        try await TestSupport.eventually { sends().count == 2 && !chat.sending }
        try await TestSupport.eventually { chat.queueRows.count == 1 }
        let row = try XCTUnwrap(chat.queueRows.first)
        XCTAssertEqual(row.text, refused)
        XCTAssertEqual(row.status, "Not sent: \(chat.agentName) was not ready for input. Send it again or discard it.")
        XCTAssertTrue(queued().isEmpty, "nothing sent again by itself")
        XCTAssertNil(chat.failure, "the row says why, once; no composer's \"draft is preserved\"")
        guard case .thread(let listed) = await serve(.thread(key, limit: WatchLimits.threadItems)).result else { return XCTFail("a thread") }
        XCTAssertEqual(listed.queue.map(\.text), [refused])
        XCTAssertEqual(listed.queue.first?.status, row.status)
        XCTAssertEqual(listed.queue.first?.canSendNow, true, "the watch offers Send")
        XCTAssertEqual(listed.route, .queue, "what follows waits behind it")

        try await TestSupport.type("\u{1B}", pane: terminal, route: route)
        guard case .thread = await serve(.sendQueuedNow(key, item: row.id)).result else { return XCTFail("a thread") }
        try await TestSupport.eventually { queued().count == 1 }
        XCTAssertEqual(queued().last?.text, refused)
        XCTAssertEqual(sends().count, 2)
    }
}


extension WatchRequestServerTests {
    func testTheComposersTextKeepsItsDraftAndAMaybeSentMessageIsUncertain() async throws {
        // The fixture holds the host's UDP helper to lose a reply: UDP is the user's choice per host, off until chosen.
        record.udp = true
        try await start()
        let host = try XCTUnwrap(app.hosts.session(record.id))
        try await TestSupport.eventually { host.link.isConnected }
        let route = try XCTUnwrap(host.route)
        let native = try await TestSupport.claude("Say hello for the case", route: route, mux: .tmux)
        let terminal = try XCTUnwrap(native.terminal)
        try await TestSupport.eventually {
            await self.app.conversations.refresh(host: self.record.id)
            return self.app.conversations.conversations.contains { $0.terminal == UInt64(terminal) }
        }
        let conversation = try XCTUnwrap(app.conversations.conversations.first { $0.terminal == UInt64(terminal) })
        let key = WatchConversationKey(host: record.id.uuidString, node: conversation.key.node)
        let chat = app.conversations.session(for: conversation.key)
        try await TestSupport.eventually {
            chat.phase == .verified && chat.terminalAttached && chat.transcript.rows.count >= 2 && !chat.working
        }
        let chatID = try XCTUnwrap(chat.chat)
        func sends() -> [Api.ChatSendParams] {
            AppHelper.asked.withLock { requests in requests.compactMap {
                guard $0.route == route, case .chat(.send(let params)) = $0.command, params.chat == chatID else { return nil }
                return params
            } }
        }
        try await TestSupport.openModelMenu(chat, pane: terminal, route: route)
        chat.drafts.edit(text: "typed on the phone")
        chat.send()
        try await TestSupport.eventually { sends().count == 2 && !chat.sending && chat.failure != nil }
        XCTAssertEqual(chat.drafts.current.text, "typed on the phone")
        XCTAssertTrue(chat.queueItems.isEmpty)

        try await TestSupport.type("\u{1B}", pane: terminal, route: route)
        try await TestSupport.eventually { chat.attention == nil && chat.route(steer: false) == .prompt }
        // Hold only this fixture's real remote helper so Disconnect can lose the send's reply.
        addTeardownBlock { try await TestSupport.ask("fixture-helper", text: "resume") }
        try await TestSupport.ask("fixture-helper", text: "pause")
        guard case .thread = await serve(.send(key, text: "Maybe sent", steer: false)).result else { return XCTFail("a thread") }
        try await TestSupport.eventually { sends().count == 3 && chat.sending }
        _ = try await AppHelper.call(Api.Commands.SshClose.self, .init(route: route))
        try await TestSupport.ask("fixture-helper", text: "resume")
        try await TestSupport.eventually { !chat.queueItems.isEmpty }
        XCTAssertEqual(chat.queueItems.map(\.text), ["Maybe sent"])
        XCTAssertEqual(chat.queueItems.first?.state,
                       .uncertain("The host may have taken this message. Check the thread, then send or discard it."))
    }
}
