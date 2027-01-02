import DispatchCore
import AppKit
import DispatchWire
import Foundation
import Observation
import SwiftUI

@MainActor @Observable
final class ChatCoordinator {
    private(set) var sessions: [UUID: ChatSession] = [:]
    private(set) var enabled: Bool
    @ObservationIgnored private let draftRepository: ChatDraftRepository
    var error: String?
    struct InstallationTarget: Hashable {
        let key: String
        let endpoint: HelperWorkspace.Endpoint
        let terminal: UInt64?
    }
    @ObservationIgnored var installationFailures: [InstallationTarget: String] = [:] {
        didSet { error = installationFailures.isEmpty ? nil : installationFailures.values.sorted().joined(separator: "\n") }
    }
    /// Agent names the helper can launch; nil until loaded.
    var helperLaunches: [Api.ChatLaunch]?
    /// Latest helper installation facts by opaque launch key.
    var helperInstalls: [String: HelperChat.Installation] = [:]
    /// Launch keys whose CLI this Mac's login shell runs (`LocalAgentsConsent.installedAgents`), asked when Hosts
    /// settings open This Mac; nil until then.
    var localCLIs: Set<String>?
    /// Model and effort choices by agent, host and agent version (`modelChoices(for:)`).
    @ObservationIgnored private var sharedModelChoices: [String: ChatModelChoicesCache] = [:]
    @ObservationIgnored private let defaults: UserDefaults?
    /// Integrations the user turned off. The helper keeps that choice only while it runs, so every
    /// connection is told again (installation.install enabled:false).
    var disabledIntegrations: Set<String> {
        // Reading the stored copy first lets settings views observe a change.
        get { let memory = disabledInMemory; return Set(defaults?.stringArray(forKey: "disabledIntegrations") ?? memory) }
        set {
            let previous = disabledIntegrations
            disabledInMemory = Array(newValue)
            defaults?.set(Array(newValue).sorted(), forKey: "disabledIntegrations")
            for key in previous.symmetricDifference(newValue).sorted() {
                SafetyHistory.shared.record(.integration, newValue.contains(key) ? .disabled : .enabled, scope: key)
            }
        }
    }
    private var disabledInMemory: [String] = []
    /// This Mac's agent hooks choices (Hosts settings), by launch key. Only a yes allows them: unset is no, so nothing
    /// edits an agent's config here until the setup sheet's Yes, Install in Hosts › This Mac or Restore All Defaults
    /// (each names the files), or hooks a launch finds already installed (`loadLaunches`). An agent turned off in
    /// `disabledIntegrations` stays off whatever this says.
    var localHooks: [String: Bool] {
        get { let memory = localHooksInMemory; return defaults?.dictionary(forKey: "localAgentHooks") as? [String: Bool] ?? memory }
        set {
            let previous = localHooks
            localHooksInMemory = newValue
            defaults?.set(newValue, forKey: "localAgentHooks")
            for key in Set(previous.keys).union(newValue.keys).sorted() where previous[key] != newValue[key] {
                let choice: SafetyRecord.Choice = newValue[key].map { $0 ? .allow : .deny } ?? .removed
                SafetyHistory.shared.record(.localHook, choice, scope: key)
            }
        }
    }
    private var localHooksInMemory: [String: Bool] = [:]
    /// Allowed only by a yes: this agent's (This Mac's Install, Restore All Defaults), else the first launch's Yes;
    /// unanswered is no.
    func localHooksAllowed(_ key: String) -> Bool { localHooks[key] ?? (localAgentsAnswer == "yes") }
    /// The first launch's answer to whether agents run on this Mac (`LocalAgentsConsent.key`); nil unanswered.
    var localAgentsAnswer: String? { defaults?.string(forKey: LocalAgentsConsent.key) }
    /// Integration changes run one after another, so rapid toggles end in the last choice everywhere.
    /// All coordinators install into shared profiles; teardown joins the same queue.
    var integrationChanges: Task<Void, Never>? { Self.integrationTail }
    static var integrationTail: Task<Void, Never>?
    /// What this Mac handed to a host's queue, by chat: the queue's own ids (`ChatQueuedMessage.handed`).
    @ObservationIgnored var handedOver: [UUID: Set<String>] = [:]
    /// The installs running on a connection (`installHelperIntegrations`), to drop with it.
    static var installing: [SSHConnectionID: Task<Void, Never>] = [:]
    /// Messages on their way back from a host's queue, by chat (`withdrawQueued`).
    @ObservationIgnored var withdrawing: [UUID: (HelperWorkspace.Endpoint, Task<Void, Never>)] = [:]
    /// Settings › Chat mode's choice for Return while the agent works (`returnSteers`).
    var sendWhileWorking = ChatSendWhileWorking.queue
    /// Settings › Chat mode: the ready-made messages in the composer's footer; none while they are turned off.
    var quickMessages: [String] = []
    /// Settings › Chat mode: a tab whose terminal starts an agent shows Chat, or stays on its terminal.
    var agentStart = ChatAgentStart.chat
    /// Settings › Chat mode: how tool groups show until opened or closed; every chat takes it.
    var toolSteps = ChatStepsListed.working {
        didSet { for session in sessions.values where session.toolSteps != toolSteps { session.toolSteps = toolSteps } }
    }
    /// The first queued message showed its steering tip (once, ever).
    var queueTipShown: Bool { didSet { defaults?.set(queueTipShown, forKey: "chatQueueSteerTipShown") } }
    /// Files on the same tabs, for a coordinator that is not the runtime's (tests pair their own).
    @ObservationIgnored weak var pairedFiles: FilesCoordinator?
    /// Files on the same tabs: automatic switches leave a visible files view alone, explicit ones go through it so it
    /// hides. Nil for a stand-alone coordinator, whose tabs have chat and the terminal only.
    var files: FilesCoordinator? {
        if let pairedFiles { return pairedFiles }
        let runtime = TerminalRuntime.shared
        return runtime.chat === self ? runtime.files : nil
    }
    /// A remote chat's presentation outlives its surface: after a reconnect the same host's conversation
    /// (or, before it has one, the same process) shows it again in whichever tab it appears.
    private struct RemotePresentation {
        let surface: UUID
        let conversation: String?
        let draftScope: String
        let saved: ChatSession.Presentation
        let interaction: Bool
        let date: Date
    }
    private struct RemotePresentationKey: Hashable {
        let host: String
        let agent: String
        let conversation: String?
        let provisionalProcess: String?
    }
    @ObservationIgnored private var remotePresentations: [RemotePresentationKey: RemotePresentation] = [:]
    @ObservationIgnored let operations = ChatOperations()

    /// An explicit chat opt-out takes precedence over the default (on).
    init(enabled: Bool? = nil, draftRepository: ChatDraftRepository = .shared, defaults: UserDefaults? = .app) {
        self.enabled = enabled ?? (defaults?.object(forKey: "agentChatEnabled") as? Bool) ?? true
        self.draftRepository = draftRepository
        self.defaults = defaults
        queueTipShown = defaults?.bool(forKey: "chatQueueSteerTipShown") ?? false
    }

    /// Chats saved as the app last quit (`SavedChatStore`), by tab, until the tab is back (`restoreSaved`). This
    /// launch only: a quit saves those still waiting again; turning history off drops them.
    var savedChats: [UUID: SavedChat] = [:]

    /// Tabs back in the layout (at launch, or as their server or host returns them) get their saved chats.
    func restoreSaved(present: Set<UUID>) {
        for id in present {
            guard let saved = savedChats.removeValue(forKey: id) else { continue }
            // Filled before its helper connects, so what the agent's live read brings merges into it.
            session(for: id) { $0.restore(saved) }
        }
    }

    func session(for id: UUID) -> ChatSession { session(for: id) { _ in } }

    private func session(for id: UUID, prepare: (ChatSession) -> Void) -> ChatSession {
        if let session = sessions[id] {
            prepare(session)
            connectHelper(session)
            return session
        }
        let session = ChatSession(id: id, draftRepository: draftRepository)
        session.toolSteps = toolSteps
        // An agent's tab shows Chat, where nobody types in the terminal: seeing its newest output hears its bell.
        session.outputSeen = { [weak session] in
            if session?.active == true { TerminalRuntime.shared.programs.heard(id) }
        }
        sessions[id] = session
        prepare(session)
        connectHelper(session)
        return session
    }
    func start() {
        for session in sessions.values { connectHelper(session) }
    }
    func setEnabled(_ value: Bool) {
        SafetyHistory.shared.changed(.chat, from: enabled, to: value)
        enabled = value; defaults?.set(value, forKey: "agentChatEnabled")
        error = nil
        installationFailures.removeAll()
        // Chat is the switch for every integration the helper lists, Pi's extension too: outside the terminals Dispatch
        // can show it does nothing (bridge.js `terminals`).
        if !value { for session in sessions.values { end(session, preservingPresentation: false) } }
        for launch in helperLaunches ?? [] {
            setHelperIntegration(launch.key, enabled: value)
        }
    }
    enum AgentHookStatus: Equatable { case off, restart, ready }

    /// Installed hooks only reach agents started afterwards; a local agent
    /// already running when they were installed needs a restart (Pi: /reload).
    func hookStatus(_ agent: String) -> AgentHookStatus {
        if disabledIntegrations.contains(agent) || !localHooksAllowed(agent) { return .off }
        switch helperInstalls[agent]?.status {
        case "restart": return .restart
        case "ready": return .ready
        default: return .off
        }
    }

    func close(_ id: UUID) {
        guard let session = sessions.removeValue(forKey: id) else { return }
        handedOver[id] = nil
        rememberRemotePresentation(session)
        session.helper?.close()
        session.helperTask?.cancel()
        cancelSubmission(session)
        session.drafts.persist(flush: true)
        draftRepository.activeScopes.remove(session.drafts.scope)
        session.relinquish()
    }

    func answerQuestion(_ question: ChatSideQuestion, skip: Bool, session: ChatSession) {
        guard session.helper != nil else { return }
        answerHelper(question, skip: skip, session: session)
    }

    func stop() {
        sessions.values.forEach { $0.drafts.persist(flush: true); draftRepository.activeScopes.remove($0.drafts.scope) }
        draftRepository.flush()
        sessions.values.forEach {
            $0.helper?.close(); $0.helperTask?.cancel(); $0.helper = nil; $0.helperTask = nil
            $0.sideConversation?.close(); $0.sideConversation = nil
            $0.command = nil; $0.modelPicker?.abandon(); $0.modelPicker = nil; $0.relinquish()
        }
        sessions.removeAll(); handedOver = [:]
    }
    func canEnterChat(_ session: ChatSession) -> Bool {
        enabled && (session.hasOpenedChat || session.sessionID != nil || !session.draft.isEmpty || (session.active && !session.discoveryBlocked))
    }
    /// Whether the mode switch's click opens chat: once the agent exits the tab is a terminal again, and its retained
    /// transcript stays in the switch's menu and ⇧⌘C.
    func chatLeads(_ session: ChatSession) -> Bool { canEnterChat(session) && !session.agentExited }
    /// What a Chat view without a conversation says: Chat mode is off, this Mac's hooks for an agent need setting up
    /// or a restart, or the agent has yet to start (or finish its startup menus) in the tab's terminal.
    func emptyChatHint(local: Bool) -> String {
        if !enabled { return "Turn on Chat mode in Settings › Features, then start \(agents) in this tab's terminal." }
        if local {
            let launches = helperLaunches ?? []
            if let launch = launches.first(where: { hookStatus($0.key) == .restart && localHooksAllowed($0.key) }) {
                return "Restart \(launch.label) to load Dispatch's hooks (Settings › Hosts › This Mac), then start it in this tab's terminal."
            }
            if let launch = launches.first(where: { hookStatus($0.key) == .off && localHooksAllowed($0.key)
                && !disabledIntegrations.contains($0.key) && localCLIs?.contains($0.key) == true }) {
                return "Set up \(launch.label)'s hooks in Settings › Hosts › This Mac, then start it in this tab's terminal."
            }
        }
        return "Start \(agents) in this tab's terminal and finish any startup menus. The chat shows here once the agent is found."
    }
    func chatAvailabilityHint(_ session: ChatSession) -> String {
        if !enabled { return "Turn on Chat mode in Settings › Features, then start \(agents) in this terminal." }
        if session.agentExited { return "Start \(agents) in this terminal. Its last conversation is in this button's menu." }
        if (!session.active || session.inputBlocked), session.hasOpenedChat || session.sessionID != nil || !session.draft.isEmpty { return "View the retained conversation and edit drafts · sending paused" }
        if session.discoveryBlocked { return session.status ?? "Cannot safely identify this agent session. Continue in terminal." }
        if !session.active { return "Start \(agents) in this terminal. Finish any startup menus, then select Chat." }
        return "Show agent chat"
    }
    func toggle(_ id: UUID) {
        let session = session(for: id)
        guard session.showChat || canEnterChat(session) else { return }
        chooseChat(!session.showChat, session: session)
    }
    /// The user chose the terminal from chat's own controls (Open in terminal, a permission card, the model picker).
    func showTerminal(_ session: ChatSession) {
        guard let files, files.mode(for: session.id) != .terminal else { return chooseChat(false, session: session) }
        files.switchMode(session.id, to: .terminal)
    }
    /// The user chose this chat from outside it (a notification): whatever the tab shows, files included, gives way.
    func showChat(_ session: ChatSession) {
        guard let files else { return chooseChat(true, session: session) }
        files.switchMode(session.id, to: .chat)
    }
    /// A visible files view covers the tab: automatic switches (discovery, an agent's exit) leave it in front.
    func filesShowing(_ session: ChatSession) -> Bool { files?.isShowing(session.id) == true }
    /// Only explicit UI actions call this. Backend failures request attention instead.
    func chooseChat(_ value: Bool, session: ChatSession) {
        session.manualViewChoice = true
        if value { session.terminalAttention = nil }
        setChatVisible(value, session: session, reason: "user")
        if !value { leaveChat(session) } else if session.helper != nil, session.active { adoptTerminalTypeahead(session) }
    }
    /// The user chose the terminal over this chat: what chat started gives way to it. Also run when files, which hid
    /// the chat, gives way to the terminal, where `showChat` is already false.
    func leaveChat(_ session: ChatSession) {
        session.submissionFailure = nil
        session.terminalPromptNotice = nil
        session.command = nil
        session.relinquish(); DispatchQueue.main.async { TerminalRuntime.shared.focusActive() }
    }
    /// Double Ctrl+D closes the tab immediately, then quits the agent before closing its terminal.
    /// An agent without a quit command, or one that is not idle, only switches to Terminal.
    func quitCommand(_ session: ChatSession) -> String? {
        guard session.helperCommands.contains("/quit"), session.draft.isEmpty,
              session.drafts.current.attachments.isEmpty, session.draftUploads.isEmpty,
              session.queuedMessages.isEmpty,
              inputReady(session) else { return nil }
        return "/quit"
    }
    func quitFromChat(_ session: ChatSession) {
        guard let command = quitCommand(session) else { return chooseChat(false, session: session) }
        let workspace = TerminalRuntime.shared.workspace
        let terminal = workspace?.space(containingTab: session.id)?.tabs.first { $0.id == session.id }?.terminal
        let owner = workspace?.helper(containing: session.id)
        let helper = session.helper, binding = session.binding
        session.draft = command
        submit(session)
        guard session.exitRequested, let submission = session.helperTask, let terminal, let owner else { return }
        owner.close(terminal, policy: .prompt) { [weak session] in
            await submission.value
            guard let session else { throw CancellationError() }
            let deadline = ContinuousClock.now.advanced(by: .seconds(6))
            while true {
                try Task.checkCancellation()
                // The same process: a quit right after launch can meet Codex naming its first conversation, which
                // changes the binding's session but not its agent (as `receiveHelper` tells a new agent apart).
                guard session.helper === helper, session.binding?.pid == binding?.pid,
                      session.binding?.start == binding?.start else {
                    throw ShownFailure("The agent changed while quitting. Check the restored tab before closing it again.")
                }
                if session.agentExited { return }
                guard session.active, session.submissionFailure == nil, session.terminalAttention == nil,
                      ContinuousClock.now < deadline else {
                    throw ShownFailure(session.submissionFailure ?? session.terminalAttention
                        ?? "The agent has not confirmed its exit. Check the restored tab before closing it again.")
                }
                try await Task.sleep(for: .milliseconds(40))
            }
        }
    }
    func setChatVisible(_ value: Bool, session: ChatSession, reason: String = "discovery") {
        if !value { session.drafts.persist(flush: true) }
        session.setView(value, reason: reason)
        if value, let terminal = TerminalRuntime.shared.views[session.id], terminal.window?.firstResponder === terminal {
            terminal.window?.makeFirstResponder(nil)
        }
    }

    /// Keep presentation and discovery independent of native UI readiness.
    /// Rediscovery must not clear this pause or replay an interrupted operation.
    func requireTerminalAttention(_ session: ChatSession, status: String) {
        guard sessions[session.id] === session else { return }
        if session.terminalAttention == nil {
            // The menu a command in flight opens on purpose (/resume's picker) is its own effect, and its state can come
            // before the command's reply: the command finishes as answered (its draft consumed, Terminal shown), whichever
            // of the two the app handles first.
            if session.command?.command?.opensTerminal != true { cancelSubmission(session) }
            session.relinquish()
            session.drafts.persist(flush: true)
        }
        session.terminalAttention = status
    }

    func retryChat(_ session: ChatSession) {
        guard sessions[session.id] === session else { return }
        session.terminalAttention = nil
        // Retry readiness. Messages with uncertain delivery retain their own pause.
        drainQueue(session)
        session.focusRequest = System.uuid()
    }
    private func presentationKey(_ session: ChatSession) -> RemotePresentationKey? {
        guard let host = session.host else { return nil }
        let process = session.binding.map { "\($0.pid ?? 0):\($0.start ?? [])" }
        return .init(host: host, agent: session.agentID, conversation: session.sessionID,
                     provisionalProcess: session.sessionID == nil ? process : nil)
    }

    /// Display state belongs to the host and conversation, not a process or SSH generation (provisional
    /// chats still require the exact process). Input operations and approval replies never move with it.
    func rememberRemotePresentation(_ session: ChatSession) {
        guard let key = presentationKey(session) else { return }
        if session.approvals.contains(where: \.pending) || !session.questions.isEmpty {
            session.retiredInteraction = true
        }
        remotePresentations[key] = RemotePresentation(surface: session.id, conversation: session.sessionID, draftScope: session.drafts.scope,
                                                      saved: session.presentation, interaction: session.retiredInteraction, date: Date())
        if remotePresentations.count > 128, let oldest = remotePresentations.min(by: { $0.value.date < $1.value.date })?.key {
            remotePresentations[oldest] = nil
        }
    }

    func restoreRemotePresentation(_ session: ChatSession) {
        // A native prompt can arrive before the first history identifies the agent.
        // Retire its old connection's authority now; display state waits for history.
        if session.sessionID == nil, let conversation = session.helper?.route.session, let host = session.host {
            session.retiredInteraction = remotePresentations.contains {
                $0.key.host == host && $0.key.conversation == conversation && $0.value.interaction
            }
            return
        }
        guard let key = presentationKey(session), let saved = remotePresentations[key], saved.conversation == session.sessionID else { return }
        remotePresentations[key] = nil
        session.retiredInteraction = saved.interaction
        guard saved.surface != session.id else { return }
        if session.sessionID == nil { session.drafts.resumeProvisional(saved.draftScope) }
        let choice = session.manualViewChoice ? session.showChat : nil
        // A visible files view stays in front: the restored chat must not show behind it (files and chat never show
        // together), and the user's next mode choice decides.
        let files = filesShowing(session)
        session.restorePresentation(saved.saved, view: !files)
        if let choice {
            session.manualViewChoice = true
            if !files { session.setView(choice, reason: "user-preference-retained") }
        }
    }

    func end(_ session: ChatSession, preservingPresentation: Bool = true) {
        if preservingPresentation { rememberRemotePresentation(session) }
        cancelSubmission(session)
        if !preservingPresentation {
            session.invalidateQueuedDestination()
            if let helper = session.helper { withdrawQueued(session, from: helper, closing: false) }
        }
        session.drafts.persist(flush: true)
        session.active = false; session.busy = false; session.subagents = []; session.shells = []; session.relinquish()
        if !preservingPresentation { session.setView(false, reason: "integration-disabled") }
        session.status = "\(session.agentTitle) exited. This transcript is read-only."
        if !preservingPresentation {
            session.focusRequest = System.uuid()
            DispatchQueue.main.async { TerminalRuntime.shared.focusActive() }
        }
    }

    @discardableResult
    func loadEarlier(_ session: ChatSession, preservingBottom: Bool = false) -> Bool {
        guard session.helper != nil else { return false }
        return pageHelper(session, preservingBottom: preservingBottom)
    }

    func apply(_ records: [ChatRecord], to session: ChatSession, earlier: Bool, historical: Bool) {
        var historicalRecords: [ChatRecord] = []
        if historical { historicalRecords.reserveCapacity(records.count) }
        func insert(_ item: ChatItem, from record: ChatRecord) {
            if historical {
                historicalRecords.append(ChatRecord(key: record.key, turnID: record.turnID, date: record.date,
                    action: .item(item), fileOffset: record.fileOffset))
            } else {
                session.insert(item, turnID: record.turnID, at: record.date, fileOffset: record.fileOffset)
            }
        }
        for record in records where session.transcriptIndex.seen.insert(record.key).inserted {
            switch record.action {
            case .started:
                if historical { historicalRecords.append(record) }
                else { _ = session.turn(record.turnID, at: record.date, fileOffset: record.fileOffset) }
                // A later prompt may steer this turn without another start event.
                if !earlier { session.activeTurnID = record.turnID }
                if !earlier && session.promptBoundary?.accepts(record) != false {
                    if session.awaitingPromptAck { session.starting = true }
                    session.awaitingPromptAck = false; session.promptBoundary = nil
                }
            case .ended:
                if record.durableEnd != nil,
                   let index = session.turns.firstIndex(where: { $0.id == record.turnID && $0.ended == record.date }) {
                    session.turns[index].finish(record)
                    continue
                }
                if !earlier { session.starting = false }
                if historical { historicalRecords.append(record) }
                else {
                    let index = session.turn(record.turnID, at: record.date, fileOffset: record.fileOffset)
                    session.noteTurnEnded(record.turnID)
                    session.turns[index].finish(record)
                }
            case .commandOutput(let text):
                // Output from an earlier command cannot answer the pending one.
                if !earlier, session.observedCommand != nil, session.promptBoundary?.accepts(record) == true {
                    let output = session.observedCommand?.output
                    if output?.hasSuffix(text) != true { session.observedCommand?.output = output.map { $0 + "\n" + text } ?? text }
                }
            case .item(let item):
                // A slash command that became a user turn has no separate printed result.
                if !earlier, item.kind == .user, item.text == session.observedCommand?.title {
                    session.observedCommand = nil
                }
                // A retained accepted bubble keeps its own boundary after live
                // delivery state is cleared. Older identical text, including a
                // record in a replaced transcript file, cannot consume it.
                let retainedBoundary = session.optimisticPromptRetained ? session.optimisticPromptBoundary : nil
                let acknowledges = !earlier && (retainedBoundary?.accepts(record)
                    ?? ((session.promptBoundary ?? session.optimisticPromptBoundary)?.accepts(record) == true
                        || (!session.awaitingPromptAck && session.activeTurnID == record.turnID)))
                let confirmsPrompt = acknowledges && session.matchesPrompt(item)
                let inserted = acknowledges ? session.reconcilePrompt(item) : item
                insert(inserted, from: record)
                if !earlier { settle(item, session: session) }
                if confirmsPrompt {
                    // Steering may add a user message to the current turn,
                    // without emitting another turn-start event.
                    session.awaitingPromptAck = false; session.promptBoundary = nil
                }
            }
        }
        if historical { session.mergeHistorical(historicalRecords) }
    }

    /// The transcript shows a message whose delivery was uncertain: the draft that came back, or the row that waited
    /// for the user, goes. Without this the user had to look, and sent it twice when they did not.
    private func settle(_ item: ChatItem, session: ChatSession) {
        if let unsettled = session.unsettled, unsettled.settled(by: item) {
            session.unsettled = nil
            if session.drafts.current.text == unsettled.text,
               ChatAttachment.same(session.drafts.current.attachments, unsettled.attachments) { session.clearDraft() }
            session.submissionFailure = nil
            session.recentlySent.append(unsettled.text)
            session.log(.settled, mode: "prompt")
        } else if let row = session.queuedMessages.first(where: { $0.held && $0.pause == .uncertain && $0.unsettled?.settled(by: item) == true }) {
            if let delivery = row.delivery { session.drafts.finish(delivery, success: true) }
            session.queuedMessages.removeAll { $0.id == row.id }
            session.recentlySent.append(row.text)
            session.log(.settled, mode: "queue")
        }
    }

    func sendFromComposer(_ session: ChatSession) {
        // `/btw` and `/side` are Dispatch's only where the helper lists them; elsewhere they go to the agent as typed.
        if session.draftIsCommand, session.helper != nil, let side = ChatSideMode.parse(session.draft), session.editingQueuedID == nil,
           session.helperCommands.contains("/" + side.mode.rawValue) {
            if !openSideConversation(side.mode, question: side.question, session: session), session.submissionFailure == nil {
                let reason = inputBlockReason(session, immediately: true) ?? "\(session.agentTitle) cannot open one right now."
                session.submissionFailure = "Side conversation not opened: \(reason) Your draft is preserved."
            }
            return
        }
        if session.editingQueuedID != nil { queue(session) }
        else if !session.draftIsCommand && session.queuedMessages.isEmpty && directSubmissionReady(session) { submit(session) }
        else if session.draftIsCommand && ((!session.busy && !session.nativeInputInFlight
                    && !session.waitingForAnswer && !session.loadingHistory)
                    || session.draft.trimmingCharacters(in: .whitespacesAndNewlines) == "/terminal") { submit(session) }
        else { queue(session) }
    }

    /// Return (and Send) steers the draft into the running turn instead of queueing it: Settings chose Steer, the agent
    /// works, and the draft is a message rather than a command or a queued message's edit. ⌥⌘⏎ then queues.
    func returnSteers(_ session: ChatSession) -> Bool {
        sendWhileWorking == .steer && session.busy && session.editingQueuedID == nil && !session.draftIsCommand
    }

    /// The composer's Return (`alternate`: ⌥⌘⏎ or Send with ⌥⌘ held): the draft's usual way, or the other one, steering
    /// (`sendNow`) or queueing as Settings' `sendWhileWorking` and the draft say (`returnSteers`).
    func sendFromComposer(_ session: ChatSession, alternate: Bool) {
        if alternate != returnSteers(session) { sendNow(session) } else { sendFromComposer(session) }
    }

    /// Ready-made messages can answer the agent (`ChatQuickMessageRow`): it has said something and is done, and a message
    /// goes to it at once. The draft is not asked: the row keeps its place while the user types.
    func offersQuickMessages(_ session: ChatSession) -> Bool {
        // The transcript last: read only while the agent is idle, so its records never redraw the composer.
        !quickMessages.isEmpty && session.queuedMessages.isEmpty && session.editingQueuedID == nil
            && directSubmissionReady(session) && !session.agentWorks
            && session.turns.contains { $0.items.contains { $0.kind == .assistant } }
    }

    /// Sends a ready-made message as if it had been typed: a command is one, and a failed send leaves it in the composer.
    func sendQuickMessage(_ message: String, to session: ChatSession) {
        guard offersQuickMessages(session), session.drafts.shape.isEmpty else { return }
        session.draft = message
        sendFromComposer(session, alternate: false)
    }

    /// The one at `index` by its key; false where there is none or it cannot be sent now (a draft, an agent at work).
    func sendQuickMessage(at index: Int, to session: ChatSession) -> Bool {
        guard quickMessages.indices.contains(index), offersQuickMessages(session), session.drafts.shape.isEmpty,
              session.draftUploads.isEmpty else { return false }
        sendQuickMessage(quickMessages[index], to: session)
        return true
    }

    /// Puts a ready-made message in the empty composer, the caret after it.
    func editQuickMessage(_ message: String, in session: ChatSession) {
        guard session.drafts.shape.isEmpty else { return }
        session.drafts.edit(text: message, selection: NSRange(location: message.utf16.count, length: 0))
        session.focusRequest = System.uuid()
    }

    private func directSubmissionReady(_ session: ChatSession) -> Bool {
        session.supportsQueue && inputReady(session)
    }

    func inputReady(_ session: ChatSession, immediately: Bool = false) -> Bool {
        sessions[session.id] === session && enabled
            && !(helperInstalls[session.agentID]?.optional == true && disabledIntegrations.contains(session.agentID))
            && session.active && session.helper != nil
            && (immediately || !session.busy && !session.starting) && !session.awaitingPromptAck && session.sideConversation == nil
            && session.command == nil && !session.nativeInputInFlight
            && !session.waitingForAnswer && !session.loadingHistory
            && !session.inputBlocked && session.submissionID == nil
            && session.modelPicker == nil && !session.approvals.contains(where: \.pending)
    }

    func canReorderQueue(_ session: ChatSession) -> Bool {
        enabled && sessions[session.id] === session && session.active && session.helper != nil
            && session.queuedMessages.count > 1 && session.editingQueuedID == nil && session.queuedSubmissionID == nil
            && !session.queueBusy && session.queuedMessages.allSatisfy { $0.matches(session) && !$0.pending && $0.pause != .uncertain }
            // The agent's own queue reorders only its own entries: none move across rows still held here.
            && (session.queuedMessages.allSatisfy(\.held) || !session.queuedMessages.contains(where: \.held))
    }

    /// Drops move to the target row's position. A drag captures the complete
    /// order so a consumed/replaced entry cannot silently change its destination.
    @discardableResult
    func moveQueued(_ id: UUID, to target: UUID, in session: ChatSession, expectedOrder: [UUID]? = nil) -> Bool {
        guard canReorderQueue(session), id != target,
              expectedOrder == nil || expectedOrder == session.queuedMessages.map(\.id),
              let from = session.queuedMessages.firstIndex(where: { $0.id == id }),
              let to = session.queuedMessages.firstIndex(where: { $0.id == target }) else { return false }
        var reordered = session.queuedMessages
        reordered.insert(reordered.remove(at: from), at: to)
        if reordered.allSatisfy(\.held) {
            session.queuedMessages = reordered
            drainQueue(session)
            return true
        }
        reorderHelperQueue(reordered, session: session)
        return true
    }

    func moveQueued(_ id: UUID, by offset: Int, in session: ChatSession) {
        guard let index = session.queuedMessages.firstIndex(where: { $0.id == id }),
              [-1, 1].contains(offset), session.queuedMessages.indices.contains(index + offset) else { return }
        moveQueued(id, to: session.queuedMessages[index + offset].id, in: session)
    }

    func queue(_ session: ChatSession, drain: Bool = true) {
        let text = session.draft
        let attachments = session.drafts.current.attachments
        guard sessions[session.id] === session, session.supportsQueue, enabled,
              session.active, !session.inputBlocked,
              session.helper != nil,
              !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !attachments.isEmpty else { return }
        session.submissionFailure = nil
        if session.draftIsCommand, !attachments.isEmpty {
            session.submissionFailure = "Commands cannot carry attachments. Remove them to queue this command; your draft is preserved."; return
        }
        if session.draftUploads.contains(where: \.uploading) {
            session.submissionFailure = "Attachments are still uploading. Send again when they are ready."; return
        }
        if session.editingQueuedID != nil, session.editingQueuedDraftID != session.drafts.current.id {
            session.submissionFailure = "Return to the queued message's draft or cancel its edit before sending."; return
        }
        if session.draftIsCommand, text.trimmingCharacters(in: .whitespaces).hasPrefix("!") {
            session.submissionFailure = "Shell commands cannot be queued. Send them when the agent is idle."; return
        }
        // Each limit says what to change; the draft stays either way.
        if text.unicodeScalars.contains(where: { $0.value < 32 && $0 != "\n" && $0 != "\t" }) {
            session.submissionFailure = "The draft contains control characters (a pasted carriage return or escape). Remove them to queue it; your draft is preserved."
            return
        }
        if session.queuedMessages.count >= 50, session.editingQueuedID == nil {
            session.submissionFailure = "The queue holds at most 50 messages. Send or delete one first; your draft is preserved."; return
        }
        if text.utf8.count > 1_048_576 {
            session.submissionFailure = "The draft is larger than 1 MB. Shorten it or attach it as a file; your draft is preserved."; return
        }
        if let id = session.editingQueuedID,
           let message = session.queuedMessages.first(where: { $0.id == id }), !message.held {
            if message.native != nil { updateHelperQueued(message, session: session, text: text, send: false) }
            return
        }
        let isCommand = session.draftIsCommand
        guard let delivery = session.drafts.prepareDelivery(consume: true) else { return }
        if let id = session.editingQueuedID, let index = session.queuedMessages.firstIndex(where: { $0.id == id }) {
            if let previous = session.queuedMessages[index].delivery { session.drafts.forgetDelivery(previous) }
            session.queuedMessages[index].text = text
            session.queuedMessages[index].attachments = attachments
            session.queuedMessages[index].delivery = delivery
            session.queuedMessages[index].isCommand = isCommand
            session.queuedMessages[index].process = session.process
            session.queuedMessages[index].binding = session.binding
            session.queuedMessages[index].host = session.host
            session.queuedMessages[index].conversation = session.sessionID
            session.queuedMessages[index].generation = session.queueGeneration
            session.queuedMessages[index].pause = nil
            session.editingQueuedID = nil; session.editingQueuedDraftID = nil
        } else {
            let message = ChatQueuedMessage(text: text, process: session.process, binding: session.binding, host: session.host, delivery: delivery, isCommand: isCommand, conversation: session.sessionID, generation: session.queueGeneration, attachments: attachments)
            session.queuedMessages.append(message)
            launchFlight(session, text: text, hasAttachments: !attachments.isEmpty, from: .composer, to: .queued(message.id))
        }
        session.selectedQueuedID = nil
        if drain { drainQueue(session) }
    }

    func removeQueued(_ id: UUID, from session: ChatSession) {
        guard session.queuedSubmissionID != id, let message = session.queuedMessages.first(where: { $0.id == id }) else { return }
        // The host's, or on its way there: one change of the host's queue at a time, but never a delete that does nothing.
        if session.queueBusy, !message.held || message.pending { session.removeAfterUpload.insert(id); return }
        guard message.held else { mutateHelperQueue(message, session: session, operation: "remove"); return }
        if session.editingQueuedID == id { cancelQueuedEdit(session) }
        if let delivery = session.queuedMessages.first(where: { $0.id == id })?.delivery {
            session.drafts.forgetDelivery(delivery)
        }
        session.queuedMessages.removeAll { $0.id == id }
        if session.selectedQueuedID == id { session.selectedQueuedID = nil }
        session.queueWaiting = nil
        drainQueue(session)
    }

    /// Every queued message's text, one after another, on the clipboard: what an exited agent never got.
    func copyQueue(_ session: ChatSession) {
        let text = session.queuedMessages.map(\.text).filter { !$0.isEmpty }.joined(separator: "\n\n")
        guard !text.isEmpty else { return }
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
    }

    /// After the agent exited: the queue here is cleared; nothing in it can be sent any more.
    func discardQueue(_ session: ChatSession) {
        guard session.agentExited, !session.active else { return }
        if session.editingQueuedID != nil { cancelQueuedEdit(session) }
        for message in session.queuedMessages { if let delivery = message.delivery { session.drafts.forgetDelivery(delivery) } }
        session.queuedMessages = []
        session.selectedQueuedID = nil; session.queuedSubmissionID = nil
        session.queueWaiting = nil
    }

    func editQueued(_ id: UUID, in session: ChatSession) {
        guard session.drafts.current.isEmpty, session.editingQueuedID == nil, session.queuedSubmissionID != id,
              let message = session.queuedMessages.first(where: { $0.id == id }),
              !session.queueBusy, !message.pending, message.editable,
              // An edit would send the text without its attachments, and an upload must not land in the edit's draft.
              message.attachments.isEmpty, session.draftUploads.isEmpty else { return }
        session.drafts.restore(message.delivery?.draft ?? ChatDraft(text: message.text, multiline: message.text.contains("\n")))
        session.editingQueuedID = id; session.selectedQueuedID = nil
        session.editingQueuedDraftID = session.drafts.current.id
        session.focusRequest = System.uuid()
    }

    func cancelQueuedEdit(_ session: ChatSession) {
        guard session.editingQueuedID != nil else { return }
        if session.drafts.current.id == session.editingQueuedDraftID { session.clearDraft() }
        session.editingQueuedID = nil; session.editingQueuedDraftID = nil; session.selectedQueuedID = nil
        session.focusRequest = System.uuid()
    }

    func resumeQueue(_ session: ChatSession) {
        guard sessions[session.id] === session else { return }
        if let first = session.queuedMessages.first, !first.held {
            if first.native != nil { mutateHelperQueue(first, session: session, operation: "start") }
            return
        }
        for index in session.queuedMessages.indices where session.queuedMessages[index].pause == .stopped {
            session.queuedMessages[index].pause = nil
        }
        drainQueue(session)
    }

    func sendNow(_ session: ChatSession, queuedID: UUID? = nil) {
        if session.editingQueuedID != nil, queuedID == nil {
            if let message = session.queuedMessages.first(where: { $0.id == session.editingQueuedID }), !message.held {
                if message.native != nil { updateHelperQueued(message, session: session, text: session.draft, send: true) }
                return
            }
            let id = session.editingQueuedID
            queue(session, drain: false)
            guard session.editingQueuedID == nil, let id else { return }
            sendNow(session, queuedID: id)
        } else if let queuedID {
            // The host is taking this row: send it from there once it holds it.
            if let message = session.queuedMessages.first(where: { $0.id == queuedID }), message.held, message.pending,
               message.pause == nil, session.editingQueuedID != queuedID {
                session.sendAfterUpload = queuedID
                return
            }
            guard let message = session.queuedMessages.first(where: { $0.id == queuedID }),
                  message.matches(session), message.pause == nil, !message.pending,
                  session.editingQueuedID != queuedID else { return }
            if message.native != nil { mutateHelperQueue(message, session: session, operation: "send"); return }
            submit(session, queued: message, immediately: true)
        } else { submit(session, queued: nil, immediately: true) }
    }

    func drainQueue(_ session: ChatSession) {
        guard session.helper != nil else { return }
        // Rows queued before initial binding adopt that verified owner once, while their destination matches.
        for index in session.queuedMessages.indices
        where session.queuedMessages[index].held && session.queuedMessages[index].binding == nil
            && session.queuedMessages[index].matches(session) {
            session.queuedMessages[index].binding = session.binding
        }
        // Pending messages stay here until checked submission. A changed destination needs review.
        for index in session.queuedMessages.indices
        where session.queuedMessages[index].held && session.queuedMessages[index].pause == nil && !session.queuedMessages[index].matches(session) {
            session.queuedMessages[index].pause = .destinationChanged
        }
        if !session.queueBusy, session.active, let id = session.removeAfterUpload.popFirst() {
            // This runs again once it is gone.
            if session.queuedMessages.contains(where: { $0.id == id }) { removeQueued(id, from: session) } else { drainQueue(session) }
            return
        }
        // Until the helper has bound the agent, held rows stay here and wait for it.
        // Runs with every chat.state: an unchanged wait writes nothing (the queue view reads it).
        // A row the agent refused as not ready waits out its retry (the refusal's own wait says so meanwhile).
        if let retry = session.queueRetryAt {
            if ContinuousClock.now < retry { return }
            session.queueRetryAt = nil
        }
        let waiting = session.binding == nil && session.queuedMessages.contains(where: \.held)
            ? "Waiting for the terminal to be ready…" : nil
        if session.queueWaiting != waiting { session.queueWaiting = waiting }
        // The host keeps what it accepted and sends it even after this Mac disconnects.
        if uploadHeldQueue(session) { return }
        if let row = session.queuedMessages.first, row.held, sendsQueued(row, in: session), row.pause == nil, !row.pending, row.matches(session),
           session.showChat, session.editingQueuedID == nil, !session.queueBusy,
           session.binding != nil, inputReady(session) {
            submit(session, queued: row)
        }
    }

    func submit(_ session: ChatSession) { submit(session, queued: nil) }

    private func submit(_ session: ChatSession, queued: ChatQueuedMessage?, immediately: Bool = false) {
        guard session.helper != nil else {
            // No helper chat verified this terminal's agent: nothing is sent, and the user is told so.
            if queued == nil, !session.drafts.current.isEmpty {
                session.submissionFailure = "Cannot safely send to \(session.agentTitle). Open the terminal to continue; your draft is preserved."
            }
            return
        }
        submitHelper(session, queued: queued, immediately: immediately)
    }

    /// A chat that cannot be trusted with input: the draft stays (flushed), approvals return to the
    /// terminal, input is blocked until the chat opens again.
    func suspendDiscovery(_ session: ChatSession, status: String) {
        if !session.discoveryBlocked {
            session.discoveryBlocked = true
            cancelSubmission(session)
            session.relinquish()
            session.drafts.persist(flush: true)
        }
        session.status = status
    }

    private func cancelSubmission(_ session: ChatSession) {
        operations.cancel(for: session.id)
        session.sideConversation?.close(); session.sideConversation = nil
        session.interruptionID = nil
        session.submissionFailure = nil
        session.command = nil
        // Cut off while a message was on its way: the transcript may still show that it arrived.
        let sending = session.submissionID != nil && session.optimisticPrompt != nil && !session.optimisticPromptDelivered
        if sending, session.queuedSubmissionID == nil { session.unsettled = session.settling }
        session.failOptimisticPrompt(restoreDraft: session.queuedSubmissionID == nil)
        if let id = session.queuedSubmissionID {
            session.pauseQueued(id, reason: .uncertain)
            if sending, let index = session.queuedMessages.firstIndex(where: { $0.id == id }) {
                session.queuedMessages[index].unsettled = session.settling
            }
        }
        if sending { session.log(.uncertain, code: "cut_off", mode: session.queuedSubmissionID == nil ? "prompt" : "queue") }
        session.settling = nil
        session.queuedSubmissionID = nil
        session.modelPicker?.abandon(); session.modelPicker = nil
        session.submissionID = nil
        session.promptBoundary = nil; session.awaitingPromptAck = false; session.observedCommand = nil
    }

    func canInterrupt(_ session: ChatSession) -> Bool {
        enabled && session.helper != nil && session.active && session.showChat && session.busy && !session.inputBlocked
            && session.submissionID == nil && session.interruptionID == nil
            && !session.awaitingPromptAck && !session.loadingHistory && session.command == nil
            && !session.nativeInputInFlight
            && session.modelPicker == nil && !session.approvals.contains(where: \.pending)
    }

    @discardableResult
    func interrupt(_ session: ChatSession) -> Bool {
        guard session.helper != nil else { return false }
        session.stopArmedAt = nil
        return interruptHelper(session)
    }

    /// Esc in the composer (`time`: the key event's timestamp). The first press only
    /// arms the stop, which the composer shows, and a second within `ChatEscapeStop.window` stops; false when nothing
    /// can be stopped (Esc then goes on as usual).
    func escapeStop(_ session: ChatSession, at time: TimeInterval) -> Bool {
        guard canInterrupt(session) else { session.stopArmedAt = nil; return false }
        if let armed = session.stopArmedAt, time >= armed, time - armed <= ChatEscapeStop.window { return interrupt(session) }
        session.stopArmedAt = time
        DispatchQueue.main.asyncAfter(deadline: .now() + ChatEscapeStop.window) { [weak session] in
            if session?.stopArmedAt == time { session?.stopArmedAt = nil }
        }
        return true
    }

    func canPickModel(_ session: ChatSession) -> Bool {
        session.helper != nil && session.active && !session.busy && !session.loadingHistory && !session.inputBlocked
            && session.submissionID == nil && !session.approvals.contains(where: \.pending)
    }

    func openModelPicker(_ session: ChatSession, column: ChatModelPicker.Column, cycle: Bool = false) {
        guard session.helper != nil else { return }
        modelHelper(session, column: column, cycle: cycle)
    }

    func closeModelPicker(_ session: ChatSession) { session.modelPicker?.close() }

    /// An agent's menu belongs to its version on its host, not to one chat: a new chat, or one after /clear, reuses
    /// the list instead of walking the agent's whole menu again (Claude 2.1.302 lists 13 models, one row per key).
    /// Applying a choice still goes through the verified live menu, and any failure drops the list
    /// (ChatModelPicker.run). Before the agent reports its version and model the chat keeps its own list: a picker
    /// opened on the title stand-in ("Claude Code") would teach a shared list that it names the current row.
    func modelChoices(for session: ChatSession) -> ChatModelChoicesCache {
        guard let version = session.version, session.reportsModel else {
            session.modelChoices.prepare(for: session)
            return session.modelChoices
        }
        let key = [session.agentID, session.host ?? "", version].joined(separator: "\u{1F}")
        if let cache = sharedModelChoices[key] { return cache }
        let cache = ChatModelChoicesCache()
        sharedModelChoices[key] = cache
        return cache
    }
}

/// Why an action the composer offers cannot run now, in words the composer shows (a refused send's failure line, a
/// disabled control's help); nil when it can.
extension ChatCoordinator {
    /// Why `inputReady` refuses input: checked in the order a user can act on (what they must answer or close first).
    func inputBlockReason(_ session: ChatSession, immediately: Bool = false) -> String? {
        guard !inputReady(session, immediately: immediately) else { return nil }
        let agent = session.agentTitle
        if !enabled { return "Chat mode is off in Settings › Features." }
        if helperInstalls[session.agentID]?.optional == true && disabledIntegrations.contains(session.agentID) {
            return "\(agent) integration is disabled."
        }
        if !session.active || session.helper == nil { return "\(agent) is not running in this tab." }
        if session.approvals.contains(where: { $0.pending && $0.questions == nil }) { return "Answer the permission request first." }
        if session.waitingForAnswer { return "Answer \(agent)'s question first." }
        if session.modelPicker != nil { return "Close the model picker first." }
        if session.sideConversation != nil { return "Close the side conversation first." }
        if session.loadingHistory { return "The conversation is still loading." }
        if session.command != nil {
            return "Finish the running command first."
        }
        if session.awaitingPromptAck || session.submissionID != nil || session.nativeInputInFlight {
            return "\(agent) has not taken the last message yet."
        }
        if session.inputBlocked { return "Sending is paused for this chat." }
        if !immediately && (session.busy || session.starting) { return "\(agent) is working." }
        return "\(agent) cannot safely take input right now."
    }

    /// Why Stop (and Esc twice) cannot stop the agent while it works; nil when it can or nothing works.
    func interruptBlockReason(_ session: ChatSession) -> String? {
        guard session.busy, !canInterrupt(session) else { return nil }
        if session.interruptionID != nil { return "Stopping…" }
        if session.approvals.contains(where: \.pending) { return "Answer or deny the request first: Stop waits for it" }
        if session.modelPicker != nil { return "Close the model picker to stop" }
        if session.loadingHistory { return "Stop is available once the conversation loads" }
        if session.awaitingPromptAck || session.submissionID != nil || session.nativeInputInFlight {
            return "Stop is available once \(session.agentTitle) takes the message"
        }
        if session.command != nil { return "Finish the running command to stop" }
        return "Stop is unavailable right now"
    }

    /// Why the model and effort cannot be chosen now; nil when they can.
    func modelPickBlockReason(_ session: ChatSession) -> String? {
        guard !canPickModel(session) else { return nil }
        if session.busy { return "Change the model when \(session.agentTitle) is idle" }
        if session.approvals.contains(where: \.pending) { return "Answer the request first, then change the model" }
        if session.loadingHistory { return "Change the model once the conversation loads" }
        if !session.active || session.helper == nil { return "\(session.agentTitle) is not running in this tab" }
        return "The model cannot be changed right now"
    }

    /// The permission request ⇧⌘⏎ (Allow Once) and ⇧⌘⌫ (Deny) answer: an open side conversation's, else the newest
    /// pending card's in the transcript. Questions are answered in their form.
    func keyedApproval(_ session: ChatSession) -> PendingApproval? {
        guard session.sideConversation?.permission == nil else { return nil }
        return session.approvals.last { $0.pending && $0.questions == nil }
    }

    func canAnswerPermission(_ session: ChatSession) -> Bool {
        session.showChat && (session.sideConversation?.permission != nil || keyedApproval(session) != nil)
    }

    /// Allow once or deny the request `keyedApproval` names (or the side sheet's); false when there is none.
    @discardableResult
    func answerPermission(_ session: ChatSession, allow: Bool) -> Bool {
        guard session.showChat else { return false }
        if let side = session.sideConversation, let shown = side.permission {
            side.resolvePermission(allow, shown: shown.id); return true
        }
        guard let approval = keyedApproval(session) else { return false }
        approval.resolve(allow ? .allow : .deny)
        return true
    }
}

/// What VoiceOver says when a chat changes without the user's focus moving there: a reply finished, a permission
/// request or a question arrived. Only for a chat on screen; the composer keeps its focus.
@MainActor
enum ChatAnnouncement {
    /// Tests read what would be said, VoiceOver or not.
    static var observer: ((String) -> Void)?

    static func post(_ text: String, for session: ChatSession) {
        guard session.showChat, TerminalRuntime.shared.workspace?.isSurfacePresented(session.id) != false else { return }
        observer?(text)
        guard NSWorkspace.shared.isVoiceOverEnabled, let window = NSApp.mainWindow ?? NSApp.keyWindow else { return }
        NSAccessibility.post(element: window, notification: .announcementRequested, userInfo: [
            .announcement: text, .priority: NSAccessibilityPriorityLevel.high.rawValue,
        ])
    }
}
