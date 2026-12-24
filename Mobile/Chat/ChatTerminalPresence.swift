import Foundation

/// The conversation's terminal kept attached (pty.open) while its chat shows, even while only the Chat segment does:
/// the helper reads the screen it verifies chat input against only while a client attaches the terminal (docs/ios.md,
/// Helper contract, Host screens), and the screen is current when the Terminal segment opens. The Terminal stream's
/// `TerminalPresences` satisfies it at integration (`TerminalChatPresence`: one `TerminalPresence` per host and tree
/// key, `open(_:feed:terminal:)` with a `MobilePaneFeed`, `attached`); Chat only retains, releases and reads whether
/// the terminal is attached.
@MainActor protocol ChatTerminalPresence: AnyObject {
    /// Attach the conversation's terminal (`terminal` on `route`); a new id or route after a reconnect reattaches. Balanced by `release`.
    func retain(_ key: ChatConversationKey, terminal: UInt64, route: UInt64)
    func release(_ key: ChatConversationKey)
    /// The terminal is attached, so the helper reads its screen.
    func attached(_ key: ChatConversationKey) -> Bool
    /// Why the terminal is not attached, once it failed again after a new try.
    func failure(_ key: ChatConversationKey) -> String?
    /// The conversation is sending (a send, a queue start or an answer the helper verifies against the screen) or has
    /// finished: the terminal holds off what would end its attach meanwhile (Reset terminal).
    func sending(_ key: ChatConversationKey, _ busy: Bool)
}

extension ChatTerminalPresence {
    func failure(_ key: ChatConversationKey) -> String? { nil }
    func sending(_ key: ChatConversationKey, _ busy: Bool) {}
}

/// For previews, the demo and tests: a terminal counts as attached once retained (unless `publishes` is off).
@MainActor @Observable final class ChatTerminalPresenceStub: ChatTerminalPresence {
    private(set) var retained: [ChatConversationKey: UInt64] = [:]
    var publishes = true
    func retain(_ key: ChatConversationKey, terminal: UInt64, route: UInt64) { retained[key] = terminal }
    func release(_ key: ChatConversationKey) { retained[key] = nil }
    func attached(_ key: ChatConversationKey) -> Bool { publishes && retained[key] != nil }
}
