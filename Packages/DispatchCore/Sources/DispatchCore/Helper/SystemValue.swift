import Foundation
import DispatchWire

/// A value of the app's own I/O (a System operation's input, output or error, a value it made) as captures hold it:
/// the generated `Api.SystemValue`, its tree's nodes in preorder, bytes as bytes. Codable values map onto the tree with
/// nothing between: Data is bytes, a non-negative integer unsigned, a URL its absolute string; map entries by key.
public indirect enum SystemValue: Equatable, Sendable {
    case null
    case bool(Bool)
    case unsigned(UInt64)
    case signed(Int64)
    case real(Double)
    case string(String)
    case bytes(Data)
    case list([SystemValue])
    case map([String: SystemValue])

    public static func of(_ item: some Encodable) throws -> SystemValue {
        let slot = Slot()
        try slot.put(item, [])
        return slot.resolved
    }

    public func decoded<T: Decodable>(_ type: T.Type) throws -> T { try Reading(value: self, codingPath: []).read(type) }

    public var wire: Api.SystemValue {
        var nodes: [Api.SystemNode] = []
        func add(_ value: SystemValue) {
            switch value {
            case .null: nodes.append(.init(kind: .null))
            case .bool(let v): nodes.append(.init(kind: .bool, number: v ? 1 : 0))
            case .unsigned(let v): nodes.append(.init(kind: .unsigned, number: v))
            case .signed(let v): nodes.append(.init(kind: .signed, signed: v))
            case .real(let v): nodes.append(.init(kind: .real, real: v))
            case .string(let v): nodes.append(.init(kind: .string, text: v))
            case .bytes(let v): nodes.append(.init(kind: .bytes, data: [UInt8](v)))
            case .list(let items):
                nodes.append(.init(kind: .list, number: UInt64(items.count)))
                items.forEach(add)
            case .map(let entries):
                nodes.append(.init(kind: .map, number: UInt64(entries.count)))
                for key in entries.keys.sorted() { add(.string(key)); add(entries[key]!) }
            }
        }
        add(self)
        return .init(nodes: nodes)
    }

    public init(_ wire: Api.SystemValue) throws {
        var at = 0
        func next() throws -> SystemValue {
            guard at < wire.nodes.count else { throw DecodingError.dataCorrupted(.init(codingPath: [], debugDescription: "A value ended early")) }
            let node = wire.nodes[at]
            at += 1
            switch node.kind {
            case .null: return .null
            case .bool: return .bool(node.number == 1)
            case .unsigned: return .unsigned(node.number ?? 0)
            case .signed: return .signed(node.signed ?? 0)
            case .real: return .real(node.real ?? 0)
            case .string: return .string(node.text ?? "")
            case .bytes: return .bytes(Data(node.data ?? []))
            case .list: return .list(try (0..<(node.number ?? 0)).map { _ in try next() })
            case .map:
                var entries: [String: SystemValue] = [:]
                for _ in 0..<(node.number ?? 0) {
                    guard case .string(let key) = try next() else { throw DecodingError.dataCorrupted(.init(codingPath: [], debugDescription: "A map key that is no string")) }
                    entries[key] = try next()
                }
                return .map(entries)
            default: throw DecodingError.dataCorrupted(.init(codingPath: [], debugDescription: "A node kind this version does not know"))
            }
        }
        self = try next()
        guard at == wire.nodes.count else { throw DecodingError.dataCorrupted(.init(codingPath: [], debugDescription: "A value with nodes past its end")) }
    }
}

private final class Slot {
    var value: SystemValue = .null
    var fields: [String: Slot]?
    var items: [Slot]?
    var resolved: SystemValue {
        if let fields { return .map(fields.mapValues(\.resolved)) }
        if let items { return .list(items.map(\.resolved)) }
        return value
    }
    func put<T: Encodable>(_ item: T, _ path: [any CodingKey]) throws {
        func integer<I: BinaryInteger>(_ value: I) -> SystemValue { value >= 0 ? .unsigned(UInt64(value)) : .signed(Int64(value)) }
        func real(_ value: Double) throws -> SystemValue {
            guard value.isFinite else { throw EncodingError.invalidValue(value, .init(codingPath: path, debugDescription: "Non-finite number")) }
            return .real(value)
        }
        switch item {
        case let item as Data: value = .bytes(item)
        case let item as Bool: value = .bool(item)
        case let item as String: value = .string(item)
        case let item as URL: value = .string(item.absoluteString)
        case let item as Int: value = integer(item)
        case let item as Int8: value = integer(item)
        case let item as Int16: value = integer(item)
        case let item as Int32: value = integer(item)
        case let item as Int64: value = integer(item)
        case let item as UInt: value = integer(item)
        case let item as UInt8: value = integer(item)
        case let item as UInt16: value = integer(item)
        case let item as UInt32: value = integer(item)
        case let item as UInt64: value = integer(item)
        case let item as Double: value = try real(item)
        case let item as Float: value = try real(Double(item))
        default: try item.encode(to: Writing(slot: self, codingPath: path))
        }
    }
    func child(_ key: String) -> Slot {
        let slot = Slot()
        fields = fields ?? [:]
        fields![key] = slot
        return slot
    }
    func append() -> Slot {
        let slot = Slot()
        items = items ?? []
        items!.append(slot)
        return slot
    }
}

private struct Writing: Encoder {
    let slot: Slot
    let codingPath: [any CodingKey]
    var userInfo: [CodingUserInfoKey: Any] { [:] }
    func container<Key: CodingKey>(keyedBy type: Key.Type) -> KeyedEncodingContainer<Key> {
        slot.fields = slot.fields ?? [:]
        return KeyedEncodingContainer(Keyed(slot: slot, codingPath: codingPath))
    }
    func unkeyedContainer() -> any UnkeyedEncodingContainer {
        slot.items = slot.items ?? []
        return Unkeyed(slot: slot, codingPath: codingPath)
    }
    func singleValueContainer() -> any SingleValueEncodingContainer { Single(slot: slot, codingPath: codingPath) }

    struct Keyed<Key: CodingKey>: KeyedEncodingContainerProtocol {
        let slot: Slot
        let codingPath: [any CodingKey]
        mutating func encodeNil(forKey key: Key) throws { slot.child(key.stringValue).value = .null }
        mutating func encode<T: Encodable>(_ value: T, forKey key: Key) throws { try slot.child(key.stringValue).put(value, codingPath + [key]) }
        mutating func nestedContainer<N: CodingKey>(keyedBy type: N.Type, forKey key: Key) -> KeyedEncodingContainer<N> {
            Writing(slot: slot.child(key.stringValue), codingPath: codingPath + [key]).container(keyedBy: type)
        }
        mutating func nestedUnkeyedContainer(forKey key: Key) -> any UnkeyedEncodingContainer {
            Writing(slot: slot.child(key.stringValue), codingPath: codingPath + [key]).unkeyedContainer()
        }
        mutating func superEncoder() -> any Encoder { Writing(slot: slot.child("super"), codingPath: codingPath) }
        mutating func superEncoder(forKey key: Key) -> any Encoder { Writing(slot: slot.child(key.stringValue), codingPath: codingPath + [key]) }
    }
    struct Unkeyed: UnkeyedEncodingContainer {
        let slot: Slot
        let codingPath: [any CodingKey]
        var count: Int { slot.items?.count ?? 0 }
        mutating func encodeNil() throws { slot.append().value = .null }
        mutating func encode<T: Encodable>(_ value: T) throws { try slot.append().put(value, codingPath) }
        mutating func nestedContainer<N: CodingKey>(keyedBy type: N.Type) -> KeyedEncodingContainer<N> {
            Writing(slot: slot.append(), codingPath: codingPath).container(keyedBy: type)
        }
        mutating func nestedUnkeyedContainer() -> any UnkeyedEncodingContainer { Writing(slot: slot.append(), codingPath: codingPath).unkeyedContainer() }
        mutating func superEncoder() -> any Encoder { Writing(slot: slot.append(), codingPath: codingPath) }
    }
    struct Single: SingleValueEncodingContainer {
        let slot: Slot
        let codingPath: [any CodingKey]
        mutating func encodeNil() throws { slot.value = .null }
        mutating func encode<T: Encodable>(_ value: T) throws { try slot.put(value, codingPath) }
    }
}

private struct Reading: Decoder {
    let value: SystemValue
    let codingPath: [any CodingKey]
    var userInfo: [CodingUserInfoKey: Any] { [:] }
    func mismatch<T>(_ type: T.Type) -> DecodingError { .typeMismatch(type, .init(codingPath: codingPath, debugDescription: "Found \(value)")) }
    func read<T: Decodable>(_ type: T.Type) throws -> T {
        func integer<I: FixedWidthInteger>(_ type: I.Type) throws -> I {
            switch value {
            case .unsigned(let value): if let result = I(exactly: value) { return result }
            case .signed(let value): if let result = I(exactly: value) { return result }
            case .real(let value): if let result = I(exactly: value) { return result }
            default: break
            }
            throw mismatch(type)
        }
        func real() throws -> Double {
            switch value {
            case .real(let value): return value
            case .unsigned(let value): return Double(value)
            case .signed(let value): return Double(value)
            default: throw mismatch(type)
            }
        }
        switch type {
        case is Data.Type: if case .bytes(let value) = value { return value as! T }
        case is Bool.Type: if case .bool(let value) = value { return value as! T }
        case is String.Type: if case .string(let value) = value { return value as! T }
        case is URL.Type: if case .string(let text) = value, let url = URL(string: text) { return url as! T }
        case is Int.Type: return try integer(Int.self) as! T
        case is Int8.Type: return try integer(Int8.self) as! T
        case is Int16.Type: return try integer(Int16.self) as! T
        case is Int32.Type: return try integer(Int32.self) as! T
        case is Int64.Type: return try integer(Int64.self) as! T
        case is UInt.Type: return try integer(UInt.self) as! T
        case is UInt8.Type: return try integer(UInt8.self) as! T
        case is UInt16.Type: return try integer(UInt16.self) as! T
        case is UInt32.Type: return try integer(UInt32.self) as! T
        case is UInt64.Type: return try integer(UInt64.self) as! T
        case is Double.Type: return try real() as! T
        case is Float.Type: return Float(try real()) as! T
        default: return try T(from: self)
        }
        throw mismatch(type)
    }
    func container<Key: CodingKey>(keyedBy type: Key.Type) throws -> KeyedDecodingContainer<Key> {
        guard case .map(let fields) = value else { throw mismatch([String: SystemValue].self) }
        return KeyedDecodingContainer(Keyed(fields: fields, codingPath: codingPath))
    }
    func unkeyedContainer() throws -> any UnkeyedDecodingContainer {
        guard case .list(let items) = value else { throw mismatch([SystemValue].self) }
        return Unkeyed(items: items, codingPath: codingPath)
    }
    func singleValueContainer() throws -> any SingleValueDecodingContainer { Single(reading: self) }

    struct Keyed<Key: CodingKey>: KeyedDecodingContainerProtocol {
        let fields: [String: SystemValue]
        let codingPath: [any CodingKey]
        var allKeys: [Key] { fields.keys.compactMap { Key(stringValue: $0) } }
        func contains(_ key: Key) -> Bool { fields[key.stringValue] != nil }
        func reading(_ key: Key) throws -> Reading {
            guard let value = fields[key.stringValue] else { throw DecodingError.keyNotFound(key, .init(codingPath: codingPath, debugDescription: "Missing key")) }
            return Reading(value: value, codingPath: codingPath + [key])
        }
        func decodeNil(forKey key: Key) throws -> Bool { try reading(key).value == .null }
        func decode<T: Decodable>(_ type: T.Type, forKey key: Key) throws -> T { try reading(key).read(type) }
        func nestedContainer<N: CodingKey>(keyedBy type: N.Type, forKey key: Key) throws -> KeyedDecodingContainer<N> { try reading(key).container(keyedBy: type) }
        func nestedUnkeyedContainer(forKey key: Key) throws -> any UnkeyedDecodingContainer { try reading(key).unkeyedContainer() }
        func superDecoder() throws -> any Decoder { Reading(value: fields["super"] ?? .null, codingPath: codingPath) }
        func superDecoder(forKey key: Key) throws -> any Decoder { try reading(key) }
    }
    struct Unkeyed: UnkeyedDecodingContainer {
        let items: [SystemValue]
        let codingPath: [any CodingKey]
        var currentIndex = 0
        var count: Int? { items.count }
        var isAtEnd: Bool { currentIndex >= items.count }
        mutating func next() throws -> Reading {
            guard !isAtEnd else { throw DecodingError.valueNotFound(SystemValue.self, .init(codingPath: codingPath, debugDescription: "No more items")) }
            defer { currentIndex += 1 }
            return Reading(value: items[currentIndex], codingPath: codingPath)
        }
        mutating func decodeNil() throws -> Bool {
            guard !isAtEnd, items[currentIndex] == .null else { return false }
            currentIndex += 1
            return true
        }
        mutating func decode<T: Decodable>(_ type: T.Type) throws -> T { try next().read(type) }
        mutating func nestedContainer<N: CodingKey>(keyedBy type: N.Type) throws -> KeyedDecodingContainer<N> { try next().container(keyedBy: type) }
        mutating func nestedUnkeyedContainer() throws -> any UnkeyedDecodingContainer { try next().unkeyedContainer() }
        mutating func superDecoder() throws -> any Decoder { try next() }
    }
    struct Single: SingleValueDecodingContainer {
        let reading: Reading
        var codingPath: [any CodingKey] { reading.codingPath }
        func decodeNil() -> Bool { reading.value == .null }
        func decode<T: Decodable>(_ type: T.Type) throws -> T { try reading.read(type) }
    }
}
