import DispatchWire
import Foundation
#if canImport(AppKit)
import AppKit
#endif
import Observation

/// Only these exact forms have a chat workflow. Unrecognized commands retain
/// Codex's native UI; unsupported arguments to known commands never become prompts.
enum ChatCommand: Equatable {
    case fast, compact, rename(String), initialize, review(String), stop, copy, model
    case plan(String), goal(String), clear(String), status, shell(String)
    case fork, pwd, ps, mcp, recap, resume

    init?(_ text: String) {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.hasPrefix("!"), !trimmed.hasPrefix("!!"), trimmed.count > 1 {
            self = .shell(String(trimmed.dropFirst()).trimmingCharacters(in: .whitespaces))
            return
        }
        let parts = text.trimmingCharacters(in: .whitespacesAndNewlines).split(maxSplits: 1, whereSeparator: \.isWhitespace)
        let argument = parts.count == 2 ? String(parts[1]).trimmingCharacters(in: .whitespacesAndNewlines) : ""
        switch parts.first.map(String.init) {
        case "/fast" where argument.isEmpty: self = .fast
        case "/compact" where argument.isEmpty: self = .compact
        case "/rename": self = .rename(argument)
        case "/init" where argument.isEmpty: self = .initialize
        case "/review": self = .review(argument)
        case "/stop" where argument.isEmpty: self = .stop
        case "/copy" where argument.isEmpty: self = .copy
        case "/model" where argument.isEmpty: self = .model
        case "/plan": self = .plan(argument)
        case "/goal": self = .goal(argument)
        case "/clear": self = .clear(argument)
        // Codex 0.159 /new starts the same fresh thread as /clear.
        case "/new" where argument.isEmpty: self = .clear("")
        case "/fork" where argument.isEmpty: self = .fork
        case "/pwd" where argument.isEmpty: self = .pwd
        case "/ps" where argument.isEmpty: self = .ps
        case "/mcp" where argument.isEmpty: self = .mcp
        case "/recap" where argument.isEmpty: self = .recap
        case "/status" where argument.isEmpty: self = .status
        case "/resume" where argument.isEmpty: self = .resume
        default: return nil
        }
    }
    var startsTurn: Bool {
        switch self { case .compact, .initialize, .review: true; case .plan(let prompt): !prompt.isEmpty; default: false }
    }
    /// The agent's own picker (Claude's and Codex's session list) takes its terminal: Chat
    /// switches to Terminal once the agent has the command, and follows whatever is picked there.
    var opensTerminal: Bool { self == .resume }
    var replacesConversation: Bool {
        switch self { case .clear, .fork: true; default: false }
    }
    /// Shown once Chat follows the conversation this command started.
    var replacementResult: ChatCommandResult? {
        switch self {
        // A fork's rollout refers to its parent instead of copying it.
        case .fork: .init(title: "Conversation forked", text: "Chat now follows the fork. Earlier messages stay in the original conversation.")
        case .clear: .init(title: "New conversation", text: "Ready for a new message.")
        default: nil
        }
    }
    var allowsBusy: Bool {
        switch self { case .copy, .status, .stop, .goal: true; default: false }
    }
}

struct ChatGoal: Sendable, Equatable {
    let objective: String
    let status: String
    let tokensUsed: Int
    let timeUsedSeconds: Int
    let tokenBudget: Int?
    var statusLabel: String {
        switch status {
        case "usageLimited": "usage limited"
        case "budgetLimited": "budget limited"
        default: status
        }
    }
    init(_ goal: Api.ChatGoal) {
        objective = goal.objective; status = goal.status
        tokensUsed = goal.tokens.map { Int(clamping: $0) } ?? 0; timeUsedSeconds = goal.seconds.map { Int($0) } ?? 0
        tokenBudget = goal.budget.map { Int(clamping: $0) }
    }
    var summary: String {
        var text = "\(status.capitalized)\n\(objective)\n\nTokens used: \(tokensUsed) · Time used: \(timeUsedSeconds)s"
        if let tokenBudget { text += "\nToken budget: \(tokenBudget)" }
        return text
    }
}

struct ChatCommandResult: Hashable {
    var title: String
    var text: String
}

@MainActor @Observable
final class ChatCommandRequest {
    let id = System.uuid()
    /// The composer text the harness runs; `command` when the app knows its form (goal controls).
    let text: String
    let command: ChatCommand?
    init(text: String) { self.text = text; command = ChatCommand(text) }
}

#if canImport(AppKit)
extension ChatCoordinator {
    /// A command the UI issues (not the composer's draft): the harness runs it as its own command.
    func submitCommand(_ command: ChatCommand, text: String, session: ChatSession) {
        guard enabled, sessions[session.id] === session, let helper = session.helper, session.active,
              !session.inputBlocked, session.submissionID == nil else { return }
        let id = System.uuid()
        session.submissionID = id; session.submissionFailure = nil
        let conversation = helper.route.session
        session.helperTask = operations.run(for: session.id) { [weak session] in
            guard let session else { return }
            do {
                let outcome = try await helper.linked().command(text, session: conversation)
                try outcome.confirmed()
                guard session.helper === helper, session.submissionID == id else { return }
                session.commandResult = outcome.result(agent: session.agentTitle)
            } catch {
                guard session.helper === helper, session.submissionID == id else { return }
                session.submissionFailure = error.localizedDescription
            }
            guard session.helper === helper, session.submissionID == id else { return }
            session.submissionID = nil; session.helperTask = nil
        }
    }
}
#endif
