import SwiftUI

// Spaces, a space's screen and the space switcher, as the app draws them (`SpacesRoot.swift`, `SpaceScreens.swift`,
// `SpaceSwitcher.swift`): the tree in an inset grouped list, each host a section with its stats behind its glyph disc.

struct MockTab: Identifiable {
    let name: String        // the program, or the conversation's title
    let kind: String        // the agent, or "terminal"
    let line: String        // what it is doing
    let time: String
    var dot: Color? = nil
    var id: String { name + line }
}

struct MockSpace: Identifiable {
    let name: String
    var working = 0
    var unread = 0
    var id: String { name }
}

struct MockHost: Identifiable {
    let name: String
    var spaces: [MockSpace] = []
    var detached = 0
    /// Folded: "2 spaces · 1".
    var folded: String? = nil
    var id: String { name }
}

enum MockSpaces {
    /// The line follows the state: the current step while working, the question while waiting, the last message
    /// once done. The time counts the turn while the agent works.
    static let appTabs: [MockTab] = [
        .init(name: "Sidebar theme toggle", kind: "claude", line: "Editing Sidebar.tsx", time: "48s", dot: .stateWorking),
        .init(name: "pnpm dev", kind: "terminal", line: "vite ready · localhost:5173", time: "9:28 AM"),
        .init(name: "zsh", kind: "terminal", line: "app", time: "9:06 AM"),
        .init(name: "Rate limiter for the API", kind: "codex", line: "Allow cargo test --workspace?", time: "8:51 AM", dot: .stateUnread),
        .init(name: "Docs site migration", kind: "claude", line: "Moved the docs to Starlight; the old MkDocs config is gone.", time: "7:12 AM"),
    ]

    static let mba2 = MockHost(name: "mba2", spaces: [.init(name: "app", working: 1, unread: 1), .init(name: "e2e")], detached: 2)
    static let studio = MockHost(name: "studio", spaces: [.init(name: "docs", unread: 1), .init(name: "billing")])
    static let folded = MockHost(name: "studio", folded: "2 spaces · 1")
    /// The offline group's hosts: name, since when.
    static let offline = [("ai", "as of 2h ago")]
    static let offlineTwo = [("ai", "as of 2h ago"), ("build", "as of yesterday")]
}

/// The tree (`SpacesTree`): a section per host, then the Offline group.
struct SpacesTree: View {
    var hosts = [MockSpaces.mba2, MockSpaces.studio]
    var offline = MockSpaces.offline
    /// The Offline group folded to its header line.
    var offlineFolded = false
    /// The Offline header held: its menu, the "Show offline hosts" switch.
    var menuOpen = false
    /// iPad: the space whose tab is open beside the sidebar.
    var selected: String? = nil

    var body: some View {
        List {
            Group {
                ForEach(hosts) { host in
                    Section {
                        ForEach(host.spaces) { space in
                            line(space).listRowBackground(selected == space.name ? Color.lens : Color.groupedRow)
                        }
                        if host.detached > 0 { detached(host.detached) }
                    } header: { header(host) }
                }
                if !offline.isEmpty {
                    Section {
                        if !offlineFolded {
                            ForEach(offline, id: \.0) { host in
                                offlineRow(host.0, note: host.1)
                                    .listRowBackground(Color.clear)
                                    .listRowInsets(EdgeInsets(top: 6, leading: 16, bottom: 6, trailing: 16))
                                    .listRowSeparator(.hidden)
                            }
                        }
                    } header: { offlineHeader }
                }
            }
            .listRowBackground(Color.groupedRow)
        }
        .listStyle(.insetGrouped)
        .listSectionSpacing(20)
        .contentMargins(.top, 0, for: .scrollContent)
        .scrollContentBackground(.hidden)
        .scrollDisabled(true)
    }

    private func header(_ host: MockHost) -> some View {
        HStack(spacing: 8) {
            Text(host.name).font(.title3.weight(.semibold)).foregroundStyle(Color(uiColor: .label)).lineLimit(1)
            if let folded = host.folded { Text(folded).font(.subheadline).foregroundStyle(.tertiary).lineLimit(1) }
            Spacer(minLength: 0)
            HostStatsDisc(host: host.name)
        }
        .textCase(nil)
        .padding(.bottom, 2)
    }

    /// `SpacesSpaceLine`: how many agents work (the amber dot and the count), then how many need you or have a result not
    /// seen, in a filled capsule.
    private func line(_ space: MockSpace) -> some View {
        NavigationLink(value: space.name) {
            HStack(spacing: 8) {
                Text(space.name).font(.body)
                Spacer(minLength: 0)
                if space.working > 0 {
                    HStack(spacing: 4) {
                        Circle().fill(Color.stateWorking).frame(width: 8, height: 8)
                        Text("\(space.working)").font(.subheadline.weight(.medium)).monospacedDigit().foregroundStyle(Color.stateWorking)
                    }
                }
                if space.unread > 0 {
                    Text("\(space.unread)").font(.subheadline.weight(.semibold)).monospacedDigit().foregroundStyle(.white)
                        .padding(.horizontal, 7).frame(minWidth: 22, minHeight: 22).background(Color.stateUnread, in: Capsule())
                }
            }
        }
    }

    private func detached(_ count: Int) -> some View {
        NavigationLink(value: "detached") {
            HStack(spacing: 8) {
                Image(systemName: "eject").font(.caption.weight(.semibold)).foregroundStyle(.tertiary)
                Text("Detached").font(.body).foregroundStyle(.secondary)
                Spacer(minLength: 0)
                Text("\(count)").font(.body).foregroundStyle(.tertiary).monospacedDigit()
            }
        }
    }

    private func offlineRow(_ name: String, note: String) -> some View {
        HStack(spacing: 8) {
            Text(name).font(.title3.weight(.semibold)).foregroundStyle(.secondary)
            Text(note).font(.subheadline).foregroundStyle(.tertiary)
            Spacer(minLength: 0)
            HostStatsDisc(host: name, offline: true)
        }
    }

    private var offlineHeader: some View {
        HStack(spacing: 6) {
            Text("Offline").textCase(.uppercase)
            Text("\(offline.count)").foregroundStyle(.tertiary).monospacedDigit()
            Spacer(minLength: 0)
            Image(systemName: offlineFolded ? "chevron.right" : "chevron.down").font(.caption.weight(.bold)).foregroundStyle(.tertiary)
        }
        .font(.footnote).foregroundStyle(.secondary).textCase(nil)
        .overlay(alignment: .leading) {
            if menuOpen {
                MenuMock(groups: [[.init(title: "Show offline hosts", symbol: "wifi.slash", checked: true)]]).offset(x: 40, y: -48)
            }
        }
        .zIndex(1)
    }
}

/// A host's glyph on a 34-point glass disc (`SpacesHostDisc`), dimmed while offline: a tap shows its stats.
struct HostStatsDisc: View {
    let host: String
    var offline = false
    var body: some View {
        HostGlyphMock(host: host, size: 16).saturation(offline ? 0 : 1).opacity(offline ? 0.6 : 1)
            .frame(width: 34, height: 34)
            .glassEffect(.regular.interactive(), in: Circle())
    }
}

/// P1, W0: Spaces on the phone.
struct SpacesRootScreen: View {
    var tree = SpacesTree()
    var body: some View { RootScreen(selected: 0) { tree } }

    /// W0: studio folded, two hosts offline.
    static func folded(offlineFolded: Bool = false, menuOpen: Bool = false) -> SpacesRootScreen {
        SpacesRootScreen(tree: SpacesTree(hosts: [MockSpaces.mba2, MockSpaces.folded], offline: MockSpaces.offlineTwo,
                                          offlineFolded: offlineFolded, menuOpen: menuOpen))
    }
}

/// P2: a space's tabs by activity. The header's capsule opens the space's menu, the button beside it sorts and edits;
/// a row's swipe closes its tab; New chat and New tab are capsules at the bottom. Edit renames, reorders and closes in
/// place.
struct SpaceScreen: View {
    enum Open { case menu, sort, newTab, newChat }
    var open: Open? = nil
    /// zsh's row swiped to its Close.
    var swiped = false
    var editing = false
    private let tabs = MockSpaces.appTabs

    var body: some View {
        NavigationStack {
            List {
                Group {
                    if editing { Section("Space") { Text("app").font(.headline) } }
                    Section {
                        ForEach(tabs) { tab in
                            row(tab)
                                .listRowInsets(EdgeInsets(top: 0, leading: swiped && tab.name == "zsh" ? 0 : 12, bottom: 0, trailing: swiped && tab.name == "zsh" ? 0 : 16))
                                .alignmentGuide(.listRowSeparatorLeading) { _ in 48 }
                                .listRowBackground(swiped && tab.name == "zsh" ? Color.canvas : Color.groupedRow)
                        }
                        .onMove { _, _ in }
                        .onDelete { _ in }
                    } footer: {
                        if editing {
                            Text("Tap a name to rename it. Drag to reorder. Closing a tab ends it, after asking while work runs.")
                                .font(.caption).foregroundStyle(.tertiary).frame(maxWidth: .infinity).multilineTextAlignment(.center).padding(.top, 6)
                        }
                    }
                }
                .listRowBackground(Color.groupedRow)
            }
            .listStyle(.insetGrouped)
            .scrollContentBackground(.hidden)
            .contentMargins(.top, 8, for: .scrollContent)
            .environment(\.editMode, .constant(editing ? .active : .inactive))
            .background(Color.canvas)
            .overlay(alignment: .bottomTrailing) {
                if !editing {
                    HStack(spacing: 10) {
                        capsule("New chat", "dispatch.chat")
                        capsule("New tab", "plus")
                    }
                    .padding(.trailing, 16).padding(.bottom, 8)
                }
            }
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                CapsuleTabHeader(title: "app", subtitle: AnyView(Text("mba2").foregroundStyle(hostTint)),
                                 state: ModeButtonState(shown: .terminal, agent: false),
                                 trailing: AnyView(trailing), count: nil, branch: "dark-mode", room: 402 - 52 - (editing ? 90 : 52))
            }
        }
        .overlay(alignment: alignment) { menu }
    }

    @ViewBuilder private var trailing: some View {
        if editing {
            Text("Done").font(.body.weight(.semibold)).foregroundStyle(Color.dispatchPink).fixedSize()
                .padding(.horizontal, 18).frame(height: 44).glassEffect(.regular.interactive(), in: Capsule())
        } else {
            Image(systemName: "line.3.horizontal.decrease").font(.body.weight(.semibold)).frame(width: 44, height: 44)
                .glassEffect(.regular.interactive(), in: Circle())
        }
    }

    private var alignment: Alignment {
        switch open {
        case .menu: .topLeading
        case .sort: .topTrailing
        default: .bottomTrailing
        }
    }

    @ViewBuilder private var menu: some View {
        switch open {
        case .menu:
            // `SpaceMenuItems` from the header: no New tab.
            MenuMock(header: "app · mba2", groups: [
                [.init(title: "Rename…", symbol: "pencil"), .init(title: "Stats", symbol: "gauge.with.dots.needle.33percent")],
                [.init(title: "Detach", symbol: "eject"), .init(title: "Terminate…", symbol: "xmark.octagon", destructive: true)],
            ]).padding(.leading, 70)
        case .sort:
            MenuMock(groups: [[.init(title: "By time", symbol: "clock", checked: true), .init(title: "Manual", symbol: "line.3.horizontal", checked: false)],
                              [.init(title: "Edit tabs", symbol: "pencil", checked: false)]]).padding(.trailing, 16)
        case .newTab:
            MenuMock(groups: [[.init(title: "shell", symbol: "apple.terminal", note: "~/src/app")],
                              [.init(title: "In another space…", symbol: "square.on.square")]]).padding(.trailing, 16).padding(.bottom, 8)
        case .newChat:
            MenuMock(groups: [[.init(title: "Claude", symbol: "dispatch.chat", note: "fable 5.1"), .init(title: "Codex", symbol: "dispatch.chat", note: "astra 6"),
                               .init(title: "Pi", symbol: "dispatch.chat", note: "pi 1.3")]]).padding(.trailing, 62).padding(.bottom, 8)
        case nil: EmptyView()
        }
    }

    private func capsule(_ title: String, _ symbol: String) -> some View {
        HStack(spacing: 8) {
            Image(symbol: symbol).font(.title3.weight(.medium))
            Text(title).font(.headline)
        }
        .padding(.leading, 18).padding(.trailing, 22).padding(.vertical, 8).frame(minHeight: 56)
        .glassEffect(.regular.interactive(), in: Capsule())
    }

    @ViewBuilder private func row(_ tab: MockTab) -> some View {
        if editing {
            SpaceTabRow(tab: tab, editing: true)
        } else if swiped, tab.name == "zsh" {
            // The swipe's Close: a red capsule beside the row, its word under it.
            HStack(spacing: 10) {
                HStack(spacing: 8) { SpaceTabRow(tab: tab); chevron }
                    .padding(.trailing, 16).frame(width: 370, alignment: .trailing).offset(x: 0)
                    .background(Color.lens.opacity(0.6), in: UnevenRoundedRectangle(cornerRadii: .init(bottomTrailing: 26, topTrailing: 26), style: .continuous))
                VStack(spacing: 4) {
                    Image(systemName: "xmark").font(.body.weight(.medium)).foregroundStyle(.white)
                        .frame(width: 60, height: 34).background(Color.destructive, in: Capsule())
                    Text("Close").font(.caption).foregroundStyle(.secondary)
                }
                .frame(width: 60)
            }
            .frame(width: 370, alignment: .trailing)
        } else {
            NavigationLink(value: tab.id) { SpaceTabRow(tab: tab) }
        }
    }

    private var chevron: some View { Image(systemName: "chevron.right").font(.footnote.weight(.semibold)).foregroundStyle(.tertiary) }
}

/// A tab's row (`SpaceTabRow`): its state, its kind's glyph, the title and the time (amber, counting, while the agent
/// works), then what it is doing.
struct SpaceTabRow: View {
    let tab: MockTab
    var editing = false
    var body: some View {
        HStack(spacing: 12) {
            if !editing { Circle().fill(tab.dot ?? .clear).frame(width: 10, height: 10).frame(width: 14) }
            AgentGlyph(kind: tab.kind)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(tab.name).font(.headline).lineLimit(1).truncationMode(.tail)
                    Spacer(minLength: 2)
                    if !editing {
                        Text(tab.time).font(.subheadline).monospacedDigit()
                            .foregroundStyle(tab.dot == .stateWorking ? Color.stateWorking : .secondary).fixedSize()
                    }
                }
                Text(tab.line).font(.subheadline).foregroundStyle(tab.dot == .stateUnread ? Color.primary : .secondary).lineLimit(1)
            }
        }
        .padding(.vertical, 11)
    }
}

/// The mark at a row's leading edge: the Chat capsule for an agent's tab, the terminal glyph for a shell (`AgentMark`).
struct AgentGlyph: View {
    let kind: String
    var body: some View { AgentMark(kind: kind) }
}

/// I9: the iPad strip's space capsule opens the space switcher (`SpaceSwitcherSheet`): the space's tabs with the current
/// one marked, New tab, the host row that leads to its stats, Rename and Close.
struct SpaceSwitcherSheet: View {
    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 14) {
                    VStack(spacing: 0) {
                        ForEach(Array(MockSpaces.appTabs.enumerated()), id: \.element.id) { i, tab in
                            HStack(spacing: 12) {
                                Circle().fill(tab.dot ?? .clear).frame(width: 10, height: 10).frame(width: 14)
                                AgentGlyph(kind: tab.kind)
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(tab.name).font(.headline).lineLimit(1)
                                    Text(i == 0 ? tab.line + " · " + tab.time : tab.line).font(.subheadline)
                                        .foregroundStyle(tab.dot == .stateUnread ? Color.primary : .secondary).lineLimit(1)
                                }
                                Spacer()
                                if i == 0 { Image(systemName: "checkmark").font(.body.weight(.semibold)).foregroundStyle(Color.dispatchPink) }
                            }
                            .padding(.leading, 12).padding(.trailing, 16).padding(.vertical, 11)
                            .background { if i == 0 { Color.lens } }
                            Hairline(inset: 60)
                        }
                        HStack(spacing: 12) {
                            Color.clear.frame(width: 14, height: 1)
                            Image(systemName: "plus").font(.system(size: 18, weight: .semibold)).frame(width: 26)
                            Text("New tab").font(.headline)
                            Spacer()
                        }
                        .foregroundStyle(Color.dispatchPink)
                        .padding(.leading, 12).padding(.trailing, 16).padding(.vertical, 13)
                    }
                    .background(Color.groupedRow)
                    .clipShape(RoundedRectangle(cornerRadius: 22, style: .continuous))

                    HStack(spacing: 12) {
                        HostGlyphMock(size: 17).frame(width: 34, height: 34).background(hostTint.opacity(0.15), in: Circle())
                        VStack(alignment: .leading, spacing: 1) {
                            Text("mba2").font(.headline)
                            Text("34% cpu · 34% mem · 18 ms").font(.caption).foregroundStyle(.secondary)
                        }
                        Spacer()
                        Image(systemName: "chevron.right").font(.footnote.weight(.semibold)).foregroundStyle(.tertiary)
                    }
                    .padding(.horizontal, 16).padding(.vertical, 10)
                    .background(Color.groupedRow, in: RoundedRectangle(cornerRadius: 22, style: .continuous))

                    HStack(spacing: 10) {
                        Label("Rename", systemImage: "pencil").font(.body.weight(.semibold))
                            .frame(maxWidth: .infinity, minHeight: 50).glassEffect(.regular.interactive(), in: Capsule())
                        Label("Close space", systemImage: "xmark").font(.body.weight(.semibold)).foregroundStyle(Color.destructive)
                            .frame(maxWidth: .infinity, minHeight: 50).glassEffect(.regular.interactive(), in: Capsule())
                    }
                }
                .padding(.horizontal, 16).padding(.top, 4)
            }
            .background(Color.canvas)
            .toolbar {
                ToolbarItem(placement: .principal) {
                    VStack(spacing: 0) {
                        HStack(spacing: 6) {
                            Text("app").font(.headline)
                            Text("dark-mode").font(.caption.weight(.semibold)).foregroundStyle(.secondary)
                        }
                        Text("mba2").font(.caption).foregroundStyle(hostTint)
                    }
                }
                ToolbarItem(placement: .topBarLeading) { Button {} label: { Image(systemName: "xmark") } }
            }
            .navigationBarTitleDisplayMode(.inline)
        }
    }
}
