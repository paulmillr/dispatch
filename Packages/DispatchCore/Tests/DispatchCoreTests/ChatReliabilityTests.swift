import DispatchCore
import Foundation
import XCTest

final class ChatReliabilityTests: XCTestCase {
    private func folder() -> URL {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("chat-log-" + UUID().uuidString)
        addTeardownBlock { try? FileManager.default.removeItem(at: url) }
        return url
    }

    private func entries(_ log: ChatLog) throws -> [ChatLogEntry] {
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .iso8601
        return try log.files.flatMap { try String(contentsOf: $0, encoding: .utf8).split(separator: "\n") }
            .map { try decoder.decode(ChatLogEntry.self, from: Data($0.utf8)) }
    }

    func testAnEntryKeepsCodesAndNoText() throws {
        let log = ChatLog(directory: folder(), enabled: true)
        let chat = UUID()
        let subject = ChatLog.Subject(chat: chat, agent: "claude", version: "2.1.355 (Claude Code)", remote: true)
        let draft = HelperFailure(code: "terminal_draft", message: "Claude's prompt in Terminal already has “my secret plan”.")
        log.record(.refused, subject, code: ChatLog.code(draft), mode: "prompt", seconds: 0.25)
        log.record(.refused, subject, code: "my secret plan", mode: "Free text", attempt: 2)
        log.record(.send, .init(chat: UUID(), agent: "/Users/somebody/agent", remote: false))
        let made = try entries(log)
        XCTAssertEqual(made.count, 3)
        XCTAssertEqual(made[0].code, "terminal_draft")
        XCTAssertEqual(made[0].version, "2.1.355")
        XCTAssertEqual(made[0].ms, 250)
        XCTAssertNil(made[1].code)
        XCTAssertNil(made[1].mode)
        XCTAssertEqual(made[2].agent, "other")
        XCTAssertEqual(made[0].chat, made[1].chat)
        XCTAssertNotEqual(made[0].chat, made[2].chat)
        let raw = try log.files.map { try String(contentsOf: $0, encoding: .utf8) }.joined()
        for hidden in ["secret", "somebody", chat.uuidString] { XCTAssertFalse(raw.contains(hidden)) }
    }

    func testReasonsWithoutACodeAreNamedNotQuoted() {
        XCTAssertEqual(ChatLog.code(HelperFailure(code: "helper", message: "operation would block")), "system.would_block")
        XCTAssertEqual(ChatLog.code(HelperFailure(code: "helper", message: "Something the agent said")), "other")
        XCTAssertEqual(ChatLog.code(reason: "busy: Input is already being sent"), "busy")
        XCTAssertEqual(ChatLog.code(reason: "My plan: do it"), "other")
        XCTAssertEqual(ChatLog.code(CancellationError()), "cancelled")
    }

    func testTheLogIsBoundedOwnerOnlyAndOffWhenTurnedOff() throws {
        let log = ChatLog(directory: folder(), enabled: true, maximumBytes: 2_000)
        let subject = ChatLog.Subject(chat: UUID(), agent: "codex", remote: false)
        for _ in 0..<200 { log.record(.sent, subject) }
        XCTAssertEqual(log.files.count, 2)
        for file in log.files {
            let attributes = try FileManager.default.attributesOfItem(atPath: file.path)
            XCTAssertLessThanOrEqual(try XCTUnwrap(attributes[.size] as? Int), 2_000)
            XCTAssertEqual(attributes[.posixPermissions] as? Int, 0o600)
        }
        log.clear()
        XCTAssertEqual(log.files, [])
        log.isEnabled = false
        log.record(.sent, subject)
        XCTAssertEqual(log.files, [])
    }

    func testOnlyRefusalsThatTypedNothingGoAgain() {
        for code in ["not_ready", "busy", "input", "attention", "deadline", "interrupted"] {
            XCTAssertEqual(ChatDeliveryPolicy.refusal(code: code, uncertain: false), .passes, code)
            XCTAssertEqual(ChatDeliveryPolicy.refusal(code: code, uncertain: true), .uncertain, code)
        }
        for code in ["terminal_draft", "destination_changed", "command_arguments", "unavailable", nil] {
            XCTAssertEqual(ChatDeliveryPolicy.refusal(code: code, uncertain: false), .needsUser, code ?? "none")
        }
        // A code that may hide a delivery never passes.
        XCTAssertTrue(ChatDeliveryPolicy.passingCodes.isDisjoint(with: ChatDeliveryPolicy.uncertainHelperCodes))
        XCTAssertTrue(ChatDeliveryPolicy.queueUploadRefusalCodes.isDisjoint(with: ChatDeliveryPolicy.uncertainHelperCodes))
    }

    func testRetriesSlowDownAndEnd() {
        var retry = ChatRetry(delays: [1, 2], limit: 4)
        XCTAssertEqual([retry.next(), retry.next(), retry.next(), retry.next(), retry.next()], [1, 2, 2, 2, nil])
        var refused = ChatRetry(delays: [1], limit: 1), waiting = refused
        XCTAssertEqual([refused.next(after: "input"), refused.next(after: "input")], [1, nil], "then it waits for the user")
        XCTAssertEqual([waiting.next(after: "busy"), waiting.next(after: "busy")], [1, 1], "the agent's own state is waited out")
        XCTAssertFalse(ChatRetry.reopens(code: "agent_exited"))
        XCTAssertFalse(ChatRetry.reopens(code: nil))
        XCTAssertTrue(ChatRetry.reopens(code: "helper"))
    }

    func testOnlyANewRowSettlesAnUncertainMessage() {
        let evidence = ChatDeliveryEvidence(rows: [(id: "a", time: 100), (id: "b", time: 200), (id: "c", time: nil)])
        XCTAssertFalse(evidence.isNew(id: "b", time: 200))
        // The same words sent earlier, read again under another id.
        XCTAssertFalse(evidence.isNew(id: "rollout-b", time: 200))
        XCTAssertFalse(evidence.isNew(id: "d", time: nil))
        XCTAssertTrue(evidence.isNew(id: "d", time: 201))
        XCTAssertTrue(ChatDeliveryEvidence(rows: []).isNew(id: "a", time: nil))
        // A prompt on its way: only a row known to be older is not it.
        XCTAssertFalse(evidence.mayBeNew(id: "b", time: 200))
        XCTAssertFalse(evidence.mayBeNew(id: "rollout-a", time: 100))
        XCTAssertTrue(evidence.mayBeNew(id: "d", time: 200))
        XCTAssertTrue(evidence.mayBeNew(id: "d", time: nil))
    }

    @MainActor func testTheWatchdogTellsAStuckStateAndNotALiveOne() async throws {
        let dog = ChatWatchdog(limits: .init(opening: 0.2, acknowledgement: 30, working: 0.2))
        var told: [(ChatStall, Int)] = []
        dog.stalled = { stall, _, time in told.append((stall, time)) }
        dog.watch(.opening, true)
        dog.watch(.acknowledgement, true)
        dog.watch(.working, true)
        let end = ContinuousClock.now.advanced(by: .seconds(20))
        while told.filter({ $0.0 == .opening }).count < 2, .now < end {
            dog.heard(.working)
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertEqual(told.filter { $0.0 == .opening }.map(\.1), [1, 2])
        XCTAssertFalse(told.contains { $0.0 == .acknowledgement })
        dog.watch(.opening, false)
        dog.stop()
        XCTAssertFalse(dog.isWatching(.working))
    }

    /// Past its longest wait the watchdog was due at once, for ever: it opened a silent chat again without a pause.
    @MainActor func testTheWatchdogKeepsItsPaceInAStateThatNeverEnds() async throws {
        let dog = ChatWatchdog(limits: .init(opening: 0.02))
        var told = 0
        dog.stalled = { _, _, time in told = time }
        dog.watch(.opening, true)
        let end = ContinuousClock.now.advanced(by: .seconds(30))
        while told < 6, .now < end { try await Task.sleep(for: .milliseconds(20)) }
        XCTAssertGreaterThanOrEqual(told, 6)
        let (before, began) = (told, ContinuousClock.now)
        try await Task.sleep(for: .seconds(1))
        // One each 16 times the limit, however late this test woke.
        let waits = Int(began.duration(to: .now) / .seconds(0.32))
        XCTAssertLessThanOrEqual(told - before, waits + 1)
        dog.stop()
    }
}
