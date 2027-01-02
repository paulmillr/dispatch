import DispatchCore
import DispatchLink
import DispatchWire
import Foundation
import os
import SwiftUI

/// User actions and UI state on the common chat interface.
extension ChatCoordinator {
    /// The agent in a tab's terminal changed (its owning helper resolved the tab).
    func helperChanged(_ tab: UUID) {
        connectHelper(session(for: tab), refresh: true)
    }

    /// Ends chats on a helper's terminal, or on every terminal when that helper is gone.
    /// The agent behind these chats is gone for the app. `disabled`: the user turned the
    /// integration off, so queued rows keep waiting for a destination the user picks again.
    @discardableResult
    func helperExited(_ endpoint: HelperWorkspace.Endpoint, terminal: UInt64? = nil, status: String? = nil, disabled: Bool = false) -> Task<Void, Never> {
        var pending: [Task<Void, Never>] = []
        installationFailures = installationFailures.filter {
            $0.key.endpoint != endpoint || (terminal != nil && $0.key.terminal != terminal)
        }
        for session in sessions.values
        where session.helper.map({ $0.endpoint == endpoint && (terminal == nil || $0.route.terminal == terminal) }) == true {
            if let helper = session.helper { pending += operations.cancel(owner: helper) }
            if session.exitRequested, !disabled {
                session.exitRequested = false
                if !filesShowing(session) { setChatVisible(false, session: session, reason: "exit") }
            }
            rememberRemotePresentation(session)
            // An explicit exit can retire the subscription before its checked Return
            // reply arrives. Let that delivery verdict settle the draft and presentation.
            if disabled || !["/exit", "/quit"].contains(session.command?.text ?? "") {
                session.helperTask?.cancel()
            }
            session.active = false
            session.busy = false; session.subagents = []; session.shells = []
            session.relinquish()
            // Disconnects and withdrawn integrations name their cause; a bare exit is the agent's own.
            if status == nil, !disabled, !session.agentExited { session.agentExited = true }
            session.status = status ?? "\(session.agentTitle) exited. This transcript is read-only."
            if disabled {
                let helper = session.helper
                session.helper = nil
                suspendDiscovery(session, status: session.status!)
                session.invalidateQueuedDestination()
                if let helper { pending += [withdrawQueued(session, from: helper, closing: true)].compactMap { $0 } }
            }
        }
        return Task { for task in pending { await task.value } }
    }

    func connectHelper(_ session: ChatSession, refresh: Bool = false) {
        guard let space = TerminalRuntime.shared.workspace?.space(containingTab: session.id),
              let tab = space.tabs.first(where: { $0.id == session.id }) else {
            // No terminal: an archived conversation reads its transcript through the harness,
            // independent of the chat switch like the old transcript reader.
            guard session.helper == nil, let path = session.transcriptPath, let id = session.sessionID else { return }
            attach(HelperChat(archive: .init(key: session.agentID, path: path, session: id)), to: session)
            return
        }
        guard enabled else { return }
        // A live SSH origin stays remote when its helper or Chat permission is withdrawn.
        // Falling back to its local launcher would replace the retained conversation's status.
        if let connection = TerminalRuntime.shared.ssh.connectionForOrigin(tab.id),
           !TerminalRuntime.shared.ssh.helperConnections(granting: .chat).contains(connection) { return }
        // An SSH tab with a remote helper chats with the agents on that server.
        let remote = TerminalRuntime.shared.ssh.helper(for: tab.id)
        guard let terminal = remote?.terminal ?? tab.terminal else { return }
        // Else the helper that runs the tab's terminal (a remote backend's space, or this Mac).
        let endpoint: HelperWorkspace.Endpoint = (remote?.connection ?? space.remote).map { .remote($0) } ?? .local
        if let connection = endpoint.connection,
           !TerminalRuntime.shared.ssh.helperConnections(granting: .chat).contains(connection) { return }
        session.host = endpoint.connection.flatMap { TerminalRuntime.shared.ssh.links[$0]?.greeting.host }
        loadLaunches()
        if let helper = session.helper, helper.route.terminal == terminal, helper.endpoint == endpoint {
            if refresh {
                // A chat closed or replaced before this task runs (its permission withdrawn) is not reopened.
                operations.run(for: session.id, owner: helper) { [weak session, weak helper] in
                    guard let helper, session?.helper === helper, !Task.isCancelled else { return }
                    do { try await helper.open(refresh: true) } catch { if !Task.isCancelled { helper.failed?(error) } }
                }
            }
            return
        }
        attach(HelperChat(terminal: terminal, endpoint: endpoint), to: session)
    }

    private func attach(_ helper: HelperChat, to session: ChatSession) {
        session.helper?.close()
        session.helperTask?.cancel()
        session.helper = helper
        helper.operations = operations
        session.loadingHistory = session.turns.isEmpty
        session.openedAt = .now
        if helper.transcript == nil { session.log(.opening) }
        watch(session)
        helper.receive = { [weak self, weak session, weak helper] event in
            guard let self, let session, let helper, session.helper === helper,
                self.sessions[session.id] === session else { return }
            self.receiveHelper(event, session: session)
        }
        helper.listingChanged = { [weak self, weak session, weak helper] in
            guard let self, let session, let helper, session.helper === helper else { return }
            self.watch(session)
        }
        helper.failed = { [weak self, weak session, weak helper] error in
            guard let self, let session, let helper, session.helper === helper else { return }
            let code = ChatLog.reason(error)
            // An ordinary terminal has no agent: not a chat that failed.
            if helper.transcript == nil, code != "unavailable" || session.binding != nil {
                session.log(code == "lost" ? .linkLost : .openFailed, code: code, since: session.openedAt)
            }
            session.loadingHistory = false
            defer { self.watch(session) }
            // The conversation ended while its terminal lives (core f2befec1): as an agent exit.
            // A reopen after that exit finds the terminal retired ("expired").
            if ["agent_exited", "expired"].contains((error as? HelperFailure)?.code) {
                self.helperExited(helper.endpoint, terminal: helper.route.terminal)
                return
            }
            // The connection ended: its owner reports that and reconnects (SSHCoordinator.helperDisconnected, a
            // restarted local helper), and the reconnect reopens this chat (helperChanged).
            if error as? LinkError == .lost { return }
            session.active = false
            // No harness bound is an ordinary terminal. Anything else (connection lost, a refused open) blocks
            // the chat: draft kept and flushed, approvals released, no input.
            if (error as? HelperFailure)?.code == "unavailable" { session.status = error.localizedDescription }
            else {
                self.suspendDiscovery(session, status: error.localizedDescription)
                self.reopen(session, helper, after: error)
            }
        }
        operations.run(for: session.id, owner: helper) { [weak session, weak helper] in
            guard let helper, session?.helper === helper, !Task.isCancelled else { return }
            do { try await helper.open() } catch { if !Task.isCancelled { helper.failed?(error) } }
        }
    }

    /// A chat whose opening failed for a reason that can pass opens again by itself, less often each time
    /// (`ChatRetry.opening`): it stayed closed until something else changed its tab.
    private func reopen(_ session: ChatSession, _ helper: HelperChat, after error: any Error) {
        guard ChatRecovery.enabled, helper.transcript == nil,
              ChatRetry.reopens(code: (error as? HelperFailure)?.code), let delay = session.reopening.next() else { return }
        Task { @MainActor [weak self, weak session, weak helper] in
            try? await Task.sleep(for: .seconds(delay))
            guard let self, let session, let helper, self.sessions[session.id] === session, session.helper === helper,
                  session.discoveryBlocked else { return }
            session.log(.stuck, code: "open_failed", mode: "opening", attempt: session.reopening.attempts)
            self.attach(HelperChat(terminal: helper.route.terminal, endpoint: helper.endpoint), to: session)
        }
    }

    /// What this chat should leave by itself, as it is now. Cheap: called with every event.
    func watch(_ session: ChatSession) {
        guard ChatRecovery.enabled else { return }
        if session.watchdog.stalled == nil {
            session.watchdog.limits = ChatRecovery.limits
            session.watchdog.stalled = { [weak self, weak session] stall, seconds, time in
                guard let self, let session, self.sessions[session.id] === session else { return }
                self.recover(session, from: stall, seconds: seconds, attempt: time)
            }
        }
        let live = session.helper != nil && session.helper?.transcript == nil && !session.agentExited
        // A terminal without an agent has no chat to open: it waits for one, however long that takes.
        session.watchdog.watch(.opening, live && session.loadingHistory && !session.discoveryBlocked
            && session.helper?.unlisted != true)
        session.watchdog.watch(.acknowledgement, live && session.active && session.awaitingPromptAck && session.submissionID == nil)
        // Only while someone looks: a hidden chat asks once it shows (its state still comes meanwhile).
        session.watchdog.watch(.working, live && session.active && session.busy && session.showChat && session.isPresented)
    }

    /// A state lasted too long. The helper is asked again and its answer decides; nothing is sent to the agent.
    private func recover(_ session: ChatSession, from stall: ChatStall, seconds: Double, attempt: Int) {
        guard let helper = session.helper else { return }
        session.log(.stuck, mode: stall.rawValue, seconds: seconds, attempt: attempt)
        // The connection is its owner's to bring back.
        guard ChatLink.route(helper.endpoint) != nil else { return }
        if stall == .opening {
            attach(HelperChat(terminal: helper.route.terminal, endpoint: helper.endpoint), to: session)
            return
        }
        let revision = session.revision
        operations.run(for: session.id, owner: helper) { [weak self, weak session] in
            guard let self, let session else { return }
            guard let observed = try? await helper.linked().refresh(session: helper.route.session), session.helper === helper,
                  session.active, observed.binding.session == (session.sessionID ?? "") else { return }
            self.receiveHelper(.state(observed.state), session: session)
            if stall == .working, !session.busy { session.log(.recovered, mode: stall.rawValue, attempt: attempt) }
            // Written, and the agent neither works nor shows it: Chat takes input again. A message still in the agent's
            // prompt is named by the next send, which never types after it.
            guard stall == .acknowledgement, session.awaitingPromptAck, session.submissionID == nil, !observed.state.busy,
                  !session.waitingForAnswer, session.revision == revision else { return }
            session.awaitingPromptAck = false
            session.promptBoundary = nil
            session.observedCommand = nil
            session.log(.recovered, mode: stall.rawValue, attempt: attempt)
            if session.optimisticPrompt != nil {
                session.submissionFailure = "\(session.agentTitle) has not started on your last message. If it does not appear, check Terminal."
            }
            self.watch(session)
            self.drainQueue(session)
        }
    }

    /// Internal (not private): unit tests feed helper events through the same path.
    func receiveHelper(_ event: HelperChat.Event, session: ChatSession) {
        session.watchdog.heard(.working)
        session.watchdog.heard(.opening)
        defer { watch(session) }
        switch event {
        case .history(let page):
            if let opened = session.openedAt, session.helper?.transcript == nil {
                session.openedAt = nil
                session.reopening = .opening
                session.agentID = page.key
                session.log(.opened, since: opened)
            }
            session.discoveryBlocked = false
            // A provisional binding ("") names no conversation yet; its first conversation is not a change.
            let conversation = page.session.isEmpty ? nil : page.session
            let sameProcess = session.agentID == page.key && session.binding?.pid != nil
                && session.binding?.pid == page.binding.pid && session.binding?.start == page.binding.start
            // The same process losing its transcript is no new conversation: Codex closes its rollout before
            // printing its exit hint, and rediscovery on that output reports it provisional. Keep the transcript
            // and draft for its exit; a conversation it names next is the change.
            if conversation == nil, session.sessionID != nil, sameProcess { return }
            let shown = session.sessionID
            if let previous = shown, previous != conversation {
                // The same conversation under a new id (Claude continuing in a new file, a Codex resume) shares its
                // records with the shown turns: they stay and merge, rather than clearing and refilling the transcript.
                let continued = ChatTranscript.shares(page.records, with: session.turns)
                ChatSession.viewLog.info("Chat conversation changed: pid=\(session.binding?.pid.map(String.init) ?? "none", privacy: .public)->\(page.binding.pid.map(String.init) ?? "none", privacy: .public) sameProcess=\(sameProcess) continued=\(continued) records=\(page.records.count) pending=\(page.history_pending) surface=\(session.id.uuidString, privacy: .public)")
                rememberRemotePresentation(session)
                session.helperTask?.cancel()
                let result = session.command?.command?.replacementResult
                session.resetConversation(keepingConfiguration: sameProcess, keepingTranscript: continued)
                session.commandResult = result
            }
            session.sessionID = conversation
            session.agentID = page.key
            session.helperTitle = page.label
            session.helperCommands = page.commands
            session.helperNativeQueue = page.native_queue
            session.transcriptPath = page.binding.transcript
            // AgentProcess names a process on this Mac; a remote agent's identity stays in its binding.
            let agent = page.binding.pid != nil && (session.binding?.pid, session.binding?.start) != (page.binding.pid, page.binding.start)
            if agent { session.exitRequested = false }
            session.binding = page.binding
            if agent, let helper = session.helper { installHelperIntegration(page.key, endpoint: helper.endpoint, terminal: helper.route.terminal) }
            restoreRemotePresentation(session)
            session.process = session.helper?.endpoint == .local ? page.binding.process : nil
            // A verified process before its first conversation has no history to wait for. A chat already showing this
            // conversation (reopened as its binding changed: its transcript appeared) is not loading: what the reopen
            // reads merges by record, and blocking it meanwhile blocked the picker and the composer after a turn.
            session.loadingHistory = page.history_pending && conversation != nil && (shown != conversation || session.turns.isEmpty)
            session.transcriptAvailable = !page.history_pending
            session.helperEarlier = page.earlier
            session.hasEarlier = page.earlier != nil
            session.status = page.state_error?.localizedDescription
            if let error = page.state_error, error.code == "setup" {
                session.active = false
                var status = error.localizedDescription
                if let endpoint = session.helper?.endpoint, !permits(page.key, on: endpoint) {
                    status = "\(session.agentTitle) Chat hooks are not enabled for this SSH configuration."
                }
                suspendDiscovery(session, status: status)
            }
            receiveHelper(page.records, session: session, historical: true)
            if let state = page.state { receiveHelper(.state(state), session: session) }
            refreshHelperQueue(session)
        case .records(let records):
            receiveHelper(records, session: session, historical: false)
            // Completion can follow idle; a start acknowledgement still has the preceding idle state.
            if let turn = session.activeTurnID, records.contains(where: { $0.kind == "turn_ended" && $0.turn == turn }) {
                drainQueue(session)
            }
        case .replacement(let page):
            if !mergeReplacement(page, session: session) {
                ChatSession.viewLog.info("Chat transcript replaced: records=\(page.records.count) rows=\(session.visibleTranscriptRows.count) surface=\(session.id.uuidString, privacy: .public)")
                session.clearBranchHistory()
                receiveHelper(.page(page), session: session)
            }
        case .page(let page):
            session.loadingHistory = page.snapshot?.awaiting_creation == true && session.turns.isEmpty
            session.transcriptAvailable = !session.loadingHistory
            // A page's title is the transcript's; the live name stays session.title (legacy split).
            if let title = page.state?.title { session.transcriptTitle = title }
            session.status = session.loadingHistory ? "Waiting for transcript metadata." : nil
            // An opened transcript's model and effort (earlier pages come through pageHelper, never here).
            if let model = page.state?.model {
                session.applyConfiguration(model: model, effort: page.state?.effort)
            }
            receiveHelper(page.records, session: session, historical: true)
            session.helperEarlier = page.earlier
            session.hasEarlier = page.earlier != nil
        case .archive(let page):
            if session.loadingHistory || page.snapshot?.initial != false {
                if !session.turns.isEmpty { session.resetConversation() }
                receiveHelper(.page(page), session: session)
            } else {
                receiveHelper(page.records, session: session, historical: false)
                if let title = page.state?.title { session.transcriptTitle = title }
                if let model = page.state?.model {
                    session.applyConfiguration(model: model, effort: page.state?.effort)
                }
            }
        case .queue(let items, let error):
            receiveHelperQueue(items, session: session)
            session.queueError = error?.message
        case .state(let state):
            guard !(helperInstalls[session.agentID]?.optional == true && disabledIntegrations.contains(session.agentID)) else {
                session.active = false; session.busy = false
                return
            }
            // The helper sends its state with every transcript read: write only what differs, so an unchanged
            // field invalidates no view (Observation reports every write, equal or not).
            if !session.active { session.active = true }
            if session.agentExited { session.agentExited = false }
            if let version = state.version, session.version != version { session.version = version }
            // A native dialog owns the terminal (e.g. Claude's startup review of changed hooks, which
            // runs after the session registers): Chat opens once it closes. Antigravity has no conversation before its
            // first message (its binding is provisional): its verified process opens Chat once its prompt shows, and
            // its own first screens (trust this folder, sign in) stay in Terminal as that dialog ("startup").
            if session.sessionID != nil || session.agentID == "agy", state.dialog == nil, !session.manualViewChoice,
               !session.exitRequested, !session.showChat,
               agentStart == .chat, !filesShowing(session) {
                setChatVisible(true, session: session)
                adoptTerminalTypeahead(session)
            }
            // Before busy, so a turn ending while its agents run keeps one working clock.
            let subagents = ChatSubagent.merge(state.agents ?? [], previous: session.subagents)
            if session.subagents != subagents { session.subagents = subagents }
            let shells = ChatShell.merge(state.shells ?? [], previous: session.shells)
            if session.shells != shells { session.shells = shells }
            let busy = state.busy && !(session.agentID == "claude" && session.modelPicker != nil && state.activity == "waiting")
            if session.busy != busy {
                if session.busy, !busy {
                    ChatAnnouncement.post("\(session.agentTitle) finished", for: session)
                    // Unseen, the finished turn keeps its mark through a queued message that starts the next one.
                    if !session.latestOutputIsVisible { session.finishedUnseen = true }
                }
                session.busy = busy
                session.log(busy ? .busy : .idle)
            }
            if session.starting { session.starting = false }
            if session.nativeActivity != state.activity { session.nativeActivity = state.activity }
            if !state.busy, state.dialog == nil, session.retiredInteraction { session.retiredInteraction = false }
            if let model = state.model {
                session.applyConfiguration(model: model, effort: state.effort)
            }
            if let usage = state.usage {
                let usage = ChatUsage(usage)
                if session.usage != usage { session.usage = usage }
            }
            let attention = session.modelPicker == nil ? state.attention : nil
            if session.agentAttention != attention {
                // The agent no longer asks for the terminal (its menu closed): neither does the banner it raised.
                if attention == nil, let previous = session.agentAttention, session.terminalAttention == previous {
                    session.terminalAttention = nil
                }
                session.agentAttention = attention
            }
            if let attention = state.attention, session.modelPicker == nil {
                requireTerminalAttention(session, status: attention)
                // A command Chat just typed opened the agent's own menu: it is answered in Terminal.
                if let typed = session.typedCommandAt, ContinuousClock.now - typed < .seconds(5) {
                    session.typedCommandAt = nil
                    showTerminal(session)
                }
            }
            // State.goal: the harness's goal object (codex native.rs goal); nil means no goal.
            let goal = state.goal.map(ChatGoal.init)
            if goal != session.goal {
                session.goal = goal; session.goalUpdatedAt = .now; session.goalRevision += 1
                if session.commandResult?.title == "Goal" { session.commandResult?.text = goal?.summary ?? "Goal cleared." }
            }
            if let title = state.title, session.title != title { session.title = title }
            if session.threadName != state.title { session.threadName = state.title }
            if session.serviceTier != state.service_tier { session.serviceTier = state.service_tier }
            if session.collaborationMode != state.mode {
                session.collaborationMode = state.mode
                session.settingsRevision += 1
            }
            let compacting = "\(session.agentTitle) is compacting the conversation…"
            if state.compacting { session.status = compacting } else if session.status == compacting { session.status = nil }
            drainQueue(session)
        case .interaction(let interaction):
            receiveHelper(interaction, session: session)
        case .exit:
            session.log(.exited)
            if let helper = session.helper { helperExited(helper.endpoint, terminal: helper.route.terminal) }
        }
    }

    /// How long a launch line keeps the terminal covered waiting for Chat; then the terminal shows, as it would have.
    static let launchCoverLimit: Duration = .seconds(3)

    /// Return in a tab's terminal with `line` typed: a line that starts an agent Chat follows covers the terminal until
    /// Chat opens, so the agent's first second of terminal output never flashes before it. Only where discovery would
    /// open Chat by itself: never over files, an agent already attached, or a tab the user put on its terminal.
    func terminalSubmitted(_ line: String, tab: UUID) {
        guard enabled, agentStart == .chat, let session = sessions[tab], !session.showChat, !session.active, !session.manualViewChoice,
              !session.exitRequested, !filesShowing(session), session.launchingAgent == nil,
              let agent = Self.launchedAgent(line, programs: launchPrograms) else { return }
        let cover = System.uuid()
        session.launchingAgent = agent
        session.launchCover = cover
        Task { @MainActor [weak session] in
            try? await Task.sleep(for: Self.launchCoverLimit)
            guard let session, session.launchCover == cover else { return }
            session.launchCover = nil
            session.launchingAgent = nil
        }
    }

    /// The commands that start each agent Chat is on for, to their launch keys: the helper's list once loaded, else
    /// the two it ships.
    private var launchPrograms: [String: String] {
        let disabled = disabledIntegrations
        let listed = (helperLaunches ?? []).filter { !disabled.contains($0.key) }
            .map { (($0.program ?? $0.key).split(separator: " ").first.map(String.init) ?? $0.key, $0.key) }
        let known = listed.isEmpty && helperLaunches?.isEmpty != false
            ? [("claude", "claude"), ("codex", "codex")].filter { !disabled.contains($0.1) } : listed
        return Dictionary(known, uniquingKeysWith: { first, _ in first })
    }

    /// The agent's name for the launch cover, as Settings lists it.
    func launchTitle(_ key: String) -> String {
        helperLaunches?.first { $0.key == key }?.label ?? key.prefix(1).uppercased() + key.dropFirst()
    }

    /// Subcommands that run and exit rather than open the agent's conversation (synced with `helper/bin/src/launch.rs`
    /// and `helper/bin/src/launch/codex.rs`).
    nonisolated private static let exitingSubcommands: [String: Set<String>] = [
        "agy": ["acp", "agent", "agents", "changelog", "conversations", "help", "install", "login", "logout", "mcp",
                "mic-serve", "models", "plugin", "plugins", "remote-control", "update", "usage", "version"],
        "claude": ["agents", "attach", "auth", "doctor", "gateway", "import", "install", "kill", "logs", "mcp",
                   "plugin", "plugins", "project", "respawn", "rm", "setup-token", "stop", "ultrareview", "update",
                   "upgrade"],
        "codex": ["a", "agents", "app", "app-server", "apply", "archive", "cloud", "completion", "debug", "delete",
                  "doctor", "e", "exec", "exec-server", "features", "help", "login", "logout", "mcp", "mcp-server",
                  "migrate-rollouts", "plugin", "queue", "remote-control", "review", "sandbox", "unarchive", "update"],
        "grok": ["agent", "clone", "completions", "disk-usage", "doctor", "du", "export", "help", "inspect", "leader", "login",
                 "logout", "mcp", "memory", "models", "plugin", "sessions", "setup", "trace", "update", "usage", "v",
                 "version", "worker", "worktree", "wrap"]]

    /// The agent `line` starts, by launch key: its program (by name or path, after any VAR=value words) alone or with
    /// options, a prompt or a resume; nil for a subcommand or an option that prints and exits (`claude -p`,
    /// `codex exec`, `agy login`, `--version`).
    nonisolated static func launchedAgent(_ line: String, programs: [String: String]) -> String? {
        var words = line.split(whereSeparator: \.isWhitespace).map(String.init)
        while let first = words.first, !first.hasPrefix("-"), first.contains("="), !first.hasPrefix("=") { words.removeFirst() }
        guard let first = words.first, let key = programs[(first as NSString).lastPathComponent] else { return nil }
        let rest = words.dropFirst()
        let exitingFlags: Set<String> = switch key {
        case "agy": ["-p", "--print", "--prompt", "--version", "-v", "--help", "-h", "-help"]
        case "claude": ["-p", "--print", "--version", "-v", "--help", "-h", "--background", "--bg"]
        case "codex": ["--print", "-h", "--help", "-v", "-V", "--version"]
        case "grok": ["-p", "--single", "--prompt-file", "--prompt-json", "-h", "--help", "-v", "--version"]
        default: ["-p", "--print", "-h", "--help", "-v", "-V", "--version"]
        }
        let exitingPrefixes: [String] = switch key {
        case "agy": ["-p=", "--print=", "--prompt="]
        case "grok": ["-p=", "--single=", "--prompt-file=", "--prompt-json="]
        default: ["--print="]
        }
        if rest.contains(where: { arg in exitingFlags.contains(arg) || exitingPrefixes.contains(where: { arg.hasPrefix($0) }) }) {
            return nil
        }
        if let command = rest.first(where: { !$0.hasPrefix("-") }), exitingSubcommands[key]?.contains(command) == true {
            return nil
        }
        return key
    }

    /// What Claude's, Codex's or Grok's prompt shows on the terminal's screen ("" when empty); nil when the screen shows no
    /// plain prompt. Reading a hidden terminal makes it follow again (`agentMenuScreen`).
    private func screenPromptText(_ session: ChatSession, _ terminal: TerminalView) -> String? {
        if session.agentID == "grok" { return ClaudeModelMenu.grokComposerText(terminal.agentMenuScreen, offered: terminal.surface?.cursorSuggestion() ?? 0) }
        let tail = terminal.surface?.cursorFaintTail()
        return ClaudeModelMenu.promptText(terminal.agentMenuScreen, column: Int(tail?.column ?? 0), row: Int(tail?.row ?? 0),
                                          faint: tail?.faint == true, codex: session.agentID == "codex")
    }

    /// What the agent's prompt holds now, from the screen or Pi's bridge (`chat.state` draft).
    private func promptText(_ session: ChatSession, _ terminal: TerminalView) async -> String? {
        guard session.agentID == "pi" else { return screenPromptText(session, terminal) }
        guard let helper = session.helper,
              let observed = try? await helper.linked().refresh(session: helper.route.session) else { return nil }
        return (observed.state.draft ?? "").trimmingCharacters(in: .whitespaces)
    }

    /// Polls the prompt for about a second, while this chat shows, until `condition` holds.
    private func promptSettles(_ session: ChatSession, _ terminal: TerminalView, _ condition: (String?) -> Bool) async -> Bool {
        for _ in 0..<25 {
            guard sessions[session.id] === session, session.active, session.showChat, !Task.isCancelled else { return false }
            if condition(await promptText(session, terminal)) { return true }
            try? await Task.sleep(for: .milliseconds(40))
        }
        return false
    }

    private func promptNotice(_ session: ChatSession, _ text: String) -> String {
        let quote = text.count > 80 ? text.prefix(80) + "…" : text[...]
        return "\(session.agentTitle)'s prompt in Terminal already has “\(quote)”. Clear it or send it there first."
    }

    /// What was typed into the agent's own prompt in Terminal moves to the Chat draft when Chat shows, ahead of
    /// anything typed there since: left there, Chat's message would be pasted after it and arrive as one message Chat
    /// never sent (Claude and Pi refuse Chat's message instead). The keys say exactly what was typed, line breaks
    /// included; the prompt, read back ignoring white space because its rows wrap, says the agent has that text.
    /// Text they don't agree on stays, and `terminalPromptNotice` says so instead of leaving a refusal to explain it.
    /// The keys are kept until the text has moved, so a refused send (`afterRefusal`) can try again.
    func adoptTerminalTypeahead(_ session: ChatSession, afterRefusal: Bool = false) {
        guard ["claude", "codex", "pi", "grok"].contains(session.agentID), !session.adoptingTerminalPrompt,
              let terminal = TerminalRuntime.shared.views[session.id] else { return }
        guard let typed = terminal.typeahead, !typed.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              // Delete removes one character; keep to characters that are one UTF-16 unit.
              typed.unicodeScalars.count == typed.count, typed.unicodeScalars.allSatisfy({ $0.value <= 0xFFFF })
        else {
            // No keys to vouch for it. Only a terminal still on screen, read as it was last drawn (a held one is stale,
            // and waking it would cost every switch a request); Pi's bridge answers at the send's refusal.
            if !afterRefusal, session.agentID != "pi", terminal.onScreen,
               let held = screenPromptText(session, terminal), !held.isEmpty {
                session.terminalPromptNotice = promptNotice(session, held)
            }
            return
        }
        session.adoptingTerminalPrompt = true
        func compact(_ text: String) -> String { text.filter { !$0.isWhitespace } }
        operations.run(for: session.id) { [weak self, weak session, weak terminal] in
            guard let self, let session, let terminal else { return }
            defer { session.adoptingTerminalPrompt = false }
            @MainActor func noteWhatStayed() async {
                guard let held = await self.promptText(session, terminal) else { return }
                session.terminalPromptNotice = held.isEmpty ? nil : self.promptNotice(session, held)
            }
            // The last keystrokes may still be on their way to the agent's screen.
            guard await self.promptSettles(session, terminal, { $0.map(compact) == compact(typed) }) else {
                return await noteWhatStayed()
            }
            terminal.eraseTypedCharacters(typed.count)
            // Moved even if the empty prompt is not seen in time: keys already erased it, and a copy loses nothing.
            _ = await self.promptSettles(session, terminal) { $0 == "" }
            let draft = session.drafts.current
            let lead = typed + (afterRefusal && !draft.text.isEmpty ? " " : ""), shift = lead.utf16.count
            session.drafts.edit(text: lead + draft.text,
                                selection: NSRange(location: draft.selection.location + shift, length: draft.selection.length))
            terminal.typeahead = nil
            await noteWhatStayed()
            if afterRefusal {
                session.submissionFailure = "What was in Terminal's prompt is now in your draft. Nothing was sent; send again when it reads right."
            }
        }
    }

    /// The strip's Clear: empties the agent's prompt, checking each pass against what it shows, then lets a queue the
    /// text had paused go on. Stops as soon as a pass removes nothing.
    func clearTerminalPrompt(_ session: ChatSession) {
        guard !session.clearingTerminalPrompt, let terminal = TerminalRuntime.shared.views[session.id] else { return }
        session.clearingTerminalPrompt = true
        let pausedBy = session.terminalPromptNotice
        operations.run(for: session.id) { [weak self, weak session, weak terminal] in
            guard let self, let session, let terminal else { return }
            defer { session.clearingTerminalPrompt = false }
            if !terminal.onScreen {
                // The first read makes a held terminal follow; its screen comes back from the host a moment later.
                _ = terminal.agentMenuScreen
                try? await Task.sleep(for: .milliseconds(400))
            }
            var before: String?
            for _ in 0..<8 {
                guard let now = await self.promptText(session, terminal), before.map({ now.count < $0.count }) ?? true else { break }
                if now.isEmpty {
                    session.terminalPromptNotice = nil
                    terminal.typeahead = ""
                    session.focusRequest = System.uuid()
                    for index in session.queuedMessages.indices
                    where pausedBy.map({ session.queuedMessages[index].pause == .needsEdit($0) }) == true {
                        session.queuedMessages[index].pause = nil
                    }
                    return self.drainQueue(session)
                }
                before = now
                terminal.eraseAgentPrompt(min(now.count, 4096))
                _ = await self.promptSettles(session, terminal) { $0 != now }
            }
            session.terminalPromptNotice = "Could not clear \(session.agentTitle)'s prompt. Open Terminal to edit it."
        }
    }

    /// A replacement is usually the shown conversation read again (a harness re-reading its file without a
    /// cache). Clearing it collapsed the reader's expanded groups, lost their place and preloaded history, and the
    /// mass row removal blanked the transcript. A page sharing a record with the shown turns merges: only turns it
    /// proves gone leave (shown from its first turn on but missing from it, or any it lacks when it reaches the
    /// transcript's start). An empty page changes nothing but a cursor it brings. False: the page shares nothing,
    /// another branch (Pi's tree), which replaces the history.
    private func mergeReplacement(_ page: HelperChat.Page, session: ChatSession) -> Bool {
        if !page.records.isEmpty {
            // An ended turn is not running, whatever the busy state says while it catches up.
            let running = session.busy ? session.turns.last { $0.id == session.activeTurnID && $0.ended == nil }?.id : nil
            guard let gone = ChatTranscript.gone(from: session.turns, in: page.records, reachesStart: page.earlier == nil,
                                                 running: running) else { return false }
            let before = session.visibleTranscriptRows.count
            // As any page with records: the transcript is readable.
            session.loadingHistory = false; session.transcriptAvailable = true; session.status = nil
            session.drop(turns: gone.turns, items: gone.items)
            receiveHelper(page.records, session: session, historical: true)
            ChatSession.viewLog.info("Chat transcript replacement merged: records=\(page.records.count) gone=\(gone.turns.count)+\(gone.items.count) rows=\(before)->\(session.visibleTranscriptRows.count) surface=\(session.id.uuidString, privacy: .public)")
        } else if page.earlier == nil, !session.turns.isEmpty {
            // An empty read without a cursor (one that raced a write) proves nothing about earlier history.
            return true
        }
        session.helperEarlier = page.earlier
        session.hasEarlier = page.earlier != nil
        return true
    }

    /// Records come in transcript order: an earlier page goes before everything shown, the rest after.
    /// Their positions order records with equal times, as file offsets did (legacy transcript reader).
    private func receiveHelper(_ records: [HelperChat.Record], session: ChatSession, historical: Bool, earlier: Bool = false) {
        let decoded = session.transcriptIndex.decode(records, historical: historical, earlier: earlier, now: Date())
        // What a native command printed: the pending command's result (more of it extends that result),
        // never a turn, whether it arrives live or in a page.
        func output(_ text: String) {
            if let pending = session.observedCommand {
                session.observedCommand = nil
                session.awaitingPromptAck = false
                session.promptBoundary = nil
                session.commandResult = .init(title: pending.title, text: text)
            } else if let result = session.commandResult, !result.text.hasSuffix(text) {
                session.commandResult?.text = result.text + "\n" + text
            }
        }
        var rows: [ChatRecord] = []
        for record in decoded {
            if case .commandOutput(let text) = record.action {
                // By record id (the key after its content hash) and text: a re-read can differ in fields that don't
                // matter here, while a record that grew is new output.
                let id = record.key.split(separator: ":", maxSplits: 1).last.map(String.init) ?? record.key
                if !earlier, session.receivedCommandOutputs.insert(id + "\n" + text).inserted { output(text) }
            } else { rows.append(record) }
        }
        // A first transcript snapshot can acknowledge the prompt that created it.
        // Only earlier pages are excluded from live delivery state changes.
        apply(rows, to: session, earlier: earlier, historical: historical)
        if historical {
            // An earlier page counts as a history change only when it changed the rows (pageHelper decides).
            if !earlier {
                session.historyRevision += 1
                session.revision += 1
            }
        }
    }

    /// An earlier page, applied when scrolling settles: an open standalone tool that older records turn
    /// into a group keeps the group open, and the visible rows keep their place (or the bottom stays put
    /// when it was followed). Loading ends when the page is applied, not when it arrives.
    func pageHelper(_ session: ChatSession, preservingBottom: Bool = false) -> Bool {
        guard let helper = session.helper, let earlier = session.helperEarlier,
            !session.loadingEarlier, !session.scrollPosition.isRestoring else { return false }
        session.loadingEarlier = true
        session.earlierError = nil
        let started = ProcessInfo.processInfo.systemUptime
        operations.run(for: session.id) { [weak self, weak session] in
            guard let self, let session else { return }
            let page: HelperChat.Page
            do { page = try await helper.page(earlier: earlier) } catch {
                session.loadingEarlier = false
                session.earlierError = error.localizedDescription
                session.scrollPosition.historyLoadFinished(madeProgress: false)
                return
            }
            session.scrollPosition.observedHistoryRead(seconds: ProcessInfo.processInfo.systemUptime - started)
            session.scrollPosition.performAfterScrolling { [weak self, weak session] in
                guard let self, let session else { return }
                guard session.helper === helper else {
                    session.loadingEarlier = false
                    session.scrollPosition.geometryChanged()
                    return
                }
                defer {
                    session.loadingEarlier = false
                    session.scrollPosition.historyLoadFinished(madeProgress: !page.records.isEmpty)
                }
                let hadEarlier = session.hasEarlier, oldRows = session.visibleTranscriptRows.map(\.id)
                let expandedRows = Set(oldRows).intersection(session.expanded)
                // Decided when applying: a wheel event meanwhile has already cancelled following the bottom.
                let keepBottom = preservingBottom && session.scrollPosition.followsBottom?() == true
                withTransaction(Transaction(animation: nil)) {
                    self.receiveHelper(page.records, session: session, historical: true, earlier: true)
                    session.helperEarlier = page.earlier
                    session.hasEarlier = page.earlier != nil
                    for row in session.transcriptRows {
                        if let group = row.group, group.children.contains(where: { expandedRows.contains($0.id) }) {
                            session.expandedToolGroups.insert(group.id)
                        }
                    }
                    if keepBottom { session.scrollPosition.cancelPreservation() }
                    else { session.scrollPosition.preserveForPrepend(retaining: Set(session.visibleTranscriptRows.map(\.id))) }
                    if oldRows != session.visibleTranscriptRows.map(\.id) || hadEarlier != session.hasEarlier {
                        session.historyRevision += 1
                    } else { session.scrollPosition.cancelPreservation() }
                }
                session.scrollPosition.restoreAfterPrepend()
            }
        }
        return true
    }

    func submitHelper(_ session: ChatSession, queued: ChatQueuedMessage?, immediately: Bool) {
        let text = queued?.text ?? session.draft
        let command = queued?.isCommand ?? session.draftIsCommand
        let attachments = queued?.attachments ?? session.drafts.current.attachments
        // Commands take no attachments (the helper refuses them); the draft keeps both.
        if command, !attachments.isEmpty {
            session.submissionFailure = "Commands cannot carry attachments. Remove them to run this command; your draft is preserved."
            return
        }
        // /terminal only switches to the terminal: no agent is addressed.
        if command, text.trimmingCharacters(in: .whitespacesAndNewlines) == "/terminal" {
            chooseChat(false, session: session)
            return
        }
        if helperInstalls[session.agentID]?.optional == true, disabledIntegrations.contains(session.agentID) {
            session.submissionFailure = "\(session.agentTitle) integration is disabled. Continue in Terminal; your draft is preserved."
            return
        }
        if command, text.trimmingCharacters(in: .whitespacesAndNewlines) == "/copy" {
            guard let item = session.turns.reversed().first(where: {
                $0.ended != nil && $0.items.contains(where: { $0.kind == .assistant })
            })?.items.last(where: { $0.kind == .assistant }) else {
                session.commandResult = .init(title: "Copy", text: "No completed response to copy yet.")
                return
            }
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(item.text, forType: .string)
            if let queued {
                if let delivery = queued.delivery { session.drafts.finish(delivery, success: true) }
                session.queuedMessages.removeAll { $0.id == queued.id }
                session.queuedSubmissionID = nil
            } else { session.clearDraft() }
            session.commandResult = .init(title: "Copy", text: "Response copied.")
            return
        }
        if command, ChatCommand(text) == .model {
            openModelPicker(session, column: .model)
            if session.modelPicker != nil {
                if let queued {
                    if let delivery = queued.delivery { session.drafts.finish(delivery, success: true) }
                    session.queuedMessages.removeAll { $0.id == queued.id }
                    session.queuedSubmissionID = nil
                } else { session.clearDraft() }
            }
            return
        }
        // A failed "Send now" says why; the message keeps its place and sends normally when the turn ends.
        let sendingNow = queued != nil && immediately
        func notSentNow(_ reason: String) -> String {
            "Could not send now: \(reason)\(reason.hasSuffix(".") ? "" : ".") The message stays queued."
        }
        guard inputReady(session, immediately: immediately || command), let helper = session.helper else {
            print("Helper input waiting: active=\(session.active), history=\(session.loadingHistory), busy=\(session.busy), ack=\(session.awaitingPromptAck), blocked=\(session.inputBlocked), command=\(session.command != nil), interaction=\(session.waitingForAnswer)")
            if queued != nil { session.queueWaiting = "Waiting for the terminal to be ready…" }
            let reason = inputBlockReason(session, immediately: immediately || command) ?? "\(session.agentTitle) cannot safely take input right now."
            if sendingNow { session.submissionFailure = notSentNow(reason) }
            // A steer, or a command sent from the composer: say why nothing happened; the draft stays.
            else if queued == nil, session.active, !disabledIntegrations.contains(session.agentID) { session.submissionFailure = "Not sent: \(reason) Your draft is preserved." }
            return
        }
        session.queueWaiting = nil
        // No agent bound by the helper yet: nothing can be addressed; the draft stays.
        guard session.binding != nil else {
            session.submissionFailure = sendingNow ? notSentNow("\(session.agentTitle) cannot safely take input right now.")
                : "Cannot safely send to \(session.agentTitle). Open the terminal to continue; your draft is preserved."
            return
        }
        guard !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !attachments.isEmpty else { return }
        // An attachment still uploading would be left out of the message.
        if queued == nil, session.draftUploads.contains(where: \.uploading) {
            session.submissionFailure = "Attachments are still uploading. Send again when they are ready."
            return
        }
        let id = System.uuid()
        // What the transcript has now: only a later row can show that a send of uncertain outcome arrived.
        let unsettled = command ? nil : ChatUnsettled(text: text, attachments: attachments, items: session.turns.flatMap(\.items),
                                                      recent: session.recentlySent)
        let delivery = queued?.delivery ?? session.drafts.prepareDelivery(consume: !command)
        guard delivery != nil || queued != nil else { return }
        session.submissionID = id
        session.queuedSubmissionID = queued?.id
        session.submissionFailure = nil
        // A picker answers in Terminal, never with a turn.
        let opensTerminal = command && ChatCommand(text)?.opensTerminal == true
        session.awaitingPromptAck = !command || ChatCommand(text)?.startsTurn == true
            || (["claude", "pi"].contains(session.agentID) && !opensTerminal
                && !["/exit", "/quit"].contains(text.trimmingCharacters(in: .whitespacesAndNewlines)))
        session.promptBoundary = session.awaitingPromptAck ? ChatPromptBoundary(session.turns) : nil
        if command {
            session.commandResult = nil
            session.observedCommand = (title: text.trimmingCharacters(in: .whitespacesAndNewlines), output: nil)
        } else {
            session.showOptimisticPrompt(text, attachments: attachments)
            // The reply placeholder (ChatPendingReply), for a prompt that starts a turn (a steered message joins the
            // running one). Without motion, or in the radio log, the composer keeps the activity.
            if session.awaitingPromptAck, !session.busy, !ChatThemeStore.shared.current.radioLog,
               !MotionStore.reduced {
                session.armPendingReply()
            }
            if let prompt = session.optimisticPrompt {
                launchFlight(session, text: text, hasAttachments: !attachments.isEmpty,
                             from: queued.map { .queued($0.id) } ?? .composer, to: .prompt(prompt.id))
            }
        }
        let paths = attachments.attachmentPaths, conversation = helper.route.session
        let wasBusy = session.busy
        let turn = session.activeTurnID
        let mode: Api.ChatMode = immediately && wasBusy ? .steer : .prompt
        let how = command ? "command" : queued != nil && mode == .prompt ? "queue" : mode == .steer ? "steer" : "prompt"
        let began = ContinuousClock.now
        session.log(.send, mode: how, attempt: queued.map { $0.retry.attempts + 1 })
        session.settling = unsettled
        if !command { session.unsettled = nil; session.recentlySent.append(text) }
        // A prompt shows the agent working at once, as the old app did; the harness's State confirms it.
        if !command { session.busy = true }
        // A command is running until the harness replies.
        if command { session.command = ChatCommandRequest(text: text.trimmingCharacters(in: .whitespacesAndNewlines)) }
        // A command Chat has no workflow for is typed into the agent, which may open a menu of its own.
        session.typedCommandAt = command && ChatCommand(text) == nil ? ContinuousClock.now : nil
        let exits = command && ["/exit", "/quit"].contains(text.trimmingCharacters(in: .whitespacesAndNewlines))
        if exits { session.exitRequested = true }
        session.helperTask = operations.run(for: session.id) { [weak self, weak session] in
            guard let self, let session else { return }
            do {
                // Composer commands get the harness's native result (chat.command); prompts are sent.
                let result: ChatCommandResult?
                if command {
                    let outcome = try await helper.delivering().command(text, session: conversation)
                    try outcome.confirmed()
                    result = outcome.result(agent: session.agentTitle)
                } else {
                    let sent = try await helper.delivering().send(text, mode: mode, attachments: paths, session: conversation)
                    try sent.confirmed()
                    result = nil
                }
                session.log(.sent, mode: how, since: began)
                guard session.helper === helper, session.submissionID == id else { return }
                session.terminalPromptNotice = nil
                if let delivery { session.drafts.finish(delivery, success: true) }
                if let queued { session.queuedMessages.removeAll { $0.id == queued.id } }
                if result != nil, let observed = try? await helper.linked().refresh(session: conversation) {
                    guard session.helper === helper, session.submissionID == id else { return }
                    if session.active, observed.binding.session == session.sessionID {
                        self.receiveHelper(.state(observed.state), session: session)
                    }
                }
                guard session.helper === helper, session.submissionID == id else { return }
                // A written command may still be waiting in the native composer. Preserve the
                // original command contract: a new turn or question acknowledges its start.
                if command, session.agentID == "codex", ChatCommand(text)?.startsTurn == true, result == nil {
                    let deadline = ContinuousClock.now.advanced(by: .seconds(6))
                    for _ in 0... {
                        try Task.checkCancellation()
                        guard session.helper === helper, session.submissionID == id else { return }
                        guard session.active else { throw ShownFailure("The agent conversation ended.") }
                        if session.activeTurnID != turn || !session.questions.isEmpty || session.approvals.contains(where: \.pending) { break }
                        guard ContinuousClock.now < deadline else {
                            throw ShownFailure("Codex has not confirmed this command. Continue in Terminal to check its result.")
                        }
                        try await Task.sleep(for: .milliseconds(80))
                    }
                }
                // Replacement commands finish only when history follows their new conversation.
                if command, ChatCommand(text)?.replacesConversation == true {
                    try await helper.open(refresh: true)
                    let deadline = ContinuousClock.now.advanced(by: .seconds(6))
                    for _ in 0... {
                        try Task.checkCancellation()
                        guard session.helper === helper, session.submissionID == id else { return }
                        if session.sessionID != conversation { break }
                        guard ContinuousClock.now < deadline else {
                            throw ShownFailure("The command completed but Chat has not followed its new conversation. Continue in Terminal.")
                        }
                        try await Task.sleep(for: .milliseconds(80))
                    }
                }
                // The harness has run it: a result now, or printed output arriving as records (observedCommand).
                session.command = nil
                if let result {
                    session.commandResult = result
                    // Its screen was read and closed (Claude's /usage): a dialog reported after it is not its own.
                    session.typedCommandAt = nil
                    session.observedCommand = nil
                    session.awaitingPromptAck = false
                    session.promptBoundary = nil
                }
                // A native turn or output may have acknowledged the command before its write reply.
                session.optimisticPromptDelivered = true
                session.lastInputAt = .now
                if exits, !self.filesShowing(session) { self.setChatVisible(false, session: session, reason: "exit") }
                // The picker is open: Terminal takes the keyboard, as the user's own switch would.
                // Nothing prints back to Chat; a picked conversation arrives as a new history.
                if opensTerminal {
                    session.observedCommand = nil
                    self.showTerminal(session)
                }
            } catch {
                guard session.helper === helper, session.submissionID == id else { return }
                // An exit notification can overtake a refused Return. It changes presentation, but only the
                // checked delivery result above can acknowledge the command and consume its draft.
                if exits { session.exitRequested = false }
                let attention = command && (error as? HelperFailure)?.code == "attention"
                let refusal = ChatInputNotSent.refusal(error)
                // Nothing was typed and the reason passes: a composer message waits in the queue as if queued there.
                let waits = refusal.meaning == .passes && !command && queued == nil && session.supportsQueue
                session.log(refusal.meaning == .uncertain ? .uncertain : waits ? .waiting : .refused, code: ChatLog.reason(error),
                            mode: how, since: began)
                if refusal.meaning != .uncertain, !command { session.recentlySent.removeLast() }
                if let delivery, !waits { session.drafts.finish(delivery, success: attention) }
                // The harness refused the command's arguments before running anything (old app's text).
                let arguments = (error as? HelperFailure)?.code == "command_arguments"
                let uncertain = ChatInputNotSent.deliveryUncertain(error, started: true)
                // Definitely not sent: a "Send now" stays queued, unpaused, for the end of the turn. So does a queued row
                // the agent refused for a reason that passes (Antigravity's prompt not showing while it starts a turn by
                // itself): it goes again a second later at the soonest, then less often. What the agent shows is waited
                // out; any other reason ends the tries after about a minute, and the row says it.
                var delay: Double?
                if refusal.meaning == .passes, waits || queued != nil && !attention && !arguments {
                    if let queued, let index = session.queuedMessages.firstIndex(where: { $0.id == queued.id }) {
                        delay = session.queuedMessages[index].retry.next(after: refusal.code)
                    } else if waits {
                        var row = ChatQueuedMessage(text: text, process: session.process, binding: session.binding, host: session.host,
                                                    delivery: delivery, conversation: session.sessionID,
                                                    generation: session.queueGeneration, attachments: attachments)
                        delay = row.retry.next(after: refusal.code)
                        session.queuedMessages.append(row)
                    }
                    if delay == nil { session.log(.gaveUp, code: refusal.code, mode: how) }
                }
                let notReady = delay != nil
                let keep = (sendingNow || notReady) && !attention && !arguments && !uncertain
                if let queued, !attention, !keep {
                    let words = error.localizedDescription.isEmpty
                        ? "Queue paused: \(session.agentTitle) did not take this message. Edit or discard it." : error.localizedDescription
                    session.pauseQueued(queued.id, reason: arguments ? .needsEdit("Queue paused: edit this command's arguments.")
                        : uncertain ? .uncertain : .needsEdit(words))
                    if uncertain, let index = session.queuedMessages.firstIndex(where: { $0.id == queued.id }) {
                        session.queuedMessages[index].unsettled = unsettled
                    }
                } else if uncertain, !command { session.unsettled = unsettled }
                if !attention { session.failOptimisticPrompt(restoreDraft: false) }
                session.awaitingPromptAck = false
                session.promptBoundary = nil
                session.observedCommand = nil
                if !command { session.busy = wasBusy }
                session.command = nil
                if attention {
                    if let queued { session.queuedMessages.removeAll { $0.id == queued.id } }
                    session.terminalAttention = error.localizedDescription
                } else if arguments {
                    session.commandResult = .init(title: "Command arguments", text: "This command does not accept those arguments. Use its listed form.")
                } else if (error as? HelperFailure)?.code == "terminal_draft" {
                    // Not a failure to report but text to deal with: moved if the keys vouch for it, else the strip.
                    session.terminalPromptNotice = error.localizedDescription
                    self.adoptTerminalTypeahead(session, afterRefusal: true)
                } else if notReady && keep {
                    session.queueWaiting = refusal.code == "attention" ? error.localizedDescription : "Waiting for \(session.agentTitle)'s prompt…"
                    self.drainQueue(session, after: delay ?? 1)
                } else { session.submissionFailure = keep ? notSentNow(error.localizedDescription) : error.localizedDescription }
            }
            guard session.helper === helper, session.submissionID == id else { return }
            session.submissionID = nil
            session.queuedSubmissionID = nil
            session.helperTask = nil
            session.focusRequest = System.uuid()
            self.drainQueue(session)
        }
    }

    func interruptHelper(_ session: ChatSession) -> Bool {
        guard let helper = session.helper, canInterrupt(session) else { return false }
        let id = System.uuid()
        session.interruptionID = id
        session.stopQueue()
        let upload = session.upload
        operations.run(for: session.id) { [weak session] in
            guard let session else { return }
            defer { if session.interruptionID == id { session.interruptionID = nil } }
            // An upload already on its way reaches the helper first, so its Stop pauses that row too
            // (helper calls are not ordered between tasks).
            await upload?.value
            do {
                let sent = try await helper.linked().stop(session: helper.route.session)
                try sent.confirmed()
                session.log(.stop)
            } catch {
                session.log(.stopFailed, code: ChatLog.reason(error))
                session.submissionFailure = error.localizedDescription
            }
        }
        return true
    }

    func modelHelper(_ session: ChatSession, column: ChatModelPicker.Column, cycle: Bool) {
        guard sessions[session.id] === session, let helper = session.helper, canPickModel(session) else { return }
        if let picker = session.modelPicker {
            if cycle { picker.cycleEffort() } else { picker.showColumn(column) }
            return
        }
        session.modelChoices = modelChoices(for: session)
        let picker = ChatModelPicker(model: session.model, effort: session.effort, column: column, cache: session.modelChoices,
            alphabetical: session.agentID == "pi", helper: helper,
            confirmed: { [weak session] model, effort in
                guard let session, session.helper === helper else { return }
                session.confirmConfiguration(model: model, effort: effort)
            }, finished: { [weak session] interrupted in
                guard let session, session.helper === helper else { return }
                // A change sent as the popover closed has nowhere else to say why it failed.
                let reason = session.modelPicker?.error
                session.modelPicker = nil
                if interrupted { session.submissionFailure = reason ?? "Check Terminal before changing the model again." }
            })
        session.modelPicker = picker
        picker.start(cycle: cycle)
    }

    /// How long Claude's helper keeps a question open (`helper/harnesses/claude/src/interactions.rs`).
    static let claudeQuestionLifetime: TimeInterval = 180

    private func receiveHelper(_ interaction: HelperChat.Interaction, session: ChatSession) {
        guard let helper = session.helper else { return }
        restoreRemotePresentation(session)
        if session.retiredInteraction, interaction.id.hasPrefix("prompt:") {
            if interaction.questions.isEmpty { session.retiredInteraction = false }
            else {
                session.terminalAttention = "The previous connection's request must be handled in Terminal."
                return
            }
        }
        if interaction.questions.isEmpty {
            session.modelPicker?.clearAsk(interaction.id)
            session.questions.removeAll { $0.id == interaction.id }
            // Decided cards stay as receipts; only an undecided one expires.
            session.approvals.filter { $0.interaction == interaction.id && $0.decision == nil }.forEach { $0.retire() }
            // A closed question no longer holds back what was queued meanwhile (waitingForAnswer).
            drainQueue(session)
            return
        }
        // A native question confirms delivery even when the command opens no turn.
        session.awaitingPromptAck = false
        session.promptBoundary = nil
        if session.modelPicker?.ask(interaction) == true { return }
        guard !session.approvals.contains(where: { $0.interaction == interaction.id && $0.pending }),
              !session.questions.contains(where: { $0.id == interaction.id }) else { return }
        // Tool questions stay with their inline card; standalone multi-question forms keep their ordered answers.
        let latest = session.turns.last
        if let card = interaction.card(turns: session.turns, anchorTurnID: latest?.id,
                                       anchorItemID: latest?.ended == nil ? latest?.items.last?.id : nil, session: session.sessionID, complete: { [weak self, weak session] in
            guard let self, let session else { return }
            self.completeHelper($0, interaction: interaction, helper: helper, session: session)
        }) {
            switch card {
            case .permission(let approval):
                session.approvals.append(approval)
                ChatAnnouncement.post("Permission requested: \(interaction.questions.first?.header ?? session.agentTitle)", for: session)
            case .toolQuestions(let approval):
                // Claude's helper hands a question back to the terminal 180 s after its hook asked (docs/integrations.md);
                // counted from its arrival here, so a card shown again after a reconnect may end sooner than it says.
                if session.agentID == "claude" { approval.expires = System.date().addingTimeInterval(Self.claudeQuestionLifetime) }
                session.approvals.append(approval)
                ChatAnnouncement.post("Question from \(session.agentTitle)", for: session)
            case .standalone(let question):
                session.questions.append(question)
                ChatAnnouncement.post("Question from \(session.agentTitle)", for: session)
            }
        }
    }

    /// Approval: option 0 allows, 1 denies. Questions: the draft's choices or typed text; skip sends null answers.
    /// Terminal or expiry dismisses, leaving the native prompt to the terminal.
    private func completeHelper(_ approval: PendingApproval, interaction: HelperChat.Interaction,
                                helper: HelperChat, session: ChatSession) {
        guard session.helper === helper else { return }
        if approval.decision == .terminal, interaction.id.hasPrefix("prompt:") {
            session.retiredInteraction = true
            session.terminalAttention = "Continue with this request in Terminal."
            return
        }
        guard let answers = interaction.answers(for: approval, dismissAsEmpty: true) else { return }
        let installation = answers.isEmpty ? integrationChanges : nil
        let id = System.uuid()
        session.nativeInputs.insert(id)
        operations.run(for: session.id) { [weak self, weak session] in
            guard let session else { return }
            defer { self?.finishNativeInput(id, session: session) }
            do {
                await installation?.value
                try Task.checkCancellation()
                guard session.helper === helper else { return }
                let sent = try await helper.linked().answer(interaction.id, answers: answers, session: helper.route.session)
                try sent.confirmed()
            } catch {
                session.log(.answerFailed, code: ChatLog.reason(error))
                guard session.helper === helper else { return }
                session.submissionFailure = error.localizedDescription
            }
        }
    }

    /// An answer or decision reached the helper (or failed): a message queued while it was in flight
    /// (nativeInputInFlight holds input back) goes now if nothing else does, as after a turn ends.
    func finishNativeInput(_ id: UUID, session: ChatSession) {
        session.nativeInputs.remove(id)
        drainQueue(session)
    }

    func answerHelper(_ question: ChatSideQuestion, skip: Bool, session: ChatSession) {
        guard enabled, let helper = session.helper, session.active, session.showChat,
              session.sessionID == question.threadID, session.questions.contains(where: { $0 === question }),
              question.canSubmit(skip: skip) else { return }
        let answers = question.beginSubmit(skip: skip)
        let id = System.uuid()
        session.nativeInputs.insert(id)
        operations.run(for: session.id) { [weak self, weak session] in
            guard let session else { return }
            defer { self?.finishNativeInput(id, session: session) }
            if let failure = await question.submit(
                answers: answers,
                send: { try await helper.linked().answer(question.id, answers: $0, session: helper.route.session) },
                stillActive: { session.helper === helper },
                onError: { session.log(.answerFailed, code: ChatLog.reason($0)) }
            ) {
                session.submissionFailure = failure
            }
        }
    }

    /// Integration on/off is harness work in the helper (installation.install). Turning it off first returns
    /// pending approvals of that agent to its terminal. `key` is the helper's opaque launch key.
    /// On, it installs on this Mac and connected SSH hosts whose agent hooks allow it; off, it is off on all of
    /// them, leaving each machine's own choice for when it is turned on again.
    func setHelperIntegration(_ key: String, enabled: Bool) {
        if enabled { disabledIntegrations.remove(key) } else { disabledIntegrations.insert(key) }
        let endpoints = [HelperWorkspace.Endpoint.local] + TerminalRuntime.shared.ssh.helperConnections(granting: .hooks).map { .remote($0) }
        integrationWork { chat in
            for endpoint in endpoints {
                if enabled, !chat.permits(key, on: endpoint) { continue }
                do {
                    let install = try await HelperChat.setup(endpoint, key: key, enabled: enabled, terminal: nil)
                    if endpoint == .local {
                        guard let install else {
                            throw HelperFailure(code: "unsupported", message: "This agent is not available from the helper.")
                        }
                        chat.helperInstalls[key] = install
                    }
                    chat.installed(key, endpoint: endpoint, error: nil)
                } catch { chat.installed(key, endpoint: endpoint, error: error) }
            }
        }
        if !enabled {
            for session in sessions.values where session.helper != nil && session.agentID == key {
                if helperInstalls[key]?.optional == true {
                    end(session, preservingPresentation: false)
                    suspendDiscovery(session, status: "\(session.agentTitle) integration is disabled. Continue in Terminal.")
                } else { session.relinquish() }
            }
        } else {
            for session in sessions.values where session.agentID == key {
                if let helper = session.helper {
                    installHelperIntegration(key, endpoint: helper.endpoint, terminal: helper.route.terminal)
                }
            }
        }
    }

    /// This Mac's agent hooks (Hosts settings). Off, the local helper ignores the agent and its local chats return
    /// to their terminals; on, it installs here, unless Chat mode or the agent is off.
    func setLocalHooks(_ key: String, allowed: Bool) {
        localHooks[key] = allowed
        if !allowed {
            for session in sessions.values where session.agentID == key && session.helper?.endpoint == .local {
                if helperInstalls[key]?.optional == true {
                    end(session, preservingPresentation: false)
                    suspendDiscovery(session, status: "\(session.agentTitle) hooks are off on this Mac. Continue in Terminal.")
                } else { session.relinquish() }
            }
        } else if !enabled || disabledIntegrations.contains(key) { return }
        integrationWork { chat in
            do {
                if let install = try await HelperChat.setup(.local, key: key, enabled: allowed, terminal: nil) {
                    chat.helperInstalls[key] = install
                }
                chat.installed(key, endpoint: .local, error: nil)
            } catch { chat.installed(key, endpoint: .local, error: error) }
        }
    }

    /// Why installing `key` on this Mac last failed, for the agent's row in Settings.
    func localInstallationFailure(_ key: String) -> String? {
        _ = error // installationFailures is not observed; `error` changes with it.
        return installationFailures[.init(key: key, endpoint: .local, terminal: nil)]
    }

    private func installed(_ key: String, endpoint: HelperWorkspace.Endpoint, terminal: UInt64? = nil, error: Error?) {
        let current = endpoint.connection.map { TerminalRuntime.shared.ssh.helperConnections(granting: .hooks).contains($0) } ?? true
        installationFailures[.init(key: key, endpoint: endpoint, terminal: terminal)] = current ? error?.localizedDescription : nil
    }

    /// Whether `key` may be installed on `endpoint`: this Mac's switch here, the host's own answer on an SSH host
    /// (on when unanswered). What this Mac installed never decides for a host.
    private func permits(_ key: String, on endpoint: HelperWorkspace.Endpoint) -> Bool {
        guard let connection = endpoint.connection else { return localHooksAllowed(key) }
        let ssh = TerminalRuntime.shared.ssh
        guard let scope = ssh.links[connection]?.launch.integrationScope,
              let agent = HostHookAgent(rawValue: key) else { return true }
        return ssh.permissions.hooks(scope, agent: agent) != false
    }

    /// SSH agents may read their own config root rather than the remote account's
    /// (c1654cc SSHCoordinator.configureAgentHooks). Local setup stays account-wide.
    private func installHelperIntegration(_ key: String, endpoint: HelperWorkspace.Endpoint, terminal: UInt64) {
        integrationWork { chat in
            guard let connection = endpoint.connection, chat.enabled, !chat.disabledIntegrations.contains(key),
                  TerminalRuntime.shared.ssh.helperConnections(granting: .hooks).contains(connection) else { return }
            guard chat.permits(key, on: endpoint) else { return }
            do {
                _ = try await HelperChat.setup(endpoint, key: key, enabled: true, terminal: terminal)
                chat.installed(key, endpoint: endpoint, terminal: terminal, error: nil)
                for session in chat.sessions.values where session.agentID == key {
                    if let helper = session.helper, helper.endpoint == endpoint, helper.route.terminal == terminal {
                        try await helper.reopen()
                    }
                }
            } catch { chat.installed(key, endpoint: endpoint, terminal: terminal, error: error) }
        }
    }

    /// A newly connected SSH host gets every agent on in Chat mode that the host's grant allows (`permits`), whether
    /// or not this Mac has it installed: an agent may run only on the host.
    func installHelperIntegrations(on connection: SSHConnectionID) {
        integrationWork { chat in
            guard chat.enabled, TerminalRuntime.shared.ssh.helperConnections(granting: .hooks).contains(connection) else { return }
            let install = Task { await chat.installIntegrations(on: connection) }
            Self.installing[connection] = install
            await install.value
            Self.installing[connection] = nil
        }
    }

    private func installIntegrations(on connection: SSHConnectionID) async {
        for key in (helperLaunches ?? []).map(\.key) where !disabledIntegrations.contains(key) {
            guard permits(key, on: .remote(connection)) else { continue }
            do {
                _ = try await HelperChat.setup(.remote(connection), key: key, enabled: true, terminal: nil)
                installed(key, endpoint: .remote(connection), error: nil)
            } catch {
                guard !Task.isCancelled else { return }
                installed(key, endpoint: .remote(connection), error: error)
            }
        }
        // A turned-off integration stays off on this host too (its helper starts with hooks enabled).
        // Sorted: a Set's order changes with every launch, and the host sees these calls in this order.
        for key in disabledIntegrations.sorted() where !Task.isCancelled {
            _ = try? await HelperChat.setup(.remote(connection), key: key, enabled: false, terminal: nil)
        }
    }

    /// Lets the installs on `connection`, which is about to end, finish: for at most `limit`, and no longer than the
    /// calling task runs. What is left then is dropped (the next connection installs again): installs run one at a
    /// time, so one a silent host never answers would hold back every host's.
    func settleIntegrations(on connection: SSHConnectionID, within limit: Duration) async {
        guard let tail = Self.integrationTail else { return }
        let (settled, more) = AsyncStream<Void>.makeStream()
        Task { await tail.value; more.finish() }
        let timer = Task { try? await System.sleep(for: limit, "integrations"); more.finish() }
        for await _ in settled {}
        timer.cancel()
        Self.installing[connection]?.cancel()
    }

    /// The first-launch answer to whether agents run on this Mac (LocalAgentsConsent). Yes (the launch keys whose
    /// CLIs were found) allows and installs their integrations here, Pi's extension too. No (nil) turns this Mac's
    /// agent hooks off, leaving the agents' settings as they are.
    func adoptLocalAgents(_ found: Set<String>?) {
        loadLaunches()
        integrationWork { chat in
            for launch in chat.helperLaunches ?? [] {
                guard let found else { chat.setLocalHooks(launch.key, allowed: false); continue }
                guard found.contains(launch.key) else { continue }
                chat.localHooks[launch.key] = true
                chat.setHelperIntegration(launch.key, enabled: true)
            }
        }
    }

    /// Settings › Restore All Defaults, whose confirmation names the files: Chat mode and every agent on, and their
    /// hooks allowed and installed on this Mac again.
    func restoreDefaults() {
        // From any page: the launches may not be loaded yet.
        loadLaunches()
        integrationWork { chat in
            var hooks = chat.localHooks
            for launch in chat.helperLaunches ?? [] { hooks[launch.key] = true }
            chat.localHooks = hooks
            chat.setEnabled(true)
        }
    }

    /// The helper's agents in its own order, except Codex listed just above Claude Code. Only the list moves: a
    /// launch's position is its protocol id, so the helper keeps its order.
    var listedLaunches: [Api.ChatLaunch] {
        let launches = helperLaunches ?? []
        guard let codex = launches.firstIndex(where: { $0.key == "codex" }),
              let claude = launches.firstIndex(where: { $0.key == "claude" }), codex > claude else { return launches }
        var listed = launches
        listed.insert(listed.remove(at: codex), at: claude)
        return listed
    }

    /// Inactive composer hint, named from the helper's launches rather than a fixed agent list.
    func placeholder(_ session: ChatSession) -> String {
        if ChatThemeStore.shared.current.radioLog {
            let channel = HarbourRadio.channel(for: session.id)
            return session.active ? "Transmit on \(channel)…" : "Hail \(agents) on \(channel)…"
        }
        if session.active { return "Reply…" }
        // Chat shows this conversation, not the terminal: what is left to do there.
        if session.agentExited { return "Read-only · Open in Terminal to start \(agents) again" }
        if session.sessionID != nil { return "Read-only · sending is paused" }
        return "Start \(agents) in this terminal…"
    }

    /// Loads the helper's launch labels once; failures leave the generic wording.
    func loadLaunches() {
        guard helperLaunches == nil else { return }
        helperLaunches = []
        // The first audit is installation work too: a toggle made meanwhile runs after it, never under it.
        integrationWork { chat in
            let launches = (try? await ChatLink.launches(route: 0)) ?? []
            chat.helperLaunches = launches
            var missing: [String] = []
            for launch in launches {
                // A new helper starts with every integration enabled: repeat the user's turned-off ones.
                guard var install = try? await HelperChat.setup(.local, key: launch.key, enabled: nil, terminal: nil) else { continue }
                // Hooks installed before unanswered meant no (an earlier version installed them without asking) are
                // kept as a yes: a launch never removes what is working.
                if chat.localHooks[launch.key] == nil, install.status != nil, install.status != "off" { chat.localHooks[launch.key] = true }
                let off = chat.disabledIntegrations.contains(launch.key) || !chat.enabled || !chat.localHooksAllowed(launch.key)
                if off, install.status != "off", let changed = try? await HelperChat.setup(.local, key: launch.key, enabled: false, terminal: nil) {
                    install = changed
                } else if !off, install.optional == true, install.installed == true, install.restart {
                    // Dispatch's own Pi extension that an install would change (an update brought a new one, or others
                    // can write it) is installed again, so it never stays behind or open; Pi shows "run /reload" if
                    // its bytes changed. Claude's and Codex's configs are shared files, changed only when asked.
                    do {
                        if let updated = try await HelperChat.setup(.local, key: launch.key, enabled: true, terminal: nil) { install = updated }
                        chat.installed(launch.key, endpoint: .local, error: nil)
                    } catch { chat.installed(launch.key, endpoint: .local, error: error) }
                } else if !off, install.optional == true, install.installed == false {
                    missing.append(launch.key)
                }
                chat.helperInstalls[launch.key] = install
            }
            // Pi's extension installs with the other agents' hooks (the first launch's Yes, or This Mac's Install). One
            // that is on but was never installed here (an older build kept Pi opt-in, or the install failed, say through
            // a folder others can write) is installed at launch once Pi runs here; Settings shows why if it fails again.
            let wanted = missing.filter { chat.localAgentsAnswer == "yes" || chat.localHooks[$0] == true }
            guard !wanted.isEmpty else { return }
            if chat.localCLIs == nil, let found = await LocalAgentsConsent.installedAgents() { chat.localCLIs = found }
            for key in wanted where chat.localCLIs?.contains(key) == true {
                do {
                    if let installed = try await HelperChat.setup(.local, key: key, enabled: true, terminal: nil) {
                        chat.helperInstalls[key] = installed
                    }
                    chat.installed(key, endpoint: .local, error: nil)
                } catch { chat.installed(key, endpoint: .local, error: error) }
            }
        }
    }

    /// Installation work shares profiles across coordinators and runs one at a time in the order
    /// asked, so an older reply never lands over a newer choice; tests await `integrationChanges` to settle it.
    private func integrationWork(_ work: @escaping @MainActor (ChatCoordinator) async -> Void) {
        let previous = Self.integrationTail
        Self.integrationTail = Task { [weak self] in
            await previous?.value
            if let self { await work(self) }
        }
    }

    /// "A, B or C" from the helper's launches; "an agent" until they load.
    var agents: String {
        let names = (helperLaunches ?? []).map(\.label)
        return names.count > 1 ? names.dropLast().joined(separator: ", ") + " or " + names.last! : names.first ?? "an agent"
    }

    // Attachments (docs/integrations.md, Attachments): read here, uploaded to the conversation's helper, named by path.

    /// Whether the composer offers attachments: a live chat with an open host route, not a side conversation,
    /// a command or an edit of a queued message (whose row keeps its own).
    func canAttach(_ session: ChatSession) -> Bool {
        enabled && sessions[session.id] === session && session.acceptsAttachments && session.active
            && session.sideConversation == nil && session.editingQueuedID == nil && !session.draftIsCommand
            && !session.inputBlocked
    }

    /// Reads, prepares and uploads `sources` for the current draft; each shows as an uploading chip on that draft until
    /// the host stored it, then joins it (`ChatDraftCollection.attach(_:toDraft:scope:)`), also when the user switched to
    /// another draft meanwhile. Too many for one message: nothing is uploaded.
    func attach(_ sources: [ChatAttachmentSource], to session: ChatSession) {
        guard !sources.isEmpty, canAttach(session), let helper = session.helper else { return }
        session.attachmentError = nil
        let draft = session.drafts.current
        let pending = session.draftUploads.filter(\.uploading).count
        guard draft.attachments.count + pending + sources.count <= ChatAttachment.maximumCount else {
            session.attachmentError = ChatAttachmentError.tooMany.localizedDescription
            return
        }
        for source in sources {
            let upload = ChatAttachmentUpload(id: System.uuid().uuidString, draft: draft.id, scope: session.drafts.scope,
                                              name: source.name, source: source)
            session.attachmentUploads.append(upload)
            startUpload(upload.id, endpoint: helper.endpoint, session: session)
        }
    }

    /// Uploads a failed attachment again, from what was read the first time, to the conversation's helper now.
    func retryAttachment(_ id: String, in session: ChatSession) {
        guard let helper = session.helper, canAttach(session),
              let index = session.attachmentUploads.firstIndex(where: { $0.id == id }), !session.attachmentUploads[index].uploading else { return }
        session.attachmentError = nil
        guard session.drafts.current.attachments.count + session.draftUploads.filter(\.uploading).count < ChatAttachment.maximumCount else {
            session.attachmentError = ChatAttachmentError.tooMany.localizedDescription
            return
        }
        // A chip shows on the current draft only, so Retry is for that one.
        session.attachmentUploads[index].draft = session.drafts.current.id
        session.attachmentUploads[index].scope = session.drafts.scope
        session.attachmentUploads[index].failure = nil
        session.attachmentUploads[index].sent = nil
        startUpload(id, endpoint: helper.endpoint, session: session)
    }

    /// Removes an attachment from the draft, or stops its upload (a copy the host already stored is swept with the rest).
    func removeAttachment(_ id: String, from session: ChatSession) {
        if let index = session.attachmentUploads.firstIndex(where: { $0.id == id }) {
            session.attachmentUploads.remove(at: index).task?.cancel()
        } else { session.drafts.detach(id) }
        session.attachmentError = nil
    }

    /// Reads, prepares and stores one upload on `endpoint`'s helper. Only removing the chip cancels it; any other
    /// failure (the link dropped, the host refused, the draft is gone) keeps the chip with the reason and Retry.
    private func startUpload(_ id: String, endpoint: HelperWorkspace.Endpoint, session: ChatSession) {
        guard let source = session.attachmentUploads.first(where: { $0.id == id })?.source else { return }
        let task = Task { [weak session] in
            @MainActor func update(_ change: (inout ChatAttachmentUpload) -> Void) {
                guard let session, let index = session.attachmentUploads.firstIndex(where: { $0.id == id }) else { return }
                change(&session.attachmentUploads[index])
            }
            do {
                let prepared = try await Task.detached(priority: .userInitiated) { try source.prepare() }.value
                try Task.checkCancellation()
                update { $0.name = prepared.name; $0.size = prepared.bytes.count; $0.thumbnail = prepared.thumbnail; $0.sent = 0 }
                let progress = ChatAttachmentUpload.Progress { [weak session] fraction in
                    guard let session, let index = session.attachmentUploads.firstIndex(where: { $0.id == id }),
                          session.attachmentUploads[index].uploading else { return }
                    session.attachmentUploads[index].sent = fraction
                }
                let stored = try await Self.put(prepared, endpoint: endpoint, sent: { progress($0) })
                guard let session, let upload = session.attachmentUploads.first(where: { $0.id == id }) else { return }
                try Self.land(stored.attachment(id: id, thumbnail: prepared.thumbnail), upload: upload, endpoint: endpoint, in: session)
            } catch {
                // Removed: the chip is gone, and so is anything to say.
                guard !Task.isCancelled else { return }
                let reason = error is CancellationError ? "The upload was interrupted." : error.localizedDescription
                update { $0.failure = reason; $0.task = nil }
            }
        }
        if let index = session.attachmentUploads.firstIndex(where: { $0.id == id }) { session.attachmentUploads[index].task = task }
    }

    /// A stored attachment into the draft its upload was for. That draft gone (sent, discarded, or replaced by a
    /// restored one) or the conversation now on another host: the chip moves to the current draft with the reason, and
    /// Retry attaches it there.
    static func land(_ attachment: ChatAttachment, upload: ChatAttachmentUpload, endpoint: HelperWorkspace.Endpoint,
                             in session: ChatSession) throws {
        let current = session.drafts.repository.resolvedScope(upload.scope) == session.drafts.scope
        if current, let helper = session.helper, helper.endpoint != endpoint {
            session.retarget(upload.id)
            throw HelperFailure(code: "unavailable", message: "The conversation moved to another host. Retry uploads it there.")
        }
        guard let fitted = session.drafts.attach([attachment], toDraft: upload.draft, scope: upload.scope) else {
            session.retarget(upload.id)
            throw HelperFailure(code: "unavailable", message: "The draft it was for was sent or discarded. Retry attaches it here.")
        }
        session.attachmentUploads.removeAll { $0.id == upload.id }
        if !fitted { session.attachmentError = ChatAttachmentError.tooMany.localizedDescription }
    }

    /// chat.attachment.put on the helper of the conversation's host. Not bound to the chat's subscription: a copy belongs
    /// to the host, and the draft takes it whatever the chat did meanwhile. A remote upload has the Files view's bound
    /// for its size: a copy stored after the timeout is never named by a message and is swept with the rest.
    /// `sent`: the share of the request written to the helper so far (ChatAttachmentUpload.sent), as 019's: written,
    /// not yet received (the protocol has no progress).
    static func put(_ prepared: ChatAttachmentImage.Prepared, endpoint: HelperWorkspace.Endpoint,
                    sent: @escaping @Sendable (Double) -> Void = { _ in }) async throws -> HelperChat.StoredAttachment {
        guard let route = ChatLink.route(endpoint) else { throw HelperFailure(code: "unavailable", message: "This helper does not keep attachments.") }
        let put: @Sendable () async throws -> HelperChat.StoredAttachment = { try await ChatLink.put(route: route, name: prepared.name, bytes: prepared.bytes, sent: sent) }
        guard endpoint.connection != nil else { return try await put() }
        let bound = HelperFilesSource.Bound.bytes(UInt64(prepared.bytes.count))
        return try await SSHTimeout.run(bound.duration ?? .seconds(600), "chat.attachments.put", operation: put)
    }

    /// chat.queue.add for a held row: its text, command flag and attachments.
    static func queue(_ row: ChatQueuedMessage, on helper: HelperChat) async throws -> HelperChat.Queued {
        // Named: the row goes to the conversation it was typed for, never to one that took its place meanwhile.
        try await helper.delivering().queue(row.text, mode: .prompt, command: row.isCommand, attachments: row.attachments.attachmentPaths,
                                        session: row.conversation)
    }

    // Native queue: same states as the old Codex queue, addressed by the helper's opaque id and revision.

    func receiveHelperQueue(_ items: [HelperChat.Queued], session: ChatSession) {
        session.queueError = nil
        if session.queueBusy { session.helperQueueSnapshot = items; return }
        let previous = session.queuedMessages
        var rows: [ChatQueuedMessage] = items.map { native in
            var row = previous.first { $0.native?.id == native.id }
                ?? ChatQueuedMessage(text: native.text, process: session.process,
                                     binding: session.binding, host: session.host, conversation: session.sessionID, generation: session.queueGeneration)
            if let delivery = row.delivery { session.drafts.finish(delivery, success: true); row.delivery = nil }
            row.native = native; row.pending = false
            // A listing from before the host took the row can drop it for a moment: it comes back as a new one.
            if handedOver[session.id]?.contains(native.id) == true { row.handed = true }
            // Attachments show as chips: the text keeps what was typed. A row this Mac handed over keeps its own.
            let placeholders = native.previewAttachments
            row.text = placeholders.isEmpty ? native.text : native.typedText
            row.attachments = ChatAttachment.merge(placeholders, keeping: row.attachments)
            row.process = session.process; row.binding = session.binding; row.host = session.host
            row.conversation = session.sessionID; row.generation = session.queueGeneration
            row.pause = switch native.paused {
            case "stopped": .stopped
            case "uncertain": .uncertain
            case "destination_changed": .destinationChanged
            case "needs_edit": .needsEdit(native.error?.message ?? "Edit this message before sending it.")
            default: nil
            }
            return row
        }
        rows += previous.filter { old in old.held && !rows.contains(where: { $0.id == old.id }) }
        session.queuedMessages = rows
        if let editing = session.editingQueuedID, !rows.contains(where: { $0.id == editing }) {
            session.editingQueuedID = nil; session.editingQueuedDraftID = nil
            session.submissionFailure = "The queued message is no longer pending. Your edit is preserved as a draft."
        }
        if let selected = session.selectedQueuedID, !rows.contains(where: { $0.id == selected }) { session.selectedQueuedID = nil }
        drainQueue(session)
    }

    /// Whether the host holds this conversation's queue, once the agent has named it: in its queue store, or for Codex in
    /// Codex's own. What it holds goes without this Mac.
    func hostHoldsQueue(_ session: ChatSession) -> Bool {
        guard let helper = session.helper, helper.transcript == nil, session.binding != nil else { return false }
        return session.sessionID?.isEmpty == false
    }

    /// Whether this Mac sends `row` itself, once it is first and the agent idle: no queue takes it, or the host refused it.
    func sendsQueued(_ row: ChatQueuedMessage, in session: ChatSession) -> Bool {
        row.local || !hostHoldsQueue(session)
            || ChatDeliveryPolicy.runsFromApp(row.text, isCommand: row.isCommand, nativeQueue: session.helperNativeQueue)
    }

    /// The queue goes on in `delay` seconds and not before, whatever else would move it.
    private func drainQueue(_ session: ChatSession, after delay: Double) {
        let retry = ContinuousClock.now.advanced(by: .seconds(delay))
        session.queueRetryAt = retry
        Task { @MainActor [weak self, weak session] in
            try? await Task.sleep(until: retry)
            guard let self, let session, session.queueRetryAt == retry else { return }
            self.drainQueue(session)
        }
    }

    /// Hand the oldest held row to the host's queue, one at a time and in order. The row
    /// becomes the host's in place once accepted (kept there); one the host refuses stays here
    /// and this Mac sends it itself. True while an upload runs or starts.
    @discardableResult
    func uploadHeldQueue(_ session: ChatSession) -> Bool {
        guard hostHoldsQueue(session), let helper = session.helper else { return false }
        if session.queueBusy { return session.queuedMessages.contains { $0.held && $0.pending } }
        // Pending without an upload running: one cancelled before it started.
        for index in session.queuedMessages.indices where session.queuedMessages[index].held && session.queuedMessages[index].pending {
            session.queuedMessages[index].pending = false
        }
        if let id = session.sendAfterUpload {
            session.sendAfterUpload = nil
            if let row = session.queuedMessages.first(where: { $0.id == id }), row.pause == nil {
                if row.native != nil { mutateHelperQueue(row, session: session, operation: "send"); return true }
                if sendsQueued(row, in: session) { sendNow(session, queuedID: id); return true }
            }
        }
        // Only the first held row, in order: one waiting for review (paused) or for this Mac
        // (local) keeps the rows behind it here, and a row being sent directly is not uploaded.
        guard session.binding != nil, session.editingQueuedID == nil, session.queuedSubmissionID == nil,
              let row = session.queuedMessages.first(where: \.held), !session.removeAfterUpload.contains(row.id),
              !sendsQueued(row, in: session), !row.pending, row.pause == nil, row.matches(session) else { return false }
        // Pending from now on: Stop and Send now see the row is being handed over.
        if let index = session.queuedMessages.firstIndex(where: { $0.id == row.id }) { session.queuedMessages[index].pending = true }
        session.upload = changeHelperQueue(session, message: nil) { session in
            defer { session.upload = nil }
            @MainActor func update(_ change: (inout ChatQueuedMessage) -> Void) {
                if let index = session.queuedMessages.firstIndex(where: { $0.id == row.id }) { change(&session.queuedMessages[index]) }
            }
            // Stopped, sent directly or removed since: nothing goes to the host.
            guard let current = session.queuedMessages.first(where: { $0.id == row.id }), current.held,
                  current.pause == nil, session.queuedSubmissionID != row.id else {
                update { $0.pending = false }
                return
            }
            let added: HelperChat.Queued
            do { added = try await Self.queue(row, on: helper) } catch {
                // Anything but a refusal (a reply lost with the connection, a storage error after the write) may hide an
                // add the host kept and will send: never twice. A refusal stored nothing: one that passes is tried again a
                // little later (this runs again as soon as it failed), and for any other this Mac sends the row itself.
                let refusal = ChatInputNotSent.refusal(error)
                let nothing = error is ChatInputNotSent || !ChatDeliveryPolicy.isQueueUploadUncertain(helperCode: refusal.code)
                session.log(.uploadFailed, code: ChatLog.reason(error))
                var delay: Double?
                update { row in
                    row.pending = false
                    if !nothing { row.pause = .uncertain }
                    // The request reached a helper: a lost connection says nothing about the agent.
                    else if !(error is ChatInputNotSent), ChatDeliveryPolicy.lacksQueue(nativeQueue: session.helperNativeQueue, code: refusal.code,
                                                                                        attempts: row.retry.attempts) { row.local = true }
                    else if refusal.meaning == .passes { delay = row.retry.next(after: refusal.code); row.local = delay == nil }
                    else if refusal.code == "destination_changed" { row.pause = .destinationChanged }
                    else { row.local = true }
                }
                if let delay { self.drainQueue(session, after: delay); return }
                throw error
            }
            self.handOver(row.id, as: added, session: session)
        } failed: { _ in }
        return true
    }

    /// The host's queue took the row `id` as `added`.
    func handOver(_ id: UUID, as added: HelperChat.Queued, session: ChatSession) {
        handedOver[session.id, default: []].insert(added.id)
        guard let index = session.queuedMessages.firstIndex(where: { $0.id == id }) else { return }
        if let delivery = session.queuedMessages[index].delivery { session.drafts.finish(delivery, success: true) }
        session.queuedMessages[index].delivery = nil
        session.queuedMessages[index].native = added
        session.queuedMessages[index].handed = true
        session.queuedMessages[index].pending = false
    }

    /// Edit (and optionally send) a helper-owned row; the editor keeps the draft on failure.
    func updateHelperQueued(_ message: ChatQueuedMessage, session: ChatSession, text: String, send: Bool) {
        guard let helper = session.helper, let native = message.native, native.editable,
              !session.queueBusy, let delivery = session.drafts.prepareDelivery(consume: false) else { return }
        changeHelperQueue(session, message: message.id) { session in
            try await helper.linked().edit(native.id, revision: native.revision, text: text, session: helper.route.session)
            if send {
                // An edit advances the producer's revision; send the row the helper now reports.
                let snapshot = try helper.linked().queued
                guard let current = snapshot.first(where: { $0.id == native.id }) else { throw CancellationError() }
                try await self.startHelperQueued(current, helper: helper, busy: session.busy)
            }
            session.drafts.finish(delivery, success: true)
            session.editingQueuedID = nil; session.editingQueuedDraftID = nil
        } failed: { session in
            session.drafts.forgetDelivery(delivery)
        }
    }

    /// remove, start (resume) or send (now) one helper-owned row.
    func mutateHelperQueue(_ message: ChatQueuedMessage, session: ChatSession, operation: String) {
        guard enabled, sessions[session.id] === session, session.active, message.matches(session),
              !session.queueBusy, let helper = session.helper, let native = message.native else { return }
        var recovery: ChatDraftDelivery?
        if operation == "send", session.busy {
            guard native.editable,
                  let saved = session.drafts.prepareRecovery(ChatDraft(text: native.text, multiline: native.text.contains("\n"))) else { return }
            recovery = saved
        }
        let delivery = recovery
        changeHelperQueue(session, message: message.id) { session in
            if operation == "remove" {
                try await helper.linked().edit(native.id, revision: native.revision, text: nil, session: helper.route.session)
                if session.editingQueuedID == message.id { self.cancelQueuedEdit(session) }
            } else if operation == "start", !session.helperNativeQueue {
                // Resume: core unpauses its held items and drains them when idle.
                try await helper.linked().resume(session: helper.route.session)
            } else {
                try await self.startHelperQueued(native, helper: helper, busy: operation == "send" && session.busy)
            }
            if let delivery { session.drafts.finish(delivery, success: true) }
        } failed: { session in
            if let delivery { session.drafts.finish(delivery, success: false) }
        }
    }

    func reorderHelperQueue(_ rows: [ChatQueuedMessage], session: ChatSession) {
        guard let helper = session.helper else { return }
        let items = rows.compactMap { $0.native?.id }
        changeHelperQueue(session, message: nil) { _ in
            try await helper.linked().order(items, session: helper.route.session)
        } failed: { _ in }
    }

    private func startHelperQueued(_ native: HelperChat.Queued, helper: HelperChat, busy: Bool) async throws {
        let sent = try await helper.linked().start(native.id, revision: native.revision, mode: busy ? .steer : .prompt, session: helper.route.session)
        try sent.confirmed()
    }

    /// Read the host's queue again while this Mac shows rows the host held. A (re)opened chat hears
    /// of a stored queue only when it holds something, so rows the host sent or dropped while this
    /// Mac was away (a lost SSH connection) would stay and refuse every change as `expired`.
    func refreshHelperQueue(_ session: ChatSession) {
        guard let helper = session.helper, helper.transcript == nil,
              session.queuedMessages.contains(where: { $0.native != nil }) else { return }
        changeHelperQueue(session, message: nil) { session in
            // The chat's newest value carries the host's queue as it is (`ChatLink.queued`).
            let snapshot = try helper.linked().queued
            session.helperQueueSnapshot = snapshot
        } failed: { _ in }
    }

    /// Chat was turned off for this conversation: what this Mac handed to the host's queue, or to Codex's own, comes back
    /// here, paused, so nothing goes to the agent without Chat. One the agent already took leaves the queue, and one whose
    /// removal went unanswered may still be sent. `closing`: the helper chat closes after it.
    @discardableResult
    func withdrawQueued(_ session: ChatSession, from helper: HelperChat, closing: Bool) -> Task<Void, Never>? {
        let upload = session.upload
        guard upload != nil || session.queuedMessages.contains(where: \.handed) else {
            if closing { helper.close() }
            return nil
        }
        if closing { helper.receive = nil }
        let task = operations.run(for: session.id) { [weak self, weak session] in
            defer { if closing { helper.close() } }
            // One being handed over just now is the host's once this returns.
            await upload?.value
            for row in session?.queuedMessages.filter(\.handed) ?? [] {
                guard let session, let native = row.native else { continue }
                let back = await Self.takeBack(native, from: helper)
                guard let index = session.queuedMessages.firstIndex(where: { $0.id == row.id }) else { continue }
                session.queuedMessages[index].handed = false
                self?.handedOver[session.id]?.remove(native.id)
                switch back {
                case true?: session.queuedMessages[index].native = nil; session.queuedMessages[index].pause = .destinationChanged
                case false?: session.queuedMessages.remove(at: index)
                case nil: session.queuedMessages[index].pause = .uncertain
                }
            }
        }
        withdrawing[session.id] = (helper.endpoint, task)
        return task
    }

    /// Removes `row` from the host's queue: false when the agent already took it, nil when that is not known. The queue
    /// can have changed since its last value came (Codex counts one revision for all of it): asked again with the newest.
    private static func takeBack(_ row: HelperChat.Queued, from helper: HelperChat) async -> Bool? {
        for attempt in 0..<20 {
            do {
                let link = try helper.linked()
                let current = link.queued.first { $0.id == row.id }
                if attempt > 0, current == nil { return false }
                try await link.edit(row.id, revision: current?.revision ?? row.revision, text: nil, session: helper.route.session)
                return true
            } catch let error as HelperFailure where ["stale", "expired"].contains(error.code) {
                do { try await Task.sleep(for: .milliseconds(100)) } catch { return nil }
            } catch { return nil }
        }
        return nil
    }

    /// Once the messages taken back from `endpoint` are back, or `limit` has passed: its permissions change after that.
    func withdrawn(from endpoint: HelperWorkspace.Endpoint, within limit: Duration) async {
        let taking = withdrawing.filter { $0.value.0 == endpoint }
        guard !taking.isEmpty else { return }
        let timer = Task {
            try await Task.sleep(for: limit)
            for (_, task) in taking.values { task.cancel() }
        }
        for (session, (_, task)) in taking { await task.value; withdrawing[session] = nil }
        timer.cancel()
    }

    /// One queue operation at a time; snapshots arriving meanwhile apply after it.
    @discardableResult
    private func changeHelperQueue(_ session: ChatSession, message: UUID?,
                                   _ body: @escaping @MainActor (ChatSession) async throws -> Void,
                                   failed: @escaping @MainActor (ChatSession) -> Void) -> Task<Void, Never> {
        let helper = session.helper, generation = session.queueGeneration
        session.queueBusy = true; session.queuedSubmissionID = message; session.submissionFailure = nil
        return operations.run(for: session.id) { [weak self, weak session] in
            guard let self, let session else { return }
            let current = { session.helper === helper && session.queueGeneration == generation }
            var expired = false
            do {
                try Task.checkCancellation()
                guard current() else { return }
                try await body(session)
            } catch {
                guard current() else { return }
                failed(session)
                session.submissionFailure = error.localizedDescription
                expired = (error as? HelperFailure)?.code == "expired"
            }
            guard current() else { return }
            session.queueBusy = false; session.queuedSubmissionID = nil
            if let snapshot = session.helperQueueSnapshot {
                session.helperQueueSnapshot = nil
                self.receiveHelperQueue(snapshot, session: session)
            } else { self.drainQueue(session) }
            // The row changed or left on the host meanwhile: show the host's queue as it is now.
            if expired, !session.queueBusy { self.refreshHelperQueue(session) }
        }
    }
}
