import AppKit
import XCTest
@testable import DispatchApp

@MainActor
final class ChatRowCacheTests: RecordedCase {
    private func tool(_ id: String) -> ChatItem {
        ChatItem(id: id, kind: .tool, text: #"{"cmd":"echo hello"}"#,
                 title: "exec_command", output: "hello", completed: true)
    }

    private func turn(_ id: String) -> ChatTurn {
        ChatTurn(id: id, items: [ChatItem(id: "reply", kind: .assistant, text: "Working"), tool("one"), tool("two")])
    }

    private func groupPresentations(_ session: ChatSession) -> [String: UUID] {
        Dictionary(uniqueKeysWithValues: session.transcriptRows.compactMap { row in
            guard let turnID = row.turnID, let group = row.group else { return nil }
            return (turnID, group.presentationID)
        })
    }

    func testPrependingBeyond256TurnsKeepsUnchangedGroupPresentations() {
        let session = ChatSession(id: System.uuid())
        session.turns = (0..<300).map { turn("turn-\($0)") }
        let before = groupPresentations(session)
        session.turns.insert(turn("older"), at: 0)
        let prepended = groupPresentations(session)
        XCTAssertEqual(prepended.count, 301)
        for (turnID, presentation) in before {
            XCTAssertEqual(prepended[turnID], presentation, "Older history must not restart unchanged groups' summary tasks")
        }

        session.turns[151].items[1].output = "new output"
        let updated = groupPresentations(session)
        XCTAssertNotEqual(updated["turn-150"], before["turn-150"])
        for (turnID, presentation) in prepended where turnID != "turn-150" {
            XCTAssertEqual(updated[turnID], presentation)
        }
        XCTAssertEqual(session.transcriptRows.first { $0.turnID == "turn-150" }?.group?.children.first?.item?.output, "new output")
    }

    func testTimestampCorrectionRefreshesReplyWithoutRebuildingOtherTurns() {
        let session = ChatSession(id: System.uuid()), start = Date(timeIntervalSince1970: 1_750_000_000)
        session.insert(ChatItem(id: "prompt", kind: .user, text: "Question"), turnID: "one", at: start)
        let reply = ChatItem(id: "reply", kind: .assistant, text: "Working")
        session.insert(reply, turnID: "one", at: start.addingTimeInterval(60))
        session.insert(tool("tool"), turnID: "one", at: start.addingTimeInterval(90))
        session.turns.append(turn("two"))
        let other = groupPresentations(session)["two"]

        session.insert(reply, turnID: "one", at: start.addingTimeInterval(50), historical: true)
        XCTAssertEqual(session.transcriptRows.first { $0.item?.id == "reply" }?.replyTime, start.addingTimeInterval(50))
        XCTAssertEqual(groupPresentations(session)["two"], other)
        session.turns[0].ended = start.addingTimeInterval(180)
        XCTAssertEqual(session.transcriptRows.first { $0.id == "worked-for:one" }?.workedFor, 180)
        XCTAssertEqual(groupPresentations(session)["two"], other)
    }

    func testApprovalsAndOptimisticPromptKeepExistingGroupPresentations() {
        let session = ChatSession(id: System.uuid())
        session.turns = [turn("one"), turn("two")]
        let before = groupPresentations(session)
        let approval = PendingApproval(key: "approval", operation: "echo hello", turnID: "one") { _ in }
        session.approvals = [approval]
        session.showOptimisticPrompt("Next question")
        XCTAssertEqual(groupPresentations(session), before)
        XCTAssertTrue(session.transcriptRows.contains { $0.approval === approval })
        XCTAssertEqual(session.transcriptRows.last?.item?.text, "Next question")

        session.approvals = []; session.optimisticPrompt = nil
        XCTAssertEqual(groupPresentations(session), before)
        session.turns.reverse()
        XCTAssertEqual(session.transcriptRows.compactMap(\.turnID), ["two", "one"])
        XCTAssertEqual(groupPresentations(session), before)
    }

    func testDecidedCardsNoCallClaimsStayWithTheTurnTheyArrivedIn() {
        let session = ChatSession(id: System.uuid())
        session.turns = [turn("one")]
        // A native permission panel names no turn or call: pending, it stays last; decided or expired, it stays
        // after the turn that was last when it arrived instead of above the composer after every later turn.
        let panel = PendingApproval(key: "prompt:1", operation: "Allow edit?", anchorTurnID: "one") { _ in }
        let unanchored = PendingApproval(key: "prompt:2", operation: "Allow run?") { _ in }
        session.approvals = [panel, unanchored]
        session.turns.append(turn("two"))
        let rows = { session.transcriptRows.map { $0.approval.map(\.key) ?? $0.turnID ?? $0.id } }
        XCTAssertEqual(rows().suffix(3), ["two", "prompt:1", "prompt:2"], rows().description)
        panel.resolve(.allow); unanchored.retire()
        session.turns.append(turn("three"))
        let placed = rows()
        XCTAssertEqual(placed.firstIndex(of: "prompt:1").map { placed[$0 - 1] }, "one", placed.description)
        XCTAssertEqual(placed.last, "prompt:2", "A card with no anchor keeps its old place")
    }

    /// An answered request is history: it follows the step it was about, or what the agent had last written when it
    /// asked, not its whole turn, where "worked for …" and its receipt would sit above the composer.
    func testAnAnsweredRequestFollowsItsStepNotItsTurn() {
        let start = Date(timeIntervalSince1970: 1_750_000_000)
        func said(_ id: String) -> ChatItem { ChatItem(id: id, kind: .assistant, text: id) }
        let session = ChatSession(id: System.uuid())
        session.turns = [ChatTurn(id: "one", started: start, items: [said("plan"), tool("a"), tool("b"), said("next")])]
        let rows = { session.transcriptRows.map { $0.approval.map(\.key) ?? $0.item?.id ?? $0.id } }
        let call = PendingApproval(key: "call", operation: "Run a?", toolItemID: "a", anchorTurnID: "one", anchorItemID: "plan") { _ in }
        let panel = PendingApproval(key: "panel", operation: "Run it?", anchorTurnID: "one", anchorItemID: "next") { _ in }
        let replaced = PendingApproval(key: "replaced", operation: "Run?", anchorTurnID: "one", anchorItemID: "gone") { _ in }
        session.approvals = [call, panel, replaced]
        XCTAssertEqual(rows(), ["plan", "next", "call", "panel", "replaced"], "pending ones wait last")
        for approval in session.approvals { approval.resolve(.allow) }
        session.turns[0].items += [tool("c"), said("done")]
        session.turns[0].ended = start.addingTimeInterval(180)
        XCTAssertEqual(rows(), ["plan", "call", "next", "panel", "replaced", "done", "worked-for:one"],
                       "after the group holding its step, or the message it followed; a replaced one's nearest step")
        session.turns.append(turn("two"))
        XCTAssertEqual(rows().suffix(2).first, "worked-for:one", "\(rows())")

        // The same command run again later: the receipt stays with the run it allowed.
        let again = ChatSession(id: System.uuid())
        func build(_ id: String) -> ChatItem { ChatItem(id: id, kind: .tool, text: "swift build", title: "Bash") }
        let asked = PendingApproval(key: "asked", operation: "swift build", item: build("asked"), anchorTurnID: "one", anchorItemID: "second") { _ in }
        again.turns = [ChatTurn(id: "one", started: start, items: [said("first"), build("1"), said("second"), build("2"), said("third"), build("3")]),
                       ChatTurn(id: "two", started: start, items: [said("later"), build("4")])]
        again.approvals = [asked]
        asked.resolve(.allow)
        XCTAssertEqual(again.transcriptRows.map { $0.approval?.key ?? $0.item?.id }, ["first", "second", "asked", "third", "later"])
    }

    func testDecidedCardsOfUnloadedTurnsWaitForTheirHistory() {
        let session = ChatSession(id: System.uuid())
        session.turns = [turn("one"), turn("two")]
        let answered = PendingApproval(key: "questions:1", operation: "Which layout?", toolItemID: "tool-ask", anchorTurnID: "one") { _ in }
        let pending = PendingApproval(key: "prompt:2", operation: "Allow run?", anchorTurnID: "one") { _ in }
        session.approvals = [answered, pending]
        answered.resolve(.allow)
        // A replacement reloads only the latest page: the turn the answer arrived in is earlier history now.
        session.clearBranchHistory()
        session.turns = [turn("forty"), turn("forty-one")]
        let rows = { session.transcriptRows.map { $0.approval.map(\.key) ?? $0.turnID ?? $0.id } }
        XCTAssertFalse(rows().contains("questions:1"), "not above the composer: \(rows())")
        XCTAssertEqual(rows().last, "prompt:2", "a pending card still waits last")
        session.turns.insert(turn("one"), at: 0)
        let loaded = rows()
        XCTAssertEqual(loaded.firstIndex(of: "questions:1").map { loaded[$0 - 1] }, "one", "back with its turn once earlier history loads")
    }

    func testGeometryPruningRetainsRevisionsSharedBySurvivingTurns() {
        let session = ChatSession(id: System.uuid()), shared = tool("shared"), typography = ChatTypography()
        session.turns = [ChatTurn(id: "one", items: [shared]), ChatTurn(id: "two", items: [shared])]
        _ = session.transcriptRows
        session.toolLayouts.remember(CGSize(width: 500, height: 240), for: shared.presentationID, typography: typography)

        session.turns.removeFirst()
        _ = session.transcriptRows
        XCTAssertEqual(session.toolLayouts.height(for: shared.presentationID, width: 500, typography: typography), 240)
        session.turns[0].items[0].output = "Changed"
        _ = session.transcriptRows
        XCTAssertNil(session.toolLayouts.height(for: shared.presentationID, width: 500, typography: typography))

        let saved = session.turns
        session.resetConversation()
        XCTAssertTrue(session.transcriptRows.isEmpty)
        session.turns = saved
        XCTAssertEqual(session.transcriptRows.first?.item?.output, "Changed")
    }

    func testToolNameClassificationPreservesNamespaceAndCaseSemantics() {
        for title in ["", ".", "exec", "EXEC", "functions.Exec", "tools.namespace.APPLY_PATCH",
                      "exec.", ".exec", "tools..exec", "namespace.İ", "namespace.Σ", "namespace.e\u{301}", "namespace.\u{301}exec"] {
            XCTAssertEqual(ToolOrchestration.normalizedName(title), title.components(separatedBy: ".").last?.lowercased() ?? "")
        }
        XCTAssertTrue(ToolOrchestration.isWrapper(ChatItem(id: "exec", kind: .tool, text: "", title: "functions.Exec")))
        XCTAssertFalse(ToolOrchestration.isWrapper(ChatItem(id: "exec", kind: .tool, text: "", title: "exec.")))
        XCTAssertTrue(ChatPatch.isPatchOperation(ChatItem(id: "patch", kind: .tool, text: "", title: "tools.APPLY_PATCH")))
    }

    func testTimingOnlyUpdatesPreserveProjectedToolFormattingIdentity() async throws {
        let session = ChatSession(id: System.uuid()), start = Date(timeIntervalSince1970: 1_750_000_000)
        let wrapper = ChatItem(id: "wrapper", kind: .tool,
                               text: #"text(await tools.exec_command({cmd:"echo hello"}));"#,
                               title: "exec", output: "hello", completed: true)
        session.turns = [ChatTurn(id: "one", started: start, items: [wrapper])]
        let first = try XCTUnwrap(session.transcriptRows.first?.item)
        XCTAssertEqual(first.title, "exec_command")
        session.turns[0].ended = start.addingTimeInterval(180)
        session.turns[0].started = start.addingTimeInterval(-10)
        session.turns[0].fileOffset = 42
        session.turns[0].invalidatePresentation()
        XCTAssertEqual(session.transcriptRows.first?.item?.presentationID, first.presentationID)
        XCTAssertEqual(session.transcriptRows.last?.workedFor, 190)

        session.turns[0].items[0].output = "changed output"
        XCTAssertNotEqual(session.transcriptRows.first?.item?.presentationID, first.presentationID)
        XCTAssertEqual(session.transcriptRows.first?.item?.output, "changed output")
    }
}
