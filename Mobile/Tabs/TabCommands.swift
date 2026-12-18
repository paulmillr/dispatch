import DispatchWire
import Foundation

/// The multiplexer a host's new spaces go to (plan 3.2): herdr when the host has it (its workspaces and tabs map one to
/// one onto spaces and tabs), else tmux, unless the host's record overrides it by name. Only server-owned multiplexers
/// count (`external`), installed and with a backend: the helper's native one dies with the SSH connection.
struct MultiplexerChoice: Equatable, Sendable {
    /// "herdr" or "tmux", as the mux part names it (Host detail's line, the per-host override).
    let name: String
    /// The backend new spaces are made in (its node id).
    let backend: UInt16
    /// "0.9.3", "3.7" (Host detail's "herdr 0.9.3" line).
    var version: String? = nil
    /// The Mac's warning for a tmux older than 3.7, else nil.
    var warning: String? = nil

    static let preference = ["herdr", "tmux"]

    /// The text the helper gives (and the Mac's Chat shows) when a tmux server cannot report bracketed-paste state.
    static let tmuxWarning = "This tmux server cannot report bracketed-paste state. Use the terminal to send input."

    static func ranked(_ multiplexers: [Api.MuxMultiplexer]) -> [Api.MuxMultiplexer] {
        multiplexers.filter { $0.external && $0.kind.name != nil }.sorted { rank($0.name) < rank($1.name) }
    }

    static func choose(_ value: Api.MuxBackends, override: String? = nil) -> MultiplexerChoice? {
        let ranked = available(value)
        return override.flatMap { name in ranked.first { $0.name == name } } ?? ranked.first
    }

    /// Every multiplexer a new space can go to (New space's Multiplexer), herdr first. The helper's native one is never
    /// offered: its sessions belong to the helper, which ends with the phone's connection (every trip to the
    /// background), and Spaces never lists them.
    static func available(_ value: Api.MuxBackends) -> [MultiplexerChoice] {
        value.multiplexers.filter { $0.external }
            .sorted { rank($0.name) < rank($1.name) }
            .compactMap { kind in
                let candidates = value.backends.filter { $0.kind == kind.kind }
                guard let backend = candidates.first(where: \.default) ?? candidates.first else { return nil }
                let warning = kind.kind == .tmux && kind.version.map(tmuxSupported) == false ? tmuxWarning : nil
                return MultiplexerChoice(name: kind.name, backend: backend.id, version: kind.version, warning: warning)
            }
    }

    private static func rank(_ name: String) -> Int { preference.firstIndex(of: name) ?? preference.count }

    /// tmux 3.7 and later report bracketed-paste state ("3.7", "3.7a", "next-3.8"; an unreadable version counts as able).
    static func tmuxSupported(_ version: String) -> Bool {
        let trimmed = version.hasPrefix("tmux ") ? String(version.dropFirst(5)) : version
        let digits = trimmed.drop { !$0.isNumber }
        let parts = digits.split(separator: ".", maxSplits: 1)
        guard let major = parts.first.flatMap({ Int($0) }) else { return true }
        let minor = parts.count > 1 ? Int(parts[1].prefix { $0.isNumber }) ?? 0 : 0
        return (major, minor) >= (3, 7)
    }
}

/// A folder the host's agents worked in, newest first (New space's recent folders): a `chat.projects` row (upstream 0.1.6
/// `projects.recent`), from the agents' own session stores.
struct TabsRecentProject: Equatable, Sendable {
    let path: String
    var time: Date? = nil
    var agents: [String] = []
    /// Whether the folder exists on the host now (a gone one is not offered).
    var exists: Bool = true
}

/// The three ways to close, with the Mac's names (its tab and space menus: Close Tab, Detach, Terminate…).
enum TabsClose: Equatable, Sendable {
    /// Close Tab: terminate a tab whose panes are verified idle; a busy one is left as it is (`busy`) for the user to
    /// decide (the phone asks, then terminates). A space always detaches, as on the Mac (docs/integrations.md: "Close
    /// space, Detach, and quit always detach").
    case close
    /// Keep the work running on the server; the tab leaves this connection's lists.
    case detach
    /// End the windows or panes and the processes running inside them (asks first, as the Mac does).
    case terminate
}

enum TabsCloseOutcome: Equatable, Sendable {
    case terminated, detached
    /// Close of a tab that runs work: nothing changed, the tab stays.
    case busy
}

/// The Mac's confirmation for Terminate (AppDelegate.confirmTermination), word for word.
enum TabsTerminateCopy {
    static func title(tab name: String) -> String { "Terminate tab “\(name)”?" }
    static func title(space name: String) -> String { "Terminate space “\(name)”?" }
    static let message = "This ends its server windows or panes and the processes running inside them. To keep work running, use Detach."
    static let confirm = "Terminate"
}

/// Close of a tab that runs work asks first, naming what runs; an idle tab or an agent whose turn is over closes at once.
enum TabsCloseCopy {
    static func title(tab name: String) -> String { "Close “\(name)”?" }
    static let consequence = "Terminating ends it. To keep it running, detach it from the tab’s menu."
    static let confirm = "Terminate"

    /// "Codex is still working.", "Claude Code is waiting for you.", "pnpm dev is still running.": the agent by its name
    /// and state, else the window's program, else nothing named.
    static func message(agent: String?, state: PaneUrgency?, program: String?) -> String {
        let running = if let agent {
            switch state {
            case .running?: "\(agent) is still working."
            case .waiting?: "\(agent) is waiting for you."
            default: "\(agent) is still running."
            }
        } else if let program, !MobileTab.isShell(program) {
            "\(program) is still running."
        } else {
            "Something is still running in it."
        }
        return "\(running) \(consequence)"
    }
}

/// The Tabs area's operations on a host's route. Stateless: each call is one mux command, in the order made.
struct TabCommands: Sendable {
    let route: UInt64

    /// A new pane under `parent`: a backend id makes a new space (herdr workspace, tmux session), a space node a new tab
    /// in it. The phone never creates splits.
    func createTerminal(parent: UInt64, cwd: String?) async throws -> UInt64 {
        let directory = cwd.map { Array($0.utf8) }
        return UInt64(try await Mux.send(Api.Commands.MuxCreate.self, .init(parent: try Mux.node(parent), directory: directory), route: route).pane)
    }

    /// `chat.projects`: the folders the host's agents worked in, newest first.
    func recentProjects(limit: Int = 30) async throws -> [TabsRecentProject] {
        try await AppHelper.call(Api.Commands.ChatProjects.self, .init(limit: UInt16(clamping: limit)), route: route).projects.map {
            TabsRecentProject(path: String(decoding: $0.path, as: UTF8.self), time: Date(timeIntervalSince1970: Double($0.timeMs) / 1000),
                              agents: $0.agents, exists: $0.exists)
        }
    }

    /// `memberships.move` of a tab within its space (P2d's reorder) or into another (Move to), or of detached work back
    /// under its parent.
    func move(_ node: UInt64, parent: UInt64, before: UInt64?) async throws {
        try await Mux.send(Api.Commands.MuxMove.self, .init(node: try Mux.node(node), parent: try Mux.node(parent),
                                                            before: try before.map(Mux.node)), route: route)
    }

    /// Detached work (a tmux retained view) shown again.
    func restore(_ node: UInt64) async throws {
        try await Mux.send(Api.Commands.MuxDetach.self, .init(node: try Mux.node(node), detached: false), route: route)
    }

    func rename(_ node: UInt64, to name: String) async throws {
        try await Mux.send(Api.Commands.MuxRename.self, .init(node: try Mux.node(node), name: name), route: route)
    }

    /// The Mac's policy. Closing a space detaches it. Closing a tab dismisses it: idle work closes, busy work is
    /// detached and keeps running.
    /// Verify idle on the helper without changing the tab. Unavailable inspection asks the user.
    func idle(_ node: UInt64) async throws -> Bool {
        do {
            let checked = try await Mux.send(Api.Commands.MuxDismiss.self,
                                            .init(node: try Mux.node(node), check: true), route: route)
            return !checked.closed && !checked.confirmation
        } catch is CancellationError {
            throw CancellationError()
        } catch {
            return false
        }
    }

    func close(_ node: UInt64, _ how: TabsClose, space: Bool = false) async throws -> TabsCloseOutcome {
        let id = try Mux.node(node)
        switch how {
        case .close where space, .detach:
            try await Mux.send(Api.Commands.MuxDetach.self, .init(node: id, detached: true), route: route)
            return .detached
        case .terminate:
            try await Mux.send(Api.Commands.MuxKill.self, .init(node: id), route: route)
            return .terminated
        case .close:
            let dismissed = try await Mux.send(Api.Commands.MuxDismiss.self, .init(node: id), route: route)
            return dismissed.confirmation ? .busy : .terminated
        }
    }
}

/// What failed, for the alert a screen shows.
struct TabsFailure: Error, Equatable, LocalizedError {
    let message: String
    var errorDescription: String? { message }
    static let disconnected = TabsFailure(message: "The host is not connected.")
    /// Connected, but its spaces are still the last-known ones (their ids are not this connection's).
    static let loading = TabsFailure(message: "The host's spaces are still loading. Try again in a moment.")
    static let noMultiplexer = TabsFailure(message: "This host has neither herdr nor tmux. Install one to keep spaces running.")
}

extension MobileWorkspace {
    /// The commands on this connection; `nodes`: the request names node ids from the spaces shown, which must then be
    /// this connection's (`TabsHost.live`).
    func commands(nodes: Bool = true) throws -> TabCommands {
        guard let route else { throw TabsFailure.disconnected }
        if nodes, !host.live { throw TabsFailure.loading }
        return TabCommands(route: route)
    }

    /// M7a's recent project folders (`chat.projects`): existing ones, newest first; on a failed request the ones known
    /// before (none at first: the sheet then shows Home and Other folder… only). Kept in `recents`, which the sheet shows
    /// at once (fetched when the host connects) and refreshes (upstream 0.1.6 MobileWorkspace.recentProjects).
    @discardableResult
    func recentProjects(limit: Int = 30) async -> [TabsRecentProject] {
        guard let commands = try? commands(nodes: false) else { return [] }
        guard let rows = try? await commands.recentProjects(limit: limit) else { return recents }
        let found = rows.filter(\.exists)
        if recents != found { recents = found }
        return found
    }

    /// The host's multiplexers and where new spaces go (`override` is the host's own choice, by name).
    @discardableResult
    func detect(override: String? = nil) async throws -> MultiplexerChoice? {
        guard let route else { throw TabsFailure.disconnected }
        var value = try await Mux.backends(route: route)
        // An installed server-owned multiplexer the host does not follow has no backend until asked for: find its running
        // server (a blank key never starts one), so it is offered too (a herdr workspace another client made).
        let unfound = value.multiplexers.filter { kind in
            kind.external && kind.kind != .native && (kind.program != nil || kind.version != nil)
                && !value.backends.contains { $0.kind == kind.kind }
        }
        if !unfound.isEmpty {
            for kind in unfound { _ = try? await AppHelper.call(Api.Commands.MuxFind.self, .init(kind: kind.kind, key: ""), route: route) }
            value = try await Mux.backends(route: route)
        }
        let available = MultiplexerChoice.available(value)
        if multiplexers != available { multiplexers = available }
        let chosen = override.flatMap { name in available.first { $0.name == name } } ?? available.first
        if choice != chosen { choice = chosen }
        return chosen
    }

    /// M7a: a new space in `directory` (absolute or `~/…`) on `multiplexer` (nil: `choice`, the followed one): a first
    /// terminal under that backend as the new herdr workspace or tmux space, then, when `name` is not empty, mux.rename
    /// once the tree shows it.
    /// Without a name the server names it after its folder, following
    /// it until renamed. Returns its first tab, which Create opens. The host shows one multiplexer's spaces at a time: on
    /// another one, `follow` switches the host to it (its saved preference) once its server runs, so the new space shows
    /// up.
    func createSpace(name: String, directory: String?, on multiplexer: MultiplexerChoice? = nil,
                     follow: @MainActor (String) -> Void = { _ in }, timeout: Duration = .seconds(10)) async throws -> MobileTab {
        let commands = try commands(nodes: false)
        let before = Set(spaces.map(\.ref.key))
        guard let target = multiplexer ?? choice else { throw TabsFailure.noMultiplexer }
        // The host session's open of the same backend brings the new space's tree.
        let backend = UInt64(target.backend)
        let switching = target.name != choice?.name
        if switching {
            follow(target.name)
            choice = target
        }
        let cwd = directory.map(host.expand).flatMap { $0.isEmpty ? nil : $0 }
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let terminal = try await commands.createTerminal(parent: backend, cwd: cwd)
        guard let tab = await tab(for: terminal, timeout: timeout) else {
            throw TabsFailure(message: "The space was created, but the host has not shown it yet.")
        }
        // The helper creates the space: never open a terminal still in a space that existed before.
        await waitUntil(timeout: timeout) { !before.contains(tab.space.key) && space(of: tab) != nil }
        guard let space = space(of: tab), !before.contains(tab.space.key) else {
            if self.tab(tab.ref.key) != nil { _ = try? await close(tab: tab, .close) }
            throw TabsFailure(message: "The space was created, but the host has not shown it yet.")
        }
        if !trimmed.isEmpty { try await commands.rename(space.node, to: trimmed) }
        return tab
    }

    /// Until `done` holds of a live snapshot, at most `timeout`.
    private func waitUntil(timeout: Duration, _ done: () -> Bool) async {
        let deadline = ContinuousClock.now + timeout
        while !(host.live && done()), ContinuousClock.now < deadline, !Task.isCancelled {
            try? await Task.sleep(for: .milliseconds(100))
        }
    }

    /// New tab in a space: a new window (tmux) or tab (herdr) in the directory the space's active tab is in. No `cwd`,
    /// as the Mac sends none to a multiplexer: the server knows its focused pane's live directory (tmux
    /// `#{pane_current_path}`), which a folder the topology last reported may no longer be. An iPad's Split Right and
    /// Split Down pass the focused pane's tab's folder (`cwd`), as the Mac's splits open in the focused tab's: the
    /// server's active window may be another.
    func newTab(in space: MobileSpace, cwd: String? = nil, timeout: Duration = .seconds(10)) async throws -> MobileTab {
        let commands = try commands()
        let terminal = try await commands.createTerminal(parent: space.node, cwd: cwd)
        guard let tab = await tab(for: terminal, timeout: timeout) else {
            throw TabsFailure(message: "The tab was created, but the host has not shown it yet.")
        }
        return tab
    }

    /// The new name shows at once (`renaming`), the server's back if it refuses.
    func rename(space: MobileSpace, to name: String) async throws {
        let commands = try commands()
        try await renaming(space.ref.key, to: name) { try await commands.rename(space.node, to: name) }
    }

    func rename(tab: MobileTab, to name: String) async throws {
        let commands = try commands()
        try await renaming(tab.ref.key, to: name) { try await commands.rename(tab.node, to: name) }
    }

    /// Close, Detach or Terminate a tab. It leaves the list at once and comes back if the helper refuses.
    @discardableResult
    func close(tab: MobileTab, _ how: TabsClose) async throws -> TabsCloseOutcome {
        try await close(node: tab.node, how, space: false)
    }

    @discardableResult
    func close(space: MobileSpace, _ how: TabsClose) async throws -> TabsCloseOutcome {
        try await close(node: space.node, how, space: true)
    }

    /// Whether the tab's panes are verified idle, so Close can end it without asking (`TabCommands.idle`).
    func idle(tab: MobileTab) async throws -> Bool {
        try await commands().idle(tab.node)
    }

    private func close(node: UInt64, _ how: TabsClose, space: Bool) async throws -> TabsCloseOutcome {
        let commands = try commands()
        hide(node)
        do {
            let outcome = try await commands.close(node, how, space: space)
            if outcome == .busy { reveal(node) }
            return outcome
        } catch {
            reveal(node)
            throw error
        }
    }

}
