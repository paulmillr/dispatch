import DispatchCore
import Foundation
import XCTest

final class ChatActivityTests: XCTestCase {
    private func activity(connected: Bool = true, turn: Bool = false, agents: Int = 0, loading: Bool = false,
                          question: Bool = false, approval: Bool = false, stopping: Bool = false) -> ChatActivity {
        ChatActivity(connected: connected, turnRunning: turn, subagents: agents, loading: loading, question: question,
                     approval: approval, stopping: stopping)
    }

    /// One word while the agent works on its own: "thinking" for a turn, "working" for subagents alone.
    func testTheLabelIsThinkingForATurnAndWorkingForSubagents() {
        XCTAssertEqual(activity(turn: true).label, "thinking")
        XCTAssertEqual(activity(turn: true, agents: 2).label, "thinking", "A turn waiting on its subagents is still the turn")
        XCTAssertEqual(activity(agents: 1).label, "working")
        for running in [activity(turn: true), activity(agents: 1)] {
            XCTAssertTrue(running.visible && running.running && !running.waiting)
        }
        XCTAssertEqual(activity().state, .idle)
        XCTAssertFalse(activity().visible)
        XCTAssertEqual(activity(connected: false, turn: true, agents: 1).state, .idle, "An ended chat shows nothing")
    }

    /// What blocks on the user, or a stop under way, says so instead, without motion or a clock.
    func testWaitingStoppingAndLoadingSayWhatTheyAre() {
        XCTAssertEqual(activity(turn: true, question: true).label, "waiting for your answer")
        XCTAssertEqual(activity(turn: true, question: true, approval: true).state, .waitingForAnswer)
        XCTAssertEqual(activity(agents: 1, approval: true).label, "waiting for your approval")
        XCTAssertTrue(activity(turn: true, approval: true).waiting)
        XCTAssertFalse(activity(turn: true, approval: true).running)
        XCTAssertEqual(activity(turn: true, approval: true, stopping: true).label, "stopping")
        XCTAssertEqual(activity(agents: 1, stopping: true).state, .working, "A stop ends a turn; subagents alone have none")
        XCTAssertEqual(activity(connected: false, loading: true).label, "loading conversation…")
        XCTAssertEqual(activity(turn: true, loading: true).state, .loading)
        // Nothing running: a pending approval alone shows nothing.
        XCTAssertFalse(activity(approval: true).visible)
    }

    func testTheClockStartsAtTheSendThenTheTurnThenWhenWorkBegan() {
        let sent = Date(timeIntervalSince1970: 1_000), turn = Date(timeIntervalSince1970: 900),
            seen = Date(timeIntervalSince1970: 800), unknown = Date(timeIntervalSince1970: 0)
        XCTAssertEqual(ChatActivity.started(submitted: sent, turnStarted: turn, workingSince: seen), sent)
        XCTAssertEqual(ChatActivity.started(submitted: nil, turnStarted: turn, workingSince: seen), turn)
        XCTAssertEqual(ChatActivity.started(submitted: nil, turnStarted: unknown, workingSince: seen), seen)
        XCTAssertEqual(ChatActivity.started(submitted: nil, turnStarted: nil, workingSince: nil), nil)
    }

    /// Subagents alone take no turn: a message goes now, as on the Mac.
    func testAMessageGoesNowWhileOnlySubagentsRun() {
        let idle = ChatSendContext(phase: .verified, hasRoute: true, hasTerminal: true, working: false, sending: false,
                                   hasQueuedRows: false, waitingForUser: false, terminalAttached: true, loadingHistory: false)
        let subagents = activity(agents: 1)
        var context = idle
        context.working = subagents.state == .thinking
        XCTAssertEqual(context.route(steer: false), .prompt)
        XCTAssertEqual(context.route(steer: true), .prompt, "No turn to steer into")
        context.working = activity(turn: true, agents: 1).state == .thinking
        XCTAssertEqual(context.route(steer: false), .queue)
    }
}
