import Foundation

/// Verification & lifecycle phase of a live chat session, shared across Mac and iOS.
public enum ChatSessionPhase: Equatable, Sendable {
    /// No live subscription: no route, no chat yet, or before the first open.
    case detached
    /// `chat.open` sent; the helper has not named the conversation yet.
    case opening
    /// The helper's history arrived: input goes to the agent.
    case verified
    /// Input is paused (the reason is shown); history and drafts stay.
    case paused(String)
}

/// Destination for a composer or remote send action.
public enum ChatSendRoute: Equatable, Sendable {
    /// `chat.send` mode prompt: the agent is idle.
    case prompt
    /// `chat.send` mode steer: into the running turn.
    case steer
    /// The device/local queue, mirrored into the helper's queue (`queue.add`).
    case queue
    /// Device-only outbox while the conversation is not yet verified.
    case outbox
}

/// Pure snapshot of session readiness used to route composer submissions consistently across Mac and iOS.
public struct ChatSendContext: Equatable, Sendable {
    public var phase: ChatSessionPhase
    public var hasRoute: Bool
    public var hasTerminal: Bool
    /// A turn runs or is about to (`ChatActivity` thinking). Subagents running alone are not: the agent takes input
    /// then, so a message goes now (the Mac's `ChatCoordinator.inputReady` reads `busy` the same way).
    public var working: Bool
    public var sending: Bool
    public var hasQueuedRows: Bool
    public var waitingForUser: Bool
    public var terminalAttached: Bool
    public var loadingHistory: Bool

    public init(
        phase: ChatSessionPhase,
        hasRoute: Bool,
        hasTerminal: Bool,
        working: Bool,
        sending: Bool,
        hasQueuedRows: Bool,
        waitingForUser: Bool,
        terminalAttached: Bool,
        loadingHistory: Bool
    ) {
        self.phase = phase
        self.hasRoute = hasRoute
        self.hasTerminal = hasTerminal
        self.working = working
        self.sending = sending
        self.hasQueuedRows = hasQueuedRows
        self.waitingForUser = waitingForUser
        self.terminalAttached = terminalAttached
        self.loadingHistory = loadingHistory
    }

    /// Nothing runs and nothing waits for the user: a native command can run immediately.
    public var isIdle: Bool {
        !working && !sending && !waitingForUser && terminalAttached && !loadingHistory
    }

    /// Computes where a submission goes right now.
    /// Commands (`/…`, `!…`) run immediately whenever idle (even with queued prompts) and are never steered.
    public func route(steer: Bool, command: Bool = false) -> ChatSendRoute {
        guard phase == .verified, hasRoute, hasTerminal else { return .outbox }
        if command { return isIdle ? .prompt : .queue }
        if steer, working, terminalAttached { return .steer }
        if working || sending || hasQueuedRows || waitingForUser || !terminalAttached { return .queue }
        return .prompt
    }
}

/// Identity of the agent process a queued message was typed for (pid, process start timestamp, executable).
/// Ensures a message queued for one agent process in a pane is never delivered to a different process.
public struct ChatProcessIdentity: Codable, Equatable, Hashable, Sendable {
    public let pid: UInt64?
    public let start: [UInt64]?
    public let executable: String?

    public init(pid: UInt64?, start: [UInt64]?, executable: String?) {
        self.pid = pid
        self.start = start
        self.executable = executable
    }

    /// Creates a process identity only when `pid` is known (matching iOS `ChatOutboxItem.Process`).
    public init?(verifiedPID pid: UInt64?, start: [UInt64]?, executable: String?) {
        guard pid != nil else { return nil }
        self.pid = pid
        self.start = start
        self.executable = executable
    }

    public func matches(pid: UInt64?, start: [UInt64]?, executable: String?) -> Bool {
        self.pid == pid && self.start == start && self.executable == executable
    }

    public func matches(_ other: ChatProcessIdentity?) -> Bool {
        guard let other else { return false }
        return matches(pid: other.pid, start: other.start, executable: other.executable)
    }
}

/// Why a queued chat message is paused for user review.
public enum ChatQueuePauseReason: Equatable, Sendable {
    case uncertain
    case destinationChanged
    case stopped
    case needsEdit(String)

    public var description: String {
        switch self {
        case .uncertain:
            "Queue paused: delivery could not be confirmed. Check the terminal, then edit or discard this message."
        case .destinationChanged:
            "Queue paused: this message belongs to another conversation or agent. Edit it to send here, or discard it."
        case .stopped:
            "Queue paused after Stop. Resume when ready."
        case .needsEdit(let reason):
            reason
        }
    }
}

/// Shared delivery-safety and queue-storage invariants ("never send twice, never silently drop").
public enum ChatDeliveryPolicy {
    /// Helper failure codes where the helper may have already typed/delivered the input before reporting the failure.
    public static let uncertainHelperCodes: Set<String> = [
        "uncertain", "connection_closed", "limit", "invalid_response",
    ]

    /// Helper failure codes that prove `queue.add` refused and stored nothing, so local delivery can take over safely.
    public static let queueUploadRefusalCodes: Set<String> = [
        "invalid_input", "shell_command", "unavailable", "permission_denied", "expired",
        // Refused before the queue was touched (backend.rs `dispatch` checks the binding first).
        "destination_changed", "setup", "busy", "not_ready",
    ]

    public static func isUncertainHelperCode(_ code: String) -> Bool {
        uncertainHelperCodes.contains(code)
    }

    /// Whether a failed `queue.add` upload must pause the item as `.uncertain` (true) or safely fall back to local delivery (false).
    public static func isQueueUploadUncertain(helperCode: String?) -> Bool {
        guard let helperCode else { return true }
        return !queueUploadRefusalCodes.contains(helperCode)
    }

    /// Shell commands (`!…`) are refused by the helper queue (`shell_command`) and run locally via `chat.command` when idle.
    public static func isShellCommand(_ text: String, isCommand: Bool) -> Bool {
        isCommand && text.trimmingCharacters(in: .whitespacesAndNewlines).hasPrefix("!")
    }

    /// A queued command the app runs itself once it is first and the agent is idle: a shell command (`!…`), which no queue
    /// takes, or any command of an agent with a queue of its own (Codex's holds messages only). Everything else is the
    /// host's or the agent's to hold, so it goes also while the app is offline.
    public static func runsFromApp(_ text: String, isCommand: Bool, nativeQueue: Bool) -> Bool {
        isShellCommand(text, isCommand: isCommand) || nativeQueue && isCommand
    }

    /// Whether an agent that should have a queue of its own has none Dispatch reaches (a Codex started outside Dispatch, or
    /// with a profile): it answers `not_ready` for good. After a few tries, seconds apart, the app sends the message itself.
    public static func lacksQueue(nativeQueue: Bool, code: String?, attempts: Int) -> Bool {
        nativeQueue && code == "not_ready" && attempts >= 3
    }

    /// Whether the remote helper's durable queue store persists this conversation's queue across helper restarts.
    public static func isHelperQueueStored(nativeQueue: Bool, conversation: String?) -> Bool {
        !nativeQueue && !(conversation ?? "").isEmpty
    }
}
