// `ranges` (messages/README.md, Wire; Rust: helper/protocol/messages/src/ranges.rs, the same bytes): a set of positions within a
// universe [0, N), as runs sorted, apart and not empty. Its bytes, to the end of its field: `lead segment (gap
// segment)*`, every number a varint; `lead` the first segment's first position << 1 | the polarity (1: the segments
// list what is not in the set); `gap` the next segment's first position minus the previous one's last, minus one. A
// segment: a run `L` (L >= 1), a mask `0 B bits` (B >= 1 bytes, the last not zero; bit i the position at +1+i), a
// list `0 0 K d1..dK` (K >= 1 more positions, each d the distance from the one before, minus one). An empty field is
// the empty set.

/// Positions [start, start + length).
public struct WireRun: Hashable, Sendable {
    public var start: UInt64
    public var length: UInt64

    public init(start: UInt64, length: UInt64) {
        (self.start, self.length) = (start, length)
    }
}

/// A `ranges` field's reader and writer.
public enum WireRanges {
    /// Where a message holds it: its length, then its segments (nil: they do not read as a set within `universe`).
    public static func read(_ c: inout WireCursor, _ universe: UInt64) -> [WireRun]? {
        c.bytes().flatMap { decode($0, universe) }
    }

    static func add(_ set: inout [WireRun], _ start: UInt64, _ length: UInt64, _ n: UInt64) -> UInt64? {
        let (end, overflow) = start.addingReportingOverflow(length - 1)
        guard !overflow, end < n else { return nil }
        if let last = set.last, last.start + last.length == start { set[set.count - 1].length += length }
        else { set.append(WireRun(start: start, length: length)) }
        return end
    }

    /// The set the bytes say; nil for three zeros, a mask ending in a zero byte, a position at or past `n`, or a
    /// position past 2^64.
    public static func decode(_ data: UnsafeRawBufferPointer, _ n: UInt64) -> [WireRun]? {
        var (c, set, polarity, last) = (WireCursor(data), [WireRun](), UInt64(0), UInt64?.none)
        while c.more {
            guard let g = c.varint() else { return nil }
            var first: UInt64
            if let p = last {
                let (a, o1) = p.addingReportingOverflow(1)
                let (b, o2) = a.addingReportingOverflow(g)
                guard !o1, !o2 else { return nil }
                first = b
            } else {
                polarity = g & 1
                first = g >> 1
            }
            guard var v = c.varint() else { return nil }
            var zeros = 0
            while v == 0 && zeros < 2 {
                zeros += 1
                guard let next = c.varint() else { return nil }
                v = next
            }
            guard v != 0 else { return nil }
            var end = first
            switch zeros {
            case 0:
                guard let e = add(&set, first, v, n) else { return nil }
                end = e
            case 1:
                guard v <= UInt64(c.left), let bytes = c.take(Int(v)), bytes[bytes.count - 1] != 0 else { return nil }
                guard add(&set, first, 1, n) != nil else { return nil }
                for i in 0..<bytes.count {
                    var x = bytes[i]
                    while x != 0 {
                        let (e, o) = first.addingReportingOverflow(1 + UInt64(i) * 8 + UInt64(x.trailingZeroBitCount))
                        guard !o else { return nil }
                        end = e
                        guard add(&set, end, 1, n) != nil else { return nil }
                        x &= x - 1
                    }
                }
            default:
                guard add(&set, first, 1, n) != nil else { return nil }
                for _ in 0..<v {
                    guard let d = c.varint() else { return nil }
                    let (a, o1) = end.addingReportingOverflow(1)
                    let (b, o2) = a.addingReportingOverflow(d)
                    guard !o1, !o2 else { return nil }
                    end = b
                    guard add(&set, end, 1, n) != nil else { return nil }
                }
            }
            last = end
        }
        return polarity == 1 ? complement(set, n) : set
    }

    static func complement(_ runs: [WireRun], _ n: UInt64) -> [WireRun] {
        var (out, at) = ([WireRun](), UInt64(0))
        for r in runs {
            if r.start > at { out.append(WireRun(start: at, length: r.start - at)) }
            at = r.start + r.length
        }
        if at < n { out.append(WireRun(start: at, length: n - at)) }
        return out
    }

    enum Kind { case run, mask, list }

    static func zeros(_ k: Kind) -> Int {
        switch k {
        case .run: 0
        case .mask: 1
        case .list: 2
        }
    }

    static func cost(_ v: UInt64) -> Int {
        var w = WireWriter()
        w.varint(v)
        return w.out.count
    }

    static func lead(_ rs: [WireRun], _ i: Int, _ polarity: UInt64) -> UInt64 {
        i == 0 ? rs[0].start << 1 | polarity : rs[i].start - rs[i - 1].start - rs[i - 1].length
    }

    static func maskBytes(_ rs: [WireRun], _ i: Int, _ j: Int) -> UInt64 {
        let distance = rs[j - 1].start + rs[j - 1].length - 1 - rs[i].start
        return distance / 8 + (distance % 8 == 0 ? 0 : 1)
    }

    static func segment(_ rs: [WireRun], _ i: Int, _ j: Int, _ k: Kind) -> Int {
        switch k {
        case .run: return zeros(k) + cost(rs[i].length)
        case .mask:
            let b = maskBytes(rs, i, j)
            return zeros(k) + cost(b) + Int(b)
        case .list:
            let members = rs[i..<j].reduce(UInt64(0)) { $0 + $1.length }
            var c = zeros(k) + cost(members - 1) + Int(members - UInt64(j - i))
            for k in i + 1..<max(j, i + 1) { c += cost(rs[k].start - rs[k - 1].start - rs[k - 1].length) }
            return c
        }
    }

    /// The segments, in one pass (ranges.rs `greedy`, the same choices).
    static func greedy(_ rs: [WireRun], _ polarity: UInt64) -> [(Int, Int, Kind)] {
        let n = rs.count
        var (segs, i) = ([(Int, Int, Kind)](), 0)
        func run(_ k: Int) -> Int { cost(lead(rs, k, polarity)) + segment(rs, k, k + 1, .run) }
        while i < n {
            func grow(_ k: Kind) -> (saving: Int, end: Int, members: UInt64)? {
                var (runs, members, best) = (run(i), rs[i].length, ((saving: Int, end: Int, members: UInt64))?.none)
                var j = i + 1
                while j < n && rs[i].length < 16 && rs[j].length < 16 {
                    runs += run(j)
                    members += rs[j].length
                    j += 1
                    let saving = runs - (cost(lead(rs, i, polarity)) + segment(rs, i, j, k))
                    if let b = best, saving < b.saving - 8 { break }
                    if best == nil && saving < -8 { break }
                    if saving > 0 && best.map({ saving > $0.saving }) ?? true { best = (saving, j, members) }
                }
                return best
            }
            let (mask, list) = (grow(.mask), grow(.list))
            let pick: (Int, Kind)
            switch (mask, list) {
            case (let m?, let l?): pick = m.saving * Int(l.members) >= l.saving * Int(m.members) ? (m.end, .mask) : (l.end, .list)
            case (nil, let l?): pick = (l.end, .list)
            case (let m?, nil): pick = (m.end, .mask)
            case (nil, nil): pick = (i + 1, .run)
            }
            segs.append((i, pick.0, pick.1))
            i = pick.0
        }
        return segs
    }

    static func segments(_ rs: [WireRun], _ polarity: UInt64, _ w: inout WireWriter) {
        for (i, j, k) in greedy(rs, polarity) {
            w.varint(lead(rs, i, polarity))
            w.out.append(contentsOf: repeatElement(0, count: zeros(k)))
            switch k {
            case .run: w.varint(rs[i].length)
            case .mask:
                let (first, b) = (rs[i].start, Int(maskBytes(rs, i, j)))
                w.varint(UInt64(b))
                let at = w.out.count
                w.out.append(contentsOf: repeatElement(0, count: b))
                for r in rs[i..<j] {
                    for p in r.start..<r.start + r.length where p > first {
                        let x = Int(p - first - 1)
                        w.out[at + x / 8] |= 1 << (x % 8)
                    }
                }
            case .list:
                w.varint(rs[i..<j].reduce(UInt64(0)) { $0 + $1.length } - 1)
                for k in i..<j {
                    if k > i { w.varint(rs[k].start - rs[k - 1].start - rs[k - 1].length) }
                    w.out.append(contentsOf: repeatElement(0, count: Int(rs[k].length - 1)))
                }
            }
        }
    }

    /// The representable set or complement within [0, n), whichever is smaller (the set when they tie); the full
    /// set never as an empty complement.
    static func encode(_ runs: [WireRun], _ n: UInt64, _ w: inout WireWriter) {
        let fits = { (runs: [WireRun]) in runs.first.map { $0.start <= UInt64.max >> 1 } ?? true }
        let present = fits(runs)
        var set = WireWriter()
        if present { segments(runs, 0, &set) }
        let absent = complement(runs, n)
        precondition(present || (!absent.isEmpty && fits(absent)), "a set or its complement starts within the folded lead")
        if !absent.isEmpty && fits(absent) {
            var other = WireWriter()
            segments(absent, 1, &other)
            if !present || other.out.count < set.out.count { set = other }
        }
        w.out.append(contentsOf: set.out)
    }
}

extension WireWriter {
    /// `runs` (within [0, universe)) where a message holds them: their length, then their segments.
    public mutating func ranges(_ runs: [WireRun], _ universe: UInt64) {
        sized { WireRanges.encode(runs, universe, &$0) }
    }
}
