import DispatchCore
import DispatchWire
import Foundation
import Observation
import SwiftUI

/// One agent conversation on the phone: a terminal whose tree pane carries a chat, read and driven over the helper's
/// chat part (`ChatLink`: its value, records and interactions, and the typed commands). The phone's counterpart
/// of the Mac's `ChatSession` plus the helper half of `ChatCoordinator` (ChatCoordinator+Helper.swift), without the
/// Mac's view state. It keeps docs/architecture.md's agent-request and delivery invariants:
///
/// - It attaches (chat.open) only for a terminal the tree binds a chat to, and treats the conversation as verified
///   once the helper's history for it arrives.
/// - Approvals and question replies belong to the subscription that delivered them; a lost link retires them.
/// - Losing the link or the chat pauses input but keeps the transcript and the drafts.
/// - Queued messages live on the device (`ChatOutbox`) until delivered and are mirrored into the helper's queue while
///   connected; a message whose delivery the device cannot establish is paused for the user, never sent again.
///
/// Identity is the host plus the terminal's topology key: node ids belong to one helper process and change with every
/// reconnect (docs/ios.md, Helper contract).
@MainActor @Observable
final class MobileChatSession: Identifiable {
    typealias Phase = ChatSessionPhase

    /// An approval card (M4b): the request, when it arrived, and the subscription it belongs to.
    struct Approval: Identifiable {
        let pending: PendingApproval
        let interaction: HelperChat.Interaction
        let arrived: Date
        fileprivate let generation: UUID
        /// The turn of the thread's last row when it arrived: its card belongs to that turn when the producer names none
        /// (Claude's hooks), so a decided card never sinks below the turns after it.
        var anchor: String? = nil
        /// The chip the user chose (shown as their reply).
        var chosen: ApprovalChoice?
        var id: UUID { pending.id }
    }

    nonisolated let key: ChatConversationKey
    nonisolated var id: ChatConversationKey { key }
    /// The host's display name (banner, captions, facts).
    var hostName: String

    private(set) var link: HostLinkState = .disconnected
    /// Why the host is not connected yet (`HostSession.problem`), for the banner.
    private(set) var linkProblem: String?
    /// The host's route; nil while not connected.
    @ObservationIgnored private(set) var route: UInt64?
    /// Names the connection behind `route`: a new route is a new helper, whose queue starts empty.
    @ObservationIgnored private var helperToken = UUID()
    /// The terminal's node id on this host.
    private(set) var terminal: UInt64?
    /// The chat the tree binds in this terminal (the host's chat list id): another agent session there is another chat.
    private(set) var chat: UInt32?
    /// The agent session the helper's history names (its process: what a queued message was typed for).
    private(set) var binding: HelperChat.Binding?
    @ObservationIgnored private var boundProcess: Api.ChatProcess?
    private(set) var phase = Phase.detached {
        didSet { if phase != oldValue { phaseChanged?(self) } }
    }
    /// Called when `phase` changes (the Agents list's prewarming opens one conversation at a time,
    /// `ChatConversations.advancePrewarm`).
    @ObservationIgnored var phaseChanged: ((MobileChatSession) -> Void)?
    @ObservationIgnored let presence: (any ChatTerminalPresence)?

    // The conversation, as the helper names it.
    private(set) var conversation: String?
    private(set) var agentKey: String?
    private(set) var agentLabel: String?
    private(set) var commands: [String] = []
    private(set) var nativeQueue = false
    /// What the thread and the lists show: `latest` as of its last presentation, at once for anything but a live record
    /// that only streams on, which reaches it with the next ones (`presentSoon`, docs/ios.md, Thread updates).
    private(set) var transcript = MobileTranscript()
    /// The transcript as the helper's records left it, which the session's own logic reads; views read `transcript`.
    /// No `oldValue` in the observer: it would copy the transcript on every change made in place.
    @ObservationIgnored private(set) var latest = MobileTranscript() {
        didSet {
            refreshStepIfChanged()
            unpresented = true
            if !holdingPresentation { present() }
        }
    }
    /// The open turn's tool steps `currentStep` was read from (`refreshStepIfChanged`).
    @ObservationIgnored private var stepSource: StepSource?
    /// `latest` changed since `transcript` last took it.
    @ObservationIgnored private var unpresented = false
    /// A change being applied decides itself when it is presented (`receive(live:)`).
    @ObservationIgnored private var holdingPresentation = false
    /// Counts presentations: one scheduled for an earlier count does nothing.
    @ObservationIgnored private var presentationTicket = 0
    @ObservationIgnored private var presentationScheduled = false
    /// Whether live records that only stream on wait for the next presentation (off while testing, as the typed reveal
    /// and the Mac's `ChatSession.readingHoldEnabled`: tests read rows as records land; this session's own tests turn
    /// it on, `holdsRecords`).
    static var recordsHoldEnabled = !System.testing && System.environment("XCTestConfigurationFilePath") == nil
        && System.environment("XCTestSessionIdentifier") == nil
    @ObservationIgnored var holdsRecords = MobileChatSession.recordsHoldEnabled
    /// The longest such a record waits. The typed reveal runs about 0.3 s behind what has arrived
    /// (`ChatTypingClock.lag`), so a reply still types without a stop; at 0.1 s a streamed reply cost twice the CPU.
    static let recordsHold: TimeInterval = 0.25
    /// Runs a presentation after a delay; tests step it by hand.
    @ObservationIgnored var presentationTimer: (TimeInterval, @escaping @MainActor @Sendable () -> Void) -> Void = { delay, run in
        DispatchQueue.main.asyncAfter(deadline: .now() + delay) { MainActor.assumeIsolated { run() } }
    }
    /// Thread views showing this session (`ChatThreadView`), and whether the newest follows its end.
    @ObservationIgnored private(set) var threadsShown = 0
    @ObservationIgnored private var threadFollows = true
    /// Live replies typing out as they stream (`ChatTypingReveals`): presentation only, never saved.
    @ObservationIgnored let typing = ChatTypingReveals()
    /// Where the thread was being read when it was last scrolled or left (`ChatThreadView`); nil while it showed its
    /// end. The next thread view opens there, so leaving the tab and coming back keeps the place. In memory only.
    @ObservationIgnored var readingPosition: ChatReadingPosition? {
        didSet {
            guard readingPosition == nil, oldValue != nil else { return }
            for turn in latest.heldThinkingTurns { scheduleThinkingFold(turn, after: 0.3) }
        }
    }
    /// The open turn's current step as a phrase ("Editing Sidebar.tsx"), and when that turn started: Spaces' tab lines
    /// read these, which change only when the step or the turn does, never with every streamed word of the transcript.
    private(set) var currentStep: String?
    /// The same step by its kind only ("Running shell command…"), for Agents' rows (`WatchSnapshotBuilder.gist`).
    private(set) var currentStepGist: String?
    /// What the agent last said in the open turn, its first line (`TabsStatus.note`); nil before it has written in it.
    private(set) var currentNote: String?
    /// The open turn's prompt, its first line: Agents' row says what the agent works on before it has written.
    private(set) var currentPrompt: String?
    /// The open turn's newest reasoning, when it comes after the agent's newest message in the turn (`TabsNote.thought`).
    private(set) var currentThought: String?
    /// The current step's kind (Agents' badge) and the steps since the agent last wrote, as the working row counts them.
    private(set) var currentStepKind: ChatStep.Kind?
    private(set) var currentStepCount = 0
    private(set) var openTurnStarted: Date?
    private(set) var loadingHistory = false {
        didSet {
            guard loadingHistory != oldValue else { return }
            loadingSince = loadingHistory ? Date() : nil
            if !loadingHistory { historyPending = false }
        }
    }
    /// When the conversation began loading (the loading line's clock).
    private(set) var loadingSince: Date?
    /// The helper answered and is reading the transcript (`history_pending`): the loading line's second stage.
    private(set) var historyPending = false
    private(set) var earlier: String?
    var hasEarlier: Bool { earlier != nil }
    /// An earlier page can load now: there is one, the conversation is verified and the cursor is this subscription's
    /// (not a kept transcript's, `seeded`).
    var canLoadEarlier: Bool { earlier != nil && phase == .verified && seed == nil }
    private(set) var loadingEarlier = false
    private(set) var earlierError: String?

    // The agent's reported state (chat.state).
    private(set) var busy = false
    /// The agent's running subagents (`State.agents`, the Mac's `ChatSubagent`): their task, type, tokens and start.
    private(set) var subagents: [ChatSubagent] = [] {
        didSet { if runningSubagents != subagents.count { runningSubagents = subagents.count } }
    }
    /// How many run: what `working` and the goal's status read, so a subagent's token count (about once a second)
    /// changes only the views that show it, not the whole thread.
    private(set) var runningSubagents = 0
    /// Background shells the agent reports running (`State.shells`); they outlive their turn, a server by hours.
    private(set) var shells: [ChatShell] = []
    private(set) var activity: String?
    private(set) var model: String?
    /// The model as the Mac's footer names it (opus 5.5), never the menu's alias or the raw ID (claude-opus-5-5).
    var modelLabel: String? { model.map(AgentModelMenu.label(for:)) }
    private(set) var effort: String?
    private(set) var attention: String?
    private(set) var title: String?
    private(set) var compacting = false
    private(set) var version: String?
    /// The agent's goal (Codex's `/goal`, `State.goal`, `ChatGoal`), and when it last changed (its time runs on from there).
    private(set) var goal: ChatGoal?
    private(set) var goalUpdatedAt = Date()
    /// The agent's token counts (`State.usage`, `ChatUsage`).
    private(set) var usage: ChatUsage?
    /// A new objective for the goal, typed into Codex's goal editor once it asks (`/goal edit`).
    @ObservationIgnored private var goalEdit: String?

    // The thread's controls the header shares (C1, C3, C4b).
    /// Find in the conversation (C1).
    let search = ChatThreadSearch()
    /// The side conversation (C3), while one is open; `showingSide` pushes its screen.
    private(set) var side: MobileSideConversation?
    var showingSide = false
    /// Forks this phone started and has not seen closed: a fork outlives a dropped link (the helper has no cleanup on
    /// disconnect), so the next connection asks for each to be closed (`closeOrphanedSides`).
    @ObservationIgnored private(set) var openForks: Set<String> = []
    /// The Manage goal sheet (C4b).
    var managingGoal = false
    /// The model and effort sheet (`ChatSettingsSheet`): the title menu's Model, a fresh chat's intro.
    var choosingSettings = false
    /// The running shells' sheet shows; it closes with the last shell.
    var showingShells = false
    /// A prompt was sent and the agent has not acknowledged it (no turn start or state since).
    private(set) var awaitingAck = false
    /// The acknowledged turn started; the agent counts as working until its next state (ChatSession.starting).
    private(set) var starting = false
    /// When the agent last began working, or with only shells left when the oldest of them started: the clock when the
    /// transcript tells neither the request's start nor a live turn's (`clockStart`).
    private(set) var workingSince: Date?
    /// `workingSince` counts the agent's own work (`agentWorks`), not its shells'.
    @ObservationIgnored private var agentClock = false
    /// When this phone sent the prompt the agent is working on.
    private(set) var submittedAt: Date? { didSet { updateClock { $0.submitted(at: submittedAt) } } }
    /// The request the agent works on (`ChatRequestClock`), as on the Mac.
    private var requestClock = ChatRequestClock()
    /// Where the clock beside "thinking" and "working" starts, for the working row, the rows of Agents and Spaces and
    /// the watch. With only shells left, a turn whose end was never written (interrupted) is not what runs.
    var clockStart: Date? {
        ChatActivity.started(submitted: submittedAt, request: requestClock.started,
                             turnStarted: agentWorks ? openTurnStarted : nil, workingSince: workingSince)
    }
    private func updateClock(_ change: (inout ChatRequestClock) -> Void) {
        var clock = requestClock
        change(&clock)
        if clock != requestClock { requestClock = clock }
    }
    /// When the agent last stopped working, and when the live turn last ended: the thread rides out the moment until
    /// the other half of that change arrives (`ChatThreadView.settle`), since state and records come apart.
    private(set) var stoppedWorking: Date?
    private(set) var turnEnded: Date?

    // Requests from the agent.
    private(set) var approvals: [Approval] = []
    private(set) var questions: [ChatSideQuestion] = []
    /// A helper approval arrived in this conversation (for Codex: its hooks are trusted).
    /// The agent's own dialog that owns its terminal (`chat.state`'s `dialog`): "approval" while Codex asks one itself.
    private(set) var dialog: String?

    /// The helper's queue snapshot (`chat.queue`, `queue.list`); what the phone shows is `queueRows`.
    private(set) var queue: [HelperChat.Queued] = []
    private(set) var queueBusy = false { didSet { reportSending() } }
    /// Queue rows a remove or Send now is on its way for (`QueueRow.id`): out of `queueRows` at once, back if refused.
    private(set) var leaving: Set<String> = []
    private(set) var queueError: String?

    // Sending.
    private(set) var optimisticPrompt: ChatItem? { didSet { if optimisticPrompt == nil { promptBoundary = nil } } }
    /// What the conversation held when the prompt was sent, on the host's clock.
    private struct PromptBoundary {
        var users: Set<String> = []
        var newest: Int64?

        init(_ turns: [ChatTurn]) {
            for item in turns.lazy.flatMap(\.items) {
                if item.kind == .user { users.insert(item.source?.id ?? item.id) }
                if let time = item.source?.time_ms { newest = max(newest ?? time, time) }
            }
        }

        func precedes(_ item: ChatItem) -> Bool {
            if users.contains(item.source?.id ?? item.id) { return false }
            guard let newest, let time = item.source?.time_ms else { return true }
            return time >= newest
        }
    }
    @ObservationIgnored private var promptBoundary: PromptBoundary?
    private(set) var sending = false { didSet { reportSending() } }
    /// Stop went (`stop`): from the press until the agent is idle, so the row says so at once.
    private(set) var stopping = false
    @ObservationIgnored private var stopToken: UUID?
    /// Why the last send, answer or queue change failed; cleared by the next one.
    var failure: String?
    /// A command's own result (chat.command, or the output it printed), shown until the next send.
    var commandResult: ChatCommandResult?
    /// The last command this phone sent, which titles the output it prints.
    @ObservationIgnored private var lastCommand: String?

    // Attachments (docs/ios.md, Attachments).
    /// Files on their way to the host (`attachments.put`), in the composer's strip until stored; never saved, so a quit
    /// mid-upload drops them. Each belongs to the draft it was started for, and lands there.
    private(set) var uploads: [ChatUpload] = []
    /// The uploads of the draft the composer shows.
    var draftUploads: [ChatUpload] {
        let draft = drafts.shape.id
        return uploads.filter { $0.draft == draft }
    }
    /// Why the last attach did nothing (too many, too large, unreadable, still uploading), shown above the composer
    /// until the next attach or send.
    var attachmentError: String?
    /// What each upload reads, kept for Retry.
    @ObservationIgnored private var uploadSources: [String: MobileAttachmentSource] = [:]

    // Model and effort (M3b): menus are choice metadata only, cached per agent and conversation.
    @ObservationIgnored let modelChoices = ChatModelChoicesCache()
    private(set) var modelsLoading = false
    /// Settings chosen before the conversation opened (New chat, M9a), applied once it is verified.
    var pendingSettings: (model: String, effort: String?)?
    /// The agent this phone just started in the tab (New chat, New tab's agents), by label, until its conversation is
    /// verified, input pauses or `launchLimit` passes: the thread says "Starting Claude…" with a spinner meanwhile, as
    /// the Mac's tab covers an agent's launch until Chat opens.
    private(set) var launching: String?
    @ObservationIgnored private var launchTicket = UUID()
    static let launchLimit: Duration = .seconds(15)

    let drafts: ChatDraftCollection
    let outbox: ChatOutbox

    @ObservationIgnored private var generation = UUID()
    /// The send `sending` stands for: one that ends after a reconnect started another still clears its own flag only.
    @ObservationIgnored private var sendTicket = 0
    /// The chat part on this terminal's chat while open (side conversations start their forks on it).
    @ObservationIgnored private(set) var part: ChatLink?
    @ObservationIgnored private var retained = false
    @ObservationIgnored private var reconciling = false
    /// Device queue items with a helper operation in flight (a snapshot without them proves nothing yet).
    @ObservationIgnored private var inFlight: Set<UUID> = [] { didSet { reportSending() } }
    /// What the terminal presence last heard: whether this conversation is sending through it (Reset terminal waits).
    @ObservationIgnored private var reportedSending = false
    /// A drain is running; another request runs it once more when it ends.
    @ObservationIgnored private var draining = false
    @ObservationIgnored private var drainAgain = false
    /// The live turn when the link dropped while the agent worked: if it is still running after the reconnect, the
    /// old helper cannot have started on its queue (drains wait for an idle agent).
    @ObservationIgnored private var dropTurn: String?
    /// Called with every applied change the conversation list cares about (state, records, approvals).
    @ObservationIgnored var changed: ((MobileChatSession) -> Void)?

    /// As the Mac's `ChatSession`: a message that may have been delivered (its draft came back, or its row waits for the
    /// user), the last messages sent from here, the tries of rows refused for a reason that passes and of an open that
    /// failed, and what notices a state that lasts too long.
    @ObservationIgnored private var unsettled: ChatUnsettled?
    @ObservationIgnored private var unsettledRows: [UUID: ChatUnsettled] = [:]
    @ObservationIgnored private var recentlySent: [String] = [] {
        didSet { if recentlySent.count > 10 { recentlySent.removeFirst(recentlySent.count - 10) } }
    }
    @ObservationIgnored private var retries: [UUID: ChatRetry] = [:]
    @ObservationIgnored private var reopening = ChatRetry.opening
    @ObservationIgnored private var openedAt: ContinuousClock.Instant?
    @ObservationIgnored private let watchdog = ChatWatchdog()
    /// This session in the chat log, for its lifetime.
    @ObservationIgnored private let logID = UUID()

    init(key: ChatConversationKey, hostName: String, presence: (any ChatTerminalPresence)? = nil,
         drafts: ChatDraftRepository = .shared, outbox: ChatOutbox = .shared) {
        self.key = key
        self.hostName = hostName
        self.presence = presence
        self.drafts = ChatDraftCollection(repository: drafts)
        self.outbox = outbox
    }

    /// The host's link and route changed (HostSession.link, .route).
    func update(link: HostLinkState, route: UInt64?, problem: String? = nil) {
        let previous = self.route
        if linkProblem != problem { linkProblem = problem }
        self.link = link
        self.route = link == .connected ? route : nil
        if self.route != previous { helperToken = UUID() }
        if self.route == nil {
            if previous != nil || phase != .detached { suspend(reason: nil) }
        } else if previous != self.route || phase == .detached {
            open()
        }
    }

    /// The tree's pane for this conversation's key: its current id and chat (nil: no agent session there now).
    func update(terminal: UInt64?, chat: UInt32?, process: Api.ChatProcess? = nil) {
        let previous = (self.terminal, self.chat, boundProcess)
        self.terminal = terminal
        self.chat = chat
        boundProcess = process
        guard terminal != previous.0 || chat != previous.1 || process != previous.2 else { return }
        if chat == nil || terminal == nil {
            if previous.1 != nil {
                busy = false; subagents = []; shells = []; showingShells = false; awaitingAck = false; starting = false; updateWorkingSince()
                suspend(reason: "\(agentName) exited. This transcript is read-only.")
            }
            return
        }
        // A new chat or a new node id: reopen, and the history decides what changed.
        if route != nil { open() }
    }

    var agentName: String { agentLabel ?? agentKey ?? "The agent" }

    /// This phone started `label` in the tab (`launching`).
    func launched(_ label: String) {
        guard phase != .verified else { return }
        let ticket = UUID()
        launchTicket = ticket
        launching = label
        Task { [weak self] in
            try? await Task.sleep(for: Self.launchLimit)
            guard let self, self.launchTicket == ticket else { return }
            self.launching = nil
        }
    }

    /// What the step line is read from: the open turn, its start, its tool items as they are now (each item's
    /// `presentationID` is new with any change to it) and the last message or thought written (the steps since then
    /// are counted), so a streamed reply word reads no steps.
    private struct StepSource: Equatable {
        let turn: String?
        let started: Date?
        let tools: [UUID]
        let written: String?
    }
    /// What the notes are read from: the open turn's last message, last reasoning and first prompt, as they are now.
    private struct NoteSource: Equatable {
        let turn: String?
        let said: UUID?
        let reasoned: UUID?
        let prompt: UUID?
    }
    @ObservationIgnored private var noteSource: NoteSource?

    /// How many times the open turn's steps were read for `currentStep` (checks).
    @ObservationIgnored private(set) var stepRefreshes = 0

    /// The step line again when the open turn or its tool items changed, its notes when the texts they read did.
    private func refreshStepIfChanged() {
        updateClock { $0.read(latest.turns) }
        let turn = latest.openTurn
        let items = turn?.items ?? []
        let source = StepSource(turn: turn?.id, started: turn?.started,
                                tools: items.compactMap { $0.kind == .tool ? $0.presentationID : nil },
                                written: items.last { $0.kind == .assistant || $0.isNarration && !$0.text.isEmpty }?.id)
        if source != stepSource {
            stepSource = source
            refreshStep(turn)
        }
        let notes = NoteSource(turn: turn?.id,
                               said: items.last { $0.kind == .assistant && !$0.text.isEmpty }?.presentationID,
                               reasoned: items.last { $0.kind == .reasoning && !$0.text.isEmpty }?.presentationID,
                               prompt: items.first { $0.kind == .user && !$0.text.isEmpty }?.presentationID)
        if notes != noteSource {
            noteSource = notes
            refreshNotes(turn)
        }
    }

    /// `currentStep` and `openTurnStarted` from the transcript (its running step, else its latest, as the watch's rows).
    private func refreshStep(_ turn: ChatTurn?) {
        stepRefreshes += 1
        let steps = turn.map { ChatStep.steps($0, directory: nil, reasoning: false) } ?? []
        let current = steps.last(where: \.running) ?? steps.last
        let step = current.map(WatchSnapshotBuilder.phrase)
        if currentStep != step { currentStep = step }
        let gist = current.map(WatchSnapshotBuilder.gist)
        if currentStepGist != gist { currentStepGist = gist }
        if currentStepKind != current?.kind { currentStepKind = current?.kind }
        let count = turn.map { ChatStep.current($0, directory: nil).filter { $0.kind != .think }.count } ?? 0
        if currentStepCount != count { currentStepCount = count }
        let started = turn.flatMap { $0.started.timeIntervalSince1970 > 0 ? $0.started : nil }
        if openTurnStarted != started { openTurnStarted = started }
    }

    /// The open turn's last message, newer thought and prompt as Spaces' and Agents' rows say them.
    private func refreshNotes(_ turn: ChatTurn?) {
        let note = turn.flatMap { $0.items.last { $0.kind == .assistant && !$0.text.isEmpty } }
            .flatMap { TabsNote.line($0.text) }
        if currentNote != note { currentNote = note }
        let said = turn?.items.lastIndex { $0.kind == .assistant && !$0.text.isEmpty }
        let thought = turn.flatMap { turn in
            turn.items.lastIndex { $0.kind == .reasoning && !$0.text.isEmpty }
                .flatMap { index in said.map { index > $0 } ?? true ? index : nil }
                .flatMap { TabsNote.thought(turn.items[$0].text) }
        }
        if currentThought != thought { currentThought = thought }
        let prompt = turn.flatMap { $0.items.first { $0.kind == .user && !$0.text.isEmpty } }.flatMap { TabsNote.line($0.text) }
        if currentPrompt != prompt { currentPrompt = prompt }
    }

    // MARK: Presenting the transcript

    /// `latest` reaches `transcript` now, with anything held; the conversation list hears of it when it changed outside
    /// a notification (which tells it anyway).
    func presentTranscript() {
        if present() { changed?(self) }
    }

    /// Whether anything was presented.
    @discardableResult
    private func present() -> Bool {
        presentationTicket += 1
        presentationScheduled = false
        guard unpresented else { return false }
        unpresented = false
        transcript = latest
        return true
    }

    /// A live record that only streams on (a reply's or thinking's next words, a tool step, its output): it reaches the
    /// thread with the records after it, at most `recordsHold` later, so a reply streaming in many small records
    /// rebuilds the thread a few times a second instead of once per record.
    private func presentSoon() {
        guard !presentationScheduled else { return }
        presentationScheduled = true
        let ticket = presentationTicket
        presentationTimer(Self.recordsHold) { [weak self] in
            guard let self, self.presentationTicket == ticket else { return }
            self.presentTranscript()
        }
    }

    /// A thread view shows this session, or stopped showing it (`ChatThreadView`): one appearing shows what is held.
    func threadShown(_ shown: Bool) {
        threadsShown = max(0, threadsShown + (shown ? 1 : -1))
        if shown { presentTranscript() }
        markBackground()
        watch()
    }

    /// Tells the helper whether this chat is in the background (no thread shows it: a warm or kept session), so that
    /// while the connection is paced (`HostSession.notificationPace`) its listing and records wait for a paced batch
    /// (`ChatLink.markBackground`, upstream aa2ec15); it changes nothing while pacing is off. The link sends only
    /// changes, in order.
    private func markBackground() {
        part?.markBackground(threadsShown == 0)
    }

    /// The shown thread follows its end, or stopped (`ChatFollow`): following again shows what is held at once.
    func threadFollowing(_ follows: Bool) {
        guard follows != threadFollows else { return }
        threadFollows = follows
        if follows { presentTranscript() }
    }

    /// A presentation waits for its time (checks).
    var presentationPending: Bool { presentationScheduled && unpresented }

    /// The agent is working, or shells it started still run: the working row (M5a) shows. Never how a message goes:
    /// that is `turnRunning`.
    var working: Bool { agentWorks || !shells.isEmpty && attention == nil }
    /// A turn or subagents run (the Mac's `agentWorks`): the agent's own work, without shells it left running. What the
    /// rows of Agents and Spaces and the watch show as working.
    var agentWorks: Bool { (turnRunning || runningSubagents > 0) && attention == nil }
    /// A turn runs or is about to (the Mac's optimistic `busy`); what the conversation list counts as working, and what
    /// a message queues behind or steers into.
    var turnRunning: Bool { (busy || awaitingAck || starting) && attention == nil }
    var waitingForUser: Bool {
        approvals.contains { $0.pending.pending } || questions.contains { $0.blocking && !$0.submitted }
    }
    /// What the working row says, by the rule the Mac's activity follows (`ChatActivity`): "thinking" while a turn runs,
    /// "working" while only subagents or shells do, else what it waits for, or "stopping".
    var indicator: ChatActivity {
        ChatActivity(connected: attention == nil, turnRunning: turnRunning, subagents: runningSubagents,
                     shells: shells.count, loading: false,
                     question: questions.contains { $0.blocking && !$0.submitted }
                        || approvals.contains { $0.pending.pending && $0.pending.questions != nil },
                     approval: approvals.contains { $0.pending.pending }, stopping: stopping)
    }
    /// Tells the terminal presence when sending starts and ends (`ChatTerminalPresence.sending`).
    private func reportSending() {
        let busy = sending || queueBusy || !inFlight.isEmpty
        guard busy != reportedSending else { return }
        reportedSending = busy
        presence?.sending(key, busy)
    }

    /// The terminal is attached, so the helper reads its screen: chat input can be verified (ChatTerminalPresence).
    var terminalAttached: Bool {
        guard let presence else { return true }
        return terminal != nil && route != nil && presence.attached(key)
    }
    /// What the thread says while the terminal is not attached (`terminalAttached`).
    var terminalNote: String {
        presence?.failure(key).map { "The terminal did not attach (\($0)). Trying again; messages wait in the queue." }
            ?? "Attaching the terminal… messages wait in the queue until it shows."
    }
    /// Codex asks an approval in its own terminal (the helper's `dialog` "approval"): its hooks are not trusted yet (or
    /// off, or fell back), so the thread says where it waits and how to bring the next ones here (docs/ios.md, Helper
    /// contract: "Surface native trust steps"). Never a guess: a Codex chat with nothing to approve says nothing.
    var approvalInTerminal: Bool { agentKey == "codex" && dialog == "approval" }

    private func log(_ event: ChatLogEntry.Event, code: String? = nil, mode: String? = nil, since: ContinuousClock.Instant? = nil,
                     seconds: Double? = nil, attempt: Int? = nil) {
        ChatLog.shared.record(event, .init(chat: logID, agent: agentKey ?? "unknown", version: version, remote: true), code: code, mode: mode,
                              seconds: seconds ?? since.map { $0.duration(to: .now) / .seconds(1) }, attempt: attempt)
    }

    /// What this chat should leave by itself, as it is now. Cheap: called with every event.
    private func watch() {
        guard ChatRecovery.enabled else { return }
        if watchdog.stalled == nil {
            watchdog.limits = ChatRecovery.limits
            watchdog.stalled = { [weak self] stall, seconds, time in self?.recover(from: stall, seconds: seconds, attempt: time) }
        }
        let live = route != nil && part != nil
        watchdog.watch(.opening, live && (phase == .opening || phase == .verified && loadingHistory))
        watchdog.watch(.acknowledgement, live && phase == .verified && awaitingAck && !sending)
        watchdog.watch(.working, live && phase == .verified && busy && threadsShown > 0)
    }

    /// A state lasted too long: the chat opens again, or the helper is asked for its state and the answer decides.
    /// Nothing is sent to the agent.
    private func recover(from stall: ChatStall, seconds: Double, attempt: Int) {
        log(.stuck, mode: stall.rawValue, seconds: seconds, attempt: attempt)
        guard route != nil else { return }
        if stall == .opening { return open() }
        let generation = generation, session = conversation, pending = optimisticPrompt?.id
        Task {
            guard let observed = try? await self.linked(generation).refresh(session: session), self.generation == generation,
                  self.phase == .verified else { return }
            self.receive(state: observed.state)
            if stall == .working, !self.busy { self.log(.recovered, mode: stall.rawValue, attempt: attempt) }
            // Taken, and the agent neither works nor shows it: the thread stops saying it works.
            if stall == .acknowledgement, self.awaitingAck, !self.sending, !observed.state.busy, !self.waitingForUser,
               self.optimisticPrompt?.id == pending {
                self.awaitingAck = false
                self.submittedAt = nil
                self.updateWorkingSince()
                self.log(.recovered, mode: stall.rawValue, attempt: attempt)
                if pending != nil {
                    self.failure = "\(self.agentName) has not started on your last message. If it does not appear, check Terminal."
                }
                await self.drainQueue()
            }
            self.watch()
            self.changed?(self)
        }
    }

    /// An open that failed for a reason that can pass is tried again, less often each time: the chat stayed paused
    /// until its pane or link changed.
    private func reopen(after error: any Error) {
        guard ChatRecovery.enabled, ChatRetry.reopens(code: (error as? HelperFailure)?.code), let delay = reopening.next() else { return }
        let paused = generation
        Task { [weak self] in
            try? await Task.sleep(for: .seconds(delay))
            guard let self, self.generation == paused, self.route != nil, case .paused = self.phase else { return }
            self.log(.stuck, code: "open_failed", mode: "opening", attempt: self.reopening.attempts)
            self.open()
        }
    }

    private func open() {
        guard let route, let terminal, let chat else { return }
        closeObservation()
        let generation = UUID()
        self.generation = generation
        phase = .opening
        openedAt = .now
        log(.opening)
        defer { watch() }
        if latest.isEmpty { loadingHistory = true }
        let part = ChatLink(route: route, pane: UInt16(exactly: terminal), chat: chat)
        self.part = part
        part.receive = { [weak self] event in self?.deliver { self?.receive(event, generation: generation) } }
        part.failed = { [weak self] error in
            guard let self, self.generation == generation else { return }
            self.fail(error)
        }
        #if DEBUG
        // A demo host's chat (DemoHelper): its recorded conversation, as chat.open shows one.
        if let demo = DemoHelper.chat(route: route, terminal: terminal) { return part.show(demo: demo.value, records: demo.records) }
        #endif
        // Immediately: the request is encoded and handed to the transport in this turn, not after whatever the main actor
        // runs first. A tap that pushes a thread opens its session in the tap's turn (`ChatConversations.opening`), and the
        // push's build and layout took 75–100 ms before this ran.
        Task.immediate { [weak self] in
            do {
                try await part.open()
                if self?.generation == generation { self?.markBackground() }
            } catch { if self?.generation == generation { self?.fail(error) } }
        }
    }

    // MARK: Opening ahead of the thread

    /// What a released session read, kept in memory (`ChatTranscriptStore`) so the conversation's next session shows it
    /// at once while its `chat.open` reconciles (`seed`). Only what the transcript says: never the agent's state, its
    /// requests or the queue, which belong to a live subscription.
    struct Kept {
        let transcript: MobileTranscript
        /// The conversation the transcript was read from (`chat.history`'s `session`).
        let conversation: String
        /// The earlier page's cursor when it was kept: only whether the transcript reached the conversation's start
        /// (nil) is used. A cursor belongs to the subscription's read of the recent page; the next `chat.open` reads it
        /// again and ends the old cursors (helper/harnesses/claude/src/archive.test.rs).
        let earlier: String?
        let readingPosition: ChatReadingPosition?
        /// `MobileTranscript.estimatedBytes`, for the store's bound.
        let bytes: Int
        /// The chat the transcript was read from (the pane's binding in the topology): only a session of that chat takes it.
        var chat: UInt32? = nil
        /// When it was kept: the "saved" line of a thread showing it without its host (`savedAt`).
        var saved = Date()
    }

    /// The seeded transcript's origin until the helper's history reconciles it (`receive(history:)`).
    private struct Seed {
        let conversation: String
        let reachedStart: Bool
        let saved: Date
    }
    @ObservationIgnored private var seed: Seed?
    /// Live records that came while the seed waited for the helper's page (`history_pending` already made the
    /// conversation live): applied once the page has reconciled the kept rows, so whether that page continues them is
    /// decided against the kept rows alone, and nothing that came meanwhile is lost to a replacement.
    @ObservationIgnored private var seededLive: [[HelperChat.Record]] = []

    /// The transcript shows what an earlier session kept and the helper's page has not reconciled it yet. Until the
    /// helper answers the conversation is not live (`opening` or `detached`); while it reads the transcript
    /// (`history_pending`) it is, but the kept cursor is not used (`canLoadEarlier`).
    var seeded: Bool { seed != nil }
    /// When the transcript shown was kept, while it shows unreconciled (`seeded`).
    var savedAt: Date? { seed?.saved }

    /// What this session read, for the conversation's next one; nil with nothing to keep.
    func kept() -> Kept? {
        guard !latest.isEmpty, let conversation = conversation ?? seed?.conversation else { return nil }
        var transcript = latest
        transcript.releaseHeldThinking()
        // A copy shown without its host keeps its own time: nothing newer came.
        return Kept(transcript: transcript, conversation: conversation, earlier: earlier, readingPosition: readingPosition,
                    bytes: transcript.estimatedBytes, chat: chat, saved: seed?.saved ?? Date())
    }

    /// A new session, before its first `chat.open`: the kept transcript shows (and the place it was read at) while the
    /// helper's history decides whether it still stands. Nothing else is taken over: the phase stays as it is (no
    /// input, no paging, no approvals), and the working row, the agent's state and its requests wait for the helper.
    func seed(_ kept: Kept) {
        guard latest.isEmpty, phase == .detached, part == nil else { return }
        latest = kept.transcript
        earlier = kept.earlier
        readingPosition = kept.readingPosition
        seed = Seed(conversation: kept.conversation, reachedStart: kept.earlier == nil, saved: kept.saved)
    }

    /// A warm session claimed by a tap: its list row rebuild waits until the thread's first frame is committed
    /// (`firstFrameShown`), so the rebuild does not land in the push's layout.
    @ObservationIgnored private(set) var defersRebuild = false

    func deferFirstFrameRebuild() {
        defersRebuild = true
    }

    /// Opened ahead of a tap (the Agents list's prewarming): the terminal is not attached until the thread shows
    /// (`attachTerminal`), so a conversation nobody looks at holds no terminal attachment.
    @ObservationIgnored private(set) var defersTerminal = false

    func deferTerminal() {
        guard !retained else { return }
        defersTerminal = true
    }

    /// The verified conversation's terminal, held through the presence (`ChatTerminalPresence.retain`) once: at
    /// verification, or for a session that deferred it, when its thread shows.
    func attachTerminal() {
        defersTerminal = false
        guard phase == .verified, let route, let terminal, !retained else { return }
        presence?.retain(key, terminal: terminal, route: route)
        retained = true
    }

    /// Notifications held back while a pushed thread builds its first frame (`holdUpdates`), in the helper's order.
    @ObservationIgnored private var held: [() -> Void]?
    @ObservationIgnored private var holdTicket = 0
    /// The longest a hold lasts when no thread ends it (one that never came on screen).
    static let holdLimit: Duration = .seconds(1)

    /// The thread is being pushed: what the helper sends now waits until its first frame is on screen (`endHold`), or
    /// at most `limit`. An answer that came before the first layout was built into it and made the push's first commit
    /// slower; the rows a seed brought are a different matter, and are in that frame.
    func holdUpdates(for limit: Duration = MobileChatSession.holdLimit) {
        guard held == nil else { return }
        held = []
        holdTicket += 1
        let ticket = holdTicket
        Task { [weak self] in
            try? await Task.sleep(for: limit)
            guard let self, self.holdTicket == ticket else { return }
            self.endHold()
        }
    }

    /// How many of the helper's notifications wait for the hold's end (checks).
    var heldUpdates: Int { held?.count ?? 0 }

    /// The thread's first frame was committed (or it will not show): what was held back applies now, in order.
    func endHold() {
        guard let queued = held else { return }
        held = nil
        holdTicket += 1
        for update in queued { update() }
    }

    var holding: Bool { held != nil }

    /// The thread's first frame is committed (`ChatThreadView.attached`, one turn after it entered a window; else the
    /// backstop `ChatConversations.shown` starts): what the helper sent meanwhile applies, and a terminal and a row
    /// rebuild deferred for this showing (a warm session a tap took over) attach and run. None of it is done inside the
    /// push's layout.
    func firstFrameShown() {
        endHold()
        if defersTerminal { attachTerminal() }
        guard defersRebuild else { return }
        defersRebuild = false
        // The row follows the session from now (a rebuild left out of the push, `ChatConversations.claim`).
        changed?(self)
    }

    /// Something waits for the first frame (`firstFrameShown`).
    var waitsForFirstFrame: Bool { holding || defersRebuild || defersTerminal }

    private func deliver(_ update: @escaping () -> Void) {
        if held != nil { held?.append(update) } else { update() }
    }

    /// Nothing of the session's own is under way: no message being sent or queued, no side conversation, no open
    /// approval or question, no launch. Agents may release it (`ChatConversations.trimSessions`).
    var releasable: Bool {
        !sending && !queueBusy && inFlight.isEmpty && !awaitingAck && !starting && launching == nil
            && (side?.ended ?? true) && !waitingForUser && outbox.items(for: key).isEmpty
    }

    /// The thread has not been shown for a while: its subscription and terminal attachment end. Its row reads
    /// `chat.list` again; opening the thread makes a new session, which shows what this one read (`kept`, through
    /// `ChatTranscriptStore`) while it loads the history again.
    func release() {
        held = nil
        holdTicket += 1
        seededLive = []
        guard phase != .detached || part != nil else { return }
        closeObservation()
        generation = UUID()
        retireRequests()
        loadingHistory = false
        reconciling = false
        phase = .detached
    }

    private func closeObservation() {
        watchdog.stop()
        part?.close()
        part = nil
        if retained { presence?.release(key) }
        retained = false
    }

    /// Input pauses; requests from the old subscription can no longer be answered.
    private func suspend(reason: String?) {
        // What came before the link went shows with the pause.
        present()
        dropTurn = agentWorks ? latest.openTurn?.id : nil
        // A side conversation belongs to the connection that started it.
        // A side conversation belongs to the connection that started it: it ends here without a close request over
        // the dead link; its fork is closed through the next connection.
        if let side, !side.ended {
            side.failure = "The connection to \(hostName) ended this side conversation."
            side.end(connected: false)
        }
        goalEdit = nil
        // The next subscription's page has what came live on this one.
        seededLive = []
        closeObservation()
        generation = UUID()
        retireRequests()
        loadingHistory = false
        reconciling = false
        launching = nil
        phase = reason.map(Phase.paused) ?? .detached
    }

    private func retireRequests() {
        for approval in approvals where approval.pending.pending { approval.pending.retire() }
        questions.removeAll { !$0.submitted }
    }

    private func fail(_ error: any Error) {
        loadingHistory = false
        let code = (error as? HelperFailure)?.code
        log(code == nil && link != .connected ? .linkLost : .openFailed, code: ChatLog.reason(error), since: openedAt)
        openedAt = nil
        if code == "agent_exited" || code == "expired" {
            busy = false; subagents = []; shells = []; showingShells = false; awaitingAck = false; starting = false; updateWorkingSince()
            suspend(reason: "\(agentName) exited. This transcript is read-only.")
        } else if link == .connected {
            suspend(reason: error.localizedDescription)
            reopen(after: error)
        } else { suspend(reason: nil) }
    }

    private func receive(_ event: HelperChat.Event, generation: UUID) {
        guard self.generation == generation else { return }
        watchdog.heard(.working)
        watchdog.heard(.opening)
        let wasBusy = busy
        defer {
            if busy != wasBusy { log(busy ? .busy : .idle) }
            watch()
        }
        switch event {
        case .history(let history): receive(history: history)
        case .records(let records):
            if seed != nil { seededLive.append(records) } else { receive(live: records) }
        case .page(let page), .archive(let page), .replacement(let page): receive(page: page)
        case .state(let state): receive(state: state)
        case .queue(let items, let error): receive(queue: items); queueError = error?.localizedDescription
        case .interaction(let interaction): receive(interaction: interaction, generation: generation)
        case .exit:
            log(.exited)
            busy = false; subagents = []; shells = []; showingShells = false; awaitingAck = false; starting = false; updateWorkingSince()
            suspend(reason: "\(agentName) exited. This transcript is read-only.")
        }
        changed?(self)
    }

    /// The recent page read again (internal: tests feed it as the link does). A long conversation's comes whenever the
    /// part of it the helper keeps open moves on, as when a prompt starts a turn: it can be the first to hold the prompt
    /// just sent.
    func receive(page: HelperChat.Page) {
        seed = nil; seededLive = []
        // The messages sent here keep their rows and the thumbnails the composer made.
        let sent = Dictionary(latest.turns.flatMap(\.items).filter { $0.kind == .user && $0.rowID != nil }
            .map { ($0.source?.id ?? $0.id, $0) }, uniquingKeysWith: { $1 })
        latest.clear(); typing.reset()
        apply(page: page.records, keeping: sent)
        earlier = page.earlier
    }

    /// Records read from the transcript, confirming the prompt being sent when they hold it. No live record comes for
    /// one a page had, so its bubble and the wait for the agent end here.
    private func apply(page records: [HelperChat.Record], keeping sent: [String: ChatItem] = [:]) {
        let waiting = optimisticPrompt != nil
        latest.apply(records, historical: true, prepare: { [self] item, turn in
            settle(item)
            guard let known = sent[item.source?.id ?? item.id] else { return reconcile(item, turn: turn) }
            var kept = item
            kept.rowID = known.rowID
            kept.attachments = ChatAttachment.merge(item.attachments, keeping: known.attachments)
            return kept
        })
        guard waiting, optimisticPrompt == nil, awaitingAck else { return }
        awaitingAck = false
        // The turn it opened may be over already; else the agent counts as working until its next state, as after a
        // live turn start.
        if latest.openTurn != nil { starting = !busy } else if !agentWorks { submittedAt = nil }
        updateWorkingSince()
    }

    private func receive(history: HelperChat.History) {
        guard history.terminal == terminal else { return }
        // The mux topology named this process before chat.open returned its history.
        if let expected = boundProcess,
           UInt64(expected.pid) != history.binding.pid || expected.start != history.binding.start {
            suspend(reason: "The agent in this terminal changed. Reopen the conversation.")
            return
        }
        binding = history.binding
        let named = history.session.isEmpty ? nil : history.session
        if let seeded = seed, seeded.conversation != named {
            // The kept rows were another conversation's (/clear, a new conversation in the pane, or one not named yet):
            // they go before anything of this one applies.
            seed = nil; seededLive = []
            latest = MobileTranscript(); typing.reset()
            earlier = nil
            readingPosition = nil
        } else if let shown = conversation, let named, shown != named {
            // Another conversation in this terminal (/clear, /resume): its own transcript and requests.
            latest = MobileTranscript(); typing.reset()
            retireRequests()
            approvals = []
            queue = []
            optimisticPrompt = nil
            earlier = nil
            dialog = nil
        }
        if let named { conversation = named }
        agentKey = history.key
        agentLabel = history.label
        commands = history.commands
        nativeQueue = history.native_queue
        if let conversation {
            drafts.bind(host: "ios:" + key.host.uuidString, agent: history.key, conversation: conversation)
            modelChoices.prepare(agent: history.key, conversation: conversation, version: version)
        }
        let wasVerified = phase == .verified
        phase = .verified
        if let opened = openedAt {
            openedAt = nil
            reopening = .opening
            log(.opened, since: opened)
        }
        launching = nil
        if let error = history.state_error, error.code == "setup" {
            phase = .paused(error.localizedDescription)
        }
        if !wasVerified, phase == .verified, !defersTerminal { attachTerminal() }
        if history.history_pending {
            loadingHistory = latest.isEmpty && named != nil
            historyPending = loadingHistory
        } else if let seeded = seed {
            // The same conversation: the kept rows meet the helper's newest page. A page that shares an item with them
            // continues them (rows that match keep their ids, so nothing moves; the earlier pages the user read stay);
            // a page that shares nothing may lie after a gap, and replaces them.
            seed = nil
            loadingHistory = false
            if latest.overlaps(history.records) {
                apply(page: history.records)
                // The kept cursor is spent (this read began a new one); what reached the start still does.
                earlier = seeded.reachedStart ? nil : history.earlier
            } else {
                latest = MobileTranscript(); typing.reset()
                readingPosition = nil
                apply(page: history.records)
                earlier = history.earlier
            }
            // What came live during the read, after the page it may repeat (repeats are no-ops).
            let live = seededLive
            seededLive = []
            for records in live { receive(live: records) }
        } else {
            loadingHistory = false
            apply(page: history.records)
            earlier = history.earlier
        }
        if let state = history.state { receive(state: state) }
        if !wasVerified, phase == .verified {
            reconciling = true
            closeOrphanedSides()
        }
        if reconciling, !loadingHistory { Task { await self.reconcileQueue() } }
    }

    /// The helper's live records of the open conversation (internal: tests feed it as the link does).
    func receive(live records: [HelperChat.Record]) {
        holdingPresentation = true
        let applied = latest.apply(records, historical: false, prepare: reconcile) { [typing, agentKey] row, completed, thought in
            typing.arrived(row, agent: agentKey, completed: completed, thought: thought)
        }
        holdingPresentation = false
        // A turn's start or end and the user's own message show at once (the working row, the summary, the bubble a
        // send put up); what only streams on waits for the next presentation.
        if !holdsRecords || applied.contains(where: \.presentsAtOnce) { present() } else if unpresented { presentSoon() }
        for change in applied {
            switch change {
            case .started:
                if turnEnded != nil { turnEnded = nil }
                if awaitingAck { starting = true }
                if awaitingAck { awaitingAck = false }
            case .ended(let turn):
                if turn == latest.activeTurnID {
                    turnEnded = Date()
                    if starting { starting = false }
                    if awaitingAck { awaitingAck = false }
                    if submittedAt != nil { submittedAt = nil }
                }
                if latest.heldThinkingTurns.contains(turn) { scheduleThinkingFold(turn) }
            case .item(let item, let turn):
                if item.kind == .user, item.rowID != nil, awaitingAck { awaitingAck = false }
                // A reply recorded after its turn's end lets that turn fold.
                if item.kind == .assistant, latest.heldThinkingTurns.contains(turn) { scheduleThinkingFold(turn) }
            case .output(let text):
                // The pending command's result, as the Mac shows it (`receiveCommandExecution`).
                commandResult = ChatCommandResult(title: lastCommand ?? "Command",
                                                  text: text.isEmpty ? "Command completed with no output." : text)
            }
        }
        updateWorkingSince()
    }

    /// How long a finished reply stands before its turn's thinking leaves the thread.
    static var thinkingFoldDelay: TimeInterval = 1.2
    @ObservationIgnored private var thinkingFoldTasks: [String: Task<Void, Never>] = [:]

    private func scheduleThinkingFold(_ turn: String, after delay: TimeInterval = MobileChatSession.thinkingFoldDelay) {
        thinkingFoldTasks[turn]?.cancel()
        thinkingFoldTasks[turn] = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .seconds(delay))
            guard !Task.isCancelled else { return }
            self?.thinkingFoldTasks[turn] = nil
            self?.attemptThinkingFold(turn)
        }
    }

    /// Lets a held turn's thinking go, with a fade, once it ended on a reply and the reader is at the end. A reader
    /// scrolled up keeps it (the rows would move under them) until they return or the next turn starts.
    func attemptThinkingFold(_ turn: String) {
        guard latest.heldThinkingTurns.contains(turn), readingPosition == nil,
              let ended = latest.turns.last(where: { $0.id == turn }),
              ChatThinkingFold.folds(ended.items, ended: ended.ended) else { return }
        withAnimation(.easeOut(duration: 0.25)) { latest.releaseThinking(turn) }
    }

    /// A user record that repeats the prompt shown while it was sent, live or in a page, takes its bubble's place
    /// (ChatSession.reconcilePrompt), unless it was there before (an earlier "yes"): the row
    /// keeps its identity and the thumbnails the composer made, nothing moves.
    private func reconcile(_ item: ChatItem, turn: String) -> ChatItem {
        settle(item)
        guard let pending = optimisticPrompt,
              AgentInput.records(item, prompt: pending.text, attachments: pending.attachments),
              promptBoundary?.precedes(item) != false else { return item }
        var confirmed = item
        confirmed.rowID = pending.id
        confirmed.attachments = ChatAttachment.merge(item.attachments, keeping: pending.attachments)
        optimisticPrompt = nil
        return confirmed
    }

    /// The transcript shows a message whose delivery was uncertain (the Mac's `ChatCoordinator.settle`): the draft that
    /// came back, or the queue row that waited for the user, goes.
    private func settle(_ item: ChatItem) {
        if let sent = unsettled, sent.settled(by: item) {
            unsettled = nil
            if drafts.current.text == sent.text, ChatAttachment.same(drafts.current.attachments, sent.attachments) { drafts.discard() }
            failure = nil
            log(.settled, mode: "prompt")
        } else if let id = unsettledRows.first(where: { $0.value.settled(by: item) })?.key {
            unsettledRows[id] = nil
            guard case .uncertain? = queueItems.first(where: { $0.id == id })?.state else { return }
            outbox.remove(id)
            log(.settled, mode: "queue")
        }
    }

    private func unsettled(_ text: String, _ attachments: [ChatAttachment]) -> ChatUnsettled? {
        ChatUnsettled(text: text, attachments: attachments, items: latest.turns.flatMap(\.items), recent: recentlySent)
    }

    /// Sends the device's queue again after `delay`: a row waits there that was refused for a reason that passes.
    private func drain(after delay: Double) {
        let generation = generation
        Task { [weak self] in
            try? await Task.sleep(for: .seconds(delay))
            guard let self, self.generation == generation, self.phase == .verified else { return }
            await self.drainQueue()
        }
    }

    /// Where a device row goes after `error`: back to waiting while the reason can pass (true: it goes again), else
    /// paused, or uncertain with `uncertain`'s words.
    @discardableResult
    private func refused(_ id: UUID, _ error: any Error, sent: ChatUnsettled?, mode: String, uncertain words: String) -> Bool {
        let refusal = ChatInputNotSent.refusal(error)
        switch refusal.meaning {
        case .passes:
            var retry = retries[id] ?? .message
            let delay = retry.next(ends: !ChatDeliveryPolicy.lastingCodes.contains(refusal.code ?? ""))
            retries[id] = retry
            if let delay {
                outbox.update(id) { $0.state = .waiting }
                log(.waiting, code: ChatLog.reason(error), mode: mode, attempt: retry.attempts)
                drain(after: delay)
                return true
            }
            log(.gaveUp, code: refusal.code, mode: mode)
            outbox.update(id) { $0.state = .paused(explain(error)) }
        case .uncertain:
            log(.uncertain, code: ChatLog.reason(error), mode: mode)
            unsettledRows[id] = sent
            outbox.update(id) { $0.state = .uncertain(words) }
        case .needsUser:
            log(.refused, code: ChatLog.reason(error), mode: mode)
            outbox.update(id) { $0.state = .paused(explain(error)) }
        }
        retries[id] = nil
        return false
    }

    /// Assigns an observed property only a value it does not hold: assigned its own value it still invalidates every
    /// view that reads it, and `chat.state` comes again with nothing changed (a subagent's tokens, about once a second).
    private func update<Value: Equatable>(_ property: ReferenceWritableKeyPath<MobileChatSession, Value>, _ value: Value) {
        if self[keyPath: property] != value { self[keyPath: property] = value }
    }

    /// A `chat.state` as the link delivers it (`receive(_:generation:)`); tests feed it as they feed `receive(live:)`.
    func receive(state: HelperChat.State) {
        if let version = state.version { update(\.version, version) }
        let agents = ChatSubagent.merge(state.agents ?? [], previous: subagents)
        if subagents != agents { subagents = agents }
        let shells = ChatShell.merge(state.shells ?? [], previous: shells)
        update(\.shells, shells)
        if shells.isEmpty { update(\.showingShells, false) }
        update(\.busy, state.busy)
        // Claude can publish a busy/idle pulse before the submitted prompt starts. While
        // its bubble is still optimistic, let a turn, matching user record or question acknowledge it.
        if state.busy, agentKey != "claude" || optimisticPrompt == nil { update(\.awaitingAck, false) }
        update(\.starting, false)
        update(\.activity, state.activity)
        if let model = state.model {
            update(\.model, model)
            update(\.effort, state.effort)
        }
        update(\.attention, state.attention)
        update(\.dialog, state.dialog)
        if let title = state.title { update(\.title, title) }
        update(\.compacting, state.compacting)
        // State.goal: the harness's goal, nil without one (the Mac's reading, ChatCoordinator+Helper).
        let usage = state.usage.flatMap(ChatUsage.init)
        if usage != nil, usage != self.usage { self.usage = usage }
        let goal = state.goal.map(ChatGoal.init)
        if goal != self.goal { self.goal = goal; goalUpdatedAt = Date() }
        if goal == nil { update(\.managingGoal, false) }
        if !agentWorks { update(\.submittedAt, nil) }
        updateWorkingSince()
        applyPendingSettings()
        drainWhenIdle()
    }

    private func updateWorkingSince() {
        if !turnRunning, stopping { stopping = false; stopToken = nil }
        if !turnRunning { updateClock { $0.turn(running: false) } }
        else if workingSince == nil { updateClock { $0.turn(running: true, fromIdle: runningSubagents == 0 && shells.isEmpty) } }
        if !working {
            if workingSince != nil { stoppedWorking = Date() }
            update(\.workingSince, nil)
            agentClock = false
        } else if !agentWorks {
            // Only shells are left: the clock is the oldest one's.
            update(\.workingSince, shells.map(\.started).min())
            update(\.stoppedWorking, nil)
            agentClock = false
        } else if !agentClock {
            workingSince = Date()
            update(\.stoppedWorking, nil)
            agentClock = true
        }
    }

    private func receive(interaction: HelperChat.Interaction, generation: UUID) {
        // Codex's goal editor asks for the objective (`/goal edit`, codex/src/command.rs): the one Manage goal typed.
        if let objective = goalEdit, interaction.id.hasPrefix("command:"), interaction.questions.count == 1,
           let question = interaction.questions.first, question.id == "goal" {
            goalEdit = nil
            let session = conversation
            Task {
                do {
                    let sent = try await linked(generation).answer(interaction.id, answers: [question.id: .text(objective)], session: session)
                    try sent.confirmed()
                } catch { self.failure = self.explain(error) }
            }
            return
        }
        if interaction.questions.isEmpty {
            // The request closed (answered elsewhere, expired): undecided cards expire; decided ones stay as receipts.
            questions.removeAll { $0.id == interaction.id }
            for approval in approvals where approval.interaction.id == interaction.id && approval.pending.pending {
                approval.pending.retire()
            }
            return
        }
        // A card is placed by the turns the thread shows: they show everything held first.
        present()
        // A native question acknowledges a prompt as a turn would.
        if awaitingAck { awaitingAck = false }
        guard !approvals.contains(where: { $0.interaction.id == interaction.id && $0.pending.pending }),
              !questions.contains(where: { $0.id == interaction.id }) else { return }
        let anchor = latest.rows.last?.turnID
        let running = latest.turns.last.flatMap { $0.id == anchor && $0.ended == nil ? $0 : nil }
        if let card = interaction.card(turns: latest.turns, anchorItemID: running?.items.last?.id, session: conversation, complete: { [weak self] approval in
            self?.complete(approval)
        }) {
            switch card {
            case .permission(let pending), .toolQuestions(let pending):
                approvals.append(Approval(pending: pending, interaction: interaction, arrived: Date(), generation: generation,
                                          anchor: anchor))
            case .standalone(let question):
                questions.append(question)
            }
        }
    }

    /// The chips the helper's options allow: Deny and Allow, and This session only when the helper offers a
    /// session-scoped choice (today's hooks offer Allow / Deny / Terminal).
    static func choices(for interaction: HelperChat.Interaction) -> [ApprovalChoice] {
        guard interaction.approval, let question = interaction.questions.first, question.options.count >= 2 else { return [] }
        var choices = [ApprovalChoice(role: .deny, index: 1)]
        if let session = question.options.indices.dropFirst(2).first(where: { index in
            let option = question.options[index]
            return [option.id, option.label].contains { $0.range(of: "session", options: .caseInsensitive) != nil }
        }) {
            choices.append(ApprovalChoice(role: .session, index: session))
        }
        choices.append(ApprovalChoice(role: .allow, index: 0))
        return choices
    }

    func answer(_ approval: Approval, with choice: ApprovalChoice) {
        guard let index = approvals.firstIndex(where: { $0.id == approval.id }), approval.pending.pending else { return }
        approvals[index].chosen = choice
        approval.pending.resolve(choice.role == .deny ? .deny : .allow, forSession: choice.role == .session)
    }

    /// A question form's answers (ClaudeQuestions), or skip.
    func answer(_ approval: Approval, answers: [String: String]?) {
        if let answers { approval.pending.answer(answers) } else { approval.pending.resolve(.deny) }
    }

    /// Native forms submit the draft itself so selected options stay distinct from custom text.
    func answerDraft(_ approval: Approval, skip: Bool) {
        if skip { approval.pending.resolve(.deny) } else { approval.pending.answerDraft() }
    }

    private func complete(_ pending: PendingApproval) {
        guard let card = approvals.first(where: { $0.pending === pending }) else { return }
        // A request belongs to the subscription that delivered it.
        guard card.generation == generation, phase == .verified else {
            failure = "This request ended with its connection. Continue in Terminal."
            return
        }
        guard terminal != nil, let answers = card.interaction.answers(for: pending, chosenOption: card.chosen?.index) else { return }
        let generation = generation, session = conversation
        Task {
            do {
                let sent = try await linked(generation).answer(card.interaction.id, answers: answers, session: session)
                try sent.confirmed()
            } catch {
                guard self.generation == generation else { return }
                self.failure = self.explain(error)
            }
            self.changed?(self)
        }
    }

    func answer(_ question: ChatSideQuestion, skip: Bool) {
        guard phase == .verified, questions.contains(where: { $0 === question }), question.canSubmit(skip: skip) else { return }
        let answers = question.wireAnswers(skip: skip)
        question.submitted = true
        let generation = generation, session = conversation
        Task {
            do {
                let sent = try await linked(generation).answer(question.id, answers: answers, session: session)
                try sent.confirmed()
                question.clearAnswers()
            } catch {
                guard self.generation == generation else { return }
                question.submitted = false
                question.submissionUncertain = ChatInputNotSent.deliveryUncertain(error, started: true)
                question.submissionError = self.explain(error)
                self.failure = self.explain(error)
            }
        }
    }

    typealias Route = ChatSendRoute

    private var sendContext: ChatSendContext {
        ChatSendContext(
            phase: phase,
            hasRoute: route != nil,
            hasTerminal: terminal != nil,
            // A turn: subagents running alone take input now (ChatSendContext.working).
            working: turnRunning,
            sending: sending,
            hasQueuedRows: !queueRows.isEmpty,
            waitingForUser: waitingForUser,
            terminalAttached: terminalAttached,
            loadingHistory: loadingHistory
        )
    }

    /// Where the composer's text goes now. A command (`/…`, `!…`) goes at once whenever the agent can take input, even
    /// with messages queued, and is never steered (ChatCoordinator.sendFromComposer).
    func route(steer: Bool, command: Bool = false) -> Route {
        sendContext.route(steer: steer, command: command)
    }

    /// Nothing runs and nothing waits for the user: a command can go now.
    private var idle: Bool { sendContext.isIdle }

    /// The composer's text and attachments, sent by `route(steer:)`. The draft leaves the composer only once its
    /// destination took it (for the queue, once it is saved on the device); a failure restores it, attachments too.
    func send(steer: Bool = false) {
        let draft = drafts.current
        // `/btw …` and `/side …` open a side conversation with the question (the Mac's openSideConversation).
        if let side = ChatSideMode.parse(draft.text), offersSide(side.mode), !draft.text.contains("\n") {
            if !draft.attachments.isEmpty || !draftUploads.isEmpty {
                attachmentError = "Side conversations take no attachments. Remove them to ask on the side; your draft is kept."
                return
            }
            if openSide(side.mode, question: side.question) { drafts.edit(text: "") }
            return
        }
        if let upload = draftUploads.first {
            attachmentError = upload.error == nil ? "Wait until the attachments are uploaded."
                : "Retry or remove the attachment that did not upload."
            return
        }
        let command = AgentInput.isCommand(draft.text, multiline: draft.text.contains("\n"))
        let text = replyQuote.flatMap { command ? nil : ChatReplyQuote.compose(quote: $0, text: draft.text) } ?? draft.text
        let route = submit(text, attachments: draft.attachments, steer: steer) { self.drafts.prepareDelivery(consume: true) }
        if route != nil, !command { replyQuote = nil }
    }

    /// Text from elsewhere (the watch, docs/watch.md), routed exactly as the composer's but without its draft: the
    /// draft is neither read, taken nor restored. Returns where it went, or nil when nothing was sent (empty text, or a
    /// device queue that could not be saved: `failure` says why). A prompt's own delivery failure comes later, in
    /// `failure`; having no draft to come back to, the message then stays in the device queue, paused
    /// (`keepUnsent`), rather than being lost: after Stop, Claude Code puts the interrupted prompt back in its input
    /// and refuses the next `chat.send` until it is cleared.
    @discardableResult
    func send(text: String, steer: Bool) -> Route? {
        submit(text, attachments: [], steer: steer, delivery: nil, keepUnsent: true)
    }

    /// Why `sendConfirmed` sent nothing, in the words the composer would show.
    struct SendRefusal: Error, Equatable { let message: String }

    /// `send(text:steer:false)` waiting for the outcome: a prompt once `chat.send`
    /// confirmed it, a queued message once the device saved it, a command once it went. A prompt that failed (the
    /// terminal went, the link dropped) is a refusal with `failure`'s words: the agent may not have it, and nothing
    /// sends it again.
    func sendConfirmed(text: String) async -> Result<Route, SendRefusal> {
        final class Once { var done = false }
        let once = Once()
        return await withCheckedContinuation { continuation in
            func resume(_ result: Result<Route, SendRefusal>) {
                guard !once.done else { return }
                once.done = true
                continuation.resume(returning: result)
            }
            let route = submit(text, attachments: [], steer: false, delivery: nil) { route, failure in
                resume(failure.map { .failure(SendRefusal(message: $0)) } ?? .success(route))
            }
            if route == nil {
                resume(.failure(SendRefusal(message: failure ?? attachmentError ?? "Nothing was sent.")))
            }
        }
    }

    /// `delivery` prepares the composer's draft for delivery (nil: not the composer's text); a nil result sends nothing.
    /// With attachments the text may be empty; a command takes none.
    private func submit(_ text: String, attachments: [ChatAttachment], steer: Bool,
                        delivery prepare: (() -> ChatDraftDelivery?)?, keepUnsent: Bool = false,
                        completed: (@MainActor (Route, String?) -> Void)? = nil) -> Route? {
        guard !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !attachments.isEmpty else { return nil }
        let isCommand = AgentInput.isCommand(text, multiline: text.contains("\n"))
        if isCommand, !attachments.isEmpty {
            attachmentError = "A command cannot carry attachments. Remove them to run it."
            return nil
        }
        failure = nil; commandResult = nil; attachmentError = nil
        let route = route(steer: steer, command: isCommand)
        var delivery: ChatDraftDelivery?
        if let prepare {
            guard let prepared = prepare() else { return nil }
            delivery = prepared
        }
        switch route {
        case .outbox, .queue:
            let item = ChatOutboxItem(key: key, conversation: conversation, text: text, command: isCommand,
                                      process: phase == .verified ? .init(binding) : nil, attachments: attachments)
            let accepted = outbox.add(item)
            finish(delivery, success: accepted)
            if !accepted { failure = outbox.error; return nil }
            if route == .queue { Task { await self.drainQueue() } }
            completed?(route, nil)
        case .prompt where isCommand:
            command(text, delivery: delivery)
            completed?(route, nil)
        case .prompt, .steer:
            prompt(text, attachments: attachments, steer: route == .steer, delivery: delivery, keepUnsent: keepUnsent,
                   completed: completed)
        }
        return route
    }

    /// Settles the composer's draft after a delivery (nothing for text that was not the draft).
    private func finish(_ delivery: ChatDraftDelivery?, success: Bool) {
        if let delivery { drafts.finish(delivery, success: success) }
    }

    private func prompt(_ text: String, attachments: [ChatAttachment], steer: Bool, delivery: ChatDraftDelivery?,
                        keepUnsent: Bool = false, completed: (@MainActor (Route, String?) -> Void)? = nil) {
        let input = Delivery(text: text, mode: steer ? .steer : .prompt, attachments: attachments.attachmentPaths, session: conversation)
        let generation = generation
        var pending = ChatItem(id: "pending-" + UUID().uuidString, kind: .user, text: text)
        pending.attachments = attachments
        if !steer {
            optimisticPrompt = pending
            promptBoundary = PromptBoundary(latest.turns)
            submittedAt = Date()
            awaitingAck = true
            updateWorkingSince()
        }
        let ticket = beginSending()
        let mode = steer ? "steer" : "prompt", began = ContinuousClock.now, sent = unsettled(text, attachments), typedFor = binding
        unsettled = nil
        recentlySent.append(text)
        log(.send, mode: mode)
        Task {
            defer { if self.sendTicket == ticket { self.sending = false; self.watch() } }
            do {
                try await self.deliver(input, generation: generation)
                self.log(.sent, mode: mode, since: began)
                self.finish(delivery, success: true)
                completed?(steer ? .steer : .prompt, nil)
            } catch {
                let refusal = ChatInputNotSent.refusal(error)
                if refusal.meaning != .uncertain, let last = self.recentlySent.lastIndex(of: text) { self.recentlySent.remove(at: last) }
                // Nothing was typed and the reason passes: it waits in the queue, as a message queued there.
                if refusal.meaning == .passes, self.wait(text, attachments: attachments, session: input.session, for: typedFor, after: refusal.code) {
                    self.log(.waiting, code: ChatLog.reason(error), mode: mode, since: began)
                    self.finish(delivery, success: true)
                    if self.optimisticPrompt?.id == pending.id { self.optimisticPrompt = nil }
                    if !steer { self.awaitingAck = false; self.submittedAt = nil }
                    self.updateWorkingSince()
                    self.changed?(self)
                    completed?(.queue, nil)
                    return
                }
                self.log(refusal.meaning == .uncertain ? .uncertain : .refused, code: ChatLog.reason(error), mode: mode, since: began)
                if refusal.meaning == .uncertain, delivery != nil { self.unsettled = sent }
                // Not retried: the draft comes back and the failure says whether it may have been sent.
                self.finish(delivery, success: false)
                if self.optimisticPrompt?.id == pending.id { self.optimisticPrompt = nil }
                if !steer { self.awaitingAck = false; self.submittedAt = nil }
                self.updateWorkingSince()
                self.failure = self.explain(error)
                if keepUnsent { self.keepUnsent(text, error: error) }
                completed?(steer ? .steer : .prompt, self.failure)
            }
            if self.generation != generation, self.optimisticPrompt?.id == pending.id { self.optimisticPrompt = nil }
            self.changed?(self)
        }
    }

    /// Puts a refused message in the device queue, to go again shortly; false when it could not be saved.
    private func wait(_ text: String, attachments: [ChatAttachment], session: String?, for binding: HelperChat.Binding?,
                      after code: String?) -> Bool {
        let item = ChatOutboxItem(key: key, conversation: session, text: text, process: .init(binding), attachments: attachments)
        guard outbox.add(item) else { return false }
        var retry = ChatRetry.message
        let delay = retry.next(ends: !ChatDeliveryPolicy.lastingCodes.contains(code ?? "")) ?? 1
        retries[item.id] = retry
        drain(after: delay)
        return true
    }

    /// A message without a draft (the watch's) that `chat.send` did not take: kept in the device queue, paused, for the
    /// user to send again (the queue card's Send, the watch's swipe) or discard; never sent again by itself. A refusal
    /// typed nothing; a failure that may have delivered it says so instead.
    private func keepUnsent(_ text: String, error: any Error) {
        let state: ChatOutboxItem.State = ChatInputNotSent.deliveryUncertain(error, started: true)
            ? .uncertain("The host may have taken this message. Check the thread, then send or discard it.")
            : .paused(unsentReason(error))
        let item = ChatOutboxItem(key: key, conversation: conversation, text: text, state: state,
                                  process: phase == .verified ? .init(binding) : nil)
        guard outbox.add(item) else { failure = outbox.error ?? failure; return }
        // The queue row says why, once (not the composer's "Your draft is preserved": there is no draft).
        failure = nil
    }

    /// Why a kept message was not sent, in the queue row's words.
    private func unsentReason(_ error: any Error) -> String {
        switch (error as? HelperFailure)?.code {
        case "input": "Not sent: \(agentName) was not ready for input. Send it again or discard it."
        case "terminal_unavailable": "Not sent: the terminal was not attached. Send it again or discard it."
        default: "Not sent: \(error.localizedDescription) Send it again or discard it."
        }
    }

    /// `chat.send`, sent once more after half a second when the agent refused it as still starting: `input` means
    /// nothing was typed (docs/ios.md, Helper contract: "Expect input refusals").
    private func deliver(_ input: Delivery, generation: UUID) async throws {
        do {
            try await linked(generation).send(input.text, mode: input.mode, attachments: input.attachments, session: input.session).confirmed()
        } catch let error as HelperFailure where error.code == "input" {
            try await Task.sleep(for: .milliseconds(500))
            // The destination is checked again: after a reconnect the input's terminal id names another helper's node.
            try await linked(generation).send(input.text, mode: input.mode, attachments: input.attachments, session: input.session).confirmed()
        }
    }

    /// A chat.send as it was made: the text, how, the host copies it carries and the conversation it was typed in.
    private struct Delivery {
        let text: String
        let mode: Api.ChatMode
        let attachments: [String]?
        let session: String?
    }

    private func beginSending() -> Int {
        sendTicket += 1
        sending = true
        return sendTicket
    }

    private func command(_ text: String, delivery: ChatDraftDelivery?) {
        let session = conversation
        lastCommand = text.trimmingCharacters(in: .whitespacesAndNewlines)
        let generation = generation
        let ticket = beginSending()
        Task {
            defer { if self.sendTicket == ticket { self.sending = false } }
            // Codex's goal editor asks its question while `/goal edit` runs: once the command ends, answered or failed,
            // no later question is the edit's.
            defer { if text == "/goal edit" { self.goalEdit = nil } }
            do {
                let outcome = try await self.linked(generation).command(text, session: session)
                try outcome.confirmed()
                self.finish(delivery, success: true)
                self.commandResult = outcome.result(agent: self.agentName)
            } catch {
                self.finish(delivery, success: false)
                self.failure = self.explain(error)
            }
        }
    }

    /// Stop: the row says "stopping" at once and keeps saying it until the agent is idle (`updateWorkingSince`); a
    /// refused stop, or an agent still working `stopGrace` after the helper took it, gives the row back.
    func stop() {
        guard phase == .verified, turnRunning, !stopping else { return }
        stopping = true
        let token = System.uuid()
        stopToken = token
        // As the Mac's stopQueue: what the device still holds waits for Resume. Adds already sent reach the helper
        // before this stop, which pauses its own queue.
        for item in queueItems where item.state == .waiting { outbox.update(item.id) { $0.state = .paused(Self.stopped) } }
        Task {
            do {
                let sent = try await self.linked().stop(session: self.conversation)
                try sent.confirmed()
                self.log(.stop)
            } catch {
                self.log(.stopFailed, code: ChatLog.reason(error))
                if self.stopToken == token { self.stopping = false; self.stopToken = nil }
                self.failure = self.explain(error)
                return
            }
            try? await Task.sleep(for: Self.stopGrace)
            if self.stopToken == token { self.stopping = false; self.stopToken = nil }
        }
    }

    /// How long a taken Stop says "stopping" while the agent still works.
    static let stopGrace: Duration = .seconds(15)

    /// Helper refusals in the thread's words.
    private func explain(_ error: any Error) -> String {
        switch (error as? HelperFailure)?.code {
        case "terminal_unavailable":
            "The terminal is not attached yet, so \(agentName) cannot take input. Your draft is preserved."
        case "input":
            "\(agentName) is not ready for input yet. Your draft is preserved."
        default: error.localizedDescription
        }
    }

    /// One row of the queue card (M5c) or one queued bubble (M4c).
    struct QueueRow: Identifiable, Equatable {
        enum Source: Equatable {
            /// Kept on this device.
            case device(UUID)
            /// Only in the helper's queue (added elsewhere, e.g. the Mac).
            case helper(String)
        }
        let source: Source
        var text: String
        /// Why it does not send by itself: paused, uncertain, stopped.
        var status: String?
        /// Its text can be changed in place: not a row with attachments (the helper's queue refuses that).
        var editable: Bool
        /// What the message carries.
        var attachments: [ChatAttachment] = []
        /// The agent can take it while it works ("send now" steers): what the helper says of its row, else true. A
        /// device row with attachments is not editable but steers like any other.
        var steerable = true
        var id: String {
            switch source { case .device(let id): id.uuidString; case .helper(let id): "helper:" + id }
        }
    }

    var queueItems: [ChatOutboxItem] { outbox.items(for: key) }

    var queueRows: [QueueRow] {
        let items = queueItems
        var rows = items.map { item -> QueueRow in
            let helper = item.helperID.flatMap { id in queue.first { $0.id == id } }
            let status = item.pauseReason ?? helper?.paused.map(Self.pauseText)
            return QueueRow(source: .device(item.id), text: item.text, status: status,
                            editable: (helper?.editable ?? true) && item.attachments.isEmpty, attachments: item.attachments,
                            steerable: helper?.editable ?? true)
        }
        let mirrored = Set(items.compactMap(\.helperID))
        rows += queue.filter { !mirrored.contains($0.id) }.map { queued in
            let attachments = queued.previewAttachments
            return QueueRow(source: .helper(queued.id), text: attachments.isEmpty ? queued.text : queued.typedText,
                            status: queued.paused.map(Self.pauseText), editable: queued.editable && attachments.isEmpty,
                            attachments: attachments, steerable: queued.editable)
        }
        return leaving.isEmpty ? rows : rows.filter { !leaving.contains($0.id) }
    }

    private static func pauseText(_ pause: String) -> String {
        switch pause {
        case "stopped": "Paused after Stop."
        case "uncertain": "Delivery could not be confirmed. Check the thread, then send or discard it."
        case "destination_changed": "Belongs to another conversation or agent."
        default: "Edit this message before sending it."
        }
    }

    /// The helper stopped its queue, or the device paused its own items (Stop): Resume restores them.
    var queueStopped: Bool {
        queue.contains { $0.paused == "stopped" } || queueItems.contains { $0.state == .paused(Self.stopped) }
    }
    static let stopped = "Paused after Stop."
    static let otherProcess = "Typed for an earlier run of the agent in this terminal. Send it here or discard it."

    private func receive(queue items: [HelperChat.Queued]) {
        queue = items
        // A mirrored message the host no longer holds was sent (the helper removes an item only once it was typed, or
        // on a user's remove). Ids are the host's queue store's, the same for every helper of a stored conversation.
        for item in queueItems where !inFlight.contains(item.id) {
            guard case .queued(let id, _, let helper) = item.state, helper == helperToken || stored(item) else { continue }
            if let current = items.first(where: { $0.id == id }) {
                // The helper's preview names attachments by type; the device keeps what was typed.
                outbox.update(item.id) {
                    $0.state = .queued(id: id, revision: current.revision, helper: helper)
                    if $0.attachments.isEmpty { $0.text = current.text }
                }
            } else { outbox.remove(item.id) }
        }
        drainWhenIdle()
    }

    /// A shell command waits on the device for an idle agent and an empty helper queue: every change that can make
    /// that true looks again.
    private func drainWhenIdle() {
        guard phase == .verified, idle, queue.isEmpty,
              queueItems.contains(where: { $0.shell && $0.state == .waiting }) else { return }
        Task { await self.drainQueue() }
    }

    /// Puts a device item into the helper's queue (`queue.add`). A failure after the request went out pauses it.
    private func mirror(_ id: UUID) async -> Bool {
        guard let item = queueItems.first(where: { $0.id == id }), item.state == .waiting, !item.shell,
              phase == .verified else { return false }
        let session = conversation
        let token = helperToken
        outbox.update(id) { $0.state = .adding }
        inFlight.insert(id)
        defer { inFlight.remove(id) }
        let sent = unsettled(item.text, item.attachments)
        do {
            let queued = try await linked().queue(item.text, mode: .prompt, command: item.command, attachments: item.attachments.attachmentPaths,
                                                  session: session)
            outbox.update(id) { $0.state = .queued(id: queued.id, revision: queued.revision, helper: token) }
            if !queue.contains(where: { $0.id == queued.id }) { queue.append(queued) }
            retries[id] = nil
            return true
        } catch {
            refused(id, error, sent: sent, mode: "queue",
                    uncertain: "The host may have taken this message. Check the thread, then send or discard it.")
            return false
        }
    }

    /// After (re)verification: settles what the device queue holds against the helper's queue and the transcript,
    /// then mirrors what waits, in order. A message the old helper held and may have been sending when it went away
    /// is paused for the user; the ones behind it were certainly not sent and go into the new helper's queue.
    private func reconcileQueue() async {
        guard reconciling, phase == .verified else { return }
        reconciling = false
        let generation = generation
        let snapshot: [HelperChat.Queued]
        do { snapshot = try linked().queued } catch {
            queueError = error.localizedDescription
            return
        }
        guard self.generation == generation else { return }
        queue = snapshot
        let items = queueItems
        let itemsByID = Dictionary(items.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let snapshotByID = Dictionary(snapshot.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let undrained = dropTurn != nil && dropTurn == latest.openTurn?.id && agentWorks
        let steps = ChatQueueReconciler.reconcile(
            items: items.map { .init(id: $0.id, conversation: $0.conversation, process: $0.process, state: $0.state) },
            snapshot: snapshot.map { .init(id: $0.id, revision: $0.revision) },
            currentConversation: conversation,
            currentProcess: binding.map { ChatProcessIdentity(pid: $0.pid, start: $0.start, executable: $0.executable) },
            helperToken: helperToken,
            nativeQueue: nativeQueue,
            undrained: undrained,
            isDelivered: { itemID in
                guard let item = itemsByID[itemID] else { return false }
                return self.delivered(item)
            },
            carries: { entry, itemID in
                guard let helperItem = snapshotByID[entry.id], let item = itemsByID[itemID] else { return false }
                return helperItem.carries(item)
            }
        )
        for step in steps {
            switch step.action {
            case .pauseWrongConversation:
                outbox.update(step.id) {
                    $0.state = .paused("Typed for an earlier conversation of \(self.agentName). Send it here or discard it.")
                }
            case .pauseWrongProcess:
                outbox.update(step.id) { $0.state = .paused(Self.otherProcess) }
            case .attachToHelper(let id, let revision, let helper):
                outbox.update(step.id) { $0.state = .queued(id: id, revision: revision, helper: helper) }
            case .remove:
                outbox.remove(step.id)
            case .markUncertain:
                outbox.update(step.id) {
                    $0.state = .uncertain("The connection dropped while this message was next in line. Check the thread, then send or discard it.")
                }
            case .resetToWaiting:
                outbox.update(step.id) { $0.state = .waiting }
            }
        }
        dropTurn = nil
        await drainQueue()
    }

    /// The host's queue store keeps this item: a helper-held queue of a conversation the agent named when it was added.
    private func stored(_ item: ChatOutboxItem) -> Bool {
        ChatDeliveryPolicy.isHelperQueueStored(nativeQueue: nativeQueue, conversation: item.conversation)
    }

    /// The transcript shows the message as the user's, written after it was queued: its text and as many attachments
    /// (the same host copies where the record names them), so an attachment-only message is not taken for another.
    private func delivered(_ item: ChatOutboxItem) -> Bool {
        let since = item.created.addingTimeInterval(-300).timeIntervalSince1970 * 1000
        return latest.turns.contains { turn in
            turn.items.contains {
                AgentInput.records($0, prompt: item.text, attachments: item.attachments) && Double($0.source?.time_ms ?? 0) >= since
            }
        }
    }

    /// Mirrors every waiting device item in order, up to a shell command, which runs by itself once the agent is idle
    /// and nothing is ahead of it. One drain at a time; a request made meanwhile runs it again. The core-held queue is
    /// held while it fills, so the agent starts on the first message only after all are in (Codex's own queue has no
    /// hold).
    private func drainQueue() async {
        guard !draining else { drainAgain = true; return }
        draining = true
        defer { draining = false }
        repeat {
            drainAgain = false
            await drainOnce()
        } while drainAgain && phase == .verified
        changed?(self)
    }

    private func drainOnce() async {
        guard phase == .verified, route != nil else { return }
        adoptProcess()
        // Stop paused the device's items: nothing new goes ahead of them until Resume.
        let plan = ChatQueueReconciler.planDrain(
            items: queueItems.map { .init(id: $0.id, state: $0.state, isShell: $0.shell) },
            hasStoppedPause: queueItems.contains(where: { $0.state == .paused(Self.stopped) }),
            nativeQueue: nativeQueue
        )
        guard !plan.waitingToMirror.isEmpty || plan.shellCandidate != nil else { return }
        let generation = generation, hold = plan.shouldHoldHelperQueue
        // The hold is released on the helper that took it, with the route it was taken for, whatever happened meanwhile
        // (a reconnect must not release the next helper's hold halfway through its own drain).
        let part = self.part, session = conversation
        if hold { try? await part?.hold(true, session: session) }
        var mirrored = true
        for itemID in plan.waitingToMirror {
            guard self.generation == generation, phase == .verified else { mirrored = false; break }
            guard await mirror(itemID) else { mirrored = false; break }
        }
        if hold {
            do { try await part?.hold(false, session: session) } catch {
                // Still that helper: once more, then say so (a held queue never starts the agent).
                if self.part === part, (try? await part?.hold(false, session: session)) == nil {
                    queueError = "The queue could not be released: \(error.localizedDescription)"
                    failure = queueError
                }
            }
        }
        guard mirrored, let shellID = plan.shellCandidate, self.generation == generation,
              ChatQueueReconciler.canRunShell(
                  shellID,
                  in: queueItems.map { .init(id: $0.id, state: $0.state, isShell: $0.shell) },
                  isIdle: idle,
                  helperQueueEmpty: queue.isEmpty
              )
        else { return }
        await runShell(shellID, generation: generation)
    }

    /// Items queued before the agent was bound belong to the process the verified conversation names; an item typed for
    /// another process is paused (ChatCoordinator.drainQueue, `matches`).
    private func adoptProcess() {
        let steps = ChatQueueReconciler.adoptProcess(
            items: queueItems.map { ($0.id, $0.state, $0.process) },
            currentProcess: ChatOutboxItem.Process(binding)
        )
        for step in steps {
            switch step.action {
            case .adopt(let process):
                outbox.update(step.id) { $0.process = process }
            case .pauseWrongProcess:
                outbox.update(step.id) { $0.state = .paused(Self.otherProcess) }
            }
        }
    }

    /// A queued shell command at the head of an idle conversation: `chat.command`, as the composer sends one.
    private func runShell(_ id: UUID, generation: UUID) async {
        guard let item = queueItems.first(where: { $0.id == id }), item.state == .waiting else { return }
        let session = conversation
        lastCommand = item.text.trimmingCharacters(in: .whitespacesAndNewlines)
        outbox.update(id) { $0.state = .adding }
        inFlight.insert(id)
        defer { inFlight.remove(id) }
        let ticket = beginSending()
        defer { if sendTicket == ticket { sending = false } }
        do {
            let outcome = try await linked(generation).command(item.text, session: session)
            try outcome.confirmed()
            outbox.remove(id)
            commandResult = outcome.result(agent: agentName)
            drainAgain = true
        } catch {
            // A command that may have run is the user's to judge: the transcript does not show every one.
            if !refused(id, error, sent: nil, mode: "command",
                        uncertain: "The host may have run this command. Check the thread, then send or discard it.") {
                failure = explain(error)
            }
        }
    }

    func editQueued(_ row: QueueRow, text: String) {
        guard row.editable, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        switch row.source {
        case .device(let id):
            guard let item = queueItems.first(where: { $0.id == id }) else { return }
            let command = AgentInput.isCommand(text, multiline: text.contains("\n"))
            if case .queued(let helperID, let revision, _) = item.state {
                let session = conversation
                changeQueue(item: id, succeeded: {
                    self.outbox.update(id) { $0.text = text; $0.command = command }
                }) { try await $0.edit(helperID, revision: revision, text: text, session: session) }
            } else {
                outbox.update(id) { $0.text = text; $0.command = command }
                if item.state == .waiting { Task { await self.drainQueue() } }
            }
        case .helper(let helperID):
            guard let native = queue.first(where: { $0.id == helperID }) else { return }
            let session = conversation
            changeQueue { try await $0.edit(native.id, revision: native.revision, text: text, session: session) }
        }
    }

    /// Remove: the row goes at once; one the helper's queue holds comes back if `queue.remove` is refused.
    func removeQueued(_ row: QueueRow) {
        switch row.source {
        case .device(let id):
            guard let item = queueItems.first(where: { $0.id == id }) else { return }
            if case .queued(let helperID, let revision, _) = item.state, phase == .verified {
                let session = conversation
                leaving.insert(row.id)
                changeQueue(item: id, succeeded: {
                    self.outbox.remove(id)
                    self.queue.removeAll { $0.id == helperID }
                    self.leaving.remove(row.id)
                }, failed: { self.leaving.remove(row.id) }) {
                    try await $0.edit(helperID, revision: revision, text: nil, session: session)
                }
            } else {
                outbox.remove(id)
                // What waited behind it (a shell command, Stop's paused items) may go now.
                if phase == .verified { Task { await self.drainQueue() } }
            }
        case .helper(let helperID):
            guard let native = queue.first(where: { $0.id == helperID }) else { return }
            let session = conversation
            leaving.insert(row.id)
            changeQueue(succeeded: {
                self.queue.removeAll { $0.id == helperID }
                self.leaving.remove(row.id)
            }, failed: { self.leaving.remove(row.id) }) {
                try await $0.edit(native.id, revision: native.revision, text: nil, session: session)
            }
        }
    }

    /// Whether "send now" may deliver this row (ChatQueueView.steerDisabled): not a paused or uncertain one (it may
    /// already have gone out), not one being added, and not a row the agent cannot change while it works.
    func canSendNow(_ row: QueueRow) -> Bool {
        guard phase == .verified, !queueBusy, row.status == nil, row.steerable || !turnRunning else { return false }
        if case .device(let id) = row.source {
            guard let item = queueItems.first(where: { $0.id == id }), item.state != .adding else { return false }
            // A command does not steer: it waits for an idle agent like any typed command.
            return !item.command || idle
        }
        return true
    }

    /// A queue row's Send now (interrupts the turn: steer while one runs). A device-only message goes by `chat.send`, a
    /// device-only command by `chat.command`. The row leaves the queue at once; a failure brings it back (a device row
    /// paused or uncertain, saying why).
    func sendQueuedNow(_ row: QueueRow) {
        guard canSendNow(row) else { return }
        let mode: Api.ChatMode = turnRunning ? .steer : .prompt
        failure = nil
        let device: UUID? = if case .device(let id) = row.source { id } else { nil }
        let item = device.flatMap { id in queueItems.first { $0.id == id } }
        let helperID: String? = if case .helper(let id) = row.source { id } else { item?.helperID }
        let session = conversation
        /// The one request that sends it: the helper's row starts, else a device command or message goes by itself.
        let send: @MainActor (ChatLink) async throws -> Void
        let native = helperID.flatMap { id in queue.first { $0.id == id } }
        if let native {
            send = { try await $0.start(native.id, revision: native.revision, mode: mode, session: session).confirmed() }
        } else if let item, item.command {
            send = { link in
                let outcome = try await link.command(item.text, session: session)
                try outcome.confirmed()
                self.commandResult = outcome.result(agent: self.agentName)
            }
        } else if let item {
            send = { try await $0.send(item.text, mode: mode, attachments: item.attachments.attachmentPaths, session: session).confirmed() }
        } else { return }
        queueBusy = true
        let sent = item.flatMap { $0.command ? nil : unsettled($0.text, $0.attachments) }
        if let device { inFlight.insert(device) }
        leaving.insert(row.id)
        let generation = generation
        Task {
            defer {
                self.queueBusy = false
                if let device { self.inFlight.remove(device) }
                self.leaving.remove(row.id)
            }
            do {
                try await send(self.linked(generation))
                if let device { self.outbox.remove(device) }
                // Upstream's `method == "queue.start"`: ours starts the helper's row by `start`.
                if native != nil, let helperID { self.queue.removeAll { $0.id == helperID } }
            } catch {
                // A started item has left the helper's queue either way; the device keeps it, to go again or for the user.
                if let device, self.refused(device, error, sent: sent, mode: "queue",
                                            uncertain: "Delivery could not be confirmed. Check the thread, then send or discard it.") { return }
                self.failure = self.explain(error)
            }
        }
    }

    /// Moves a row; the device order and the helper's order follow.
    func moveQueued(from source: Int, to destination: Int) {
        var rows = queueRows
        guard rows.indices.contains(source), rows.indices.contains(destination), source != destination else { return }
        rows.insert(rows.remove(at: source), at: destination)
        let devices = rows.compactMap { row -> UUID? in if case .device(let id) = row.source { id } else { nil } }
        let previous = queueItems.map(\.id)
        outbox.reorder(key, devices)
        let helperOrder = rows.compactMap { row -> String? in
            switch row.source {
            case .device(let id): queueItems.first { $0.id == id }?.helperID
            case .helper(let id): id
            }
        }
        guard phase == .verified, helperOrder.count > 1, Set(helperOrder) == Set(queue.map(\.id)),
              helperOrder != queue.map(\.id) else { return }
        let session = conversation
        // The rows move at once; a refusal puts them back.
        let previousQueue = queue
        queue = helperOrder.compactMap { id in previousQueue.first { $0.id == id } }
        changeQueue(failed: {
            self.outbox.reorder(self.key, previous)
            self.queue = previousQueue
        }) { try await $0.order(helperOrder, session: session) }
    }

    /// A message the device itself paused or holds as uncertain (not one the helper's queue holds and paused, whose
    /// status is the helper's: sending that again would queue it twice, and Resume would send both): the queue card's
    /// Send (and the watch's) puts it in the queue again.
    func canResend(_ row: QueueRow) -> Bool {
        guard case .device(let id) = row.source else { return false }
        return queueItems.contains { $0.id == id && $0.pauseReason != nil }
    }

    /// A paused or uncertain message: the user's own decision to send it (it goes into the queue again).
    func resendQueued(_ row: QueueRow) {
        guard canResend(row), case .device(let id) = row.source else { return }
        outbox.update(id) { $0.state = .waiting }
        if phase == .verified { Task { await self.drainQueue() } }
    }

    /// A message back into the composer for editing (device-only messages).
    func editInComposer(_ row: QueueRow) {
        guard case .device(let id) = row.source, let item = queueItems.first(where: { $0.id == id }), item.helperID == nil else { return }
        drafts.restore(ChatDraft(text: item.text, multiline: item.text.contains("\n"), attachments: item.attachments))
        outbox.remove(id)
    }

    /// A queued message being edited in the composer (a queued bubble's Edit): its row, and the draft set aside for it
    /// (kept among the saved drafts, brought back when the edit ends). The composer's send saves it in its place.
    struct QueueEdit: Equatable {
        let row: String
    }
    private(set) var queueEdit: QueueEdit?
    /// Why the last edit's save did not land in the queue (the message had gone out meanwhile); the text stays a draft.
    var queueEditNote: String?
    /// Reply (Y1, `ChatReplyQuote`): the excerpt of the message answered, over the composer until sent or cancelled;
    /// the send puts it before the draft as one quote line (a command goes without it, the reply kept).
    var replyQuote: String?

    /// Whether a queued message can be edited in the composer: text only (the helper's queue refuses a change to one
    /// with attachments), and one the helper's queue holds only while the link is verified.
    func canEditQueued(_ row: QueueRow) -> Bool {
        guard row.editable, draftUploads.isEmpty else { return false }
        if phase == .verified { return !queueBusy }
        guard case .device(let id) = row.source else { return false }
        return queueItems.first { $0.id == id }?.helperID == nil
    }

    /// Edit: the message's text into the composer, the draft there set aside until the edit ends.
    func beginQueueEdit(_ row: QueueRow) {
        guard canEditQueued(row) else { return }
        if queueEdit != nil { endQueueEdit(save: false) }
        queueEditNote = nil
        drafts.setAside()
        drafts.edit(text: row.text, multiline: row.text.contains("\n"))
        queueEdit = QueueEdit(row: row.id)
    }

    /// Ends the edit: `save` puts the composer's text in the message's place (an empty text saves nothing). A message
    /// that went out meanwhile keeps the edited text as the draft, with the reason, the draft set aside after it;
    /// otherwise the draft set aside comes back.
    func endQueueEdit(save: Bool) {
        guard let edit = queueEdit else { return }
        queueEdit = nil
        let text = drafts.current.text
        if save, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            guard let row = queueRows.first(where: { $0.id == edit.row }) else {
                queueEditNote = "That message was already sent. Your edit is kept here as a draft."
                drafts.bringBackAside()
                return
            }
            if text != row.text { editQueued(row, text: text) }
        }
        drafts.discard()
        drafts.bringBackAside()
    }

    /// Resumes a queue paused after Stop: the helper's (`queue.restore`) and the device's own items.
    func resumeQueue() {
        for item in queueItems where item.state == .paused(Self.stopped) { outbox.update(item.id) { $0.state = .waiting } }
        if queue.contains(where: { $0.paused == "stopped" }) {
            let session = conversation
            changeQueue(succeeded: { Task { await self.drainQueue() } }) { try await $0.resume(session: session) }
        } else if phase == .verified { Task { await self.drainQueue() } }
    }

    /// One queue change at a time; the chat's next value carries the queue it made.
    private func changeQueue(item: UUID? = nil, succeeded: (@MainActor () -> Void)? = nil, failed: (@MainActor () -> Void)? = nil,
                             _ change: @escaping @MainActor (ChatLink) async throws -> Void) {
        guard phase == .verified, !queueBusy else { failed?(); return }
        queueBusy = true; failure = nil
        if let item { inFlight.insert(item) }
        let generation = generation
        Task {
            defer { self.queueBusy = false; if let item { self.inFlight.remove(item) } }
            do {
                try await change(self.linked(generation))
                succeeded?()
            } catch {
                failed?()
                self.failure = self.explain(error)
            }
        }
    }

    /// The host is connected and the conversation takes input: the composer
    /// offers "+", paste and drop. A command draft takes none.
    var attachmentsAvailable: Bool { route != nil && phase == .verified }
    /// The helper reads the agent's plan limits (`chat.limits`) and the conversation can ask.
    var limitsAvailable: Bool { route != nil && phase == .verified }
    var canAttach: Bool { attachmentsAvailable && !drafts.shape.command }

    /// Picked, pasted or dropped files: each is read and prepared off the main actor (`ChatAttachmentImage.prepare`),
    /// stored on the host (`attachments.put`), then added to the draft. More than a message carries uploads nothing.
    func attach(_ sources: [MobileAttachmentSource]) {
        guard canAttach, !sources.isEmpty else { return }
        attachmentError = nil
        let draft = drafts.current
        guard draft.attachments.count + draftUploads.count + sources.count <= ChatAttachment.maximumCount else {
            attachmentError = ChatAttachmentError.tooMany.localizedDescription
            return
        }
        for source in sources {
            let upload = ChatUpload(id: UUID().uuidString, draft: draft.id, scope: drafts.scope, name: source.name, kind: source.kind)
            uploads.append(upload)
            uploadSources[upload.id] = source
            start(upload.id)
        }
    }

    /// A failed upload, once more (on the current connection), for the draft the composer shows.
    func retryUpload(_ id: String) {
        guard let index = uploads.firstIndex(where: { $0.id == id }), uploads[index].error != nil else { return }
        guard attachmentsAvailable else { attachmentError = "\(hostName) is not connected."; return }
        uploads[index].error = nil
        uploads[index].draft = drafts.current.id; uploads[index].scope = drafts.scope
        start(id)
    }

    /// Drops an upload (a running one's reply is ignored; the host sweeps its copy) or a stored attachment of the draft.
    func removeAttachment(_ id: String) {
        if uploads.contains(where: { $0.id == id }) {
            uploads.removeAll { $0.id == id }
            uploadSources[id] = nil
        } else {
            drafts.detach(id)
        }
    }

    private func start(_ id: String) {
        guard let source = uploadSources[id], let route else { return }
        Task {
            do {
                let prepared = try await Task.detached(priority: .userInitiated) {
                    try ChatAttachmentImage.prepare(name: source.name, data: try await source.load())
                }.value
                guard uploads.contains(where: { $0.id == id }) else { return }
                updateUpload(id) { $0.name = prepared.name; $0.kind = prepared.kind; $0.thumbnail = prepared.thumbnail }
                let stored = try await ChatLink.put(route: route, name: prepared.name, bytes: prepared.bytes)
                // Removed meanwhile: the copy stays unnamed on the host until its sweep.
                guard let upload = uploads.first(where: { $0.id == id }) else { return }
                // Into the draft it was for, wherever the user switched meanwhile; that draft gone (sent, discarded, or
                // replaced by a restored message), the chip moves to the current one and Retry attaches it there.
                guard let fitted = drafts.attach([stored.attachment(id: id, thumbnail: prepared.thumbnail)],
                                                 toDraft: upload.draft, scope: upload.scope) else {
                    updateUpload(id) {
                        $0.draft = self.drafts.current.id; $0.scope = self.drafts.scope
                        $0.error = "The draft it was for was sent or discarded. Retry attaches it here."
                    }
                    return
                }
                uploads.removeAll { $0.id == id }
                uploadSources[id] = nil
                if !fitted { attachmentError = ChatAttachmentError.tooMany.localizedDescription }
            } catch let error as ChatAttachmentError {
                // Too large or unreadable: nothing was uploaded, and trying again would not change that.
                guard uploads.contains(where: { $0.id == id }) else { return }
                uploads.removeAll { $0.id == id }
                uploadSources[id] = nil
                attachmentError = error.localizedDescription
            } catch {
                updateUpload(id) { $0.error = error.localizedDescription }
            }
        }
    }

    private func updateUpload(_ id: String, _ change: (inout ChatUpload) -> Void) {
        guard let index = uploads.firstIndex(where: { $0.id == id }) else { return }
        change(&uploads[index])
    }

    /// A stored attachment's bytes, for a thumbnail or a preview the device does not have; nil while not connected.
    func attachmentBytes(_ path: String) async throws -> Data? {
        guard let route else { return nil }
        return try await ChatLink.bytes(route: route, path: path)
    }

    // MARK: The composer's slash list (C2)

    /// The slash list's rows for the draft: none until the conversation is verified.
    var slashCommands: [ChatSlashCommand] {
        guard phase == .verified else { return [] }
        return ChatSlashCommand.matching(drafts.current.text, commands: commands, agent: agentKey,
                                         agentName: ChatSlashCommand.agentName(label: agentLabel, key: agentKey))
    }

    enum ComposerSend: Equatable {
        /// The slash list's lit row went into the draft.
        case completed(String)
        /// "/terminal": the tab shows Terminal.
        case terminal
        case sent
    }

    /// What the composer's send (its button, Return from a hardware keyboard) does: while the slash list shows, it
    /// picks the lit (first) row into the draft, as the Mac's Return does, unless the draft is that command already;
    /// "/terminal" switches the tab to Terminal (`showTerminal`); anything else is `send`.
    @discardableResult
    func sendFromComposer(steer: Bool = false, showTerminal: (() -> Void)?) -> ComposerSend {
        let text = drafts.current.text
        if let first = slashCommands.first, first.name != text {
            drafts.edit(text: first.name + " ")
            return .completed(first.name)
        }
        if text.trimmingCharacters(in: .whitespacesAndNewlines) == "/terminal", let showTerminal {
            drafts.edit(text: "")
            showTerminal()
            return .terminal
        }
        send(steer: steer)
        return .sent
    }

    // MARK: Side conversations (C3)

    /// The helper lists the command for this agent (`chat.open` `commands`).
    func offersSide(_ mode: ChatSideMode) -> Bool { commands.contains("/" + mode.rawValue) }

    /// Opens a side conversation and shows it, asking `question` at once when there is one (else its composer asks
    /// first). Another one open ends first. False when the conversation cannot take one now (`failure` says why).
    @discardableResult
    func openSide(_ mode: ChatSideMode, question: String = "") -> Bool {
        guard let side = MobileSideConversation(mode: mode, parent: self) else {
            failure = "Side conversations need \(agentName) connected and ready."
            return false
        }
        side.forked = { [weak self] fork in self?.openForks.insert(fork) }
        side.closed = { [weak self] fork in self?.openForks.remove(fork) }
        self.side?.end()
        self.side = side
        if !question.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { side.start(question) }
        showingSide = true
        return true
    }

    /// Asks the connection now verified to close the forks this phone started and never saw closed (one try each:
    /// a helper that does not know the fork refuses, and it is forgotten), before anything else is sent on the side.
    private func closeOrphanedSides() {
        guard let part else { return }
        let live = side.flatMap { $0.ended ? nil : $0.session }
        for fork in openForks where fork != live {
            openForks.remove(fork)
            ChatSideMode.close(part, session: fork)
        }
    }

    /// Ends the side conversation (its process too) and returns to the main thread.
    func endSide() {
        side?.end()
        side = nil
        showingSide = false
    }

    /// "Allow changes": a /btw becomes a /side asking its first question again, now with full permissions.
    func allowChanges() {
        guard let side, side.readOnly, offersSide(.side) else { return }
        let question = side.question ?? ""
        side.end()
        self.side = nil
        openSide(.side, question: question)
    }

    /// "Bring into main thread": the side's last answer, quoted, ahead of the main composer's draft.
    func bringIntoMain(_ text: String) {
        let quote = text.split(separator: "\n", omittingEmptySubsequences: false).map { "> " + $0 }.joined(separator: "\n")
        let current = drafts.current.text
        drafts.edit(text: quote + "\n\n" + current)
    }

    // MARK: Goal (C4, C4b)

    /// Pause, resume or stop (`clear`) the goal: Codex's own `/goal` commands, as the Mac's goal controls send them.
    func goal(_ action: String) {
        runCommand("/goal " + action)
    }

    /// Sets the goal's objective: `/goal <objective>` without one; with one, Codex's goal editor (`/goal edit`), which
    /// asks for the new text (answered with it in `receive(interaction:)`).
    func setGoal(_ objective: String) {
        let objective = objective.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !objective.isEmpty, !objective.contains(where: \.isNewline), objective != goal?.objective else { return }
        if goal == nil {
            runCommand("/goal " + objective)
        } else {
            goalEdit = objective
            runCommand("/goal edit")
        }
    }

    /// A command the UI issues (not the composer's draft), run by the agent's harness (`chat.command`).
    private func runCommand(_ text: String) {
        guard phase == .verified, route != nil else {
            failure = "\(hostName) is not connected."
            return
        }
        failure = nil; commandResult = nil
        command(text, delivery: nil)
    }

    /// The goal strip's status line (C4): time on the goal, running subagents and the context used, what the agent
    /// reports of them (no turn count: the protocol has none).
    var goalStatus: [String] {
        var parts: [String] = []
        if let goal, goal.timeUsedSeconds > 0 { parts.append(ChatTurnSummary.elapsed(TimeInterval(goal.timeUsedSeconds)) + " on the goal") }
        if runningSubagents > 0 { parts.append(ChatTurnSummary.count(runningSubagents, "subagent")) }
        if let remaining = usage?.contextRemaining { parts.append("\(Int(((1 - remaining) * 100).rounded()))% context") }
        return parts
    }

    func loadEarlier() {
        guard canLoadEarlier, let earlier, !loadingEarlier else { return }
        loadingEarlier = true; earlierError = nil
        Task {
            defer { self.loadingEarlier = false }
            do {
                let page = try await self.linked().page(earlier: earlier)
                self.latest.apply(page.records, historical: true, earlier: true)
                self.earlier = page.earlier
            } catch { self.earlierError = error.localizedDescription }
        }
    }

    /// The agent's models (`chat.models`), from the cache while fresh.
    func models() async throws -> [AgentModelMenu.Choice] {
        if let catalog = modelChoices.catalog { return catalog.models }
        modelsLoading = true
        defer { modelsLoading = false }
        let menu = try await linked().modelMenu(route: modelRoute())
        // Pi's list, hundreds long, by name, as on the Mac; the other agents' in their own order.
        let listed = HelperChat.ModelTransport.choices(menu, detail: .label)
        let choices = agentKey == "pi" ? AgentModelMenu.alphabetical(listed) : listed
        modelChoices.store(models: choices, quickModels: [])
        return choices
    }

    /// A model's efforts (`chat.settings`).
    func efforts(for model: String) async throws -> [AgentModelMenu.Choice] {
        if let cached = modelChoices.efforts(for: model) { return cached }
        let menu = try await linked().modelMenu(route: modelRoute(), model: model)
        let choices = HelperChat.ModelTransport.choices(menu, detail: .label)
        modelChoices.store(efforts: choices, for: model)
        return choices
    }

    /// Applies a model and effort through the helper's verified menu transport (`chat.settings.set`), and returns what
    /// the agent then reports (`chat.state`), as the Mac's picker does: completing the native dialog can also mean the
    /// change was declined, and only the reported choice is remembered.
    @discardableResult
    func select(model: String, effort: String?) async throws -> (model: String, effort: String?) {
        let generation = generation, link = try linked()
        let choice = try await HelperChat.ModelTransport.select(route: modelRoute(), model: model, effort: effort, set: { input in
            try await link.choose(model: input.model ?? model, effort: input.effort, session: input.session)
        }, read: { input in
            let observed = try await link.refresh(session: input.session).state
            guard self.generation == generation else { throw CancellationError() }
            return .init(state: observed)
        })
        self.model = choice.model
        self.effort = choice.effort
        return choice
    }

    private func modelRoute() -> HelperChat.Route { .init(terminal: terminal ?? 0, session: conversation) }

    private func applyPendingSettings() {
        guard let pending = pendingSettings, phase == .verified, model != nil else { return }
        pendingSettings = nil
        // The remembered choice is a menu row ("Opus 5.5"); the agent reports the model's ID (claude-opus-5-5).
        let same = pending.model == model || AgentModelMenu.claudeModelID(pending.model) == model
        guard !same || (pending.effort != nil && pending.effort != effort) else { return }
        Task {
            do { try await self.select(model: pending.model, effort: pending.effort) }
            catch { self.failure = self.explain(error) }
        }
    }

    /// A step's full output (`chat.tools`), merged into the transcript.
    func fullOutput(of item: ChatItem) async throws -> HelperChat.Record {
        // A kept transcript's step is read once the helper has confirmed the rows are this conversation's.
        guard !seeded else {
            throw ChatInputNotSent(HelperFailure(code: "connection_closed", message: "\(agentName)'s conversation is still opening."))
        }
        let record = try await linked().tool(item.source?.id ?? item.id)
        latest.replaceTool(record)
        return record
    }

    /// The plan's usage windows the agent reports now (`chat.limits`): the working row's limits (`ChatLimitsReader`).
    func limits() async throws -> [ChatLimitWindow] { try await linked().limits() }

    /// The chat on the current route. None: nothing was sent (ChatInputNotSent). `generation`: the subscription the
    /// input was made for; a request built before a reconnect or a reopen is not sent to the new one (its terminal id and
    /// requests belong to the old helper), as docs/architecture.md's Delivery asks.
    private func linked(_ generation: UUID? = nil) throws -> ChatLink {
        guard route != nil, terminal != nil else {
            throw ChatInputNotSent(HelperFailure(code: "connection_closed", message: "\(hostName) is not connected."))
        }
        if let generation, generation != self.generation {
            throw ChatInputNotSent(HelperFailure(code: "destination_changed",
                                                 message: "The connection to \(agentName) changed before this was sent. Nothing was sent."))
        }
        guard let part else { throw ChatInputNotSent(HelperFailure(code: "unavailable", message: "No chat is bound in this terminal yet.")) }
        return part
    }
}

/// One approval chip (M4b): which option of the helper's approval question it answers.
struct ApprovalChoice: Identifiable, Equatable {
    enum Role: Equatable { case deny, session, allow }
    let role: Role
    /// The option index in the interaction's question (option 0 allows, 1 denies: the chat_interaction schema, helper/protocol/messages/versions).
    let index: Int
    var id: Int { index }
    var label: String {
        switch role { case .deny: "Deny"; case .session: "This session"; case .allow: "Allow" }
    }
}

extension HelperChat.Interaction {
    /// What the approval bubble says and the mono block it shows (M4b): the tool input's own description and
    /// command, file or pattern when the operation is JSON; else the permission's title and the operation.
    var approvalPresentation: (text: String, code: String?) {
        guard let question = questions.first else { return ("", nil) }
        let operation = question.text.isEmpty ? question.header : operation ?? question.text
        let object = ToolPresentation.json(operation) as? [String: Any]
        let title = permission?.title ?? (question.header.hasSuffix("?") ? question.header : "Allow \(question.header)?")
        let text = (object?["description"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? title
        let code: String?
        if let object {
            let candidates: [(String, String?)] = [
                ("command", ToolPresentation.command(object["command"])),
                ("cmd", ToolPresentation.command(object["cmd"])),
                ("file_path", object["file_path"] as? String),
                ("path", object["path"] as? String),
                ("url", object["url"] as? String),
                ("pattern", object["pattern"] as? String),
            ]
            if let matched = candidates.first(where: { $0.1 != nil }), let value = matched.1,
               Set(object.keys).subtracting(["description", matched.0]).isEmpty {
                code = value
            } else {
                code = TranscriptParser.printable(object)
            }
        } else {
            code = operation
        }
        return (TextRendering.visible(text), code.map(TextRendering.visible))
    }
}

extension HelperChat.Queued {
    /// Whether this helper row is `item` as the device added it: its text, and as many attachments (the preview names
    /// them by type only).
    func carries(_ item: ChatOutboxItem) -> Bool {
        let attachments = previewAttachments
        return attachments.count == item.attachments.count && (attachments.isEmpty ? text : typedText) == item.text
    }
}
