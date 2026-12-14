import DispatchWire
import Foundation
import Observation

/// A side conversation (C3), `/btw` (read-only) or `/side` (full permissions): a fork of the main conversation the
/// helper starts with the first question (chat.side {question, read_only}), a chat of its own followed through the chat
/// part (`ChatLink` on the fork's chat id), and ended with chat.side.close on the main chat, which ends the fork's
/// process. Its replies never enter the main thread; "Bring into main thread" quotes the last one into the main
/// composer. It belongs to the main conversation's connection: a lost link or a new helper ends it.
@MainActor @Observable
final class MobileSideConversation: Identifiable {
    let id = UUID()
    let mode: ChatSideMode
    /// The first question (also what "Allow changes" asks again, writable); nil until one is asked.
    private(set) var question: String?
    private(set) var transcript = MobileTranscript()
    /// Questions sent and not yet in the fork's transcript, in order.
    private(set) var pending: [ChatItem] = []
    private(set) var busy = false
    /// The fork's chat (as a session name: the main conversation's open forks) once the helper started it.
    private(set) var session: String?
    private(set) var ended = false
    /// A permission request of the fork (a /side's edit or command): answered here; a /btw's is always refused.
    private(set) var permission: (interaction: HelperChat.Interaction, display: ChatSidePermission)?
    var failure: String?
    /// The side composer's text.
    var draft = ""

    @ObservationIgnored private weak var parent: MobileChatSession?
    /// The main chat, which starts and closes the fork.
    @ObservationIgnored private let main: ChatLink
    /// The fork's chat, once started.
    @ObservationIgnored private var fork: ChatLink?
    /// False once the link went: ending sends nothing.
    @ObservationIgnored private var connected = true
    /// The helper started a fork with this session (the main conversation remembers it until it is closed).
    @ObservationIgnored var forked: @MainActor (String) -> Void = { _ in }
    /// The helper closed the fork with this session.
    @ObservationIgnored var closed: (@MainActor (String) -> Void)?

    var readOnly: Bool { mode.readOnly }
    var title: String { mode.rawValue }

    /// The fork's rows, then the questions on their way.
    var rows: [ChatThreadRow] { transcript.rows(foldingThinking: false) }

    /// The newest answer, for "Bring into main thread" and Copy.
    var lastAnswer: String? { transcript.lastAgentItem?.text }

    /// Nil when the main conversation cannot take a side question now (no live, verified chat).
    init?(mode: ChatSideMode, parent: MobileChatSession) {
        guard parent.phase == .verified, let main = parent.part else { return nil }
        self.mode = mode
        self.parent = parent
        self.main = main
    }

    /// Starts the fork with the first question.
    func start(_ question: String) {
        let question = question.trimmingCharacters(in: .whitespacesAndNewlines)
        guard self.question == nil, !question.isEmpty, !ended else { return }
        self.question = question
        busy = true
        failure = nil
        appendPending(question)
        let main = main, forked = self.forked, readOnly = mode.readOnly
        // The fork is never abandoned mid-start: `end()` does not cancel this request, and a fork that answers after
        // the user ended the side conversation (or after this object is gone) is closed at once.
        Task { [weak self] in
            let chat: UInt32
            do {
                chat = try await main.side(question: question, readOnly: readOnly)
            } catch {
                guard let self, !self.ended else { return }
                self.failure = error.localizedDescription
                self.busy = false
                return
            }
            let session = String(chat)
            forked(session)
            guard let self, !self.ended else {
                if self?.connected ?? true { Self.close(main, session: session, closed: self?.closed) }
                return
            }
            self.session = session
            let fork = ChatLink(route: main.route, pane: nil, chat: chat)
            fork.receive = { [weak self] event in self?.receive(event) }
            fork.failed = { [weak self] error in
                guard let self, !self.ended else { return }
                self.failure = error.localizedDescription
                self.busy = false
            }
            self.fork = fork
            #if DEBUG
            if let demo = DemoHelper.chat(route: main.route, terminal: UInt64(chat)) { return fork.show(demo: demo.value, records: demo.records) }
            #endif
            do { try await fork.open() } catch {
                guard !self.ended else { return }
                self.failure = error.localizedDescription
                self.busy = false
            }
        }
    }

    /// One event of the fork's chat.
    func receive(_ event: HelperChat.Event) {
        guard !ended else { return }
        switch event {
        case .history(let history):
            if !history.history_pending { apply(history.records, historical: true) }
            if let state = history.state { busy = state.busy } else if !history.history_pending, transcript.openTurn == nil,
                                                                     !history.records.isEmpty { busy = false }
        case .records(let records): apply(records, historical: false)
        case .page(let page), .replacement(let page), .archive(let page):
            transcript.clear()
            apply(page.records, historical: true)
        case .state(let state): busy = state.busy
        case .interaction(let interaction): receive(interaction)
        case .queue: break
        case .exit:
            failure = "The agent exited."
            busy = false
        }
    }

    /// The fork's records; a user record takes its question's pending bubble (ChatSideConversation's rule).
    private func apply(_ records: [HelperChat.Record], historical: Bool) {
        for record in records where record.kind == "user" {
            if let index = pending.firstIndex(where: { $0.text.trimmingCharacters(in: .whitespacesAndNewlines)
                == record.text.trimmingCharacters(in: .whitespacesAndNewlines) }) {
                pending.remove(at: index)
            }
        }
        // Without a state the records say whether the fork works: a turn that started, or ended.
        for change in transcript.apply(records, historical: historical) {
            switch change {
            case .started: busy = true
            case .ended: busy = false
            default: break
            }
        }
    }

    private func receive(_ interaction: HelperChat.Interaction) {
        if interaction.questions.isEmpty {
            if permission?.interaction.id == interaction.id { permission = nil }
            return
        }
        if let display = interaction.permission {
            permission = (interaction, display)
        } else {
            // A question form in a side conversation goes unanswered here; its terminal has it.
            failure = "\(parent?.agentName ?? "The agent") asked a question on the side. Answer it in Terminal."
        }
    }

    /// The side composer's text, asked in the fork (the first one starts it).
    func send() {
        let text = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty, !ended, permission == nil else { return }
        if question == nil {
            draft = ""
            return start(text)
        }
        guard let session, !busy else { return }
        draft = ""
        appendPending(text)
        busy = true
        failure = nil
        let fork = self.fork
        Task {
            do {
                guard let fork else { throw HelperFailure(code: "unavailable", message: "The side conversation has not started yet.") }
                try await fork.send(text, mode: .prompt, attachments: nil, session: nil).confirmed()
            } catch {
                guard !self.ended else { return }
                // Not retried: the question comes back to the composer.
                self.pending.removeAll { $0.text == text }
                if self.draft.isEmpty { self.draft = text }
                self.failure = error.localizedDescription
                self.busy = false
            }
        }
    }

    /// Answers the fork's permission request; a read-only side only ever refuses (option 1).
    /// Answers the request the user saw (`shown`, `ChatSidePermission.id`); nothing when another has replaced it since
    /// as the main thread's card answers its own interaction.
    func answer(allow: Bool, shown: String) {
        guard let permission, permission.interaction.id == shown, let question = permission.interaction.questions.first else { return }
        let answers: [String: HelperChat.Answer] = [question.id: .options([allow && !readOnly ? 0 : 1])]
        self.permission = nil
        guard let fork else { return }
        SafetyHistory.shared.record(.side, allow && !readOnly ? .allow : .deny, scope: shown, operation: permission.display.operation)
        Task {
            do {
                try await fork.answer(permission.interaction.id, answers: answers, session: nil).confirmed()
            } catch { if !self.ended { self.failure = error.localizedDescription } }
        }
    }

    /// Ends the fork: its chat, then its process (chat.side.close on the main chat; a fork still starting is closed
    /// when the helper answers). `connected` false: the link is gone, so nothing is sent; the main conversation asks
    /// the next helper to close it (`MobileChatSession.closeOrphanedSides`).
    func end(connected: Bool = true) {
        guard !ended else { return }
        ended = true
        self.connected = connected
        busy = false
        fork?.close()
        fork = nil
        if let session, connected { Self.close(main, session: session, closed: closed) }
    }

    /// chat.side.close on `main`; `closed` hears that the helper closed the fork named `session`.
    static func close(_ main: ChatLink, session: String, closed: (@MainActor (String) -> Void)? = nil) {
        guard let chat = UInt32(session) else { return }
        Task { @MainActor in
            do {
                try await main.closeSide(chat: chat)
                closed?(session)
            } catch {}
        }
    }

    private func appendPending(_ text: String) {
        pending.append(ChatItem(id: "pending-" + UUID().uuidString, kind: .user, text: text))
    }
}
