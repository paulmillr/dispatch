import AppKit
import DispatchCore
import SwiftUI
import XCTest
@testable import DispatchApp

@MainActor
final class ChatToolGroupingTests: RecordedCase {
    private func tool(_ id: String) -> ChatItem {
        ChatItem(id: id, kind: .tool, text: "{\"cmd\":\"echo \(id)\"}", title: "exec_command", output: "Output for " + id, completed: true, exitCode: 0)
    }

    func testReplyTimesFollowRecordedMessagesWithAndWithoutSteps() {
        let session = ChatSession(id: System.uuid())
        let date = Date(timeIntervalSince1970: 1_750_000_000)
        session.insert(ChatItem(id: "prompt", kind: .user, text: "Hello"), turnID: "turn", at: date)
        let reply = ChatItem(id: "reply", kind: .assistant, text: "Checking")
        session.insert(reply, turnID: "turn", at: date.addingTimeInterval(60))
        session.insert(tool("one"), turnID: "turn", at: date.addingTimeInterval(61))
        session.insert(tool("two"), turnID: "turn", at: date.addingTimeInterval(62))
        session.insert(ChatItem(id: "final", kind: .assistant, text: "Done"), turnID: "turn", at: date.addingTimeInterval(120))
        let rows = session.transcriptRows
        XCTAssertNil(rows.first?.replyTime)
        XCTAssertEqual(rows.first { $0.group != nil }?.replyTime, date.addingTimeInterval(60))
        XCTAssertEqual(rows.last?.replyTime, date.addingTimeInterval(120))
        // Recorded history can correct a timestamp first observed through a hook.
        session.insert(reply, turnID: "turn", at: date.addingTimeInterval(50), historical: true)
        XCTAssertEqual(session.transcriptRows.first { $0.group != nil }?.replyTime, date.addingTimeInterval(50))
    }

    func testReplyTimesDoNotCollideAcrossDelimitedTurnAndItemIDs() {
        let session = ChatSession(id: System.uuid())
        let date = Date(timeIntervalSince1970: 1_750_000_000)
        session.insert(ChatItem(id: "reply", kind: .assistant, text: "First reply"), turnID: "turn:part", at: date)
        session.insert(ChatItem(id: "prompt", kind: .user, text: "Next question"), turnID: "turn", at: date.addingTimeInterval(90))
        session.insert(ChatItem(id: "part:reply", kind: .assistant, text: "Second reply"), turnID: "turn", at: date.addingTimeInterval(120))
        XCTAssertEqual(session.transcriptRows.compactMap(\.replyTime), [date, date.addingTimeInterval(120)])
        XCTAssertEqual(session.turns.last?.items.map(\.id), ["prompt", "part:reply"])
        session.insert(ChatItem(id: "part:reply", kind: .assistant, text: "Second reply"), turnID: "turn", at: date.addingTimeInterval(100), historical: true)
        XCTAssertEqual(session.transcriptRows.compactMap(\.replyTime), [date, date.addingTimeInterval(100)])
        XCTAssertEqual(session.turns.last?.items.map(\.id), ["prompt", "part:reply"])
    }

    func testNativeReplyTimesShowTheirRecordedTimeNotTheEpoch() throws {
        func record(_ id: String, _ kind: String, _ text: String, at time: Int64?) -> HelperChat.Record {
            HelperChat.Record(id: id, turn: "turn", kind: kind, text: text, title: "", output: "", blocks: [],
                              completed: true, exit_code: nil, patch: nil, time_ms: time, documents: [], tool: nil, inline_reasoning: false)
        }
        let session = ChatSession(id: System.uuid())
        let date = Date(timeIntervalSince1970: 1_750_000_000)
        let ms = Int64(date.timeIntervalSince1970 * 1000)
        session.mergeHistorical([record("prompt", "user", "Hello", at: ms), record("reply", "assistant", "Hi", at: ms + 60_000)]
            .compactMap { $0.display(at: Date(timeIntervalSince1970: 0)) })
        XCTAssertEqual(session.transcriptRows.compactMap(\.replyTime), [date.addingTimeInterval(60)])
        // A live reply carries its own time; one without a time shows none rather than the epoch.
        for live in [record("live", "assistant", "Again", at: ms + 120_000), record("untimed", "assistant", "Later", at: nil)] {
            let shown = try XCTUnwrap(live.display(at: Date(timeIntervalSince1970: 0)))
            guard case .item(let item) = shown.action else { return XCTFail("not an item") }
            session.insert(item, turnID: shown.turnID, at: shown.date)
        }
        XCTAssertEqual(session.transcriptRows.compactMap(\.replyTime), [date.addingTimeInterval(60), date.addingTimeInterval(120)])
    }

    func testStepKindsReadOperationsWithoutDecodingOutput() {
        func kinds(_ items: [ChatItem]) -> [ChatToolStep.Kind] { items.map { ChatToolStep($0, seconds: nil).kind } }
        let items = [
            ChatItem(id: "read1", kind: .tool, text: #"{"cmd":"cat billing.swift"}"#, title: "exec_command"),
            ChatItem(id: "read2", kind: .tool, text: #"{"command":["zsh","-lc","head helpers.swift"]}"#, title: "shell"),
            ChatItem(id: "patch", kind: .tool, text: "*** Begin Patch", title: "functions.apply_patch"),
            ChatItem(id: "shell", kind: .tool, text: #"{"cmd":"swift test"}"#, title: "exec_command", output: String(repeating: "large output\n", count: 100_000))
        ]
        XCTAssertEqual(kinds(items), [.other, .other, .edit, .other])
        let webItems = [
            ChatItem(id: "web-search", kind: .tool, text: #"{"search_query":[{"q":"Swift"}]}"#, title: "web.run"),
            ChatItem(id: "web-open", kind: .tool, text: #"{"open":[{"ref_id":"https://example.com"}]}"#, title: "web__run"),
            ChatItem(id: "web-click", kind: .tool, text: #"{"click":[{"ref_id":"turn0view0","id":7}]}"#, title: "functions.web__run")
        ]
        XCTAssertEqual(kinds(webItems), [.web, .web, .web])
        XCTAssertEqual(kinds([
            ChatItem(id: "large", kind: .tool, text: String(repeating: "command", count: 10_000), title: "exec_command"),
            ChatItem(id: "tools", kind: .tool, text: "", title: "functions.exec"),
            ChatItem(id: "read", kind: .tool, text: "", title: "read_file"),
            ChatItem(id: "search", kind: .tool, text: #"{"cmd":"rg pattern ."}"#, title: "exec_command"),
            ChatItem(id: "input", kind: .tool, text: "", title: "write_stdin"),
            ChatItem(id: "custom", kind: .tool, text: "", title: "Browser")
        ]), Array(repeating: .other, count: 6))
        XCTAssertEqual(kinds([ChatItem(id: "patch", kind: .tool, text: "", title: "apply_patch"),
                              ChatItem(id: "write", kind: .tool, text: "", title: "write_file")]), [.edit, .edit])
        var failed = tool("failed"); failed.exitCode = 1
        XCTAssertEqual([tool("ok"), failed].map { ChatToolStep($0, seconds: nil).failed }, [false, true])
    }

    func testStepTimesAreTheGapsBetweenRecordedSteps() throws {
        let session = ChatSession(id: System.uuid())
        let date = Date(timeIntervalSince1970: 1_750_000_000)
        session.insert(ChatItem(id: "reply", kind: .assistant, text: "Checking"), turnID: "turn", at: date)
        for (id, seconds) in [("one", 1.0), ("two", 3.4), ("three", 44.6)] {
            session.insert(tool(id), turnID: "turn", at: date.addingTimeInterval(seconds))
        }
        let group = try XCTUnwrap(session.transcriptRows.first?.group)
        for (step, seconds) in zip(group.steps, [1, 2.4, 41.2]) { XCTAssertEqual(try XCTUnwrap(step.seconds), seconds, accuracy: 0.001) }
        XCTAssertEqual(group.steps.count, 3)
        XCTAssertEqual(try XCTUnwrap(group.elapsed), 44.6, accuracy: 0.001)
        XCTAssertEqual(ChatToolGroupHeader.caption(count: group.children.count, elapsed: group.elapsed, radio: false), "3 steps · 45s",
                       "Whole seconds")
        XCTAssertEqual(ChatToolGroupHeader.caption(count: 1, elapsed: nil, radio: true), "1 manoeuvre", "No time when one is unknown")
        // Without the message's time the first step is instant; without a step's own time the group's is unknown.
        XCTAssertEqual(ChatToolStep.steps([tool("a"), tool("b")], times: [date, date.addingTimeInterval(5)], start: nil).map(\.seconds), [0, 5])
        let untimed = ChatToolGroup(id: "g", children: [], steps: ChatToolStep.steps([tool("a"), tool("b")], times: [date, nil], start: date))
        XCTAssertNil(untimed.elapsed)
    }

    /// The live turn's newest group and its running step show no time; finished steps and finished groups keep theirs.
    func testLiveGroupShowsNoTimeForItsRunningStep() throws {
        let session = ChatSession(id: System.uuid())
        let date = Date(timeIntervalSince1970: 1_750_000_000)
        session.activeTurnID = "turn"; session.busy = true
        session.insert(ChatItem(id: "reply", kind: .assistant, text: "Checking"), turnID: "turn", at: date)
        for (id, seconds) in [("one", 1.0), ("two", 3.0), ("three", 10.0)] {
            session.insert(tool(id), turnID: "turn", at: date.addingTimeInterval(seconds))
        }
        let group = try XCTUnwrap(session.transcriptRows.last?.group)
        XCTAssertTrue(session.groupIsLive(group))
        XCTAssertTrue(session.groupIsExpanded(group))
        let listed = session.visibleTranscriptRows.compactMap(\.timeline)
        XCTAssertEqual(listed.map(\.running), [false, false, true], "Only its last step is still running")
        XCTAssertEqual(listed.map(\.step.seconds), [1, 2, 7], "Finished steps keep their times")

        session.setGroupExpanded(group, true)
        session.busy = false
        XCTAssertFalse(session.groupIsLive(group))
        XCTAssertEqual(session.visibleTranscriptRows.compactMap(\.timeline).map(\.running), [false, false, false],
                       "A finished turn's steps all show their times")
        XCTAssertEqual(try XCTUnwrap(group.elapsed), 10, accuracy: 0.001)
    }

    /// Collapsed, the live group's header waits for the turn to end before it shows the steps' time, as it does
    /// listing them.
    func testCollapsedLiveGroupShowsNoTimeUntilTheTurnEnds() async throws {
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        let session = ChatSession(id: System.uuid())
        session.sessionID = "collapsed-live-time"; session.toolSteps = .collapsed
        let date = Date(timeIntervalSince1970: 1_750_000_000)
        session.activeTurnID = "turn"; session.busy = true
        session.insert(ChatItem(id: "reply", kind: .assistant, text: "Checking the handler."), turnID: "turn", at: date)
        for (id, seconds) in [("one", 1.0), ("two", 3.0), ("three", 10.0)] {
            session.insert(tool(id), turnID: "turn", at: date.addingTimeInterval(seconds))
        }
        let group = try XCTUnwrap(session.transcriptRows.last?.group)
        XCTAssertFalse(session.groupIsExpanded(group))
        XCTAssertTrue(session.groupIsLive(group))
        let window = makeWindow()
        defer { window.close(); window.contentView = nil }
        window.contentView = NSHostingView(rootView: ChatView(session: session, coordinator: ChatCoordinator(enabled: false),
                                                              focused: false, floatingSwitch: false))
        window.makeKeyAndOrderFront(nil)
        try await TestSupport.eventually(diagnostic: "the live header showed a time") {
            let text = try await PresentationTestSupport.capture(window, named: "collapsed-live", in: "chat-group-validation").text()
            return text.contains("3 steps") && !text.contains("10s")
        }
        session.busy = false; session.activeTurnID = nil
        try await TestSupport.eventually(diagnostic: "the finished header showed no time") {
            let text = try await PresentationTestSupport.capture(window, named: "collapsed-done", in: "chat-group-validation").text()
            return text.contains("3 steps") && text.contains("10s")
        }
    }

    /// The reading of a turn every surface builds on (`ChatTurnBlock`): each message with the steps after it.
    func testATurnReadsAsMessagesWithTheirSteps() {
        func item(_ id: String, _ kind: ChatItem.Kind, _ text: String = "text") -> ChatItem { .init(id: id, kind: kind, text: text) }
        let items = [item("prompt", .user), item("a", .tool), item("claude-thought", .reasoning), item("b", .tool), item("summary", .reasoning),
                     item("claude-empty", .reasoning, ""), item("reply", .assistant), item("c", .tool), item("steer", .user),
                     item("d", .tool), item("notice", .notice), item("final", .assistant)]
        XCTAssertEqual(ChatTurnBlock.blocks(items).map { ($0.message?.id ?? "-") + ":" + $0.steps.map(\.id).joined(separator: ",") }, ["prompt:", "-:a,claude-thought,b,summary", "reply:c", "steer:", "-:d", "notice:", "final:"])
    }

    /// A turn the agent starts by itself (a background task reported) goes on with its last message: its first steps join
    /// that one, listed alone while it works. The user's message, or one on its way, and a notice keep steps apart.
    func testStepsJoinTheAgentsLastMessageAcrossItsOwnTurns() throws {
        let session = ChatSession(id: System.uuid())
        let start = Date(timeIntervalSince1970: 1_750_000_000)
        func insert(_ id: String, _ kind: ChatItem.Kind, _ turn: String, _ seconds: TimeInterval) {
            session.insert(.init(id: id, kind: kind, text: id, title: kind == .tool ? "exec_command" : "", completed: true), turnID: turn,
                           at: start.addingTimeInterval(seconds))
        }
        func begin(_ turn: String, _ seconds: TimeInterval) {
            _ = session.turn(turn, at: start.addingTimeInterval(seconds)); session.activeTurnID = turn; session.busy = true
        }
        func end(_ seconds: TimeInterval) {
            session.noteTurnEnded(session.activeTurnID!)
            session.turns[session.turns.count - 1].ended = start.addingTimeInterval(seconds); session.busy = false
        }
        func rows() -> [String] {
            session.transcriptRows.filter { $0.workedFor == nil }.map { row in
                (row.item?.id ?? "-") + (row.group.map { "(" + $0.children.compactMap(\.item?.id).joined(separator: ",") + ")" } ?? "")
            }
        }
        begin("one", 0); insert("prompt", .user, "one", 0); insert("waiting", .assistant, "one", 10); insert("a", .tool, "one", 20); end(21)
        XCTAssertEqual(rows(), ["prompt", "waiting(a)"])
        // An hour later the background task reports.
        begin("two", 3600); insert("report", .tool, "two", 3602)
        XCTAssertEqual(rows(), ["prompt", "waiting(a,report)"])
        let group = try XCTUnwrap(session.transcriptRows.last?.group)
        XCTAssertTrue(session.groupIsLive(group))
        XCTAssertEqual(session.visibleTranscriptRows.compactMap(\.item?.id), ["prompt", "waiting", "report"], "the folded ones stay folded")
        XCTAssertEqual(session.visibleTranscriptRows.last?.timeline.map { [$0.first, $0.last, $0.running] }, [true, true, true])
        XCTAssertEqual(try XCTUnwrap(group.elapsed), 12, accuracy: 0.001, "the hour between is nobody's work")
        session.setGroupExpanded(group, true)
        XCTAssertEqual(session.visibleTranscriptRows.compactMap(\.item?.id), ["prompt", "waiting", "a", "report"], "opened, it lists all")
        session.expandedToolGroups = []
        insert("done", .assistant, "two", 3610); end(3611)
        XCTAssertEqual(session.visibleTranscriptRows.compactMap(\.item?.id), ["prompt", "waiting", "done"])
        // A turn of steps alone, then one that thinks first.
        begin("three", 3700); insert("b", .tool, "three", 3701); end(3702)
        begin("four", 3800); insert("thought", .reasoning, "four", 3801); insert("next", .assistant, "four", 3802); end(3803)
        XCTAssertEqual(rows(), ["prompt", "waiting(a,report)", "done(b,thought)", "next"])
        // After the user's message, and after a notice, steps are on their own.
        begin("five", 3900); insert("again", .user, "five", 3900); insert("c", .tool, "five", 3901); end(3902)
        begin("six", 4000); insert("d", .tool, "six", 4001); insert("said", .assistant, "six", 4002); end(4003)
        begin("seven", 4100); insert("compacted", .notice, "seven", 4100); end(4101)
        begin("eight", 4200); insert("e", .tool, "eight", 4201)
        XCTAssertEqual(Array(rows().suffix(5)), ["again", "-(c,d)", "said", "compacted", "e"])
        insert("last", .assistant, "eight", 4202); end(4203)
        // While a prompt is on its way, the new turn may be its answer.
        session.optimisticPrompt = .init(id: "sending", kind: .user, text: "And this?")
        begin("nine", 4300); insert("f", .reasoning, "nine", 4301)
        XCTAssertEqual(Array(rows().suffix(3)), ["last", "f", "sending"])
    }

    /// The thought a turn starts with stands in for the message: open until the agent writes one, unless the user closes it.
    func testAnOpeningThoughtStaysOpenUntilTheFirstMessage() throws {
        let session = ChatSession(id: System.uuid())
        session.activeTurnID = "turn"; session.busy = true
        func open() -> [String] { session.visibleTranscriptRows.filter { $0.item?.kind == .reasoning && session.thoughtIsExpanded($0) }.compactMap(\.item?.id) }
        session.insert(.init(id: "prompt", kind: .user, text: "Remove it"), turnID: "turn")
        session.insert(.init(id: "first", kind: .reasoning, text: "Locating the content.", completed: true), turnID: "turn")
        XCTAssertEqual(open(), ["first"], "alone")
        session.insert(tool("one"), turnID: "turn")
        session.insert(.init(id: "second", kind: .reasoning, text: "Two pages have it.", completed: true), turnID: "turn")
        XCTAssertEqual(open(), ["first"], "and as the first step of a group")
        let row = try XCTUnwrap(session.visibleTranscriptRows.first { $0.item?.id == "first" })
        session.setThoughtExpanded(row, false)
        XCTAssertEqual(open(), [])
        session.setThoughtExpanded(row, true)
        XCTAssertEqual(open(), ["first"])
        session.expanded = []
        session.insert(.init(id: "reply", kind: .assistant, text: "Removing it."), turnID: "turn")
        XCTAssertEqual(open(), [], "the message takes its place")
        session.insert(.init(id: "third", kind: .reasoning, text: "Now the tests.", completed: true), turnID: "turn")
        XCTAssertEqual(open(), [], "a thought under a message is a step like any other")
    }

    /// An agent's checklist, opened: a line per step with where it stands, never the text it came as.
    func testAChecklistReadsAsAList() async throws {
        let list = try XCTUnwrap(ChatChecklist("[done] Read the `notes`\n[in progress] Write the summary\nin two parts\n[pending] Check it\n[skipped] Ask"))
        XCTAssertEqual(list.steps.map(\.state), [.done, .current, .open, .dropped])
        XCTAssertEqual(list.steps[1].text, "Write the summary in two parts")
        XCTAssertEqual(ChatChecklist("[completed] Review\n[in_progress] Verify")?.steps.map(\.state), [.done, .current], "Claude Code's words")
        for other in ["", "Fix the bug", "[future] Something", "[1] a footnote"] { XCTAssertNil(ChatChecklist(other), other) }
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        let session = ChatSession(id: System.uuid())
        session.sessionID = "checklist"
        let record = try JSONDecoder().decode(HelperChat.Record.self, from: JSONSerialization.data(withJSONObject: [
            "id": "steps", "turn": "turn", "kind": "tool", "text": "{}", "title": "update_steps", "output": "Steps updated", "blocks": [], "completed": true,
            "documents": [], "inline_reasoning": false,
            "tool": ["kind": "tool", "title": "Steps", "symbol": "checklist", "summary": "Write the summary · 1 of 4 done", "language": "text",
                     "input": "[done] Read the `notes`\n[in progress] Write the summary\n[pending] Check the result\n[skipped] Ask about the title",
                     "failed": false, "children": [], "orchestration": false, "patch": false, "additions": 0, "deletions": 0]]))
        guard case .item(let item)? = record.display(at: .now)?.action else { return XCTFail("a tool") }
        session.turns = [ChatTurn(id: "turn", items: [.init(id: "reply", kind: .assistant, text: "Working through the notes."), item, tool("two")])]
        let group = try XCTUnwrap(session.transcriptRows.first?.group)
        session.setGroupExpanded(group, true); session.expanded.insert(group.children[0].id)
        let window = makeWindow()
        defer { window.close(); window.contentView = nil }
        mount(session, in: window)
        var text = ""
        try await TestSupport.eventually(diagnostic: text) {
            text = try await PresentationTestSupport.capture(window, named: "checklist", in: "chat-group-validation").text()
            return ["Read the notes", "Check the result", "Ask about the title"].allSatisfy(text.contains)
        }
        XCTAssertFalse(text.contains("[done]") || text.contains("Steps updated"), text)
    }

    private func checklist(_ id: String, _ input: String, failed: Bool = false) throws -> ChatItem {
        let record = try JSONDecoder().decode(HelperChat.Record.self, from: JSONSerialization.data(withJSONObject: [
            "id": id, "turn": "turn", "kind": "tool", "text": "{}", "title": "update_steps", "output": "", "blocks": [], "completed": true,
            "documents": [], "inline_reasoning": false,
            "tool": ["kind": "tool", "title": "Steps", "symbol": "checklist", "summary": "", "language": "text", "input": input,
                     "failed": failed, "children": [], "orchestration": false, "patch": false, "additions": 0, "deletions": 0]]))
        guard case .item(let item)? = record.display(at: .now)?.action else { throw CancellationError() }
        return item
    }

    /// Each update of a checklist takes the last one's place, and an opened one stays open.
    func testAMessagesChecklistIsOneStep() throws {
        let session = ChatSession(id: System.uuid())
        session.activeTurnID = "turn"; session.busy = true
        let first = try checklist("l1", "[in progress] Read the notes\n[pending] Write the summary")
        session.turns = [ChatTurn(id: "turn", items: [.init(id: "ask", kind: .user, text: "Go"), .init(id: "reply", kind: .assistant, text: "On it."), first, tool("a")])]
        func steps() -> [String] { session.transcriptRows.flatMap { $0.group?.children ?? [] }.compactMap(\.item?.id) }
        XCTAssertEqual(steps(), ["l1", "a"])
        let row = try XCTUnwrap(session.visibleTranscriptRows.first { $0.item?.id == "l1" })
        session.expanded.insert(row.id)
        XCTAssertEqual(session.workingChecklist?.headline, "Read the notes")
        XCTAssertEqual(session.workingChecklist?.progress, "0 of 2")
        session.turns[0].items += [try checklist("l2", "[done] Read the notes\n[in progress] Write the summary"), tool("b"),
                                   try checklist("refused", "[done] Read the notes\n[done] Write the summary", failed: true)]
        XCTAssertEqual(steps(), ["a", "l2", "b", "refused"])
        let merged = try XCTUnwrap(session.visibleTranscriptRows.first { $0.item?.id == "l2" })
        XCTAssertEqual(merged.id, row.id)
        XCTAssertTrue(session.toolIsExpanded(merged), "opened, it stays open")
        XCTAssertEqual(session.workingChecklist?.headline, "Write the summary")
        XCTAssertEqual(session.workingChecklist?.progress, "1 of 2")
        // The next message has a list of its own, and the user's next prompt starts without one.
        session.turns[0].items += [.init(id: "more", kind: .assistant, text: "Nearly."), try checklist("l3", "[done] Read the notes\n[skipped] Write the summary")]
        XCTAssertEqual(steps(), ["a", "l2", "b", "refused", "l3"])
        XCTAssertEqual(session.workingChecklist?.headline, "All done")
        session.turns[0].ended = .now
        XCTAssertNil(session.workingChecklist)
        session.turns.append(ChatTurn(id: "own", items: [tool("c")])); session.activeTurnID = "own"
        XCTAssertEqual(session.workingChecklist?.progress, "2 of 2", "a turn it starts itself goes on with it")
        session.turns.append(ChatTurn(id: "next", items: [.init(id: "again", kind: .user, text: "And?")])); session.activeTurnID = "next"
        XCTAssertNil(session.workingChecklist)
    }

    /// The line over the composer follows the list while the agent works, opens it, and goes with the turn.
    func testTheWorkingChecklistShowsOverTheComposer() async throws {
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        let session = ChatSession(id: System.uuid())
        session.sessionID = "checklist-bar"; session.active = true; session.showChat = true
        session.busy = true; session.activeTurnID = "turn"
        session.turns = [ChatTurn(id: "turn", items: [.init(id: "reply", kind: .assistant, text: "On it."), tool("a"),
            try checklist("l1", "[done] Read the notes\n[in progress] Write the summary\n[pending] Check the result")])]
        let window = makeWindow()
        defer { window.close(); window.contentView = nil }
        mount(session, in: window)
        func bar() -> NSRect? { PresentationTestSupport.accessibilityFrames("chat-checklist-bar", in: window).first }
        try await TestSupport.eventually(diagnostic: "no line") { (bar()?.height ?? 0) > 10 }
        var text = ""
        try await TestSupport.eventually(diagnostic: text) {
            text = try await PresentationTestSupport.capture(window, named: "checklist-bar", in: "chat-group-validation").text()
            return text.contains("1 of 3")
        }
        XCTAssertFalse(text.contains("Check the result"), text)
        try await TestSupport.eventually(timeout: .seconds(10), diagnostic: "the line did not open") {
            if !PresentationTestSupport.accessibilityFrames("chat-checklist", in: window).isEmpty { return true }
            let frame = try XCTUnwrap(bar())
            try await PresentationTestSupport.hoverAndClick(window, at: NSPoint(x: frame.midX, y: frame.midY))
            return !PresentationTestSupport.accessibilityFrames("chat-checklist", in: window).isEmpty
        }
        try await TestSupport.eventually(diagnostic: text) {
            text = try await PresentationTestSupport.capture(window, named: "checklist-bar-open", in: "chat-group-validation").text()
            return text.contains("Check the result")
        }
        session.turns[0].ended = .now; session.busy = false
        try await TestSupport.eventually(diagnostic: "the line stayed after the turn") { bar() == nil }
    }

    /// Whichever agent thinks, and however it reports it, one group lists the thoughts and tools as it works and folds with
    /// the turn.
    func testThoughtsAreStepsListedWhileTheAgentWorks() async throws {
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        for (agent, prefix, inline) in [("claude", "claude-", true), ("pi", "", true), ("codex", "", false), ("agy", "agy-", true)] {
            let coordinator = ChatCoordinator(enabled: false)
            let session = coordinator.session(for: System.uuid())
            session.agentID = agent; session.active = true; session.showChat = true; session.busy = true; session.activeTurnID = "turn"
            func thought(_ id: String, _ text: String) throws -> ChatItem {
                let record = try JSONDecoder().decode(HelperChat.Record.self, from: JSONSerialization.data(withJSONObject: [
                    "id": prefix + id, "turn": "turn", "kind": "reasoning", "text": text, "title": "Thinking", "output": "",
                    "blocks": [], "completed": true, "documents": [], "inline_reasoning": inline]))
                guard case .item(let item)? = record.display(at: .now)?.action else { throw CancellationError() }
                return item
            }
            session.turns = [.init(id: "turn", items: [.init(id: "prompt", kind: .user, text: "Fix the importer"),
                try thought("first", "**Finding the importer**\n\nI will list the folder first."), tool("one"),
                try thought("second", "The parser drops the last line."), tool("two")])]
            let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 760, height: 480), styleMask: [.titled], backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false
            defer { AppReplay.retire { window.orderOut(nil); window.contentView = nil; window.close(); coordinator.stop() } }
            window.contentView = NSHostingView(rootView: ChatView(session: session, coordinator: coordinator, focused: false, floatingSwitch: false)
                .preferredColorScheme(.dark))
            window.makeKeyAndOrderFront(nil)
            XCTAssertEqual(session.transcriptRows.count, 2, "the prompt and one group: \(agent)")
            XCTAssertEqual(session.visibleTranscriptRows.compactMap { $0.item?.id },
                           ["prompt", prefix + "first", "one", prefix + "second", "two"], "every step while it works: \(agent)")
            var text = ""
            try await TestSupport.eventually(diagnostic: text) {
                text = try await PresentationTestSupport.capture(window, named: "\(agent)-live", in: "chat-group-validation").text()
                return ["2 steps, 2 thoughts", "Finding the importer", "The parser drops"].allSatisfy(text.contains)
            }
            session.insert(.init(id: "reply", kind: .assistant, text: "Fixed.", completed: true), turnID: "turn")
            session.noteTurnEnded("turn"); session.busy = false; session.turns[0].ended = .now
            XCTAssertEqual(session.visibleTranscriptRows.compactMap { $0.item?.id }, ["prompt", "reply"], agent)
        }
    }

    /// Codex reports short reasoning headlines between its tools: steps of the message, never rows that split its group.
    func testReasoningSummariesAreStepsOfTheMessage() async throws {
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        let coordinator = ChatCoordinator(enabled: false)
        let session = coordinator.session(for: System.uuid())
        session.active = true; session.showChat = true; session.busy = true; session.activeTurnID = "turn"
        func summary(_ id: String, _ text: String) -> ChatItem { .init(id: id, kind: .reasoning, text: text, title: "Reasoning summary", completed: true) }
        session.turns = [.init(id: "turn", items: [
            .init(id: "reply", kind: .assistant, text: "Checking the importer."), tool("one"), tool("two"),
            summary("first", "**Planning the next step**"), summary("second", "**Reviewing the parser**")])]
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 760, height: 480), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        defer { AppReplay.retire { window.orderOut(nil); window.contentView = nil; window.close(); coordinator.stop() } }
        window.contentView = NSHostingView(rootView: ChatView(session: session, coordinator: coordinator, focused: false, floatingSwitch: false)
            .preferredColorScheme(.dark))
        window.makeKeyAndOrderFront(nil)
        func shows(_ texts: [String], named name: String) async throws {
            var text = ""
            try await TestSupport.eventually(diagnostic: text) {
                text = try await PresentationTestSupport.capture(window, named: name, in: "chat-group-validation").text()
                return texts.allSatisfy(text.contains)
            }
            XCTAssertFalse(text.contains("Reasoning summary"), text)
        }
        XCTAssertEqual(session.visibleTranscriptRows.compactMap { $0.item?.id }, ["reply", "one", "two", "first", "second"], "Listed while it works")
        try await shows(["2 steps, 2 thoughts", "Reviewing the parser"], named: "summary-live")
        session.insert(tool("three"), turnID: "turn")
        session.insert(tool("four"), turnID: "turn")
        session.busy = false; session.turns[0].ended = .now
        XCTAssertEqual(session.transcriptRows.count, 1)
        let group = try XCTUnwrap(session.transcriptRows.first?.group)
        XCTAssertEqual(group.children.compactMap { $0.item?.id }, ["one", "two", "first", "second", "three", "four"])
        try await shows(["4 steps, 2 thoughts"], named: "summary-collapsed")
        session.setGroupExpanded(group, true)
        try await shows(["Planning the next step", "Reviewing the parser"], named: "summary-opened")
    }

    /// An opened group's step names share one column, wide enough for the common names in the chat's font.
    /// Measured as the step's header draws its name (semibold `detail`), in every chat font: the regular face's width
    /// cut "Search" to "Sear…" in San Francisco.
    func testStepTitleColumnFitsTheCommonNames() {
        AppFont.register()
        for choice in ChatFontChoice.allCases {
            for size in [11.0, 14, 20] {
                var preferences = Preferences()
                preferences.chatFont = choice; preferences.fontSize = size
                let typography = ChatTypography(preferences: preferences)
                for name in ChatTypography.stepNames {
                    let drawn = NSHostingView(rootView: Text(name).font(typography.detail).fontWeight(.semibold).fixedSize()).fittingSize.width
                    XCTAssertGreaterThanOrEqual(typography.stepTitleWidth, drawn, "\(name) in \(choice.rawValue) at \(size)")
                }
                XCTAssertLessThan(typography.stepTitleWidth, typography.characterWidth * 14, "The column stays narrow")
            }
        }
    }

    func testStepChartBarsShareWidthByTimeAndMergeWhenCrowded() {
        func step(_ seconds: TimeInterval?, _ kind: ChatToolStep.Kind = .other, failed: Bool = false) -> ChatToolStep {
            ChatToolStep(kind: kind, failed: failed, seconds: seconds)
        }
        // 100 points: 3 bars of 3 plus 2 gaps of 2 leave 87 to share by time.
        let timed = ChatStepChart.bars([step(1), step(2), step(7)], width: 100)
        for (bar, (x, width)) in zip(timed, [(0, 11.7), (13.7, 20.4), (36.1, 63.9)] as [(CGFloat, CGFloat)]) {
            XCTAssertEqual(bar.x, x, accuracy: 0.001); XCTAssertEqual(bar.width, width, accuracy: 0.001)
        }
        XCTAssertEqual(ChatStepChart.bars([step(1), step(nil), step(7)], width: 100).map(\.width), [32, 32, 32], "Equal without every time")
        // 10 000 steps fill 20 bars of 500, each marked by an edit or failure inside it.
        var many = (0..<10_000).map { _ in step(1) }
        many[1_234] = step(1, .edit); many[9_999] = step(1, failed: true)
        let crowded = ChatStepChart.bars(many, width: 100)
        XCTAssertEqual(crowded.count, 20)
        XCTAssertEqual(crowded.filter { $0.step.kind == .edit }.count, 1)
        XCTAssertTrue(crowded.last?.step.failed == true)
        XCTAssertEqual(crowded.last.map { $0.x + $0.width } ?? 0, 100, accuracy: 0.001)
        XCTAssertEqual(ChatStepChart.bars([], width: 100), [])
    }

    func testConsecutiveToolsGroupWithinTurnsAndKeepApprovalsVisible() {
        let session = ChatSession(id: System.uuid())
        session.turns = [ChatTurn(id: "first", items: [tool("one"), tool("two"),
            ChatItem(id: "message", kind: .assistant, text: "An explanation"), tool("three")]),
            ChatTurn(id: "second", items: [ChatItem(id: "next", kind: .user, text: "And then?"), tool("four"), tool("five")])]
        let approval = PendingApproval(key: "approval", operation: "echo three", turnID: "first") { _ in }
        session.approvals = [approval]
        let rows = session.transcriptRows
        XCTAssertEqual(rows.count, 5)
        XCTAssertEqual(rows[0].group?.children.map { $0.item!.id }, ["one", "two"])
        XCTAssertEqual(rows[1].item?.kind, .assistant)
        XCTAssertEqual(rows[1].group?.children.first?.item?.id, "three", "Steps belong to the preceding assistant bubble")
        XCTAssertTrue(rows[2].approval === approval)
        XCTAssertEqual(rows[4].group?.children.map { $0.item!.id }, ["four", "five"])
        XCTAssertEqual(session.visibleTranscriptRows.count, 5)
        session.expandedToolGroups.insert(rows[0].id)
        XCTAssertEqual(session.visibleTranscriptRows.count, 7)
        XCTAssertTrue(session.visibleTranscriptRows.contains { $0.approval === approval })
        XCTAssertTrue(session.expanded.isEmpty, "Opening a group must leave individual tools collapsed")
        let ids = session.visibleTranscriptRows.map(\.id)
        XCTAssertEqual(Set(ids).count, ids.count)
    }

    func testGroupIdentityAndExpansionSurviveNewToolsAndOutput() {
        let session = ChatSession(id: System.uuid())
        session.turns = [ChatTurn(id: "turn", items: [tool("one"), tool("two")])]
        let groupID = session.transcriptRows[0].id
        let presentationID = session.transcriptRows[0].group!.presentationID
        XCTAssertEqual(session.transcriptRows[0].group!.presentationID, presentationID,
            "Reading cached rows must not restart the summary task")
        let childID = session.transcriptRows[0].group!.children[0].id
        session.expandedToolGroups.insert(groupID)
        session.expanded.insert(childID)
        session.turns[0].items[0].output = "Updated output"
        session.turns[0].items.append(tool("three"))
        XCTAssertEqual(session.transcriptRows[0].id, groupID)
        XCTAssertNotEqual(session.transcriptRows[0].group!.presentationID, presentationID,
            "Changed tools refresh the summary without changing disclosure identity")
        XCTAssertEqual(session.visibleTranscriptRows.count, 4)
        XCTAssertEqual(session.visibleTranscriptRows[1].item?.output, "Updated output")
        session.expandedToolGroups.remove(groupID)
        XCTAssertEqual(session.visibleTranscriptRows.count, 1)
        XCTAssertTrue(session.expanded.contains(childID))
        session.expandedToolGroups.insert(groupID)
        XCTAssertEqual(session.visibleTranscriptRows.count, 4)
        session.resetConversation()
        XCTAssertTrue(session.expandedToolGroups.isEmpty)
        XCTAssertTrue(session.visibleTranscriptRows.isEmpty)
    }

    func testHistoricalMessageSplitsToolGroupsWithoutSharingDisclosureState() throws {
        for reordered in [false, true] {
            let session = ChatSession(id: System.uuid())
            let tools = (1...4).map { tool(String($0)) }
            session.turns = [ChatTurn(id: "turn", items: tools)]
            let original = try XCTUnwrap(session.transcriptRows.first?.group)
            session.expandedToolGroups.insert(original.id)
            let first = reordered ? Array(tools.suffix(2)) : Array(tools.prefix(2))
            let last = reordered ? Array(tools.prefix(2)) : Array(tools.suffix(2))
            session.turns[0].items = first + [ChatItem(id: "explanation", kind: .assistant, text: "More context from history")] + last
            let groups = session.transcriptRows.compactMap(\.group)
            XCTAssertEqual(groups.count, 2)
            XCTAssertEqual(Set(groups.map(\.id)).count, 2, "Separate groups must not share expansion state after history reconciliation")
            XCTAssertEqual(groups.first?.id, original.id)
            XCTAssertEqual(session.visibleTranscriptRows.filter { $0.toolGroupID != nil }.compactMap { $0.item?.id }, first.map(\.id))
        }
    }

    func testMergingToolGroupsKeepsPreviouslyVisibleToolsExpanded() throws {
        let session = ChatSession(id: System.uuid())
        let tools = (1...4).map { tool(String($0)) }
        session.turns = [ChatTurn(id: "turn", items: Array(tools.prefix(2))
            + [ChatItem(id: "explanation", kind: .assistant, text: "Temporary message")]
            + Array(tools.suffix(2)))]
        let groups = session.transcriptRows.compactMap(\.group)
        let expanded = try XCTUnwrap(groups.last)
        session.setGroupExpanded(expanded, true)
        session.turns[0].items = tools
        let merged = try XCTUnwrap(session.transcriptRows.first?.group)
        XCTAssertTrue(session.groupIsExpanded(merged), "History merging must not hide tools the user was reading")
        XCTAssertEqual(session.visibleTranscriptRows.filter { $0.toolGroupID != nil }.compactMap { $0.item?.id }, tools.map(\.id))
        session.turns[0].items[3].output = "Updated output"
        XCTAssertEqual(session.transcriptRows.first?.group?.id, merged.id)
        XCTAssertEqual(session.visibleTranscriptRows.last?.item?.output, "Updated output")
    }

    func testMergingLiveToolGroupsPreservesManualCollapse() throws {
        let session = ChatSession(id: System.uuid())
        session.activeTurnID = "turn"; session.busy = true
        let tools = (1...4).map { tool(String($0)) }
        session.turns = [ChatTurn(id: "turn", items: Array(tools.prefix(2))
            + [ChatItem(id: "explanation", kind: .assistant, text: "Temporary message")]
            + Array(tools.suffix(2)))]
        let group = try XCTUnwrap(session.transcriptRows.last?.group)
        XCTAssertTrue(session.groupIsExpanded(group))
        session.setGroupExpanded(group, false)
        session.turns[0].items = tools
        let merged = try XCTUnwrap(session.transcriptRows.first?.group)
        XCTAssertFalse(session.groupIsExpanded(merged), "History must not reopen a manually collapsed live group")
        XCTAssertTrue(session.visibleTranscriptRows.allSatisfy { $0.toolGroupID == nil })
        session.turns[0].items[3].output = "More output"
        XCTAssertEqual(session.transcriptRows.first?.group?.id, merged.id)
        XCTAssertTrue(session.visibleTranscriptRows.allSatisfy { $0.toolGroupID == nil })
    }

    func testMergedGroupDisclosureSurvivesPresentationRestore() throws {
        for (expanded, historyLoaded) in [(false, false), (false, true), (true, false), (true, true)] {
            let session = ChatSession(id: System.uuid())
            session.activeTurnID = "turn"; session.busy = !expanded
            let tools = (1...4).map { tool(String($0)) }
            session.turns = [ChatTurn(id: "turn", items: Array(tools.prefix(2))
                + [ChatItem(id: "explanation", kind: .assistant, text: "Temporary message")]
                + Array(tools.suffix(2)))]
            session.setGroupExpanded(try XCTUnwrap(session.transcriptRows.last?.group), expanded)
            session.turns[0].items = tools
            let merged = try XCTUnwrap(session.transcriptRows.first?.group)
            XCTAssertEqual(session.groupIsExpanded(merged), expanded)
            let restored = ChatSession(id: System.uuid())
            restored.activeTurnID = "turn"; restored.busy = !expanded
            if historyLoaded {
                restored.turns = session.turns
                _ = restored.visibleTranscriptRows
            }
            restored.restorePresentation(session.presentation)
            if !historyLoaded { restored.turns = session.turns }
            let group = try XCTUnwrap(restored.transcriptRows.first?.group)
            XCTAssertEqual(group.id, merged.id)
            XCTAssertEqual(restored.groupIsExpanded(group), expanded)
            XCTAssertEqual(restored.visibleTranscriptRows.filter { $0.toolGroupID != nil }.count, expanded ? 4 : 0)
            restored.turns[0].items.insert(tool("older"), at: 0)
            let paged = try XCTUnwrap(restored.transcriptRows.first?.group)
            XCTAssertEqual(paged.id, merged.id, "Loading earlier tools must keep the restored disclosure identity")
            XCTAssertEqual(restored.groupIsExpanded(paged), expanded)
            XCTAssertEqual(restored.visibleTranscriptRows.filter { $0.toolGroupID != nil }.count, expanded ? 5 : 0)
        }
    }

    func testCollapsedHugeGroupDoesNotFormatHiddenTools() async throws {
        let session = ChatSession(id: System.uuid())
        session.sessionID = "large-group"
        let output = String(repeating: "large output\n", count: 2_000)
        session.turns = [ChatTurn(id: "turn", items: (0..<10_000).map {
            var item = tool(String($0)); item.output = output; return item
        })]
        let baseline = await ToolPresentationCache.shared.builds
        let window = makeWindow()
        defer { AppReplay.retire { window.close(); window.contentView = nil } }
        mount(session, in: window)
        try await Task.sleep(for: .milliseconds(300))
        let builds = await ToolPresentationCache.shared.builds - baseline
        XCTAssertEqual(builds, 0, "Collapsed groups must not parse hidden tool payloads")
        XCTAssertEqual(session.visibleTranscriptRows.count, 1)
        XCTAssertEqual(session.transcriptRows[0].group?.children.count, 10_000)
        try await click(x: 80, y: 700 - 22 - 19, window: window)
        XCTAssertEqual(session.visibleTranscriptRows.count, 2 + ChatStepsShown.limit, "the header, the button for the earlier steps, the newest")
        session.showEveryStep(ofGroup: try XCTUnwrap(session.transcriptRows[0].group).id)
        XCTAssertEqual(session.visibleTranscriptRows.count, 10_001)
        let scroll = try XCTUnwrap(PresentationTestSupport.views(of: NSScrollView.self, in: try XCTUnwrap(window.contentView)).max { ($0.documentView?.frame.height ?? 0) < ($1.documentView?.frame.height ?? 0) })
        XCTAssertLessThan(scroll.contentView.bounds.minY, 100, "Opening a group must show its first tools, not jump to the last one")
        let openedBuilds = await ToolPresentationCache.shared.builds - baseline
        XCTAssertLessThan(openedBuilds, 150)
    }

    func testNativeGroupAndChildUnwrapIndependentlyAndRetainState() async throws {
        AppFont.register()
        let session = ChatSession(id: System.uuid())
        session.sessionID = "grouped-tools"; session.atBottom = false
        session.turns = [ChatTurn(id: "turn", items: [tool("one"), tool("two"), tool("three")])]
        let groupID = session.transcriptRows[0].id
        let childID = session.transcriptRows[0].group!.children[0].id
        let window = makeWindow()
        defer { AppReplay.retire { window.close(); window.contentView = nil } }
        mount(session, in: window)
        try await Task.sleep(for: .milliseconds(300))
        func capture(_ name: String) async throws -> String {
            try await PresentationTestSupport.capture(window, named: name, in: "chat-group-validation").text()
        }
        let collapsed = try await capture("collapsed")
        // OCR can omit the isolated count at smaller selected label sizes.
        XCTAssertTrue(collapsed.contains("steps"), collapsed)
        XCTAssertEqual(session.transcriptRows.first?.group?.children.count, 3)
        XCTAssertFalse(collapsed.contains("echo one"), collapsed)
        try await click(x: 80, y: 700 - 22 - 19, window: window)
        XCTAssertTrue(session.expandedToolGroups.contains(groupID), "Clicking the step text must open the group")
        XCTAssertTrue(session.expanded.isEmpty)
        let children = try await capture("children")
        XCTAssertTrue(children.contains("echo one"), children)
        XCTAssertFalse(children.contains("Output for one"), children)
        let content = try XCTUnwrap(window.contentView)
        let labels = try await PresentationTestSupport.capture(content).recognizedText()
        let toolLabel = try XCTUnwrap(labels.first { $0.topCandidates(1).first?.string.contains("echo") == true })
        let rowY = toolLabel.boundingBox.midY * content.bounds.height
        let point = content.convert(NSPoint(x: 450, y: content.isFlipped ? content.bounds.height - rowY : rowY), to: nil)
        try await click(x: point.x, y: point.y, window: window)
        XCTAssertTrue(session.expanded.contains(childID))
        XCTAssertTrue(session.expandedToolGroups.contains(groupID), "Child disclosure must not close its group")
        let inner = try await capture("inner-expanded")
        XCTAssertTrue(inner.contains("Output for one"), inner)
        try await click(x: 80, y: 700 - 22 - 19, window: window)
        XCTAssertFalse(session.expandedToolGroups.contains(groupID))
        XCTAssertTrue(session.expanded.contains(childID))
        try await click(x: 80, y: 700 - 22 - 19, window: window)
        let snapshot1 = try await capture("reopened")
        XCTAssertTrue(snapshot1.contains("Output for one"))
        // Remounting is how switching back from the terminal reconstructs chat.
        window.contentView = nil
        session.atBottom = false; session.scrollAnchor = nil
        mount(session, in: window)
        try await Task.sleep(for: .milliseconds(300))
        let snapshot2 = try await capture("restored")
        XCTAssertTrue(snapshot2.contains("Output for one"))
    }

    func testReplyTimeStaysBesideStepsAcrossExpansionAndNarrowLayout() async throws {
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        let session = ChatSession(id: System.uuid())
        session.sessionID = "reply-time-layout"; session.atBottom = false
        let date = try XCTUnwrap(Calendar.current.date(from: DateComponents(year: 2026, month: 9, day: 15, hour: 13, minute: 24)))
        session.insert(ChatItem(id: "reply", kind: .assistant, text: "Checking the handler."), turnID: "turn", at: date)
        session.insert(tool("one"), turnID: "turn", at: date.addingTimeInterval(1))
        session.insert(tool("two"), turnID: "turn", at: date.addingTimeInterval(2))
        let group = try XCTUnwrap(session.transcriptRows.first?.group)
        let window = makeWindow()
        defer { AppReplay.retire { window.close(); window.contentView = nil } }
        window.contentView = NSHostingView(rootView: ChatView(session: session, coordinator: ChatCoordinator(enabled: false), focused: false, floatingSwitch: false)
            .environment(\.locale, Locale(identifier: "en_GB")))
        window.makeKeyAndOrderFront(nil)
        for (name, width, expanded) in [("collapsed", 900.0, false), ("expanded", 900.0, true), ("narrow", 480.0, true), ("interrupted", 480.0, false)] {
            if name == "interrupted" {
                session.busy = false; session.activeTurnID = nil
                session.terminalAttention = "Response interrupted"
                session.turns[0].items[2].exitCode = 130
            }
            window.setContentSize(NSSize(width: width, height: 700))
            session.setGroupExpanded(group, expanded)
            try await Task.sleep(for: .milliseconds(250))
            let snapshot = try await PresentationTestSupport.capture(window, named: "reply-time-" + name, in: "chat-group-validation")
            func bounds(_ text: String) throws -> CGRect {
                let box = try snapshot.box(of: text)
                let captured = try snapshot.text()
                return try XCTUnwrap(box, "Missing \(text) in \(name): \(captured)")
            }
            let steps = try bounds("steps"), time = try bounds("13:24")
            XCTAssertGreaterThan(time.minX, steps.maxX)
            XCTAssertEqual(time.midY, steps.midY, accuracy: 0.015)
            XCTAssertLessThan(time.maxX, 1)
        }
    }

    func testLiveMessageStepsCollapseAtCompletionAndRespectManualChoice() throws {
        let session = ChatSession(id: System.uuid())
        session.activeTurnID = "turn"; session.busy = true
        session.turns = [ChatTurn(id: "turn", items: [
            ChatItem(id: "message", kind: .assistant, text: "Updating the handler."), tool("one"), tool("two")])]
        let row = try XCTUnwrap(session.transcriptRows.first)
        let group = try XCTUnwrap(row.group)
        XCTAssertEqual(row.item?.id, "message")
        // Live, the group lists every step so far.
        XCTAssertTrue(session.groupIsExpanded(group))
        XCTAssertEqual(session.visibleTranscriptRows.map { $0.item?.id }, ["message", "one", "two"])
        XCTAssertFalse(session.visibleTranscriptRows[0].bubbleEnd)
        XCTAssertFalse(session.visibleTranscriptRows[1].bubbleStart)
        XCTAssertTrue(session.visibleTranscriptRows[2].bubbleEnd)
        session.turns[0].items.append(tool("three"))
        XCTAssertEqual(session.visibleTranscriptRows.map { $0.item?.id }, ["message", "one", "two", "three"])
        XCTAssertEqual(session.visibleTranscriptRows.compactMap { $0.timeline.map { [$0.first, $0.last, $0.running] } },
                       [[true, false, false], [false, false, false], [false, true, true]])
        session.turns[0].items.removeLast()
        session.setGroupExpanded(group, false)
        XCTAssertEqual(session.visibleTranscriptRows.count, 1)
        session.turns[0].items.append(tool("three"))
        XCTAssertEqual(session.visibleTranscriptRows.count, 1, "Live output must respect a manual collapse")
        session.setGroupExpanded(group, true)
        session.busy = false
        XCTAssertEqual(session.visibleTranscriptRows.count, 4, "Manual expansion survives completion")
        let restored = ChatSession(id: System.uuid())
        restored.restorePresentation(session.presentation)
        XCTAssertEqual(restored.expandedToolGroups, session.expandedToolGroups)
        session.expandedToolGroups = []
        session.busy = true
        XCTAssertEqual(session.visibleTranscriptRows.count, 4)
        session.busy = false
        XCTAssertEqual(session.visibleTranscriptRows.count, 1, "Automatic expansion ends with the turn")
    }

    private func makeWindow() -> NSWindow {
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 900, height: 700), styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        return window
    }
    private func mount(_ session: ChatSession, in window: NSWindow) {
        window.contentView = NSHostingView(rootView: ChatView(session: session, coordinator: ChatCoordinator(enabled: true), focused: false, floatingSwitch: false)
            .foregroundStyle(Chrome.ink).preferredColorScheme(.dark))
        window.makeKeyAndOrderFront(nil)
    }
    private func click(x: CGFloat, y: CGFloat, window: NSWindow) async throws {
        try PresentationTestSupport.click(window, at: NSPoint(x: x, y: y))
        try await Task.sleep(for: .milliseconds(200))
    }
}

extension ChatToolGroupingTests {
    /// Sending shows the agent busy before its new turn starts, while the active turn is still the ended one: that
    /// turn's newest group stays closed instead of listing its steps until the new turn's start hides them again.
    func testEndedTurnGroupStaysClosedWhileNextPromptStarts() throws {
        let session = ChatSession(id: System.uuid())
        session.activeTurnID = "turn"; session.busy = true
        session.turns = [ChatTurn(id: "turn", items: [
            ChatItem(id: "message", kind: .assistant, text: "Updating the handler."), tool("one"), tool("two")])]
        let group = try XCTUnwrap(session.transcriptRows.first?.group)
        XCTAssertEqual(session.visibleTranscriptRows.map { $0.item?.id }, ["message", "one", "two"])
        session.turns[0].ended = Date(timeIntervalSince1970: 1_750_000_000)
        session.busy = false
        XCTAssertEqual(session.visibleTranscriptRows.map { $0.item?.id }, ["message"])
        session.busy = true
        XCTAssertNil(session.liveTurnID)
        XCTAssertFalse(session.groupIsLive(group))
        XCTAssertEqual(session.visibleTranscriptRows.map { $0.item?.id }, ["message"], "The ended turn's last step stays hidden")
        session.activeTurnID = "next"
        _ = session.turn("next")
        XCTAssertEqual(session.liveTurnID, "next")
        XCTAssertEqual(session.visibleTranscriptRows.map { $0.item?.id }, ["message"])
    }
}

extension ChatToolGroupingTests {
    func testMessageInfoShowsRawDateIdentitiesAndRecord() throws {
        let record = HelperChat.Record(id: "reply", turn: "turn", kind: "assistant", text: "Checked/handled", title: "", output: "",
                                       blocks: [], completed: true, exit_code: nil, patch: nil, time_ms: 1_750_000_060_500,
                                       documents: [], tool: nil, inline_reasoning: false)
        let shown = try XCTUnwrap(record.display(at: Date(timeIntervalSince1970: 0)))
        guard case .item(let item) = shown.action else { return XCTFail("not an item") }
        let info = ChatMessageInfo(date: shown.date, item: item, rowID: "row", turnID: "turn", agent: "Codex",
                                   conversation: "raw-message", host: "build.example", offset: 4096)
        let fields = Dictionary(uniqueKeysWithValues: info.fields.map { ($0.label, $0.value) })
        XCTAssertEqual(fields["UTC"], "2025-06-15T15:07:40.500Z")
        XCTAssertEqual(fields["Epoch ms"], "1750000060500")
        XCTAssertEqual(fields["Time from"], "record time_ms")
        XCTAssertEqual(fields["Kind"], "assistant")
        XCTAssertEqual(fields["Turn"], "turn")
        XCTAssertEqual(fields["Host"], "build.example")
        XCTAssertEqual(fields["Offset"], "4096 bytes")
        XCTAssertNil(fields["Completed"], "Only tools and commands say whether they completed")
        XCTAssertNil(fields["Exit code"])
        // The record as the helper sent it: sorted keys, slashes unescaped.
        let json = try XCTUnwrap(info.record)
        XCTAssertTrue(json.contains(#""text" : "Checked/handled""#), json)
        XCTAssertTrue(json.contains(#""time_ms" : 1750000060500"#), json)
        XCTAssertTrue(info.text.hasPrefix("Local"))
        XCTAssertTrue(info.text.hasSuffix(json))
        // A message the app made itself has its time from the index and no record.
        let local = ChatMessageInfo(date: Date(timeIntervalSince1970: 1_750_000_000), item: ChatItem(id: "prompt", kind: .user, text: "Hi"),
                                    rowID: "row")
        let localFields = Dictionary(uniqueKeysWithValues: local.fields.map { ($0.label, $0.value) })
        XCTAssertEqual(localFields["Time from"], "transcript index")
        XCTAssertEqual(localFields["Epoch ms"], "1750000000000")
        XCTAssertNil(localFields["Turn"])
        XCTAssertNil(local.record)
        XCTAssertTrue(local.text.hasSuffix("No helper record."))
    }

    func testReplyQuotesTheMessageAboveTheDraft() {
        let session = ChatSession(id: System.uuid())
        session.draft = "Then ship it."
        let focus = session.focusRequest
        session.reply(quoting: "Checked the handler.\n\nTwo retries left.")
        XCTAssertEqual(session.draft, "> Checked the handler.\n>\n> Two retries left.\n\nThen ship it.")
        XCTAssertNotEqual(session.focusRequest, focus, "The composer takes focus")
    }

    /// Right-clicking a message's text, as the iPhone's long press: Copy Message, Reply (an agent's message only) and
    /// Info above the text's own items; Info opens the message's details.
    func testRightClickingAMessageOffersCopyReplyAndInfo() async throws {
        guard #available(macOS 26, *) else { throw XCTSkip("Messages are native text views from macOS 26") }
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        func record(_ id: String, _ kind: String, _ text: String, at time: Int64) -> HelperChat.Record {
            HelperChat.Record(id: id, turn: "turn", kind: kind, text: text, title: kind == "tool" ? "exec_command" : "", output: "",
                              blocks: [], completed: true, exit_code: kind == "tool" ? 0 : nil, patch: nil, time_ms: time,
                              documents: [], tool: nil, inline_reasoning: false)
        }
        let session = ChatSession(id: System.uuid())
        session.sessionID = "message-menu"; session.atBottom = false
        let ms: Int64 = 1_750_000_000_000
        session.mergeHistorical([record("prompt", "user", "Hello", at: ms), record("reply", "assistant", "Checking the handler.", at: ms + 60_000),
                                 record("one", "tool", #"{"cmd":"echo one"}"#, at: ms + 61_000),
                                 record("two", "tool", #"{"cmd":"echo two"}"#, at: ms + 62_000),
                                 record("final", "assistant", "Done.", at: ms + 120_000)]
            .compactMap { $0.display(at: Date(timeIntervalSince1970: 0)) })
        let window = makeWindow()
        defer { window.close(); window.contentView = nil }
        mount(session, in: window)
        func menu(_ text: String) async throws -> (NSTextView, NSMenu) {
            var found: NSTextView?
            try await TestSupport.eventually(diagnostic: "No text view for \(text)") {
                found = PresentationTestSupport.views(of: NSTextView.self, in: try XCTUnwrap(window.contentView)).first { $0.string == text }
                return found != nil
            }
            let view = try XCTUnwrap(found)
            let point = view.convert(NSPoint(x: 4, y: 4), to: nil)
            let event = try XCTUnwrap(NSEvent.mouseEvent(with: .rightMouseDown, location: point, modifierFlags: [], timestamp: 0,
                                                         windowNumber: window.windowNumber, context: nil, eventNumber: 0,
                                                         clickCount: 1, pressure: 1))
            return (view, try XCTUnwrap(view.menu(for: event)))
        }
        let (_, prompt) = try await menu("Hello")
        XCTAssertEqual(prompt.items.map(\.title), ["Copy Message", "Info", "", "Cut", "Copy", "Paste"], "Your own message has no Reply, nor Extend Message")
        let (replyView, reply) = try await menu("Done.")
        // Only the message's actions and the selection's edit items: none of the text view's own (Look Up, Services…).
        XCTAssertEqual(reply.items.map(\.title), ["Copy Message", "Reply", "Info", "Extend Message", "", "Cut", "Copy", "Paste"])
        XCTAssertTrue(reply.items[4].isSeparatorItem)
        replyView.selectAll(nil)
        let validation = try XCTUnwrap(replyView as NSMenuItemValidation?)
        XCTAssertEqual(reply.items.suffix(3).map { validation.validateMenuItem($0) }, [false, true, false],
                       "Copy takes the selection; read-only text has nothing to cut or paste into")
        reply.performActionForItem(at: 1)
        XCTAssertEqual(session.draft, "> Done.\n\n")
        reply.performActionForItem(at: 2)
        var popover: NSWindow?
        try await TestSupport.eventually(diagnostic: "Info opens the message's details") {
            popover = NSApp.windows.first { $0 !== window && $0.isVisible && String(describing: type(of: $0)).contains("Popover") }
            return popover.map { !PresentationTestSupport.accessibilityFrames("chat-message-details", in: $0).isEmpty } ?? false
        }
        for part in ["chat-message-details-text", "chat-message-record-toggle"] {
            XCTAssertFalse(PresentationTestSupport.accessibilityFrames(part, in: try XCTUnwrap(popover)).isEmpty, part)
        }
        popover?.close()
    }

    /// Extend Message (a message's right-click item): the message takes the chat's whole width instead of the 80-character
    /// reading column, for a table wider than it; Collapse Message, the item then, puts it back.
    func testFullWidthWidensAMessageToTheChatAndBack() async throws {
        guard #available(macOS 26, *) else { throw XCTSkip("Messages are native text views from macOS 26") }
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        let long = (1...40).map { "Column \($0) holds a long value." }.joined(separator: " ")
        let session = ChatSession(id: System.uuid())
        session.sessionID = "full-width"; session.atBottom = false
        session.mergeHistorical([HelperChat.Record(id: "prompt", turn: "turn", kind: "user", text: "Show the table", title: "", output: "",
                                                   blocks: [], completed: true, exit_code: nil, patch: nil, time_ms: 1_750_000_000_000,
                                                   documents: [], tool: nil, inline_reasoning: false),
                                 HelperChat.Record(id: "wide", turn: "turn", kind: "assistant", text: long, title: "", output: "",
                                                   blocks: [], completed: true, exit_code: nil, patch: nil, time_ms: 1_750_000_060_000,
                                                   documents: [], tool: nil, inline_reasoning: false)]
            .compactMap { $0.display(at: Date(timeIntervalSince1970: 0)) })
        let window = makeWindow()
        defer { window.close(); window.contentView = nil }
        mount(session, in: window)
        var found: NSTextView?
        try await TestSupport.eventually(diagnostic: "No text view for the long reply") {
            found = PresentationTestSupport.views(of: NSTextView.self, in: try XCTUnwrap(window.contentView)).first { $0.string == long }
            return found != nil
        }
        let view = try XCTUnwrap(found)
        func menu() throws -> NSMenu {
            let point = view.convert(NSPoint(x: 4, y: 4), to: nil)
            let event = try XCTUnwrap(NSEvent.mouseEvent(with: .rightMouseDown, location: point, modifierFlags: [], timestamp: 0,
                                                         windowNumber: window.windowNumber, context: nil, eventNumber: 0,
                                                         clickCount: 1, pressure: 1))
            return try XCTUnwrap(view.menu(for: event))
        }
        let column = view.bounds.width
        let on = try menu()
        let item = try XCTUnwrap(on.items.first { $0.title == "Extend Message" })
        XCTAssertFalse(on.items.contains { $0.title == "Collapse Message" })
        on.performActionForItem(at: try XCTUnwrap(on.items.firstIndex(of: item)))
        // The border moves first: the text keeps the column (no re-wrap on every frame) until it has arrived.
        XCTAssertFalse(session.fullWidthWidening.isEmpty, "Widening: the content waits for the border")
        try await Task.sleep(for: .milliseconds(60))
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(view.bounds.width, column, accuracy: 1, "The text does not re-wrap while the border moves")
        _ = try await PresentationTestSupport.capture(window, named: "full-width-moving", in: "chat-validation")
        try await TestSupport.eventually(diagnostic: "width \(view.bounds.width), column \(column)") {
            window.contentView?.layoutSubtreeIfNeeded()
            return session.fullWidthWidening.isEmpty && view.bounds.width > column + 100
        }
        XCTAssertTrue(session.fullWidth.contains(where: { $0 != "" }))
        let wide = view.bounds.width
        _ = try await PresentationTestSupport.capture(window, named: "full-width-on", in: "chat-validation")
        let off = try menu()
        let checked = try XCTUnwrap(off.items.first { $0.title == "Collapse Message" }, "Extended, the item collapses it")
        XCTAssertFalse(off.items.contains { $0.title == "Extend Message" })
        off.performActionForItem(at: try XCTUnwrap(off.items.firstIndex(of: checked)))
        // Narrowing: the text re-wraps to the column at once, inside the border moving in.
        try await Task.sleep(for: .milliseconds(30))
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(view.bounds.width, column, accuracy: 1, "The text narrows before the border does")
        XCTAssertTrue(session.fullWidth.isEmpty)
        // With animations off (as under Reduce Motion) it widens at once, no phase.
        let animations = MotionStore.shared.animations
        MotionStore.shared.animations = false
        defer { MotionStore.shared.animations = animations }
        let again = try menu()
        again.performActionForItem(at: try XCTUnwrap(again.items.firstIndex { $0.title == "Extend Message" }))
        XCTAssertTrue(session.fullWidthWidening.isEmpty)
        try await TestSupport.eventually(diagnostic: "width \(view.bounds.width), wide \(wide)") {
            window.contentView?.layoutSubtreeIfNeeded()
            return abs(view.bounds.width - wide) < 1
        }
    }

    /// Info as the iPhone's M1 lays it out: who and when with the actions, the message raw, how the turn went, the
    /// conversation's model, the turn's steps; the record closed under Record.
    func testMessageDetailsShowTheTurnLikeThePhone() async throws {
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        func record(_ id: String, _ kind: String, _ text: String, at time: Int64) -> HelperChat.Record {
            HelperChat.Record(id: id, turn: "turn", kind: kind, text: text, title: kind == "tool" ? "exec_command" : "", output: "",
                              blocks: [], completed: true, exit_code: kind == "tool" ? 0 : nil, patch: nil, time_ms: time,
                              documents: [], tool: nil, inline_reasoning: false)
        }
        let session = ChatSession(id: System.uuid())
        session.sessionID = "message-details"; session.model = "gpt-5.5"; session.effort = "high"
        let ms: Int64 = 1_750_000_000_000
        session.mergeHistorical([record("prompt", "user", "Hello", at: ms),
                                 record("one", "tool", #"{"cmd":"echo one"}"#, at: ms + 61_000),
                                 record("two", "tool", #"{"cmd":"echo two"}"#, at: ms + 62_000),
                                 record("final", "assistant", "Retries now use the **event ID**.", at: ms + 120_000)]
            .compactMap { $0.display(at: Date(timeIntervalSince1970: 0)) })
        let row = try XCTUnwrap(session.transcriptRows.first { $0.item?.id == "final" })
        let item = try XCTUnwrap(row.item)
        let info = ChatMessageInfo(date: try XCTUnwrap(row.time ?? row.replyTime), item: item, rowID: row.id, turnID: row.turnID,
                                   agent: "Codex", session: session, reply: {}, showTerminal: {})
        XCTAssertEqual(info.turn?.id, row.turnID)
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 520, height: 520), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        defer { window.close(); window.contentView = nil }
        window.contentView = NSHostingView(rootView: ChatMessageDetailsView(info: info).chatPopoverChrome(.standard))
        window.makeKeyAndOrderFront(nil)
        try await Task.sleep(for: .milliseconds(300))
        let snapshot = try await PresentationTestSupport.capture(window, named: "message-details", in: "chat-formatting-validation")
        let text = try snapshot.text()
        for expected in ["Codex", "Copy", "Reply", "Show in Terminal", "**event ID**", "Finished", "Model", "gpt 5.5", "high",
                         "STEPS 2", "Record"] {
            XCTAssertTrue(text.contains(expected), "\(expected) in \(text)")
        }
        XCTAssertFalse(text.contains("Epoch ms"), "The record stays closed")
    }

    func testClickingReplyTimesShowsRawMessageWithoutTogglingSteps() async throws {
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        func record(_ id: String, _ kind: String, _ text: String, at time: Int64) -> HelperChat.Record {
            HelperChat.Record(id: id, turn: "turn", kind: kind, text: text, title: kind == "tool" ? "exec_command" : "", output: "",
                              blocks: [], completed: true, exit_code: kind == "tool" ? 0 : nil, patch: nil, time_ms: time,
                              documents: [], tool: nil, inline_reasoning: false)
        }
        let session = ChatSession(id: System.uuid())
        session.sessionID = "raw-message"; session.atBottom = false
        let ms: Int64 = 1_750_000_000_000
        session.mergeHistorical([record("prompt", "user", "Hello", at: ms), record("reply", "assistant", "Checking the handler.", at: ms + 60_000),
                                 record("one", "tool", #"{"cmd":"echo one"}"#, at: ms + 61_000),
                                 record("two", "tool", #"{"cmd":"echo two"}"#, at: ms + 62_000),
                                 record("final", "assistant", "Done.", at: ms + 120_000)]
            .compactMap { $0.display(at: Date(timeIntervalSince1970: 0)) })
        let rows = session.transcriptRows
        let grouped = try XCTUnwrap(rows.first { $0.group != nil }), group = try XCTUnwrap(grouped.group)
        let final = try XCTUnwrap(rows.first { $0.item?.id == "final" })
        let window = makeWindow()
        defer { window.close(); window.contentView = nil }
        mount(session, in: window)
        let expanded = session.groupIsExpanded(group)
        // Beside a group's steps, and under a reply of its own.
        for row in [grouped, final] {
            // The bubble is an element of its own (VoiceOver names its author first), so the time is found by its label
            // alone: the two replies are a minute apart.
            let label = "Reply time " + (try XCTUnwrap(row.replyTime)).formatted(.dateTime.hour().minute())
            var time: NSRect?
            try await TestSupport.eventually(diagnostic: "No clickable time for \(row.id)") {
                time = PresentationTestSupport.accessibilityFrames(label: label, in: window).first
                return time != nil
            }
            try await click(x: time!.midX, y: time!.midY, window: window)
            var popover: NSWindow?
            try await TestSupport.eventually(diagnostic: "The message's details open for \(row.id)") {
                popover = NSApp.windows.first { $0 !== window && $0.isVisible && String(describing: type(of: $0)).contains("Popover") }
                return popover.map { !PresentationTestSupport.accessibilityFrames("chat-message-details-text", in: $0).isEmpty } ?? false
            }
            // The record the time showed before is under Record, closed.
            XCTAssertTrue(PresentationTestSupport.accessibilityFrames("chat-message-record", in: try XCTUnwrap(popover)).isEmpty)
            XCTAssertEqual(session.groupIsExpanded(group), expanded, "The time is not the steps' header")
            popover?.close()
            try await TestSupport.eventually(diagnostic: "The raw message closes") { !(popover?.isVisible ?? false) }
        }
    }
}
