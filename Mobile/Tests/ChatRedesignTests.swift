import Dictation
import DispatchWire
import Foundation
import SwiftUI
import UIKit
import XCTest
@testable import DispatchMobile

/// The chat redesign (C1–C6, S6) against the real helper and captured pages (Fixtures/Chat):
/// the turn footnote, search, the slash list, side conversations, the goal, the jump button's count and conversation
/// mode's state machine (a scripted listener and speaker: no audio).
@MainActor
final class ChatRedesignTests: RecordedCase {

    func testAFailedGoalEditForgetsTheObjective() async throws {
        var state = ChatFixture.state(busy: false)
        state["goal"] = ["objective": "Old", "status": "active", "tokensUsed": 1, "timeUsedSeconds": 1]
        let helper = helper { request in
            request.method == "chat.command" ? .failure(code: "goal", message: "The goal editor changed.") : nil
        }
        let chat = try await opened(helper, records: [], state: state, key: "codex")
        chat.setGoal("New")
        try await TestSupport.eventually { chat.failure != nil }
        // A later goal question is Codex's own, not the failed edit's: it shows as a question.
        let id = try XCTUnwrap(helper.subscription("chat.open"))
        helper.notify(id, "interaction.opened", ["terminal": 7, "session": conversation, "interaction": [
            "id": "command:\(conversation)", "key": NSNull(), "approval": false, "blocking": true, "turn": NSNull(),
            "record": NSNull(), "questions": [["id": "goal", "header": "Edit goal", "text": "Goal objective", "secret": false,
                                               "multiple": false, "custom": true, "options": [], "blocks": []]]]])
        try await TestSupport.eventually { !chat.questions.isEmpty }
        XCTAssertTrue(helper.requests("interactions.answer").isEmpty)
        XCTAssertEqual(ChatGoalSheet.oneLine("Ship it\nand test\n"), "Ship it and test")
    }

    func testASideCommandTheAgentDoesNotOfferGoesToTheAgent() async throws {
        let helper = helper()
        let chat = try await opened(helper, records: [], commands: ["/model"])
        chat.drafts.edit(text: "/btw hello")
        chat.send()
        _ = try await helper.wait(for: "chat.command")
        XCTAssertNil(chat.side)
    }
    private func opened() async throws -> MobileChatSession {
        let route = try await TestSupport.open().route
        let row = try await TestSupport.claude("Say hello for the case", route: route)
        let chat = MobileChatSession(key: ChatConversationKey(host: UUID(), node: "native:\(row.terminal ?? 0)"), hostName: "fixture",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        _ = try await TestSupport.open(chat, row, route: route)
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.transcript.rows.count == 2 && !chat.working }
        return chat
    }

    // MARK: S6d corner

    private static func calendar(_ locale: String) -> Calendar {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "UTC")!
        calendar.locale = Locale(identifier: locale)
        return calendar
    }

    private static func date(days: Int = 0, hour: Int, minute: Int, year: Int = 2026, month: Int = 10, day: Int = 29) -> Date {
        calendar("en_GB").date(from: DateComponents(year: year, month: month, day: day + days, hour: hour, minute: minute))!
    }

    func testTheCornersTimeIsTheDayAsAMessengerSaysIt() {
        let gb = Self.calendar("en_GB"), us = Self.calendar("en_US"), now = Self.date(hour: 15, minute: 0)
        let tool = ChatItem(id: "t", kind: .tool, text: "{}", title: "Bash")
        func corner(_ ended: Date, _ calendar: Calendar) -> String? {
            ChatTurnSummary(steps: [tool, tool, tool], duration: nil, ended: ended).corner(now: now, calendar: calendar)
        }
        XCTAssertEqual(corner(Self.date(hour: 10, minute: 17), gb), "3 steps · 10:17", "today: the time alone")
        let twelveHour = corner(Self.date(hour: 10, minute: 17), us)
        XCTAssertTrue(twelveHour?.hasPrefix("3 steps · 10:17") == true && twelveHour?.hasSuffix("AM") == true,
                      "the locale's short time: \(twelveHour ?? "nil")")
        XCTAssertEqual(corner(Self.date(hour: 0, minute: 5), gb), "3 steps · 00:05", "just after midnight is today")
        XCTAssertEqual(corner(Self.date(days: -1, hour: 23, minute: 59), gb), "3 steps · Yesterday 23:59")
        XCTAssertEqual(corner(Self.date(days: -1, hour: 10, minute: 17), gb), "3 steps · Yesterday 10:17")
        XCTAssertEqual(corner(Self.date(days: -2, hour: 10, minute: 17), gb), "3 steps · Tue 10:17", "within a week: the weekday")
        XCTAssertEqual(corner(Self.date(days: -6, hour: 10, minute: 17), gb), "3 steps · Fri 10:17")
        XCTAssertEqual(corner(Self.date(days: -7, hour: 10, minute: 17), us), "3 steps · Oct 22", "older: the date")
        XCTAssertEqual(corner(Self.date(hour: 10, minute: 17, year: 2025, month: 10, day: 12), us), "3 steps · Oct 12, 2025",
                       "another year names it")
        XCTAssertEqual(corner(Self.date(days: 1, hour: 10, minute: 17), us), "3 steps · Oct 30",
                       "a clock a day ahead of the phone's: the date, never a negative day")
        let late = Self.date(hour: 23, minute: 58)
        let ahead = ChatTurnSummary(steps: [tool, tool, tool], duration: nil, ended: Self.date(days: 1, hour: 0, minute: 3))
        XCTAssertEqual(ahead.corner(now: late, calendar: gb), "3 steps · 00:03", "a host's clock minutes ahead past midnight: today")
        let german = corner(Self.date(days: -1, hour: 10, minute: 17), Self.calendar("de_DE"))
        XCTAssertEqual(german?.lowercased(), "3 steps · gestern 10:17", "the locale's word for yesterday")
    }

    func testATurnReadWithoutTimesHasACornerWithoutTime() throws {
        var transcript = MobileTranscript()
        let tools = try ChatFixture.records("claude-thread").filter { ["tool-c1", "tool-d1", "tool-d2"].contains($0["id"] as? String) }
            .map { record in
                var record = record
                record["turn"] = "t1"
                record["time_ms"] = NSNull()
                return record
            }
        transcript.apply(try ([ChatFixture.record("s", "turn_started", turn: "t1"),
                               ChatFixture.record("u", "user", turn: "t1", text: "hi")] + tools
                              + [ChatFixture.record("a", "assistant", turn: "t1", text: "hello"),
                                 ChatFixture.record("e", "turn_ended", turn: "t1")]).map(Self.record), historical: true)
        let summary = try XCTUnwrap(transcript.rows.last?.kind.summary)
        XCTAssertNil(summary.ended, "the epoch a timeless record reads as is no end time")
        XCTAssertEqual(summary.corner(now: Self.date(hour: 15, minute: 0), calendar: Self.calendar("en_GB")), "Read 3 files")
    }

    func testATurnThatOnlyReadSaysWhatItRead() throws {
        let reads = try ChatFixture.records("claude-thread").filter { ["tool-c1", "tool-d1", "tool-d2"].contains($0["id"] as? String) }
        var transcript = MobileTranscript()
        let records = [ChatFixture.record("s", "turn_started", turn: "s1", time: 1_000)] + reads.map { record in
            var record = record
            record["turn"] = "s1"
            return record
        } + [ChatFixture.record("a", "assistant", turn: "s1", text: "The route handler runs first.", time: 13_000),
             ChatFixture.record("e", "turn_ended", turn: "s1", time: 13_000)]
        transcript.apply(try records.map(Self.record), historical: true)
        let gb = Self.calendar("en_GB")
        let now = gb.date(from: DateComponents(year: 1970, month: 1, day: 1, hour: 12))!
        XCTAssertEqual(transcript.rows.last?.kind.summary?.corner(now: now, calendar: gb), "Read 3 files · 00:00")
        XCTAssertEqual(transcript.rows.last?.kind.summary?.caption, "3 steps · 12s")
    }

    private static func record(_ value: [String: Any]) throws -> HelperChat.Record {
        try JSONDecoder().decode(HelperChat.Record.self, from: JSONSerialization.data(withJSONObject: value))
    }

    func testTheCornerSaysWhatTheTurnChangedAndWhenItEnded() async throws {
        var transcript = MobileTranscript()
        transcript.apply(try ChatFixture.records("claude-thread").map(Self.record), historical: true)
        let summaries = transcript.rows.compactMap(\.kind.summary)
        let gb = Self.calendar("en_GB")
        // The fixture's turns end on 2000-01-01 at 09:31:26 and 09:32:52 UTC.
        let now = gb.date(from: DateComponents(year: 2000, month: 1, day: 1, hour: 18))!
        XCTAssertEqual(summaries.map { $0.corner(now: now, calendar: gb) }, ["idempotent.ts +2 −1 · 09:31", "2 files +4 −4 · 09:32"],
                       "One file by its name, several by their count")
        XCTAssertEqual(summaries.map { $0.spokenCorner(now: now, calendar: gb) },
                       ["idempotent.ts, 2 added, 1 removed, 09:31", "2 files, 4 added, 4 removed, 09:32"])
        XCTAssertEqual(summaries.last?.files, ["/work/app/src/lib/idempotent.ts", "/work/app/src/routes/invoices.ts"],
                       "Distinct paths, in the order first touched")
        XCTAssertEqual(summaries.last?.additions, 4)
        XCTAssertEqual(summaries.last?.deletions, 4)
        XCTAssertEqual(summaries.first?.seconds, 86)
        XCTAssertEqual(summaries.map(\.caption), ["5 steps · 1m 26s", "4 steps · 52s"], "Message details keep their heading")
    }

    func testSearchCountsMatchesAsTheBubblesDrawThemAndSteps() async throws {
        var transcript = MobileTranscript()
        let records = try JSONDecoder().decode([HelperChat.Record].self, from: JSONSerialization.data(withJSONObject: ChatFixture.records("claude-thread")))
        transcript.apply(records, historical: true)
        let search = ChatThreadSearch()
        search.open()
        search.query = "GUARD"
        search.update(rows: transcript.rows)
        XCTAssertEqual(search.matches.count, 2, "Case ignored; one in each answer")
        XCTAssertEqual(search.label, "2 of 2", "The newest match is shown first")
        search.move(-1)
        XCTAssertEqual(search.label, "1 of 2")
        search.move(-1)
        XCTAssertEqual(search.label, "2 of 2", "Wraps")
        search.query = "nothing like this"
        search.update(rows: transcript.rows)
        XCTAssertEqual(search.label, "No results")
        search.close()
        XCTAssertFalse(search.visible)
        XCTAssertEqual(search.query, "")

        var marker = ChatSearchMarker(query: "guard", current: 0)
        _ = MobileChatMarkdownView.contents("A **guard** and a `guard()` call:\n\n```swift\nlet guard = 1\n```", marker: &marker)
        XCTAssertEqual(marker.count, 3, "Bold, inline code and a code block's line, as drawn")
        var strong = ChatSearchMarker(query: "guard", current: 1)
        let marked = strong.mark("guard and guard")
        let runs = marked.runs.filter { $0.backgroundColor != nil }
        XCTAssertEqual(runs.count, 2)
        XCTAssertEqual(runs.last?.foregroundColor, Color.black, "The shown match is the strong one")
        XCTAssertNil(runs.first?.foregroundColor)
    }

    private func fixtureHistory() async throws -> MobileChatSession {
        let first = try await opened()
        let route = try XCTUnwrap(first.route)
        // A real turn larger than the helper's 16 KiB history page seals the earlier records.
        // The API fixture echoes only the tail, so the search term occurs in the user's message once.
        for text in ["counter-based " + String(repeating: "history ", count: 2500), "Finish the next turn"] {
            let barrier = TestSupport.barrier()
            _ = try await first.sendConfirmed(text: barrier + " " + text).get()
            try await TestSupport.held(barrier)
            try await TestSupport.release(barrier)
            try await TestSupport.eventually(timeout: .seconds(30)) { !first.working }
        }
        let rows = try await MobileParts.chats(route)
        let row = try XCTUnwrap(rows.first { $0.chat == first.chat })
        let chat = MobileChatSession(key: ChatConversationKey(host: UUID(), node: "native:\(row.terminal ?? 0)"), hostName: "fixture",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        first.update(link: .disconnected, route: nil)
        return try await TestSupport.open(chat, row, route: route)
    }

    /// Search's Mine (upstream aa2ec15): the user's messages alone, matches only in them, with no query too; closing
    /// ends it. On the same recorded Claude thread's rows as testSearchCountsMatchesAsTheBubblesDrawThemAndSteps
    /// (upstream opened it on a scripted helper; the search reads only the rows).
    func testSearchsMineFindsOnlyInTheUsersMessages() throws {
        var transcript = MobileTranscript()
        let records = try JSONDecoder().decode([HelperChat.Record].self, from: JSONSerialization.data(withJSONObject: ChatFixture.records("claude-thread")))
        transcript.apply(records, historical: true)
        let search = ChatThreadSearch(), rows = transcript.rows
        let users = rows.filter { if case .user = $0.kind { true } else { false } }
        XCTAssertFalse(users.isEmpty)
        XCTAssertLessThan(users.count, rows.count)
        search.open()
        search.query = "guard"
        search.update(rows: rows)
        XCTAssertEqual(search.matches.count, 2, "in the answers")
        XCTAssertEqual(search.shown(rows).count, rows.count, "All shows everything")
        search.mine = true
        search.update(rows: rows)
        XCTAssertEqual(search.shown(rows).map(\.id), users.map(\.id), "Mine: the user's messages alone")
        XCTAssertTrue(search.matches.allSatisfy { match in users.contains { $0.id == match.row } }, "matches only in them")
        search.query = ""
        XCTAssertEqual(search.shown(rows).count, users.count, "with no query too")
        search.close()
        XCTAssertFalse(search.mine, "the close ends Mine")
        XCTAssertEqual(search.shown(rows).count, rows.count)
        search.open()
        search.mine = true
        XCTAssertEqual(search.shown(rows).count, users.count)
    }

    func testSearchPagesInEarlierMessages() async throws {
        let chat = try await fixtureHistory()
        let search = chat.search
        search.open()
        search.query = "counter-based"
        search.update(rows: chat.transcript.rows)
        XCTAssertTrue(search.matches.isEmpty, "Only in the earlier turn, not loaded yet")
        XCTAssertTrue(chat.hasEarlier)
        let cursor = try XCTUnwrap(chat.earlier)
        let start = AppHelper.asked.withLock { $0.count }
        await search.searchEarlier(in: chat)
        XCTAssertFalse(chat.hasEarlier)
        XCTAssertNil(search.status)
        let blocks = AppHelper.asked.withLock { Array($0.dropFirst(start)) }.compactMap { request -> Api.ChatKeyBlock? in
            if case .chat(.open(let params)) = request.command, case .block(let block) = params.key { return block }
            return nil
        }
        XCTAssertEqual(blocks.first.map { "block:\($0.index)" }, cursor)
        search.update(rows: chat.transcript.rows)
        XCTAssertEqual(search.matches.count, 1)
    }

    func testSearchStopsWhenNoMoreCanLoad() async throws {
        let chat = try await fixtureHistory()
        chat.update(link: .reconnecting(attempt: 1, since: Date()), route: nil)
        XCTAssertTrue(chat.hasEarlier)
        XCTAssertFalse(chat.canLoadEarlier, "Not verified: the cursor stays, nothing pages")
        let search = chat.search
        search.open()
        search.query = "nothing like this"
        search.update(rows: chat.transcript.rows)
        let start = AppHelper.asked.withLock { $0.count }
        await search.searchEarlier(in: chat)
        XCTAssertNil(search.status, "No spinning Searching earlier messages")
        XCTAssertEqual(search.label, "No results")
        XCTAssertFalse(AppHelper.asked.withLock { Array($0.dropFirst(start)) }.contains {
            if case .chat(.open(let params)) = $0.command, case .block = params.key { return true }
            return false
        })
    }

    func testTheCornerSaysWhatItKnows() {
        let gb = Self.calendar("en_GB"), now = Self.date(hour: 15, minute: 0), ended = Self.date(hour: 10, minute: 17)
        let tool = ChatItem(id: "t", kind: .tool, text: "{}", title: "Bash")
        XCTAssertNil(ChatTurnSummary(steps: [], duration: 3, ended: ended).corner(now: now, calendar: gb), "a plain answer")
        XCTAssertNil(ChatTurnSummary(steps: [tool, tool], duration: 52, ended: ended).corner(now: now, calendar: gb),
                     "two steps that changed nothing are still a plain answer")
        XCTAssertEqual(ChatTurnSummary(steps: [tool, tool, tool], duration: 52, ended: ended).corner(now: now, calendar: gb),
                       "3 steps · 10:17")
        XCTAssertEqual(ChatTurnSummary(steps: Array(repeating: tool, count: 40), duration: nil, ended: ended).corner(now: now, calendar: gb),
                       "40 steps · 10:17", "the duration leaves the thread")
        XCTAssertEqual(ChatTurnSummary(steps: [tool, tool, tool], duration: nil).corner(now: now, calendar: gb), "3 steps",
                       "no end time: no time")

        var many = ChatTurnSummary(steps: [tool], duration: 300, ended: ended)
        many.files = (1...14).map { "/work/app/src/file\($0).ts" }
        many.additions = 1_204
        many.deletions = 380
        XCTAssertEqual(many.corner(now: now, calendar: gb), "14 files +1,204 −380 · 10:17", "grouped digits")
        XCTAssertEqual(many.spokenCorner(now: now, calendar: gb), "14 files, 1,204 added, 380 removed, 10:17")
        var one = ChatTurnSummary(steps: [tool], duration: 300)
        one.files = ["/work/app/src/lib/idempotent.ts"]
        one.additions = 38
        one.deletions = 4
        XCTAssertEqual(one.corner(now: now, calendar: gb), "idempotent.ts +38 −4", "a single step that changed a file counts")
    }

    // MARK: C1 search

    // MARK: C2 slash commands

    func testTheSlashListFiltersAndNamesWhoRunsEachCommand() {
        let claude = ["/btw", "/side", "/terminal", "/model", "/effort", "/init", "/clear", "/compact", "/resume", "/help"]
        let all = ChatSlashCommand.matching("/", commands: claude, agent: "claude", agentName: "Claude Code")
        XCTAssertEqual(all.map(\.name), claude)
        XCTAssertEqual(all.first { $0.name == "/btw" }?.source, "Dispatch")
        XCTAssertEqual(all.first { $0.name == "/terminal" }?.source, "Dispatch")
        XCTAssertEqual(all.first { $0.name == "/compact" }?.source, "Claude Code")
        XCTAssertEqual(all.first { $0.name == "/compact" }?.detail, "Summarise the conversation to free context")
        XCTAssertEqual(ChatSlashCommand.matching("/C", commands: claude, agent: "claude", agentName: "Claude Code").map(\.name),
                       ["/clear", "/compact"], "Filtered as typed, case ignored")
        XCTAssertTrue(ChatSlashCommand.matching("/compact now", commands: claude, agent: "claude", agentName: "Claude Code").isEmpty,
                      "An argument: the command is chosen")
        XCTAssertTrue(ChatSlashCommand.matching("hello", commands: claude, agent: "claude", agentName: "Claude Code").isEmpty)
        XCTAssertEqual(ChatSlashCommand.matching("/", commands: [], agent: "pi", agentName: "Pi").map(\.name), ["/terminal"],
                       "Terminal always, as the Mac's list")
        let codex = ChatSlashCommand.matching("/", commands: ["/goal", "/compact"], agent: "codex", agentName: "Codex")
        XCTAssertEqual(codex.map(\.name), ["/goal", "/compact", "/terminal", "/fork", "/recap"],
                       "Codex's harness runs /fork and /recap without listing them")
        XCTAssertEqual(codex.first { $0.name == "/goal" }?.source, "Dispatch")
        XCTAssertEqual(codex.first { $0.name == "/fork" }?.source, "Codex")
    }

    // MARK: C3 side conversations

    // MARK: C4 goal

    // The upstream GoalStrip ID is split: fixed values below check only the existing pure formatters (no session,
    // helper or transport). The real native-goal test reads the unchanged session.goalStatus and actual counters.
    // The port is complete only when both tests pass; neither half fabricates a helper response or native store.
    func testTheGoalStripFormatsItsDisplayCounters() throws {
        let goal = ChatGoal(.init(objective: "All webhook routes idempotent", status: "active", tokens: 48_210,
                                  seconds: 754, budget: 200_000))
        XCTAssertEqual(goal.objective, "All webhook routes idempotent")
        XCTAssertEqual(ChatGoalStrip.state(goal), "working")
        let updated = Date(timeIntervalSince1970: 0)
        XCTAssertEqual(ChatGoalSheet.time(goal, since: updated, now: updated), "12m 34s")
        XCTAssertEqual(ChatTurnSummary.count(2, "subagent"), "2 subagents")
        let usage = try XCTUnwrap(ChatUsage(.init(last: 158_000, window: 250_000)))
        XCTAssertEqual(try XCTUnwrap(usage.contextRemaining), 0.368, accuracy: 0.000_001)
        XCTAssertEqual(ChatGoalSheet.tokens(goal), "48,210 of 200,000")
    }

    func testTheGoalStripReadsTheStateAndItsControlsAreCodexCommands() async throws {
        // The fixed counters live in the pure formatting test above. This half never writes Codex's store:
        // thread/goal/set creates the real goal; thread/goal/get supplies the actual tokens and time to compare.
        try testTheGoalStripFormatsItsDisplayCounters()
        try await TestSupport.ask("codex-fixture", text: "start")
        addTeardownBlock { @MainActor in
            await TestSupport.end()
            try await AppReplay.retire { try await TestSupport.ask("codex-fixture", text: "stop") }
        }
        let route = try await TestSupport.open().route
        let row = try await TestSupport.codex("Say hello for the goal case", route: route)
        let chat = MobileChatSession(key: ChatConversationKey(host: UUID(), node: "native:\(row.terminal ?? 0)"), hostName: "fixture",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        _ = try await TestSupport.open(chat, row, route: route)
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.transcript.rows.count >= 2 && !chat.working }
        let conversation = try XCTUnwrap(chat.conversation)
        let pid = try XCTUnwrap(chat.binding?.pid)
        struct NativeGoal: Decodable {
            let objective: String, status: String
            let tokensUsed: Int, timeUsedSeconds: Int, tokenBudget: Int?
        }
        struct Response: Decodable { let goal: NativeGoal }
        func native(_ action: String) async throws -> NativeGoal {
            let input = try JSONSerialization.data(withJSONObject: ["session": conversation, "action": action, "pid": pid], options: [.sortedKeys])
            try await TestSupport.ask("codex-goal", text: String(decoding: input, as: UTF8.self))
            let work = try await TestSupport.work()
            let read = try await FilesLink.read(route, path: work + "/codex-goal.json", offset: 0, length: nil)
            return try JSONDecoder().decode(Response.self, from: read.data).goal
        }
        let created = try await native("set")
        XCTAssertEqual(created.objective, "All webhook routes idempotent")
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "goal \(String(describing: chat.goal)), failure \(chat.failure ?? "nil")") {
            chat.goal?.objective == created.objective && chat.goal?.status == "active"
        }
        XCTAssertEqual(ChatGoalStrip.state(try XCTUnwrap(chat.goal)), "working")
        let start = AppHelper.asked.withLock { $0.count }
        func commands() -> [Api.ChatCommandParams] {
            AppHelper.asked.withLock { $0.dropFirst(start).compactMap {
                if case .chat(.command(let params)) = $0.command { return params }; return nil
            } }
        }
        chat.goal("pause")
        do {
            try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "goal \(String(describing: chat.goal)), failure \(chat.failure ?? "nil")") {
                chat.goal?.status == "paused"
            }
        } catch {
            let observed = try await native("get")
            XCTFail("Native goal after pause: \(observed.status), \(observed.tokensUsed) tokens, \(observed.timeUsedSeconds)s")
            throw error
        }
        XCTAssertEqual(commands().last?.text, "/goal pause")
        let paused = try await native("get")
        XCTAssertEqual(paused.status, "paused")
        try await TestSupport.eventually {
            chat.goal?.tokensUsed == paused.tokensUsed && chat.goal?.timeUsedSeconds == paused.timeUsedSeconds
        }
        let goal = try XCTUnwrap(chat.goal)
        XCTAssertEqual(goal.objective, paused.objective)
        XCTAssertEqual(goal.tokensUsed, paused.tokensUsed)
        XCTAssertEqual(goal.timeUsedSeconds, paused.timeUsedSeconds)
        XCTAssertEqual(goal.tokenBudget, paused.tokenBudget)
        // Read the product's existing formatter from real session state, without reshaping its API for a test.
        // Native counters can be zero on a fast run; no fabricated 754s/two-agent state is sent to the session.
        var expectedStatus: [String] = []
        if paused.timeUsedSeconds > 0 {
            expectedStatus.append(ChatTurnSummary.elapsed(TimeInterval(paused.timeUsedSeconds)) + " on the goal")
        }
        if !chat.subagents.isEmpty { expectedStatus.append(ChatTurnSummary.count(chat.subagents.count, "subagent")) }
        if let remaining = chat.usage?.contextRemaining {
            expectedStatus.append("\(Int(((1 - remaining) * 100).rounded()))% context")
        }
        XCTAssertEqual(chat.goalStatus, expectedStatus)
        XCTAssertEqual(ChatGoalSheet.tokens(goal), paused.tokenBudget.map {
            "\(paused.tokensUsed.formatted()) of \($0.formatted())"
        } ?? paused.tokensUsed.formatted())

        chat.setGoal("All routes idempotent, tests green")
        var answered: Api.ChatAnswerParams?
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "goal \(String(describing: chat.goal)), failure \(chat.failure ?? "nil")") {
            answered = AppHelper.asked.withLock { $0.dropFirst(start).compactMap {
                if case .chat(.answer(let params)) = $0.command { return params }; return nil
            }.last }
            return answered != nil && chat.goal?.objective == "All routes idempotent, tests green"
        }
        XCTAssertEqual(commands().last?.text, "/goal edit")
        XCTAssertEqual(answered?.interaction, "command:\(conversation)")
        guard case .text(let text)? = answered?.answers.first(where: { $0.question == "goal" })?.reply else {
            return XCTFail("The real goal editor did not receive its objective")
        }
        XCTAssertEqual(text.text, "All routes idempotent, tests green")
        XCTAssertTrue(chat.questions.isEmpty, "Not shown as a question")
        let edited = try await native("get")
        XCTAssertEqual(edited.objective, "All routes idempotent, tests green")
    }


    func testAForkLeftByALostLinkIsClosedThroughTheNextConnection() async throws {
        let chat = try await opened()
        let route = try XCTUnwrap(chat.route)
        XCTAssertTrue(chat.openSide(.btw, question: "Which handler runs first?"))
        let asked = Date()
        var failedAfter: TimeInterval?
        try await TestSupport.eventually(timeout: .seconds(30), diagnostic: "side failure \(chat.side?.failure ?? "nil") after \(failedAfter.map { String(format: "%.1fs", $0) } ?? "-"), chat failure \(chat.failure ?? "nil")") {
            if failedAfter == nil, chat.side?.failure != nil { failedAfter = Date().timeIntervalSince(asked) }
            return chat.side?.session != nil
        }
        let fork = try XCTUnwrap(chat.side?.session)
        XCTAssertEqual(chat.openForks, [fork])
        chat.update(link: .reconnecting(attempt: 1, since: Date()), route: nil)
        XCTAssertTrue(chat.side?.ended == true)
        XCTAssertEqual(chat.openForks, [fork], "The dead link cannot close its fork")
        chat.update(link: .connected, route: route)
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.phase == .verified && chat.openForks.isEmpty }
    }

    // MARK: C2 Return

    // MARK: C6 jump to latest

    func testTheJumpPillCountsRowsAddedAtTheEndOnly() throws {
        func row(_ id: String) -> ChatThreadRow {
            ChatThreadRow(id: id, kind: .user, item: ChatItem(id: id, kind: .user, text: id), turnID: "t", time: nil)
        }
        let rows = ["a", "b", "c", "d"].map(row)
        XCTAssertEqual(ChatThreadView.appended(rows, after: "b"), 2, "Two came after")
        XCTAssertEqual(ChatThreadView.appended(rows, after: "d"), 0)
        XCTAssertEqual(ChatThreadView.appended(rows, after: nil), 0, "The first load")
        XCTAssertEqual(ChatThreadView.appended(rows, after: "gone"), 0, "A replaced transcript")
        XCTAssertEqual(ChatThreadView.appended([row("z")] + rows, after: "d"), 0, "An earlier page above")
    }

    // MARK: C5 conversation mode



























































    func testRepliesAreSpokenWithoutMarkdown() {
        XCTAssertEqual(MobileVoiceConversation.spoken("# Done\n\n- one\n- **two**\n\n| a | b |\n|---|---|\n| 1 | 2 |"),
                       "Done\none\ntwo\nThere's a table on screen.")
        XCTAssertEqual(MobileVoiceConversation.clock(8.4), "0:08")
        XCTAssertEqual(MobileVoiceConversation.clock(72), "1:12")
        XCTAssertEqual(MobileVoiceConversation.command("send it"), .send)
        XCTAssertEqual(MobileVoiceConversation.command("Captain, stop listening"), .stopListening)
        XCTAssertNil(MobileVoiceConversation.command("send the email to Sam"))
    }
}

/// Conversation mode's ears in tests: updates are delivered by hand.
@MainActor final class ScriptedListener: VoiceListener {
    var level: Float = 0.5
    var error: String? = nil
    private(set) var listening = false
    private(set) var muted = false
    var update: (@MainActor (DictationUpdate) -> Void)?
    func start(update: @escaping @MainActor (DictationUpdate) -> Void) { listening = true; self.update = update }
    func mute(_ muted: Bool) { self.muted = muted }
    func stop() { listening = false; update = nil }
}

/// Read Aloud in tests: what it was asked to say, each reading's end held until `finish(_:)`.
@MainActor final class ScriptedMessageSpeaker: MessageSpeaker {
    private(set) var spoken: [String] = []
    private var endings: [@MainActor () -> Void] = []
    func speak(_ text: String, finished: @escaping @MainActor () -> Void) { spoken.append(text); endings.append(finished) }
    /// Stopping ends what is being read; its end arrives later, as the system's cancel does.
    func stop() {}
    func finish(_ index: Int) { endings[index]() }
}

extension ChatRedesignTests {
    /// A message's Read Aloud: the message as words, its code said, not read; the same message again stops it;
    /// another message takes over, and the first one's late end does not end it.
    func testReadAloudReadsOneMessageAndStops() {
        let speaker = ScriptedMessageSpeaker()
        let reader = MobileMessageReader(speaker: speaker)
        reader.toggle("Run the tests:\n\n```sh\nswift test\n```", row: "reply-1")
        XCTAssertEqual(speaker.spoken, ["Run the tests:\nShell command."])
        XCTAssertTrue(reader.isReading("reply-1"))
        XCTAssertTrue(UIApplication.shared.isIdleTimerDisabled, "The phone does not lock while it reads")
        reader.toggle("Run the tests:", row: "reply-1")
        XCTAssertNil(reader.reading, "Its own Stop Reading")
        XCTAssertFalse(UIApplication.shared.isIdleTimerDisabled)

        reader.toggle("First.", row: "reply-1")
        reader.toggle("Second.", row: "reply-2")
        XCTAssertTrue(reader.isReading("reply-2"))
        speaker.finish(1)
        XCTAssertTrue(reader.isReading("reply-2"), "The first reading's end, arriving late, is not the second's")
        XCTAssertTrue(UIApplication.shared.isIdleTimerDisabled)
        speaker.finish(2)
        XCTAssertNil(reader.reading)
        XCTAssertFalse(UIApplication.shared.isIdleTimerDisabled, "Read to the end: the system's auto-lock is back")
        reader.toggle("---", row: "reply-3")
        XCTAssertEqual(speaker.spoken.count, 3, "Nothing to say: nothing read")
        XCTAssertNil(reader.reading)
        reader.toggle("Third.", row: "reply-3")
        reader.stop()
        XCTAssertNil(reader.reading)
    }
}

/// Conversation mode's voice in tests: what it was asked to say; `finish` ends the reading.
@MainActor final class ScriptedSpeaker: VoiceSpeaker {
    private(set) var spoken: [String] = []
    private var finished: (@MainActor () -> Void)?
    func speak(_ text: String, finished: @escaping @MainActor () -> Void) { spoken.append(text); self.finished = finished }
    func stop() { finish() }
    func finish() { let finished = finished; self.finished = nil; finished?() }
}

extension ChatRedesignTests {
    func testAPartialThatNeverFinalizesDoesNotHoldBackTheSendOrTheReading() async throws {
        let chat = try await opened()
        let start = AppHelper.asked.withLock { $0.count }
        let listener = ScriptedListener(), speaker = ScriptedSpeaker()
        let voice = MobileVoiceConversation(listener: listener, speaker: speaker)
        voice.sendDelay = .milliseconds(20)
        voice.echoDelay = .zero
        voice.heardTimeout = .milliseconds(60)
        voice.start(chat)
        defer { voice.stop() }
        listener.update?(.utterance("Add a test"))
        listener.update?(.heard("uh"))
        XCTAssertEqual(voice.heard, "uh")
        try await TestSupport.eventually(timeout: .seconds(30)) {
            chat.transcript.rows.last?.item.text == "Local Claude fixture reply: Add a test" && !chat.working
        }
        let sent = try XCTUnwrap(AppHelper.asked.withLock { Array($0.dropFirst(start)) }.compactMap { request -> Api.ChatSendParams? in
            if case .chat(.send(let params)) = request.command { return params }; return nil
        }.last)
        XCTAssertEqual(sent.text, "Add a test")
        XCTAssertEqual(voice.heard, "")
        listener.update?(.heard("hm"))
        voice.readLast()
        XCTAssertTrue(speaker.spoken.isEmpty)
        try await TestSupport.eventually { !speaker.spoken.isEmpty }
        XCTAssertEqual(voice.phase, .speaking)
    }
}

extension ChatRedesignTests {
    /// Conversation mode's commands: scratch that, Dispatch send (alone or after its words), send with nothing, an
    /// unknown command; stopping keeps unsent words in the draft; "stop listening" and the listener's end leave the
    /// mode (upstream testConversationModesCommandsAndStoppingKeepsUnsentWords, the first message a real turn held at a
    /// barrier so the second queues).
    func testConversationModesCommandsAndStoppingKeepsUnsentWords() async throws {
        let chat = try await opened()
        let start = AppHelper.asked.withLock { $0.count }
        func asked() -> [Api.Command] { AppHelper.asked.withLock { $0.dropFirst(start).map(\.command) } }
        let barrier = TestSupport.barrier()
        let listener = ScriptedListener(), speaker = ScriptedSpeaker()
        let voice = MobileVoiceConversation(listener: listener, speaker: speaker)
        voice.sendDelay = .seconds(60)
        voice.start(chat)
        XCTAssertTrue(UIApplication.shared.isIdleTimerDisabled, "Hands-free: the phone does not lock while it listens")
        listener.update?(.utterance("\(barrier) Fix the login bug"))
        listener.update?(.utterance("and the logout one"))
        listener.update?(.utterance("scratch that"))
        XCTAssertEqual(voice.message, "\(barrier) Fix the login bug")
        listener.update?(.utterance("Dispatch, send"))
        try await TestSupport.eventually { asked().contains { if case .chat(.send(let params)) = $0 { params.text == "\(barrier) Fix the login bug" } else { false } } }
        try await TestSupport.held(barrier)
        addTeardownBlock { try await TestSupport.release(barrier) }
        try await TestSupport.eventually { chat.working && !chat.sending }
        listener.update?(.utterance("Also check the tests. Dispatch, send."))
        // The agent works on the first one now: the second queues, as the composer's would.
        try await TestSupport.eventually { asked().contains { if case .chat(.queueAdd(let params)) = $0 { params.text == "Also check the tests." } else { false } } }
        listener.update?(.utterance("send"))
        XCTAssertEqual(voice.note, "Nothing to send")
        listener.update?(.utterance("Dispatch, open the pod bay doors"))
        XCTAssertEqual(voice.note, "Not a chat command")

        listener.update?(.utterance("Half a thought"))
        listener.update?(.heard("and more"))
        voice.stop()
        XCTAssertEqual(voice.phase, .off)
        XCTAssertFalse(listener.listening)
        XCTAssertFalse(UIApplication.shared.isIdleTimerDisabled, "Off: the system's auto-lock is back")
        XCTAssertEqual(chat.drafts.current.text, "Half a thought and more", "Unsent words go to the draft")

        voice.start(chat)
        listener.update?(.utterance("stop listening"))
        XCTAssertEqual(voice.phase, .off)
        XCTAssertFalse(UIApplication.shared.isIdleTimerDisabled)
        voice.start(chat)
        listener.update?(.ended)
        XCTAssertEqual(voice.phase, .off, "The listener stopping ends conversation mode")
        XCTAssertFalse(UIApplication.shared.isIdleTimerDisabled)
    }

    /// Dialog from a dictation: what it heard is the message's start, more words join it, and ending keeps them in the
    /// draft; alone, they are sent after their longer pause (`spokenDelay`), not the short one.
    func testDialogTakesTheDictatedWordsAlong() async throws {
        let chat = try await opened()
        let listener = ScriptedListener(), speaker = ScriptedSpeaker()
        let voice = MobileVoiceConversation(listener: listener, speaker: speaker)
        voice.sendDelay = .milliseconds(20)
        voice.spokenDelay = .seconds(60)
        voice.start(chat, spoken: "Add a test")
        XCTAssertTrue(listener.listening)
        XCTAssertEqual(voice.message, "Add a test")
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertEqual(voice.message, "Add a test", "not sent after the short pause")
        listener.update?(.heard("for the retry path"))
        voice.stop()
        XCTAssertEqual(chat.drafts.current.text, "Add a test for the retry path")
        chat.drafts.edit(text: "")
    }

    func testConversationModeCollectsWordsSendsOnAPauseAndReadsTheReply() async throws {
        let chat = try await opened()
        try await TestSupport.ask("claude-reply", text: #"{"prompt":"Add a test for the retry path","text":"Added **one** test.\n\n```ts\nit()\n```"}"#)
        addTeardownBlock { try await AppReplay.retire { try await TestSupport.ask("claude-reply") } }
        let start = AppHelper.asked.withLock { $0.count }
        let listener = ScriptedListener(), speaker = ScriptedSpeaker()
        let voice = MobileVoiceConversation(listener: listener, speaker: speaker)
        voice.sendDelay = .milliseconds(20)
        voice.echoDelay = .zero
        voice.start(chat)
        defer { voice.stop() }
        XCTAssertTrue(voice.active(for: chat))
        XCTAssertTrue(listener.listening)
        voice.check()
        XCTAssertTrue(speaker.spoken.isEmpty, "Existing history is not read")
        listener.update?(.heard("add a test"))
        XCTAssertEqual(voice.heard, "add a test")
        listener.update?(.utterance("Add a test"))
        listener.update?(.utterance("for the retry path"))
        XCTAssertEqual(voice.message, "Add a test for the retry path")
        try await TestSupport.eventually(timeout: .seconds(30)) {
            chat.transcript.rows.last?.item.text == "Added **one** test.\n\n```ts\nit()\n```" && !chat.working
        }
        let sent = try XCTUnwrap(AppHelper.asked.withLock { Array($0.dropFirst(start)) }.compactMap { request -> Api.ChatSendParams? in
            if case .chat(.send(let params)) = request.command { return params }; return nil
        }.last)
        XCTAssertEqual(sent.text, "Add a test for the retry path")
        XCTAssertEqual(voice.message, "")
        XCTAssertEqual(voice.note, "Sent")
        XCTAssertEqual(chat.drafts.current.text, "")
        voice.check()
        XCTAssertEqual(speaker.spoken, ["Added one test.\nThere's a code block on screen."])
        XCTAssertEqual(voice.phase, .speaking)
        XCTAssertEqual(voice.reading?.row, chat.transcript.rows.last?.id)
        XCTAssertTrue(listener.muted)
        speaker.finish()
        XCTAssertEqual(voice.phase, .listening)
        XCTAssertNil(voice.reading)
        try await TestSupport.eventually { !listener.muted }
        voice.check()
        XCTAssertEqual(speaker.spoken.count, 1)
    }
}

/// S6d's layout: the corner shares the last line when it leaves room, else takes a short line of its own; after code,
/// a table, a rule or a cut preview, beside text running the other way, or when it is too wide for a line, it takes
/// trailing lines of its own. The search never sees the room.
extension ChatRedesignTests {
    /// A summary corner as the thread builds it, at `size` in a `width` point column.
    static func summaryCorner(_ text: String, width: CGFloat = 370, size: DynamicTypeSize = .large) -> ChatCorner {
        let metrics = ChatCornerMetrics(column: width, measure: ChatMeasure.standard, size: size)
        return ChatCorner(room: text, fits: metrics.fits(text), text: text,
                          spoken: text)
    }

    /// The agent bubble's size in a `width` point column, with `corner` in its corner.
    static func bubbleSize(_ text: String, corner: String?, width: CGFloat = 370, size: DynamicTypeSize = .large,
                           direction: LayoutDirection = .leftToRight) -> CGSize {
        let bubble = ChatBubble(side: .agent) {
            MobileChatMarkdownView(text: text, corner: corner.map { summaryCorner($0, width: width, size: size) })
        }
        .environment(\.chatColumnWidth, width)
        .environment(\.dynamicTypeSize, size)
        .environment(\.layoutDirection, direction)
        let host = UIHostingController(rootView: bubble)
        return host.sizeThatFits(in: CGSize(width: width, height: .greatestFiniteMagnitude))
    }

    func testTheCornerSharesTheLastLineOrTakesAShortLineOfItsOwn() {
        let corner = "3 files +127 −22 · 10:17"
        let short = "Done, tests pass."
        let line = Self.bubbleSize(short, corner: nil).height
        XCTAssertEqual(Self.bubbleSize(short, corner: corner).height, line, accuracy: 0.5, "one line, the corner on it")

        let twoLines = "Right, the invoice.paid path has its own handler and bypasses the guard. Both routes get it."
        let two = Self.bubbleSize(twoLines, corner: nil).height
        XCTAssertGreaterThan(two, line + 10)
        XCTAssertEqual(Self.bubbleSize(twoLines, corner: corner).height, two, accuracy: 0.5, "a short last line keeps the corner")

        // The longest text that still fits one line: the corner cannot share it.
        var full = "Moving"
        for word in String(repeating: "the check into shared middleware ", count: 4).split(separator: " ") {
            let longer = full + " " + word
            if Self.bubbleSize(longer, corner: nil).height > line + 0.5 { break }
            full = longer
        }
        let wrapped = Self.bubbleSize(full, corner: corner).height
        XCTAssertGreaterThan(wrapped, line + 5, "a full last line: the corner wraps to a line of its own")
        XCTAssertLessThan(wrapped, two, "a short line, the corner's height, not a line of text")
    }

    func testAfterCodeATableOrARuleTheCornerTakesALineOfItsOwn() {
        let corner = "3 files +127 −22 · 10:17"
        for text in ["Run this:\n\n```sh\npnpm test billing\n```", "| file | lines |\n|---|---|\n| a.ts | 3 |", "Done.\n\n---"] {
            let plain = Self.bubbleSize(text, corner: nil).height
            let after = Self.bubbleSize(text, corner: corner).height
            XCTAssertGreaterThan(after, plain + 5, "a line of its own after: \(text)")
            XCTAssertLessThan(after, plain + 30, text)
        }
        let fits = Self.summaryCorner(corner)
        var marker = ChatSearchMarker(query: "", current: nil)
        let blocks = MobileChatMarkdownView.contents("Done.", marker: &marker).blocks
        XCTAssertTrue(MobileChatMarkdownView.sharesLine(fits, blocks: blocks, truncated: false, layout: .leftToRight))
        XCTAssertFalse(MobileChatMarkdownView.sharesLine(fits, blocks: blocks, truncated: true, layout: .leftToRight),
                       "after a cut preview's note")
    }

    func testALongFileNameIsShortenedAndALargeTextCornerWrapsInsideTheBubble() {
        let tool = ChatItem(id: "t", kind: .tool, text: "{}", title: "Bash")
        var summary = ChatTurnSummary(steps: [tool], duration: 300, ended: Self.date(days: -1, hour: 10, minute: 17))
        summary.files = ["/work/app/src/routes/PaymentWebhookIdempotencyMiddleware.test.ts"]
        summary.additions = 38
        summary.deletions = 4
        let gb = Self.calendar("en_GB"), now = Self.date(hour: 15, minute: 0)
        XCTAssertEqual(summary.corner(now: now, calendar: gb), "PaymentWebhookIdempotencyMiddleware.test.ts +38 −4 · Yesterday 10:17")
        let metrics = ChatCornerMetrics(column: 370, measure: ChatMeasure.standard, size: .large)
        let short = try? XCTUnwrap(summary.corner(now: now, calendar: gb, fits: metrics.fits))
        XCTAssertTrue(short?.contains("…") == true && short?.hasSuffix(".ts +38 −4 · Yesterday 10:17") == true
                      && short?.hasPrefix("Payment") == true, "the name's middle goes, counts and time stay: \(short ?? "")")
        XCTAssertTrue(metrics.fits(short ?? ""))
        let drawn = UIHostingController(rootView: ChatTurnCorner(text: short ?? "")).sizeThatFits(in: CGSize(width: 1000, height: 100)).width
        XCTAssertLessThanOrEqual(drawn, metrics.column, "never wider than the bubble's text")

        // The largest text size: no name to shorten, too wide for a line; it wraps on lines of its own inside the bubble.
        let many = "14 files +1,204 −380 · Yesterday 10:17"
        XCTAssertFalse(Self.summaryCorner(many, size: .accessibility5).fits)
        let plain = Self.bubbleSize("Done.", corner: nil, size: .accessibility5)
        let wrapped = Self.bubbleSize("Done.", corner: many, size: .accessibility5)
        XCTAssertLessThanOrEqual(wrapped.width, 370)
        XCTAssertGreaterThan(wrapped.height, plain.height * 2, "the corner's own lines under the text: \(plain) \(wrapped)")
    }

    func testTextRunningAgainstTheLayoutGivesTheCornerALineOfItsOwn() {
        XCTAssertEqual(MobileChatMarkdownView.direction(of: "שלום, הבדיקה עברה."), .rightToLeft)
        XCTAssertEqual(MobileChatMarkdownView.direction(of: "42 — تم."), .rightToLeft, "digits and dashes are not letters")
        XCTAssertEqual(MobileChatMarkdownView.direction(of: "Done, שלום."), .leftToRight)
        XCTAssertNil(MobileChatMarkdownView.direction(of: "42 + 7"))
        let corner = "3 files +127 −22 · 10:17"
        let hebrew = "הבדיקה עברה."
        let line = Self.bubbleSize(hebrew, corner: nil).height
        XCTAssertGreaterThan(Self.bubbleSize(hebrew, corner: corner).height, line + 5,
                             "a right-to-left reply in a left-to-right thread: the corner never overdraws its end")
        XCTAssertEqual(Self.bubbleSize(hebrew, corner: corner, direction: .rightToLeft).height,
                       Self.bubbleSize(hebrew, corner: nil, direction: .rightToLeft).height, accuracy: 0.5,
                       "running the layout's way it shares the line")
        let english = "Done, tests pass."
        XCTAssertGreaterThan(Self.bubbleSize(english, corner: corner, direction: .rightToLeft).height,
                             Self.bubbleSize(english, corner: nil, direction: .rightToLeft).height + 5, "and the mirror case")
    }

    func testTheSearchNeverMarksTheCornersRoom() throws {
        var marker = ChatSearchMarker(query: "files", current: 0)
        let blocks = MobileChatMarkdownView.contents("Checked 3 files.", marker: &marker).blocks
        XCTAssertEqual(marker.count, 1)
        guard case .text(_, let text)? = blocks.last else { return XCTFail("a paragraph") }
        let joined = MobileChatMarkdownView.joined(text, room: "3 files +2 −1 · 10:17")
        let marked = joined.runs.filter { $0.backgroundColor != nil }.map { String(joined[$0.range].characters) }
        XCTAssertEqual(marked, ["files"], "the text's match only, not the room's")
        let room = try XCTUnwrap(joined.runs.last)
        XCTAssertNil(room.backgroundColor)
        XCTAssertEqual(room.foregroundColor, .clear)
        XCTAssertTrue(String(joined.characters).hasPrefix("Checked 3 files."))
    }
}


extension ChatRedesignTests {
    func testEveryReplyHasItsTimeAndTheTurnsLastOneItsSummary() {
        let metrics = ChatCornerMetrics(column: 370, measure: ChatMeasure.standard, size: .large)
        let now = Date(), written = now.addingTimeInterval(-60)
        let time = ChatTurnSummary.time(written, now: now, calendar: .autoupdatingCurrent)
        let reply = ChatCorner.reply(time: written, summary: nil, now: now, metrics: metrics)
        XCTAssertEqual(reply?.room, time)
        XCTAssertEqual(reply?.spoken, time)
        XCTAssertNil(reply?.hint)
        let plain = ChatTurnSummary(steps: [], duration: 3, ended: written)
        XCTAssertEqual(ChatCorner.reply(time: written, summary: plain, now: now, metrics: metrics)?.room, time,
                       "a plain answer, the turn's last reply, has its time")
        let tool = ChatItem(id: "t", kind: .tool, text: "", title: "Bash", completed: true)
        let busy = ChatTurnSummary(steps: [tool, tool, tool], duration: 52, ended: written)
        let summary = ChatCorner.reply(time: written, summary: busy, now: now, metrics: metrics)
        XCTAssertEqual(summary?.room, busy.corner(now: now, calendar: .autoupdatingCurrent))
        XCTAssertEqual(summary?.hint, "Shows the steps")
        XCTAssertNil(ChatCorner.reply(time: nil, summary: nil, now: now, metrics: metrics), "read without a time")
    }

    func testWithTimesOnSwipeTheBubbleKeepsNoRoomAndStillSaysItsTime() async throws {
        let metrics = ChatCornerMetrics(column: 370, measure: ChatMeasure.standard, size: .large)
        let now = Date()
        let corner = try XCTUnwrap(ChatCorner.reply(time: now.addingTimeInterval(-60), summary: nil, now: now, metrics: metrics))
        // A last line the time shares in the corner, and one the room pushes onto a line of its own.
        for text in ["The guard skips a repeated event.", String(repeating: "The guard skips a repeated event id ", count: 3)] {
            func size<V: View>(_ view: V) -> CGSize {
                UIHostingController(rootView: view.environment(\.chatColumnWidth, 370).frame(width: 300))
                    .sizeThatFits(in: CGSize(width: 300, height: 1000))
            }
            XCTAssertEqual(size(MobileChatMarkdownView(text: text, corner: corner.spokenOnly)), size(MobileChatMarkdownView(text: text)),
                           "no room kept: \(text)")
        }

        AccessibilityLabelTests.enableAccessibility()
        let found = await TestSupport.windowScene()
        let window = UIWindow(windowScene: try XCTUnwrap(found))
        window.frame = CGRect(x: 0, y: 0, width: 402, height: 400)
        window.rootViewController = UIHostingController(rootView: ChatBubble(side: .agent) {
            MobileChatMarkdownView(text: "The guard skips a repeated event.", corner: corner.spokenOnly)
        }.environment(\.chatColumnWidth, 370))
        window.isHidden = false
        defer { window.isHidden = true }
        try await TestSupport.eventually(diagnostic: "\(AccessibilityLabelTests.elements(in: window).map { ($0.accessibilityLabel, $0.accessibilityValue) })") {
            AccessibilityLabelTests.elements(in: window).contains {
                $0.accessibilityLabel == "The guard skips a repeated event." && $0.accessibilityValue == corner.spoken
            }
        }
    }

    func testTheSwipeSlidesUpToTheColumnThenAFifthAsFar() {
        XCTAssertEqual(ChatReveal.offset(-50, width: 112), 50)
        XCTAssertEqual(ChatReveal.offset(30, width: 112), 0, "toward the trailing edge it stays")
        XCTAssertEqual(ChatReveal.offset(-212, width: 112), 132)
        XCTAssertEqual(ChatRevealDetail.lines("2 files +4 −4 · 10:17"), "2 files +4 −4\n10:17", "the time under the summary")
        XCTAssertEqual(ChatRevealDetail.lines("10:17"), "10:17")
    }

    func testARepliesTimeFadesInBesideItWithTheTurnsSteps() {
        let reveal = ChatReveal()
        reveal.drag(-44, width: 88)
        XCTAssertEqual(reveal.progress, 0.5)
        reveal.drag(-400, width: 88)
        XCTAssertEqual(reveal.progress, 1, "past the column, all the way in")
        XCTAssertEqual(ChatRevealReceived<EmptyView>.room(column: 370, bubble: 200), 164)
        XCTAssertEqual(ChatRevealReceived<EmptyView>.room(column: 370, bubble: 318), ChatRevealReceived<EmptyView>.narrowest,
                       "beside a reply at 86% of the column: a day's word still on a line")

        let now = Date()
        let metrics = ChatCornerMetrics(column: 370, measure: ChatMeasure.standard, size: .large)
        let plain = ChatCorner.swiped(time: now.addingTimeInterval(-60), summary: nil, now: now, metrics: metrics)
        XCTAssertEqual(plain.corner?.drawn, false, "nothing drawn in the corner")
        XCTAssertEqual(plain.time, plain.corner?.spoken)
        XCTAssertFalse(plain.time?.contains("step") ?? true)
    }
}

extension ChatRedesignTests {
    /// Upstream's raw transcript through a private, paused Claude and the real helper's parser.
    private static func nativeThread(_ chat: MobileChatSession, _ action: String,
                                     answered: Bool = true, busy: Bool = true) async throws {
        struct Request: Encodable { let session: String, action: String; let answered: Bool, busy: Bool }
        let request = Request(session: try XCTUnwrap(chat.conversation), action: action, answered: answered, busy: busy)
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        try await TestSupport.ask("chat-thread", text: String(decoding: encoder.encode(request), as: UTF8.self))
    }

    private func openTurnThread(answered: Bool, busy: Bool = true, hold: TimeInterval = 600) async throws -> (MobileChatSession, UIWindow) {
        let seed = try await opened()
        let route = try XCTUnwrap(seed.route)
        let rows = try await MobileParts.chats(route)
        let row = try XCTUnwrap(rows.first { $0.chat == seed.chat })
        addTeardownBlock { try await Self.nativeThread(seed, "restore") }
        seed.update(link: .disconnected, route: nil)
        try await Self.nativeThread(seed, "open", answered: answered, busy: busy)
        let chat = MobileChatSession(key: seed.key, hostName: "fixture",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        _ = try await TestSupport.open(chat, row, route: route)
        try await TestSupport.eventually { chat.working == busy && chat.transcript.openTurn != nil }
        return (chat, try await threadWindow(chat, hold: hold))
    }

    private func threadWindow(_ chat: MobileChatSession, hold: TimeInterval = 600) async throws -> UIWindow {
        AccessibilityLabelTests.enableAccessibility()
        let found = await TestSupport.windowScene()
        let window = UIWindow(windowScene: try XCTUnwrap(found))
        window.frame = CGRect(x: 0, y: 0, width: 402, height: 1400)
        window.rootViewController = UIHostingController(rootView: NavigationStack {
            ChatThreadView(session: chat, space: "app", directory: "/work/app")
        }.environment(\.chatSettle, hold))
        window.isHidden = false
        return window
    }

    /// What the thread shows of the open turn: the answer's corner as VoiceOver reads it, the working row's label and
    /// steps.
    private struct Shown: Equatable {
        var corner: String?
        var row: String?
        var steps: String?
        var hint: String? = nil
        var workingRow: Bool { row != nil }
    }

    private func shown(_ window: UIWindow, reply prefix: String = "Right, the invoice.paid path") -> Shown {
        let elements = AccessibilityLabelTests.elements(in: window)
        let reply = elements.first { $0.accessibilityLabel?.hasPrefix(prefix) == true }
        let row = elements.first { label in
            [" is thinking", " is waiting for your"].contains { label.accessibilityLabel?.contains($0) == true }
        }
        return Shown(corner: reply?.accessibilityValue.flatMap { $0.isEmpty ? nil : $0 },
                     row: row?.accessibilityLabel.map { $0.contains(" is thinking") ? "thinking" : $0 },
                     steps: row?.accessibilityValue, hint: reply?.accessibilityHint.flatMap { $0.isEmpty ? nil : $0 })
    }

    /// Samples the thread at every turn of the main loop until `done`, returning each state seen.
    private func sample(_ window: UIWindow, reply: String = "Right, the invoice.paid path", until done: (Shown) -> Bool) async throws -> [Shown] {
        var seen: [Shown] = []
        let deadline = Date().addingTimeInterval(10)
        while Date() < deadline {
            let now = shown(window, reply: reply)
            if seen.last != now { seen.append(now) }
            if done(now) { return seen }
            try await Task.sleep(for: .milliseconds(2))
        }
        XCTFail("never settled: \(seen)")
        return seen
    }

    /// The states seen over `duration`, sampled at every turn of the main loop.
    private func sample(_ window: UIWindow, for duration: Duration) async throws -> [Shown] {
        var seen: [Shown] = []
        let clock = ContinuousClock(), end = clock.now + duration
        while clock.now < end {
            let now = shown(window)
            if seen.last != now { seen.append(now) }
            try await Task.sleep(for: .milliseconds(2))
        }
        return seen
    }

    /// The open turn's answer's corner: when it was written.
    private var answerTime: String {
        ChatTurnSummary.time(Date(timeIntervalSince1970: 946_719_172), now: Date(), calendar: .autoupdatingCurrent)
    }

    func testWaitingTheRowSaysForWhat() async throws {
        let route = try await TestSupport.open().route
        let row = try await TestSupport.claude("Use the tool with permission to write the fixture marker", route: route)
        let chat = MobileChatSession(key: ChatConversationKey(host: UUID(), node: "native:\(row.terminal ?? 0)"), hostName: "fixture",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        _ = try await TestSupport.open(chat, row, route: route)
        try await TestSupport.eventually(timeout: .seconds(30)) {
            chat.waitingForUser && chat.transcript.rows.contains { $0.kind.label == "agent" && $0.time != nil }
        }
        let reply = try XCTUnwrap(chat.transcript.rows.last { $0.kind.label == "agent" })
        let answerTime = ChatTurnSummary.time(try XCTUnwrap(reply.time), now: Date(), calendar: .autoupdatingCurrent)
        let window = try await threadWindow(chat)
        defer { window.isHidden = true }
        _ = try await sample(window, reply: reply.item.text) { $0.workingRow }
        let seen = try await sample(window, reply: reply.item.text) { $0.row?.hasSuffix("is waiting for your approval") == true }
        XCTAssertEqual(seen.last?.corner, answerTime, "\(seen)")
    }

    /// When the helper says a shell started, for a transcript timestamp of `milliseconds`: the helper reads the time
    /// through Foundation's 2001 epoch and keeps whole milliseconds (helper/bin/src/parts/chat/date.rs).
    static func transcriptDate(_ milliseconds: Int64) -> Date {
        let reference = 978_307_200.0
        let seconds = Double(milliseconds / 1_000), fraction = Double(milliseconds % 1_000) / 1_000
        return Date(timeIntervalSince1970: Double(Int64(((seconds - reference) + fraction + reference) * 1_000)) / 1_000)
    }

    /// One millisecond in nine lands a millisecond early through the helper's 2001-epoch conversion (chat/date.rs).
    func testAShellStartsAtTheHelpersTimeForItsTranscriptTimestamp() {
        XCTAssertEqual(Self.transcriptDate(1_762_873_189_002), Date(timeIntervalSince1970: 1_762_873_189.001))
        XCTAssertEqual(Self.transcriptDate(1_762_873_189_122), Date(timeIntervalSince1970: 1_762_873_189.122))
    }

    func testRunningShellsShowOnTheWorkingRowUntilTheyEnd() async throws {
        let (chat, window) = try await openTurnThread(answered: true, busy: false)
        defer { window.isHidden = true }
        try await Self.nativeThread(chat, "shells")
        let work = try await TestSupport.work()
        let read = try await FilesLink.read(try XCTUnwrap(chat.route), path: work + "/chat-shell-started", offset: 0, length: nil)
        let started = try XCTUnwrap(Int64(String(decoding: read.data, as: UTF8.self)))
        try await TestSupport.eventually { chat.shells.count == 2 }
        XCTAssertEqual(chat.shells.map(\.title), ["Serve the docs", "make test"])
        XCTAssertEqual(chat.shells.map(\.detail), ["python3 -m http.server 8000", nil])
        XCTAssertEqual(chat.shells[0].started, Self.transcriptDate(started))
        XCTAssertEqual(ChatShellsBadge.title(chat.shells), "2 shells running")
        XCTAssertEqual(ChatShellsBadge.title(Array(chat.shells.prefix(1))), "1 shell running: Serve the docs")
        // On the working row, which stays for them with no turn.
        func labels() -> [String] { AccessibilityLabelTests.elements(in: window).compactMap(\.accessibilityLabel) }
        try await TestSupport.eventually(diagnostic: "\(labels())") {
            labels().contains { $0.contains(" is working") } && labels().contains("2 shells running")
        }
        // One clock with the request whose turn left them running (`ChatRequestClock`).
        XCTAssertEqual(chat.clockStart, try XCTUnwrap(chat.transcript.openTurn).started)
        XCTAssertEqual(chat.indicator.label, "working")
        XCTAssertFalse(chat.agentWorks, "A running shell takes no turn: a message goes at once")
        chat.showingShells = true
        // The native queued task notifications end both shells without another tool line.
        try await Self.nativeThread(chat, "shells-ended")
        try await TestSupport.eventually { chat.shells.isEmpty }
        XCTAssertFalse(chat.showingShells)
    }

    func testTheWorkingRowStaysThroughTheTurnCountingTheStepsSinceTheAgentWrote() async throws {
        let (chat, window) = try await openTurnThread(answered: false)
        defer { window.isHidden = true }
        try await TestSupport.eventually(diagnostic: "\(shown(window))") { self.shown(window).steps?.hasPrefix("4 steps") == true }

        // The answer arrives: the row stays, its count starts again as the Mac's next tool group, the corner has its time.
        try await Self.nativeThread(chat, "answer")
        var seen = try await sample(window) { $0.steps == "No steps yet" }
        XCTAssertFalse(seen.contains { !$0.workingRow || $0.corner.map { $0 != answerTime } == true }, "the row all along: \(seen)")
        XCTAssertEqual(seen.last?.corner, answerTime)
        try await Self.nativeThread(chat, "step")
        seen = try await sample(window) { $0.steps?.hasPrefix("1 step,") == true }
        XCTAssertFalse(seen.contains { !$0.workingRow || $0.corner != answerTime }, "\(seen)")

        // The state says idle before the turn's end comes: the row stays all through the hold, the corner its time.
        try await Self.nativeThread(chat, "idle")
        try await TestSupport.eventually { !chat.working }
        seen = try await sample(window, for: .milliseconds(1_000))
        XCTAssertFalse(seen.contains { !$0.workingRow || $0.corner != answerTime }, "the row while the end is on its way: \(seen)")

        try await Self.nativeThread(chat, "end")
        seen = try await sample(window) { !$0.workingRow }
        let summary = try XCTUnwrap(chat.transcript.rows.compactMap(\.kind.summary).last?.spokenCorner(now: Date(), calendar: .autoupdatingCurrent))
        XCTAssertEqual(seen.last?.corner, summary, "the row goes as the summary comes, in one update: \(seen)")
        XCTAssertEqual(seen.last?.hint, "Shows the steps")
    }

    func testATurnsEndBeforeTheIdleStateNeverBringsTheWorkingRowBack() async throws {
        let (chat, window) = try await openTurnThread(answered: true)
        defer { window.isHidden = true }
        _ = try await sample(window) { $0.workingRow }
        try await Self.nativeThread(chat, "end")
        try await TestSupport.eventually { chat.transcript.openTurn == nil }
        XCTAssertTrue(chat.working, "the state still says busy")
        let seen = try await sample(window, for: .milliseconds(1_000))
        XCTAssertFalse(seen.contains { $0.workingRow }, "the working row stays away while the idle state is on its way: \(seen)")
        XCTAssertNotNil(seen.last?.corner)
        try await Self.nativeThread(chat, "idle")
        try await TestSupport.eventually { !chat.working }
        XCTAssertFalse(shown(window).workingRow)
    }

    func testTheHeldWorkingRowReturnsWhenTheHoldEndsOrNewWorkStarts() async throws {
        // A short hold: the busy state that ran through the turn's end outlives it (a subagent still working).
        let (chat, window) = try await openTurnThread(answered: true, hold: 0.3)
        defer { window.isHidden = true }
        _ = try await sample(window) { $0.workingRow }
        try await Self.nativeThread(chat, "end")
        try await TestSupport.eventually { chat.transcript.openTurn == nil }
        try await TestSupport.eventually(diagnostic: "\(shown(window))") { self.shown(window).workingRow }

        // A long hold: another device's prompt makes the agent busy again before its turn starts; the row shows at once.
        let (other, otherWindow) = try await openTurnThread(answered: true)
        defer { otherWindow.isHidden = true }
        _ = try await sample(otherWindow) { $0.workingRow }
        try await Self.nativeThread(other, "end")
        try await Self.nativeThread(other, "idle")
        try await TestSupport.eventually { !other.working && other.transcript.openTurn == nil }
        XCTAssertFalse(shown(otherWindow).workingRow)
        try await Self.nativeThread(other, "busy")
        try await TestSupport.eventually { other.working }
        try await TestSupport.eventually(diagnostic: "\(shown(otherWindow))") { self.shown(otherWindow).workingRow }
    }

    func testAnOpenTurnOfAnIdleAgentShowsNoRowAndTheReplysTime() async throws {
        // A turn left open (interrupted, its end never written) by an agent that is idle.
        let (_, window) = try await openTurnThread(answered: true, busy: false)
        defer { window.isHidden = true }
        try await TestSupport.eventually(diagnostic: "\(shown(window))") {
            AccessibilityLabelTests.elements(in: window).contains { $0.accessibilityLabel?.hasPrefix("Right, the invoice.paid path") == true }
        }
        let seen = try await sample(window, for: .milliseconds(300))
        XCTAssertEqual(seen, [Shown(corner: answerTime)], "the reply's time, no hint, no row")
    }

}


extension ChatRedesignTests {
    private func openedThinking(_ thought: String) async throws -> MobileChatSession {
        struct Reply: Encodable { let prompt: String, thinking: String }
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        let prompt = "thinking for the case"
        let reply = String(decoding: try encoder.encode(Reply(prompt: prompt, thinking: thought)), as: UTF8.self)
        addTeardownBlock { try await AppReplay.retire { try await TestSupport.ask("claude-reply") } }
        try await TestSupport.ask("claude-reply", text: reply)
        let route = try await TestSupport.open().route
        let row = try await TestSupport.claude(prompt, route: route)
        let seed = MobileChatSession(key: ChatConversationKey(host: UUID(), node: "native:\(row.terminal ?? 0)"), hostName: "fixture",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        _ = try await TestSupport.open(seed, row, route: route)
        try await TestSupport.eventually(timeout: .seconds(30)) {
            seed.transcript.turns.contains { $0.items.contains { $0.kind == .reasoning && $0.text == thought } } && !seed.working
        }
        addTeardownBlock { try await Self.nativeThread(seed, "restore") }
        seed.update(link: .disconnected, route: nil)
        struct Thread: Encodable { let session: String, action: String; let answered: Bool, busy: Bool, thinking: Bool }
        let request = Thread(session: try XCTUnwrap(seed.conversation), action: "open", answered: true, busy: false, thinking: true)
        try await TestSupport.ask("chat-thread", text: String(decoding: try encoder.encode(request), as: UTF8.self))
        let chat = MobileChatSession(key: seed.key, hostName: "fixture",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        _ = try await TestSupport.open(chat, row, route: route)
        try await TestSupport.eventually { chat.transcript.rows.compactMap(\.kind.summary).first != nil }
        return chat
    }

    func testTheSummarySitsInTheReplysCornerAndThinkingIsAStep() async throws {
        let thought = "Checking how retries reach the handler."
        let chat = try await openedThinking(thought)
        let turn = try XCTUnwrap(chat.transcript.turns.first { $0.items.contains { $0.text == thought } })
        XCTAssertEqual(ChatStep.steps(turn, directory: nil).first { $0.kind == .think }?.title, thought, "message details list it")
        let summary = try XCTUnwrap(chat.transcript.rows.compactMap(\.kind.summary).first)
        let spoken = try XCTUnwrap(summary.spokenCorner(now: Date(), calendar: .autoupdatingCurrent))

        AccessibilityLabelTests.enableAccessibility()
        let found = await TestSupport.windowScene()
        let window = UIWindow(windowScene: try XCTUnwrap(found))
        window.frame = CGRect(x: 0, y: 0, width: 402, height: 2600)
        window.overrideUserInterfaceStyle = .dark
        window.rootViewController = UIHostingController(rootView: NavigationStack {
            ChatThreadView(session: chat, space: "app", directory: "/work/app", startsAtTop: true)
        }.environment(\.colorScheme, .dark))
        window.isHidden = false
        defer { window.isHidden = true }
        var elements: [NSObject] = []
        try await TestSupport.eventually(diagnostic: "\(elements.compactMap(\.accessibilityLabel))") {
            elements = AccessibilityLabelTests.elements(in: window)
            return elements.contains { $0.accessibilityLabel?.hasPrefix("Stripe retries the same event") == true && $0.accessibilityValue == spoken }
        }
        let reply = try XCTUnwrap(elements.first { $0.accessibilityLabel?.hasPrefix("Stripe retries the same event") == true })
        let label = try XCTUnwrap(reply.accessibilityLabel)
        XCTAssertFalse(label.contains("idempotent") || label.contains("\u{2060}") || label.hasSuffix(" "),
                       "the text alone, the corner's room is not read: \(label)")
        XCTAssertEqual(reply.accessibilityValue, spoken, "the corner is the reply's value")
        XCTAssertEqual(reply.accessibilityHint, "Shows the steps")
        XCTAssertFalse(elements.contains { $0.accessibilityLabel?.contains("+2 −1") == true }, "no element of its own")
        XCTAssertFalse(elements.contains { $0.accessibilityLabel == thought }, "no message of its own")
        XCTAssertTrue(elements.contains { $0.accessibilityLabel?.hasPrefix("Thought: " + thought.prefix(20)) == true }, "in its card")
    }

    /// The 0...255 channels of `image` at `point`.
    private static func pixel(_ image: UIImage, at point: CGPoint) -> [Int] {
        let cg = image.cgImage!
        var pixel = [UInt8](repeating: 0, count: 4)
        let context = CGContext(data: &pixel, width: 1, height: 1, bitsPerComponent: 8, bytesPerRow: 4,
                                space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
        context.draw(cg, in: CGRect(x: -point.x * image.scale, y: -(CGFloat(cg.height) - point.y * image.scale),
                                    width: CGFloat(cg.width), height: CGFloat(cg.height)))
        return pixel.prefix(3).map(Int.init)
    }

    private static func rgb(_ color: UIColor) -> [Int] {
        var red: CGFloat = 0, green: CGFloat = 0, blue: CGFloat = 0, alpha: CGFloat = 0
        color.getRed(&red, green: &green, blue: &blue, alpha: &alpha)
        return [red, green, blue].map { Int(($0 * 255).rounded()) }
    }
}

extension ChatRedesignTests {
    private func openedCodex() async throws -> MobileChatSession {
        try await TestSupport.ask("codex-fixture", text: "start")
        addTeardownBlock { @MainActor in
            await TestSupport.end()
            try await AppReplay.retire { try await TestSupport.ask("codex-fixture", text: "stop") }
        }
        let route = try await TestSupport.open().route
        let row = try await TestSupport.codex("Say hello for the case", route: route)
        let chat = MobileChatSession(key: ChatConversationKey(host: UUID(), node: "native:\(row.terminal ?? 0)"), hostName: "fixture",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        _ = try await TestSupport.open(chat, row, route: route)
        try await TestSupport.eventually { chat.transcript.rows.count >= 2 && !chat.working }
        return chat
    }



    /// A goal set where none is: `/goal <objective>` (upstream testWithoutAGoalTheObjectiveSetsOne, on real Codex).
    func testWithoutAGoalTheObjectiveSetsOne() async throws {
        let chat = try await openedCodex()
        XCTAssertNil(chat.goal)
        XCTAssertFalse(chat.goalStatus.contains { $0.hasSuffix("on the goal") }, "no time on a goal (Codex's context share may show)")
        let start = AppHelper.asked.withLock { $0.count }
        chat.setGoal("Ship it")
        try await TestSupport.eventually { AppHelper.asked.withLock { $0.dropFirst(start).contains {
            if case .chat(.command(let params)) = $0.command { params.text == "/goal Ship it" } else { false }
        } } }
    }

    /// Ending a side conversation whose fork is still starting never abandons the start: the fork is closed as soon as
    /// it exists, and never opened (upstream testEndingASideConversationWhileItsForkStartsClosesTheForkOnceItAnswers,
    /// on real Codex).
    func testEndingASideConversationWhileItsForkStartsClosesTheForkOnceItAnswers() async throws {
        let chat = try await openedCodex()
        let main = try XCTUnwrap(chat.chat)
        let start = AppHelper.asked.withLock { $0.count }
        func asked() -> [Api.Command] { AppHelper.asked.withLock { $0.dropFirst(start).map(\.command) } }
        XCTAssertTrue(chat.openSide(.btw, question: "Which handler runs first?"))
        try await TestSupport.eventually { asked().contains { if case .chat(.side) = $0 { true } else { false } } }
        chat.endSide()
        XCTAssertNil(chat.side)
        XCTAssertFalse(asked().contains { if case .chat(.sideClose) = $0 { true } else { false } }, "No session to close yet")
        XCTAssertFalse(asked().contains { if case .chat(.cancel) = $0 { true } else { false } }, "The fork's start is never abandoned")
        try await TestSupport.eventually(timeout: .seconds(30)) { asked().contains { if case .chat(.sideClose) = $0 { true } else { false } } }
        let closed = try XCTUnwrap(asked().compactMap { if case .chat(.sideClose(let params)) = $0 { params.chat } else { nil } }.first)
        XCTAssertNotEqual(closed, main, "Closed as soon as it exists")
        XCTAssertFalse(asked().contains { if case .chat(.open(let params)) = $0, case .chat(let key) = params.key { key.chat == closed } else { false } },
                       "and never opened")
    }

    func testAllowChangesReopensTheSideWritable() async throws {
        let chat = try await openedCodex()
        XCTAssertTrue(chat.offersSide(.side))
        XCTAssertTrue(chat.openSide(.btw, question: "Can this be fixed?"))
        try await TestSupport.eventually { chat.side?.session != nil }
        let original = try XCTUnwrap(chat.side?.session.flatMap(UInt32.init))
        chat.allowChanges()
        let requests = { AppHelper.asked.withLock { $0.compactMap { ask -> Api.ChatSideParams? in
            if case .chat(.side(let params)) = ask.command { return params }; return nil
        } } }
        try await TestSupport.eventually { requests().count == 2 && chat.side?.session != nil }
        XCTAssertEqual(requests().last?.readOnly, false)
        XCTAssertEqual(requests().last?.question, "Can this be fixed?")
        XCTAssertEqual(chat.side?.mode, .side)
        XCTAssertNotEqual(chat.side?.session, String(original))
        try await TestSupport.eventually { AppHelper.asked.withLock { $0.contains {
            if case .chat(.sideClose(let params)) = $0.command { params.chat == original } else { false }
        } } }
    }


}

extension ChatRedesignTests {













    func testASideQuestionForksReadsAndEndsItsOwnConversation() async throws {
        let chat = try await openedCodex()
        let main = try XCTUnwrap(chat.chat)
        let mainRows = chat.transcript.rows.count
        XCTAssertTrue(chat.offersSide(.btw))
        chat.drafts.edit(text: "/btw Which handler runs first?")
        chat.send()
        XCTAssertEqual(chat.drafts.current.text, "", "The command left the composer")
        XCTAssertTrue(chat.showingSide)
        let side = try XCTUnwrap(chat.side)
        XCTAssertTrue(side.readOnly)
        XCTAssertEqual(side.pending.map(\.text), ["Which handler runs first?"])
        let requests = { AppHelper.asked.withLock { $0.compactMap { ask -> Api.ChatSideParams? in
            if case .chat(.side(let params)) = ask.command { return params }; return nil
        } } }
        try await TestSupport.eventually { requests().count == 1 && side.session != nil }
        XCTAssertEqual(requests().first?.question, "Which handler runs first?")
        XCTAssertEqual(requests().first?.readOnly, true)
        XCTAssertEqual(requests().first?.chat, main, "Forked from the main conversation")
        let fork = try XCTUnwrap(side.session.flatMap(UInt32.init))
        XCTAssertNotEqual(fork, main)
        let expected = "Local fixture reply: Which handler runs first?"
        try await TestSupport.eventually { side.lastAnswer == expected && !side.busy }
        XCTAssertTrue(side.pending.isEmpty, "The question's record took its pending bubble")
        XCTAssertEqual(chat.transcript.rows.count, mainRows, "The side's replies stay out of the main thread")
        let opened = try XCTUnwrap(AppHelper.asked.withLock { $0.compactMap { ask -> Api.ChatOpenParams? in
            guard case .chat(.open(let params)) = ask.command, case .chat(let key) = params.key, key.chat == fork else { return nil }
            return params
        }.first })
        side.draft = "And the second?"
        side.send()
        try await TestSupport.eventually { AppHelper.asked.withLock { $0.contains {
            if case .chat(.send(let params)) = $0.command { return params.chat == fork && params.text == "And the second?" }; return false
        } } }
        chat.bringIntoMain(expected + "\nThen the guard.")
        XCTAssertEqual(chat.drafts.current.text, "> " + expected + "\n> Then the guard.\n\n")
        chat.endSide()
        XCTAssertNil(chat.side)
        XCTAssertFalse(chat.showingSide)
        try await TestSupport.eventually { AppHelper.asked.withLock { asks in
            asks.contains { if case .chat(.sideClose(let params)) = $0.command { params.chat == fork } else { false } }
                && asks.contains { if case .chat(.close(let params)) = $0.command { params.object == opened.object } else { false } }
        } }
    }

    func testReturnFromAHardwareKeyboardPicksTheLitSlashRowThenSends() async throws {
        let chat = try await openedCodex()
        let start = AppHelper.asked.withLock { $0.count }
        let commands = { AppHelper.asked.withLock { $0.dropFirst(start).compactMap { ask -> Api.ChatCommandParams? in
            if case .chat(.command(let params)) = ask.command { return params }; return nil
        } } }
        let found = await TestSupport.windowScene()
        let scene = try XCTUnwrap(found)
        let window = UIWindow(windowScene: scene)
        window.rootViewController = UIViewController()
        window.makeKeyAndVisible()
        defer { window.isHidden = true }
        let view = CodeTextView()
        view.frame = CGRect(x: 0, y: 100, width: 300, height: 40)
        window.rootViewController?.view.addSubview(view)
        view.changed = { chat.drafts.edit(text: $0) }
        view.keyState = { (false, false) }
        view.keyAction = { if $0 == .send { chat.sendFromComposer(showTerminal: nil) } }
        XCTAssertTrue(view.becomeFirstResponder())
        func returnKey() {
            view.hardwareKey(view.keyCommands!.first { $0.input == "\r" && $0.modifierFlags.isEmpty }!)
        }
        chat.drafts.edit(text: "/c")
        XCTAssertEqual(chat.slashCommands.map(\.name), ["/compact", "/copy", "/clear"], "The pinned Codex lists Copy between Compact and Clear")
        returnKey()
        XCTAssertEqual(chat.drafts.current.text, "/compact ", "Return picked the lit row")
        XCTAssertTrue(commands().isEmpty, "and sent nothing")
        XCTAssertTrue(chat.slashCommands.isEmpty, "The list is gone once the command is chosen")
        returnKey()
        try await TestSupport.eventually { commands().count == 1 && !chat.sending }
        XCTAssertEqual(commands().last?.text, "/compact ")

        chat.drafts.edit(text: "/clear")
        XCTAssertEqual(chat.sendFromComposer(showTerminal: nil), .sent, "The draft is the lit command already: it goes")
        var shown = false
        chat.drafts.edit(text: "/terminal")
        XCTAssertEqual(chat.sendFromComposer(showTerminal: { shown = true }), .terminal)
        XCTAssertTrue(shown)
        XCTAssertEqual(ChatSlashCommand.agentName(label: nil, key: "claude"), "Claude Code")
        XCTAssertEqual(ChatSlashCommand.agentName(label: "claude", key: "claude"), "Claude Code")
        XCTAssertEqual(ChatSlashCommand.agentName(label: "Codex", key: "codex"), "Codex")
    }
}

/// Thoughts are steps in the thread's reading, whether the turn runs, ended on a reply or was stopped.
extension ChatRedesignTests {
    /// While the agent works, the stack under its message shows the newest thought, which the next replaces, and it stays afterwards.
    func testTheThoughtStackShowsTheNewestThoughtAndStays() async throws {
        let chat = MobileChatSession(key: ChatConversationKey(host: UUID(), node: "native:7"), hostName: "fixture",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        func record(_ id: String, _ kind: String, _ text: String = "", at time: Int64) throws -> HelperChat.Record {
            var record = ChatFixture.record(id, kind, turn: "t", text: text, time: 946_719_000_000 + time)
            if kind == "reasoning" { record["inline_reasoning"] = true }
            return try Self.record(record)
        }
        chat.receive(live: [try record("t:started", "turn_started", at: 0),
                            try record("u", "user", "Make billing webhook retries idempotent.", at: 1),
                            try record("claude-m", "assistant", "invoice.paid has its own handler and bypasses the guard. Moving the check into shared middleware so both routes get it.", at: 2),
                            try record("claude-a", "reasoning", "The guard keys on the attempt counter, which goes up on every retry.", at: 3)])
        chat.receive(state: HelperChat.State(busy: true, activity: "working", compacting: false))
        let window = try await threadWindow(chat)
        window.frame.size.height = 700
        defer { window.isHidden = true }
        func thoughts() -> [String] {
            // An element can be listed more than once: its labels, each once.
            Set(AccessibilityLabelTests.elements(in: window).compactMap(\.accessibilityLabel)
                .filter { $0.hasPrefix("Thinking: ") || $0.hasPrefix("Thought: ") }).sorted()
        }
        func picture(_ name: String) async throws {
            try await Task.sleep(for: .milliseconds(500))
            let attachment = XCTAttachment(image: UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
                _ = window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
            })
            attachment.name = name; attachment.lifetime = .keepAlways
            add(attachment)
        }
        try await TestSupport.eventually(diagnostic: "\(thoughts())") {
            thoughts() == ["Thinking: The guard keys on the attempt counter, which goes up on every retry."]
        }
        chat.receive(live: [try record("tool", "tool", "ls", at: 4),
                            try record("claude-b", "reasoning", "The fixture reuses one event id across cases. **It needs an id of its own per case**, or the second case finds the first one's row and passes for the wrong reason.", at: 5)])
        try await TestSupport.eventually(diagnostic: "\(thoughts())") {
            thoughts().count == 1 && thoughts()[0].hasPrefix("Thinking: The fixture reuses")
        }
        try await picture("thoughts-live")
        chat.receive(live: [try record("claude-c", "reasoning", "One middleware can serve both routes if it reads the event id from the raw body.", at: 6)])
        try await picture("thoughts-stack")
        chat.openedThoughts = Set(chat.transcript.rows.filter(\.isThoughts).map(\.id))
        try await picture("thoughts-opened")
        chat.openedThoughts = []
        chat.receive(live: [try record("claude-r", "assistant", "Both routes go through one guard now.", at: 7)])
        try await TestSupport.eventually(diagnostic: "\(thoughts())") {
            thoughts() == ["Thought: One middleware can serve both routes if it reads the event id from the raw body."]
        }
        try await picture("thoughts-finished")
    }

    /// The cards at rest, open, and between two thoughts: pictures of what a drag passes through.
    func testTheThoughtCardsAtEveryPlace() async throws {
        let texts = ["Two routes take Stripe's events. Checking which of them the guard covers.", "Short one.",
                     "The guard keys on the attempt counter, which goes up on every retry.",
                     "The event id stays the same across retries, so it is the key to use.",
                     String(repeating: "The raw body is gone once express.json has run, so the middleware has to sit before that. ", count: 9),
                     "The fixture reuses one event id across cases. It needs an id of its own per case."]
        let found = await TestSupport.windowScene()
        let window = UIWindow(windowScene: try XCTUnwrap(found))
        window.frame = CGRect(x: 0, y: 0, width: 402, height: 420)
        defer { window.isHidden = true }
        for (name, position, spread) in [("closed", 5.0, 0.0), ("opening", 5, 0.5), ("open", 5, 1), ("between", 4.5, 1), ("long", 4, 1), ("long-closed", 4, 0), ("older", 3, 1), ("short", 1, 1), ("oldest", 0, 1)] {
            window.rootViewController = UIHostingController(rootView: VStack {
                ChatThoughtCards(texts: texts, position: position, spread: spread, width: 318, line: ChatThoughtBubble.line(.large), palette: .standard) { _ in }
                Spacer()
            }.padding(.top, 60).frame(maxWidth: .infinity).background(Color.canvas).environment(\.colorScheme, .dark))
            window.isHidden = false
            try await Task.sleep(for: .milliseconds(150))
            let attachment = XCTAttachment(image: UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
                _ = window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
            })
            attachment.name = "cards-" + name; attachment.lifetime = .keepAlways
            add(attachment)
        }
        // Travelling moves nothing around the stack: only the front card's text sets its height.
        XCTAssertEqual(ChatThoughtLayout.room(count: 2, spread: 0), 6)
        XCTAssertEqual(ChatThoughtLayout.room(count: 20, spread: 0), 12)
        XCTAssertEqual(ChatThoughtLayout.room(count: 5, spread: 1), ChatThoughtLayout.room(count: 40, spread: 1))
        XCTAssertEqual(ChatThoughtLayout.room(count: 1, spread: 1), 0)
        XCTAssertTrue(ChatThoughtBubble.cut(texts[4], width: 318, typeSize: .large))
        XCTAssertFalse(ChatThoughtBubble.cut(texts[5], width: 318, typeSize: .large))
    }

    func testAThoughtIsAStepHoweverItsTurnStands() throws {
        var thought = ChatFixture.record("claude-a", "reasoning", turn: "t", text: "Checking the **retry** path", time: 946_719_000_002)
        thought["inline_reasoning"] = true
        let running = [ChatFixture.record("t:started", "turn_started", turn: "t", time: 946_719_000_000),
                       ChatFixture.record("u", "user", turn: "t", text: "Fix it", time: 946_719_000_001), thought]
        let reply = ChatFixture.record("r", "assistant", turn: "t", text: "Done.", time: 946_719_000_003)
        let ended = ChatFixture.record("t:ended", "turn_ended", turn: "t", time: 946_719_000_004)
        for (records, rows) in [(running, ["u", "claude-a"]), (running + [ended], ["u", "claude-a"]), (running + [reply, ended], ["u", "claude-a", "r"])] {
            let chat = MobileChatSession(key: ChatConversationKey(host: UUID(), node: "native:7"), hostName: "fixture",
                                         drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
            chat.receive(live: try records.map(Self.record))
            XCTAssertEqual(chat.transcript.rows.map(\.item.id), rows)
            let steps = ChatStep.steps(try XCTUnwrap(chat.transcript.turns.last), directory: nil)
            XCTAssertEqual(steps.map(\.kind), [.think])
            XCTAssertEqual(ChatMessageDetails.stepCount(steps), "1 thought")
            XCTAssertEqual(steps.first?.title, "Checking the retry path", "Markdown's marks do not show in a step's one line")
            XCTAssertNil(chat.currentStep, "Spaces' line says tools; a thought has its own")
        }
    }
}

private extension ChatRedesignTests {
    var conversation: String { ChatFixture.binding["session"] as! String }
    private func helper(_ extra: @escaping (ScriptedHelper.Request) -> ScriptedHelper.Reply? = { _ in nil }) -> ScriptedHelper {
        let helper = ScriptedHelper()
        helper.script { request in
            if let reply = extra(request) { return reply }
            switch request.method {
            case "chat.open": return .open
            case "queue.list": return .result([Any]())
            case "chat.send", "interactions.answer": return .result(["written": true, "may_have_sent": true, "reason": NSNull()])
            case "chat.command": return .result(["kind": "sent", "sent": ["written": true, "may_have_sent": true, "reason": NSNull()]])
            default: return .result(NSNull())
            }
        }
        return helper
    }

    private func opened(_ helper: ScriptedHelper, records: [[String: Any]], earlier: String? = nil,
                        state: [String: Any] = ChatFixture.state(busy: false), key: String = "claude",
                        commands: [String] = []) async throws -> MobileChatSession {
        let chat = MobileChatSession.scripted(helper)
        try await TestSupport.eventually { helper.subscription("chat.open") != nil }
        let id = try XCTUnwrap(helper.subscription("chat.open"))
        var pending = ChatFixture.history(key: key, state: state, pending: true)
        pending["commands"] = commands
        var page = ChatFixture.history(key: key, records: records, earlier: earlier)
        page["commands"] = commands
        helper.notify(id, "chat.history", pending)
        helper.notify(id, "chat.history", page)
        try await TestSupport.eventually { chat.phase == .verified && !chat.loadingHistory }
        return chat
    }
}
