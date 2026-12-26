import Foundation

/// What the agent is doing, in the words every surface shows (the Mac's composer footer, reply placeholder and side
/// indicator, the iPhone's working row): "thinking" while a turn runs, "working" while only its subagents or background
/// shells do (they outlive their turn, and input goes to the agent at once then), else what it waits for. One rule for
/// both apps (docs/architecture.md, Agent activity); each draws it its own way.
public struct ChatActivity: Equatable, Sendable {
    public enum State: Equatable, Sendable {
        /// Nothing runs: no indicator.
        case idle
        /// The conversation is being read (a prompt sent before it may be waiting on it).
        case loading
        /// A turn runs.
        case thinking
        /// Only subagents or background shells run: no turn to stop or steer, and a message goes to the agent now.
        case working
        /// The running work waits for the user: an answer to a question, or an approval.
        case waitingForAnswer
        case waitingForApproval
        /// Stop went and the turn has not ended yet.
        case stopping
    }

    public let state: State

    public init(state: State) { self.state = state }

    /// - Parameters:
    ///   - connected: the chat is live (an ended or detached one shows nothing but a history read).
    ///   - turnRunning: a turn runs or is about to (sent and not yet acknowledged, starting).
    ///   - subagents: how many subagents run, past their turn too.
    ///   - shells: how many background shells run, past their turn too.
    ///   - loading: the conversation is being read and no sent prompt waits on it.
    ///   - question: a question waits for the user's answer.
    ///   - approval: an approval waits for the user.
    ///   - stopping: Stop went and the turn still runs.
    public init(connected: Bool, turnRunning: Bool, subagents: Int, shells: Int, loading: Bool, question: Bool,
                approval: Bool, stopping: Bool) {
        if loading {
            state = .loading
        } else if !connected || !(turnRunning || subagents > 0 || shells > 0) {
            state = .idle
        } else if stopping && turnRunning {
            state = .stopping
        } else if question {
            state = .waitingForAnswer
        } else if approval {
            state = .waitingForApproval
        } else {
            state = turnRunning ? .thinking : .working
        }
    }

    public var visible: Bool { state != .idle }
    /// Blocked on the user: no motion and no clock beside the words.
    public var waiting: Bool { state == .waitingForAnswer || state == .waitingForApproval }
    /// The agent works on its own: the words shimmer and the clock runs.
    public var running: Bool { state == .thinking || state == .working }

    public var label: String {
        switch state {
        case .idle: ""
        case .loading: "loading conversation…"
        case .thinking: "thinking"
        case .working: "working"
        case .waitingForAnswer: "waiting for your answer"
        case .waitingForApproval: "waiting for your approval"
        case .stopping: "stopping"
        }
    }

    /// Where the clock starts: the prompt this device sent, else the start of the `request` being worked on (the user's
    /// last message that opened a turn, and the turns the agent went on with by itself: one clock from "thinking" to
    /// "working" and back). Where the transcript does not tell that, the running turn's reported start (a record
    /// without a time starts at the epoch: unknown), else `workingSince`: when this device saw the agent start working,
    /// or with only shells left, when the oldest of them started.
    public static func started(submitted: Date?, request: Date?, turnStarted: Date?, workingSince: Date?) -> Date? {
        submitted ?? request ?? turnStarted.flatMap { $0.timeIntervalSince1970 > 0 ? $0 : nil } ?? workingSince
    }
}
