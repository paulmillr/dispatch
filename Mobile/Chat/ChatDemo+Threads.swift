#if DEBUG
import DispatchWire
import Foundation

/// The Chat demo's threads (0.1.9 ChatDemo's peer, without its wire): the real helper's recorded pages
/// (Mobile/Tests/Fixtures/Chat, read from the checkout the build came from: the simulator sees the Mac's disk), cut and
/// timed for each mockup screen, as DemoHelper answers them on `ChatDemo.route`.
extension ChatDemo {
    static func records() -> [[String: Any]] {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("Tests/Fixtures/Chat/claude-thread.json")
        guard let data = try? Data(contentsOf: url),
              let pages = try? JSONSerialization.jsonObject(with: data) as? [[String: Any]] else { return [] }
        return pages.flatMap { $0["records"] as? [[String: Any]] ?? [] }
    }

    /// The goal screens talk to Codex (goals are Codex's).
    static func codex(_ screen: String) -> Bool { ["C4", "C4b"].contains(screen) }

    /// The commands the real harnesses list.
    static func commands(key: String) -> [String] {
        key == "codex"
            ? ["/btw", "/side", "/fast", "/compact", "/rename", "/init", "/review", "/stop", "/copy", "/model", "/plan", "/goal",
               "/clear", "/new", "/status", "/terminal", "/hooks", "/permissions", "/resume", "/exit", "/quit"]
            : ["/btw", "/side", "/terminal", "/model", "/effort", "/init", "/clear", "/compact", "/resume", "/help", "/exit", "/quit"]
    }

    private static func record(_ id: String, _ kind: String, turn: String, text: String = "", time: Int64) -> [String: Any] {
        ["id": id, "turn": turn, "kind": kind, "text": text, "title": "", "output": "", "blocks": [], "completed": true,
         "exit_code": NSNull(), "patch": NSNull(), "documents": [], "tool": NSNull(), "inline_reasoning": false, "time_ms": time]
    }

    /// A question and its answer as one ended turn.
    static func exchange(_ turn: String, question: String, answer: String) -> [[String: Any]] {
        let base: Int64 = ["p2b": 946_719_300_000, "p3": 946_719_400_000][turn] ?? 946_719_500_000
        return [record(turn + ":started", "turn_started", turn: turn, time: base), record(turn + ":user", "user", turn: turn, text: question, time: base),
                record(turn + ":answer", "assistant", turn: turn, text: answer, time: base + 9_000),
                record(turn + ":ended", "turn_ended", turn: turn, time: base + 9_000)]
    }

    /// M4t's turn after the recorded two: seven thoughts between a message and the answer.
    private static func thoughtfulTurn() -> [[String: Any]] {
        let base: Int64 = 946_719_600_000
        let thoughts = ["Two routes take Stripe's events. Checking which of them the guard covers.",
                        "invoice.paid mounts its own router, so the guard never runs there.",
                        "The guard keys on the attempt counter, which goes up on every retry.",
                        "The event id stays the same across retries, so it is the key to use.",
                        "One middleware can serve both routes if it reads the event id from the raw body.",
                        "The raw body is gone once express.json has run. It has to sit before that.",
                        "The fixture reuses one event id across cases. It needs an id of its own per case."]
        return [record("p4:started", "turn_started", turn: "p4", time: base),
                record("p4:user", "user", turn: "p4", text: "Does the guard cover every route?", time: base),
                record("p4:first", "assistant", turn: "p4", text: "Not yet. Moving it into shared middleware.", time: base + 1_000)]
            + thoughts.enumerated().map { record("claude-p4-\($0.offset)", "reasoning", turn: "p4", text: $0.element, time: base + 5_000 * Int64($0.offset + 1)) }
            + [record("p4:answer", "assistant", turn: "p4", text: "Now it does, and the billing tests pass.", time: base + 40_000),
               record("p4:ended", "turn_ended", turn: "p4", time: base + 40_000)]
    }

    /// S6's turns after the recorded two: one that only read three files and a plain answer, all ended minutes ago;
    /// `working` (S6e) adds a turn that started 38 s ago and is still running.
    static func cornerTurns(working: Bool = false) -> [[String: Any]] {
        let reads = ["tool-c1", "tool-d1", "tool-d2"]
        let base: Int64 = 946_719_300_000
        var turn = [record("p2b:started", "turn_started", turn: "p2b", time: base),
                    record("p2b:user", "user", turn: "p2b", text: sideQuestion, time: base)]
        for (index, var tool) in records().filter({ reads.contains($0["id"] as? String ?? "") }).enumerated() {
            tool["id"] = "s6-" + (tool["id"] as? String ?? "")
            tool["turn"] = "p2b"
            tool["time_ms"] = base + Int64(index / 2 + 1) * 1_000
            turn.append(tool)
        }
        turn += [record("p2b:answer", "assistant", turn: "p2b", text: "The route handler in src/routes/invoices.ts runs first; the shared middleware sees the event after it.", time: base + 12_000),
                 record("p2b:ended", "turn_ended", turn: "p2b", time: base + 12_000)]
        var all = records() + turn + exchange("p3", question: "Does the replay command reuse ids?", answer: "Yes, it keeps the original id.")
        let last = all.compactMap { ($0["time_ms"] as? NSNumber)?.int64Value }.max() ?? 0
        var shift = Int64(Date().timeIntervalSince1970 * 1000) - 120_000 - last
        if working {
            let start = last + 60_000
            var running = [record("p4:started", "turn_started", turn: "p4", time: start),
                           record("p4:user", "user", turn: "p4", text: "Add a test for the retry path.", time: start)]
            for (index, var tool) in records().filter({ ["tool-c1", "tool-c2", "tool-c4", "tool-c5"].contains($0["id"] as? String ?? "") }).enumerated() {
                tool["id"] = "s6e-" + (tool["id"] as? String ?? "")
                tool["turn"] = "p4"
                tool["time_ms"] = start + Int64(index / 2 + 1) * 4_000
                running.append(tool)
            }
            all += running + [record("p4:answer", "assistant", turn: "p4", text: "Writing a test that delivers the same event twice and checks the second one is skipped.", time: start + 30_000)]
            shift = Int64(Date().timeIntervalSince1970 * 1000) - 38_000 - start
        }
        return moved(all, by: shift)
    }

    private static func moved(_ records: [[String: Any]], by shift: Int64) -> [[String: Any]] {
        records.map { record in
            var record = record
            if let time = (record["time_ms"] as? NSNumber)?.int64Value { record["time_ms"] = time + shift }
            return record
        }
    }

    /// The list's row of the screen's thread (`11`, app), as 0.1.9's chat.state and chat.page said it for the list: working,
    /// its preview dated now.
    static func working() -> (preview: String, time: Int64) {
        ("Moving the check into a shared middleware so both routes get it.", Int64(Date().timeIntervalSince1970 * 1000))
    }

    /// C3's side conversation (0.1.9 ChatDemo.Peer.openSide): the question, three reads and the answer, 12 s, ended a
    /// minute ago (its corner's time).
    private static func side() -> [HelperChat.Record] {
        let reads = Set(["tool-c1", "tool-d1", "tool-d2"])
        let base = Int64(Date().timeIntervalSince1970 * 1000) - 72_000
        var all = [record("s:started", "turn_started", turn: "s1", time: base), record("s:user", "user", turn: "s1", text: sideQuestion, time: base)]
        for (index, var tool) in records().filter({ reads.contains($0["id"] as? String ?? "") }).enumerated() {
            tool["turn"] = "s1"
            tool["time_ms"] = base + Int64(index + 1) * 1_000
            all.append(tool)
        }
        all.append(record("s:answer", "assistant", turn: "s1", text: "The route handler in src/routes/invoices.ts runs before the shared middleware, because it is mounted on the router directly. The guard sees the event only on the second pass.", time: base + 12_000))
        all.append(record("s:ended", "turn_ended", turn: "s1", time: base + 12_000))
        return DemoHelper.decoded(all)
    }

    /// A pane's thread on a screen: its state, interactions, queue and records (0.1.9 ChatDemo.Peer.open, chat.state and
    /// chat.page). The first pane (`11`) is the screen's thread; the others are the list's rows.
    static func chat(screen: String, terminal: UInt64) -> (value: Api.ChatValue, records: [HelperChat.Record]) {
        let key = codex(screen) ? "codex" : "claude"
        if terminal == UInt64(AppHelper.demoSide) { return (Api.ChatValue(harness: key, key: key, conversation: "00000000-0000-4000-8000-0000000002b1"), side()) }
        let busy = terminal == 11 && ["M5a", "M5f", "M5c", "S6e"].contains(screen)
        var value = Api.ChatValue(harness: key, busy: busy, model: codex(screen) ? "gpt-5.5" : "fable-5.1", effort: "high",
                                  commands: commands(key: key), key: key, conversation: terminal == 11 ? conversation : "conversation-\(terminal)")
        if codex(screen) {
            value.goal = Api.ChatGoal(objective: "All webhook routes idempotent, tests green", status: "active", tokens: 48_210, seconds: 754, budget: 200_000)
            value.usage = Api.ChatUsage(input: 41_000, output: 7_210, last: 158_000, window: 250_000)
            value.agents = ["explorer", "worker"]
        }
        // Two subagents running (upstream 00bcfa5 M5f): the folded row's badge, the unfolded log's agents row. Our chat
        // value names a subagent by its kind only (Api.ChatValue.agents).
        if screen == "M5f" { value.agents = ["Explore", "general-purpose"] }
        if ["M5a", "M5f"].contains(screen) { value.usage = Api.ChatUsage(input: 182_400, output: 12_350, last: 64_000, window: 200_000) }
        guard terminal == 11 else {
            // app works, e2e waits for an approval; docs and curves have results this phone has not seen.
            let previews: [UInt64: String] = [13: "Run playwright test --headed? It opens a browser on the host.",
                                             15: "Wrote the Hooks page. Want a review pass before I touch the nav?",
                                             17: "Fitted the bezier easing; curves.ts updated and tests green.",
                                             19: "Done. Webhook retries are keyed on the Stripe event id and persisted in idempotency_keys."]
            let minutes: [UInt64: Int64] = [13: 9, 15: 52, 17: 60 * 22, 19: 60 * 24 * 5]
            if terminal == 13 { value.attention = "Waiting for approval" }
            let time = Int64(Date().timeIntervalSince1970 * 1000) - (minutes[terminal] ?? 0) * 60_000
            return (value, DemoHelper.decoded([record("a\(terminal)", "assistant", turn: "t", text: previews[terminal] ?? "", time: time),
                                    record("e\(terminal)", "turn_ended", turn: "t", time: time)]))
        }
        var records = records()
        if screen == "M3b" { records = [] }
        if busy, screen != "S6e" {
            // Turn 2 still running: its first steps are in, the answer is not.
            records = records.filter { $0["id"] as? String != "f2:ended" && $0["id"] as? String != "claude-f2-0" }
            if screen == "M5c" { records = records.filter { $0["turn"] as? String == "p1" && $0["kind"] as? String == "user" } }
        }
        // M4b's approval and M4c's queued message come after the first turn: the thread shows that turn only.
        if ["M4b", "M4c"].contains(screen) { records = records.filter { $0["turn"] as? String == "p1" } }
        if busy, screen != "S6e" {
            // The running turn started 48 s ago, as in the mockup's clock.
            let started = (records.last { $0["kind"] as? String == "turn_started" }?["time_ms"] as? NSNumber)?.int64Value ?? 0
            records = moved(records, by: Int64(Date().timeIntervalSince1970 * 1000) - 48_000 - started)
        }
        if screen == "S6" { records = cornerTurns() }
        if screen == "M4t" {
            // Longer than a screen, so the thread scrolls.
            records += exchange("p2b", question: sideQuestion, answer: "The route handler in src/routes/invoices.ts runs first; the shared middleware sees the event after it.")
            records += exchange("p3", question: "Does the replay command reuse ids?", answer: "Yes, it keeps the original id.")
            records += thoughtfulTurn()
        }
        if screen == "S6e" { records = cornerTurns(working: true) }
        if screen == "C6" {
            records += exchange("p2b", question: "Does the guard survive a deploy?",
                                answer: "Yes: the seen event ids live in the idempotency_keys table, not in memory, so a restart keeps them.")
            records += exchange("p3", question: "What about the Stripe CLI’s replay command, does it reuse event ids?",
                                answer: "Yes, stripe events resend keeps the original id, so the guard treats it as a retry and skips it. That is what we want for replays of real events.")
        }
        if screen == "M4b" {
            let operation = #"{"command":"playwright test --headed tests/checkout.spec.ts","description":"Can I run this? It opens a browser on mba2; the flake only reproduces headed."}"#
            value.attention = "Waiting for approval"
            value.interactions = [Api.ChatInteraction(id: "approval-1", approval: true, blocking: true, questions: [
                Api.ChatQuestion(id: "approval", header: "Bash", text: operation,
                                 options: ["Allow", "Deny", "Terminal", "Allow for this session"].map { Api.ChatChoice(id: $0, label: $0) },
                                 content: [.code(.init(language: "json", text: operation))]),
            ])]
        }
        if screen == "M5c" {
            value.queue = [("held-a", "Also cover invoice.paid — it has a separate handler."), ("held-b", "Add a unit test for the duplicate-event case."),
                           ("held-c", "Then run the full suite and paste the summary")].map { id, text in
                Api.ChatQueued(id: id, mode: .prompt, revision: 1, preview: [.text(.init(text: text))], editable: true)
            }
        }
        return (value, DemoHelper.decoded(records))
    }
}
#endif
