import Foundation
import XCTest

/// Values a compromised host's helper could send, made from a fixed seed (xorshift64*): integers at 0, 1, their
/// maximum, and around powers of two; strings and lists empty, ordinary and very long; repeats of what came before.
/// The hostile-value tests feed them through the app's real consumers; a case logs its seed and index before it runs,
/// so a trap (which ends the test process) names the case that made it. Compiled into both apps' tests.
struct HostileValues {
    private(set) var state: UInt64
    /// Ids and keys made so far: `id` and `key` repeat them on purpose.
    private var ids: [UInt64] = []
    private var keys: [String] = []

    init(seed: UInt64) { state = seed == 0 ? 0x9E37_79B9_7F4A_7C15 : seed }

    mutating func next() -> UInt64 {
        state ^= state >> 12
        state ^= state << 25
        state ^= state >> 27
        return state &* 0x2545_F491_4F6C_DD1D
    }

    mutating func below(_ bound: Int) -> Int { bound <= 1 ? 0 : Int(next() % UInt64(bound)) }
    mutating func bool() -> Bool { next() & 1 == 1 }
    mutating func pick<T>(_ values: [T]) -> T { values[below(values.count)] }
    mutating func maybe<T>(_ make: (inout HostileValues) -> T) -> T? { bool() ? make(&self) : nil }

    /// An unsigned integer of `T`: an edge (0, 1, max, max - 1, 2^k - 1, 2^k, 2^k + 1) more often than not.
    mutating func int<T: FixedWidthInteger & UnsignedInteger>(_ type: T.Type = T.self) -> T {
        let bits = T.bitWidth
        switch below(8) {
        case 0: return 0
        case 1: return 1
        case 2: return .max
        case 3: return .max - 1
        case 4, 5:
            let k = below(bits)
            let power = T(1) << k
            return pick([power &- 1, power, power &+ 1])
        case 6: return T(truncatingIfNeeded: below(100))
        default: return T(truncatingIfNeeded: next())
        }
    }

    /// A signed integer of `T`: the unsigned edges, their negatives, min.
    mutating func signed<T: FixedWidthInteger & SignedInteger>(_ type: T.Type = T.self) -> T {
        switch below(6) {
        case 0: return .min
        case 1: return .max
        case 2: return -1
        case 3: return T(truncatingIfNeeded: -Int64(below(100)))
        default: return T(truncatingIfNeeded: int(UInt64.self))
        }
    }

    mutating func double() -> Double {
        pick([0, -0.0, 1, -1, 100, 101, 1e9, -1e9, 1e300, -1e300, .infinity, -.infinity, .nan, .greatestFiniteMagnitude,
              .leastNonzeroMagnitude, Double(Int64.max), Double(UInt64.max), Double(below(1000)) / 7])
    }

    /// A count for a list: none, one, a few, or many (`many` bounds it, so a case stays quick).
    mutating func count(many: Int = 300) -> Int { pick([0, 1, 2, 3, below(8), many]) }

    mutating func list<T>(many: Int = 300, _ make: (inout HostileValues) -> T) -> [T] {
        (0..<count(many: many)).map { _ in make(&self) }
    }

    /// Text: empty, plain, controls and escapes, right-to-left and combining marks, emoji, or long.
    mutating func string(long: Int = 70_000) -> String {
        switch below(9) {
        case 0: return ""
        case 1: return "fixture"
        case 2: return "\u{0}\u{1B}[2J\u{1B}]52;c;Zml4dHVyZQ==\u{7}\r\n\u{7F}\u{9B}"
        case 3: return "\u{202E}fixture\u{200D}\u{301}\u{301}\u{301}"
        case 4: return String(repeating: "👩‍👩‍👧‍👦", count: 64)
        case 5: return String(repeating: "x", count: long)
        case 6: return String(repeating: "line\n", count: long / 5)
        case 7: return keys.isEmpty ? "%1" : pick(keys)
        default: return String(next(), radix: 36)
        }
    }

    mutating func bytes(long: Int = 70_000) -> [UInt8] {
        switch below(5) {
        case 0: return []
        case 1: return Array("/tmp/fixture".utf8)
        case 2: return [0xff, 0xfe, 0, 0x80, 0xc0]
        case 3: return [UInt8](repeating: 0x41, count: long)
        default: return (0..<below(64)).map { _ in UInt8(truncatingIfNeeded: next()) }
        }
    }

    /// An id: a new one, or (one time in three) one made before.
    mutating func id<T: FixedWidthInteger & UnsignedInteger>(_ type: T.Type = T.self) -> T {
        if !ids.isEmpty, below(3) == 0 { return T(truncatingIfNeeded: pick(ids)) }
        let value: T = int()
        ids.append(UInt64(truncatingIfNeeded: value))
        return value
    }

    /// A key or target: a new one, or (one time in three) one made before.
    mutating func key(_ prefix: String = "%") -> String {
        if !keys.isEmpty, below(3) == 0 { return pick(keys) }
        let value = bool() ? prefix + String(below(10_000)) : string(long: 300)
        keys.append(value)
        return value
    }

    /// A range's two ends: in order, reversed, equal or at the limits.
    mutating func range() -> (start: UInt64, end: UInt64) {
        let a: UInt64 = int(), b: UInt64 = int()
        return pick([(min(a, b), max(a, b)), (max(a, b), min(a, b)), (a, a), (0, .max), (.max, 0)])
    }
}

/// Runs `cases` hostile cases from `seed`, each made by `make` and fed to `feed`: each is logged before it runs
/// (stderr, unbuffered) so a trap names it, and each must finish within `bound`.
@MainActor
func hostile<Value>(_ name: String, seed: UInt64, cases: Int, bound: Duration = .seconds(2),
                    file: StaticString = #filePath, line: UInt = #line,
                    make: (inout HostileValues) -> Value, feed: (Value) throws -> Void) rethrows {
    var values = HostileValues(seed: seed)
    for index in 0..<cases {
        let value = make(&values)
        FileHandle.standardError.write(Data("hostile \(name) seed=\(seed) case=\(index)\n".utf8))
        let started = ContinuousClock.now
        try feed(value)
        let took = started.duration(to: .now)
        XCTAssertLessThan(took, bound, "hostile \(name) seed=\(seed) case=\(index) took \(took)", file: file, line: line)
    }
}
