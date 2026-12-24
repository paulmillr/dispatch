// What the Swift side checks on its own (no Rust needed): the runtime's rules at their edges. The link against a Rust
// host is its `link` test.

import DispatchWire
import XCTest

/// splitmix64.
struct Random {
    var state: UInt64

    mutating func next() -> UInt64 {
        state &+= 0x9e37_79b9_7f4a_7c15
        var z = state
        z = (z ^ (z >> 30)) &* 0xbf58_476d_1ce4_e5b9
        z = (z ^ (z >> 27)) &* 0x94d0_49bb_1331_11eb
        return z ^ (z >> 31)
    }

    mutating func below(_ n: Int) -> Int { n == 0 ? 0 : Int(next() % UInt64(n)) }
}

func varint(_ bytes: [UInt8]) -> UInt64? {
    bytes.withUnsafeBytes { p in
        var c = WireCursor(p)
        return c.varint()
    }
}

final class WireTests: XCTestCase {
    /// Every value one decode builds counts against one budget, shared by every cursor below its root (upstream 2dc162c9
    /// testRemoteHelperCannotMakeTheAppBuildMoreValuesThanTheBudget; Rust wire.test.rs `budget`): a value per byte (lists
    /// of `false`) as many as it reads (the root is not counted); past it, in one list, in two nested containers that
    /// each fit alone, or as a dynamic value, nothing does.
    func testBudget() {
        let n = WireCursor.values
        func falses(_ n: Int) -> [UInt8] { WireWriter.encode { w in w.list([Bool](repeating: false, count: n)) { w, v in w.boolean(v) } } }
        func read<T>(_ bytes: [UInt8], _ read: (inout WireCursor) -> T?) -> T? { bytes.withUnsafeBytes { WireCursor.decode($0, read) } }
        XCTAssertTrue(read(falses(n)) { c in c.list { c in c.boolean() } } == [Bool](repeating: false, count: n), "the whole budget")
        XCTAssertTrue(read(falses(n + 1)) { c in c.list { c in c.boolean() } } == nil, "one list past the budget")
        let two = WireWriter.encode { w in w.list([falses(n / 2), falses(n / 2)]) { w, v in w.bytes(v) } }
        XCTAssertTrue(read(two) { c in c.list { c in c.nested { c in c.list { c in c.boolean() } } } } == nil, "two nested halves")
        let value = WireWriter.encode { w in WireValue.list([WireValue](repeating: .bool(false), count: n + 1)).write(&w) }
        XCTAssertTrue(read(value) { c in WireValue.element(&c) } == nil, "a dynamic list past the budget")
    }

    func testLimited() {
        for n in [0,1,2,3] {
            let text=String(repeating:"é",count:n)
            let bytes=WireWriter.encode { w in w.list([Optional(text),nil]) { w,v in w.optional(v) { w,v in w.text(v) } } }
            let actual:[String?]?=bytes.withUnsafeBytes { WireCursor.decode($0) { c in c.list { c in c.option { c in c.text(4) } } } }
            XCTAssertEqual(actual,n<=2 ? [text,nil] : nil)
            let data=WireWriter.encode { $0.bytes([UInt8](repeating:0,count:n)) }
            let read:([UInt8])->[UInt8]?={ data in data.withUnsafeBytes { WireCursor.decode($0) { c in c.data(2) } } }
            XCTAssertEqual(read(data),n<=2 ? [UInt8](repeating:0,count:n) : nil)
            if n>0 { XCTAssertNil(read(Array(data.dropLast()))) }
        }
    }
    /// Whole-set round trips near the folded lead limit and the u64 universe's end.
    func testRangesBoundaries() {
        let half: UInt64 = 1 << 63
        let fixtures: [(UInt64, [(UInt64, UInt64)])] = [
            (0, []),
            (.max, [(0, .max)]),
            (.max, [(0, 1), (.max - 1, 1)]),
            (.max, [(.max - 1, 1)]),
            (half + 2, [(0, half), (half + 1, 1)]),
            (.max, [(half, .max - half)]),
            (.max, [(0, half)]),
            (.max, [(half - 1, 1)]),
            (.max, [(0, .max - 1)]),
        ]
        for (n, runs) in fixtures {
            let expected = runs.map { WireRun(start: $0.0, length: $0.1) }
            var w = WireWriter()
            w.ranges(expected, n)
            w.out.withUnsafeBytes { bytes in
                var c = WireCursor(bytes)
                XCTAssertEqual(WireRanges.read(&c, n), expected)
                var raw = WireCursor(bytes)
                XCTAssertEqual(raw.bytes().flatMap { WireRanges.decode($0, n) }, expected)
            }
        }
    }
    /// Each segment kind at the end, in either polarity; malformed inputs must refuse without trapping.
    func testRangesSegments() {
        let fixtures: [(UInt64, [UInt64], Bool)] = [
            (.max - 1, [0, 1], true),
            (.max - 1, [0, 2], false),
            (.max, [0, 1], false),
            (.max - 1, [0, 0, 1, 1], false),
            (.max, [0, 0, 1, 1], false),
            (.max - 1, [0, 0, 0, 1, 0], false),
            (.max, [0, 0, 0, 1, 0], false),
        ]
        for polarity in [UInt64(0), 1] {
            for (prefix, suffix, valid) in fixtures {
                var raw = WireWriter()
                for number in [polarity, prefix] + suffix { raw.varint(number) }
                let expected: [WireRun]? = valid ? (polarity == 0 ? [WireRun(start: 0, length: .max)] : []) : nil
                raw.out.withUnsafeBytes { XCTAssertEqual(WireRanges.decode($0, .max), expected) }
                var field = WireWriter()
                field.bytes(raw.out)
                field.out.withUnsafeBytes { bytes in
                    var c = WireCursor(bytes)
                    XCTAssertEqual(WireRanges.read(&c, .max), expected)
                }
            }
        }
    }
    /// Every edge of the varint's forms: the shortest form reads back alone; cut by a byte, or one byte longer, it is
    /// refused.
    func testVarints() {
        var values: [UInt64] = [0, UInt64.max]
        for k in 1..<64 { values += [(1 << k) - 1, 1 << k] }
        for v in values {
            var w = WireWriter()
            w.varint(v)
            let n = w.out.count
            XCTAssertEqual(n, v < 0x80 ? 1 : 1 + min(max((64 - v.leadingZeroBitCount - 4 + 7) / 8, 1), 8), "\(v)")
            XCTAssertEqual(varint(w.out), v)
            XCTAssertNil(varint(Array(w.out.dropLast())), "\(v) cut")
            guard n < 9 else { continue }
            let top = n == 8 ? 0 : UInt8(truncatingIfNeeded: v >> (8 * UInt64(n))) & 0x0f
            let longer = [0x80 | UInt8(n - 1) << 4 | top] + withUnsafeBytes(of: v.littleEndian) { Array($0.prefix(n)) }
            XCTAssertNil(varint(longer), "\(v) longer")
        }
    }
    /// UTF-8 as Unicode's table 3-7 has it, for every sequence of one to three bytes and a sample of four: valid exactly
    /// when Swift's own decoding gives the same bytes back (it repairs ill-formed input); read from a buffer exactly
    /// the text's size, so a check reading past it traps.
    func testText() {
        var r = Random(state: 7)
        var sequences: [[UInt8]] = (0...255).map { [UInt8($0)] }
        for a in 0xc0...0xff { for b in 0...255 { sequences.append([UInt8(a), UInt8(b)]) } }
        for a in 0xe0...0xef { for b in 0x70...0xc0 { for c in [0x00, 0x7f, 0x80, 0xbf, 0xc0] { sequences.append([UInt8(a), UInt8(b), UInt8(c)]) } } }
        for _ in 0..<20000 { sequences.append([0xf0 + UInt8(r.below(8)), UInt8(r.below(256)), UInt8(r.below(256)), UInt8(r.below(256))]) }
        for s in sequences {
            let valid = String(decoding: s, as: UTF8.self).utf8.elementsEqual(s)
            let buffer = UnsafeMutableRawBufferPointer.allocate(byteCount: s.count, alignment: 1)
            defer { buffer.deallocate() }
            buffer.copyBytes(from: s)
            XCTAssertEqual(wireValid(UnsafeRawBufferPointer(buffer)), valid, "\(s)")
        }
    }
}
