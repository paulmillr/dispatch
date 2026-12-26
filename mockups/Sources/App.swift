import SwiftUI

@main
struct MockupsApp: App {
    var body: some Scene {
        WindowGroup { Root() }
    }
}

/// `-screen <id>` picks the screen (`mockups/shoot.py list` names them); `-scheme dark|light` the appearance.
struct Root: View {
    private let screen = UserDefaults.standard.string(forKey: "screen") ?? "index"
    private let scheme = UserDefaults.standard.string(forKey: "scheme") ?? "dark"
    var body: some View {
        Screens.view(screen)
            .preferredColorScheme(scheme == "light" ? .light : .dark)
            .tint(.dispatchPink)
    }
}

enum Screens {
    @ViewBuilder static func view(_ id: String) -> some View {
        switch id {
        // Tab screen: Terminal / Chat / Files capsule on top; inside Files the system bottom tab bar.
        case "H0-terminal": HybridTerminalScreen()
        case "H1-files": HybridFilesScreen()
        case "H3-commits": HybridCommitsScreen()
        // Pushed from them.
        case "F2-file": FilePreviewScreen()
        case "C2-commit": CommitDetailScreen()
        case "C2b-uncommitted": UncommittedDetailScreen()
        // States the Mac has.
        case "S1-no-helper": FilesUnavailableScreen(reason: .noHelper)
        case "S2-no-grant": FilesUnavailableScreen(reason: .noGrant)
        case "S3-offline": FilesUnavailableScreen(reason: .offline)
        // Spaces reworked.
        case "P1-spaces": SpacesTabBar { SpacesRootScreen() }
        case "P1b-spaces-needs-you": SpacesTabBar { SpacesRootScreen(filter: 1) }
        case "P2-space": SpaceScreen()
        case "P2b-space-swipe": SpaceScreen(swiped: true)
        case "P2c-space-menu": SpaceScreen(menuOpen: true)
        case "P2d-space-edit": SpaceScreen(editing: true)
        case "P2e-space-new-tab": SpaceScreen(newTabMenu: true)
        case "P3-space-switcher": SpaceSwitcherHost()
        // The Agents tab (Mobile/Agents/AgentsScreen.swift).
        case "A1-agents": AgentsTabBar { AgentsListScreen() }
        case "A1b-agents-needs-you": AgentsTabBar { AgentsListScreen(filter: 1) }
        case "A1c-agents-menu": AgentsMenuScreen()
        case "A1d-agents-scrolled": AgentsTabBar { AgentsListScreen(scrolled: true) }
        case "A1e-agents-by-host": AgentsTabBar { AgentsListScreen(byHost: true) }
        case "A2-agents-no-host": AgentsEmptyScreen(kind: .offline)
        case "A2b-agents-no-agents": AgentsEmptyScreen(kind: .noAgents)
        // Settings.
        case "G1-settings": SettingsScreen()
        case "G2-terminal-font": SettingsPush(title: "Terminal font") { TerminalFontScreen() }
        case "G3-chat-font": SettingsPush(title: "Chat font") { ChatFontScreen() }
        case "G5-notifications": SettingsPush(title: "Notifications") { NotificationsScreen() }
        // Terminal.
        case "T1-terminal-search": TerminalSearchScreen()
        case "T2-terminal-menu": TerminalMenuScreen()
        // Chat.
        case "C1-chat-search": ChatSearchScreen()
        case "C2-chat-slash": ChatSlashScreen()
        case "C3-chat-side": ChatSideScreen()
        case "C4-chat-goal": ChatGoalScreen()
        case "C4b-chat-goal-sheet": ChatGoalScreen(sheet: true)
        case "C5-chat-conversation": ChatConversationScreen()
        // The title capsule, as the app ships it: Back alone, the host, title and folder in one capsule that opens the menu.
        case "B8c-title-capsule-menu": CapsuleMenuScreen()
        case "B8d-title-capsule-long": CapsuleLongTitleScreen()
        // Host stats widget.
        case "W0-spaces-tree": SpacesTabBar { SpacesTreeMock() }
        case "W0b-offline-collapsed": SpacesTabBar { SpacesTreeMock(offlineCollapsed: true) }
        case "W0c-offline-menu": SpacesTabBar { SpacesTreeMock(menuOpen: true) }
        case "W1a-host-small": HostStatsCompactHost()
        case "W1b-host-dragging": HostStatsCompactHost(dragging: true)
        case "W1c-host-small-offline": HostStatsCompactHost(state: .stale)
        case "W1-host-cpu": HostSheetHost(mode: .cpu)
        case "W2-host-mem": HostSheetHost(mode: .mem)
        case "W3-host-scrub": HostSheetHost(mode: .scrub)
        case "W5-host-stale": HostSheetHost(mode: .cpu, state: .stale)
        case "W6-host-plain": HostSheetHost(mode: .cpu, state: .plain)
        case "W7-host-lowpower": HostSheetHost(mode: .cpu, state: .lowPower)
        // iPad.
        case "I1-split-files": PadStripScreen(detail: .files)
        case "I3-split-commits": PadStripScreen(detail: .commits)
        case "I3b-split-commits-empty": PadStripScreen(detail: .commits, empty: true)
        case "I4-split-chat": PadStripScreen(detail: .chat)
        case "I5-host-popover": PadStripScreen(detail: .files, popover: true)
        case "I7-full-width-terminal": PadStripScreen(detail: .terminal)
        case "I8-sidebar-hidden": PadStripScreen(detail: .chat, sidebarHidden: true)
        case "I10c-rail-names": PadRailScreen(style: .names)
        case "I6-half-width": PadHalfWidth { HybridFilesScreen() }
        case "I6b-half-width-spaces": PadHalfWidth { PadSidebarTabs(width: 507) }
        default: Text("screen \(id)").font(.title)
        }
    }
}

extension Color {
    static let dispatchPink = Color("AccentColor")
    static let canvas = Color("Canvas")
    static let groupedRow = Color("GroupedRow")
    static let raisedRow = Color("RaisedRow")
    static let added = Color("Added")
    static let destructive = Color("Destructive")
    static let caution = Color("Caution")
    static let stateUnread = Color("StateUnread")
    static let stateWorking = Color("StateWorking")
    static let stateConnected = Color("StateFinished")
    static let chipFill = Color("ChipFill")
    static let chipBorder = Color("ChipBorder")
    static let faintFill = Color("FaintFill")
    static let codePanel = Color("CodePanel")
    static let codeInk = Color("CodeInk")
    static let codeComment = Color("CodeComment")
    static let codeKeyword = Color("CodeKeyword")
    static let codeString = Color("CodeString")
    static let codeType = Color("CodeType")
    static let codeNumber = Color("CodeNumber")
    static let onAccent = Color("OnAccent")
    static let bubbleAgent = Color("BubbleAgent")
    static let lens = Color("Lens")
}
