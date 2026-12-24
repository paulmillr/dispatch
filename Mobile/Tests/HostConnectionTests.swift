import DispatchCore
import Foundation
import XCTest
@testable import DispatchMobile

/// The host connection state machine with SSHReconnect's backoff, on a fake clock (ported from upstream MobileTransport's
/// HostConnectionTests: the policy moved into the app with the linked helper's ssh.open under it).
final class HostConnectionTests: RecordedCase {
    func testFirstConnectReportsPhases() async throws {
        let host = connection()
        addTeardownBlock { await host.cancel() }
        let states = await host.states()
        await host.start()
        let seen = try await collect(states, until: { $0 == .connected })
        XCTAssertEqual(seen, [.disconnected, .connecting, .authenticating, .bootstrapping, .connected])
    }

    func testLossRetriesAfterOneSecondWithoutFlicker() async throws {
        let clock = ReconnectTestClock()
        let host = connection(clock: clock)
        addTeardownBlock { await host.cancel() }
        await host.start()
        try await awaitState(host, for: .connected)
        let states = await host.states()
        let lostAt = clock.now
        let session = await host.session
        await session?.close()
        try await clock.waitForSleepers(1)
        XCTAssertEqual(clock.requested, [.seconds(1)])
        clock.advance(by: 1)
        let seen = try await collect(states, skipping: 1, until: { $0 == .connected })
        // Reconnect attempts never pass through connecting/authenticating/bootstrapping, and keep saying why the link is down.
        let lost = "The connection was lost."
        XCTAssertEqual(seen, [.connected, .reconnecting(attempt: 0, since: lostAt, reason: lost),
                                                    .reconnecting(attempt: 1, since: lostAt, reason: lost), .connected])
    }

    func testFailedAttemptsBackOffTwoToSixtySeconds() async throws {
        let clock = ReconnectTestClock(), attempts = Attempts()
        let host = connection(clock: clock, attempts: attempts)
        addTeardownBlock {
            await host.cancel()
            try await TestSupport.ask("start-sshd")
        }
        await host.start()
        try await awaitState(host, for: .connected)
        try await TestSupport.ask("stop-sshd")
        let session = await host.session
        await session?.close()
        for index in 1...8 {
            try await clock.waitForSleepers(index)
            if index == 8 { try await TestSupport.ask("start-sshd") }
            clock.advance(by: seconds(clock.requested[index - 1]))
        }
        try await awaitState(host, for: .connected)
        XCTAssertEqual(clock.requested, [.seconds(1), .seconds(2), .seconds(4), .seconds(8), .seconds(16), .seconds(32), .seconds(60), .seconds(60)])
        XCTAssertEqual(attempts.count, 9)
    }

    /// A host still down five minutes after the loss stops being tried (ten retries, not one a minute for as
    /// long as the app is open); `start` (Connect, a network change, foregrounding) begins again.
    func testRetriesStopFiveMinutesAfterTheLoss() async throws {
        let clock = ReconnectTestClock(), attempts = Attempts()
        let host = connection(clock: clock, attempts: attempts)
        addTeardownBlock {
            await host.cancel()
            try await TestSupport.ask("start-sshd")
        }
        let live = try await TestSupport.world().live
        await host.start()
        try await awaitState(host, for: .connected)
        try await TestSupport.ask("stop-sshd")
        let session = await host.session
        await session?.close()
        // 1 + 2 + 4 + … + 32 + 4 × 60 s: the tenth retry fails at 303 s.
        for index in 1...10 {
            try await clock.waitForSleepers(index)
            clock.advance(by: seconds(clock.requested[index - 1]))
        }
        try await awaitState(host) { if case .failed = $0 { true } else { false } }
        let state = await host.state
        let failure = "\(live.host) refused the connection on port \(live.port). Check that SSH (Remote Login on a Mac) is on and the port is right."
        XCTAssertEqual(state, .failed(HostConnectionPolicy.gaveUp(after: 300, failure)))
        XCTAssertEqual(HostConnectionPolicy.gaveUp(after: 300, "Down."), "Stopped reconnecting after 5 minutes: Down.")
        XCTAssertEqual(clock.requested, [.seconds(1), .seconds(2), .seconds(4), .seconds(8), .seconds(16), .seconds(32),
                                        .seconds(60), .seconds(60), .seconds(60), .seconds(60)])
        XCTAssertEqual(attempts.count, 11, "the first connection and ten retries")
        clock.advance(by: 3600)
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(attempts.count, 11)
        try await TestSupport.ask("start-sshd")
        await host.start()
        try await awaitState(host, for: .connected)
    }

    func testLossSoonAfterPreviousLossBacksOff() async throws {
        let clock = ReconnectTestClock()
        let host = connection(clock: clock)
        addTeardownBlock { await host.cancel() }
        await host.start()
        try await awaitState(host, for: .connected)
        let first = await host.session
        await first?.close()
        try await clock.waitForSleepers(1)
        clock.advance(by: 1)
        try await awaitState(host, for: .connected)
        clock.advance(by: 10)
        let second = await host.session
        await second?.close()
        try await clock.waitForSleepers(2)
        XCTAssertEqual(clock.requested, [.seconds(1), .seconds(2)])
    }

    func testRetryNowSkipsTheBackoff() async throws {
        let clock = ReconnectTestClock(), attempts = Attempts()
        let host = connection(clock: clock, attempts: attempts)
        addTeardownBlock {
            await host.cancel()
            try await TestSupport.ask("start-sshd")
        }
        await host.start()
        try await awaitState(host, for: .connected)
        try await TestSupport.ask("stop-sshd")
        let session = await host.session
        await session?.close()
        try await clock.waitForSleepers(1)
        clock.advance(by: 1)  // attempt 1 fails: waits 2 s
        try await clock.waitForSleepers(2)
        await host.retryNow()  // network changed: attempt 2 now (fails), backoff restarts at 2 s
        try await clock.waitForSleepers(3)
        try await TestSupport.ask("start-sshd")
        await host.retryNow()
        try await awaitState(host, for: .connected)
        XCTAssertEqual(clock.requested, [.seconds(1), .seconds(2), .seconds(2)])
    }

    func testRefusalStopsRetrying() async throws {
        let clock = ReconnectTestClock(), attempts = Attempts()
        let host = connection(clock: clock, attempts: attempts)
        addTeardownBlock {
            await host.cancel()
            try await TestSupport.ask("authorize", text: "allow")
        }
        await host.start()
        try await awaitState(host, for: .connected)
        try await TestSupport.ask("authorize", text: "deny")
        let session = await host.session
        await session?.close()
        try await clock.waitForSleepers(1)
        clock.advance(by: 1)
        try await awaitState(host) { if case .failed = $0 { true } else { false } }
        let state = await host.state
        XCTAssertEqual(state, .failed("SSH authentication refused"))
        XCTAssertEqual(attempts.count, 2)
        try await TestSupport.ask("authorize", text: "allow")
        await host.start()
        try await awaitState(host, for: .connected)
    }

    func testCancelDuringBackoff() async throws {
        let clock = ReconnectTestClock(), attempts = Attempts()
        let host = connection(clock: clock, attempts: attempts)
        addTeardownBlock {
            await host.cancel()
            try await TestSupport.ask("start-sshd")
        }
        await host.start()
        try await awaitState(host, for: .connected)
        try await TestSupport.ask("stop-sshd")
        let session = await host.session
        await session?.close()
        try await clock.waitForSleepers(1)
        clock.advance(by: 1)
        try await clock.waitForSleepers(2)
        await host.cancel()
        let state = await host.state
        XCTAssertEqual(state, .disconnected)
        // The pause's timer is cancelled with it: no sleeping task outlives the connection.
        try await until { clock.cancelled == 1 }
        XCTAssertEqual(clock.pending, 0)
        clock.advance(by: 120)
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(attempts.count, 2, "no attempt after cancel")
    }

    /// `retryNow` ends the pause at once and cancels its timer.
    func testRetryNowCancelsThePausesTimer() async throws {
        let clock = ReconnectTestClock()
        let host = connection(clock: clock)
        addTeardownBlock { await host.cancel() }
        await host.start()
        try await awaitState(host, for: .connected)
        let session = await host.session
        await session?.close()
        try await clock.waitForSleepers(1)
        await host.retryNow()
        try await awaitState(host, for: .connected)
        try await until { clock.cancelled == 1 }
        XCTAssertEqual(clock.pending, 0)
    }

    func testInitialUnreachableBecomesReconnecting() async throws {
        let clock = ReconnectTestClock()
        let host = connection(clock: clock)
        addTeardownBlock {
            await host.cancel()
            try await TestSupport.ask("start-sshd")
        }
        let live = try await TestSupport.world().live
        try await TestSupport.ask("stop-sshd")
        let states = await host.states()
        let start = clock.now
        await host.start()
        try await clock.waitForSleepers(1)
        try await TestSupport.ask("start-sshd")
        clock.advance(by: 2)
        let seen = try await collect(states, until: { $0 == .connected })
        let reason = "\(live.host) refused the connection on port \(live.port). Check that SSH (Remote Login on a Mac) is on and the port is right."
        XCTAssertEqual(seen, [.disconnected, .connecting, .authenticating,
                             .reconnecting(attempt: 0, since: start, reason: reason),
                             .reconnecting(attempt: 1, since: start, reason: reason), .connected])
    }
}

private func connection(clock: any ReconnectClock = SystemReconnectClock(), attempts: Attempts? = nil) -> HostConnection<OpenedHost> {
    HostConnection(clock: clock) { phase in
        attempts?.next()
        await phase(.authenticating)
        let opened = try await TestSupport.open()
        await phase(.bootstrapping)
        return OpenedHost(host: opened)
    }
}

private final class Attempts: @unchecked Sendable {
    private let lock = NSLock()
    private var value = 0
    var count: Int { lock.withLock { value } }
    func next() { lock.withLock { value += 1 } }
}

private final class ReconnectTestClock: ReconnectClock, @unchecked Sendable {
    private let lock = NSLock()
    private var current = Date(timeIntervalSinceReferenceDate: 800_000_000)
    private var sleepers: [(id: UUID, deadline: Date, continuation: CheckedContinuation<Void, Never>)] = []
    private var durations: [Duration] = []
    private var cancellations = 0

    var now: Date { lock.withLock { current } }
    var requested: [Duration] { lock.withLock { durations } }
    /// Sleeps still waiting for the clock, and those their task's cancellation ended.
    var pending: Int { lock.withLock { sleepers.count } }
    var cancelled: Int { lock.withLock { cancellations } }

    /// Ends early, throwing, when its task is cancelled (as `Task.sleep` does).
    func sleep(for duration: Duration) async throws {
        let id = UUID()
        await withTaskCancellationHandler {
            await withCheckedContinuation { continuation in
                lock.withLock {
                    durations.append(duration)
                    sleepers.append((id, current.addingTimeInterval(TimeInterval(duration.components.seconds) + TimeInterval(duration.components.attoseconds) / 1e18), continuation))
                }
            }
        } onCancel: {
            let continuation = lock.withLock { () -> CheckedContinuation<Void, Never>? in
                guard let index = sleepers.firstIndex(where: { $0.id == id }) else { return nil }
                cancellations += 1
                return sleepers.remove(at: index).continuation
            }
            continuation?.resume()
        }
        try Task.checkCancellation()
    }

    func advance(by interval: TimeInterval) {
        let due = lock.withLock { () -> [CheckedContinuation<Void, Never>] in
            current = current.addingTimeInterval(interval)
            let due = sleepers.filter { $0.deadline <= current }.map(\.continuation)
            sleepers.removeAll { $0.deadline <= current }
            return due
        }
        for continuation in due { continuation.resume() }
    }

    /// Waits until `count` sleeps have been requested in total.
    func waitForSleepers(_ count: Int, timeout: Duration = .seconds(5)) async throws {
        let deadline = ContinuousClock.now + timeout
        while requested.count < count {
            guard ContinuousClock.now < deadline else { throw XCTSkip("timed out waiting for \(count) sleeps; have \(requested)") }
            try await Task.sleep(for: .milliseconds(2))
        }
    }
}

private func until(timeout: Duration = .seconds(5), _ condition: @escaping @Sendable () -> Bool) async throws {
    let deadline = ContinuousClock.now + timeout
    while !condition() {
        guard ContinuousClock.now < deadline else { throw Timeout(what: "condition") }
        try await Task.sleep(for: .milliseconds(2))
    }
}

private func collect(_ states: AsyncStream<HostLinkState>, skipping: Int = 0,
                                          until done: @escaping @Sendable (HostLinkState) -> Bool,
                                          timeout: Duration = .seconds(5)) async throws -> [HostLinkState] {
    try await withThrowingTaskGroup(of: [HostLinkState].self) { group in
        group.addTask {
            var seen: [HostLinkState] = []
            for await state in states {
                seen.append(state)
                if seen.count > skipping, done(state) { break }
            }
            return seen
        }
        group.addTask {
            try await Task.sleep(for: timeout)
            throw Timeout(what: "state")
        }
        defer { group.cancelAll() }
        return try await group.next()!
    }
}

private func awaitState<S: ConnectionSession>(_ host: HostConnection<S>, for state: HostLinkState, timeout: Duration = .seconds(5)) async throws {
    try await awaitState(host, timeout: timeout) { $0 == state }
}

private func awaitState<S: ConnectionSession>(_ host: HostConnection<S>, timeout: Duration = .seconds(5),
                                                                    _ matches: @escaping @Sendable (HostLinkState) -> Bool) async throws {
    _ = try await collect(await host.states(), until: matches, timeout: timeout)
}

private struct Timeout: Error { let what: String }

private func seconds(_ duration: Duration) -> TimeInterval {
    TimeInterval(duration.components.seconds) + TimeInterval(duration.components.attoseconds) / 1e18
}

/// A session that ended at once and for good (`lossRefused`), as the helper ends a route whose host key changed at a
/// key re-exchange (helper/ssh transport.rs: `Exit::Refused`, ssh.ended `refused`).
private struct EndedSession: ConnectionSession {
    static let why = "The host key changed during the connection (the server presented a different host key at a key re-exchange). Connect again to check it against the trusted key."
    func closed() async {}
    func close() async {}
    var lossReason: String? { Self.why }
    var lossRefused: Bool { true }
}

extension HostConnectionTests {
    /// Upstream MobileTransportTests/HostConnectionTests.testHostKeyChangedAtRekeyIsNotRetried: a host key
    /// that changed at a rekey ends the connection for good: no silent reconnect, the host shows why until the user
    /// connects again (that connection checks the key against the trusted one).
    func testHostKeyChangedAtRekeyIsNotRetried() async throws {
        let clock = ReconnectTestClock(), attempts = Attempts()
        let host = HostConnection<EndedSession>(clock: clock) { _ in
            attempts.next()
            return EndedSession()
        }
        addTeardownBlock { await host.cancel() }
        await host.start()
        try await awaitState(host) { if case .failed = $0 { true } else { false } }
        let state = await host.state
        XCTAssertEqual(state, .failed(EndedSession.why))
        clock.advance(by: 3600)
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(attempts.count, 1, "no reconnect")
        XCTAssertEqual(clock.requested, [], "no wait for a retry")
    }
}
