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

/// Unified energy & pacing policy shared across Mac and iOS: frame-rate ceilings, decorative animations and terminal
/// output pacing (the Mac's and the phone's `MotionRate`), and why the phone is frugal (`Frugal`).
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
}
