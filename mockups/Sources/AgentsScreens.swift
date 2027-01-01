import SwiftUI

// Agents, the root's second section (`AgentsScreen` in Mobile/Agents/AgentsScreen.swift; docs/ios.md, Agents): one row per
// agent conversation across hosts, Needs you first, then Working, Recent, and the rows of hosts not reached now under
// Offline; what to show and how to group it in the bar's menu; a held row's menu; the empty states.

/// One conversation's row data (`ChatConversation` with its `MobileComposition.status` line).
struct MockAgent: Identifiable {
    enum State { case needsYou, working, unread, idle }
    let name: String
    let state: State
    let line: String
    let host: String
    let folder: String
    let time: String
    var muted = false
    /// A host not reached now: the row is what the phone last saw, dimmed whole.
    var stale = false
    /// A working agent's step by its kind only, led by the kind's symbol.
    var symbol: String? = nil
    var id: String { name }

    /// The gutter dot (`ChatConversation.dot`): blue needs you or unread; none when muted unless it waits. A working agent
    /// has the thread's working glyph instead.
    var dot: Color? {
        switch state {
        case .needsYou: .stateUnread
        case .working: nil
        case .unread: muted ? nil : .stateUnread
        case .idle: nil
        }
    }
}

enum MockAgents {
    static func tint(_ host: String) -> Color {
        switch host {
        case "mba2": hostTint
        case "studio": Color(red: 0xB0 / 255, green: 0x8C / 255, blue: 0xD9 / 255)
        case "ai": Color.codeType
        default: Color(red: 0xE0 / 255, green: 0x9A / 255, blue: 0x5E / 255)
        }
    }

    static let needsYou: [MockAgent] = [
        .init(name: "Fix the retry loop", state: .needsYou, line: "Allow cargo test --workspace?", host: "mba2", folder: "api", time: "now"),
        .init(name: "Release notes", state: .needsYou, line: "Which changelog format should I use?", host: "studio", folder: "docs", time: "3:36 AM"),
    ]
    static let working: [MockAgent] = [
        .init(name: "Sidebar theme toggle", state: .working, line: "Patch · 4 steps", host: "mba2", folder: "app", time: "48s", symbol: "pencil.line"),
        .init(name: "Invoice export", state: .working, line: "Run · 11 steps · 2 agents", host: "studio", folder: "billing", time: "3m 12s", symbol: "apple.terminal"),
    ]
    static let recent: [MockAgent] = [
        .init(name: "Docs site migration", state: .unread,
              line: "Moved the docs to Starlight; the old MkDocs config is gone and every old link redirects.",
              host: "ai", folder: "docs", time: "3:12 AM"),
        .init(name: "Flaky login test", state: .idle,
              line: "The login test waits for the session cookie now, and it passed twenty runs in a row.",
              host: "mba2", folder: "e2e", time: "2:47 AM", muted: true),
        .init(name: "Rate limiter for the API", state: .idle,
              line: "Added a token bucket per key, with a 429 and Retry-After once it runs dry.",
              host: "ai", folder: "api", time: "Yesterday"),
    ]
    static let offline: [MockAgent] = [
        .init(name: "Nightly backup check", state: .unread, line: "All seven nightly backups restored cleanly into a scratch database.",
              host: "vps", folder: "ops", time: "1:40 AM", stale: true),
        .init(name: "Log rotation", state: .idle, line: "Logs rotate daily now and keep two weeks.", host: "vps", folder: "~",
              time: "Yesterday", stale: true),
    ]
}

/// A1: the list. `filter` 1 shows Needs you alone; `scrolled` to its end (A1d: Recent and Offline).
struct AgentsListScreen: View {
    var filter = 0
    var scrolled = false
    /// A1e: grouped by host (the menu's Host), each host a section, the host gone from its rows.
    var byHost = false
    /// A1f: the bar's menu, what to show and how to group it (`AgentsGroupMenu`).
    var menuOpen = false
    var body: some View {
        RootScreen(selected: 1) {
            ScrollViewReader { proxy in
                List {
                    if byHost {
                        let all = MockAgents.needsYou + MockAgents.working + MockAgents.recent
                        ForEach(["mba2", "studio", "ai"], id: \.self) { host in
                            section(host, all.filter { $0.host == host }, tint: MockAgents.tint(host))
                        }
                        offline("vps", tint: MockAgents.tint("vps"), footer: "Offline · updated 2h ago · Connection refused")
                    } else {
                        section("Needs you", MockAgents.needsYou)
                        if filter == 0 {
                            section("Working", MockAgents.working)
                            section("Recent", MockAgents.recent)
                            offline("Offline", folds: true, footer: "vps · Offline · updated 2h ago · Connection refused")
                        }
                    }
                }
                .listStyle(.insetGrouped)
                .listSectionSpacing(20)
                .contentMargins(.top, 0, for: .scrollContent)
                .scrollContentBackground(.hidden)
                .task {
                    // A1d: Recent's first row at the top, so Offline and its footer show.
                    guard scrolled else { return }
                    try? await Task.sleep(for: .milliseconds(300))
                    proxy.scrollTo(MockAgents.recent[0].id, anchor: .top)
                }
            }
        }
        .environment(\.agentsMenuLit, byHost || filter != 0)
        .overlay(alignment: .topLeading) {
            if menuOpen {
                MenuMock(groups: [
                    [.init(title: "All", symbol: "text.bubble", checked: true), .init(title: "Needs you", symbol: "exclamationmark.bubble", checked: false),
                     .init(title: "Unread", symbol: "envelope.badge", checked: false)],
                    [.init(title: "Status", symbol: "exclamationmark.bubble", checked: true), .init(title: "Host", symbol: "desktopcomputer", checked: false),
                     .init(title: "Host and Space", symbol: "square.on.square", checked: false)],
                ]).padding(.leading, 16)
            }
        }
    }

    private func offline(_ title: String, tint: Color? = nil, folds: Bool = false, footer: String) -> some View {
        Section {
            ForEach(MockAgents.offline) { row($0) }
        } header: {
            HStack(spacing: 6) {
                Text(title).foregroundStyle(tint ?? .secondary)
                Text("\(MockAgents.offline.count)").foregroundStyle(.tertiary).monospacedDigit()
                if folds { Spacer(); Image(systemName: "chevron.down").font(.footnote.weight(.semibold)) }
            }
        } footer: { Text(footer) }
    }

    private func section(_ title: String, _ rows: [MockAgent], tint: Color? = nil) -> some View {
        Section {
            ForEach(rows) { row($0) }
        } header: {
            HStack(spacing: 6) {
                Text(title).foregroundStyle(tint ?? .secondary)
                Text("\(rows.count)").foregroundStyle(.tertiary).monospacedDigit()
            }
        }
    }

    private func row(_ agent: MockAgent) -> some View {
        AgentRowMock(agent: agent, host: !byHost)
            .listRowInsets(EdgeInsets(top: 0, leading: 12, bottom: 0, trailing: 16))
            .alignmentGuide(.listRowSeparatorLeading) { _ in 36 }
            .listRowBackground(Color.groupedRow)
    }
}

extension EnvironmentValues {
    /// The bar's menu shows something other than all, or groups by other than status: its glyph is lit.
    @Entry var agentsMenuLit = false
}

/// `AgentRow` at its default two lines: the mark, the name (bell.slash when muted) and the time, amber and counting while
/// the agent works; the status beside the host's name (none when grouped by host). A stale row dims whole.
struct AgentRowMock: View {
    let agent: MockAgent
    var host = true

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Group {
                if agent.state == .working { WorkingGlyph(size: 14) } else { Circle().fill(agent.dot ?? .clear).frame(width: 10, height: 10) }
            }
            .frame(width: 14)
                .alignmentGuide(.firstTextBaseline) { $0[VerticalAlignment.center] + 4 }
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(agent.name).font(.headline).lineLimit(1).truncationMode(.tail)
                    if agent.muted {
                        Image(systemName: "bell.slash.fill").font(.caption).foregroundStyle(.secondary)
                    }
                    Spacer(minLength: 2)
                    Text(agent.time).font(.subheadline).monospacedDigit()
                        .foregroundStyle(agent.state == .working ? Color.stateWorking : .secondary).lineLimit(1).fixedSize().layoutPriority(1)
                }
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    HStack(spacing: 5) {
                        if let symbol = agent.symbol { Image(systemName: symbol).font(.caption.weight(.semibold)) }
                        Text(agent.line)
                    }
                        .font(.subheadline)
                        .foregroundStyle(agent.state == .needsYou ? Color.primary : .secondary)
                        .lineLimit(1)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    if host {
                        Text(agent.host).font(.subheadline).foregroundStyle(.secondary)
                            .lineLimit(1).layoutPriority(1)
                    }
                }
            }
        }
        .padding(.vertical, 10)
        .opacity(agent.stale ? 0.55 : 1)
        .contentShape(Rectangle())
    }
}

/// A1c: a row held: the list dimmed, the row lifted, its menu under it: Open, Mark as Read and Mute, then the tab's.
struct AgentsMenuScreen: View {
    var body: some View {
        AgentsListScreen()
            .overlay { Color.black.opacity(0.5).ignoresSafeArea() }
            .overlay(alignment: .topLeading) {
                VStack(alignment: .leading, spacing: 12) {
                    AgentRowMock(agent: MockAgents.needsYou[1])
                        .padding(.leading, 12).padding(.trailing, 16).frame(width: 370)
                        .background(Color.raisedRow, in: RoundedRectangle(cornerRadius: 26, style: .continuous))
                    MenuMock(groups: [
                        [.init(title: "Open", symbol: "bubble.left.and.bubble.right"), .init(title: "Mark as Read", symbol: "envelope.open"),
                         .init(title: "Mute", symbol: "bell.slash")],
                        [.init(title: "Rename…", symbol: "pencil"), .init(title: "Move to", symbol: "rectangle.portrait.and.arrow.right", chevron: true)],
                        [.init(title: "Detach", symbol: "eject"), .init(title: "Close Tab", symbol: "xmark")],
                    ])
                    .padding(.leading, 60)
                }
                .padding(.leading, 16).padding(.top, 246)
            }
    }
}

/// A2: `AgentsEmptyState`, why there are no rows: no host reached (each problem, Try Again), or none running (New Chat).
struct AgentsEmptyScreen: View {
    enum Kind { case offline, noAgents }
    let kind: Kind
    var body: some View {
        RootScreen(selected: 1, needsYou: 0) {
            switch kind {
            case .offline:
                message(symbol: "wifi.slash", title: "No host reached",
                        text: "studio and vps are not connected.\nvps: Connection refused", action: "Try Again")
            case .noAgents:
                message(symbol: "bubble.left.and.bubble.right", title: "No agents running",
                        text: "Start Claude, Codex, Pi, Antigravity or Grok in a space's tab, or start a chat here.", action: "New Chat")
            }
        }
    }

    private func message(symbol: String, title: String, text: String, action: String) -> some View {
        VStack(spacing: 10) {
            Image(systemName: symbol).font(.system(size: 30)).foregroundStyle(.secondary)
                .frame(width: 72, height: 72).background(Color.faintFill, in: Circle())
            Text(title).font(.title2.weight(.bold)).multilineTextAlignment(.center)
            Text(text).font(.subheadline).foregroundStyle(.secondary).multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
            Text(action).font(.headline)
                .padding(.horizontal, 22).padding(.vertical, 8).frame(minHeight: 50)
                .foregroundStyle(Color.onAccent)
                .background(Color.dispatchPink, in: Capsule())
                .shadow(color: Color.dispatchPink.opacity(0.3), radius: 9, y: 6)
                .padding(.top, 8)
        }
        .padding(.horizontal, 36)
    }
}
