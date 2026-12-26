import Foundation
import Observation
import SwiftUI
import UIKit
import XCTest
@testable import DispatchMobile

/// What a chat record costs the thread (docs/ios.md, Thread updates; upstream aa2ec15): rows built once per revision and
/// each ended turn's summary once per change, a stream's parses kept out of the finished bubbles' cache, a corner equal
/// from pass to pass, and (on real Codex: the fixture's Responses stream, 12-character deltas, scripts/codex_fixture.py)
/// streamed records presented together and the step line read only for tool changes; a state with nothing changed
/// invalidates nothing.
@MainActor
final class ChatThreadUpdatesTests: RecordedCase {
    private static func turns(_ range: Range<Int>) -> [[String: Any]] {
        range.flatMap { index -> [[String: Any]] in
            let turn = "w\(index)", time = Int64(946_719_000_000 + index * 60_000)
            let number = String(format: "%02d", index)
            return [
                ChatFixture.record("\(turn):started", "turn_started", turn: turn, time: time, completed: false),
                ChatFixture.record("user-\(turn)", "user", turn: turn, text: "Question \(number).", time: time),
                ChatFixture.record("tool-\(turn)", "tool", turn: turn, text: "ls", time: time + 500),
                ChatFixture.record("claude-\(turn)", "assistant", turn: turn, text: "Answer \(number).", time: time + 1000),
                ChatFixture.record("\(turn):ended", "turn_ended", turn: turn, time: time + 2000),
            ]
        }
    }

    private func delta(_ text: String, turn: String = "live", completed: Bool = false) -> [String: Any] {
        ChatFixture.record("codex-reply-\(turn)", "assistant", turn: turn, text: text, time: 946_800_000_000, completed: completed)
    }

    private func start(_ turn: String = "live") -> [[String: Any]] {
        [ChatFixture.record("\(turn):started", "turn_started", turn: turn, time: 946_800_000_000, completed: false),
         ChatFixture.record("user-\(turn)", "user", turn: turn, text: "Retry the billing job \(turn).", time: 946_800_000_000)]
    }

    // MARK: Rows

    /// Rows are built once per revision however often they are read, an ended turn's summary once per change to that
    /// turn, and a copy taken before a change keeps the rows it had.
    func testRowsAreBuiltOncePerRevisionAndSummariesOncePerTurnChange() throws {
        var transcript = MobileTranscript()
        transcript.apply(try JSONDecoder().decode([HelperChat.Record].self,
                                                  from: JSONSerialization.data(withJSONObject: Self.turns(0..<5))), historical: true)
        MobileTranscript.rowBuilds = 0
        MobileTranscript.summaryBuilds = 0
        let rows = transcript.rows
        for _ in 0..<3 { XCTAssertEqual(transcript.rows, rows) }
        XCTAssertEqual(MobileTranscript.rowBuilds, 1, "Read four times, built once")
        XCTAssertEqual(MobileTranscript.summaryBuilds, 5, "One summary per ended turn")
        XCTAssertEqual(rows.compactMap(\.kind.summary).count, 5)

        let before = transcript
        let live = try JSONDecoder().decode([HelperChat.Record].self, from: JSONSerialization.data(withJSONObject:
            start() + [delta("Looking at the retry path.")]))
        transcript.apply(live, historical: false)
        XCTAssertEqual(transcript.rows.count, rows.count + 2)
        XCTAssertEqual(MobileTranscript.rowBuilds, 2, "A new revision builds again")
        XCTAssertEqual(MobileTranscript.summaryBuilds, 5, "The ended turns did not change: their summaries are kept")
        XCTAssertEqual(before.rows, rows, "A copy taken before the change keeps its rows")
        XCTAssertEqual(MobileTranscript.rowBuilds, 2)

        let ended = try JSONDecoder().decode([HelperChat.Record].self, from: JSONSerialization.data(withJSONObject: [
            delta("Looking at the retry path. Fixed.", completed: true),
            ChatFixture.record("live:ended", "turn_ended", turn: "live", time: 946_800_005_000)]))
        transcript.apply(ended, historical: false)
        XCTAssertNotNil(transcript.rows.last?.kind.summary)
        XCTAssertEqual(MobileTranscript.summaryBuilds, 6, "Only the turn that ended is summarized")
    }

    // MARK: Bubbles

    /// A stream's parses (text that may still grow) never enter the finished bubbles' cache, so they never start it
    /// over; the stream's own cache stays a few entries.
    func testAStreamLeavesTheFinishedBubblesParsesAlone() {
        for index in 0..<8 { _ = MobileChatMarkdownView.contents("Finished reply \(index) with `code`.", code: nil, emphasis: nil) }
        let finished = MobileChatMarkdownView.cached.finished
        var text = ""
        for index in 0..<300 {
            text += "word\(index) "
            _ = MobileChatMarkdownView.contents(text, code: nil, emphasis: nil, partial: true)
        }
        XCTAssertEqual(MobileChatMarkdownView.cached.finished, finished, "300 streamed updates left the finished parses alone")
        XCTAssertLessThanOrEqual(MobileChatMarkdownView.cached.partial, 4)
    }

    /// A reply's corner is plain values, told once per what it is told from: the same row on the next pass gives an
    /// equal corner, so its bubble is not drawn again.
    func testACornerIsEqualFromPassToPass() {
        let now = Date(timeIntervalSince1970: 946_800_000)
        let metrics = ChatCornerMetrics(column: 370, measure: ChatMeasure.standard, size: .large)
        let summary = ChatTurnSummary(steps: [ChatItem(id: "a", kind: .tool, text: "ls"), ChatItem(id: "b", kind: .tool, text: "ls"),
                                              ChatItem(id: "c", kind: .tool, text: "ls")], duration: 30,
                                      ended: now.addingTimeInterval(-86_400))
        let first = ChatCorner.swiped(time: now.addingTimeInterval(-86_400), summary: summary, now: now, metrics: metrics)
        let again = ChatCorner.swiped(time: now.addingTimeInterval(-86_400), summary: summary, now: now, metrics: metrics)
        XCTAssertEqual(first.corner, again.corner)
        XCTAssertEqual(first.time, again.time)
        XCTAssertEqual(ChatCorner.reply(time: now, summary: summary, now: now, metrics: metrics),
                       ChatCorner.reply(time: now, summary: summary, now: now, metrics: metrics))
        // The day's word is asked once per locale, calendar and time zone, and stays the word.
        let calendar = Calendar(identifier: .gregorian)
        for _ in 0..<2 { XCTAssertEqual(ChatTurnSummary.yesterday(locale: Locale(identifier: "en_US"), calendar: calendar), "Yesterday") }
    }
}

// MARK: Live streams (upstream's scripted-helper cases, on the Codex fixture)

extension ChatThreadUpdatesTests {
    /// Set once anything `read` read is assigned (`withObservationTracking`).
    private final class Changed: @unchecked Sendable { var changed = false }
    private func watch(_ read: () -> Void) -> Changed {
        let flag = Changed()
        withObservationTracking(read) { flag.changed = true }
        return flag
    }

    /// The presentations a session asked for, run by hand.
    private final class Timers {
        var pending: [(delay: TimeInterval, run: @MainActor @Sendable () -> Void)] = []
    }

    /// A Codex conversation on the fixture with its first turn ended, open in a session.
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

    /// A prompt whose reply ("Local fixture reply: " and the prompt) streams in some 70 deltas, 40 ms apart.
    private static func long(_ name: String) -> String {
        "Stream \(name): " + (1...150).map { "w\($0)" }.joined(separator: " ") + " end of \(name)."
    }

    /// The open turn's reply as `latest` has it while the turn is open: nil before its first words and after its end.
    private func streaming(_ chat: MobileChatSession) -> String? {
        guard let turn = chat.latest.openTurn, let said = turn.items.last(where: { $0.kind == .assistant }), !said.text.isEmpty
        else { return nil }
        return said.text
    }

    /// With the hold on, a burst of streamed records reaches `transcript` (what views observe) in one presentation; a
    /// turn's start, the user's message, an approval and a turn's end present at once, and a held presentation one of
    /// them took over does nothing when it fires.
    func testAStreamedBurstReachesTheThreadInOnePresentation() async throws {
        let chat = try await openedCodex()
        let timers = Timers()
        chat.holdsRecords = true
        chat.presentationTimer = { delay, run in timers.pending.append((delay, run)) }

        let turns = chat.transcript.turns.count
        // PAUSED_STREAM: the fixture starts the reply 1.5 s after the turn, so the turn's start is presented before the
        // stream (under load all of it once came in one burst, presented together).
        XCTAssertNotNil(chat.send(text: "PAUSED_STREAM " + Self.long("burst"), steer: false))
        try await TestSupport.eventually(timeout: .seconds(30)) {
            chat.transcript.turns.count == turns + 1 && chat.transcript.turns.last?.items.contains { $0.kind == .user } == true
        }
        // Live, the reply's first delta may come right after them and already wait for its one presentation.
        XCTAssertLessThanOrEqual(timers.pending.count, 1, "A turn's start and the user's message show at once")

        let presented = chat.transcript.revision
        let shown = watch { _ = chat.transcript }
        var words = ""
        try await TestSupport.eventually(timeout: .seconds(30)) {
            words = self.streaming(chat) ?? ""
            return words.count > 100
        }
        XCTAssertFalse(shown.changed, "Nothing of the stream reached the thread's views yet")
        XCTAssertEqual(chat.transcript.revision, presented)
        XCTAssertFalse(chat.transcript.rows.contains { $0.item.text == words })
        XCTAssertTrue(chat.presentationPending)
        XCTAssertEqual(timers.pending.map(\.delay), [MobileChatSession.recordsHold], "One presentation")

        // The turn's end shows at once, with the whole stream; the presentation it took over does nothing when it fires.
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.transcript.turns.last?.ended != nil }
        XCTAssertEqual(chat.transcript.revision, chat.latest.revision, "The whole burst with the end")
        XCTAssertTrue(chat.transcript.rows.contains { $0.item.text.hasSuffix("end of burst.") })
        XCTAssertEqual(timers.pending.count, 1, "The burst asked for one presentation")
        let revision = chat.transcript.revision
        let stale = watch { _ = chat.transcript }
        timers.pending[0].run()
        XCTAssertFalse(stale.changed)
        XCTAssertEqual(chat.transcript.revision, revision)

        // Records held when an approval arrives show with its card.
        XCTAssertNotNil(chat.send(text: "Run the approval tool for the burst case", steer: false))
        try await TestSupport.eventually(timeout: .seconds(60)) { !chat.approvals.isEmpty }
        XCTAssertEqual(chat.transcript.revision, chat.latest.revision, "What was held shows with the card")
    }

    /// Records that only stream on wait `recordsHold`, whether the shown thread follows its end or was scrolled up, and
    /// following again shows them at once.
    func testFollowingTheEndAgainShowsWhatWasHeld() async throws {
        let chat = try await openedCodex()
        let timers = Timers()
        chat.holdsRecords = true
        chat.presentationTimer = { delay, run in timers.pending.append((delay, run)) }
        chat.threadShown(true)
        XCTAssertNotNil(chat.send(text: Self.long("follow"), steer: false))
        try await TestSupport.eventually(timeout: .seconds(30)) { timers.pending.count == 1 }
        XCTAssertEqual(timers.pending[0].delay, MobileChatSession.recordsHold)
        timers.pending[0].run()

        chat.threadFollowing(false)
        try await TestSupport.eventually(timeout: .seconds(30)) { timers.pending.count == 2 }
        XCTAssertEqual(timers.pending[1].delay, MobileChatSession.recordsHold)
        XCTAssertNotEqual(chat.transcript.revision, chat.latest.revision, "Held while scrolled up")
        chat.threadFollowing(true)
        XCTAssertEqual(chat.transcript.revision, chat.latest.revision, "Following again shows what was held")
        chat.threadShown(false)
        XCTAssertEqual(chat.threadsShown, 0)
    }

    /// Under test the hold is off (`recordsHoldEnabled`): every record reaches the thread as it lands, as recorded tests
    /// expect.
    func testRecordsPresentAsTheyLandWhileTesting() async throws {
        XCTAssertFalse(MobileChatSession.recordsHoldEnabled)
        let chat = try await openedCodex()
        XCTAssertFalse(chat.holdsRecords)
        XCTAssertNotNil(chat.send(text: Self.long("landing"), steer: false))
        var words: String?
        try await TestSupport.eventually(timeout: .seconds(30)) { words = self.streaming(chat); return words != nil }
        XCTAssertEqual(chat.transcript.revision, chat.latest.revision)
        XCTAssertTrue(chat.transcript.rows.contains { $0.item.text == words })
        XCTAssertFalse(chat.presentationPending)
    }

    /// Antigravity's background tasks reach the phone as any agent's shells (docs/integrations.md, Antigravity,
    /// Background tasks): agy gives no description, so the task's command is its title, on the working row until the
    /// helper says it ended; then the sheet closes. Meanwhile the row says "working", since the task started, with no
    /// turn to stop, queue behind or steer into.
    func testAntigravityTasksShowAsShellsByTheirCommand() throws {
        let chat = MobileChatSession(key: ChatConversationKey(host: UUID(), node: "native:7"), hostName: "fixture",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        let task = HelperChat.Shell(id: "c0ffee/task-2", command: "sleep 8; echo fixture-slow-tool-ran", started_ms: 1_796_347_128_000)
        chat.receive(state: HelperChat.State(busy: false, activity: "idle", compacting: false, shells: [task]))
        XCTAssertEqual(chat.shells.map(\.title), ["sleep 8; echo fixture-slow-tool-ran"])
        XCTAssertEqual(chat.shells.map(\.detail), [nil], "The command is the title, not repeated under it")
        XCTAssertEqual(chat.shells.first?.started, Date(timeIntervalSince1970: 1_796_347_128))
        XCTAssertEqual(ChatShellsBadge.title(chat.shells), "1 shell running: sleep 8; echo fixture-slow-tool-ran")
        XCTAssertEqual(chat.indicator.label, "working")
        XCTAssertEqual(chat.workingSince, chat.shells.first?.started)
        XCTAssertFalse(chat.turnRunning || chat.agentWorks)
        chat.showingShells = true
        chat.receive(state: HelperChat.State(busy: false, activity: "idle", compacting: false))
        XCTAssertTrue(chat.shells.isEmpty)
        XCTAssertFalse(chat.showingShells || chat.working)
        XCTAssertNil(chat.workingSince)
    }

    /// The same state again, then a subagent's tokens growing (`chat.state` about once a second while one runs): nothing
    /// the thread reads is assigned; the tokens reach the subagents' own list, and a real change still invalidates
    /// (upstream 0.1.10 aa2ec15 testAStateWithNothingChangedInvalidatesNothing). The states go to the session as its link
    /// delivers them (`receive(state:)`), no helper.
    func testAStateWithNothingChangedInvalidatesNothing() throws {
        let chat = MobileChatSession(key: ChatConversationKey(host: UUID(), node: "native:7"), hostName: "fixture",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        func state(tokens: UInt64, busy: Bool = true, title: String? = nil) -> HelperChat.State {
            HelperChat.State(busy: busy, activity: "working", title: title, compacting: false,
                             agents: [HelperChat.Agent(id: "agent-1", kind: "explore", tokens: tokens)])
        }
        chat.receive(state: state(tokens: 1_200))
        XCTAssertTrue(chat.busy && chat.runningSubagents == 1)

        let observed = watch {
            _ = (chat.busy, chat.starting, chat.awaitingAck, chat.activity, chat.attention, chat.dialog, chat.compacting)
            _ = (chat.runningSubagents, chat.working, chat.goalStatus, chat.shells, chat.showingShells, chat.model, chat.effort)
            _ = (chat.version, chat.usage, chat.goal)
            _ = (chat.managingGoal, chat.submittedAt, chat.workingSince, chat.stoppedWorking, chat.transcript.revision)
        }
        for _ in 0..<2 { chat.receive(state: state(tokens: 1_200)) }
        for tokens: UInt64 in [1_300, 1_400, 1_500] { chat.receive(state: state(tokens: tokens)) }
        // The same state with a title, which nothing above reads.
        chat.receive(state: state(tokens: 1_500, title: "Billing retries"))
        XCTAssertEqual(chat.title, "Billing retries")
        XCTAssertFalse(observed.changed, "Repeated state assigns no observed property")
        XCTAssertEqual(chat.subagents.first?.tokens, 1_500, "The tokens reach the subagents' own list")

        chat.receive(state: state(tokens: 1_500, busy: false, title: "Billing retries"))
        XCTAssertFalse(chat.busy)
        XCTAssertTrue(observed.changed)
    }

    /// The working row says what the Mac's activity says (`ChatActivity`): "thinking" while a turn runs, its subagents
    /// with it; "working" once only the subagents run, with no turn to stop or queue behind (`turnRunning`).
    func testSubagentsAloneAreWorkingWithNoTurn() {
        let chat = MobileChatSession(key: ChatConversationKey(host: UUID(), node: "native:7"), hostName: "fixture",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        func state(busy: Bool, agents: Int) -> HelperChat.State {
            HelperChat.State(busy: busy, activity: busy ? "working" : "idle", title: nil, compacting: false,
                             agents: (0..<agents).map { HelperChat.Agent(id: "agent-\($0)", kind: "research") })
        }
        chat.receive(state: state(busy: true, agents: 1))
        XCTAssertEqual(chat.indicator.label, "thinking")
        XCTAssertTrue(chat.turnRunning)
        chat.receive(state: state(busy: false, agents: 1))
        XCTAssertEqual(chat.indicator.label, "working")
        XCTAssertTrue(chat.working, "The row stays while the subagent runs")
        XCTAssertFalse(chat.turnRunning, "No turn: nothing to stop, nothing to queue behind")
        chat.receive(state: state(busy: false, agents: 0))
        XCTAssertFalse(chat.indicator.visible)
        XCTAssertFalse(chat.working)
    }

    /// One clock from the user's message through its turn, the shell it left running and the turn that shell's report
    /// woke, as on the Mac (`ChatRequestClock`); the next message starts it again.
    func testOneClockRunsFromTheMessageThroughShellsAndTheirReports() throws {
        let chat = MobileChatSession(key: ChatConversationKey(host: UUID(), node: "native:7"), hostName: "fixture",
                                     drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: ChatOutbox(store: ChatOutboxMemoryStore()))
        let asked: Int64 = 1_796_347_000_000
        func state(busy: Bool, shell: Bool) -> HelperChat.State {
            HelperChat.State(busy: busy, activity: busy ? "working" : "idle", compacting: false,
                             shells: shell ? [HelperChat.Shell(id: "b1", command: "make test", started_ms: UInt64(asked) + 60_000)] : nil)
        }
        func receive(_ id: String, _ kind: String, turn: String, text: String = "", after: Int64) throws {
            let record = ChatFixture.record(id, kind, turn: turn, text: text, time: asked + after)
            chat.receive(live: [try JSONDecoder().decode(HelperChat.Record.self, from: JSONSerialization.data(withJSONObject: record))])
        }
        let start = Date(timeIntervalSince1970: Double(asked) / 1_000)
        try receive("t1:started", "turn_started", turn: "t1", after: 0)
        try receive("u1", "user", turn: "t1", text: "Run the tests", after: 0)
        chat.receive(state: state(busy: true, shell: false))
        XCTAssertEqual(chat.clockStart, start)
        chat.receive(state: state(busy: true, shell: true))
        try receive("t1:ended", "turn_ended", turn: "t1", after: 90_000)
        chat.receive(state: state(busy: false, shell: true))
        XCTAssertEqual(chat.indicator.label, "working")
        XCTAssertEqual(chat.clockStart, start, "The shell goes on with the request's clock")
        chat.receive(state: state(busy: true, shell: false))
        XCTAssertEqual(chat.clockStart, start, "Busy again, its records still on their way")
        try receive("t2:started", "turn_started", turn: "t2", after: 600_000)
        try receive("n1", "notice", turn: "t2", text: "Background command \"make test\" completed (exit code 0)", after: 600_000)
        XCTAssertEqual(chat.indicator.label, "thinking")
        XCTAssertEqual(chat.clockStart, start, "The report's turn goes on with it too")
        XCTAssertEqual(WatchThreadBuilder.page(chat, row: nil).workingSince, start, "The watch counts the same")
        try receive("t2:ended", "turn_ended", turn: "t2", after: 700_000)
        chat.receive(state: state(busy: false, shell: false))
        XCTAssertNil(WatchThreadBuilder.page(chat, row: nil).workingSince)
        // Typed elsewhere: until its records arrive, the finished request is not what runs.
        chat.receive(state: state(busy: true, shell: false))
        XCTAssertEqual(chat.clockStart, chat.workingSince)
        try receive("t3:started", "turn_started", turn: "t3", after: 5_000_000)
        try receive("u3", "user", turn: "t3", text: "Next", after: 5_000_000)
        XCTAssertEqual(chat.clockStart, start.addingTimeInterval(5_000))
    }

    /// `currentStep` is read again only when the open turn, its tool items or its last message change, never for
    /// streamed words; the note the rows show follows the words (`TabsNote.line`: their first line, at most 160
    /// characters). (The Codex fixture runs the tool before its reply; the tool's output reaches its item by a read of
    /// its own, which may land after the reply's first words: a tool change.)
    func testTheStepLineIsReadOnlyForToolChanges() async throws {
        let chat = try await openedCodex()
        XCTAssertNotNil(chat.send(text: "Run the tool, then: " + Self.long("steps"), steer: false))
        // The tool read the steps: the step line names it (no steps before it).
        try await TestSupport.eventually(timeout: .seconds(30)) { chat.latest.openTurn?.items.contains { $0.kind == .tool } == true }
        XCTAssertNotNil(chat.currentStep, "The tool's item read the steps")
        try await TestSupport.eventually(timeout: .seconds(30)) {
            chat.latest.openTurn?.items.contains { $0.kind == .tool && $0.completed && !$0.output.isEmpty } == true
        }
        // The reply's first words read once; the words after them, never.
        var first = ""
        try await TestSupport.eventually(timeout: .seconds(30)) { first = self.streaming(chat) ?? ""; return !first.isEmpty }
        let before = chat.stepRefreshes
        var later = ""
        try await TestSupport.eventually(timeout: .seconds(30)) { later = self.streaming(chat) ?? ""; return later.count > first.count + 24 }
        XCTAssertEqual(chat.stepRefreshes, before, "Streamed words read no steps")
        XCTAssertEqual(chat.currentNote, TabsNote.line(later))
    }

    /// A stream on screen, as frames would lay it out: how many times its rows and its turns' summaries are built, records
    /// presented as they land (as before the hold) and held. Rows are built at most once per presented revision, the
    /// ended turns' summaries never again, and held, the stream reaches the thread with its turn's end.
    func testAStreamOnScreenBuildsRowsOncePerPresentation() async throws {
        let chat = try await openedCodex()
        AccessibilityLabelTests.enableAccessibility()
        let found = await TestSupport.windowScene()
        let window = UIWindow(windowScene: try XCTUnwrap(found))
        window.frame = CGRect(x: 0, y: 0, width: 402, height: 874)
        window.rootViewController = UIHostingController(rootView: NavigationStack {
            ChatThreadView(session: chat, space: "app", directory: "/work/app")
        })
        window.isHidden = false
        defer { window.isHidden = true }
        func drawn(_ text: String) -> Bool {
            AccessibilityLabelTests.elements(in: window).contains { $0.accessibilityLabel?.contains(text) == true }
        }
        try await TestSupport.eventually { drawn("Say hello for the case") }
        XCTAssertEqual(chat.threadsShown, 1)

        /// A frame each poll while `name`'s reply streams to its turn's end: rows and summaries built, and how many
        /// revisions `latest` had meanwhile.
        func stream(_ name: String) async throws -> (rows: Int, summaries: Int, revisions: Int) {
            MobileTranscript.rowBuilds = 0
            MobileTranscript.summaryBuilds = 0
            let start = chat.latest.revision
            XCTAssertNotNil(chat.send(text: Self.long(name), steer: false))
            try await TestSupport.eventually(timeout: .seconds(60)) {
                window.rootViewController?.view.setNeedsLayout()
                window.layoutIfNeeded()
                return chat.latest.turns.last?.ended != nil
                    && chat.latest.turns.last?.items.contains { $0.text.hasSuffix("end of \(name).") } == true
            }
            return (MobileTranscript.rowBuilds, MobileTranscript.summaryBuilds, chat.latest.revision - start)
        }

        // As the thread was before the hold: every record presented as it lands.
        let landing = try await stream("first")
        try await TestSupport.eventually { drawn("end of first.") }

        // Held: the stream reaches the thread with its turn's end (at once); the held presentation then builds nothing.
        let timers = Timers()
        chat.holdsRecords = true
        chat.presentationTimer = { delay, run in timers.pending.append((delay, run)) }
        _ = try await stream("second")
        XCTAssertEqual(timers.pending.map(\.delay), [MobileChatSession.recordsHold], "One presentation")
        try await TestSupport.eventually { drawn("end of second.") }
        let heldRows = MobileTranscript.rowBuilds
        timers.pending[0].run()
        window.rootViewController?.view.setNeedsLayout()
        window.layoutIfNeeded()

        print("Thread updates: \(landing.revisions) revisions as they land built rows \(landing.rows) times and \(landing.summaries) summaries;"
              + " held, \(heldRows) rows, \(MobileTranscript.summaryBuilds) summaries")
        XCTAssertLessThanOrEqual(landing.rows, landing.revisions + 1, "At most once per presented revision")
        XCTAssertLessThanOrEqual(landing.summaries, 1, "The ended turn's summary is never built again; the new one once")
        XCTAssertLessThanOrEqual(heldRows, 3, "The turn's start, the user's message and its end")
        XCTAssertEqual(MobileTranscript.rowBuilds, heldRows, "The presentation the end took over builds nothing")
        XCTAssertLessThanOrEqual(MobileTranscript.summaryBuilds, 1)
    }
}
