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
                       "resume", "--state", fixture.state.path, "--codex", installed].map(ShellQuoting.quote).joined(separator: " ")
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

    /// Real Grok Build in a tab: Chat opens by itself, and sends, approves, asks, chooses a model and follows `/new`.
    func testGrokChatSendsAndApprovesThroughTerminal() async throws {
        try DesktopTestSupport.requireUnlocked()
        let binary = TestSupport.tool("grok")
        let script = System.checkout.appendingPathComponent("scripts/grok_fixture.py").path
        let state = System.temporary.appendingPathComponent("grok-\(System.uuid().uuidString)")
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
        let command = ["/usr/bin/python3", script, "launch", "--state", state.path, "--grok", binary]
        TerminalTestSupport.send(command.map(ShellQuoting.quote).joined(separator: " "), to: terminal)
        func diagnostic() -> String {
            "\(session.status ?? "no status") / \(session.submissionFailure ?? "no failure")\n\(terminal.agentMenuScreen)"
        }
        func replied(_ text: String) -> Bool {
            !session.busy && session.turns.flatMap(\.items).contains { $0.kind == .assistant && $0.text.contains(text) }
        }
        func send(_ text: String) {
            session.draft = text
            runtime.chat.sendFromComposer(session)
        }
        // Grok lists its conversation before the first message: Chat opens by itself.
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            session.active && session.agentID == "grok" && session.sessionID != nil && session.showChat && session.model == "Fixture One"
        }
        let first = try XCTUnwrap(session.sessionID)
        send("hello from Dispatch")
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { replied("Grok fixture reply: hello from Dispatch") }
        try await TestSupport.eventually(diagnostic: diagnostic()) { session.usage?.contextTokens == 180 && session.usage?.contextWindow == 200_000 }

        // What Grok offers as the next message is nobody's text: Chat does not take it for a draft.
        func prompt() -> String? { ClaudeModelMenu.grokComposerText(terminal.agentMenuScreen, offered: terminal.surface?.cursorSuggestion() ?? 0) }
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { terminal.agentMenuScreen.contains("❯ review the staged changes") }
        runtime.chat.chooseChat(false, session: session)
        XCTAssertEqual(prompt(), "")
        runtime.chat.chooseChat(true, session: session)
        runtime.chat.adoptTerminalTypeahead(session)
        XCTAssertNil(session.terminalPromptNotice)

        // Typed into Grok's prompt in Terminal: it moves to the Chat draft.
        runtime.chat.chooseChat(false, session: session)
        terminal.insertText("typed in Terminal", replacementRange: NSRange(location: NSNotFound, length: 0))
        try await TestSupport.eventually(diagnostic: diagnostic()) { prompt() == "typed in Terminal" }
        runtime.chat.chooseChat(true, session: session)
        runtime.chat.adoptTerminalTypeahead(session)
        try await TestSupport.eventually(diagnostic: "draft \(session.draft): \(diagnostic())") { session.draft == "typed in Terminal" }
        XCTAssertEqual(prompt(), "")
        XCTAssertNil(session.terminalPromptNotice)

        send("tool please")
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { session.approvals.contains { $0.pending } }
        let card = try XCTUnwrap(session.approvals.first { $0.pending })
        XCTAssertTrue(card.operation.contains("echo fixture-tool-ran"), card.operation)
        card.resolve(.allow)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { replied("The tool finished.") }

        // Its tools show as the other agents' do.
        for (prompt, approved) in [("write file", true), ("steps", false)] {
            let ended = session.turns.count
            send(prompt)
            if approved {
                try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { session.approvals.contains { $0.pending } }
                let edit = try XCTUnwrap(session.approvals.first { $0.pending })
                XCTAssertTrue(edit.sessionScope?.contains("for this session") == true, edit.sessionScope ?? "no session choice")
                edit.resolve(.allow, forSession: true)
            }
            try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "\(prompt): \(diagnostic())") {
                !session.busy && session.turns.count > ended && session.turns.last?.items.last?.text == "The tool finished."
            }
        }
        let steps = session.turns.flatMap(\.items).filter { $0.kind == .tool }.map(ToolPresentation.init)
        XCTAssertEqual(steps.map(\.title), ["Shell", "Patch", "Tasks"])
        XCTAssertEqual(steps[1].documents.map(\.diff), ["@@ Written content @@\n+Grok fixture file"])

        send("question please")
        func asked() -> PendingApproval? { session.approvals.last { $0.pending && $0.questions != nil } }
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { asked() != nil }
        let form = try XCTUnwrap(asked()), question = try XCTUnwrap(form.questions?.questions.first)
        XCTAssertEqual(question.options.map(\.label), ["Red", "Blue"])
        form.answer([question.id: "Blue"])
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { replied("\"Blue\"") }

        // The session's edits were allowed above: this one asks nothing.
        let edits = session.approvals.count
        send("edit file")
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            !session.busy && session.turns.last?.items.first?.text == "edit file" && session.turns.last?.items.last?.text == "The tool finished."
        }
        XCTAssertEqual(session.approvals.count, edits, "allowed for the session")

        // A plan shows in the conversation, with a question about it.
        send("make a plan")
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { asked() != nil }
        let plan = try XCTUnwrap(asked()), decision = try XCTUnwrap(plan.questions?.questions.first)
        XCTAssertEqual(decision.options.map(\.label), ["Build it", "Drop the plan"])
        try await TestSupport.eventually(diagnostic: diagnostic()) {
            session.collaborationMode == "plan" && session.turns.flatMap(\.items).contains { $0.kind == .assistant && $0.text.contains("# Harbour plan") }
        }
        plan.answer([decision.id: "Build it"])
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { replied("Your plan has been approved") && session.collaborationMode == nil }

        // A goal: its strip follows it, and Stop ends its work.
        send("/goal Tidy the notes with a sleepy tool")
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { session.approvals.contains { $0.pending } }
        XCTAssertEqual(session.goal?.objective, "Tidy the notes with a sleepy tool")
        XCTAssertEqual(session.goal?.status, "active")
        XCTAssertEqual(session.subagents.first?.name, "goal plan writer")
        session.approvals.first { $0.pending }?.resolve(.allow)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { session.approvals.contains { $0.pending && $0.operation.contains("sleep") } }
        session.approvals.first { $0.pending }?.resolve(.allow)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { terminal.agentMenuScreen.contains("Fixture command…") }
        runtime.chat.submitCommand(.goal("pause"), text: "/goal pause", session: session)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { !session.busy && session.goal?.status == "paused" && session.submissionID == nil }
        runtime.chat.submitCommand(.goal("clear"), text: "/goal clear", session: session)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { !session.busy && session.goal == nil && session.submissionID == nil }

        // No more questions, and Chat says so until /always-approve turns them on again.
        send("tool for good")
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { session.approvals.contains { $0.pending } }
        let last = try XCTUnwrap(session.approvals.first { $0.pending })
        XCTAssertNotNil(last.alwaysOption)
        last.resolveAlways()
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { !session.busy && session.collaborationMode == AlwaysApprove.id }
        let count = session.approvals.count, turns = session.turns.count
        send("tool unasked")
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            !session.busy && session.turns.count > turns && session.turns.last?.items.last?.text == "The tool finished."
        }
        XCTAssertEqual(session.approvals.count, count, "nothing was asked")
        send("/always-approve")
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { session.collaborationMode == nil }

        runtime.chat.openModelPicker(session, column: .model)
        let picker = try XCTUnwrap(session.modelPicker)
        try await TestSupport.eventually(diagnostic: diagnostic()) { !picker.loading }
        XCTAssertNil(picker.error, diagnostic())
        XCTAssertEqual(picker.models.map(\.name), ["Fixture One", "Fixture Two", "Fixture Deep"])
        picker.selectModel("Fixture Deep")
        try await TestSupport.eventually(diagnostic: diagnostic()) { !picker.loading }
        XCTAssertEqual(picker.efforts.map(\.name), ["low", "medium", "high"])
        picker.selectEffort(try XCTUnwrap(picker.efforts.first { $0.name == "high" }))
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            session.modelPicker == nil && session.model == "Fixture Deep" && session.effort == "high"
        }

        // Another conversation in the same Grok: Chat shows it, and sends to it alone.
        runtime.chat.chooseChat(false, session: session)
        terminal.surface?.text("/new")
        try await TestSupport.eventually(diagnostic: diagnostic()) { terminal.agentMenuScreen.contains("❯ /new") }
        key(36, "\r", terminal)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            session.active && session.sessionID.map { $0 != first } == true
        }
        runtime.chat.chooseChat(true, session: session)
        send("after new")
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { replied("Grok fixture reply: after new") }
        XCTAssertFalse(session.turns.flatMap(\.items).contains { $0.text.contains("hello from Dispatch") })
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
        TerminalTestSupport.send(command.map(ShellQuoting.quote).joined(separator: " "), to: terminal)
        func diagnostic() -> String {
            "\(session.status ?? "no status") / \(session.submissionFailure ?? "no failure")\n\(terminal.agentMenuScreen)"
        }
        // agy has no conversation before its first message; Chat opens by itself once its prompt shows.
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            session.active && session.agentID == "agy" && terminal.agentMenuScreen.contains("? for shortcuts") && session.showChat
        }
        XCTAssertNil(session.sessionID)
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
        // An attached file goes as its stored path after the text (the text fallback). A real file: the app reads it itself.
        let note = System.temporary.appendingPathComponent("\(state.lastPathComponent)-note/notes.txt"), folder = note.deletingLastPathComponent()
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true); defer { try? FileManager.default.removeItem(at: folder) }; try Data("fixture notes\n".utf8).write(to: note)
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

        // agy's own tools show as the other agents' do, not under their raw names: a written file and an edit as
        // patches with their diffs, a read by its file and lines, its steps checklist by the step under way.
        for (prompt, approved) in [("write file", true), ("read file", false), ("edit file", true), ("steps", false)] {
            let replies = session.turns.flatMap(\.items).filter { $0.kind == .assistant && $0.text == "The tool finished." }.count
            session.draft = prompt
            runtime.chat.sendFromComposer(session)
            if approved {
                try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { session.approvals.contains { $0.pending } }
                try XCTUnwrap(session.approvals.first { $0.pending }).resolve(.allow)
            }
            try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "\(prompt): \(diagnostic())") {
                !session.busy && session.turns.flatMap(\.items).filter { $0.kind == .assistant && $0.text == "The tool finished." }.count == replies + 1
            }
        }
        let steps = session.turns.flatMap(\.items).filter { $0.kind == .tool }.map(ToolPresentation.init).suffix(4)
        XCTAssertEqual(steps.map(\.title), ["Patch", "Read", "Patch", "Steps"])
        XCTAssertEqual(steps.map(\.summary), ["fixture-written.txt", "fixture-written.txt · line 1", "fixture-written.txt",
                                              "Write the summary · 1 of 3 done"])
        XCTAssertEqual(steps.map { $0.documents.map(\.diff) }, [["@@ Written content @@\n+Antigravity fixture file"], [],
                                                                ["@@ Replacement @@\n-fixture\n+edited"], []])
        XCTAssertTrue(steps.allSatisfy(\.completed))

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
        TerminalTestSupport.send((command + ["--", "--resume", original]).map(ShellQuoting.quote).joined(separator: " "), to: second)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: second.agentMenuScreen) {
            resumed.active && resumed.sessionID == original
        }
        runtime.chat.chooseChat(true, session: resumed)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: second.agentMenuScreen) {
            resumed.turns.flatMap(\.items).contains { $0.text == "Antigravity fixture reply: hello from Dispatch" }
        }
        XCTAssertFalse(resumed.turns.flatMap(\.items).contains { $0.text == "after fork" })
    }

    /// A new agy has no conversation before its first message. Chat opens by itself once agy's prompt shows, not
    /// before: in a folder agy does not trust yet it asks first, which only Terminal can answer. From then, before
    /// any message, Chat names the model agy's footer shows and its picker reads agy's menu.
    func testAntigravityOpensChatOnceItsPromptShows() async throws {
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
        let command = ["/usr/bin/python3", script, "launch", "--state", state.path, "--agy", binary, "--untrusted"]
        TerminalTestSupport.send(command.map(ShellQuoting.quote).joined(separator: " "), to: terminal)
        func diagnostic() -> String {
"\(session.status ?? "no status") / \(session.submissionFailure ?? "no failure") / chat \(session.showChat) / model \(session.model)\n\(terminal.agentMenuScreen)"
        }
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            session.active && session.agentID == "agy" && terminal.agentMenuScreen.contains("Do you trust the contents of this project?")
        }
        try await Task.sleep(for: .seconds(2))
        XCTAssertFalse(session.showChat, "agy's own question is answered in Terminal: \(diagnostic())")
        key(36, "\r", terminal)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            session.showChat && terminal.agentMenuScreen.contains("? for shortcuts")
        }
        XCTAssertNil(session.sessionID, "No conversation before the first message")

        // The model and effort of agy's footer, not the agent's name.
        try await TestSupport.eventually(diagnostic: diagnostic()) { session.reportsModel && session.effort == "low" }
        XCTAssertEqual(session.model, "Gemini 3.1 Pro")
        XCTAssertNil(runtime.chat.modelPickBlockReason(session), diagnostic())
        runtime.chat.openModelPicker(session, column: .model)
        let picker = try XCTUnwrap(session.modelPicker, diagnostic())
        try await TestSupport.eventually(diagnostic: diagnostic()) { !picker.loading }
        XCTAssertNil(picker.error, diagnostic())
        XCTAssertEqual(picker.models.first(where: \.current)?.name, "Gemini 3.1 Pro")
        // Reading the menu ran agy's /model, which agy records in a new conversation ("Exited /model command") up to
        // a second before the helper's discovery names it. The choice made at once goes into that same chat (the
        // helper refused it: "The Antigravity conversation changed."), and so does the message after it.
        let neon = try XCTUnwrap(picker.models.first { $0.name == "Gemini 4 Neon" }, "\(picker.models.map(\.name))")
        picker.selectModel(neon.name)
        try await TestSupport.eventually(diagnostic: diagnostic()) { !picker.loading }
        XCTAssertNil(picker.error, diagnostic())
        picker.selectEffort(try XCTUnwrap(picker.efforts.first { $0.name == "high" }, "\(picker.efforts.map(\.name))"))
        try await TestSupport.eventually(diagnostic: "\(picker.error ?? "no picker error") / \(diagnostic())") {
            session.modelPicker == nil && session.model == neon.name && session.effort == "high"
        }
        XCTAssertNil(session.submissionFailure, diagnostic())

        session.draft = "hello before any conversation"
        runtime.chat.sendFromComposer(session)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            !session.busy && session.sessionID != nil && session.turns.flatMap(\.items).contains {
                $0.kind == .assistant && $0.text == "Antigravity fixture reply: hello before any conversation"
            }
        }
        XCTAssertTrue(session.showChat)
        // The tab takes the name agy gives the conversation after its first reply, not the message, and follows /rename.
        func label() -> String? { app.workspace.activeTab.map { runtime.label(for: $0, automatic: true) } }
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "\(label() ?? "no tab") / \(diagnostic())") { label() == "Fixture Conversation" }
        TerminalTestSupport.send("/rename Harbour plans", to: terminal)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "\(label() ?? "no tab") / \(diagnostic())") { label() == "Harbour plans" }
    }

    /// agy's background tasks are Chat's shells while they run and no longer once stopped. The agent's own kill says
    /// so in its result at once. One killed in agy's /tasks is in the transcript only with the next turn: until then
    /// agy's footer counts the tasks that run and its panel lists them, which is what Chat shows. Before, a stopped
    /// task stayed a shell for good (five shells for the one dev server still running).
    func testAntigravityStoppedTasksAreNoLongerShells() async throws {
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
        TerminalTestSupport.send(command.map(ShellQuoting.quote).joined(separator: " "), to: terminal)
        func diagnostic() -> String {
            "\(session.status ?? "no status") / \(session.submissionFailure ?? "no failure") / busy \(session.busy) / shells "
                + "\(session.shells.map { $0.command ?? $0.id })\n\(terminal.agentMenuScreen)"
        }
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            session.active && session.agentID == "agy" && terminal.agentMenuScreen.contains("? for shortcuts") && session.showChat
        }
        let commands = (1...3).map { "sleep 90; echo fixture-background-\($0)" }
        for number in 1...3 {
            session.draft = "background task \(number)"
            runtime.chat.sendFromComposer(session)
            try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { session.approvals.contains { $0.pending } }
            try XCTUnwrap(session.approvals.first { $0.pending }).resolve(.allow)
            try await TestSupport.eventually(timeout: .seconds(30), diagnostic: diagnostic()) {
                !session.busy && session.shells.compactMap(\.command) == Array(commands.prefix(number))
            }
        }
        XCTAssertTrue(terminal.agentMenuScreen.contains("3 task(s)"), diagnostic())

        // The agent stops the newest: its result says so, before any other turn.
        session.draft = "kill task"
        runtime.chat.sendFromComposer(session)
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: diagnostic()) {
            !session.busy && session.shells.compactMap(\.command) == Array(commands.prefix(2))
        }

        // The second is killed in agy's own /tasks (its rows newest first, the stopped one still listed): nothing in
        // the transcript yet, but the footer counts one and the panel lists the first.
        runtime.chat.chooseChat(false, session: session)
        terminal.surface?.text("/tasks")
        try await TestSupport.eventually(diagnostic: diagnostic()) { terminal.agentMenuScreen.contains("> /tasks") }
        key(36, "\r", terminal)
        try await TestSupport.eventually(diagnostic: diagnostic()) { terminal.agentMenuScreen.contains("k Kill Task") }
        key(125, "\u{F701}", terminal)
        try await TestSupport.eventually(diagnostic: diagnostic()) {
            terminal.agentMenuScreen.split(separator: "\n").contains { $0.hasPrefix(">") && $0.contains("fixture-background-2") }
        }
        key(40, "k", terminal)
        try await TestSupport.eventually(diagnostic: diagnostic()) { terminal.agentMenuScreen.contains("1 task(s)") }
        key(53, "\u{1B}", terminal)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            terminal.agentMenuScreen.contains("? for shortcuts") && session.shells.compactMap(\.command) == [commands[0]]
        }
        runtime.chat.chooseChat(true, session: session)

        // The next turn brings the transcript's own word of both; the first still runs.
        session.draft = "hello after the kills"
        runtime.chat.sendFromComposer(session)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            !session.busy && session.turns.flatMap(\.items).contains {
                $0.kind == .assistant && $0.text == "Antigravity fixture reply: hello after the kills"
            }
        }
        XCTAssertEqual(session.shells.compactMap(\.command), [commands[0]], diagnostic())
    }

    /// A message sent while agy works waits in the host's queue and goes to agy once the turn ends.
    func testAntigravityQueuedMessageSendsAfterTheTurn() async throws {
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
        TerminalTestSupport.send(command.map(ShellQuoting.quote).joined(separator: " "), to: terminal)
        func diagnostic() -> String {
            "\(session.status ?? "no status") / \(session.submissionFailure ?? "no failure") / busy \(session.busy) / queue "
                + "\(session.queuedMessages.map { "\($0.text) pending=\($0.pending) held=\($0.held) pause=\(String(describing: $0.pause))" }) "
                + "error \(session.queueError ?? "none") paused \(String(describing: session.queuePaused))\n\(terminal.agentMenuScreen)"
        }
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            session.active && session.agentID == "agy" && terminal.agentMenuScreen.contains("? for shortcuts")
        }
        runtime.chat.chooseChat(true, session: session)
        session.draft = "slow please"
        runtime.chat.sendFromComposer(session)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { session.busy }
        session.draft = "queued message"
        runtime.chat.sendFromComposer(session)
        try await TestSupport.eventually(timeout: .seconds(10), diagnostic: diagnostic()) {
            session.queuedMessages.contains { $0.text == "queued message" }
        }
        try await TestSupport.eventually(timeout: .seconds(80), diagnostic: diagnostic()) {
            session.turns.flatMap(\.items).contains { $0.kind == .assistant && $0.text == "Antigravity fixture reply: queued message" }
        }
        try await TestSupport.eventually(timeout: .seconds(10), diagnostic: diagnostic()) { session.queuedMessages.isEmpty }
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { !session.busy }

        // Two behind one turn: each goes once the turn before it ends.
        session.draft = "slow again"
        runtime.chat.sendFromComposer(session)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { session.busy }
        for text in ["first queued", "second queued"] {
            session.draft = text
            runtime.chat.sendFromComposer(session)
            try await TestSupport.eventually(timeout: .seconds(10), diagnostic: diagnostic()) {
                session.queuedMessages.contains { $0.text == text }
            }
        }
        for text in ["first queued", "second queued"] {
            try await TestSupport.eventually(timeout: .seconds(80), diagnostic: diagnostic()) {
                session.turns.flatMap(\.items).contains { $0.kind == .assistant && $0.text == "Antigravity fixture reply: \(text)" }
            }
        }
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { session.queuedMessages.isEmpty && !session.busy }

        // One queued behind an approval: it waits for the answer and the turn's end.
        session.draft = "tool please"
        runtime.chat.sendFromComposer(session)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { session.approvals.contains { $0.pending } }
        session.draft = "after approval"
        runtime.chat.sendFromComposer(session)
        try await TestSupport.eventually(timeout: .seconds(10), diagnostic: diagnostic()) {
            session.queuedMessages.contains { $0.text == "after approval" }
        }
        try await Task.sleep(for: .seconds(2))
        XCTAssertTrue(session.queuedMessages.contains { $0.text == "after approval" }, "Held while the approval waits: \(diagnostic())")
        try XCTUnwrap(session.approvals.first { $0.pending }).resolve(.allow)
        try await TestSupport.eventually(timeout: .seconds(40), diagnostic: diagnostic()) {
            session.turns.flatMap(\.items).contains { $0.kind == .assistant && $0.text == "Antigravity fixture reply: after approval" }
        }
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { session.queuedMessages.isEmpty && !session.busy }

        // One sent while an allowed shell command runs: it waits for the command and the turn, then goes.
        session.draft = "sleepy tool please"
        runtime.chat.sendFromComposer(session)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { session.approvals.contains { $0.pending } }
        try XCTUnwrap(session.approvals.first { $0.pending }).resolve(.allow)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            !session.approvals.contains { $0.pending } && terminal.agentMenuScreen.contains("sleep 8")
        }
        try await Task.sleep(for: .seconds(1))
        let running = diagnostic()
        session.draft = "during the command"
        runtime.chat.sendFromComposer(session)
        try await Task.sleep(for: .seconds(1))
        let sent = diagnostic()
        // Past its WaitMsBeforeAsync (5 s) the command is a background task: the composer counts it while it runs
        // (agy 1.6.1 draws its panel under the prompt, which Chat still finds), then it goes once it finishes.
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { terminal.agentMenuScreen.contains("1 task(s)") }
        let panel = terminal.agentMenuScreen
        try await TestSupport.eventually(timeout: .seconds(5), diagnostic: "shells \(session.shells)\n\(panel)") {
            session.shells.contains { $0.command == "sleep 8; echo fixture-slow-tool-ran" && $0.id.contains("/task-") }
        }
        try await TestSupport.eventually(timeout: .seconds(60), diagnostic: "while running:\n\(running)\n\nafter sending:\n\(sent)\n\nnow:\n\(diagnostic())") {
            session.turns.flatMap(\.items).contains { $0.kind == .assistant && $0.text == "Antigravity fixture reply: during the command" }
        }
        // agy ended the turn early and started one by itself once the command finished: the row met no prompt between
        // them (not ready), waited, and went; it was never paused for an edit.
        XCTAssertNil(session.submissionFailure, diagnostic())
        XCTAssertNil(session.queuePaused, diagnostic())
        XCTAssertTrue(session.queuedMessages.isEmpty, diagnostic())
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "shells \(session.shells)") { session.shells.isEmpty }
    }

    /// agy 1.6.1's subagents run in the background, past the turn that launched them: Chat lists them while they run (the
    /// transcript's launch and the screen's panel), keeps working for them, and a message sent meanwhile goes at once.
    func testAntigravitySubagentsShowWhileTheyRun() async throws {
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
        TerminalTestSupport.send(command.map(ShellQuoting.quote).joined(separator: " "), to: terminal)
        func diagnostic() -> String {
            "busy \(session.busy) / agents \(session.subagents.map(\.kind)) / queue \(session.queuedMessages.map(\.text)) / "
                + "blocked \(runtime.chat.inputBlockReason(session) ?? "no") / \(session.status ?? "no status") / "
                + "\(session.submissionFailure ?? "no failure")\n\(terminal.agentMenuScreen)"
        }
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            session.active && session.agentID == "agy" && terminal.agentMenuScreen.contains("? for shortcuts")
        }
        runtime.chat.chooseChat(true, session: session)
        session.draft = "subagent please"
        runtime.chat.sendFromComposer(session)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { session.subagents.map(\.kind) == ["research"] }
        // The launching turn ends at once; the subagent works on, and so does the chat.
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { !session.busy }
        XCTAssertEqual(session.subagents.map(\.kind), ["research"], diagnostic())
        XCTAssertTrue(AgentWorkingState.isWorking(session), diagnostic())
        // agy takes a prompt while only subagents run: once the last send settled, input is ready, and it goes now, not to
        // the queue.
        try await TestSupport.eventually(timeout: .seconds(10), diagnostic: diagnostic()) { runtime.chat.inputReady(session) }
        XCTAssertEqual(session.subagents.map(\.kind), ["research"], diagnostic())
        session.draft = "sent meanwhile"
        runtime.chat.sendFromComposer(session)
        XCTAssertTrue(session.queuedMessages.isEmpty, diagnostic())
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            session.turns.flatMap(\.items).contains { $0.kind == .assistant && $0.text == "Antigravity fixture reply: sent meanwhile" }
        }
        XCTAssertEqual(session.subagents.map(\.kind), ["research"], "Still running: \(diagnostic())")
        // Once it goes idle agy reports it to its parent, which answers in a turn of its own.
        try await TestSupport.eventually(timeout: .seconds(40), diagnostic: diagnostic()) {
            session.subagents.isEmpty && session.turns.flatMap(\.items).contains { $0.kind == .assistant && $0.text == "The subagent finished." }
        }
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { !AgentWorkingState.isWorking(session) }; XCTAssertEqual(session.turns.last?.items.map(\.text).last, "The subagent finished."); XCTAssertTrue(session.turns.count == 3 && session.turns.last?.items.first?.source?.reportsTask == true && session.turns.allSatisfy { $0.ended != nil }, "its answer opens no finished turn again: \(session.turns.map { $0.items.map(\.text) })")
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

extension ChatEndToEndTests {
    /// A message steered into agy's running turn joins it: one turn with both messages, ended once, where the
    /// interrupted one never ended and kept its thoughts open.
    func testAntigravitySteeredMessageJoinsTheRunningTurn() async throws {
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
        TerminalTestSupport.send(command.map(ShellQuoting.quote).joined(separator: " "), to: terminal)
        func diagnostic() -> String {
            "busy \(session.busy) / \(session.submissionFailure ?? "no failure") / turns "
                + "\(session.turns.map { ($0.ended != nil, $0.items.map(\.text)) })\n\(terminal.agentMenuScreen)"
        }
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            session.active && session.agentID == "agy" && terminal.agentMenuScreen.contains("? for shortcuts")
        }
        runtime.chat.chooseChat(true, session: session)
        session.draft = "sleepy tool please thinking"
        runtime.chat.sendFromComposer(session)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) { session.approvals.contains { $0.pending } }
        try XCTUnwrap(session.approvals.first { $0.pending }).resolve(.allow)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: diagnostic()) {
            session.busy && !session.approvals.contains { $0.pending } && terminal.agentMenuScreen.contains("sleep 8")
                && runtime.chat.inputReady(session, immediately: true)
        }
        session.draft = "steered meanwhile"
        runtime.chat.sendFromComposer(session, alternate: true)
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: diagnostic()) {
            session.turns.first?.items.contains { $0.kind == .assistant && $0.text == "Antigravity fixture reply: steered meanwhile" } == true
                && session.turns.first?.ended != nil
        }
        let first = try XCTUnwrap(session.turns.first)
        XCTAssertEqual(first.items.filter { $0.kind == .user }.map(\.text), ["sleepy tool please thinking", "steered meanwhile"], diagnostic())
        func thoughtsAreSteps() -> Bool {
            let thoughts = session.turns.first?.items.filter { $0.kind == .reasoning } ?? []
            return !thoughts.isEmpty && thoughts.allSatisfy(\.isStep)
        }
        XCTAssertTrue(thoughtsAreSteps(), "its thoughts are steps: \(diagnostic())")
        // The command it left running ends by itself: agy's word on that is another turn, and this one stays as it is.
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: diagnostic()) {
            !session.busy && session.shells.isEmpty && session.turns.count == 2 && session.turns.last?.ended != nil
        }
        XCTAssertTrue(thoughtsAreSteps(), diagnostic())
    }
}
