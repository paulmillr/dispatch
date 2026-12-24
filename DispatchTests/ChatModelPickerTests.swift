import DispatchCore
import AppKit
import SwiftUI
import XCTest
@testable import DispatchApp

@MainActor
final class ChatModelPickerTests: RecordedCase {
    func testNativeModelNameMatchesSlugAndCatalogDisplayName() {
        for (text, expected) in [("model: dispatch-fixture", true), ("model: Dispatch fixture", true),
                                 ("Model changed to Dispatch fixture high", true), ("model: another", false),
                                 ("model: dispatch-fixture-extra", false)] {
            XCTAssertEqual(AgentModelMenu.containsModel(text, slug: "dispatch-fixture", name: "Dispatch fixture"), expected)
        }
    }

    func testModelLabelsDropVendorPrefixes() {
        for (model, expected) in [
            ("claude-opus-5-5", "opus 5.5"), ("claude-opus-5.5", "opus 5.5"), ("claude-sonnet-5", "sonnet 5"),
            ("claude-opus-5-5[1m]", "opus 5.5[1m]"), ("claude-haiku-4-5-20251001", "haiku 4.5"),
            ("claude-3-5-sonnet-20241022", "sonnet 3.5"), ("claude-sonnet-4-5-latest", "sonnet 4.5"),
            ("us.anthropic.claude-opus-4-1-20250805-v1:0", "opus 4.1"), ("claude-opus-4-1@20250805", "opus 4.1"),
            ("anthropic/claude-fable-5-1", "fable 5.1"), ("opus", "opus"), ("default", "default"),
            ("gpt-5.6-sol", "sol 5.6"), ("gpt-6-astra-latest", "astra 6"), ("openai/gpt-6.1-sol", "sol 6.1"),
            ("gpt-5.5", "gpt 5.5"), ("gpt-4o", "gpt 4o"), ("google/gemini-2.5-pro", "pro 2.5"),
            ("Gemini 4 Neon", "neon 4"), ("google/gemini-4-neon-high", "neon 4"),
            ("Gemini 3.8 Flash", "flash 3.8"), ("Gemini 4 Carbon", "carbon 4"),
            ("MixedCase/Custom MODEL", "custom model"), ("GPT-6.1-SOL", "sol 6.1"),
            ("gpt-daybreak-blue-latest", "daybreak blue"),
            ("dispatch-fixture", "dispatch fixture"), ("provider/Some-Multi-Part-ID", "some multi part id"),
            ("gpt-6.3-astra", "astra 6.3"), ("astra-6.3", "astra 6.3"), ("neon-4", "neon 4"),
        ] {
            XCTAssertEqual(ChatModelControls.label(for: model), expected, model)
        }
    }

    func testClaudeMenuDetailsNameModels() {
        for (detail, expected) in [("Opus 5.5 · Best for everyday, complex tasks", "claude-opus-5-5"),
                                   ("Fable 5.1 · Most capable", "claude-fable-5-1"), ("Sonnet 5 · Efficient", "claude-sonnet-5"),
                                   ("Haiku 4.5", "claude-haiku-4-5"), ("Description", nil), ("", nil)] as [(String, String?)] {
            XCTAssertEqual(AgentModelMenu.claudeModelID(detail), expected, detail)
        }
    }

    func testPickerAvailabilityRequiresIdleAttachedSession() {
        let coordinator = ChatCoordinator(enabled: true)
        let session = coordinator.session(for: System.uuid())
        // Attached: a helper chat (terminal 0 stands in; no request is made while the picker is refused).
        session.helper = HelperChat(terminal: 0)
        session.active = true
        for version in ["0.153.4", "99.0.0-dev", nil] as [String?] {
            session.version = version
            XCTAssertTrue(coordinator.canPickModel(session))
        }
        let blocked: [(ChatSession) -> Void] = [
            { $0.active = false }, { $0.busy = true },
            { $0.discoveryBlocked = true }, { $0.loadingHistory = true },
            { $0.submissionID = System.uuid() }
        ]
        for block in blocked {
            session.active = true; session.busy = false; session.version = "0.153.4"
            session.discoveryBlocked = false; session.loadingHistory = false
            session.submissionID = nil
            block(session)
            XCTAssertFalse(coordinator.canPickModel(session))
            coordinator.openModelPicker(session, column: .model)
            XCTAssertNil(session.modelPicker)
        }
    }

    // MARK: The lists

    private func row(_ name: String, _ detail: String = "", isDefault: Bool = false) -> AgentModelMenu.Choice {
        .init(number: 1, name: name, detail: detail, current: false, isDefault: isDefault)
    }


    /// An agent whose replies and level reads the test steps.
    @MainActor private final class PickerAgent {
        typealias Observed = (model: String, effort: String?)
        var selects: [String] = []
        var replies: [Result<Observed, Error>] = []
        var reads: [String] = []
        var catalogHeld = false
        var confirmed: [String] = []
        var finished: [Bool] = []
        let cache = ChatModelChoicesCache()
        static let ids = ["claude-haiku-5-5", "claude-sonnet-5-5", "claude-opus-5-5", "claude-fable-5-2", "claude-mythos-5-2"]
        static let five = ["low", "medium", "high", "xhigh", "max"]
        var levels = ["claude-haiku-5-5": ["low", "medium", "high"], "claude-sonnet-5-5": five, "claude-opus-5-5": five,
                      "claude-fable-5-2": five, "claude-mythos-5-2": five]

        func menu(_ names: [String], current: String?) -> HelperChat.Menu {
            .init(choices: names.map { .init(id: $0, label: $0, detail: "About \($0)") }, current: current)
        }

        func cacheCatalog(levelsFor models: [String] = ids) {
            cache.store(models: Self.ids.map { .init(number: 1, name: $0, detail: "About \($0)", current: false, isDefault: false) }, quickModels: [])
            for model in models {
                cache.store(efforts: (levels[model] ?? []).map { .init(number: 1, name: $0, detail: "Level \($0)", current: false, isDefault: false, effortValue: $0) }, for: model)
            }
        }

        func picker(model: String = "claude-fable-5-2", effort: String? = "high", column: ChatModelPicker.Column = .model, alphabetical: Bool = false) -> ChatModelPicker {
            let picker = ChatModelPicker(model: model, effort: effort, column: column, cache: cache, alphabetical: alphabetical, transport: .init(
                catalog: {
                    while self.catalogHeld { try await Task.sleep(for: .milliseconds(5)) }
                    return self.menu(Self.ids, current: model)
                }, efforts: { name in
                    self.reads.append(name)
                    return self.menu(self.levels[name] ?? [], current: name == model ? effort : nil)
                }, select: { name, level in
                    self.selects.append("\(name) \(level ?? "nil")")
                    while self.replies.isEmpty { try await Task.sleep(for: .milliseconds(5)) }
                    return try self.replies.removeFirst().get()
                }), confirmed: { self.confirmed.append("\($0) \($1 ?? "nil")") }, finished: { self.finished.append($0) })
            picker.start()
            return picker
        }
    }


    /// A catalog of `count` models the lists draw, every one with its levels known.
    private func longList(_ agent: PickerAgent, count: Int) -> [String] {
        let names = (1...count).map { "provider/model-\($0)" }
        agent.cache.store(models: names.map { .init(number: 1, name: $0, detail: $0.hasSuffix("-\(count)") ? "Fast one" : "", current: false, isDefault: false) }, quickModels: [])
        for name in names { agent.cache.store(efforts: [.init(number: 1, name: "low", detail: "", current: false, isDefault: false, effortValue: "low")], for: name) }
        return names
    }

    /// Pi's list puts its aliases before the versioned models: its picker shows them by name, cached or just read. The
    /// other agents' lists stay in their own order.
    func testPisModelsAreListedByName() {
        let names = ["anthropic/claude-sonnet", "anthropic/claude-fable", "openai/gpt-6-astra", "anthropic/claude-fable-5-10",
                     "zeta/claude-fable-5-1", "anthropic/claude-fable-5-1", "mistral/mistral-5-flash"]
        let byName = ["openai/gpt-6-astra", "anthropic/claude-fable", "anthropic/claude-fable-5-1", "zeta/claude-fable-5-1",
                      "anthropic/claude-fable-5-10", "mistral/mistral-5-flash", "anthropic/claude-sonnet"]
        XCTAssertEqual(AgentModelMenu.alphabetical(names.map { row($0) }).map(\.name), byName)
        for (alphabetical, expected) in [(true, byName), (false, names)] {
            let agent = PickerAgent()
            agent.cache.store(models: names.map { row($0) }, quickModels: [])
            let picker = agent.picker(model: names[6], alphabetical: alphabetical)
            XCTAssertEqual(picker.models.map(\.name), expected)
            XCTAssertEqual(picker.highlightedModel, names[6], "the current model stays the one marked")
            picker.close()
        }
    }

    func testALongModelListIsSearchable() {
        let agent = PickerAgent(), names = longList(agent, count: 16)
        let picker = agent.picker(model: names[0], effort: "low")
        XCTAssertTrue(picker.showsModelSearch)
        XCTAssertEqual(picker.shownModels.count, 16)
        picker.modelQuery = "model-1 PROVIDER"
        XCTAssertEqual(picker.shownModels.map(\.name), [names[0]] + names[9...], "Every word, in any order, any case")
        XCTAssertEqual(picker.highlightedModel, names[0], "A highlight the search keeps stays")

        picker.modelQuery = "model 16"
        XCTAssertEqual(picker.shownModels.map(\.name), [names[15]], "Searching the display label keeps the provider ID")
        picker.modelQuery = "fast"
        XCTAssertEqual(picker.shownModels.map(\.name), [names[15]], "The description counts")
        XCTAssertEqual(picker.highlightedModel, names[15], "A highlight the search hides moves to the first left")
        picker.move(1)
        XCTAssertEqual(picker.highlightedModel, names[15], "Keys stay inside what the search left")
        picker.chooseHighlighted()
        XCTAssertEqual(picker.selectedModel, names[15]); XCTAssertEqual(picker.column, .effort)

        picker.modelQuery = "nothing like this"
        XCTAssertEqual(picker.column, .model, "Typing is about models")
        XCTAssertEqual(picker.shownModels, [])
        picker.chooseHighlighted()
        XCTAssertEqual(picker.selectedModel, names[15], "Return chooses nothing the search hid")
        picker.close()

        let short = PickerAgent(), fifteen = longList(short, count: 15)
        let few = short.picker(model: fifteen[0], effort: "low")
        XCTAssertFalse(few.showsModelSearch)
        few.modelQuery = "fast"
        XCTAssertEqual(few.shownModels.count, 15)
        few.close()
    }

    func testTheSearchFieldTakesTypingAndTheListsKeys() async throws {
        let agent = PickerAgent(), names = longList(agent, count: 20)
        let picker = agent.picker(model: names[0], effort: "low")
        let window = NSWindow(contentRect: NSRect(x: 80, y: 80, width: 520, height: 420), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        defer { window.close(); window.contentView = nil }
        window.contentView = NSHostingView(rootView: ChatModelPickerView(picker: picker, close: { picker.close() }, terminal: {}))
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
        try await Task.sleep(for: .milliseconds(600))
        func key(_ code: UInt16, _ text: String) { NSApp.sendEvent(TerminalTestSupport.keyEvent(code, text, in: window)) }
        let rest = try await PresentationTestSupport.capture(window, named: "lists-search", in: "chat-model-validation").text().lowercased()
        XCTAssertTrue(rest.contains("search models"), rest)

        for (code, text) in [(UInt16(46), "m"), (31, "o"), (2, "d"), (14, "e"), (37, "l"), (27, "-"), (19, "2")] { key(code, text) }
        try await TestSupport.eventually { picker.modelQuery == "model-2" }
        XCTAssertEqual(picker.shownModels.map(\.name), [names[1], names[19]])
        key(125, "\u{f701}")
        XCTAssertEqual(picker.highlightedModel, names[19], "↓ moves the list from the field")
        _ = try await PresentationTestSupport.capture(window, named: "lists-search-typed", in: "chat-model-validation")
        key(36, "\r")
        try await TestSupport.eventually { picker.selectedModel == names[19] }
        XCTAssertEqual(picker.column, .effort, "Return chooses from the field")

        key(53, "\u{1b}")
        try await TestSupport.eventually { picker.modelQuery.isEmpty }
        XCTAssertTrue(picker.presented, "Esc clears the search first")
        picker.close()
    }

    func testRealLocalModelAndEffortPicker() async throws { try await walkthrough("local") }
    func testRealLocalTmuxModelAndEffortPicker() async throws { try await walkthrough("local-tmux") }
    func testRealLocalHerdrModelAndEffortPicker() async throws { try await walkthrough("local-herdr") }
    func testRealSSHModelAndEffortPicker() async throws { try await walkthrough("ssh") }
    func testRealSSHTmuxModelAndEffortPicker() async throws { try await walkthrough("ssh-tmux") }
    func testRealSSHHerdrModelAndEffortPicker() async throws { try await walkthrough("ssh-herdr") }
    func testLocalTransportModelQueueAndExit() async throws { try await walkthrough("local", transportOnly: true) }
    func testLocalTmuxTransportModelQueueAndExit() async throws { try await walkthrough("local-tmux", transportOnly: true) }
    func testLocalHerdrTransportModelQueueAndExit() async throws { try await walkthrough("local-herdr", transportOnly: true) }
    func testSSHTransportModelQueueAndExit() async throws { try await walkthrough("ssh", transportOnly: true) }
    func testSSHTmuxTransportModelQueueAndExit() async throws { try await walkthrough("ssh-tmux", transportOnly: true) }
    func testSSHHerdrTransportModelQueueAndExit() async throws { try await walkthrough("ssh-herdr", transportOnly: true) }
    func testRealLocalChatCommands() async throws { try await walkthrough("local", commandsOnly: true) }
    func testRealHerdrChatCommands() async throws { try await walkthrough("local-herdr", commandsOnly: true) }
    func testRealSSHChatCommands() async throws { try await walkthrough("ssh", commandsOnly: true) }
    func testRealLocalTmuxChatCommands() async throws { try await walkthrough("local-tmux", commandsOnly: true) }
    func testRealSSHTmuxChatCommands() async throws { try await walkthrough("ssh-tmux", commandsOnly: true) }
    func testRealSSHHerdrChatCommands() async throws { try await walkthrough("ssh-herdr", commandsOnly: true) }

    func testRealQueuedMessagesCancelledByPermissionRevocation() async throws {
        let backends = ["ssh", "ssh-tmux", "ssh-herdr"]
        for backend in backends {
            try await AppReplay.lifetime(backend == backends.last) {
                try await walkthrough(backend, revokeQueued: true)
            }
        }
    }

    func testRealQueuedMessagesStayPausedAfterAcceptedTurnIsRevoked() async throws {
        let backends = ["ssh", "ssh-tmux", "ssh-herdr"]
        for backend in backends {
            try await AppReplay.lifetime(backend == backends.last) {
                try await walkthrough(backend, revokeQueued: true, afterAccepted: true)
            }
        }
    }

    private func walkthrough(_ backend: String, commandsOnly: Bool = false, revokeQueued: Bool = false, afterAccepted: Bool = false, transportOnly: Bool = false) async throws {
        let phaseTimings = WalkthroughTimings(test: name, agent: "codex", transport: backend)
        phaseTimings.begin("endpoint_startup")
        let fixture = try await CodexEndpointFixture(prefix: "dispatch-model-picker-", delay: 0, hooks: false)
        var passed = false
        defer { await AppReplay.retire { await fixture.stop(removeState: passed); phaseTimings.save(passed: passed && testRun?.failureCount == 0) } }
        try await fixture.start(timeout: .seconds(15))
        if commandsOnly || transportOnly {
            let catalog = transportOnly ? fixture.state.appendingPathComponent("transport-models.json")
                : CodexTestSupport.root.appendingPathComponent("DispatchTests/Fixtures/codex-command-models.json")
            if transportOnly { try await System.write(CodexTestSupport.transportModelCatalog(), to: catalog) }
            let config = fixture.state.appendingPathComponent("codex-home/config.toml")
            let contents = try String(decoding: try await System.read(config), as: UTF8.self)
            try await System.write(Data(("model_catalog_json = \"\(catalog.path)\"\n" + contents).utf8), to: config)
        }
        phaseTimings.begin("SSH_setup")
        let runtime = TerminalRuntime.shared, previous = runtime.chat
        runtime.chat = ChatCoordinator(enabled: true)
        if !backend.hasPrefix("ssh") { runtime.chat.disabledIntegrations.insert("codex") }
        defer { AppReplay.retire { runtime.chat = previous } }
        let app = try await TmuxWalkthrough(liquidGlass: false); defer { await AppReplay.retire { await app.close() } }
        do {
            let server: SSHTestServer?
            if backend.hasPrefix("ssh") { server = try await SSHTestServer() } else { server = nil }
            defer { await server?.stop() }
            // Keep Unix-domain socket paths below sockaddr_un's path limit.
            let backendRoot = server?.root ?? System.temporary
                .appendingPathComponent("dmp-" + String(System.uuid().uuidString.prefix(8)))
            try FileManager.default.createDirectory(at: backendRoot, withIntermediateDirectories: true)
            defer { if server == nil { CodexTestSupport.removeFixture(backendRoot) } }
            let socket = backendRoot.appendingPathComponent("herdr.sock").path
            defer { _ = try? await HerdrSocket(path: socket).request("server.stop") }
            let origin = try XCTUnwrap(app.workspace.activeTab?.id)
            try await app.wait { runtime.views[origin].map { !TerminalTestSupport.screen(terminal: $0).isEmpty } == true }
            let original = try XCTUnwrap(runtime.views[origin])
            if backend.hasPrefix("ssh") {
                let server = try XCTUnwrap(server)
                TerminalTestSupport.send("ssh " + (server.options + [server.destination]).map(HerdrLaunch.quote).joined(separator: " "), to: original)
                try await TestSupport.eventually(timeout: .seconds(20)) {
                    TerminalTestSupport.loggedIn(runtime, origin)
                }
            }
            if backend.hasSuffix("tmux") {
                TerminalTestSupport.send("\(HerdrLaunch.quote(TestSupport.tool("tmux"))) -u -L \(app.socket) -CC attach -t edge", to: original)
                try await app.wait { app.workspace.current?.structured == true }
            } else if backend.hasSuffix("herdr") {
                TerminalTestSupport.send("export PATH=\(TestSupport.path):$PATH; export XDG_CONFIG_HOME=" + HerdrLaunch.quote(backendRoot.path)
                    + "; export HERDR_SOCKET_PATH=" + HerdrLaunch.quote(socket) + "; herdr", to: original)
                try await TestSupport.eventually(timeout: .seconds(15)) { app.workspace.current?.shows("herdr") == true }
            }
            let id = try XCTUnwrap(app.workspace.activeSurfaceID)
            try await app.wait { runtime.views[id]?.surface != nil }
            let terminal = try XCTUnwrap(runtime.views[id])
            phaseTimings.begin("agent_readiness")
            // Over SSH to this Mac the login shell's TMPDIR is the account's /var/folders path: codex lists it in its
            // instructions, which the compaction record's id hashes (a scrub cannot follow a hash). The fixture's own.
            let command = (commandsOnly && backend.hasPrefix("ssh") ? "TMPDIR=" + HerdrLaunch.quote(fixture.state.path) + " " : "")
                + CodexTestSupport.command(state: fixture.state, binary: fixture.binary)
            TerminalTestSupport.send(command, to: terminal)
            let session = runtime.chat.session(for: id)
            func wait(_ condition: () async throws -> Bool) async throws {
                try await TestSupport.eventually(timeout: .seconds(20), diagnostic:
                    "\(backend): \(session.modelPicker?.error ?? session.status ?? "no error"), busy=\(session.busy), active=\(session.active), tab=\(session.id)\n\(terminal.agentMenuScreen)", condition)
            }
            func model(_ picker: ChatModelPicker, _ slug: String) throws -> String {
                let names = ["dispatch-fixture": "Dispatch fixture", "gpt-5.6-sol": transportOnly ? "GPT-5.6 Sol" : "GPT-5.6-Sol"]
                return try XCTUnwrap(picker.models.first {
                    AgentModelMenu.containsModel($0.name, slug: slug, name: names[slug])
                }).name
            }
            if backend.hasPrefix("ssh") {
                try await SSHChatTestSupport.trustHooks(state: fixture.state, command: command, session: session, terminal: terminal)
            }
            // The agent's integration setup reopens its chat once it is installed (installHelperIntegration), which loads its
            // history again: ready only after that (the wait passed between the two opens, the prompt was refused).
            await runtime.chat.integrationChanges?.value
            // Its chat history (the binding) arrived too: a prompt sent before it names no conversation, by timing.
            try await wait { session.active && session.binding != nil && !session.loadingHistory
                && AgentModelMenu.containsModel(terminal.agentMenuScreen, slug: "dispatch-fixture", name: "Dispatch fixture") }
            runtime.chat.chooseChat(true, session: session)
            session.draft = "initial picker turn"; runtime.chat.submit(session)
            try await wait { runtime.chat.canPickModel(session) && session.model == "dispatch-fixture"
                && session.turns.flatMap(\.items).contains { $0.text == "Local fixture reply: initial picker turn" } }
            phaseTimings.begin("scenario")
            if transportOnly {
                // Exercise the real transport contract once. Detailed browsing,
                // cancellation, caching and command behavior remain in their
                // original walkthroughs and the plain-local full cases.
                runtime.chat.openModelPicker(session, column: .model)
                let picker = try XCTUnwrap(session.modelPicker)
                try await wait { !picker.loading }
                XCTAssertNil(picker.error)
                XCTAssertEqual(Set(picker.models.map(\.name)), [try model(picker, "dispatch-fixture"), try model(picker, "gpt-5.6-sol")],
                               "Focused transport must read the native fixture catalog")
                picker.selectModel(try model(picker, "gpt-5.6-sol"))
                try await wait { !picker.loading }
                XCTAssertNil(picker.error)
                XCTAssertEqual(Set(picker.efforts.compactMap(\.effort)), ["low", "medium"])
                picker.selectEffort(try XCTUnwrap(picker.efforts.first { $0.effort == "low" }))
                try await wait { session.modelPicker == nil || picker.error != nil }
                XCTAssertNil(picker.error)
                XCTAssertEqual(session.model, "gpt-5.6-sol")
                XCTAssertEqual(session.effort, "low")
                let before = try await requests(fixture.state).count
                let messages = ["transport first via \(backend)", "transport second via \(backend)\nwith λ"]
                for message in messages { session.draft = message; runtime.chat.queue(session) }
                session.draft = "keep transport draft"
                try await wait {
                    !session.busy && session.queuedMessages.isEmpty && session.submissionID == nil
                        && session.turns.flatMap(\.items).contains { $0.text == "Local fixture reply: " + messages[1] }
                }
                XCTAssertEqual(session.draft, "keep transport draft")
                XCTAssertNil(session.queuePaused)
                XCTAssertEqual(Array(session.turns.flatMap(\.items).filter { $0.kind == .user }.map(\.text).suffix(2)), messages)
                let delivered = await Array(try requests(fixture.state).dropFirst(before))
                XCTAssertEqual(delivered.count, 2, "Queued input must reach \(backend) exactly once")
                for request in delivered {
                    let body = try XCTUnwrap(request["body"] as? [String: Any])
                    XCTAssertEqual(body["model"] as? String, "gpt-5.6-sol")
                    XCTAssertEqual((body["reasoning"] as? [String: Any])?["effort"] as? String, "low")
                }
                try await wait { runtime.chat.canPickModel(session) && !session.awaitingPromptAck }
                session.drafts.edit(text: "/exit", multiline: false); runtime.chat.submit(session)
                try await wait { !session.active && !session.showChat }
                XCTAssertTrue(session.draft.isEmpty)
                TerminalTestSupport.send("printf 'TRANSPORT_SHELL_%s\\n' READY", to: terminal)
                try await wait { terminal.agentMenuScreen.contains("TRANSPORT_SHELL_READY") }
                passed = testRun?.failureCount == 0
                phaseTimings.begin("teardown")
                await AppReplay.retire { await app.close().value }
                return
            }
            if revokeQueued {
                let login = try XCTUnwrap(runtime.ssh.links.values.first { $0.launch.tabID == origin })
                let before = try await requests(fixture.state).count
                let barrier = ModelFixtureBarrier(state: fixture.state)
                defer { await barrier.cancel() }
                let first = afterAccepted ? barrier.prompt + " accepted via \(backend)" : "cancel first queued via \(backend)"
                let messages = [first, "cancel second queued via \(backend)"]
                for message in messages { session.draft = message; runtime.chat.queue(session) }
                XCTAssertNotNil(session.submissionID ?? session.queuedSubmissionID, "First queued delivery must have started")
                XCTAssertEqual(session.queuedMessages.count, 2)
                session.draft = "Keep typing after cancellation"
                if afterAccepted {
                    try await barrier.accepted()
                    try await wait {
                        await (try? requests(fixture.state).count) == before + 1 && session.submissionID == nil && session.busy
                            && !session.awaitingPromptAck && session.turns.flatMap(\.items).contains { $0.kind == .user && $0.text == first }
                    }
                    XCTAssertEqual(session.queuedMessages.map(\.text), [messages[1]])
                }
                let turn = session.activeTurnID, transcript = session.transcriptPath
                let feature: HostIntegrationFeature = backend == "ssh" ? .chat : (backend == "ssh-tmux" ? .tmux : .herdr)
                runtime.ssh.permissions.save(.init(helperEnabled: true,
                    features: Set(HostIntegrationFeature.allCases).subtracting([feature])), for: login.scope)
                XCTAssertFalse(session.active)
                XCTAssertNil(session.submissionID)
                XCTAssertNotNil(session.queuePaused)
                if afterAccepted {
                    try await barrier.release()
                    try await barrier.completed()
                    try await fixture.waitForTurnCompletion(path: XCTUnwrap(transcript), sessionID: XCTUnwrap(session.sessionID), turn: XCTUnwrap(turn))
                }
                // A delivered HTTP response alone says nothing about app actor
                // callbacks. Cancelled submissions and in-flight discovery/reads
                // remain tracked until their main-actor processing has returned.
                try await wait { runtime.chat.operations.pending(for: session.id) == 0 }
                await runtime.chat.operations.wait(for: session.id)
                XCTAssertFalse(session.active)
                XCTAssertNil(session.submissionID)
                let got = try await requests(fixture.state)
                XCTAssertEqual(try got.count, before + (afterAccepted ? 1 : 0), "Revoked queued messages reached the agent via \(backend)")
                XCTAssertEqual(session.queuedMessages.map(\.text), afterAccepted ? [messages[1]] : messages)
                XCTAssertEqual(session.draft, "Keep typing after cancellation")
                XCTAssertFalse(session.draft.contains(first), "An accepted message must not come back into the draft")
                if afterAccepted {
                    XCTAssertEqual(session.transcriptRows.filter { $0.item?.kind == .user && $0.item?.text == first }.count, 1,
                        "Accepted input must remain visible exactly once in the read-only transcript")
                }
                XCTAssertNotNil(session.queuePaused)
                passed = testRun?.failureCount == 0
                phaseTimings.begin("teardown")
                await AppReplay.retire { await app.close().value }
                return
            }
            if commandsOnly {
                try await exerciseCommands(session, terminal: terminal, coordinator: runtime.chat, state: fixture.state, backend: backend)
                passed = testRun?.failureCount == 0
                phaseTimings.begin("teardown")
                await AppReplay.retire { await app.close().value }
                return
            }
            let oldEffort = session.effort
            let initialRequests = try await requests(fixture.state).count
            session.draft = "Draft survives browsing · λ"
            // First open and cancel without choosing; neither a request nor a draft
            // mutation may result from browsing the live agent's menu.
            let coldStarted = ContinuousClock.now
            runtime.chat.openModelPicker(session, column: .model)
            let cancelled = try XCTUnwrap(session.modelPicker)
            try await wait { !cancelled.loading }
            let coldDuration = coldStarted.duration(to: .now)
            XCTAssertNil(cancelled.error)
            XCTAssertFalse(cancelled.models.isEmpty)
            runtime.chat.closeModelPicker(session)
            try await wait { session.modelPicker == nil }
            XCTAssertEqual(session.model, "dispatch-fixture"); XCTAssertEqual(session.effort, oldEffort)
            XCTAssertEqual(session.draft, "Draft survives browsing · λ")
            let got2 = try await requests(fixture.state)
            XCTAssertEqual(try got2.count, initialRequests)
            if backend == "local" {
                app.window.makeKeyAndOrderFront(nil)
                session.focusRequest = System.uuid()
                try await Task.sleep(for: .milliseconds(350))
                NSApp.sendEvent(TerminalTestSupport.keyEvent(46, "M", in: app.window, modifiers: [.command, .shift]))
            } else { runtime.chat.openModelPicker(session, column: .model) }
            try await wait { session.modelPicker != nil }
            let picker = try XCTUnwrap(session.modelPicker)
            try await wait { !picker.loading }
            XCTAssertNil(picker.error)
            let target = try model(picker, "gpt-5.6-sol")
            if backend == "local" {
                try await Task.sleep(for: .milliseconds(250))
                for _ in picker.models.indices where picker.highlightedModel != target {
                    NSApp.sendEvent(TerminalTestSupport.keyEvent(125, "\u{f701}", in: NSApp.keyWindow))
                }
                XCTAssertEqual(picker.highlightedModel, target)
                NSApp.sendEvent(TerminalTestSupport.keyEvent(36, "\r", in: NSApp.keyWindow))
            } else { picker.selectModel(target) }
            try await wait { !picker.loading }
            XCTAssertNil(picker.error)
            XCTAssertEqual(session.model, "dispatch-fixture", "Browsing a model must not publish unconfirmed settings")
            XCTAssertTrue(picker.efforts.contains { $0.effort == "ultra" })
            if backend == "local" {
                try await Task.sleep(for: .milliseconds(250))
                XCTAssertEqual(picker.column, .effort)
                NSApp.sendEvent(TerminalTestSupport.keyEvent(48, "\t", in: NSApp.keyWindow))
                XCTAssertEqual(picker.column, .model)
                NSApp.sendEvent(TerminalTestSupport.keyEvent(48, "\t", in: NSApp.keyWindow))
                XCTAssertEqual(picker.column, .effort)
                var captured = false
                for popup in NSApp.windows where popup.isVisible && popup !== app.window && popup.contentView != nil {
                    let snapshot = try await PresentationTestSupport.capture(popup)
                    if try snapshot.text().contains("EFFORT") {
                        try PresentationTestSupport.save(snapshot.bitmap, named: "model-effort-picker", in: "chat-model-validation")
                        captured = true
                    }
                }
                XCTAssertTrue(captured, "The real two-column popover must be visible")
            }
            picker.selectEffort(try XCTUnwrap(picker.efforts.first { $0.effort == "low" }))
            try await wait { session.modelPicker == nil || picker.error != nil }
            XCTAssertNil(picker.error)
            XCTAssertEqual(session.model, "gpt-5.6-sol"); XCTAssertEqual(session.effort, "low")
            XCTAssertEqual(session.draft, "Draft survives browsing · λ")
            XCTAssertTrue(session.showChat)
            let got3 = try await requests(fixture.state)
            XCTAssertEqual(try got3.count, initialRequests)
            var cachedDurations: [Double] = []
            for column in [ChatModelPicker.Column.model, .effort, .model, .effort] {
                let started = ContinuousClock.now
                runtime.chat.openModelPicker(session, column: column)
                let cached = try XCTUnwrap(session.modelPicker)
                let duration = started.duration(to: .now).components
                cachedDurations.append(Double(duration.seconds) + Double(duration.attoseconds) / 1e18)
                XCTAssertFalse(cached.loading, "Cached \(column) choices are available synchronously on \(backend)")
                XCTAssertFalse(cached.models.isEmpty); XCTAssertFalse(cached.efforts.isEmpty)
                XCTAssertEqual(cached.models.filter(\.current).map(\.name), [try model(cached, "gpt-5.6-sol")])
                XCTAssertEqual(cached.efforts.filter(\.current).compactMap(\.effort), ["low"])
                try await Task.sleep(for: .milliseconds(80))
                if !runtime.helpers.values.contains(where: { $0.holding(id) }) { XCTAssertFalse(terminal.agentMenuScreen.contains("Select Model"), "Browsing cached choices must leave the live terminal alone") } // A held terminal (terminals.follow) still shows the last walk.
                runtime.chat.closeModelPicker(session)
                XCTAssertNil(session.modelPicker, "Cached dismissal is immediate")
            }
            let timings: [String: Any] = ["backend": backend,
                "cold_choices_seconds": Double(coldDuration.components.seconds) + Double(coldDuration.components.attoseconds) / 1e18,
                "cached_choices_seconds": cachedDurations,
                "measurement": "Options available to the native picker; excludes popover animation"]
            let timingDirectory = CodexTestSupport.root.appendingPathComponent("build/chat-model-cache-validation")
            try FileManager.default.createDirectory(at: timingDirectory, withIntermediateDirectories: true)
            try JSONSerialization.data(withJSONObject: timings, options: [.prettyPrinted, .sortedKeys])
                .write(to: timingDirectory.appendingPathComponent("\(backend).json"))
            if backend == "local" {
                // Native /model changes do not always append a turn context. The
                // live picker must supersede an absent or older footer baseline.
                session.model = "older-model"; session.effort = "high"
            }
            runtime.chat.openModelPicker(session, column: .effort, cycle: true)
            let cycle = try XCTUnwrap(session.modelPicker)
            try await wait { session.modelPicker == nil || cycle.error != nil }
            XCTAssertNil(cycle.error)
            XCTAssertEqual(session.effort, "medium")
            session.draft = "model selection reaches the endpoint"; runtime.chat.sendFromComposer(session)
            try await wait {
                !session.busy && !session.awaitingPromptAck && session.submissionID == nil
                    && session.draft.isEmpty && session.turns.flatMap(\.items).contains { $0.text == "Local fixture reply: model selection reaches the endpoint" }
            }
            let got4 = try await requests(fixture.state)
            let body = try XCTUnwrap(try got4.last?["body"] as? [String: Any])
            XCTAssertEqual(body["model"] as? String, "gpt-5.6-sol")
            XCTAssertEqual((body["reasoning"] as? [String: Any])?["effort"] as? String, "medium")
            XCTAssertEqual(session.model, "gpt-5.6-sol"); XCTAssertEqual(session.effort, "medium")
            if backend == "ssh-tmux" {
                // Reopen without waiting for the outgoing popover animation, and
                // resize the terminal while its native menu is being populated.
                for (index, effort) in ["high", "xhigh", "low", "medium"].enumerated() {
                    runtime.chat.openModelPicker(session, column: .effort)
                    let repeated = try XCTUnwrap(session.modelPicker)
                    app.window.setContentSize(NSSize(width: index.isMultiple(of: 2) ? 1140 : 1120, height: 740))
                    try await wait { !repeated.loading }
                    XCTAssertNil(repeated.error)
                    repeated.selectEffort(try XCTUnwrap(repeated.efforts.first { $0.effort == effort }))
                    try await wait { session.modelPicker == nil || repeated.error != nil }
                    XCTAssertNil(repeated.error)
                    XCTAssertEqual(session.effort, effort)
                }
            }
            if backend == "local" {
                // The advanced list uses a conversation-only confirmation for
                // Ultra. No model request is needed to apply or inspect it.
                runtime.chat.openModelPicker(session, column: .effort)
                let advanced = try XCTUnwrap(session.modelPicker)
                try await wait { !advanced.loading }
                advanced.selectEffort(try XCTUnwrap(advanced.efforts.first { $0.effort == "ultra" }))
                try await wait { session.modelPicker == nil || advanced.error != nil }
                XCTAssertNil(advanced.error)
                XCTAssertEqual(session.effort, "ultra")
                TerminalTestSupport.key(48, "\t", terminal, modifiers: .shift)
                try await wait { terminal.agentMenuScreen.contains("Plan mode") }
                runtime.chat.openModelPicker(session, column: .effort)
                let plan = try XCTUnwrap(session.modelPicker)
                try await wait { !plan.loading }
                plan.selectEffort(try XCTUnwrap(plan.efforts.first { $0.effort == "low" }))
                try await wait { !plan.loading }
                XCTAssertNil(plan.error)
                XCTAssertFalse(plan.scope.isEmpty)
                XCTAssertEqual(session.effort, "ultra", "Scope must be chosen explicitly")
                plan.selectScope(try XCTUnwrap(plan.scope.first))
                try await wait { session.modelPicker == nil || plan.error != nil }
                XCTAssertNil(plan.error)
                XCTAssertEqual(session.effort, "low")
            }
            passed = testRun?.failureCount == 0
            phaseTimings.begin("teardown")
            await AppReplay.retire { await app.close().value }
        } catch {
            phaseTimings.begin("teardown")
            await AppReplay.retire { await app.close().value }
            throw error
        }
    }

    private func requests(_ state: URL) async throws -> [[String: Any]] {
        try await CodexTestSupport.conversationRequests(in: state)
    }
}
