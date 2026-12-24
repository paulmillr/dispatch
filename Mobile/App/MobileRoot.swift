import SwiftUI
import UIKit

/// The two sections of the tab bar (M2a, M3a). Hosts are managed inside Spaces (M1d, M1e, the host sheet).
enum MobileSection: Hashable, CaseIterable, Identifiable {
    case spaces, agents
    var id: Self { self }

    var title: String {
        switch self { case .spaces: "Spaces"; case .agents: "Agents" }
    }
    var symbol: String {
        switch self { case .spaces: "square.on.square"; case .agents: "bubble.left.and.bubble.right" }
    }
    /// What New makes here: a space (its New space form, as the Mac's New space), a chat (M9a).
    var newTitle: String {
        switch self { case .spaces: "New space"; case .agents: MobileSheet.newChat.title }
    }
    /// The New button's glyph follows the selected section: a space with a plus, a compose glyph (M3a).
    var newImage: Image {
        switch self {
        case .spaces: Image(systemName: "plus.square.on.square")
        case .agents: Image(systemName: "square.and.pencil")
        }
    }
}

/// The sheets the shell presents; the feature streams supply their contents.
enum MobileSheet: Hashable, Identifiable {
    case newHost, newTab, newChat, settings
    var id: Self { self }
    var title: String {
        switch self { case .newHost: "New host"; case .newTab: "New tab"; case .newChat: "New chat"; case .settings: "Settings" }
    }
}

/// The app's root: the Liquid Glass tab bar with Spaces and Agents, and New as the separate trailing glass circle
/// (M2a). New is a tab with the role the system draws apart from the others (`newRole`); it is never selected:
/// choosing it acts for the current section and the selection stays where it was. In Spaces, New opens New space
/// (always a new space with one shell tab, never a tab in an existing one; New Tab is ⌘T and each space's capsule);
/// with no host yet, its glyph is a display with a plus and it opens New host (M1d). In Agents it opens New chat (M9a).
///
/// One navigation stack holds the tab bar: pushed screens (a tab, a space, space details, message details) cover the
/// whole screen and the tab bar leaves with the root as UIKit pushes it, frame for frame, as the mockup shows them
/// without a tab bar (M2c, M4d, M5b, the tab screen). The sections' titles and toolbars are the stack's, chosen by the
/// selected section.
struct MobileRoot: View {
    @State private var section = MobileRoot.initialSection
    @State private var sheet: MobileSheet?
    /// Runs once the presented sheet is gone (New chat's Start opens the thread then).
    @State private var afterSheet: (() -> Void)?
    /// The window's, for `MobileSplit`.
    @State private var windowSize = MobileSplit.initialSize
    /// How deep the Dynamic Island or notch reaches in from its edge (`MobileLandscape.island`).
    @State private var island = MobileLandscape.defaultIsland
    /// The interface's orientation: on a phone's side, the rail stands on the Dynamic Island's edge (`MobileLandscape`).
    @State private var orientation = UIInterfaceOrientation.unknown
    /// The split's columns' space and the fold in it (`MobileFoldReader`); zero until measured.
    @State private var splitSpace = CGSize.zero
    @State private var fold: CGFloat?
    /// The phone's split rules or the iPad's (`MobileSplit.Device`).
    private let device: MobileSplit.Device
    private let composition: MobileComposition
    @Bindable private var navigator: SpacesNavigator

    init(composition: MobileComposition, device: MobileSplit.Device = .current) {
        self.composition = composition
        self.device = device
        navigator = composition.navigator
        // Before the first frame: the launch's window shows the tab and the sidebar as they were left (once a launch).
        if device == .pad { navigator.restoreSplit(splits: MobileSplit.applies(to: MobileSplit.initialSize, device: .pad)) }
    }

    private var tabs: MobileTabs { composition.tabs }
    private var conversations: ChatConversations { composition.conversations }

    private enum Slot: Hashable {
        case section(MobileSection)
        case new
    }

    /// The section the user left (`section.selected`), so a relaunch comes back to Agents if they were there. Debug
    /// builds start where their launch arguments say (the UI tests and screenshots expect Spaces unless told).
    private static var initialSection: MobileSection {
        #if DEBUG
        if ChatDemo.screen != nil || UserDefaults.standard.string(forKey: "DispatchSection") == "agents" { return .agents }
        return .spaces
        #else
        return UserDefaults.standard.string(forKey: sectionKey) == "agents" ? .agents : .spaces
        #endif
    }

    static let sectionKey = "section.selected"

    /// The role that draws a tab as the bar's separate trailing circle: iOS 27's prominent tab, else iOS 26's search
    /// tab (the slot iOS 26 sets apart from the others).
    private static var newRole: TabRole {
        if #available(iOS 27, *) { .prominent } else { .search }
    }

    private var noHosts: Bool { tabs.workspaces.isEmpty }

    /// New: in Spaces New space (or New host while there is no host), in Agents New chat.
    private func new() {
        switch section {
        case .spaces where noHosts: composition.hosts.keys.prepare { sheet = .newHost }
        case .spaces: navigator.newSpaceFromBar()
        case .agents: sheet = .newChat
        }
    }

    private var selection: Binding<Slot> {
        Binding(get: { .section(section) }, set: { slot in
            switch slot {
            case .section(let next):
                section = next
                UserDefaults.standard.set(next == .agents ? "agents" : "spaces", forKey: Self.sectionKey)
            case .new: new()
            }
        })
    }

    private var newImage: Image {
        section == .spaces && noHosts ? Image("NewHost") : section.newImage
    }

    private var newTitle: String {
        section == .spaces && noHosts ? MobileSheet.newHost.title : section.newTitle
    }

    var body: some View {
        #if DEBUG
        if ChatDemo.screen != nil {
            // The chat demo's screens carry their own stacks (Debug only).
            tabView
        } else {
            root
        }
        #else
        root
        #endif
    }

    /// The one stack, or Spaces beside the tab in a wide window (`MobileSplit`). Both show the navigator's path, so
    /// folding or unfolding keeps the screens the user was on.
    private var root: some View {
        let split = MobileSplit.applies(to: windowSize, device: device)
        return Group {
            if split {
                splitView
            } else {
                // The window's width, not the screen's: an iPad window in a third or Slide Over is a phone's width on a
                // 13-inch screen, and its headers must truncate to it.
                stack(path: $navigator.path, titleInBar: false)
                    .environment(\.tabsColumnWidth, windowSize.width > 0 ? windowSize.width : nil)
                    // An iPhone on its side: a tab's chrome in a rail on the island's side, the content the window's
                    // height (`MobileLandscape`).
                    .environment(\.mobileLandscape, MobileLandscape.applies(to: windowSize, device: device))
                    .environment(\.mobileRailEdge, MobileLandscape.railEdge(orientation))
                    .environment(\.mobileIsland, island)
                    .mobileCompactWidth(device == .pad)
            }
        }
        .background {
            // The whole window, keyboard and bars included: the keyboard coming up must not fold the split away, nor
            // the status bar on the Duo's unfolded screen, 553 points high held as a book (`MobileWindowReader`:
            // SwiftUI's geometry here shrank with both).
            MobileWindowReader { size, island in
                windowSize = size
                if island > 0 { self.island = island }
            }
                .ignoresSafeArea()
            MobileOrientationReader { orientation = $0 }
        }
        .onChange(of: MobileLandscape.applies(to: windowSize, device: device), initial: true) { _, landscape in
            navigator.landscape = landscape
        }
        .onChange(of: split, initial: true) { _, split in
            navigator.split = split
            // Folded or unfolded: the vertical bar follows the screen (`MobileVerticalBar`).
            MobileVerticalBar.refresh()
        }
        // A section chosen while the sidebar is hidden (⌘1, ⌘2) shows it; Agents needs the column.
        .onChange(of: section) { navigator.showSidebar(whole: section == .agents) }
        .spacesPresentations(navigator, hostViews: composition.hostViews)
        // A tab's menu (its host disc) acts through the Tabs actions and opens the host's stats over the stack.
        .environment(\.tabsNavigator, navigator)
        // The menu bar and ⌘ chords (MobileCommands).
        .mobileCommands(composition, section: $section, sheet: $sheet)
        #if DEBUG
        // Host stats screenshots (`-DispatchHostStats`, HostStatsDemo).
        .modifier(HostStatsDebugLaunch(composition: composition))
        .onAppear {
            navigator.selectSection = { name in section = name == "agents" ? .agents : .spaces }
            // Screenshot launches: `-DispatchSettingsShow G1…G5` opens Settings at that screen (`SettingsView.Route`).
            if UserDefaults.standard.string(forKey: "DispatchSettingsShow") != nil { sheet = .settings }
        }
        #endif
    }

    /// The split's columns: measured once the split has laid out, the window's until then. An iPad has no fold and
    /// no side insets: the window's size, which changes in the same update as `split`, so a rotation or a resize never
    /// draws a frame of the last size's columns while the probe's report waits for the next turn.
    private var columns: MobileSplit.Columns {
        let space = device == .pad || splitSpace.width <= 0 ? windowSize : splitSpace
        return MobileSplit.columns(width: space.width, height: space.height, fold: fold, device: device)
    }

    /// The phone's stack, tab bar and all, in the sidebar; the tab its rows open beside it, past the fold. On an iPad
    /// the sidebar gives way to the tab (`PadSidebarForm`): folded, the rail of spaces takes its place
    /// (`SpacesNavigator.foldSidebar`); hidden, it slides off the leading edge (`toggleSidebar`). Either way the column
    /// stays alive at its own width (its stack and scroll position stay), under the tab. As the Mac's split slides its
    /// sidebar (`NativeSplit`), the tab keeps the widest of its widths for the whole slide and only moves, the window's
    /// edge clipping the overhang: its terminal and chat lay out once a slide, not on every frame (which resized the
    /// terminal's grid, and the server's window, sixty times a second).
    private var splitView: some View {
        let columns = columns
        let form = device == .pad ? navigator.sidebarShownForm : .full
        let hidden = form == .hidden
        let leading = columns.leading(form)
        // What the tab's width leaves before it: during a slide, the least any of its forms takes.
        let taken = device == .pad && navigator.sidebarSliding
            ? navigator.sidebarSlideForms.map(columns.leading).min() ?? leading : leading
        let tab = columns.sidebar + columns.gap + columns.tab - taken
        return ZStack(alignment: .topLeading) {
            if device == .pad {
                padSidebar(columns: columns, form: form)
            } else {
                HStack(spacing: 0) {
                    stack(path: Binding(get: { navigator.splitPath.sidebar }, set: { navigator.setSidebar($0) }),
                          titleInBar: true)
                        .frame(width: columns.sidebar)
                        .environment(\.tabsColumnWidth, columns.sidebar)
                        .environment(\.tabsSelectTab, { navigator.select($0) })
                    // The hairline between the sidebar and the tab.
                    Rectangle()
                        .fill(Color.hairline)
                        .frame(width: 0.5)
                        .frame(width: columns.gap)
                        .ignoresSafeArea()
                }
            }
            detail(leading: leading, width: tab, hidden: hidden)
                .environment(\.tabsColumnWidth, tab)
                .environment(\.tabsSelectTab, { navigator.select($0) })
                .environment(\.tabsSidebarToggle, device == .pad && navigator.canToggleSidebar
                    ? TabsSidebarToggle(hidden: hidden, toggle: { navigator.toggleSidebar() }) : nil)
            if device == .pad, navigator.canToggleSidebar, !hidden {
                PadSidebarEdge(navigator: navigator, columns: columns)
                    .offset(x: leading - columns.gap / 2 - PadPaneDivider.reach)
            }
        }
        .coordinateSpace(.named(PadSidebarEdge.space))
        .background {
            MobileFoldReader { size, fold in
                splitSpace = size
                self.fold = fold
            }
        }
        // The iPad's split has no tab bar to hold the shell's sheets.
        .modifier(ShellSheets(apply: device == .pad, sheet: $sheet, afterSheet: $afterSheet, composition: composition))
    }

    /// The iPad's sidebar: the column, and over its leading edge the rail while it is folded or folding, one fading into
    /// the other as the tab slides over the column.
    private func padSidebar(columns: MobileSplit.Columns, form: PadSidebarForm) -> some View {
        // Hidden, the form it left and comes back in.
        let rail = form == .rail || (form == .hidden && navigator.sidebarRail)
        let width = columns.leading(rail ? .rail : .full)
        return ZStack(alignment: .topLeading) {
            // Spaces' tree or Agents, its bar row and New space or New chat (I1–I5); no tab bar.
            PadSidebar(navigator: navigator, section: $section, agents: AnyView(agents),
                       newChat: { sheet = .newChat }, needsYou: conversations.needsYouCount,
                       hostActions: composition.hosts, hostViews: composition.hostViews,
                       content: composition.content, addHost: { composition.hosts.keys.prepare { sheet = .newHost } }, settings: { sheet = .settings },
                       width: columns.sidebar)
                .frame(width: columns.sidebar)
                .mobileCompactWidth(true)
                .environment(\.tabsColumnWidth, columns.sidebar)
                .environment(\.tabsSelectTab, { navigator.select($0) })
                .opacity(rail ? 0 : 1)
                .allowsHitTesting(!rail)
                .accessibilityHidden(rail)
            if rail || navigator.sidebarSlideForms.contains(.rail) && navigator.sidebarSliding {
                PadRail(navigator: navigator, showAgents: {
                    section = .agents
                    navigator.showSidebar(whole: true)
                }, needsYou: conversations.needsYouCount)
                    .frame(width: MobileSplit.padRail)
                    .mobileCompactWidth(true)
                    .opacity(rail ? 1 : 0)
                    .allowsHitTesting(rail)
                    .accessibilityHidden(!rail)
                    .transition(.identity)
            }
            // The hairline between the sidebar and the tab. The rail's starts under the status bar, whose clock is wider
            // than the rail.
            Rectangle()
                .fill(Color.hairline)
                .frame(width: 0.5)
                .ignoresSafeArea(edges: rail ? .bottom : .all)
                .offset(x: width - columns.gap)
        }
        .offset(x: form == .hidden ? -width : 0)
        .allowsHitTesting(form != .hidden)
        .accessibilityHidden(form == .hidden)
    }

    /// The detail column: on an iPad a set width, which changes only outside the slide's animation (the slide moves
    /// it, `SpacesNavigator.slideSidebar`); on the Duo the rest of the split's space.
    @ViewBuilder private func detail(leading: CGFloat, width: CGFloat, hidden: Bool) -> some View {
        if device == .pad {
            // The strip above the tab (I1–I8) instead of the phone's header and capsule.
            PadSplitDetail(navigator: navigator, content: composition.content, hostViews: composition.hostViews,
                           sidebarHidden: hidden)
                .environment(\.tabsRootTitle, section.title)
                // Across the window whatever its width: a narrower stack centred the columns.
                .frame(width: width)
                .frame(maxWidth: .infinity, alignment: .leading)
                .offset(x: leading)
        } else {
            // The rest, not a set width: the probe measures what the columns are given, and a total wider than that
            // centred the row and clipped the sidebar's leading edge.
            MobileSplitDetail(navigator: navigator, content: composition.content, hostViews: composition.hostViews)
                .frame(maxWidth: .infinity)
                .padding(.leading, leading)
        }
    }

    /// `titleInBar`: the Duo's sidebar names its section in the bar's row, beside its controls, instead of the
    /// phone's large title on a second line (M2a, M3a): the sidebar sits beside a tab whose header is one row. An
    /// iPad's keeps the large title: its tab's header keeps the switch under it (`TabScreen.segmentInHeader`), and
    /// name, capsule and Edit in one row overflowed its 280-point sidebar.
    private func stack(path: Binding<[TabsRoute]>, titleInBar: Bool) -> some View {
        let narrow = titleInBar && MobileSplit.narrow(sidebar: columns.sidebar, device: device)
        // No subtitle under the large titles: Agents says each host's last update in its list, under its chips (a
        // subtitle there shifted and clipped the large title when the section changed). The modifier stays, empty,
        // so the stack keeps its identity.
        let composition = composition
        let subtitle: (@MainActor () -> [HostFreshness])? = nil
        return NavigationStack(path: path) {
            tabView
                .navigationTitle(section.title)
                .toolbarTitleDisplayMode(titleInBar ? .inline : .large)
                .modifier(HostsSubtitle(hosts: subtitle))
                // The section's name is the leading item instead (the title stays the screen's name for VoiceOver).
                .toolbar(removing: titleInBar ? .title : nil)
                .toolbar {
                    if titleInBar {
                        ToolbarItem(placement: .topBarLeading) {
                            Text(section.title)
                                .font(narrow ? .headline : .title2.weight(.bold))
                                .lineLimit(1)
                                .accessibilityAddTraits(.isHeader)
                                .fixedSize()
                        }
                        .sharedBackgroundVisibility(.hidden)
                    }
                    if section == .spaces {
                        SpacesToolbar(model: tabs, editing: $navigator.editing, capsuleTrailing: titleInBar, glyphEdit: narrow)
                    } else if !conversations.conversations.isEmpty {
                        AgentsToolbar(glyph: narrow)
                    }
                }
                .navigationDestination(for: TabsRoute.self) { route in
                    TabsDestination(route: route, navigator: navigator, content: composition.content,
                                    hostViews: composition.hostViews)
                }
        }
        .filesZoomScope()
        // Back from a tab opened at the root names the section it returns to.
        .environment(\.tabsRootTitle, section.title)
    }

    private var tabView: some View {
        let split = MobileSplit.applies(to: windowSize, device: device)
        let sidebar = columns.sidebar
        let narrow = split && MobileSplit.narrow(sidebar: sidebar, device: device)
        return TabView(selection: selection) {
            ForEach(MobileSection.allCases) { item in
                Tab(value: Slot.section(item)) {
                    Group {
                        switch item {
                        case .spaces:
                            SpacesRoot(navigator: navigator, hostActions: composition.hosts, addHost: { composition.hosts.keys.prepare { sheet = .newHost } },
                                       settings: { sheet = .settings })
                        case .agents:
                            agents
                        }
                    }
                    .tint(.dispatchPink)
                    .background(Color.canvas)
                    // Set inside each tab: the tab bar controller's tabs do not see what is set around the TabView.
                    .environment(\.tabsShownTab, split ? navigator.splitPath.tab : nil)
                    .environment(\.tabsColumnWidth, split ? sidebar : nil)
                    .environment(\.tabsNarrowSidebar, narrow)
                    .environment(\.tabsSelectTab, split ? { navigator.select($0) } : nil)
                } label: {
                    // Outlines, as in the mockup: the bar would draw the filled variants.
                    if narrow {
                        Image(systemName: item.symbol).environment(\.symbolVariants, .none).accessibilityLabel(item.title)
                    } else {
                        Label { Text(item.title) } icon: { Image(systemName: item.symbol).environment(\.symbolVariants, .none) }
                    }
                }
                // Agents counts the conversations that need the user, as the app icon's badge.
                .badge(item == .agents ? conversations.needsYouCount : 0)
            }
            Tab(value: Slot.new, role: Self.newRole) {
                // Never shown: New acts instead of opening.
                Color.clear
            } label: {
                Label { Text(newTitle) } icon: { newImage.environment(\.symbolVariants, .none) }
            }
        }
        // The selected tab's glyph and label are drawn in the primary colour (M2a), not the app tint.
        .tint(.primary)
        // New never becomes the selected tab, not even for a frame: refused before UIKit switches tabs (a recording
        // showed the empty tab for 16 frames when only the binding refused it). The binding stays as the fallback.
        .background { NewTabGuard { new() }.allowsHitTesting(false).accessibilityHidden(true) }
        .modifier(ShellSheets(apply: true, sheet: $sheet, afterSheet: $afterSheet, composition: composition))
    }

    /// The Agents section (Mobile/Agents), or a demo screen in Debug builds (ChatDemo).
    @ViewBuilder private var agents: some View {
        #if DEBUG
        if let screen = ChatDemo.screen { ChatDemoRoot(screen: screen) } else { agentsList }
        #else
        agentsList
        #endif
    }

    private var agentsList: some View {
        let composition = composition, navigator = navigator, conversations = conversations
        let context = AgentsContext(
            open: { composition.openChat($0.key, keyboard: false) },
            openTerminal: { composition.openTerminal($0.key) },
            close: { conversation in
                if let ref = composition.tab(for: conversation.key) {
                    navigator.actions.close(.tab(ref), .close)
                } else {
                    navigator.actions.failure = "\(conversation.name) is no longer on \(conversation.hostName)."
                }
            },
            closing: { composition.tabs.workspace($0.key.host)?.closes(pane: $0.key.node) == true },
            status: { MobileComposition.status($0, session: conversations.sessions[$0.key], detail: false) },
            folder: { row in
                guard let tab = composition.tab(for: row.key), let host = composition.tabs.workspace(tab.host)?.host else {
                    return row.cwd.flatMap { $0.split(separator: "/").last.map(String.init) }
                }
                return TabScreenHeader.folder(row.cwd, host: host)
            },
            tab: { composition.tab(for: $0.key) },
            actions: navigator.actions,
            hosts: { composition.agentHosts },
            addHost: { sheet = .newHost },
            newChat: { sheet = .newChat })
        return AgentsScreen(conversations: conversations, look: composition.look, context: context, chrome: false,
                            refresh: { await composition.hosts.refresh(); await conversations.refreshAll() })
    }
}

/// The shell's sheets (New host, New chat, Settings) and the host key questions: on the tab bar, and on the iPad's split,
/// which has none.
private struct ShellSheets: ViewModifier {
    let apply: Bool
    @Binding var sheet: MobileSheet?
    @Binding var afterSheet: (() -> Void)?
    let composition: MobileComposition
    @Environment(\.colorScheme) private var colorScheme

    func body(content: Content) -> some View {
        if apply {
            content
                .keyMetadata(composition.hosts.keys)
                .coversLoops(sheet != nil)
                .sheet(item: $sheet, onDismiss: {
                    let action = afterSheet
                    afterSheet = nil
                    action?()
                }) { sheet in
                    Group {
                        switch sheet {
                        case .newHost: composition.hostViews.newHost { _ in self.sheet = nil }
                        case .newChat:
                            NewChatSheet(conversations: composition.conversations, memory: composition.modelMemory,
                                         look: composition.look, spaceMaker: composition.newChatSpaces, started: { key in
                                afterSheet = { composition.openChat(key, keyboard: true) }
                                self.sheet = nil
                            })
                        case .settings: SettingsView(composition: composition)
                        case .newTab: EmptyView()
                        }
                    }
                    .tint(.dispatchPink)
                    // The app's side as it changes: an open sheet keeps the one it was presented on, and Settings, where
                    // Appearance is chosen, is one.
                    .preferredColorScheme(colorScheme)
                }
                // Host key questions show over the app; a sheet that registers later (New host) takes them over.
                .hostTrustPrompt()
        } else {
            content
        }
    }
}

extension View {
    /// The iPad's stack and sidebar column at a compact width, as `UISplitViewController` gives its own columns (its
    /// primary reports compact in a regular window): SwiftUI's `TabView` then draws the phone's bottom bar with New as
    /// its own glass circle. In a regular width it drew iPadOS's floating top bar, under the stack's large title, with
    /// New folded into a chevron. The phone's sizes are compact already and get nothing.
    @ViewBuilder func mobileCompactWidth(_ apply: Bool) -> some View {
        if apply { environment(\.horizontalSizeClass, .compact) } else { self }
    }

    /// The sheets' grabber: drawn on the phone, as the mockups' sheets (M7a, M8a, M9a) have it; none on an iPad, whose
    /// form sheets in the middle of the window carry none (they still swipe down), as the system's own do.
    func mobileSheetGrabber() -> some View {
        presentationDragIndicator(UIDevice.current.userInterfaceIdiom == .pad ? .hidden : .visible)
    }

    /// A sheet's detents on the phone (`[.medium, .large]`: half the screen, then all of it); none on an iPad, where
    /// detents made a card anchored to the window's bottom with the phone's grabber, its list cut by the screen's edge,
    /// instead of the system's form sheet in the middle that the other sheets are.
    @ViewBuilder func mobilePhoneDetents(_ detents: Set<PresentationDetent>) -> some View {
        if UIDevice.current.userInterfaceIdiom == .pad { self } else { presentationDetents(detents) }
    }

    /// On an iPad, a sheet that needs more than a form sheet's height (the host key questions: the message, the key's
    /// rows and two large buttons) as a page sheet, whose height is the window's; the phone's sheets are its height
    /// already.
    @ViewBuilder func mobileTallSheet() -> some View {
        if UIDevice.current.userInterfaceIdiom == .pad { presentationSizing(.page) } else { self }
    }
}

#Preview("Spaces, first run") {
    let hosts = HostSessions.demo(empty: true)
    MobileRoot(composition: MobileComposition(hosts: hosts, tabs: MobileTabs(activity: TabActivityStore(),
                                                                             defaults: UserDefaults(suiteName: "preview")!)))
        .environment(hosts)
}

/// The shared stack's bar follows the shown section's list. The stack holds the tab bar, so its bar never found the
/// tabs' lists: the large title stayed where it was and the rows scrolled under it, without the bar's edge effect.
/// Behind a section's list, this hands the nearest scroll view to the stack's root (`setContentScrollView`) whenever
/// the list comes on screen (its tab chosen, a tab screen popped).
struct SectionScrollLink: UIViewRepresentable {
    func makeUIView(context: Context) -> Anchor { Anchor() }
    func updateUIView(_ view: Anchor, context: Context) {}

    final class Anchor: UIView {
        override func didMoveToWindow() {
            super.didMoveToWindow()
            guard window != nil else { return }
            // After the hierarchy settles: the list may come into the window after its background.
            DispatchQueue.main.async { [weak self] in self?.link() }
        }

        private func link() {
            guard window != nil, let navigation = owner?.navigationController, let root = navigation.topViewController,
                  isDescendant(of: root.view), let scroll = nearestScrollView() else { return }
            if root.contentScrollView(for: .top) !== scroll { root.setContentScrollView(scroll, for: .top) }
        }

        private var owner: UIViewController? {
            var responder: UIResponder? = next
            while let current = responder {
                if let controller = current as? UIViewController { return controller }
                responder = current.next
            }
            return nil
        }

        /// The first scroll view, breadth first, under the nearest ancestor that has one: the list beside this
        /// background, not a chips row's scroll view inside it.
        private func nearestScrollView() -> UIScrollView? {
            var ancestor = superview
            while let view = ancestor {
                var queue = view.subviews
                while !queue.isEmpty {
                    let next = queue.removeFirst()
                    if let scroll = next as? UIScrollView, scroll.bounds.height > 100 { return scroll }
                    queue += next.subviews
                }
                ancestor = view.superview
            }
            return nil
        }
    }
}
