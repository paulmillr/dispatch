import DispatchCore
import AppKit
import SwiftUI
import DispatchWire
import Term
import XCTest
@testable import DispatchApp

@MainActor
final class ChatTests: RecordedCase {
    func testDisabledOptionalIntegrationReportsUnsentDraftBeforeInstallationFinishes() {
        for optional in [false, true] {
            let chat = ChatCoordinator(enabled: true)
            let session = chat.session(for: System.uuid())
            defer { chat.close(session.id) }
            session.agentID = "fixture"
            session.draft = "Preserve this draft λ"
            chat.helperInstalls["fixture"] = .init(edits: [], restart: false, installed: true,
                optional: optional, reload: nil, trust: nil, status: "ready")
            chat.disabledIntegrations.insert("fixture")
            XCTAssertEqual(chat.hookStatus("fixture"), .off)
            chat.submitHelper(session, queued: nil, immediately: false)
            XCTAssertEqual(session.draft, "Preserve this draft λ")
            XCTAssertEqual(session.submissionFailure != nil, optional)
            XCTAssertNil(session.submissionID)
        }
    }

    func testInstallationFailuresRetireWithTheirOwner() {
        let chat = ChatCoordinator(enabled: false)
        let endpoint = HelperWorkspace.Endpoint.remote(SSHConnectionID())
        let local = ChatCoordinator.InstallationTarget(key: "codex", endpoint: .local, terminal: nil)
        let account = ChatCoordinator.InstallationTarget(key: "codex", endpoint: endpoint, terminal: nil)
        let terminal = ChatCoordinator.InstallationTarget(key: "codex", endpoint: endpoint, terminal: 7)
        chat.installationFailures = [local: "Local", account: "Account", terminal: "Terminal"]
        chat.helperExited(endpoint, terminal: 7)
        XCTAssertEqual(chat.installationFailures, [local: "Local", account: "Account"])
        XCTAssertEqual(chat.error, "Account\nLocal")
        chat.helperExited(endpoint)
        XCTAssertEqual(chat.installationFailures, [local: "Local"])
        XCTAssertEqual(chat.error, "Local")
        chat.helperExited(.local)
        XCTAssertEqual(chat.installationFailures, [:])
        XCTAssertNil(chat.error)
    }

    func testTranscriptReplacementPreservesLiveApproval() {
        let chat = ChatCoordinator(enabled: true)
        let session = chat.session(for: System.uuid())
        defer { AppReplay.retire { chat.close(session.id) } }
        var decisions: [PendingApproval.Decision] = []
        let approval = PendingApproval(key: "permission", operation: "Run command") { decisions.append($0.decision!) }
        session.approvals = [approval]
        chat.receiveHelper(.replacement(.init(records: [], earlier: nil, state: nil, snapshot: nil)), session: session)
        XCTAssertEqual(session.approvals.map(\.id), [approval.id])
        XCTAssertTrue(approval.pending)
        XCTAssertEqual(decisions, [])
    }

    func testPiPollCannotReplacePickerConfirmationWithOlderConfiguration() async throws {
        let chat = ChatCoordinator(enabled: true)
        let session = chat.session(for: System.uuid())
        defer { AppReplay.retire { chat.close(session.id) } }
        session.agentID = "pi"
        session.model = "custom/fixture"; session.effort = "medium"
        let revision = session.configurationRevision
        var release: CheckedContinuation<Void, Never>?
        let poll = Task { @MainActor in
            await withCheckedContinuation { release = $0 }
            chat.apply([
                ChatRecord(key: "reply", turnID: "turn", date: .now,
                           action: .item(ChatItem(id: "reply", kind: .assistant, text: "Keep this reply")))
            ], to: session, earlier: false, historical: false)
            session.applyConfiguration(model: "custom/fixture", effort: "medium", revision: revision)
        }
        try await TestSupport.eventually { release != nil }
        session.confirmConfiguration(model: "custom/fixture", effort: "high")
        release?.resume()
        await poll.value
        XCTAssertEqual(session.effort, "high")
        XCTAssertEqual(session.turns.flatMap(\.items).map(\.text), ["Keep this reply"])
        session.applyConfiguration(model: "custom/native", effort: "low", revision: session.configurationRevision)
        XCTAssertEqual(session.model, "custom/native"); XCTAssertEqual(session.effort, "low")
        let previous = session.configurationRevision
        session.resetConversation()
        let resetModel = session.model
        session.applyConfiguration(model: "custom/native", effort: "high", revision: previous)
        XCTAssertEqual(session.model, resetModel); XCTAssertNil(session.effort)
    }

    func testBranchSwitchClearsAcceptedBubbleWithoutRestoringItAsDraft() {
        let session = ChatSession(id: System.uuid(), draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        session.draft = "Draft for later"
        session.showOptimisticPrompt("Accepted on old branch")
        session.optimisticPromptDelivered = true
        session.failOptimisticPrompt(restoreDraft: true)
        session.clearBranchHistory()
        XCTAssertNil(session.optimisticPrompt)
        XCTAssertNil(session.optimisticPromptBoundary)
        XCTAssertFalse(session.optimisticPromptDelivered)
        XCTAssertEqual(session.draft, "Draft for later")
        XCTAssertTrue(session.transcriptRows.isEmpty)
    }

    func testAcceptedOptimisticPromptDoesNotRestoreButNextUnsentPromptDoes() {
        let session = ChatSession(id: System.uuid(), draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        session.showOptimisticPrompt("Accepted message")
        session.optimisticPromptDelivered = true
        session.failOptimisticPrompt(restoreDraft: true)
        XCTAssertTrue(session.draft.isEmpty)
        XCTAssertEqual(session.optimisticPrompt?.text, "Accepted message", "Accepted input must stay visible until the transcript confirms it")
        let rowID = session.optimisticPrompt?.id
        let confirmed = session.reconcilePrompt(ChatItem(id: "confirmed", kind: .user, text: "Accepted message"))
        XCTAssertEqual(confirmed.rowID, rowID)
        XCTAssertNil(session.optimisticPrompt)
        session.showOptimisticPrompt("Unsent next message")
        session.failOptimisticPrompt(restoreDraft: true)
        XCTAssertEqual(session.draft, "Unsent next message")
    }

    func testChatFontMigrationAndPersistence() throws {
        let defaults = Preferences()
        XCTAssertEqual(defaults.fontFamily, "Source Code Pro")
        XCTAssertEqual(defaults.chatFont, .system)
        XCTAssertEqual(defaults.fontSize, 14)
        let typography = ChatTypography(preferences: defaults)
        XCTAssertEqual(typography.codeFontName, "SourceCodePro-Regular")
        XCTAssertEqual(typography.sizeScale, ChatFontChoice.system.sizeScale, "San Francisco draws at Source Code Pro's lowercase height")
        XCTAssertEqual(try JSONDecoder().decode(Preferences.self, from: Data("{}".utf8)), defaults)
        let old = try JSONDecoder().decode(Preferences.self, from: Data(#"{"fontFamily":"0xProto"}"#.utf8))
        XCTAssertEqual(old.chatFont, .system)
        let removed = try JSONDecoder().decode(Preferences.self, from: Data(#"{"chatFont":"Removed Font","fontFamily":"0xProto"}"#.utf8))
        XCTAssertEqual(removed.chatFont, .system)
        XCTAssertEqual(removed.fontFamily, "0xProto")
        for choice in ChatFontChoice.allCases {
            var preferences = old
            preferences.chatFont = choice
            let decoded = try JSONDecoder().decode(Preferences.self, from: JSONEncoder().encode(preferences))
            XCTAssertEqual(decoded, preferences)
        }
    }

    func testChatSwitchInstallsAgentHooksAndReportsRestartForOlderAgents() async throws {
        let restore = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restore() } }
        let chat = ChatCoordinator(enabled: false, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        TerminalRuntime.shared.chat = chat
        let app = try await TmuxWalkthrough()
        defer { await AppReplay.retire { await app.close(); chat.setEnabled(false) } }
        try await TestSupport.integrations(["codex", "claude", "pi"], enabled: false, chat: chat)
        XCTAssertEqual(chat.hookStatus("codex"), .off)
        XCTAssertEqual(chat.hookStatus("pi"), .off)
        // Disabling leaves installed hooks in the file, so an earlier case's install would make
        // this one a no-op (ready). Start from a Codex home without them.
        try? FileManager.default.removeItem(at: System.home.appendingPathComponent(".codex/hooks.json"))
        let base = System.temporary.path
        let state = URL(fileURLWithPath: base).appendingPathComponent("h" + System.uuid().uuidString.prefix(8))
        let fixture = try await CodexEndpointFixture(prefix: "hooks", delay: 0.05, hooks: false, state: state)
        try await fixture.start(timeout: .seconds(10))
        defer { await AppReplay.retire { await fixture.stop(removeState: true) } }
        let tab = try XCTUnwrap(app.workspace.activeTab)
        try await TestSupport.eventually { app.runtime.views[tab.id]?.surface != nil }
        let view = try XCTUnwrap(app.runtime.views[tab.id])
        // Start the native agent before enabling hooks; its real binding is owned by the helper.
        TerminalTestSupport.send("env -u DISPATCH_EXECUTABLE " + CodexTestSupport.command(state: fixture.state, binary: fixture.binary), to: view)
        let terminal = try XCTUnwrap(app.workspace.activeTab?.terminal)
        let helper = HelperChat(terminal: terminal)
        try? await helper.open()
        var binding: HelperChat.Binding?
        for _ in 0..<80 {
            if let reply = try? await helper.linked().refresh(session: helper.route.session), (reply.binding.pid ?? 0) > 1 {
                binding = reply.binding
                break
            }
            try await Task.sleep(for: .milliseconds(250))
        }
        let captured = try XCTUnwrap(binding)
        let pid = try XCTUnwrap(captured.pid)
        let process = try XCTUnwrap(AgentProcess.capture(pid_t(pid)))
        XCTAssertEqual(captured.pid, UInt64(process.pid))
        XCTAssertEqual(captured.executable, process.executable)
        XCTAssertEqual(captured.start, [process.startedSeconds, process.startedMicroseconds])
        defer { await AppReplay.retire { if process.alive { await System.signal(process.pid, SIGTERM) } } }
        // This Mac's hooks were allowed (the setup sheet's Yes, or Install in Hosts › This Mac).
        for key in ["codex", "claude", "pi"] { chat.localHooks[key] = true }
        chat.setEnabled(true)
        await chat.integrationChanges?.value
        XCTAssertNil(chat.error)
        XCTAssertEqual(chat.hookStatus("codex"), .restart)
        XCTAssertEqual(chat.hookStatus("pi"), .ready, "Chat installs Pi's extension with the others; no Pi process predates it")
        XCTAssertEqual(chat.hookStatus("claude"), .ready, "No Claude process predates its hooks")
        let got = await System.signal(process.pid, SIGTERM)
        XCTAssertEqual(got, 0)
        try await TestSupport.eventually(timeout: .seconds(10)) { !process.alive }
        var retired = false
        for _ in 0..<80 {
            do {
                let reply = try await helper.linked().refresh(session: helper.route.session)
                retired = reply.binding.pid != captured.pid
            } catch let error as HelperFailure where error.code == "unavailable" {
                retired = true
            }
            if retired { break }
            try await Task.sleep(for: .milliseconds(250))
        }
        XCTAssertTrue(retired, "The helper must retire the exited native binding")
        let install = try await HelperChat.setup(.local, key: "codex", enabled: nil, terminal: nil)
        chat.helperInstalls["codex"] = try XCTUnwrap(install)
        XCTAssertEqual(chat.hookStatus("codex"), .ready)
        chat.setEnabled(false)
        await chat.integrationChanges?.value
        XCTAssertEqual(chat.hookStatus("codex"), .off)
        XCTAssertEqual(chat.hookStatus("claude"), .off)
    }

    func testChatFontSelectionKeepsCodeFontIndependent() {
        var preferences = Preferences()
        preferences.chatFont = .sameAsCode
        preferences.fontFamily = "0xProto"
        let code = ChatTypography(preferences: preferences)
        XCTAssertEqual(code.fontName, code.codeFontName)
        var changedDefault = preferences
        changedDefault.fontFamily = "Source Code Pro"
        let followingCode = ChatTypography(preferences: changedDefault)
        XCTAssertEqual(followingCode.fontName, followingCode.codeFontName)
        XCTAssertNotEqual(followingCode.fontName, code.fontName)
        for choice in ChatFontChoice.allCases where choice != .sameAsCode {
            preferences.chatFont = choice
            let chat = ChatTypography(preferences: preferences)
            if let design = choice.systemDesign {
                XCTAssertEqual(chat.reply, choice.systemFont(ofSize: (preferences.fontSize + 1) * choice.sizeScale))
                XCTAssertEqual(chat.body, .system(size: preferences.fontSize * choice.sizeScale, weight: .regular,
                                                  design: design == .serif ? .serif : design == .rounded ? .rounded : .default))
            } else {
                XCTAssertEqual(chat.fontName, choice.postScriptName)
                XCTAssertEqual(chat.reply.fontName, choice.postScriptName)
            }
            XCTAssertEqual(chat.codeFontName, code.codeFontName)
            XCTAssertEqual(chat.codeDetailLineHeight, code.codeDetailLineHeight)
            XCTAssertEqual(chat.codeReply.pointSize, code.reply.pointSize)
            // Every face at Source Code Pro's lowercase height: the code font's size, scaled by the face's own measure.
            XCTAssertEqual(chat.reply.pointSize, code.reply.pointSize * choice.sizeScale, accuracy: 0.001, "\(choice)")
            XCTAssertEqual(chat.size, preferences.fontSize)
            preferences.fontFamily = "Source Code Pro"
            let changedCode = ChatTypography(preferences: preferences)
            XCTAssertEqual(changedCode.fontName, chat.fontName)
            XCTAssertEqual(changedCode.reply.pointSize, chat.reply.pointSize)
            XCTAssertNotEqual(changedCode.codeFontName, chat.codeFontName)
            preferences.fontFamily = "0xProto"
        }
    }

    func testUnavailableCodeFontKeepsChatTypographyUsableAtSizeLimits() throws {
        for size in [8.0, 32.0] {
            for choice in ChatFontChoice.allCases {
                var preferences = Preferences()
                preferences.fontFamily = "DispatchMissingFont-\(System.uuid().uuidString)"
                preferences.fontSize = size
                preferences.chatFont = choice
                let decoded = try JSONDecoder().decode(Preferences.self, from: JSONEncoder().encode(preferences))
                let typography = ChatTypography(preferences: decoded)
                XCTAssertEqual(typography.codeReply.fontName, NSFont.monospacedSystemFont(ofSize: size + 1, weight: .regular).fontName)
                XCTAssertEqual(typography.codeReply.pointSize, size + 1)
                XCTAssertEqual(typography.fontName, choice.systemFont(ofSize: size)?.fontName ?? choice.postScriptName ?? typography.codeFontName)
                for metric in [typography.characterWidth, typography.replyLineHeight, typography.detailLineHeight,
                               typography.codeDetailLineHeight, typography.detailSize] {
                    XCTAssertTrue(metric.isFinite && metric > 0, "Unavailable fonts must not produce unusable text metrics")
                }
            }
        }
    }

    func testOptimisticPromptReconcilesWithoutDuplicateOrRowIdentityChange() {
        let session = ChatSession(id: System.uuid()), chat = ChatCoordinator(enabled: true)
        let now = Date()
        session.showOptimisticPrompt("repeat me")
        let rowID = session.visibleTranscriptRows.last?.id
        XCTAssertEqual(session.visibleTranscriptRows.last?.item?.text, "repeat me")
        XCTAssertEqual(session.followRevision, session.revision)
        session.awaitingPromptAck = true; session.promptBoundary = .init(said: .init(rows: [
            (id: "earlier", time: Int64(now.timeIntervalSince1970 * 1000))]))
        chat.apply([ChatRecord(key: "old", turnID: "old", date: now.addingTimeInterval(-10), action: .item(ChatItem(id: "old-user", kind: .user, text: "repeat me")))], to: session, earlier: false, historical: true)
        XCTAssertNotNil(session.optimisticPrompt, "Old identical messages cannot acknowledge the new send")
        chat.apply([ChatRecord(key: "start", turnID: "new", date: now, action: .started),
                    ChatRecord(key: "user", turnID: "new", date: now, action: .item(ChatItem(id: "real", kind: .user, text: "repeat me")))], to: session, earlier: false, historical: false)
        XCTAssertNil(session.optimisticPrompt)
        XCTAssertEqual(session.visibleTranscriptRows.last?.id, rowID)
        session.insert(ChatItem(id: "hook", kind: .user, text: "repeat me"), turnID: "new", at: now)
        XCTAssertEqual(session.visibleTranscriptRows.count, 2)
        XCTAssertEqual(session.visibleTranscriptRows.last?.id, rowID)
    }

    /// Live helper records take the same acknowledgement path as transcript records, in either order of
    /// the turn start and the prompt's own user record.
    func testLiveHelperRecordsAcknowledgeTheOptimisticPromptInPlace() throws {
        func record(_ kind: String, _ text: String = "") throws -> HelperChat.Record {
            try JSONDecoder().decode(HelperChat.Record.self, from: JSONSerialization.data(withJSONObject: [
                "id": kind, "turn": "t1", "kind": kind, "text": text, "title": "", "output": "", "blocks": [],
                "completed": true, "documents": [], "inline_reasoning": false]))
        }
        for records in [[try record("turn_started"), try record("user", "hello")], [try record("user", "hello"), try record("turn_started")]] {
            let session = ChatSession(id: System.uuid()), chat = ChatCoordinator(enabled: true)
            session.showOptimisticPrompt("hello")
            let row = session.visibleTranscriptRows.last?.id
            session.awaitingPromptAck = true; session.promptBoundary = .init([])
            chat.receiveHelper(.records(records), session: session)
            XCTAssertNil(session.optimisticPrompt)
            XCTAssertFalse(session.awaitingPromptAck)
            XCTAssertEqual(session.visibleTranscriptRows.map(\.id), [row].compactMap { $0 })
        }
    }

    /// A new agent's first prompt creates its transcript, so the helper's first read of it arrives as a history
    /// replacement, before or after the send's reply, holding the prompt or not yet. The bubble keeps its row
    /// throughout instead of leaving and coming back with the record's identity.
    func testFirstTranscriptReadAcknowledgesTheOptimisticPromptInPlace() throws {
        func record(_ kind: String, _ text: String = "") throws -> HelperChat.Record {
            try JSONDecoder().decode(HelperChat.Record.self, from: JSONSerialization.data(withJSONObject: [
                "id": kind, "turn": "t1", "kind": kind, "text": text, "title": "", "output": "", "blocks": [],
                "completed": true, "documents": [], "inline_reasoning": false]))
        }
        let prompt = [try record("turn_started"), try record("user", "hello")]
        for delivered in [false, true] {
            for (first, later) in [(prompt, []), ([], prompt)] {
                let session = ChatSession(id: System.uuid()), chat = ChatCoordinator(enabled: true)
                session.active = true
                session.showOptimisticPrompt("hello")
                session.busy = true; session.optimisticPromptDelivered = delivered
                session.awaitingPromptAck = true; session.promptBoundary = .init([])
                let row = try XCTUnwrap(session.visibleTranscriptRows.last?.id), clock = session.submittedThinkingAt
                chat.receiveHelper(.replacement(.init(records: first, earlier: nil, state: nil, snapshot: nil)), session: session)
                XCTAssertEqual(session.visibleTranscriptRows.map(\.id), [row])
                XCTAssertEqual(session.submittedThinkingAt, clock, "The send keeps one clock")
                if !later.isEmpty { chat.receiveHelper(.records(later), session: session) }
                XCTAssertNil(session.optimisticPrompt)
                XCTAssertFalse(session.awaitingPromptAck)
                XCTAssertEqual(session.visibleTranscriptRows.map(\.id), [row])
            }
        }
    }

    /// Codex dates a turn's start in whole seconds: one from the prompt's own second answers it, though it reads as older than
    /// the last message; one from the second before, or a turn already there, does not.
    func testATurnStartedInThePromptsSecondAnswersIt() {
        let second = 1_798_461_895.0
        let boundary = ChatPromptBoundary(said: .init(rows: [(id: "last", time: Int64(second * 1000) + 52)]), turns: ["before"])
        func started(_ turn: String, _ at: Double) -> Bool {
            boundary.accepts(ChatRecord(key: turn, turnID: turn, date: Date(timeIntervalSince1970: at), action: .started))
        }
        XCTAssertTrue(started("new", second))
        XCTAssertTrue(started("new", second + 1))
        XCTAssertFalse(started("new", second - 1))
        XCTAssertFalse(started("before", second))
        XCTAssertFalse(started("new", second + 0.02), "a time in milliseconds says what it says")
    }

    /// An earlier message with the words just sent, read again, is not the prompt: the bubble waits for its own record.
    func testAnEarlierMessageWithTheSameWordsReadAgainIsNotThePrompt() throws {
        func turn(_ id: String, at time: Int64) throws -> [HelperChat.Record] {
            try [("turn_started", ""), ("user", "yes"), ("assistant", "Done."), ("turn_ended", "")].map { kind, text in
                try JSONDecoder().decode(HelperChat.Record.self, from: JSONSerialization.data(withJSONObject: [
                    "id": kind + "-" + id, "turn": id, "kind": kind, "text": text, "title": "", "output": "", "blocks": [],
                    "completed": true, "documents": [], "inline_reasoning": false, "time_ms": time]))
            }
        }
        let session = ChatSession(id: System.uuid()), chat = ChatCoordinator(enabled: true)
        session.active = true
        let first = try turn("one", at: 946_700_000_000)
        chat.receiveHelper(.page(.init(records: first, earlier: nil, state: nil, snapshot: nil)), session: session)
        session.showOptimisticPrompt("yes")
        session.busy = true; session.awaitingPromptAck = true; session.promptBoundary = ChatPromptBoundary(session.turns)
        let bubble = try XCTUnwrap(session.optimisticPrompt?.id)
        // Cleared, then read again whole.
        session.turns = []; session.transcriptIndex = .init()
        chat.receiveHelper(.page(.init(records: first, earlier: nil, state: nil, snapshot: nil)), session: session)
        XCTAssertEqual(session.optimisticPrompt?.id, bubble)
        XCTAssertTrue(session.awaitingPromptAck)
        chat.receiveHelper(.records(try turn("two", at: 946_700_100_000)), session: session)
        XCTAssertNil(session.optimisticPrompt)
        XCTAssertFalse(session.awaitingPromptAck)
        XCTAssertEqual(session.turns.last?.items.first?.rowID, bubble)
    }

    /// A question form's submitted answers reach the helper as chosen option indices or typed text, whatever
    /// state the form was edited in (the test API and the form both submit the answers).
    func testSubmittedQuestionAnswersBecomeHelperOptionsOrText() throws {
        let interaction = try JSONDecoder().decode(HelperChat.Interaction.self, from: JSONSerialization.data(withJSONObject: [
            "id": "q", "approval": false, "blocking": true, "questions": [
                ["Detail?", ["Compact", "Detailed"], false], ["Checks?", ["Tests", "Lint", "Documentation"], true],
                ["Language?", ["Swift", "Rust"], false]].map { item -> [String: Any] in
                let (text, labels, multiple) = (item[0] as! String, item[1] as! [String], item[2] as! Bool)
                return ["id": text, "header": text, "text": text, "secret": false, "multiple": multiple, "custom": true,
                        "options": labels.map { ["id": $0, "label": $0] }]
            }]))
        let answers = interaction.answers(["Detail?": "Detailed", "Checks?": "Tests, Documentation", "Language?": "Python λ, typed"])
        XCTAssertEqual(answers, ["Detail?": .options([1]), "Checks?": .options([0, 2]), "Language?": .text("Python λ, typed")])
    }

    func testSubmittedThinkingClockSurvivesRemoteAcknowledgement() throws {
        let session = ChatSession(id: System.uuid()), chat = ChatCoordinator(enabled: true)
        session.active = true
        session.showOptimisticPrompt("hello")
        session.busy = true; session.awaitingPromptAck = true
        session.promptBoundary = .init([])
        let pending = AgentWorkingState(session)
        let started = try XCTUnwrap(pending.started, "Pending sends need a stable local clock")
        let receivedAt = started.addingTimeInterval(5)
        for skew in [-15.0, 15.0] {
            session.awaitingPromptAck = true; session.promptBoundary = .init([])
            let turn = "remote-\(skew)"
            chat.apply([.init(key: turn, turnID: turn, date: started.addingTimeInterval(skew), action: .started)],
                       to: session, earlier: false, historical: false)
            let acknowledged = AgentWorkingState(session)
            XCTAssertEqual(acknowledged.started, pending.started)
            XCTAssertEqual(AgentWorkingAnimation.timeText(acknowledged, now: receivedAt, appeared: started), "5s")
        }
        let finished = AgentWorkingState(session).finished(at: started.addingTimeInterval(-10), label: "Finished", receivedAt: receivedAt)
        XCTAssertEqual(AgentWorkingAnimation.timeText(finished, now: receivedAt, appeared: started), "5s")
        session.busy = false
        session.resetConversation()
        session.active = true; session.busy = true
        let date = Date().addingTimeInterval(-30)
        session.turns = [.init(id: "other", started: date)]
        XCTAssertEqual(AgentWorkingState(session).started, date, "A restored turn must not inherit the prior submission clock")
    }

    func testOptimisticFailureResetAndCommands() {
        let session = ChatSession(id: System.uuid())
        session.showOptimisticPrompt("hello")
        session.failOptimisticPrompt(restoreDraft: true)
        XCTAssertEqual(session.draft, "hello"); XCTAssertTrue(session.visibleTranscriptRows.isEmpty)
        session.showOptimisticPrompt("hello"); session.draft = "next draft"
        session.failOptimisticPrompt(restoreDraft: true)
        XCTAssertEqual(session.draft, "hello\n\nnext draft", "A failed message comes back ahead of newer typing")
        session.showOptimisticPrompt("/model")
        XCTAssertEqual(session.optimisticPrompt?.text, "/model", "Literal messages can contain command-looking text; the coordinator routes commands")
        session.showOptimisticPrompt("hello"); session.resetConversation()
        XCTAssertTrue(session.visibleTranscriptRows.isEmpty)
    }

    func testFailedSendRemainsVisibleAcrossBackgroundStatusRefreshUntilExplicitAction() throws {
        let coordinator = ChatCoordinator(enabled: true)
        let session = coordinator.session(for: System.uuid())
        session.active = true; session.draft = "Keep my unsent message"
        coordinator.submit(session) // No verified process or terminal: refuse input.
        let failure = try XCTUnwrap(session.status)
        XCTAssertTrue(failure.contains("your draft is preserved"))
        XCTAssertEqual(session.draft, "Keep my unsent message")
        XCTAssertNil(session.submissionID)

        session.status = nil // A successful background transcript read.
        XCTAssertEqual(session.status, failure)
        session.status = "Codex is compacting the conversation…"
        XCTAssertEqual(session.status, failure, "Activity cannot hide failed delivery")
        session.status = nil
        coordinator.chooseChat(false, session: session)
        XCTAssertNil(session.status, "Opening the terminal explicitly acknowledges the failure")
        // A new explicit command replacing prior send feedback needs a real agent: exerciseCommands.
    }

    func testSubmissionFailureDoesNotFollowAClosedOrReplacementConversation() {
        let coordinator = ChatCoordinator(enabled: true)
        let session = coordinator.session(for: System.uuid())
        session.submissionFailure = "Old failed send"
        coordinator.close(session.id)
        XCTAssertNil(session.submissionFailure)
        session.submissionFailure = "Another failed send"
        session.status = "Old activity"
        session.resetConversation()
        XCTAssertNil(session.status)
        XCTAssertNil(session.submissionFailure)
    }

    /// A turn that ends unseen keeps its unread mark when the queue sends the next message at once: the tab shows the
    /// finished mark (it outranks working) until its output is seen, then the working one. Output arriving while the
    /// agent works, with no turn ended unseen, stays the working mark.
    func testATurnEndedUnseenKeepsItsMarkWhileTheQueueRunsTheNext() {
        let restore = TestSupport.preserveRuntime()
        defer { restore() }
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        TerminalRuntime.shared.chat = chat
        let id = System.uuid(), session = chat.session(for: id)
        session.active = true; session.showChat = true; session.sessionID = "fixture"
        func state(busy: Bool) -> HelperChat.Event {
            .state(.init(busy: busy, activity: busy ? "working" : nil, model: nil, model_label: nil, effort: nil, usage: nil,
                         goal: nil, draft: nil, attention: nil, title: nil, compacting: false, service_tier: nil))
        }
        func activity() -> AgentActivity { AgentActivity(tabIDs: [id]) }
        chat.receiveHelper(state(busy: true), session: session)
        session.insert(ChatItem(id: "progress", kind: .assistant, text: "Halfway there"), turnID: "first")
        XCTAssertTrue(session.hasNewMessages)
        XCTAssertFalse(activity().finished, "output while working is not a finished turn")
        XCTAssertTrue(activity().working)
        // The turn ends out of sight; the queue's next message starts another at once.
        session.insert(ChatItem(id: "done", kind: .assistant, text: "Done"), turnID: "first")
        chat.receiveHelper(state(busy: false), session: session)
        XCTAssertTrue(session.finishedUnseen)
        chat.receiveHelper(state(busy: true), session: session)
        XCTAssertTrue(activity().finished, "the unseen finished turn keeps its mark while the next one runs")
        // Seen: the working mark.
        session.setPresented(true, by: System.uuid())
        XCTAssertFalse(session.hasNewMessages)
        XCTAssertFalse(session.finishedUnseen)
        XCTAssertFalse(activity().finished)
        XCTAssertTrue(activity().working)
    }

    /// Codex 0.178 reports its own turn's end to its terminal (OSC 7501 `state=done:app=codex`), and a program may ring
    /// the terminal's bell behind Chat. Both marked the tab until someone typed in the terminal, which nobody does while
    /// the tab shows Chat: a finished Codex space stayed marked however often it was opened. Opening it, with the
    /// newest output in sight, now reads it.
    func testOpeningAFinishedAgentTabReadsItThoughItsTerminalReportedDoneAndRang() {
        let restore = TestSupport.preserveRuntime()
        defer { restore() }
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        TerminalRuntime.shared.chat = chat
        let programs = TerminalRuntime.shared.programs
        let id = System.uuid(), session = chat.session(for: id)
        defer { programs.close(id) }
        session.active = true; session.showChat = true; session.sessionID = "fixture"; session.agentID = "codex"
        func activity() -> AgentActivity { AgentActivity(tabIDs: [id]) }
        // The turn ends out of sight: Chat's record, the terminal's own report, and a bell.
        session.insert(ChatItem(id: "done", kind: .assistant, text: "Done"), turnID: "first")
        programs.update(id, [ProgramStatus(state: .done, app: "codex", serial: 1)])
        programs.ring(id)
        XCTAssertTrue(session.hasNewMessages)
        XCTAssertTrue(activity().finished)
        XCTAssertEqual(PaneUrgency(session: session, programs: programs.visible(id), bell: programs.rang.contains(id)), .unread)
        // The space is opened: its Chat shows the newest output.
        let view = System.uuid()
        session.setPresented(true, by: view)
        XCTAssertFalse(session.hasNewMessages)
        XCTAssertFalse(programs.rang.contains(id), "seeing the agent's newest output hears its bell")
        XCTAssertFalse(activity().finished, "read, though nobody typed in the terminal")
        XCTAssertEqual(PaneUrgency(session: session, programs: programs.visible(id), bell: programs.rang.contains(id)), .idle)
        // Another turn ends while it is watched: nothing to mark.
        programs.update(id, [ProgramStatus(state: .working, app: "codex", serial: 2)])
        XCTAssertTrue(activity().working)
        programs.update(id, [ProgramStatus(state: .done, app: "codex", serial: 3)])
        XCTAssertFalse(activity().finished)
        // A plain terminal's bell (no agent Chat follows) stays until someone types in it.
        let plain = System.uuid(), other = chat.session(for: plain)
        defer { programs.close(plain) }
        programs.ring(plain)
        other.setPresented(true, by: System.uuid())
        XCTAssertTrue(programs.rang.contains(plain))
        programs.acknowledge(plain)
        XCTAssertFalse(programs.rang.contains(plain))
    }

    func testUnreadOutputTracksPresentationAcrossTerminalAndChatModes() {
        let session = ChatSession(id: System.uuid()), view = System.uuid()
        session.showChat = true
        session.insert(ChatItem(id: "background", kind: .assistant, text: "Finished in a hidden tab"), turnID: "turn")
        XCTAssertTrue(session.hasNewMessages, "A hidden tab needs an unread icon even when its saved chat position is at the bottom")
        session.atBottom = true
        XCTAssertTrue(session.hasNewMessages, "A hidden transcript geometry update cannot acknowledge unseen output")
        session.setPresented(true, by: view)
        XCTAssertFalse(session.hasNewMessages)

        session.atBottom = false
        session.insert(ChatItem(id: "later", kind: .assistant, text: "New output while reading history"), turnID: "turn")
        XCTAssertTrue(session.hasNewMessages)
        session.setPresented(false, by: view)
        session.setPresented(true, by: view)
        XCTAssertTrue(session.hasNewMessages, "Returning to a scrolled chat must preserve unread output")
        session.showChat = false
        XCTAssertFalse(session.hasNewMessages, "The visible live terminal also shows the agent's output")
        session.insert(ChatItem(id: "terminal", kind: .assistant, text: "Visible terminal output"), turnID: "turn")
        XCTAssertFalse(session.hasNewMessages)
        session.setPresented(false, by: view)
        session.insert(ChatItem(id: "hidden-terminal", kind: .assistant, text: "Hidden terminal output"), turnID: "turn")
        XCTAssertTrue(session.hasNewMessages)
    }

    func testMovedPresentationDoesNotLetOutgoingViewHideTheNewOwner() {
        let session = ChatSession(id: System.uuid()), outgoing = System.uuid(), incoming = System.uuid()
        session.showChat = true
        session.setPresented(true, by: outgoing)
        session.setPresented(true, by: incoming)
        session.setPresented(false, by: outgoing)
        XCTAssertTrue(session.isPresented)
        session.insert(ChatItem(id: "moved", kind: .assistant, text: "Output in the new pane"), turnID: "turn")
        XCTAssertFalse(session.hasNewMessages)
        session.setPresented(false, by: incoming)
        XCTAssertFalse(session.isPresented)
    }

    func testHistoricalAndDuplicateOutputDoesNotCreateUnreadActivity() {
        let session = ChatSession(id: System.uuid()), view = System.uuid()
        session.showChat = true
        session.insert(ChatItem(id: "old", kind: .assistant, text: "Restored history"), turnID: "old", historical: true)
        XCTAssertFalse(session.hasNewMessages)
        session.setPresented(true, by: view)
        session.insert(ChatItem(id: "hook", kind: .assistant, text: "Done"), turnID: "live")
        session.insert(ChatItem(id: "tool", kind: .tool, text: "swift build", title: "Shell"), turnID: "live")
        let toolPresentation = session.turns.flatMap(\.items).first { $0.id == "tool" }?.presentationID
        session.setPresented(false, by: view)
        session.insert(ChatItem(id: "transcript", kind: .assistant, text: "Done"), turnID: "live")
        session.insert(ChatItem(id: "tool", kind: .tool, text: "swift build", title: "Shell"), turnID: "live")
        XCTAssertFalse(session.hasNewMessages, "Replaying already-seen hook output from a transcript must not notify twice")
        XCTAssertEqual(session.turns.flatMap(\.items).first { $0.id == "tool" }?.presentationID, toolPresentation,
                       "Duplicate records must preserve cached tool formatting")
        session.insert(ChatItem(id: "tool", kind: .tool, text: "", output: "Build complete", completed: true), turnID: "live")
        XCTAssertTrue(session.hasNewMessages, "New output for an existing tool still needs attention")
    }

    func testNewConversationPreservesSelectedViewWhileReadinessChanges() {
        let session = ChatSession(id: System.uuid()), view = System.uuid()
        session.showChat = true; session.manualViewChoice = true
        session.draft = "Unsent draft"
        session.setPresented(true, by: view)
        session.resetConversation()
        XCTAssertTrue(session.showChat, "A replacement process must preserve the selected view")
        XCTAssertTrue(session.manualViewChoice)
        XCTAssertTrue(session.isPresented, "The terminal still owns its mounted pane")
        XCTAssertEqual(session.draft, "Unsent draft")
    }

    /// /exit from Chat returns to Terminal whether the command's reply or the agent's exit comes
    /// first; a state between them must not bring the chat back as a read-only transcript.
    func testRequestedExitReturnsToTerminalWhicheverSignalArrivesFirst() {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        let session = chat.session(for: System.uuid())
        defer { AppReplay.retire { chat.close(session.id) } }
        let idle = HelperChat.State(busy: false, activity: nil, model: nil, model_label: nil, effort: nil, usage: nil,
                                    goal: nil, draft: nil, attention: nil, title: nil, compacting: false, service_tier: nil)
        session.helper = HelperChat(terminal: 1, session: "conversation", endpoint: .local)
        session.agentID = "claude"; session.sessionID = "conversation"
        chat.receiveHelper(.state(idle), session: session)
        XCTAssertTrue(session.showChat, "Discovery shows the chat")
        XCTAssertFalse(session.manualViewChoice)
        // Reply first: the agent still reports state before it exits.
        session.exitRequested = true
        chat.setChatVisible(false, session: session, reason: "exit")
        chat.receiveHelper(.state(idle), session: session)
        XCTAssertFalse(session.showChat, "A late state must not reopen an exiting agent's chat")
        chat.helperExited(.local, terminal: 1)
        XCTAssertFalse(session.showChat)
        XCTAssertFalse(session.exitRequested)
        // The next agent is shown again; this time its exit arrives before the reply.
        chat.receiveHelper(.state(idle), session: session)
        XCTAssertTrue(session.showChat)
        session.exitRequested = true
        chat.helperExited(.local, terminal: 1)
        XCTAssertFalse(session.showChat, "The exit itself returns to Terminal")
        XCTAssertEqual(session.viewTransitions.last?.reason, "exit")
        XCTAssertFalse(session.manualViewChoice, "A later agent in this terminal still opens in chat")
    }

    func testRetainedHistoryRemainsReadableAfterProcessLookupFails() {
        let coordinator = ChatCoordinator(enabled: true)
        let session = coordinator.session(for: System.uuid())
        session.sessionID = System.uuid().uuidString
        session.discoveryBlocked = true
        session.status = "The connection closed."
        XCTAssertTrue(coordinator.canEnterChat(session))
        XCTAssertTrue(coordinator.chatAvailabilityHint(session).contains("sending paused"))
        session.active = true
        XCTAssertTrue(coordinator.canEnterChat(session), "Unverified live agents must retain access to history and drafts")
    }

    private var fixture: Data {
        get throws { try Data(contentsOf: System.checkout.appendingPathComponent("DispatchTests/Fixtures/codex-0.153.2.jsonl")) }
    }
    /// Chat on installs both approval integrations; an opt-out stays (the next start reads the installed
    /// state instead of reinstalling); a broken Codex config fails without hiding Claude or being rewritten.
    func testApprovalHooksDefaultToBothAndRememberOptOuts() async throws {
        let chat = ChatCoordinator(enabled: false, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        try await TestSupport.integrations(["codex", "claude"], enabled: false, chat: chat)
        let hooks = System.home.appendingPathComponent(".codex/hooks.json")
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: hooks); chat.setEnabled(false) } }
        func later() async throws -> ChatCoordinator {
            let next = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
            next.loadLaunches()
            try await TestSupport.eventually(timeout: .seconds(10)) { ["codex", "claude"].allSatisfy { next.helperInstalls[$0] != nil } }
            return next
        }
        // This Mac's hooks were allowed (the setup sheet's Yes, or Install in Hosts › This Mac); unanswered installs nothing.
        for key in ["codex", "claude"] { chat.localHooks[key] = true }
        chat.setEnabled(true)
        try await TestSupport.eventually(timeout: .seconds(10), diagnostic: chat.error ?? "no error") {
            chat.hookStatus("codex") != .off && chat.hookStatus("claude") != .off
        }
        XCTAssertNil(chat.error)
        chat.setHelperIntegration("codex", enabled: false)
        try await TestSupport.eventually(timeout: .seconds(10)) { chat.hookStatus("codex") == .off }
        let claudeOnly = try await later()
        XCTAssertEqual(claudeOnly.hookStatus("codex"), .off)
        XCTAssertNotEqual(claudeOnly.hookStatus("claude"), .off)
        chat.setHelperIntegration("claude", enabled: false)
        try await TestSupport.eventually(timeout: .seconds(10)) { chat.hookStatus("claude") == .off }
        let off = try await later()
        XCTAssertEqual([off.hookStatus("codex"), off.hookStatus("claude")], [.off, .off])
        for key in ["codex", "claude"] { chat.setHelperIntegration(key, enabled: true) }
        try await TestSupport.eventually(timeout: .seconds(10)) { chat.hookStatus("codex") != .off && chat.hookStatus("claude") != .off }
        let restored = try await later()
        XCTAssertTrue(restored.hookStatus("codex") != .off && restored.hookStatus("claude") != .off)

        for key in ["codex", "claude"] { chat.setHelperIntegration(key, enabled: false) }
        try await TestSupport.eventually(timeout: .seconds(10)) { chat.hookStatus("codex") == .off && chat.hookStatus("claude") == .off }
        let invalid = Data("invalid JSON".utf8)
        try FileManager.default.createDirectory(at: hooks.deletingLastPathComponent(), withIntermediateDirectories: true)
        try invalid.write(to: hooks)
        chat.error = nil
        for key in ["codex", "claude"] { chat.setHelperIntegration(key, enabled: true) }
        try await TestSupport.eventually(timeout: .seconds(10)) { chat.hookStatus("claude") != .off && chat.error != nil }
        XCTAssertEqual(chat.hookStatus("codex"), .off, "error: \(chat.error ?? "none"); installed: \(chat.helperInstalls.mapValues(\.status))")
        XCTAssertNotNil(chat.error, "Successful Claude setup must not hide a Codex setup failure")
        let got2 = try await System.read(hooks)
        XCTAssertEqual(got2, invalid)
    }

    func testHistoricalTurnsArrivingAfterHooksRemainChronological() {
        let session = ChatSession(id: System.uuid())
        session.insert(ChatItem(id: "final", kind: .assistant, text: "Last"), turnID: "new", at: Date(timeIntervalSince1970: 40))
        session.insert(ChatItem(id: "old", kind: .user, text: "Earlier"), turnID: "old", at: Date(timeIntervalSince1970: 10))
        session.insert(ChatItem(id: "user", kind: .user, text: "Question"), turnID: "new", at: Date(timeIntervalSince1970: 20))
        XCTAssertEqual(session.turns.map(\.id), ["old", "new"])
        XCTAssertEqual(session.turns[1].items.map(\.text), ["Question", "Last"])
    }
    /// A Codex transcript's tool call shows its input and output once (hook/live overlap is the helper's).
    /// The helper's Codex integration in the test home's hooks.json (what the app's Chat switch installs).
    private var codexHooks: URL { System.home.appendingPathComponent(".codex/hooks.json") }
    private func codex(_ enabled: Bool?) async throws -> HelperChat.Installation {
        let installation = try await HelperChat.setup(.local, key: "codex", enabled: enabled, terminal: nil)
        return try XCTUnwrap(installation)
    }

    /// Pi's managed extension through installation.install (helper route of the old PiChatSetup cases):
    /// a file the user changed or replaced is never overwritten (the install fails, its bytes stay), a linked
    /// file is refused, a linked folder (dotfiles) is followed, every folder on the way must be one others cannot
    /// write (the first that fails is named with its fix), Dispatch's own files others can write are repaired in
    /// place, and unrelated extensions are left alone.
    func testPiExtensionNeverOverwritesForeignOrLinkedFiles() async throws {
        let fm = FileManager.default
        let extensions = System.home.appendingPathComponent(".pi/agent/extensions")
        let script = extensions.appendingPathComponent("dispatch-chat.js")
        func pi(_ enabled: Bool) async throws -> HelperChat.Installation {
            let installation = try await HelperChat.setup(.local, key: "pi", enabled: enabled, terminal: nil)
            return try XCTUnwrap(installation)
        }
        defer { AppReplay.retire { try? fm.removeItem(at: extensions) } }
        _ = try await pi(true)
        let got113 = await System.exists(script)
        XCTAssertTrue(got113, "Installing writes the managed extension")
        // Dispatch's extension made group-writable is repaired in place: group and others lose write, reads stay. A
        // receipt others can only read is fine as it is.
        let receipt = System.home.appendingPathComponent(".pi/agent/dispatch/pi-chat-installation.json")
        try await System.permissions(script, 0o664)
        try await System.permissions(receipt, 0o644)
        let repaired = try await pi(true)
        let scriptMode = try await System.permissions(script)
        XCTAssertEqual(scriptMode, 0o644, "Only group and others' write is taken")
        let receiptMode = try await System.permissions(receipt)
        XCTAssertEqual(receiptMode, 0o644, "A receipt others can read is left as it is")
        XCTAssertFalse(repaired.restart, "The same extension: nothing for Pi to reload")
        try await System.permissions(script, 0o600)
        // A real extensions folder others can write is refused, named with the command that fixes it.
        try await System.permissions(extensions, 0o775)
        let open = await Task { try await pi(true) }.result
        XCTAssertThrowsError(try open.get(), "A folder others can write is refused") {
            XCTAssertTrue($0.localizedDescription.contains(
                "is writable by its group or others (mode 775), so other accounts could change what Pi loads. Run chmod go-w"),
                $0.localizedDescription)
        }
        try await System.permissions(extensions, 0o700)
        let unrelated = extensions.appendingPathComponent("unrelated.js")
        let foreign = Data("// Dispatch's opt-in bridge for an existing interactive Pi session.\n// user modifications must survive\n".utf8)
        try await System.write(foreign, to: unrelated)
        try await System.write(foreign, to: script)
        let refused = await Task { try await pi(true) }.result
        XCTAssertThrowsError(try refused.get(), "A modified extension is not overwritten")
        let got114 = try await System.read(script)
        XCTAssertEqual(got114, foreign)
        let got115 = try await System.read(unrelated)
        XCTAssertEqual(got115, foreign, "Unrelated extensions stay")
        // A linked extension file (even one pointing at the user's copy) is foreign too.
        let target = System.home.appendingPathComponent("preserved-\(System.uuid()).js")
        defer { AppReplay.retire { try? fm.removeItem(at: target) } }
        try await System.move(script, to: target)
        try await System.link(script, to: target)
        let linked = await Task { try await pi(true) }.result
        XCTAssertThrowsError(try linked.get(), "A symlinked extension is refused")
        let got116 = try await System.read(target)
        XCTAssertEqual(got116, foreign)
        try await System.remove(script)
        // A linked extensions folder that others can write is refused and stays empty: the folder behind a link is
        // checked as Pi's own folders are.
        let directory = System.home.appendingPathComponent("linked-\(System.uuid())")
        defer { AppReplay.retire { try? fm.removeItem(at: directory) } }
        try await System.remove(extensions)
        try await System.directory(directory)
        try await System.permissions(directory, 0o777)
        try await System.link(extensions, to: directory)
        let shared = await Task { try await pi(true) }.result
        XCTAssertThrowsError(try shared.get(), "A link to a folder others can write is refused") {
            XCTAssertTrue($0.localizedDescription.contains("is writable by its group or others (mode 777)"), $0.localizedDescription)
        }
        let got117 = try await System.list(directory)
        XCTAssertTrue(got117.isEmpty)
        // So is a link to a private folder inside one others can write (they could rename it): that folder is named.
        let parent = System.home.appendingPathComponent("shared-\(System.uuid())")
        defer { AppReplay.retire { try? fm.removeItem(at: parent) } }
        let nested = parent.appendingPathComponent("pi")
        try await System.directory(nested)
        try await System.permissions(parent, 0o775)
        try await System.remove(extensions)
        try await System.link(extensions, to: nested)
        let inside = await Task { try await pi(true) }.result
        XCTAssertThrowsError(try inside.get(), "A link into a folder others can write is refused") {
            XCTAssertTrue($0.localizedDescription.contains("\(parent.lastPathComponent) is writable by its group or others (mode 775)"),
                          $0.localizedDescription)
        }
        let got118 = try await System.list(nested)
        XCTAssertTrue(got118.isEmpty)
        try await System.remove(extensions)
        try await System.link(extensions, to: directory)
        // The user's own private folder behind the link (dotfiles) is followed: the extension lands there, the link stays.
        try await System.permissions(directory, 0o755)
        _ = try await pi(true)
        let got119 = await System.exists(directory.appendingPathComponent("dispatch-chat.js"))
        XCTAssertTrue(got119, "The extension is written in the linked folder")
        let got120 = await System.exists(script)
        XCTAssertTrue(got120, "and Pi reads it through the link")
        // Turned off through the same link: the extension and its receipt go, the linked folder stays.
        _ = try await pi(false)
        let got121 = await System.exists(directory.appendingPathComponent("dispatch-chat.js"))
        XCTAssertFalse(got121)
        try await System.remove(extensions)
    }

    /// Installing merges into the user's hooks.json: their handlers and keys stay, a second install
    /// changes nothing. Turning it off is helper state: the file is not touched again (append-only)
    /// and the audit reports off.
    func testHookMergePreservesExistingHandlersAndIsIdempotent() async throws {
        _ = try await codex(false)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: codexHooks) } }
        try FileManager.default.createDirectory(at: codexHooks.deletingLastPathComponent(), withIntermediateDirectories: true)
        try Data(#"{"description":"Mine","future":true,"hooks":{"Stop":[{"matcher":".*","hooks":[{"type":"command","command":"echo mine","timeout":7}]}]}}"#.utf8)
            .write(to: codexHooks)
        _ = try await codex(true)
        let first = try await System.read(codexHooks)
        _ = try await codex(true)
        let got8 = try await System.read(codexHooks)
        XCTAssertEqual(got8, first, "A second install changes nothing")
        _ = try await codex(false)
        let got9 = try await System.read(codexHooks)
        XCTAssertEqual(got9, first, "Turning the integration off leaves the file as installed")
        let audit = try await codex(nil)
        XCTAssertEqual(audit.status, "off")
        let got10 = try await System.read(codexHooks)
        let root = try XCTUnwrap(JSONSerialization.jsonObject(with: got10) as? [String: Any])
        XCTAssertEqual(root["description"] as? String, "Mine")
        XCTAssertEqual(root["future"] as? Bool, true)
        let hooks = try XCTUnwrap(root["hooks"] as? [String: [[String: Any]]])
        let handlers = try XCTUnwrap(hooks["Stop"]?.flatMap { $0["hooks"] as? [[String: Any]] ?? [] })
        XCTAssertEqual(handlers.filter { $0["command"] as? String == "echo mine" }.map { $0["timeout"] as? Int }, [7])
    }

    /// An older opt-in (approvals installed, the subagent events not yet) audits as installed with the edit that
    /// appends the missing events; installing appends only those, after the existing groups.
    func testOlderOptInAuditsInstalledAndAppendsSubagentEvents() async throws {
        _ = try await codex(false)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: codexHooks) } }
        _ = try await codex(true)
        let got11 = try await System.read(codexHooks)
        var root = try XCTUnwrap(JSONSerialization.jsonObject(with: got11) as? [String: Any])
        var hooks = try XCTUnwrap(root["hooks"] as? [String: Any])
        let ours = try XCTUnwrap(hooks["SubagentStart"])
        hooks["SubagentStart"] = nil; hooks["SubagentStop"] = nil
        root["hooks"] = hooks
        try JSONSerialization.data(withJSONObject: root).write(to: codexHooks)
        let audit = try await codex(nil)
        XCTAssertEqual(audit.installed, true, "An earlier opt-in stays installed")
        XCTAssertTrue(audit.edits.contains { $0.before != $0.after }, "The audit shows the upgrade")
        _ = try await codex(true)
        let got12 = try await System.read(codexHooks)
        let upgraded = try XCTUnwrap(JSONSerialization.jsonObject(with: got12) as? [String: Any])
        let after = try XCTUnwrap(upgraded["hooks"] as? [String: Any])
        XCTAssertEqual(after["SubagentStart"] as? NSArray, ours as? NSArray)
        XCTAssertEqual(after["SubagentStop"] as? NSArray, ours as? NSArray)
        XCTAssertEqual(after["Stop"] as? NSArray, hooks["Stop"] as? NSArray, "Existing groups are never edited")
        let current = try await codex(nil)
        XCTAssertFalse(current.edits.contains { $0.before != $0.after }, "Nothing is left to append")
    }

    /// The fresh-install answer (LocalAgentsConsent): no turns this Mac's agent hooks off without writing any agent
    /// settings; yes installs the integrations of the agents found, Pi's extension too, leaving the others alone.
    func testLocalAgentsAnswerInstallsFoundAgentsOrTurnsHooksOff() async throws {
        let claude = System.home.appendingPathComponent(".claude/settings.json")
        let pi = System.home.appendingPathComponent(".pi/agent/extensions/dispatch-chat.js")
        let receipt = System.home.appendingPathComponent(".pi/agent/dispatch/pi-chat-installation.json")
        for file in [codexHooks, claude, pi, receipt] { try? FileManager.default.removeItem(at: file) }
        defer { AppReplay.retire { for file in [codexHooks, claude, pi, receipt] { try? FileManager.default.removeItem(at: file) } } }
        let off = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        off.adoptLocalAgents(nil)
        try await TestSupport.eventually(timeout: .seconds(10)) {
            off.helperLaunches?.isEmpty == false && off.helperLaunches!.allSatisfy { !off.localHooksAllowed($0.key) }
        }
        await off.integrationChanges?.value
        var written: [String] = []
        for file in [codexHooks, claude, pi] where await System.exists(file) { written.append(file.path) }
        XCTAssertEqual(written, [], "Answering no writes no agent settings")
        let on = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        on.adoptLocalAgents(["claude", "pi"])
        try await TestSupport.eventually(timeout: .seconds(10)) { on.hookStatus("claude") != .off }
        await on.integrationChanges?.value
        let got102 = await System.exists(claude)
        XCTAssertTrue(got102)
        let got103 = await System.exists(codexHooks)
        XCTAssertFalse(got103, "An agent not found is left alone")
        let got104 = await System.exists(pi)
        XCTAssertTrue(got104, "Pi's extension installs with the others it found (44cd3463)")
    }

    /// Pi's extension on in Settings but never installed on this Mac (a Yes from a build that kept Pi opt-in, or an install
    /// that failed) is installed at launch, once the agents answer was Yes and Pi runs here; unanswered, turned off or
    /// without Pi, the launch leaves it alone.
    func testLaunchInstallsPiThatAYesNeverInstalled() async throws {
        let agent = System.home.appendingPathComponent(".pi/agent")
        let pi = agent.appendingPathComponent("extensions/dispatch-chat.js")
        let receipt = agent.appendingPathComponent("dispatch/pi-chat-installation.json")
        for file in [pi, receipt] { try? FileManager.default.removeItem(at: file) }
        defer { AppReplay.retire { for file in [pi, receipt] { try? FileManager.default.removeItem(at: file) } } }
        let suite = "PiLaunchTests-\(System.uuid())", defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        func launch(found: Set<String> = ["pi"]) async throws -> ChatCoordinator {
            let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()), defaults: defaults)
            chat.localCLIs = found
            chat.loadLaunches()
            try await TestSupport.eventually(timeout: .seconds(10)) { chat.helperInstalls["pi"] != nil }
            await chat.integrationChanges?.value
            return chat
        }
        _ = try await launch()
        let got105 = await System.exists(pi)
        XCTAssertFalse(got105, "Unanswered, the launch installs nothing")
        defaults.set("yes", forKey: LocalAgentsConsent.key)
        defaults.set(["pi"], forKey: "disabledIntegrations")
        _ = try await launch()
        let got106 = await System.exists(pi)
        XCTAssertFalse(got106, "Pi turned off stays off")
        defaults.removeObject(forKey: "disabledIntegrations")
        _ = try await launch(found: ["claude"])
        let got107 = await System.exists(pi)
        XCTAssertFalse(got107, "Without Pi on this Mac, nothing is written for it")
        let chat = try await launch()
        let got108 = await System.exists(pi)
        XCTAssertTrue(got108, "Yes, on and found: the launch installs Pi's extension")
        XCTAssertEqual(chat.hookStatus("pi"), .ready)
        XCTAssertNil(chat.localInstallationFailure("pi"))
        let digest = try await System.read(pi)
        let again = try await launch()
        let got109 = try await System.read(pi)
        XCTAssertEqual(got109, digest, "An installed extension is not installed again")
        XCTAssertEqual(again.hookStatus("pi"), .ready)
        again.setHelperIntegration("pi", enabled: false)
        await again.integrationChanges?.value
        let got110 = await System.exists(pi)
        XCTAssertFalse(got110)
    }

    /// Unanswered is no on this Mac: turning Chat mode on writes no agent's config until its hooks are allowed (the
    /// setup sheet's Yes, Install in Hosts › This Mac); hooks found installed at launch, by an earlier version that
    /// didn't ask, count as allowed and stay.
    func testUnansweredLocalHooksInstallNothingAndInstalledOnesStay() async throws {
        let claude = System.home.appendingPathComponent(".claude/settings.json")
        try? FileManager.default.removeItem(at: claude)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: claude) } }
        let chat = ChatCoordinator(enabled: false, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        try await TestSupport.integrations(["claude"], enabled: false, chat: chat)
        chat.localHooks = [:]
        chat.setEnabled(true)
        await chat.integrationChanges?.value
        let got111 = await System.exists(claude)
        XCTAssertFalse(got111, "Chat mode on installs nothing unasked")
        XCTAssertEqual(chat.hookStatus("claude"), .off)
        chat.setLocalHooks("claude", allowed: true)
        try await TestSupport.eventually(timeout: .seconds(10)) { chat.hookStatus("claude") != .off }
        let got112 = await System.exists(claude)
        XCTAssertTrue(got112)
        let later = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        later.loadLaunches()
        try await TestSupport.eventually(timeout: .seconds(10)) { later.helperInstalls["claude"] != nil }
        await later.integrationChanges?.value
        XCTAssertEqual(later.localHooks["claude"], true, "installed hooks count as allowed")
        XCTAssertNotEqual(later.hookStatus("claude"), .off)
        chat.setHelperIntegration("claude", enabled: false)
        await chat.integrationChanges?.value
        chat.setEnabled(false)
    }

    /// A hooks.json the integration cannot read as hooks is never rewritten: the install fails instead.
    func testInvalidConfigurationRemainsUntouched() async throws {
        _ = try await codex(false)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: codexHooks) } }
        try FileManager.default.createDirectory(at: codexHooks.deletingLastPathComponent(), withIntermediateDirectories: true)
        for value in [#"{"hooks": ["#, #"{"hooks":[]}"#, #"{"hooks":{"Stop":[{}]}}"#, #"{"hooks":{"Stop":[{"hooks":[42]}]}}"#] {
            let invalid = Data(value.utf8)
            try invalid.write(to: codexHooks)
            let result = await Task { try await codex(true) }.result
            XCTAssertThrowsError(try result.get(), value)
            let got16 = try await System.read(codexHooks)
            XCTAssertEqual(got16, invalid, value)
        }
    }

    /// Install, audit and remove in the test home: the status follows each step.
    func testInstallAndDisableInTemporaryHome() async throws {
        _ = try await codex(false)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: codexHooks) } }
        var statuses: [String?] = []
        for enabled in [false, true, false] {
            _ = try await codex(enabled)
            statuses.append(try await codex(nil).status)
        }
        XCTAssertEqual(statuses.map { $0 == "off" }, [true, false, true])
    }

    /// A Codex transcript opened from a file: the conversation's own records in their turn, hidden
    /// and unknown records never shown.
    private func archive(_ data: Data, opens: Bool = true) async throws -> ChatSession {
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        // Removed once the case ends: the open session still watches the transcript (its removal is news to the helper).
        addTeardownBlock { try await AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let url = directory.appendingPathComponent("rollout.jsonl")
        try data.write(to: url)
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        return try await chat.archived(url, agent: "codex", session: "11111111-1111-4111-8111-111111111111", opens: opens)
    }

    func testPartialTranscriptAndUnknownRecords() async throws {
        let session = try await archive(try fixture)
        let items = session.turns.flatMap(\.items)
        XCTAssertTrue(items.contains { $0.kind == .user && $0.text == "Check the build" })
        XCTAssertTrue(items.contains { $0.kind == .reasoning && $0.text == "I will check the build." })
        XCTAssertFalse(items.contains { $0.text.contains("DO_NOT_DISPLAY") || $0.text.contains("IGNORE") })
        XCTAssertEqual(session.turns.map(\.id), ["turn-1"])
    }

    /// Any version string, or none, opens the transcript; the metadata decides, not the version.
    func testTranscriptCompatibilityDependsOnMetadataNotVersion() async throws {
        let bytes = try fixture
        let body = Data(bytes[(try XCTUnwrap(bytes.firstIndex(of: 10)) + 1)...])
        for version in ["0.1.0", "99.0.0", "0.154.0-beta.1", "custom-build", nil] as [String?] {
            var metadata: [String: Any] = ["id": "11111111-1111-4111-8111-111111111111"]
            if let version { metadata["cli_version"] = version }
            let header = try JSONSerialization.data(withJSONObject: ["type": "session_meta", "payload": metadata]) + Data([10])
            let items = try await archive(header + body).turns.flatMap(\.items)
            XCTAssertTrue(items.contains { $0.kind == .user && $0.text == "Check the build" }, version ?? "none")
            XCTAssertTrue(items.contains { $0.kind == .assistant && $0.text == "The build passed." }, version ?? "none")
            XCTAssertFalse(items.contains { $0.text.contains("DO_NOT_DISPLAY") || $0.text.contains("IGNORE") })
        }
    }

    /// Without its conversation's metadata a transcript shows nothing.
    func testMissingOrMalformedMetadataDoesNotAuthorizeTranscriptRecords() async throws {
        let bytes = try fixture
        let body = Data(bytes[(try XCTUnwrap(bytes.firstIndex(of: 10)) + 1)...])
        var headers = [Data()]
        for metadata in [[:], ["cli_version": "0.154.0"], ["id": 42], ["id": ""], ["id": " \t"]] as [[String: Any]] {
            headers.append(try JSONSerialization.data(withJSONObject: ["type": "session_meta", "payload": metadata]) + Data([10]))
        }
        for header in headers {
            let session = try await archive(header + body, opens: false)
            XCTAssertTrue(session.turns.isEmpty, String(decoding: header, as: UTF8.self))
        }
    }

    func testHookAndTranscriptOverlapPreservesToolInput() async throws {
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let url = directory.appendingPathComponent("rollout.jsonl")
        try fixture.write(to: url)
        let helper = HelperChat(archive: .init(key: "codex", path: url.path, session: "11111111-1111-4111-8111-111111111111"))
        let page = try await helper.page(earlier: nil)
        let chat = ChatCoordinator(enabled: false, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        defer { AppReplay.retire { chat.stop() } }
        let session = chat.session(for: System.uuid())
        session.insert(ChatItem(id: "hook-final", kind: .assistant, text: "The build passed."), turnID: "turn-1")
        chat.receiveHelper(.page(page), session: session)
        let items = try XCTUnwrap(session.turns.first).items
        XCTAssertEqual(items.filter { $0.kind == .assistant }.count, 1)
        let tool = try XCTUnwrap(items.first { $0.id == "tool-call-1" })
        XCTAssertEqual(tool.title, "exec_command")
        XCTAssertTrue(tool.text.contains("swift build"))
        XCTAssertEqual(tool.output, "Build complete")
    }

    func testToolUpdatesMergeInEitherOrderAndKeepSeparateCalls() throws {
        let input = ChatItem(id: "tool-1", kind: .tool, text: "swift build", title: "Shell")
        let output = ChatItem(id: "tool-1", kind: .tool, text: "", output: "Build failed", completed: true, exitCode: 7)
        for updates in [[input, output], [output, input]] {
            let session = ChatSession(id: System.uuid())
            for item in updates { session.insert(item, turnID: "turn") }
            let merged = try XCTUnwrap(session.turns.first?.items.first)
            XCTAssertEqual(merged.id, "tool-1")
            XCTAssertEqual(merged.text, input.text)
            XCTAssertEqual(merged.title, input.title)
            XCTAssertEqual(merged.output, output.output)
            XCTAssertEqual(merged.exitCode, 7)
            XCTAssertTrue(merged.completed)

            var repeated = input
            repeated.id = "tool-2"
            session.insert(repeated, turnID: "turn")
            XCTAssertEqual(session.turns.first?.items.count, 2, "Separate calls with identical input must stay separate")
        }
    }
    func testDuplicateMessagesKeepIdentityAndEarliestTranscriptPosition() throws {
        let session = ChatSession(id: System.uuid())
        let date = Date(timeIntervalSince1970: 20)
        session.insert(ChatItem(id: "hook", kind: .assistant, text: "Done"), turnID: "turn", at: date.addingTimeInterval(10))
        let rowID = try XCTUnwrap(session.transcriptRows.first?.id)
        session.insert(ChatItem(id: "next", kind: .assistant, text: "Next"), turnID: "turn", at: date, fileOffset: 200)
        session.insert(ChatItem(id: "transcript", kind: .assistant, text: "Done"), turnID: "turn", at: date, historical: true, fileOffset: 100)
        XCTAssertEqual(session.turns.first?.items.map(\.id), ["hook", "next"])
        XCTAssertEqual(session.transcriptRows.first?.id, rowID)
        XCTAssertEqual(session.turns.first?.started, date)
        XCTAssertEqual(session.turns.first?.fileOffset, 100)
    }
    /// A transcript opens only for its own conversation; incremental rereads after replacement or
    /// truncation are the helper's reader.
    func testReaderHandlesReplacementTruncationAndWrongSession() async throws {
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let url = directory.appendingPathComponent("rollout.jsonl")
        try fixture.write(to: url)
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        let first = try await chat.archived(url, agent: "codex", session: "11111111-1111-4111-8111-111111111111")
        XCTAssertFalse(first.turns.isEmpty)
        let mismatch = try await chat.archived(url, agent: "codex", session: "other", opens: false)
        XCTAssertTrue(mismatch.turns.isEmpty)
    }

    /// An oversized or malformed line hides only itself: the records after it still show.
    func testOversizedAndMalformedRecordsRecoverAtNewline() async throws {
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let data = try fixture
        let lines = data.split(separator: 10, omittingEmptySubsequences: false)
        let clean = directory.appendingPathComponent("clean.jsonl"), damaged = directory.appendingPathComponent("damaged.jsonl")
        try data.write(to: clean)
        try (Data(lines[0]) + Data([10]) + Data(repeating: 120, count: 4_194_305) + Data("\ninvalid\n".utf8)
             + Data(lines.dropFirst().joined(separator: [10]))).write(to: damaged)
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        let id = "11111111-1111-4111-8111-111111111111"
        let expected = try await chat.archived(clean, agent: "codex", session: id).turns.flatMap(\.items).map(\.text)
        let shown = try await chat.archived(damaged, agent: "codex", session: id).turns.flatMap(\.items).map(\.text)
        XCTAssertFalse(expected.isEmpty)
        XCTAssertEqual(shown, expected)
    }

    /// A card decides once: later clicks change nothing; terminal/expired leave the native prompt to the terminal.
    func testApprovalDecisionsAreOneShotAndFailOpenToNativeUI() throws {
        for decision in [PendingApproval.Decision.allow, .deny, .terminal, .expired] {
            var completed: [PendingApproval.Decision?] = []
            let card = PendingApproval(key: "request", operation: "swift build") { completed.append($0.decision) }
            XCTAssertTrue(card.pending)
            card.resolve(decision)
            card.resolve(.allow)
            XCTAssertFalse(card.pending)
            XCTAssertEqual(completed, [decision])
        }
        var completed = 0
        let card = PendingApproval(key: "stale", operation: "operation") { _ in completed += 1 }
        card.retire()
        card.resolve(.allow)
        XCTAssertEqual(card.decision, .expired)
        XCTAssertEqual(completed, 0, "A withdrawn request sends nothing")
    }

    func testTabStateAndManualChoiceSurviveRepeatedAccess() {
        let coordinator = ChatCoordinator()
        let id = System.uuid(), other = System.uuid()
        let first = coordinator.session(for: id)
        let second = coordinator.session(for: other)
        first.draft = "line one\nline two"; first.expanded.insert("tool"); first.scrollAnchor = "turn"
        coordinator.chooseChat(true, session: first)
        coordinator.chooseChat(false, session: first)
        XCTAssertTrue(coordinator.session(for: id) === first)
        XCTAssertEqual(first.draft, "line one\nline two")
        XCTAssertEqual(first.scrollAnchor, "turn")
        XCTAssertTrue(first.expanded.contains("tool"))
        XCTAssertTrue(first.manualViewChoice)
        coordinator.close(id)
        XCTAssertNil(coordinator.sessions[id])
        XCTAssertTrue(coordinator.session(for: other) === second)
    }
    /// The chat shows the harness's usage report (helper State.usage, chat_usage) without inventing a cost.
    func testSessionUsageParsesReportedCountersWithoutInventingCost() throws {
        let report = Api.ChatUsage(input: 142000, output: 6940, last: 19000, window: 100000)
        let coordinator = ChatCoordinator(enabled: false)
        defer { AppReplay.retire { coordinator.stop() } }
        let session = coordinator.session(for: System.uuid())
        session.helper = HelperChat(terminal: 0)
        coordinator.receiveHelper(.state(HelperChat.State(busy: false, usage: report, compacting: false)), session: session)
        let usage = try XCTUnwrap(session.usage)
        XCTAssertEqual(usage.input, 142000)
        XCTAssertEqual(usage.output, 6940)
        XCTAssertEqual(try XCTUnwrap(usage.contextRemaining), 0.81, accuracy: 0.001)
        XCTAssertNil(usage.costUSD)
        session.resetConversation()
        XCTAssertNil(session.usage)
        XCTAssertNil(ChatUsage(Api.ChatUsage()))
    }

    /// The "no CLI found" warning offers every agent Dispatch installs hooks for, as Settings › Hosts does.
    func testInstallGuideListsEveryAgent() {
        XCTAssertEqual(LocalAgentsConsent.guide.map(\.1).sorted(), LocalAgentsConsent.installs.values.sorted())
        XCTAssertEqual(LocalAgentsConsent.guide.map(\.0), ["Claude Code", "Codex", "Pi", "Antigravity", "Grok"])
    }

    /// Pi's activity details show what the session cost, as its footer does ("$0.042", "(sub)" through a subscription),
    /// beside the tokens and in the 320-point popover; other agents show no price.
    func testPiSessionCostShowsInActivityDetailsOnly() throws {
        func usage(cost: Double?, subscription: Bool = false) -> ChatUsage? {
            ChatUsage(Api.ChatUsage(input: 1_234_000, output: 98_700, last: 88_000, window: 200_000, costUsd: cost,
                                    subscription: subscription ? true : nil))
        }
        XCTAssertEqual(try ChatSessionStats.cost(XCTUnwrap(usage(cost: 0.04213))), "$0.042")
        XCTAssertEqual(try ChatSessionStats.cost(XCTUnwrap(usage(cost: 12.5))), "$12.500")
        XCTAssertEqual(try ChatSessionStats.cost(XCTUnwrap(usage(cost: 1.25, subscription: true))), "$1.250 (sub)")
        XCTAssertNil(try ChatSessionStats.cost(XCTUnwrap(usage(cost: 0))), "Nothing spent on an API key shows no price")
        XCTAssertNil(try ChatSessionStats.cost(XCTUnwrap(usage(cost: nil))))

        let session = ChatSession(id: System.uuid())
        session.usage = usage(cost: 123.456, subscription: true)
        func size() -> CGSize { NSHostingView(rootView: ChatSessionStats(session: session)).fittingSize }
        session.agentID = "codex"
        let without = size()
        session.agentID = "pi"
        let with = size()
        XCTAssertGreaterThan(with.height, without.height + 8, "Only Pi's stats carry the cost, on a line of its own")
        XCTAssertLessThanOrEqual(with.width, 320 - 28, "The stats fit the activity popover (320 points, 14 of padding a side)")
    }

}

/// A message sent with attachments: its optimistic bubble shows them, and the agent's user record replaces it in place.
extension ChatTests {
    private func userRecord(_ kind: String, _ text: String = "", blocks: [[String: Any]] = []) throws -> HelperChat.Record {
        try JSONDecoder().decode(HelperChat.Record.self, from: JSONSerialization.data(withJSONObject: [
            "id": kind, "turn": "t1", "kind": kind, "text": text, "title": "", "output": "", "blocks": blocks,
            "completed": true, "documents": [], "inline_reasoning": false]))
    }

    func testOptimisticPromptWithAttachmentsReconcilesInPlaceKeepingThumbnails() throws {
        let path = "/home/example/.dispatch/attachments/0123456789abcdef0123456789abcdef/chart.png"
        let sent = [ChatAttachment(name: "chart.png", kind: .image, size: 2_048, path: path, thumbnail: Data([0xFF, 0xD8, 0xFF]))]
        // The record names the copy by path (Codex), by position only (a transcript keeping only the image), or not at
        // all (an agent that kept the text alone); a message of attachments alone has no text.
        let cases: [(String, [[String: Any]])] = [
            ("look at this", [["kind": "image", "path": path, "text": "chart.png"]]),
            ("look at this", [["kind": "image", "path": NSNull(), "text": NSNull()]]),
            ("look at this", []),
            ("", [["kind": "image", "path": path, "text": "chart.png"]]),
        ]
        for (text, blocks) in cases {
            let session = ChatSession(id: System.uuid()), chat = ChatCoordinator(enabled: true)
            session.showOptimisticPrompt(text, attachments: sent)
            let row = try XCTUnwrap(session.visibleTranscriptRows.last)
            XCTAssertEqual(row.item?.attachments, sent)
            session.awaitingPromptAck = true; session.promptBoundary = .init([])
            chat.receiveHelper(.records([try userRecord("turn_started"), try userRecord("user", text, blocks: blocks)]), session: session)
            XCTAssertNil(session.optimisticPrompt, "\(blocks) confirms the send")
            XCTAssertFalse(session.awaitingPromptAck)
            XCTAssertEqual(session.visibleTranscriptRows.map(\.id), [row.id], "One row, the bubble's own: no duplicate, no new identity")
            let shown = try XCTUnwrap(session.visibleTranscriptRows.last?.item)
            XCTAssertEqual(shown.text, text)
            XCTAssertEqual(shown.attachments.map(\.id), sent.map(\.id), "The chips keep their identity")
            XCTAssertEqual(shown.attachments.first?.thumbnail, sent[0].thumbnail, "The thumbnail stays")
            XCTAssertEqual(shown.attachments.first?.path, path)
            XCTAssertEqual(shown.attachments.first?.name, "chart.png")
        }

        // A record naming another number of attachments is another message; so is an empty one naming none.
        for (text, blocks) in [("look at this", [["kind": "image", "path": path, "text": "chart.png"],
                                                 ["kind": "image", "path": NSNull(), "text": NSNull()]]),
                               ("", [])] as [(String, [[String: Any]])] {
            let session = ChatSession(id: System.uuid()), chat = ChatCoordinator(enabled: true)
            session.showOptimisticPrompt(text, attachments: sent)
            session.awaitingPromptAck = true; session.promptBoundary = .init([])
            chat.receiveHelper(.records([try userRecord("turn_started"), try userRecord("user", text, blocks: blocks)]), session: session)
            XCTAssertNotNil(session.optimisticPrompt)
            XCTAssertEqual(session.visibleTranscriptRows.count, 2)
        }
    }

    /// Attachment-only prompts all have empty text, and Codex keys a prompt's id by its text: two in one turn stay two
    /// rows (live, repeated, and from history), while a record still merges with its own copy.
    func testAttachmentOnlyPromptsStayDistinctRows() throws {
        let chart = "/home/example/.dispatch/attachments/0123456789abcdef0123456789abcdef/chart.png"
        let deck = "/home/example/.dispatch/attachments/fedcba9876543210fedcba9876543210/deck.png"
        func prompt(_ path: Any, id: String = "user-e3b0c44298fc1c14") throws -> HelperChat.Record {
            try JSONDecoder().decode(HelperChat.Record.self, from: JSONSerialization.data(withJSONObject: [
                "id": id, "turn": "t1", "kind": "user", "text": "", "title": "", "output": "", "completed": true,
                "documents": [], "inline_reasoning": false, "blocks": [["kind": "image", "path": path, "text": NSNull()]]]))
        }
        func prompts(_ session: ChatSession) -> [ChatItem] {
            session.visibleTranscriptRows.compactMap(\.item).filter { $0.kind == .user }
        }
        let session = ChatSession(id: System.uuid()), chat = ChatCoordinator(enabled: true)
        chat.receiveHelper(.records([try userRecord("turn_started"), try prompt(chart), try prompt(deck)]), session: session)
        XCTAssertEqual(prompts(session).map { $0.attachments.map(\.path) }, [[chart], [deck]])
        XCTAssertEqual(Set(prompts(session).map(\.id)).count, 2, "Distinct rows need distinct ids")
        // Read again (a repeated snapshot), live and from history: each merges with its own row.
        chat.receiveHelper(.records([try prompt(deck), try prompt(chart)]), session: session)
        XCTAssertEqual(prompts(session).count, 2)
        session.mergeHistorical([try prompt(chart), try prompt(deck)].compactMap(\.display))
        XCTAssertEqual(prompts(session).map { $0.attachments.map(\.path) }, [[chart], [deck]])

        // History alone: the same two rows.
        let history = ChatSession(id: System.uuid())
        history.mergeHistorical([try userRecord("turn_started"), try prompt(chart), try prompt(deck)].compactMap(\.display))
        XCTAssertEqual(prompts(history).map { $0.attachments.map(\.path) }, [[chart], [deck]])

        // A copy that names its image without a path (Claude's transcript keeps only the data) is the same message.
        let copy = ChatSession(id: System.uuid())
        chat.receiveHelper(.records([try userRecord("turn_started"), try prompt(NSNull(), id: "c1")]), session: copy)
        chat.receiveHelper(.records([try prompt(chart, id: "c1")]), session: copy)
        XCTAssertEqual(prompts(copy).map { $0.attachments.map(\.path) }, [[chart]])
        // A text prompt is not an attachment prompt with the same text.
        XCTAssertFalse(AgentInput.records(try XCTUnwrap(prompts(copy).first), prompt: "", attachments: []))
        XCTAssertFalse(AgentInput.records(try XCTUnwrap(prompts(copy).first), prompt: "",
                                          attachments: [ChatAttachment(name: "deck.png", kind: .image, size: 0, path: deck)]))
        XCTAssertTrue(AgentInput.records(try XCTUnwrap(prompts(copy).first), prompt: "",
                                         attachments: [ChatAttachment(name: "chart.png", kind: .image, size: 0, path: chart)]))
    }
}

/// A helper replacement or a conversation renamed under the reader: the shown transcript stays as it is.
extension ChatTests {
    nonisolated private static func record(_ kind: String, _ id: String, turn: String, text: String = "", time: Int64) -> HelperChat.Record {
        .init(id: id, turn: turn, kind: kind, text: text, title: kind == "tool" ? "exec_command" : "",
              output: kind == "tool" ? "Sources/Example.swift:1: match" : "", blocks: [], completed: true,
              exit_code: kind == "tool" ? 0 : nil, patch: nil, time_ms: time, documents: [], tool: nil, inline_reasoning: false)
    }

    /// Two turns: a question, a reply and six steps, then a question and its answer.
    nonisolated private static func replacementRecords(_ turns: [String] = ["t1", "t2"], from start: Int = 0) -> [HelperChat.Record] {
        var records: [HelperChat.Record] = []
        for (index, turn) in turns.enumerated() {
            let base = Int64(1_750_000_000_000) + Int64(start + index) * 600_000
            records.append(record("turn_started", "start-\(turn)", turn: turn, time: base))
            records.append(record("user", "user-\(turn)", turn: turn, text: "Question for \(turn)", time: base + 1000))
            records.append(record("assistant", "reply-\(turn)", turn: turn, text: "Looking into \(turn).", time: base + 2000))
            if start + index == 0 {
                for step in 0..<6 {
                    records.append(record("tool", "step-\(turn)-\(step)", turn: turn, text: #"{"cmd":"rg example"}"#,
                                          time: base + 3000 + Int64(step) * 1000))
                }
            }
            records.append(record("assistant", "answer-\(turn)", turn: turn, text: "Answer for \(turn).", time: base + 20_000))
            records.append(record("turn_ended", "end-\(turn)", turn: turn, time: base + 21_000))
        }
        return records
    }

    nonisolated private static func history(_ conversation: String, _ records: [HelperChat.Record], earlier: String? = nil) -> HelperChat.History {
        .init(terminal: 0, binding: .init(session: conversation, transcript: nil, pid: nil, start: nil, executable: nil),
              session: conversation, key: "codex", label: "Codex", commands: [], native_queue: false,
              state: nil, state_error: nil, records: records, earlier: earlier,
              history_pending: false)
    }

    func testOverlappingReplacementKeepsRowsExpansionsAndPosition() throws {
        let chat = ChatCoordinator(enabled: true)
        let session = chat.session(for: System.uuid())
        defer { chat.close(session.id) }
        let records = Self.replacementRecords()
        chat.receiveHelper(.history(Self.history("conversation", records, earlier: "cursor")), session: session)
        let group = try XCTUnwrap(session.transcriptRows.first { $0.group != nil }?.group)
        session.setGroupExpanded(group, true)
        let rows = session.visibleTranscriptRows.map(\.id)
        XCTAssertTrue(rows.contains { $0.hasSuffix("step-t1-5") }, "The expanded group shows every step")
        let step = try XCTUnwrap(rows.first { $0.hasSuffix("step-t1-2") })
        session.atBottom = false; session.scrollAnchor = step
        session.scrollPosition.restore(.init(id: step, offset: -12))
        let revision = session.historyRevision

        // The same records read again (a harness re-reading its file): nothing on screen changes.
        chat.receiveHelper(.replacement(.init(records: records, earlier: "cursor", state: nil, snapshot: nil)), session: session)
        XCTAssertEqual(session.visibleTranscriptRows.map(\.id), rows)
        XCTAssertEqual(session.expandedToolGroups, [group.id])
        XCTAssertFalse(session.atBottom)
        XCTAssertEqual(session.scrollAnchor, step)
        XCTAssertEqual(session.scrollPosition.saved, .init(id: step, offset: -12))
        XCTAssertTrue(session.hasEarlier)
        XCTAssertGreaterThan(session.historyRevision, revision)

        // An empty read (its page budget spent on unshown lines) clears nothing.
        chat.receiveHelper(.replacement(.init(records: [], earlier: "cursor", state: nil, snapshot: nil)), session: session)
        XCTAssertEqual(session.visibleTranscriptRows.map(\.id), rows)
        XCTAssertEqual(session.expandedToolGroups, [group.id])

        // A page from the transcript's start without the second turn proves it gone; the first keeps its rows.
        let first = Self.replacementRecords(["t1"])
        chat.receiveHelper(.replacement(.init(records: first, earlier: nil, state: nil, snapshot: nil)), session: session)
        XCTAssertFalse(session.turns.contains { $0.id == "t2" })
        XCTAssertEqual(session.visibleTranscriptRows.map(\.id), rows.filter { !$0.hasSuffix("t2") })
        XCTAssertFalse(session.hasEarlier)
        // A turn that comes back is shown again: its records no longer count as seen.
        chat.receiveHelper(.records(Array(records.dropFirst(first.count))), session: session)
        XCTAssertEqual(session.visibleTranscriptRows.map(\.id), rows)

        // A page sharing no record is another branch: it replaces the history.
        let branch = Self.replacementRecords(["b1"])
        chat.receiveHelper(.replacement(.init(records: branch, earlier: nil, state: nil, snapshot: nil)), session: session)
        XCTAssertEqual(session.turns.map(\.id), ["b1"])
        XCTAssertTrue(session.expandedToolGroups.isEmpty)
        XCTAssertTrue(session.atBottom)
    }

    /// Helpers send records in the order the agent wrote them; their times come from whichever clock stamped them.
    /// The transcript keeps the order records arrived in, whatever their times say: a reply stamped before its prompt,
    /// and a later turn stamped before the one ahead of it (another clock), read from history and live alike.

    func testSameConversationUnderANewIDKeepsRowsAndANewOneResets() throws {
        let chat = ChatCoordinator(enabled: true)
        let session = chat.session(for: System.uuid())
        defer { chat.close(session.id) }
        let records = Self.replacementRecords()
        chat.receiveHelper(.history(Self.history("first", records)), session: session)
        let group = try XCTUnwrap(session.transcriptRows.first { $0.group != nil }?.group)
        session.setGroupExpanded(group, true)
        session.atBottom = false
        let rows = session.visibleTranscriptRows.map(\.id)
        // Continued in a new file: the new id's history repeats the shown records, and adds one.
        let continued = records + Self.replacementRecords(["t3"], from: 2)
        chat.receiveHelper(.history(Self.history("continued", continued)), session: session)
        XCTAssertEqual(session.sessionID, "continued")
        XCTAssertEqual(Array(session.visibleTranscriptRows.map(\.id).prefix(rows.count)), rows)
        XCTAssertTrue(session.turns.contains { $0.id == "t3" })
        XCTAssertEqual(session.expandedToolGroups, [group.id])
        XCTAssertFalse(session.atBottom)
        // A new conversation shares nothing: it starts clean.
        chat.receiveHelper(.history(Self.history("other", Self.replacementRecords(["n1"], from: 3))), session: session)
        XCTAssertEqual(session.sessionID, "other")
        XCTAssertEqual(session.turns.map(\.id), ["n1"])
        XCTAssertTrue(session.expandedToolGroups.isEmpty)
    }

    func testAnotherBranchSharingAncestorsReplacesOnlyWhatItLacks() throws {
        let chat = ChatCoordinator(enabled: true)
        let session = chat.session(for: System.uuid())
        defer { chat.close(session.id) }
        // Pi's tree: two prompts on one branch; switching to a leaf after the first leaves the second out, in its
        // own turn or in a turn the branches share (records without a turn are in one "history" turn).
        for shared in [false, true] {
            func record(_ kind: String, _ id: String, _ turn: String, _ text: String, _ time: Int64) -> HelperChat.Record {
                Self.record(kind, id, turn: shared ? "" : turn, text: text, time: 1_750_000_000_000 + time * 1000)
            }
            let ancestors = [record("user", "u1", "t1", "First prompt", 1), record("assistant", "r1", "t1", "First reply", 2)]
            let left = [record("user", "u2", "t2", "Left prompt", 3), record("assistant", "r2", "t2", "Left reply", 4)]
            session.resetConversation()
            chat.receiveHelper(.page(.init(records: ancestors + left, earlier: nil, state: nil, snapshot: nil)), session: session)
            XCTAssertEqual(session.turns.flatMap(\.items).map(\.text), ["First prompt", "First reply", "Left prompt", "Left reply"])
            // The switch can arrive before the state that ends the last turn's busy: it is ended all the same.
            session.busy = true; session.activeTurnID = shared ? "" : "t2"
            if let last = session.turns.indices.last { session.turns[last].ended = Date() }
            let rows = session.visibleTranscriptRows.map(\.id).filter { !$0.hasPrefix("worked-for") }
            chat.receiveHelper(.replacement(.init(records: ancestors, earlier: nil, state: nil, snapshot: nil)), session: session)
            session.busy = false
            XCTAssertEqual(session.turns.flatMap(\.items).map(\.text), ["First prompt", "First reply"], "shared turn: \(shared)")
            XCTAssertEqual(session.visibleTranscriptRows.map(\.id).filter { !$0.hasPrefix("worked-for") }, Array(rows.prefix(2)),
                           "The ancestors' rows stay put")
            // The other branch's prompt arrives as the leaf grows again.
            chat.receiveHelper(.records([record("user", "u3", "t3", "Right prompt", 5)]), session: session)
            XCTAssertEqual(session.turns.flatMap(\.items).map(\.text), ["First prompt", "First reply", "Right prompt"])
        }
    }
}

/// The helper repeats its state with every transcript read: one that matches the session writes nothing, so neither
/// the footer (model, effort), the queue view nor a tab's glyph is invalidated by it.
extension ChatTests {
    final class Notified: @unchecked Sendable {
        private let lock = NSLock()
        private var value = false
        var marked: Bool { lock.withLock { value } }
        func mark() { lock.withLock { value = true } }
    }

    func testUnchangedChatStateWritesNothing() throws {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        let session = chat.session(for: System.uuid())
        defer { chat.close(session.id) }
        session.helper = HelperChat(terminal: 0); session.sessionID = "state-fixture"
        func state(effort: String) -> HelperChat.State {
            .init(busy: true, activity: "working", model: "fixture-model", model_label: nil, effort: effort, usage: nil, goal: nil,
                  draft: nil, attention: nil, dialog: nil, title: "Fixture title", compacting: false, service_tier: nil,
                  agents: [.init(id: "a1", kind: "fixture-agent")])
        }
        chat.receiveHelper(.state(state(effort: "high")), session: session)
        XCTAssertEqual(session.model, "fixture-model"); XCTAssertEqual(session.effort, "high")
        XCTAssertTrue(session.active && session.busy && session.showChat)
        let notified = Notified()
        withObservationTracking {
            _ = (session.model, session.reportsModel, session.effort, session.queueWaiting, session.queuedMessages.count)
            _ = (session.active, session.busy, session.starting, session.nativeActivity, session.subagents)
            _ = (session.usage, session.goal, session.goalRevision, session.title, session.threadName, session.serviceTier)
            _ = (session.collaborationMode, session.settingsRevision, session.status, session.agentAttention, session.version)
            _ = (session.showChat, session.hasNewMessages, session.retiredInteraction, session.focusRequest)
        } onChange: { notified.mark() }
        for _ in 0..<3 { chat.receiveHelper(.state(state(effort: "high")), session: session) }
        XCTAssertFalse(notified.marked, "An unchanged chat.state invalidates nothing")
        chat.receiveHelper(.state(state(effort: "low")), session: session)
        XCTAssertTrue(notified.marked)
        XCTAssertEqual(session.effort, "low")
    }
}
