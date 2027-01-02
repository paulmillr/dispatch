import CoreText
import SwiftUI

@main
struct MockupsApp: App {
    init() {
        // The app's bundled fonts: the terminal's, and those Settings lists.
        let fonts = Bundle.main.urls(forResourcesWithExtension: nil, subdirectory: "Fonts") ?? []
        CTFontManagerRegisterFontURLs(fonts.filter { ["ttf", "otf"].contains($0.pathExtension) } as CFArray, .process, true, nil)
    }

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
        // A tab: Terminal, Files, Commits; the title capsule and its menu.
        case "H0-terminal": HybridTerminalScreen()
        case "H1-files": HybridFilesScreen()
        case "H3-commits": HybridCommitsScreen()
        case "B8c-title-capsule-menu": CapsuleMenuScreen()
        case "B8d-title-capsule-long": CapsuleLongTitleScreen()
        // Pushed from them.
        case "F2-file": FilePreviewScreen()
        case "C2-commit": HybridCommitsScreen(open: "c81a2f4")
        case "C2b-uncommitted": HybridCommitsScreen(open: "uncommitted")
        case "C2c-commit-file": CommitFileScreen()
        // Files unavailable, Commits offline.
        case "S1-no-helper": FilesUnavailableScreen(reason: .noHelper)
        case "S2-no-grant": FilesUnavailableScreen(reason: .noGrant)
        case "S3-offline": FilesUnavailableScreen(reason: .offline)
        // Spaces and a space.
        case "P1-spaces": SpacesRootScreen()
        case "W0-spaces-tree": SpacesRootScreen.folded()
        case "W0b-offline-collapsed": SpacesRootScreen.folded(offlineFolded: true)
        case "W0c-offline-menu": SpacesRootScreen.folded(menuOpen: true)
        case "P2-space": SpaceScreen()
        case "P2b-space-swipe": SpaceScreen(swiped: true)
        case "P2c-space-menu": SpaceScreen(open: .menu)
        case "P2d-space-edit": SpaceScreen(editing: true)
        case "P2e-space-new-tab": SpaceScreen(open: .newTab)
        case "P2f-space-new-chat": SpaceScreen(open: .newChat)
        case "P2g-space-sort": SpaceScreen(open: .sort)
        // Agents.
        case "A1-agents": AgentsListScreen()
        case "A1b-agents-needs-you": AgentsListScreen(filter: 1)
        case "A1c-agents-menu": AgentsMenuScreen()
        case "A1d-agents-scrolled": AgentsListScreen(scrolled: true)
        case "A1e-agents-by-host": AgentsListScreen(byHost: true)
        case "A1f-agents-filter": AgentsListScreen(menuOpen: true)
        case "A2-agents-no-host": AgentsEmptyScreen(kind: .offline)
        case "A2b-agents-no-agents": AgentsEmptyScreen(kind: .noAgents)
        // Settings.
        case "G1-settings": SettingsScreen()
        case "G2-terminal-font": TerminalFontScreen()
        case "G3-chat-font": ChatFontScreen()
        case "G4-appearance": AppearanceSettingsScreen()
        case "G5-notifications": NotificationsScreen()
        case "G6-chat": ChatSettingsScreen()
        case "G7-privacy": PrivacySettingsScreen()
        case "G8-quick-messages": QuickMessagesSettingsScreen()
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
        // A thread at work.
        case "C6-working": ChatWorkingScreen()
        case "C6b-working-log": ChatWorkingScreen(log: true)
        case "C6c-working-checklist": TaskListScreen()
        case "C6d-working-checklist-open": TaskListScreen(open: true)
        case "C7-thoughts": ChatThoughtsScreen()
        case "C7b-thoughts-open": ChatThoughtsScreen(moment: .open)
        case "C7c-thoughts-earlier": ChatThoughtsScreen(moment: .earlier)
        case "C7d-thoughts-live": ChatThoughtsScreen(moment: .live)
        case "C8-approval": ChatApprovalScreen()
        case "C9-queued": ChatQueuedScreen()
        case "C9b-queued-offline": ChatQueuedScreen(offline: true)
        case "C10-message-details": ChatDetailsScreen()
        case "C10b-checklist": ChatDetailsScreen(checklist: true)
        case "C11-quick-messages": ChatQuickMessagesScreen()
        // Host stats.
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
        case "I3b-split-commits-file": PadStripScreen(detail: .commits, file: true)
        case "I4-split-chat": PadStripScreen(detail: .chat)
        case "I5-host-popover": PadStripScreen(detail: .files, popover: true)
        case "I7-full-width-terminal": PadStripScreen(detail: .terminal)
        case "I8-sidebar-hidden": PadStripScreen(detail: .chat, sidebarHidden: true)
        case "I9-space-switcher": PadSwitcherScreen()
        case "I10c-rail-names": PadRailScreen()
        case "I11-panes": PadStripScreen(detail: .panes)
        case "I6-half-width": PadHalfWidth { HybridFilesScreen() }
        case "I6b-half-width-spaces": PadHalfWidth { SpacesRootScreen() }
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
