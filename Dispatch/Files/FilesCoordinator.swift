import DispatchCore
import Foundation

/// What a tab shows: its terminal, the agent's chat, or files. A presentation choice only: the shell keeps
/// running, the PTY is never resized, nothing is relaunched.
enum TabMode: String, Hashable, Sendable {
    case terminal, chat, files
}

/// Owns every tab's `FilesSession` and the exclusivity between files and chat. Lives on
/// `TerminalRuntime.shared.files`; the mode switch, menus and the files view talk to it.
@MainActor @Observable final class FilesCoordinator {
    private(set) var sessions: [UUID: FilesSession] = [:]
    /// Drag sources and drop targets of the outline; nil until the transfer code installs it, once. Settings ›
    /// Files › Drag and drop off leaves it installed: its `dragEnabled` gates both.
    var dragDelegate: (any FilesDragDelegate)?
    @ObservationIgnored private let chatCoordinator: @MainActor () -> ChatCoordinator?
    /// The preview width last chosen on any tab: every tab without a width of its own lays out at it
    /// (`previewPreference`), so it reaches tabs whose session existed before the choice. In memory only.
    var lastPreviewWidth: CGFloat?
    /// The commit summary's height last chosen on any tab (`detailSummaryPreference`), as `lastPreviewWidth`.
    var lastDetailSummaryHeight: CGFloat?
    /// Closed tabs' views, oldest first, for Restore (FilesCoordinator+Restore.swift).
    @ObservationIgnored var retainedViews: [UUID: RetainedTabView] = [:]
    @ObservationIgnored var retainedOrder: [UUID] = []
    /// Retained views a relaunch restored (`retainLaunched`): kept past `RetainedTabView.limit` until their tabs show.
    @ObservationIgnored var launchedViews: Set<UUID> = []

    init(chat: @escaping @MainActor () -> ChatCoordinator?) {
        chatCoordinator = chat
    }

    var chat: ChatCoordinator? { chatCoordinator() }

    func session(for id: UUID) -> FilesSession {
        if let session = sessions[id] { return session }
        let session = FilesSession(id: id)
        sessions[id] = session
        observe(session)
        return session
    }

    func existing(_ id: UUID) -> FilesSession? { sessions[id] }

    /// A divider drag (or its double-click, nil: the default width again) on `session`, remembered for the tabs that
    /// have not chosen one.
    func choosePreviewWidth(_ width: CGFloat?, for session: FilesSession) {
        if session.previewWidth != width { session.previewWidth = width }
        if lastPreviewWidth != width { lastPreviewWidth = width }
    }

    /// The width `FilesView.layout` starts from: the tab's own choice, else the last one made anywhere, else nil for
    /// the default rule.
    func previewPreference(for session: FilesSession) -> CGFloat? { session.previewWidth ?? lastPreviewWidth }

    /// A drag on the line between a commit's summary and its diff (nil, its double-click: the default again), remembered
    /// for the tabs that have not chosen one.
    func chooseDetailSummaryHeight(_ height: CGFloat?, for session: FilesSession) {
        if session.detailSummaryHeight != height { session.detailSummaryHeight = height }
        if lastDetailSummaryHeight != height { lastDetailSummaryHeight = height }
    }

    /// The height `GitCommitDetailStack` gives the summary at most: the tab's own choice, else the last one made
    /// anywhere, else nil for the default.
    func detailSummaryPreference(for session: FilesSession) -> CGFloat? {
        session.detailSummaryHeight ?? lastDetailSummaryHeight
    }

    func isShowing(_ id: UUID) -> Bool { sessions[id]?.visible == true }

    func mode(for id: UUID) -> TabMode {
        if isShowing(id) { return .files }
        if chat?.sessions[id]?.showChat == true { return .chat }
        return .terminal
    }

    /// Chat can be entered on this tab (an agent runs or ran in it).
    func chatAvailable(_ id: UUID) -> Bool {
        guard let chat else { return false }
        return chat.canEnterChat(chat.session(for: id))
    }

    /// Shows one view and hides the others. `reason` "user" records a manual choice. Entering files on a plain SSH tab,
    /// or chat where no agent ran, does nothing: the switch and menus never offer them.
    func switchMode(_ id: UUID, to mode: TabMode, reason: String = "user") {
        let user = reason == "user"
        switch mode {
        case .files:
            guard isShowing(id) || canShowFiles(id) else { return }
            let files = session(for: id)
            if !files.visible { files.cameFrom = chat?.sessions[id]?.showChat == true ? .chat : .terminal }
            if let chat, let session = chat.sessions[id], session.showChat {
                chat.setChatVisible(false, session: session, reason: "files")
                // The user left chat: discovery must not bring it back over the terminal once files closes.
                if user { session.manualViewChoice = true }
            }
            if !files.visible {
                files.visible = true
                files.focusRequest = System.uuid()
            }
            // The occluded terminal must not keep typing; the files view takes the keyboard on its focus request.
            if let terminal = TerminalRuntime.shared.views[id], terminal.window?.firstResponder === terminal {
                terminal.window?.makeFirstResponder(nil)
            }
        case .chat:
            guard let chat, chatAvailable(id) || chat.sessions[id]?.showChat == true else { return }
            existing(id)?.visible = false
            chat.chooseChat(true, session: chat.session(for: id))
        case .terminal:
            let wasFiles = isShowing(id)
            existing(id)?.visible = false
            if let chat, let session = chat.sessions[id], session.showChat {
                chat.chooseChat(false, session: session)
            } else if let chat, user, wasFiles, let session = chat.sessions[id] {
                // Files hid the chat, so `showChat` is already false; what chat started still gives way to the terminal.
                chat.leaveChat(session)
            } else if wasFiles {
                Task { @MainActor in TerminalRuntime.shared.focusActive() }
            }
        }
    }

    /// ⇧⌘F: the Files tab from any mode (from Commits too, and never the Commits tab a tab last showed); from the Files
    /// tab, back to the mode files was entered from (`leaveFiles`).
    func toggleFiles(_ id: UUID) { toggle(id, tab: .files) }

    /// ⇧⌘L: the Commits tab from any mode (from the Files tab too), and from it back as ⇧⌘F goes back.
    func toggleCommits(_ id: UUID) { toggle(id, tab: .commits) }

    private func toggle(_ id: UUID, tab: FilesTab) {
        if isShowing(id), existing(id)?.tab == tab { return leaveFiles(id) }
        showFiles(id, tab: tab)
    }

    /// Files closes to the mode it was entered from: chat when it came from chat and chat can still show, else the
    /// terminal.
    func leaveFiles(_ id: UUID) {
        guard isShowing(id) else { return }
        let back = existing(id)?.cameFrom == .chat && chatAvailable(id) ? TabMode.chat : .terminal
        switchMode(id, to: back)
    }

    /// ⇧⌘C: chat from any mode (from files too), the terminal from chat.
    func toggleChat(_ id: UUID) {
        guard let chat else { return }
        if isShowing(id) { return switchMode(id, to: .chat) }
        chat.toggle(id)
    }

    /// ⌃⌘3–4, ⇧⌘L and the mode button's menu: files on one of its tabs, from any mode. Commits needs a
    /// repository (or one still resolving: the tab falls back to Files if there is none); outside one nothing changes.
    func showFiles(_ id: UUID, tab: FilesTab) {
        guard isShowing(id) || canShowFiles(id) else { return }
        let files = session(for: id)
        guard files.canShow(tab) else { return }
        files.select(tab)
        switchMode(id, to: .files)
    }

    /// The tab can open files on `tab`: files can show here, and for Changes and Commits the folder is not known to be
    /// outside a repository. A tab that never showed files has resolved nothing yet, so it may.
    func canShowFiles(_ id: UUID, tab: FilesTab) -> Bool {
        (isShowing(id) || canShowFiles(id)) && existing(id)?.canShow(tab) != false
    }

    /// The strip button: terminal → chat → files → terminal, or terminal ⇄ files without an agent.
    func cycle(_ id: UUID) {
        if let next = nextMode(id) { switchMode(id, to: next) }
    }

    /// Where the strip button's click goes from the mode shown: from the terminal to chat where an agent runs or ran,
    /// else to files (except on a plain SSH login); from chat or files back to the terminal. Nil when it can go nowhere
    /// (a plain SSH login without an agent: the button dims).
    func nextMode(_ id: UUID) -> TabMode? { switchState(id).next }

    /// What the strip button shows for this tab.
    func switchState(_ id: UUID) -> ModeSwitchState {
        // With Files off the button is chat's alone, and no host is blamed for files it would not show anyway.
        let host = enabled ? plainSSHHost(id) : nil
        let reachable = chatAvailable(id), leads = reachable && chat.map { $0.chatLeads($0.session(for: id)) } == true
        return ModeSwitchState(mode: mode(for: id), chat: leads, files: enabled && host == nil, host: host, retained: reachable && !leads,
                               tab: existing(id)?.tab ?? .files)
    }

    /// Settings › Features › Files.
    var enabled: Bool { TerminalRuntime.shared.preferences.filesEnabled }

    /// Double ⌃D anywhere in files mode (the list, Commits, a preview), as chat's: an idle agent that can quit
    /// closes the tab and quits; anything else shows the terminal.
    func exitFromFiles(_ id: UUID) {
        if let chat, let agent = chat.sessions[id], chat.quitCommand(agent) != nil { return chat.quitFromChat(agent) }
        switchMode(id, to: .terminal)
    }

    /// Files turned off: the tabs showing it go back to their terminals.
    func leaveFiles() {
        for id in sessions.keys where isShowing(id) { switchMode(id, to: .terminal, reason: "settings") }
    }

    /// Files can show on this tab: Files is on, and the tab is not a plain SSH login with no helper on the host, where
    /// the button dims and explains itself (F1a d). A remote tab with a helper but no Files grant can: the view explains
    /// that.
    func canShowFiles(_ id: UUID) -> Bool { enabled && plainSSHHost(id) == nil }

    /// The host of a plain SSH login in this tab, whose files no helper can list; nil when files can show. The login is
    /// plain when the tab's terminal runs ssh (its own or one typed in it) that Dispatch did not integrate, and no helper
    /// came over that connection or the space's link.
    func plainSSHHost(_ id: UUID) -> String? {
        let runtime = TerminalRuntime.shared
        guard let workspace = runtime.workspace,
              let tab = workspace.spaces.lazy.flatMap(\.tabs).first(where: { $0.id == id }),
              case .ssh(let shell) = runtime.machine(for: tab),
              !runtime.ssh.helperBacked(id),
              // An integrated login still connecting (or reconnecting) gets its helper: the view says it is loading.
              runtime.hosts.integrated(id) != true else { return nil }
        if let host = workspace.hosts.terminals[id]?.host, host != .local, let record = workspace.hosts.records[host] {
            return record.name
        }
        return shell.destination
    }

    // Hooks the files view calls.

    /// The shell printed a prompt: the visible files view refreshes once.
    func shellPrompted(_ id: UUID) { shellPromptedNow(id) }
    /// ⌘R: list the root and the expanded folders again now.
    func refresh(_ id: UUID) { refreshNow(id) }
    // changeDirectory(_:to:) lives in FilesCoordinator+Terminal.swift, paste(_:) in
    // FilesCoordinator+Transfers.swift, the loading in FilesCoordinator+Loading.swift.

    func forget(_ id: UUID) {
        sessions[id] = nil
        FilesOutlineController.forget(id)
        FilesTerminalNotices.shared.clear(id)
    }
}
