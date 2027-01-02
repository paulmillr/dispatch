import SwiftUI

// The iPad's split (`PadSidebar`, `PadStrip`, `PadSplitDetail`): the sidebar with the section switch, the filter and Edit in
// its bar and New space at its foot; the detail column under the space's tabs as pills in one glass track, "+", then the
// mode button and the layout button on one capsule; split into panes, each with its own strip.

enum PadMode: Int, CaseIterable, Identifiable {
    case terminal, chat, files, commits
    var id: Int { rawValue }
    var symbol: String {
        switch self {
        case .terminal: "apple.terminal"; case .chat: "dispatch.chat"; case .files: "folder"
        case .commits: "scroll"
        }
    }
    var title: String {
        switch self { case .terminal: "Terminal"; case .chat: "Chat"; case .files: "Files"; case .commits: "Commits" }
    }
}

/// The strip: the space's tabs as pills in one glass track, "+", the mode button and the layout button after it. Pills that
/// do not fit are counted in the last one.
struct PadStrip: View {
    var mode: PadMode = .files
    var selectedTab = 0
    /// How many pills show; the rest are the overflow pill's.
    var shown = 5
    /// A split's pane: the mode button without its title, and the layout button on the top-right one alone.
    var pane = false
    var layout = true
    /// The sidebar hidden: its toggle with the needs-you count leads the strip, then the space's name.
    var sidebarHidden = false
    var body: some View {
        HStack(spacing: 10) {
            if sidebarHidden { SidebarPill() }
            if sidebarHidden {
                // `PadSpaceCapsule`: the host's glyph opens its stats, the name the space switcher.
                HStack(spacing: 6) {
                    HostGlyphMock(size: 14).frame(width: 30, height: 30).background(Color.primary.opacity(0.08), in: Circle())
                        .overlay(alignment: .bottomTrailing) { Circle().fill(Color.stateConnected).frame(width: 7, height: 7) }
                    Text("app").font(.subheadline.weight(.semibold))
                    Text("dark-mode").font(.caption.weight(.semibold)).foregroundStyle(.secondary)
                }
                .lineLimit(1).fixedSize()
                .padding(.leading, 4).padding(.trailing, 12).frame(height: 38)
                .glassEffect(.regular.interactive(), in: Capsule())
            }
            // The track spans the strip up to "+", its pills sharing it equally as the Mac's tabs do, a hairline
            // between two unselected ones.
            let all = MockSpaces.appTabs, tabs = pane ? [all[selectedTab]] : Array(all.prefix(shown)), selectedTab = pane ? 0 : selectedTab
            HStack(spacing: 2) {
                ForEach(Array(tabs.enumerated()), id: \.element.id) { i, tab in
                    let on = i == selectedTab
                    HStack(spacing: 7) {
                        if let dot = tab.dot { Circle().fill(dot).frame(width: 7, height: 7) }
                        AgentGlyph(kind: tab.kind).scaleEffect(0.75).frame(width: 18)
                        Text(tab.name).font(.subheadline.weight(on ? .semibold : .medium)).lineLimit(1).truncationMode(.tail)
                    }
                    .foregroundStyle(on ? Color.primary : Color.secondary)
                    .padding(.horizontal, on ? 30 : 12)
                    .frame(maxWidth: .infinity).frame(height: 32)
                    .overlay(alignment: .trailing) {
                        if on {
                            Image(systemName: "xmark").font(.caption2.weight(.bold)).foregroundStyle(.secondary)
                                .frame(width: 22, height: 22).padding(.trailing, 6)
                        }
                    }
                    .background { if on { Capsule().fill(Color.lens) } }
                    .overlay(alignment: .trailing) {
                        if i + 1 < tabs.count, i != selectedTab, i + 1 != selectedTab {
                            Rectangle().fill(Color(uiColor: .separator)).frame(width: 1, height: 16).offset(x: 1.5)
                        }
                    }
                }
                if tabs.count < all.count {
                    HStack(spacing: 3) { Image(systemName: "chevron.down").font(.caption2.weight(.bold)); Text("\(all.count - tabs.count)").font(.subheadline.weight(.semibold)) }
                        .foregroundStyle(.secondary).frame(width: 46, height: 32)
                }
            }
            .padding(3)
            .glassEffect(.regular, in: Capsule())
            .frame(maxWidth: .infinity)
            Image(systemName: "plus").font(.body.weight(.semibold)).frame(width: 38, height: 38)
                .glassEffect(.regular.interactive(), in: Circle())
            // The mode button (the shown mode's glyph, filled in the accent away from Terminal, and its title) and the layout
            // button (in the accent while split).
            HStack(spacing: 0) {
                HStack(spacing: 6) {
                    let lit = mode != .terminal
                    Image(symbol: lit ? ModeButtonState.filled(mode.symbol) : mode.symbol)
                        .font(.system(size: 15, weight: .medium))
                        .foregroundStyle(lit ? Color.dispatchPink : .primary)
                    if !pane { Text(mode.title).font(.subheadline.weight(.semibold)) }
                }
                .padding(.leading, 14).padding(.trailing, layout ? 6 : 14).frame(minHeight: 38)
                if layout {
                    Image(systemName: pane ? "rectangle.split.2x1" : "square.split.2x2").font(.system(size: 16, weight: .medium))
                        .foregroundStyle(pane ? Color.dispatchPink : .primary).frame(width: 44, height: 38)
                }
            }
            .glassEffect(.regular.interactive(), in: Capsule())
            .fixedSize()
        }
        .padding(.horizontal, 16).padding(.top, 6).padding(.bottom, 4)
    }
}

/// The detail column under the strip: the mode's context row (Files, Commits), the content.
struct PadStripShell<Content: View, Context: View, Trailing: View>: View {
    let mode: PadMode
    var selectedTab = 0
    var shown = 5
    var contextRow = true
    var sidebarHidden = false
    @ViewBuilder var context: Context
    @ViewBuilder var trailing: Trailing
    @ViewBuilder var content: Content
    var body: some View {
        content
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(Color.canvas)
            .safeAreaBar(edge: .top, spacing: 0) {
                VStack(spacing: 6) {
                    PadStrip(mode: mode, selectedTab: selectedTab, shown: shown, sidebarHidden: sidebarHidden)
                    if contextRow {
                        HStack(spacing: 10) {
                            context
                            Spacer(minLength: 0)
                            trailing
                        }
                        .padding(.horizontal, 16)
                    }
                }
                .padding(.bottom, 8)
            }
    }
}

/// The sidebar (`PadSidebar`): its toggle, the section switch with the needs-you count, the filter (its count again) and
/// Edit; the tree; New space.
struct PadSidebar: View {
    var body: some View {
        NavigationStack {
            SpacesTree(selected: "app")
                .contentMargins(.top, 8, for: .scrollContent)
                .background(Color.canvas)
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .topBarLeading) {
                        HStack(spacing: 10) {
                            Image(systemName: "sidebar.leading").font(.system(size: 18, weight: .medium)).foregroundStyle(Color.dispatchPink)
                                .frame(width: 44, height: 44).glassEffect(.regular.interactive(), in: Circle())
                            HStack(spacing: 6) {
                                Text("Spaces").font(.title2.weight(.bold)).lineLimit(1).fixedSize()
                                Image(systemName: "chevron.down").font(.footnote.weight(.bold)).foregroundStyle(.secondary)
                                count
                            }
                        }
                    }
                    .sharedBackgroundVisibility(.hidden)
                    ToolbarItem(placement: .topBarTrailing) {
                        HStack(spacing: 8) {
                            disc("line.3.horizontal.decrease").overlay(alignment: .topTrailing) {
                                count.overlay(Capsule().stroke(Color.canvas, lineWidth: 1.5)).offset(x: 4, y: -3)
                            }
                            disc("pencil")
                        }
                        .fixedSize()
                    }
                    .sharedBackgroundVisibility(.hidden)
                }
                .safeAreaBar(edge: .bottom) {
                    HStack(spacing: 8) {
                        Image(systemName: "plus").font(.body.weight(.semibold))
                        Text("New space").font(.body.weight(.semibold))
                        Spacer()
                        Text("⌘N").font(.subheadline).foregroundStyle(.tertiary)
                    }
                    .padding(.horizontal, 16).frame(height: 44)
                    .glassEffect(.regular.interactive(), in: Capsule())
                    .padding(.horizontal, 16).padding(.bottom, 8)
                }
        }
        .frame(width: PadMetrics.sidebar)
    }

    private var count: some View {
        Text("2").font(.caption2.weight(.bold)).monospacedDigit().foregroundStyle(.white)
            .padding(.horizontal, 5).frame(minWidth: 16, minHeight: 16).background(Color.stateUnread, in: Capsule())
    }

    private func disc(_ symbol: String) -> some View {
        Image(systemName: symbol).font(.body.weight(.semibold)).frame(width: 44, height: 44).glassEffect(.regular.interactive(), in: Circle())
    }
}

/// The sidebar hidden: its toggle with the needs-you count leads the strip (`PadSidebarPill`).
struct SidebarPill: View {
    var body: some View {
        HStack(spacing: 6) {
            Image(systemName: "sidebar.leading").font(.system(size: 18, weight: .medium)).foregroundStyle(Color.dispatchPink)
            Text("2").font(.subheadline.weight(.semibold)).foregroundStyle(Color.onAccent)
                .frame(width: 26, height: 26).background(Color.dispatchPink, in: Circle())
        }
        .padding(.leading, 13).padding(.trailing, 9).frame(height: 44)
        .glassEffect(.regular.interactive(), in: Capsule())
    }
}

/// The split: sidebar and detail.
struct PadStripScreen: View {
    enum Detail { case terminal, chat, files, commits, panes }
    let detail: Detail
    var popover = false
    /// A commit's file shows beside the log.
    var file = false
    var sidebarHidden = false
    /// mba2's glyph in the sidebar, under the status bar; the popover's top.
    private static let glyph = CGRect(x: PadMetrics.sidebar - 36 - 34, y: 68, width: 34, height: 34)
    private static let popoverTop: CGFloat = 10
    var body: some View {
        HStack(spacing: 0) {
            if !sidebarHidden {
                PadSidebar()
                Rectangle().fill(Color(uiColor: .separator)).frame(width: 0.5).ignoresSafeArea()
            }
            Group {
                switch detail {
                case .terminal: PadStripTerminal()
                case .chat: PadStripChat(sidebarHidden: sidebarHidden)
                case .files: PadStripFiles()
                case .commits: PadStripCommits(file: file)
                case .panes: PadPanesMock()
                }
            }
            .frame(maxWidth: .infinity)
        }
        .background(Color.canvas)
        .overlay(alignment: .topLeading) {
            if popover {
                PopoverFrame(arrowY: Self.glyph.midY - Self.popoverTop) { HostPopover() }
                    .offset(x: Self.glyph.maxX + 22, y: Self.popoverTop)
            }
        }
    }
}

/// I11: two panes, each a tab under its own strip, the focused one's as ever and the other's dimmed; the layout button on
/// the top-right pane.
struct PadPanesMock: View {
    var body: some View {
        HStack(spacing: 0) {
            VStack(spacing: 0) {
                PadStrip(mode: .chat, selectedTab: 0, pane: true, layout: false).opacity(0.55)
                PadChatBody(width: 444, composer: false)
            }
            Rectangle().fill(Color(uiColor: .separator)).frame(width: 0.5)
            VStack(spacing: 0) {
                PadStrip(mode: .terminal, selectedTab: 1, pane: true)
                VStack(spacing: 0) { TerminalMock(top: true); KeyBar() }.background(Color.black)
            }
        }
    }
}

/// I9: the space switcher over the split, from the strip's space capsule.
struct PadSwitcherScreen: View {
    var body: some View {
        PadStripScreen(detail: .chat, sidebarHidden: true)
            .sheet(isPresented: .constant(true)) { SpaceSwitcherSheet() }
    }
}

struct PadStripFiles: View {
    var body: some View {
        PadStripShell(mode: .files, selectedTab: 1) {
            HStack(spacing: 6) {
                Image(systemName: "folder").font(.subheadline.weight(.semibold)).foregroundStyle(.secondary)
                Breadcrumb(crumbs: ["app", "src"])
            }
        } trailing: {
            BarButton(symbol: "magnifyingglass"); BarButton(symbol: "arrow.up.arrow.down"); BarButton(symbol: "ellipsis")
        } content: {
            ScrollView {
                LazyVStack(spacing: 0) {
                    ForEach(Array(MockFiles.src.enumerated()), id: \.element.id) { index, file in
                        FileRow(file: file, last: index == MockFiles.src.count - 1)
                    }
                    Text("9 items").font(.footnote).foregroundStyle(.tertiary).padding(.top, 14)
                }
            }
        }
    }
}

struct PadStripCommits: View {
    /// A commit's file shows beside the log.
    var file = false
    var body: some View {
        PadStripShell(mode: .commits, selectedTab: 1, shown: 4) {
            HStack(spacing: 4) {
                Text(MockGit.branch).font(.subheadline.weight(.semibold))
                Text("· 148 commits").font(.subheadline).foregroundStyle(.secondary)
            }
            .lineLimit(1)
        } trailing: {
            BarButton(symbol: "magnifyingglass"); BarButton(symbol: "line.3.horizontal.decrease")
        } content: {
            PadCommitsBody(file: file)
        }
    }
}

struct PadStripChat: View {
    var sidebarHidden = false
    var body: some View {
        PadStripShell(mode: .chat, selectedTab: 0, contextRow: false, sidebarHidden: sidebarHidden) { EmptyView() } trailing: { EmptyView() } content: {
            PadChatBody()
        }
    }
}

struct PadStripTerminal: View {
    var body: some View {
        // The strip stands above the terminal, on the canvas.
        VStack(spacing: 0) {
            PadStrip(mode: .terminal, selectedTab: 1, shown: 4)
            // A hardware keyboard: the key capsule folds to its own key.
            TerminalMock().overlay(alignment: .bottomTrailing) {
                Image(systemName: "keyboard").font(.system(size: 17)).frame(width: 44, height: 44)
                    .glassEffect(.regular.interactive(), in: Circle()).environment(\.colorScheme, .dark).padding(16)
            }
        }
        .background(Color.canvas)
    }
}
