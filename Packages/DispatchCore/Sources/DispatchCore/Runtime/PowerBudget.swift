import Foundation

/// Unified reason why energy/network conservation is active, strongest reason first.
public enum FrugalReason: String, Equatable, Sendable {
    case lowPower
    case lowData

    public var label: String {
        switch self {
        case .lowPower: "Low Power Mode"
        case .lowData: "Low Data Mode"
        }
    }
}

/// Platform-neutral snapshot of power, network, and foreground state feeding `PowerBudget`.
public struct PowerCondition: Equatable, Sendable {
    public var isLowPowerMode: Bool
    public var onBattery: Bool
    public var isConstrainedNetwork: Bool
    public var isAppActive: Bool

    public init(
        isLowPowerMode: Bool = false,
        onBattery: Bool = false,
        isConstrainedNetwork: Bool = false,
        isAppActive: Bool = true
    ) {
        self.isLowPowerMode = isLowPowerMode
        self.onBattery = onBattery
        self.isConstrainedNetwork = isConstrainedNetwork
        self.isAppActive = isAppActive
    }
}

/// Unified energy & pacing policy shared across Mac and iOS:
/// drives frame-rate ceilings, decorative animations, terminal output pacing,
/// streaming chat delta coalescing, and local storage write-coalescing delays.
public struct PowerBudget: Equatable, Sendable {
    public let condition: PowerCondition

    public init(_ condition: PowerCondition) {
        self.condition = condition
    }

    /// Strongest conservation reason currently active, or `nil` when unconstrained.
    public var frugalReason: FrugalReason? {
        if condition.isLowPowerMode { return .lowPower }
        if condition.isConstrainedNetwork { return .lowData }
        return nil
    }

    public var isFrugal: Bool { frugalReason != nil }

    /// Maximum frame rate for continuous chrome animations before screen/loop caps.
    /// - Low Power Mode: 30 fps
    /// - Battery or inactive app: 60 fps
    /// - Adapter + active: screen native (`Int.max`)
    public var motionFrameLimit: Int {
        if condition.isLowPowerMode { return 30 }
        if condition.onBattery || !condition.isAppActive { return 60 }
        return Int.max
    }

    /// Frame rate cap for terminal output bursts (`0` = display native, `30` when conserving energy).
    public var terminalOutputFrameCap: Int {
        motionFrameLimit == Int.max ? 0 : 30
    }

    /// Whether purely decorative motion loops (shimmer, halo sweep, radar echoes) should run.
    public var allowsDecorativeMotion: Bool {
        !condition.isLowPowerMode
    }

    /// Minimum interval between batched streaming UI updates (chat deltas, tool output appends).
    /// Turn completion, approvals, questions, and errors always flush immediately.
    public var streamCoalesceInterval: Duration {
        if condition.isLowPowerMode || !condition.isAppActive {
            return .milliseconds(66)
        }
        if condition.onBattery || condition.isConstrainedNetwork {
            return .milliseconds(33)
        }
        return .milliseconds(16)
    }

    /// Debounce window for coalescing disposable cache writes to SQLite.
    public var storageFlushDelay: Duration {
        if condition.isLowPowerMode || condition.isConstrainedNetwork {
            return .milliseconds(1_500)
        }
        return .milliseconds(500)
    }
}

/// Pure, deterministic delta coalescer for streaming text/state updates.
/// Emits the first update immediately (or any update after `interval` has elapsed), batches rapid bursts
/// into at most one emission per `interval`, and supports immediate `flush()` on turn completion/interactions.
public struct StreamDeltaCoalescer<Value: Sendable>: Sendable {
    public enum Action: Equatable, Sendable where Value: Equatable {
        case emitNow(Value)
        case wait(Duration)
    }

    private var lastEmission: ContinuousClock.Instant?
    private var pending: Value?
    private var deadline: ContinuousClock.Instant?

    public init() {}

    public var hasPending: Bool { pending != nil }

    /// Records a newer streaming snapshot `value` at `now` under `interval`.
    /// Returns `.emitNow` if it can publish immediately, or `.wait(delay)` if a timer should call `tick(at:)`.
    public mutating func enqueue(
        _ value: Value,
        at now: ContinuousClock.Instant,
        interval: Duration
    ) -> (emit: Value?, wait: Duration?) {
        guard interval > .zero else {
            pending = nil
            deadline = nil
            lastEmission = now
            return (value, nil)
        }
        if let last = lastEmission {
            let elapsed = last.duration(to: now)
            if elapsed < interval {
                pending = value
                let target = last.advanced(by: interval)
                deadline = target
                return (nil, now.duration(to: target))
            }
        }
        pending = nil
        deadline = nil
        lastEmission = now
        return (value, nil)
    }

    /// Called when the scheduled coalesce timer fires at `now`.
    public mutating func tick(at now: ContinuousClock.Instant) -> Value? {
        guard let value = pending else { return nil }
        if let deadline, now < deadline { return nil }
        pending = nil
        deadline = nil
        lastEmission = now
        return value
    }

    /// Immediately flushes any pending snapshot (e.g. turn finished, approval arrived, error, backgrounding).
    public mutating func flush(at now: ContinuousClock.Instant? = nil) -> Value? {
        guard let value = pending else { return nil }
        pending = nil
        deadline = nil
        if let now { lastEmission = now }
        return value
    }

    public mutating func reset() {
        lastEmission = nil
        pending = nil
        deadline = nil
    }
}
