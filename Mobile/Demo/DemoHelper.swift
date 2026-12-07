#if DEBUG
import DispatchWire
import Foundation

/// The demo hosts' helper (`DemoScenario`), in process, on their routes (`DemoScenario.route`), which no helper has: each
/// agent pane's chat is its recorded conversation, moved so its last record lands `minutesAgo` before launch, with the
/// approval or question it waits on; each shell its recorded screen, a live tab appending its lines, typing echoing with a
/// fresh prompt on Return. Anything that would change a host is unavailable (AppHelper.call). 0.1.9's DemoHelper without
/// its wire: the chats go to ChatLink as chat.open shows them, the list is the host's chat list rows, the terminals are
/// ScriptedTerminalFeed's.
enum DemoHelper {
    private static let launched = Date()

    /// The demo host on `route`, if it is one.
    static func host(route: UInt64) -> DemoScenario.Host? {
        guard AppHelper.demoRoutes.contains(route) else { return nil }
        let hosts = DemoScenario.hosts(now: launched), index = Int(route - AppHelper.demoRoutes.lowerBound)
        return hosts.indices.contains(index) ? hosts[index] : nil
    }

    // MARK: Terminals

    /// A demo terminal's feed: its recorded screen, then a live tab's lines every 2 s; a shell echoes typing.
    static func feed(route: UInt64, terminal: UInt64) -> ScriptedTerminalFeed? {
        guard let content = host(route: route)?.terminals[terminal] else { return nil }
        let (name, live): (String, Bool) = switch content {
        case .shell(let name, let live): (name, live)
        case .agent(_, let agent, _, _): ("agent-\(agent.key)", false)
        }
        let screen = DemoScenario.terminal(name)
        var steps: [ScriptedTerminalFeed.Step] = [.output(screen), .attached]
        if live {
            let lines = DemoScenario.liveLines(name)
            for line in (0..<200).flatMap({ _ in lines }) { steps += [.pause(.seconds(2)), .output(Data((line + "\r\n").utf8))] }
        }
        var options = ScriptedTerminalFeed.Options()
        // A live tab's process owns its terminal, an agent's its own: only a shell echoes.
        options.echo = !live && !name.hasPrefix("agent-")
        options.prompt = String(decoding: screen, as: UTF8.self).components(separatedBy: "\n").last ?? "$ "
        return ScriptedTerminalFeed(steps, options: options)
    }

    // MARK: Chats

    private static func agent(route: UInt64, terminal: UInt64)
        -> (name: String, agent: DemoScenario.Agent, state: DemoScenario.State, minutesAgo: Double, cwd: String?)? {
        guard let host = host(route: route), case .agent(let name, let agent, let state, let minutesAgo)? = host.terminals[terminal] else { return nil }
        let key = host.sketch.ids.first { $0.value == terminal }?.key
        let cwd = host.sketch.spaces.flatMap(\.tabs).flatMap(\.panes).first { $0.key == key }?.cwd
        return (name, agent, state, minutesAgo, cwd)
    }

    /// The host's chat list: a row for each agent pane (its chat is the pane's id, as the sketch binds it).
    static func rows(route: UInt64) -> [Api.ChatRow]? {
        if route == ChatDemo.route {
            return stride(from: UInt64(11), through: 19, by: 2).map { terminal in
                let chat = ChatDemo.chat(screen: ChatDemo.shown, terminal: terminal)
                // app (the screen's thread) works in the list, whatever its thread shows.
                let working = terminal == 11 ? ChatDemo.working() : nil
                return Api.ChatRow(chat: UInt32(terminal), terminal: UInt16(terminal), harness: chat.value.key, busy: working != nil || chat.value.busy,
                                   attention: chat.value.attention, preview: working?.preview ?? chat.records.last { $0.kind == "assistant" }?.text,
                                   timeMs: working?.time ?? chat.records.compactMap(\.time_ms).max(), waiting: chat.value.attention != nil)
            }
        }
        guard let host = host(route: route) else { return nil }
        return host.terminals.keys.sorted().compactMap { terminal in
            guard let chat = agent(route: route, terminal: terminal), let id = UInt16(exactly: terminal) else { return nil }
            let records = records(route: route, terminal: terminal)
            let value = value(chat.agent, chat.state, conversation: chat.name)
            return Api.ChatRow(chat: UInt32(id), terminal: id, harness: chat.agent.key, cwd: chat.cwd.map { Array($0.utf8) },
                               busy: value.busy, attention: value.attention,
                               preview: records.last { $0.kind == "assistant" && !$0.text.isEmpty }?.text,
                               timeMs: records.compactMap(\.time_ms).max(), waiting: !value.interactions.isEmpty)
        }
    }

    /// A demo agent pane's chat as chat.open would show it: its state, interactions and records.
    static func chat(route: UInt64, terminal: UInt64) -> (value: Api.ChatValue, records: [HelperChat.Record])? {
        if route == ChatDemo.route { return ChatDemo.chat(screen: ChatDemo.shown, terminal: terminal) }
        guard let chat = agent(route: route, terminal: terminal) else { return nil }
        return (value(chat.agent, chat.state, conversation: chat.name), records(route: route, terminal: terminal))
    }

    private static func value(_ agent: DemoScenario.Agent, _ state: DemoScenario.State, conversation: String) -> Api.ChatValue {
        var value = Api.ChatValue(harness: agent.key, model: agent.model, effort: "high", key: agent.key, conversation: conversation)
        switch state {
        case .working: value.busy = true
        case .approval(let command, let description):
            let operation = (try? String(data: JSONSerialization.data(withJSONObject: ["command": command, "description": description],
                                                                       options: [.sortedKeys, .withoutEscapingSlashes]), encoding: .utf8)) ?? command
            value.attention = "Waiting for approval"
            value.interactions = [Api.ChatInteraction(id: "approval-\(conversation)", approval: true, blocking: true, questions: [
                Api.ChatQuestion(id: "approval", header: "Bash", text: operation,
                                 options: ["Allow", "Deny", "Terminal", "Allow for this session"].map { Api.ChatChoice(id: $0, label: $0) },
                                 content: [.code(.init(language: "json", text: operation))]),
            ])]
        case .question(let header, let text, let options):
            value.attention = "Asked a question"
            value.interactions = [Api.ChatInteraction(id: "question-\(conversation)", blocking: true, questions: [
                Api.ChatQuestion(id: "choice", header: header, text: text,
                                 options: options.map { Api.ChatChoice(id: $0.label, label: $0.label, detail: $0.detail) }, custom: true),
            ])]
        case .finished, .idle: break
        }
        return value
    }

    /// The chat's records, moved so the last lands `minutesAgo` before launch (the fixtures are dated 2000-01-01); a working
    /// turn's start lands `started` seconds before now instead, so its thinking row counts from there.
    private static func records(route: UInt64, terminal: UInt64) -> [HelperChat.Record] {
        guard let chat = agent(route: route, terminal: terminal) else { return [] }
        var records = DemoScenario.records(chat.name)
        let times = records.compactMap { ($0["time_ms"] as? NSNumber)?.int64Value }
        if let last = times.max() {
            var shift = Int64(launched.timeIntervalSince1970 * 1000) - Int64(chat.minutesAgo * 60_000) - last
            if case .working(let started) = chat.state,
               let start = (records.last { $0["kind"] as? String == "turn_started" }?["time_ms"] as? NSNumber)?.int64Value {
                shift = Int64(Date().timeIntervalSince1970 * 1000) - Int64(started) * 1000 - start
            }
            records = records.map { record in
                var record = record
                if let time = (record["time_ms"] as? NSNumber)?.int64Value { record["time_ms"] = time + shift }
                return record
            }
        }
        return decoded(records)
    }

    /// Fixture records as the app's chat records; one that does not read says why (a fixture the app no longer reads).
    static func decoded(_ records: [[String: Any]]) -> [HelperChat.Record] {
        records.compactMap { record in
            do { return try JSONDecoder().decode(HelperChat.Record.self, from: JSONSerialization.data(withJSONObject: record)) }
            catch { diagnostic("DemoHelper: record \(record["id"] ?? "?") does not read: \(error)"); return nil }
        }
    }
}
#endif
