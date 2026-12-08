import DispatchWire
import Foundation
import XCTest
@testable import DispatchMobile

enum ChatFixture {
    static func pages(_ name: String) throws -> [[String: Any]] {
        let url = System.checkout.appendingPathComponent("Mobile/Tests/Fixtures/Chat/\(name).json")
        return try JSONSerialization.jsonObject(with: Data(contentsOf: url)) as! [[String: Any]]
    }

    static func records(_ name: String) throws -> [[String: Any]] {
        try pages(name).flatMap { $0["records"] as! [[String: Any]] }
    }

    static func state(_ name: String) throws -> [String: Any] {
        try pages(name).first?["state"] as? [String: Any] ?? [:]
    }

    static let node = "tmux:s:$0:%7"
    /// What the real Claude fixture asks to run for a prompt that says "tool" and "permission" (scripts/claude_fixture.py):
    /// a file write, so Claude Code asks for approval (its read-only `printf` for a plain "tool" prompt runs unasked).
    static let permissionPrompt = "Use the tool with permission to write the fixture marker"
    static let permissionCommand = #"python3 -c "from pathlib import Path; Path('dispatch-approval-marker').write_text('approved')""#

    nonisolated(unsafe) static let binding: [String: Any] = ["session": "00000000-0000-4000-8000-000000000201", "transcript": "/work/t.jsonl",
                                         "pid": 4242, "start": [946719000, 0], "executable": "/usr/local/bin/claude"]

    static var topologyBinding: HelperChat.Binding {
        try! JSONDecoder().decode(HelperChat.Binding.self, from: JSONSerialization.data(withJSONObject: binding))
    }

    /// The old JSON `chat.history` notification `chat.open` published (upstream's helper/core chat.rs, a scripted helper's here): first with
    /// `history_pending` and the state, then with the page.
    static func history(terminal: UInt64 = 7, session: String = "00000000-0000-4000-8000-000000000201", key: String = "claude",
                        records: [[String: Any]] = [], earlier: String? = nil, state: [String: Any]? = nil,
                        pending: Bool = false, binding: [String: Any] = binding) -> [String: Any] {
        var value: [String: Any] = [
            "terminal": terminal, "binding": binding, "session": session, "label": key == "claude" ? "Claude Code" : "Codex",
            "key": key, "commands": [], "native_queue": false, "state": state ?? NSNull(), "state_error": NSNull(),
            "records": records, "earlier": earlier ?? NSNull(), "history_error": NSNull(), "history_pending": pending,
            "capabilities": ["state", "history"]]
        if pending { value["records"] = [] }
        return value
    }

    static func state(busy: Bool, activity: String? = nil, attention: String? = nil, model: String = "fable-5.1",
                      effort: String = "high") -> [String: Any] {
        ["busy": busy, "activity": activity ?? NSNull(), "model": model, "model_label": NSNull(), "effort": effort,
         "usage": NSNull(), "goal": NSNull(), "draft": NSNull(), "attention": attention ?? NSNull(), "leaf": NSNull(),
         "dialog": NSNull(), "title": NSNull(), "version": NSNull(), "pending": false, "compacting": false,
         "service_tier": NSNull(), "mode": NSNull(), "agents": []]
    }

    /// A record in the helper's shape.
    static func record(_ id: String, _ kind: String, turn: String, text: String = "", time: Int64? = nil,
                       completed: Bool = true) -> [String: Any] {
        ["id": id, "turn": turn, "kind": kind, "text": text, "title": "", "output": "", "blocks": [], "completed": completed,
         "exit_code": NSNull(), "patch": NSNull(), "documents": [], "tool": NSNull(), "inline_reasoning": false,
         "time_ms": time ?? NSNull(), "position": NSNull()]
    }

    /// The approval Claude Code's PermissionRequest hook becomes (helper/harnesses/claude/src/hooks.rs), for the real
    /// hook input of DispatchTests/Fixtures/hooks-observed-0.153.2.json; `options` adds a session-scoped choice.
    static func approval(id: String = "approval-1", options: [String] = ["Allow", "Deny", "Terminal"]) -> [String: Any] {
        // The hook's text is "<tool>\n<input>" (hooks.rs `operation`).
        let operation = "Bash\n" + #"{"command":"printf 'DISPATCH_LOCAL_TOOL_OK\\n'","description":"Allow the local fixture to print its test marker?"}"#
        return ["id": id, "key": NSNull(), "approval": true, "blocking": true, "turn": NSNull(), "record": NSNull(),
                "questions": [["id": "approval", "header": "Bash", "text": operation, "secret": false, "multiple": false,
                               "custom": false, "options": options.map { ["id": $0, "label": $0, "detail": NSNull()] },
                               "blocks": [["kind": "code", "language": "json", "text": operation]]]]]
    }

    static func sent(written: Bool = true, mayHaveSent: Bool = false, reason: String? = nil) -> [String: Any] {
        ["written": written, "may_have_sent": mayHaveSent, "reason": reason ?? NSNull()]
    }

    static func queued(_ id: String, _ text: String, revision: UInt64 = 1, paused: String? = nil) -> [String: Any] {
        ["id": id, "mode": "prompt", "revision": revision, "preview": [["kind": "text", "text": text]], "editable": true,
         "editing": false, "paused": paused ?? NSNull(), "error": NSNull()]
    }
}

/// Real conversations for the 0.1.9 cases that ran on its scripted helper: the fixture's host, Claude Code against the
/// fixture's Messages API, and its transcript written by `chat-thread` (Claude paused; restored at the case's end).
@MainActor
extension XCTestCase {
    /// A session of `row`'s conversation, its terminal and chat known, its host not reached: before its `chat.open`.
    func unopened(_ row: Api.ChatRow, key: ChatConversationKey? = nil, presence: (any ChatTerminalPresence)? = nil,
                  outbox: ChatOutbox = ChatOutbox(store: ChatOutboxMemoryStore())) -> MobileChatSession {
        let chat = MobileChatSession(key: key ?? ChatConversationKey(host: UUID(), node: "native:\(row.terminal ?? 0)"),
                                     hostName: "fixture", presence: presence,
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: outbox)
        chat.update(terminal: row.terminal.map(UInt64.init), chat: row.chat)
        addTeardownBlock { @MainActor in chat.update(link: .disconnected, route: nil) }
        return chat
    }

    /// A Claude Code conversation on `route` (`TestSupport.claude`), read once: its conversation's name.
    func claudeConversation(_ prompt: String, route: UInt64) async throws -> (row: Api.ChatRow, conversation: String) {
        let row = try await TestSupport.claude(prompt, route: route)
        let probe = unopened(row)
        try await TestSupport.open(probe, row, route: route)
        try await TestSupport.eventually(timeout: .seconds(30)) { probe.transcript.rows.count == 2 && !probe.working }
        let conversation = try XCTUnwrap(probe.conversation)
        probe.update(link: .disconnected, route: nil)
        return (row, conversation)
    }

    /// The conversation's transcript is `records` (native Claude rows), its agent idle and paused.
    func writeTranscript(_ conversation: String, _ records: [[String: Any]]) async throws {
        if !written.contains(conversation) {
            written.insert(conversation)
            addTeardownBlock { try await TestSupport.thread(conversation, "restore") }
            try await TestSupport.thread(conversation, "open")
        }
        let request: [String: Any] = ["session": conversation, "action": "transcript", "records": records]
        try await TestSupport.ask("chat-thread", text: String(decoding: try JSONSerialization.data(withJSONObject: request, options: [.sortedKeys]), as: UTF8.self))
        try await TestSupport.thread(conversation, "idle")
    }

    private var written: Set<String> {
        get { ChatThreads.written[ObjectIdentifier(self)] ?? [] }
        set { ChatThreads.written[ObjectIdentifier(self)] = newValue }
    }
}

@MainActor
enum ChatThreads {
    fileprivate static var written: [ObjectIdentifier: Set<String>] = [:]

    /// `count` finished turns of native Claude rows from `first` on: a prompt and its answer, `answer` words long.
    static func turns(_ count: Int, from first: Int = 0, prompt: String = "Question", answer: String = "Answer",
                      at start: TimeInterval = 946_719_000) -> [[String: Any]] {
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return (first..<first + count).flatMap { turn -> [[String: Any]] in
            let time = Date(timeIntervalSince1970: start + Double(turn))
            return [["type": "user", "uuid": "u\(turn)", "promptId": "t\(turn)", "timestamp": formatter.string(from: time),
                     "message": ["role": "user", "content": "\(prompt) \(turn)"]],
                    ["type": "assistant", "uuid": "a\(turn)", "timestamp": formatter.string(from: time.addingTimeInterval(0.5)),
                     "message": ["role": "assistant", "model": "fable-5.1", "stop_reason": "end_turn",
                                 "content": [["type": "text", "text": "\(answer) \(turn)"]]]]]
        }
    }
}

/// Stock XCTest setup vocabulary only. It translates fixture values to the current generated peer API;
/// the app sees only the same typed call/results and notifications as it does on a live route.
@MainActor
final class ScriptedHelper {
    struct Request {
        let id: UInt64
        let method: String
        let params: [String: Any]
    }
    enum Reply {
        case result(Any), error(code: String, message: String), open
        static func failure(code: String, message: String) -> Reply { .error(code: code, message: message) }
    }

    private(set) var client: UInt64 = 0
    private var handler: (Request) -> Reply
    private var log: [Request] = []
    private var listing: UInt32?
    private var rows: UInt32?
    private var value = Api.ChatValue()
    private var records: [Api.ChatRecord]?
    private var serial: UInt64 = 0
    private var ready: Task<Void, Never>?

    init(_ handler: @escaping (Request) -> Reply = { _ in .result(NSNull()) }) {
        self.handler = handler
        client = AppHelper.openScriptedRoute { [weak self] bytes in
            Task { @MainActor in self?.receive(bytes) }
        }
        ready = Task { [client] in await AppHelper.prepareScriptedRoute(client) }
    }
    deinit { AppHelper.closeScriptedRoute(client) }
    static func scripted(_ script: @escaping (Request) -> Reply?) -> ScriptedHelper { .init { script($0) ?? .open } }
    func script(_ handler: @escaping (Request) -> Reply) { self.handler = handler }
    func requests(_ method: String) -> [Request] { log.filter { $0.method == method } }
    func subscription(_ method: String) -> UInt64? { requests(method).last?.id }
    func wait(for method: String) async throws -> [Request] {
        try await TestSupport.eventually(diagnostic: "No scripted request for \(method)") { !self.requests(method).isEmpty }
        return requests(method)
    }
    func close() { AppHelper.closeScriptedRoute(client) }

    private func receive(_ bytes: [UInt8]) {
        // The link's scripted writer sends one complete sized envelope per callback.
        guard case .call(let call)? = bytes.withUnsafeBytes({ raw -> Api.Envelope? in
            var c = WireCursor(raw)
            return c.nested(Api.Envelope.body)
        }), let command = call.params.withUnsafeBytes({ Api.Command.read(call.part, call.command, $0) }) else { return }
        Task { @MainActor in
            await ready?.value
            let result = answer(command, call: call.call)
            emit(.result(.init(route: client, call: call.call, outcome: result)))
        }
    }

    private func reply(_ id: UInt64, _ method: String, _ params: [String: Any] = [:]) -> Reply {
        let request = Request(id: id, method: method, params: params)
        log.append(request)
        return handler(request)
    }

    private func outcome<C: Api.Call>(_ command: C.Type, _ reply: Reply, convert: (Any) -> C.Result) -> Api.Outcome {
        switch reply {
        case .error(let code, let message): .error("\(code): \(message)")
        case .result(let raw): .ok(WireWriter.encode { C.writeResult(convert(raw), &$0) })
        case .open: .unsupported
        }
    }

    private func answer(_ command: Api.Command, call: UInt64) -> Api.Outcome {
        switch command {
        case .chat(.open(let p)):
            switch p.key {
            case .chat:
                listing = p.object
                rows = nil
                records = nil
                value = Api.ChatValue()
                _ = reply(call, "chat.open")
                if case .result(let raw) = reply(call, "queue.list") {
                    value.queue = (raw as? [[String: Any]] ?? []).map(Self.queued)
                }
            case .open:
                rows = p.object
                publishRows()
            default: return .unsupported
            }
            return .ok([])
        case .chat(.command(let p)):
            return outcome(Api.Commands.ChatCommand.self, reply(call, "chat.command", ["text": p.text])) {
                .sent(Self.sent(($0 as? [String: Any])?["sent"] as? [String: Any] ?? [:]))
            }
        case .chat(.send(let p)):
            return outcome(Api.Commands.ChatSend.self, reply(call, "chat.send", ["text": p.text])) {
                Self.sent($0 as? [String: Any] ?? [:])
            }
        case .chat(.answer):
            return outcome(Api.Commands.ChatAnswer.self, reply(call, "interactions.answer")) {
                Self.sent($0 as? [String: Any] ?? [:])
            }
        case .chat(.queueAdd(let p)):
            return outcome(Api.Commands.ChatQueueAdd.self, reply(call, "queue.add", ["text": p.text])) { raw in
                let item = Self.queued(raw as? [String: Any] ?? [:])
                value.queue.append(item)
                publishListing()
                return item
            }
        case .chat(.queueEdit(let p)) where p.text == nil:
            return outcome(Api.Commands.ChatQueueEdit.self, reply(call, "queue.remove", ["id": p.item])) { _ in () }
        case .mux(.open(let p)) where p.key == .backends:
            guard case .result(let kinds as [Api.MuxMultiplexer]) = reply(call, "multiplexers.list"),
                  case .result(let backends as [Api.MuxBackend]) = reply(call, "backends.list") else { return .unsupported }
            emit(.mux(.backends(.init(object: p.object, version: 1, backends: .init(multiplexers: kinds, backends: backends)))))
            return .ok([])
        case .chat(.background), .chat(.close), .mux(.close): return .ok([])
        default: return .unsupported
        }
    }

    func notify(_ id: UInt64, _ method: String, _ raw: [String: Any]) {
        guard id == subscription("chat.open") else { return }
        switch method {
        case "chat.history":
            let binding = raw["binding"] as? [String: Any] ?? [:]
            let key = raw["key"] as? String ?? ""
            value.key = key
            value.harness = raw["label"] as? String ?? key
            value.conversation = (raw["session"] as? String).flatMap { $0.isEmpty ? nil : $0 }
            value.transcript = (binding["transcript"] as? String).map { Array($0.utf8) }
            let decoded = try? JSONDecoder().decode(HelperChat.Binding.self, from: JSONSerialization.data(withJSONObject: binding))
            value.process = decoded.flatMap(Self.process)
            value.commands = raw["commands"] as? [String] ?? []
            if let state = raw["state"] as? [String: Any] { apply(state) }
            if raw["history_pending"] as? Bool != true {
                records = (raw["records"] as? [[String: Any]] ?? []).map(Self.record)
            }
            publishListing()
            publishRows()
        case "chat.state":
            apply(raw["state"] as? [String: Any] ?? [:]); publishListing()
        case "interaction.opened":
            let i = raw["interaction"] as? [String: Any] ?? [:]
            let questions = (i["questions"] as? [[String: Any]] ?? []).map { q in
                Api.ChatQuestion(id: q["id"] as? String ?? "", header: q["header"] as? String ?? "", text: q["text"] as? String ?? "",
                                 secret: q["secret"] as? Bool ?? false, multiple: q["multiple"] as? Bool ?? false, custom: q["custom"] as? Bool ?? false)
            }
            value.interactions.append(.init(id: i["id"] as? String ?? "", approval: i["approval"] as? Bool ?? false,
                                            blocking: i["blocking"] as? Bool ?? false, questions: questions))
            publishListing()
        default: XCTFail("Untranslated script notification: \(method)")
        }
    }

    private func apply(_ state: [String: Any]) {
        value.busy = state["busy"] as? Bool ?? false
        value.activity = state["activity"] as? String
        value.model = state["model"] as? String
        value.effort = state["effort"] as? String
        value.attention = state["attention"] as? String
        value.dialog = state["dialog"] as? String
        value.goal = (state["goal"] as? [String: Any]).map {
            .init(objective: $0["objective"] as? String ?? "", status: $0["status"] as? String ?? "",
                  tokens: $0["tokensUsed"] as? UInt64, seconds: $0["timeUsedSeconds"] as? UInt32)
        }
    }

    static func process(_ binding: HelperChat.Binding) -> Api.ChatProcess? {
        binding.pid.flatMap(UInt32.init(exactly:)).map {
            .init(pid: $0, start: binding.start ?? [], executable: binding.executable ?? "")
        }
    }

    nonisolated static func kind(_ name: String) -> Api.MuxKind { name == "tmux" ? .tmux : name == "herdr" ? .herdr : .native }
    private static func sent(_ raw: [String: Any]) -> Api.ChatSent {
        .init(written: raw["written"] as? Bool ?? false, uncertain: raw["may_have_sent"] as? Bool ?? false, reason: raw["reason"] as? String)
    }
    private static func queued(_ raw: [String: Any]) -> Api.ChatQueued {
        .init(id: raw["id"] as? String ?? "", mode: .prompt, revision: raw["revision"] as? UInt64 ?? 0,
              preview: (raw["preview"] as? [[String: Any]] ?? []).compactMap { ($0["text"] as? String).map { .text(.init(text: $0)) } },
              editable: raw["editable"] as? Bool ?? false, editing: raw["editing"] as? Bool ?? false)
    }
    private static func record(_ raw: [String: Any]) -> Api.ChatRecord {
        let name = raw["kind"] as? String
        let kind = [Api.ChatKind.turnStarted, .turnEnded, .user, .assistant, .reasoning, .tool, .notice, .output].first { $0.name == name } ?? .notice
        let content: [Api.ChatContent] = (raw["blocks"] as? [[String: Any]] ?? []).compactMap { block in
            let text = block["text"] as? String ?? ""
            switch block["kind"] as? String {
            case "image", "file": return .file(.init(image: block["kind"] as? String == "image", path: (block["path"] as? String).map { Array($0.utf8) }, name: text))
            case "code": return .code(.init(language: block["language"] as? String ?? "", text: text))
            case "markdown": return .markdown(.init(text: text))
            default: return nil
            }
        }
        return .init(id: raw["id"] as? String ?? "", turn: raw["turn"] as? String, kind: kind, text: raw["text"] as? String ?? "",
                     title: raw["title"] as? String ?? "", content: content, completed: raw["completed"] as? Bool ?? false,
                     timeMs: raw["time_ms"] as? Int64)
    }

    /// What the helper sends in place of a chat's listing larger than its link carries: the listing with its error.
    func sendTooLargeListing() {
        guard let listing else { return }
        serial += 1
        let replaced = Api.ChatListing(error: "too_large: the value is larger than the link carries (12000000 bytes)")
        emit(.chat(.listing(.init(object: listing, version: serial, listing: replaced))))
    }
    /// Whether the chat's open records are asked for.
    var recordsOpen: Bool { rows != nil }
    /// What the helper sends in place of a chat's open records larger than its link carries: the records absent.
    func sendTooLargeRecords() {
        guard let rows else { return }
        serial += 1
        emit(.chat(.records(.init(object: rows, version: serial, records: nil))))
    }

    private func publishListing() {
        guard let listing else { return }
        serial += 1
        emit(.chat(.listing(.init(object: listing, version: serial, listing: .init(value: value)))))
    }
    private func publishRows() {
        guard let rows, let records else { return }
        serial += 1
        emit(.chat(.records(.init(object: rows, version: serial, records: .init(records: records)))))
    }
    private func emit(_ notify: Api.Notify) {
        emit(.notify(.init(route: client, part: notify.id.part, notify: notify.id.id, data: notify.encoded())))
    }
    private func emit(_ envelope: Api.Envelope) {
        AppHelper.receiveScripted(WireWriter.encode { w in w.sized { envelope.write(&$0) } }, route: client)
    }
}

/// Old stock fixture names, mapped to the generated chat and route IDs. Production never uses these.
enum HelperTopology { typealias Binding = HelperChat.Binding }

@MainActor
extension MobileChatSession {
    func update(link: HostLink, client: UInt64?) { update(link: link, route: client) }
    func update(terminal: UInt64, binding: HelperChat.Binding) {
        update(terminal: terminal, chat: binding.session.isEmpty ? 1 : 2, process: ScriptedHelper.process(binding))
    }
}

@MainActor
extension MobileChatSession {
    static func scripted(_ helper: ScriptedHelper, host: UUID = UUID(), outbox: ChatOutbox = ChatOutbox(store: ChatOutboxMemoryStore()),
                         drafts: ChatDraftRepository = ChatDraftRepository(store: ChatDraftMemoryStore()),
                         presence: (any ChatTerminalPresence)? = nil, connected: Bool = true) -> MobileChatSession {
        let session = MobileChatSession(key: ChatConversationKey(host: host, node: ChatFixture.node), hostName: "mba2",
                                        presence: presence, drafts: drafts, outbox: outbox)
        session.update(terminal: 7, binding: ChatFixture.topologyBinding)
        if connected { session.update(link: .connected, client: helper.client) }
        else { session.update(link: .reconnecting(attempt: 1, since: Date()), client: nil) }
        return session
    }
}

extension TabsFixtures {
    static func workspace(client: UInt64) -> MobileWorkspace { workspace(route: client) }
}

extension MultiplexerChoice {
    static func available(multiplexers: [TabsMultiplexer], backends: [HelperBackend]) -> [MultiplexerChoice] {
        let kinds = multiplexers.filter { $0.installed != false }.map {
            Api.MuxMultiplexer(kind: ScriptedHelper.kind($0.name), version: $0.version, external: $0.external, program: $0.program)
        }
        let available = backends.map {
            Api.MuxBackend(id: UInt16(clamping: $0.mux), kind: .init(rawValue: UInt16(clamping: $0.mux)), name: $0.label, default: $0.isDefault == true)
        }
        return self.available(.init(multiplexers: kinds, backends: available))
    }
}

extension ReviewSendingTests {
    func testABusyQueueRemoveIsNotAWithdrawal() async throws {
        let helper = ScriptedHelper()
        helper.script { request in
            switch request.method {
            case "chat.open": .open
            case "queue.list": .result([Any]())
            case "queue.add": .result(ChatFixture.queued("held-1", request.params["text"] as! String))
            case "queue.remove": .error(code: "busy", message: "The message is being typed.")
            default: .result(NSNull())
            }
        }
        let outbox = ChatOutbox(store: ChatOutboxMemoryStore())
        let session = try await busySession(helper, outbox: outbox)
        let (review, outlet) = fixture()
        review.outlet.send = { text, _ in await MobileComposition.send(text, to: session) }
        await review.send(to: target(), context: context(review))
        try await TestSupport.eventually { session.queueItems.first?.helperID == "held-1" }
        let id = try XCTUnwrap(review.watch?.events.first?.id)
        XCTAssertEqual(review.watch?.open(at: now).count, 1, "queued: the watch offers Undo")
        let watchUndo = await review.watch?.undo(id)
        XCTAssertEqual(watchUndo?.failureValue, .tooLate, "the helper refused")
        XCTAssertTrue(review.repository.review(place.scope).isEmpty, "the agent gets it: the comments stay sent")
        await review.undo(place)
        XCTAssertEqual(helper.requests("queue.remove").count, 2)
        XCTAssertEqual(review.repository.review(place.scope).comments.count, 3)
        XCTAssertEqual(review.notices[place], "Already sent · comments restored")
        XCTAssertEqual(session.queueItems.count, 1, "still queued: the helper sends it")
        _ = outlet
    }

    private func fixture() -> (MobileReview, ScriptedOutlet) { stockOutletFixture() }

    private func busySession(_ helper: ScriptedHelper, outbox: ChatOutbox) async throws -> MobileChatSession {
        try await verifiedSession(helper, outbox: outbox, busy: true)
    }

    private func verifiedSession(_ helper: ScriptedHelper, outbox: ChatOutbox, busy: Bool) async throws -> MobileChatSession {
        let session = MobileChatSession.scripted(helper, outbox: outbox)
        try await TestSupport.eventually { helper.subscription("chat.open") != nil }
        let id = try XCTUnwrap(helper.subscription("chat.open"))
        let conversation = "00000000-0000-4000-8000-000000000201"
        helper.notify(id, "chat.history", ChatFixture.history(session: conversation, state: ChatFixture.state(busy: busy), pending: true))
        helper.notify(id, "chat.history", ChatFixture.history(session: conversation, records: []))
        try await TestSupport.eventually { session.phase == .verified && !session.loadingHistory }
        XCTAssertEqual(session.route(steer: false), busy ? .queue : .prompt)
        return session
    }
}
