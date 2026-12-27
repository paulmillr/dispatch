import DispatchCore
import AppKit
import SwiftUI
import XCTest
@testable import DispatchApp

@MainActor
final class ChatQueueTests: RecordedCase {

    func testMenuKeysUseCheckedSubmissionAndPreserveRejectedAndUncertainOutcomes() {
        let replies = [(true, true), (false, false), (false, true)]
        let outcomes: [Bool?] = replies.map { written, uncertain in
            let reply = HelperChat.Sent(written: written, may_have_sent: uncertain, reason: "fixture rejection")
            do { try reply.confirmed(); return nil }
            catch { return ChatInputNotSent.deliveryUncertain(error, started: true) }
        }
        XCTAssertEqual(outcomes, [nil, false, true])
    }

    func testDeliveryUncertaintyRequiresStartedInputAndNoProofOfRejection() throws {
        let error = NSError(domain: "delivery", code: 1)
        var cases: [(Error, Bool)] = [(error, true), (ChatInputNotSent(error), false)]
        // A helper's refusal typed nothing unless it says so; a lost connection may have lost the reply.
        for (code, uncertain) in [("input", false), ("deadline", false), ("uncertain", true), ("connection_closed", true)] {
            cases.append((HelperFailure(code: code, message: "fixture"), uncertain))
        }
        for uncertain in [false, true] {
            let result = HelperChat.Sent(written: false, may_have_sent: uncertain, reason: "failed")
            do {
                try result.confirmed()
                XCTFail("A refused or unconfirmed delivery must report its outcome")
            } catch {
                cases.append((error, uncertain))
                cases.append((ChatInputNotSent(error), false))
            }
        }
        let actual = cases.map { error, _ in
            [false, true].map { ChatInputNotSent.deliveryUncertain(error, started: $0) }
        }
        XCTAssertEqual(actual, cases.map { [false, $0.1] })
    }

    func testQueueUsesStableSSHIdentityButRejectsProcessReplacement() throws {
        let (chat, session) = try queuedFixture()
        session.queuedMessages = []; session.process = nil; session.host = "host"
        session.helperNativeQueue = true // This test keeps held rows in the app; no stand-in requests.
        session.binding = .init(session: "original", transcript: "first", pid: 42, start: [1, 0], executable: "/bin/agent")
        session.queueBusy = true; session.draft = "remote message"; chat.queue(session)
        session.binding = .init(session: "original", transcript: "rotated", pid: 42, start: [1, 0], executable: "/bin/agent")
        XCTAssertTrue(session.queuedMessages[0].matches(session), "Transcript replacement does not replace its owner")
        session.binding = .init(session: "original", transcript: "rotated", pid: 42, start: [2, 0], executable: "/bin/agent")
        chat.drainQueue(session)
        XCTAssertFalse(session.queuedMessages[0].matches(session), "A reused remote PID is another owner")
        XCTAssertEqual(session.queuedMessages[0].pause, .destinationChanged)
    }

    func testDisconnectKeepsBindingButPermissionRevocationRequiresReview() throws {
        let (chat, session) = try queuedFixture()
        let endpoint = HelperWorkspace.Endpoint.remote(SSHConnectionID())
        session.helper = HelperChat(terminal: 0, endpoint: endpoint)
        session.process = nil; session.host = "host"
        session.helperNativeQueue = true
        session.binding = .init(session: "original", transcript: nil, pid: 42, start: [1, 0], executable: "/bin/agent")
        session.queuedMessages = []; session.queueBusy = true
        session.draft = "survives reconnect"; chat.queue(session)
        chat.helperExited(endpoint)
        XCTAssertFalse(session.active)
        XCTAssertTrue(session.queuedMessages[0].matches(session))
        XCTAssertNil(session.queuePaused, "Untouched replies may resume after the same destination is verified")
        session.active = true
        chat.helperExited(endpoint, disabled: true)
        XCTAssertFalse(session.queuedMessages[0].matches(session))
        XCTAssertEqual(session.queuedMessages[0].pause, .destinationChanged)
    }

    func testCommandWaitsForTerminalQuestionToFinishClosing() throws {
        let (chat, session) = try queuedFixture()
        session.queuedMessages = []; session.busy = false; session.queueBusy = true
        let question = HelperChat.Interaction(id: "question", key: nil, approval: false, blocking: true,
            questions: [.init(id: "size", header: "Size", text: "Choose an option", secret: false,
                options: [.init(id: "small", label: "Small", detail: nil), .init(id: "large", label: "Large", detail: nil)],
                multiple: false, custom: false, blocks: nil)], turn: nil, record: nil)
        chat.receiveHelper(.interaction(question), session: session)
        session.draft = "/new"; chat.sendFromComposer(session)
        XCTAssertEqual(session.queuedMessages.map(\.text), ["/new"])
        XCTAssertTrue(session.queuedMessages[0].isCommand)
        XCTAssertNil(session.command)
        chat.receiveHelper(.interaction(.init(id: "question", key: nil, approval: false, blocking: true,
            questions: [], turn: nil, record: nil)), session: session)
        XCTAssertFalse(session.waitingForAnswer)
        XCTAssertEqual(session.queuedMessages.map(\.text), ["/new"])
    }

    func testSteeringKeepsTurnIdentityWhenItsStartPredatesThePrompt() {
        func record(_ kind: String, _ id: String, _ time: Int64, text: String = "") -> HelperChat.Record {
            .init(id: id, turn: "running", kind: kind, text: text, title: "", output: "", blocks: [],
                completed: true, exit_code: nil, patch: nil, time_ms: time, documents: [], tool: nil, inline_reasoning: false)
        }
        for previous in [nil, "previous"] as [String?] {
            let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
            let session = chat.session(for: System.uuid())
            session.helper = HelperChat(terminal: 0)
            session.active = true; session.busy = true; session.activeTurnID = previous
            session.showOptimisticPrompt("steer this turn", at: Date(timeIntervalSince1970: 100))
            session.awaitingPromptAck = true; session.promptBoundary = .init(said: .init(rows: [(id: "earlier", time: 100_000)]))
            chat.receiveHelper(.records([record("turn_started", "started", 99_000)]), session: session)
            XCTAssertTrue(session.awaitingPromptAck, "A prior start cannot acknowledge this input")
            XCTAssertEqual(session.activeTurnID, "running")
            chat.receiveHelper(.records([record("user", "steered", 100_000, text: "steer this turn"),
                record("turn_ended", "ended", 101_000)]), session: session)
            chat.receiveHelper(.state(.init(busy: false, activity: nil, model: nil, model_label: nil,
                effort: nil, usage: nil, goal: nil, draft: nil, attention: nil, title: nil,
                compacting: false, service_tier: nil)), session: session)
            XCTAssertNil(session.optimisticPrompt)
            XCTAssertFalse(session.awaitingPromptAck)
            XCTAssertFalse(session.busy)
        }
    }

    func testQueueWaitsForBothIdleStateAndTurnCompletion() throws {
        for recordsFirst in [false, true] {
            let (chat, session) = try queuedFixture()
            for index in session.queuedMessages.indices { session.queuedMessages[index].local = true }  // The host refused them.
            session.binding = .init(session: "original", transcript: nil, pid: 42, start: [1, 0], executable: "/bin/agent")
            session.showOptimisticPrompt("previous", at: Date(timeIntervalSince1970: 100))
            session.awaitingPromptAck = true
            session.promptBoundary = .init(said: .init(rows: [(id: "earlier", time: 100_000)]))
            session.activeTurnID = "previous-turn"
            let records = HelperChat.Event.records([.init(id: "started", turn: "running", kind: "turn_started",
                text: "", title: "", output: "", blocks: [], completed: true, exit_code: nil,
                patch: nil, time_ms: 100_000, documents: [], tool: nil, inline_reasoning: false),
                .init(id: "previous", turn: "running", kind: "user",
                text: "previous", title: "", output: "", blocks: [], completed: true, exit_code: nil,
                patch: nil, time_ms: 100_000, documents: [], tool: nil, inline_reasoning: false),
                .init(id: "ended", turn: "running", kind: "turn_ended", text: "", title: "", output: "", blocks: [],
                    completed: true, exit_code: nil, patch: nil, time_ms: 101_000, documents: [], tool: nil, inline_reasoning: false)])
            let idle = HelperChat.Event.state(.init(busy: false, activity: nil, model: nil, model_label: nil,
                effort: nil, usage: nil, goal: nil, draft: nil, attention: nil, title: nil,
                compacting: false, service_tier: nil))
            chat.receiveHelper(recordsFirst ? records : idle, session: session)
            XCTAssertNil(session.queuedSubmissionID, "Neither acknowledgement while busy nor idle before acknowledgement permits delivery")
            chat.receiveHelper(recordsFirst ? idle : records, session: session)
            XCTAssertEqual(session.queuedSubmissionID, session.queuedMessages.first?.id)
            XCTAssertEqual(session.queuedMessages.map(\.text), ["first", "second"], "Rows remain until checked delivery completes")
            session.helperTask?.cancel()
        }
    }

    func testQueueDoesNotTreatStartAcknowledgementAsTurnCompletion() throws {
        let (chat, session) = try queuedFixture()
        session.binding = .init(session: "original", transcript: nil, pid: 42, start: [1, 0], executable: "/bin/agent")
        session.awaitingPromptAck = true; session.promptBoundary = .init([])
        // Real full047 app journal: old idle, new turn start, then busy in the same read. Whatever drains the queue in
        // between (the send's own completion, mix52) finds the started turn busy, not the stale idle.
        for event in [HelperChat.Event.state(.init(busy: false, activity: nil, model: nil, model_label: nil,
                        effort: nil, usage: nil, goal: nil, draft: nil, attention: nil, title: nil,
                        compacting: false, service_tier: nil)),
                      .records([.init(id: "started", turn: "running", kind: "turn_started", text: "", title: "",
                        output: "", blocks: [], completed: true, exit_code: nil, patch: nil,
                        time_ms: 100_000, documents: [], tool: nil, inline_reasoning: false)]),
                      .state(.init(busy: true, activity: "working", model: nil, model_label: nil,
                        effort: nil, usage: nil, goal: nil, draft: nil, attention: nil, title: nil,
                        compacting: false, service_tier: nil))] {
            chat.receiveHelper(event, session: session)
            chat.drainQueue(session)
            XCTAssertNil(session.queuedSubmissionID)
            XCTAssertEqual(session.queuedMessages.map(\.text), ["first", "second"])
        }
        XCTAssertFalse(session.awaitingPromptAck)
        XCTAssertTrue(session.busy)
    }

    private func queuedFixture() throws -> (ChatCoordinator, ChatSession) {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        let session = chat.session(for: System.uuid())
        session.active = true; session.showChat = true; session.busy = true; session.sessionID = "original"
        session.process = try XCTUnwrap(AgentProcess.capture(System.pid))
        // Queueing belongs to a helper chat; terminal 0 is no helper terminal (only the app's queue state).
        session.helper = HelperChat(terminal: 0)
        // Held while queueing: the app's queue state only, nothing uploaded to the stand-in.
        session.queueBusy = true
        for text in ["first", "second"] { session.draft = text; chat.queue(session) }
        session.queueBusy = false
        return (chat, session)
    }

    func testAttentionAndRetryDoNotPauseUntouchedMessages() throws {
        let (chat, session) = try queuedFixture()
        chat.requireTerminalAttention(session, status: "Answer in Terminal")
        XCTAssertNil(session.queuePaused)
        session.busy = false
        chat.retryChat(session)
        XCTAssertNil(session.terminalAttention)
        XCTAssertNil(session.queuePaused)
        XCTAssertNotNil(session.queueWaiting, "This fixture has no terminal, so it waits for one")
        XCTAssertEqual(session.queuedMessages.count, 2)
    }

    /// A row deleted while the host takes one is never sent: here at once while it is still this Mac's, else once the
    /// host is done with it.
    func testADeleteDuringAHandoverIsNeverLost() throws {
        let (chat, session) = try queuedFixture()
        let ids = session.queuedMessages.map(\.id)
        // The host is taking the first.
        session.queueBusy = true; session.queuedMessages[0].pending = true
        chat.removeQueued(ids[1], from: session)
        XCTAssertEqual(session.queuedMessages.map(\.id), [ids[0]], "still this Mac's: gone at once")
        chat.removeQueued(ids[0], from: session)
        XCTAssertEqual(session.queuedMessages.map(\.id), [ids[0]], "on its way: it goes with the host's answer")
        session.queueBusy = false; session.queuedMessages[0].pending = false
        chat.drainQueue(session)
        XCTAssertEqual(session.queuedMessages.map(\.id), [])
        XCTAssertTrue(session.removeAfterUpload.isEmpty)
    }

    func testFailedSendNowExplainsAndKeepsMessageQueued() throws {
        let (chat, session) = try queuedFixture()
        let first = session.queuedMessages[0].id
        // This fixture has no terminal, so the agent cannot take input mid-turn.
        chat.sendNow(session, queuedID: first)
        XCTAssertTrue(session.submissionFailure?.hasPrefix("Could not send now:") == true, session.submissionFailure ?? "no failure shown")
        XCTAssertEqual(session.queuedMessages.map(\.id).first, first)
        XCTAssertNil(session.queuedMessages[0].pause)
        XCTAssertNil(session.queuePaused)
    }

    /// A message sent while the connection is gone left nothing with the agent: it waits in the queue, where the
    /// reconnected chat sends it, instead of coming back as an error.
    func testAMessageThatNeverLeftWaitsInTheQueue() async throws {
        let (chat, session) = try queuedFixture()
        session.queuedMessages = []; session.busy = false
        session.binding = .init(session: "original", transcript: nil, pid: 42, start: [1, 0], executable: "/bin/agent")
        session.draft = "hello"
        chat.sendFromComposer(session)
        try await TestSupport.eventually { session.submissionID == nil }
        XCTAssertEqual(session.queuedMessages.map(\.text), ["hello"])
        XCTAssertNil(session.queuedMessages.first?.pause)
        XCTAssertEqual(session.draft, "")
        XCTAssertNil(session.submissionFailure)
        XCTAssertNil(session.optimisticPrompt)
        XCTAssertFalse(session.busy)
        XCTAssertNotNil(session.queueWaiting)
        chat.stop()
    }

    /// A send of unknown outcome is settled by the transcript, never by an earlier message of the same words.
    func testTheTranscriptSettlesAnUncertainMessage() throws {
        func record(_ id: String, _ text: String, _ time: Int64) -> HelperChat.Record {
            .init(id: id, turn: id, kind: "user", text: text, title: "", output: "", blocks: [], completed: true, exit_code: nil,
                  patch: nil, time_ms: time, documents: [], tool: nil, inline_reasoning: false)
        }
        let (chat, session) = try queuedFixture()
        chat.receiveHelper(.records([record("a", "continue", 100_000)]), session: session)
        let items = { session.turns.flatMap(\.items) }
        XCTAssertNil(ChatUnsettled(text: "continue", attachments: [], items: items(), recent: []), "shown already: the user decides")
        XCTAssertNil(ChatUnsettled(text: "go on", attachments: [], items: items(), recent: ["go on"]), "one may still come")
        let first = session.queuedMessages[0].id
        session.pauseQueued(first, reason: .uncertain)
        session.queuedMessages[0].unsettled = ChatUnsettled(text: "first", attachments: [], items: items(), recent: [])
        chat.receiveHelper(.records([record("old", "first", 90_000)]), session: session)
        XCTAssertEqual(session.queuedMessages.first?.id, first, "an older row is another message")
        chat.receiveHelper(.records([record("b", "first", 110_000)]), session: session)
        XCTAssertEqual(session.queuedMessages.map(\.text), ["second"])
        session.draft = "deploy it"
        session.submissionFailure = "It may have been sent."
        session.unsettled = ChatUnsettled(text: "deploy it", attachments: [], items: items(), recent: [])
        chat.receiveHelper(.records([record("c", "deploy it", 120_000)]), session: session)
        XCTAssertEqual(session.draft, "")
        XCTAssertNil(session.submissionFailure)
        session.queuedMessages = []
    }

    func testUncertainHeadSurvivesUnrelatedEditAndRetryButDiscardReleasesQueue() throws {
        let (chat, session) = try queuedFixture()
        let first = session.queuedMessages[0].id, second = session.queuedMessages[1].id
        session.pauseQueued(first, reason: .uncertain)
        chat.editQueued(second, in: session); session.draft = "edited second"; chat.queue(session)
        chat.requireTerminalAttention(session, status: "Inspect delivery")
        chat.retryChat(session); chat.resumeQueue(session)
        XCTAssertEqual(session.queuedMessages[0].pause, .uncertain)
        session.busy = false
        chat.sendNow(session, queuedID: first)
        XCTAssertNil(session.submissionID)
        chat.removeQueued(first, from: session)
        XCTAssertNil(session.queuePaused)
        XCTAssertNotNil(session.queueWaiting, "Removing the failed head immediately attempts the next message")
        XCTAssertEqual(session.queuedMessages.map(\.text), ["edited second"])
    }

    func testRequeueRetargetsOnlyEditedMessageAfterConversationChange() throws {
        let (chat, session) = try queuedFixture()
        session.resetConversation(); session.sessionID = "replacement"; session.busy = true
        let first = session.queuedMessages[0].id, second = session.queuedMessages[1].id
        chat.editQueued(second, in: session); session.draft = "new conversation input"; chat.queue(session)
        XCTAssertFalse(session.queuedMessages[0].matches(session))
        XCTAssertEqual(session.queuedMessages[0].pause, .destinationChanged)
        XCTAssertTrue(session.queuedMessages[1].matches(session))
        XCTAssertNil(session.queuedMessages[1].pause)
        chat.resumeQueue(session)
        XCTAssertNotNil(session.queuePaused)
        chat.sendNow(session, queuedID: first)
        XCTAssertNil(session.submissionID)
        chat.removeQueued(first, from: session)
        XCTAssertNil(session.queuePaused)
    }

    func testConversationBindingDetectsChangeWithoutResetAndAllowsInitialAdoption() throws {
        let (chat, session) = try queuedFixture()
        session.sessionID = "different"; session.busy = false
        chat.drainQueue(session)
        XCTAssertEqual(session.queuedMessages[0].pause, .destinationChanged)
        session.queuedMessages = []; session.sessionID = nil; session.busy = true
        session.draft = "first conversation"; chat.queue(session)
        session.sessionID = "initial"
        XCTAssertTrue(session.queuedMessages[0].matches(session))
        session.resetConversation()
        XCTAssertFalse(session.queuedMessages[0].matches(session))
    }

    func testResumeAfterStopPreservesUncertainMessages() throws {
        let (chat, session) = try queuedFixture()
        session.pauseQueued(session.queuedMessages[1].id, reason: .uncertain)
        session.stopQueue()
        XCTAssertEqual(session.queuedMessages[0].pause, .stopped)
        chat.resumeQueue(session)
        XCTAssertNil(session.queuedMessages[0].pause)
        XCTAssertEqual(session.queuedMessages[1].pause, .uncertain)
    }

    func testIdleComposerSubmissionSkipsQueueUI() throws {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        let session = chat.session(for: System.uuid())
        session.active = true; session.showChat = true
        session.process = try XCTUnwrap(AgentProcess.capture(System.pid))
        // Queueing belongs to a helper chat; terminal 0 is no helper terminal (only the app's queue state).
        session.helper = HelperChat(terminal: 0)
        session.draft = "send directly"

        // This fixture deliberately has no terminal target. Direct delivery
        // therefore preserves the draft with an error; the old queue-first
        // path left the same message visible as a queued card instead.
        chat.sendFromComposer(session)

        XCTAssertTrue(session.queuedMessages.isEmpty)
        XCTAssertNil(session.queuePaused)
        XCTAssertEqual(session.draft, "send directly")
        XCTAssertNotNil(session.submissionFailure)
    }

    func testEditingKeepsOrderAndCancelRestoresOriginal() throws {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        let session = chat.session(for: System.uuid())
        session.active = true; session.busy = true
        session.process = try XCTUnwrap(AgentProcess.capture(System.pid))
        // Queueing belongs to a helper chat; terminal 0 is no helper terminal (only the app's queue state).
        session.helper = HelperChat(terminal: 0)
        for text in ["first", "second", "/status"] { session.draft = text; chat.queue(session) }
        let ids = session.queuedMessages.map(\.id)
        XCTAssertTrue(session.queuedMessages[2].isCommand)
        chat.editQueued(ids[1], in: session)
        session.draft = "changed second"
        chat.sendFromComposer(session)
        XCTAssertEqual(session.queuedMessages.map(\.id), ids)
        XCTAssertEqual(session.queuedMessages.map(\.text), ["first", "changed second", "/status"])
        XCTAssertNil(session.editingQueuedID)
        chat.editQueued(ids[0], in: session)
        session.draft = "cancelled change"
        chat.cancelQueuedEdit(session)
        XCTAssertEqual(session.queuedMessages.first?.text, "first")
        XCTAssertEqual(session.draft, "")
        XCTAssertEqual(session.queuedMessages.map(\.id), ids)
    }

    func testCommandCompletionAndQueueNavigationDoNotSubmit() throws {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        let session = chat.session(for: System.uuid())
        session.active = true; session.busy = true
        session.process = try XCTUnwrap(AgentProcess.capture(System.pid))
        // Queueing belongs to a helper chat; terminal 0 is no helper terminal (only the app's queue state).
        session.helper = HelperChat(terminal: 0)
        // The commands the helper's Codex harness reports (chat.history commands).
        session.helperCommands = ["/btw", "/side", "/fast", "/compact", "/rename", "/init", "/review", "/stop", "/copy", "/model",
                                  "/plan", "/goal", "/clear", "/status", "/terminal", "/hooks", "/permissions", "/resume", "/exit", "/quit"]
        session.draft = "queued"; chat.queue(session)
        let editor = ChatComposer.ComposerTextView()
        editor.session = session
        let window = NSWindow()
        defer { AppReplay.retire { window.orderOut(nil) } }
        editor.keyDown(with: TerminalTestSupport.keyEvent(126, "", in: window))
        XCTAssertEqual(session.selectedQueuedID, session.queuedMessages[0].id)
        editor.keyDown(with: TerminalTestSupport.keyEvent(125, "", in: window))
        XCTAssertNil(session.selectedQueuedID)
        session.draft = "/bt"; editor.string = "/bt"
        var sends = 0; editor.submit = { sends += 1 }
        editor.keyDown(with: TerminalTestSupport.keyEvent(48, "\t", in: window))
        XCTAssertEqual(session.draft, "/btw ")
        XCTAssertEqual(sends, 0)
        XCTAssertTrue(session.matchingCommands.isEmpty)
        // Return accepts the highlighted command as Tab does; once the draft is that command, Return sends it.
        session.draft = "/comp"; editor.string = "/comp"
        editor.keyDown(with: TerminalTestSupport.keyEvent(36, "\r", in: window))
        XCTAssertEqual(session.draft, "/compact ")
        XCTAssertEqual(sends, 0)
        session.draft = "/compact"; editor.string = "/compact"
        editor.keyDown(with: TerminalTestSupport.keyEvent(36, "\r", in: window))
        XCTAssertEqual(sends, 1)
    }
    /// A send Chat refuses says why and keeps the draft; the permission card's keys answer the newest request.
    func testRefusedSendsSayWhyAndPermissionKeysAnswerTheNewestRequest() throws {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        let session = chat.session(for: System.uuid())
        session.active = true; session.busy = true; session.showChat = true
        session.process = try XCTUnwrap(AgentProcess.capture(System.pid))
        session.helper = HelperChat(terminal: 0)
        var decisions: [String: PendingApproval.Decision] = [:]
        session.approvals = ["older", "newer"].map { key in
            PendingApproval(key: key, operation: "Bash\nls fixtures") { decisions[$0.key] = $0.decision }
        }
        session.draft = "Steer this in"
        chat.sendNow(session)
        XCTAssertEqual(session.submissionFailure, "Not sent: Answer the permission request first. Your draft is preserved.")
        XCTAssertEqual(session.draft, "Steer this in")
        XCTAssertFalse(session.statusOffersTerminal, "A pending request is answered here, not in the terminal")
        XCTAssertNotNil(chat.interruptBlockReason(session))

        XCTAssertTrue(chat.canAnswerPermission(session))
        XCTAssertEqual(chat.keyedApproval(session)?.key, "newer")
        XCTAssertTrue(chat.answerPermission(session, allow: false))
        XCTAssertEqual(decisions, ["newer": .deny])
        XCTAssertTrue(chat.answerPermission(session, allow: true))
        XCTAssertEqual(decisions, ["newer": .deny, "older": .allow])
        XCTAssertFalse(chat.answerPermission(session, allow: true))

        session.submissionFailure = nil
        session.draft = "colored \u{1b}[31moutput"
        chat.queue(session)
        XCTAssertEqual(session.submissionFailure?.hasPrefix("The draft contains control characters"), true)
        session.draft = "fifty-first"
        session.queuedMessages = (0..<50).map { ChatQueuedMessage(text: "queued \($0)", process: session.process) }
        chat.queue(session)
        XCTAssertEqual(session.submissionFailure?.hasPrefix("The queue holds at most 50 messages"), true)
        XCTAssertEqual(session.draft, "fifty-first")
    }

    /// After the agent exits, its queue says nothing in it was sent; Discard All clears it.
    func testAnExitedAgentsQueueCanBeDiscarded() throws {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        let session = chat.session(for: System.uuid())
        session.active = true; session.busy = true
        session.helper = HelperChat(terminal: 0)
        session.queuedMessages = [ChatQueuedMessage(text: "first", process: nil), ChatQueuedMessage(text: "second", process: nil)]
        chat.discardQueue(session)
        XCTAssertEqual(session.queuedMessages.count, 2, "A live agent's queue is not discarded")
        session.active = false; session.agentExited = true
        XCTAssertEqual(chat.placeholder(session), "Read-only · Open in Terminal to start \(chat.agents) again")
        chat.discardQueue(session)
        XCTAssertTrue(session.queuedMessages.isEmpty)
    }

    func testMultilineControlReturnUsesSubmissionRoutingThroughAppKit() async throws {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        let session = chat.session(for: System.uuid())
        session.active = true; session.showChat = true; session.busy = true
        session.process = try XCTUnwrap(AgentProcess.capture(System.pid))
        // Queueing belongs to a helper chat; terminal 0 is no helper terminal (only the app's queue state).
        session.helper = HelperChat(terminal: 0)
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 800, height: 600), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        defer { AppReplay.retire { window.orderOut(nil); window.contentView = nil } }
        window.contentView = NSHostingView(rootView: ChatView(session: session, coordinator: chat, focused: true, floatingSwitch: false))
        NSApp.activate(ignoringOtherApps: true); window.makeKeyAndOrderFront(nil)
        try await TestSupport.eventually { window.firstResponder is ChatComposer.ComposerTextView }
        let editor = try XCTUnwrap(window.firstResponder as? ChatComposer.ComposerTextView)
        // Control-Return can carry LF and keypad Enter ETX instead of CR.
        for (code, characters): (UInt16, String) in [(36, "\n"), (76, "\u{3}")] {
            let message = "message \(code)\nsecond line"
            session.draft = message
            try await TestSupport.eventually { editor.string == message }
            NSApp.sendEvent(TerminalTestSupport.keyEvent(code, characters, in: window, modifiers: .control, ignoringModifiers: "\r"))
            XCTAssertEqual(session.draft, "")
            XCTAssertFalse(session.drafts.current.multiline)
            XCTAssertEqual(session.queuedMessages.last?.text, message)
        }
        XCTAssertEqual(session.queuedMessages.count, 2)
        session.draft = "/terminal\nquoted"; session.drafts.edit(multiline: true)
        try await TestSupport.eventually { editor.string == "/terminal\nquoted" }
        XCTAssertTrue(editor.performKeyEquivalent(with: TerminalTestSupport.keyEvent(36, "\n", in: window, modifiers: .control)))
        XCTAssertTrue(session.showChat, "A multiline /terminal is literal text")
        XCTAssertEqual(session.queuedMessages.last?.text, "/terminal\nquoted")
        XCTAssertEqual(session.queuedMessages.count, 3)
        XCTAssertTrue(session.queuedMessages.last?.delivery?.draft.multiline == true)
        session.draft = "/terminal"
        chat.sendFromComposer(session)
        XCTAssertFalse(session.showChat, "A fresh compact buffer still supports commands")
        XCTAssertEqual(session.queuedMessages.count, 3)
    }

    func testMultilineSlashAndBangStayLiteralAcrossQueueEditingAndDelivery() throws {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        let session = chat.session(for: System.uuid())
        session.active = true; session.showChat = true; session.busy = true
        session.process = try XCTUnwrap(AgentProcess.capture(System.pid))
        // Queueing belongs to a helper chat; terminal 0 is no helper terminal (only the app's queue state).
        session.helper = HelperChat(terminal: 0)
        for text in ["/new\nnow", "/terminal\nquoted text", "/model\nfast", "!echo example\nmore"] {
            session.draft = text
            session.drafts.edit(multiline: true)
            XCTAssertFalse(session.draftIsCommand)
            chat.sendFromComposer(session)
            XCTAssertEqual(session.queuedMessages.last?.text, text)
            XCTAssertTrue(session.showChat)
            XCTAssertNil(session.command)
            XCTAssertNil(session.commandResult)
        }
        let first = try XCTUnwrap(session.queuedMessages.first)
        chat.editQueued(first.id, in: session)
        XCTAssertEqual(session.draft, "/new\nnow")
        XCTAssertTrue(session.drafts.current.multiline)
        XCTAssertFalse(session.draftIsCommand)
        chat.queue(session)
        session.busy = false
        session.draft = "trigger draining"; chat.queue(session)
        // No terminal exists: wait without executing /terminal or requiring an edit.
        XCTAssertNil(session.queuePaused)
        XCTAssertNotNil(session.queueWaiting)
        XCTAssertTrue(session.showChat)
        XCTAssertEqual(session.queuedMessages.first?.text, "/new\nnow")
        XCTAssertNil(session.command)
        session.showOptimisticPrompt("/new")
        XCTAssertEqual(session.optimisticPrompt?.text, "/new")
    }

    func testQueueTipKeepsTheContainingWindowSize() async throws {
        let previous = ChatThemeStore.shared.current
        defer { AppReplay.retire { ChatThemeStore.shared.current = previous } }
        var configured = ChatTheme.standard
        configured.typography = ChatTypography(preferences: Preferences())
        for theme in [ChatTheme.standard, configured] {
            ChatThemeStore.shared.current = theme
            let chat = ChatCoordinator(enabled: true)
            let session = chat.session(for: System.uuid())
            session.active = true; session.showChat = true; session.busy = true
            session.process = try XCTUnwrap(AgentProcess.capture(System.pid))
        // Queueing belongs to a helper chat; terminal 0 is no helper terminal (only the app's queue state).
        session.helper = HelperChat(terminal: 0)
            let window = NSWindow(contentRect: NSRect(x: 100, y: 100, width: 800, height: 600),
                                  styleMask: [.titled], backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false
            let content = NSHostingView(rootView: ChatView(session: session, coordinator: chat, focused: true, floatingSwitch: false))
            window.contentView = content; window.orderFront(nil)
            defer { window.orderOut(nil); window.contentView = nil }
            try await TestSupport.eventually { !PresentationTestSupport.views(of: ChatComposer.ComposerTextView.self, in: content).isEmpty }
            let size = content.bounds.size
            for text in ["first", "second", "third"] { session.draft = text; chat.queue(session) }
            try await TestSupport.eventually { chat.queueTipShown }
            content.layoutSubtreeIfNeeded()
            XCTAssertEqual(session.queuedMessages.map(\.text), ["first", "second", "third"])
            XCTAssertEqual(content.bounds.size, size)
            XCTAssertLessThanOrEqual(window.contentMinSize.height, size.height)
        }
    }

    func testDraggingQueueHandleReordersWithoutPasteboard() async throws {
        let chat = ChatCoordinator(enabled: true)
        let session = chat.session(for: System.uuid())
        session.active = true; session.showChat = true; session.busy = true
        session.process = try XCTUnwrap(AgentProcess.capture(System.pid))
        // Queueing belongs to a helper chat; terminal 0 is no helper terminal (only the app's queue state).
        session.helper = HelperChat(terminal: 0)
        let window = NSWindow(contentRect: NSRect(x: 100, y: 100, width: 800, height: 600),
                              styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        let content = NSHostingView(rootView: ChatView(session: session, coordinator: chat, focused: true, floatingSwitch: false))
        window.contentView = content; window.orderFront(nil)
        defer { AppReplay.retire { window.orderOut(nil); window.contentView = nil } }
        try await TestSupport.eventually { !PresentationTestSupport.views(of: ChatComposer.ComposerTextView.self, in: content).isEmpty }
        for text in ["first", "second", "third"] { session.draft = text; chat.queue(session) }
        let ids = session.queuedMessages.map(\.id); session.selectedQueuedID = ids.last  // opens the folded queue's list
        XCTAssertEqual(ids.count, 3)
        XCTAssertTrue(chat.canReorderQueue(session))
        func handle(_ id: UUID) -> ReorderTrackingView? {
            PresentationTestSupport.views(of: ReorderTrackingView.self, in: content).first { $0.configuration.item == .queued(id) }
        }
        try await TestSupport.eventually { content.layoutSubtreeIfNeeded(); return ids.allSatisfy { handle($0).map { $0.bounds.intersection($0.visibleRect).height >= $0.bounds.height } == true } }
        let source = try XCTUnwrap(handle(ids[0])), target = try XCTUnwrap(handle(ids[2]))
        func mouse(_ type: NSEvent.EventType, _ point: NSPoint) -> NSEvent {
            NSEvent.mouseEvent(with: type, location: point, modifierFlags: [], timestamp: 0,
                               windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1)!
        }
        let start = source.convert(NSPoint(x: source.bounds.midX, y: source.bounds.midY), to: nil)
        let end = target.convert(NSPoint(x: target.bounds.midX, y: target.bounds.maxY - 1), to: nil)
        var events = [mouse(.leftMouseDragged, end), mouse(.leftMouseUp, end)]
        source.trackMouse(with: mouse(.leftMouseDown, start)) { events.isEmpty ? nil : events.removeFirst() }
        XCTAssertEqual(session.queuedMessages.map(\.text), ["second", "third", "first"])
    }

    func testReturnAndKeypadEnterQueueWhileBusyAndCheckingActivity() async throws {
        let chat = ChatCoordinator(enabled: true)
        let session = chat.session(for: System.uuid())
        session.active = true; session.showChat = true; session.busy = true
        session.version = "0.153.4"; session.process = try XCTUnwrap(AgentProcess.capture(System.pid))
        // A helper chat whose agent the helper has not bound: rows stay here, sends are refused (draft kept).
        session.helper = HelperChat(terminal: 0)
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 800, height: 600), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: ChatView(session: session, coordinator: chat, focused: true, floatingSwitch: false))
        window.orderFront(nil)
        defer { AppReplay.retire { window.orderOut(nil); window.contentView = nil } }
        try await Task.sleep(for: .milliseconds(150))
        let editor = try XCTUnwrap(PresentationTestSupport.views(of: ChatComposer.ComposerTextView.self, in: try XCTUnwrap(window.contentView)).first)
        for (code, text) in [(UInt16(36), "first"), (UInt16(76), "second")] {
            session.draft = text
            editor.keyDown(with: try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                windowNumber: window.windowNumber, context: nil, characters: "\r", charactersIgnoringModifiers: "\r", isARepeat: false, keyCode: code)))
            XCTAssertEqual(session.draft, "")
        }
        XCTAssertEqual(session.queuedMessages.map(\.text), ["first", "second"])
        XCTAssertTrue(session.busy)
        XCTAssertNil(session.submissionID)
        session.draft = "from Send"
        try await Task.sleep(for: .milliseconds(150))
        NSApp.activate(ignoringOtherApps: true); window.makeKeyAndOrderFront(nil)
        try await Task.sleep(for: .milliseconds(100))
        func clickReply(_ title: String, in snapshot: PresentationTestSupport.Snapshot) throws {
            let content = try XCTUnwrap(window.contentView)
            let box = try XCTUnwrap(try snapshot.recognizedText().filter {
                $0.topCandidates(1).first?.string.hasPrefix(title) == true
            }.max { $0.boundingBox.minX < $1.boundingBox.minX }).boundingBox
            let point = NSPoint(x: box.midX * content.bounds.width,
                y: (content.isFlipped ? 1 - box.midY : box.midY) * content.bounds.height)
            try PresentationTestSupport.click(window, at: content.convert(point, to: nil))
        }
        try clickReply("Queue", in: await PresentationTestSupport.capture(window))
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(session.draft, "")
        XCTAssertEqual(session.queuedMessages.map(\.text), ["first", "second", "from Send"])
        session.draft = "send immediately"
        func modifiers(_ flags: NSEvent.ModifierFlags) throws {
            NSApp.postEvent(try XCTUnwrap(NSEvent.keyEvent(with: .flagsChanged, location: .zero,
                modifierFlags: flags, timestamp: 0, windowNumber: window.windowNumber,
                context: nil, characters: "", charactersIgnoringModifiers: "", isARepeat: false, keyCode: 58)), atStart: false)
        }
        try modifiers([.command, .option])
        try await Task.sleep(for: .milliseconds(150))
        let held = try await PresentationTestSupport.capture(window, named: "alternate-send-held", in: "chat-queue-validation")
        XCTAssertTrue(try held.text().contains("Steer"))
        try clickReply("Steer", in: held)
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(session.queuedMessages.count, 3, "Command-Option-click must bypass the queue")
        XCTAssertEqual(session.draft, "send immediately", "This fixture has no terminal, so immediate delivery preserves the draft")
        XCTAssertNotNil(session.submissionFailure, "The button must attempt immediate delivery")
        try modifiers(.option)
        try await Task.sleep(for: .milliseconds(150))
        let released = try await PresentationTestSupport.capture(window, named: "alternate-send-released", in: "chat-queue-validation")
        XCTAssertTrue(try released.text().contains("Queue"))
        XCTAssertFalse(try released.text().contains("Steer"))
        try modifiers([])
        session.busy = false; session.loadingHistory = true
        session.draft = "third"; chat.sendFromComposer(session)
        XCTAssertEqual(session.queuedMessages.map(\.text), ["first", "second", "from Send", "third"])
        editor.string = "line"; editor.setSelectedRange(NSRange(location: 4, length: 0))
        editor.keyDown(with: try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: .shift, timestamp: 0,
            windowNumber: window.windowNumber, context: nil, characters: "\r", charactersIgnoringModifiers: "\r", isARepeat: false, keyCode: 36)))
        XCTAssertEqual(editor.string, "line\n")
        XCTAssertEqual(session.queuedMessages.count, 4)
    }

    func testQueueEditingValidationAndConversationReplacement() throws {
        let chat = ChatCoordinator(enabled: true)
        let session = chat.session(for: System.uuid())
        session.draft = "preserved"
        chat.queue(session)
        XCTAssertEqual(session.draft, "preserved"); XCTAssertTrue(session.queuedMessages.isEmpty)
        session.active = true; session.busy = true; session.version = "0.153.4"
        session.process = try XCTUnwrap(AgentProcess.capture(System.pid))
        // Queueing belongs to a helper chat; terminal 0 is no helper terminal (only the app's queue state).
        session.helper = HelperChat(terminal: 0)
        for text in ["first", "second\nline"] { session.draft = text; chat.queue(session) }
        XCTAssertEqual(session.queuedMessages.map(\.text), ["first", "second\nline"])
        XCTAssertEqual(session.draft, "")
        let first = session.queuedMessages[0].id
        session.draft = "unfinished draft"
        chat.editQueued(first, in: session)
        XCTAssertEqual(session.draft, "unfinished draft"); XCTAssertEqual(session.queuedMessages.count, 2)
        session.draft = ""; chat.editQueued(first, in: session)
        XCTAssertEqual(session.draft, "first"); XCTAssertEqual(session.queuedMessages.map(\.text), ["first", "second\nline"])
        XCTAssertEqual(session.editingQueuedID, first)
        session.resetConversation()
        XCTAssertNotNil(session.queuePaused); XCTAssertEqual(session.queuedMessages.count, 2)
        chat.removeQueued(session.queuedMessages[0].id, from: session)
        chat.removeQueued(session.queuedMessages[0].id, from: session)
        XCTAssertNil(session.queuePaused)
        for text in ["!echo hello", "bad\u{1b}input", "  \n"] {
            session.version = "0.153.4"; session.draft = text; chat.queue(session)
            XCTAssertEqual(session.draft, text); XCTAssertTrue(session.queuedMessages.isEmpty)
        }
    }

    func testExistingDirectCodexAttachShowsSwitchAndControlReturnQueuesInOrder() async throws {
        let endpoint = try await CodexEndpointFixture(prefix: "dispatch-queue-", delay: 0.25, hooks: false)
        var passed = false
        defer { await AppReplay.retire { await endpoint.stop(removeState: passed) } }
        try await endpoint.start(timeout: .seconds(15))
        let runtime = TerminalRuntime.shared, previous = runtime.chat
        runtime.chat = ChatCoordinator()
        defer { AppReplay.retire { runtime.chat = previous } }
        let app = try await TmuxWalkthrough(autoClose: true, liquidGlass: false) // Reads the queue through offscreen captures.
        defer { await AppReplay.retire { await app.close() } }
        runtime.chat.setHelperIntegration("codex", enabled: false)
        await runtime.chat.integrationChanges?.value
        let command = CodexTestSupport.command(state: endpoint.state, binary: endpoint.binary)
        // Codex itself is the pane's initial process, already running before
        // Dispatch attaches; no inherited app environment or hooks are required.
        _ = try await app.server(["respawn-pane", "-k", "-t", "%0", "exec " + command])
        try await TestSupport.eventually(timeout: .seconds(15)) {
            try await app.server(["capture-pane", "-p", "-t", "%0"]).contains("dispatch-fixture default")
        }
        _ = try await app.server(["send-keys", "-l", "-t", "%0", "existing conversation"])
        try await Task.sleep(for: .milliseconds(250))
        _ = try await app.server(["send-keys", "-t", "%0", "Enter"])
        try await TestSupport.eventually(timeout: .seconds(15)) {
            try await app.server(["capture-pane", "-p", "-t", "%0"]).contains("Local fixture reply: existing conversation")
        }
        try await app.attach(); try await app.ready()
        let chat = runtime.chat, session = chat.session(for: try XCTUnwrap(app.workspace.activeSurfaceID))
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: "Existing Codex must be discoverable without hooks") {
            session.active && session.sessionID != nil && !session.loadingHistory && !session.busy
        }
        XCTAssertTrue(chat.canEnterChat(session))
        XCTAssertEqual(chat.hookStatus("codex"), .off, "Discovered without the codex integration")
        XCTAssertFalse(app.workspace.allTabIDs.contains(try XCTUnwrap(app.origin?.id)))
        chat.chooseChat(false, session: session)
        try await Task.sleep(for: .milliseconds(350))
        _ = try await PresentationTestSupport.capture(app.window, named: "existing-tmux-codex", in: "chat-queue-validation")
        XCTAssertEqual(PresentationTestSupport.accessibilityFrames("chat-mode-switch", label: "Show Chat", in: app.window).filter { !$0.isEmpty }.count, 1,
                       "The mode switch must render on an already-running Codex terminal")
        chat.chooseChat(true, session: session)
        try await TestSupport.eventually { app.window.firstResponder is ChatComposer.ComposerTextView }
        session.draft = "wait while I queue"; chat.submit(session)
        XCTAssertEqual(session.visibleTranscriptRows.last?.item?.text, "wait while I queue")
        XCTAssertNotNil(session.optimisticPrompt, "The bubble must appear before any asynchronous transcript response")
        try await TestSupport.eventually { session.busy && !session.awaitingPromptAck }
        for text in ["queued first", "remove this", "queued second\nwith newline"] {
            session.draft = text
            try await TestSupport.eventually { (app.window.firstResponder as? NSTextView)?.string == text }
            NSApp.sendEvent(TerminalTestSupport.keyEvent(36, "\r", in: app.window, modifiers: .control))
            XCTAssertEqual(session.draft, "")
        }
        XCTAssertEqual(session.queuedMessages.count, 3)
        // A history refresh before input starts is retryable. Finishing it and
        // clearing attention must deliver each queued prompt exactly once.
        session.loadingHistory = true
        chat.sendNow(session, queuedID: session.queuedMessages[0].id)
        session.loadingHistory = false
        XCTAssertNil(session.queuePaused)
        XCTAssertNotNil(session.queueWaiting)
        chat.requireTerminalAttention(session, status: "Temporary readiness check")
        XCTAssertNil(session.queuePaused)
        chat.retryChat(session)
        chat.removeQueued(session.queuedMessages[1].id, from: session)
        session.draft = "draft survives queue delivery"
        // Read the queue once the last message has landed: its copy in flight covers the composer and the queue.
        try await TestSupport.eventually { session.sendFlight == nil }
        let queued = try await PresentationTestSupport.capture(app.window, named: "queued-messages", in: "chat-queue-validation")
        XCTAssertTrue(try queued.text().contains("queued"))
        func state() -> String {
            "queue=\(session.queuedMessages.map { "\($0.text) native=\($0.native?.paused ?? ($0.native == nil ? "none" : "held")) pause=\(String(describing: $0.pause)) pending=\($0.pending) local=\($0.local)" }) "
                + "busy=\(session.busy) queueBusy=\(session.queueBusy) failure=\(session.submissionFailure ?? "none") waiting=\(session.queueWaiting ?? "none") "
                + "attention=\(session.terminalAttention ?? "none") items=\(session.turns.flatMap(\.items).map { "\($0.kind.rawValue): \($0.text.prefix(60))" })"
        }
        try await TestSupport.eventually(timeout: .seconds(25), diagnostic: state()) {
            session.queuedMessages.isEmpty && !session.busy && session.turns.flatMap(\.items).contains {
                $0.text == "Local fixture reply: queued second\nwith newline"
            }
        }
        let prompts = session.turns.flatMap(\.items).filter { $0.kind == .user }.map(\.text)
        XCTAssertEqual(prompts, ["existing conversation", "wait while I queue", "queued first", "queued second\nwith newline"])
        XCTAssertEqual(session.draft, "draft survives queue delivery")
        XCTAssertNil(session.queuePaused)
        let conversation = session.sessionID
        for source in ["/terminal\nλ😀", "!printf LITERAL_PREFIX_SAMPLE\n```\n~~~"] {
            session.draft = source
            let delivered = AgentInput.fenced(source)
            chat.sendFromComposer(session)
            XCTAssertTrue(session.showChat)
            try await TestSupport.eventually(timeout: .seconds(15), diagnostic: "Literal delivery: \(session.queuePaused ?? session.submissionFailure ?? "pending")") {
                !session.busy && session.queuedMessages.isEmpty && session.turns.flatMap(\.items).contains {
                    $0.kind == .assistant && $0.text == "Local fixture reply: " + delivered
                }
            }
            XCTAssertEqual(session.sessionID, conversation)
            XCTAssertTrue(session.turns.flatMap(\.items).contains { $0.kind == .user && $0.text == delivered })
            XCTAssertNil(session.optimisticPrompt)
            XCTAssertNil(session.queuePaused)
        }
        passed = true
    }

    func testExplicitChatOptOutIsPreservedWithoutHooks() throws {
        let domain = "dispatch-chat-opt-out-" + System.uuid().uuidString, defaults = try XCTUnwrap(UserDefaults(suiteName: domain))
        defer { AppReplay.retire { defaults.removePersistentDomain(forName: domain) } }
        defaults.set(false, forKey: "agentChatEnabled")
        XCTAssertFalse(ChatCoordinator(defaults: defaults).enabled)
        defaults.removeObject(forKey: "agentChatEnabled")
        XCTAssertTrue(ChatCoordinator(defaults: defaults).enabled)
    }

    func testChatSwitchUsesShiftCommandC() throws {
        let previous = NSApp.mainMenu
        defer { AppReplay.retire { NSApp.mainMenu = previous } }
        let controller = AppDelegate(); controller.buildMenus()
        let view = try XCTUnwrap(NSApp.mainMenu?.items.first { $0.title == "View" }?.submenu)
        let item = try XCTUnwrap(view.items.first { $0.title == "Switch Terminal / Chat" })
        XCTAssertEqual(item.keyEquivalent, "C"); XCTAssertEqual(item.keyEquivalentModifierMask, [.command, .shift])
        // ⇧⌘C must not shadow another menu command.
        let others = (NSApp.mainMenu?.items ?? []).compactMap(\.submenu).flatMap(\.items).filter { $0 !== item && !$0.isHidden }
        XCTAssertFalse(others.contains { $0.keyEquivalent.lowercased() == "c" && $0.keyEquivalentModifierMask == [.command, .shift] })
    }

}

/// Attachments in the queue: queued rows keep them, `queue.add` names them, and such rows are not edited here.
extension ChatQueueTests {
    private func attachment(_ name: String) -> ChatAttachment {
        ChatAttachment(name: name, kind: .image, size: 4_096,
                       path: "/home/example/.dispatch/attachments/0123456789abcdef0123456789abcdef/" + name, thumbnail: Data([0xFF, 0xD8]))
    }

    private func attachmentSession() throws -> (ChatCoordinator, ChatSession) {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        let session = chat.session(for: System.uuid())
        session.active = true; session.busy = true
        session.process = try XCTUnwrap(AgentProcess.capture(System.pid))
        // Queueing belongs to a helper chat; terminal 0 is no helper terminal (only the app's queue state).
        session.helper = HelperChat(terminal: 0)
        session.helperNativeQueue = true // Held rows stay in the app: no stand-in requests.
        return (chat, session)
    }

    func testAttachmentsRideQueuedRowsAndQueueAddAndAreNotEdited() throws {
        let (chat, session) = try attachmentSession()
        let chart = attachment("chart.png")
        session.drafts.attach([chart])
        chat.queue(session)
        XCTAssertEqual(session.queuedMessages.count, 1, "Attachments alone are a message")
        let row = try XCTUnwrap(session.queuedMessages.first)
        XCTAssertEqual(row.text, "")
        XCTAssertEqual(row.attachments, [chart])
        XCTAssertTrue(session.drafts.current.isEmpty)
        XCTAssertEqual(ChatQueueView.text(row), "chart.png")

        // What chat.queue.add carries for the row (ChatCoordinator.queue): its attachments' host paths, a prompt.
        XCTAssertEqual(row.attachments.attachmentPaths, [try XCTUnwrap(chart.path)])
        XCTAssertFalse(row.isCommand)
        XCTAssertNil(ChatQueuedMessage(text: "plain").attachments.attachmentPaths, "No attachments: none sent")

        chat.editQueued(row.id, in: session)
        XCTAssertNil(session.editingQueuedID, "An edit would drop the attachments")
        XCTAssertTrue(session.drafts.current.isEmpty)

        // A command takes none: nothing is queued and the draft keeps both.
        session.draft = "/status"
        session.drafts.attach([attachment("deck.jpg")])
        chat.queue(session)
        XCTAssertEqual(session.queuedMessages.count, 1)
        XCTAssertNotNil(session.submissionFailure)
        XCTAssertEqual(session.draft, "/status")
        XCTAssertEqual(session.drafts.current.attachments.map(\.name), ["deck.jpg"])
        session.clearDraft()

        // An upload still running would be left out: the message waits for it.
        session.draft = "and this one"
        session.attachmentUploads = [ChatAttachmentUpload(id: "upload", draft: session.drafts.current.id, scope: session.drafts.scope,
                                                          name: "deck.jpg", source: .data(name: "deck.jpg", Data([1])))]
        chat.queue(session)
        XCTAssertEqual(session.queuedMessages.count, 1)
        XCTAssertNotNil(session.submissionFailure)
        session.attachmentUploads = []
        chat.queue(session)
        XCTAssertEqual(session.queuedMessages.map(\.text), ["", "and this one"])
        XCTAssertEqual(session.queuedMessages.last?.attachments, [])
    }

    func testNativeRowsShowAttachmentPlaceholders() throws {
        let (chat, session) = try attachmentSession()
        let preview: [[String: Any]] = [["kind": "text", "text": "look"], ["kind": "attachment", "type": "image"],
                                        ["kind": "attachment", "type": "file"]]
        let entry = try JSONDecoder().decode(HelperChat.Queued.self, from: JSONSerialization.data(withJSONObject: [
            "id": "one", "mode": "prompt", "revision": 1, "preview": preview,
            "editable": false, "editing": false, "paused": NSNull(), "error": NSNull()]))
        chat.receiveHelperQueue([entry], session: session)
        let row = try XCTUnwrap(session.queuedMessages.first)
        XCTAssertEqual(row.text, "look", "The attachments show as chips, not in the text")
        XCTAssertEqual(row.attachments.map(\.kind), [.image, .file])
        XCTAssertEqual(row.attachments.map(\.name), ["Image", "File"])
        XCTAssertFalse(row.editable)
        chat.receiveHelperQueue([entry], session: session)
        XCTAssertEqual(session.queuedMessages.first?.attachments.map(\.id), row.attachments.map(\.id), "Snapshots keep the chips")
        chat.editQueued(row.id, in: session)
        XCTAssertNil(session.editingQueuedID)
    }

    func testAttachIsOfferedOnlyWhereTheHelperKeepsAttachments() throws {
        let (chat, session) = try attachmentSession()
        session.helper = nil
        XCTAssertFalse(chat.canAttach(session), "No helper attached")
        session.helper = HelperChat(archive: .init(key: "codex", path: "/tmp/archive.jsonl", session: "archived"))
        XCTAssertFalse(chat.canAttach(session), "An archived transcript takes no input")
        session.helper = HelperChat(terminal: 0, endpoint: .remote(SSHConnectionID()))
        XCTAssertFalse(chat.canAttach(session), "A remote host without an open route cannot upload attachments")
        session.helper = HelperChat(terminal: 0)
        XCTAssertTrue(chat.canAttach(session))
        session.draft = "/status"
        XCTAssertFalse(chat.canAttach(session), "Commands take none")
        session.draft = ""
        session.editingQueuedID = System.uuid()
        XCTAssertFalse(chat.canAttach(session), "A queued message keeps its own")
        session.editingQueuedID = nil
        session.active = false
        XCTAssertFalse(chat.canAttach(session))
        session.active = true

        // Too many for one message: nothing is uploaded.
        session.drafts.attach((1...9).map { attachment("photo \($0).jpg") })
        chat.attach([.data(name: "Pasted image.png", Data([1])), .data(name: "Pasted image.png", Data([2]))], to: session)
        XCTAssertTrue(session.attachmentUploads.isEmpty)
        XCTAssertEqual(session.attachmentError, ChatAttachmentError.tooMany.localizedDescription)
        XCTAssertNil([ChatAttachment]().attachmentPaths)
    }

    /// Files dragged over a chat: what they are, read from the drag's pasteboard, and the pane's two drop targets (its
    /// SwiftUI drop and the composer's text view) handing the drag between them without it falling. Text and rows of a
    /// files view raise nothing: they would not attach.
    func testAttachmentDragReadsItsFilesAndSurvivesTheHandOffToTheComposer() throws {
        let (_, session) = try attachmentSession()
        let pasteboard = NSPasteboard(name: .init("dispatch-test-\(System.uuid().uuidString)"))
        defer { pasteboard.releaseGlobally() }
        pasteboard.clearContents()
        // Files that are not there: names and kinds come from the URLs, sizes only from a file that says.
        pasteboard.writeObjects([URL(fileURLWithPath: "/nonexistent/fixture/receipt-1042.png") as NSURL,
                                 URL(fileURLWithPath: "/nonexistent/fixture/invoices-2026-10.csv") as NSURL])
        let items = ChatAttachmentDrag.items(pasteboard)
        XCTAssertEqual(items.map(\.name), ["receipt-1042.png", "invoices-2026-10.csv"])
        XCTAssertEqual(items.map(\.image), [true, false])
        XCTAssertEqual(items.map(\.detail), ["PNG", "CSV"])
        XCTAssertEqual(ChatAttachmentDrag.Item(name: "receipt-1042.png", image: true, size: 412_000).detail, "PNG · 412 KB")

        ChatAttachmentDrag.entered(session, composer: false, pasteboard: pasteboard)
        XCTAssertEqual(session.attachmentDrag?.active, true)
        // Onto the composer and back: whichever target AppKit tells first, the drag stays over the pane.
        ChatAttachmentDrag.entered(session, composer: true, pasteboard: pasteboard)
        ChatAttachmentDrag.exited(session, composer: false)
        XCTAssertEqual(session.attachmentDrag?.items, items)
        ChatAttachmentDrag.exited(session, composer: true)
        ChatAttachmentDrag.entered(session, composer: false, pasteboard: pasteboard)
        XCTAssertEqual(session.attachmentDrag?.items, items)
        ChatAttachmentDrag.exited(session, composer: false)
        XCTAssertNil(session.attachmentDrag, "Left the pane")

        pasteboard.clearContents()
        pasteboard.setString("plain words", forType: .string)
        ChatAttachmentDrag.entered(session, composer: false, pasteboard: pasteboard)
        XCTAssertNil(session.attachmentDrag, "Text is the editor's, not an attachment")
    }

    /// An upload's progress comes off the connection's queue in order, once per whole percent, and its chip says it:
    /// "Uploading…" while the file is read, the share written, then "Finishing…" while the host stores it.
    func testUploadProgressReachesItsChipOncePerPercent() async throws {
        final class Applied { var values: [Double] = [] }
        let applied = Applied()
        let progress = ChatAttachmentUpload.Progress { applied.values.append($0) }
        DispatchQueue.global().sync { for byte in 0...1000 { progress(Double(byte) / 1000) } }
        try await TestSupport.eventually { applied.values.last == 1 }
        XCTAssertEqual(applied.values.count, 101)
        XCTAssertEqual(applied.values, applied.values.sorted())

        func status(_ sent: Double?) -> String {
            ChatAttachmentChip(attachment: attachment("chart.png"), endpoint: nil, uploading: true, sent: sent, open: {}).uploadStatus
        }
        XCTAssertEqual(status(nil), "Uploading…")
        XCTAssertEqual(status(0), "Uploading 0%")
        XCTAssertEqual(status(0.426), "Uploading 42%")
        XCTAssertEqual(status(1), "Finishing…")
    }

    private func upload(_ id: String, for session: ChatSession) -> ChatAttachmentUpload {
        ChatAttachmentUpload(id: id, draft: session.drafts.current.id, scope: session.drafts.scope, name: id + ".png",
                             source: .data(name: id + ".png", Data([1])))
    }

    /// An upload lands in the draft it was started for, also after the user switched drafts; with that draft gone, its
    /// chip moves to the current draft with the reason. Meanwhile a queued message cannot be edited into the draft.
    @MainActor
    func testUploadsLandInTheDraftTheyWereStartedFor() throws {
        let (chat, session) = try attachmentSession()
        session.busy = false
        session.draft = "first draft"
        let first = session.drafts.current.id
        session.attachmentUploads = [upload("chart", for: session)]
        XCTAssertEqual(session.draftUploads.map(\.id), ["chart"])
        // A queued message is not edited while an upload runs for the draft (its draft would take the file).
        session.queuedMessages = [ChatQueuedMessage(text: "queued")]
        session.drafts.edit(text: "")
        chat.editQueued(try XCTUnwrap(session.queuedMessages.first?.id), in: session)
        XCTAssertNil(session.editingQueuedID, "Not while the draft's upload runs")
        session.draft = "first draft"

        // The upload lands on the draft it was started for, the current one.
        let stored = attachment("chart.png")
        try ChatCoordinator.land(stored, upload: try XCTUnwrap(session.attachmentUploads.first), endpoint: .local, in: session)
        XCTAssertTrue(session.attachmentUploads.isEmpty)
        XCTAssertEqual(session.drafts.current.id, first)
        XCTAssertEqual(session.drafts.current.attachments, [stored])

        // The draft it was for is gone (discarded): the chip moves to the current draft, failed, and nothing is attached.
        session.attachmentUploads = [upload("deck", for: session)]
        session.drafts.discard()
        XCTAssertThrowsError(try ChatCoordinator.land(attachment("deck.png"), upload: try XCTUnwrap(session.attachmentUploads.first),
                                                      endpoint: .local, in: session))
        XCTAssertEqual(session.draftUploads.map(\.id), ["deck"], "Shown on the current draft for Retry")
        XCTAssertTrue(session.drafts.current.attachments.isEmpty)
    }

    /// `/btw` and `/side` take text only: a draft with attachments stays, with the reason.
    @MainActor
    func testSideConversationsKeepADraftWithAttachments() throws {
        let (chat, session) = try attachmentSession()
        session.busy = false
        session.sessionID = "conversation"
        session.helperCommands = ["/btw", "/side"]
        session.draft = "/btw what does this chart show?"
        session.drafts.attach([attachment("chart.png")])
        chat.sendFromComposer(session)
        XCTAssertNil(session.sideConversation)
        XCTAssertEqual(session.submissionFailure?.hasPrefix("Side conversations cannot carry attachments"), true)
        XCTAssertEqual(session.draft, "/btw what does this chart show?")
        XCTAssertEqual(session.drafts.current.attachments.map(\.name), ["chart.png"])
    }
}

extension ChatQueueTests {
    /// A command queued while an answer was on its way (nativeInputInFlight) or a question was open (waitingForAnswer)
    /// goes once that input finished or the question closed, as one queued during a turn goes when the turn ends.
    func testQueuedCommandGoesOnceTheAnswerInFlightOrTheQuestionIsDone() throws {
        func fixture() throws -> (ChatCoordinator, ChatSession) {
            let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
            let session = chat.session(for: System.uuid())
            session.active = true; session.showChat = true; session.sessionID = "conversation"
            session.process = try XCTUnwrap(AgentProcess.capture(System.pid))
            // Terminal 0 is no helper terminal: the submission starts here and its call fails, which is all this needs.
            session.helper = HelperChat(terminal: 0)
            session.helperNativeQueue = true  // Codex's queue takes no commands: this Mac sends them.
            let pid = UInt64(System.pid)
            session.binding = .init(session: "conversation", transcript: nil, pid: pid, start: [pid, 0], executable: "/bin/codex")
            return (chat, session)
        }
        let (chat, answering) = try fixture()
        let answer = System.uuid()
        answering.nativeInputs.insert(answer)
        answering.draft = "/new"; chat.sendFromComposer(answering)
        XCTAssertEqual(answering.queuedMessages.map(\.text), ["/new"])
        XCTAssertNil(answering.queuedSubmissionID, "Held while the answer is in flight")
        chat.finishNativeInput(answer, session: answering)
        XCTAssertEqual(answering.queuedSubmissionID, answering.queuedMessages.first?.id, "Sent once the answer reached the helper")

        let (other, asked) = try fixture()
        let options: [HelperChat.Choice] = [.init(id: "small", label: "Small", detail: nil), .init(id: "large", label: "Large", detail: nil)]
        other.receiveHelper(.interaction(.init(id: "question", key: nil, approval: false, blocking: true,
            questions: [.init(id: "size", header: "Size", text: "Choose an option", secret: false, options: options,
                multiple: false, custom: false, blocks: nil)], turn: nil, record: nil)), session: asked)
        asked.draft = "/new"; other.sendFromComposer(asked)
        XCTAssertEqual(asked.queuedMessages.map(\.text), ["/new"])
        XCTAssertNil(asked.queuedSubmissionID, "Held while the question is open")
        other.receiveHelper(.interaction(.init(id: "question", key: nil, approval: false, blocking: true,
            questions: [], turn: nil, record: nil)), session: asked)
        XCTAssertFalse(asked.waitingForAnswer)
        XCTAssertEqual(asked.queuedSubmissionID, asked.queuedMessages.first?.id, "Sent once the question closed")
    }
}
