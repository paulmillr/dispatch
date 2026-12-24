import DispatchCore
import Foundation
import MobileTransport

/// Time for the reconnect policy; tests drive a fake one.
protocol ReconnectClock: Sendable {
    var now: Date { get }
    func sleep(for duration: Duration) async throws
}

struct SystemReconnectClock: ReconnectClock {
    var now: Date { Date() }
    func sleep(for duration: Duration) async throws { try await Task.sleep(for: duration) }
}

/// A live connection the policy watches: `closed()` returns when it is lost.
protocol ConnectionSession: Sendable {
    func closed() async
    func close() async
    /// Why the connection ended, once `closed()` returned; nil when not known.
    var lossReason: String? { get }
    /// Whether it ended for good, once `closed()` returned: what ended it only the user can settle (a host key that changed
    /// at a key re-exchange), so the policy does not reconnect (upstream HostConnection `lossError`).
    var lossRefused: Bool { get }
}

extension ConnectionSession {
    var lossRefused: Bool { false }
}

enum HostConnectionPhase: Sendable {
    case authenticating
    case bootstrapping
}

/// The reconnect policy of the Mac's SSHReconnect (upstream MobileTransport's HostConnection): a loss retries after 1 s,
/// or backs off when it follows the previous loss within a minute; failed attempts back off 2, 4, 8 … 60 s. A network
/// change or foregrounding (`retryNow`) tries at once and resets the backoff. Refusals stop, and so does a link still down
/// `giveUpAfter` (5 minutes) after it went: an unreachable host is not tried every minute for as long as the app is open.
actor HostConnection<Session: ConnectionSession> {
    typealias Establish = @Sendable (_ phase: @escaping @Sendable (HostConnectionPhase) async -> Void) async throws -> Session

    private(set) var state: HostLinkState = .disconnected {
        didSet {
            guard state != oldValue else { return }
            for continuation in observers.values { continuation.yield(state) }
        }
    }
    private(set) var session: Session?

    private let clock: any ReconnectClock
    private let establish: Establish
    private let refused: @Sendable (any Error) -> Bool
    private let giveUpAfter: TimeInterval
    private var task: Task<Void, Never>?
    private var closing: Task<Void, Never>?
    private var failures = 0
    private var lastDrop: Date?
    /// The pause in progress: its continuation and the timer that ends it (cancelled when something else does).
    private var waiting: (id: UUID, continuation: CheckedContinuation<Void, Never>, timer: Task<Void, Never>)?
    private var observers: [UUID: AsyncStream<HostLinkState>.Continuation] = [:]
    private var generation: UUID?

    /// `refused` classifies an error as final (no retry): by default what only the user can fix. `giveUpAfter`:
    /// how long after the loss (or the first failed attempt) a failed attempt ends the retries.
    init(clock: any ReconnectClock = SystemReconnectClock(), giveUpAfter: TimeInterval = 300,
              refused: @escaping @Sendable (any Error) -> Bool = HostConnectionPolicy.refused,
              establish: @escaping Establish) {
        self.clock = clock
        self.giveUpAfter = giveUpAfter
        self.establish = establish
        self.refused = refused
    }

    /// Every state change, starting with the current state.
    func states() -> AsyncStream<HostLinkState> {
        let (stream, continuation) = AsyncStream<HostLinkState>.makeStream()
        let id = UUID()
        observers[id] = continuation
        continuation.yield(state)
        continuation.onTermination = { _ in Task { await self.unobserve(id) } }
        return stream
    }

    private func unobserve(_ id: UUID) { observers.removeValue(forKey: id) }

    /// Connects (again, after `failed` or `disconnected`). Ignored while connecting or connected.
    func start() {
        switch state {
        case .disconnected, .failed: break
        default: return
        }
        failures = 0
        let generation = UUID()
        self.generation = generation
        let closing = closing
        self.closing = nil
        task = Task {
            await closing?.value
            await self.run(generation)
        }
    }

    /// A network change or the app coming to the foreground: a pending retry runs now, with fresh backoff.
    func retryNow() {
        guard case .reconnecting = state else { return }
        failures = 0
        wake()
    }

    /// Stops retrying and drops the connection.
    func cancel() async {
        if let closing { await closing.value; return }
        generation = nil
        let running = task
        running?.cancel()
        wake()
        task = nil
        let session = self.session
        self.session = nil
        state = .disconnected
        let closing = Task {
            await session?.close()
            await running?.value
        }
        self.closing = closing
        await closing.value
    }

    private func run(_ generation: UUID) async {
        var attempt = 0
        var since: Date?
        var reason: String?
        for _ in 0... {
            guard self.generation == generation, !Task.isCancelled else { return }
            if let since {
                attempt += 1
                state = .reconnecting(attempt: attempt, since: since, reason: reason)
            } else {
                state = .connecting
            }
            let reconnecting = since != nil
            do {
                let session = try await establish { phase in
                    await self.report(phase, reconnecting: reconnecting, generation: generation)
                }
                guard self.generation == generation, !Task.isCancelled else {
                    await session.close()
                    return
                }
                self.session = session
                state = .connected
                failures = 0
                attempt = 0
                await session.closed()
                guard self.generation == generation, !Task.isCancelled else { return }
                self.session = nil
                // A loss: retry soon, unless it follows the previous loss within a minute.
                let now = clock.now
                let recent = lastDrop.map { now.timeIntervalSince($0) < 60 } ?? false
                lastDrop = now
                since = now
                attempt = 0
                reason = session.lossReason ?? "The connection was lost."
                // Ended for good: it stays failed, saying why, until the user connects again.
                if session.lossRefused {
                    state = .failed(reason ?? "The connection was lost.")
                    self.generation = nil
                    return
                }
                state = .reconnecting(attempt: 0, since: now, reason: reason)
                if recent { await pause(backoff()) } else { failures = 0; await pause(.seconds(1)) }
            } catch {
                guard self.generation == generation, !Task.isCancelled else { return }
                if refused(error) {
                    state = .failed(HostConnectionPolicy.describe(error))
                    self.generation = nil
                    return
                }
                // Waiting for the next try shows as reconnecting, never as the failed attempt's last phase.
                let down = since ?? clock.now
                since = down
                let failure = HostConnectionPolicy.describe(error)
                reason = failure
                if clock.now.timeIntervalSince(down) >= giveUpAfter {
                    state = .failed(HostConnectionPolicy.gaveUp(after: giveUpAfter, failure))
                    self.generation = nil
                    return
                }
                state = .reconnecting(attempt: attempt, since: down, reason: reason)
                await pause(backoff())
            }
        }
    }

    private func report(_ phase: HostConnectionPhase, reconnecting: Bool, generation: UUID) {
        guard !reconnecting, self.generation == generation else { return }
        switch phase {
        case .authenticating: state = .authenticating
        case .bootstrapping: state = .bootstrapping
        }
    }

    /// `ReconnectBackoff.hostReconnect`: 2, 4, 8 … seconds after consecutive failures, at most a minute.
    private func backoff() -> Duration {
        failures += 1
        return ReconnectBackoff.hostReconnect.delay(attempt: failures)
    }

    /// Sleeps on the clock, or until `retryNow`/`cancel` wakes it; then its timer is cancelled, so no sleeping task
    /// outlives the pause.
    private func pause(_ duration: Duration) async {
        let clock = clock
        let id = UUID()
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            let timer = Task {
                try? await clock.sleep(for: duration)
                self.wake(id)
            }
            waiting = (id, continuation, timer)
        }
    }

    /// Ends the current pause (only the pause `id`, when given: a stale timer must not cut a later one short).
    private func wake(_ id: UUID? = nil) {
        guard let waiting, id == nil || id == waiting.id else { return }
        self.waiting = nil
        waiting.timer.cancel()
        waiting.continuation.resume()
    }
}

enum HostConnectionPolicy: Sendable {
    /// What only the user can fix (no retry): the app's own refusals (a key no longer on the phone), what the helper's
    /// ssh.open says is refused (credentials, an untrusted host key, a bad key, a question declined), and SSH refusals.
    /// Everything else (the network, a lost connection) is retried.
    static func refused(_ error: any Error) -> Bool {
        if error is HostRefusal || (error as? HelperFailure)?.code == "refused" { return true }
        guard let error = error as? SSHTransportError else { return false }
        switch error {
        case .hostKeyRejected, .hostKeyMismatch, .hostKeyChangedAtRekey, .authenticationFailed, .unsupportedAuthentication, .invalidKey,
             .wrongPassphrase, .bootstrap, .cancelled, .incompatibleServer:
            return true
        case .timedOut, .channelClosed, .commandFailed, .outputLimit, .network, .connectFailed, .protocolError:
            return false
        }
    }

    /// Why retries ended for a host still unreachable `interval` after it went.
    static func gaveUp(after interval: TimeInterval, _ failure: String) -> String {
        let minutes = max(1, Int((interval / 60).rounded()))
        return "Stopped reconnecting after \(minutes) minute\(minutes == 1 ? "" : "s"): \(failure)"
    }

    static func describe(_ error: any Error) -> String {
        (error as? any LocalizedError)?.errorDescription ?? (error as NSError).localizedDescription
    }
}
