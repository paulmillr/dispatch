import DispatchCore
import DispatchWire
import Foundation
#if canImport(AppKit)
import AppKit
#endif
import Observation
import CryptoKit
import OSLog

/// What a conversation held when a prompt was sent: only a record it did not hold can answer the prompt, so an earlier
/// message with the same words, read again, never does. Times are compared on the agent's machine alone.
struct ChatPromptBoundary: Sendable {
    let said: ChatDeliveryEvidence
    let turns: Set<String>

    init(said: ChatDeliveryEvidence, turns: Set<String> = []) { (self.said, self.turns) = (said, turns) }
    init(_ turns: [ChatTurn]) {
        self.init(said: .init(rows: turns.flatMap(\.items).filter { $0.kind == .user }
            .map { (id: $0.source?.id ?? $0.id, time: $0.source?.time_ms) }), turns: Set(turns.map(\.id)))
    }

    /// The user's row may be the prompt's.
    func accepts(_ item: ChatItem) -> Bool { said.mayBeNew(id: item.source?.id ?? item.id, time: item.source?.time_ms) }

    /// The record came after the prompt: a turn it opened, its row, or what followed.
    func accepts(_ record: ChatRecord) -> Bool {
        let time = record.date.timeIntervalSince1970 > 0 ? Int64(record.date.timeIntervalSince1970 * 1000) : nil
        return switch record.action {
        // Codex dates a turn's start in whole seconds: one of the prompt's own second is not from before it.
        case .started: !turns.contains(record.turnID) && said.mayBeNew(id: "", time: time.map { $0 % 1000 == 0 ? $0 + 999 : $0 })
        case .item(let item) where item.kind == .user:
            item.source == nil ? said.mayBeNew(id: item.id, time: time) : accepts(item)
        case .item, .ended, .commandOutput: true
        }
    }
}

struct ChatItem: Identifiable, Equatable, Sendable {
    enum Kind: String, Codable, Sendable { case user, assistant, reasoning, tool, notice }
    var id: String
    var kind: Kind
    var rowID: String?
    var text: String { didSet { presentationID = System.uuid() } }
    var title: String = "" { didSet { presentationID = System.uuid() } }
    var output: String = "" { didSet { presentationID = System.uuid() } }
    var completed: Bool = false { didSet { presentationID = System.uuid() } }
    var exitCode: Int? { didSet { presentationID = System.uuid() } }
    var patch: ChatPatch? { didSet { presentationID = System.uuid() } }
    var source: HelperChat.Record? { didSet { presentationID = System.uuid() } }
    /// The directory the agent recorded for this tool call, when its input omits one.
    var directory: String? { didSet { presentationID = System.uuid() } }
    var hiddenPatchRequests: Set<String> = [] { didSet { presentationID = System.uuid() } }
    /// Files a user message carries (`ChatAttachment`): the composer's while it is optimistic, the record's afterwards.
    var attachments: [ChatAttachment] = [] { didSet { presentationID = System.uuid() } }
    private(set) var presentationID = System.uuid()
    /// Work under a message, never a message of its own: a tool or a thought.
    var isStep: Bool { kind == .tool || kind == .reasoning }
    /// Why an agent's response failed: a notice the helper marks so for every agent (Pi's was "Pi error" before).
    var isError: Bool { kind == .notice && (title == "Error" || title == "Pi error") }
    /// Counts as what a turn said: anything but a notice, unless that is the error in the reply's place.
    var isSaid: Bool { kind != .notice || isError }
    /// A thought shows once it has text.
    var isShown: Bool { kind != .reasoning || !text.isEmpty }
    /// Its row in the thread, on every surface: the one it took over (a sent prompt's, the reply placeholder's), else its own.
    func row(in turn: String) -> String { rowID ?? Self.row(id, in: turn) }
    static func row(_ id: String, in turn: String) -> String { "\(turn.utf8.count):\(turn):\(id)" }

    static func == (lhs: ChatItem, rhs: ChatItem) -> Bool {
        lhs.id == rhs.id && lhs.kind == rhs.kind && lhs.text == rhs.text && lhs.title == rhs.title &&
        lhs.output == rhs.output && lhs.completed == rhs.completed && lhs.exitCode == rhs.exitCode && lhs.patch == rhs.patch &&
        lhs.directory == rhs.directory && lhs.hiddenPatchRequests == rhs.hiddenPatchRequests && lhs.source == rhs.source &&
        lhs.attachments == rhs.attachments
    }
    static func contentID(_ text: String) -> String {
        ChatRecord.contentKey(Data(text.utf8))
    }

    fileprivate func matches(_ previous: Self) -> Bool {
        // Attachment-only prompts all have the same empty text, and Codex keys a prompt's id by its text: two that
        // carry other files are two messages.
        if carriesOtherAttachments(than: previous) { return false }
        if id == previous.id { return true }
        // Pi's native message/block identities already match live and saved
        // records. Repeated text in another message is a distinct item.
        if id.hasPrefix("pi-") || previous.id.hasPrefix("pi-") { return false }
        return [.user, .assistant, .reasoning].contains(kind) && kind == previous.kind && text == previous.text
            && (kind != .user || ChatAttachment.same(attachments, previous.attachments))
    }

    /// Both are user messages that name attachments, and not the same ones (`ChatAttachment.same`). A copy without
    /// any may still be the same message by id (a record read before its attachments were known).
    func carriesOtherAttachments(than previous: Self) -> Bool {
        kind == .user && previous.kind == .user && !attachments.isEmpty && !previous.attachments.isEmpty
            && !ChatAttachment.same(attachments, previous.attachments)
    }

    fileprivate func merging(_ previous: Self, historical: Bool = false) -> Self {
        if let source, let previousSource = previous.source, previous.completed, !completed, kind == previous.kind {
            guard historical else {
                var kept = previous
                kept.source = previousSource.filled(from: source)
                return kept
            }
            var updated = previous.merging(self)
            updated.id = previous.id
            updated.rowID = previous.rowID ?? rowID
            return updated
        }
        var updated = self
        updated.source = previous.source.flatMap { source?.filled(from: $0) } ?? source ?? previous.source
        // Hooks and transcript records can arrive in either order. Preserve the
        // first row identity and any fields missing from the later record.
        updated.id = previous.id
        updated.rowID = previous.rowID ?? rowID
        if updated.text.isEmpty { updated.text = previous.text }
        // A live snapshot can predate a completed transcript read even when
        // it arrives afterward. Completion must preserve the final text too.
        if previous.completed, !completed, kind == previous.kind,
           kind == .assistant || kind == .reasoning { updated.text = previous.text }
        if updated.title.isEmpty { updated.title = previous.title }
        if updated.output.isEmpty { updated.output = previous.output }
        // A transcript names images without the thumbnails the composer made: keep those (and the row's chip ids).
        updated.attachments = ChatAttachment.merge(updated.attachments, keeping: previous.attachments)
        updated.completed = updated.completed || previous.completed
        updated.exitCode = updated.exitCode ?? previous.exitCode
        updated.directory = updated.directory ?? previous.directory
        if updated.patch == nil { updated.patch = previous.patch }
        // Delayed history or a repeated partial snapshot must not roll back a final patch.
        let incomingPreview = updated.patch.map { $0.state == .generating || $0.state == .applying } ?? false
        if let patch = previous.patch, (previous.completed && incomingPreview) || (patch.state == .applying && updated.patch?.state == .generating) { updated.patch = patch }
        if previous.completed, previous.patch == nil, incomingPreview {
            updated.patch?.state = previous.exitCode == nil || previous.exitCode == 0 ? .completed : .failed
        }
        if previous.patch != nil { updated.title = "apply_patch" }
        return updated
    }
}

/// Saved at quit with history on (`SavedChats`): what the item shows and merges by, not its view revision.
extension ChatItem: Codable {
    private enum CodingKeys: String, CodingKey {
        case id, kind, rowID, text, title, output, completed, exitCode, patch, source
        case directory, hiddenPatchRequests, attachments
    }
}

extension ChatItem {
    /// The transcript merge rules (`matches`, `merging`) for a transcript kept outside `ChatSession`: the iPhone's
    /// (Mobile/Chat/MobileTranscript.swift) until the `ChatSession` split lands (docs/ios.md).
    func continues(_ previous: Self) -> Bool { matches(previous) }
    func merged(over previous: Self, historical: Bool) -> Self { merging(previous, historical: historical) }
}

struct ChatTurn: Identifiable, Sendable {
    var id: String { didSet { invalidatePresentation() } }
    var started: Date = Date() { didSet { invalidatePresentation() } }
    var ended: Date? { didSet { invalidatePresentation() } }
    /// A native duration confirms a turn that the assistant already ended. It is not another visible ending.
    var durableEnd: Date?
    var fileOffset: UInt64? { didSet { invalidatePresentation() } }
    var items: [ChatItem] = [] { didSet { itemsRevision = System.uuid(); invalidatePresentation() } }
    private(set) var itemsRevision = System.uuid()
    private(set) var presentationRevision = System.uuid()

    /// Returns true only for the presentation of this end, not a later revision of its persistence time.
    @discardableResult
    mutating func finish(_ record: ChatRecord) -> Bool {
        if let durable = record.durableEnd {
            durableEnd = max(durableEnd ?? durable, durable)
            if ended == record.date { return false }
        }
        ended = record.date
        return true
    }

    mutating func invalidatePresentation() { presentationRevision = System.uuid() }
}

/// Saved at quit with history on (`SavedChats`): the turn and its items, not their view revisions.
extension ChatTurn: Codable {
    private enum CodingKeys: String, CodingKey { case id, started, ended, durableEnd, fileOffset, items }
}

/// The one clock beside "thinking" and "working" (`ChatActivity.started`): since the user's last message that opened a
/// turn, through its subagents and shells and the turns the agent went on with by itself. Read from the transcript, so
/// a rebuilt view, a reconnection and another device show the same time.
struct ChatRequestClock: Equatable {
    /// A request by the turn that opened it.
    struct Request: Equatable {
        let turn: String
        let started: Date
    }
    /// What the request was read from: records that stream into a turn change none of it.
    private struct Source: Equatable {
        let count: Int, first: String?, last: String?, opener: String?, started: Date?, ended: Date?
    }
    private struct Send: Equatable {
        let at: Date, before: String?
    }

    private var source: Source?
    private var request: Request?
    /// The request this device sent, by this device's clock: it does not move once the transcript has it.
    private var sent: Request?
    private var sending: Send?
    /// The turn that was over when the agent began another with nothing left running: until the new turn's records
    /// arrive, the transcript's request is not the one being worked on.
    private var settled: String?

    /// When the request being worked on began; nil where the transcript does not tell it.
    var started: Date? {
        guard let request, settled == nil || settled != source?.last || source?.ended == nil else { return nil }
        return local ? sent?.started : request.started
    }
    /// `started` is this device's time, not the host's.
    var local: Bool { sent != nil && sent?.turn == request?.turn }

    mutating func read(_ turns: [ChatTurn]) {
        let last = turns.last
        let source = Source(count: turns.count, first: turns.first?.id, last: last?.id, opener: last?.opener?.id,
                            started: last?.started, ended: last?.ended)
        guard source != self.source else { return }
        self.source = source
        request = Self.request(turns)
        // The first new request at about the time of the send is the one sent; a page of history read meanwhile is not.
        if let sending, let request, request.turn != sending.before,
           abs(request.started.timeIntervalSince(sending.at)) < 60 {
            sent = Request(turn: request.turn, started: sending.at)
            self.sending = nil
        }
    }

    /// This device sent a prompt that opens a turn; nil once it is settled or failed.
    mutating func submitted(at date: Date?) {
        sending = date.map { Send(at: $0, before: request?.turn) }
    }

    /// A turn began (`fromIdle`: with no subagents or shells left running before it) or none runs.
    mutating func turn(running: Bool, fromIdle: Bool = false) {
        if !running { settled = nil } else if fromIdle { settled = source?.ended == nil ? nil : source?.last }
    }

    /// A turn that begins this soon after the last ended goes on with its work (Codex pursuing a goal).
    static let pause: TimeInterval = 5

    /// The request the last turn works on: that turn if the user's message opened it, else back over the turns the agent
    /// began by itself, because a background task reported or right after the last one. A turn that woke later (a
    /// schedule) is a request of its own.
    static func request(_ turns: [ChatTurn]) -> Request? {
        var index = turns.count - 1
        guard index >= 0, turns[index].opener != nil else { return nil }
        while true {
            let turn = turns[index], opener = turn.opener
            let dated = turn.started.timeIntervalSince1970 > 0
            let began = dated ? turn.started : opener?.source?.time_ms.map { Date(timeIntervalSince1970: Double($0) / 1000) }
            if opener?.kind == .user { return began.map { Request(turn: turn.id, started: $0) } }
            let reported = opener?.source?.reportsTask == true
            let previous = index > 0 ? turns[index - 1] : nil
            let follows = dated && previous?.ended.map { turn.started.timeIntervalSince($0) <= pause } == true
            guard reported || follows else { return began.map { Request(turn: turn.id, started: $0) } }
            // What it reports on began in a turn that is not loaded.
            guard index > 0 else { return nil }
            index -= 1
        }
    }
}

private extension ChatTurn {
    /// What opened it: its first item that is not a mere notice (a model change).
    var opener: ChatItem? { items.first { $0.kind != .notice || $0.source?.reportsTask == true } ?? items.first }
}

/// Grok's always-approve mode: it runs everything without asking, and keeps that for later sessions. Both apps ask once
/// more before they choose it from a card, and say so for as long as it is on.
enum AlwaysApprove {
    /// The option's id on a card, and the mode the helper reports (helper/bin/src/parts/chat/grok/screen.rs `ALWAYS`).
    static let id = "always-approve"
    static let choice = "Don’t ask again…"
    static let confirm = "Run everything without asking"
    static let receipt = "Allowed, and no longer asks"
    static func question(_ agent: String) -> String { "Let \(agent) run everything without asking?" }
    static func explanation(_ agent: String) -> String {
        "This allows the request and every later command and edit, in new \(agent) sessions too. Send /always-approve to turn it off."
    }
    static func notice(_ agent: String) -> String { "\(agent) runs everything without asking · /always-approve turns it off" }
}

@MainActor @Observable
/// A helper interaction (permission or questions): the producer owns expiry; `complete` receives the
/// decision and any answers.
final class PendingApproval: Identifiable {
    enum Decision: String { case allow, deny, terminal, expired }
    let id: UUID = System.uuid()
    let key: String
    let interaction: String?
    let operation: String
    /// The tool record and turn the approval belongs to, when the producer names them.
    let item: ChatItem?
    let turnID: String?
    /// The transcript item of the tool call this request is about, when the hook named one.
    let toolItemID: String?
    /// The turn that was last when the request arrived: where its receipt goes once decided when no
    /// tool call claims it (a native panel names none), not after every later turn.
    let anchorTurnID: String?
    /// The last item of that turn when the request arrived, while the turn ran: its receipt follows it. Nil when the
    /// turn had already ended.
    let anchorItemID: String?
    let questions: ClaudeQuestions?
    let questionDraft: ClaudeQuestionDraft?
    /// The option that allows more of its kind until the agent's session ends, when the request offers one, and what it
    /// allows in the agent's words.
    let sessionOption: Int?
    let sessionScope: String?
    /// The option that ends the agent's questions for good (`AlwaysApprove`), when the request offers one.
    let alwaysOption: Int?
    /// The option chosen instead of plain Allow or Deny.
    private(set) var chosenOption: Int?
    private(set) var answers: [String: String]?
    /// Present only for an explicit native-draft submission; string-payload callers keep their own semantics.
    private(set) var structuredAnswers: [HelperChat.Answer]?
    private(set) var decision: Decision?
    /// When the producer retires it unanswered, as far as the app knows (Claude's questions: 180 s from their arrival
    /// here); the card counts down its last minute. Nil when the producer names no limit.
    var expires: Date?
    @ObservationIgnored private let complete: (PendingApproval) -> Void
    init(key: String, interaction: String? = nil, operation: String, item: ChatItem? = nil, turnID: String? = nil, toolItemID: String? = nil,
         anchorTurnID: String? = nil, anchorItemID: String? = nil, questions: ClaudeQuestions? = nil,
         sessionOption: Int? = nil, sessionScope: String? = nil, alwaysOption: Int? = nil, complete: @escaping (PendingApproval) -> Void) {
        self.key = key
        self.interaction = interaction
        self.operation = operation
        self.item = item
        self.turnID = turnID
        self.toolItemID = toolItemID
        self.anchorTurnID = anchorTurnID
        self.anchorItemID = anchorItemID
        self.complete = complete
        self.questions = questions
        self.sessionOption = sessionOption
        self.sessionScope = sessionScope
        self.alwaysOption = alwaysOption
        questionDraft = questions.map(ClaudeQuestionDraft.init)
    }
    var pending: Bool { decision == nil }

    /// Where a decided request's receipt goes in its turn, on the Mac and the iPhone: after this item of `items`, its
    /// tool call or else what the agent had last written when it asked, so it reads in order with what came after.
    /// Nil at the turn's end: while pending (it waits by the composer), or when nothing says where it belongs.
    func receiptIndex(in items: [ChatItem]) -> Int? {
        guard !pending else { return nil }
        if let toolItemID, let call = items.lastIndex(where: { $0.id == toolItemID }) { return call }
        let anchor = anchorItemID.flatMap { id in items.lastIndex { $0.id == id } }
        // The same command may run more than once: this request's call is the first from the anchor on, else the latest.
        if let item {
            let calls = items.indices.filter { items[$0].kind == .tool && items[$0].title == item.title && items[$0].text == item.text }
            if let call = anchor.map({ anchor in calls.first { $0 >= anchor } }) ?? calls.last { return call }
        }
        // The item it followed can be replaced once the agent's record is read: the turn's last step is nearest then.
        return anchor ?? (anchorItemID == nil ? nil : items.lastIndex { $0.kind == .tool })
    }

    func retire() { decision = .expired }
    func resolve(_ value: Decision, forSession: Bool = false, history: SafetyHistory = .shared) {
        guard decision == nil else { return }
        // Questions require the explicit, complete answer payload below.
        guard questions == nil || value != .allow else { return }
        if value == .allow, forSession { chosenOption = sessionOption }
        decision = value
        if questions == nil, value != .expired {
            let choice: SafetyRecord.Choice = switch value {
            case .allow: forSession ? .session : .allow
            case .deny: .deny
            case .terminal: .terminal
            case .expired: .deny
            }
            history.record(.approval, choice, scope: interaction ?? key, operation: operation)
        }
        complete(self)
    }
    /// Allows this and everything after it. The caller has asked once more.
    func resolveAlways(history: SafetyHistory = .shared) {
        guard decision == nil, questions == nil, let alwaysOption else { return }
        chosenOption = alwaysOption
        decision = .allow
        history.record(.approval, .enabled, scope: interaction ?? key, operation: operation)
        complete(self)
    }
    /// Freeze both the receipt and the typed wire answers before invoking delivery.
    func answerDraft() {
        guard decision == nil, let snapshot = questionDraft?.replySnapshot else { return }
        answers = snapshot.displayAnswers
        structuredAnswers = snapshot.responses
        decision = .allow
        complete(self)
    }
    func answer(_ answers: [String: String]) {
        guard decision == nil, questions?.accepts(answers) == true else { return }
        self.answers = answers; decision = .allow
        complete(self)
    }
}

/// One step of a tool group as its run chart draws it: cheap facts read from the item, never its formatted payload,
/// so a collapsed group of thousands of tools parses nothing.
struct ChatToolStep: Equatable, Sendable {
    enum Kind: Sendable { case edit, web, other, think }
    let kind: Kind
    let failed: Bool
    /// Seconds since the step before it (the group's message for the first). A step keeps one recorded time (its
    /// result's for Claude, its call's for Codex), so this is the gap between steps; nil when a time is unknown.
    let seconds: TimeInterval?

    init(kind: Kind, failed: Bool = false, seconds: TimeInterval? = nil) {
        self.kind = kind; self.failed = failed; self.seconds = seconds
    }

    init(_ item: ChatItem, seconds: TimeInterval?) {
        kind = Self.kind(of: item)
        failed = (item.exitCode.map { $0 != 0 } ?? false) || Self.refused(item.patch?.state)
        self.seconds = seconds
    }

    /// The step `item` recorded at `time`, after a step (or the group's message) at `previous`. Without the message's
    /// time the first step counts as instant, so the group still spans its first to its last step.
    init(_ item: ChatItem, time: Date?, after previous: Date?, first: Bool) {
        let seconds: TimeInterval? = if let time {
            previous.map { max(0, time.timeIntervalSince($0)) } ?? (first ? 0 : nil)
        } else { nil }
        self.init(item, seconds: seconds)
    }

    private static func refused(_ state: ChatPatch.State?) -> Bool {
        switch state {
        case .failed, .declined: true
        default: false
        }
    }

    /// The operations a step chart tells apart: edits and web browsing. Rows of every group are built from this, so
    /// it reads the title without allocating (`WebToolPresentation.matches`, `ChatPatch.isPatchOperation` and a
    /// last-component `write_file`, in one pass).
    nonisolated static func kind(of item: ChatItem) -> Kind {
        if item.kind == .reasoning { return .think }
        let title = item.title
        switch title {
        case "WebSearch", "WebFetch": return .web
        case "Edit", "MultiEdit", "Write": return .edit
        default: break
        }
        // The names below are short: a longer last component is another tool, and a short one lowercases inline.
        let name = title.lastIndex(of: ".").map { title[title.index(after: $0)...] } ?? title[...]
        let lowered = name.utf8.count <= 11 ? name.lowercased() : ""
        if lowered == "web__run" || (lowered == "run" && title.utf8.count == 7 && title.lowercased() == "web.run") { return .web }
        if item.patch != nil { return .edit }
        switch lowered {
        case "apply_patch", "patch", "write_file": return .edit
        default: return .other
        }
    }

    /// The steps of `items` recorded at `times`, the first timed from `start`.
    static func steps(_ items: [ChatItem], times: [Date?], start: Date?) -> [ChatToolStep] {
        var previous = start, steps: [ChatToolStep] = []
        steps.reserveCapacity(items.count)
        for (item, time) in zip(items, times) {
            steps.append(ChatToolStep(item, time: time, after: previous, first: steps.isEmpty))
            previous = time
        }
        return steps
    }
}

/// A group's steps, worked out the first time its header or timeline reads them: building a long history's rows times
/// no step of a group that never shows.
final class ChatToolSteps {
    private var source: (() -> [ChatToolStep])?
    private var computed: (steps: [ChatToolStep], elapsed: TimeInterval?)?

    init(_ steps: [ChatToolStep]) { computed = (steps, Self.elapsed(steps)) }
    init(_ source: @escaping () -> [ChatToolStep]) { self.source = source }

    var value: (steps: [ChatToolStep], elapsed: TimeInterval?) {
        if let computed { return computed }
        let steps = source?() ?? []
        let value = (steps, Self.elapsed(steps))
        computed = value; source = nil
        return value
    }

    private static func elapsed(_ steps: [ChatToolStep]) -> TimeInterval? {
        steps.isEmpty || steps.contains { $0.seconds == nil } ? nil : steps.reduce(0) { $0 + ($1.seconds ?? 0) }
    }
}

struct ChatToolGroup: Identifiable {
    let id: String
    let children: [ChatTranscriptRow]
    private let timing: ChatToolSteps
    /// One per child, for the header's run chart and the expanded timeline.
    var steps: [ChatToolStep] { timing.value.steps }
    /// The group's run time when every step's time is known.
    var elapsed: TimeInterval? { timing.value.elapsed }
    // Separate from the stable disclosure identity. A rebuilt cached group
    // refreshes its summary without hashing every child's revision during draw.
    let presentationID: UUID = System.uuid()

    init(id: String, children: [ChatTranscriptRow], steps: [ChatToolStep] = []) {
        self.id = id; self.children = children; timing = ChatToolSteps(steps)
    }

    init(id: String, children: [ChatTranscriptRow], steps: @escaping () -> [ChatToolStep]) {
        self.id = id; self.children = children; timing = ChatToolSteps(steps)
    }
}

/// A sent message's trip from the composer (or its queue row) to where it shows next: its bubble in the transcript or
/// its queue row. The Mac draws it over the chat (ChatSendFlightLayer) and hides the destination until it lands.
/// A running subagent as the chat shows it: what the helper reports, and when it started on this device's clock.
struct ChatSubagent: Identifiable, Equatable, Sendable {
    let id: String
    let kind: String
    var name: String? = nil
    var tokens: UInt64? = nil
    /// The host's start time; else when this app first saw it (a helper that sends no time).
    var started: Date

    /// The reported agents, each keeping the start it had in `previous` when the helper sends none, so an
    /// unchanged report compares equal.
    static func merge(_ agents: [HelperChat.Agent], previous: [ChatSubagent], now: Date = .now) -> [ChatSubagent] {
        agents.map { agent in
            let started = agent.started_ms.map { Date(timeIntervalSince1970: Double($0) / 1000) }
                ?? previous.first { $0.id == agent.id }?.started ?? now
            return ChatSubagent(id: agent.id, kind: agent.kind, name: agent.name, tokens: agent.tokens, started: started)
        }
    }
}

/// A running background shell as the chat shows it: what the helper reports, and when it started on this device's clock.
struct ChatShell: Identifiable, Equatable, Sendable {
    let id: String
    var name: String? = nil
    var command: String? = nil
    /// The host's start time; else when this app first saw it.
    var started: Date

    /// "Serve the docs": what the agent said it does, else its command.
    var title: String { name ?? command ?? "Background shell" }
    /// Its command under the description; nil when the command is already the title.
    var detail: String? { name == nil ? nil : command }

    /// The reported shells, each keeping the start it had in `previous` when the helper sends none.
    static func merge(_ shells: [HelperChat.Shell], previous: [ChatShell], now: Date = .now) -> [ChatShell] {
        shells.map { shell in
            let started = shell.started_ms.map { Date(timeIntervalSince1970: Double($0) / 1000) }
                ?? previous.first { $0.id == shell.id }?.started ?? now
            return ChatShell(id: shell.id, name: shell.name, command: shell.command, started: started)
        }
    }
}

struct ChatSendFlight: Equatable {
    enum Place: Hashable { case composer, queued(UUID), prompt(String) }
    let id: UUID
    let text: String
    let from: Place
    let to: Place
    /// Where the text sat when it left, in the chat's flight space; the destination is followed as it moves.
    let source: CGRect
    let started: TimeInterval
}

/// Where the places a message flies between are laid out, in the chat's flight space. Written from layout, read by the
/// flight each frame; nothing observes it.
@MainActor final class ChatFlightFrames {
    static let space: String = "chat-send-flight"
    private var frames: [ChatSendFlight.Place: CGRect] = [:]
    #if canImport(AppKit)
    weak var coordinateView: NSView?
    private final class NativeAnchor {
        weak var view: NSView?
        init(_ view: NSView) { self.view = view }
    }
    private var nativeAnchors: [ChatSendFlight.Place: NativeAnchor] = [:]
    func register(_ place: ChatSendFlight.Place, view: NSView, absorbing: Bool) {
        nativeAnchors[place] = NativeAnchor(view)
        if absorbing { self.absorbing.insert(place) } else { self.absorbing.remove(place) }
    }
    func unregister(_ place: ChatSendFlight.Place, view: NSView) {
        guard nativeAnchors[place]?.view === view else { return }
        nativeAnchors.removeValue(forKey: place)
        absorbing.remove(place)
    }
    #endif
    /// Places laid out only as the folded queue's count, not as the message's own row: a flight there sinks into the
    /// count and fades instead of landing as text.
    private var absorbing: Set<ChatSendFlight.Place> = []
    /// When each flight set off: the first frame its destination was laid out.
    var departures: [UUID: TimeInterval] = [:]
    subscript(place: ChatSendFlight.Place) -> CGRect? {
        get {
            #if canImport(AppKit)
            if let view = nativeAnchors[place]?.view {
                guard let coordinateView, view.window != nil, view.window === coordinateView.window else { return nil }
                return view.convert(view.bounds, to: coordinateView)
            }
            #endif
            return frames[place]
        }
        set { frames[place] = newValue; if newValue == nil { absorbing.remove(place) } }
    }
    func absorbs(_ place: ChatSendFlight.Place) -> Bool { absorbing.contains(place) }
    func report(_ place: ChatSendFlight.Place, at frame: CGRect, absorbing: Bool) {
        frames[place] = frame
        if absorbing { self.absorbing.insert(place) } else { self.absorbing.remove(place) }
    }
    /// A place's anchor left: forgotten unless another anchor has reported it since (the queue opening swaps the
    /// count's anchor for the row's, in either order).
    func withdraw(_ place: ChatSendFlight.Place, at frame: CGRect) {
        guard frames[place] == frame else { return }
        self[place] = nil
    }
}

/// Settings › Chat mode's Tool steps, when a group's steps are listed (`ChatSession.toolSteps`) until the user opens or
/// closes it: never, while the agent works on them, or always.
enum ChatStepsListed: String, Codable, TitledChoice, Sendable {
    /// Saved as "current", the name it had while it showed the current step alone.
    case collapsed, working = "current", all
    var id: Self { self }
    var title: String {
        switch self { case .collapsed: "Collapsed"; case .working: "While working"; case .all: "All steps" }
    }
}

/// How much of a listed group shows until the user asks for the rest.
enum ChatStepsShown {
    static let limit = 4
    /// How much of the thought that stands in for the message shows until the user asks for all of it, in characters.
    static let openingLength = 960
    /// Its beginning, cut at a word; nil when it shows whole.
    static func opening(_ text: String) -> String? {
        guard text.utf8.count > openingLength,
              let end = text.index(text.startIndex, offsetBy: openingLength, limitedBy: text.endIndex), end < text.endIndex else { return nil }
        let start = text[..<end]
        let word = text[end].isWhitespace ? nil : start.lastIndex(where: \.isWhitespace)
        return String(word.map { start[..<$0] } ?? start).trimmingCharacters(in: .whitespacesAndNewlines) + "…"
    }
    /// The row before step `id` that stands for the steps left out there.
    static func earlier(_ id: String) -> String { "earlier-steps:" + id }
}

/// How the steps the agent worked on leave: they stay listed a moment, then fold under their group's header.
enum ChatStepsFold {
    /// A finished reply's landing motion ends first.
    @MainActor static var delay: TimeInterval = 1.2
    /// How soon steps the reader held fold once they are back at the end.
    static let returnDelay: TimeInterval = 0.3
}

struct ChatTranscriptRow: Identifiable {
    let id: String
    let item: ChatItem?
    let approval: PendingApproval?
    var group: ChatToolGroup? = nil
    var toolGroupID: String? = nil
    var turnID: String? = nil
    var bubbleStart: Bool = true
    var bubbleEnd: Bool = true
    var workedFor: TimeInterval? = nil
    var replyTime: Date? = nil
    /// When a message was sent or received, for the radio log's time column; nil when unknown.
    var time: Date? = nil
    /// The agent's last message in a finished turn: the radio log signs it off with "out".
    var signsOff: Bool = false
    /// The reply placeholder (`ChatSession.pendingReply`): an empty assistant bubble.
    var placeholder: Bool = false
    /// The thought the turn at work starts with, before the agent wrote anything: it stands in for the message, open until
    /// there is one or the user closes it (`ChatSession.thoughtIsExpanded`).
    var opening: Bool = false
    /// A shown step of a tool group: its place on the expanded group's timeline.
    var timeline: Timeline? = nil
    /// How many steps of its group (`toolGroupID`) the row stands for: a button that lists them all (`ChatStepsShown`).
    var earlierSteps: Int? = nil
    /// Those are thoughts: the group lists nothing else (`ChatSession.thoughtsOnly`).
    var earlierThoughts: Bool = false

    struct Timeline {
        let step: ChatToolStep
        let first: Bool
        let last: Bool
        /// The live group's last step, still running: it shows no time yet.
        var running = false
    }

    /// How many adjacent notices with this text the row stands for (`ChatNoticeFold`).
    var repeats: Int = 1
}

/// Claude Code writes every interim report of a background agent ("… is waiting on its own background work") as a turn
/// of its own, dozens in a row while the agent waits. In a run of adjacent notices, a text already shown folds into its
/// first row, which keeps its place and identity and counts the rest; anything else between two notices ends the run.
enum ChatNoticeFold {
    static func fold<Row>(_ rows: [Row], text: (Row) -> String?, merge: (inout Row, Row) -> Void) -> [Row] {
        var folded: [Row] = [], shown: [String: Int] = [:]
        folded.reserveCapacity(rows.count)
        for row in rows {
            guard let notice = text(row) else {
                if !shown.isEmpty { shown.removeAll(keepingCapacity: true) }
                folded.append(row)
                continue
            }
            if let first = shown[notice] { merge(&folded[first], row) }
            else { shown[notice] = folded.count; folded.append(row) }
        }
        return folded
    }

    /// What a row draws after its notice.
    static func count(_ repeats: Int) -> String { repeats > 1 ? " ×\(repeats)" : "" }
}

struct ChatQueuedMessage: Identifiable {
    let id: UUID = System.uuid()
    var text: String
    #if canImport(AppKit)
    var process: AgentProcess?
    #endif
    var binding: HelperChat.Binding? = nil
    var host: String? = nil
    var delivery: ChatDraftDelivery? = nil
    var isCommand: Bool = false
    var conversation: String? = nil
    var generation: UUID? = nil
    var pause: ChatQueuePauseReason? = nil
    var native: HelperChat.Queued? = nil
    /// Being added to the native queue.
    var pending: Bool = false
    /// The host's queue refused it: this Mac sends it itself.
    var local: Bool = false
    /// This Mac handed it to the host's queue: turning Chat off takes it back (`ChatCoordinator.withdrawQueued`).
    var handed: Bool = false
    /// Files it carries (`ChatDraft.attachments`); a native row's attachment previews as placeholders. Such a
    /// message is not edited here: the helper keeps attachment rows read-only, and an edit would drop them.
    var attachments: [ChatAttachment] = []
    /// Its tries while the agent refuses it for a reason that passes (`ChatRetry`).
    var retry = ChatRetry.message
    /// Set when its delivery is uncertain: the transcript may still show it arrived.
    var unsettled: ChatUnsettled? = nil
    /// Not yet accepted by a native queue; the app delivers or uploads it.
    var held: Bool { native == nil }
    var editable: Bool { native?.editable ?? true }

    #if canImport(AppKit)
    @MainActor func matches(_ session: ChatSession) -> Bool {
        process == session.process && host == session.host
            && (binding == nil || ChatProcessIdentity(pid: binding?.pid, start: binding?.start, executable: binding?.executable)
                .matches(pid: session.binding?.pid, start: session.binding?.start, executable: session.binding?.executable))
            && (generation == nil || generation == session.queueGeneration)
            && (conversation == nil || conversation == session.sessionID)
    }
    #endif
}

/// A setting's choices, each with the title Settings lists it by (a dropdown on the Mac, a picker on iPhone).
protocol TitledChoice: CaseIterable, Identifiable, Equatable {
    var title: String { get }
}

/// What the composer's send (Return, the send button's tap) does with a message while the agent works: queue it for
/// after the turn, or steer it into the turn. The other way stays one key away (⌥⌘⏎, send's long press). Mac:
/// Settings › Features › Chat mode; iPhone: Settings › Chat.
enum ChatSendWhileWorking: String, Codable, TitledChoice, Sendable {
    case queue, steer
    var id: Self { self }
    var title: String { self == .queue ? "Queue" : "Steer" }
}

/// What a tab shows when an agent starts in its terminal and Chat finds it (Mac: Settings › Features › Chat mode;
/// iPhone: Settings › Chat, for an agent tab opened from Spaces). The tab's Chat switch shows the other.
enum ChatAgentStart: String, Codable, TitledChoice, Sendable {
    case chat, terminal
    var id: Self { self }
    var title: String { self == .chat ? "Chat" : "Terminal" }
}

/// Esc in a single-line draft while the agent works (a hardware keyboard on iPhone) stops only when pressed again
/// within a second, so a stray Esc never interrupts. The Stop button always stops at once.
enum ChatEscapeStop {
    /// How long the first press waits for the second.
    static let window: TimeInterval = 1
}

/// Only transport failures proven to precede any input may retry automatically.
struct ChatInputNotSent: LocalizedError {
    let errorDescription: String?
    let cause: any Error
    init(_ error: Error) { errorDescription = error.localizedDescription; cause = error }

    static func deliveryUncertain(_ error: Error, started: Bool) -> Bool {
        guard started, !(error is ChatInputNotSent) else { return false }
        if let delivery = error as? HelperChat.Delivery { return delivery.uncertain }
        // A helper's refusal typed nothing unless it says `uncertain` (core api.rs Multiplexer.keys);
        // a connection that ended after the request may have lost the reply to a send that ran.
        if let failure = error as? HelperFailure {
            return ChatDeliveryPolicy.isUncertainHelperCode(failure.code)
        }
        return true
    }
}

/// Short-lived presentation receipts distinguish live insertions from history,
/// streaming revisions, and lazy rows being mounted again while scrolling.
@MainActor final class ChatTranscriptArrivals {
    final class Receipt {
        let time: TimeInterval
        private(set) var consumed = false
        init(time: TimeInterval) { self.time = time }
        func eligible(since opened: TimeInterval, now: TimeInterval = ProcessInfo.processInfo.systemUptime) -> Bool {
            !consumed && time >= opened && now - time < 0.5
        }
        func consume(since opened: TimeInterval) -> Bool {
            guard eligible(since: opened) else { return false }
            consumed = true
            return true
        }
    }
    private var receipts: [String: Receipt] = [:]
    /// Each entrance glides and fades the transcript for a few frames, and every frame re-lays it out. In a burst
    /// of live rows only the first in this interval moves; the rest appear in place, joining a glide still running.
    var burstInterval: TimeInterval = 1
    private var lastMotion = -Double.infinity
    /// Whether a live row arriving now gets an entrance; one that does starts a new interval.
    func admitsMotion(now: TimeInterval = ProcessInfo.processInfo.systemUptime) -> Bool {
        guard now - lastMotion >= burstInterval else { return false }
        lastMotion = now
        return true
    }
    /// The user's own prompt always enters, and starts an interval like any entrance.
    func noteMotion(now: TimeInterval = ProcessInfo.processInfo.systemUptime) { lastMotion = now }
    func record(_ id: String, now: TimeInterval = ProcessInfo.processInfo.systemUptime) {
        receipts = receipts.filter { now - $0.value.time < 0.5 }
        if receipts[id] == nil { receipts[id] = Receipt(time: now) }
    }
    func receipt(for id: String) -> Receipt? { receipts[id] }
    /// A group header that a live row just created enters with it instead of popping in above it.
    func recordGroup(_ id: String, forming children: [String], now: TimeInterval = ProcessInfo.processInfo.systemUptime) {
        guard children.contains(where: { receipts[$0].map { !$0.consumed && now - $0.time < 0.5 } == true }) else { return }
        record(id, now: now)
    }
    func reset() { receipts.removeAll(); lastMotion = -Double.infinity }
}

actor ChatSearch {
    struct Document: Equatable, Sendable {
        let id: String
        let row: String
        let label: String
        let text: String
    }
    struct Match: Equatable, Sendable {
        let document: Document
        let range: NSRange
        var id: String { "\(document.id):\(range.location)" }
        var excerpt: (text: String, range: NSRange) {
            let text = document.text
            guard let match = Range(range, in: text) else { return ("", NSRange(location: 0, length: 0)) }
            // Keep the matched text complete, with one short line of context on either side.
            let start = text.index(match.lowerBound, offsetBy: -80, limitedBy: text.startIndex) ?? text.startIndex
            let end = text.index(match.upperBound, offsetBy: 80, limitedBy: text.endIndex) ?? text.endIndex
            let context = String(text[start..<end])
            let offset = text[start..<match.lowerBound].utf16.count
            return (context, NSRange(location: offset, length: range.length))
        }
    }
    private var query = ""
    private var cache: [String: (Document, [Match])] = [:]
    func matches(_ documents: [Document], query: String) throws -> [Match] {
        if self.query != query { cache = [:]; self.query = query }
        guard !query.isEmpty else { return [] }
        var result: [Match] = [], retained: Set<String> = []
        for document in documents {
            try Task.checkCancellation()
            retained.insert(document.id)
            if cache[document.id]?.0 != document {
                var matches: [Match] = [], start = document.text.startIndex
                while start < document.text.endIndex,
                      let range = document.text.range(of: query, options: .caseInsensitive, range: start..<document.text.endIndex) {
                    try Task.checkCancellation()
                    matches.append(.init(document: document, range: NSRange(range, in: document.text)))
                    start = range.upperBound
                }
                cache[document.id] = (document, matches)
            }
            result.append(contentsOf: cache[document.id]!.1)
        }
        cache = cache.filter { retained.contains($0.key) }
        return result
    }
}

// The Mac app's per-surface session and its view state (docs/ios.md: the ChatSession split is deferred).
#if canImport(AppKit)
@MainActor @Observable
final class ChatSession: Identifiable {
    struct Presentation {
        let draft: String
        let showChat: Bool
        let manualViewChoice: Bool
        let expanded: Set<String>
        let expandedToolGroups: Set<String>
        var toolGroupIdentities: [String: String] = [:]
        var collapsedToolGroups: Set<String> = []
        var collapsedLiveTools: Set<String> = []
        let scrollAnchor: String?
        let scrollPosition: ChatScrollPosition.Anchor?
        let atBottom: Bool
    }
    let id: UUID // stable terminal tab ID
    let terminalSearch: ContentSearch = ContentSearch()
    let search: ContentSearch = ContentSearch()
    @ObservationIgnored var searchIndex: ChatSearch = ChatSearch()
    var searchMatches: [ChatSearch.Match] = []
    var searchMatch: ChatSearch.Match? {
        guard search.visible, let index = search.selected, searchMatches.indices.contains(index) else { return nil }
        return searchMatches[index]
    }
    var searchDocuments: [ChatSearch.Document] {
        transcriptRows.flatMap { [$0] + ($0.group?.children ?? []) }.flatMap { row in
            guard let item = row.item ?? row.approval?.item else {
                return row.approval.map { [ChatSearch.Document(id: row.id, row: row.id, label: "Permission", text: $0.operation)] } ?? []
            }
            // A thought's title is never shown.
            var fields = [("title", "Tool", item.kind == .reasoning ? "" : item.title),
                          ("text", item.kind == .tool ? "Tool input" : "Message", item.text),
                          ("output", "Tool output", item.output)]
            if let patch = item.patch, !patch.documents.isEmpty {
                fields.removeAll { $0.0 == "text" }
                fields += patch.documents.enumerated().map { ("patch-\($0.offset)", $0.element.path, $0.element.diff) }
            }
            return fields.filter { !$0.2.isEmpty }.map { .init(id: row.id + ":" + $0.0, row: row.id, label: $0.1, text: $0.2) }
        }
    }
    var sessionID: String? {
        didSet { if sessionID == nil, oldValue != nil { draftCollection.beginProvisional() } }
    }
    /// The bound agent on this Mac (nil for an agent on an SSH host).
    var process: AgentProcess?
    /// The helper's binding: the agent's process identity on whichever host runs it.
    var binding: HelperChat.Binding?
    var helper: HelperChat?
    @ObservationIgnored var helperTask: Task<Void, Never>?
    /// The upload of a held row to the host's queue, while it runs: Stop waits for it, so the
    /// helper stops what it was just given instead of receiving it after the stop.
    @ObservationIgnored var upload: Task<Void, Never>?
    var helperTitle: String?
    var helperEarlier: String?
    /// The SSH host a remote agent runs on (its helper's link); nil on this Mac.
    var host: String?
    /// Positions given to helper records so far (they arrive in transcript order); see receiveHelper.
    var helperCommands: [String] = []
    var agentTitle: String { helperTitle ?? "Agent" }
    var supportsQueue: Bool { helper != nil }
    var agentID: String = "codex"
    var discoveryBlocked: Bool = false
    var loadingHistory: Bool = false
    var hasEarlier: Bool = false
    var loadingEarlier: Bool = false
    var earlierError: String?
    var historyRevision: Int = 0
    var hasNewMessages: Bool = false { didSet { if !hasNewMessages, finishedUnseen { finishedUnseen = false } } }
    /// A turn ended while its output was not in sight, and nobody has looked since: the tab keeps its unread mark even
    /// when the queue already sent the next message and the agent works again (`AgentActivity`). Seeing the output
    /// (`hasNewMessages` cleared) clears it.
    var finishedUnseen: Bool = false
    /// Chat shows a transcript and composer rather than the setup placeholder.
    var hasConversation: Bool { hasOpenedChat || sessionID != nil || active || !draft.isEmpty }
    @ObservationIgnored let scrollPosition: ChatScrollPosition = ChatScrollPosition()
    @ObservationIgnored private var toolGroupIdentities: [String: String] = [:]
    var promptBoundary: ChatPromptBoundary? {
        didSet {
            if let promptBoundary, optimisticPrompt != nil { optimisticPromptBoundary = promptBoundary }
        }
    }
    var optimisticPrompt: ChatItem? {
        didSet {
            cachedRows = nil; cachedVisibleRows = nil; releaseTranscript(.reading)
            if let optimisticPrompt, oldValue?.id != optimisticPrompt.id, showChat, atBottom {
                transcriptArrivals.noteMotion()
                transcriptArrivals.record(optimisticPrompt.id)
                scrollPosition.expectArrival()
            }
            if optimisticPrompt == nil {
                optimisticPromptBoundary = nil; optimisticPromptDelivered = false; optimisticPromptRetained = false
            }
        }
    }
    @ObservationIgnored var optimisticPromptBoundary: ChatPromptBoundary?
    @ObservationIgnored var optimisticPromptRetained: Bool = false
    @ObservationIgnored var optimisticPromptDelivered: Bool = false
    var turns: [ChatTurn] = [] {
        didSet {
            cachedRows = nil; cachedVisibleRows = nil
            holdWhileReading(oldValue)
            updateClock { $0.read(turns) }
        }
    }
    var approvals: [PendingApproval] = [] { didSet { cachedRows = nil; cachedVisibleRows = nil; releaseTranscript(.reading) } }
    private struct PatchPair: Hashable { let wrapper: UUID; let patch: UUID }
    @ObservationIgnored private var patchPairs: [PatchPair: (collapse: Bool, hidden: Set<String>)] = [:]
    private struct TurnRows {
        let revision: UUID
        /// Whether its first steps show under an earlier turn, and the revisions of those whose first steps it shows.
        let lends: Bool, borrowed: [UUID]
        let itemsRevision: UUID
        let displayedItems: [ChatItem]
        let rows: [ChatTranscriptRow]
        let groupIDs: Set<String>
        let toolRevisions: Set<UUID>
    }
    /// Keep prepared rows with the retained turns, rather than evicting all
    /// transforms once a conversation crosses a fixed number of turns.
    private struct TurnRowsCache: ExpressibleByDictionaryLiteral {
        private var entries: [String: TurnRows] = [:]
        private var toolReferences: [UUID: Int] = [:]
        private(set) var toolRevisions: Set<UUID> = []
        var count: Int { entries.count }

        init(dictionaryLiteral elements: (String, TurnRows)...) {
            for (id, rows) in elements { self[id] = rows }
        }

        subscript(id: String) -> TurnRows? {
            get { entries[id] }
            set {
                if let old = entries[id] {
                    for revision in old.toolRevisions {
                        if toolReferences[revision] == 1 {
                            toolReferences.removeValue(forKey: revision)
                            toolRevisions.remove(revision)
                        } else { toolReferences[revision, default: 0] -= 1 }
                    }
                }
                if let newValue {
                    for revision in newValue.toolRevisions {
                        toolReferences[revision, default: 0] += 1
                        toolRevisions.insert(revision)
                    }
                }
                entries[id] = newValue
            }
        }

        mutating func retain(_ turnIDs: Set<String>) {
            for id in entries.keys.filter({ !turnIDs.contains($0) }) { self[id] = nil }
        }
    }
    @ObservationIgnored private var displayedTurns: TurnRowsCache = [:]
    /// The shared shaping (`ChatPatch.displayedItems`), its pairings cached by presentation.
    private func displayedItems(_ items: [ChatItem], turnID: String) -> [ChatItem] {
        ChatPatch.displayedItems(items, turnID: turnID) { wrapper, patch in
            let key = PatchPair(wrapper: wrapper.presentationID, patch: patch.presentationID)
            if let cached = patchPairs[key] { return cached }
            let match = ChatPatch.pairing(wrapper: wrapper, patch: patch)
            if patchPairs.count >= 4096 { patchPairs.removeAll(keepingCapacity: true) }
            patchPairs[key] = match
            return match
        }
    }
    @ObservationIgnored private var cachedRows: [ChatTranscriptRow]?
    /// The reply placeholder (ChatPendingReply.swift): the empty reply bubble shown once the agent acknowledged a prompt,
    /// until its first content takes over its row.
    var pendingReply: ChatPendingReply? { didSet { cachedRows = nil; cachedVisibleRows = nil; releaseTranscript(.reading) } }
    /// The reply that took over the placeholder's row, while its halo settles; the composer has the activity back after.
    var landedReply: ChatLandedReply?
    /// Whether the placeholder's bubble is in the transcript's view (the transcript document reports it while the
    /// placeholder shows). Scrolled away, the composer keeps the activity.
    var replyBubbleInView: Bool = true
    /// Armed by a sent prompt: the placeholder shows once both the delay passed and the agent acknowledged.
    private var replyArm: (afterTurn: String?, delayed: Bool, token: UUID)?
    @ObservationIgnored private var cachedVisibleRows: [ChatTranscriptRow]?
    @ObservationIgnored let toolLayouts: ChatToolLayoutCache = ChatToolLayoutCache()
    @ObservationIgnored let transcriptArrivals: ChatTranscriptArrivals = ChatTranscriptArrivals()
    /// Live replies typing out as they stream (`ChatTypingReveals`): presentation only, never saved.
    @ObservationIgnored let typingReveals: ChatTypingReveals = ChatTypingReveals()
    /// The message flying to its bubble or queue row now, if any.
    var sendFlight: ChatSendFlight?
    @ObservationIgnored let flightFrames: ChatFlightFrames = ChatFlightFrames()
    /// Queue rows a flight carried their message out of: they stay hidden while it sends.
    @ObservationIgnored var flownQueuedIDs: Set<UUID> = []
    var expandedToolGroups: Set<String> = [] {
        didSet {
            cachedVisibleRows = nil; releaseTranscript(.reading)
        }
    }
    var collapsedToolGroups: Set<String> = [] { didSet { cachedVisibleRows = nil; releaseTranscript(.reading) } }
    /// The groups that list every step, not only the newest (`ChatStepsShown`), until they close.
    private(set) var unabridgedToolGroups: Set<String> = [] { didSet { cachedVisibleRows = nil; releaseTranscript(.reading) } }
    /// Listed groups show their thoughts and no other step: a toggle in their headers, one for the whole chat. A group
    /// without thoughts lists its steps all the same.
    private(set) var thoughtsOnly: Bool = false { didSet { cachedVisibleRows = nil; releaseTranscript(.reading) } }
    /// The first of the newest steps each listed group showed last, by row. It moves on only at the end of the
    /// transcript: a reader keeps the steps they are reading, and `stepsMoved` shows the newest once they are back.
    @ObservationIgnored private var newestSteps: [String: String] = [:]
    @ObservationIgnored private var keepsReadSteps: Bool = false
    /// `atBottom` for the rows, which must not depend on it: every scroll to or from the end would build them again.
    @ObservationIgnored private var atEnd: Bool = true
    private var stepsMoved: Int = 0 { didSet { cachedVisibleRows = nil } }
    /// Settings › Chat mode's Tool steps (`ChatCoordinator.toolSteps`): how groups show until opened or closed.
    var toolSteps: ChatStepsListed = .working { didSet { if toolSteps != oldValue { cachedVisibleRows = nil; releaseTranscript(.reading) } } }
    var collapsedLiveTools: Set<String> = []

    /// The turn the agent is working on. A prompt shows the agent busy before its turn starts, while `activeTurnID`
    /// is still the ended turn before it: that one is not running, so its newest group doesn't reopen until then.
    var liveTurnID: String? {
        guard busy, let activeTurnID, turns.last(where: { $0.id == activeTurnID })?.ended == nil else { return nil }
        return activeTurnID
    }

    func toolIsExpanded(_ row: ChatTranscriptRow) -> Bool {
        guard let item = row.item, item.kind == .tool else { return false }
        if expanded.contains(row.id) { return true }
        // Diffs open by themselves only where Settings lists every step. One among steps about to fold stays open until
        // they do.
        guard toolSteps == .all else { return false }
        let working = row.turnID != nil && row.turnID == liveTurnID || row.toolGroupID.map(heldSteps.contains) == true
        let newestPatch = working &&
            turns.last(where: { $0.id == row.turnID })?.items.last(where: {
                $0.kind == .tool && ChatToolGroupHeader.category($0) == "Patch"
            })?.id == item.id
        return newestPatch && !collapsedLiveTools.contains(row.id)
    }

    /// Whether a group's steps are listed: as the user opened or closed it, else as Settings' Tool steps says. By default
    /// the live turn's newest group lists them while the agent works, and a moment longer (`heldSteps`).
    func groupIsExpanded(_ group: ChatToolGroup) -> Bool {
        if expandedToolGroups.contains(group.id) { return true }
        if collapsedToolGroups.contains(group.id) { return false }
        switch toolSteps {
        case .all: return true
        case .working: return heldSteps.contains(group.id) || groupIsLive(group)
        case .collapsed: return false
        }
    }

    /// The live turn's newest group: the agent is on its last step, so neither shows a time yet.
    func groupIsLive(_ group: ChatToolGroup) -> Bool { liveTurnID.flatMap(newestGroup)?.id == group.id }

    /// The group of the turn's newest steps, which an earlier turn's message can hold (`ChatTurnLoan`); nil when it has
    /// none, or its newest step stands alone.
    private func newestGroup(of turnID: String) -> ChatToolGroup? {
        transcriptRows.last { row in
            row.turnID == turnID && (row.group != nil || row.item?.isStep == true) || row.group?.children.last?.turnID == turnID
        }?.group
    }

    /// The steps an expanded group lists, by index: all of them where the user or Settings asked for them, else those of the
    /// turn at work, without the ones that folded before it.
    private func listedSteps(_ group: ChatToolGroup) -> Range<Int> {
        guard !expandedToolGroups.contains(group.id), toolSteps != .all, let turn = group.children.last?.turnID,
              let first = group.children.lastIndex(where: { $0.turnID != turn }) else { return 0..<group.children.count }
        return (first + 1)..<group.children.count
    }
    /// The row of the thought `ChatTranscriptRow.opening` marks: the first step of the live turn's last bubble, when that has
    /// no message.
    private func openingThought(_ rows: [ChatTranscriptRow]) -> String? {
        guard let live = liveTurnID, let row = rows.last(where: { $0.turnID == live && $0.approval == nil }) else { return nil }
        let first = row.item == nil ? row.group?.children.first : row
        return first?.item?.kind == .reasoning && first?.turnID == live ? first?.id : nil
    }
    func thoughtIsExpanded(_ row: ChatTranscriptRow) -> Bool {
        expanded.contains(row.id) || row.opening && !collapsedLiveTools.contains(row.id)
    }
    func setThoughtExpanded(_ row: ChatTranscriptRow, _ value: Bool) {
        if value { expanded.insert(row.id); collapsedLiveTools.remove(row.id) }
        else { expanded.remove(row.id); collapsedLiveTools.insert(row.id) }
    }

    func setGroupExpanded(_ group: ChatToolGroup, _ value: Bool) {
        atBottom = false; followRevision = nil
        if value { expandedToolGroups.insert(group.id); collapsedToolGroups.remove(group.id) }
        else { expandedToolGroups.remove(group.id); collapsedToolGroups.insert(group.id) }
        abridge(group.id); newestSteps[group.id] = nil
    }

    /// Only a group that lists every step: writing the set lays the transcript out again, changed or not.
    private func abridge(_ id: String) {
        if unabridgedToolGroups.contains(id) { unabridgedToolGroups.remove(id) }
    }

    func setThoughtsOnly(_ value: Bool) {
        guard thoughtsOnly != value else { return }
        atBottom = false; followRevision = nil
        newestSteps = [:]
        thoughtsOnly = value
    }

    func showEveryStep(ofGroup id: String) {
        atBottom = false; followRevision = nil
        unabridgedToolGroups.insert(id)
    }

    /// Of the steps `listed`, those that show: the newest, and before them any the user opened and the thought that
    /// stands in for the message. Settings' All steps shows them all.
    private func shownSteps(_ group: ChatToolGroup, listed: [Int], opening: String?) -> [Int] {
        guard toolSteps != .all, !unabridgedToolGroups.contains(group.id), let first = listed.first else { return listed }
        var newest = listed[max(0, listed.count - ChatStepsShown.limit)]
        if !atEnd, let id = newestSteps[group.id], let read = group.children.lastIndex(where: { $0.id == id }), read < newest {
            newest = max(first, read); keepsReadSteps = true
        }
        newestSteps[group.id] = group.children[newest].id
        return listed.filter { $0 >= newest || expanded.contains(group.children[$0].id) || group.children[$0].id == opening }
    }

    /// Each of `shown` with its place in `listed`, which holds them all in the same order.
    private static func places(of shown: [Int], in listed: [Int]) -> [(at: Int, index: Int)] {
        var at = 0
        return shown.map { index in
            while listed[at] != index { at += 1 }
            return (at, index)
        }
    }

    /// Expanded children remain peers in the native document, so even one huge
    /// group never mounts thousands of tool cards inside an eager container.
    var visibleTranscriptRows: [ChatTranscriptRow] {
        let rows = transcriptRows
        _ = busy; _ = activeTurnID; _ = expandedToolGroups; _ = collapsedToolGroups; _ = toolSteps; _ = heldSteps
        _ = unabridgedToolGroups; _ = thoughtsOnly; _ = stepsMoved
        if let cachedVisibleRows { return cachedVisibleRows }
        var visible: [ChatTranscriptRow] = []
        let opening = openingThought(rows)
        for var row in rows {
            row.opening = row.id == opening
            guard let group = row.group, groupIsExpanded(group) else { visible.append(row); continue }
            var head = row; head.bubbleEnd = false
            visible.append(head)
            let live = groupIsLive(group), newest = group.children.count - 1
            var listed = Array(listedSteps(group)), thoughts = false
            if thoughtsOnly {
                let only = listed.filter { group.children[$0].item?.kind == .reasoning }
                if !only.isEmpty { thoughts = true; listed = only }
            }
            let last = listed.last
            var next = 0
            for (at, index) in Self.places(of: shownSteps(group, listed: listed, opening: opening), in: listed) {
                if at > next {
                    visible.append(ChatTranscriptRow(id: ChatStepsShown.earlier(group.children[listed[next]].id), item: nil, approval: nil,
                                                     toolGroupID: group.id, turnID: row.turnID, bubbleStart: false, bubbleEnd: false,
                                                     earlierSteps: at - next, earlierThoughts: thoughts))
                }
                next = at + 1
                var child = group.children[index]
                child.bubbleStart = false
                child.bubbleEnd = index == last
                child.opening = child.id == opening
                if group.steps.indices.contains(index) {
                    child.timeline = .init(step: group.steps[index], first: at == 0, last: index == last, running: live && index == newest)
                }
                visible.append(child)
            }
        }
        cachedVisibleRows = visible
        return visible
    }
    /// The rows and revision the transcript view shows. While its window is off screen (`holdTranscript`), the ones it
    /// showed when it left: records, unread state and notifications go on in the model, and no row is laid out or
    /// mounted for them until `releaseTranscript`, just before the window is back on screen. While the reader reads
    /// earlier rows and a reply streams below them, out of view, at most four times a second (`TranscriptHold.reading`).
    var presentedTranscriptRows: [ChatTranscriptRow] { transcriptHeld ? heldTranscript.rows : visibleTranscriptRows }
    var presentedRevision: Int { transcriptHeld ? heldTranscript.revision : revision }
    /// Reading only this while held, the transcript's views depend on nothing that records change.
    private(set) var transcriptHeld = false
    @ObservationIgnored private var heldTranscript: (rows: [ChatTranscriptRow], revision: Int) = ([], 0)
    /// Why the transcript is held: its window is off screen, or a reply streams out of the reader's view.
    enum TranscriptHold: Hashable { case offScreen, reading }
    @ObservationIgnored private var holds: Set<TranscriptHold> = []
    func holdTranscript(_ reason: TranscriptHold = .offScreen) {
        guard holds.insert(reason).inserted, !transcriptHeld else { return }
        heldTranscript = (visibleTranscriptRows, revision)
        heldTyping = typingTurn
        transcriptHeld = true
    }

    /// Whether records out of view hold the transcript between presentations (off while testing, as the typed
    /// reveal: recorded tests read rows as records land; its own test turns it on).
    static var readingHoldEnabled: Bool = !System.testing && System.environment("XCTestConfigurationFilePath") == nil
    /// The longest a record out of view waits to be presented while the reader reads earlier rows.
    static let readingHold: TimeInterval = 0.25
    @ObservationIgnored private var readingRelease: DispatchWorkItem?

    /// A record changed the conversation's end while the reader reads earlier rows (not following), with the end
    /// more than two viewports below (`ChatScrollPosition.endOutOfView`): the transcript's views present it with the next records, at most `readingHold` later,
    /// instead of rebuilding every row's list and revision for each record (docs/benchmarks.md). Any other change
    /// (earlier history, a row on screen, a disclosure, an approval, following again, a scroll) presents at once.
    private func holdWhileReading(_ old: [ChatTurn]) {
        guard Self.readingHoldEnabled, showChat, !(atBottom && followRevision != nil),
              old.first?.id == turns.first?.id, turns.count >= old.count,
              old.indices.dropLast().allSatisfy({ old[$0].id == turns[$0].id }),
              scrollPosition.endOutOfView()
        else { releaseTranscript(.reading); return }
        holdTranscript(.reading)
        guard readingRelease == nil else { return }
        let release = DispatchWorkItem { [weak self] in
            self?.readingRelease = nil
            self?.releaseTranscript(.reading)
        }
        readingRelease = release
        DispatchQueue.main.asyncAfter(deadline: .now() + Self.readingHold, execute: release)
    }

    /// The live turn and its newest item (a reply there may still be streaming: the typed reveal,
    /// `ChatTypingReveals`). While held, the ones of when the window left, so a reply typing then goes on from where
    /// it showed once the window is back.
    var presentedTypingTurn: (turn: String, newest: String?)? { transcriptHeld ? heldTyping : typingTurn }
    @ObservationIgnored private var heldTyping: (turn: String, newest: String?)?
    private var typingTurn: (turn: String, newest: String?)? {
        liveTurnID.map { id in (id, turns.last { $0.id == id }?.items.last?.id) }
    }
    /// Shows what arrived while held in one native layout transaction before the window becomes visible (a window
    /// back on screen ends a reading hold too: it shows what is there now).
    func releaseTranscript(_ reason: TranscriptHold = .offScreen) {
        guard holds.remove(reason) != nil else { return }
        if reason == .offScreen { holds.remove(.reading) }
        if !holds.contains(.reading) { readingRelease?.cancel(); readingRelease = nil }
        guard holds.isEmpty, transcriptHeld else { return }
        heldTranscript = ([], 0)
        transcriptHeld = false
    }
    /// The shown row nearest one that may have left the visible rows: itself, or for a step of a group that no
    /// longer shows it, the group's header; nil when the transcript no longer has it.
    func nearestVisibleRow(to id: String) -> String? {
        if visibleTranscriptRows.contains(where: { $0.id == id }) { return id }
        // The steps a row stood for show, or fewer of them do.
        if let row = visibleTranscriptRows.first(where: { ChatStepsShown.earlier($0.id) == id }) { return row.id }
        return transcriptRows.first { $0.group?.children.contains { $0.id == id } == true }?.id
    }
    var transcriptRows: [ChatTranscriptRow] {
        // Register dependencies, but flatten only when the conversation changes.
        let turns = turns, approvals = approvals, optimisticPrompt = optimisticPrompt, pendingReply = pendingReply
        if let cachedRows { return cachedRows }
        var grouped = Dictionary(grouping: approvals, by: \.turnID)
        // A request can arrive before its tool call is read (Claude writes the call only after the reply). Once the
        // call is in a turn, show the card there instead of after every later turn, where its receipt would sit
        // above the composer for good. Without a call ID (Claude's PermissionRequest hook may omit it), a resolved
        // request's call is the latest tool item with its tool and arguments; a pending one stays last, since an
        // earlier identical call is not the one it is asking about. A resolved one that arrived while a turn ran, or
        // that no call claims, stays in the turn that was last when it arrived (the iPhone's ChatThreadView placement).
        // A decided one whose turn is not loaded (a replacement reloads only the latest page) belongs to earlier
        // history: it shows once that page is read, never above the composer meanwhile.
        if let unplaced = grouped[nil], !unplaced.isEmpty {
            let ids = Set(unplaced.compactMap(\.toolItemID))
            let matched = unplaced.filter { !$0.pending }.compactMap(\.item)
            let tools = Set(matched.map(\.title))
            var owners: [String: String] = [:], calls: [String: String] = [:]
            for turn in turns {
                for item in turn.items where item.kind == .tool {
                    if ids.contains(item.id) { owners[item.id] = turn.id }
                    if tools.contains(item.title) { calls[item.title + "\n" + item.text] = turn.id }
                }
            }
            let anchors = Set(unplaced.filter { !$0.pending }.compactMap(\.anchorTurnID)).intersection(turns.map(\.id))
            grouped[nil] = nil
            for approval in unplaced {
                let anchor = approval.pending ? nil : approval.anchorTurnID.flatMap { anchors.contains($0) ? $0 : nil }
                let owner = approval.toolItemID.flatMap { owners[$0] }
                    ?? (approval.anchorItemID == nil ? nil : anchor)
                    ?? (approval.pending ? nil : approval.item.flatMap { calls[$0.title + "\n" + $0.text] })
                    ?? anchor
                if owner == nil, !approval.pending, approval.anchorTurnID != nil { continue }
                grouped[owner, default: []].append(approval)
            }
        }
        var rows: [ChatTranscriptRow] = []
        var usedGroupIDs: Set<String> = []
        let loans = ChatTurnLoan.all(turns, prompting: optimisticPrompt != nil)
        for (turn, loan) in zip(turns, loans) {
            let prepared: TurnRows
            if let cached = displayedTurns[turn.id], cached.revision == turn.presentationRevision,
               cached.lends == loan.lends, cached.borrowed == loan.borrows.map({ turns[$0].presentationRevision }),
               cached.groupIDs.isDisjoint(with: usedGroupIDs) {
                prepared = cached
                usedGroupIDs.formUnion(cached.groupIDs)
            } else {
                prepared = preparedRows(for: turn, lends: loan.lends, borrowed: loan.borrows.map { turns[$0] }, usedGroupIDs: &usedGroupIDs)
                displayedTurns[turn.id] = prepared
            }
            guard let approvals = grouped[turn.id] else { rows.append(contentsOf: prepared.rows); continue }
            rows.append(contentsOf: Self.placing(approvals, in: prepared, of: turn))
        }
        rows = ChatNoticeFold.fold(rows, text: { $0.item?.kind == .notice ? $0.item?.text : nil }) { first, _ in first.repeats += 1 }
        if displayedTurns.count > turns.count { displayedTurns.retain(Set(turns.map(\.id))) }
        if let prompt = optimisticPrompt {
            rows.append(ChatTranscriptRow(id: prompt.id, item: prompt, approval: nil))
        }
        if let pendingReply {
            rows.append(ChatTranscriptRow(id: pendingReply.id, item: nil, approval: nil, placeholder: true))
        }
        for approval in grouped[nil] ?? [] {
            rows.append(ChatTranscriptRow(id: "approval-\(approval.id)", item: nil, approval: approval))
        }
        if toolLayouts.count > 0 {
            let retained = Set(rows.flatMap { [$0.id] + ($0.group?.children.map(\.id) ?? []) })
            toolLayouts.retain(displayedTurns.toolRevisions, rows: retained)
        }
        cachedRows = rows
        return rows
    }

    /// A turn's rows with its requests: a decided one after the row that shows its step (`receiptIndex`; the whole
    /// group, when the step is in one), the others after the turn.
    private static func placing(_ approvals: [PendingApproval], in turn: TurnRows, of source: ChatTurn) -> [ChatTranscriptRow] {
        var placed: [Int: [ChatTranscriptRow]] = [:], last: [ChatTranscriptRow] = []
        var shown: [String: Int]?
        for approval in approvals {
            let row = ChatTranscriptRow(id: "approval-\(approval.id)", item: nil, approval: approval)
            guard let index = approval.receiptIndex(in: source.items) else { last.append(row); continue }
            if shown == nil {
                var rows: [String: Int] = [:]
                for (index, row) in turn.rows.enumerated() {
                    if let id = row.item?.id { rows[id] = index }
                    for child in row.group?.children ?? [] { if let id = child.item?.id { rows[id] = index } }
                }
                shown = rows
            }
            // An item without a row (reasoning that isn't shown) counts as the one before it.
            placed[source.items[...index].reversed().lazy.compactMap { shown?[$0.id] }.first ?? -1, default: []].append(row)
        }
        var rows = placed[-1] ?? []
        for (index, row) in turn.rows.enumerated() { rows.append(row); rows += placed[index] ?? [] }
        return rows + last
    }

    /// A native record orders by its transcript position (its item date is the epoch),
    /// so it shows its own time; a reply without a known time shows none.
    private func replyTime(_ item: ChatItem, turnID: String) -> Date? { Self.replyTime(item, turnID: turnID, dates: itemDates) }

    nonisolated private static func replyTime(_ item: ChatItem, turnID: String, dates: [ItemIdentity: Date]) -> Date? {
        let date = item.source.map { $0.time_ms.map { Date(timeIntervalSince1970: Double($0) / 1000) } }
            ?? dates[ItemIdentity(turn: turnID, item: item.id)]
        return date.flatMap { $0.timeIntervalSince1970 > 0 ? $0 : nil }
    }

    // MARK: Steps fold

    /// Whether steps stay listed until `foldSteps` (off while testing, as `readingHoldEnabled`: they fold at once; the
    /// fold's own tests turn it on).
    static var holdsStepsEnabled: Bool = !System.testing && System.environment("XCTestConfigurationFilePath") == nil
    /// The groups the agent has left whose steps are still listed.
    private(set) var heldSteps: Set<String> = [] { didSet { cachedVisibleRows = nil; releaseTranscript(.reading) } }
    @ObservationIgnored private var stepsFolds: [String: Task<Void, Never>] = [:]

    private func holdSteps(_ group: ChatToolGroup?) {
        guard Self.holdsStepsEnabled, toolSteps == .working, let group, !expandedToolGroups.contains(group.id),
              !collapsedToolGroups.contains(group.id), !heldSteps.contains(group.id) else { return }
        heldSteps.insert(group.id)
        scheduleStepsFold(group.id, after: ChatStepsFold.delay)
    }

    /// The live turn is about to end. Call before `ended` is set, while its newest group is live.
    func noteTurnEnded(_ turnID: String) {
        if turnID == liveTurnID { holdSteps(newestGroup(of: turnID)) }
    }

    private func scheduleStepsFold(_ groupID: String, after delay: TimeInterval) {
        stepsFolds[groupID]?.cancel()
        stepsFolds[groupID] = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .seconds(delay))
            guard !Task.isCancelled else { return }
            self?.foldSteps(groupID)
        }
    }

    /// Folds a held group's steps: animated in a followed view, at once where nobody sees it. While the reader reads
    /// them they stay until the view is back at the end, and with one of them open the group stays as if they had opened
    /// it. `autoplay` false leaves the animation to be stepped.
    func foldSteps(_ groupID: String, autoplay: Bool = true) {
        stepsFolds.removeValue(forKey: groupID)?.cancel()
        guard heldSteps.contains(groupID) else { return }
        if let row = transcriptRows.first(where: { $0.group?.id == groupID }), let group = row.group, let last = group.children.last {
            let shown = visibleTranscriptRows.filter { $0.toolGroupID == groupID }
            let first = shown.first?.id ?? last.id, end = shown.last?.id ?? last.id
            if group.children.contains(where: { expanded.contains($0.id) }) {
                expandedToolGroups.insert(groupID)
            } else if !groupIsLive(group), isPresented, showChat, !transcriptHeld,
                      let document = scrollPosition.transcriptDocument {
                if !atBottom {
                    guard !document.showsRows(from: first, through: end) else { return }
                } else if !MotionStore.reduced, !MotionRate.lowPower {
                    document.prepareStepsFold(under: row.id, through: end, autoplay: autoplay)
                }
            }
        }
        heldSteps.remove(groupID)
        if !expandedToolGroups.contains(groupID) { abridge(groupID) }
    }

    /// A message's checklist is one step however often the agent updates it: the newest, where it was updated last, as the
    /// row the first one was, so opened it stays open.
    private static func mergingChecklists(_ steps: [ChatTranscriptRow]) -> [ChatTranscriptRow] {
        let lists = steps.indices.filter { steps[$0].item.flatMap(ChatChecklist.init(replacedBy:)) != nil }
        guard lists.count > 1, let first = lists.first, let last = lists.last, let newest = steps[last].item else { return steps }
        let row = ChatTranscriptRow(id: steps[first].id, item: newest, approval: nil, turnID: steps[last].turnID, time: steps[last].time)
        let dropped = Set(lists.dropLast())
        return steps.indices.filter { !dropped.contains($0) }.map { $0 == last ? row : steps[$0] }
    }

    /// The checklist the agent is working through, as it last set it: in its turn, or before it since the user's message.
    var workingChecklist: ChatChecklist? {
        guard let live = liveTurnID, let index = turns.lastIndex(where: { $0.id == live }) else { return nil }
        return ChatChecklist(workedOnIn: turns[...index])
    }

    private func preparedRows(for turn: ChatTurn, lends: Bool, borrowed: [ChatTurn], usedGroupIDs: inout Set<String>) -> TurnRows {
        // Ending or reordering a turn can change its rows without changing the
        // projected tool items. Keep their formatting identities stable when
        // only timing metadata changed.
        func displayed(_ turn: ChatTurn) -> [ChatItem] {
            if let cached = displayedTurns[turn.id], cached.itemsRevision == turn.itemsRevision { return cached.displayedItems }
            return displayedItems(turn.items, turnID: turn.id)
        }
        let items = displayed(turn)
        var rows: [ChatTranscriptRow] = []
        var groupIDs: Set<String> = [], toolRevisions: Set<UUID> = []
        func appendSteps(_ tools: [ChatTranscriptRow], hasMessage: Bool) {
            guard tools.count >= 2 || hasMessage else { rows.append(contentsOf: tools); return }
            // A split may reuse an old disclosure only once. A merge prefers
            // an opened disclosure, then a manually collapsed one, then any
            // prior identity. Inspect the candidates once in their row order.
            var first: String?, expanded: String?, collapsed: String?
            for tool in tools {
                guard let id = toolGroupIdentities[tool.id], !usedGroupIDs.contains(id) else { continue }
                if first == nil { first = id }
                if expandedToolGroups.contains(id) { expanded = id; break }
                if collapsed == nil, collapsedToolGroups.contains(id) { collapsed = id }
            }
            let proposed = expanded ?? collapsed ?? first ?? ("tool-group:" + tools[0].id)
            let id = usedGroupIDs.contains(proposed) ? "tool-group:" + System.uuid().uuidString : proposed
            usedGroupIDs.insert(id); groupIDs.insert(id)
            // A message row already shows its group; a new header row is new presentation.
            if first == nil, !hasMessage { transcriptArrivals.recordGroup(id, forming: tools.map(\.id)) }
            for tool in tools { toolGroupIdentities[tool.id] = id }
            let children = tools.map { row in var row = row; row.toolGroupID = id; return row }
            // Timed from the message the steps follow (or the turn's start), so the first step's bar has a width.
            let start = rows.last?.time ?? (turn.started.timeIntervalSince1970 > 0 ? turn.started : nil)
            // Steps of a later turn are timed from its start: the time between the turns is nobody's work.
            let dates = itemDates, own = turn.id
            let starts = borrowed.reduce(into: [String: Date]()) { if $1.started.timeIntervalSince1970 > 0 { $0[$1.id] = $1.started } }
            let group = ChatToolGroup(id: id, children: children) {
                var steps: [ChatToolStep] = [], previous = start, owner = own
                steps.reserveCapacity(children.count)
                for child in children {
                    guard let item = child.item, let turnID = child.turnID else { continue }
                    if turnID != owner { owner = turnID; previous = starts[turnID] }
                    let time = Self.replyTime(item, turnID: turnID, dates: dates)
                    steps.append(ChatToolStep(item, time: time, after: previous, first: steps.isEmpty))
                    previous = time
                }
                return steps
            }
            if hasMessage { rows[rows.count - 1].group = group }
            else { rows.append(ChatTranscriptRow(id: id, item: nil, approval: nil, group: group, turnID: turn.id)) }
        }
        func row(_ item: ChatItem, in turnID: String) -> ChatTranscriptRow {
            let time = item.isStep ? nil : replyTime(item, turnID: turnID)
            return ChatTranscriptRow(id: item.row(in: turnID), item: item, approval: nil,
                                     turnID: turnID, replyTime: item.kind == .assistant ? time : nil, time: time)
        }
        let blocks = ChatTurnBlock.blocks(items, lent: lends)
        for (index, block) in blocks.enumerated() {
            if let message = block.message { rows.append(row(message, in: turn.id)) }
            var steps = block.steps.map { row($0, in: turn.id) }
            if index == blocks.count - 1 {
                for turn in borrowed { steps += ChatTurnLoan.steps(displayed(turn)).map { row($0, in: turn.id) } }
            }
            guard !steps.isEmpty else { continue }
            steps = Self.mergingChecklists(steps)
            toolRevisions.formUnion(steps.compactMap(\.item?.presentationID))
            appendSteps(steps, hasMessage: block.message != nil)
        }
        if turn.ended != nil, let last = rows.lastIndex(where: { $0.item?.kind == .assistant }) { rows[last].signsOff = true }
        // A turn read without times starts and ends at the epoch; its duration is unknown.
        if !rows.isEmpty, let ended = turn.ended, turn.started.timeIntervalSince1970 > 0, ended.timeIntervalSince(turn.started) >= 120 {
            rows.append(ChatTranscriptRow(id: "worked-for:" + turn.id, item: nil, approval: nil,
                                          turnID: turn.id, workedFor: ended.timeIntervalSince(turn.started)))
        }
        return TurnRows(revision: turn.presentationRevision, lends: lends, borrowed: borrowed.map(\.presentationRevision), itemsRevision: turn.itemsRevision, displayedItems: items,
                        rows: rows, groupIDs: groupIDs, toolRevisions: toolRevisions)
    }
    var showChat: Bool = false { didSet { acknowledgeVisibleOutput(); if !showChat { releaseTranscript(.reading) } } }
    // A moved pane may mount its new view before the outgoing view disappears.
    // Removing the old presentation must not hide the new one.
    private var presentations: Set<UUID> = []
    var isPresented: Bool { !presentations.isEmpty }
    var latestOutputIsVisible: Bool { isPresented && (!showChat || atBottom) }
    // Presentation outlives agent processes, transcript readers and connections.
    struct ViewTransition {
        let date: Date
        let chat: Bool
        let reason: String
    }
    static let viewLog: Logger = Logger(subsystem: "yachts.dispatch.app", category: "ChatPresentation")
    private(set) var viewTransitions: [ViewTransition] = []
    private(set) var hasOpenedChat: Bool = false
    /// The tab's terminal just ran a line that starts an agent Chat follows (`ChatCoordinator.terminalSubmitted`), by
    /// launch key: the tab shows a quiet cover instead of the agent's first terminal frames until Chat opens (in the
    /// same turn, `setView`) or the wait runs out.
    var launchingAgent: String?
    /// Which launch the cover's timer belongs to, so an earlier timer never lifts a later cover.
    @ObservationIgnored var launchCover: UUID?
    func setView(_ chat: Bool, reason: String) {
        if chat { hasOpenedChat = true; launchingAgent = nil; launchCover = nil }
        focusRequest = System.uuid()
        guard showChat != chat else { return }
        Self.viewLog.info("Chat view changed: chat=\(chat) reason=\(reason, privacy: .public) surface=\(self.id.uuidString, privacy: .public)")
        viewTransitions.append(.init(date: .now, chat: chat, reason: reason))
        if viewTransitions.count > 32 { viewTransitions.removeFirst() }
        showChat = chat
    }
    var terminalAttention: String?
    /// The harness's own attention (`State.attention`: a prompt only Terminal can answer) while it lasts: the agent
    /// needs the user, as on the iPhone.
    var agentAttention: String?
    var inputBlocked: Bool { discoveryBlocked || terminalAttention != nil }
    var manualViewChoice: Bool = false
    /// The user sent /exit or /quit to the current agent: Terminal is shown whichever of the
    /// command's reply and the agent's exit arrives first, and no state brings Chat back.
    var exitRequested: Bool = false
    var active: Bool = false
    /// The agent exited (not a lost connection or a withdrawn integration), until an agent reports its state here
    /// again: its transcript stays readable, but the tab is a terminal again (`ChatCoordinator.chatLeads`).
    var agentExited: Bool = false
    var busy: Bool = false { didSet {
        cachedVisibleRows = nil; releaseTranscript(.reading)
        // The state can say the agent stopped before the record that ends its turn.
        if !busy, oldValue, let activeTurnID, turns.last(where: { $0.id == activeTurnID })?.ended == nil {
            holdSteps(newestGroup(of: activeTurnID))
        }
        if !busy { submittedThinkingAt = nil; endPendingReply() }
        updateWorkingSince()
        if busy != oldValue { updateClock { $0.turn(running: busy, fromIdle: subagents.isEmpty && shells.isEmpty) } }
    } }
    // Keep a locally submitted turn on one clock across remote acknowledgement.
    var submittedThinkingAt: Date? { didSet { updateClock { $0.submitted(at: submittedThinkingAt) } } }
    /// The request the agent works on, for the activity clock.
    private(set) var requestClock = ChatRequestClock()
    private func updateClock(_ change: (inout ChatRequestClock) -> Void) {
        var clock = requestClock
        change(&clock)
        if clock != requestClock { requestClock = clock }
    }
    /// The activity clock's start without the transcript, for the sidebar's radar.
    var workStarted: Date? {
        ChatActivity.started(submitted: submittedThinkingAt, request: requestClock.started, turnStarted: nil, workingSince: workingSince)
    }
    /// Subagents the agent reports running (`State.agents`); background agents keep running while it is idle.
    var subagents: [ChatSubagent] = [] { didSet { updateWorkingSince() } }
    /// Background shells the agent reports running (`State.shells`); they outlive their turn, a server by hours.
    var shells: [ChatShell] = []
    /// A turn or subagents run: the agent's own work, without shells it left running.
    var agentWorks: Bool { busy || !subagents.isEmpty }
    /// When the agent last became busy or started running subagents: the activity clock when the transcript tells
    /// neither the request's start (`requestClock`) nor a live turn's. Lives here, not in a view, so rebuilding a view
    /// (switching tabs) doesn't restart it.
    private var agentWorkingSince: Date?
    /// That; with only shells left, when the oldest of them started.
    var workingSince: Date? { agentWorkingSince ?? shells.map(\.started).min() }
    private func updateWorkingSince() {
        if !agentWorks { agentWorkingSince = nil } else if agentWorkingSince == nil { agentWorkingSince = .now }
    }
    var nativeActivity: String?
    var submissionID: UUID?
    var interruptionID: UUID?
    var activeTurnID: String? { didSet { cachedVisibleRows = nil; releaseTranscript(.reading) } }
    /// An unresolved interaction from a disconnected helper cannot regain authority as a native card.
    var retiredInteraction: Bool = false
    var awaitingPromptAck: Bool = false { didSet { if !awaitingPromptAck { showPendingReplyIfDue() } } }
    /// A helper chat's prompt started its turn and the helper has not reported its state since: the last state (often
    /// still idle) says nothing about that turn, so the chat counts as busy until the next state or the turn's end.
    var starting: Bool = false
    /// A Claude or Pi slash command awaiting its turn, output, or menu.
    /// A native command sent to the agent whose printed output has not arrived yet (its result's title).
    @ObservationIgnored var observedCommand: (title: String, output: String?)?
    /// When Chat last typed a command it has no workflow for (`ChatCommand` nil): the agent's menu it opens takes the
    /// terminal (`receiveHelper` state attention).
    @ObservationIgnored var typedCommandAt: ContinuousClock.Instant?
    /// Command output records Chat has taken (record id and text): a page that reads them again (a re-read transcript, as
    /// compaction causes) must not make an earlier command's output the pending command's result.
    @ObservationIgnored var receivedCommandOutputs: Set<String> = []
    var lastInputAt: Date?
    private let draftCollection: ChatDraftCollection
    private var draftHost = "local"
    var drafts: ChatDraftCollection {
        // A remote agent's drafts belong to its host (`host`, set from its helper's link).
        if let host { draftHost = "ssh:" + host } else if process != nil { draftHost = "local" }
        if let sessionID { draftCollection.bind(host: draftHost, agent: agentID, conversation: sessionID) }
        return draftCollection
    }
    var draft: String {
        get { drafts.current.text }
        set { drafts.edit(text: newValue) }
    }
    var draftIsCommand: Bool { drafts.shape.command }
    var composerHeight: CGFloat = 28
    func clearDraft() { drafts.discard() }
    var queuedMessages: [ChatQueuedMessage] = []
    /// A queue operation (add, edit, move, send) is in flight; its snapshot waits in helperQueueSnapshot.
    var queueBusy: Bool = false
    var queueError: String?
    var helperQueueSnapshot: [HelperChat.Queued]?
    /// The producer's own queue (chat.open native_queue); otherwise core holds and drains it.
    var helperNativeQueue: Bool = false
    /// Send now was asked for a row while the host was still taking it: sent once it holds it.
    var sendAfterUpload: UUID?
    /// Rows deleted while the host was taking one (them or another): they go once it is done, and are never sent.
    var removeAfterUpload: Set<UUID> = []
    var queueGeneration: UUID = System.uuid()
    var queueWaiting: String?
    /// The agent refused a queued row as not ready (its prompt not showing): the row stays queued, unpaused, and this
    /// Mac sends it again no sooner than then (`ChatCoordinator.drainQueue`).
    var queueRetryAt: ContinuousClock.Instant?
    var queuePaused: String? { queuedMessages.first?.pause?.description }
    /// Why the host keeps trying its first message, once it has been refused a few times (`ChatQueued.error`).
    var queueRefusal: String? {
        guard let first = queuedMessages.first, first.pause == nil else { return nil }
        return first.native?.error?.message
    }
    /// A composer message that may have been delivered: its draft came back, and goes once the transcript shows it.
    @ObservationIgnored var unsettled: ChatUnsettled?
    /// The message being sent now, should its outcome stay unknown.
    @ObservationIgnored var settling: ChatUnsettled?
    /// The last messages sent from here, newest last (`ChatUnsettled.init`).
    @ObservationIgnored var recentlySent: [String] = [] { didSet { if recentlySent.count > 10 { recentlySent.removeFirst(recentlySent.count - 10) } } }
    /// Notices a state this chat stays in too long (`ChatCoordinator.watch`).
    @ObservationIgnored let watchdog = ChatWatchdog()
    /// Tries to open again after a failure that can pass; and when the open now under way began.
    @ObservationIgnored var reopening = ChatRetry.opening
    @ObservationIgnored var openedAt: ContinuousClock.Instant?

    /// One line of the chat log (`ChatLog`).
    func log(_ event: ChatLogEntry.Event, code: String? = nil, mode: String? = nil, since: ContinuousClock.Instant? = nil,
             seconds: Double? = nil, attempt: Int? = nil) {
        let elapsed = since.map { $0.duration(to: .now) / .seconds(1) }
        ChatLog.shared.record(event, .init(chat: id, agent: agentID, version: version, remote: host != nil), code: code, mode: mode,
                              seconds: seconds ?? elapsed, attempt: attempt)
    }
    func pauseQueued(_ id: UUID, reason: ChatQueuePauseReason) {
        guard let index = queuedMessages.firstIndex(where: { $0.id == id }) else { return }
        queuedMessages[index].pause = reason
    }
    func stopQueue() {
        for index in queuedMessages.indices where queuedMessages[index].pause == nil { queuedMessages[index].pause = .stopped }
    }
    func invalidateQueuedDestination(replacing: Bool = false) {
        // Native entries stay with their Codex thread; never retarget them to a
        // replacement conversation. Revoked access keeps them visible until an
        // authenticated snapshot arrives. Unsynchronized drafts remain recoverable.
        if replacing { queuedMessages.removeAll { !$0.held } }
        queueBusy = false; queueError = nil; helperQueueSnapshot = nil
        queueGeneration = System.uuid(); queueWaiting = nil; queueRetryAt = nil
        sendAfterUpload = nil; removeAfterUpload = []
        for index in queuedMessages.indices where queuedMessages[index].pause != .uncertain {
            queuedMessages[index].pause = .destinationChanged
        }
    }
    var queuedSubmissionID: UUID?
    /// Attachments are available for a live helper chat whose host route is open.
    var acceptsAttachments: Bool {
        guard let helper, helper.transcript == nil else { return false }
        return ChatLink.route(helper.endpoint) != nil
    }
    /// Files being read and uploaded for drafts (`ChatCoordinator.attach`); never persisted, a quit drops them.
    var attachmentUploads: [ChatAttachmentUpload] = []
    /// The uploads of the draft the composer shows (each belongs to the draft it was started for).
    var draftUploads: [ChatAttachmentUpload] {
        let draft = drafts.shape.id
        return attachmentUploads.filter { $0.draft == draft }
    }
    /// An upload whose draft is gone shows on the current one instead.
    func retarget(_ upload: String) {
        guard let index = attachmentUploads.firstIndex(where: { $0.id == upload }) else { return }
        attachmentUploads[index].draft = drafts.current.id
        attachmentUploads[index].scope = drafts.scope
    }
    /// Why the last attach was refused (too many, too large); shown beside the attachment chips.
    var attachmentError: String?
    /// Files or images dragged over this chat's pane, while they are (the composer grows to take them); nil otherwise.
    var attachmentDrag: ChatAttachmentDrag?
    var editingQueuedID: UUID?
    /// Esc was pressed once to stop: the composer says to press it
    /// again; the time of that press, from the key event.
    var stopArmedAt: TimeInterval?
    var editingQueuedDraftID: UUID?
    var selectedQueuedID: UUID?
    var hoveredQueuedID: UUID?
    var commandSelection: Int = 0
    var sideConversation: ChatSideConversation?
    var matchingCommands: [String] {
        guard let prefix = drafts.shape.commandPrefix else { return [] }
        let commands = ["/terminal"] + (active ? helperCommands.filter { $0 != "/terminal" } : [])
        return commands.filter { $0.hasPrefix(prefix) }
    }
    func completeCommand() {
        guard !matchingCommands.isEmpty else { return }
        draft = matchingCommands[min(commandSelection, matchingCommands.count - 1)] + " "
        commandSelection = 0; focusRequest = System.uuid()
    }
    // Transcript polling and activity hooks may replace their own status, but
    // a failed send must remain visible until the user acts or identity ends.
    var submissionFailure: String?
    /// Text in the agent's own prompt that did not move to the draft and is in the way of sending: the strip above the
    /// composer says so and offers Clear and Open in Terminal. Mac only; until a send lands or the terminal shows.
    var terminalPromptNotice: String?
    var clearingTerminalPrompt: Bool = false
    /// `adoptTerminalTypeahead` is running: one at a time, or the text would be erased and moved twice.
    var adoptingTerminalPrompt: Bool = false
    private var activityStatus: String?
    var status: String? {
        get { terminalAttention ?? submissionFailure ?? activityStatus }
        set { activityStatus = newValue }
    }
    /// The status row offers Open in Terminal for the terminal's own states (attention, an exit, discovery) and for a
    /// refused send whose remedy is there; a reason such as a full queue or a pending request has nothing to do there.
    var statusOffersTerminal: Bool {
        guard terminalAttention == nil, let failure = submissionFailure else { return true }
        return failure.localizedCaseInsensitiveContains("terminal")
    }
    /// Until the agent reports a model, its title: a fresh agent reports none before its first reply.
    var model: String {
        get { reportedModel ?? agentTitle }
        set { reportedModel = newValue }
    }
    private var reportedModel: String?
    var reportsModel: Bool { reportedModel != nil }
    var title: String?
    var transcriptTitle: String?
    var conversationTitle: String? { title ?? transcriptTitle }
    var effort: String?
    var modelPicker: ChatModelPicker?
    var command: ChatCommandRequest?
    var commandResult: ChatCommandResult?
    var questions: [ChatSideQuestion] = []
    var waitingForAnswer: Bool {
        questions.contains { $0.blocking && !$0.submitted }
            || approvals.contains { $0.pending && $0.questions != nil }
    }
    func clearQuestions() {
        questions.forEach { $0.clearAnswers() }
        if !questions.isEmpty { focusRequest = System.uuid() }
        questions = []
    }
    var nativeInputs: Set<UUID> = []
    var nativeInputInFlight: Bool { !nativeInputs.isEmpty }
    var serviceTier: String?
    var collaborationMode: String?
    var threadName: String?
    var goal: ChatGoal?
    var goalUpdatedAt: Date = Date()
    var usage: ChatUsage?
    var settingsRevision: Int = 0
    var goalRevision: Int = 0
    @ObservationIgnored var modelChoices: ChatModelChoicesCache = ChatModelChoicesCache()
    @ObservationIgnored private(set) var configurationRevision: UUID = System.uuid()
    var version: String?
    var expanded: Set<String> = []
    /// The agent's messages shown at the chat's full width rather than the reading column (a message's Extend Message, for a
    /// table wider than 80 characters), by row; a message with a tool group widens its group's steps with it, by the
    /// group's id. View state: never saved.
    var fullWidth: Set<String> = []
    /// Of those, the ones widening now: their border moves out first and their content keeps the column until it
    /// arrives, then re-wraps once (`ChatTranscriptRowView.setFullWidth`).
    var fullWidthWidening: Set<String> = []
    static func fullWidthIDs(_ row: String, group: String?) -> [String] { [row] + (group.map { [$0] } ?? []) }
    var scrollAnchor: String?
    var atBottom: Bool = true { didSet {
        atEnd = atBottom
        acknowledgeVisibleOutput()
        if atBottom {
            releaseTranscript(.reading)
            if keepsReadSteps { keepsReadSteps = false; stepsMoved += 1 }
            if !oldValue { for held in heldSteps { scheduleStepsFold(held, after: ChatStepsFold.returnDelay) } }
        }
    } }
    var scrollToLatestRequest: UUID = System.uuid()
    var focusRequest: UUID = System.uuid()
    var revision: Int = 0
    @ObservationIgnored var followRevision: Int?
    var transcriptAvailable: Bool = false
    var transcriptPath: String?
    typealias ItemIdentity = ChatTranscript.ItemIdentity
    /// The transcript's ordering keys, seen records and record positions (ChatTranscript, shared with the iPhone);
    /// `turns` stays this session's own observed property and goes to the shared merge by reference.
    @ObservationIgnored var transcriptIndex: ChatTranscript.Index = ChatTranscript.Index()
    var itemDates: [ItemIdentity: Date] { transcriptIndex.itemDates }
    var itemOffsets: [ItemIdentity: UInt64] { transcriptIndex.itemOffsets }
    var seen: Set<String> { transcriptIndex.seen }
    init(id: UUID, draftRepository: ChatDraftRepository = .shared) {
        self.id = id; draftCollection = ChatDraftCollection(repository: draftRepository)
    }

    var presentation: Presentation {
        Presentation(draft: draft, showChat: showChat, manualViewChoice: manualViewChoice, expanded: expanded,
            expandedToolGroups: expandedToolGroups, toolGroupIdentities: toolGroupIdentities,
            collapsedToolGroups: collapsedToolGroups, collapsedLiveTools: collapsedLiveTools, scrollAnchor: scrollAnchor,
            scrollPosition: scrollPosition.visibleAnchor() ?? scrollPosition.saved, atBottom: atBottom)
    }

    /// `view` false keeps the shown view as it is (a files view covers the tab) and restores the rest.
    func restorePresentation(_ saved: Presentation, view: Bool = true) {
        // Drafts restore from their conversation collection, independently of presentation.
        if view { setView(saved.showChat, reason: "conversation-restored") }
        manualViewChoice = saved.manualViewChoice
        expanded = saved.expanded; expandedToolGroups = saved.expandedToolGroups
        // Reconciled groups may use an identity from a later child. Retain
        // that mapping with disclosure choices when SSH recreates the session.
        toolGroupIdentities = saved.toolGroupIdentities
        displayedTurns = [:]
        cachedRows = nil; cachedVisibleRows = nil
        collapsedToolGroups = saved.collapsedToolGroups; collapsedLiveTools = saved.collapsedLiveTools
        scrollAnchor = saved.scrollAnchor; atBottom = saved.atBottom
        scrollPosition.restore(saved.scrollPosition)
    }

    func setPresented(_ visible: Bool, by view: UUID) {
        if visible { presentations.insert(view) } else { presentations.remove(view) }
        acknowledgeVisibleOutput()
    }

    private func acknowledgeVisibleOutput() {
        guard latestOutputIsVisible else { return }
        if hasNewMessages { hasNewMessages = false }
        if finishedUnseen { finishedUnseen = false }
        outputSeen?()
    }
    /// The newest output came into sight (the Mac clears what its terminal marked meanwhile: a bell).
    @ObservationIgnored var outputSeen: (() -> Void)?

    func revealLatestMessages() {
        atBottom = true
        followRevision = revision
        scrollPosition.jumpToLatest()
        scrollToLatestRequest = System.uuid()
    }

    /// A conversation replaced inside the same agent process (/clear, /new) keeps
    /// that process's model and effort; the agent does not report them again
    /// until its next reply. `keepingTranscript`: the same conversation under a new
    /// id (continued in a new file, resumed); its rows, their disclosure and the
    /// reader's place stay, and the new id's records merge into them.
    func resetConversation(keepingConfiguration: Bool = false, keepingTranscript: Bool = false) {
        search.close(); search.query = ""; searchMatches = []; searchIndex = ChatSearch()
        transcriptArrivals.reset(); typingReveals.reset()
        sideConversation?.close(); sideConversation = nil
        draftCollection.persist(flush: true)
        command = nil; commandResult = nil
        clearQuestions()
        nativeInputs.removeAll()
        unsettled = nil; settling = nil; recentlySent = []
        terminalPromptNotice = nil
        serviceTier = nil; collaborationMode = nil; threadName = nil; goal = nil
        settingsRevision = 0; goalRevision = 0; usage = nil
        invalidateQueuedDestination(replacing: true)
        queuedSubmissionID = nil
        editingQueuedID = nil; editingQueuedDraftID = nil; selectedQueuedID = nil; hoveredQueuedID = nil
        modelPicker?.abandon(); modelPicker = nil
        modelChoices = ChatModelChoicesCache()
        relinquish()
        retiredInteraction = false
        optimisticPrompt = nil
        replyArm = nil; pendingReply = nil; landedReply = nil
        approvals = []
        if !keepingTranscript {
            turns = []; transcriptIndex = ChatTranscript.Index(); toolLayouts.removeAll()
            hasEarlier = false; loadingEarlier = false; earlierError = nil
            hasNewMessages = false; scrollPosition.clear(); toolGroupIdentities = [:]; patchPairs = [:]; displayedTurns = [:]
        }
        transcriptPath = nil; transcriptAvailable = false; version = nil
        loadingHistory = false; promptBoundary = nil
        busy = false; subagents = []; shells = []; nativeActivity = nil; submissionID = nil; interruptionID = nil; activeTurnID = nil; awaitingPromptAck = false; starting = false; observedCommand = nil
        submissionFailure = nil; status = nil; title = nil; transcriptTitle = nil
        if !keepingConfiguration { reportedModel = nil; effort = nil }
        configurationRevision = System.uuid()
        terminalAttention = nil; agentAttention = nil
        if !keepingTranscript {
            expanded = []; expandedToolGroups = []; collapsedToolGroups = []; collapsedLiveTools = []; unabridgedToolGroups = []; thoughtsOnly = false; newestSteps = [:]; scrollAnchor = nil; atBottom = true
            followRevision = nil
        }
        revision += 1
    }

    func confirmConfiguration(model: String, effort: String?) {
        configurationRevision = System.uuid()
        applyConfiguration(model: model, effort: effort)
    }

    func applyConfiguration(model: String, effort: String?, revision: UUID? = nil) {
        guard revision == nil || revision == configurationRevision else { return }
        // Every chat.state carries these: an unchanged one writes nothing (the footer reads them).
        if reportedModel != model { reportedModel = model }
        if self.effort != effort { self.effort = effort }
    }

    /// A Pi tree switch replaces visible history while retaining the terminal
    /// binding and the user's presentation choices and draft. A prompt still
    /// being sent is not history either: the first read of the transcript it
    /// created is a replacement, and confirms its bubble in place. A bubble
    /// whose send ended unconfirmed leaves with the replaced history.
    func clearBranchHistory() {
        transcriptArrivals.reset(); typingReveals.reset()
        if approvals.contains(where: \.pending) {
            print("Chat transcript replacement preserves pending approvals: session=\(sessionID ?? "nil"), pending=\(approvals.filter(\.pending).count)")
        }
        if optimisticPrompt == nil || optimisticPromptRetained { optimisticPrompt = nil; submittedThinkingAt = nil }
        turns = []; transcriptIndex = ChatTranscript.Index(); toolLayouts.removeAll()
        toolGroupIdentities = [:]; patchPairs = [:]; displayedTurns = [:]
        activeTurnID = nil; hasEarlier = false; loadingEarlier = false; earlierError = nil
        scrollPosition.clear(); scrollAnchor = nil; atBottom = true
        expanded = []; expandedToolGroups = []; collapsedToolGroups = []; collapsedLiveTools = []; unabridgedToolGroups = []; thoughtsOnly = false; newestSteps = [:]
        revision += 1
    }

    /// Turns and recorded items a replacement page proved gone (`items` by turn and record id), and what
    /// indexes them; a turn left without items goes too. The rest of the transcript and every presentation
    /// choice stay, so rows that remain keep their identity and place.
    func drop(turns ids: Set<String>, items: Set<ItemIdentity> = []) {
        // `turns` is observed: written only when something goes.
        var kept = turns
        guard let emptied = ChatTranscript.drop(ids, items: items, turns: &kept, index: &transcriptIndex) else { return }
        turns = kept
        if let active = activeTurnID, emptied.contains(active) { activeTurnID = nil }
        revision += 1
    }

    func turn(_ id: String, at date: Date = Date(), fileOffset: UInt64? = nil) -> Int {
        ChatTranscript.turn(id, at: date, fileOffset: fileOffset, in: &turns)
    }

    /// The shared merge (`ChatTranscript.insert`), then this view's part of a live arrival: its entrance, unread and
    /// the follow revision.
    func insert(_ item: ChatItem, turnID: String, at date: Date = Date(), historical: Bool = false, fileOffset: UInt64? = nil) {
        var item = item
        // The new turn's first bubble content takes over the placeholder's row; content before it shows skips it.
        if !historical, item.kind == .assistant || item.kind == .tool || item.kind == .reasoning && !item.text.isEmpty {
            if let pending = pendingReply, turnID != pending.afterTurn {
                item.rowID = item.rowID ?? pending.id
                pendingReply = nil
                let landed = ChatLandedReply(rowID: pending.id, at: ProcessInfo.processInfo.systemUptime)
                landedReply = landed
                Task { @MainActor [weak self] in
                    try? await Task.sleep(for: .seconds(ChatReplyHalo.settle))
                    if self?.landedReply == landed { self?.landedReply = nil }
                }
            } else if let arm = replyArm, turnID != arm.afterTurn { replyArm = nil }
        }
        // The first steps under a new message: the group before it folds.
        let written = turns.last { $0.id == turnID }?.items.last { $0.kind != .reasoning || !$0.text.isEmpty }
        let left = !historical && turnID == liveTurnID && item.isStep && written?.isStep == false ? newestGroup(of: turnID) : nil
        let result = ChatTranscript.insert(item, turnID: turnID, at: date, historical: historical, fileOffset: fileOffset,
                                           turns: &turns, index: &transcriptIndex)
        if let left, !groupIsLive(left) { holdSteps(left) }
        // An acknowledged optimistic prompt already animated under its rowID.
        if result.added, !historical, showChat, atBottom, !loadingHistory, item.rowID == nil {
            // A burst's later rows enter without motion; the document pins them to the bottom directly.
            if transcriptArrivals.admitsMotion() {
                transcriptArrivals.record(ChatItem.row(item.id, in: turnID))
                scrollPosition.expectArrival()
            }
        }
        // A streamed reply that starts while the chat shows, or a short posted one, types out from its first word.
        if result.added, !historical, showChat, !loadingHistory, item.kind == .assistant {
            typingReveals.arrived(item.row(in: turnID), agent: agentID, completed: item.completed)
        }
        // A record published again unchanged (the helper repeats a turn's records with its state) moves nothing:
        // no revision, so no transcript pass and no follow scroll for it.
        if !historical, result.added || result.changed {
            // Once unread, a hidden tab's further output writes nothing: attention and every glyph read this flag.
            if result.changed, !hasNewMessages, !latestOutputIsVisible { hasNewMessages = true }
            followRevision = atBottom ? revision + 1 : nil
            revision += 1
        }
    }

    /// Historical publication (`ChatTranscript.mergeHistorical`): one merge and one publication per batch.
    func mergeHistorical(_ records: [ChatRecord]) {
        ChatTranscript.mergeHistorical(records, turns: &turns, index: &transcriptIndex)
    }

    /// Arms the reply placeholder for a prompt just sent: it shows `delay` after this, once the agent acknowledged it.
    func armPendingReply(delay: TimeInterval = ChatPendingReply.delay) {
        let token = System.uuid()
        replyArm = (turns.last?.id, false, token)
        pendingReply = nil; landedReply = nil
        Task { @MainActor [weak self] in
            try? await Task.sleep(for: .seconds(delay))
            guard let self, self.replyArm?.token == token else { return }
            self.replyArm?.delayed = true
            self.showPendingReplyIfDue()
        }
    }

    private func showPendingReplyIfDue() {
        guard let arm = replyArm, arm.delayed, !awaitingPromptAck, active, busy || starting else { return }
        replyArm = nil
        let reply = ChatPendingReply(id: "pending-reply-" + System.uuid().uuidString, afterTurn: arm.afterTurn)
        if showChat, atBottom {
            transcriptArrivals.noteMotion()
            transcriptArrivals.record(reply.id)
            scrollPosition.expectArrival()
        }
        pendingReply = reply
        followRevision = atBottom ? revision + 1 : nil
        revision += 1
    }

    /// The turn ended: a placeholder nothing took over goes, and the composer has the activity again (a landed reply's
    /// halo finishes settling).
    private func endPendingReply() {
        replyArm = nil
        if pendingReply != nil { pendingReply = nil; followRevision = atBottom ? revision + 1 : nil; revision += 1 }
    }

    /// A prompt's reply shows (or is about to show) where the agent's activity is: the composer's border stays neutral
    /// from the send until the reply's halo has settled, so only one light moves; then the composer's light comes back.
    /// While the placeholder is scrolled out of view, the composer keeps its light.
    var replyHaloOwnsActivity: Bool { replyArm != nil || replyShowsStatus || landedReply != nil }
    /// The placeholder shows the agent's activity (ChatReplyPlaceholderStatus) in view: the composer footer's dims and
    /// stills meanwhile.
    var replyShowsStatus: Bool { pendingReply != nil && replyBubbleInView }

    func showOptimisticPrompt(_ text: String, attachments: [ChatAttachment] = [], at date: Date = .now) {
        optimisticPromptDelivered = false
        optimisticPromptRetained = false
        // A message steered into the running turn joins it, and its clock.
        if !busy { submittedThinkingAt = date }
        var prompt = ChatItem(id: "pending-" + System.uuid().uuidString, kind: .user, text: text)
        prompt.attachments = attachments
        optimisticPrompt = prompt
        optimisticPromptBoundary = ChatPromptBoundary(turns)
        followRevision = atBottom ? revision + 1 : nil
        revision += 1
    }

    func matchesPrompt(_ item: ChatItem) -> Bool {
        guard let pending = optimisticPrompt else { return false }
        return AgentInput.records(item, prompt: pending.text, attachments: pending.attachments)
    }

    func reconcilePrompt(_ item: ChatItem) -> ChatItem {
        guard matchesPrompt(item), let pending = optimisticPrompt else { return item }
        optimisticPrompt = nil
        return item.reconciled(with: pending)
    }

    func failOptimisticPrompt(restoreDraft: Bool) {
        submittedThinkingAt = nil
        replyArm = nil; pendingReply = nil
        // Confirmed input remains part of the read-only conversation even if
        // its transcript record has not arrived. Reconcile it when that record
        // becomes available instead of hiding it or recreating a draft.
        guard let pending = optimisticPrompt else { return }
        if optimisticPromptDelivered { optimisticPromptRetained = true; return }
        if restoreDraft {
            drafts.restore(ChatDraft(text: pending.text, multiline: pending.text.contains("\n"), attachments: pending.attachments))
        }
        optimisticPrompt = nil
        followRevision = atBottom ? revision + 1 : nil
        revision += 1
    }

    func relinquish() {
        // Subscription failure can precede process exit and presentation retention. Keep the
        // old request's retirement even after its card no longer reports itself as pending.
        if approvals.contains(where: \.pending) || !questions.isEmpty { retiredInteraction = true }
        approvals.forEach { $0.resolve(.terminal) }
    }
}
#endif

extension ChatItem {
    /// Adopts the optimistic prompt bubble's row identity and composer thumbnails so the confirmed record replaces it in place.
    func reconciled(with pending: ChatItem) -> ChatItem {
        var confirmed = self
        confirmed.rowID = pending.id
        confirmed.attachments = ChatAttachment.merge(attachments, keeping: pending.attachments)
        return confirmed
    }
}

/// Cumulative agent-reported usage. Missing counters remain unknown.
struct ChatUsage: Sendable, Equatable {
    var input: Int?
    var output: Int?
    var contextTokens: Int?
    var contextWindow: Int?
    var costUSD: Double?
    /// The model is used through a subscription (Pi): the cost is what the tokens would have cost, not a charge.
    var subscription: Bool = false

    init?(_ usage: Api.ChatUsage) {
        input = usage.input.map { Int(clamping: $0) }
        output = usage.output.map { Int(clamping: $0) }
        contextTokens = usage.last.map { Int($0) }
        contextWindow = usage.window.map { Int($0) }
        if let cost = usage.costUsd, cost.isFinite, cost >= 0 { costUSD = cost }
        subscription = usage.subscription ?? false
        guard input != nil || output != nil || contextTokens != nil || contextWindow != nil || costUSD != nil else { return nil }
    }
    var contextRemaining: Double? {
        guard let contextTokens, let contextWindow, contextWindow > 0 else { return nil }
        return min(1, max(0, 1 - Double(contextTokens) / Double(contextWindow)))
    }

    /// "$0.042", as Pi's footer, "(sub)" for a subscription; nil without a cost or while nothing was spent on an API key.
    var costText: String? {
        guard let costUSD, costUSD > 0 || subscription else { return nil }
        return String(format: "$%.3f", costUSD) + (subscription ? " (sub)" : "")
    }

    /// A token count as the Mac's activity popover and the phone's working row show it: "980", "12.3K", "1.2M"; "—"
    /// when unknown.
    static func count(_ value: Int?) -> String {
        guard let value else { return "—" }
        if value >= 1_000_000 { return String(format: "%.1fM", Double(value) / 1_000_000) }
        if value >= 1_000 { return String(format: "%.1fK", Double(value) / 1_000) }
        return String(value)
    }
}

struct ChatRecord: Sendable {
    enum Action: Sendable {
        case item(ChatItem), started, ended
        /// Text a native slash command printed without starting a model turn.
        case commandOutput(String)
    }
    let key: String
    let turnID: String
    let date: Date
    let action: Action
    var fileOffset: UInt64? = nil
    var durableEnd: Date? = nil

    /// Stable, lowercase SHA-256 keys without 32 printf/NSString allocations.
    static func contentKey(_ bytes: Data) -> String {
        let digits: [UInt8] = Array("0123456789abcdef".utf8)
        var result = [UInt8](); result.reserveCapacity(64)
        for byte in SHA256.hash(data: bytes) {
            result.append(digits[Int(byte >> 4)]); result.append(digits[Int(byte & 15)])
        }
        return String(decoding: result, as: UTF8.self)
    }
}

/// JSON values shown as text (tool inputs and outputs).
enum TranscriptParser {
    static func printable(_ value: Any?) -> String {
        guard let value else { return "" }
        if let string = value as? String { return string }
        guard let data = try? JSONSerialization.data(withJSONObject: value, options: [.prettyPrinted, .sortedKeys, .fragmentsAllowed]) else { return "" }
        return String(decoding: data, as: UTF8.self)
    }
}

enum AgentInput {
    /// What a harness sends for a command-looking chat message (c1654cc AgentDiscovery.literalMessage; codex
    /// and claude fence it, pi takes it as is): a code fence longer than any inside it.
    static func fenced(_ text: String) -> String {
        guard isCommand(text) else { return text }
        var backticks = 0, tildes = 0, longestBackticks = 0, longestTildes = 0
        for scalar in text.unicodeScalars {
            backticks = scalar == "`" ? backticks + 1 : 0; tildes = scalar == "~" ? tildes + 1 : 0
            longestBackticks = max(longestBackticks, backticks); longestTildes = max(longestTildes, tildes)
        }
        let useBackticks = longestBackticks <= longestTildes
        let fence = String(repeating: useBackticks ? "`" : "~", count: max(3, (useBackticks ? longestBackticks : longestTildes) + 1))
        return fence + "\n" + text + (text.hasSuffix("\n") ? "" : "\n") + fence
    }

    /// A user record the agent wrote for `prompt`: its text as sent, or fenced as the harness types a command-like
    /// prompt (the optimistic bubble it confirms, on both apps).
    static func records(_ item: ChatItem, prompt: String, attachments: [ChatAttachment]) -> Bool {
        // Paths tell two attachment-only prompts apart; a record that names none (an agent that kept only text) has none.
        guard item.attachments.isEmpty || ChatAttachment.same(item.attachments, attachments) else { return false }
        return records(item, prompt: prompt, attachments: attachments.count)
    }

    static func records(_ item: ChatItem, prompt: String, attachments: Int = 0) -> Bool {
        guard item.kind == .user else { return false }
        // The helper takes attachment references out of a user record's text (helper/bin/src/parts/chat/attachments.rs); a
        // record that names some must name as many as were sent. One that names none is an agent that kept only text.
        guard item.attachments.isEmpty ? attachments == 0 || !prompt.isEmpty : item.attachments.count == attachments else { return false }
        let text = item.text.trimmingCharacters(in: .whitespacesAndNewlines)
        return [prompt, fenced(prompt)].contains { $0.trimmingCharacters(in: .whitespacesAndNewlines) == text }
    }

    /// Native editor commands need delivery confirmation, not a model-turn ack.
    static func isCommand(_ text: String, multiline: Bool = false) -> Bool {
        guard !multiline else { return false }
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.hasPrefix("/") || trimmed.hasPrefix("!")
    }
}

/// One usage window of `chat.limits`, as the agent reports it.
struct ChatLimitWindow: Decodable, Equatable, Sendable {
    let name: String
    let used: Int
    let resets_at: TimeInterval

    /// One window among an agent's: its length.
    var id: String { name }

    /// Whether a group's windows are shown: an agent's without groups, and of Antigravity's ("Gemini Models",
    /// "Third-party") Gemini's alone.
    static func shows(group: String?) -> Bool { group.map { $0.lowercased().hasPrefix("gemini") } ?? true }

    /// Whether the agent said when it resets (Antigravity says none for a window not used yet).
    var resetKnown: Bool { resets_at > 0 }

    /// "5-hour", "Weekly"; another length (`window_<minutes>`, Codex) in the largest whole unit.
    var title: String {
        if name == "five_hour" { return "5-hour" }
        if name == "seven_day" { return "Weekly" }
        guard name.hasPrefix("window_"), let minutes = Int(name.dropFirst("window_".count)), minutes > 0 else { return name }
        if minutes % 1440 == 0 { return "\(minutes / 1440)-day" }
        if minutes % 60 == 0 { return "\(minutes / 60)-hour" }
        return "\(minutes)-minute"
    }
    var resets: Date { Date(timeIntervalSince1970: resets_at) }

    /// The window's length in minutes (`five_hour` 300, `seven_day` 10080, `window_<minutes>`); nil for a name not known.
    var minutes: Int? {
        if name == "five_hour" { return 300 }
        if name == "seven_day" { return 10080 }
        guard name.hasPrefix("window_") else { return nil }
        return Int(name.dropFirst("window_".count)).flatMap { $0 > 0 ? $0 : nil }
    }

    /// "resets in 2h 18m" within a day, then "resets Thu 9:40am".
    func resetText(now: Date, timeZone: TimeZone = .current) -> String {
        let left = resets.timeIntervalSince(now)
        if left < 24 * 3600 { return "resets in " + ChatTranscript.elapsed(max(0, left)) }
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.timeZone = timeZone
        formatter.amSymbol = "am"; formatter.pmSymbol = "pm"
        formatter.dateFormat = "EEE h:mma"
        return "resets " + formatter.string(from: resets)
    }
}

/// What the Mac's popover and the phone's working row say about one agent's limits.
struct ChatLimitsWording: Equatable {
    let agent: String
    let title: String
    let plan: String
    let explanation: String
    let none: String

    /// A Pi extension the user installed.
    static func `extension`(_ name: String) -> Self {
        Self(agent: name, title: "Show limits from \(name)?", plan: "From \(name)",
             explanation: "This Pi extension, which you installed, contacts its provider when you open this popover, at most once a minute. Dispatch only shows what it reports.",
             none: "\(name) reported no limits.")
    }

    /// `opening`: what the user does that reads the limits ("open this popover" on the Mac, "unfold the working row" on
    /// the phone); `pace`: how often at most ("once a minute" on the Mac, "every 10 minutes" on the phone).
    static func of(_ agentID: String, opening: String = "open this popover", pace: String = "once a minute") -> Self? {
        switch agentID {
        case "claude":
            Self(agent: "Claude Code", title: "Show Claude Code limits here?", plan: "Your Claude plan",
                 explanation: "Dispatch asks Claude Code only when you \(opening), at most \(pace). It sets Claude Code's status line for a moment, then puts it back.",
                 none: "No limits to show. Claude Code reports them for Pro, Max and Ultra plans.")
        case "codex":
            Self(agent: "Codex", title: "Show Codex limits here?", plan: "Your ChatGPT plan",
                 explanation: "Dispatch asks Codex only when you \(opening), at most \(pace). Codex then asks OpenAI for your plan's usage.",
                 none: "No limits to show. Codex reports them when you sign in with ChatGPT.")
        case "agy":
            Self(agent: "Antigravity", title: "Show Antigravity limits here?", plan: "Your Gemini quota",
                 explanation: "Dispatch asks Antigravity only when you \(opening), at most \(pace). It runs agy usage, which asks Google for your quota.",
                 none: "No limits to show. Antigravity reports them when you sign in with Google, not with a Gemini API key.")
        case "grok":
            Self(agent: "Grok", title: "Show Grok limits here?", plan: "Your Grok plan",
                 explanation: "Dispatch asks Grok only when you \(opening), at most \(pace). It runs grok usage, which asks xAI for your plan's usage.",
                 none: "No limits to show. Grok reports them when you sign in with a plan of your own, not with an API key.")
        default: nil
        }
    }
}
