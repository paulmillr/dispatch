import DispatchCore
import AppKit
import Quartz
import SwiftUI

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate, NSWindowDelegate, NSMenuItemValidation {
    let workspace: Workspace = Workspace()
    let settings: SettingsStore
    let runtime: TerminalRuntime
    #if DEBUG
    /// `DISPATCH_UPDATE_DEMO=0.1.7` plays that release against the real feed (`UpdateDemo`).
    let updater = AppUpdater(operations: UpdateDemo.operations() ?? .live())
    #else
    let updater = AppUpdater()
    #endif
    private var updateOnQuit = false
    let windowState: WindowState = WindowState()
    var window: NSWindow! {
        // Read the traffic lights once, outside SwiftUI rendering: querying AppKit frames from a body forces reentrant layout.
        didSet {
            (window as? MainWindow)?.state = windowState
            guard let button = window?.standardWindowButton(.zoomButton) else { return }
            windowState.controlsInset = button.convert(button.bounds, to: nil).maxX + 16
        }
    }
    private var settingsWindow: NSWindow?
    /// Recent keystrokes in the Settings window, matched against `AppTheme.nauticalCode`.
    private var settingsKeystrokes = ""
    private var settingsKeyMonitor: Any?
    /// The update offer waiting for a sheet over the main window to end.
    private var pendingUpdateOffer: NSObjectProtocol?
    private var dictationShortcut: DictationShortcut?
    private var appearanceObservation: NSKeyValueObservation?
    private var termination: Task<Void, Never>?
    /// Settings' "Remove Dispatch from this Mac": run once the runtime stopped (true also deletes the app's data).
    var removalOnQuit: Bool?
    /// Settings' Reset: once the runtime stopped, Dispatch's data on this Mac is deleted and the app opens again.
    /// Nothing is saved on the way out, so nothing comes back.
    var resetOnQuit = false
    let hostSessionStore: HostSessionStore?
    private var savedHostSession = false

    private func saveHostSession() {
        guard !savedHostSession, !resetOnQuit, hostSessionStore != nil else { return }
        savedHostSession = true
        persistHostSession(quitting: true)
    }

    /// Terminal output is saved only as the app quits, so a crash or kill never leaves it on disk.
    func persistHostSession(quitting: Bool = false) {
        guard !runtime.isResettingSSH, let hostSessionStore else { return }
        do {
            if settings.values.rememberHosts {
                try hostSessionStore.save(runtime: runtime, history: quitting && settings.values.restoreTerminalOutput)
            } else { try hostSessionStore.clear() }
        } catch { settings.error = "Could not update saved hosts: \(error.localizedDescription)" }
    }

    func resetSSHState() async throws {
        // Fail visibly before disconnecting if the saved state cannot be removed.
        try hostSessionStore?.clear()
        try await runtime.resetSSHState()
        try hostSessionStore?.clear()
    }

    @discardableResult
    func restoreHostSession() -> Bool {
        // Saved output and chats are for this launch only: off the disk before anything can fail.
        let history = hostSessionStore?.terminalHistory.take() ?? [:]
        let chats = hostSessionStore?.savedChats.take() ?? [:]
        guard settings.values.rememberHosts else {
            persistHostSession()
            return false
        }
        guard hostSessionStore?.restore(runtime: runtime) == true else { return false }
        if settings.values.restoreTerminalOutput {
            let surfaces = workspace.allSurfaceIDs
            runtime.restoredHistory = history.filter { surfaces.contains($0.key) }
            // A local multiplexer's tabs are not back yet: their chats wait for them (`FilesCoordinator.restoreViews`).
            runtime.chat.savedChats = chats
            runtime.chat.restoreSaved(present: surfaces)
        }
        return true
    }

    init(settings: SettingsStore = SettingsStore(),
         hostSessionStore: HostSessionStore? = System.testing ? nil : .standard,
         runtime: TerminalRuntime = .shared) {
        self.settings = settings
        self.hostSessionStore = hostSessionStore
        self.runtime = runtime
        super.init()
        let timeout = settings.values.moshServerNetworkTimeout
        runtime.helper.updateSettings { $0.moshServerNetworkTimeout = timeout }
        settings.onSave = { [weak self] preferences in
            self?.updater.setAutomaticUpdates(preferences.automaticUpdates == true)
            ChatViewportTrace.shared.setEnabled(preferences.enableDiagnostics)
            if !System.testing { ChatLog.shared.isEnabled = preferences.chatLog }
            let timeout = preferences.moshServerNetworkTimeout
            self?.runtime.helper.updateSettings { $0.moshServerNetworkTimeout = timeout }
            self?.applyKeyGroups(preferences.keyGroups)
            if !preferences.rememberHosts { self?.persistHostSession() }
            if !preferences.restoreTerminalOutput {
                self?.runtime.restoredHistory = [:]
                self?.runtime.chat.savedChats = [:]
                do {
                    try self?.hostSessionStore?.terminalHistory.remove()
                    try self?.hostSessionStore?.savedChats.remove()
                } catch { self?.settings.error = "Could not delete saved terminal output: \(error.localizedDescription)" }
            }
        }
        HostColorStore.shared.persist = { [weak self] choices in
            guard let self else { return }
            var values = settings.values
            values.hostColors = choices
            do { try settings.save(values) } catch { settings.error = error.localizedDescription }
        }
        workspace.onForgetHost = { [weak self] in self?.persistHostSession() }
        workspace.prefixKeys.table = { [weak self] in self?.prefixTable(for: $0) }
        workspace.prefixKeys.perform = { [weak self] in self?.performPrefix($0, surface: $1) }
        workspace.prefixKeys.reject = { [weak self] in self?.rejectPrefix($0, surface: $1) }
        workspace.prefixKeys.finished = { [weak self] in self?.refreshPrefixTable($0) }
    }

    func updateMinimumContentSize(_ size: NSSize) {
        guard let window, let content = window.contentView else { return }
        window.contentMinSize = size
        guard !windowState.isFullScreen else { return }
        let desired = NSSize(width: max(size.width, content.bounds.width), height: max(size.height, content.bounds.height))
        guard desired != content.bounds.size else { return }
        var frame = window.frame
        let nextSize = window.frameRect(forContentRect: NSRect(origin: .zero, size: desired)).size
        frame.origin.y -= nextSize.height - frame.height
        frame.size = nextSize
        window.setFrame(frame, display: true)
    }

    /// With one space the sidebar hides, unless Settings keeps it. Vertical tabs lists that space's tabs there, so it
    /// hides only while the space has one tab too.
    private var automaticSidebarVisible: Bool {
        guard settings.values.hideSingleSpace, workspace.spaces.count <= 1 else { return true }
        return workspace.verticalTabs && (workspace.current.map { $0.structured ? $0.containers.count : $0.tabs.count } ?? 0) > 1
    }
    var sidebarVisible: Bool {
        windowState.sidebarVisibilityOverride ?? automaticSidebarVisible
    }
    /// The sidebar shown as its column, not the rail: beside the rail the content lays out as with the sidebar hidden
    /// (the strip leading the window carries the sidebar toggle), only narrower.
    var sidebarExpanded: Bool { sidebarVisible && !windowState.showsRail }
    /// The sidebar shown as the rail of spaces.
    var sidebarRail: Bool { sidebarVisible && windowState.showsRail }

    @objc func toggleSidebar() {
        let visible = !sidebarVisible
        // Returning to the automatic state releases the manual exception, so
        // adding/removing spaces can control visibility again.
        windowState.chooseSidebar(visible == automaticSidebarVisible ? nil : visible)
        DispatchQueue.main.async { [runtime] in runtime.focusActive() }
    }

    /// Shows the sidebar as ⌘\ would (the column or the rail, whichever it was), and leaves it shown if it is: the host
    /// mark's click, the mark showing only while the sidebar is hidden.
    func showSidebar() {
        if !sidebarVisible { toggleSidebar() }
    }

    /// The keyboard sheet, the sidebar's, from any pane (Chat included: its Send and Steer are rows there).
    @objc func showKeyboardShortcuts() {
        windowState.shortcutsPresented.toggle()
    }

    @objc func focusSpaceSearch() {
        guard makeRoomForSidebarColumn() else { return }
        windowState.sidebarVisibilityOverride = true
        // The rail has no search field: the column opens for it.
        windowState.sidebarRail = false
        windowState.spaceSearchFocusRequest = System.uuid()
    }

    /// Widens a window too narrow for the sidebar's column, which what was asked for needs. False where it cannot be (a
    /// tiled or full-screen window).
    private func makeRoomForSidebarColumn() -> Bool {
        guard windowState.sidebarSqueezed else { return true }
        guard !windowState.isFullScreen, let window, let content = window.contentView else { return false }
        var frame = window.frame
        frame.size.width += max(0, windowState.sidebarColumnRoom - content.bounds.width)
        if let screen = window.screen?.visibleFrame, frame.maxX > screen.maxX { frame.origin.x = max(screen.minX, screen.maxX - frame.width) }
        window.setFrame(frame, display: true)
        guard content.bounds.width >= windowState.sidebarColumnRoom else { return false }
        windowState.sidebarSqueezed = false
        return true
    }

    /// The keyboard to the sidebar's list (`SidebarKeyboard`), or back from it.
    @objc func focusSidebar() {
        let keyboard = windowState.sidebarKeyboard
        if keyboard.holdsKeyboard {
            keyboard.leave()
            DispatchQueue.main.async { [runtime] in runtime.focusActive() }
            return
        }
        guard makeRoomForSidebarColumn() else { return }
        windowState.sidebarVisibilityOverride = true
        // The rail's discs have no names to move through: the column opens for it.
        windowState.sidebarRail = false
        keyboard.focus()
    }

    lazy var attention = AttentionCoordinator(controller: self)

    @objc func nextAttention() { attention.navigate(1) }
    @objc func previousAttention() { attention.navigate(-1) }

    func applicationDidFinishLaunching(_ notification: Notification) {
        guard !System.testing else { return }
        HostStats.shared.startBackgroundHistory()
        let runtime = self.runtime
        runtime.workspace = workspace
        runtime.start(preferences: settings.values)
        appearanceObservation = NSApp.observe(\.effectiveAppearance) { [weak self] _, _ in
            DispatchQueue.main.async {
                self?.runtime.systemAppearanceDidChange()
                if let self { self.applySidebarTheme(self.settings.values.resolvedSidebarTheme) }
            }
        }
        workspace.defaultDirectory = settings.values.startingFolder
        workspace.spaceOrder = settings.values.spaceOrder
        workspace.verticalTabs = settings.values.verticalTabs
        workspace.onCloseTabs = { [runtime] in runtime.close($0) }
        if restoreHostSession() {
            // Keep restored offline hosts visible; local-only sessions follow the usual sidebar rules.
            if workspace.spaces.contains(where: { $0.hostID != .local }) { windowState.sidebarVisibilityOverride = true }
        } else { workspace.newSpace() }
        // A sidebar shown or hidden with ⌃⌘S stays so after a relaunch.
        if let choice = WindowState.savedSidebarChoice { windowState.sidebarVisibilityOverride = choice }
        window = MainWindow(contentRect: NSRect(x: 0, y: 0, width: 1180, height: 740),
                          styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView], backing: .buffered, defer: false)
        window.title = "Dispatch"
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.backgroundColor = NSColor(settings.values.resolvedSidebarTheme.palette.window)
        window.appearance = NSAppearance(named: settings.values.resolvedSidebarTheme.isDark ? .darkAqua : .aqua)
        window.minSize = NSSize(width: 240, height: 400)
        window.isReleasedWhenClosed = false
        window.delegate = self
        window.center()
        LocalAgentsConsent.noteLaunch(frame: "Dispatch.Local.MainWindow")
        window.setFrameAutosaveName("Dispatch.Local.MainWindow")
        window.contentView = NSHostingView(rootView: MainView(workspace: workspace, settings: settings, controller: self)
            .environment(\.terminalRuntime, runtime))
        buildMenus()
        dictationShortcut = DictationShortcut { [weak self] in self?.dictationTarget() }
        VoiceNavigation.shared.startTracking()
        VoiceNavigation.shared.sidebar = { [weak self] visible in
            guard let self else { return false }
            if visible != self.sidebarVisible { self.toggleSidebar() }
            return self.sidebarVisible
        }
        attention.start()
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        DispatchQueue.main.async { runtime.focusActive() }
        let window = window!
        updater.onReady = { [weak self] in self?.offerUpdate() }
        updater.sweep()
        updater.onRestart = { [weak self] in
            self?.updateOnQuit = true
            NSApp.terminate(nil)
        }
        Task {
            await LocalAgentsConsent.start(over: window, chat: runtime.chat, settings: settings)
            updater.setAutomaticUpdates(settings.values.automaticUpdates == true)
        }
        // The removed Review tab's comments, which quoted the user's code: nothing reads them any more.
        Task { try? await System.remove(Home.support.appendingPathComponent("reviews.json")) }
    }

    /// What the voice key shortcut dictates into: the main window's active pane's chat while it shows, else
    /// "Dispatch, …" commands (with Navigate by voice on).
    private func dictationTarget() -> DictationShortcut.Target? {
        guard NSApp.keyWindow === window else { return nil }
        if let id = workspace.activeSurfaceID, !runtime.files.isShowing(id),
           let session = runtime.chat.sessions[id], session.showChat {
            return session.waitingForAnswer ? nil : .chat(session)
        }
        return DictationStore.shared.navigation ? .commands : nil
    }

    func applicationDidBecomeActive(_ notification: Notification) {
        SecureKeyboardEntry.active = true
        runtime.setActive(true)
    }
    func applicationDidResignActive(_ notification: Notification) {
        SecureKeyboardEntry.active = false
        runtime.setActive(false)
    }
    func windowDidBecomeKey(_ notification: Notification) {
        runtime.setActive(true)
    }

    func windowDidResignKey(_ notification: Notification) { runtime.setActive(false) }
    func windowWillEnterFullScreen(_ notification: Notification) { windowState.isFullScreen = true }
    func windowDidExitFullScreen(_ notification: Notification) {
        windowState.isFullScreen = false
        DispatchQueue.main.async { [runtime] in runtime.focusActive() }
    }
    func windowDidFailToEnterFullScreen(_ window: NSWindow) { windowState.isFullScreen = false }
    // Full-screen transitions use temporary AppKit windows. Only an explicit
    // close of our main window should end the application session.
    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }
    /// AppKit waits for a `.terminateLater` reply in a nested event loop that runs neither main-queue blocks nor
    /// main-actor tasks (measured on macOS 27: `DispatchQueue.main.async` and `Task { @MainActor }` both wait until the
    /// reply), so the cleanup `requestTermination` awaits could never finish there and the app sat in that loop
    /// for days at 1% CPU. The user's quit is refused at once instead, the cleanup runs on the outer loop (the window
    /// is already gone), and the quit is repeated when it ends, then granted. A quit the system sends for a logout,
    /// shutdown or restart (the quit event names its reason) cannot be refused without refusing the logout: the
    /// session is saved and the quit granted at once, the processes end with the session anyway.
    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        if terminationGranted { return .terminateNow }
        if Self.systemQuit {
            // The one thing a logout waits for: unsaved edits, which nothing keeps.
            let edits = runtime.files.unsavedEdits(in: Array(workspace.allTabIDs))
            if !edits.isEmpty, !Self.confirmClose(.quit, programs: nil, edits: edits, in: window) { return .terminateCancel }
            saveHostSession()
            ChatDraftRepository.shared.flush()
            AppLocalStores.checkpointAndClose()
            return .terminateNow
        }
        let reply = requestTermination { [weak self] allowed in
            guard allowed, let self else { return }
            terminationGranted = true
            sender.terminate(nil)
        }
        return reply == .terminateLater ? .terminateCancel : reply
    }
    private var terminationGranted = false
    /// Whether the quit being handled came from loginwindow (logout, shutdown, restart): the quit Apple event then
    /// carries a reason; the Dock's and AppleScript's carry none.
    private static var systemQuit: Bool {
        guard let event = NSAppleEventManager.shared().currentAppleEvent,
              event.eventClass == AEEventClass(kCoreEventClass), event.eventID == AEEventID(kAEQuitApplication)
        else { return false }
        // keyAEQuitReason ('why?', AERegistry.h: kAELogOut, kAEReallyLogOut, kAEShowRestartDialog, kAEShowShutdownDialog)
        // is not imported into Swift.
        return event.attributeDescriptor(forKeyword: AEKeyword(0x7768_793F)) != nil
    }
    func requestTermination(reply: @escaping @MainActor (Bool) -> Void) -> NSApplication.TerminateReply {
        guard termination == nil else { return .terminateLater }
        guard confirmClosing(Array(workspace.allTabIDs), .quit, detaching: true) else {
            removalOnQuit = nil; updateOnQuit = false; resetOnQuit = false
            return .terminateCancel
        }
        if resetOnQuit {
            // Nothing may install this Mac's hooks again while Dispatch quits; Reset removes them after.
            let chat = runtime.chat
            for launch in chat.listedLaunches { chat.setLocalHooks(launch.key, allowed: false) }
        }
        saveHostSession()
        // Unmount terminal views before stopping the runtime, then keep AppKit
        // alive until private SSH masters and their mailbox paths are released.
        window?.orderOut(nil); window?.contentView = nil
        settingsWindow?.close()
        let cleanup = runtime.stop(final: true)
        // Quit waits for the cleanup, not forever: a release that never finishes must not keep the
        // app open in AppKit's terminate loop (a test host stayed there).
        let (finished, finish) = AsyncStream<Void>.makeStream()
        var cleanupCompleted = false
        let runtime = self.runtime
        let deadline = Task {
            try? await Task.sleep(for: .seconds(10))
            guard !Task.isCancelled else { return }
            let part = runtime.stopping ?? "unknown"
            FileHandle.standardError.write(Data("Quit: runtime cleanup still running after 10 s (\(part))\n".utf8))
            finish.finish()
        }
        Task { await cleanup.value; cleanupCompleted = true; deadline.cancel(); finish.finish() }
        termination = Task {
            for await _ in finished {}
            if updateOnQuit, removalOnQuit == nil, !resetOnQuit {
                do {
                    guard cleanupCompleted else { throw UpdateFailure("Terminal cleanup did not finish in time to install the update.") }
                    try await updater.installOnQuit()
                }
                catch {
                    let alert = NSAlert()
                    alert.messageText = "The update could not be installed"
                    alert.informativeText = error.localizedDescription + "\n\nDispatch will quit. Open it again to retry the update."
                    alert.runModal()
                }
            }
            await updater.stop()
            await SafetyHistory.shared.flush()
            // Dispatch's helpers here have stopped, so the removal is not refused or undone.
            if resetOnQuit { await DispatchRemoval.resetLocal() }
            else if let data = removalOnQuit { await DispatchRemoval.finishLocal(data: data) }
            reply(true)
        }
        return .terminateLater
    }
    func applicationWillTerminate(_ notification: Notification) {
        saveHostSession()
        attention.stop()
        HostStats.shared.stop()
        runtime.stop(final: true)
        ChatDraftRepository.shared.flush()
        AppLocalStores.checkpointAndClose()
        ChatAttachmentPreview.shared.removeAll()
    }
    // Quick Look: the responder chain ends here, so the attachment preview takes the panel through the app delegate.
    override func acceptsPreviewPanelControl(_ panel: QLPreviewPanel!) -> Bool { ChatAttachmentPreview.shared.acceptsControl }
    override func beginPreviewPanelControl(_ panel: QLPreviewPanel!) { ChatAttachmentPreview.shared.begin(panel) }
    override func endPreviewPanelControl(_ panel: QLPreviewPanel!) { ChatAttachmentPreview.shared.end(panel) }
    func windowShouldClose(_ sender: NSWindow) -> Bool {
        guard sender === window else { return true }
        guard confirmClosing(Array(workspace.allTabIDs), .quit, detaching: true) else { return false }
        saveHostSession()
        // A window close ends the client presentation; multiplexer sessions survive.
        workspace.spaces.map(\.id).forEach { workspace.detachSpace($0) }
        settingsWindow?.close()
        DispatchQueue.main.async { NSApp.terminate(nil) }
        return true
    }

    /// Closing tabs (or quitting) asks first while a process runs in them, a copy in Files is still under way or a file
    /// edited there has unsaved edits.
    func confirmClosing(_ ids: [UUID], _ subject: CloseSubject, detaching: Bool = false) -> Bool {
        let programs = runningPrograms(ids, detaching: detaching)
        let copies = FileTransferEngine.shared.running(in: Set(ids))
        let edits = runtime.files.unsavedEdits(in: ids)
        guard programs != nil || copies > 0 || !edits.isEmpty else { return true }
        return Self.confirmClose(subject, programs: programs, copies: copies, edits: edits, in: window)
    }

    /// What a close confirmation names: one tab, one space, or quitting (⌘Q and the window's close button).
    enum CloseSubject {
        case tab(String), space(String), quit

        var isQuit: Bool { if case .quit = self { true } else { false } }
    }

    /// Asks before ending running work, naming it and the action ("Close “api”?", "Quit Dispatch?"); true: go ahead. A
    /// sheet on `window` while it shows, else a modal alert; either way it returns once answered. `programs` nil: no
    /// process runs, only `copies` in Files or files with unsaved `edits`.
    static func confirmClose(_ subject: CloseSubject, programs: [String]?, copies: Int = 0, edits: [String] = [],
                             in window: NSWindow?) -> Bool {
        let text = closeConfirmation(subject, programs: programs, copies: copies, edits: edits)
        let alert = NSAlert()
        alert.messageText = text.message
        alert.informativeText = text.information
        alert.addButton(withTitle: "Cancel")
        alert.addButton(withTitle: text.action).hasDestructiveAction = true
        alert.window.identifier = NSUserInterfaceItemIdentifier(closeConfirmationIdentifier)
        return runSheet(alert, in: window) == .alertSecondButtonReturn
    }

    /// The close question's words for the processes still running (nil: none) and the copies in Files a close would
    /// stop, and the files whose unsaved edits it would lose. A copy stopped keeps the files it already wrote
    /// (`FileTransferRow.cancelHelp`).
    static func closeConfirmation(_ subject: CloseSubject, programs: [String]?, copies: Int, edits: [String] = [])
        -> (message: String, information: String, action: String) {
        let named = (programs ?? []).filter { !$0.isEmpty }.map { "“\($0)”" }
        let list = named.count > 3 ? named.prefix(3).joined(separator: ", ") + " and \(named.count - 3) more"
            : named.count > 1 ? named.dropLast().joined(separator: ", ") + " and " + named.last! : named.first
        let running = list.map { "\($0) \(named.count > 1 ? "are" : "is") still running" } ?? "A process is still running"
        let them = named.count > 1 ? "them" : "it"
        let copiesText = copies == 1 ? "1 copy" : "\(copies) copies"
        let message: String, place: String, ending: String, action: String
        switch subject {
        case .tab(let name):
            (message, place, ending, action) = ("Close “\(name)”?", "this tab", "Closing the tab", "Close")
        case .space(let name):
            (message, place, ending, action) = ("Close space “\(name)”?", "this space", "Closing the space", "Close")
        case .quit:
            (message, place, ending, action) = ("Quit Dispatch?", "Dispatch's tabs", "Quitting", "Quit")
        }
        let copyNote = copies == 1 ? "A copy in Files is still running" : "\(copiesText) in Files are still running"
        var information: String
        switch (programs != nil, copies > 0) {
        case (true, true):
            information = "\(running) in \(place), and \(copiesText) in Files. \(ending) ends \(them) and stops "
                + "\(copies == 1 ? "the copy" : "the copies"). Files already copied stay."
        case (false, true):
            information = "\(copyNote). \(ending) stops \(copies == 1 ? "it" : "them"). Files already copied stay."
        case (false, false) where !edits.isEmpty:
            information = ""
        default:
            information = "\(running) in \(place). \(ending) ends \(them)."
        }
        if let file = edits.first {
            let files = edits.count == 1 ? "“\(file)” has" : "\(edits.count) files have"
            information += (information.isEmpty ? "" : " ") + "\(files) unsaved edits, which are lost."
        }
        let tmux = subject.isQuit && (programs != nil || copies > 0) ? " tmux sessions keep running." : ""
        return (message, information + tmux, action)
    }

    /// The close confirmation's window, for tests that answer it.
    static let closeConfirmationIdentifier = "close-confirmation"

    /// An alert as a sheet on `window`, waited for as a modal alert is (callers such as `windowShouldClose` and the quit
    /// need the answer before they return); a modal alert when the window is hidden or already has a sheet.
    static func runSheet(_ alert: NSAlert, in window: NSWindow?) -> NSApplication.ModalResponse {
        guard let window, window.isVisible, !window.isMiniaturized, window.attachedSheet == nil else { return alert.runModal() }
        var running = true
        alert.beginSheetModal(for: window) { response in
            if running { NSApp.stopModal(withCode: response) }
        }
        let response = NSApp.runModal(for: alert.window)
        running = false
        // Stopped from outside (a test answering it): the sheet is still attached.
        if alert.window.sheetParent != nil { window.endSheet(alert.window, returnCode: response) }
        return response
    }

    /// What closing these tabs would end, or nil when nothing needs asking: an empty list when something runs that this
    /// Mac cannot name. A tab is busy when its program is not at a shell prompt, or when its tty has other processes
    /// (a job stopped with ⌃Z or sent to the background), as the helper checks a single tab's close.
    /// Detaching a multiplexer session preserves its work. A parked SSH launcher
    /// has no active SSH channel to interrupt; the renderer still sees the launcher
    /// as a foreground command, so its generic process check is insufficient.
    func runningPrograms(_ ids: [UUID], detaching: Bool = false) -> [String]? {
        let runtime = self.runtime
        let kept = Set(workspace.spaces.filter(\.structured).flatMap(\.tabs).map(\.id))
        let tabs = workspace.spaces.flatMap(\.tabs)
        var busy = false, names: [String] = []
        for id in ids {
            guard let tab = tabs.first(where: { $0.id == id }) else { continue }
            if detaching, kept.contains(id) { continue }
            // Closing a multiplexer client's tab (an attach, or a restore waiting for it) ends only
            // that client; the server keeps its work.
            if workspace.helpers.values.contains(where: { $0.controls(id) }) { continue }
            for surfaceID in tab.surfaceIDs {
                guard runtime.hosts.reconnect.state(for: surfaceID) == nil, let view = runtime.views[surfaceID],
                      let surface = view.surface else { continue }
                let jobs = view.jobs ?? []
                guard surface.needsConfirmQuit || !jobs.isEmpty else { continue }
                busy = true
                for name in jobs where !names.contains(name) { names.append(name) }
            }
        }
        return busy ? names : nil
    }

    func needsCloseConfirmation(_ ids: [UUID], detaching: Bool = false) -> Bool { runningPrograms(ids, detaching: detaching) != nil }

    /// Explicit Detach always preserves the native server, even at an idle prompt.
    func detachTab(_ id: UUID) {
        if workspace.helper(containing: id) != nil, workspace.spaces.flatMap(\.tabs).first(where: { $0.id == id })?.terminal != nil {
            workspace.closeTab(id, policy: .detach)
            return
        }
        let name = workspace.spaces.flatMap(\.tabs).first { $0.id == id }.map { workspace.liveTab($0.id)?.label ?? $0.label } ?? "Terminal"
        if confirmClosing([id], .tab(name), detaching: true) { workspace.closeTab(id) }
    }

    /// The user's Close Tab (⌘W, a tab's ×, its menu), as the phone's: a tab whose every pane runs an agent with its
    /// turn over ends at once; a server's tab (tmux) asks the helper first and ends verified-idle work, else
    /// asks Terminate or Detach (`closeServerTab`); the app's own shells close through the helper's policy, which asks
    /// before ending a busy one (`HelperWorkspace.close`).
    func closeTab(_ id: UUID) {
        guard let tab = workspace.spaces.flatMap(\.tabs).first(where: { $0.id == id }) else { return }
        if let helper = workspace.helper(containing: id), let terminal = tab.terminal {
            if Self.agentsFinished(tab.surfaceIDs, chat: runtime.chat) { return workspace.closeTab(id, policy: .terminate) }
            if helper.serverNode(terminal) {
                closeServerTab(helper, node: terminal, name: workspace.liveTab(id)?.label ?? tab.label, terminals: tab.surfaceIDs)
                return
            }
            // A parked helper launcher is the login, not running work (spec "Server over server", "helper interfaces"). Match
            // runningPrograms: only skip the helper's busy check when every surface is waiting for reconnect.
            let parked = tab.surfaceIDs.allSatisfy { runtime.hosts.reconnect.state(for: $0) != nil }
            workspace.closeTab(id, policy: parked ? nil : .prompt)
            return
        }
        detachTab(id)
    }

    /// Window tabs of any structured space; helper containers close as `closeTab`'s.
    func closeWindow(_ id: UUID) {
        if workspace.helpers.values.contains(where: { $0.dismiss(id) }) { return }
        if let container = workspace.spaces.flatMap(\.containers).first(where: { $0.id == id && $0.gone }) {
            return workspace.removeGone(Set(container.terminals.map(\.id)))
        }
        guard let container = workspace.spaces.flatMap(\.containers).first(where: { $0.id == id }),
              let helper = workspace.helper(containing: id) else { return }
        let terminals = container.terminals.flatMap(\.surfaceIDs), node = container.node
        if Self.agentsFinished(terminals, chat: runtime.chat) { helper.close(node, policy: .terminate); return }
        if helper.serverNode(node) {
            let name = runtime.label(for: container, automatic: settings.values.automaticTabNames)
            closeServerTab(helper, node: node, name: name, terminals: terminals)
            return
        }
        helper.close(node, policy: .prompt)
    }

    /// A server's tab, as the phone's Close. It goes at once, as every close; then the helper checks it without closing
    /// anything (`mux.dismiss` with `check`): verified idle, it closes through `prompt` (which detaches instead should work
    /// have started since); busy, or not known (a host out of reach), it asks "Close “name”?" naming what runs, with
    /// Terminate, Detach and Cancel (which shows the tab again).
    private func closeServerTab(_ helper: HelperWorkspace, node: UInt64, name: String, terminals: [UUID]) {
        helper.close(node, policy: .prompt, deciding: { [weak self, weak helper] in
            guard let helper else { return nil }
            if await helper.idle(node) == true { return .prompt }
            let sessions = terminals.compactMap { self?.runtime.chat.sessions[$0] }.filter { $0.active && !$0.agentExited }
            let message = Self.closeQuestion(
                agent: sessions.first.map { $0.helperTitle ?? "The agent" }, working: sessions.contains(where: \.busy),
                waiting: sessions.contains { $0.waitingForAnswer || $0.approvals.contains(where: \.pending) })
            switch Self.askTerminateOrDetach(tab: name, message: message, in: self?.window) {
            case .terminate: return .terminate
            case .detach: return .detach
            case .cancel: return nil
            }
        })
    }

    /// Every one of these terminals runs an agent whose turn is over (Chat knows it live: attached, not working, no
    /// approval or question waiting for you), so Close ends them without asking, as the phone's does. A terminal
    /// without an agent, or an agent working or waiting, leaves it to the helper's check.
    static func agentsFinished(_ terminals: [UUID], chat: ChatCoordinator = TerminalRuntime.shared.chat) -> Bool {
        return !terminals.isEmpty && terminals.allSatisfy { id in
            guard let session = chat.sessions[id], session.active, !session.agentExited else { return false }
            return !session.busy && !session.approvals.contains { $0.pending } && !session.waitingForAnswer
        }
    }

    /// What a server's busy tab runs, for its close question: the agent by its name and state, else nothing named (a
    /// window's name is no program's: a tmux window can be named after a host). The phone's
    /// words (`TabsCloseCopy`), with Detach on the question.
    static func closeQuestion(agent: String?, working: Bool, waiting: Bool) -> String {
        let running: String
        if let agent {
            running = working ? "\(agent) is still working." : waiting ? "\(agent) is waiting for you." : "\(agent) is still running."
        } else {
            running = "Something is still running in it."
        }
        return running + " Terminating ends it; Detach keeps it running on the server."
    }

    enum CloseChoice { case terminate, detach, cancel }

    /// A server's busy tab: "Close “name”?" with Terminate (destructive), Detach and Cancel (the default). A sheet on
    /// `window` while it shows, as `confirmClose`.
    static func askTerminateOrDetach(tab name: String, message: String, in window: NSWindow?) -> CloseChoice {
        let alert = NSAlert()
        alert.messageText = "Close “\(name)”?"
        alert.informativeText = message
        alert.addButton(withTitle: "Cancel")
        alert.addButton(withTitle: "Terminate").hasDestructiveAction = true
        alert.addButton(withTitle: "Detach")
        alert.window.identifier = NSUserInterfaceItemIdentifier(closeConfirmationIdentifier)
        switch runSheet(alert, in: window) {
        case .alertSecondButtonReturn: return .terminate
        case .alertThirdButtonReturn: return .detach
        default: return .cancel
        }
    }

    /// Explicit Detach keeps the window running on its server and lists it as detached.
    func detachWindow(_ id: UUID) {
        if let container = workspace.spaces.flatMap(\.containers).first(where: { $0.id == id && $0.gone }) {
            return workspace.removeGone(Set(container.terminals.map(\.id)))
        }
        if let container = workspace.spaces.flatMap(\.containers).first(where: { $0.id == id }) {
            workspace.helper(containing: id)?.close(container.node, policy: .detach)
        }
    }

    func terminateWindow(_ id: UUID) {
        if let container = workspace.spaces.flatMap(\.containers).first(where: { $0.id == id && $0.gone }) {
            return workspace.removeGone(Set(container.terminals.map(\.id)))
        }
        if let container = workspace.spaces.flatMap(\.containers).first(where: { $0.id == id }) {
            if confirmTermination("tab “\(container.name)”") { workspace.helper(containing: id)?.close(container.node, policy: .terminate) }
        }
    }

    func closeSpace(_ id: UUID) {
        guard let space = workspace.spaces.first(where: { $0.id == id }) else { return }
        // Multiplexer sessions keep running when their space closes.
        if space.structured { workspace.detachSpace(id) }
        else if confirmClosing(space.tabs.map(\.id), .space(workspace.liveName(space))) { workspace.closeSpace(id) }
    }

    private func confirmTermination(_ subject: String) -> Bool {
        let alert = NSAlert()
        alert.messageText = "Terminate \(subject)?"
        alert.informativeText = "This ends its server windows or panes and the processes running inside them. To keep work running, use Detach."
        alert.addButton(withTitle: "Cancel")
        alert.addButton(withTitle: "Terminate")
        return alert.runModal() == .alertSecondButtonReturn
    }

    func terminateSpace(_ id: UUID) {
        guard let space = workspace.spaces.first(where: { $0.id == id }),
              confirmTermination("space “\(space.name)”") else { return }
        workspace.closeSpace(id, policy: .terminate)
    }

    func terminatePane(_ id: UUID) {
        guard let terminal = workspace.spaces.flatMap(\.tabs).first(where: { $0.id == id })?.terminal,
              confirmTermination("pane") else { return }
        workspace.helper(containing: id)?.close(terminal, policy: .terminate)
    }

    func rename(title: String, value: String, apply: (String) -> Void) {
        let alert = NSAlert()
        alert.messageText = title
        let input = NSTextField(string: value)
        input.frame = NSRect(x: 0, y: 0, width: 280, height: 24)
        alert.accessoryView = input
        alert.addButton(withTitle: "Rename")
        alert.addButton(withTitle: "Cancel")
        alert.window.initialFirstResponder = input
        if alert.runModal() == .alertFirstButtonReturn { apply(input.stringValue) }
        runtime.focusActive()
    }

    @objc func newSpace() { workspace.newSpace() }
    @objc func newLocalSpace() { workspace.newSpace(on: .local) }
    /// Detaches the current multiplexer session (its space leaves, its work keeps running).
    @objc func detachCurrent() {
        if let space = workspace.current, space.structured { workspace.detachSpace(space.id) }
    }
    @objc func newTab() { workspace.newTab() }
    @objc func closeCurrentTab() {
        if let settingsWindow, NSApp.keyWindow === settingsWindow { settingsWindow.close(); return }
        if workspace.current?.structured == true, let window = workspace.current?.activeWindow { closeWindow(window.id); return }
        if let id = workspace.activeTab?.id { closeTab(id) }
    }
    @objc func closeCurrentSpace() {
        if let settingsWindow, NSApp.keyWindow === settingsWindow { settingsWindow.close(); return }
        if let id = workspace.selectedSpace { closeSpace(id) }
    }
    @objc func splitColumns() { workspace.splitPane(.columns) }
    @objc func splitRows() { workspace.splitPane(.rows) }
    @objc func mergePanes() { workspace.mergeSplit() }
    @objc func nextTab() { workspace.cycleTab(1) }
    @objc func previousTab() { workspace.cycleTab(-1) }
    @objc func nextSpace() { workspace.cycleSpace(1) }
    @objc func previousSpace() { workspace.cycleSpace(-1) }
    @objc func selectNumberedItem(_ sender: NSMenuItem) { workspace.selectNumberedItem(at: sender.tag) }
    @objc func nextPane() { workspace.cyclePane(1) }
    @objc func previousPane() { workspace.cyclePane(-1) }
    @objc func selectSpace(_ sender: NSMenuItem) {
        workspace.selectSpace(at: sender.tag)
    }
    @objc func renameSpace() {
        guard let current = workspace.current else { return }
        rename(title: "Rename space", value: current.name) { workspace.renameSpace(current.id, to: $0) }
    }
    @objc func renameTab() {
        if workspace.current?.structured == true, let window = workspace.current?.activeWindow {
            rename(title: "Rename tab", value: window.name) { [workspace] in workspace.renameWindow(window.id, to: $0) }
            return
        }
        guard let tab = workspace.activeTab else { return }
        rename(title: "Rename tab", value: tab.label) { workspace.updateTab(tab.id, customTitle: $0) }
    }
    @objc func moveTabToNextPane() {
        guard let space = workspace.current, let tab = space.activeTab,
              space.layout.paneIDs.count > 1,
              let index = space.layout.paneIDs.firstIndex(of: space.focusedPane) else { return }
        workspace.moveTab(tab.id, to: space.layout.paneIDs[(index + 1) % space.layout.paneIDs.count])
    }
    @objc func toggleChat() {
        guard NSApp.keyWindow === window, let id = workspace.activeSurfaceID else { return }
        runtime.files.toggleChat(id)
    }
    @objc func toggleFiles() {
        guard NSApp.keyWindow === window, let id = workspace.activeSurfaceID else { return }
        runtime.files.toggleFiles(id)
    }
    /// ⇧⌘F and ⌃⌘3 work on any tab but a plain SSH login (whose files no helper lists), and leave a files view shown.
    func filesMenuEnabled(_ tab: TerminalTab?) -> Bool {
        guard let id = tab?.focusedSurfaceID else { return false }
        let files = runtime.files
        return files.isShowing(id) || files.canShowFiles(id)
    }
    /// ⌥⌘P: files one view at a time, or the list with its detail (`FilesSession.toggleViews`).
    @objc func togglePreview() {
        guard NSApp.keyWindow === window, let id = workspace.activeSurfaceID,
              let files = runtime.files.existing(id), files.visible else { return }
        files.toggleViews()
    }
    /// The active tab's files view, while it edits a file.
    private var editingFiles: FilesSession? {
        guard NSApp.keyWindow === window, let id = workspace.activeSurfaceID, let files = runtime.files.existing(id),
              files.visible, files.tab == .files, files.editor != nil else { return nil }
        return files
    }
    /// ⌘S: the file being edited in the active tab (`FilesSession.saveEdit`).
    @objc func saveEditedFile() { editingFiles?.saveEdit() }
    /// ⌃⌘1…4 from any mode: the terminal, chat (where an agent runs or ran), then files on its Files or Commits tab
    /// (`modeTab`).
    @objc func showMode(_ sender: NSMenuItem) {
        guard NSApp.keyWindow === window, let id = workspace.activeSurfaceID else { return }
        let files = runtime.files
        switch sender.tag {
        case 0: if files.mode(for: id) != .terminal { files.switchMode(id, to: .terminal) }
        case 1: if files.mode(for: id) != .chat { files.switchMode(id, to: .chat) }
        default: if let tab = Self.modeTab(sender.tag) { files.showFiles(id, tab: tab) }
        }
    }
    /// ⇧⌘L: files on the Commits tab from any mode, and from it back to the terminal or chat (`toggleCommits`).
    @objc func openFilesTab(_ sender: NSMenuItem) {
        guard NSApp.keyWindow === window, let id = workspace.activeSurfaceID, Self.filesTab(sender.tag) == .commits else { return }
        runtime.files.toggleCommits(id)
    }
    /// The files tab of ⌃⌘3…4 (`showMode`'s tags 2…3).
    static func modeTab(_ tag: Int) -> FilesTab? { tag >= 2 ? filesTab(tag - 2) : nil }
    static func filesTab(_ tag: Int) -> FilesTab? { FilesTab.allCases.indices.contains(tag) ? FilesTab.allCases[tag] : nil }
    /// ⇧⌘L and ⌃⌘4, from any mode: a tab that can show files, on a folder not known to be outside a
    /// repository (one never shown in files has not been resolved, and falls back to Files if it is).
    func filesTabMenuEnabled(_ tab: TerminalTab?, _ filesTab: FilesTab) -> Bool {
        guard let id = tab?.focusedSurfaceID else { return false }
        return runtime.files.canShowFiles(id, tab: filesTab)
    }
    @objc func applyLayout(_ sender: NSMenuItem) {
        guard LayoutPreset.allCases.indices.contains(sender.tag) else { return }
        workspace.applyLayout(LayoutPreset.allCases[sender.tag])
    }
    func applySidebarTheme(_ theme: SidebarTheme) {
        settingsWindow?.title = theme == .nautical ? "Bridge" : "Settings"
        for window in [window, settingsWindow].compactMap({ $0 }) {
            window.appearance = NSAppearance(named: theme.isDark ? .darkAqua : .aqua)
            window.backgroundColor = NSColor(theme.palette.window)
        }
        // Translucent terminals show the desktop: the main window stops covering it, and MainView paints the window
        // color everywhere else.
        if let window, runtime.preferences.terminalOpacity < 1 {
            window.isOpaque = false
            window.backgroundColor = .clear
        } else {
            window?.isOpaque = true
        }
    }

    @objc func showSettings() {
        if let settingsWindow { settingsWindow.makeKeyAndOrderFront(nil); return }
        let screen = self.window?.screen ?? NSScreen.main
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 560, height: min(680, screen?.visibleFrame.height ?? 680)),
                              styleMask: [.titled, .closable, .resizable, .fullSizeContentView], backing: .buffered, defer: false)
        window.collectionBehavior = [.fullScreenAuxiliary, .moveToActiveSpace]
        window.standardWindowButton(.miniaturizeButton)?.isEnabled = false
        window.standardWindowButton(.zoomButton)?.isEnabled = false
        window.title = settings.values.resolvedSidebarTheme == .nautical ? "Bridge" : "Settings"
        window.titleVisibility = .hidden
        window.titlebarAppearsTransparent = true
        window.minSize = NSSize(width: 560, height: 440)
        window.maxSize = NSSize(width: 560, height: screen?.visibleFrame.height ?? 900)
        window.backgroundColor = NSColor(settings.values.resolvedSidebarTheme.palette.window)
        window.isReleasedWhenClosed = false
        window.appearance = NSAppearance(named: settings.values.resolvedSidebarTheme.isDark ? .darkAqua : .aqua)
        window.contentView = NSHostingView(rootView: SettingsView(store: settings, workspace: workspace, updater: updater,
            resetSSHState: { [weak self] in try await self?.resetSSHState() }, fitInitialHeight: { [weak window] difference in
            guard let window, let available = (window.screen ?? screen)?.visibleFrame else { return }
            var frame = window.frame
            let height = min(available.height, max(min(440, available.height), ceil(frame.height + difference)))
            guard abs(height - frame.height) > 1 else { return }
            frame.origin.y = max(available.minY, min(frame.maxY - height, available.maxY - height))
            frame.size.height = height
            window.setFrame(frame, display: true)
        }))
        window.center()
        settingsWindow = window
        settingsKeyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
            self?.recordSettingsKeystroke(event)
            return event
        }
        window.makeKeyAndOrderFront(nil)
    }

    /// Dispatch › About Dispatch: the standard panel, its build number followed by the commit a local build came from
    /// (project.yml, Stamp the build's commit; `-dirty` when the tree had changes). Shipping releases have no stamp.
    @objc func showAbout() {
        let info = Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as? String ?? ""
        let commit = updater.commit ?? ""
        let options: [NSApplication.AboutPanelOptionKey: Any] = commit.isEmpty ? [:] : [.version: info.isEmpty ? commit : "\(info) · \(commit)"]
        NSApp.orderFrontStandardAboutPanel(options: options)
    }

    /// Dispatch › Check for Updates…: checks, in the updater's sheet over the main window (`UpdateSheet`), which follows
    /// it to up to date or through the download to Restart and install, the release's notes in it. Without the window,
    /// or while another sheet is over it, Settings › General's Dispatch card checks instead.
    @objc func checkForUpdates() {
        updater.check()
        if let window, window.isVisible, termination == nil, window.attachedSheet == nil || window.attachedSheet is UpdateSheet.Panel {
            window.makeKeyAndOrderFront(nil)
            UpdateSheet.present(over: window, updater: updater)
            return
        }
        SettingsNavigation.shared.page = .general
        showSettings()
    }

    private func offerUpdate() {
        guard termination == nil, let window, updater.state == .ready else { return }
        // The updater's sheet already shows it (Check for Updates… opened it).
        if window.attachedSheet is UpdateSheet.Panel { return }
        // A sheet over the window (SSH consent, a close confirmation) keeps the offer until it ends.
        if window.attachedSheet != nil {
            guard pendingUpdateOffer == nil else { return }
            pendingUpdateOffer = NotificationCenter.default.addObserver(forName: NSWindow.didEndSheetNotification, object: window,
                                                                        queue: .main) { [weak self] _ in
                MainActor.assumeIsolated {
                    guard let self else { return }
                    if let pending = self.pendingUpdateOffer { NotificationCenter.default.removeObserver(pending) }
                    self.pendingUpdateOffer = nil
                    // The sheet's end comes before the window lets go of it.
                    DispatchQueue.main.async { self.offerUpdate() }
                }
            }
            return
        }
        // The release's notes in it; Later leaves the update in Settings › General's Dispatch card.
        UpdateSheet.present(over: window, updater: updater)
    }

    /// Typing the Nautical code anywhere in Settings, fields included, unlocks the theme; Settings then switches to it.
    private func recordSettingsKeystroke(_ event: NSEvent) {
        guard event.window === settingsWindow, event.modifierFlags.intersection([.command, .control, .option]).isEmpty,
              let characters = event.charactersIgnoringModifiers?.lowercased() else { return }
        let code = AppTheme.nauticalCode
        settingsKeystrokes = String((settingsKeystrokes + characters).suffix(code.count))
        guard settingsKeystrokes == code else { return }
        settingsKeystrokes = ""
        SidebarThemeStore.shared.nauticalUnlocked = true
    }

    func validateMenuItem(_ item: NSMenuItem) -> Bool {
        switch item.action {
        case #selector(clearScreen):
            guard NSApp.keyWindow === window, let id = workspace.activeSurfaceID else { return false }
            // Not while a full-screen program shows, nor in a tmux tab (`TerminalView.canClearScreen`).
            return runtime.files.mode(for: id) == .terminal && runtime.views[id]?.canClearScreen == true
        case #selector(findInContent), #selector(findNext), #selector(findPrevious):
            guard NSApp.keyWindow === window, let id = workspace.activeSurfaceID else { return false }
            // Files filters its list (or finds in its preview) on ⌘F; ⌘G has nothing to step through there.
            if runtime.files.isShowing(id) { return item.action == #selector(findInContent) }
            guard let session = runtime.chat.sessions[id] else { return false }
            return item.action == #selector(findInContent) || (session.showChat ? session.search : session.terminalSearch).visible
        case #selector(closeCurrentTab), #selector(closeCurrentSpace):
            let isSpace = item.action == #selector(closeCurrentSpace)
            let native = workspace.current?.structured == true
            item.title = native && isSpace ? "Detach Space" : (isSpace ? "Close Space" : "Close Tab")
            return workspace.current != nil
        case #selector(focusSpaceSearch), #selector(focusSidebar), #selector(showKeyboardShortcuts):
            return NSApp.keyWindow === window
        case #selector(nextAttention), #selector(previousAttention):
            return attention.navigable
        case #selector(closeMainWindow):
            return window?.isVisible == true
        case #selector(toggleSidebar):
            item.title = sidebarVisible ? "Hide Sidebar" : "Show Sidebar"
            return NSApp.keyWindow === window
        case #selector(splitColumns), #selector(splitRows):
            return workspace.canSplitPane()
        case #selector(mergePanes):
            return workspace.canMergeSplit()
        case #selector(detachCurrent):
            return workspace.current?.structured == true
        case #selector(applyLayout(_:)):
            guard LayoutPreset.allCases.indices.contains(item.tag) else { return false }
            let preset = LayoutPreset.allCases[item.tag]
            item.title = preset.title
            // As the layout picker offers them (`LayoutOptions.shown`): hidden with no room on this screen at all.
            item.isHidden = !LayoutOptions.shown(space: workspace.current, workspace: workspace).contains(preset)
            guard workspace.hasRoom(for: preset) else { return false }
            return workspace.current?.structured == true || (workspace.current?.tabs.count ?? 0) >= preset.count
        case #selector(toggleChat):
            guard NSApp.keyWindow === window, let tab = workspace.activeTab else { return false }
            let chat = runtime.chat
            let session = chat.session(for: tab.focusedSurfaceID)
            return session.showChat || chat.canEnterChat(session)
        case #selector(toggleFiles):
            return NSApp.keyWindow === window && filesMenuEnabled(workspace.activeTab)
        case #selector(showMode(_:)):
            guard NSApp.keyWindow === window, let tab = workspace.activeTab else { return false }
            switch item.tag {
            case 0: return true
            case 1:
                let chat = runtime.chat, session = chat.session(for: tab.focusedSurfaceID)
                return session.showChat || chat.canEnterChat(session)
            case 2: return filesMenuEnabled(tab)
            default: return Self.modeTab(item.tag).map { filesTabMenuEnabled(tab, $0) } ?? false
            }
        case #selector(openFilesTab(_:)):
            guard NSApp.keyWindow === window, let tab = Self.filesTab(item.tag) else { return false }
            return filesTabMenuEnabled(workspace.activeTab, tab)
        case #selector(togglePreview):
            let files = workspace.activeSurfaceID.flatMap { runtime.files.existing($0) }
            item.title = files?.splitNarrow == true ? "Show List and Detail" : "Show One View"
            return NSApp.keyWindow === window && files?.visible == true && files?.tab == .files && files?.canShowBoth == true
        case #selector(saveEditedFile):
            return editingFiles.map { $0.editor?.edit.savable == true && $0.editConnected } == true
        case #selector(nextPane), #selector(previousPane):
            return (workspace.current?.layout.paneIDs.count ?? 0) > 1
        case #selector(moveTabToNextPane):
            return (workspace.current?.layout.paneIDs.count ?? 0) > 1
        case #selector(closeCurrentSpace), #selector(renameSpace):
            return workspace.current != nil
        case #selector(closeCurrentTab):
            return NSApp.keyWindow === settingsWindow || workspace.activeTab != nil
        case #selector(renameTab):
            return workspace.activeTab != nil && workspace.current.map { workspace.helper($0)?.offline($0) == true } != true
        case #selector(nextTab), #selector(previousTab):
            return NSApp.keyWindow === window && workspace.currentTabs.count > 1
        case #selector(nextSpace), #selector(previousSpace):
            return NSApp.keyWindow === window && workspace.spaces.count > 1
        case #selector(selectNumberedItem(_:)):
            // ⌘9 is the last tab, as in Safari and Terminal; split, the digits are the panes'.
            let panes = workspace.current?.usesPaneShortcuts == true
            item.title = !panes && item.tag == 8 ? "Last Tab" : "\(panes ? "Pane" : "Tab") \(item.tag + 1)"
            let count = workspace.current?.numberedShortcutCount ?? 0
            return NSApp.keyWindow === window && item.tag >= 0 && (item.tag < count || (!panes && item.tag == 8 && count > 0))
        case #selector(selectSpace(_:)):
            return NSApp.keyWindow === window && (item.tag == 8 ? !workspace.spaces.isEmpty : workspace.spaces.indices.contains(item.tag))
        default: return true
        }
    }
}

/// A diagnostic line on stdout, in a debug build only: a release build prints none.
func diagnostic(_ items: Any...) {
    #if DEBUG
    print(items.map { "\($0)" }.joined(separator: " "))
    #endif
}
