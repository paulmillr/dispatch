import Foundation

/// Ready-made messages for Chat, in the user's order: one tap or click answers the agent once it is done. The iPhone keeps
/// them in its defaults as `rawValue`, a line each; the Mac as a list in its settings.
public struct ChatQuickMessages: RawRepresentable, Equatable, Sendable {
    public let texts: [String]

    public static let standard = ChatQuickMessages(["Work on this", "Swarm it", "TL;DR"])
    /// As many as a list keeps.
    public static let limit = 12
    /// A message's characters: a chip cuts a long one, and its menu or tooltip shows the whole.
    public static let length = 500

    /// One line each, without blanks, repeats and control characters (a pasted escape would be typed into the agent).
    public init(_ texts: [String]) {
        var seen: Set<String> = []
        self.texts = Array(texts.map(Self.line).filter { !$0.isEmpty && seen.insert($0).inserted }.prefix(Self.limit))
    }

    public init(rawValue: String) { self.init(rawValue.components(separatedBy: "\n")) }
    public var rawValue: String { texts.joined(separator: "\n") }

    private static func line(_ text: String) -> String {
        let breaks = CharacterSet.controlCharacters.union(.newlines)
        let plain = String(String.UnicodeScalarView(text.unicodeScalars.map { breaks.contains($0) ? " " : $0 }))
        return String(plain.trimmingCharacters(in: .whitespaces).prefix(length))
    }
}
