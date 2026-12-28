import Foundation
import XCTest
@testable import DispatchMobile

/// The phone's transcript: the Mac's merge, the thread's rows and the step caption ("5 steps · 1m 26s").
final class ChatTranscriptTests: RecordedCase {
    private func records(_ objects: [[String: Any]]) throws -> [HelperChat.Record] {
        try JSONDecoder().decode([HelperChat.Record].self, from: JSONSerialization.data(withJSONObject: objects))
    }

    /// Claude's thinking (`inline_reasoning`) is a row of its own, shown inline as on the Mac; a reasoning summary
    /// (Codex) stays in the live log.
    func testThinkingAndSummariesAreStepsInOneRow() throws {
        var thinking = ChatFixture.record("think-1", "reasoning", turn: "t1", text: "Checking the retry path first.")
        thinking["inline_reasoning"] = true
        let summary = ChatFixture.record("sum-1", "reasoning", turn: "t1", text: "**Planning**")
        let records = [ChatFixture.record("t1:started", "turn_started", turn: "t1"),
                       ChatFixture.record("user-1", "user", turn: "t1", text: "Fix it"), thinking, summary,
                       ChatFixture.record("agent-1", "assistant", turn: "t1", text: "Done.")]
        var transcript = MobileTranscript()
        transcript.apply(try JSONDecoder().decode([HelperChat.Record].self, from: JSONSerialization.data(withJSONObject: records)),
                         historical: true)
        XCTAssertEqual(transcript.rows.map(\.kind.label), ["user", "thoughts", "agent"])
        XCTAssertEqual(transcript.turns[0].items.filter(\.isStep).map(\.text), ["Checking the retry path first.", "**Planning**"])
    }

    /// Thoughts are steps of the working row and of message details.
    func testThoughtsAreStepsOfTheWorkingRow() throws {
        var thought = ChatFixture.record("agy-s1-thinking", "reasoning", turn: "t1", text: "**Finding the importer**")
        thought["inline_reasoning"] = true
        var transcript = MobileTranscript()
        transcript.apply(try records([ChatFixture.record("t1:started", "turn_started", turn: "t1"),
                                      ChatFixture.record("ask", "user", turn: "t1", text: "Fix it"), thought,
                                      ChatFixture.record("tool-1", "tool", turn: "t1", text: "ls")]), historical: false)
        let turn = try XCTUnwrap(transcript.openTurn)
        XCTAssertEqual(ChatStep.current(turn, directory: nil).map(\.item.id), ["agy-s1-thinking", "tool-1"])
        XCTAssertEqual(ChatStep.current(turn, directory: nil).first?.title, "Finding the importer")
    }

    /// The thoughts under a message are one row: current while they are the open turn's newest work, then only counted.
    @MainActor func testThoughtsUnderAMessageAreOneRow() throws {
        var transcript = MobileTranscript()
        func rows(after record: [String: Any]) throws -> [String] {
            transcript.apply(try records([record]), historical: false)
            return transcript.rows.map { row in
                guard case .thoughts(let thoughts) = row.kind else { return row.kind.label }
                return thoughts.items.map(\.text).joined(separator: "+") + (thoughts.current ? " now" : "")
            }
        }
        func record(_ id: String, _ kind: String, _ text: String = "", at time: Int64 = 0) -> [String: Any] {
            ChatFixture.record(id, kind, turn: "t1", text: text, time: 946_719_000_000 + time * 1000)
        }
        XCTAssertEqual(try rows(after: record("t1:started", "turn_started")), [])
        XCTAssertEqual(try rows(after: record("ask", "user", "Fix it")), ["user"])
        XCTAssertEqual(try rows(after: record("a", "reasoning", "One", at: 2)), ["user", "One now"])
        let row = try XCTUnwrap(transcript.rows.last)
        XCTAssertEqual(try rows(after: record("tool", "tool", "ls", at: 4)), ["user", "One now"], "it stays while its tools run")
        XCTAssertEqual(try rows(after: record("b", "reasoning", "Two", at: 9)), ["user", "One+Two now"])
        XCTAssertEqual(transcript.rows.last?.id, row.id, "the same bubble")
        XCTAssertEqual(ChatThreadView.appended(transcript.rows, after: transcript.rows.first?.id), 0, "the jump button counts messages")
        XCTAssertEqual(try rows(after: record("reply", "assistant", "Found it.", at: 10)), ["user", "One+Two", "agent"])
        if case .thoughts(let thoughts) = transcript.rows[1].kind { XCTAssertEqual(ChatThoughtBubble.caption(0, of: thoughts, live: false), "1 of 2 · 9s") }
        XCTAssertEqual(try rows(after: record("c", "reasoning", "Three", at: 12)), ["user", "One+Two", "agent", "Three now"])
        XCTAssertEqual(try rows(after: record("t1:ended", "turn_ended", at: 13)), ["user", "One+Two", "agent", "Three"])
    }

    /// Thoughts of a turn the agent starts by itself join the stack under its last message; after a prompt they are apart.
    @MainActor func testThoughtsJoinTheAgentsLastMessageAcrossItsOwnTurns() throws {
        func record(_ id: String, _ kind: String, _ turn: String, at time: Int64) -> [String: Any] {
            ChatFixture.record(id, kind, turn: turn, text: kind.hasPrefix("turn") ? "" : id, time: 946_719_000_000 + time * 1000)
        }
        var transcript = MobileTranscript()
        transcript.apply(try records([record("1s", "turn_started", "1", at: 0), record("ask", "user", "1", at: 0), record("waiting", "assistant", "1", at: 10),
                                      record("one", "reasoning", "1", at: 20), record("1e", "turn_ended", "1", at: 21),
                                      record("2s", "turn_started", "2", at: 3600), record("two", "reasoning", "2", at: 3602)]), historical: false)
        func stacks() -> [[String]] {
            transcript.rows.map { row in if case .thoughts(let thoughts) = row.kind { thoughts.items.map(\.id) } else { [row.item.id] } }
        }
        XCTAssertEqual(stacks(), [["ask"], ["waiting"], ["one", "two"]])
        guard case .thoughts(let joined)? = transcript.rows.last?.kind else { return XCTFail("a stack") }
        XCTAssertTrue(joined.current)
        XCTAssertEqual(joined.elapsed, 12, "the hour between is nobody's work")
        transcript.apply(try records([record("done", "assistant", "2", at: 3610), record("2e", "turn_ended", "2", at: 3611),
                                      record("3s", "turn_started", "3", at: 3700), record("again", "user", "3", at: 3700),
                                      record("three", "reasoning", "3", at: 3701)]), historical: false)
        XCTAssertEqual(stacks(), [["ask"], ["waiting"], ["one", "two"], ["done"], ["again"], ["three"]])
    }

    @MainActor func testAThoughtReadsAsRunningText() {
        XCTAssertEqual(ChatThoughtBubble.text("**Reading `Billing`**\n\n  Totals drift by a cent.\n"), "Reading Billing Totals drift by a cent.")
    }

    /// The working row counts the steps since the turn's last message, whoever wrote it, as the Mac's live group does.
    @MainActor func testTheLiveStepsStartAgainAfterAMessageSentMidTurn() throws {
        var transcript = MobileTranscript()
        func steps(after records: [[String: Any]]) throws -> [String] {
            transcript.apply(try self.records(records), historical: false)
            return ChatStep.current(try XCTUnwrap(transcript.openTurn), directory: nil).map(\.item.id)
        }
        func tool(_ id: String) -> [String: Any] { ChatFixture.record(id, "tool", turn: "t1", text: "ls") }
        XCTAssertEqual(try steps(after: [ChatFixture.record("t1:started", "turn_started", turn: "t1"),
                                         ChatFixture.record("ask", "user", turn: "t1", text: "Fix it"), tool("a"), tool("b")]), ["a", "b"])
        XCTAssertEqual(try steps(after: [ChatFixture.record("steer", "user", turn: "t1", text: "Only the tests")]), [])
        XCTAssertEqual(try steps(after: [tool("c")]), ["c"])
    }

    /// A background agent's repeated reports fold into the first one's row, as on the Mac (`ChatNoticeFold`).
    func testRepeatedAdjacentNoticesFoldIntoTheirFirstRow() throws {
        let waiting = "Agent \"Fixture run\" is waiting on its own background work"
        let records = ["a", "b", "c"].flatMap { [ChatFixture.record("\($0):started", "turn_started", turn: $0),
                                                 ChatFixture.record("notice-\($0)", "notice", turn: $0, text: waiting)] }
        var transcript = MobileTranscript()
        transcript.apply(try self.records(records), historical: true)
        XCTAssertEqual(transcript.rows.map(\.noticeText), [waiting + " ×3"])
        XCTAssertTrue(transcript.rows[0].id.contains("notice-a"), "The row keeps the first report's place")
    }

    /// A background task's report is a step of the turn it started, not a row; one still waiting stays a notice, which
    /// folds.
    @MainActor func testABackgroundTasksReportIsAStep() throws {
        let reports = ["Background command \"Run \"all\" tests\" completed (exit code 0)", "Background command \"make\" failed with exit code 2",
                       "Agent \"Review\" finished", "Monitor event: \"Build failed\"", "Monitor \"CI\" stream ended"]
        var transcript = MobileTranscript()
        transcript.apply(try records([ChatFixture.record("t1:started", "turn_started", turn: "t1")]
            + reports.enumerated().map { ChatFixture.record("notice-\($0.offset)", "notice", turn: "t1", text: $0.element) }
            + [ChatFixture.record("done", "assistant", turn: "t1", text: "All done.")]), historical: true)
        XCTAssertEqual(transcript.rows.map(\.item.id), ["done"])
        let steps = ChatStep.steps(try XCTUnwrap(transcript.turns.first), directory: nil)
        XCTAssertEqual(steps.map(\.title), ["Run \"all\" tests · completed", "make · failed", "Review · finished", "Build failed", "CI · stream ended"])
        XCTAssertEqual(steps.map(\.failed), [false, true, false, false, false])
        XCTAssertEqual(steps.map(\.item.exitCode), [0, 2, nil, nil, nil])
        XCTAssertFalse(steps.contains(where: \.running))
        XCTAssertEqual(steps.map(\.item.output), reports)
        for other in ["Agent \"Review\" is waiting on its own background work", "Conversation compacted", "Agent \"", ""] {
            XCTAssertNil(HelperChat.Record.taskReport(other), other)
        }
    }

    /// A provider's error an agent passed on whole reads as what it says; all of it stays in the item.
    @MainActor func testAProvidersErrorSaysWhatHappened() throws {
        let routed = #"429: {"message":"Provider returned error","code":429,"metadata":{"raw":"example/model-1 is temporarily rate-limited upstream. Please retry shortly, or add your own key: https://example.com/keys","provider_name":"Example","retry_after_seconds":26,"headers":{"Retry-After":"26"}}}"#
        let said = "429 · example/model-1 is temporarily rate-limited upstream. Retry after 26 s."
        var transcript = MobileTranscript()
        transcript.apply(try records([ChatFixture.record("t1:started", "turn_started", turn: "t1"),
                                      ChatFixture.record("error", "notice", turn: "t1", text: routed).merging(["title": "Error"]) { $1 }]), historical: true)
        XCTAssertEqual(transcript.rows.map(\.noticeText), [said])
        XCTAssertEqual(transcript.lastAgentItem?.id, "error", "it stands for the reply")
        XCTAssertEqual(transcript.rows.first?.item.output, routed)
        // The list, for a chat read here or only listed by the helper, says the same.
        XCTAssertEqual(ChatConversationSummary.preview("⚠ " + routed), "⚠ " + said)
        XCTAssertEqual(ChatConversationSummary.preview("⚠ Selected model is at capacity."), "⚠ Selected model is at capacity.")
        XCTAssertEqual(ChatConversationSummary.preview(#"It prints {"message":"ok"}"#), #"It prints {"message":"ok"}"#, "a reply's JSON is its own")
        for (text, expected) in [
            (#"API Error: 529 {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#, "API Error: 529 · Overloaded."),
            (#"400: {"error":{"message":"Provider returned error","metadata":{"raw":"{\"error\":{\"message\":\"The prompt is too long\\nfor this model.\"}}"}}}"#, "400 · The prompt is too long for this model."),
            (#"{"error":"no such model"}"#, "no such model."),
            (#"unexpected status 400 Bad Request: {"error":{"message":"The model does not exist.","code":"model_not_found"}}, url: https://example.com/v1/responses, request id: r1"#,
             "unexpected status 400 Bad Request · The model does not exist."),
        ] { XCTAssertEqual(HelperChat.Record.providerError(text), expected) }
        for other in ["Response interrupted.", "Conversation compacted", "Unexpected token { in JSON", #"400: {"code":400}"#, "{}", ""] {
            XCTAssertNil(HelperChat.Record.providerError(other), other)
        }
    }

    /// An answered request's receipt follows the message its step came after, not the whole turn (the Mac's
    /// `ChatRowCacheTests`); a pending one waits at the end.
    @MainActor func testAnAnsweredRequestFollowsItsStepNotItsTurn() throws {
        var transcript = MobileTranscript()
        transcript.apply(try records([ChatFixture.record("t1:started", "turn_started", turn: "t1"),
                                      ChatFixture.record("ask", "user", turn: "t1", text: "Fix it"),
                                      ChatFixture.record("plan", "assistant", turn: "t1", text: "I'll run the audit."),
                                      ChatFixture.record("call", "tool", turn: "t1"),
                                      ChatFixture.record("done", "assistant", turn: "t1", text: "Done.")]), historical: true)
        let turn = try XCTUnwrap(transcript.turns.first), rows = transcript.rows
        XCTAssertEqual(rows.map(\.item.id), ["ask", "plan", "done"])
        for (call, anchor, row) in [("call", nil, 1), (nil, "plan", 1), (nil, "call", 1), (nil, "gone", 1), (nil, nil, nil)] as [(String?, String?, Int?)] {
            let approval = PendingApproval(key: "request", operation: "Run it?", toolItemID: call, anchorTurnID: "t1", anchorItemID: anchor) { _ in }
            XCTAssertNil(ChatThreadView.receiptRow(approval, in: turn, rows: rows), "pending")
            approval.resolve(.allow)
            XCTAssertEqual(ChatThreadView.receiptRow(approval, in: turn, rows: rows), row, "\(call ?? "no call"), \(anchor ?? "no anchor")")
        }
    }

    /// Claude's shell mode records `!cmd` and its output as user messages in markup: the command reads as typed, and
    /// the output is the command's result (never a row), as a native command's printed output is.
    func testShellModeMarkupReadsAsTyped() throws {
        let records = [ChatFixture.record("t1:started", "turn_started", turn: "t1"),
                       ChatFixture.record("in", "user", turn: "t1", text: "<bash-input>ls -a</bash-input>"),
                       ChatFixture.record("out", "user", turn: "t1", text: "<bash-stdout>a\nb</bash-stdout><bash-stderr>warn</bash-stderr>")]
        var transcript = MobileTranscript()
        let applied = transcript.apply(try JSONDecoder().decode([HelperChat.Record].self,
                                                                from: JSONSerialization.data(withJSONObject: records)), historical: false)
        XCTAssertEqual(transcript.rows.map(\.item.text), ["!ls -a"])
        XCTAssertTrue(applied.contains { if case .output("a\nb\nwarn") = $0 { true } else { false } })
        XCTAssertNil(HelperChat.Record.shellInput("<bash-input>ls"), "Not markup: shown as written")
    }

    /// A host's patch line counts at Int's end (an earlier decode clamped them to Int.max) never trap a step, a
    /// turn's summary or the Watch's card: sums hold at the end, and the counts a helper sends are clamped to what a file
    /// can have.
    @MainActor func testPatchCountsPastAnyFileNeverTrap() throws {
        func patch(_ id: String, additions: Int, deletions: Int) -> [String: Any] {
            var value = ChatFixture.record(id, "tool", turn: "t1")
            value["tool"] = ["kind": "patch", "title": "Edit", "symbol": "pencil", "summary": "", "input": "", "language": "",
                             "directory": NSNull(), "failed": false, "read": NSNull(), "search": NSNull(), "shell": NSNull(),
                             "orchestration": false, "patch": true, "confirmed_result": NSNull(), "additions": additions,
                             "deletions": deletions, "children": []] as [String: Any]
            return value
        }
        var transcript = MobileTranscript()
        transcript.apply(try records([ChatFixture.record("t1:started", "turn_started", turn: "t1"),
                                      patch("p1", additions: .max, deletions: 1), patch("p2", additions: 5, deletions: .max)]), historical: true)
        let turn = try XCTUnwrap(transcript.turns.first)
        let summary = ChatTurnSummary(turn)
        let steps = summary.steps.map { ChatStep($0, directory: nil) }
        XCTAssertEqual(steps.map(\.kind), [.patch, .patch])
        XCTAssertEqual(steps.first?.detail, "+\(Int.max) −1")
        XCTAssertEqual(summary.additions, .max)
        XCTAssertEqual(summary.deletions, .max)
        let card = WatchThreadBuilder.summary(summary, directory: nil)
        XCTAssertEqual(card.additions, .max)
        XCTAssertEqual(ChatLink.lines(.max), Int(Int32.max), "a helper's count is clamped where it is decoded")
        XCTAssertEqual(ChatLink.lines(7), 7)
        XCTAssertEqual(Int.max.adding(saturating: 1), .max)
        XCTAssertEqual(Int.min.adding(saturating: -1), .min)
    }

    func testElapsedTextMatchesTheMac() {
        XCTAssertEqual(ChatTurnSummary.elapsed(0), "0s")
        XCTAssertEqual(ChatTurnSummary.elapsed(52.9), "52s")
        XCTAssertEqual(ChatTurnSummary.elapsed(86), "1m 26s")
        XCTAssertEqual(ChatTurnSummary.elapsed(3600 + 5 * 60 + 9), "1h 5m")
    }

    func testCaptionCountsStepsAndTheTurnsDuration() {
        let tool = ChatItem(id: "t", kind: .tool, text: "{}", title: "Read")
        XCTAssertEqual(ChatTurnSummary(steps: [tool], duration: 52).caption, "1 step · 52s")
        XCTAssertEqual(ChatTurnSummary(steps: Array(repeating: tool, count: 5), duration: 86).caption, "5 steps · 1m 26s")
        XCTAssertEqual(ChatTurnSummary(steps: [], duration: 30).caption, "30s")
        // Under 5 s the time says nothing: the count alone.
        XCTAssertNil(ChatTurnSummary(steps: [], duration: 3).caption)
        XCTAssertEqual(ChatTurnSummary(steps: [tool, tool], duration: 4.4).caption, "2 steps")
        XCTAssertEqual(ChatTurnSummary(steps: [tool, tool], duration: 4.6).caption, "2 steps · 5s")
        XCTAssertNil(ChatTurnSummary(steps: [], duration: nil).caption)
    }

    func testATurnReadWithoutTimesHasNoDuration() throws {
        var transcript = MobileTranscript()
        transcript.apply(try records([
            ChatFixture.record("s", "turn_started", turn: "t1"),
            ChatFixture.record("u", "user", turn: "t1", text: "hi"),
            ChatFixture.record("a", "assistant", turn: "t1", text: "hello"),
            ChatFixture.record("e", "turn_ended", turn: "t1")]), historical: true)
        XCTAssertEqual(transcript.rows.map(\.kind.label), ["user", "agent"])
        XCTAssertNil(transcript.rows.last?.kind.summary?.duration)
        XCTAssertNil(transcript.rows.last?.kind.summary?.caption)
    }

    func testOnlyTheLastAgentMessageOfAnEndedTurnCarriesTheCaption() throws {
        var transcript = MobileTranscript()
        let all = try ChatFixture.records("claude-thread")
        // The first turn without its end: still live, so no caption yet.
        let live = all.filter { $0["id"] as? String != "f1:ended" && $0["turn"] as? String == "p1" }
        transcript.apply(try records(live), historical: true)
        XCTAssertEqual(transcript.rows.compactMap(\.kind.summary), [])
        XCTAssertEqual(transcript.openTurn?.id, "p1", "A conversation opened mid-turn shows that turn as live")
        transcript.apply(try records(all), historical: false)
        XCTAssertEqual(transcript.rows.compactMap(\.kind.summary?.caption), ["5 steps · 1m 26s", "4 steps · 52s"])
        XCTAssertEqual(transcript.rows.count, 4, "Re-applied records merge; nothing doubles")
        XCTAssertEqual(transcript.lastAgentItem?.id, "claude-f2-0")
        XCTAssertEqual(transcript.lastActivity, Date(timeIntervalSince1970: 946_719_172))
    }

    /// A turn's end written after its answer is the thread's newest activity: the list's `reply_ms` counts it, so a
    /// thread marked seen through `lastActivity` is not unread again once its row comes from `chat.list`.
    func testATurnsEndAfterItsAnswerIsTheNewestActivity() throws {
        var transcript = MobileTranscript()
        var all = try ChatFixture.records("claude-thread")
        let end = try XCTUnwrap(all.firstIndex { $0["id"] as? String == "f2:ended" })
        all[end]["time_ms"] = Int64(946_719_175_000)
        transcript.apply(try records(all), historical: true)
        XCTAssertEqual(transcript.lastActivity, Date(timeIntervalSince1970: 946_719_175), "the end, 3 s after the answer")
        let reply = ChatConversationSummary(preview: "Done.", finished: true, reply: Date(timeIntervalSince1970: 946_719_175))
        XCTAssertEqual(reply.replied, transcript.lastActivity, "what the seen marker is compared with")
    }

    func testAWrapperThatOnlyRepeatsItsPatchIsOneStep() {
        let diff = "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n"
        var patch = ChatItem(id: "p", kind: .tool, text: "*** Begin Patch\n*** Update File: x\n@@\n-a\n+b\n*** End Patch", title: "apply_patch")
        patch.patch = ChatPatch(documents: [ToolDocument(path: "x", diff: diff, workingDirectory: nil)], state: .completed)
        let wrapper = ChatItem(id: "w", kind: .tool, text: patch.text, title: "shell")
        let shown = ChatTurnSummary.displayed([wrapper, patch], turnID: "t")
        XCTAssertLessThanOrEqual(shown.count, 2)
        XCTAssertEqual(shown.last?.id, "p")
    }
}
