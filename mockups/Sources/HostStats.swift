import SwiftUI

// The host stats' sample.

enum MockStats {
    /// 60 × 15 s buckets, peak per bucket; nil is a gap.
    static let history: [Double?] = {
        var seed: UInt64 = 11
        func rnd() -> Double { seed = seed &* 6364136223846793005 &+ 1442695040888963407; return Double(seed >> 11) / Double(1 << 53) }
        var out: [Double?] = []
        var v = 28.0
        for i in 0..<60 {
            v = max(4, min(96, v + (rnd() - 0.5) * 18))
            if (12...15).contains(i) { out.append(nil); continue }          // a sleep gap
            if (38...41).contains(i) { out.append(min(100, v + 45)); continue }
            out.append(i == 59 ? 34 : v)
        }
        return out
    }()
}
