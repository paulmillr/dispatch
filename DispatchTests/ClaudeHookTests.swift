import AppKit
import SwiftUI
import XCTest
@testable import DispatchApp

@MainActor
final class ClaudeHookTests: RecordedCase {

    // Claude's hook events reach the app as the claude harness's interactions (hooks.rs): id
    // "<conversation>:<tool_use_id>" (or the operation without a tool id), one approval question whose text is
    // the operation "<tool>\n<printable input>", or the AskUserQuestion questionnaire. Event validation, matching
    // against Claude's transcript and the hook reply are the harness's own tests; the app
    // owns the card, its turn, receipts and expiry.

    private func permission(_ conversation: String, call: String?, tool: String, input: [String: Any]) -> [String: Any] {
        let operation = tool + "\n" + TranscriptParser.printable(input)
        return ["id": conversation + ":" + (call ?? operation), "approval": true, "blocking": true, "questions": [[
            "id": "approval", "header": tool, "text": operation, "secret": false, "multiple": false, "custom": false,
            "options": ["Allow", "Deny", "Terminal"].map { ["id": $0, "label": $0] },
            "blocks": [["kind": "code", "language": "json", "text": operation]]]]]
    }

    /// The harness withdrew the interaction (answered elsewhere, expired, revoked).
    private func withdrawn(_ id: String) -> [String: Any] { ["id": id, "approval": true, "blocking": true, "questions": []] }

    private func deliver(_ interaction: [String: Any], to session: ChatSession, chat: ChatCoordinator) throws {
        let value = try JSONDecoder().decode(HelperChat.Interaction.self, from: JSONSerialization.data(withJSONObject: interaction))
        chat.receiveHelper(.interaction(value), session: session)
    }

    private func session(_ chat: ChatCoordinator, conversation: String) -> ChatSession {
        let session = chat.session(for: System.uuid())
        session.helper = HelperChat(terminal: 0); session.sessionID = conversation
        return session
    }

    func testLivePermissionDoesNotRequirePersistedToolButRejectsContradictions() throws {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        defer { AppReplay.retire { chat.stop() } }
        let conversation = System.uuid().uuidString, input: [String: Any] = ["file_path": "/work/test.txt"]
        let arguments = TranscriptParser.printable(input)
        let interaction = permission(conversation, call: "call", tool: "Edit", input: input)
        let tool = ChatItem(id: "tool-call", kind: .tool, text: arguments, title: "Edit")
        // Contradicting tools (completed, renamed, other arguments) are refused by the harness: no interaction.
        let cases: [(items: [ChatItem], awaiting: Bool, turn: String?)] = [
            ([], false, nil), ([ChatItem(id: "user", kind: .user, text: "Edit the file")], false, nil),
            ([tool], false, "turn"), ([tool], true, nil)
        ]
        for test in cases {
            let session = session(chat, conversation: conversation)
            session.activeTurnID = "turn"; session.awaitingPromptAck = test.awaiting
            session.turns = [ChatTurn(id: "turn", items: test.items)]
            // The harness names the acknowledged turn holding the matching tool, and the tool record it found.
            var interaction = interaction
            interaction["turn"] = test.turn
            interaction["record"] = test.items.contains { $0.id == tool.id } ? tool.id : nil
            try deliver(interaction, to: session, chat: chat)
            XCTAssertEqual(session.approvals.map { [$0.key, $0.operation, $0.turnID] }, [[conversation + ":call", "Edit\n" + arguments, test.turn]])
            XCTAssertEqual(session.approvals.map { [$0.item?.id, $0.item?.title, $0.item?.text] }, [[conversation + ":call", "Edit", arguments]])
            XCTAssertEqual(session.transcriptRows.compactMap(\.approval).map(\.id), session.approvals.map(\.id))
            XCTAssertEqual(session.turns.map { $0.items.map(\.id) }, [test.items.map(\.id)], "A hook must not invent transcript records")
            try deliver(interaction, to: session, chat: chat)
            XCTAssertEqual(session.approvals.count, 1, "A repeated request is the same card")
            try deliver(withdrawn(conversation + ":call"), to: session, chat: chat)
            session.approvals[0].resolve(.allow)
            XCTAssertEqual(session.approvals[0].decision, .expired)
            XCTAssertEqual(session.approvals[0].item?.text, arguments, "Receipts retain the exact requested input")
        }
    }

    func testLiveQuestionsAssociateOnlyWithTheAcknowledgedMatchingTool() throws {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        defer { AppReplay.retire { chat.stop() } }
        let conversation = System.uuid().uuidString
        let input: [String: Any] = ["questions": [["question": "Which example?", "header": "Example",
            "options": [["label": "Swift"], ["label": "Rust"]]]]]
        let interaction: [String: Any] = ["id": conversation + ":call", "record": "tool-call", "approval": false, "blocking": true, "questions": [[
            "id": "Which example?", "header": "Example", "text": "Which example?", "secret": false, "multiple": false, "custom": true,
            "options": [["id": "Swift", "label": "Swift"], ["id": "Rust", "label": "Rust"]]]]]
        let expected = ClaudeQuestions([.init(text: "Which example?", header: "Example", options: [
            .init(label: "Swift", description: "", preview: nil), .init(label: "Rust", description: "", preview: nil)], multiple: false,
            key: "Which example?")])
        let user = ChatItem(id: "user", kind: .user, text: "multiple questions please")
        let tool = ChatItem(id: "tool-call", kind: .tool, text: TranscriptParser.printable(input), title: "AskUserQuestion")
        for awaiting in [false, true] {
            for items in [[], [user], [user, tool]] {
                let session = session(chat, conversation: conversation)
                session.activeTurnID = "turn"; session.awaitingPromptAck = awaiting
                session.turns = [ChatTurn(id: "turn", items: items)]
                var interaction = interaction
                interaction["turn"] = !awaiting && items.count == 2 ? "turn" : nil
                try deliver(interaction, to: session, chat: chat)
                XCTAssertEqual(session.approvals.map(\.turnID), [!awaiting && items.count == 2 ? "turn" : nil])
                XCTAssertEqual(session.approvals.compactMap(\.questions), [expected])
                XCTAssertEqual(session.turns.map { $0.items.map(\.id) }, [items.map(\.id)])
                // Once the transcript reads the call, its card stays with that
                // turn instead of following every later turn.
                session.turns = [ChatTurn(id: "turn", items: [user, tool]),
                                 ChatTurn(id: "next", items: [ChatItem(id: "later", kind: .user, text: "later")])]
                let rows = session.transcriptRows.map { $0.approval != nil ? "approval" : $0.item?.id ?? $0.id }
                XCTAssertEqual(rows.suffix(2), ["approval", "later"], rows.description)
            }
        }
    }

    func testPermissionEventValidationAndRequestWithoutToolID() throws {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        defer { AppReplay.retire { chat.stop() } }
        let conversation = System.uuid().uuidString
        let session = session(chat, conversation: conversation)
        try deliver(permission(conversation, call: nil, tool: "Edit", input: ["file_path": "/work/test.txt"]), to: session, chat: chat)
        XCTAssertEqual(session.transcriptRows.compactMap(\.approval).map(\.turnID), [nil])
        // Without a call ID, a pending card stays last even beside an earlier identical call; once resolved, its
        // receipt follows the call's turn instead of sitting above the composer after every later turn.
        let call = { (id: String) in ChatItem(id: id, kind: .tool, text: TranscriptParser.printable(["file_path": "/work/test.txt"]), title: "Edit") }
        let rows = { session.transcriptRows.map { $0.approval != nil ? "approval" : $0.item?.id ?? $0.id } }
        session.turns = [ChatTurn(id: "earlier", items: [call("tool-earlier")])]
        XCTAssertEqual(rows().last, "approval")
        session.approvals[0].resolve(.deny)
        XCTAssertEqual(session.approvals[0].decision, .deny)
        session.turns += [ChatTurn(id: "turn", items: [ChatItem(id: "again", kind: .user, text: "again"), call("tool-call")]),
                          ChatTurn(id: "next", items: [ChatItem(id: "later", kind: .user, text: "later")])]
        XCTAssertEqual(rows().suffix(3), ["tool-call", "approval", "later"], rows().description)
        // The deny reply's shape and the rejected event variants (foreign session, subagent, other hook,
        // blank tool, non-object input, empty tool id) are tested with the claude harness.
    }

    // Installation (the old AgentHookSetup) is the claude harness's installation.install into the test home's
    // Claude settings; the app installs through HelperChat.setup, as setHelperIntegration does.

    private var config: URL { System.home.appendingPathComponent(".claude/settings.json") }

    /// Runs `body` on the test home's Claude settings, restoring the previous file and installation after.
    private func settings(_ body: () async throws -> Void) async throws {
        let fm = FileManager.default, previous = try? await System.read(config)
        try fm.createDirectory(at: config.deletingLastPathComponent(), withIntermediateDirectories: true)
        defer { if let previous { try? previous.write(to: config) } else { try? fm.removeItem(at: config) } }
        try await body()
    }

    @discardableResult
    private func install(_ enabled: Bool?) async throws -> HelperChat.Installation {
        let installation = try await HelperChat.setup(.local, key: "claude", enabled: enabled, terminal: nil)
        return try XCTUnwrap(installation)
    }

    /// The helper's own hook command, as it installs it.
    private func command() async throws -> String {
        try? FileManager.default.removeItem(at: config)
        try await install(true)
        let got = try await System.read(config)
        let root = try XCTUnwrap(JSONSerialization.jsonObject(with: got) as? NSDictionary)
        let command = try XCTUnwrap(root.value(forKeyPath: "hooks.PermissionRequest") as? [NSDictionary])
        return try XCTUnwrap((command.first?["hooks"] as? [NSDictionary])?.first?["command"] as? String)
    }

    func testLifecycleUpgradePreservesDecisionAndUnrelatedConfiguration() async throws {
        try await settings {
            let command = try await command()
            let original: [String: Any] = ["model": "custom", "hooks": ["PermissionRequest": [
                ["matcher": "Bash", "hooks": [["type": "command", "command": "other hook", "timeout": 7]]],
                ["hooks": [["type": "command", "command": command, "timeout": 60]]]
            ]]]
            try await System.write(JSONSerialization.data(withJSONObject: original), to: config)
            let audit = try await install(nil)
            XCTAssertEqual(audit.installed, false, "An approval-only installation must be explicitly reinstalled")
            try await install(true)
            let got2 = try await System.read(config)
            let root = try XCTUnwrap(JSONSerialization.jsonObject(with: got2) as? [String: Any])
            let hooks = try XCTUnwrap(root["hooks"] as? [String: [[String: Any]]])
            XCTAssertEqual(Set(hooks.keys), ["PermissionRequest", "PreToolUse", "SessionStart", "SessionEnd",
                                           "UserPromptSubmit", "PostToolUse", "SubagentStart", "SubagentStop", "Stop"])
            let once = try await System.read(config)
            try await install(true)
            let got3 = try await System.read(config)
            XCTAssertEqual(got3, once)
            try await install(false)
            let expected: [String: Any] = ["model": "custom", "hooks": ["PermissionRequest": [
                ["matcher": "Bash", "hooks": [["type": "command", "command": "other hook", "timeout": 7]]]
            ]]]
            let got4 = try await System.read(config)
            XCTAssertEqual(try JSONSerialization.jsonObject(with: got4) as? NSDictionary, expected as NSDictionary)
        }
    }

    func testSettingsPreserveHandlersPermissionsAndTrust() async throws {
        try await settings {
            _ = try await command()
            let original = Data(#"{"model":"mine","permissions":{"deny":["Read(secret)"]},"hooks":{"PermissionRequest":[{"matcher":"Bash","hooks":[{"type":"command","command":"echo mine","timeout":7}]}]}}"#.utf8)
            try await System.write(original, to: config)
            let trust = System.home.appendingPathComponent(".claude.json"), previousTrust = try? await System.read(trust)
            defer { if let previousTrust { try? previousTrust.write(to: trust) } else { try? FileManager.default.removeItem(at: trust) } }
            let trustData = Data(#"{"projects":{"mine":{"hasTrustDialogAccepted":false}}}"#.utf8)
            try await System.write(trustData, to: trust)
            try await install(true)
            let audit = try await install(nil)
            XCTAssertEqual(audit.installed, true)
            let got5 = try await System.read(config)
            let root = try XCTUnwrap(JSONSerialization.jsonObject(with: got5) as? NSDictionary)
            let questions = try XCTUnwrap(root.value(forKeyPath: "hooks.PreToolUse") as? [NSDictionary])
            XCTAssertEqual(questions.first?["matcher"] as? String, "AskUserQuestion", "Questions are installed too")
            let installed = try await System.read(config)
            try await install(true)
            let got6 = try await System.read(config)
            XCTAssertEqual(got6, installed)
            try await install(false)
            let removed = try await install(nil)
            XCTAssertEqual(removed.installed, false)
            let got7 = try await System.read(config)
            XCTAssertEqual(try JSONSerialization.jsonObject(with: got7) as? NSDictionary,
                           try JSONSerialization.jsonObject(with: original) as? NSDictionary)
            let got8 = try await System.read(trust)
            XCTAssertEqual(got8, trustData)
            let malformed = Data(#"{"hooks":[]}"#.utf8)
            try await System.write(malformed, to: config)
            do { try await install(true); XCTFail("Malformed settings must not be repaired") } catch {}
            let got9 = try await System.read(config)
            XCTAssertEqual(got9, malformed)
        }
    }

    func testApprovalOnlyHooksNeedAnExplicitInstall() async throws {
        try await settings {
            let command = try await command()
            let legacy: [String: Any] = ["hooks": ["PermissionRequest": [["hooks": [["type": "command", "command": command, "timeout": 60]]]]]]
            try await System.write(JSONSerialization.data(withJSONObject: legacy), to: config)
            let audit = try await install(nil)
            XCTAssertEqual(audit.installed, false)
            try await install(true)
            let got10 = try await System.read(config)
            let root = try XCTUnwrap(JSONSerialization.jsonObject(with: got10) as? [String: Any])
            let hooks = try XCTUnwrap(root["hooks"] as? [String: [[String: Any]]])
            XCTAssertEqual(hooks["PreToolUse"]?.first?["matcher"] as? String, "AskUserQuestion")
        }
    }

    /// An approval-only installation is incomplete and requires an explicit install to add current hooks.
    /// A complete installation is never rewritten, so a reformatted file
    /// audits without an edit and launches leave it alone.
    func testExplicitInstallReplacesIncompleteHooksAndLeavesCompleteInstallations() async throws {
        try await settings {
            let command = try await command()
            let legacy: [String: Any] = ["hooks": ["PermissionRequest": [["hooks": [["type": "command", "command": command, "timeout": 60]]]]]]
            try await System.write(JSONSerialization.data(withJSONObject: legacy), to: config)
            let audit = try await install(nil)
            XCTAssertEqual(audit.installed, false)
            XCTAssertTrue(audit.edits.contains { $0.before != $0.after }, "The audit shows the upgrade")
            let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
            chat.loadLaunches()
            await chat.integrationChanges?.value
            let unchanged = try await System.read(config)
            XCTAssertEqual(try JSONSerialization.jsonObject(with: unchanged) as? NSDictionary, legacy as NSDictionary)
            try await install(true)
            let config = config
            try await TestSupport.eventually(timeout: .seconds(10)) {
                let root = try? JSONSerialization.jsonObject(with: await System.read(config)) as? NSDictionary
                return root?.value(forKeyPath: "hooks.SubagentStop") != nil
            }
            await chat.integrationChanges?.value
            let got11 = try await System.read(config)
            let root = try XCTUnwrap(JSONSerialization.jsonObject(with: got11) as? [String: Any])
            let hooks = try XCTUnwrap(root["hooks"] as? [String: [[String: Any]]])
            XCTAssertEqual(Set(hooks.keys), ["PermissionRequest", "PreToolUse", "SessionStart", "SessionEnd",
                                           "UserPromptSubmit", "PostToolUse", "SubagentStart", "SubagentStop", "Stop"])
            XCTAssertEqual(hooks["PermissionRequest"]?.count, 1, "The upgrade keeps one approval hook")
            // Reformatted (as Claude Code rewrites its settings): still complete, so nothing is rewritten.
            let reformatted = try JSONSerialization.data(withJSONObject: root, options: [.prettyPrinted])
            try await System.write(reformatted, to: config)
            let complete = try await install(nil)
            XCTAssertEqual(complete.installed, true)
            XCTAssertFalse(complete.edits.contains { $0.before != $0.after }, "A complete installation audits without an edit")
            let installed = try await install(true)
            XCTAssertFalse(installed.restart)
            let got12 = try await System.read(config)
            XCTAssertEqual(got12, reformatted)
        }
    }

    func testRealLocalClaudeAllowsDeniesAndRevokesApproval() async throws {
        let restore = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restore() } }
        try DesktopTestSupport.requireUnlocked()
        let fm = FileManager.default
        let claude = try XCTUnwrap([TestSupport.tool("claude")].first { fm.isExecutableFile(atPath: $0) })
        let state = System.temporary.appendingPathComponent("dispatch-claude-approval-" + System.uuid().uuidString)
        let script = CodexTestSupport.root.appendingPathComponent("scripts/claude_fixture.py").path
        let server = Process(); server.executableURL = URL(fileURLWithPath: "/usr/bin/python3")
        server.arguments = [script, "serve", "--state", state.path, "--delay", "0.01"]
        server.standardOutput = FileHandle.nullDevice; server.standardError = FileHandle.nullDevice
        let child = try await System.Child(server)
        defer { await AppReplay.retire {
            await child.stop()
            print("Claude approval fixture: " + state.path)
        } }
        try await TestSupport.eventually { await System.exists(state.appendingPathComponent("endpoint.json")) }
        let runtime = TerminalRuntime.shared, controller = AppDelegate(), previousChat = runtime.chat
        runtime.chat = ChatCoordinator(enabled: true)
        try await TestSupport.integrations(["claude"], enabled: true, chat: runtime.chat)
        let chat = runtime.chat
        // Turned off within the test (revocation, awaited); the fallback only runs when the test stops earlier.
        // An unawaited turn-off would still be writing the settings the next test installs into.
        var revokedIntegration = false
        defer { AppReplay.retire { if !revokedIntegration { chat.setHelperIntegration("claude", enabled: false) } } }
        runtime.workspace = controller.workspace; runtime.start(preferences: Preferences())
        let workspace = controller.workspace
        workspace.defaultDirectory = state.appendingPathComponent("work").path
        workspace.onCloseTabs = { runtime.close($0) }; workspace.newSpace()
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1180, height: 740), styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false; controller.window = window
        window.contentView = NSHostingView(rootView: MainView(workspace: workspace, settings: controller.settings, controller: controller))
        NSApp.activate(ignoringOtherApps: true); window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { window.close(); window.contentView = nil; runtime.stop(); runtime.chat = previousChat } }
        let id = workspace.activeTab!.id
        try await TestSupport.eventually { runtime.views[id]?.surface != nil }
        let terminal = try XCTUnwrap(runtime.views[id]), session = runtime.chat.session(for: id)
        defer { AppReplay.retire { print("Claude approval final state: \(session.status ?? "none") / \(session.submissionFailure ?? "none")\n\(terminal.agentMenuScreen)") } }
        session.manualViewChoice = true
        // Claude reads the configuration the helper installed its integration into (the test home's).
        try await TestSupport.trustClaudeWorkspace(state.appendingPathComponent("work"), config: System.home.appendingPathComponent(".claude"))
        TerminalTestSupport.send(["python3", script, "launch", "--state", state.path, "--claude", claude, "--integration", "--hooks",
            "--config", System.home.appendingPathComponent(".claude").path].map(ShellQuoting.quote).joined(separator: " "), to: terminal)
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: terminal.agentMenuScreen) {
            session.active && session.agentID == "claude" && !session.loadingHistory && !session.busy && terminal.agentMenuScreen.contains("for shortcuts")
        }
        runtime.chat.chooseChat(true, session: session)
        // Events a real, owned process cannot route (a foreign conversation, a subagent request, an event that
        // would change transcript identity) and a hook for a tool Claude never ran are refused or carried by the
        // claude harness (its hook socket checks the sender); injecting them is the harness's test.
        runtime.chat.chooseChat(true, session: session)
        let marker = state.appendingPathComponent("work/dispatch-approval-marker")
        for decision in [PendingApproval.Decision.deny, .allow] {
            session.draft = "permission tool " + decision.rawValue
            runtime.chat.submit(session)
            XCTAssertNotNil(session.optimisticPrompt, session.submissionFailure ?? "First prompt was not submitted")
            try await TestSupport.eventually(timeout: .seconds(15), diagnostic: "Claude permission: \(terminal.agentMenuScreen)") {
                session.approvals.contains(where: \.pending)
            }
            let approval = try XCTUnwrap(session.approvals.last(where: \.pending))
            XCTAssertTrue(approval.operation.contains("dispatch-approval-marker"))
            // The live hook may arrive before Claude persists its tool.
            if let turn = approval.turnID {
                XCTAssertEqual(turn, session.turns.last(where: { $0.items.contains { $0.kind == .user && $0.text == "permission tool " + decision.rawValue } })?.id)
            }
            let got13 = await System.exists(marker)
            XCTAssertFalse(got13)
            if decision == .deny {
                var visible = false
                for _ in 0..<12 where !visible {
                    try await Task.sleep(for: .milliseconds(100))
                    let snapshot = try await PresentationTestSupport.capture(window)
                    if try snapshot.text().contains("Allow Once") {
                        try PresentationTestSupport.save(snapshot.bitmap, named: "claude-permission", in: "claude-chat-audit")
                        visible = true
                    }
                }
                XCTAssertTrue(visible, "The actual approval card must be readable after its arrival animation")
            }
            approval.resolve(decision)
            let expected = decision == .allow ? "completed." : "denied or failed."
            try await TestSupport.eventually(timeout: .seconds(15), diagnostic: terminal.agentMenuScreen) {
                !session.busy && session.turns.flatMap(\.items).contains { $0.kind == .assistant && $0.text.contains("Tool result received: " + expected) }
            }
            let got14 = await System.exists(marker)
            XCTAssertEqual(got14, decision == .allow)
        }
        // Revoke an already-held request; its previous card cannot approve.
        try await System.remove(marker)
        session.draft = "permission tool revoke"; runtime.chat.submit(session)
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: terminal.agentMenuScreen) { session.approvals.contains(where: \.pending) }
        let revoked = try XCTUnwrap(session.approvals.last(where: \.pending))
        runtime.chat.setHelperIntegration("claude", enabled: false)
        XCTAssertFalse(revoked.pending); revoked.resolve(.allow)
        let got15 = await System.exists(marker)
        XCTAssertFalse(got15)
        try await TestSupport.eventually { runtime.chat.hookStatus("claude") == .off }
        revokedIntegration = true
        // The unanswered request returns to Claude's native permission UI.
        try await TestSupport.eventually(timeout: .seconds(10), diagnostic: terminal.agentMenuScreen) {
            session.terminalAttention != nil && ClaudeScreen.permission(terminal.agentMenuScreen)
        }
    }
}
