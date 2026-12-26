import Foundation
import Observation

enum ChatSideMode: String {
    case btw, side
    var readOnly: Bool { self == .btw }
    static func parse(_ text: String) -> (mode: Self, question: String)? {
        let parts = text.trimmingCharacters(in: .whitespacesAndNewlines).split(maxSplits: 1, whereSeparator: \.isWhitespace)
        guard let name = parts.first, let mode = Self(rawValue: String(name.dropFirst())), name.first == "/" else { return nil }
        return (mode, parts.count > 1 ? String(parts[1]) : "")
    }

    /// Ends a fork's process (`chat.side.close` on the parent's chat link); `closed` hears that the helper closed it.
    @MainActor
    static func close(_ main: ChatLink, session: String?, closed: (@MainActor (String) -> Void)? = nil) {
        guard let session, let chat = UInt32(session) else { return }
        Task { @MainActor in
            do {
                try await main.closeSide(chat: chat)
                closed?(session)
            } catch {}
        }
    }

    /// Validates and records a side-conversation permission decision, returning the wire answers to send (nil if stale).
    @MainActor
    static func resolvePermission(
        interaction: HelperChat.Interaction?,
        shown: String?,
        allow: Bool,
        readOnly: Bool,
        operation: String
    ) -> (id: String, answers: [String: HelperChat.Answer])? {
        guard let interaction, interaction.id == shown,
              let resolved = interaction.sidePermissionAnswer(allow: allow, readOnly: readOnly) else { return nil }
        SafetyHistory.shared.record(.side, resolved.choice, scope: interaction.id, operation: operation)
        return (interaction.id, resolved.answers)
    }
}

struct ChatSidePermission: Equatable {
    /// The request it shows (`HelperChat.Interaction.id`): an answer names it, so a request that replaced it under the
    /// user's tap is never the one answered.
    let id: String
    let title: String
    let operation: String
    let language: String
}

// The Mac app's side conversations, on its live chat client.
#if canImport(AppKit)
@MainActor @Observable
final class ChatSideConversation: Identifiable {
    struct Message: Identifiable {
        let id: String
        let user: Bool
        var text: String
    }
    let id = System.uuid()
    let mode: ChatSideMode
    let parentID: String
    let agentID: String
    /// Helper-provided agent name; the opaque key is not shown.
    var title: String?
    var messages: [Message] = []
    var draft = "" {
        didSet { if draft.contains("\n") || draft.contains("\r") { draftMultiline = true } }
    }
    var draftMultiline = false
    var draftSelection = NSRange(location: 0, length: 0)
    var composerHeight: CGFloat = 28
    var composingText = false
    var busy = false
    var ready = false
    var failure: String?
    var permission: ChatSidePermission?
    var questions: [ChatSideQuestion] = []
    var hasQuestions: Bool { !questions.isEmpty || permission != nil }
    var waitingForAnswer: Bool { questions.contains { $0.blocking && !$0.submitted } }
    @ObservationIgnored private var task: Task<Void, Never>?
    var model: String
    /// The parent's effort when the side opened, which its fork runs on.
    var effort: String?
    @ObservationIgnored private var closed = false
    @ObservationIgnored private var parent: HelperChat?
    @ObservationIgnored private var helper: HelperChat?
    @ObservationIgnored private var interaction: HelperChat.Interaction?

    init(mode: ChatSideMode, parentID: String, agentID: String, model: String) {
        self.mode = mode; self.parentID = parentID; self.agentID = agentID; self.model = model
    }

    func send() {
        sendHelper()
    }

    func answerQuestion(_ question: ChatSideQuestion, skip: Bool = false) {
        answerHelper(question, skip: skip)
    }

    private func clearQuestions() {
        questions.forEach { $0.clearAnswers() }
        questions.removeAll()
    }

    /// Answers the request the user saw (`shown`, `ChatSidePermission.id`); nothing when another has replaced it since.
    func resolvePermission(_ allow: Bool, shown: String?) {
        guard let interaction, interaction.id == shown else { return }
        let operation = permission?.operation ?? ""
        clearPermission()
        guard let helper,
              let resolved = ChatSideMode.resolvePermission(
                  interaction: interaction, shown: shown, allow: allow, readOnly: mode.readOnly, operation: operation
              ) else { return }
        let session = helper.route.session
        perform { try await $0.answer(resolved.id, answers: resolved.answers, session: session) }
    }

    private func clearPermission() {
        permission = nil; interaction = nil
    }

    func close() {
        guard !closed else { return }
        closed = true; task?.cancel(); task = nil; ready = false; busy = false
        let fork = helper?.route
        helper?.close(); helper = nil
        if let parent {
            // The fork is closed by its own session; a fork still starting is closed when chat.side answers (start).
            if let fork { Self.end(fork, on: parent) }
            self.parent = nil
        }
        messages = []; draft = ""; draftMultiline = false; composingText = false
        draftSelection = NSRange(location: 0, length: 0)
        clearQuestions()
        clearPermission()
    }
}

// Side chat through the helper: chat.side opens a binding that is read and answered like any chat.
extension ChatSideConversation {
    /// Ends a fork's process: `chat.side.close` names the fork's own session (the helper keeps forks by terminal and
    /// fork session, and refuses the parent's), sent through the parent's helper.
    private static func end(_ fork: HelperChat.Route, on parent: HelperChat) {
        guard let link = try? parent.linked() else { return }
        ChatSideMode.close(link, session: fork.session)
    }

    func start(helper parent: HelperChat, question: String) {
        self.parent = parent
        messages.append(.init(id: "pending-" + System.uuid().uuidString, user: true, text: question))
        busy = true
        task = Task { [weak self] in
            guard let self else { return }
            do {
                let side = try await parent.side(question: question, readOnly: mode.readOnly)
                guard !closed else { side.close(); Self.end(side.route, on: parent); return }
                helper = side
                side.receive = { [weak self] in self?.receive($0) }
                side.failed = { [weak self] error in self?.failure = error.localizedDescription; self?.busy = false }
                try await side.open()
                ready = true
            } catch {
                guard !closed else { return }
                failure = error.localizedDescription; busy = false
            }
        }
    }

    func receive(_ event: HelperChat.Event) {
        guard !closed else { return }
        switch event {
        case .history(let chat):
            apply(chat.records)
            if let state = chat.state { busy = state.busy }
        case .replacement(let page):
            messages = []
            apply(page.records)
        case .page(let page), .archive(let page): apply(page.records)
        case .records(let records): apply(records)
        case .state(let state): busy = state.busy
        case .interaction(let value): receive(value)
        case .queue: break
        case .exit: failure = "The agent exited."; busy = false; ready = false
        }
    }

    /// User and assistant text only; a user record replaces the pending copy of its text.
    private func apply(_ records: [HelperChat.Record]) {
        for record in records where record.kind == "user" || record.kind == "assistant" {
            let user = record.kind == "user"
            if user { messages.removeAll { $0.id.hasPrefix("pending-") && $0.text == record.text } }
            if let index = messages.firstIndex(where: { $0.id == record.id }) { messages[index].text = record.text }
            else { messages.append(.init(id: record.id, user: user, text: record.text)) }
        }
    }

    private func receive(_ value: HelperChat.Interaction) {
        switch value.presentation {
        case .closed:
            if interaction?.id == value.id { clearPermission() }
            questions.removeAll { $0.id == value.id }
        case .permission(let display):
            interaction = value; permission = display
        case .toolQuestions, .standalone:
            if let session = helper?.route.session, !questions.contains(where: { $0.id == value.id }),
               let question = ChatSideQuestion(interaction: value, session: session) {
                questions.append(question)
            }
        }
    }

    private func sendHelper() {
        guard ready, !busy, !hasQuestions, !closed, let helper else { return }
        let text = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty, text.utf8.count <= 1_048_576 else { return }
        messages.append(.init(id: "pending-" + System.uuid().uuidString, user: true, text: text))
        draft = ""; draftMultiline = false; draftSelection = NSRange(location: 0, length: 0)
        busy = true; failure = nil
        let session = helper.route.session
        perform({ try await $0.send(text, mode: .prompt, attachments: nil, session: session) }) { [weak self] in
            guard let self, draft.isEmpty else { return }
            draft = text
        }
    }

    private func answerHelper(_ question: ChatSideQuestion, skip: Bool) {
        guard !closed, ready, let helper, questions.contains(where: { $0 === question }),
              !question.submitted, skip || question.complete else { return }
        let answers = question.wireAnswers(skip: skip)
        let session = helper.route.session
        question.submitted = true
        messages.append(.init(id: System.uuid().uuidString, user: true, text: question.summary(skip: skip)))
        question.clearAnswers()
        perform { try await $0.answer(question.id, answers: answers, session: session) }
    }

    /// One user action on the side binding; failure shows in the sheet and runs `failed`.
    private func perform(_ body: @escaping @MainActor (ChatLink) async throws -> HelperChat.Sent, failed: (() -> Void)? = nil) {
        guard let helper = helper ?? parent else { return }
        Task { [weak self] in
            do {
                let sent = try await body(try helper.linked())
                try sent.confirmed()
            } catch {
                guard let self, !closed else { return }
                self.failure = error.localizedDescription; self.busy = false
                failed?()
            }
        }
    }
}

extension ChatCoordinator {
    @discardableResult
    func openSideConversation(_ mode: ChatSideMode, question: String, session: ChatSession, consumeDraft: Bool = true) -> Bool {
        guard enabled, sessions[session.id] === session, session.active, session.sideConversation == nil,
              !session.inputBlocked, session.command == nil, session.submissionID == nil, session.modelPicker == nil,
              !session.nativeInputInFlight,
              !session.loadingHistory, !session.approvals.contains(where: \.pending),
              let parent = session.sessionID, let helper = session.helper else { return false }
        // A side conversation takes text only: the draft (and its files) stay for the main conversation.
        if consumeDraft, session.drafts.shape.hasAttachments || !session.draftUploads.isEmpty {
            session.submissionFailure = "Side conversations cannot carry attachments. Remove them to ask on the side; your draft is preserved."
            return false
        }
        let side = ChatSideConversation(mode: mode, parentID: parent, agentID: session.agentID, model: session.model)
        side.title = session.agentTitle
        side.effort = session.effort
        session.sideConversation = side
        if consumeDraft { session.clearDraft() }
        side.start(helper: helper, question: question)
        return true
    }

    func closeSideConversation(_ session: ChatSession) {
        session.sideConversation?.close(); session.sideConversation = nil
        session.focusRequest = System.uuid()
    }
}
#endif
