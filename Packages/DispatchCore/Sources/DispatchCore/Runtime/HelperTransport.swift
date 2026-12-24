import DispatchLink
import DispatchWire
import Foundation

/// Role of a helper link opened through a `HelperTransport`.
public enum HelperTransportRole: Hashable, Sendable {
    case runtime
    case journal
}

/// Process-level helper settings passed across the transport boundary.
public struct HelperTransportSettings: Equatable, Sendable {
    public var lowPower: Bool
    public var moshServerNetworkTimeout: Int?

    public init(lowPower: Bool = false, moshServerNetworkTimeout: Int? = nil) {
        self.lowPower = lowPower
        self.moshServerNetworkTimeout = moshServerNetworkTimeout
    }
}

/// Live connection returned by a `HelperTransport`.
public struct HelperTransportConnection: Sendable {
    public let helper: Helper
    public let isRunning: @Sendable () -> Bool
    public let ended: Task<Int32?, Never>
    /// Why it ended, once it has (a helper in the app's own process says; nil: well, or it cannot say).
    public let why: @Sendable () async -> String?

    public init(
        helper: Helper,
        isRunning: @escaping @Sendable () -> Bool,
        ended: Task<Int32?, Never>,
        why: @escaping @Sendable () async -> String? = { nil }
    ) {
        self.helper = helper
        self.isRunning = isRunning
        self.ended = ended
        self.why = why
    }
}

/// Clean I/O boundary for opening a `DispatchLink.Helper` connection: subprocess launching (macOS) and the linked
/// C-ABI entry (iOS), with `AppReplay`'s recording and replay, sit behind it (`PlatformHelperTransport`) instead of
/// branching inside `AppHelper`.
public protocol HelperTransport: Sendable {
    func open(
        role: HelperTransportRole,
        epoch: UInt64,
        settings: HelperTransportSettings,
        onNotify: @escaping @Sendable (Api.Notify, UInt64) -> Void,
        serve: @escaping @Sendable (Api.Command, UInt64) async -> Api.Outcome
    ) async throws -> HelperTransportConnection
}
