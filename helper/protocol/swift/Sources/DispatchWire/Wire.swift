// The protocol's messages in Swift: what the generated code (Api.swift) calls, the same wire as the Rust side
// (helper/protocol/messages/src/wire.rs, README "Wire"): a bounded cursor, the scalar encodings, the readers each owned type
// composes its own from, the dynamic `WireValue`, the writer. Reading never traps on any input: anything malformed is
// nil.

/// Reads from bytes it does not own: valid while they are.
public struct WireCursor {
    /// Nested messages, structs and unions deeper than this below a container are malformed.
    public static let depth = 32
    /// Lists and maps of a `value` deeper than this are malformed.
    public static let valueDepth = 64
    /// The most values (list items, a dynamic value's entries) one decode builds, over every cursor below its root
    /// (Rust wire::VALUES): bytes bound them only at one per byte, each tens of bytes or more in memory. Upstream's
    /// (2dc162c9 HelperBinary.nodes): real replies stay far below it (the largest recorded about 14,000 values).
    public static let values = 1 << 20
    @usableFromInline static let radix = 1 << (Int.bitWidth - depth.leadingZeroBitCount)

    @usableFromInline let base: UnsafeRawBufferPointer
    @usableFromInline var position = 0
    @usableFromInline var depth = 0
    /// Values this decode may still build, handed back by every cursor below it (`window`).
    @usableFromInline var budget = WireCursor.values

    @inlinable public init(_ base: UnsafeRawBufferPointer) {
        self.base = base
    }

    @inlinable public var more: Bool { position < base.count }
    @inlinable public var left: Int { base.count - position }

    @inlinable public mutating func take(_ n: Int) -> UnsafeRawBufferPointer? {
        guard n >= 0, n <= left else { return nil }
        defer { position += n }
        return UnsafeRawBufferPointer(rebasing: base[position..<position + n])
    }

    /// Everything not read yet.
    @inlinable public mutating func rest() -> UnsafeRawBufferPointer {
        take(left)!
    }

    @inlinable public mutating func byte() -> UInt8? {
        guard position < base.count else { return nil }
        defer { position += 1 }
        return base[position]
    }

    /// The protocol's varint: a byte below 128 is the value; else the byte is 1, the count n of bytes that follow (3
    /// bits: 1 to 8) and the value's top 4 bits, then the value's low 8n bits little endian. Only the shortest form reads.
    @inlinable public mutating func varint() -> UInt64? {
        guard position < base.count else { return nil }
        let first = base[position]
        if first < 0x80 {
            position += 1
            return UInt64(first)
        }
        let n = Int(first >> 4 & 7) + 1
        guard n < left else { return nil }
        var low: UInt64
        if left >= 9 {
            // fast-path: one unaligned load, masked to the n bytes
            low = UInt64(littleEndian: base.loadUnaligned(fromByteOffset: position + 1, as: UInt64.self))
            if n < 8 { low &= (1 << (8 * UInt64(n))) - 1 }
        } else {
            low = 0
            for i in stride(from: n, to: 0, by: -1) { low = low << 8 | UInt64(base[position + i]) }
        }
        let top = UInt64(first & 0x0f)
        if n == 8 && top != 0 { return nil }
        let value = n == 8 ? low : top << (8 * UInt64(n)) | low
        // The largest value the form one byte shorter holds: a value at or below it is not the shortest form.
        let shorter: UInt64 = n == 1 ? 0x7f : (1 << (4 + 8 * UInt64(n - 1))) - 1
        guard value > shorter else { return nil }
        position += 1 + n
        return value
    }

    /// An unsigned integer no larger than `max` (the field's type).
    @inlinable public mutating func unsigned(_ max: UInt64) -> UInt64? {
        guard let v = varint(), v <= max else { return nil }
        return v
    }

    /// A zigzagged signed integer within [min, max].
    @inlinable public mutating func signed(_ min: Int64, _ max: Int64) -> Int64? {
        guard let raw = varint() else { return nil }
        let v = Int64(bitPattern: raw >> 1) ^ -Int64(bitPattern: raw & 1)
        return v >= min && v <= max ? v : nil
    }

    @inlinable public mutating func fixed64() -> UInt64? {
        guard let b = take(8) else { return nil }
        return UInt64(littleEndian: b.loadUnaligned(as: UInt64.self))
    }

    @inlinable public mutating func fixed32() -> UInt32? {
        guard let b = take(4) else { return nil }
        return UInt32(littleEndian: b.loadUnaligned(as: UInt32.self))
    }

    @inlinable public mutating func fixed16() -> UInt16? {
        guard let b = take(2) else { return nil }
        return UInt16(littleEndian: b.loadUnaligned(as: UInt16.self))
    }

    @inlinable public mutating func float() -> Double? {
        fixed64().map(Double.init(bitPattern:))
    }

    @inlinable public mutating func boolean() -> Bool? {
        switch byte() {
        case 0?: false
        case 1?: true
        default: nil
        }
    }

    /// A length or count: at most the bytes left (each item takes at least one).
    @inlinable public mutating func count() -> Int? {
        guard let n = varint(), n <= UInt64(left) else { return nil }
        return Int(n)
    }

    /// A count of values (a list's items, a dynamic value's entries), taken from the budget at once: one past what is
    /// left never reads (nor is anything reserved for it).
    @inlinable public mutating func items() -> Int? {
        guard let n = count(), n <= budget else { return nil }
        budget -= n
        return n
    }

    @inlinable public mutating func bytes() -> UnsafeRawBufferPointer? {
        guard let n = count() else { return nil }
        return take(n)
    }

    @inlinable mutating func bounded(_ max:UInt64)->UnsafeRawBufferPointer? {
        guard let n=count(),UInt64(n)<=max else { return nil }
        return take(n)
    }

    /// Checked UTF-8 text, at most `max` bytes.
    @inlinable public mutating func text(_ max: UInt64 = .max) -> String? {
        guard let b = bounded(max), wireValid(b) else { return nil }
        return String(decoding: b, as: UTF8.self)
    }

    /// Bytes, at most `max`.
    @inlinable public mutating func data(_ max: UInt64 = .max) -> [UInt8]? {
        bounded(max).map { Array($0) }
    }

    /// An optional: its presence byte, then `read` when present.
    @inlinable public mutating func option<T>(_ read: (inout WireCursor) -> T?) -> T?? {
        switch byte() {
        case 0?: return .some(.none)
        case 1?: return read(&self).map { .some($0) }
        default: return .none
        }
    }

    /// A list: its count, then that many `read`.
    @inlinable public mutating func list<T>(_ read: (inout WireCursor) -> T?) -> [T]? {
        guard let count = items() else { return nil }
        // Grown as read: a count is bounded by the bytes left, not by what its elements take in memory.
        var out: [T] = []
        for _ in 0..<count {
            guard let v = read(&self) else { return nil }
            out.append(v)
        }
        return out
    }

    /// A list of structs: its count, the element size, then the rows, each `read` over exactly its size (a field
    /// appended since widens it: what `read` leaves is skipped).
    @inlinable public mutating func structs<T>(_ read: (inout WireCursor) -> T?) -> [T]? {
        // count * size <= left (a count of 0 holds no element, whatever its size)
        guard let count = items(), let size = varint().flatMap(Int.init(exactly:)), size > 0 || count == 0,
              case (let n, false) = count.multipliedReportingOverflow(by: size), let data = take(n) else { return nil }
        var out: [T] = []
        for at in 0..<count {
            guard let v = window(UnsafeRawBufferPointer(rebasing: data[at * size..<(at + 1) * size]), read) else { return nil }
            out.append(v)
        }
        return out
    }

    /// `read` over a container's bytes (as a container holds a value).
    @inlinable public static func decode<T>(_ bytes: UnsafeRawBufferPointer, _ read: (inout WireCursor) -> T?) -> T? {
        var c = WireCursor(bytes)
        return read(&c)
    }

    /// A length, then `read` over exactly those bytes one level deeper; what it leaves (a newer writer's fields) is
    /// skipped.
    @inlinable public mutating func nested<T>(_ read: (inout WireCursor) -> T?) -> T? {
        guard let data = bytes() else { return nil }
        return window(data, read)
    }

    /// Reads a trailing field when bytes remain; returns false on malformed input.
    @inlinable public mutating func field<T: WireElement>(_ slot: inout T) -> Bool {
        guard more else { return true }
        guard let v = T.element(&self) else { return false }
        slot = v
        return true
    }

    /// Reads a trailing field with a custom reader when bytes remain; returns false on malformed input.
    @inlinable public mutating func field<T>(_ slot: inout T, _ read: (inout WireCursor) -> T?) -> Bool {
        guard more else { return true }
        guard let v = read(&self) else { return false }
        slot = v
        return true
    }

    @inlinable mutating func window<T>(_ data: UnsafeRawBufferPointer, _ read: (inout WireCursor) -> T?) -> T? {
        guard depth % WireCursor.radix < WireCursor.depth else { return nil }
        var sub = WireCursor(data)
        sub.depth = depth + 1
        sub.budget = budget
        defer { budget = sub.budget }
        return read(&sub)
    }
}

/// UTF-8 as Unicode defines it well formed (Table 3-7), as Rust's `str::from_utf8` takes it.
@inlinable public func wireValid(_ s: UnsafeRawBufferPointer) -> Bool {
    var i = 0
    let n = s.count
    while i < n {
        let b = s[i]
        if b < 0x80 { i += 1; continue }
        let (count, low, high): (Int, UInt8, UInt8) = switch b {
        case 0xc2...0xdf: (1, 0x80, 0xbf)
        case 0xe0: (2, 0xa0, 0xbf)
        case 0xed: (2, 0x80, 0x9f)
        case 0xe1...0xef: (2, 0x80, 0xbf)
        case 0xf0: (3, 0x90, 0xbf)
        case 0xf1...0xf3: (3, 0x80, 0xbf)
        case 0xf4: (3, 0x80, 0x8f)
        default: (0, 0, 0)
        }
        guard count > 0, i + count < n, (low...high).contains(s[i + 1]) else { return false }
        for k in stride(from: 2, through: count, by: 1) where !(0x80...0xbf).contains(s[i + k]) { return false }
        i += count + 1
    }
    return true
}

/// A type read where a message holds it (its nested form); `body` is its form inside a bytes container or a union (no
/// length of its own for messages, structs and unions).
public protocol WireElement {
    /// Bytes of each element in a list, for structs (a list of structs carries the element size once).
    static var fixed: Int? { get }
    static func element(_ c: inout WireCursor) -> Self?
    static func body(_ c: inout WireCursor) -> Self?
}

extension WireElement {
    @inlinable public static var fixed: Int? { nil }
    @inlinable public static func body(_ c: inout WireCursor) -> Self? { element(&c) }

    /// A value of this type as a container holds it.
    @inlinable public static func decode(_ bytes: UnsafeRawBufferPointer) -> Self? {
        WireCursor.decode(bytes, body)
    }

    @inlinable public static func decode(_ bytes: [UInt8]) -> Self? {
        bytes.withUnsafeBytes { decode($0) }
    }
}

/// A message or struct whose nested wire form is length-prefixed around `body`.
public protocol WireNested: WireElement {
    static func body(_ c: inout WireCursor) -> Self?
}

extension WireNested {
    @inlinable public static func element(_ c: inout WireCursor) -> Self? {
        c.nested(body)
    }
}

/// A fixed-size struct: carries its packed element byte width.
public protocol WireStruct: WireNested {
    static var size: Int { get }
}

extension WireStruct {
    @inlinable public static var fixed: Int? { size }
}

/// An open 1-byte enum stored in `UInt16`.
public protocol WireEnumU8: RawRepresentable, WireElement, WireWritable where RawValue == UInt16 {
    init(rawValue: UInt16)
}

extension WireEnumU8 {
    @inlinable public func write(_ w: inout WireWriter) {
        w.out.append(UInt8(truncatingIfNeeded: rawValue))
    }

    @inlinable public static func element(_ c: inout WireCursor) -> Self? {
        c.byte().map { Self(rawValue: UInt16($0)) }
    }
}

/// An open 2-byte varint enum stored in `UInt16`.
public protocol WireEnumU16: RawRepresentable, WireElement, WireWritable where RawValue == UInt16 {
    init(rawValue: UInt16)
}

extension WireEnumU16 {
    @inlinable public func write(_ w: inout WireWriter) {
        w.varint(UInt64(rawValue))
    }

    @inlinable public static func element(_ c: inout WireCursor) -> Self? {
        c.unsigned(0xffff).map { Self(rawValue: UInt16($0)) }
    }
}

/// A bit-flag set encoded as a varint of `bits`.
public protocol WireFlags: WireElement, WireWritable {
    var bits: UInt64 { get }
    init(bits: UInt64)
}

extension WireFlags {
    @inlinable public func write(_ w: inout WireWriter) {
        w.varint(bits)
    }

    @inlinable public static func element(_ c: inout WireCursor) -> Self? {
        c.varint().map { Self(bits: $0) }
    }
}

extension UInt8: WireElement {
    @inlinable public static func element(_ c: inout WireCursor) -> UInt8? { c.unsigned(UInt64(UInt8.max)).map { UInt8($0) } }
}
extension UInt16: WireElement {
    @inlinable public static func element(_ c: inout WireCursor) -> UInt16? { c.unsigned(UInt64(UInt16.max)).map { UInt16($0) } }
}
extension UInt32: WireElement {
    @inlinable public static func element(_ c: inout WireCursor) -> UInt32? { c.unsigned(UInt64(UInt32.max)).map { UInt32($0) } }
}
extension UInt64: WireElement {
    @inlinable public static func element(_ c: inout WireCursor) -> UInt64? { c.varint() }
}
extension Int32: WireElement {
    @inlinable public static func element(_ c: inout WireCursor) -> Int32? { c.signed(Int64(Int32.min), Int64(Int32.max)).map { Int32($0) } }
}
extension Int64: WireElement {
    @inlinable public static func element(_ c: inout WireCursor) -> Int64? { c.signed(Int64.min, Int64.max) }
}
extension Double: WireElement {
    @inlinable public static func element(_ c: inout WireCursor) -> Double? { c.float() }
}
extension Bool: WireElement {
    @inlinable public static func element(_ c: inout WireCursor) -> Bool? { c.boolean() }
}

/// A dynamic tree: the helper's genuinely open fields.
public indirect enum WireValue: Hashable, Sendable, WireElement {
    case null
    case bool(Bool)
    case unsigned(UInt64)
    /// Below zero.
    case negative(Int64)
    case float(Double)
    case string(String)
    case bytes([UInt8])
    case list([WireValue])
    case map([WireEntry])

    public static func element(_ c: inout WireCursor) -> WireValue? { walk(&c, 0) }

    /// Reads a value's encoding (tag, then what it holds).
    static func walk(_ c: inout WireCursor, _ depth: Int) -> WireValue? {
        func inner(_ c: inout WireCursor) -> WireValue? { depth < WireCursor.valueDepth ? walk(&c, depth + 1) : nil }
        switch c.byte() {
        case 0?: return .null
        case 1?: return .bool(false)
        case 2?: return .bool(true)
        case 3?: return c.varint().map(WireValue.unsigned)
        case 4?:
            guard let raw = c.varint() else { return nil }
            let v = Int64(bitPattern: raw >> 1) ^ -Int64(bitPattern: raw & 1)
            return v < 0 ? .negative(v) : nil
        case 5?: return c.float().map(WireValue.float)
        case 6?: return c.text().map(WireValue.string)
        case 7?: return c.data().map(WireValue.bytes)
        case 8?:
            guard let n = c.items() else { return nil }
            var items: [WireValue] = []
            for _ in 0..<n {
                guard let v = inner(&c) else { return nil }
                items.append(v)
            }
            return .list(items)
        case 9?:
            guard let n = c.items() else { return nil }
            var entries: [WireEntry] = []
            for _ in 0..<n {
                guard let key = c.text(), let v = inner(&c) else { return nil }
                entries.append(WireEntry(key: key, value: v))
            }
            return .map(entries)
        default: return nil
        }
    }

    public func write(_ w: inout WireWriter) {
        switch self {
        case .null: w.out.append(0)
        case .bool(let b): w.out.append(b ? 2 : 1)
        case .unsigned(let n): w.out.append(3); w.varint(n)
        case .negative(let n): w.out.append(4); w.signed(n)
        case .float(let f): w.out.append(5); w.float(f)
        case .string(let s): w.out.append(6); w.text(s)
        case .bytes(let b): w.out.append(7); w.bytes(b)
        case .list(let items):
            w.out.append(8)
            w.varint(UInt64(items.count))
            for v in items { v.write(&w) }
        case .map(let entries):
            w.out.append(9)
            w.varint(UInt64(entries.count))
            for e in entries {
                w.text(e.key)
                e.value.write(&w)
            }
        }
    }
}

public struct WireEntry: Hashable, Sendable {
    public var key: String
    public var value: WireValue

    public init(key: String, value: WireValue) {
        (self.key, self.value) = (key, value)
    }
}

/// Builds bytes field by field.
public struct WireWriter {
    public var out: [UInt8]

    @inlinable public init(_ out: [UInt8] = []) {
        self.out = out
    }

    /// The shortest form of `value` (WireCursor.varint).
    @inlinable public mutating func varint(_ value: UInt64) {
        guard value >= 0x80 else { return out.append(UInt8(value)) }
        let bits = 64 - value.leadingZeroBitCount
        let n = min(max((max(bits - 4, 0) + 7) / 8, 1), 8)
        let top = n == 8 ? 0 : UInt8(truncatingIfNeeded: value >> (8 * UInt64(n))) & 0x0f
        out.append(0x80 | UInt8(n - 1) << 4 | top)
        withUnsafeBytes(of: value.littleEndian) { out.append(contentsOf: $0.prefix(n)) }
    }

    @inlinable public mutating func signed(_ value: Int64) {
        varint(UInt64(bitPattern: value << 1 ^ value >> 63))
    }

    @inlinable public mutating func float(_ value: Double) {
        fixed64(value.bitPattern)
    }

    @inlinable public mutating func boolean(_ value: Bool) {
        out.append(value ? 1 : 0)
    }

    @inlinable public mutating func bytes(_ value: [UInt8]) {
        varint(UInt64(value.count))
        out.append(contentsOf: value)
    }

    @inlinable public mutating func text(_ value: String) {
        varint(UInt64(value.utf8.count))
        out.append(contentsOf: value.utf8)
    }

    @inlinable public mutating func fixed16(_ value: UInt16) {
        withUnsafeBytes(of: value.littleEndian) { out.append(contentsOf: $0) }
    }

    @inlinable public mutating func fixed32(_ value: UInt32) {
        withUnsafeBytes(of: value.littleEndian) { out.append(contentsOf: $0) }
    }

    @inlinable public mutating func fixed64(_ value: UInt64) {
        withUnsafeBytes(of: value.littleEndian) { out.append(contentsOf: $0) }
    }

    /// What `put` writes, after its length (one byte reserved: one byte below 128, widened when needed).
    @inlinable public mutating func sized(_ put: (inout WireWriter) -> Void) {
        let at = out.count
        out.append(0)
        put(&self)
        let size = out.count - at - 1
        guard size >= 0x80 else { return out[at] = UInt8(size) }
        var prefix = WireWriter()
        prefix.varint(UInt64(size))
        out.replaceSubrange(at..<at + 1, with: prefix.out)
    }

    @inlinable public mutating func optional<T>(_ value: T?, _ put: (inout WireWriter, T) -> Void) {
        guard let value else { return out.append(0) }
        out.append(1)
        put(&self, value)
    }

    @inlinable public mutating func list<T>(_ items: [T], _ put: (inout WireWriter, T) -> Void) {
        varint(UInt64(items.count))
        for item in items { put(&self, item) }
    }

    /// A list of structs: the count, the element size, the elements packed.
    @inlinable public mutating func structs<T>(_ items: [T], _ size: Int, _ put: (inout WireWriter, T) -> Void) {
        varint(UInt64(items.count))
        varint(UInt64(size))
        for item in items { put(&self, item) }
    }
}

/// A type that writes itself as a container holds it (every generated owned type).
public protocol WireWritable {
    func write(_ w: inout WireWriter)
}

extension WireWritable {
    /// Its bytes alone.
    @inlinable public func encoded() -> [UInt8] {
        WireWriter.encode { self.write(&$0) }
    }
}

extension WireWriter {
    /// A value as a container holds it, encoded alone.
    @inlinable public static func encode(_ put: (inout WireWriter) -> Void) -> [UInt8] {
        var w = WireWriter()
        put(&w)
        return w.out
    }
}
