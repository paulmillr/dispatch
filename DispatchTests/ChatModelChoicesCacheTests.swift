import DispatchCore
import XCTest
@testable import DispatchApp

@MainActor
final class ChatModelChoicesCacheTests: RecordedCase {
    func testClaudeCanonicalModelAliasesReuseChoicesAndExpireWithCatalog() {
        var now = Date(timeIntervalSince1970: 1_000_000)
        let cache = ChatModelChoicesCache(now: { now }), agent = MenuFixture()
        cache.store(models: agent.models, quickModels: [])
        cache.store(efforts: agent.efforts, for: "model-a")
        cache.rememberAlias("provider/model-a", menuName: "model-a")
        let picker = ChatModelPicker(model: "provider/model-a", effort: "high", column: .effort, cache: cache,
            transport: .init(
                catalog: { XCTFail("Cached browsing must not request catalog"); throw HerdrFailure("unexpected") },
                efforts: { _ in XCTFail("Cached browsing must not request efforts"); throw HerdrFailure("unexpected") },
                select: { _, _ in XCTFail("Browsing must not change selection"); throw HerdrFailure("unexpected") }),
            tracks: false,
            confirmed: { _, _ in XCTFail("Browsing must not change selection") }, finished: { _ in })
        picker.start()
        XCTAssertFalse(picker.loading); XCTAssertEqual(picker.selectedModel, "model-a")
        XCTAssertFalse(picker.efforts.isEmpty); picker.close()
        now += 86_400
        XCTAssertNil(cache.menuName(for: "provider/model-a"))
    }
    func testClaudeModelIDsFindTheirCachedRowWithoutAnAlias() {
        // Claude 2.1.302 rows name the model; older ones name an alias the detail describes. A model set in Terminal
        // (or read from a fresh session's banner) arrives as its ID and must not send the picker back to the menu.
        let rows: [[AgentModelMenu.Choice]] = [
            [.init(number: 1, name: "Default", detail: "Opus 5.5 · Best for everyday, complex tasks", current: false, isDefault: true),
             .init(number: 2, name: "Opus 5.5", detail: "For complex work and everyday tasks", current: true, isDefault: false),
             .init(number: 3, name: "Sonnet 5.5", detail: "Most efficient for simpler tasks", current: false, isDefault: false)],
            [.init(number: 1, name: "Default", detail: "Use the default model (currently Opus 5.5)", current: false, isDefault: true),
             .init(number: 2, name: "Opus", detail: "Opus 5.5 · Most capable", current: true, isDefault: false),
             .init(number: 3, name: "Sonnet", detail: "Sonnet 5.5 · Most efficient", current: false, isDefault: false)]
        ]
        for models in rows {
            for (model, row) in [("claude-sonnet-5-5", models[2].name), ("claude-opus-5-5", models[1].name)] {
                let cache = ChatModelChoicesCache()
                cache.store(models: models, quickModels: [])
                let picker = ChatModelPicker(model: model, effort: nil, column: .model, cache: cache,
                    transport: .init(
                        catalog: { XCTFail("Cached browsing must not request catalog"); throw HerdrFailure("unexpected") },
                        efforts: { _ in XCTFail("Cached browsing must not request efforts"); throw HerdrFailure("unexpected") },
                        select: { _, _ in XCTFail("Browsing must not change selection"); throw HerdrFailure("unexpected") }),
                    tracks: false,
                    confirmed: { _, _ in XCTFail("Browsing must not change selection") }, finished: { _ in })
                picker.start()
                XCTAssertFalse(picker.loading)
                XCTAssertEqual(picker.selectedModel, row)
                XCTAssertEqual(picker.models.filter(\.current).map(\.name), [row])
                XCTAssertEqual(cache.menuName(for: model), row)
                picker.close()
            }
        }
    }

    func testTTLIsOneDayWithoutSlidingAndClockReversalExpires() {
        let origin = Date(timeIntervalSince1970: 1_000_000)
        var now = origin
        let cache = ChatModelChoicesCache(now: { now }), agent = MenuFixture()
        cache.store(models: agent.models, quickModels: [])
        cache.store(efforts: agent.efforts, for: "model-a")
        now = origin.addingTimeInterval(86_399)
        XCTAssertNotNil(cache.catalog); XCTAssertNotNil(cache.efforts(for: "model-a"))
        now = origin.addingTimeInterval(86_400)
        XCTAssertNil(cache.catalog); XCTAssertNil(cache.efforts(for: "model-a"))
        cache.store(models: agent.models, quickModels: [])
        now = now.addingTimeInterval(-1)
        XCTAssertNil(cache.catalog)
    }

    func testEffortTTLIsIndependentOfModelListRefresh() {
        var now = Date(timeIntervalSince1970: 1_000_000)
        let cache = ChatModelChoicesCache(now: { now }), agent = MenuFixture()
        cache.store(models: agent.models, quickModels: [])
        cache.store(efforts: agent.efforts, for: "model-a")
        now += 43_200
        cache.store(models: agent.models, quickModels: [])
        cache.store(efforts: agent.efforts, for: "model-b")
        now += 43_200
        XCTAssertNotNil(cache.catalog)
        XCTAssertNil(cache.efforts(for: "model-a"))
        XCTAssertNotNil(cache.efforts(for: "model-b"))
    }

    func testCacheBelongsToChatAndResetsWithAgentIdentity() {
        let session = ChatSession(id: System.uuid()), other = ChatSession(id: System.uuid()), agent = MenuFixture()
        let cache = session.modelChoices
        cache.prepare(for: session)
        cache.store(models: agent.models, quickModels: [])
        cache.prepare(for: session)
        XCTAssertNotNil(cache.catalog); XCTAssertNil(other.modelChoices.catalog)
        let changes: [(ChatSession) -> Void] = [
            { $0.sessionID = "another-conversation" },
            { $0.version = "new-agent-version" },
            { $0.agentID = "another-agent" },
            { $0.process = AgentProcess(executable: "/bin/codex", pid: 123, startedSeconds: 456, startedMicroseconds: 0) },
            { $0.process = AgentProcess(executable: "/bin/codex", pid: 123, startedSeconds: 789, startedMicroseconds: 0) }
        ]
        for change in changes {
            cache.store(models: agent.models, quickModels: [])
            change(session); cache.prepare(for: session)
            XCTAssertNil(cache.catalog)
        }
        cache.store(models: agent.models, quickModels: [])
        session.resetConversation()
        XCTAssertFalse(session.modelChoices === cache)
        XCTAssertNil(session.modelChoices.catalog)
    }

    func testChatsOfOneAgentVersionOnOneHostShareChoices() {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        defer { AppReplay.retire { chat.stop() } }
        var pid: pid_t = 100
        func session(_ agent: String = "claude", host: String? = nil, version: String? = "2.1.302", model: String? = "claude-opus-5-5") -> ChatSession {
            let session = ChatSession(id: System.uuid())
            session.agentID = agent; session.host = host; session.version = version
            if let model { session.model = model }
            session.sessionID = System.uuid().uuidString
            pid += 1
            session.process = AgentProcess(executable: "/bin/claude", pid: pid, startedSeconds: 1, startedMicroseconds: 0)
            return session
        }
        let first = chat.modelChoices(for: session())
        first.store(models: MenuFixture().models, quickModels: [])
        // Another chat (another conversation and process) of the same agent version on this Mac reuses the list.
        XCTAssertTrue(chat.modelChoices(for: session(model: "claude-sonnet-5-5")) === first)
        XCTAssertNotNil(chat.modelChoices(for: session()).catalog)
        for other in [session(host: "build-box"), session(version: "2.1.303"), session("codex")] {
            XCTAssertFalse(chat.modelChoices(for: other) === first)
            XCTAssertNil(chat.modelChoices(for: other).catalog)
        }
        // Until the agent reports its version and model the chat keeps its own list (no title stand-in aliases).
        for own in [session(version: nil), session(model: nil)] {
            XCTAssertTrue(chat.modelChoices(for: own) === own.modelChoices)
            XCTAssertNil(own.modelChoices.catalog)
        }
    }

    func testCachedModelAndEffortBrowsingSendsNoInputAndUpdatesCheckmarks() {
        let cache = ChatModelChoicesCache(), agent = MenuFixture()
        cache.store(models: agent.models, quickModels: [])
        cache.store(efforts: agent.efforts, for: "model-b")
        for column in [ChatModelPicker.Column.model, .effort] {
            // The stored rows mark model-a/high current; the session now uses b/low.
            let picker = agent.picker(cache: cache, model: "model-b", effort: "low", column: column)
            picker.start()
            XCTAssertFalse(picker.loading); XCTAssertNil(picker.error)
            XCTAssertEqual(picker.models.filter(\.current).map(\.name), ["model-b"])
            XCTAssertEqual(picker.efforts.filter(\.current).map(\.effort), ["low"])
            picker.selectModel("model-b")
            XCTAssertFalse(picker.loading)
            picker.close()
        }
        XCTAssertEqual(agent.catalogCalls, 0)
        XCTAssertEqual(agent.effortCalls, 0)
        XCTAssertEqual(agent.selectCalls, 0)
        XCTAssertEqual(agent.confirmations, 0)
        XCTAssertEqual(agent.finishes, 2)
    }

    func testFreshChoicesAreReusedAndExpiredChoicesReload() async throws {
        var now = Date(timeIntervalSince1970: 1_000_000)
        let cache = ChatModelChoicesCache(now: { now }), agent = MenuFixture()
        let first = agent.picker(cache: cache)
        first.start()
        try await settled(first)
        XCTAssertNotNil(cache.catalog); XCTAssertNil(cache.efforts(for: "model-a"))
        first.showColumn(.effort)
        try await settled(first)
        XCTAssertNotNil(cache.catalog); XCTAssertNotNil(cache.efforts(for: "model-a"))
        first.close()
        try await TestSupport.eventually { agent.finishes == 1 }
        let catalogs = agent.catalogCalls
        let cached = agent.picker(cache: cache)
        cached.start(); cached.close()
        XCTAssertEqual(agent.catalogCalls, catalogs)
        now += 86_400
        agent.modelNames.append("model-c")
        let refreshed = agent.picker(cache: cache)
        refreshed.start()
        try await settled(refreshed)
        XCTAssertEqual(refreshed.models.map(\.name), ["model-a", "model-b", "model-c"])
        XCTAssertEqual(agent.catalogCalls, 2)
        refreshed.close()
        try await TestSupport.eventually { agent.finishes == 3 }
    }

    func testCachedChoicesDoNotBypassIdentityFailureOrRetry() async throws {
        let cache = ChatModelChoicesCache(), agent = MenuFixture()
        cache.store(models: agent.models, quickModels: [])
        cache.store(efforts: agent.efforts, for: "model-a")
        var calls = 0
        let picker = ChatModelPicker(model: "model-a", effort: "high", column: .effort, cache: cache,
            transport: .init(
                catalog: { XCTFail("Cached catalog should be reused"); throw HerdrFailure("unexpected") },
                efforts: { _ in XCTFail("Cached efforts should be reused"); throw HerdrFailure("unexpected") },
                select: { _, _ in calls += 1; throw HerdrFailure("Agent changed") }),
            tracks: false,
            confirmed: { _, _ in XCTFail("Unverified selection") }, finished: { _ in })
        picker.start(); XCTAssertEqual(calls, 0)
        picker.selectEffort(try XCTUnwrap(picker.efforts.first { $0.effort == "low" }))
        try await TestSupport.eventually { !picker.loading }
        XCTAssertEqual(calls, 1); XCTAssertEqual(picker.error, "Agent changed")
        XCTAssertNil(cache.catalog)
        picker.close()
    }

    func testImmediateCancellationDoesNotStartLoadingAfterClose() async throws {
        let agent = MenuFixture()
        // Keep the transport owner observable after the cancelled task runs.
        let cancelled = agent.picker(cache: ChatModelChoicesCache())
        cancelled.start(); cancelled.close()
        await Task.yield()
        XCTAssertEqual(agent.catalogCalls, 0)
        XCTAssertEqual(agent.finishes, 1)
    }

    private func settled(_ picker: ChatModelPicker) async throws {
        try await TestSupport.eventually { !picker.loading }
        XCTAssertNil(picker.error)
    }

    @MainActor private final class MenuFixture {
        var modelNames = ["model-a", "model-b"]
        var effortNames = ["Low", "High"]
        var currentModel = "model-a", currentEffort = "high"
        var catalogCalls = 0, effortCalls = 0, selectCalls = 0
        var confirmations = 0, finishes = 0
        var confirmedModels: [String] = []
        var models: [AgentModelMenu.Choice] {
            modelNames.enumerated().map { .init(number: $0.offset + 1, name: $0.element, detail: "Model description",
                current: $0.element == currentModel, isDefault: $0.offset == 0) }
        }
        var efforts: [AgentModelMenu.Choice] {
            effortNames.enumerated().map { .init(number: $0.offset + 1, name: $0.element, detail: "Effort description",
                current: $0.element.lowercased() == currentEffort, isDefault: $0.offset == 0) }
        }
        func picker(cache: ChatModelChoicesCache, model: String = "model-a", effort: String = "high",
                    column: ChatModelPicker.Column = .model) -> ChatModelPicker {
            ChatModelPicker(model: model, effort: effort, column: column, cache: cache, transport: .init(
                catalog: {
                    self.catalogCalls += 1
                    return HelperChat.Menu(choices: self.modelNames.map { .init(id: $0, label: $0, detail: "Model description") },
                                           current: self.currentModel)
                }, efforts: { _ in
                    self.effortCalls += 1
                    return HelperChat.Menu(choices: self.effortNames.map { .init(id: $0.lowercased(), label: $0, detail: "Effort description") },
                                           current: self.currentEffort)
                }, select: { model, effort in
                    self.selectCalls += 1
                    self.currentModel = model; self.currentEffort = effort ?? self.currentEffort
                    return (model, effort)
                }), tracks: false,
                confirmed: { model, _ in self.confirmations += 1; self.confirmedModels.append(model) },
                finished: { _ in self.finishes += 1 })
        }
    }
}
