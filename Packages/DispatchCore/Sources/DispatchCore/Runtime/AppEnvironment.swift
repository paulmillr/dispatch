import Foundation

/// Injectable wall-clock source so domain logic and tests never depend on ambient `Date()`.
public protocol ClockSource: Sendable {
    func now() -> Date
}

/// Live system wall clock.
public struct SystemClock: ClockSource {
    public init() {}
    public func now() -> Date { Date() }
}

/// Thread-safe controllable clock for deterministic tests and replay harnesses.
public final class FixedClock: ClockSource, @unchecked Sendable {
    private let lock = NSLock()
    private var current: Date

    public init(_ initial: Date = Date(timeIntervalSince1970: 1_700_000_000)) {
        self.current = initial
    }

    public func now() -> Date {
        lock.withLock { current }
    }

    public func set(_ date: Date) {
        lock.withLock { current = date }
    }

    public func advance(by interval: TimeInterval) {
        lock.withLock { current = current.addingTimeInterval(interval) }
    }
}

/// Injectable UUID generator so domain code and tests can obtain random or site-keyed deterministic IDs.
public protocol IDGenerator: Sendable {
    func next(site: String) -> UUID
}

public extension IDGenerator {
    func next() -> UUID { next(site: "") }
}

/// Live cryptographically random UUID generator.
public struct RandomIDGenerator: IDGenerator {
    public init() {}
    public func next(site: String) -> UUID { UUID() }
}

/// Seeded, per-site deterministic UUID generator with zero global mutable state.
/// Two generators initialized with the same `seed` produce identical UUID sequences per `site` key,
/// regardless of interleaving across unrelated sites.
public final class DeterministicIDGenerator: IDGenerator, @unchecked Sendable {
    private let lock = NSLock()
    private let seed: UUID
    private var counts: [String: UInt64] = [:]

    public init(seed: UUID = UUID(uuidString: "00000000-0000-4000-8000-000000000001")!) {
        self.seed = seed
    }

    public func next(site: String) -> UUID {
        let ordinal: UInt64 = lock.withLock {
            let value = counts[site, default: 0]
            counts[site] = value &+ 1
            return value
        }
        return Self.derive(seed: seed, site: site, ordinal: ordinal)
    }

    private static func derive(seed: UUID, site: String, ordinal: UInt64) -> UUID {
        // SplitMix64-based deterministic 128-bit derivation (RFC 4122 v4 variant/version bits).
        var h1: UInt64 = 0x9E37_79B9_7F4A_7C15
        var h2: UInt64 = 0xBF58_476D_1CE4_E5B9
        withUnsafeBytes(of: seed.uuid) { raw in
            for byte in raw {
                h1 = mix(h1 ^ UInt64(byte))
                h2 = mix(h2 &+ UInt64(byte) &* 0x94D0_49BB_1331_11EB)
            }
        }
        for byte in site.utf8 {
            h1 = mix(h1 ^ UInt64(byte))
            h2 = mix(h2 ^ (UInt64(byte) &<< 7))
        }
        h1 = mix(h1 ^ ordinal)
        h2 = mix(h2 ^ (ordinal &* 0x9E37_79B9_7F4A_7C15))

        var bytes = [UInt8](repeating: 0, count: 16)
        withUnsafeBytes(of: h1.bigEndian) { raw in
            for i in 0..<8 { bytes[i] = raw[i] }
        }
        withUnsafeBytes(of: h2.bigEndian) { raw in
            for i in 0..<8 { bytes[8 + i] = raw[i] }
        }
        // RFC 4122 version 4 & variant 10xx.
        bytes[6] = (bytes[6] & 0x0F) | 0x40
        bytes[8] = (bytes[8] & 0x3F) | 0x80
        return UUID(uuid: (
            bytes[0], bytes[1], bytes[2], bytes[3],
            bytes[4], bytes[5], bytes[6], bytes[7],
            bytes[8], bytes[9], bytes[10], bytes[11],
            bytes[12], bytes[13], bytes[14], bytes[15]
        ))
    }

    private static func mix(_ value: UInt64) -> UInt64 {
        var z = value &+ 0x9E37_79B9_7F4A_7C15
        z = (z ^ (z >> 30)) &* 0xBF58_476D_1CE4_E5B9
        z = (z ^ (z >> 27)) &* 0x94D0_49BB_1331_11EB
        return z ^ (z >> 31)
    }
}

/// Platform-neutral dependency container for process-boundary services (clock, IDs, paths, env, power mode).
/// Passed explicitly to composition roots or scoped per-task via `AppEnvironment.$current` so tests can run
/// concurrently in complete isolation without mutating process-wide globals.
public struct AppEnvironment: Sendable {
    public var clock: any ClockSource
    public var ids: any IDGenerator
    public var readEnvironment: @Sendable (String) -> String?
    public var isLowPowerMode: @Sendable () -> Bool
    public var supportDirectory: URL
    public var tempDirectory: URL
    public var resourcesDirectory: URL

    public init(
        clock: any ClockSource = SystemClock(),
        ids: any IDGenerator = RandomIDGenerator(),
        readEnvironment: @escaping @Sendable (String) -> String? = { _ in nil },
        isLowPowerMode: @escaping @Sendable () -> Bool = { false },
        supportDirectory: URL = URL(fileURLWithPath: "/tmp/dispatch-support", isDirectory: true),
        tempDirectory: URL = URL(fileURLWithPath: "/tmp", isDirectory: true),
        resourcesDirectory: URL = URL(fileURLWithPath: "/tmp", isDirectory: true)
    ) {
        self.clock = clock
        self.ids = ids
        self.readEnvironment = readEnvironment
        self.isLowPowerMode = isLowPowerMode
        self.supportDirectory = supportDirectory
        self.tempDirectory = tempDirectory
        self.resourcesDirectory = resourcesDirectory
    }

    /// Task-local environment override. Defaults to `nil` so callers fall back to their platform live defaults
    /// unless explicitly scoped with `AppEnvironment.with(_:operation:)`.
    @TaskLocal public static var current: AppEnvironment?

    public func now() -> Date { clock.now() }
    public func uuid(site: String = "") -> UUID { ids.next(site: site) }
    public func environment(_ name: String) -> String? { readEnvironment(name) }

    public static func with<R>(
        _ environment: AppEnvironment,
        operation: () throws -> R
    ) rethrows -> R {
        try $current.withValue(environment, operation: operation)
    }

    public nonisolated(nonsending) static func with<R>(
        _ environment: AppEnvironment,
        operation: () async throws -> R
    ) async rethrows -> R {
        try await $current.withValue(environment) {
            try await operation()
        }
    }
}
