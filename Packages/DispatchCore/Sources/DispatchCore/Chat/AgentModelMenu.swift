import Foundation

/// How chat names and represents model choices, on the Mac and the iPhone alike.
public enum AgentModelMenu {
    public struct Choice: Identifiable, Equatable, Sendable {
        public let number: Int
        public let name: String
        public let detail: String
        public let current: Bool
        public let isDefault: Bool
        public var effortValue: String?
        public var id: String { name }

        public init(number: Int, name: String, detail: String, current: Bool, isDefault: Bool, effortValue: String? = nil) {
            self.number = number
            self.name = name
            self.detail = detail
            self.current = current
            self.isDefault = isDefault
            self.effortValue = effortValue
        }

        public var effort: String? {
            if let effortValue { return effortValue }
            return switch name.lowercased() {
            case "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra", "ultracode": name.lowercased()
            case "extra high": "xhigh"
            default: nil
            }
        }
    }
}

/// How chat names a model, on the Mac and the iPhone alike.
public extension AgentModelMenu {
    static func label(for model: String) -> String {
        label(forShortID: shortID(for: model))
    }

    /// By the name shown (fable, fable 5, fable 5.1, haiku…), models of one name by their full ID (Pi's `provider/model`).
    static func alphabetical(_ choices: [Choice]) -> [Choice] {
        choices.map { (label: label(for: claudeModelID($0.detail) ?? $0.name), choice: $0) }.sorted { a, b in
            let order = a.label.localizedStandardCompare(b.label)
            return order == .orderedSame ? a.choice.name.localizedStandardCompare(b.choice.name) == .orderedAscending : order == .orderedAscending
        }.map(\.choice)
    }

    /// A short ID (`shortID`) as shown: sol-6.1 is "sol 6.1".
    static func label(forShortID id: String) -> String {
        id.replacingOccurrences(of: "-", with: " ")
    }

    /// Lowercase family, then version: claude-opus-5-5[1m] → opus-5.5[1m], gpt-6.1-sol → sol-6.1. Also covers dated, legacy
    /// (claude-3-5-sonnet), Bedrock (us.anthropic.claude-…-v1:0), Vertex (…@20250805) and provider/model IDs; other
    /// models keep their ID, without the provider.
    static func shortID(for model: String) -> String {
        let model = model.lowercased()
        let plain = model.split(separator: "/").last.map(String.init) ?? model
        // agy's footer says "Gemini 4 Neon" (since 1.6.1 "Gemini Neon", no version) and its transcript says
        // "gemini-4-neon-high". Effort has its own control. The original model name is still used for selection.
        if plain.hasPrefix("gemini") {
            let parts = plain.split { $0 == "-" || $0.isWhitespace }
            if parts.count >= 2, parts[0] == "gemini" {
                let versioned = parts[1].range(of: #"^[0-9]+(?:\.[0-9]+)*$"#, options: .regularExpression) != nil
                var family = parts.dropFirst(versioned ? 2 : 1)
                if family.count > 1, let last = family.last, ["low", "medium", "high", "xhigh"].contains(last) {
                    family = family.dropLast()
                }
                if !family.isEmpty {
                    return family.joined(separator: "-") + (versioned ? "-" + parts[1] : "")
                }
            }
        }
        guard let vendor = model.range(of: "(?:^|[./])(?:claude|gpt)-", options: .regularExpression) else { return plain }
        var id = String(model[vendor.upperBound...]), suffix = ""
        if let bracket = id.firstIndex(of: "[") { suffix = String(id[bracket...]); id = String(id[..<bracket]) }
        id = id.replacingOccurrences(of: "(?:-latest|[-@][0-9]{8})?(?:-v[0-9]+(?::[0-9]+)?)?$", with: "", options: .regularExpression)
        let parts = id.split(separator: "-").map(String.init)
        let isVersion = { (part: String) in part.range(of: "^[0-9]+(?:\\.[0-9]+)*$", options: .regularExpression) != nil }
        let family = parts.filter { !isVersion($0) }, version = parts.filter(isVersion)
        // GPT IDs lead with the version (gpt-6.1-sol); without a name after one (gpt-5.5, gpt-4o) the ID stays.
        // Daybreak's have no version at all (gpt-daybreak-blue-latest).
        let gpt = model[vendor].hasSuffix("gpt-")
        guard !family.isEmpty, !gpt || parts.first.map(isVersion) == true || parts.first == "daybreak" else { return plain }
        return (family + (version.isEmpty ? [] : [version.joined(separator: ".")])).joined(separator: "-") + suffix
    }

    /// Claude's undated model ID for a name ("Opus 5.5", Claude 2.1.302's rows) or a description that leads with one
    /// ("Opus 5.5 · …", older rows that name an alias), e.g. claude-opus-5-5.
    static func claudeModelID(_ text: String) -> String? {
        let pattern = #"^([A-Za-z]+) ([0-9]+(?:\.[0-9]+)*)(?:\s+·|$)"#
        guard let match = text.range(of: pattern, options: .regularExpression) else { return nil }
        let words = text[match].split(separator: " ")
        guard words.count >= 2 else { return nil }
        return "claude-" + words[0].lowercased() + "-" + words[1].replacingOccurrences(of: ".", with: "-")
    }

    /// The menu row of a model the agent reports: the row with its name, else the one Claude row naming that model
    /// ("Sonnet 5.5" for claude-sonnet-5-5), else the one non-default row describing it ("Opus" · "Opus 5.5 · …").
    static func row(for model: String, in rows: [Choice]) -> Choice? {
        if let row = rows.first(where: { $0.name == model }) { return row }
        let named = rows.filter { claudeModelID($0.name) == model }
        if named.count == 1 { return named[0] }
        let described = rows.filter { !$0.isDefault && claudeModelID($0.detail) == model }
        return named.isEmpty && described.count == 1 ? described[0] : nil
    }
}
