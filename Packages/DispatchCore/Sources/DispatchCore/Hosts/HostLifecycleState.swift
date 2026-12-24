import Foundation

/// Connection lifecycle state of a remote host, shared across Mac and iOS.
public enum HostLinkState: Equatable, Sendable {
    case disconnected, connecting, authenticating, bootstrapping, connected
    /// Down since `since` (or never up), retrying; `reason`: the latest attempt's failure, else why it was lost.
    case reconnecting(attempt: Int, since: Date, reason: String? = nil)
    case failed(String)

    public var isConnected: Bool { self == .connected }

    /// On its way to connected.
    public var isPending: Bool {
        switch self {
        case .connecting, .authenticating, .bootstrapping, .reconnecting: true
        default: false
        }
    }

    public var isFailed: Bool {
        if case .failed = self { true } else { false }
    }
}

/// How an active host connection reaches the host: through its Dispatch helper, or plain SSH.
public enum HostConnectionMode: Equatable, Sendable {
    case helper
    case plain(reason: String?)

    public var isPlain: Bool {
        if case .plain = self { true } else { false }
    }
}

/// Deterministic exponential reconnect backoff policy shared across Mac and iOS.
public struct ReconnectBackoff: Equatable, Sendable {
    public let base: Duration
    public let cap: Duration

    public init(base: Duration = .seconds(1), cap: Duration = .seconds(30)) {
        self.base = base
        self.cap = cap
    }

    /// A lost host connection logging back in, on the Mac and the phone: 2, 4, 8… seconds apart, at most a minute.
    public static let hostReconnect = ReconnectBackoff(base: .seconds(2), cap: .seconds(60))

    /// Delay for 1-based `attempt` (`1 -> base`, `2 -> 2*base`, ..., capped at `cap`).
    public func delay(attempt: Int) -> Duration {
        let clampedAttempt = max(1, min(attempt, 20))
        let multiplier = Int64(1) << (clampedAttempt - 1)
        let (sec, atto) = base.components
        // Saturating: a base or cap past Int64 nanoseconds (about 292 years) is that limit, never a trap.
        func nanos(_ seconds: Int64, _ attoseconds: Int64) -> Int64 {
            let whole = seconds.multipliedReportingOverflow(by: 1_000_000_000)
            if whole.overflow { return seconds < 0 ? .min : .max }
            let sum = whole.partialValue.addingReportingOverflow(attoseconds / 1_000_000_000)
            return sum.overflow ? (seconds < 0 ? .min : .max) : sum.partialValue
        }
        let baseNanos = nanos(sec, atto)
        let (capSec, capAtto) = cap.components
        let capNanos = nanos(capSec, capAtto)
        let scaled = baseNanos.multipliedReportingOverflow(by: multiplier)
        let nanos = scaled.overflow ? capNanos : min(scaled.partialValue, capNanos)
        return .nanoseconds(max(0, nanos))
    }
}
