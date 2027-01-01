import DispatchCore
import AppKit
import Dictation
import SwiftUI
import Term

@MainActor
final class TerminalRuntime {
    // Avoid resolving the initializer graph in every file that uses the runtime.
    static let shared: TerminalRuntime = TerminalRuntime(answersSSH: true)
    /// The helper client this runtime uses (defaults to `AppHelper.shared`).
    let helper: AppHelper

    /// `answersSSH`: this runtime answers its helper's SSH questions (consent, a login's start and end). The shared
    /// helper's are the shared runtime's alone: another runtime on it (a view's or a test's) must not take them over, as
    /// the hooks hold their runtime weakly and would answer every later login "no grant" once it went. A runtime with a
    /// helper of its own answers that helper's.
    init(helper: AppHelper = .shared, answersSSH: Bool? = nil) {
        self.helper = helper
        if answersSSH ?? (helper !== AppHelper.shared) { installSSHHooks() }
    }

    private func installSSHHooks() {
        let ssh = self.ssh
        helper.context.sshHooks.withLock { hooks in
            hooks.connecting = { [weak ssh] route, scope in ssh?.connecting(route: route, scope: scope) }
            hooks.ended = { [weak ssh] route, why in ssh?.ended(route: route, why: why) }
            hooks.typed = { [weak ssh] route, host, opened in ssh?.typed(route, host: (host, opened)) }
            hooks.consent = { [weak ssh] ask in
                guard let ssh else { return .init(capabilities: nil) }
                return await ssh.consent(ask)
            }
        }
    }
    /// The terminal engine (TerminalBackend.swift), while the runtime runs.
    private(set) var engine: (any TerminalEngine)?
    /// Dispatch's terminal config as Ghostty reads it: the chrome's colors.
    private(set) var config: Config?
    private(set) var error: String?
    private(set) var isResettingSSH = false
    private(set) var views: [UUID: TerminalView] = [:]
    /// Saved text for relaunched local tabs, shown when each one starts its shell (TerminalHistoryStore).
    var restoredHistory: [UUID: String] = [:]
    var chat: ChatCoordinator = ChatCoordinator()
    lazy var files: FilesCoordinator = FilesCoordinator { [weak self] in self?.chat }
    /// What programs in each terminal report about themselves (OSC 7501).
    let programs: ProgramStatusStore = ProgramStatusStore()
    let ssh: SSHCoordinator = SSHCoordinator()
    lazy var hosts: HostCoordinator = HostCoordinator(runtime: self)
    var preferences: Preferences = Preferences()
    /// This Mac's helper and one per SSH link whose remote helper hosts backends.
    private(set) var helpers: [HelperWorkspace.Endpoint: HelperWorkspace] = [:] {
        didSet { workspace?.helpers = helpers }
    }
    /// Draws every helper terminal, whichever helper runs it.
    weak var workspace: Workspace? {
        didSet {
            for helper in helpers.values { helper.bind(workspace) }
            workspace?.helpers = helpers
            workspace?.verticalTabs = preferences.verticalTabs
            workspace?.machineForTab = { [weak self] in self?.machine(for: $0) ?? $0.machine }
            workspace?.owningMachineForTab = { [weak self] in self?.owningMachine(for: $0) ?? $0.machine }
        }
    }

    func machine(for tab: TerminalTab) -> TerminalMachine {
        if let machine = hosts.machine(for: tab.focusedSurfaceID) { return machine }
        return owningMachine(for: tab)
    }

    /// A tab's shown name; an exited agent's read-only transcript no longer names it.
    func label(for tab: TerminalTab, automatic: Bool) -> String {
        tab.displayLabel(automatic: automatic, conversation: liveConversationTitle(tab), agent: agent(of: tab))
    }

    func label(for window: ContainerTab, automatic: Bool) -> String {
        let focused = window.focusedTerminal
        return window.displayLabel(automatic: automatic, conversation: focused.flatMap(liveConversationTitle),
                                   agent: focused.flatMap(agent(of:)))
    }

    func agent(of tab: TerminalTab) -> String? { Self.agent(of: tab, session: chat.sessions[tab.focusedSurfaceID]) }

    /// The tab's agent as its name shows it, as the phone's `MobileTabs.agent(of:)` gives it: the key Chat bound (its
    /// `agentID` says "codex" before it binds), else the one the helper's topology found running there.
    static func agent(of tab: TerminalTab, session: ChatSession?) -> String? {
        if let session, session.binding != nil { return session.agentID }
        return tab.agent
    }

    /// While files shows, what it shows names the tab (`FilesTab.tabName`); else a live agent's conversation title.
    private func liveConversationTitle(_ tab: TerminalTab) -> String? {
        if let name = filesName(tab) { return name }
        let session = chat.sessions[tab.focusedSurfaceID]
        return session?.active == true ? session?.conversationTitle : nil
    }

    private func filesName(_ tab: TerminalTab) -> String? {
        guard let session = files.existing(tab.focusedSurfaceID), session.visible else { return nil }
        // A file selected in the list only previews beside it: the tab is still at the folder. One opened in the list's
        // place (`drilled`) is where the tab is.
        let file = !session.drilled ? nil : session.preview.flatMap { preview -> String? in
            if case .folder = preview.kind { return nil }
            return preview.path
        }
        let commit = session.selectedCommit.flatMap { hash -> String? in
            if let detail = session.commitDetail, detail.commit.hash == hash { return detail.commit.subject }
            return session.log?.commits.first { $0.hash == hash }?.subject
        }
        return session.tab.tabName(file: file, folder: session.root(tabDirectory: tab.directory), home: session.home,
                                   branch: session.status.map(GitChangesText.branch), commit: commit)
    }

    func owningMachine(for tab: TerminalTab) -> TerminalMachine {
        // A multiplexer's terminal belongs to the machine running its server (its space's helper: this Mac,
        // or the SSH link it came over), never to an SSH login started inside it.
        if let space = workspace?.spaces.first(where: { $0.structured && $0.tabs.contains { $0.id == tab.id } }) {
            if let connection = space.remote, let link = ssh.links[connection] { return .ssh(link.launch.shell) }
            if let backend = space.backend, let helper = workspace?.helper(space),
               let machine = helper.sources(backend).compactMap({ hosts.machine(for: $0) ?? ssh.machine(for: $0) }).first {
                return machine
            }
            return .local
        }
        if let machine = ssh.machine(for: tab.id) { return machine }
        return tab.machine
    }

    func start(preferences: Preferences) {
        precondition(!sealed, "The runtime has finished its final shutdown.")
        guard engine == nil, startup == nil else { return }
        do { try SettingsStore.validate(preferences) } catch { self.error = error.localizedDescription; return }
        if stopping != nil, let shutdown {
            startup = Task {
                await shutdown.value
                guard !Task.isCancelled else { return }
                startup = nil
                start(preferences: preferences)
            }
            return
        }
        AppReplay.resume()
        FilesWork.begin()
        error = nil
        var started = false
        defer { if !started { stop() } }
        AppFont.register()
        self.preferences = preferences
        workspace?.verticalTabs = preferences.verticalTabs
        chat.sendWhileWorking = preferences.chatSendWhileWorking
        chat.quickMessages = preferences.chatQuickMessagesShown ? preferences.chatQuickMessages : []
        chat.agentStart = preferences.chatAgentStart
        chat.toolSteps = preferences.chatToolSteps
        hosts.reconnect.automatic = preferences.autoReconnectSSH
        SecureKeyboardEntry.enabled = preferences.secureKeyboardEntry
        if !System.testing {
            ChatViewportTrace.shared.setEnabled(preferences.enableDiagnostics)
            ChatLog.shared.isEnabled = preferences.chatLog
        }
        SidebarThemeStore.shared.current = preferences.resolvedSidebarTheme
        InterfaceFontStore.shared.current = preferences.interfaceFont
        InterfaceFontStore.shared.codeFamily = preferences.fontFamily
        KeyGroupsStore.shared.current = preferences.keyGroups
        LiquidGlassStore.shared.enabled = preferences.liquidGlass
        HostColorStore.shared.choices = preferences.hostColors
        MotionStore.shared.animations = preferences.animations
        HostColorStore.shared.vision = preferences.colorVision
        DictationStore.shared.enabled = preferences.dictationEnabled
        DictationStore.shared.key = preferences.dictationKey
        DictationStore.shared.navigation = preferences.dictationNavigation
        DictationStore.shared.readReplies = preferences.dictationReadReplies
        DictationStore.shared.wakeWords = preferences.dictationWakeWords
        chat.start()
        installFileTransfers()
        let resources = System.resources
        do {
            try ssh.start()
            setenv("GHOSTTY_RESOURCES_DIR", resources.appendingPathComponent("ghostty").path, 1)
        } catch { self.error = error.localizedDescription; return }
        do {
            let text = try makeConfig(preferences), dark = isDark(preferences)
            engine = try SwiftEngine(text, dark: dark)
            let config = SwiftEngine.parse(text, dark: dark)
            self.config = config
            ChatThemeStore.shared.current = ChatTheme(config: config, preferences: preferences)
            helpers[.local] = HelperWorkspace(workspace: workspace)
            started = true
        } catch { self.error = error.localizedDescription }
    }

    /// Programs set the clipboard (OSC 52, kitty clipboard, tmux buffers) in every tab alike, local or remote, as
    /// Settings › General › Security › Programs can copy says: a program relaying a remote one (mosh, docker exec, a local tmux)
    /// can't be told apart from a local one.
    var allowsClipboardWrites: Bool { preferences.allowClipboardWrites }
    var autoApprovesUnsafePastes: Bool { preferences.autoApproveUnsafePastes }

    /// Settings › General › Tabs & spaces › Shell for a new local tab: nil for the login shell, or while its program is missing or
    /// can't run, so a moved shell never leaves tabs that close as they open.
    var shellCommand: String? {
        guard let program = preferences.shellProgram, program.hasPrefix("/"),
              FileManager.default.isExecutableFile(atPath: program) else { return nil }
        return preferences.shell.trimmingCharacters(in: .whitespaces)
    }

    func apply(_ preferences: Preferences) throws {
        let text = try makeConfig(preferences), dark = isDark(preferences)
        try engine?.configure(text, dark: dark)
        let next = SwiftEngine.parse(text, dark: dark)
        config = next
        ChatThemeStore.shared.current = ChatTheme(config: next, preferences: preferences)
        let gitChanged = self.preferences.gitEnabled != preferences.gitEnabled
        self.preferences = preferences
        // Files views drop or resolve their repositories now rather than on the next tick.
        if gitChanged { for id in files.sessions.keys { files.refresh(id) } }
        if !preferences.filesEnabled { files.leaveFiles() }
        workspace?.verticalTabs = preferences.verticalTabs
        chat.sendWhileWorking = preferences.chatSendWhileWorking
        chat.quickMessages = preferences.chatQuickMessagesShown ? preferences.chatQuickMessages : []
        chat.agentStart = preferences.chatAgentStart
        chat.toolSteps = preferences.chatToolSteps
        hosts.reconnect.automatic = preferences.autoReconnectSSH
        SecureKeyboardEntry.enabled = preferences.secureKeyboardEntry
        for helper in helpers.values { helper.claim(preferences.spaces) }
        SidebarThemeStore.shared.current = preferences.resolvedSidebarTheme
        InterfaceFontStore.shared.current = preferences.interfaceFont
        InterfaceFontStore.shared.codeFamily = preferences.fontFamily
        KeyGroupsStore.shared.current = preferences.keyGroups
        LiquidGlassStore.shared.enabled = preferences.liquidGlass
        HostColorStore.shared.choices = preferences.hostColors
        MotionStore.shared.animations = preferences.animations
        DictationStore.shared.enabled = preferences.dictationEnabled
        DictationStore.shared.key = preferences.dictationKey
        DictationStore.shared.navigation = preferences.dictationNavigation
        DictationStore.shared.readReplies = preferences.dictationReadReplies
        DictationStore.shared.wakeWords = preferences.dictationWakeWords
        // Dictation turned off mid-sentence: nothing it hears goes anywhere.
        if !preferences.dictationEnabled { Dictation.shared.cancel() }
        for view in views.values { configureBackground(view) }
    }

    func configureBackground(_ view: TerminalView) {
        guard let config else { return }
        view.setBackground(r: config.background.r, g: config.background.g, b: config.background.b)
    }

    /// Each new terminal's scrollback: 1/64 of this Mac's `memory` (256 MB with 16 GB), bounded so a
    /// single output stream cannot claim gigabytes on high-memory Macs.
    nonisolated static func scrollbackLimit(_ memory: UInt64) -> Int { min(256_000_000, max(50_000_000, Int(clamping: memory / 64))) }

    /// Dispatch's terminal config text (Ghostty's config syntax, read by the Swift terminal).
    func makeConfig(_ settings: Preferences) throws -> String {
        try SettingsStore.validate(settings)
        // A custom scheme by its file's path; one that's gone, Dispatch's own (Settings says which).
        let resolution = ThemeResolution.value(for: settings.resolvedTheme(systemIsDark: systemIsDark)), theme = resolution.value
        // A small app-owned config keeps unsupported standalone Ghostty actions
        // and external command wrappers out of this embedding. no-cursor: the integration's blinking bar at every
        // prompt would override Settings' cursor.
        return """
        term = xterm-256color
        font-family = \(settings.fontFamily)
        font-size = \(TerminalFontScale.size(settings.fontSize, family: settings.fontFamily))
        \(settings.fontLigatures ? "" : "font-feature = \(ChatTypography.noLigatures)")
        theme = \(theme)
        \(settings.usesDefaultColorScheme(systemIsDark: systemIsDark) || resolution.missing ? settings.resolvedSidebarTheme.defaultColorSchemeOverrides : "")
        minimum-contrast = \(settings.textContrast.improves(dark: isDark(settings)) ? 4.5 : 1)
        background-opacity = \(settings.terminalOpacity)
        macos-option-as-alt = \(settings.optionAsAlt.ghostty)
        cursor-style = \(settings.cursor.rawValue)
        \(settings.cursorBlink ? "" : "cursor-style-blink = false")
        \(settings.lineSpacing.cellHeight.map { "adjust-cell-height = \($0)" } ?? "")
        window-padding-x = 10
        window-padding-y = 8
        scrollback-limit-bytes = \(settings.scrollback.limit(automatic: Self.scrollbackLimit(System.machine.memory)))
        \(settings.scrollback.lines.map { "scrollback-limit-lines = \($0)" } ?? "")
        image-storage-limit = \(settings.enableKittyGraphics ? ImageStorage.defaultTotalLimit : 0)
        clipboard-read = ask
        clipboard-write = ask
        vt-xt-checksum-report = false
        shell-integration-features = no-cursor,no-sudo,title,no-ssh-env,no-ssh-terminfo,no-path
        keybind = clear
        keybind = super+c=copy_to_clipboard
        keybind = super+v=paste_from_clipboard
        keybind = super+a=select_all
        keybind = shift+page_up=scroll_page_up
        keybind = shift+page_down=scroll_page_down
        """
    }

    private var systemIsDark: Bool {
        SidebarThemeStore.systemIsDark
    }

    private func isDark(_ settings: Preferences) -> Bool { settings.appTheme.isDark(systemIsDark: systemIsDark) }

    func systemAppearanceDidChange() {
        guard engine != nil, preferences.appTheme == .automatic else { return }
        do { try apply(preferences) }
        catch { self.error = error.localizedDescription }
    }

    /// Every tab is a helper pane drawn by its view (pty.*); its owning helper starts it.
    func view(for tab: TerminalTab) -> TerminalView {
        if let view = views[tab.id] { return view }
        let view = TerminalView(id: tab.id, directory: tab.directory, machine: tab.machine)
        views[tab.id] = view
        if let helper = workspace?.helper(containing: tab.id) {
            helper.prepare(tab)
            helper.constrain(tab)
        }
        return view
    }

    /// A host's backends open as spaces of that SSH link (its route).
    func connect(_ id: SSHConnectionID, tab: UUID, granted: Set<String>, host: HostID,
                 previous: HelperWorkspace? = nil, retained: [HelperWorkspace.Detached] = []) {
        // A host's workspace is its route's: one without a route (ssh.open gave none) has nothing to call.
        guard helpers[.remote(id)].map({ $0.stopped }) ?? true, AppHelper.routes.withLock({ $0[id] }) != nil else { return }
        helpers[.remote(id)] = HelperWorkspace(workspace: workspace, endpoint: .remote(id), granted: granted, host: host, previous: previous, retained: retained)
        prune()
    }

    /// Workspace stops continue after a retired helper leaves `helpers`.
    private var retired: [UInt64: (workspace: HelperWorkspace, stopped: Task<Void, Never>)] = [:]
    private var nextRetired: UInt64 = 0

    @discardableResult
    private func retire(_ helper: HelperWorkspace, retaining: Bool = true) -> Task<Void, Never> {
        let task = helper.stop(retaining: retaining)
        let id = nextRetired
        nextRetired += 1
        retired[id] = (helper, task)
        Task {
            await task.value
            await helper.drain(cancelling: false)
            retired.removeValue(forKey: id)
        }
        return task
    }

    /// When the local helper was restarted lately (restart(_:)); a stop forgets them.
    private var restarted: [ContinuousClock.Instant] = []
    /// At most `limit` restarts within `window`: a helper that keeps ending fails, shown, instead of restarting forever.
    static let restarts = (limit: 3, window: Duration.seconds(60))

    /// The local helper ended under a running workspace (a crash, or a stop that finished after this workspace began): the
    /// workspace is rebuilt on the next helper as a remote reconnect is (`previous`: identities, detached entries, hidden
    /// launchers). tmux spaces import again there; local panes ended with their helper. A stopping runtime has
    /// already stopped its workspaces.
    func restart(_ helper: HelperWorkspace) {
        // Shutdown still lets admitted transfers use their helper; it must not create a workspace that waits on that same shutdown.
        guard stopping == nil, !sealed, helpers[.local] === helper, !helper.stopped else { return }
        let now = ContinuousClock.now
        restarted = restarted.filter { now - $0 < Self.restarts.window } + [now]
        guard restarted.count <= Self.restarts.limit else {
            diagnostic("Helper restart refused: endpoint=local, restarts=\(Self.restarts.limit)")
            return helper.fail(HelperFailure(code: "helper", message: "The local helper keeps ending (\(Self.restarts.limit) restarts within a minute). Quit and reopen Dispatch to start it again."))
        }
        diagnostic("Helper restart: endpoint=local")
        retire(helper)
        // A new helper process: the dead one's ids name nothing there (native panes ended with it; tmux spaces
        // are matched again by the backend's own identity, mux `target`, which is not wired yet: a known gap).
        helper.forgetIDs()
        // Its panes ended with it: their tabs name no node a new helper might number the same.
        helper.endTabs()
        let next = HelperWorkspace(workspace: workspace, previous: helper)
        helpers[.local] = next
        // As the old app showed its helper's end (its tabs kept their last screen): the panes that helper ran ended.
        next.fail(HelperFailure(code: "connection_closed", message: "Helper connection closed."))
    }

    /// The tab showing pane `terminal` of the new helper's workspace on `route` (its mux tree names panes so), else the tab
    /// it still belongs to while hidden (an SSH login a gateway hid: that workspace's tab(of:)).
    func tab(of terminal: UInt64, route: UInt64) -> UUID? {
        workspace?.spaces.flatMap(\.tabs).first { $0.terminal == terminal && workspace?.helper(containing: $0.id)?.route == route }?.id
            ?? helpers.values.first { $0.route == route && !$0.stopped }?.tab(of: terminal)
    }

    /// A lost transport leaves its tabs readable; only a fresh authenticated helper can resume them.
    @discardableResult
    func disconnect(_ id: SSHConnectionID) -> (workspace: HelperWorkspace, stopped: Task<Void, Never>)? {
        guard let helper = helpers[.remote(id)] else {
            return retired.filter { $0.value.workspace.endpoint == .remote(id) }.max { $0.key < $1.key }?.value
        }
        let stopped = retire(helper)
        if helper.disposable { helpers[.remote(id)] = nil }
        return (helper, stopped)
    }

    func prune() {
        helpers = helpers.filter { !$0.value.disposable }
    }

    func close(_ ids: [UUID]) {
        let ids = ids.filter { id in !helpers.values.contains { $0.retains(id) } }
        for id in ids {
            // Kept for Restore of a detached tab, which comes back with the same id (`FilesCoordinator.restoreViews`).
            files.retainView(id)
            ssh.closeTab(id); hosts.close(id); chat.close(id); files.forget(id); programs.close(id); views.removeValue(forKey: id)?.destroy()
        }
        prune()
    }

    var hasActiveSSHConnections: Bool {
        hosts.hasActiveSSHConnections || ssh.hasActiveConnections
    }

    func resetSSHState() async throws {
        guard !isResettingSSH else { return }
        isResettingSSH = true
        defer { isResettingSSH = false }
        let remote = hosts.remoteSurfaces.union(ssh.originSurfaces)
        let tabs = workspace?.spaces.flatMap { space in
            space.tabs.filter { tab in
                if space.remote == nil, let helper = workspace?.helper(space),
                   space.backend.map(helper.external) == true { return false }
                return space.hostID != .local || machine(for: tab) != .local || !remote.isDisjoint(with: tab.surfaceIDs)
            }
        } ?? []
        let terminals = tabs.compactMap { tab -> Task<Void, Never>? in
            guard let space = workspace?.spaces.first(where: { $0.tabs.contains { $0.id == tab.id } }),
                  space.remote == nil, let helper = workspace?.helper(space), let terminal = tab.terminal else { return nil }
            return helper.close(terminal, policy: .terminate)
        }
        hosts.disconnectOrdinarySSH()
        hosts.stop()
        workspace?.updateLayout { next in
            for tab in tabs { _ = next.detachTab(tab.id) }
            if !next.spaces.contains(where: { $0.id == next.selectedSpace }) { next.selectedSpace = next.spaces.first?.id }
            for index in next.spaces.indices { next.spaces[index].hostID = .local }
        }
        close(tabs.flatMap { [$0.id] + $0.surfaceIDs })
        close(Array(remote.subtracting(workspace?.allSurfaceIDs ?? [])))
        let cleanup = ssh.reset()
        SSHStatisticsStore.shared.reset()
        HostBackendCache.shared.resetRemote()
        workspace?.hosts.reset()
        await cleanup.value
        for terminal in terminals { await terminal.value }
        if engine != nil {
            try ssh.start()
            if workspace?.spaces.isEmpty == true { workspace?.newSpace(on: .local, backend: .native) }
        }
    }

    func focusActive() {
        guard let tab = workspace?.activeTab else { return }
        let id = tab.id
        // The open space search keeps the keyboard: a request queued before it opened (a tab mounting, a pane
        // focusing after a detach) would take it back and close the still empty search.
        // So does the sidebar's list while it is moved through.
        let state = (views[id]?.window as? MainWindow)?.state
        guard state?.spaceSearchFocusRequest == nil, state?.sidebarKeyboard.holdsKeyboard != true else { return }
        // Files covers the terminal and takes the keyboard itself, on a focus request (its list, once mounted).
        if files.isShowing(id) {
            files.existing(id)?.focusRequest = System.uuid()
            return
        }
        guard terminalTakesKeyboard(id), let view = views[id], view.isPresented, view.window?.isKeyWindow == true else { return }
        view.window?.makeFirstResponder(view)
    }

    /// Nothing in front of this tab's terminal wants the keyboard: chat and files each take it themselves while they
    /// cover the terminal, and an open find bar keeps it.
    func terminalTakesKeyboard(_ id: UUID) -> Bool {
        chat.sessions[id]?.showChat != true && !files.isShowing(id) && chat.sessions[id]?.terminalSearch.visible != true
    }

    func setActive(_ active: Bool) {
        for view in views.values { view.updateFocus() }
    }

    @discardableResult
    func stop(final: Bool = false) -> Task<Void, Never> {
        // Final shutdown belongs to this owner even after its task finishes; resume explicitly starts another.
        if sealed, let shutdown { return shutdown }
        if final { sealed = true; AppReplay.seal() }
        startup?.cancel()
        startup = nil
        if stopping != nil, let shutdown { return shutdown }
        restarted = []
        let transfers = FilesWork.stop()
        // Transfer aborts and promise cleanup still need their original SSH routes and workspace helpers.
        stopping = "files transfers"
        let task = Task {
            await transfers.value
            let workspaceStops = retired.values.map { $0.workspace.stop() } + helpers.values.map { retire($0, retaining: false) }
            helpers = [:]
            hosts.stop()
            let cleanup = ssh.stop()
            chat.stop()
            close(Array(views.keys))
            engine = nil
            config = nil
            let operations = chat.operations
            // In order; `stopping` names the part still running (the quit deadline reports it).
            let parts: [(String, () async -> Void)] = [
                ("SSH connections", { await cleanup.value }),
                ("chat operations", { await operations.wait() }),
                ("chat integrations", { await self.chat.integrationChanges?.value }),
                ("terminal operations", { for task in workspaceStops { await task.value } }),
                ("pane closes", { await PaneBackend.drain() }),
                ("statistics history", {
                    if final { await SSHStatisticsStore.shared.close(); await HostStats.shared.close() }
                }),
                ("helper processes", { await self.helper.stop() }),
            ]
            for (name, part) in parts { stopping = name; await part() }
            stopping = nil
        }
        shutdown = task
        return task
    }
    /// The part of `stop()` still running, if any.
    private var sealed = false
    private var startup: Task<Void, Never>?
    func resume() {
        precondition(stopping == nil)
        sealed = false
    }
    private(set) var stopping: String?
    private(set) var shutdown: Task<Void, Never>?

    enum RuntimeError: LocalizedError {
        case message(String)
        var errorDescription: String? { if case .message(let value) = self { value } else { nil } }
    }
}

private struct TerminalRuntimeKey: EnvironmentKey {
    static let defaultValue: TerminalRuntime? = nil
}

extension EnvironmentValues {
    var terminalRuntime: TerminalRuntime? {
        get { self[TerminalRuntimeKey.self] }
        set { self[TerminalRuntimeKey.self] = newValue }
    }
}
