import AppKit
import DispatchWire
import Term
import SwiftUI
import XCTest
@testable import DispatchApp

@MainActor
final class ChatDiscoveryTests: RecordedCase {
    /// A transcript is read by its own agent's reader: a Claude transcript opens as Claude's, and the
    /// same file asked for as a Codex conversation is not taken for one.
    func testTranscriptReaderUsesAgentSpecificParser() async throws {
        let session = "00000000-0000-4000-8000-000000000201"
        func row(_ type: String, _ id: String, _ message: [String: Any]) throws -> String {
            String(decoding: try JSONSerialization.data(withJSONObject: ["type": type, "uuid": id, "sessionId": session, "message": message,
                "version": "2.1.260", "timestamp": "2000-01-01T10:00:00.123Z"], options: [.sortedKeys]), as: UTF8.self)
        }
        let lines = [try row("user", "u1", ["role": "user", "content": "An agent-specific question"]),
                     try row("assistant", "a1", ["role": "assistant", "model": "fixture", "content": [["type": "text", "text": "An agent-specific answer"]]])]
        let directory = System.temporary.appendingPathComponent("dispatch-adapter-" + System.uuid().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        defer { AppReplay.retire { chat.stop() } }
        let claude = try await chat.archived(lines, agent: "claude", session: session, in: directory)
        XCTAssertEqual(claude.turns.flatMap(\.items).filter { $0.kind == .assistant }.map(\.text), ["An agent-specific answer"])
        let codex = try await chat.archived(directory.appendingPathComponent(session + ".jsonl"), agent: "codex", session: session, opens: false)
        XCTAssertTrue(codex.turns.isEmpty, "A Claude transcript is not a Codex one")
    }

    func testAttentionNeverChangesManualViewPreference() {
        let coordinator = ChatCoordinator(enabled: true)
        let session = coordinator.session(for: System.uuid())
        defer { AppReplay.retire { coordinator.close(session.id) } }
        coordinator.chooseChat(true, session: session)
        session.draft = "keep this draft"
        coordinator.requireTerminalAttention(session, status: "Native menu needs attention")
        XCTAssertTrue(session.showChat)
        XCTAssertTrue(session.manualViewChoice)
        XCTAssertEqual(session.draft, "keep this draft")
        XCTAssertEqual(session.viewTransitions.map(\.reason), ["user"])
        coordinator.chooseChat(false, session: session)
        // An agent the app cannot verify blocks input (the blocked state; its producer is the binding).
        session.discoveryBlocked = true; session.status = "Helper unavailable"
        coordinator.requireTerminalAttention(session, status: "Command timed out")
        XCTAssertFalse(session.showChat)
        XCTAssertTrue(session.manualViewChoice)
        coordinator.chooseChat(true, session: session)
        XCTAssertNil(session.terminalAttention)
        XCTAssertTrue(session.inputBlocked, "Choosing Chat cannot bypass failed identity verification")
    }

    /// Claude registers its session before startup dialogs such as the review of changed hooks;
    /// Chat must not cover them, and opens on its own once the dialog closes.
    func testNativeDialogDefersAutomaticChat() {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        let session = chat.session(for: System.uuid())
        defer { AppReplay.retire { chat.close(session.id) } }
        session.helper = HelperChat(terminal: 0); session.sessionID = "dialog"
        func state(dialog: String?) -> HelperChat.State {
            .init(busy: dialog != nil, activity: dialog == nil ? "idle" : "waiting", model: nil, model_label: nil, effort: nil,
                  usage: nil, goal: nil, draft: nil, attention: nil, dialog: dialog, title: nil, compacting: false, service_tier: nil)
        }
        chat.receiveHelper(.state(state(dialog: "dialog open")), session: session)
        XCTAssertTrue(session.active)
        XCTAssertFalse(session.showChat, "A native dialog keeps Terminal in front")
        chat.receiveHelper(.state(state(dialog: nil)), session: session)
        XCTAssertTrue(session.showChat)
        XCTAssertFalse(session.manualViewChoice)
    }

    /// Return on an agent's launch line covers the terminal until discovery opens Chat, in the same turn, so the
    /// agent's first terminal frames never show; lines that print and exit, or a tab kept on its terminal, do not.
    func testAgentLaunchLineCoversTheTerminalUntilChatOpens() {
        let programs = ["agy": "agy", "claude": "claude", "codex": "codex", "grok": "grok"]
        for (line, agent) in [("claude", "claude"), ("codex", "codex"), ("agy", "agy"), ("  claude --resume  ", "claude"),
                              ("/opt/bin/codex resume --last", "codex"), ("CLAUDE_DEBUG=1 claude \"fix it\"", "claude"),
                              ("codex -m gpt-5", "codex"), ("codex -p work", "codex"), ("agy \"fix it\"", "agy"), ("grok", "grok"), ("grok --resume", "grok"),
                              ("grok dashboard", "grok"), ("~/.grok/bin/grok -m fixture-one", "grok")] {
            XCTAssertEqual(ChatCoordinator.launchedAgent(line, programs: programs), agent, line)
        }
        for line in ["claude -p hi", "claude --print=hi", "claude --bg", "claude --version", "claude logs", "claude doctor",
                     "codex exec ls", "codex review", "codex doctor", "claude mcp list", "codex --help",
                     "agy login", "agy --prompt hi", "agy --prompt=hi", "agy version", "agy -help",
                     "claudette", "echo claude", "git log", ""] {
            XCTAssertNil(ChatCoordinator.launchedAgent(line, programs: programs), line)
        }

        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        let session = chat.session(for: System.uuid())
        defer { AppReplay.retire { chat.close(session.id) } }
        chat.terminalSubmitted("ls -la", tab: session.id)
        XCTAssertNil(session.launchingAgent)
        chat.terminalSubmitted("claude", tab: session.id)
        XCTAssertEqual(session.launchingAgent, "claude")
        session.helper = HelperChat(terminal: 0); session.sessionID = "launched"
        chat.receiveHelper(.state(.init(busy: false, activity: "idle", model: nil, model_label: nil, effort: nil, usage: nil,
                                        goal: nil, draft: nil, attention: nil, dialog: nil, title: nil, compacting: false,
                                        service_tier: nil)), session: session)
        XCTAssertTrue(session.showChat)
        XCTAssertNil(session.launchingAgent, "Chat lifts the cover in the turn it opens")

        // A tab the user put on its terminal stays on it, so nothing covers it.
        chat.chooseChat(false, session: session)
        session.active = false
        chat.terminalSubmitted("claude", tab: session.id)
        XCTAssertNil(session.launchingAgent)
    }

    /// A helper chat failure blocks the chat like this.
    func testDiscoveryFailureRetainsChatAndDurableDraftWithoutAllowingInput() throws {
        let store = ChatDraftMemoryStore()
        let coordinator = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: store))
        let session = coordinator.session(for: System.uuid())
        defer { AppReplay.retire { coordinator.close(session.id) } }
        session.sessionID = System.uuid().uuidString
        session.active = true
        session.process = try XCTUnwrap(AgentProcess.capture(System.pid))
        coordinator.chooseChat(true, session: session)
        session.drafts.edit(text: "Unfinished 🧑🏽‍💻\nsecond line", selection: NSRange(location: 3, length: 2))
        let draft = session.drafts.current
        coordinator.suspendDiscovery(session, status: "Cannot inspect session files")
        XCTAssertTrue(session.showChat)
        XCTAssertTrue(session.manualViewChoice)
        XCTAssertTrue(coordinator.canEnterChat(session))
        XCTAssertTrue(session.discoveryBlocked)
        XCTAssertFalse(coordinator.canPickModel(session))
        XCTAssertFalse(coordinator.canInterrupt(session))
        coordinator.sendFromComposer(session)
        XCTAssertTrue(session.queuedMessages.isEmpty)
        XCTAssertEqual(session.drafts.current, draft)
        let restored = ChatDraftRepository(store: store)
        XCTAssertEqual(restored.buckets[session.drafts.scope]?.working, draft, "Failure must flush the latest text and selection immediately")
        coordinator.chooseChat(false, session: session)
        coordinator.toggle(session.id)
        XCTAssertTrue(session.showChat, "Blocked discovery must never prevent returning to the draft")
        coordinator.suspendDiscovery(session, status: "Still unavailable")
        XCTAssertEqual(session.drafts.current, draft)
    }

    func testPreviouslyOpenedEmptyChatRemainsReachableAfterAttachmentEnds() {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        let session = chat.session(for: System.uuid())
        defer { AppReplay.retire { chat.close(session.id) } }
        session.active = true
        chat.chooseChat(true, session: session)
        session.active = false
        chat.chooseChat(false, session: session)
        XCTAssertNil(session.sessionID); XCTAssertTrue(session.draft.isEmpty)
        XCTAssertTrue(chat.canEnterChat(session))
        chat.toggle(session.id)
        XCTAssertTrue(session.showChat)
    }

    func testAttentionSurvivesPollingAndBlocksEveryInputPath() throws {
        let store = ChatDraftMemoryStore()
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: store))
        let session = chat.session(for: System.uuid())
        defer { AppReplay.retire { chat.close(session.id) } }
        session.active = true; session.sessionID = "attention"
        session.process = try XCTUnwrap(AgentProcess.capture(System.pid))
        chat.chooseChat(true, session: session)
        session.drafts.edit(text: "still editing", selection: NSRange(location: 3, length: 2))
        session.queuedMessages = [.init(text: "previously queued", process: session.process)]
        let original = session.drafts.current
        for failure in ["Command timed out", "Model menu incomplete", "Native permission required", "Pi needs an answer"] {
            chat.requireTerminalAttention(session, status: failure)
            session.status = nil // A successful transcript read must not hide the pause.
            session.discoveryBlocked = false // Neither may successful discovery.
            XCTAssertEqual(session.status, failure)
            chat.sendFromComposer(session)
            chat.submit(session)
            XCTAssertEqual(session.queuedMessages.count, 1)
            XCTAssertNil(session.queuePaused, "Untouched messages wait on terminal readiness")
            XCTAssertNil(session.submissionID)
            XCTAssertFalse(chat.canPickModel(session))
            XCTAssertTrue(session.showChat)
            XCTAssertEqual(session.drafts.current, original)
        }
        XCTAssertEqual(store.buckets[session.drafts.scope]?.working, original)
        session.draft += " while paused"
        chat.retryChat(session)
        XCTAssertNil(session.terminalAttention)
        XCTAssertNil(session.queuePaused, "Retry releases untouched queued messages once ready")
        XCTAssertNil(session.submissionID)
        XCTAssertTrue(session.draft.hasSuffix(" while paused"))
    }

    func testConversationResetPreservesExplicitViewChoice() {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        let session = chat.session(for: System.uuid())
        defer { AppReplay.retire { chat.close(session.id) } }
        for selected in [true, false] {
            chat.chooseChat(selected, session: session)
            session.sessionID = System.uuid().uuidString
            session.draft = "Previous conversation draft"
            let scope = session.drafts.scope
            session.resetConversation()
            session.sessionID = nil
            XCTAssertEqual(session.showChat, selected)
            XCTAssertTrue(session.manualViewChoice)
            XCTAssertTrue(session.draft.isEmpty)
            XCTAssertEqual(session.drafts.repository.buckets[scope]?.working.text, "Previous conversation draft")
        }
    }

    // Helper route, same expectations as before: presentation and drafts follow a remote
    // conversation to the new surface after a reconnect; selection kept; no input authority moves with it.
    func testRemotePresentationSurvivesNewProcessAndSurfaceWithoutTransferringAuthority() {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        // A remote helper chat: its SSH host and the agent process the helper bound.
        func remote(_ session: ChatSession, _ pid: UInt64, host: String = "account@host") {
            session.host = host
            session.binding = .init(session: session.sessionID ?? "", transcript: nil, pid: pid, start: [pid, 0], executable: "/bin/codex")
        }
        let old = chat.session(for: System.uuid())
        old.sessionID = "conversation"; remote(old, 10)
        chat.chooseChat(true, session: old)
        old.expanded = ["tool"]
        old.drafts.edit(text: "draft across reconnect", selection: NSRange(location: 6, length: 2))
        chat.requireTerminalAttention(old, status: "Old menu")
        chat.close(old.id)
        let wrong = chat.session(for: System.uuid())
        defer { AppReplay.retire { chat.close(wrong.id) } }
        wrong.sessionID = "conversation"; remote(wrong, 20, host: "other@host")
        chat.restoreRemotePresentation(wrong)
        XCTAssertFalse(wrong.showChat); XCTAssertTrue(wrong.draft.isEmpty)
        let next = chat.session(for: System.uuid())
        defer { AppReplay.retire { chat.close(next.id) } }
        next.sessionID = "conversation"; remote(next, 30)
        chat.restoreRemotePresentation(next)
        XCTAssertTrue(next.showChat); XCTAssertTrue(next.manualViewChoice)
        XCTAssertEqual(next.expanded, ["tool"])
        XCTAssertEqual(next.draft, "draft across reconnect")
        XCTAssertEqual(next.drafts.current.selection, NSRange(location: 6, length: 2))
        XCTAssertFalse(next.active); XCTAssertNil(next.terminalAttention)
        XCTAssertTrue(next.approvals.isEmpty); XCTAssertTrue(next.queuedMessages.isEmpty)
        XCTAssertEqual(next.viewTransitions.last?.reason, "conversation-restored")
    }

    func testRemoteInteractionRetirementSurvivesEitherDisconnectCallbackOrder() {
        for subscriptionFirst in [true, false] {
            let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
            let old = chat.session(for: System.uuid())
            old.host = "account@host"; old.agentID = "claude"; old.sessionID = "conversation"
            old.helper = HelperChat(terminal: 1, session: "conversation", endpoint: .local)
            old.draft = "Unsent reconnect draft λ"
            let approval = PendingApproval(key: "conversation:Bash", interaction: "hook", operation: "Original command") { _ in }
            old.approvals = [approval]
            if subscriptionFirst { chat.suspendDiscovery(old, status: "Connection closed") }
            chat.helperExited(.local, terminal: 1)
            if !subscriptionFirst { chat.suspendDiscovery(old, status: "Connection closed") }
            XCTAssertEqual(approval.decision, .terminal)
            XCTAssertEqual([approval.key, approval.operation], ["conversation:Bash", "Original command"])
            chat.close(old.id)

            let next = chat.session(for: System.uuid())
            next.host = "account@host"
            next.helper = HelperChat(terminal: 2, session: "conversation", endpoint: .local)
            let question = HelperChat.Question(id: "prompt", header: "Permission", text: "Original command", secret: false,
                options: [.init(id: "1", label: "Yes", detail: nil), .init(id: "2", label: "No", detail: nil)],
                multiple: false, custom: false, blocks: nil)
            let prompt = HelperChat.Interaction(id: "prompt:Permission", key: nil, approval: false, blocking: true,
                questions: [question], turn: nil, record: nil)
            // The helper's first native prompt precedes history and agent identification.
            chat.receiveHelper(.interaction(prompt), session: next)
            XCTAssertTrue(next.retiredInteraction)
            XCTAssertTrue(next.approvals.isEmpty)
            XCTAssertNotNil(next.terminalAttention)
            next.agentID = "claude"; next.sessionID = "conversation"
            chat.restoreRemotePresentation(next)
            XCTAssertEqual(next.draft, "Unsent reconnect draft λ")
            chat.receiveHelper(.interaction(prompt), session: next)
            XCTAssertTrue(next.approvals.isEmpty)
            chat.receiveHelper(.interaction(.init(id: prompt.id, key: nil, approval: false, blocking: true,
                questions: [], turn: nil, record: nil)), session: next)
            XCTAssertFalse(next.retiredInteraction)
            chat.receiveHelper(.interaction(prompt), session: next)
            XCTAssertEqual(next.approvals.filter(\.pending).count, 1, "The next native request regains its own authority")
            next.resetConversation()
            XCTAssertFalse(next.retiredInteraction, "A new conversation must not inherit retired requests")
            chat.close(next.id)
        }
    }

    func testProvisionalRemoteDraftFollowsVerifiedProcessToNewSurface() {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        // The same agent process (no conversation yet), seen again through a new SSH connection.
        func remote(_ session: ChatSession) {
            session.host = "account@host"
            session.binding = .init(session: "", transcript: nil, pid: 10, start: [10, 0], executable: "/bin/codex")
        }
        let old = chat.session(for: System.uuid()); remote(old)
        chat.chooseChat(true, session: old)
        old.drafts.edit(text: "first prompt, never sent", selection: NSRange(location: 6, length: 3))
        let draft = old.drafts.current, scope = old.drafts.scope
        chat.close(old.id)
        let next = chat.session(for: System.uuid()); remote(next)
        defer { AppReplay.retire { chat.close(next.id) } }
        chat.restoreRemotePresentation(next)
        XCTAssertTrue(next.showChat); XCTAssertNil(next.sessionID)
        XCTAssertEqual(next.drafts.scope, scope)
        XCTAssertEqual(next.drafts.current, draft)
        XCTAssertFalse(next.active, "Restored presentation grants no input authority")
        XCTAssertNil(next.submissionID); XCTAssertTrue(next.queuedMessages.isEmpty)
    }

    func testVerifiedReconnectKeepsTheReplacementDraft() throws {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        // The same agent process (no conversation yet), seen again through a new SSH connection.
        func remote(_ session: ChatSession) {
            session.host = "account@host"
            session.binding = .init(session: "", transcript: nil, pid: 10, start: [10, 0], executable: "/bin/codex")
        }
        let old = chat.session(for: System.uuid()); remote(old)
        chat.chooseChat(true, session: old)
        old.drafts.edit(text: "Retained draft")
        let scope = old.drafts.scope
        chat.close(old.id)
        let next = chat.session(for: System.uuid()); remote(next)
        defer { AppReplay.retire { chat.close(next.id) } }
        next.drafts.edit(text: "Replacement draft")
        chat.restoreRemotePresentation(next)
        XCTAssertEqual(next.drafts.scope, scope)
        // One draft: the retained one, then what was typed on the replacement surface.
        XCTAssertEqual(next.draft, "Retained draft\n\nReplacement draft")
        XCTAssertFalse(next.active)
        XCTAssertTrue(next.queuedMessages.isEmpty)
    }

    func testRealCodexAttachesBeforeFirstPromptWithoutHooksAndResumesHistory() async throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        let fixture = try await CodexEndpointFixture(prefix: "dispatch-discovery-e2e-", delay: 0.05, hooks: false)
        let state = fixture.state
        var passed = false
        defer { await AppReplay.retire { await fixture.stop(removeState: passed) } }
        try await fixture.start(timeout: .seconds(15))
        let got = await System.exists(state.appendingPathComponent("codex-home/hooks.json"))
        XCTAssertFalse(got)
        let runtime = TerminalRuntime.shared, controller = AppDelegate()
        let previousChat = runtime.chat
        runtime.chat = ChatCoordinator(enabled: true); runtime.workspace = controller.workspace
        runtime.start(preferences: Preferences())
        let workspace = controller.workspace
        workspace.defaultDirectory = state.appendingPathComponent("work").path
        workspace.onCloseTabs = { runtime.close($0) }; workspace.newSpace()
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1100, height: 740), styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false; controller.window = window
        window.contentView = NSHostingView(rootView: MainView(workspace: workspace, settings: controller.settings, controller: controller))
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { window.close(); window.contentView = nil; runtime.stop(); runtime.chat = previousChat } }
        func start(resume: String? = nil) async throws -> (TerminalView, ChatSession) {
            let id = workspace.activeTab!.id
            try await eventually {
                runtime.views[id].map { $0.surface != nil && !TerminalTestSupport.screen(terminal: $0).isEmpty } == true
            }
            let terminal = runtime.views[id]!
            TerminalTestSupport.send(CodexTestSupport.command(state: state, binary: fixture.binary, resume: resume), to: terminal)
            let session = runtime.chat.session(for: id)
            try await TestSupport.eventually(timeout: .seconds(15), diagnostic: "Codex discovery: \(session.status ?? "no status")\n\(TerminalTestSupport.screen(terminal: terminal))") {
                session.active
            }
            return (terminal, session)
        }
        func requests() async -> Int { await (try? CodexTestSupport.conversationRequests(in: state).count) ?? 0 }
        let (first, a) = try await start()
        let originalSurface = first.surface
        XCTAssertTrue(a.turns.isEmpty)
        workspace.newTab()
        let (_, b) = try await start()
        let attached = await requests()
        XCTAssertTrue(b.turns.isEmpty); XCTAssertEqual(attached, 0, "Both sessions must attach before any model request")
        XCTAssertNotEqual(a.process, b.process)
        runtime.chat.chooseChat(true, session: b)
        b.draft = "second owns its transcript"; runtime.chat.submit(b)
        XCTAssertTrue(b.busy)
        try await eventually { !b.busy && b.turns.flatMap(\.items).contains { $0.text == "Local fixture reply: second owns its transcript" } }
        // Newer private servers publish the idle client's own thread before its first turn.
        XCTAssertNotNil(b.sessionID); XCTAssertNotEqual(a.sessionID, b.sessionID, "An idle process must not adopt another process's same-directory rollout")
        XCTAssertTrue(a.turns.isEmpty)
        workspace.selectTab(a.id); runtime.chat.chooseChat(true, session: a)
        a.draft = "first line\nsecond line"; runtime.chat.submit(a)
        XCTAssertTrue(a.busy)
        try await eventually { !a.busy && a.turns.flatMap(\.items).contains { $0.text == "Local fixture reply: first line\nsecond line" } }
        let savedID = try XCTUnwrap(a.sessionID), oldProcess = try XCTUnwrap(a.process)
        XCTAssertNotEqual(savedID, b.sessionID)
        XCTAssertEqual(a.turns.flatMap(\.items).filter { $0.kind == .user }.count, 1)
        runtime.chat.chooseChat(false, session: a)
        try await TestSupport.pause(for: .milliseconds(600))
        XCTAssertFalse(a.showChat, "Discovery polling must remember manual view choices")
        a.draft = "/quit"; runtime.chat.submit(a)
        try await eventually { !a.active && !oldProcess.alive }
        XCTAssertTrue(first.surface === originalSurface)
        let refused = try await XCTUnwrap(a.helper).refuses("must not reach shell", conversation: savedID)
        XCTAssertTrue(refused)
        XCTAssertFalse(a.turns.isEmpty)
        XCTAssertTrue(runtime.chat.canEnterChat(a), "Retained history remains readable after exit")
        // A second client or an automated shell command can launch a fresh
        // agent while this pane is displaying the retained conversation.
        runtime.chat.chooseChat(true, session: a)
        a.draft = "Draft from the retained conversation"
        let retainedDraftScope = a.drafts.scope
        let (_, replacement) = try await start()
        XCTAssertTrue(replacement === a)
        XCTAssertNotEqual(replacement.sessionID, savedID)
        XCTAssertTrue(replacement.showChat, "Replacing the agent must preserve the selected view; startup menus remain an explicit Terminal action")
        XCTAssertEqual(replacement.draft, "Draft from the retained conversation", "The draft follows the tab into the new conversation")
        XCTAssertNil(replacement.drafts.repository.buckets[retainedDraftScope], "None is left behind")
        let beforeResume = await requests()
        workspace.newTab()
        let (_, resumed) = try await start(resume: savedID)
        try await eventually { resumed.sessionID == savedID && !resumed.loadingHistory && !resumed.turns.isEmpty }
        let resumedRequests = await requests()
        XCTAssertEqual(resumedRequests, beforeResume, "Loading resumed history must not send a new model request")
        XCTAssertTrue(resumed.showChat)
        XCTAssertTrue(resumed.draft.isEmpty, "The draft stayed with the tab it was typed in")
        XCTAssertFalse(resumed.busy, "Historical starts/completions must leave a resumed idle conversation ready")
        XCTAssertTrue(resumed.turns.flatMap(\.items).contains { $0.text == "Local fixture reply: first line\nsecond line" })
        XCTAssertTrue(b.process?.alive == true)
        resumed.draft = "tool check"; runtime.chat.submit(resumed)
        try await eventually { !resumed.busy && resumed.turns.flatMap(\.items).contains { $0.kind == .tool && $0.output.contains("DISPATCH_LOCAL_TOOL_OK") } }
        XCTAssertEqual(resumed.sessionID, savedID)
        let got2 = await System.exists(state.appendingPathComponent("hooks.jsonl"))
        XCTAssertFalse(got2)
        passed = testRun?.failureCount == 0
    }

    private func eventually(file: StaticString = #filePath, line: UInt = #line, _ condition: () async throws -> Bool) async throws {
        try await TestSupport.eventually(timeout: .seconds(15), file: file, line: line,
                                         diagnostic: "Discovery condition timed out", condition)
    }

    /// The tabs of one host read one chat list between them (each used to hold its own subscription to it): eighteen
    /// shown terminals with no agent open the list once and no chat.
    func testShownTerminalsShareOneChatList() async throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        let runtime = TerminalRuntime.shared, controller = AppDelegate()
        let previousChat = runtime.chat
        runtime.chat = ChatCoordinator(enabled: true); runtime.workspace = controller.workspace
        runtime.start(preferences: Preferences())
        let workspace = controller.workspace
        workspace.onCloseTabs = { runtime.close($0) }; workspace.newSpace()
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1100, height: 740), styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false; controller.window = window
        window.contentView = NSHostingView(rootView: MainView(workspace: workspace, settings: controller.settings, controller: controller))
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { window.close(); window.contentView = nil; runtime.stop(); runtime.chat = previousChat } }
        for _ in 1..<18 { workspace.newTab() }
        let tabs = workspace.spaces.flatMap { $0.tabs }.map(\.id)
        XCTAssertEqual(tabs.count, 18)
        for id in tabs {
            workspace.selectTab(id)
            _ = runtime.chat.session(for: id)
            try await eventually { runtime.views[id].map { $0.surface != nil && !TerminalTestSupport.screen(terminal: $0).isEmpty } == true }
        }
        let opened = AppHelper.asked.withLock { $0 }.compactMap { asked -> Api.ChatKey? in
            guard case .chat(.open(let open)) = asked.command else { return nil }
            return open.key
        }
        XCTAssertEqual(opened.filter { if case .list = $0 { return true }; return false }.count, 1, "\(opened)")
        XCTAssertEqual(opened.count, 1, "\(opened)")
    }

    /// A terminal with no agent has no chat to open: it is not a stuck open, which is opened again and again.
    func testATerminalWithNoAgentIsNotAStuckOpen() async throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        // Longer than the case: only whether it is watched counts.
        (ChatRecovery.enabled, ChatRecovery.limits) = (true, .init(opening: 600, acknowledgement: 600, working: 600))
        defer { (ChatRecovery.enabled, ChatRecovery.limits) = (false, .init()) }
        let runtime = TerminalRuntime.shared, controller = AppDelegate()
        let previousChat = runtime.chat
        runtime.chat = ChatCoordinator(enabled: true); runtime.workspace = controller.workspace
        runtime.start(preferences: Preferences())
        let workspace = controller.workspace
        workspace.onCloseTabs = { runtime.close($0) }; workspace.newSpace()
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1100, height: 740), styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false; controller.window = window
        window.contentView = NSHostingView(rootView: MainView(workspace: workspace, settings: controller.settings, controller: controller))
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { window.close(); window.contentView = nil; runtime.stop(); runtime.chat = previousChat } }
        workspace.newTab()
        let tabs = workspace.spaces.flatMap { $0.tabs }.map(\.id)
        XCTAssertEqual(tabs.count, 2)
        for id in tabs {
            workspace.selectTab(id)
            let session = runtime.chat.session(for: id)
            try await eventually { session.helper != nil && session.watchdog.stalled != nil }
            try await eventually { session.helper?.unlisted == true }
            XCTAssertFalse(session.watchdog.isWatching(.opening))
            XCTAssertTrue(session.loadingHistory, "Still waiting for a chat: only the list tells it from a stuck open")
            XCTAssertFalse(session.discoveryBlocked, session.status ?? "")
        }
    }

    /// A host's chat list lives as long as one of its tabs does, whichever tab made it open: closing the first tab
    /// leaves it open for the second (that tab goes on finding its chat there), closing the last ends it.
    func testTheChatListLivesWithTheHostsLastTab() async throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        let runtime = TerminalRuntime.shared, controller = AppDelegate()
        let previousChat = runtime.chat
        runtime.chat = ChatCoordinator(enabled: true); runtime.workspace = controller.workspace
        runtime.start(preferences: Preferences())
        let workspace = controller.workspace
        workspace.onCloseTabs = { runtime.close($0) }; workspace.newSpace()
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1100, height: 740), styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false; controller.window = window
        window.contentView = NSHostingView(rootView: MainView(workspace: workspace, settings: controller.settings, controller: controller))
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { window.close(); window.contentView = nil; runtime.stop(); runtime.chat = previousChat } }
        workspace.newTab()
        let tabs = workspace.spaces.flatMap { $0.tabs }.map(\.id)
        XCTAssertEqual(tabs.count, 2)
        for id in tabs {
            workspace.selectTab(id)
            _ = runtime.chat.session(for: id)
            try await eventually { runtime.views[id].map { $0.surface != nil && !TerminalTestSupport.screen(terminal: $0).isEmpty } == true }
        }
        func lists() -> [UInt32] {
            AppHelper.asked.withLock { $0 }.compactMap { asked -> UInt32? in
                guard case .chat(.open(let open)) = asked.command, case .list = open.key else { return nil }
                return open.object
            }
        }
        func closed() -> [UInt32] {
            AppHelper.asked.withLock { $0 }.compactMap { asked -> UInt32? in
                guard case .chat(.close(let close)) = asked.command else { return nil }
                return close.object
            }
        }
        try await eventually { lists().count == 1 }
        let list = try XCTUnwrap(lists().first)
        controller.closeTab(tabs[0])
        try await eventually { workspace.spaces.flatMap { $0.tabs }.count == 1 }
        XCTAssertEqual(lists(), [list])
        XCTAssertFalse(closed().contains(list), "the second tab still reads it")
        controller.closeTab(tabs[1])
        try await eventually { closed().contains(list) }
        XCTAssertEqual(lists(), [list])
    }

    /// A host's chat list is opened again on the next local helper: the route's holder outlives the helper that ended
    /// (its tabs are still there), and the next tab that asks finds that list of an ended helper and opens one on the new
    /// helper, where its agent's chat is followed.
    func testTheChatListOpensAgainOnTheNextLocalHelper() async throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        let fixture = try await CodexEndpointFixture(prefix: "dispatch-list-restart-", delay: 0.05, hooks: false)
        var passed = false
        defer { await AppReplay.retire { await fixture.stop(removeState: passed) } }
        try await fixture.start(timeout: .seconds(15))
        let runtime = TerminalRuntime.shared, controller = AppDelegate()
        let previousChat = runtime.chat
        runtime.chat = ChatCoordinator(enabled: true); runtime.workspace = controller.workspace
        runtime.start(preferences: Preferences())
        let workspace = controller.workspace
        workspace.defaultDirectory = fixture.state.appendingPathComponent("work").path
        workspace.onCloseTabs = { runtime.close($0) }; workspace.newSpace()
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1100, height: 740), styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false; controller.window = window
        window.contentView = NSHostingView(rootView: MainView(workspace: workspace, settings: controller.settings, controller: controller))
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { window.close(); window.contentView = nil; runtime.stop(); runtime.chat = previousChat } }
        func start() async throws -> ChatSession {
            let id = try XCTUnwrap(workspace.activeTab?.id)
            try await eventually { runtime.views[id].map { $0.surface != nil && !TerminalTestSupport.screen(terminal: $0).isEmpty } == true }
            let terminal = try XCTUnwrap(runtime.views[id])
            TerminalTestSupport.send(CodexTestSupport.command(state: fixture.state, binary: fixture.binary), to: terminal)
            let session = runtime.chat.session(for: id)
            try await TestSupport.eventually(timeout: .seconds(15), diagnostic: "Codex discovery: \(session.status ?? "no status")\n\(TerminalTestSupport.screen(terminal: terminal))") {
                session.active && (try? session.helper?.linked())?.chat != nil
            }
            return session
        }
        func lists() -> [UInt32] {
            AppHelper.asked.withLock { $0 }.compactMap { asked -> UInt32? in
                guard asked.route == 0, case .chat(.open(let open)) = asked.command, case .list = open.key else { return nil }
                return open.object
            }
        }
        _ = try await start()
        let first = try XCTUnwrap(ChatLink.heldLists[0] ?? nil, "the local host's list")
        let opened = lists().count
        // The helper is this test host's child ("dispatch-helper local"): end exactly it, then wait for the next one.
        let before = try XCTUnwrap(runtime.helpers[.local])
        let pgrep = Process()
        pgrep.executableURL = URL(fileURLWithPath: "/usr/bin/pgrep")
        let host = System.process("identifier", "test host") { ProcessInfo.processInfo.processIdentifier }
        pgrep.arguments = ["-P", String(host), "-f", "dispatch-helper local"]
        let pids = String(decoding: try await System.run(pgrep).output, as: UTF8.self).split(separator: "\n").compactMap { Int32($0) }
        XCTAssertEqual(pids.count, 1, "One local helper runs: \(pids)")
        let got = await System.signal(try XCTUnwrap(pids.first), SIGKILL)
        XCTAssertEqual(got, 0)
        try await TestSupport.eventually(timeout: .seconds(10)) {
            runtime.helpers[.local].map { $0 !== before && !$0.backends.isEmpty } == true
        }
        workspace.newLocalSpace()
        let session = try await start()
        let second = try XCTUnwrap(ChatLink.heldLists[0] ?? nil, "the local host's list on the next helper")
        XCTAssertNotEqual(second.epoch, first.epoch)
        XCTAssertEqual(second.epoch, AppHelper.objects.epoch)
        XCTAssertEqual(lists().count, opened + 1, "one list on the next helper")
        XCTAssertEqual(Array(ChatLink.heldLists.keys), [0])
        XCTAssertTrue(session.active)
        passed = testRun?.failureCount == 0
    }

    /// An SSH host reconnected on a new route: its tmux tab comes back on that route, which gets a list of its own (the
    /// tab follows its agent's chat there again), and the ended route's holder goes with the route's last link.
    func testTheChatListOpensAgainOnAReconnectedHostsNewRoute() async throws {
        let fixture = try await CodexEndpointFixture(prefix: "dispatch-list-reconnect-", delay: 0.01, hooks: false)
        var passed = false
        defer { await AppReplay.retire { await fixture.stop(removeState: passed) } }
        try await fixture.start(timeout: .seconds(15))
        let runtime = TerminalRuntime.shared, previous = runtime.chat
        runtime.chat = ChatCoordinator(enabled: true)
        defer { AppReplay.retire { runtime.chat = previous } }
        let app = try await TmuxWalkthrough(autoClose: true, server: false, liquidGlass: false); defer { await AppReplay.retire { await app.close() } }
        let server = try await SSHTestServer(); defer { await AppReplay.retire { await server.stop() } }
        let origin = try XCTUnwrap(app.workspace.activeSurfaceID)
        _ = try await app.login(server, surface: origin)
        TerminalTestSupport.send(app.attachCommand(login: true), to: try XCTUnwrap(runtime.views[origin]))
        try await app.wait { app.workspace.current?.structured == true }
        let tab = try XCTUnwrap(app.workspace.activeTab?.id), id = try XCTUnwrap(app.workspace.activeSurfaceID)
        try await app.wait { runtime.views[id]?.surface != nil }
        let terminal = try XCTUnwrap(runtime.views[id])
        TerminalTestSupport.send(CodexTestSupport.command(state: fixture.state, binary: fixture.binary), to: terminal)
        let session = runtime.chat.session(for: id)
        func route() -> UInt64? { (try? session.helper?.linked()).flatMap { $0.chat == nil ? nil : $0.route } }
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: "\(session.status ?? "No agent")\n\(TerminalTestSupport.screen(terminal: terminal))") {
            session.active && session.remoteAgent != nil && route() != nil
        }
        let old = try XCTUnwrap(route())
        XCTAssertNotNil(ChatLink.heldLists[old] ?? nil, "the host's list")
        let host = try XCTUnwrap(app.workspace.hosts.terminals[tab]?.host)
        runtime.hosts.disconnect(host)
        try await app.wait { runtime.hosts.reconnect.state(for: tab) != nil }
        runtime.hosts.reconnect.reconnect(hostID: host, sourceSurfaceID: tab)
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: runtime.hosts.reconnect.state(for: tab)?.error ?? "Reconnect pending") {
            runtime.hosts.reconnect.state(for: tab) == nil
        }
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "route \(String(describing: route())), held \(ChatLink.heldLists.keys.sorted()), \(session.status ?? "No agent")") {
            session.active && session.remoteAgent != nil && route().map { $0 != old } == true
        }
        let new = try XCTUnwrap(route())
        let list = try XCTUnwrap(ChatLink.heldLists[new] ?? nil, "the new route's list")
        XCTAssertEqual(list.route, new)
        XCTAssertTrue(AppHelper.asked.withLock { $0 }.contains { asked in
            guard asked.route == new, case .chat(.open(let open)) = asked.command, case .list = open.key else { return false }
            return open.object == list.id
        })
        try await TestSupport.eventually(diagnostic: "held \(ChatLink.heldLists.keys.sorted())") { ChatLink.heldLists[old] == nil }
        passed = testRun?.failureCount == 0
    }
}
