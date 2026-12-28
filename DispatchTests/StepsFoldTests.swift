import AppKit
import SwiftUI
import XCTest
@testable import DispatchApp

/// The steps an agent worked on fold under their group's header in the real transcript document.
@MainActor
final class StepsFoldTests: RecordedCase {
    override func setUpCase() async throws {
        ChatSession.holdsStepsEnabled = true
        ChatStepsFold.delay = 1000  // These tests call the fold themselves, unless they say otherwise.
    }
    override func tearDownCase() async throws {
        ChatSession.holdsStepsEnabled = false
        ChatStepsFold.delay = 1.2
    }

    private static let thoughts = [
        "Totals that drift by a cent usually mean each line is rounded and the sum inherits the error. Finding where `Invoice` rounds first.",
        "`lineTotal` rounds half-up and `total` sums the rounded values, so that is the drift.",
        "Summing exact amounts and rounding once fixes it, as long as line items keep showing their rounded amounts.",
        "`Decimal` is already used for the amounts, so nothing here needs a type change.",
        "The tax lines go through the same path. Checking whether they round on their own.",
        "They do, in `TaxLine.amount`. That rounding has to move too or the drift comes back with tax on.",
        "Credit notes negate each line, and half-up is not symmetric around zero. Half-even avoids that.",
        "Patching `Invoice.total` first, then the tax path, so the test failures stay readable.",
        "One test fails because it expected the old per-line total, so it was pinning the bug.",
        "Correcting that expectation and adding the case that started this: three lines of 0.333.",
        "The PDF renderer reads `lineTotal` directly. It should keep the rounded display value.",
        "Exports use `total`, so they pick up the fix with no change of their own.",
        "The currency with no minor unit needs a look, since rounding to two places would be wrong there.",
        "`Currency.scale` already handles it. Adding a test so that stays true.",
        "Zero-amount invoices come out as 0.00 now rather than 0.01, which is what was asked for.",
        "Running the whole billing suite now that the targeted tests pass.",
        "A snapshot test changed by one cent in an invoice with 3 discount lines, and the new value is the correct one.",
        "Updating that snapshot, since the old value was the rounding bug.",
        "Nothing else calls the old rounding helper, so it can go.",
        "Full suite is green. Writing up what changed.",
    ]

    private func makeSession(thoughts: Int, history: Bool, earlier: Int = 1, reply: Bool = true) -> ChatSession {
        let session = ChatSession(id: System.uuid())
        session.sessionID = "steps-fold-\(thoughts)"
        session.activeTurnID = "turn"; session.busy = true
        let date = Date(timeIntervalSince1970: 1_750_000_000)
        var at = date
        func next(_ seconds: TimeInterval = 4) -> Date { at = at.addingTimeInterval(seconds); return at }
        if history {
            for turn in 0..<earlier {
                session.insert(ChatItem(id: "old-prompt-\(turn)", kind: .user, text: "Which module owns invoice totals?"), turnID: "old-\(turn)", at: next())
                session.insert(ChatItem(id: "old-reply-\(turn)", kind: .assistant, text: "`Billing` owns them: `Invoice.total` sums the lines and `TaxLine` adds the tax."), turnID: "old-\(turn)", at: next())
            }
        }
        session.insert(ChatItem(id: "prompt", kind: .user, text: "Invoices round each line before summing, so totals drift by a cent. Fix it?"), turnID: "turn", at: next())
        for index in 0..<thoughts {
            let text = Self.thoughts[index % Self.thoughts.count]
            session.insert(ChatItem(id: "claude-thought-\(index)", kind: .reasoning, text: text, completed: true), turnID: "turn", at: next())
            for tool in 0..<2 {
                session.insert(ChatItem(id: "tool-\(index)-\(tool)", kind: .tool, text: "{\"cmd\":\"swift test --filter InvoiceTests\"}",
                                        title: "exec_command", output: "ok", completed: true, exitCode: 0), turnID: "turn", at: next(2))
            }
        }
        if reply {
            session.insert(ChatItem(id: "final", kind: .assistant, text: "Totals now sum the exact amounts and round once, half-even, in `Invoice.total`. Line items still show their rounded amounts. `InvoiceTests` passes, with a new case for three lines of 0.333."), turnID: "turn", at: next())
        }
        // As ChatCoordinator ends a live turn.
        session.showChat = true
        session.noteTurnEnded("turn")
        let index = session.turn("turn", at: at, fileOffset: nil)
        session.turns[index].ended = next()
        session.busy = false
        return session
    }

    private func mount(_ session: ChatSession) throws -> (NSWindow, ChatTranscriptDocument) {
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 900, height: 700), styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: ChatView(session: session, coordinator: ChatCoordinator(enabled: false), focused: false, floatingSwitch: false)
            .foregroundStyle(Chrome.ink).preferredColorScheme(.dark))
        window.makeKeyAndOrderFront(nil)
        window.layoutIfNeeded()
        session.setPresented(true, by: System.uuid())  // As the tab showing it does.
        let root = try XCTUnwrap(window.contentView)
        let document = try XCTUnwrap(PresentationTestSupport.views(of: ChatTranscriptDocument.self, in: root).first)
        return (window, document)
    }

    private func replyMounted(_ session: ChatSession, _ document: ChatTranscriptDocument) async throws {
        let reply = try XCTUnwrap(session.transcriptRows.last { $0.item?.kind == .assistant }?.id)
        try await TestSupport.eventually(diagnostic: "the reply was not shown") {
            session.isPresented && document.mountedRows[reply] != nil && !document.lookaheadPending
        }
    }

    private func clipTop(_ document: ChatTranscriptDocument) throws -> CGFloat {
        try XCTUnwrap(document.enclosingScrollView).contentView.bounds.minY
    }

    private func scenario(thoughts: Int, history: Bool, earlier: Int = 1, pinned: Bool = false) async throws {
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        let session = makeSession(thoughts: thoughts, history: history, earlier: earlier)
        let (window, document) = try mount(session)
        defer { window.close(); window.contentView = nil }
        let reply = try XCTUnwrap(session.transcriptRows.last { $0.item?.kind == .assistant }?.id)
        try await replyMounted(session, document)
        let before = try XCTUnwrap(document.mountedRows[reply]).frame.minY - clipTop(document)

        session.foldSteps(try group(session), autoplay: false)
        try await TestSupport.eventually(diagnostic: "the fold did not start") { document.stepsFoldStarted }
        let deltas = try XCTUnwrap(document.stepsFoldDeltas())
        let start = try XCTUnwrap(document.mountedRows[reply]).frame.minY - clipTop(document)
        XCTAssertEqual(start, before, accuracy: 0.5, "The first frame shows the reply where it was")
        XCTAssertGreaterThanOrEqual(deltas.above, -(try XCTUnwrap(document.enclosingScrollView).contentView.bounds.height), "Clamped to the viewport")
        for progress in stride(from: CGFloat(0), through: 1, by: 0.25) { document.setStepsFoldProgress(progress) }
        XCTAssertFalse(document.stepsFoldActive)
        if pinned { XCTAssertEqual(deltas.below, 0, accuracy: 0.5, "A full window keeps the reply where it was") }
        document.layoutTranscript()
        let end = try XCTUnwrap(document.mountedRows[reply]).frame.minY - clipTop(document)
        XCTAssertEqual(end, before - deltas.below, accuracy: 0.5, "The reply ends where the layout puts it")
        XCTAssertEqual(stepsShown(session), 0)
    }

    // MARK: When it folds

    private func stepsShown(_ session: ChatSession) -> Int { session.visibleTranscriptRows.filter { $0.item?.isStep == true }.count }
    private func group(_ session: ChatSession) throws -> String { try XCTUnwrap(session.transcriptRows.lazy.compactMap(\.group).first?.id) }

    func testAFinishedTurnFoldsOnItsOwnAfterTheReplySettles() async throws {
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        ChatStepsFold.delay = 0.3
        let session = makeSession(thoughts: 3, history: false)
        let (window, document) = try mount(session)
        defer { window.close(); window.contentView = nil }
        XCTAssertEqual(stepsShown(session), ChatStepsShown.limit, "Listed until the delay has passed")
        try await replyMounted(session, document)
        try await TestSupport.eventually(diagnostic: "the turn did not fold") { self.stepsShown(session) == 0 && !document.stepsFoldActive }
        XCTAssertTrue(session.heldSteps.isEmpty)
        XCTAssertEqual(session.transcriptRows.compactMap(\.group).count, 1)
    }

    func testATurnThatEndedWithoutAReplyFoldsToo() throws {
        let session = makeSession(thoughts: 3, history: false, reply: false)
        XCTAssertEqual(stepsShown(session), ChatStepsShown.limit)
        session.foldSteps(try group(session))
        XCTAssertEqual(stepsShown(session), 0)
    }

    /// The helper's state can say the agent stopped before the record that ends its turn arrives.
    func testAnIdleStateBeforeTheTurnsEndHoldsTheStepsOnce() throws {
        let session = ChatSession(id: System.uuid())
        session.activeTurnID = "turn"; session.busy = true
        for id in ["one", "two"] { session.insert(.init(id: id, kind: .tool, text: "{}", title: "exec_command"), turnID: "turn") }
        session.busy = false
        XCTAssertEqual(stepsShown(session), 2, "Held")
        session.foldSteps(try group(session))
        session.noteTurnEnded("turn"); session.turns[0].ended = .now
        XCTAssertEqual(stepsShown(session), 0, "Folded steps do not come back as the turn ends")
    }

    /// Within a turn, the steps of the message before leave once the agent works under a new one.
    func testTheStepsBeforeANewMessagesStepsFold() throws {
        let session = ChatSession(id: System.uuid())
        session.activeTurnID = "turn"; session.busy = true
        func insert(_ id: String, _ kind: ChatItem.Kind, _ text: String? = nil) {
            session.insert(.init(id: id, kind: kind, text: text ?? id, title: kind == .tool ? "exec_command" : "", completed: true), turnID: "turn")
        }
        func shown() -> [String] { session.visibleTranscriptRows.compactMap { $0.item?.id } }
        insert("first", .assistant); insert("a", .tool); insert("b", .reasoning)
        insert("second", .assistant)
        XCTAssertEqual(shown(), ["first", "a", "b", "second"])
        XCTAssertTrue(session.heldSteps.isEmpty, "Nothing leaves while no newer step came")
        insert("empty", .reasoning, "")
        XCTAssertTrue(session.heldSteps.isEmpty, "A thought without text is no step yet")
        insert("c", .tool)
        XCTAssertEqual(shown(), ["first", "a", "b", "second", "c"], "They wait to fold")
        session.foldSteps(try group(session))
        XCTAssertEqual(shown(), ["first", "second", "c"])
        insert("d", .tool)
        XCTAssertEqual(shown(), ["first", "second", "c", "d"])
        XCTAssertTrue(session.heldSteps.isEmpty)
    }

    func testHistoryIsFoldedAsItIsRead() {
        let session = ChatSession(id: System.uuid())
        let date = Date(timeIntervalSince1970: 1_750_000_000)
        session.insert(ChatItem(id: "p", kind: .user, text: "Hello"), turnID: "t", at: date, historical: true)
        session.insert(ChatItem(id: "claude-a", kind: .reasoning, text: "Thinking it over.", completed: true), turnID: "t", at: date, historical: true)
        session.insert(ChatItem(id: "b", kind: .tool, text: "{}", title: "exec_command", completed: true), turnID: "t", at: date, historical: true)
        session.insert(ChatItem(id: "r", kind: .assistant, text: "Hi"), turnID: "t", at: date, historical: true)
        session.turns[session.turn("t", at: date, fileOffset: nil)].ended = date
        XCTAssertEqual(stepsShown(session), 0)
        XCTAssertTrue(session.heldSteps.isEmpty)
    }

    func testAReaderInTheTurnHoldsTheFoldUntilTheyReturn() async throws {
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        let session = makeSession(thoughts: 3, history: false)
        let (window, document) = try mount(session)
        defer { window.close(); window.contentView = nil }
        try await replyMounted(session, document)
        session.atBottom = false
        session.foldSteps(try group(session))
        XCTAssertEqual(stepsShown(session), ChatStepsShown.limit, "Their rows are on screen")
        session.atBottom = true
        try await TestSupport.eventually(diagnostic: "returning to the end did not fold") { self.stepsShown(session) == 0 }
    }

    func testAnOpenedStepKeepsItsGroupOpen() throws {
        let session = makeSession(thoughts: 3, history: false)
        let group = try XCTUnwrap(session.transcriptRows.lazy.compactMap(\.group).first)
        session.expanded.insert(group.children[3].id)
        session.foldSteps(group.id)
        XCTAssertEqual(stepsShown(session), ChatStepsShown.limit + 1, "Stays as the reader left it, the opened step before the newest")
        XCTAssertTrue(session.heldSteps.isEmpty)
        session.setGroupExpanded(group, false)
        XCTAssertEqual(stepsShown(session), 0, "until they close it")
    }

    /// The opened group: a thought is a step's row, and clicking one shows its text.
    func testOpenedGroupShowsThinkSteps() async throws {
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        let session = makeSession(thoughts: 3, history: false)
        let (window, document) = try mount(session)
        defer { window.close(); window.contentView = nil }
        try await replyMounted(session, document)
        session.foldSteps(try group(session), autoplay: false)
        try await TestSupport.eventually(diagnostic: "the fold did not start") { document.stepsFoldStarted }
        document.setStepsFoldProgress(1)
        let row = try XCTUnwrap(session.transcriptRows.first { $0.group != nil })
        let group = try XCTUnwrap(row.group)
        session.setGroupExpanded(group, true)
        session.expanded.insert(group.children[3].id)
        let root = try XCTUnwrap(window.contentView)
        try await TestSupport.eventually(diagnostic: "the opened group did not show") {
            session.visibleTranscriptRows.count > 5 && document.mountedRows[group.children[3].id] != nil
        }
        let text = try PresentationTestSupport.render(root).text()
        XCTAssertTrue(text.contains("Think"), text)
    }

    func testFoldLongTurn() async throws { try await scenario(thoughts: 20, history: true) }
    func testFoldShortChat() async throws { try await scenario(thoughts: 3, history: false) }
    /// Enough earlier turns that the window stays full after the fold: the reply must not move.
    func testFoldInLongChatKeepsReplyPinned() async throws { try await scenario(thoughts: 20, history: true, earlier: 12, pinned: true) }

    /// Played at the display's own rate, it ends by itself and costs one layout pass, however many thoughts folded.
    func testFoldPlaysToItsEndInOneLayoutPass() async throws {
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        let session = makeSession(thoughts: 20, history: true)
        let (window, document) = try mount(session)
        defer { window.close(); window.contentView = nil }
        try await replyMounted(session, document)
        let passes = document.layoutPasses
        session.foldSteps(try group(session))
        try await TestSupport.eventually(diagnostic: "the fold did not run") { document.stepsFoldStarted }
        try await TestSupport.eventually(diagnostic: "the fold did not end") { !document.stepsFoldActive }
        XCTAssertEqual(document.layoutPasses - passes, 1)
    }

    // MARK: The newest steps

    private func working(_ steps: Int) -> ChatSession {
        let session = ChatSession(id: System.uuid())
        session.activeTurnID = "turn"; session.busy = true
        session.insert(.init(id: "message", kind: .assistant, text: "On it."), turnID: "turn")
        for step in 0..<steps { add(step, to: session) }
        return session
    }
    private func add(_ step: Int, to session: ChatSession) {
        session.insert(.init(id: "s\(step)", kind: .tool, text: "{}", title: "exec_command", completed: true), turnID: "turn")
    }
    /// The steps listed, and in their places how many were left out.
    private func listed(_ session: ChatSession) -> [String] {
        session.visibleTranscriptRows.compactMap { row in
            row.earlierSteps.map { "+\($0)" } ?? row.item.flatMap { $0.isStep ? $0.id : nil }
        }
    }

    func testAListShowsTheNewestStepsUntilAskedForTheRest() throws {
        let session = working(4)
        XCTAssertEqual(listed(session), ["s0", "s1", "s2", "s3"])
        for step in 4..<8 { add(step, to: session) }
        XCTAssertEqual(listed(session), ["+4", "s4", "s5", "s6", "s7"])
        let rows = session.visibleTranscriptRows
        XCTAssertEqual(Set(rows.map(\.id)).count, rows.count)
        XCTAssertEqual(rows.compactMap(\.timeline).map(\.first), [false, false, false, false], "the line goes on above")
        let more = try XCTUnwrap(rows.first { $0.earlierSteps != nil })
        session.showEveryStep(ofGroup: try XCTUnwrap(more.toolGroupID))
        XCTAssertEqual(listed(session), (0..<8).map { "s\($0)" })
        XCTAssertEqual(session.nearestVisibleRow(to: more.id), rows.first { $0.group != nil }.flatMap { $0.group?.children.first?.id },
                       "a reader at the button stays at the steps it stood for")
        // Closed and opened again, it starts short.
        let group = try XCTUnwrap(session.transcriptRows.lazy.compactMap(\.group).first)
        session.setGroupExpanded(group, false)
        XCTAssertEqual(listed(session), [])
        session.setGroupExpanded(group, true)
        XCTAssertEqual(listed(session).first, "+4")
        session.setGroupExpanded(group, false)
        session.toolSteps = .all
        session.collapsedToolGroups = []
        XCTAssertEqual(listed(session).count, 8, "All steps means all")
    }

    func testAnOpenedStepStaysListedAmongTheNewest() throws {
        let session = working(8)
        let group = try XCTUnwrap(session.transcriptRows.lazy.compactMap(\.group).first)
        session.expanded.insert(group.children[2].id)
        add(8, to: session); add(9, to: session)
        XCTAssertEqual(listed(session), ["+2", "s2", "+3", "s6", "s7", "s8", "s9"])
    }

    /// The header's toggle lists a group's thoughts alone, with their own newest and their own count of the rest.
    func testTheThoughtsCanBeListedAlone() throws {
        let session = working(0)
        for step in 0..<6 {
            session.insert(.init(id: "t\(step)", kind: .reasoning, text: "Thought \(step)", completed: true), turnID: "turn")
            add(step, to: session)
        }
        XCTAssertEqual(listed(session), ["+8", "t4", "s4", "t5", "s5"])
        session.setThoughtsOnly(true)
        XCTAssertEqual(listed(session), ["+2", "t2", "t3", "t4", "t5"])
        var rows = session.visibleTranscriptRows
        XCTAssertEqual(rows.first { $0.earlierSteps != nil }?.earlierThoughts, true)
        XCTAssertEqual(rows.last?.bubbleEnd, true, "the last thought ends the bubble, the running step after it is not listed")
        XCTAssertEqual(rows.compactMap(\.timeline).map(\.last), [false, false, false, true])
        XCTAssertFalse(rows.contains { $0.timeline?.running == true })
        let group = try XCTUnwrap(session.transcriptRows.lazy.compactMap(\.group).first)
        session.showEveryStep(ofGroup: group.id)
        XCTAssertEqual(listed(session), (0..<6).map { "t\($0)" }, "every thought, still no other step")
        session.setThoughtsOnly(false)
        XCTAssertEqual(listed(session).count, 12)
        // A group without thoughts lists its steps all the same.
        let plain = working(3)
        plain.setThoughtsOnly(true)
        rows = plain.visibleTranscriptRows
        XCTAssertEqual(listed(plain), ["s0", "s1", "s2"])
        XCTAssertFalse(rows.contains { $0.earlierThoughts })
    }

    /// A diff opens by itself only where every step is listed.
    func testDiffsStayClosedUnlessEveryStepIsListed() throws {
        let session = working(1)
        session.insert(.init(id: "patch", kind: .tool, text: "*** Begin Patch\n*** Update File: a.swift\n@@\n-a\n+b\n*** End Patch",
                             title: "apply_patch"), turnID: "turn")
        let row = try XCTUnwrap(session.visibleTranscriptRows.first { $0.item?.id == "patch" })
        XCTAssertFalse(session.toolIsExpanded(row))
        session.toolSteps = .all
        XCTAssertTrue(session.toolIsExpanded(row))
        session.toolSteps = .working
        session.expanded.insert(row.id)
        XCTAssertTrue(session.toolIsExpanded(row), "opened by the user")
    }

    /// The thought standing in for the message shows its beginning, stays first in a long list, and whole when asked.
    func testAnOpeningThoughtShowsItsBeginning() async throws {
        XCTAssertNil(ChatStepsShown.opening(String(repeating: "a", count: 960)))
        let long = String(repeating: "Totals drift by a cent. ", count: 60) + "Zebra."
        let cut = try XCTUnwrap(ChatStepsShown.opening(long))
        XCTAssertLessThanOrEqual(cut.count, 961)
        XCTAssertTrue(cut.hasSuffix("cent.…") || cut.hasSuffix(" by…") || cut.hasSuffix(" a…") || cut.hasSuffix("drift…") || cut.hasSuffix("Totals…"), cut)
        XCTAssertEqual(ChatStepsShown.opening(String(repeating: "a", count: 2000))?.count, 961, "one long word is cut in it")

        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        let session = ChatSession(id: System.uuid())
        session.sessionID = "opening-thought"
        session.activeTurnID = "turn"; session.busy = true; session.showChat = true
        session.insert(.init(id: "ask", kind: .user, text: "Fix it?"), turnID: "turn")
        session.insert(.init(id: "thought", kind: .reasoning, text: long, completed: true), turnID: "turn")
        for step in 0..<8 { add(step, to: session) }
        XCTAssertEqual(listed(session), ["thought", "+4", "s4", "s5", "s6", "s7"])
        let (window, _) = try mount(session)
        defer { window.close(); window.contentView = nil }
        try await TestSupport.eventually(diagnostic: "no button for the rest") {
            !PresentationTestSupport.accessibilityFrames("thought-show-all", in: window).isEmpty
        }
        let capture = try await PresentationTestSupport.capture(window, named: "thought-cut", in: "chat-group-validation")
        XCTAssertFalse(try capture.text().contains("Zebra"))
        let row = try XCTUnwrap(session.visibleTranscriptRows.first { $0.item?.id == "thought" })
        session.setThoughtExpanded(row, true)
        try await TestSupport.eventually(diagnostic: "the button stayed") {
            PresentationTestSupport.accessibilityFrames("thought-show-all", in: window).isEmpty
        }
    }

    func testAReaderKeepsTheStepsTheyReadUntilTheyReturn() {
        let session = working(8)
        XCTAssertEqual(listed(session).prefix(2), ["+4", "s4"])
        session.atBottom = false
        add(8, to: session); add(9, to: session)
        XCTAssertEqual(listed(session), ["+4"] + (4..<10).map { "s\($0)" }, "nothing leaves under them")
        session.atBottom = true
        XCTAssertEqual(listed(session), ["+6"] + (6..<10).map { "s\($0)" })
    }

    /// The button in the transcript lists the rest.
    func testTheEarlierStepsButtonListsThemAll() async throws {
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        let session = makeSession(thoughts: 4, history: false)
        let group = try XCTUnwrap(session.transcriptRows.lazy.compactMap(\.group).first)
        session.foldSteps(group.id); session.setGroupExpanded(group, true)
        let (window, _) = try mount(session)
        defer { window.close(); window.contentView = nil }
        let id = "chat-" + ChatStepsShown.earlier(group.children[0].id)
        try await TestSupport.eventually(diagnostic: "no button") {
            !PresentationTestSupport.accessibilityFrames(id, in: window).isEmpty
        }
        let capture = try await PresentationTestSupport.capture(window, named: "steps-newest", in: "chat-group-validation")
        let text = try capture.text()
        XCTAssertTrue(text.contains("8 earlier steps"), text)
        XCTAssertNil(text.range(of: #"\b[0-4]s\b"#, options: .regularExpression), "a step's time under 5 s says nothing: \(text)")
        let button = try XCTUnwrap(PresentationTestSupport.accessibilityFrames(id, in: window).first)
        try await TestSupport.eventually(timeout: .seconds(10), diagnostic: "the button did not take the click") {
            if self.stepsShown(session) == 12 { return true }
            try await PresentationTestSupport.hoverAndClick(window, at: NSPoint(x: button.midX, y: button.midY))
            return self.stepsShown(session) == 12
        }
        _ = try await PresentationTestSupport.capture(window, named: "steps-all", in: "chat-group-validation")
    }

    /// A provider's error is one line, all of it once opened.
    func testAProvidersErrorOpensToAllOfIt() async throws {
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        let raw = #"429: {"message":"Provider returned error","metadata":{"raw":"example/model-1 is temporarily rate-limited upstream. Please retry shortly.","provider_name":"Zebra","retry_after_seconds":26}}"#
        let record = try JSONDecoder().decode(HelperChat.Record.self, from: JSONSerialization.data(withJSONObject: [
            "id": "error", "turn": "turn", "kind": "notice", "text": raw, "title": "Pi error", "output": "", "blocks": [], "completed": true,
            "documents": [], "inline_reasoning": false]))
        guard case .item(let item)? = record.display(at: .now)?.action else { return XCTFail("no notice") }
        let session = ChatSession(id: System.uuid())
        session.sessionID = "provider-error"; session.showChat = true
        session.insert(.init(id: "ask", kind: .user, text: "Fix it?"), turnID: "turn")
        session.insert(item, turnID: "turn")
        let (window, _) = try mount(session)
        defer { window.close(); window.contentView = nil }
        try await TestSupport.eventually(diagnostic: "no notice") { !PresentationTestSupport.accessibilityFrames("chat-error-notice", in: window).isEmpty }
        var text = try await PresentationTestSupport.capture(window, named: "provider-error", in: "chat-group-validation").text()
        XCTAssertTrue(text.contains("Retry after 26"), text)
        XCTAssertFalse(text.contains("Zebra"), text)
        let row = try XCTUnwrap(session.visibleTranscriptRows.first { $0.item?.kind == .notice })
        session.setThoughtExpanded(row, true)
        try await TestSupport.eventually(diagnostic: text) {
            text = try await PresentationTestSupport.capture(window, named: "provider-error-open", in: "chat-group-validation").text()
            return text.contains("Zebra")
        }
    }

    /// The toggle is in an opened group's header, and takes the click without closing the group.
    func testTheHeadersToggleListsTheThoughtsAlone() async throws {
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        let session = makeSession(thoughts: 4, history: false)
        let group = try XCTUnwrap(session.transcriptRows.lazy.compactMap(\.group).first)
        session.foldSteps(group.id)
        let (window, _) = try mount(session)
        defer { window.close(); window.contentView = nil }
        let id = "tool-group-thoughts-" + group.id
        XCTAssertTrue(PresentationTestSupport.accessibilityFrames(id, in: window).isEmpty, "a closed group has nothing to filter")
        session.setGroupExpanded(group, true)
        try await TestSupport.eventually(diagnostic: "no toggle") { !PresentationTestSupport.accessibilityFrames(id, in: window).isEmpty }
        _ = try await PresentationTestSupport.capture(window, named: "steps-every-kind", in: "chat-group-validation")
        let button = try XCTUnwrap(PresentationTestSupport.accessibilityFrames(id, in: window).first)
        try await TestSupport.eventually(timeout: .seconds(10), diagnostic: "the toggle did not take the click") {
            if session.thoughtsOnly { return true }
            try await PresentationTestSupport.hoverAndClick(window, at: NSPoint(x: button.midX, y: button.midY))
            return session.thoughtsOnly
        }
        XCTAssertTrue(session.groupIsExpanded(group))
        XCTAssertEqual(session.visibleTranscriptRows.compactMap { $0.item?.isStep == true ? $0.item?.kind : nil },
                       Array(repeating: .reasoning, count: min(4, ChatStepsShown.limit)))
        _ = try await PresentationTestSupport.capture(window, named: "steps-thoughts-only", in: "chat-group-validation")
    }

    func testTheHeaderCountsThoughtsApart() {
        XCTAssertEqual(ChatToolGroupHeader.caption(count: 4, thoughts: 1, elapsed: 47, radio: false), "4 steps, 1 thought · 47s")
        XCTAssertEqual(ChatToolGroupHeader.caption(count: 0, thoughts: 2, elapsed: nil, radio: false), "2 thoughts")
        XCTAssertEqual(ChatToolGroupHeader.caption(count: 3, elapsed: nil, radio: false), "3 steps")
        // A summary's time under 5 s says nothing, as a step's own does.
        XCTAssertEqual(ChatToolGroupHeader.caption(count: 2, elapsed: 0.4, radio: false), "2 steps")
        XCTAssertEqual(ChatToolGroupHeader.caption(count: 2, elapsed: 4.4, radio: false), "2 steps")
        XCTAssertEqual(ChatToolGroupHeader.caption(count: 2, elapsed: 4.6, radio: false), "2 steps · 5s")
    }
}
