import AppKit
import Observation

/// Apply title-bar positioning before a frame is drawn, rather than correcting
/// native button positions after the window has already displayed an update.
final class MainWindow: NSWindow {
    /// Its controller's state (AppDelegate.window sets it): the window's delegate is not always that controller.
    weak var state: WindowState?
    var titleBarHeight: CGFloat = 38 {
        didSet { if titleBarHeight != oldValue { alignWindowControls() } }
    }
    /// Each button's native x, and the x this window last gave it: if a button isn't where it was put,
    /// AppKit has laid it out again and its current x is native.
    private var nativeControlX: [NSWindow.ButtonType: CGFloat] = [:]
    private var appliedControlX: [NSWindow.ButtonType: CGFloat] = [:]
    /// A launcher handing its typing to herdr's pane (HelperWorkspace release): until that pane's view has the keyboard,
    /// a key that reaches no view (the launcher hidden, the pane not focused yet) goes through the launcher, which
    /// forwards it; input is never dropped (spec "Mosh").
    weak var handingOff: TerminalView?
    /// Keys typed while the selected tab still shows as connecting (a server's new window, Cmd-T: no terminal yet, the
    /// keyboard still with the terminal it came from), in order, for that tab: its terminal types them once it has a
    /// pane. They never go to the old terminal nor are dropped (spec "Mosh").
    private(set) var waiting: [(tab: UUID, event: NSEvent)] = []
    override func sendEvent(_ event: NSEvent) {
        let key = event.type == .keyDown || event.type == .keyUp
        if key, firstResponder === self, let launcher = handingOff,
           launcher.heldTarget != nil, !event.modifierFlags.contains(.command) {
            event.type == .keyDown ? launcher.keyDown(with: event) : launcher.keyUp(with: event)
            return
        }
        if key, !event.modifierFlags.contains(.command), firstResponder === self || firstResponder is TerminalView,
           let workspace = TerminalRuntime.shared.workspace, let tab = workspace.activeTab,
           let target = tab.isConnecting ? tab.id : Self.paneless(firstResponder as? TerminalView ?? TerminalRuntime.shared.views[tab.id]) {
            let tabs = workspace.allTabIDs
            waiting.removeAll { !tabs.contains($0.tab) }
            waiting.append((target, event))
            return
        }
        super.sendEvent(event)
    }

    /// The terminal a key typed now waits for: one that has no pane yet (its tab stopped showing as connecting, its
    /// pane's first state is not here), which could not send the key and would drop it. Not one that is offline or gone
    /// (`inputParked`): nothing typed there is sent later.
    private static func paneless(_ terminal: TerminalView?) -> UUID? {
        guard let terminal, terminal.surface == nil, !terminal.inputParked else { return nil }
        return terminal.id
    }

    /// Types what was held for `terminal`'s tab while it connected (`waiting`), now that it has a pane.
    func typeWaiting(into terminal: TerminalView) {
        let events = waiting.filter { $0.tab == terminal.id }.map(\.event)
        guard !events.isEmpty else { return }
        waiting.removeAll { $0.tab == terminal.id }
        for event in events { event.type == .keyDown ? terminal.keyDown(with: event) : terminal.keyUp(with: event) }
    }
    override func displayIfNeeded() {
        contentView?.superview?.layoutSubtreeIfNeeded()
        alignWindowControls()
        super.displayIfNeeded()
    }

    /// Posted synchronously just before this window goes back on screen (ordered in, or its app unhidden). A view
    /// that held its updates while the window was off screen (`ChatScrollPosition`, the transcript) applies them here,
    /// and the window lays them out and draws them before it is ordered in: its first frame on screen is current.
    static let willShow = Notification.Name("MainWindow.willShow")
    /// Posted after this window left the screen: ordered out, or its app hidden.
    static let didLeaveScreen = Notification.Name("MainWindow.didLeaveScreen")
    /// Whether the window is off screen in a way `willShow` ends (minimized windows are not: AppKit brings them back
    /// on its own path).
    var isOffScreen: Bool { (NSApp.isHidden || !isVisible) && !isMiniaturized }
    /// Unhiding orders the app's windows in without this window's order(_:relativeTo:); hiding orders none out.
    private var appObservers: [NSObjectProtocol]?

    isolated deinit { appObservers?.forEach(NotificationCenter.default.removeObserver) }

    override func order(_ place: NSWindow.OrderingMode, relativeTo otherWin: Int) {
        if appObservers == nil {
            appObservers = [
                NotificationCenter.default.addObserver(forName: NSApplication.willUnhideNotification, object: nil, queue: nil) { [weak self] _ in
                    MainActor.assumeIsolated { self?.prepareToShow() }
                },
                NotificationCenter.default.addObserver(forName: NSApplication.didHideNotification, object: nil, queue: nil) { [weak self] _ in
                    MainActor.assumeIsolated { if let self { NotificationCenter.default.post(name: Self.didLeaveScreen, object: self) } }
                }
            ]
        }
        if place != .out, !isVisible, !isMiniaturized { prepareToShow() }
        super.order(place, relativeTo: otherWin)
        if place == .out { NotificationCenter.default.post(name: Self.didLeaveScreen, object: self) }
    }

    /// Set by a view that applied what it held (`willShow`): the window lays it out before it is ordered in.
    var releasedHeldContent = false

    /// Lets held views apply what they held (each marks its hosting views for layout), then, if one did, lays out,
    /// draws and commits the result before the window is ordered in. With nothing held, ordering in is unchanged.
    private func prepareToShow() {
        NotificationCenter.default.post(name: Self.willShow, object: self)
        guard releasedHeldContent else { return }
        releasedHeldContent = false
        contentView?.superview?.layoutSubtreeIfNeeded()
        displayIfNeeded()
        CATransaction.flush()
    }
    private func alignWindowControls() {
        guard !styleMask.contains(.fullScreen), let content = contentView else { return }
        // Center native buttons in the current header. AppKit can
        // reset their frames on resize or full-screen exit, so reapply after
        // native layout, changing frames only when the position differs.
        let centerY = content.convert(content.bounds, to: nil).maxY - titleBarHeight / 2
        for kind in [NSWindow.ButtonType.closeButton, .miniaturizeButton, .zoomButton] {
            guard let button = standardWindowButton(kind), button.window === self,
                  let parent = button.superview else { continue }
            let rect = button.convert(button.bounds, to: nil)
            if appliedControlX[kind].map({ abs(button.frame.minX - $0) > 0.01 }) ?? true {
                nativeControlX[kind] = button.frame.minX
            }
            let x = nativeControlX[kind] ?? button.frame.minX
            appliedControlX[kind] = x
            guard abs(rect.midY - centerY) > 0.01 || abs(button.frame.minX - x) > 0.01 else { continue }
            let center = parent.convert(NSPoint(x: rect.midX, y: centerY), from: nil)
            button.setFrameOrigin(NSPoint(x: x, y: center.y - button.frame.height / 2))
        }
    }
}

@MainActor @Observable
final class WindowState {
    var isFullScreen = false
    /// Where title-row content starts: 16 points after the green button, read once from the window.
    var controlsInset: CGFloat = 82
    var sidebarVisibilityOverride: Bool?
    /// The sidebar's width, dragged at its trailing edge; kept across launches (`UserDefaults.app`, never under test).
    var sidebarWidth: CGFloat = WindowState.savedSidebarWidth {
        didSet { if abs(sidebarWidth - oldValue) >= 1 { UserDefaults.app?.set(Double(sidebarWidth), forKey: Self.widthKey) } }
    }
    /// The sidebar dragged under half its minimum snaps to the rail of spaces (SpaceSidebar's rail, mockups/Mac R1),
    /// and dragged out past that point back to the column; the column's width is kept meanwhile. Kept across launches.
    var sidebarRail: Bool = WindowState.savedSidebarRail {
        didSet { if sidebarRail != oldValue { UserDefaults.app?.set(sidebarRail, forKey: Self.railKey) } }
    }
    /// The rail's width at the current text size (`SpaceSidebar.railWidth`), which MainView keeps: the strip leading
    /// the window starts that much sooner beside it (TabBarPlacement.leading).
    var railWidth: CGFloat = 52
    var spaceSearchFocusRequest: UUID?
    /// The ⌘/ sheet outside chat: on the sidebar, or the content area when it is hidden.
    var shortcutsPresented = false

    private static let widthKey = "Dispatch.Local.SidebarWidth", shownKey = "Dispatch.Local.SidebarShown"
    private static let railKey = "Dispatch.Local.SidebarRail"
    private static var savedSidebarRail: Bool { UserDefaults.app?.object(forKey: railKey) as? Bool ?? false }
    private static var savedSidebarWidth: CGFloat {
        (UserDefaults.app?.object(forKey: widthKey) as? Double).map { CGFloat(min(max($0, 160), 800)) } ?? 264
    }
    /// The sidebar shown or hidden with ⌃⌘S, against the automatic choice; nil: automatic. Kept across launches.
    static var savedSidebarChoice: Bool? { UserDefaults.app?.object(forKey: shownKey) as? Bool }

    /// ⌃⌘S's choice (nil returns to the automatic one), remembered for the next launch.
    func chooseSidebar(_ visible: Bool?) {
        sidebarVisibilityOverride = visible
        if let visible { UserDefaults.app?.set(visible, forKey: Self.shownKey) } else { UserDefaults.app?.removeObject(forKey: Self.shownKey) }
    }
}
