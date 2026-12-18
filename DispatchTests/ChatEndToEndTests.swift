import DispatchCore
import AppKit
import SwiftUI
import XCTest
import Term
@testable import DispatchApp

@MainActor
final class ChatEndToEndTests: RecordedCase {
    private var observedTerminal: TerminalView?
    func testOfflineDemoResumePublishesHistoryThroughInstalledCodexLauncher() async throws {
        try DesktopTestSupport.requireUnlocked()
        let installed = TestSupport.tool("codex")
        guard FileManager.default.isExecutableFile(atPath: installed) else { throw XCTSkip("Requires the installed Codex launcher") }
        let fixture = try await CodexEndpointFixture(prefix: "dispatch-offline-resume-", delay: 0.001, hooks: false)
        var passed = false
        defer { await AppReplay.retire { await fixture.stop(removeState: passed) } }
        let seed = Process()
        seed.executableURL = URL(fileURLWithPath: "/usr/bin/python3")
        seed.arguments = [CodexTestSupport.root.appendingPathComponent("scripts/seed-codex-history.py").path,
                          "--state", fixture.state.path, "--turns", "3", "--paragraphs", "2", "--codex", fixture.binary]
        seed.standardError = FileHandle.nullDevice
        let got = try await System.run(seed)
        XCTAssertEqual(got.status, 0)
        let got2 = try await System.read(fixture.state.appendingPathComponent("history.json"))
        let metadata = try XCTUnwrap(JSONSerialization.jsonObject(with: got2) as? [String: Any])
        let conversation = try XCTUnwrap(metadata["session_id"] as? String)
        try await fixture.start(timeout: .seconds(10))
        let runtime = TerminalRuntime.shared, previous = runtime.chat
        runtime.chat = ChatCoordinator(enabled: true)
        defer { AppReplay.retire { runtime.chat = previous } }
        let app = try await TmuxWalkthrough(autoClose: true)
        defer { await AppReplay.retire { await app.close() } }
        let id = try XCTUnwrap(app.workspace.activeSurfaceID)
        try await app.wait { runtime.views[id]?.surface != nil }
        let terminal = try XCTUnwrap(runtime.views[id]), session = runtime.chat.session(for: id)
        defer { AppReplay.retire {
            if !passed {
                print("Offline resume: \(session.sessionID ?? "none") / \(session.status ?? "none") / binding=\(session.binding.map { String(describing: $0) } ?? "none")\n\(terminal.agentMenuScreen)")
            }
        } }
        let command = ["/usr/bin/python3", CodexTestSupport.root.appendingPathComponent("scripts/offline-codex-demo.py").path,
                       "resume", "--state", fixture.state.path, "--codex", installed].map(HerdrLaunch.quote).joined(separator: " ")
        TerminalTestSupport.send("env PATH=\(TestSupport.path):/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin " + command, to: terminal)
        try await TestSupport.eventually(timeout: .seconds(15)) { session.active && AgentModelMenu.containsModel(terminal.agentMenuScreen, slug: "dispatch-fixture", name: "Dispatch fixture") }
        runtime.chat.chooseChat(true, session: session)
        try await TestSupport.eventually(timeout: .seconds(15), diagnostic: "Offline resume must publish existing history without a new prompt") {
            session.sessionID == conversation && session.turns.flatMap(\.items).contains {
                $0.kind == .assistant && $0.text.contains("Local fixture reply: history message 2")
            }
        }
        XCTAssertNil(session.status)
        XCTAssertTrue(session.showChat)
        passed = true
    }

    func testAntigravityChatSendsAndApprovesThroughTerminal() async throws {
        try DesktopTestSupport.requireUnlocked()
        let binary = TestSupport.tool("agy")
        let script = System.checkout.appendingPathComponent("scripts/agy_fixture.py").path
        let state = System.temporary.appendingPathComponent("agy-\(System.uuid().uuidString)")
        let fixture = Process()
        fixture.executableURL = URL(fileURLWithPath: "/usr/bin/python3")
        fixture.arguments = [script, "serve", "--state", state.path, "--delay", "0.01"]
        fixture.standardOutput = FileHandle.nullDevice
        let child = try await System.Child(fixture)
        defer { await AppReplay.retire {
            await child.stop()
            try? await System.remove(state)
        } }
        try await TestSupport.eventually { await System.exists(state.appendingPathComponent("endpoint.json")) }

        let runtime = TerminalRuntime.shared, previous = runtime.chat
        runtime.chat = ChatCoordinator(enabled: true)
        defer { AppReplay.retire { runtime.chat = previous } }
        let app = try await TmuxWalkthrough(server: false)
        defer { await AppReplay.retire { await app.close() } }
        let id = try XCTUnwrap(app.workspace.activeSurfaceID)
        try await app.wait { runtime.views[id]?.surface != nil }
        let terminal = try XCTUnwrap(runtime.views[id]), session = runtime.chat.session(for: id)
        let command = ["/usr/bin/python3", script, "launch", "--state", state.path, "--agy", binary]
        TerminalTestSupport.send(command.map(HerdrLaunch.quote).joined(separator: " "), to: terminal)
        func diagnostic() -> String {
            "\(session.status ?? "no status") / \(session.submissionFailure ?? "no failure")\n\(terminal.agentMenuScreen)"
        }
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            session.active && session.agentID == "agy" && terminal.agentMenuScreen.contains("? for shortcuts")
        }
        runtime.chat.chooseChat(true, session: session)
        session.draft = "hello from Dispatch"
        runtime.chat.sendFromComposer(session)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            !session.busy && session.turns.flatMap(\.items).contains {
                $0.kind == .assistant && $0.text == "Antigravity fixture reply: hello from Dispatch"
            }
        }
        // agy shows a paste this large as "[Pasted text #1 +16 lines]" in its prompt, and Return sends the text.
        let paste = (1...16).map { "pasted row \($0)" }.joined(separator: "\n")
        session.draft = paste
        runtime.chat.sendFromComposer(session)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            !session.busy && session.turns.flatMap(\.items).contains {
                $0.kind == .assistant && $0.text.hasPrefix("Antigravity fixture reply: pasted row 1\n") && $0.text.hasSuffix("pasted row 16")
            }
        }
        XCTAssertTrue(session.turns.flatMap(\.items).contains { $0.kind == .user && $0.text == paste }, diagnostic())
        // An attached file goes as its stored path after the text (the text fallback: agy reads it with its own tools).
        let note = state.appendingPathComponent("notes.txt")
        try await System.write(Data("fixture notes\n".utf8), to: note)
        runtime.chat.attach([.file(note)], to: session)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            session.draftUploads.isEmpty && session.drafts.current.attachments.map(\.name) == ["notes.txt"]
        }
        session.draft = "read the notes"
        runtime.chat.sendFromComposer(session)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            !session.busy && session.turns.flatMap(\.items).contains {
                $0.kind == .assistant && $0.text.hasPrefix("Antigravity fixture reply: read the notes\n\n") && $0.text.contains("/notes.txt")
            }
        }
        XCTAssertNil(session.submissionFailure, diagnostic())
        runtime.chat.openModelPicker(session, column: .model)
        let picker = try XCTUnwrap(session.modelPicker)
        try await TestSupport.eventually(diagnostic: diagnostic()) { !picker.loading }
        XCTAssertNil(picker.error, diagnostic())
        let neon = try XCTUnwrap(picker.models.first { picker.displayName($0) == "neon 4" }, diagnostic())
        XCTAssertEqual(neon.name, "Gemini 4 Neon")
        picker.selectModel(neon.name)
        try await TestSupport.eventually(diagnostic: diagnostic()) { !picker.loading }
        XCTAssertNil(picker.error, diagnostic())
        XCTAssertEqual(picker.efforts.map(\.name), ["low", "medium", "high", "xhigh"])
        XCTAssertTrue(terminal.agentMenuScreen.contains("Gemini 3.1 Pro · low"), "Browsing must leave the model unchanged")
        picker.selectEffort(try XCTUnwrap(picker.efforts.first { $0.name == "high" }))
        try await TestSupport.eventually(diagnostic: diagnostic()) {
            session.modelPicker == nil && session.model == neon.name && session.effort == "high"
                && terminal.agentMenuScreen.contains("Gemini 4 Neon · high")
        }
        XCTAssertEqual(ChatModelControls.label(for: session.model), "neon 4")
        session.draft = "tool please"
        runtime.chat.sendFromComposer(session)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            session.approvals.contains { $0.pending }
        }
        let card = try XCTUnwrap(session.approvals.first { $0.pending })
        XCTAssertTrue(card.operation.contains("echo fixture-tool-ran"))
        card.resolve(.allow)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            !session.busy && session.turns.flatMap(\.items).contains {
                $0.kind == .assistant && $0.text == "The tool finished."
            }
        }
        XCTAssertTrue(session.showChat)

        // /fork moves the presence lock before the new transcript exists.
        let original = try XCTUnwrap(session.sessionID)
        runtime.chat.chooseChat(false, session: session)
        terminal.surface?.text("/fork")
        try await TestSupport.eventually(diagnostic: diagnostic()) { terminal.agentMenuScreen.contains("/fork") }
        key(36, "\r", terminal)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            session.active && session.sessionID.map { !$0.isEmpty && $0 != original } == true
        }
        runtime.chat.chooseChat(true, session: session)
        session.draft = "after fork"
        runtime.chat.sendFromComposer(session)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            !session.busy && session.turns.flatMap(\.items).contains { $0.text == "Antigravity fixture reply: after fork" }
        }

        // A second process can open the original history before sending anything.
        app.workspace.newTab()
        let resumedID = try XCTUnwrap(app.workspace.activeSurfaceID)
        try await app.wait { runtime.views[resumedID]?.surface != nil }
        let second = try XCTUnwrap(runtime.views[resumedID])
        let resumed = runtime.chat.session(for: resumedID)
        TerminalTestSupport.send((command + ["--", "--resume", original]).map(HerdrLaunch.quote).joined(separator: " "), to: second)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: second.agentMenuScreen) {
            resumed.active && resumed.sessionID == original
        }
        runtime.chat.chooseChat(true, session: resumed)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: second.agentMenuScreen) {
            resumed.turns.flatMap(\.items).contains { $0.text == "Antigravity fixture reply: hello from Dispatch" }
        }
        XCTAssertFalse(resumed.turns.flatMap(\.items).contains { $0.text == "after fork" })
    }

    func testRealCodexLocalEndpointThroughShippingBridgeAndTerminalComposer() async throws {
        try await shippingBridgeWalkthrough()
    }

    func testRepeatedCodeModeApprovalsStayInChat() async throws {
        try await shippingBridgeWalkthrough(codeModeApprovals: true)
    }

    /// No PermissionRequest hook reaches Dispatch (hooks off or untrusted): Codex asks in its own TUI, and Chat says
    /// so instead of showing nothing. Approving in Terminal finishes the turn and Chat works again.
    func testCodexApprovalWithoutHooksPointsToTerminal() async throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        let fixture = try await CodexEndpointFixture(prefix: "dispatch-e2e-", delay: 0.005, hooks: false)
        var passed = false
        defer { await AppReplay.retire { await fixture.stop(removeState: passed) } }
        try await fixture.start(timeout: .seconds(10))
        let runtime = TerminalRuntime.shared, controller = AppDelegate()
        let previousChat = runtime.chat
        runtime.chat = ChatCoordinator(enabled: true)
        runtime.workspace = controller.workspace
        runtime.start(preferences: Preferences())
        let workspace = controller.workspace
        workspace.defaultDirectory = fixture.state.appendingPathComponent("work").path
        workspace.onCloseTabs = { runtime.close($0) }; workspace.newSpace()
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1180, height: 740), styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false; controller.window = window
        window.contentView = NSHostingView(rootView: MainView(workspace: workspace, settings: controller.settings, controller: controller))
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { window.close(); window.contentView = nil; runtime.stop(); runtime.chat = previousChat; observedTerminal = nil } }
        let id = workspace.activeTab!.id
        try await eventually { runtime.views[id]?.surface != nil }
        let terminal = runtime.views[id]!
        observedTerminal = terminal
        TerminalTestSupport.send(CodexTestSupport.command(state: fixture.state, binary: fixture.binary), to: terminal)
        try await eventually { AgentModelMenu.containsModel(self.screen(terminal), slug: "dispatch-fixture default", name: "Dispatch fixture default") }
        try await Task.sleep(for: .milliseconds(250))
        terminal.surface?.text("initial local turn"); key(36, "\r", terminal)
        let session = runtime.chat.session(for: id)
        try await eventually { session.active && session.showChat && session.sessionID != nil }
        try await eventually { !session.busy && session.turns.flatMap(\.items).contains { $0.text == "Local fixture reply: initial local turn" } }
        session.draft = "approval allow"
        runtime.chat.sendFromComposer(session)
        let attention = "Codex needs approval in Terminal."
        try await TestSupport.eventually(timeout: .seconds(10), diagnostic: "status=\(session.status ?? "none")\n\(screen(terminal))") {
            session.terminalAttention == attention
        }
        XCTAssertEqual(session.status, attention)
        XCTAssertTrue(session.approvals.isEmpty, "Without its hook, Chat holds no card it could answer")
        runtime.chat.chooseChat(false, session: session)
        try await eventually { self.screen(terminal).contains("Would you like to run") }
        key(16, "y", terminal)
        try await eventually { !session.busy }
        runtime.chat.chooseChat(true, session: session)
        XCTAssertNil(session.terminalAttention)
        session.draft = "back in chat"
        runtime.chat.sendFromComposer(session)
        try await eventually { !session.busy && session.turns.flatMap(\.items).contains { $0.text == "Local fixture reply: back in chat" } }
        XCTAssertNil(session.terminalAttention, "The finished approval must not block Chat again")
        passed = true
    }

    private func shippingBridgeWalkthrough(codeModeApprovals: Bool = false) async throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        let fixture = try await CodexEndpointFixture(prefix: "dispatch-e2e-", delay: 0.005)
        let state = fixture.state
        var passed = false
        defer { await AppReplay.retire { await fixture.stop(removeState: passed) } }
        try await fixture.start(timeout: .seconds(10))
        if codeModeApprovals {
            let catalog = state.appendingPathComponent("models.json")
            let model: [String: Any] = ["slug": "dispatch-fixture", "tool_mode": "code_mode_only", "base_instructions": "You are an offline test fixture.",
                "display_name": "Dispatch fixture", "supported_reasoning_levels": [["effort": "medium", "description": "Fixture"]],
                "shell_type": "unified_exec", "visibility": "list", "supported_in_api": true, "priority": 1,
                "support_verbosity": false, "truncation_policy": ["mode": "bytes", "limit": 10000], "experimental_supported_tools": []]
            try await System.write(JSONSerialization.data(withJSONObject: ["models": [model]]), to: catalog)
            let config = state.appendingPathComponent("codex-home/config.toml")
            let encoder = JSONEncoder(); encoder.outputFormatting = .withoutEscapingSlashes
            let setting = String(decoding: try encoder.encode(catalog.path), as: UTF8.self)
            try await System.write(Data(("model_catalog_json = " + setting + "\n" + String(decoding: try await System.read(config), as: UTF8.self)).utf8), to: config)
        }
        let runtime = TerminalRuntime.shared, controller = AppDelegate()
        let previousChat = runtime.chat
        runtime.chat = ChatCoordinator(enabled: true)
        runtime.workspace = controller.workspace
        runtime.start(preferences: Preferences())
        let workspace = controller.workspace
        workspace.defaultDirectory = state.appendingPathComponent("work").path
        workspace.onCloseTabs = { runtime.close($0) }; workspace.newSpace()
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1180, height: 740), styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false; controller.window = window
        window.contentView = NSHostingView(rootView: MainView(workspace: workspace, settings: controller.settings, controller: controller))
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { window.close(); window.contentView = nil; runtime.stop(); runtime.chat = previousChat; observedTerminal = nil } }
        let id = workspace.activeTab!.id
        try await eventually { runtime.views[id]?.surface != nil }
        let terminal = runtime.views[id]!
        observedTerminal = terminal
        let surface = terminal.surface
        let launch = CodexTestSupport.command(state: state, binary: fixture.binary)
        TerminalTestSupport.send(launch, to: terminal)
        try await eventually { self.screen(terminal).contains("Hooks need review") }
        try await Task.sleep(for: .milliseconds(250))
        key(36, "\r", terminal)
        try await eventually { self.screen(terminal).contains("trust all") }
        try await Task.sleep(for: .milliseconds(250))
        key(17, "t", terminal)
        try await eventually { ["Press enter to view hooks", "enter details"].contains { self.screen(terminal).contains($0) } }
        try await eventually {
            let config = try? String(decoding: try await System.read(state.appendingPathComponent("codex-home/config.toml")), as: UTF8.self)
            return (config?.components(separatedBy: "trusted_hash").count ?? 0) == 4  // codex_fixture.py EVENTS: three hooks
        }
        key(53, "\u{1b}", terminal)
        // Hook trust applies to the next CLI launch; do not bypass or synthesize it.
        try await eventually { AgentModelMenu.containsModel(self.screen(terminal), slug: "dispatch-fixture default", name: "Dispatch fixture default") }
        // Trust-review dismissal can leave native composer input behind. Clear
        // this isolated fixture prompt before issuing the lifecycle command.
        key(32, "u", terminal, modifiers: .control)
        try await Task.sleep(for: .milliseconds(150))
        // Process identity is helper-owned (session.process); paste and submit like submitChat, through the visible terminal.
        try await eventually { runtime.chat.session(for: id).process != nil }
        let old = try XCTUnwrap(runtime.chat.session(for: id).process)
        terminal.surface?.text("/quit"); key(36, "\r", terminal)
        try await eventually { !old.alive }
        TerminalTestSupport.send(launch, to: terminal)
        try await eventually { AgentModelMenu.containsModel(self.screen(terminal), slug: "dispatch-fixture default", name: "Dispatch fixture default") }
        try await Task.sleep(for: .milliseconds(250))
        terminal.surface?.text("initial local turn"); key(36, "\r", terminal)
        let session = runtime.chat.session(for: id)
        try await eventually { session.active && session.showChat && session.sessionID != nil && session.version != nil }
        XCTAssertTrue(session.showChat)
        try await eventually { !session.busy && session.turns.flatMap(\.items).contains { $0.text == "Local fixture reply: initial local turn" } }
        NSApp.activate(ignoringOtherApps: true); window.makeKeyAndOrderFront(nil)
        try await eventually { window.isKeyWindow }
        // Crossfading never transfers ownership or drops a draft. Interrupt a
        // transition, then verify the real native first responder at each end.
        session.draft = "draft survives animation"
        runtime.chat.chooseChat(false, session: session)
        try await Task.sleep(for: .milliseconds(60))
        runtime.chat.chooseChat(true, session: session)
        try await Task.sleep(for: .milliseconds(400))
        XCTAssertTrue(window.firstResponder is NSTextView)
        XCTAssertEqual(session.draft, "draft survives animation")
        runtime.chat.chooseChat(false, session: session)
        try await Task.sleep(for: .milliseconds(400))
        XCTAssertTrue(window.firstResponder === terminal, "Expected terminal focus; got \(String(describing: window.firstResponder)), key=\(window.isKeyWindow), mounted=\(terminal.window === window)")
        XCTAssertTrue(terminal.surface === surface)
        runtime.chat.chooseChat(true, session: session)
        try await Task.sleep(for: .milliseconds(400))
        XCTAssertTrue(window.firstResponder is NSTextView)
        session.draft = "line one\nline two"
        runtime.chat.sendFromComposer(session)
        try await eventually { !session.busy && session.turns.contains { $0.items.contains { $0.kind == .assistant && $0.text.contains("Local fixture reply: line one\nline two") } } }
        XCTAssertEqual(session.draft, "")
        try await eventually { session.turns.flatMap(\.items).filter { $0.kind == .user }.count == 2 }
        if codeModeApprovals {
            session.draft = "DISPATCH_CODE_APPROVAL approval"
            runtime.chat.sendFromComposer(session)
            for count in 1...2 {
                try await TestSupport.eventually(timeout: .seconds(15), diagnostic: "Missing code-mode approval \(count)\n\(self.screen(terminal))") {
                    session.approvals.count == count && session.approvals.last?.pending == true
                }
                let card = try XCTUnwrap(session.approvals.last)
                XCTAssertTrue(card.operation.contains("DISPATCH_LOCAL_TOOL_OK"))
                XCTAssertTrue(session.transcriptRows.contains { $0.approval === card })
                XCTAssertTrue(session.showChat)
                if count == 2 {
                    XCTAssertEqual(card.operation, session.approvals[0].operation)
                    XCTAssertEqual(card.turnID, session.approvals[0].turnID)
                    XCTAssertEqual(card.key, session.approvals[0].key, "Identical hook metadata must still receive separate decisions")
                    try await Task.sleep(for: .milliseconds(350))
                    let visible = try await PresentationTestSupport.capture(window, named: "repeated-code-mode-approval", in: "chat-validation").text()
                    XCTAssertTrue(visible.contains("Allow Once"), visible)
                }
                card.resolve(.allow)
            }
            try await eventually { !session.busy }
            XCTAssertTrue(session.approvals.allSatisfy { $0.decision == .allow })
            let hooks = try String(decoding: try await System.read(state.appendingPathComponent("hooks.jsonl")), as: UTF8.self)
                .split(separator: "\n").compactMap { try JSONSerialization.jsonObject(with: Data($0.utf8)) as? [String: Any] }
            XCTAssertEqual(hooks.filter { $0["hook_event_name"] as? String == "PermissionRequest" }.count, 2)
            passed = true
            return
        }
        for decision in [PendingApproval.Decision.allow, .deny, .terminal] {
            session.draft = "approval " + decision.rawValue
            runtime.chat.sendFromComposer(session)
            try await TestSupport.eventually(timeout: .seconds(10), diagnostic: "decision=\(decision.rawValue), chat=\(session.showChat), active=\(session.active), blocked=\(session.discoveryBlocked), status=\(session.status ?? "none"), approvals=\(session.approvals.map { String(describing: $0.decision) })\n\(self.screen(terminal))") { session.approvals.contains { $0.pending } }
            let card = session.approvals.last!
            if decision == .terminal {
                runtime.chat.chooseChat(false, session: session)
                try await eventually { self.screen(terminal).contains("Would you like to run") }
                key(16, "y", terminal)
            } else { card.resolve(decision) }
            try await eventually { !session.busy }
            XCTAssertFalse(card.pending)
            runtime.chat.chooseChat(true, session: session)
        }
        let originalPrompts = session.turns.flatMap(\.items).filter { $0.kind == .user }.map(\.text)
        session.draft = "patch source preview"
        runtime.chat.sendFromComposer(session)
        try await eventually { !session.busy && session.turns.flatMap(\.items).contains { $0.patch?.documents.isEmpty == false } }
        let patch = try XCTUnwrap(session.turns.flatMap(\.items).flatMap { $0.patch?.documents ?? [] }.first)
        XCTAssertEqual(patch.path, "dispatch-fixture.swift")
        XCTAssertTrue(patch.diff.contains("+let fixture = true"))
        let source = try await patch.source(in: workspace.activeTab!.directory)
        XCTAssertEqual(source, "let fixture = true\n")
        for prompt in originalPrompts {
            XCTAssertTrue(session.turns.flatMap(\.items).contains { $0.kind == .user && $0.text == prompt }, "Sending a later message must retain earlier turns")
        }
        let firstSessionID = session.sessionID
        session.draft = "formatting preview"
        runtime.chat.sendFromComposer(session)
        try await eventually { !session.busy && session.turns.flatMap(\.items).contains { $0.kind == .assistant && $0.text.contains("## Formatting preview") } }
        let failedTool = try XCTUnwrap(session.turns.flatMap(\.items).filter { $0.kind == .tool }.map(ToolPresentation.init).first { $0.exitCode == 7 })
        XCTAssertEqual(failedTool.title, "Shell")
        XCTAssertTrue(failedTool.failed)
        XCTAssertTrue(failedTool.completed)
        XCTAssertTrue(failedTool.input.contains("exit 7"))
        XCTAssertFalse(failedTool.input.contains("/bin/zsh"))
        XCTAssertEqual(failedTool.output, "Formatting fixture: intentional failure\n")
        workspace.newTab()
        let secondID = workspace.activeTab!.id
        try await eventually { runtime.views[secondID]?.surface != nil }
        let second = runtime.views[secondID]!
        TerminalTestSupport.send(launch, to: second)
        try await eventually { AgentModelMenu.containsModel(self.screen(second), slug: "dispatch-fixture default", name: "Dispatch fixture default") }
        try await Task.sleep(for: .milliseconds(250))
        second.surface?.text("initial second turn"); key(36, "\r", second)
        let secondSession = runtime.chat.session(for: secondID)
        try await eventually { secondSession.active && secondSession.version != nil }
        XCTAssertNotEqual(secondSession.sessionID, firstSessionID)
        try await eventually { !secondSession.busy && !secondSession.turns.isEmpty }
        secondSession.draft = "second terminal"
        runtime.chat.sendFromComposer(secondSession)
        try await eventually { !secondSession.busy && secondSession.turns.flatMap(\.items).contains { $0.text == "Local fixture reply: second terminal" } }
        XCTAssertFalse(session.turns.flatMap(\.items).contains { $0.text.contains("second terminal") })
        XCTAssertTrue(terminal.surface === surface)
        workspace.selectTab(id)
        session.draft = "/quit"; runtime.chat.sendFromComposer(session)
        try await eventually { !session.active }
        XCTAssertFalse(session.showChat, "Explicit /quit returns to the terminal")
        XCTAssertFalse(session.turns.isEmpty)
        runtime.chat.chooseChat(true, session: session)
        XCTAssertTrue(session.showChat, "An exited agent's retained transcript can be reopened")
        XCTAssertTrue(terminal.surface === surface)
        XCTAssertTrue(workspace.allTabIDs.contains(id))
        passed = testRun?.failureCount == 0
    }
    private func key(_ code: UInt16, _ text: String, _ terminal: TerminalView, modifiers: NSEvent.ModifierFlags = []) {
        TerminalTestSupport.key(code, text, terminal, modifiers: modifiers)
    }
    private func screen(_ terminal: TerminalView) -> String {
        TerminalTestSupport.screen(terminal: terminal)
    }
    private func eventually(file: StaticString = #filePath, line: UInt = #line, _ condition: () async throws -> Bool) async throws {
        try await TestSupport.eventually(timeout: .seconds(10), file: file, line: line,
                                         diagnostic: "Local Codex condition timed out: " + (observedTerminal.map(screen) ?? ""), condition)
    }
}
