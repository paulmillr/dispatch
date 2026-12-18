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

/// Host key trust state (TOFU). A mismatch is a hard security stop until the user explicitly removes and retries.
public enum HostKeyTrustState: Equatable, Sendable {
    case unknown
    case trusted(fingerprint: String)
    case mismatch(expected: String, presented: String)

    public var isMismatch: Bool {
        if case .mismatch = self { true } else { false }
    }
}

/// Decision for applying an updated capability grant to a live host session.
public enum HostGrantChangeDecision: Equatable, Sendable {
    case noChange
    case applyLive([String])
    case requiresReconnect
}

/// Pure, deterministic host session lifecycle state machine enforcing connection, trust, and grant invariants.
public struct HostSessionState: Equatable, Sendable {
    public private(set) var link: HostLinkState = .disconnected
    public private(set) var mode: HostConnectionMode?
    public private(set) var route: UInt64?
    public private(set) var epoch: UInt64?
    public private(set) var droppedAt: Date?
    public private(set) var parked: Bool
    public private(set) var trust: HostKeyTrustState = .unknown
    public private(set) var authorizedCapabilities: Set<String> = []
    public private(set) var activeCapabilities: Set<String> = []
    public var networkUnavailable: Bool = false

    public init(parked: Bool = false) {
        self.parked = parked
    }

    /// Automatic reconnection (foreground, network change, retry) is blocked while parked or on a host key mismatch.
    public var canAutoReconnect: Bool {
        !parked && !trust.isMismatch
    }

    /// Attempts to begin a connection. Returns `false` if parked, mismatched, or refused.
    @discardableResult
    public mutating func beginConnect(
        authorizedCapabilities: Set<String>,
        refusal: String? = nil,
        at now: Date
    ) -> Bool {
        guard !parked, !trust.isMismatch else { return false }
        if let refusal {
            transitionLink(to: .failed(refusal), at: now)
            return false
        }
        trust = .unknown
        self.authorizedCapabilities = authorizedCapabilities
        self.activeCapabilities = authorizedCapabilities
        if !link.isPending {
            // A new connection replaces the one it had: no route of the old one stays on a connecting session.
            route = nil
            epoch = nil
            mode = nil
            transitionLink(to: .connecting, at: now)
        }
        return true
    }

    /// Transitions to an active helper-backed connection on `(route, epoch)`.
    public mutating func didBecomeHelper(route: UInt64, epoch: UInt64, capabilities: Set<String>, at now: Date) {
        self.route = route
        self.epoch = epoch
        self.mode = .helper
        self.authorizedCapabilities = capabilities
        self.activeCapabilities = capabilities
        transitionLink(to: .connected, at: now)
    }

    /// Transitions to an active plain SSH connection (no helper).
    public mutating func didBecomePlain(reason: String?, at now: Date) {
        self.route = nil
        self.epoch = nil
        self.mode = .plain(reason: reason)
        self.authorizedCapabilities = []
        self.activeCapabilities = []
        transitionLink(to: .connected, at: now)
    }

    /// Applies an intermediate link update (`.connecting`, `.authenticating`, `.bootstrapping`, `.reconnecting`, `.failed`, `.disconnected`).
    public mutating func didChangeLink(_ next: HostLinkState, at now: Date) {
        guard next != .connected, next != link else { return }
        transitionLink(to: next, at: now)
        if route != nil || mode != nil {
            dropConnectionState()
        }
    }

    /// Records a host key mismatch hard stop and fails the connection.
    public mutating func didDetectHostKeyMismatch(expected: String, presented: String, reason: String, at now: Date) {
        trust = .mismatch(expected: expected, presented: presented)
        transitionLink(to: .failed(reason), at: now)
        dropConnectionState()
    }

    /// Clears a mismatch after the user explicitly removes the old key and chooses to retry.
    public mutating func clearHostKeyMismatch() {
        if trust.isMismatch { trust = .unknown }
    }

    /// Explicit user disconnect: parks the host and drops any active route.
    public mutating func park(at now: Date) {
        parked = true
        disconnect(at: now)
    }

    /// Lifts parked state without immediately connecting.
    public mutating func unpark() {
        parked = false
    }

    /// Disconnects and clears connection-scoped state.
    public mutating func disconnect(at now: Date) {
        if link != .disconnected {
            transitionLink(to: .disconnected, at: now)
        }
        dropConnectionState()
    }

    /// Evaluates whether a newly requested capability set can be applied live via `permission.set`
    /// or requires reconnecting with a freshly authenticated route.
    public func evaluateLiveGrantChange(requested: Set<String>) -> HostGrantChangeDecision {
        guard route != nil, mode == .helper else {
            return link.isPending ? .requiresReconnect : .noChange
        }
        if requested == activeCapabilities { return .noChange }
        guard HostGrant.permitsLiveCapabilityChange(
            authorized: authorizedCapabilities,
            current: activeCapabilities,
            requested: requested
        ) else {
            return .requiresReconnect
        }
        return .applyLive(requested.sorted())
    }

    /// Confirms the capabilities acknowledged by the helper after `permission.set`.
    /// Returns `false` if the helper returned a different effective set (caller must reconnect).
    @discardableResult
    public mutating func confirmLiveGrant(requested: Set<String>, applied: Set<String>?) -> Bool {
        guard let applied, applied == requested else { return false }
        activeCapabilities = applied
        return true
    }

    /// User-facing status description while pending connection/reconnection.
    public func problem(deviceName: String) -> String? {
        guard link.isPending else { return nil }
        if networkUnavailable {
            return "This \(deviceName) is offline. Dispatch reconnects when the network is back."
        }
        if case .reconnecting(_, _, let reason?) = link {
            return reason
        }
        return nil
    }

    private mutating func transitionLink(to next: HostLinkState, at now: Date) {
        let previous = link
        link = next
        if next == .connected {
            droppedAt = nil
        } else if previous == .connected {
            droppedAt = now
        }
    }

    private mutating func dropConnectionState() {
        route = nil
        epoch = nil
        mode = nil
        activeCapabilities = []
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
