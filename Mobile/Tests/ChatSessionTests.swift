import DispatchCore
import DispatchLink
import DispatchWire
import Foundation
import SwiftUI
import Synchronization
import UIKit
import XCTest
@testable import DispatchMobile

/// `MobileChatSession` on a real Claude Code conversation of the fixture's host (`TestSupport.claude`: Claude Code
/// against the fixture's local Messages API, which answers "Local Claude fixture reply: <prompt>", asks to run a command
/// for a prompt that says "tool" and asks questions for one that says "question"), and its pure parts.
@MainActor
final class ChatSessionTests: RecordedCase {

    func testACodexConversationFollowsItsThreadIdAndAsksForHookTrust() async throws {
        let helper = ScriptedHelper()
        script(helper)
        var provisional = ChatFixture.binding
        provisional["session"] = ""
        let chat = MobileChatSession(key: ChatConversationKey(host: UUID(), node: ChatFixture.node), hostName: "mba2",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()),
                                     outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        let binding = try JSONDecoder().decode(HelperTopology.Binding.self, from: JSONSerialization.data(withJSONObject: provisional))
        chat.update(terminal: 7, binding: binding)
        chat.update(link: .connected, client: helper.client)
        try await TestSupport.eventually { helper.subscription("chat.open") != nil }
        helper.notify(helper.subscription("chat.open")!, "chat.history",
                      ChatFixture.history(session: "", key: "codex", state: ChatFixture.state(busy: false), binding: provisional))
        try await TestSupport.eventually { chat.phase == .verified }
        XCTAssertNil(chat.conversation)
        XCTAssertFalse(chat.approvalInTerminal, "A Codex chat with nothing to approve says nothing")
        // The first prompt names the thread: the topology's binding changes and the chat reopens on it.
        chat.update(terminal: 7, binding: ChatFixture.topologyBinding)
        try await TestSupport.eventually { helper.requests("chat.open").count == 2 }
        helper.notify(helper.subscription("chat.open")!, "chat.history",
                      ChatFixture.history(key: "codex", records: try ChatFixture.records("codex-formatting-0.154.0")))
        try await TestSupport.eventually { chat.conversation == self.conversation && !chat.transcript.isEmpty }
        // Codex asks an approval in its own terminal (its hooks untrusted): the thread says so, and no longer once it
        // has been answered there.
        var asking = ChatFixture.state(busy: true, attention: "Codex needs approval in Terminal.")
        asking["dialog"] = "approval"
        helper.notify(helper.subscription("chat.open")!, "chat.state", ["terminal": 7, "session": conversation, "state": asking])
        try await TestSupport.eventually { chat.approvalInTerminal }
        helper.notify(helper.subscription("chat.open")!, "chat.state", ["terminal": 7, "session": conversation, "state": ChatFixture.state(busy: true)])
        try await TestSupport.eventually { !chat.approvalInTerminal }
    }

    func testAHistoryNamingAnotherProcessIsRefused() async throws {
        let helper = ScriptedHelper()
        script(helper)
        let chat = MobileChatSession.scripted(helper)
        try await TestSupport.eventually { helper.subscription("chat.open") != nil }
        var other = ChatFixture.binding
        other["pid"] = 9999
        helper.notify(helper.subscription("chat.open")!, "chat.history",
                      ChatFixture.history(records: try ChatFixture.records("claude-thread"), binding: other))
        try await TestSupport.eventually { chat.phase != .opening }
        guard case .paused = chat.phase else { return XCTFail("Expected input paused, got \(chat.phase)") }
        XCTAssertTrue(chat.transcript.isEmpty)
        XCTAssertEqual(chat.route(steer: false), .outbox)
    }

    /// The helper seals a chat's older records in blocks as it goes on. A seal can leave only a new message among the open
    /// records, which then share nothing with the shown ones: the conversation stays, with every record in its order.
    func testABlockSealedWithANewMessageKeepsTheConversation() async throws {
        let helper = ScriptedHelper()
        script(helper)
        let chat = MobileChatSession.scripted(helper)
        try await TestSupport.eventually { helper.subscription("chat.open") != nil }
        func turn(_ number: Int, answered: Bool = true) -> [[String: Any]] {
            let turn = "t\(number)"
            let asked = [ChatFixture.record("s\(number)", "turn_started", turn: turn), ChatFixture.record("u\(number)", "user", turn: turn, text: "Question \(number)")]
            return answered ? asked + [ChatFixture.record("a\(number)", "assistant", turn: turn, text: "Answer \(number)"),
                                       ChatFixture.record("e\(number)", "turn_ended", turn: turn)] : asked
        }
        func shown() -> [String] { chat.transcript.turns.flatMap(\.items).map(\.id) }
        helper.notify(helper.subscription("chat.open")!, "chat.history", ChatFixture.history(records: turn(1)))
        try await TestSupport.eventually { shown() == ["u1", "a1"] }
        helper.publish(turn(2, answered: false), sealing: 4)
        try await TestSupport.eventually(diagnostic: "\(shown())") { shown() == ["u1", "a1", "u2"] }
        XCTAssertEqual(helper.requests("chat.block").map { $0.params["index"] as? Int }, [0])
        // Records that came and were sealed in one step were never among the open ones: they are read from their block.
        helper.publish(Array(turn(2).suffix(2)) + turn(3) + turn(4, answered: false), sealing: 8)
        try await TestSupport.eventually(diagnostic: "\(shown())") { shown() == ["u1", "a1", "u2", "a2", "u3", "a3", "u4"] }
        XCTAssertEqual(helper.requests("chat.block").map { $0.params["index"] as? Int }, [0, 1])
        // Another branch is not the same conversation going on: it takes the place of what was shown.
        helper.publish(turn(9), replacing: true)
        try await TestSupport.eventually(diagnostic: "\(shown())") { shown() == ["u9", "a9"] }
    }

    /// A chat whose listing the helper could not send (larger than its link carries) pauses with the too-large message
    /// and keeps what it showed, instead of showing an empty chat.
    func testAListingTooLargeForTheLinkPausesWithTheMessage() async throws {
        let helper = ScriptedHelper()
        script(helper)
        let chat = try await opened(helper, records: try ChatFixture.records("claude-thread"))
        let shown = texts(chat)
        XCTAssertFalse(shown.isEmpty)
        helper.sendTooLargeListing()
        try await TestSupport.eventually { chat.phase != .verified }
        XCTAssertEqual(chat.phase, .paused(HelperFailure.tooLarge.message))
        XCTAssertEqual(texts(chat), shown, "What it showed stays")
    }

    /// Records the helper could not send (larger than its link carries) end the open's wait with the too-large message
    /// instead of loading forever.
    func testRecordsTooLargeForTheLinkEndTheWaitWithTheMessage() async throws {
        let helper = ScriptedHelper()
        script(helper)
        let chat = MobileChatSession.scripted(helper)
        try await TestSupport.eventually { helper.subscription("chat.open") != nil }
        helper.notify(helper.subscription("chat.open")!, "chat.history", ChatFixture.history(state: ChatFixture.state(busy: false), pending: true))
        try await TestSupport.eventually(diagnostic: "The open records were never asked for") { helper.recordsOpen }
        helper.sendTooLargeRecords()
        try await TestSupport.eventually { if case .paused = chat.phase { return true }; return false }
        XCTAssertEqual(chat.phase, .paused(HelperFailure.tooLarge.message))
        XCTAssertFalse(chat.loadingHistory)
    }

    func testAQueuedAttachmentMessageIsNotTakenForAnother() async throws {
        let key = ChatConversationKey(host: UUID(), node: ChatFixture.node)
        let gone = UUID()
        let chart = "/Users/sam/.dispatch/attachments/0123456789abcdef0123456789abcdef/chart.png"
        let deck = "/Users/sam/.dispatch/attachments/fedcba9876543210fedcba9876543210/deck.png"
        let outbox = ChatOutbox(store: ChatOutboxMemoryStore([
            ChatOutboxItem(key: key, conversation: nil, text: "Look", state: .queued(id: "q-1", revision: 1, helper: gone),
                           attachments: [ChatAttachment(id: "a1", name: "deck.png", kind: .image, size: 1, path: deck)]),
            ChatOutboxItem(key: key, conversation: nil, text: "", state: .queued(id: "q-2", revision: 1, helper: gone),
                           attachments: [ChatAttachment(id: "a2", name: "chart.png", kind: .image, size: 1, path: chart)])]))
        let helper = ScriptedHelper()
        script(helper) { request in
            request.method == "queue.list" ? .result([ChatFixture.queued("h-1", "Look")]) : nil
        }
        let chat = MobileChatSession.scripted(helper, host: key.host, outbox: outbox)
        try await TestSupport.eventually { helper.subscription("chat.open") != nil }
        let now = Int64(Date().timeIntervalSince1970 * 1000)
        var sent = ChatFixture.record("user-e3b0", "user", turn: "p1", text: "", time: now - 1000)
        sent["blocks"] = [["kind": "image", "language": NSNull(), "text": "chart.png", "path": chart]]
        helper.notify(helper.subscription("chat.open")!, "chat.history", ChatFixture.history(state: ChatFixture.state(busy: false), pending: true))
        helper.notify(helper.subscription("chat.open")!, "chat.history", ChatFixture.history(records: [
            ChatFixture.record("p1:started", "turn_started", turn: "p1", time: now - 1000), sent]))
        try await TestSupport.eventually { chat.queueItems.count == 1 }
        let left = try XCTUnwrap(chat.queueItems.first)
        XCTAssertEqual(left.text, "Look", "The image-only message the transcript shows was sent; the other was not")
        XCTAssertNil(left.helperID, "A helper row without attachments is another message")
        XCTAssertNotNil(left.pauseReason, "The head may have been sending: the user decides")
        XCTAssertTrue(helper.requests("queue.add").isEmpty)
    }

    func testAnUnattachedTerminalSaysSoInsteadOfARawError() async throws {
        let helper = ScriptedHelper()
        script(helper) { request in
            request.method == "chat.send" ? .error(code: "terminal_unavailable", message: "The terminal shows no screen to act on") : nil
        }
        let chat = try await opened(helper, records: [])
        chat.drafts.edit(text: "hello")
        chat.send()
        try await TestSupport.eventually { chat.failure != nil }
        XCTAssertEqual(chat.failure, "The terminal is not attached yet, so Claude Code cannot take input. Your draft is preserved.")
        XCTAssertEqual(helper.requests("chat.send").count, 1)
    }

    /// The agent refused a message for a reason that passes, with nothing typed: it waits in the queue and goes, and the
    /// user has nothing to do. It came back to the composer with an error.
    func testAMessageRefusedForNowWaitsInTheQueueAndGoes() async throws {
        let helper = ScriptedHelper()
        script(helper) { request in
            switch request.method {
            case "chat.send": .error(code: "not_ready", message: "Antigravity's prompt is not showing.")
            case "queue.add": .result(ChatFixture.queued("h-1", "hello"))
            default: nil
            }
        }
        let chat = try await opened(helper, records: [])
        chat.drafts.edit(text: "hello")
        chat.send()
        try await TestSupport.eventually { chat.queueItems.count == 1 }
        XCTAssertNil(chat.failure)
        XCTAssertEqual(chat.drafts.current.text, "")
        XCTAssertNil(chat.optimisticPrompt)
        XCTAssertFalse(chat.working)
        try await TestSupport.eventually { chat.queueItems.first?.helperID == "h-1" }
        XCTAssertEqual(helper.requests("chat.send").count, 1)
        XCTAssertEqual(helper.requests("queue.add").count, 1)
    }

    /// A draft that came back from a send of unknown outcome goes once the transcript shows the message, and stays when
    /// only an earlier message says the same.
    func testAnUncertainMessageTheTranscriptShowsLeavesTheComposer() async throws {
        let time: Int64 = 946_700_000_000
        for repeated in [false, true] {
            let helper = ScriptedHelper()
            script(helper) { $0.method == "chat.send" ? .result(ChatFixture.sent(written: false, mayHaveSent: true, reason: "lost")) : nil }
            let earlier = ChatFixture.record("user-a", "user", turn: "a", text: repeated ? "deploy it" : "hello", time: time)
            let chat = try await opened(helper, records: [earlier])
            chat.drafts.edit(text: "deploy it")
            chat.send()
            try await TestSupport.eventually { chat.failure != nil && !chat.sending }
            XCTAssertEqual(chat.drafts.current.text, "deploy it")
            let late = ChatFixture.record("user-b", "user", turn: "b", text: "deploy it", time: time + 60_000)
            chat.receive(live: try JSONDecoder().decode([HelperChat.Record].self, from: JSONSerialization.data(withJSONObject: [late])))
            XCTAssertEqual(chat.drafts.current.text, repeated ? "deploy it" : "", "repeated=\(repeated)")
            XCTAssertEqual(chat.failure == nil, !repeated)
        }
    }

    /// An open nothing answers is asked again, and a message the agent took and never showed stops holding the thread.
    func testAChatThatStaysStuckRecoversByItself() async throws {
        (ChatRecovery.enabled, ChatRecovery.limits) = (true, .init(opening: 0.3, acknowledgement: 0.3, working: 60))
        defer { (ChatRecovery.enabled, ChatRecovery.limits) = (false, .init()) }
        let helper = ScriptedHelper()
        script(helper) { $0.method == "chat.send" ? .result(ChatFixture.sent()) : nil }
        let chat = MobileChatSession.scripted(helper)
        try await TestSupport.eventually { helper.requests("chat.open").count >= 2 }
        XCTAssertEqual(chat.phase, .opening)
        try await TestSupport.eventually {
            if let id = helper.subscription("chat.open") {
                helper.notify(id, "chat.history", ChatFixture.history(session: self.conversation, key: "claude", records: []))
            }
            return chat.phase == .verified && !chat.loadingHistory
        }
        chat.drafts.edit(text: "hello")
        chat.send()
        XCTAssertTrue(chat.working)
        try await TestSupport.eventually { !chat.working && !helper.requests("chat.get").isEmpty }
        XCTAssertEqual(chat.failure, "Claude Code has not started on your last message. If it does not appear, check Terminal.")
        XCTAssertEqual(helper.requests("chat.send").count, 1, "It is never sent again")
    }

    /// A long conversation's page comes again as a prompt starts a turn, and is the first to hold that prompt: it takes
    /// its bubble's place (once shown twice, the copy last for good) and the agent stops working with its turn. An
    /// earlier message of the same words does not.
    func testAPageThatHoldsTheSentPromptConfirmsIt() async throws {
        let helper = ScriptedHelper()
        script(helper) { $0.method == "chat.send" ? .result(ChatFixture.sent(mayHaveSent: true)) : nil }
        func turn(_ id: String, _ text: String, at time: Int64, ended: Bool = true) -> [[String: Any]] {
            [ChatFixture.record("\(id):started", "turn_started", turn: id, time: time, completed: false),
             ChatFixture.record("user-\(id)", "user", turn: id, text: text, time: time),
             ChatFixture.record("reply-\(id)", "assistant", turn: id, text: "Done \(id).", time: time + 1000)]
                + (ended ? [ChatFixture.record("\(id):ended", "turn_ended", turn: id, time: time + 2000)] : [])
        }
        func page(_ records: [[String: Any]]) throws -> HelperChat.Page {
            .init(records: try JSONDecoder().decode([HelperChat.Record].self, from: JSONSerialization.data(withJSONObject: records)),
                  earlier: "cursor", state: nil, snapshot: nil)
        }
        let first = turn("a", "yes", at: 946_700_000_000), second = turn("b", "And the docs?", at: 946_700_100_000)
        let chat = try await opened(helper, records: first + second)
        XCTAssertFalse(chat.working)

        for (id, over) in [("c", false), ("d", true)] {
            let shown = chat.transcript.rows.map(\.id), before = id == "c" ? first + second : first + second + turn("c", "yes", at: 946_700_200_000)
            chat.drafts.edit(text: "yes")
            chat.send()
            let bubble = try XCTUnwrap(chat.optimisticPrompt?.id)
            chat.receive(page: try page(before))
            XCTAssertEqual(chat.optimisticPrompt?.id, bubble, "an earlier yes is not this one")
            XCTAssertEqual(chat.transcript.rows.map(\.id), shown, "a message sent here keeps its row")
            XCTAssertTrue(chat.working)

            // Codex's and Claude's busy state may come before the page; the page alone must do.
            chat.receive(page: try page(before + turn(id, "yes", at: 946_700_000_000 + (id == "c" ? 200_000 : 300_000), ended: over)))
            XCTAssertNil(chat.optimisticPrompt)
            XCTAssertEqual(chat.transcript.rows.suffix(2).map(\.item.text), ["yes", "Done \(id)."])
            XCTAssertEqual(chat.transcript.rows.suffix(2).first?.id, bubble, "the bubble's own row")
            XCTAssertEqual(chat.working, !over, "until its turn is over")
            chat.receive(state: .init(busy: true, activity: "working", compacting: false))
            chat.receive(state: .init(busy: false, activity: "idle", compacting: false))
            XCTAssertFalse(chat.working)
            try await TestSupport.eventually { !chat.sending }
        }
        XCTAssertEqual(helper.requests("chat.send").count, 2)
    }

    /// A page that reads the conversation again merges, as on the Mac: the earlier pages the user read stay, and only what
    /// the page proves gone leaves. One that shares nothing is another branch.
    func testAPageReadAgainKeepsTheEarlierPagesRead() async throws {
        let helper = ScriptedHelper()
        script(helper)
        func turn(_ id: String) -> [[String: Any]] {
            [ChatFixture.record("\(id):started", "turn_started", turn: id), ChatFixture.record("user-\(id)", "user", turn: id, text: "Ask \(id)"),
             ChatFixture.record("reply-\(id)", "assistant", turn: id, text: "Done \(id)."), ChatFixture.record("\(id):ended", "turn_ended", turn: id)]
        }
        func page(_ turns: [String], earlier: String? = "cursor") throws -> HelperChat.Page {
            .init(records: try JSONDecoder().decode([HelperChat.Record].self, from: JSONSerialization.data(withJSONObject: turns.flatMap(turn))),
                  earlier: earlier, state: nil, snapshot: nil)
        }
        let chat = try await opened(helper, records: ["a", "b", "c", "d"].flatMap(turn))
        func shown() -> [String] { chat.transcript.turns.map(\.id) }
        chat.receive(page: try page(["c", "d", "e"]))
        XCTAssertEqual(shown(), ["a", "b", "c", "d", "e"], "the page starts later than what was read")
        chat.receive(page: try page(["c", "e"]))
        XCTAssertEqual(shown(), ["a", "b", "c", "e"], "gone from within the page's range")
        chat.receive(page: try page([], earlier: nil))
        XCTAssertEqual(shown(), ["a", "b", "c", "e"], "an empty read proves nothing")
        chat.receive(page: try page(["c", "e"], earlier: nil))
        XCTAssertEqual(shown(), ["c", "e"], "the page reaches the start")
        chat.receive(page: try page(["x"]))
        XCTAssertEqual(shown(), ["x"], "another branch")
    }

    /// A Codex without a queue Dispatch reaches answers `not_ready` for good: after a few tries the phone sends the queued
    /// message itself, once Codex is idle, and once.
    func testAMessageForACodexWithoutAQueueGoesOnceItIsIdle() async throws {
        let helper = ScriptedHelper()
        script(helper) { request in
            switch request.method {
            case "queue.add": .error(code: "not_ready", message: "The agent is not connected yet.")
            case "chat.send": .result(ChatFixture.sent())
            default: nil
            }
        }
        let chat = try await opened(helper, records: [], state: ChatFixture.state(busy: true), key: "codex")
        chat.drafts.edit(text: "after this turn")
        chat.send()
        try await TestSupport.eventually(timeout: .seconds(15)) { helper.requests("queue.add").count >= 4 }
        XCTAssertEqual(helper.requests("chat.send").count, 0, "Codex still works")
        XCTAssertEqual(chat.queueRows.map(\.text), ["after this turn"])
        chat.receive(state: .init(busy: false, activity: "idle", compacting: false))
        try await TestSupport.eventually(timeout: .seconds(10)) { chat.queueRows.isEmpty }
        XCTAssertEqual(helper.requests("chat.send").map { $0.params["text"] as? String }, ["after this turn"])
    }

    /// Ready-made messages show once the agent has answered and is done, over an empty composer.
    func testQuickMessagesAreOfferedOnlyToAnAgentThatIsDone() async throws {
        let helper = ScriptedHelper()
        script(helper)
        let asked = [ChatFixture.record("s1", "turn_started", turn: "t1"), ChatFixture.record("u1", "user", turn: "t1", text: "Review it")]
        let chat = try await opened(helper, records: asked)
        XCTAssertFalse(chat.offersQuickMessages, "the agent has said nothing yet")
        let id = try XCTUnwrap(helper.subscription("chat.open"))
        helper.notify(id, "chat.history", ChatFixture.history(session: conversation, records: asked + [
            ChatFixture.record("a1", "assistant", turn: "t1", text: "Three problems"), ChatFixture.record("e1", "turn_ended", turn: "t1")]))
        try await TestSupport.eventually { chat.offersQuickMessages }
        chat.receive(state: .init(busy: true, activity: "working", compacting: false))
        XCTAssertFalse(chat.offersQuickMessages, "it works")
        chat.receive(state: .init(busy: false, activity: "idle", compacting: false))
        XCTAssertTrue(chat.offersQuickMessages)
        chat.drafts.edit(text: "And")
        XCTAssertFalse(chat.offersQuickMessages, "the user is typing")
        // As the row's tap does: the message is the draft, sent.
        chat.drafts.edit(text: "Swarm it")
        chat.send()
        XCTAssertFalse(chat.offersQuickMessages, "one is on its way")
        XCTAssertTrue(chat.drafts.current.text.isEmpty)
        let sent = try await helper.wait(for: "chat.send")
        XCTAssertEqual(sent.first?.params["text"] as? String, "Swarm it")
    }

    private let conversation = "00000000-0000-4000-8000-000000000201"

    /// The phone's session of a conversation started with `prompt` on the fixture's host, open.
    private func opened(_ prompt: String, outbox: ChatOutbox = ChatOutbox(store: ChatOutboxMemoryStore())) async throws -> MobileChatSession {
        let route = try await TestSupport.open().route
        let row = try await TestSupport.claude(prompt, route: route)
        let chat = MobileChatSession(key: ChatConversationKey(host: UUID(), node: "native:\(row.terminal ?? 0)"), hostName: "mba2",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: outbox)
        return try await TestSupport.open(chat, row, route: route)
    }

    private func texts(_ chat: MobileChatSession) -> [String] { chat.transcript.rows.map(\.item.text) }

    /// Screen ownership is unconditional in the typed helper protocol; the real pane still stays attached for Chat.
    func testATerminalOfAHelperReadingItsScreensIsRetainedWithTheHellosFeatures() async throws {
        let route = try await TestSupport.open().route
        let row = try await TestSupport.claude("Say hello for the case", route: route)
        let terminal = try XCTUnwrap(row.terminal)
        let key = ChatConversationKey(host: System.uuid(), node: "native:\(terminal)")
        let presences = TerminalPresences()
        let retained = TerminalPresences.Key(host: key.host, node: key.node)
        addTeardownBlock { @MainActor in presences.close(retained) }
        let chat = MobileChatSession(key: key, hostName: "fixture", presence: TerminalChatPresence(presences: presences),
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()),
                                     outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        let before = AppHelper.asked.withLock { $0.count }
        _ = try await TestSupport.open(chat, row, route: route)
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.terminalAttached && !chat.working && chat.transcript.rows.count == 2 }
        XCTAssertTrue(presences.inUse(retained))
        XCTAssertEqual((presences.presence(retained)?.feed as? MobilePaneFeed)?.terminal, UInt64(terminal))
        XCTAssertTrue(chat.terminalAttached)
        XCTAssertEqual(chat.route(steer: false), .prompt)
        let attached: [Api.PtyOpenParams] = AppHelper.asked.withLock { asks in asks.dropFirst(before).compactMap { ask in
            guard ask.route == route, case .pty(.open(let p)) = ask.command else { return nil }
            return p
        } }
        XCTAssertEqual(attached.map(\.pane), [terminal])
    }

    /// The conversation is real; only the presence's attachment is held back (a stub), as in the upstream presence test.
    func testInputWaitsForThePublishedScreenOfItsTerminal() async throws {
        let route = try await TestSupport.open().route
        let row = try await TestSupport.claude("Say hello for the case", route: route)
        let terminal = try XCTUnwrap(row.terminal)
        let presence = ChatTerminalPresenceStub()
        presence.publishes = false
        let chat = MobileChatSession(key: ChatConversationKey(host: System.uuid(), node: "native:\(terminal)"),
                                     hostName: "fixture", presence: presence,
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()),
                                     outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        chat.update(link: .connected, route: route)
        chat.update(terminal: UInt64(terminal), chat: row.chat)
        XCTAssertTrue(presence.retained.isEmpty, "Nothing attaches before ownership is verified")
        _ = try await TestSupport.open(chat, row, route: route)
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.transcript.rows.count == 2 && !chat.working }
        XCTAssertEqual(presence.retained, [chat.key: UInt64(terminal)], "A verified conversation keeps its terminal attached")
        XCTAssertFalse(chat.terminalAttached)
        XCTAssertEqual(chat.route(steer: false), .queue, "No screen yet: the message queues instead of failing")
        presence.publishes = true
        XCTAssertEqual(chat.route(steer: false), .prompt)
        chat.update(link: .reconnecting(attempt: 1, since: Date()), route: nil)
        XCTAssertTrue(presence.retained.isEmpty)
    }

    func testAMessageTypedForAnotherConversationWaitsForTheUser() async throws {
        let route = try await TestSupport.open().route
        let row = try await TestSupport.claude("Say hello for the case", route: route)
        let key = ChatConversationKey(host: UUID(), node: "native:\(row.terminal ?? 0)")
        let outbox = ChatOutbox(store: ChatOutboxMemoryStore([
            ChatOutboxItem(key: key, conversation: "older", text: "hi")]))
        let chat = MobileChatSession(key: key, hostName: "fixture",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: outbox)
        _ = try await TestSupport.open(chat, row, route: route)
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.queueItems.first?.pauseReason != nil && !chat.working }
        XCTAssertEqual(chat.queueItems.map(\.text), ["hi"])
        XCTAssertTrue(chat.queue.isEmpty)
        XCTAssertFalse(texts(chat).contains("hi"))
    }


    func testAnEarlierPagePrependsInOrder() async throws {
        struct Reply: Encodable { let prompt: String, text: String }
        func reply(_ prompt: String, _ text: String) async throws {
            // Sorted: the recorded ask's text is matched byte for byte, and unsorted key order changes per process.
            let encoder = JSONEncoder()
            encoder.outputFormatting = [.sortedKeys]
            try await TestSupport.ask("claude-reply", text: String(decoding: try encoder.encode(Reply(prompt: prompt, text: text)), as: UTF8.self))
        }
        addTeardownBlock { try await AppReplay.retire { try await TestSupport.ask("claude-reply") } }
        // The first answer exceeds a 16k block. Its user and answer seal separately before the second turn.
        let first = "Make billing idempotent"
        let firstAnswer = "Stripe retries are safe. " + String(repeating: "x", count: 17_000)
        let second = "Also cover invoice.paid " + String(repeating: "y", count: 2_000)
        let secondAnswer = "Right, the invoice handler checks its event id."
        try await reply(first, firstAnswer)
        let route = try await TestSupport.open().route
        let row = try await TestSupport.claude(first, route: route)
        let producer = MobileChatSession(key: ChatConversationKey(host: System.uuid(), node: "native:\(row.terminal ?? 0)"),
                                         hostName: "fixture", drafts: ChatDraftRepository(store: ChatDraftMemoryStore()),
                                         outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        _ = try await TestSupport.open(producer, row, route: route)
        // The fixture streams 32 bytes every 40ms: this 17k reply takes about twenty-two seconds.
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: "received \(producer.transcript.rows.last?.item.text.count ?? 0) of \(firstAnswer.count) characters") {
            producer.transcript.rows.last?.item.text == firstAnswer && !producer.working
        }
        try await reply(second, secondAnswer)
        _ = try await producer.sendConfirmed(text: second).get()
        // A whole Claude turn: five seconds is too little while other simulators run their own fixtures.
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "last \(producer.transcript.rows.last?.item.text.prefix(40) ?? "nil"), working \(producer.working)") {
            producer.transcript.rows.last?.item.text == secondAnswer && !producer.working
        }
        producer.update(link: .reconnecting(attempt: 1, since: Date()), route: nil)
        let chat = MobileChatSession(key: ChatConversationKey(host: System.uuid(), node: "native:\(row.terminal ?? 0)"),
                                    hostName: "fixture", drafts: ChatDraftRepository(store: ChatDraftMemoryStore()),
                                    outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        _ = try await TestSupport.open(chat, row, route: route)
        XCTAssertEqual(chat.transcript.rows.count, 2)
        XCTAssertTrue(chat.hasEarlier)
        XCTAssertEqual(chat.earlier, "block:1")
        let before = AppHelper.asked.withLock { $0.count }
        while chat.hasEarlier {
            chat.loadEarlier()
            try await TestSupport.eventually { !chat.loadingEarlier }
        }
        XCTAssertFalse(chat.hasEarlier)
        let pages = AppHelper.asked.withLock { asks in asks.dropFirst(before).compactMap { ask -> Api.ChatKeyBlock? in
            guard ask.route == route, case .chat(.open(let value)) = ask.command, case .block(let block) = value.key else { return nil }
            return block
        } }
        XCTAssertEqual(pages.map(\.index), [1, 0])
        XCTAssertEqual(pages.map(\.chat), [row.chat, row.chat])
        XCTAssertEqual(chat.transcript.rows.map { String($0.item.text.prefix(12)) }, ["Make billing", "Stripe retri", "Also cover i", "Right, the i"])
    }

    func testOpenPagesTheRealClaudeTranscriptIntoBubblesAndStepCaptions() async throws {
        let chat = try await opened("Say hello for the case")
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: "\(self.texts(chat))") { chat.transcript.rows.count == 2 && !chat.working }
        XCTAssertEqual(chat.transcript.rows.map(\.kind.label), ["user", "agent"])
        XCTAssertEqual(texts(chat), ["Say hello for the case", "Local Claude fixture reply: Say hello for the case"])
        XCTAssertEqual(chat.agentKey, "claude")
        XCTAssertEqual(chat.model, "claude-opus-5-6", "Claude Code's own model setting (build/test-tools' pinned version)")
        XCTAssertFalse(chat.working)
    }

    /// An uncorrelated busy/idle pulse before the new prompt starts cannot acknowledge that prompt.
    func testClaudeKeepsWorkingThroughAnUnrelatedStatePulseAfterSend() async throws {
        let chat = try await opened("Say hello for the case")
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.transcript.rows.count == 2 && !chat.working }
        let barrier = TestSupport.barrier()
        let text = "\(barrier) Then run the full suite and paste the summary"
        chat.drafts.edit(text: text)
        XCTAssertEqual(chat.route(steer: false), .prompt)
        chat.send()
        XCTAssertTrue(chat.working)
        // Same actor turn: the send is pending, and no new native turn can acknowledge it yet.
        chat.receive(state: .init(busy: true, activity: "working", compacting: false))
        chat.receive(state: .init(busy: false, activity: "idle", compacting: false))
        XCTAssertTrue(chat.working, "A status pulse about no new turn cannot acknowledge the pending prompt")
        try await TestSupport.held(barrier)
        try await TestSupport.eventually { chat.optimisticPrompt == nil && chat.working }
        try await TestSupport.release(barrier)
        try await TestSupport.eventually { !chat.working && self.texts(chat).last == "Local Claude fixture reply: \(text)" }
    }

    /// From send to the end of the turn the thread never shows the prompt twice, never loses it, and never shows the
    /// agent idle in between (every state the session passes through while it is polled).
    func testAPromptStaysOneBubbleAndWorkingAcrossTheTurnBoundary() async throws {
        let chat = try await opened("Say hello for the case")
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.transcript.rows.count == 2 && !chat.working }
        let barrier = TestSupport.barrier()
        let text = "\(barrier) Then run the full suite and paste the summary"
        func check(_ step: String, working: Bool) {
            let prompts = chat.transcript.rows.filter { $0.item.text == text }.count + (chat.optimisticPrompt?.text == text ? 1 : 0)
            XCTAssertEqual(prompts, 1, step)
            XCTAssertEqual(chat.working, working, step)
        }
        let before = AppHelper.asked.withLock { $0.count }
        chat.drafts.edit(text: text)
        XCTAssertEqual(chat.route(steer: false), .prompt)
        chat.send()
        check("sent", working: true)
        XCTAssertEqual(chat.drafts.current.text, "", "The composer clears as the bubble appears")
        let pendingID = try XCTUnwrap(chat.optimisticPrompt?.id)
        let sends = { AppHelper.asked.withLock { asks in asks.dropFirst(before).compactMap { ask -> Api.ChatSendParams? in
            if case .chat(.send(let params)) = ask.command { return params }; return nil
        } } }
        try await TestSupport.eventually { sends().count == 1 && !chat.sending }
        let send = try XCTUnwrap(sends().first)
        XCTAssertEqual(send.mode, .prompt)
        XCTAssertEqual(send.text, text)
        XCTAssertEqual(send.chat, chat.chat)
        check("accepted", working: true)
        try await TestSupport.held(barrier)
        try await TestSupport.eventually {
            check("turn starting", working: true)
            return chat.optimisticPrompt == nil
        }
        check("acknowledged", working: true)
        XCTAssertEqual(chat.transcript.rows.last?.id, pendingID, "The confirmed record keeps the bubble's identity")
        try await TestSupport.eventually {
            check("busy", working: true)
            return chat.busy
        }
        try await TestSupport.release(barrier)
        try await TestSupport.eventually(timeout: .seconds(30)) {
            let prompts = chat.transcript.rows.filter { $0.item.text == text }.count + (chat.optimisticPrompt?.text == text ? 1 : 0)
            XCTAssertEqual(prompts, 1, "finishing")
            return chat.transcript.rows.last?.kind.summary != nil && !chat.working
        }
        check("finished", working: false)
        XCTAssertEqual(chat.transcript.rows.last?.item.text, "Local Claude fixture reply: \(text)")
        let turn = try XCTUnwrap(chat.transcript.turns.last)
        let ended = try XCTUnwrap(turn.ended)
        XCTAssertEqual(chat.transcript.rows.last?.kind.summary?.caption, ChatTranscript.summaryElapsed(ended.timeIntervalSince(turn.started)))
    }

    func testCommandsGoAtOnceWhenIdleAndQueueAsCommandsWhileWorking() async throws {
        let barrier = TestSupport.barrier()
        let chat = try await opened("\(barrier) Plan the migration")
        try await TestSupport.held(barrier)
        try await TestSupport.eventually { chat.working }
        let route = try XCTUnwrap(chat.route)
        let id = try XCTUnwrap(chat.chat)
        let before = AppHelper.asked.withLock { $0.count }
        chat.drafts.edit(text: "/compact")
        XCTAssertEqual(chat.route(steer: true, command: true), .queue, "A command never steers")
        chat.send(steer: true)
        let added = { AppHelper.asked.withLock { asks in asks.dropFirst(before).compactMap { ask -> Api.ChatQueueAddParams? in
            if case .chat(.queueAdd(let params)) = ask.command { return params }; return nil
        } } }
        try await TestSupport.eventually { added().count == 1 && chat.queueItems.first?.helperID != nil }
        XCTAssertEqual(added().first?.command, true)
        XCTAssertFalse(AppHelper.asked.withLock { asks in asks.dropFirst(before).contains { ask in
            if case .chat(.send) = ask.command { return true }; return false
        } })
        // Hold the real host queue while the running request completes: idle with a command still queued.
        _ = try await AppHelper.call(Api.Commands.ChatQueueHold.self, .init(chat: id, held: true), route: route)
        try await TestSupport.release(barrier)
        try await TestSupport.eventually(timeout: .seconds(30)) { !chat.working }
        XCTAssertFalse(chat.queueRows.isEmpty)
        chat.drafts.edit(text: "/model")
        XCTAssertEqual(chat.route(steer: false, command: true), .prompt)
        chat.send()
        let commands = { AppHelper.asked.withLock { asks in asks.dropFirst(before).compactMap { ask -> Api.ChatCommandParams? in
            if case .chat(.command(let params)) = ask.command { return params }; return nil
        } } }
        try await TestSupport.eventually { commands().count == 1 && !chat.sending }
        XCTAssertEqual(commands().first?.text, "/model")
        for item in chat.queue {
            _ = try await AppHelper.call(Api.Commands.ChatQueueEdit.self,
                                        .init(chat: id, item: item.id, revision: item.revision), route: route)
        }
        _ = try await AppHelper.call(Api.Commands.ChatQueueHold.self, .init(chat: id, held: false), route: route)
    }

    func testStopSendsChatStop() async throws {
        let barrier = TestSupport.barrier()
        let chat = try await opened("\(barrier) Plan the migration")
        try await TestSupport.held(barrier)
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.working }
        chat.stop()
        XCTAssertTrue(chat.stopping, "the row says stopping at once")
        // Upstream 678d023 (its scripted helper's agent stays busy 100 ms): taken, the row keeps saying stopping while
        // the agent works; here every look until the real agent is idle.
        var gaveBack = false
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "working \(chat.working) stopping \(chat.stopping)") {
            if chat.working && !chat.stopping && chat.failure == nil { gaveBack = true }
            return !chat.stopping && !chat.working
        }
        XCTAssertFalse(gaveBack, "taken: still stopping while the agent works")
        try await TestSupport.release(barrier)
        XCTAssertFalse(texts(chat).contains { $0.hasPrefix("Local Claude fixture reply") }, "the held turn was stopped: \(texts(chat))")
    }

    /// A refused Stop gives the row back at once, with the reason (upstream 678d023; a real refusal: the grant to
    /// submit to agents withdrawn, as testAFailedReorderPutsTheRowsBack).
    func testARefusedStopGivesTheRowBack() async throws {
        let barrier = TestSupport.barrier()
        let chat = try await opened("\(barrier) Plan the migration")
        try await TestSupport.held(barrier)
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.working }
        let route = try XCTUnwrap(chat.route)
        _ = try await AppHelper.call(Api.Commands.PermissionSet.self,
                                    .init(capabilities: TestSupport.reading.filter { $0 != Api.PermissionCapabilityNames.agentSubmit }), route: route)
        chat.stop()
        XCTAssertTrue(chat.stopping)
        try await TestSupport.eventually(timeout: .seconds(20)) { !chat.stopping && chat.failure != nil }
        XCTAssertTrue(chat.working)
        _ = try await AppHelper.call(Api.Commands.PermissionSet.self, .init(capabilities: TestSupport.reading), route: route)
        try await TestSupport.release(barrier)
    }

    func testLosingTheLinkKeepsHistoryAndDraftsAndQueuesTyping() async throws {
        let outbox = ChatOutbox(store: ChatOutboxMemoryStore())
        let chat = try await opened("Say hello for the case", outbox: outbox)
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.transcript.rows.count == 2 && !chat.working }
        let conversation = try XCTUnwrap(chat.conversation)
        chat.drafts.edit(text: "half typed")
        chat.update(link: .reconnecting(attempt: 1, since: Date()), route: nil)
        XCTAssertEqual(chat.phase, .detached)
        XCTAssertEqual(chat.transcript.rows.count, 2, "The thread stays readable")
        XCTAssertEqual(chat.drafts.current.text, "half typed")
        XCTAssertEqual(chat.route(steer: false), .outbox)
        chat.send()
        XCTAssertEqual(chat.queueItems.map(\.text), ["half typed"])
        XCTAssertEqual(chat.queueItems.first?.conversation, conversation)
        XCTAssertEqual(chat.drafts.current.text, "")
        XCTAssertEqual(texts(chat), ["Say hello for the case", "Local Claude fixture reply: Say hello for the case"], "nothing went")
    }

    /// The agent exits (its chat leaves the terminal, as the composition then tells the session): input pauses, the
    /// thread stays.
    func testTheAgentExitingPausesInputAndKeepsTheThread() async throws {
        let route = try await TestSupport.open().route
        let row = try await TestSupport.claude("Say hello for the case", route: route)
        let chat = MobileChatSession(key: ChatConversationKey(host: System.uuid(), node: "native:\(row.terminal ?? 0)"),
                                     hostName: "fixture", drafts: ChatDraftRepository(store: ChatDraftMemoryStore()),
                                     outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        _ = try await TestSupport.open(chat, row, route: route)
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.transcript.rows.count == 2 && !chat.working }
        chat.drafts.edit(text: "Say hello again for the case")
        chat.send()
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.transcript.rows.count == 4 && !chat.working && !chat.sending }
        let before = chat.transcript.rows.map(\.item.text)
        let pane = try XCTUnwrap(row.terminal)
        let ended = Mutex(false)
        let watching = try await Mux.pane(pane, route: route) { event in
            switch event {
            case .state(let tree):
                let panes = (tree.sessions.flatMap(\.windows) + tree.detached).flatMap(\.panes)
                ended.withLock { $0 = !panes.contains { $0.id == pane } }
            case .gone: ended.withLock { $0 = true }
            case .lost: break
            }
        }
        defer { Mux.close(watching, route: route) }
        _ = try await AppHelper.call(Api.Commands.MuxKill.self, .init(node: pane), route: route)
        // The composition forwards the mux's changed pane binding; the typed link has no terminal.exit event.
        try await TestSupport.eventually { ended.withLock { $0 } }
        chat.update(terminal: nil, chat: nil)
        try await TestSupport.eventually { chat.phase != .verified }
        XCTAssertEqual(chat.phase, .paused("Claude Code exited. This transcript is read-only."))
        XCTAssertFalse(chat.working)
        XCTAssertEqual(chat.transcript.rows.count, 4)
        XCTAssertEqual(chat.transcript.rows.map(\.item.text), before)
        XCTAssertEqual(chat.route(steer: false), .outbox)
    }

    func testAStepsFullOutputComesFromChatTools() async throws {
        let prompt = "Use the tool to print the fixture marker"
        let chat = try await opened(prompt)
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: "\(self.texts(chat))") {
            chat.transcript.rows.last?.item.text == "Local Claude fixture reply: \(prompt)\n\nTool result received: completed." && !chat.working
        }
        let step = try XCTUnwrap(chat.transcript.rows.compactMap { $0.kind.summary?.steps.first }.first, "\(chat.transcript.rows.map(\.kind.label))")
        let record = try await chat.fullOutput(of: step)
        XCTAssertEqual(record.output, "DISPATCH_CLAUDE_TOOL_OK")
        XCTAssertEqual(chat.transcript.turns.flatMap(\.items).first { $0.id == step.id }?.output, "DISPATCH_CLAUDE_TOOL_OK")
    }

    /// The helper's queue refuses shell commands: a `!` command typed while the agent works waits on the device and
    /// runs by `chat.command` once the agent is idle and nothing is ahead of it.
    func testAQueuedShellCommandRunsWhenTheAgentIsIdle() async throws {
        let (chat, barrier) = try await queuedCodex()
        let route = try XCTUnwrap(chat.route)
        let before = AppHelper.asked.withLock { $0.count }
        let commands = { AppHelper.asked.withLock { asks in asks.dropFirst(before).filter { $0.route == route }.map(\.command) } }
        let command = "!printf 'a\\nb'"
        chat.drafts.edit(text: command)
        chat.send()
        try await TestSupport.eventually { chat.queueItems.count == 1 }
        XCTAssertFalse(commands().contains { if case .chat(.queueAdd) = $0 { return true }; return false }, "Never put into the helper's queue")
        XCTAssertFalse(commands().contains { if case .chat(.command) = $0 { return true }; return false }, "Not while the agent works")
        try await releaseCodex(barrier)
        let sent = { commands().compactMap { command -> Api.ChatCommandParams? in
            if case .chat(.command(let value)) = command { return value }; return nil
        } }
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: "\(chat.failure ?? "no failure"), \(chat.commandResult?.text ?? "no result")") {
            sent().count == 1 && chat.queueItems.isEmpty && chat.commandResult?.text == "a\nb"
        }
        XCTAssertEqual(sent().first?.text, command)
        XCTAssertEqual(sent().first?.chat, chat.chat)
        XCTAssertEqual(chat.commandResult?.text, "a\nb")
    }

    func testStopPausesTheDeviceQueueAndSendNowRefusesPausedRows() async throws {
        let barrier = TestSupport.barrier()
        let outbox = ChatOutbox(store: ChatOutboxMemoryStore())
        let chat = try await opened("\(barrier) Plan the migration", outbox: outbox)
        try await TestSupport.held(barrier)
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.working }
        // Held on the device.
        _ = outbox.add(ChatOutboxItem(key: chat.key, conversation: chat.conversation, text: "later"))
        chat.stop()
        try await TestSupport.eventually(timeout: .seconds(20)) { !chat.stopping && !chat.working }
        XCTAssertEqual(chat.queueItems.first?.state, .paused(MobileChatSession.stopped))
        XCTAssertTrue(chat.queueStopped)
        let row = try XCTUnwrap(chat.queueRows.first)
        XCTAssertFalse(chat.canSendNow(row), "A paused row is not sent by Send now")
        chat.sendQueuedNow(row)
        try await TestSupport.release(barrier)
        try await Task.sleep(for: .seconds(1))
        XCTAssertFalse(texts(chat).contains("later"), "nothing sent: \(self.texts(chat))")
    }














    func testApprovalChipsComeFromTheAdvertisedOptions() throws {
        func interaction(_ options: [String]) throws -> HelperChat.Interaction {
            try JSONDecoder().decode(HelperChat.Interaction.self, from: JSONSerialization.data(withJSONObject: ChatFixture.approval(options: options)))
        }
        XCTAssertEqual(MobileChatSession.choices(for: try interaction(["Allow", "Deny", "Terminal"])).map(\.label), ["Deny", "Allow"],
                       "Today's hooks: no session-scoped choice, no This session chip")
        let offered = MobileChatSession.choices(for: try interaction(["Allow", "Deny", "Terminal", "Allow for this session"]))
        XCTAssertEqual(offered.map(\.label), ["Deny", "This session", "Allow"])
        XCTAssertEqual(offered.map(\.index), [1, 3, 0])
        // Grok words it for the folder; the Mac's card has the same one, and answers with its place among the options.
        let edit = try interaction(["Yes", "No, reject", "Yes, allow edits in work/ and memory for this session"])
        XCTAssertEqual(MobileChatSession.choices(for: edit).map(\.role), [.deny, .session, .allow])
        var decided: PendingApproval?
        guard case .permission(let allowed)? = edit.card(turns: [], session: nil, complete: { decided = $0 }) else { return XCTFail("no card") }
        XCTAssertEqual(allowed.sessionScope, "Yes, allow edits in work/ and memory for this session")
        allowed.resolve(.allow, forSession: true, history: SafetyHistory())
        XCTAssertTrue(decided === allowed)
        XCTAssertEqual(edit.answers(for: allowed)?.values.first, .options([2]))
        // Grok's "don't ask again for anything" comes by its id, and the Watch, which could not ask once more, leaves it out.
        var grok = ChatFixture.approval(options: ["Yes, proceed", "No, reject", "Never allow: echo", "Yes, and don't ask again for anything"])
        var question = try XCTUnwrap((grok["questions"] as? [[String: Any]])?.first)
        var options = try XCTUnwrap(question["options"] as? [[String: Any]])
        XCTAssertEqual(MobileChatSession.choices(for: try interaction(options.compactMap { $0["label"] as? String })).map(\.role), [.deny, .allow], "not by its words")
        options[3]["id"] = AlwaysApprove.id
        question["options"] = options
        grok["questions"] = [question]
        let always = try JSONDecoder().decode(HelperChat.Interaction.self, from: JSONSerialization.data(withJSONObject: grok))
        XCTAssertEqual(MobileChatSession.choices(for: always).map(\.role), [.deny, .always, .allow])
        XCTAssertEqual(MobileChatSession.choices(for: always).map(\.index), [1, 3, 0])
        var answered: PendingApproval?
        guard case .permission(let pending)? = always.card(turns: [], session: nil, complete: { answered = $0 }) else { return XCTFail("no card") }
        XCTAssertEqual(WatchThreadBuilder.choices(always).map(\.index), [1, 0])
        pending.resolveAlways(history: SafetyHistory())
        XCTAssertTrue(answered === pending && pending.decision == .allow)
        XCTAssertEqual(always.answers(for: pending)?.values.first, .options([3]))
        let presentation = try interaction(["Allow", "Deny"]).approvalPresentation
        XCTAssertEqual(presentation.text, "Allow the local fixture to print its test marker?")
        XCTAssertEqual(presentation.code, "printf 'DISPATCH_LOCAL_TOOL_OK\\n'")

        var writeFixture = ChatFixture.approval(options: ["Allow", "Deny"])
        let writeOp = "Write\n" + #"{"file_path":"/tmp/a.txt","content":"secret","description":"Safe \u202E text"}"#
        writeFixture["questions"] = [["id": "approval", "header": "Write", "text": writeOp, "secret": false, "multiple": false,
                                      "custom": false, "options": ["Allow", "Deny"].map { ["id": $0, "label": $0, "detail": NSNull()] }]]
        let writeInteraction = try JSONDecoder().decode(HelperChat.Interaction.self, from: JSONSerialization.data(withJSONObject: writeFixture))
        let writePresentation = writeInteraction.approvalPresentation
        XCTAssertTrue(writePresentation.text.contains("⟦RLO⟧"))
        XCTAssertTrue(writePresentation.code?.contains("secret") == true, "Extra fields such as written content must not be omitted")
    }

    func testAMessageTheHelperConsumedLeavesTheDevice() async throws {
        let barrier = TestSupport.barrier()
        let chat = try await opened("\(barrier) Plan the migration")
        try await TestSupport.held(barrier)
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.working }
        chat.drafts.edit(text: "next")
        chat.send()
        try await TestSupport.eventually { chat.queueItems.first?.helperID != nil }
        try await TestSupport.release(barrier)
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.queueItems.isEmpty }
        XCTAssertTrue(chat.queueRows.isEmpty)
        try await TestSupport.eventually(timeout: .seconds(30)) { self.texts(chat).contains("next") }
    }

    func testQueueEditsAddressTheHelpersItemsByRevision() async throws {
        let barrier = TestSupport.barrier()
        let chat = try await opened("\(barrier) Plan the migration")
        try await TestSupport.held(barrier)
        try await TestSupport.eventually { chat.working }
        let route = try XCTUnwrap(chat.route)
        let id = try XCTUnwrap(chat.chat)
        var seeded: [Api.ChatQueued] = []
        for text in ["Also cover invoice.paid", "Add a unit test", "Then run the full suite"] {
            seeded.append(try await AppHelper.call(Api.Commands.ChatQueueAdd.self, .init(chat: id, text: text), route: route))
        }
        try await TestSupport.eventually { chat.queue.count == 3 }
        let ids = seeded.map(\.id)
        XCTAssertEqual(chat.queueRows.map(\.id), ids.map { "helper:" + $0 }, "Rows added elsewhere show too")
        let before = AppHelper.asked.withLock { $0.count }
        func commands() -> [Api.Command] {
            AppHelper.asked.withLock { $0.dropFirst(before).filter { $0.route == route }.map(\.command) }
        }
        func edits() -> [Api.ChatQueueEditParams] {
            commands().compactMap { if case .chat(.queueEdit(let p)) = $0 { return p }; return nil }
        }
        func orders() -> [Api.ChatQueueOrderParams] {
            commands().compactMap { if case .chat(.queueOrder(let p)) = $0 { return p }; return nil }
        }
        func sends() -> [Api.ChatQueueSendParams] {
            commands().compactMap { if case .chat(.queueSend(let p)) = $0 { return p }; return nil }
        }
        chat.editQueued(chat.queueRows[2], text: "Then run the full suite and paste the summary")
        try await TestSupport.eventually { edits().count == 1 && !chat.queueBusy }
        let update = try XCTUnwrap(edits().first)
        XCTAssertEqual(update.item, ids[2])
        XCTAssertEqual(update.revision, seeded[2].revision)
        XCTAssertEqual(update.text, "Then run the full suite and paste the summary")
        chat.moveQueued(from: 2, to: 0)
        XCTAssertEqual(chat.queue.map(\.id), [ids[2], ids[0], ids[1]], "The row moves at once")
        try await TestSupport.eventually { orders().count == 1 && !chat.queueBusy }
        XCTAssertEqual(orders().first?.items, [ids[2], ids[0], ids[1]])
        chat.removeQueued(chat.queueRows[1])
        XCTAssertEqual(chat.queueRows.map(\.id), [ids[2], ids[1]].map { "helper:" + $0 }, "The row goes at once")
        try await TestSupport.eventually { edits().count == 2 && !chat.queueBusy && chat.queue.count == 2 }
        XCTAssertEqual(edits().last?.item, ids[0])
        XCTAssertNil(edits().last?.text)
        XCTAssertEqual(chat.queueRows.map(\.id), [ids[2], ids[1]].map { "helper:" + $0 }, "Removed: gone before the snapshot")
        chat.sendQueuedNow(chat.queueRows[0])
        XCTAssertEqual(chat.queueRows.map(\.id), ["helper:" + ids[1]], "Send now: the row leaves at once")
        try await TestSupport.eventually { sends().count == 1 && !chat.queueBusy }
        XCTAssertEqual(sends().first?.mode, .steer, "Send now interrupts the turn")
        XCTAssertEqual(chat.queueRows.map(\.id), ["helper:" + ids[1]])
        try await TestSupport.release(barrier)
    }

    /// A refused remove brings the row back, with the reason (upstream 678d023; a real refusal: the grant to edit
    /// agents' queues withdrawn, as testAFailedReorderPutsTheRowsBack).
    func testARefusedQueueRemoveBringsTheRowBack() async throws {
        let barrier = TestSupport.barrier()
        let chat = try await opened("\(barrier) Plan the migration")
        try await TestSupport.held(barrier)
        try await TestSupport.eventually { chat.working }
        let route = try XCTUnwrap(chat.route)
        let id = try XCTUnwrap(chat.chat)
        let held = try await AppHelper.call(Api.Commands.ChatQueueAdd.self, .init(chat: id, text: "Also cover invoice.paid"), route: route)
        try await TestSupport.eventually { chat.queue.count == 1 }
        _ = try await AppHelper.call(Api.Commands.PermissionSet.self,
                                    .init(capabilities: TestSupport.reading.filter { $0 != Api.PermissionCapabilityNames.agentQueue }), route: route)
        chat.removeQueued(chat.queueRows[0])
        XCTAssertTrue(chat.queueRows.isEmpty, "The row goes at once")
        try await TestSupport.eventually { chat.failure != nil && !chat.queueBusy }
        XCTAssertEqual(chat.queueRows.map(\.id), ["helper:" + held.id], "Refused: back")
        _ = try await AppHelper.call(Api.Commands.PermissionSet.self, .init(capabilities: TestSupport.reading), route: route)
        try await TestSupport.release(barrier)
    }

    func testAStoredMessageTheHostNoLongerHoldsLeavesTheDevice() async throws {
        let barrier = TestSupport.barrier()
        let chat = try await opened("\(barrier) Plan the migration")
        try await TestSupport.held(barrier)
        try await TestSupport.eventually { chat.working }
        for text in ["Also cover invoice.paid", "Add a unit test"] {
            chat.drafts.edit(text: text)
            XCTAssertEqual(chat.route(steer: false), .queue)
            chat.send()
        }
        try await TestSupport.eventually { chat.queueItems.count == 2 && chat.queueItems.allSatisfy { $0.helperID != nil } }
        XCTAssertEqual(chat.queueRows.map(\.text), ["Also cover invoice.paid", "Add a unit test"])
        let route = try XCTUnwrap(chat.route)
        let id = try XCTUnwrap(chat.chat)
        let stored = chat.queue
        XCTAssertEqual(stored.count, 2)
        chat.update(link: .reconnecting(attempt: 1, since: Date()), route: nil)
        for item in stored {
            _ = try await AppHelper.call(Api.Commands.ChatQueueEdit.self,
                                        .init(chat: id, item: item.id, revision: item.revision), route: route)
        }
        let before = AppHelper.asked.withLock { $0.count }
        chat.update(link: .connected, route: route)
        try await TestSupport.eventually { chat.phase == .verified && chat.queueItems.isEmpty }
        try await Task.sleep(for: .milliseconds(150))
        XCTAssertTrue(AppHelper.asked.withLock { asks in asks.dropFirst(before).allSatisfy { ask in
            guard ask.route == route, case .chat(.queueAdd) = ask.command else { return true }
            return false
        } }, "Never added again: the host may have sent it")
        try await TestSupport.release(barrier)
    }

    /// 0.1.9 Mobile/Tests/ChatSessionTests.swift:828 on the real helper: a prompt the agent refuses as not ready for
    /// input (`input`: nothing was typed) is sent once more half a second later, and goes.
    func testAPromptRefusedWhileTheAgentStartsIsSentOnceMore() async throws {
        let chat = try await opened("Say hello for the case")
        try await TestSupport.eventually { chat.transcript.rows.count == 2 && !chat.working }
        let route = try XCTUnwrap(chat.route)
        let pane = try XCTUnwrap(chat.terminal.flatMap(UInt16.init(exactly:)))
        try await TestSupport.openModelMenu(chat, pane: pane, route: route)
        let before = AppHelper.asked.withLock { $0.count }
        let sends = { AppHelper.asked.withLock { asks in asks.dropFirst(before).compactMap { ask -> Api.ChatSendParams? in
            if case .chat(.send(let params)) = ask.command { return params }; return nil
        } } }
        chat.drafts.edit(text: "hello")
        chat.send()
        try await TestSupport.eventually { sends().count == 1 }
        // Close the menu before the app's half-second once-more send.
        try await Task.sleep(for: .milliseconds(150))
        try await TestSupport.type("\u{1B}", pane: pane, route: route)
        try await TestSupport.eventually { sends().count == 2 && !chat.sending }
        XCTAssertNil(chat.failure)
        XCTAssertEqual(chat.drafts.current.text, "")
    }

    func testARetryAfterAReconnectIsNotSentToTheNewHelper() async throws {
        let chat = try await opened("Say hello for the case")
        try await TestSupport.eventually { chat.transcript.rows.count == 2 && !chat.working }
        let route = try XCTUnwrap(chat.route)
        let pane = try XCTUnwrap(chat.terminal.flatMap(UInt16.init(exactly:)))
        try await TestSupport.openModelMenu(chat, pane: pane, route: route)
        let before = AppHelper.asked.withLock { $0.count }
        let sends = { AppHelper.asked.withLock { asks in asks.dropFirst(before).filter { ask in
            if case .chat(.send) = ask.command { return true }; return false
        } } }
        chat.drafts.edit(text: "hello")
        chat.send()
        try await TestSupport.eventually { sends().count == 1 }
        // Do not disconnect a send that has not already been refused: its outcome would be uncertain.
        try await TestSupport.eventually { sends().first?.refused == true && chat.sending }
        chat.update(link: .reconnecting(attempt: 1, since: Date()), route: nil)
        let next = AppHelper.asked.withLock { $0.count }
        // The new subscription has a new destination generation, even on the retained typed host route.
        chat.update(link: .connected, route: route)
        try await TestSupport.eventually(timeout: .seconds(3)) { !chat.sending }
        XCTAssertFalse(AppHelper.asked.withLock { asks in asks.dropFirst(next).contains { ask in
            if case .chat(.send) = ask.command { return true }; return false
        } }, "The retry went to another helper")
        XCTAssertEqual(chat.drafts.current.text, "hello", "The draft comes back")
        XCTAssertNotNil(chat.failure)
    }

    func testAnUncertainSendIsNeverRetriedAndKeepsTheDraft() async throws {
        let client = System.uuid()
        let host = try await TestSupport.open(client: client)
        let route = host.route
        let row = try await TestSupport.claude("Say hello for the case", route: route, mux: .tmux)
        let chat = MobileChatSession(key: ChatConversationKey(host: System.uuid(), node: "tmux:\(row.terminal ?? 0)"),
                                     hostName: "fixture", drafts: ChatDraftRepository(store: ChatDraftMemoryStore()),
                                     outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        _ = try await TestSupport.open(chat, row, route: route)
        try await TestSupport.eventually { chat.transcript.rows.count == 2 && !chat.working }
        let before = AppHelper.asked.withLock { $0.count }
        let sends = { AppHelper.asked.withLock { asks in asks.dropFirst(before).compactMap { ask -> Api.ChatSendParams? in
            if case .chat(.send(let params)) = ask.command { return params }; return nil
        } } }
        addTeardownBlock { try await TestSupport.ask("fixture-helper", text: "resume") }
        try await TestSupport.ask("fixture-helper", text: "pause")
        chat.drafts.edit(text: "deploy it")
        chat.send()
        try await TestSupport.eventually { sends().count == 1 && chat.sending }
        _ = try await AppHelper.call(Api.Commands.SshClose.self, .init(route: route))
        try await TestSupport.ask("fixture-helper", text: "resume")
        try await TestSupport.eventually { chat.failure != nil && !chat.sending }
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertEqual(sends().count, 1)
        // The ended chat observation reports the lost link after the in-flight route call has ended.
        XCTAssertEqual(chat.failure, LinkError.lost.localizedDescription)
        XCTAssertEqual(chat.drafts.current.text, "deploy it")
        XCTAssertNil(chat.optimisticPrompt)
        XCTAssertFalse(chat.working)
        chat.update(link: .disconnected, route: nil)
        let next = try await TestSupport.open(client: client)
        let backend = try await AppHelper.call(Api.Commands.MuxFind.self, .init(kind: .tmux, key: ""), route: next.route)
        let tree = try await Mux.tree(backend.id, route: next.route) { _ in }
        defer { Mux.close(tree, route: next.route) }
        var recovered: Api.ChatRow?
        try await TestSupport.eventually(timeout: .seconds(30)) {
            recovered = try await MobileParts.chats(next.route).first { $0.harness == row.harness }
            return recovered != nil
        }
        let pane = try XCTUnwrap(recovered?.terminal)
        _ = try await AppHelper.call(Api.Commands.MuxKill.self, .init(node: pane), route: next.route)
    }

    func testAnUncertainDrainPausesAndIsNotRetried() async throws {
        let client = System.uuid()
        let host = try await TestSupport.open(client: client)
        let route = host.route
        let barrier = TestSupport.barrier()
        let row = try await TestSupport.claude("\(barrier) Plan the migration", route: route, mux: .tmux)
        let chat = MobileChatSession(key: ChatConversationKey(host: System.uuid(), node: "tmux:\(row.terminal ?? 0)"),
                                     hostName: "fixture", drafts: ChatDraftRepository(store: ChatDraftMemoryStore()),
                                     outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        _ = try await TestSupport.open(chat, row, route: route)
        try await TestSupport.held(barrier)
        try await TestSupport.eventually { chat.working }
        let before = AppHelper.asked.withLock { $0.count }
        let adds = { AppHelper.asked.withLock { asks in asks.dropFirst(before).compactMap { ask -> Api.ChatQueueAddParams? in
            if case .chat(.queueAdd(let params)) = ask.command { return params }; return nil
        } } }
        // Lose the SSH route while a real queue request has no reply; always resume the private helper.
        addTeardownBlock { try await TestSupport.ask("fixture-helper", text: "resume") }
        try await TestSupport.ask("fixture-helper", text: "pause")
        chat.drafts.edit(text: "run it")
        chat.send()
        try await TestSupport.eventually { adds().count == 1 && chat.queueItems.first?.state == .adding }
        _ = try await AppHelper.call(Api.Commands.SshClose.self, .init(route: route))
        chat.update(link: .reconnecting(attempt: 1, since: Date()), route: nil)
        try await TestSupport.ask("fixture-helper", text: "resume")
        try await TestSupport.eventually { chat.queueItems.first?.pauseReason != nil }
        guard case .uncertain = chat.queueItems.first?.state else { return XCTFail("Expected an uncertain pause") }
        let next = try await TestSupport.open(client: client)
        let backend = try await AppHelper.call(Api.Commands.MuxFind.self, .init(kind: .tmux, key: ""), route: next.route)
        let tree = try await Mux.tree(backend.id, route: next.route) { _ in }
        defer { Mux.close(tree, route: next.route) }
        var recovered: Api.ChatRow?
        try await TestSupport.eventually(timeout: .seconds(30)) {
            recovered = try await MobileParts.chats(next.route).first { $0.harness == row.harness }
            return recovered != nil
        }
        let found = try XCTUnwrap(recovered)
        let pane = try XCTUnwrap(found.terminal)
        addTeardownBlock { @MainActor in
            _ = try? await AppHelper.call(Api.Commands.MuxKill.self, .init(node: pane), route: next.route)
        }
        chat.update(terminal: UInt64(pane), chat: found.chat)
        chat.update(link: .connected, route: next.route)
        try await TestSupport.eventually { chat.phase == .verified }
        try await Task.sleep(for: .milliseconds(150))
        XCTAssertEqual(adds().count, 1)
        try await TestSupport.release(barrier)
    }

    func testANewHelperFindsTheStoredQueueByItsIDs() async throws {
        let barrier = TestSupport.barrier()
        let chat = try await opened("\(barrier) Plan the migration")
        try await TestSupport.held(barrier)
        try await TestSupport.eventually { chat.working }
        let messages = ["Also cover invoice.paid", "Add a unit test"]
        for text in messages { chat.drafts.edit(text: text); chat.send() }
        try await TestSupport.eventually { chat.queueItems.count == 2 && chat.queueItems.allSatisfy { $0.helperID != nil } }
        let ids = chat.queueItems.compactMap(\.helperID)
        let route = try XCTUnwrap(chat.route)
        chat.update(link: .reconnecting(attempt: 1, since: Date()), route: nil)
        XCTAssertEqual(chat.queueRows.count, 2, "The queue stays visible while the link is down")
        let before = AppHelper.asked.withLock { $0.count }
        // The host owns its stored queue; the new subscription and helper token must adopt those same ids.
        chat.update(link: .connected, route: route)
        try await TestSupport.eventually {
            chat.phase == .verified && chat.queueItems.compactMap(\.helperID) == ids && chat.queue.count == 2
        }
        try await Task.sleep(for: .milliseconds(150))
        XCTAssertFalse(AppHelper.asked.withLock { asks in asks.dropFirst(before).contains { ask in
            switch ask.command { case .chat(.queueAdd), .chat(.queueHold): true; default: false }
        } })
        XCTAssertEqual(chat.queueItems.compactMap(\.helperID), ids)
        XCTAssertEqual(chat.queueRows.map(\.text), messages)
        try await TestSupport.release(barrier)
    }

    func testAFailedReorderPutsTheRowsBack() async throws {
        let barrier = TestSupport.barrier()
        let chat = try await opened("\(barrier) Plan the migration")
        try await TestSupport.held(barrier)
        try await TestSupport.eventually { chat.working }
        let route = try XCTUnwrap(chat.route)
        let id = try XCTUnwrap(chat.chat)
        var ids: [String] = []
        for text in ["one", "two"] {
            ids.append(try await AppHelper.call(Api.Commands.ChatQueueAdd.self, .init(chat: id, text: text), route: route).id)
        }
        try await TestSupport.eventually { chat.queue.count == 2 }
        // A real refusal, with the queue and conversation still readable; no scripted helper response.
        _ = try await AppHelper.call(Api.Commands.PermissionSet.self,
                                    .init(capabilities: TestSupport.reading.filter { $0 != Api.PermissionCapabilityNames.agentQueue }), route: route)
        chat.moveQueued(from: 1, to: 0)
        try await TestSupport.eventually { chat.failure != nil && !chat.queueBusy }
        XCTAssertEqual(chat.queue.map(\.id), ids)
        _ = try await AppHelper.call(Api.Commands.PermissionSet.self, .init(capabilities: TestSupport.reading), route: route)
        try await TestSupport.release(barrier)
    }

    func testAMessageTheTranscriptShowsAsSentIsNotQueuedAgain() async throws {
        let initial = TestSupport.barrier()
        let delivered = TestSupport.barrier()
        let chat = try await opened("\(initial) Plan the migration")
        try await TestSupport.held(initial)
        try await TestSupport.eventually { chat.working }
        for text in ["\(delivered) Also cover invoice.paid", "Add a unit test"] {
            chat.drafts.edit(text: text)
            chat.send()
        }
        try await TestSupport.eventually { chat.queueItems.count == 2 && chat.queueItems.allSatisfy { $0.helperID != nil } }
        let ids = chat.queueItems.compactMap(\.helperID)
        let route = try XCTUnwrap(chat.route)
        chat.update(link: .reconnecting(attempt: 1, since: Date()), route: nil)
        // The real first queued message is sent while the device is away; its response holds the second in the host queue.
        try await TestSupport.release(initial)
        try await TestSupport.held(delivered)
        let before = AppHelper.asked.withLock { $0.count }
        chat.update(link: .connected, route: route)
        try await TestSupport.eventually {
            chat.phase == .verified && chat.queueItems.count == 1 && self.texts(chat).contains("\(delivered) Also cover invoice.paid")
        }
        XCTAssertEqual(chat.queueItems.first?.helperID, ids[1])
        XCTAssertTrue(AppHelper.asked.withLock { asks in asks.dropFirst(before).allSatisfy { ask in
            guard ask.route == route, case .chat(.queueAdd) = ask.command else { return true }
            return false
        } })
        try await TestSupport.release(delivered)
    }

    func testTheOutboxDrainsIntoTheHelpersQueueOnceTheConversationIsVerifiedAgain() async throws {
        let route = try await TestSupport.open().route
        let barrier = TestSupport.barrier()
        let row = try await TestSupport.claude("\(barrier) Plan the migration", route: route)
        let chat = MobileChatSession(key: ChatConversationKey(host: System.uuid(), node: "native:\(row.terminal ?? 0)"),
                                     hostName: "fixture", drafts: ChatDraftRepository(store: ChatDraftMemoryStore()),
                                     outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        _ = try await TestSupport.open(chat, row, route: route)
        try await TestSupport.held(barrier)
        try await TestSupport.eventually { chat.working }
        chat.update(link: .reconnecting(attempt: 1, since: Date()), route: nil)
        let messages = ["Also cover invoice.paid — it has a separate handler.", "Add a unit test for the duplicate-event case."]
        for text in messages { chat.drafts.edit(text: text); chat.send() }
        XCTAssertEqual(chat.queueItems.count, 2)
        let before = AppHelper.asked.withLock { $0.count }
        // The UDP helper retains its conversation while the app reopens the subscription after link recovery.
        chat.update(link: .connected, route: route)
        XCTAssertTrue(AppHelper.asked.withLock { asks in asks.dropFirst(before).allSatisfy { ask in
            guard ask.route == route, case .chat(.queueAdd) = ask.command else { return true }
            return false
        } }, "Nothing drains before the conversation is verified")
        try await TestSupport.eventually {
            chat.phase == .verified && chat.queueItems.count == 2 && chat.queueItems.allSatisfy { $0.helperID != nil }
                && AppHelper.asked.withLock { asks in asks.dropFirst(before).contains { ask in
                    guard ask.route == route, case .chat(.queueHold(let p)) = ask.command else { return false }
                    return p.chat == row.chat && !p.held
                } }
        }
        let commands = AppHelper.asked.withLock { asks in asks.dropFirst(before).filter { $0.route == route }.map(\.command) }
        XCTAssertEqual(commands.compactMap { command -> String? in
            switch command { case .chat(.queueHold): "queue.hold"; case .chat(.queueAdd): "queue.add"; default: nil }
        }, ["queue.hold", "queue.add", "queue.add", "queue.hold"])
        XCTAssertEqual(commands.compactMap { command -> Bool? in if case .chat(.queueHold(let p)) = command { return p.held }; return nil }, [true, false])
        XCTAssertEqual(commands.compactMap { command -> String? in if case .chat(.queueAdd(let p)) = command { return p.text }; return nil }, messages)
        XCTAssertEqual(chat.queue.count, 2)
        XCTAssertEqual(chat.queueItems.count, 2, "Delivered only when the helper consumes them: the device keeps them meanwhile")
        try await TestSupport.release(barrier)
    }

    /// A queue file that cannot be read is never written over: nothing more is queued (the composer says why) until
    /// Remove all data, which replaces it.
    func testAnUnreadableQueueFileIsNeverWrittenOver() {
        final class Unreadable: ChatOutboxPersistence {
            var saves = 0
            func load() throws -> [ChatOutboxItem] { throw CocoaError(.fileReadCorruptFile) }
            func save(_ items: [ChatOutboxItem]) throws { saves += 1 }
        }
        let store = Unreadable()
        let outbox = ChatOutbox(store: store)
        XCTAssertNotNil(outbox.error)
        let key = ChatConversationKey(host: UUID(), node: ChatFixture.node)
        XCTAssertFalse(outbox.add(ChatOutboxItem(key: key, conversation: nil, text: "hi")))
        XCTAssertTrue(outbox.items.isEmpty)
        XCTAssertEqual(store.saves, 0, "The unreadable file was written over")
        XCTAssertNotNil(outbox.error, "The composer shows why")
        outbox.removeAll()
        XCTAssertEqual(store.saves, 1)
        XCTAssertTrue(outbox.add(ChatOutboxItem(key: key, conversation: nil, text: "hi")))
    }

    func testAMessageInterruptedWhileDrainingComesBackUncertain() throws {
        let item = ChatOutboxItem(key: ChatConversationKey(host: UUID(), node: ChatFixture.node), conversation: nil, text: "x",
                                  state: .adding)
        let outbox = ChatOutbox(store: ChatOutboxMemoryStore([item]))
        XCTAssertEqual(outbox.items.first?.state, .uncertain(ChatOutbox.interrupted))
    }

    private var runningTurn: [[String: Any]] {
        [ChatFixture.record("p1:started", "turn_started", turn: "p1", time: 946_719_000_000),
         ChatFixture.record("user-p1", "user", turn: "p1", text: "Make billing webhook retries idempotent.", time: 946_719_000_000)]
    }

    // MARK: Attachments (docs/ios.md, Attachments)

    func testAQuestionFormAnswersByOptionIndex() async throws {
        let chat = try await opened("Ask a question for the case")
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.approvals.count == 1 }
        let form = try XCTUnwrap(chat.approvals.first)
        XCTAssertNotNil(form.pending.questions)
        XCTAssertTrue(MobileChatSession.choices(for: form.interaction).isEmpty, "A question is not an approval")
        let question = try XCTUnwrap(form.interaction.questions.first)
        let draft = try XCTUnwrap(form.pending.questionDraft)
        draft.select("Detailed")
        chat.answer(form, answers: draft.answers)
        var answers: [Api.ChatAnswerParams] = []
        try await TestSupport.eventually {
            answers = AppHelper.asked.withLock { $0 }.compactMap { ask in
                guard case .chat(.answer(let answer)) = ask.command, answer.interaction == form.interaction.id else { return nil }
                return answer
            }
            return answers.count == 1
        }
        let answer = try XCTUnwrap(answers.first?.answers.first { $0.question == question.id })
        guard case .options(let options) = answer.reply else { return XCTFail("The selected option was not sent by index") }
        XCTAssertEqual(options.indices, [1])
    }

    func testNativeDraftAnswersPreserveCommaOptionsAndCustomOptionText() async throws {
        let chat = try await opened("Ask a question with comma options for the case")
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.approvals.count == 1 }
        let form = try XCTUnwrap(chat.approvals.first)
        let choices = try XCTUnwrap(form.interaction.questions.first { $0.text == "Choose several" })
        let custom = try XCTUnwrap(form.interaction.questions.first { $0.text == "Your text" })
        let draft = try XCTUnwrap(form.pending.questionDraft)
        draft.select("One, two")
        draft.select("Three")
        draft.next()
        draft.type("Three")
        let start = AppHelper.asked.withLock { $0.count }
        chat.answerDraft(form, skip: false)
        draft.type("Edited after submission")
        var answers: [Api.ChatAnswerParams] = []
        try await TestSupport.eventually {
            answers = AppHelper.asked.withLock { Array($0.dropFirst(start)) }.compactMap { ask in
                guard case .chat(.answer(let answer)) = ask.command, answer.interaction == form.interaction.id else { return nil }
                return answer
            }
            return answers.count == 1
        }
        guard case .options(let selected) = answers.first?.answers.first(where: { $0.question == choices.id })?.reply else {
            return XCTFail("The selected options were not sent by index")
        }
        guard case .text(let text) = answers.first?.answers.first(where: { $0.question == custom.id })?.reply else {
            return XCTFail("The custom answer was not sent as text")
        }
        XCTAssertEqual(selected.indices, [0, 1])
        XCTAssertEqual(text.text, "Three")
        XCTAssertEqual(form.pending.answers?[custom.id], "Three")
    }

    /// A small PNG, as a pasted screenshot carries.
    private static let png = UIGraphicsImageRenderer(size: CGSize(width: 40, height: 30)).pngData { context in
        UIColor.systemPink.setFill()
        context.fill(CGRect(x: 0, y: 0, width: 40, height: 30))
    }
    private static let stored = "/Users/sam/.dispatch/attachments/0123456789abcdef0123456789abcdef/screenshot.png"

    /// An upload lands in the draft it was started for, though a queue edit set it aside meanwhile; the strip shows
    /// uploads of the draft on screen only.
    func testAnUploadLandsInTheDraftItWasStartedFor() async throws {
        let chat = try await opened("Say hello for the case")
        chat.drafts.edit(text: "About the chart")
        let first = chat.drafts.current.id
        chat.attach([.data(Self.png, name: "screenshot.png", kind: .image)])
        XCTAssertEqual(chat.draftUploads.count, 1)
        // Set aside before the host answers (the upload runs after this turn of the main actor).
        chat.drafts.setAside()
        XCTAssertNotEqual(chat.drafts.current.id, first)
        XCTAssertTrue(chat.draftUploads.isEmpty, "The composer's strip is empty")
        XCTAssertTrue(ComposerAttachments.chips(chat).isEmpty)
        try await TestSupport.eventually(timeout: .seconds(10)) { chat.uploads.isEmpty }
        XCTAssertTrue(chat.drafts.current.attachments.isEmpty, "Not the draft on screen")
        chat.drafts.bringBackAside()
        XCTAssertEqual(chat.drafts.current.id, first)
        XCTAssertEqual(ComposerAttachments.chips(chat).map(\.name), ["screenshot.png"])

        // That draft gone before the host answers: the chip comes to the current draft, failed, for Retry.
        chat.attach([.data(Self.png, name: "second.png", kind: .image)])
        chat.drafts.discard()
        try await TestSupport.eventually(timeout: .seconds(10)) { chat.uploads.first?.error != nil }
        XCTAssertEqual(chat.draftUploads.map(\.name), ["second.png"])
        XCTAssertTrue(chat.drafts.current.attachments.isEmpty)
        chat.retryUpload(try XCTUnwrap(chat.uploads.first?.id))
        try await TestSupport.eventually(timeout: .seconds(10)) { chat.uploads.isEmpty }
        XCTAssertEqual(chat.drafts.current.attachments.map(\.name), ["second.png"])
    }

    /// More than a message carries, a file that cannot be read and a command draft upload nothing; a host's copy can be
    /// taken out of the draft again.
    func testUploadsRefuseWhatCannotGoAndRetryAFailure() async throws {
        let chat = try await opened("Say hello for the case")
        chat.attach((0...ChatAttachment.maximumCount).map { .data(Self.png, name: "shot \($0).png", kind: .image) })
        XCTAssertEqual(chat.attachmentError, ChatAttachmentError.tooMany.localizedDescription)
        XCTAssertTrue(chat.uploads.isEmpty)
        chat.attach([MobileAttachmentSource(name: "notes.txt") { throw ChatAttachmentError.unreadable("notes.txt") }])
        try await TestSupport.eventually { chat.uploads.isEmpty && chat.attachmentError != nil }
        XCTAssertEqual(chat.attachmentError, ChatAttachmentError.unreadable("notes.txt").localizedDescription)
        XCTAssertTrue(chat.drafts.current.attachments.isEmpty, "Nothing was uploaded")

        chat.attach([.data(Data("Sam Example's notes\n".utf8), name: "notes.txt", kind: .file)])
        try await TestSupport.eventually(timeout: .seconds(10)) { chat.uploads.isEmpty && chat.drafts.current.attachments.count == 1 }
        XCTAssertEqual(chat.drafts.current.attachments.first?.kind, .file)
        chat.removeAttachment(try XCTUnwrap(chat.drafts.current.attachments.first?.id))
        XCTAssertTrue(chat.drafts.current.attachments.isEmpty)

        chat.drafts.edit(text: "/compact")
        XCTAssertFalse(chat.canAttach, "A command takes none")
    }

    /// The queue's store keeps attachments without their thumbnails; an older build's `chat-queue.json` (also one
    /// written before attachments) moves in once.
    func testTheQueueStoreKeepsAttachmentsWithoutThumbnailsAndReadsOlderFiles() throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("outbox-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: folder) } }
        let url = folder.appendingPathComponent("chat-queue.json")
        let key = ChatConversationKey(host: UUID(), node: ChatFixture.node)
        let image = ChatAttachment(id: "a1", name: "screenshot.png", kind: .image, size: 2048, path: Self.stored, thumbnail: Self.png)
        let item = ChatOutboxItem(key: key, conversation: conversation, text: "", attachments: [image])
        let kv = try SQLiteKeyValueStore.inMemory(disposable: false)
        let outbox = ChatOutbox(store: ChatOutboxSQLiteStore(store: kv, legacyURL: nil))
        XCTAssertTrue(outbox.add(item))
        XCTAssertEqual(outbox.items.first?.attachments.first?.thumbnail, Self.png, "In memory the thumbnail stays")
        let loaded = try ChatOutboxSQLiteStore(store: kv, legacyURL: nil).load()
        var expected = image
        expected.thumbnail = nil
        XCTAssertEqual(loaded.first?.attachments, [expected])
        XCTAssertEqual(loaded.first?.text, "")
        // An older build's file: no `attachments` key.
        var stored = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(loaded)) as? [[String: Any]])
        stored[0].removeValue(forKey: "attachments")
        stored[0]["text"] = "Older"
        try JSONSerialization.data(withJSONObject: ["version": 2, "items": stored]).write(to: url)
        let older = try ChatOutboxSQLiteStore(store: SQLiteKeyValueStore.inMemory(disposable: false), legacyURL: url).load()
        XCTAssertEqual(older.map(\.text), ["Older"])
        XCTAssertEqual(older.first?.attachments, [])
        XCTAssertFalse(FileManager.default.fileExists(atPath: url.path), "moved in once")
    }

    /// A stored attachment's bytes come from the host; thumbnails are read at most `concurrency` at a time, each once,
    /// keyed by host (upstream testThumbnailsAreReadFromTheHostTwoAtATime: the first read a real stored upload).
    func testThumbnailsAreReadFromTheHostTwoAtATime() async throws {
        let chat = try await opened("Say hello for the case")
        let route = try XCTUnwrap(chat.route)
        let stored = try await AppHelper.call(Api.Commands.ChatAttachmentPut.self, .init(name: "screenshot.png", bytes: Array(Self.png)),
                                             route: route)
        let bytes = try await chat.attachmentBytes(String(decoding: stored.path, as: UTF8.self))
        XCTAssertEqual(bytes, Self.png)

        final class Reads { var paths: [String] = []; var active = 0; var peak = 0 }
        let reads = Reads()
        let read: @MainActor (String) async throws -> Data? = { path in
            reads.paths.append(path); reads.active += 1; reads.peak = max(reads.peak, reads.active)
            try await Task.sleep(for: .milliseconds(40))
            reads.active -= 1
            return Self.png
        }
        let cache = ChatAttachmentThumbnails()
        let host = UUID()
        let images = (0..<5).map { ChatAttachment(id: "r\($0)", name: "shot.png", kind: .image, size: 0, path: "/stored/\($0)/shot.png") }
        for image in images { XCTAssertNil(cache.image(image, host: host, read: read)) }
        for image in images { _ = cache.image(image, host: host, read: read) }
        try await TestSupport.eventually { images.allSatisfy { cache.image($0, host: host, read: nil) != nil } }
        XCTAssertEqual(reads.paths.count, 5, "Each read once")
        XCTAssertLessThanOrEqual(reads.peak, ChatAttachmentThumbnails.concurrency)
        XCTAssertNil(cache.image(images[0], host: UUID(), read: nil), "Keyed by host")
        XCTAssertNil(cache.image(ChatAttachment(name: "notes.txt", kind: .file, size: 1, path: "/stored/n.txt"), host: host, read: read))
    }

    /// An approval is answered with the chosen chip's option, once (upstream
    /// testAnApprovalAnswersItsOwnRequestWithTheChosenOption, on a real Claude Code approval: today's hooks offer no
    /// session-scoped chip, so Allow is the choice).
    func testAnApprovalAnswersItsOwnRequestWithTheChosenOption() async throws {
        let chat = try await opened(ChatFixture.permissionPrompt)
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.approvals.contains { $0.pending.pending } }
        // Claude Code's turn stays busy while it asks (`working`); the rows put needs you first (MobileComposition.status).
        XCTAssertTrue(chat.waitingForUser)
        let approval = try XCTUnwrap(chat.approvals.first)
        let allow = try XCTUnwrap(MobileChatSession.choices(for: approval.interaction).first { $0.role == .allow })
        let start = AppHelper.asked.withLock { $0.count }
        func answers() -> [Api.ChatAnswerParams] {
            AppHelper.asked.withLock { $0.dropFirst(start).compactMap { if case .chat(.answer(let params)) = $0.command { params } else { nil } } }
        }
        chat.answer(approval, with: allow)
        try await TestSupport.eventually { answers().count == 1 }
        XCTAssertEqual(answers().first?.interaction, approval.interaction.id)
        XCTAssertEqual(answers().first?.answers.first?.reply, .options(.init(indices: [UInt16(allow.index)])))
        XCTAssertFalse(chat.waitingForUser)
        XCTAssertEqual(chat.approvals.first?.chosen?.label, allow.label)
        // A second tap cannot answer again.
        chat.answer(approval, with: MobileChatSession.choices(for: approval.interaction)[0])
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(answers().count, 1)
    }

    /// Thumbnails read from the host: an answer that will not change (`not_found`, `invalid_request`) is not asked
    /// again; a lost link is, after a wait that doubles; an image dropped from the cache is read again when shown.
    func testThumbnailReadsRetryTransientFailuresAndAfterEviction() async throws {
        let cache = ChatAttachmentThumbnails()
        let now = Date(timeIntervalSince1970: 1_000_000)
        cache.finish("flaky", .failure(HelperFailure(code: "unavailable", message: "Not connected.")), now: now)
        XCTAssertFalse(cache.asks("flaky", now: now.addingTimeInterval(4)))
        XCTAssertTrue(cache.asks("flaky", now: now.addingTimeInterval(5)))
        cache.finish("flaky", .failure(CancellationError()), now: now)
        XCTAssertFalse(cache.asks("flaky", now: now.addingTimeInterval(9)), "The wait doubles")
        XCTAssertTrue(cache.asks("flaky", now: now.addingTimeInterval(10)))
        XCTAssertEqual(ChatAttachmentThumbnails.backoff(20), 300)

        // Through image(): a not_found answer is final, a transient one is asked again later.
        final class Reads { var count = 0 }
        let reads = Reads()
        let host = UUID()
        let missing = ChatAttachment(id: "m", name: "gone.png", kind: .image, size: 0, path: "/stored/gone.png")
        let notFound: @MainActor (String) async throws -> Data? = { _ in
            reads.count += 1; throw HelperFailure(code: "not_found", message: "Gone.")
        }
        XCTAssertNil(cache.image(missing, host: host, read: notFound))
        try await TestSupport.eventually { reads.count == 1 }
        try await Task.sleep(for: .milliseconds(50))
        _ = cache.image(missing, host: host, read: notFound)
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(reads.count, 1, "Gone for good")
        XCTAssertFalse(cache.asks(ChatAttachmentThumbnails.key(host: host, path: "/stored/gone.png")))

        let first = ChatAttachment(id: "f", name: "shot.png", kind: .image, size: 0, path: "/stored/0/shot.png")
        let read: @MainActor (String) async throws -> Data? = { _ in reads.count += 1; return Self.png }
        _ = cache.image(first, host: host, read: read)
        try await TestSupport.eventually { cache.image(first, host: host, read: nil) != nil }
        let firstKey = ChatAttachmentThumbnails.key(host: host, path: "/stored/0/shot.png")
        XCTAssertFalse(cache.asks(firstKey))
        for index in 0..<ChatAttachmentThumbnails.capacity { cache.store(UIImage(), for: "other-\(index)") }
        XCTAssertNil(cache.image(first, host: host, read: nil), "Dropped from the cache")
        XCTAssertTrue(cache.asks(firstKey), "and read again when shown")
    }

    // MARK: Opening from a kept transcript (0.1.9's cases, on the real helper: kept rows meet its history)

    /// A real conversation read by a first session (two rows: the prompt and the fixture's reply).
    private func read(_ prompt: String = "Say hello for the kept transcript") async throws
        -> (route: UInt64, row: Api.ChatRow, chat: MobileChatSession) {
        let route = try await TestSupport.open().route
        let (row, _) = try await claudeConversation(prompt, route: route)
        let chat = try await TestSupport.open(unopened(row), row, route: route)
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.transcript.rows.count == 2 && !chat.working }
        return (route, row, chat)
    }

    private func pageThrough(_ chat: MobileChatSession) async throws {
        while chat.hasEarlier {
            chat.loadEarlier()
            try await TestSupport.eventually(timeout: .seconds(30)) { !chat.loadingEarlier }
            XCTAssertNil(chat.earlierError)
            if chat.earlierError != nil { return }
        }
    }

    /// A released session's transcript paints the next session's rows before its `chat.open` answers, and the same
    /// history reconciles into them without a change: the same rows under the same ids, the place it was read at kept.
    func testAKeptTranscriptShowsAtOnceAndTheSameHistoryKeepsItsRows() async throws {
        let (route, row, chat) = try await read()
        let rows = chat.transcript.rows
        chat.readingPosition = ChatReadingPosition(row: rows[1].id, into: 12, last: rows.last?.id)
        let kept = try XCTUnwrap(chat.kept())
        XCTAssertEqual(kept.conversation, chat.conversation)
        XCTAssertGreaterThan(kept.bytes, 0)
        chat.release()

        let next = unopened(row)
        next.seed(kept)
        XCTAssertEqual(next.transcript.rows.map(\.id), rows.map(\.id), "the first frame has the rows")
        XCTAssertTrue(next.seeded)
        XCTAssertFalse(next.loadingHistory, "no loading line over rows")
        XCTAssertEqual(next.readingPosition, chat.readingPosition)
        XCTAssertNil(next.conversation, "the conversation is the helper's to name")
        next.update(link: .connected, route: route)
        XCTAssertEqual(next.phase, .opening)
        XCTAssertFalse(next.loadingHistory)
        try await TestSupport.eventually(timeout: .seconds(30)) { next.phase == .verified && !next.seeded }
        XCTAssertEqual(next.transcript.rows.map(\.id), rows.map(\.id), "nothing moved")
        XCTAssertEqual(next.transcript.rows, rows)
        XCTAssertEqual(next.conversation, chat.conversation)
        XCTAssertEqual(next.readingPosition, chat.readingPosition, "the place it was read at still opens")
    }

    /// While the agent thinks after its last message in the turn, its row's line is that reasoning (a Codex summary's
    /// bold title, else the first sentence); a message after it takes the line back (upstream 5c2a590). Here the
    /// conversation's real Claude transcript is written with the turn still open (no end_turn): Claude's thinking.
    func testTheRowsThoughtIsReasoningNewerThanTheLastMessage() async throws {
        let (_, _, chat) = try await read()
        let named = try XCTUnwrap(chat.conversation)
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        func at(_ second: Double) -> String { formatter.string(from: Date(timeIntervalSince1970: 946_719_200 + second)) }
        func assistant(_ id: String, _ second: Double, _ block: [String: Any]) -> [String: Any] {
            ["type": "assistant", "uuid": id, "timestamp": at(second),
             "message": ["role": "assistant", "model": "fable-5.1", "stop_reason": NSNull(), "content": [block]]]
        }
        let thinking: [[String: Any]] = [
            ["type": "user", "uuid": "u1", "promptId": "t1", "timestamp": at(0),
             "message": ["role": "user", "content": "Make the retries idempotent."]],
            assistant("a1", 1, ["type": "text", "text": "Looking at the handlers."]),
            assistant("r1", 2, ["type": "thinking", "thinking": "I need to check whether the guard runs twice. Then the tests."])]
        try await writeTranscript(named, thinking)
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: "\(String(describing: chat.currentThought))") {
            chat.currentThought == "I need to check whether the guard runs twice."
        }
        try await writeTranscript(named, thinking + [assistant("a2", 3, ["type": "text", "text": "Keyed on the event id now."])])
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: "\(String(describing: chat.currentThought))") {
            chat.currentThought == nil && chat.currentNote == "Keyed on the event id now."
        }
        XCTAssertEqual(TabsNote.thought("**Inspecting the webhook guard**\n\nThe guard keys on the attempt."), "Inspecting the webhook guard")
        XCTAssertEqual(TabsNote.thought("I need to check whether the guard runs twice. Then the tests."),
                       "I need to check whether the guard runs twice.")
        XCTAssertNil(TabsNote.thought("  "))
    }

    /// The conversation grew while no session held it (a prompt typed in its terminal): the new turn joins the kept
    /// rows, which keep their ids.
    func testAKeptTranscriptTakesTheTurnsWrittenSince() async throws {
        let (route, row, chat) = try await read()
        let rows = chat.transcript.rows
        let kept = try XCTUnwrap(chat.kept())
        chat.release()
        let pane = try XCTUnwrap(row.terminal)
        try await TestSupport.type("And the docs?", pane: pane, route: route)
        try await TestSupport.type("\r", pane: pane, route: route)

        let next = unopened(row)
        next.seed(kept)
        next.update(link: .connected, route: route)
        try await TestSupport.eventually(timeout: .seconds(60), diagnostic: "\(self.texts(next))") {
            next.phase == .verified && !next.seeded && next.transcript.rows.count == 4 && !next.working
        }
        let grown = next.transcript.rows
        XCTAssertEqual(Array(grown.prefix(rows.count)).map(\.id), rows.map(\.id))
        XCTAssertEqual(grown.dropFirst(rows.count).first?.item.text, "And the docs?")
        XCTAssertEqual(grown.last?.item.text.contains("And the docs?"), true, "the fixture's reply to it")
    }

    /// Another conversation in the pane (a /clear, a new one): its history replaces the kept rows instead of merging,
    /// before anything of it shows. So does a page that shares nothing with them (more was written than one page
    /// holds): merged, a gap would sit between them unseen.
    func testAnotherConversationOrAGapReplacesTheKeptRows() async throws {
        let (route, row, previous) = try await read()
        let kept = try XCTUnwrap(previous.kept())
        let keptRows = Set(previous.transcript.rows.map(\.id))
        let named = try XCTUnwrap(previous.conversation)
        previous.release()

        let (other, otherConversation) = try await claudeConversation("Start over: list the open issues", route: route)
        let cleared = unopened(other)
        cleared.seed(kept)
        cleared.update(link: .connected, route: route)
        try await TestSupport.eventually(timeout: .seconds(30)) { cleared.phase == .verified }
        XCTAssertFalse(cleared.transcript.rows.contains { keptRows.contains($0.id) }, "the kept rows went first")
        XCTAssertFalse(cleared.seeded)
        XCTAssertEqual(cleared.conversation, otherConversation)
        try await TestSupport.eventually { cleared.transcript.rows.first?.item.text == "Start over: list the open issues" }

        // The pending notice already names the other conversation: the kept rows go then, and its loading line shows.
        holdPages()
        let pending = unopened(other)
        pending.seed(kept)
        pending.update(link: .connected, route: route)
        try await TestSupport.eventually(timeout: .seconds(30)) { pending.phase == .verified }
        XCTAssertTrue(pending.transcript.isEmpty)
        XCTAssertTrue(pending.loadingHistory)
        ChatLink.releasePages()

        let long = String(repeating: "Written while no session held it. ", count: 100)
        try await writeTranscript(named, ChatThreads.turns(20, prompt: "Start over", answer: long))
        let gap = unopened(row)
        gap.seed(kept)
        gap.update(link: .connected, route: route)
        try await TestSupport.eventually(timeout: .seconds(30)) { gap.phase == .verified && !gap.seeded }
        XCTAssertFalse(gap.transcript.rows.contains { keptRows.contains($0.id) }, "no kept row bridges the gap")
        XCTAssertEqual(gap.transcript.rows.last?.item.text.hasSuffix(" 19"), true, "the newest page")
        XCTAssertEqual(gap.conversation, named)
        XCTAssertTrue(gap.canLoadEarlier, "the page's own cursor")
    }

    /// The cursor kept with a transcript is not paged from (the next `chat.open` reads the recent page again): rows
    /// the user paged in stay, and paging goes on from the new history's cursor, or not at all when the kept rows
    /// reached the conversation's start.
    func testPagedInRowsStayAndPagingUsesTheNewCursor() async throws {
        let route = try await TestSupport.open().route
        let (row, conversation) = try await claudeConversation("Say hello for the paged transcript", route: route)
        try await writeTranscript(conversation, ChatThreads.turns(20, answer: String(repeating: "A paged answer. ", count: 200)))
        let chat = try await TestSupport.open(unopened(row), row, route: route)
        XCTAssertTrue(chat.hasEarlier, "more than one page")
        let partial = try XCTUnwrap(chat.kept())
        XCTAssertNotNil(partial.earlier)
        try await pageThrough(chat)
        XCTAssertEqual(chat.transcript.rows.count, 40)
        let whole = try XCTUnwrap(chat.kept())
        XCTAssertNil(whole.earlier, "it reached the start")
        chat.release()

        // Paged to the start: the newest page continues it, and nothing is left to page.
        let next = unopened(row)
        next.seed(whole)
        next.update(link: .connected, route: route)
        try await TestSupport.eventually(timeout: .seconds(30)) { next.phase == .verified && !next.seeded }
        XCTAssertEqual(next.transcript.rows.map(\.id), chat.transcript.rows.map(\.id), "the paged-in rows stay")
        XCTAssertFalse(next.hasEarlier)

        // Not paged: the kept cursor keeps the spinner's place but is not paged from; the new history's is.
        let paging = unopened(row)
        paging.seed(partial)
        XCTAssertTrue(paging.hasEarlier)
        XCTAssertFalse(paging.canLoadEarlier)
        paging.update(link: .connected, route: route)
        XCTAssertFalse(paging.canLoadEarlier, "opening: still the kept cursor")
        try await TestSupport.eventually(timeout: .seconds(30)) { paging.phase == .verified && !paging.seeded }
        XCTAssertTrue(paging.canLoadEarlier)
        try await pageThrough(paging)
        XCTAssertEqual(paging.transcript.rows.map(\.id), chat.transcript.rows.map(\.id))
    }

    /// A kept transcript carries no live state: a session seeded from one that was working with an approval open shows
    /// neither the working row's state nor an answerable approval, and takes input only into the device queue, until
    /// its own subscription says what holds now (here the helper's: the approval still open).
    func testAKeptTranscriptBringsNoWorkingStateOrApproval() async throws {
        let route = try await TestSupport.open().route
        let row = try await TestSupport.claude(ChatFixture.permissionPrompt, route: route)
        let chat = try await TestSupport.open(unopened(row), row, route: route)
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: "\(self.texts(chat))") { chat.waitingForUser }
        XCTAssertTrue(chat.busy)
        let kept = try XCTUnwrap(chat.kept())
        chat.release()

        let next = unopened(row)
        next.seed(kept)
        func checkNotLive(_ step: String) {
            XCTAssertNotEqual(next.phase, .verified, step)
            XCTAssertFalse(next.working, step)
            XCTAssertFalse(next.busy, step)
            XCTAssertNil(next.workingSince, step)
            XCTAssertTrue(next.approvals.isEmpty, step)
            XCTAssertFalse(next.waitingForUser, step)
            XCTAssertEqual(next.route(steer: false), .outbox, step)
            XCTAssertFalse(next.canLoadEarlier, step)
            XCTAssertFalse(next.attachmentsAvailable, step)
        }
        checkNotLive("seeded")
        XCTAssertNotNil(next.transcript.openTurn, "the rows are what was read, an open turn included")
        let listed = ChatConversation(key: next.key, terminal: UInt64(row.terminal ?? 0), hostName: "fixture", name: "app", space: nil,
                                      spaceNode: nil, cwd: nil, chat: row.chat,
                                      summary: ChatConversationSummary(preview: "Done."), urgency: PaneUrgency(waiting: false, working: false, unread: false), muted: false, unread: false)
        XCTAssertEqual(MobileComposition.status(listed, session: next)?.text, "Done.", "Spaces' line is the row's, no step")
        let start = AppHelper.asked.withLock { $0.count }
        next.update(link: .connected, route: route)
        checkNotLive("opening")
        let step = try XCTUnwrap(next.transcript.turns.first?.items.first)
        do {
            _ = try await next.fullOutput(of: step)
            XCTFail("a kept step's output is read once the rows are confirmed")
        } catch {}
        XCTAssertFalse(AppHelper.asked.withLock { $0.dropFirst(start) }.contains { ask in
            guard case .chat(.open(let params)) = ask.command, case .output = params.key else { return false }
            return true
        }, "nothing read")
        // The helper's answer is what holds: as a session that never had the kept rows reads it.
        try await TestSupport.eventually(timeout: .seconds(30)) { next.phase == .verified && !next.seeded }
        let fresh = try await TestSupport.open(unopened(row), row, route: route)
        try await TestSupport.eventually(timeout: .seconds(30)) {
            next.waitingForUser == fresh.waitingForUser && next.approvals.count == fresh.approvals.count && next.busy == fresh.busy
        }
    }

    /// Each new subscription's first page waits (a slow transcript read) until `ChatLink.releasePages`; released at the
    /// case's end.
    private func holdPages() {
        ChatLink.holdingPages = true
        addTeardownBlock { @MainActor in ChatLink.releasePages() }
    }

    /// The helper answers `chat.open` with the conversation's state first (the pending notice: it is live from then on)
    /// and its page once read. What the conversation gains meanwhile comes with the page, which is set against the kept
    /// rows alone: a page that does not reach back to them replaces them, what was added after it; one that reaches back
    /// continues them, a prompt sent during the read keeping its bubble.
    func testRecordsThatComeWhileThePageIsReadAreKeptAndDoNotBridgeAGap() async throws {
        let (route, row, previous) = try await read()
        let kept = try XCTUnwrap(previous.kept())
        let keptRows = previous.transcript.rows.map(\.id)
        let named = try XCTUnwrap(previous.conversation)
        previous.release()

        // (b) The page reaches back to the kept rows: they continue, with the prompt sent during the read once.
        holdPages()
        let continued = unopened(row)
        continued.seed(kept)
        continued.update(link: .connected, route: route)
        try await TestSupport.eventually(timeout: .seconds(30)) { continued.phase == .verified }
        XCTAssertTrue(continued.seeded, "its page is still being read")
        XCTAssertEqual(continued.transcript.rows.map(\.id), keptRows, "the kept rows meanwhile")
        let prompt = "Also update the changelog"
        continued.drafts.edit(text: prompt)
        continued.send()
        let bubble = try XCTUnwrap(continued.optimisticPrompt?.id)
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: "\(String(describing: continued.failure))") { !continued.sending }
        XCTAssertNil(continued.failure)
        try await TestSupport.eventually(timeout: .seconds(60)) {
            try await MobileParts.chats(route).first { $0.terminal == row.terminal }?.preview?.contains(prompt) == true
        }
        ChatLink.releasePages()
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: "\(self.texts(continued))") {
            !continued.seeded && continued.transcript.rows.count == 4
        }
        XCTAssertEqual(Array(continued.transcript.rows.prefix(2)).map(\.id), keptRows)
        XCTAssertEqual(continued.transcript.rows[2].item.text, prompt)
        XCTAssertEqual(continued.transcript.rows[2].id, bubble, "the bubble stays")
        XCTAssertNil(continued.optimisticPrompt)
        continued.release()

        // (a) The page lies after a gap and has what came during the read: no kept row stays to bridge the gap.
        let gap = ChatThreads.turns(20, prompt: "Rename the module", answer: String(repeating: "Renamed. ", count: 300))
        let live = ChatThreads.turns(1, from: 20, prompt: "Also update the changelog", answer: "Updated the changelog.")
        try await writeTranscript(named, gap)
        holdPages()
        let bridged = unopened(row)
        bridged.seed(kept)
        bridged.update(link: .connected, route: route)
        try await TestSupport.eventually(timeout: .seconds(30)) { bridged.phase == .verified }
        try await writeTranscript(named, gap + live)
        ChatLink.releasePages()
        try await TestSupport.eventually(timeout: .seconds(30)) { !bridged.seeded && bridged.transcript.rows.last?.item.text == "Updated the changelog. 20" }
        XCTAssertFalse(bridged.transcript.rows.contains { keptRows.contains($0.id) }, "no kept row bridges the gap")
        XCTAssertEqual(bridged.transcript.rows.suffix(2).map(\.item.text), ["Also update the changelog 20", "Updated the changelog. 20"])
        bridged.release()

        // (a') The page lies after a gap and was read before the newest turn: that turn comes after it, not lost.
        try await writeTranscript(named, gap)
        holdPages()
        let lost = unopened(row)
        lost.seed(kept)
        lost.update(link: .connected, route: route)
        try await TestSupport.eventually(timeout: .seconds(30)) { lost.phase == .verified }
        ChatLink.releasePages()
        try await TestSupport.eventually(timeout: .seconds(30)) { !lost.seeded && !lost.loadingHistory }
        try await writeTranscript(named, gap + live)
        try await TestSupport.eventually(timeout: .seconds(30)) { lost.transcript.rows.last?.item.text == "Updated the changelog. 20" }
        XCTAssertFalse(lost.transcript.rows.contains { keptRows.contains($0.id) })
        XCTAssertEqual(lost.transcript.rows.suffix(2).map(\.item.text), ["Also update the changelog 20", "Updated the changelog. 20"])
    }

    /// A thread opened on kept rows is marked seen once the helper names its conversation, though its newest record
    /// may not change (the seen marker is keyed by the conversation, unknown until then).
    func testAThreadOpenedOnKeptRowsIsSeenOnceTheConversationIsNamed() async throws {
        let (route, row, previous) = try await read()
        let kept = try XCTUnwrap(previous.kept())
        let named = try XCTUnwrap(previous.conversation)
        previous.release()
        let chat = unopened(row)
        chat.seed(kept)
        final class Seen { var conversations: [String?] = [] }
        let seen = Seen()
        let found = await TestSupport.windowScene()
        let window = UIWindow(windowScene: try XCTUnwrap(found))
        window.frame = CGRect(x: 0, y: 0, width: 402, height: 874)
        window.rootViewController = UIHostingController(rootView: NavigationStack {
            ChatThreadView(session: chat, space: "app", directory: "/work/app", seen: { seen.conversations.append(chat.conversation) })
                // As the app's scene in the foreground (a window made by a test has none of its own).
                .environment(\.scenePhase, .active)
        })
        window.isHidden = false
        defer { window.isHidden = true }
        try await TestSupport.eventually { !seen.conversations.isEmpty }
        XCTAssertTrue(seen.conversations.allSatisfy { $0 == nil }, "shown before the helper named it: nothing to mark yet")
        chat.update(link: .connected, route: route)
        try await TestSupport.eventually(timeout: .seconds(30)) { seen.conversations.contains(named) }
        XCTAssertEqual(chat.transcript.lastActivity, previous.transcript.lastActivity, "the newest record did not change")
    }

    /// A kept transcript seeds only a session that has not opened: one already opening keeps its own.
    func testOnlyANewSessionTakesAKeptTranscript() async throws {
        let (route, row, previous) = try await read()
        let kept = try XCTUnwrap(previous.kept())
        let opening = unopened(row)
        opening.update(link: .connected, route: route)
        XCTAssertEqual(opening.phase, .opening)
        opening.seed(kept)
        XCTAssertTrue(opening.transcript.isEmpty)
        XCTAssertFalse(opening.seeded)
    }

    /// `chat.open` is on the wire when the call that opens the session returns: the main actor runs nothing else first
    /// (a push's build and layout took 75–100 ms before it did).
    func testChatOpenLeavesInTheTurnTheSessionOpens() async throws {
        let route = try await TestSupport.open().route
        let (row, _) = try await claudeConversation("Say hello for the open's turn", route: route)
        let chat = unopened(row)
        let start = AppHelper.asked.withLock { $0.count }
        chat.update(link: .connected, route: route)
        // The main thread blocked from here on, nothing else runs on it: only a request already on its way to the helper
        // can reach it. The bound only ends a broken run.
        let deadline = Date().addingTimeInterval(60)
        var sent = false
        while !sent, Date() < deadline {
            sent = AppHelper.asked.withLock { $0.dropFirst(start).contains { ask in
                guard ask.route == route, case .chat(.open) = ask.command else { return false }
                return true
            } }
            if !sent { usleep(5_000) }
        }
        XCTAssertTrue(sent, "chat.open left in the turn that opened the session")
        XCTAssertEqual(chat.phase, .opening)
    }

    /// While a pushed thread builds its first frame the helper's answers wait, in order, and apply once it ends the
    /// hold; a hold nothing ends lasts `holdLimit`.
    func testAnswersHeldForTheFirstFrameApplyInOrderAfterIt() async throws {
        let route = try await TestSupport.open().route
        let (row, _) = try await claudeConversation("Say hello for the held answers", route: route)
        let chat = unopened(row)
        chat.holdUpdates(for: .seconds(3600))
        chat.update(link: .connected, route: route)
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.heldUpdates >= 2 }
        XCTAssertEqual(chat.phase, .opening, "nothing applied while held")
        XCTAssertTrue(chat.transcript.isEmpty)
        XCTAssertTrue(chat.holding)
        chat.endHold()
        XCTAssertFalse(chat.holding)
        XCTAssertEqual(chat.phase, .verified, "applied at once, in the helper's order")
        XCTAssertEqual(chat.transcript.rows.count, 2)
        XCTAssertFalse(chat.busy)

        let lone = unopened(row)
        lone.holdUpdates(for: .milliseconds(100))
        lone.update(link: .connected, route: route)
        try await TestSupport.eventually(timeout: .seconds(30)) { lone.phase == .verified && !lone.holding }
    }

    /// A thread hosted while its session holds the helper's answers draws its first frame without them (the loading
    /// line), and they apply just after it.
    func testAHeldHistoryAppliesJustAfterTheThreadsFirstFrame() async throws {
        let route = try await TestSupport.open().route
        let (row, _) = try await claudeConversation("Say hello for the first frame", route: route)
        let chat = unopened(row)
        chat.holdUpdates(for: .seconds(3600))
        chat.update(link: .connected, route: route)
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.heldUpdates >= 2 }
        let found = await TestSupport.windowScene()
        let window = UIWindow(windowScene: try XCTUnwrap(found))
        window.frame = CGRect(x: 0, y: 0, width: 402, height: 874)
        window.rootViewController = UIHostingController(rootView: NavigationStack {
            ChatThreadView(session: chat, space: "app", directory: "/work/app")
        })
        window.isHidden = false
        defer { window.isHidden = true }
        window.layoutIfNeeded()
        XCTAssertTrue(chat.transcript.isEmpty, "the first frame is built without the history")
        try await TestSupport.eventually { !chat.holding && chat.phase == .verified }
        XCTAssertEqual(chat.transcript.rows.count, 2)
    }

    /// A session opened ahead of a tap attaches no terminal until its thread's first frame is committed: the composer
    /// queues meanwhile, as it does while a terminal attaches, the first frame is laid out without attaching, and the
    /// terminal attaches just after it; the thread never says it is attaching one.
    func testADeferredTerminalAttachesAfterTheFirstFrame() async throws {
        let route = try await TestSupport.open().route
        let (row, _) = try await claudeConversation("Say hello for the deferred terminal", route: route)
        let presence = ChatTerminalPresenceStub()
        let chat = unopened(row, presence: presence)
        chat.deferTerminal()
        chat.update(link: .connected, route: route)
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.phase == .verified && !chat.loadingHistory }
        XCTAssertTrue(presence.retained.isEmpty, "no terminal attached")
        XCTAssertFalse(chat.terminalAttached)
        XCTAssertTrue(chat.defersTerminal)
        XCTAssertEqual(chat.route(steer: false), .queue, "a send waits for the attachment")

        AccessibilityLabelTests.enableAccessibility()
        let found = await TestSupport.windowScene()
        let window = UIWindow(windowScene: try XCTUnwrap(found))
        window.frame = CGRect(x: 0, y: 0, width: 402, height: 874)
        window.rootViewController = UIHostingController(rootView: NavigationStack {
            ChatThreadView(session: chat, space: "app", directory: "/work/app")
        })
        window.isHidden = false
        defer { window.isHidden = true }
        window.layoutIfNeeded()
        // The first frame was laid out in this turn, its view in the window: nothing attached inside it.
        XCTAssertTrue(presence.retained.isEmpty, "not inside the first frame's layout")
        XCTAssertTrue(chat.defersTerminal)
        try await TestSupport.eventually { presence.retained[chat.key] == UInt64(row.terminal ?? 0) }
        XCTAssertFalse(chat.defersTerminal)
        XCTAssertTrue(chat.terminalAttached)
        XCTAssertEqual(chat.route(steer: false), .prompt)
        XCTAssertFalse(AccessibilityLabelTests.elements(in: window).contains {
            $0.accessibilityLabel?.hasPrefix("Attaching the terminal") == true
        })
    }

    /// A queued bubble's Edit (M5c): the message into the composer, the draft there set aside; Cancel brings the draft
    /// back untouched, the composer's ✓ saves the text in the message's place (by its revision). A message that went out
    /// meanwhile keeps the edit as the draft, with the reason.
    func testEditingAQueuedMessageInTheComposerSetsTheDraftAside() async throws {
        let barrier = TestSupport.barrier()
        let chat = try await opened("\(barrier) Plan the migration")
        try await TestSupport.held(barrier)
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.working }
        let route = try XCTUnwrap(chat.route), id = try XCTUnwrap(chat.chat)
        let added = try await AppHelper.call(Api.Commands.ChatQueueAdd.self, .init(chat: id, text: "Also cover invoice.paid"), route: route)
        try await TestSupport.eventually { chat.queue.count == 1 }
        let before = AppHelper.asked.withLock { $0.count }
        func edits() -> [Api.ChatQueueEditParams] {
            AppHelper.asked.withLock { $0.dropFirst(before).compactMap { ask in
                guard ask.route == route, case .chat(.queueEdit(let p)) = ask.command, p.text != nil else { return nil }
                return p
            } }
        }
        chat.drafts.edit(text: "half a thought")
        let row = try XCTUnwrap(chat.queueRows.first)
        XCTAssertTrue(chat.canEditQueued(row))

        chat.beginQueueEdit(row)
        XCTAssertEqual(chat.queueEdit?.row, row.id)
        XCTAssertEqual(chat.drafts.current.text, "Also cover invoice.paid")
        chat.drafts.edit(text: "Also cover invoice.paid and refunds")
        chat.endQueueEdit(save: false)
        XCTAssertNil(chat.queueEdit)
        XCTAssertEqual(chat.drafts.current.text, "half a thought", "Cancel: the draft is back")
        XCTAssertTrue(edits().isEmpty)

        chat.beginQueueEdit(row)
        chat.drafts.edit(text: "Also cover invoice.paid and refunds")
        chat.endQueueEdit(save: true)
        try await TestSupport.eventually { edits().count == 1 && !chat.queueBusy }
        let update = try XCTUnwrap(edits().first)
        XCTAssertEqual(update.item, added.id)
        XCTAssertEqual(update.revision, added.revision)
        XCTAssertEqual(update.text, "Also cover invoice.paid and refunds")
        XCTAssertEqual(chat.drafts.current.text, "half a thought", "Saved: the draft is back")

        try await TestSupport.eventually { chat.queue.first?.text == "Also cover invoice.paid and refunds" }
        chat.beginQueueEdit(try XCTUnwrap(chat.queueRows.first))
        chat.drafts.edit(text: "Too late")
        // It leaves the host's queue meanwhile (taken elsewhere).
        let current = try XCTUnwrap(chat.queue.first)
        _ = try await AppHelper.call(Api.Commands.ChatQueueEdit.self, .init(chat: id, item: current.id, revision: current.revision), route: route)
        try await TestSupport.eventually { chat.queueRows.isEmpty }
        chat.endQueueEdit(save: true)
        XCTAssertEqual(chat.drafts.current.text, "Too late\n\nhalf a thought", "Gone out meanwhile: the edit stays as the draft, the set-aside draft after it")
        XCTAssertNotNil(chat.queueEditNote)
        XCTAssertEqual(edits().count, 1)
        try await TestSupport.release(barrier)
    }

    /// The loading line says what the conversation waits for, from the open on, until the history is read; seconds only
    /// from the third on.
    func testLoadingSaysItsStageAndTime() async throws {
        let route = try await TestSupport.open().route
        let (row, _) = try await claudeConversation("Say hello for the loading line", route: route)
        let chat = unopened(row)
        holdPages()
        chat.update(link: .connected, route: route)
        XCTAssertTrue(chat.loadingHistory)
        XCTAssertFalse(chat.historyPending, "Opening: the helper has not answered")
        XCTAssertNotNil(chat.loadingSince)
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.historyPending }
        XCTAssertTrue(chat.loadingHistory, "the transcript is being read")
        ChatLink.releasePages()
        try await TestSupport.eventually(timeout: .seconds(30)) { !chat.loadingHistory }
        XCTAssertFalse(chat.historyPending)
        XCTAssertNil(chat.loadingSince)
        XCTAssertEqual(ChatLoadingLine.text("Opening conversation…", elapsed: 2.9), "Opening conversation…")
        XCTAssertEqual(ChatLoadingLine.text("Opening conversation…", elapsed: 4.2), "Opening conversation… · 4s")
    }
}

extension ChatThreadRow.Kind {
    var label: String {
        switch self { case .user: "user"; case .agent: "agent"; case .thoughts: "thoughts"; case .notice: "notice" }
    }
    var summary: ChatTurnSummary? {
        if case .agent(let summary) = self { return summary }
        return nil
    }
}

extension ChatSessionTests {
    func testARequestFromALostLinkIsRetiredNotAnswered() async throws {
        let chat = try await opened("Use the tool with permission to write the fixture marker")
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: "\(self.texts(chat))") { chat.approvals.count == 1 }
        let start = AppHelper.asked.withLock { $0.count }
        chat.update(link: .reconnecting(attempt: 1, since: Date()), route: nil)
        XCTAssertEqual(chat.phase, .detached)
        let approval = try XCTUnwrap(chat.approvals.first)
        XCTAssertEqual(approval.pending.decision, .expired)
        chat.answer(approval, with: ApprovalChoice(role: .allow, index: 0))
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertFalse(AppHelper.asked.withLock { Array($0.dropFirst(start)) }.contains {
            if case .chat(.answer) = $0.command { return true }; return false
        }, "Nothing is sent over the dead link")
        XCTAssertFalse(chat.waitingForUser)
        XCTAssertNil(chat.approvals.first?.chosen, "not answered")
    }
}

extension ChatSessionTests {
    /// Both a failed formatting command and a successful command come from the real Codex transcript.
    func testRealCodexTranscriptsKeepTheirToolAsAStep() async throws {
        let prompts = ["Run the formatting command", "Use the tool to print the fixture marker"]
        let chat = try await openedCodex(prompts[0])
        for (index, prompt) in prompts.enumerated() {
            if index > 0 {
                chat.drafts.edit(text: prompt)
                chat.send()
            }
            try await TestSupport.eventually(timeout: .seconds(30), diagnostic: "\(self.texts(chat))") {
                chat.transcript.rows.count >= (index + 1) * 2 && !chat.working
            }
            let rows = Array(chat.transcript.rows.suffix(2))
            XCTAssertEqual(rows.first?.kind.label, "user", prompt)
            XCTAssertEqual(rows.last?.kind.label, "agent", prompt)
            XCTAssertEqual(rows.last?.kind.summary?.steps.count, 1, prompt)
            XCTAssertTrue(chat.transcript.turns.allSatisfy { $0.ended != nil }, prompt)
        }
    }

    private func openedCodex(model: String? = nil) async throws -> MobileChatSession {
        try await TestSupport.ask("codex-fixture", text: "start")
        addTeardownBlock { @MainActor in
            await TestSupport.end()
            try await AppReplay.retire { try await TestSupport.ask("codex-fixture", text: "stop") }
        }
        let route = try await TestSupport.open().route
        let row = try await TestSupport.codex("Say hello for the case", route: route, model: model)
        let chat = MobileChatSession(key: ChatConversationKey(host: UUID(), node: "native:\(row.terminal ?? 0)"), hostName: "fixture",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        _ = try await TestSupport.open(chat, row, route: route)
        XCTAssertEqual(chat.agentKey, "codex")
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.transcript.rows.count >= 2 && !chat.working }
        return chat
    }

    private func openedCodex(_ prompt: String, model: String? = nil,
                             outbox: ChatOutbox = ChatOutbox(store: ChatOutboxMemoryStore())) async throws -> MobileChatSession {
        try await TestSupport.ask("codex-fixture", text: "start")
        addTeardownBlock { @MainActor in
            await TestSupport.end()
            try await AppReplay.retire { try await TestSupport.ask("codex-fixture", text: "stop") }
        }
        let route = try await TestSupport.open().route
        let row = try await TestSupport.codex(prompt, route: route, model: model)
        let chat = MobileChatSession(key: ChatConversationKey(host: UUID(), node: "native:\(row.terminal ?? 0)"), hostName: "fixture",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: outbox)
        _ = try await TestSupport.open(chat, row, route: route)
        XCTAssertEqual(chat.agentKey, "codex")
        return chat
    }

    func testAnAttachmentUploadsThenSendsByPath() async throws {
        let chat = try await openedCodex()
        let start = AppHelper.asked.withLock { $0.count }
        XCTAssertTrue(chat.canAttach)
        chat.attach([.data(Self.png, name: "screenshot.png", kind: .image)])
        XCTAssertEqual(chat.uploads.map(\.name), ["screenshot.png"], "The strip shows it at once")
        try await TestSupport.eventually { chat.uploads.isEmpty && chat.drafts.current.attachments.count == 1 }
        let put = try XCTUnwrap(AppHelper.asked.withLock { Array($0.dropFirst(start)) }.compactMap { request -> Api.ChatAttachmentPutParams? in
            if case .chat(.attachmentPut(let params)) = request.command { return params }; return nil
        }.first)
        XCTAssertEqual(put.name, "screenshot.png")
        XCTAssertEqual(Data(put.bytes), Self.png, "A PNG goes as it is")
        let attachment = chat.drafts.current.attachments[0]
        XCTAssertEqual(attachment.kind, .image)
        XCTAssertNotNil(attachment.thumbnail)
        XCTAssertTrue(attachment.path?.hasSuffix("/screenshot.png") == true)
        XCTAssertTrue(chat.drafts.shape.hasAttachments)
        chat.drafts.edit(text: "Why is this button grey?")
        chat.send()
        XCTAssertEqual(chat.optimisticPrompt?.attachments, [attachment], "The bubble shows the thumbnail at once")
        let sends = { AppHelper.asked.withLock { Array($0.dropFirst(start)) }.compactMap { request -> Api.ChatSendParams? in
            if case .chat(.send(let params)) = request.command { return params }; return nil
        } }
        try await TestSupport.eventually { sends().count == 1 && !chat.sending }
        let send = try XCTUnwrap(sends().first)
        XCTAssertEqual(send.text, "Why is this button grey?")
        XCTAssertEqual(send.attachments.map { String(decoding: $0, as: UTF8.self) }, [try XCTUnwrap(attachment.path)])
        XCTAssertTrue(chat.drafts.current.attachments.isEmpty, "The draft leaves with its attachments")
    }



    func testAnAttachmentOnlyMessageBecomesItsTranscriptRowInPlace() async throws {
        let chat = try await openedCodex()
        chat.attach([.data(Self.png, name: "screenshot.png", kind: .image)])
        try await TestSupport.eventually { chat.uploads.isEmpty && chat.drafts.current.attachments.count == 1 }
        let image = try XCTUnwrap(chat.drafts.current.attachments.first)
        let stored = try XCTUnwrap(image.path)
        XCTAssertEqual(CodeComposer.slot(text: "", attached: true), .send)
        let start = AppHelper.asked.withLock { $0.count }
        chat.send()
        let pendingID = try XCTUnwrap(chat.optimisticPrompt?.id)
        let sends = { AppHelper.asked.withLock { Array($0.dropFirst(start)) }.compactMap { request -> Api.ChatSendParams? in
            if case .chat(.send(let params)) = request.command { return params }; return nil
        } }
        try await TestSupport.eventually { sends().count == 1 && !chat.sending }
        let send = try XCTUnwrap(sends().first)
        XCTAssertEqual(send.text, "")
        XCTAssertEqual(send.attachments.map { String(decoding: $0, as: UTF8.self) }, [stored])
        try await TestSupport.eventually { chat.optimisticPrompt == nil }
        let row = try XCTUnwrap(chat.transcript.rows.last { $0.kind.label == "user" })
        XCTAssertEqual(row.id, pendingID, "The confirmed record keeps the bubble's identity")
        XCTAssertEqual(row.item.attachments.map(\.path), [stored])
        XCTAssertEqual(row.item.attachments.first?.thumbnail, image.thumbnail, "and the composer's thumbnail")
        XCTAssertEqual(row.item.attachments.first?.id, image.id)
    }

    func testAFailedSendPutsTheAttachmentsBackInTheDraft() async throws {
        let chat = try await opened("Say hello for the case")
        try await TestSupport.eventually(timeout: .seconds(30)) {
            self.texts(chat).contains("Local Claude fixture reply: Say hello for the case") && !chat.working
        }
        chat.attach([.data(Self.png, name: "screenshot.png", kind: .image)])
        try await TestSupport.eventually { chat.uploads.isEmpty && chat.drafts.current.attachments.count == 1 }
        let stored = try XCTUnwrap(chat.drafts.current.attachments.first?.path)
        let route = try XCTUnwrap(chat.route)
        // Sending refused (agent.submit gone) while the chat stays readable: taking Chat away whole (agent.inspect) has
        // the helper drop the session's chat objects unannounced, and their closes at teardown are then refused.
        let refusingSends = HelperGrant.capabilities(chat: true).filter { $0 != Api.PermissionCapabilityNames.agentSubmit }
        _ = try await AppHelper.call(Api.Commands.PermissionSet.self, .init(capabilities: refusingSends), route: route)
        chat.drafts.edit(text: "Compare with this")
        chat.send()
        XCTAssertTrue(chat.drafts.current.attachments.isEmpty)
        try await TestSupport.eventually { chat.failure != nil && !chat.sending }
        XCTAssertNil(chat.optimisticPrompt)
        XCTAssertEqual(chat.drafts.current.text, "Compare with this")
        XCTAssertEqual(chat.drafts.current.attachments.map(\.path), [stored])
    }
}

extension ChatSessionTests {
    func testAMessageQueuedForAnotherProcessIsPaused() async throws {
        let start = AppHelper.asked.withLock { $0.count }
        let barrier = TestSupport.barrier()
        let outbox = ChatOutbox(store: ChatOutboxMemoryStore())
        let chat = try await openedCodex("\(barrier) Plan the migration", outbox: outbox)
        try await heldCodex(barrier)
        try await TestSupport.eventually { chat.working }
        let other = ChatOutboxItem.Process(HelperChat.Binding(session: "", transcript: nil, pid: 1, start: [1, 0], executable: "/usr/local/bin/claude"))
        _ = outbox.add(ChatOutboxItem(key: chat.key, conversation: chat.conversation, text: "for the old one", state: .paused("x"), process: other))
        _ = outbox.add(ChatOutboxItem(key: chat.key, conversation: chat.conversation, text: "unbound", state: .paused("x")))
        for row in chat.queueRows { chat.resendQueued(row) }
        try await TestSupport.eventually { chat.queueItems.first?.state == .paused(MobileChatSession.otherProcess) }
        try await TestSupport.eventually { chat.queueItems.last?.helperID != nil }
        XCTAssertEqual(chat.queueItems.last?.process, ChatOutboxItem.Process(chat.binding))
        let queued: [Api.ChatQueueAddParams] = AppHelper.asked.withLock { $0.dropFirst(start).compactMap { if case .chat(.queueAdd(let p)) = $0.command { return p }; return nil } }
        XCTAssertEqual(queued.map(\.text), ["unbound"])
        try await releaseCodex(barrier)
    }



    func testSendingWhileWorkingQueuesAndLongPressSteers() async throws {
        let start = AppHelper.asked.withLock { $0.count }
        let barrier = TestSupport.barrier()
        let chat = try await openedCodex("\(barrier) Plan the migration")
        try await heldCodex(barrier)
        try await TestSupport.eventually { chat.working }
        XCTAssertTrue(chat.working)
        chat.drafts.edit(text: "Also cover invoice.paid")
        XCTAssertEqual(chat.route(steer: false), .queue)
        chat.send()
        try await TestSupport.eventually { chat.queue.count == 1 && !chat.queueBusy }
        let queued: [Api.ChatQueueAddParams] = AppHelper.asked.withLock { $0.dropFirst(start).compactMap { if case .chat(.queueAdd(let p)) = $0.command { return p }; return nil } }
        XCTAssertEqual(queued.first?.mode, .prompt)
        XCTAssertEqual(chat.queue.first?.text, "Also cover invoice.paid")
        chat.drafts.edit(text: "keep it short")
        XCTAssertEqual(chat.route(steer: true), .steer)
        chat.send(steer: true)
        try await TestSupport.eventually { AppHelper.asked.withLock { $0.dropFirst(start).filter { if case .chat(.send) = $0.command { return true }; return false }.count } == 1 && !chat.sending }
        let sent: [Api.ChatSendParams] = AppHelper.asked.withLock { $0.dropFirst(start).compactMap { if case .chat(.send(let p)) = $0.command { return p }; return nil } }
        XCTAssertEqual(sent.first?.mode, .steer)
        XCTAssertNil(chat.optimisticPrompt, "A steer joins the running turn; it opens no new bubble of its own")
        try await releaseCodex(barrier)
    }


}

extension ChatSessionTests {
    /// Codex uses the same request-scoped fixture barriers as Claude, in its own Responses endpoint's state.
    private func heldCodex(_ barrier: String) async throws {
        let state = URL(fileURLWithPath: try await TestSupport.agent()).deletingLastPathComponent().appendingPathComponent("dt/cx").path
        let folder = state + "/barriers/" + barrier.dropFirst("FIXTURE_BARRIER_".count)
        _ = try await AppReplay.call("test.fixture.codex.held", folder) { () -> AppReplay.Nothing in
            let deadline = ContinuousClock.now + .seconds(30)
            while !FileManager.default.fileExists(atPath: folder + "/accepted.json") {
                guard ContinuousClock.now < deadline else { throw HelperFailure(code: "fixture", message: "\(folder) was never held") }
                try await Task.sleep(for: .milliseconds(50))
            }
            return AppReplay.Nothing()
        }
    }

    private func releaseCodex(_ barrier: String) async throws {
        try await heldCodex(barrier)
        let state = URL(fileURLWithPath: try await TestSupport.agent()).deletingLastPathComponent().appendingPathComponent("dt/cx").path
        let folder = state + "/barriers/" + barrier.dropFirst("FIXTURE_BARRIER_".count)
        _ = try await AppReplay.call("test.fixture.codex.release", folder) { () -> AppReplay.Nothing in
            try Data().write(to: URL(fileURLWithPath: folder + "/release"))
            return AppReplay.Nothing()
        }
    }
}

extension ChatSessionTests {
    /// A real Responses request holds the native Codex busy while its queue is inspected.
    private func queuedCodex() async throws -> (MobileChatSession, String) {
        let chat = try await idleCodex()
        let barrier = TestSupport.barrier()
        _ = try await chat.sendConfirmed(text: barrier + " Plan the migration").get()
        try await heldCodex(barrier)
        try await TestSupport.eventually { chat.working }
        return (chat, barrier)
    }



    func testAQueuedMessageCarriesItsAttachments() async throws {
        let (chat, barrier) = try await queuedCodex()
        let route = try XCTUnwrap(chat.route)
        let id = try XCTUnwrap(chat.chat)
        chat.attach([.data(Self.png, name: "screenshot.png", kind: .image)])
        try await TestSupport.eventually { chat.uploads.isEmpty && chat.drafts.current.attachments.count == 1 }
        let stored = try XCTUnwrap(chat.drafts.current.attachments.first?.path)
        let before = AppHelper.asked.withLock { $0.count }
        chat.drafts.edit(text: "Then this one")
        XCTAssertEqual(chat.route(steer: false), .queue)
        chat.send()
        try await TestSupport.eventually { chat.queueItems.first?.helperID != nil }
        let added = AppHelper.asked.withLock { asks in asks.dropFirst(before).compactMap { ask -> Api.ChatQueueAddParams? in
            if case .chat(.queueAdd(let params)) = ask.command { return params }; return nil
        } }
        XCTAssertEqual(added.first?.attachments.map { String(decoding: $0, as: UTF8.self) }, [stored])
        let row = try XCTUnwrap(chat.queueRows.first)
        XCTAssertEqual(row.text, "Then this one")
        XCTAssertEqual(row.attachments.map(\.path), [stored])
        XCTAssertFalse(row.editable, "Not edited in place")
        XCTAssertEqual(ChatQueuedBubbles.accessibilityLabel(row), "Then this one, Image")
        let held = try XCTUnwrap(chat.queue.first)
        // Codex revisions the whole native queue: another real row publishes the attachment row again, unchanged.
        _ = try await AppHelper.call(Api.Commands.ChatQueueAdd.self, .init(chat: id, text: "From the Mac"), route: route)
        try await TestSupport.eventually { chat.queue.first { $0.id == held.id }?.revision == held.revision + 1 }
        XCTAssertEqual(chat.queueItems.first?.text, "Then this one", "The preview's attachment line is not the text")
        let mac = try JSONDecoder().decode(HelperChat.Queued.self, from: JSONSerialization.data(withJSONObject: [
            "id": "mac-1", "mode": "prompt", "revision": 1, "editable": false, "editing": false, "paused": NSNull(), "error": NSNull(),
            "preview": [["kind": "text", "text": "From the Mac"], ["kind": "attachment", "type": "localImage"],
                        ["kind": "attachment", "type": "file"]]]))
        XCTAssertEqual(mac.typedText, "From the Mac")
        XCTAssertEqual(mac.previewAttachments.map(\.kind), [.image, .file])
        try await releaseCodex(barrier)
    }

    func testADeviceRowWithAttachmentsCanBeSentNow() async throws {
        let (first, barrier) = try await queuedCodex()
        let route = try XCTUnwrap(first.route)
        let id = try XCTUnwrap(first.chat)
        let rows = try await MobileParts.chats(route)
        let source = try XCTUnwrap(rows.first { $0.chat == id })
        let put = try await AppHelper.call(Api.Commands.ChatAttachmentPut.self, .init(name: "screenshot.png", bytes: Array(Self.png)), route: route)
        let path = String(decoding: put.path, as: UTF8.self)
        let outbox = ChatOutbox(store: ChatOutboxMemoryStore([
            // A real invalid input, refused by the helper before writing: the second row stays on the device.
            ChatOutboxItem(key: first.key, conversation: first.conversation, text: "\u{1}"),
            ChatOutboxItem(key: first.key, conversation: first.conversation, text: "",
                           attachments: [ChatAttachment(id: "a1", name: "screenshot.png", kind: .image, size: 1, path: path)])]))
        first.update(link: .reconnecting(attempt: 1, since: Date()), route: nil)
        let chat = MobileChatSession(key: first.key, hostName: "fixture",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: outbox)
        _ = try await TestSupport.open(chat, source, route: route)
        try await TestSupport.eventually { chat.queueItems.first?.pauseReason != nil && chat.working }
        let row = try XCTUnwrap(chat.queueRows.last)
        XCTAssertNil(row.status)
        XCTAssertFalse(row.editable, "Not edited in place")
        XCTAssertTrue(row.steerable)
        XCTAssertTrue(chat.canSendNow(row), "Send now steers it")
        let start = AppHelper.asked.withLock { $0.count }
        chat.sendQueuedNow(row)
        let sends = { AppHelper.asked.withLock { $0.dropFirst(start).compactMap { ask -> Api.ChatSendParams? in
            if case .chat(.send(let params)) = ask.command { return params }; return nil
        } } }
        try await TestSupport.eventually { sends().count == 1 && chat.queueItems.count == 1 }
        XCTAssertEqual(sends().first?.mode, .steer)
        XCTAssertEqual(sends().first?.attachments.map { String(decoding: $0, as: UTF8.self) }, [path])
        try await releaseCodex(barrier)
    }



    func testAQueueOfAnUnnamedConversationIsAddedAgainBehindItsUncertainHead() async throws {
        let first = try await idleCodex()
        let route = try XCTUnwrap(first.route)
        let id = try XCTUnwrap(first.chat)
        let rows = try await MobileParts.chats(route)
        let source = try XCTUnwrap(rows.first { $0.chat == id })
        let gone = UUID()
        let outbox = ChatOutbox(store: ChatOutboxMemoryStore([
            ChatOutboxItem(key: first.key, conversation: nil, text: "Also cover invoice.paid", state: .queued(id: "q-1", revision: 1, helper: gone)),
            ChatOutboxItem(key: first.key, conversation: nil, text: "Add a unit test", state: .queued(id: "q-2", revision: 2, helper: gone))]))
        first.update(link: .reconnecting(attempt: 1, since: Date()), route: nil)
        let chat = MobileChatSession(key: first.key, hostName: "fixture",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: outbox)
        let start = AppHelper.asked.withLock { $0.count }
        _ = try await TestSupport.open(chat, source, route: route)
        let adds = { AppHelper.asked.withLock { $0.dropFirst(start).compactMap { ask -> Api.ChatQueueAddParams? in
            if case .chat(.queueAdd(let params)) = ask.command { return params }; return nil
        } } }
        try await TestSupport.eventually { adds().count == 1 && chat.queueItems.first?.pauseReason != nil }
        XCTAssertEqual(adds().map(\.text), ["Add a unit test"], "Only the message behind the head is certainly unsent")
        guard case .uncertain = chat.queueItems.first?.state else { return XCTFail("The head waits for the user") }
    }




}

extension ChatSessionTests {
    /// A completed first turn, for the cases that start with an idle composer.
    private func idleCodex() async throws -> MobileChatSession {
        try await openedCodex()
    }
}

extension ChatSessionTests {
    func testModelsEffortsAndSettingsGoThroughTheHelpersMenus() async throws {
        let chat = try await openedCodex(model: "gpt-6.1-sol")
        let link = try XCTUnwrap(chat.part)
        let menu = try await link.models()
        XCTAssertGreaterThan(menu.choices.count, 1, "The pinned Codex offers its real models")
        let models = try await chat.models()
        XCTAssertEqual(models.map(\.name), menu.choices.map(\.id), "Native order, without app filtering")
        XCTAssertNotNil(menu.current)
        XCTAssertEqual(models.first { $0.current }?.name, menu.current)
        let catalogs = { AppHelper.asked.withLock { $0.filter {
            guard case .chat(.open(let params)) = $0.command, case .catalog = params.key else { return false }
            return true
        }.count } }
        let beforeCachedRead = catalogs()
        _ = try await chat.models()
        XCTAssertEqual(catalogs(), beforeCachedRead, "Fresh menus come from the cache")
        let model = try XCTUnwrap(models.first { $0.name == "gpt-6-astra" && !$0.current })
        let effortMenu = try await link.settings(model: model.name)
        let efforts = try await chat.efforts(for: model.name)
        XCTAssertEqual(efforts.map(\.name), effortMenu.choices.map(\.id), "Each model keeps the native effort order")
        let chatID = chat.chat
        XCTAssertTrue(AppHelper.asked.withLock { $0.contains {
            guard case .chat(.open(let params)) = $0.command, case .catalog(let key) = params.key else { return false }
            return key.chat == chatID && key.model == model.name
        } })
        let effort = try XCTUnwrap(efforts.first { $0.name == "low" } ?? efforts.first)
        let beforeSelection = AppHelper.asked.withLock { $0.count }
        try await chat.select(model: model.name, effort: effort.name)
        let setters: [Api.ChatModelParams] = AppHelper.asked.withLock { $0.dropFirst(beforeSelection).compactMap {
            if case .chat(.model(let params)) = $0.command { return params }; return nil
        } }
        XCTAssertEqual(setters.count, 1)
        XCTAssertEqual(setters.first?.model, model.name)
        XCTAssertEqual(setters.first?.effort, effort.name)
        XCTAssertEqual(chat.model, model.name)
        XCTAssertEqual(chat.effort, effort.name)
        XCTAssertEqual(chat.modelLabel, "astra 6", "The selected model keeps the app’s short label")

        // Claude reports its real model ID: the phone shows the Mac's short label, never that raw ID.
        let claude = try await opened("Say hello for the case")
        try await TestSupport.eventually { claude.model == "claude-opus-5-6" }
        XCTAssertEqual(claude.modelLabel, "opus 5.6")
    }

    func testModelReadbackFailurePreservesTheReportedSelection() async throws {
        // Opt out of UDP only for this real SSH carrier fault; every feature grant remains intact.
        let route = try await TestSupport.open(capabilities: TestSupport.reading.filter { $0 != Api.PermissionCapabilityNames.udp }).route
        let row = try await TestSupport.claude("Say hello for the case", route: route)
        let chat = MobileChatSession(key: ChatConversationKey(host: UUID(), node: "native:\(row.terminal ?? 0)"), hostName: "fixture",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        _ = try await TestSupport.open(chat, row, route: route)
        try await TestSupport.eventually { chat.transcript.rows.count >= 2 && !chat.working && chat.model != nil }
        let link = try XCTUnwrap(chat.part)
        let models = HelperChat.ModelTransport.choices(try await link.models(), detail: .description)
        let previousModel = chat.model, previousEffort = chat.effort
        let requested = try XCTUnwrap(models.first {
            !$0.current && !$0.isDefault && $0.name != previousModel && AgentModelMenu.claudeModelID($0.detail) != previousModel
        })
        let efforts = try await chat.efforts(for: requested.name)
        let effort = try XCTUnwrap((efforts.first { $0.effort == "high" && $0.effort != previousEffort }
            ?? efforts.first { $0.effort != nil && $0.effort != previousEffort })?.effort)
        let receive = link.receive
        var confirmation: HelperChat.Interaction?
        link.receive = { event in
            receive?(event)
            if case .interaction(let interaction) = event,
               interaction.questions.contains(where: { $0.id == "confirmation" }) { confirmation = interaction }
        }
        defer { link.receive = receive }
        addTeardownBlock { try await TestSupport.ask("chat-readback", text: "restore") }
        try await TestSupport.ask("chat-readback", text: "arm")
        let start = AppHelper.asked.withLock { $0.count }
        var finished = false
        let change = Task {
            defer { finished = true }
            do {
                try await chat.select(model: requested.name, effort: effort)
                XCTFail("A failed readback must not confirm the request")
            } catch let error as HelperFailure { XCTAssertEqual(error.code, "unavailable") }
        }
        defer { change.cancel() }
        try await TestSupport.eventually(timeout: .seconds(20)) { confirmation != nil || finished }
        let interaction = try XCTUnwrap(confirmation)
        let question = try XCTUnwrap(interaction.questions.first)
        let no = try XCTUnwrap(question.options.firstIndex { $0.label == "No, go back" })
        // The relay holds the real positive model ACK until the registry read is denied, then forwards it unchanged.
        // This is an event gate, not a latency assumption; no synthetic result or registration bytes are supplied.
        try await link.answer(interaction.id, answers: [question.id: .options([no])], session: chat.conversation).confirmed()
        try await TestSupport.ask("chat-readback", text: "denied")
        try await change.value
        XCTAssertEqual(chat.model, previousModel)
        XCTAssertEqual(chat.effort, previousEffort)
        XCTAssertTrue(AppHelper.asked.withLock { $0.dropFirst(start).contains {
            if case .chat(.get) = $0.command { return true }; return false
        } }, "The failure must be the read after model acknowledgement")
        try await TestSupport.ask("chat-readback", text: "restore")
    }

}

extension ChatSessionTests {
    func testDeclinedModelChangeUsesTheAgentsReadback() async throws {
        let chat = try await opened("Say hello for the case")
        try await TestSupport.eventually { chat.transcript.rows.count >= 2 && !chat.working && chat.model != nil }
        let link = try XCTUnwrap(chat.part)
        // Keep the native descriptions: the phone's display choices use labels as details, omitting model IDs.
        let models = HelperChat.ModelTransport.choices(try await link.models(), detail: .description)
        // Upstream's scripted "kept-model"/"requested" and effort literals become the real before-selection and catalog choice.
        let keptModel = try XCTUnwrap(chat.model), keptEffort = chat.effort
        let requested = try XCTUnwrap(models.first {
            !$0.current && !$0.isDefault && $0.name != keptModel && AgentModelMenu.claudeModelID($0.detail) != keptModel
        })
        let efforts = try await chat.efforts(for: requested.name)
        let requestedEffort = try XCTUnwrap((efforts.first { $0.effort == "high" && $0.effort != keptEffort }
            ?? efforts.first { $0.effort != nil && $0.effort != keptEffort })?.effort)
        let receive = link.receive
        var confirmation: HelperChat.Interaction?
        link.receive = { event in
            receive?(event)
            if case .interaction(let interaction) = event,
               interaction.questions.contains(where: { $0.id == "confirmation" }) { confirmation = interaction }
        }
        defer { link.receive = receive }
        var selectionFailure: (any Error)?
        var selectedWithoutConfirmation = false
        let change = Task {
            do {
                let selected = try await chat.select(model: requested.name, effort: requestedEffort)
                selectedWithoutConfirmation = confirmation == nil
                return selected
            } catch { selectionFailure = error; throw error }
        }
        defer { change.cancel() }
        try await TestSupport.eventually(timeout: .seconds(20)) {
            confirmation != nil || selectionFailure != nil || selectedWithoutConfirmation
        }
        if let selectionFailure { throw selectionFailure }
        let interaction = try XCTUnwrap(confirmation, "The native selection completed without asking for confirmation")
        let question = try XCTUnwrap(interaction.questions.first)
        let no = try XCTUnwrap(question.options.firstIndex { $0.label == "No, go back" })
        // As the Mac picker does, the real helper answers the native confirmation through its PTY.
        try await link.answer(interaction.id, answers: [question.id: .options([no])], session: chat.conversation).confirmed()
        let selected = try await change.value
        XCTAssertEqual(selected.model, keptModel)
        XCTAssertEqual(selected.effort, keptEffort)
        XCTAssertEqual(chat.model, keptModel)
        XCTAssertEqual(chat.effort, keptEffort)
    }
}

extension ChatSessionTests {
    /// Upstream aa2ec15 testTheSubscriptionIsInTheBackgroundWhileNoThreadShowsIt, on the live fixture (no scripted
    /// helper; what the app asked is AppHelper.asked): a chat no thread shows has its followed objects, its listing and
    /// its records, marked background on the helper (`chat.background`); thread views showing it put them in front,
    /// once per change and in order (two views, then none), and the helper takes every mark. Ours: every helper of
    /// protocol v1 knows chat.background, so there is no feature to wait for (upstream's older helper case has none).
    func testTheChatIsInTheBackgroundWhileNoThreadShowsIt() async throws {
        let start = AppHelper.asked.withLock { $0.count }
        let chat = try await opened("Plan the migration")
        let marks = { AppHelper.asked.withLock { Array($0.dropFirst(start)) }.compactMap { ask -> (object: UInt32, background: Bool, refused: Bool)? in
            guard case .chat(.background(let mark)) = ask.command else { return nil }
            return (mark.object, mark.background, ask.refused)
        } }
        try await TestSupport.eventually(diagnostic: "\(marks())") { marks().count == 2 }
        XCTAssertEqual(marks().map(\.background), [true, true], "opened ahead of any thread: in the background")
        XCTAssertEqual(Set(marks().map(\.object)).count, 2, "its listing and its records")
        chat.threadShown(true)
        chat.threadShown(true)
        chat.threadShown(false)
        try await TestSupport.eventually(diagnostic: "\(marks())") { marks().count == 4 }
        chat.threadShown(false)
        try await TestSupport.eventually(diagnostic: "\(marks())") { marks().count == 6 }
        XCTAssertEqual(marks().map(\.background), [true, true, false, false, true, true], "once per change, in order")
        XCTAssertFalse(marks().contains { $0.refused }, "the helper takes them: \(marks())")
    }
}

private extension ChatSessionTests {
    private func opened(_ helper: ScriptedHelper, records: [[String: Any]], earlier: String? = nil, state: [String: Any]? = nil,
                        key: String = "claude", session: String? = nil,
                        outbox: ChatOutbox = ChatOutbox(store: ChatOutboxMemoryStore())) async throws -> MobileChatSession {
        let chat = MobileChatSession.scripted(helper, outbox: outbox)
        try await TestSupport.eventually { helper.subscription("chat.open") != nil }
        let id = try XCTUnwrap(helper.subscription("chat.open"))
        let name = session ?? conversation
        helper.notify(id, "chat.history", ChatFixture.history(session: name, key: key, state: state ?? ChatFixture.state(busy: false), pending: true))
        helper.notify(id, "chat.history", ChatFixture.history(session: name, key: key, records: records, earlier: earlier))
        try await TestSupport.eventually { chat.phase == .verified && !chat.loadingHistory }
        return chat
    }

    private func script(_ helper: ScriptedHelper, _ extra: @escaping (ScriptedHelper.Request) -> ScriptedHelper.Reply? = { _ in nil }) {
        helper.script { request in
            if let reply = extra(request) { return reply }
            switch request.method {
            case "chat.open": return .open
            case "queue.list": return .result([Any]())
            default: return .result(NSNull())
            }
        }
    }
}
