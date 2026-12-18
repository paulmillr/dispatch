import Foundation

/// The shared parsing boundary for agent text. A client must explicitly opt in to any non-web link route.
public enum ChatMarkdownPolicy {
    public static func isWebLink(_ url: URL) -> Bool {
        ["http", "https"].contains(url.scheme?.lowercased()) && url.host != nil
            && url.user == nil && url.password == nil
    }

    public static func inline(_ text: String, allowingAdditionalLink: ((URL) -> Bool)? = nil) -> AttributedString {
        let visible = TextRendering.visible(text)
        #if canImport(Darwin)
        var value = (try? AttributedString(markdown: visible,
            options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))) ?? AttributedString(visible)
        #else
        var value = AttributedString(visible)
        #endif
        let unsafe = value.runs.compactMap { run -> Range<AttributedString.Index>? in
            guard let url = run.link else { return nil }
            return isWebLink(url) || allowingAdditionalLink?(url) == true ? nil : run.range
        }
        for range in unsafe { value[range].link = nil }
        return value
    }
}

/// Whole-cache eviction keeps streamed revisions from accumulating. Oversized sources are rendered without retention.
public struct ChatTextCache<Key: Hashable, Value> {
    public struct Limit: Sendable {
        public let count: Int
        public let bytes: Int

        public init(count: Int, bytes: Int) {
            self.count = count
            self.bytes = bytes
        }
    }
    public let limit: Limit
    private var values: [Key: Value] = [:]
    public init(limit: Limit) { self.limit = limit }
    public var count: Int { values.count }
    public subscript(key: Key) -> Value? { values[key] }

    public mutating func insert(_ value: Value, for key: Key, source: String) {
        guard source.utf8.count <= limit.bytes else { return }
        if values[key] == nil, values.count >= limit.count { values.removeAll(keepingCapacity: true) }
        values[key] = value
    }
}

public enum ChatMarkdownCacheBounds {
    public static let document = (count: 128, bytes: 64 * 1024)
    public static let inline = (count: 1024, bytes: 8 * 1024)
}
