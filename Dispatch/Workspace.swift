import DispatchCore
import Foundation
import Observation

/// All ownership changes happen here. Views never own shell lifetime.
@MainActor @Observable
final class Workspace {
    // Layout mutations publish a complete value through updateLayout. Readers observe its structure; a change
    // to tab titles or directories alone notifies only the views that show them (`liveTab`, `liveSpace`,
    // `liveName`, `directory(forSurface:)`), so a terminal title never re-renders the whole window.
    @ObservationIgnored private var committedLayout = WorkspaceLayout(spaces: [], selectedSpace: nil)
    private var structureRevision: UInt64 = 0
    @ObservationIgnored private var labelRevisions: [UUID: TabLabelRevisions] = [:]
    private var layout: WorkspaceLayout {
        _ = structureRevision
        return committedLayout
    }
    var spaces: [Space] {
        get { layout.spaces }
        set { commitLayout(WorkspaceLayout(spaces: newValue, selectedSpace: selectedSpace)) }
    }
    private(set) var layoutRevision: UInt64 = 0
    let hostMoveMotion = HostMoveMotion()
    let footerLayout = WorkspaceFooterLayout()
    let prefixKeys = PrefixKeys()
    @ObservationIgnored var mutedSessions = MutedSessions()
    var selectedSpace: UUID? {
        get { layout.selectedSpace }
        set { commitLayout(WorkspaceLayout(spaces: spaces, selectedSpace: newValue)) }
    }
    var focusRequest = System.uuid()
    struct PaneFocusFeedback {
        let id = System.uuid()
        let paneID: UUID
        let expiresAt = Date.now.addingTimeInterval(0.55)
    }
    var paneFocusFeedback: PaneFocusFeedback?
    var defaultDirectory = System.home.path
    let hosts = HostRegistry()
    var spaceOrder: SpaceOrder = .tree
    /// Settings' vertical tabs (Preferences.verticalTabs): no tab strips; the sidebar lists the shown space's tabs.
    /// Presentation only: spaces, panes and tabs are the same either way.
    var verticalTabs = false
    /// Vertical tabs' sidebar is back at the spaces (its Back button) instead of inside the shown space. Showing a
    /// space goes into it again (`selectSpace`). View state, never saved.
    var sidebarListsSpaces = false
    /// The main window's room for panes (`MainView` measures it, on resizes and screen changes). Layouts of more than
    /// four panes need it (`hasRoom`); nil, as before a window shows and in tests that set none, leaves them all open.
    /// A layout already applied never changes when the room shrinks: its panes only get smaller. View state, never saved.
    var layoutRoom: LayoutRoom?
    @ObservationIgnored var hostPlacements: [UUID: HostPlacement] = [:]
    @ObservationIgnored var owningMachineForTab: ((TerminalTab) -> TerminalMachine)?
    @ObservationIgnored var onForgetHost: () -> Void = {}
    @ObservationIgnored var onCloseTabs: ([UUID]) -> Void = { _ in }
    @ObservationIgnored var machineForTab: ((TerminalTab) -> TerminalMachine)?
    @ObservationIgnored var helpers: [HelperWorkspace.Endpoint: HelperWorkspace] = [:]
    /// Tests may retain a multiplexer’s launching shell; production always closes it once the client attaches.
    var closeLaunching: [String: Bool] = [:]
    /// Logins a Disconnect ended as their route's carriers (HelperWorkspace.stop): their panes here stay hidden.
    @ObservationIgnored var endedCarriers: Set<UUID> = []

    /// Compute the complete next layout off the observable storage. A throwing
    /// mutation leaves the current layout and its effects unchanged.
    @discardableResult
    func updateLayout<Result>(_ update: (inout WorkspaceLayout) throws -> Result) rethrows -> Result {
        var next = committedLayout
        let result = try update(&next)
        commitLayout(next)
        return result
    }

    private func commitLayout(_ proposed: WorkspaceLayout) {
        var next = proposed
        guard committedLayout != next else { return }
        let previous = committedLayout
        // The selected space went (its last tab closed): the space beside it as the sidebar lists them (by host in tree
        // order), next or else previous, as a closed tab's neighbor; `removeSpace` alone only knows the stored order.
        // A selection the update chose itself is kept, and so is one an update that also adds a space makes (a tmux
        // session switch replaces its space).
        if let gone = previous.selectedSpace, !next.spaces.contains(where: { $0.id == gone }),
           Set(next.spaces.map(\.id)).isSubset(of: previous.spaces.map(\.id)),
           let stored = previous.spaces.firstIndex(where: { $0.id == gone }), !next.spaces.isEmpty,
           next.selectedSpace == next.spaces[min(stored, next.spaces.count - 1)].id {
            let order = presentationSpaces.map(\.id), remaining = Set(next.spaces.map(\.id))
            if let index = order.firstIndex(of: gone),
               let pick = order[(index + 1)...].first(where: remaining.contains) ?? order[..<index].last(where: remaining.contains) {
                next.selectedSpace = pick
            }
        }
        let changed = previous.spaces != next.spaces
        if changed {
            // Capture departure chrome before publishing the completed layout.
            hostMoveMotion.reconcile(from: previous.spaces, to: next.spaces, groupedByHost: spaceOrder == .tree)
        }
        let labels = changed ? Self.labelChanges(from: previous.spaces, to: next.spaces) : (titles: [], directories: [])
        let structural = previous.selectedSpace != next.selectedSpace
            || (labels.titles.isEmpty && labels.directories.isEmpty)
            || Self.unlabeled(previous.spaces) != Self.unlabeled(next.spaces)
        committedLayout = next
        if changed { layoutRevision &+= 1 }
        if structural {
            structureRevision &+= 1
            let tabs = Set(next.spaces.flatMap(\.tabs).map(\.id))
            labelRevisions = labelRevisions.filter { tabs.contains($0.key) }
        }
        for id in labels.titles { labelRevisions[id]?.title &+= 1 }
        for id in labels.directories { labelRevisions[id]?.directory &+= 1 }
        // A shown tab starts its terminal when the layout shows it, not when a render mounts its view: what the app
        // asks its helper must not depend on whether a frame was drawn before the selection moved on.
        if let space = current {
            for pane in space.panes where space.layout.paneIDs.contains(pane.id) {
                if let tab = pane.activeTab, tab.terminal == nil { helper(space)?.present(tab) }
            }
        }
    }

    /// Tabs whose shown title (automatic or custom) or directory differs between two layouts.
    private static func labelChanges(from old: [Space], to new: [Space]) -> (titles: [UUID], directories: [UUID]) {
        let before = Dictionary(old.flatMap(\.tabs).map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        var titles: [UUID] = [], directories: [UUID] = []
        for tab in new.flatMap(\.tabs) {
            guard let previous = before[tab.id] else { continue }
            if previous.title != tab.title || previous.customTitle != tab.customTitle { titles.append(tab.id) }
            if previous.directory != tab.directory { directories.append(tab.id) }
        }
        return (titles, directories)
    }

    private static func unlabeled(_ spaces: [Space]) -> [Space] {
        spaces.map { space in
            var space = space
            space.updateTabs { $0.title = ""; $0.customTitle = nil; $0.directory = "" }
            return space
        }
    }

    private func observeLabels(of id: UUID, title: Bool = true, directory: Bool = true) {
        let revisions = labelRevisions[id] ?? TabLabelRevisions()
        labelRevisions[id] = revisions
        if title { _ = revisions.title }
        if directory { _ = revisions.directory }
    }

    /// The tab's current value; reading it in a view re-renders on its title or directory as well as on the layout.
    func liveTab(_ id: UUID) -> TerminalTab? {
        observeLabels(of: id)
        return committedLayout.spaces.lazy.flatMap(\.tabs).first { $0.id == id }
    }

    /// The space with its tabs' current titles and directories.
    func liveSpace(_ space: Space) -> Space {
        for tab in space.tabs { observeLabels(of: tab.id) }
        return committedLayout.spaces.first { $0.id == space.id } ?? space
    }

    /// The space's current name, which can follow its first tab's directory.
    func liveName(_ space: Space) -> String {
        if space.usesDirectoryName, let first = space.tabs.first { observeLabels(of: first.id, title: false) }
        return (committedLayout.spaces.first { $0.id == space.id } ?? space).name
    }

    var current: Space? { spaces.first { $0.id == selectedSpace } }
    var activeTab: TerminalTab? { current?.activeTab }
    var activeSurfaceID: UUID? { activeTab?.focusedSurfaceID }
    func isSurfacePresented(_ id: UUID) -> Bool {
        guard let space = current else { return false }
        return space.panes.contains { pane in
            guard space.layout.paneIDs.contains(pane.id), let tab = pane.activeTab else { return false }
            return tab.surfaceIDs.contains(id)
        }
    }
    func directory(forSurface id: UUID) -> String? {
        observeLabels(of: id, title: false)
        return committedLayout.spaces.lazy.flatMap(\.tabs).first { $0.id == id }?.directory
    }
    var allTabIDs: Set<UUID> { Set(spaces.flatMap { $0.tabs.map(\.id) }) }
    /// Whether tab `id`'s terminal is gone from its server (`TerminalTab.gone`).
    func isGone(_ id: UUID) -> Bool { spaces.contains { $0.tabs.contains { $0.id == id && $0.isGone } } }

    /// Closes gone tabs (`TerminalTab.gone`): here only, never on a server (their old ids could name other nodes). A
    /// window or space left with nothing goes too.
    func removeGone(_ ids: Set<UUID>) {
        let ids = ids.filter(isGone)
        guard !ids.isEmpty else { return }
        updateLayout { next in
            for id in ids { _ = next.detachTab(id) }
            next.spaces.removeAll { $0.tabs.isEmpty }
            if !next.spaces.contains(where: { $0.id == next.selectedSpace }) { next.selectedSpace = next.spaces.first?.id }
        }
        onCloseTabs(Array(ids))
        focusRequest = System.uuid()
    }
    var allSurfaceIDs: Set<UUID> { allTabIDs }

    typealias TabLocation = (space: Int, pane: Int, tab: Int)

    func location(ofTab id: UUID) -> TabLocation? {
        WorkspaceLayout(spaces: spaces, selectedSpace: selectedSpace).location(ofTab: id)
    }

    private func location(ofPane id: UUID) -> (space: Int, pane: Int)? {
        WorkspaceLayout(spaces: spaces, selectedSpace: selectedSpace).location(ofPane: id)
    }

    func newSpace() {
        if followsDetectedSSH { newNativeSpace(); return }
        newBackendSpace()
    }

    func newSpaceSource(on host: HostID) -> Space? {
        if let current, current.hostID == host { return current }
        let candidates = presentationSpaces.filter { $0.hostID == host }
        return candidates.first { $0.structured } ?? candidates.first
    }

    /// A new space on a host: its terminal runs there (through ssh for another host), starting that
    /// backend's program when one is chosen.
    func newSpace(on host: HostID, backend: SpaceBackend? = nil) {
        let primarySource = newSpaceSource(on: host)
        let primaryScope: String? = primarySource?.remote.flatMap { TerminalRuntime.shared.ssh.links[$0]?.scope.key }
            ?? primarySource?.activeTab.flatMap { TerminalRuntime.shared.ssh.presentationScope(for: $0.focusedSurfaceID) }
        let sources = [primarySource].compactMap { $0 }
            + (backend == nil ? [] : presentationSpaces.filter { candidate in
                guard candidate.hostID == host else { return false }
                if let primaryScope, let remote = candidate.remote,
                   let scope = TerminalRuntime.shared.ssh.links[remote]?.scope.key {
                    return scope == primaryScope
                }
                return true
            })
        if backend != .native, let source = sources.first(where: { space in
            // A Disconnect's stopped helper keeps its spaces offline; it creates nothing (HelperWorkspace.create).
            guard space.structured, let node = space.backend, let helper = self.helper(space), !helper.stopped else { return false }
            return helper.external(node) && (backend == nil || helper.multiplexer(of: node) == backend?.rawValue)
        }), let helper = self.helper(source), let node = source.backend {
            helper.create(node, in: source)
            return
        }
        // This Mac's new space is a local shell (0.1.9), whatever its source tab reached by a typed ssh.
        let helper: HelperWorkspace?
        if host == .local {
            helper = nil
        } else if let direct = primarySource?.remote.flatMap({ helpers[.remote($0)] }).flatMap({ $0.stopped ? nil : $0 })
            ?? routed(primarySource?.activeTab.flatMap { hosts.terminals[$0.focusedSurfaceID] }) {
            helper = direct
        } else {
            // Never pick arbitrarily across live helpers from different SSH integration scopes that reported the same HostID.
            let candidates = helpers.values.filter { $0.host == host && $0.endpoint.connection != nil && !$0.stopped }
            if let primaryScope {
                helper = candidates.first { candidate in
                    candidate.endpoint.connection.flatMap { TerminalRuntime.shared.ssh.links[$0]?.scope.key } == primaryScope
                }
            } else {
                let scopes = Set(candidates.compactMap { $0.endpoint.connection.flatMap { TerminalRuntime.shared.ssh.links[$0]?.scope.key } })
                helper = (candidates.count == 1 || (scopes.count == 1 && !candidates.isEmpty)) ? candidates.first : nil
            }
        }
        let shell = helper?.endpoint.connection.flatMap { TerminalRuntime.shared.ssh.links[$0]?.launch.shell }
        guard let machine = shell.map(TerminalMachine.ssh) ?? newSpaceMachine(on: host) else { return }
        var tab = TerminalTab(directory: machine == .local ? newSpaceDirectory : "")
        tab.machine = machine
        // A host on a route: a pane of its helper (mux.create on that route) takes the helper's host; else a new login
        // typed in a local tab (SSHShell.command) runs the backend's command there.
        if let connection = helper?.endpoint.connection {
            guard let opened = TerminalRuntime.shared.ssh.newSpace(tab.id, from: connection, command: backend?.command) else { return }
            tab.isConnecting = true
            var space = Space(name: initialSpaceName(for: machine), tab: tab, usesDirectoryName: true)
            space.hostID = host
            space.remote = opened
            addSpace(space)
            return
        }
        if helper != nil { tab.launchCommand = backend?.command } else {
            tab.launchCommand = machine.command(running: backend?.command)
            hosts.seed(tab.id, from: host, generation: System.uuid())
        }
        var space = Space(name: initialSpaceName(for: machine), tab: tab, usesDirectoryName: true)
        space.hostID = host
        space.remote = helper?.endpoint.connection
        addSpace(space)
    }

    /// The helper of the connection a host context came over (its generation is that connection's id), when it reaches
    /// the host on a route (ssh.open, or ssh typed in a pane).
    private func routed(_ context: TerminalHostContext?) -> HelperWorkspace? {
        guard let context, context.host != .local else { return nil }
        return helpers[.remote(SSHConnectionID(context.generation))].flatMap { $0.stopped ? nil : $0 }
    }

    func newSpaceMachine(on host: HostID) -> TerminalMachine? {
        if host == .local { return .local }
        if let source = newSpaceSource(on: host), let tab = source.activeTab {
            // A restored backend's panes have no live route yet; retain its host's saved SSH launch.
            if let connection = source.remote,
               let recipe = TerminalRuntime.shared.hosts.reconnect.recipes[connection], recipe.host == host {
                return .ssh(recipe.shell)
            }
            let machine = machineForTab?(tab) ?? tab.machine
            if case .ssh = machine { return machine }
        }
        // An unbound pane is local until its host connects; the host request must still start SSH.
        return hosts.record(host).destinations.first.map { .ssh(SSHShell(destination: $0)) }
    }

    /// The helper hosting a space's backend: its SSH link's, else this Mac's.
    func helper(_ space: Space?) -> HelperWorkspace? {
        helpers[space?.remote.map { .remote($0) } ?? .local]
    }

    /// The helper of the space holding this space, window or tab id.
    func helper(containing id: UUID) -> HelperWorkspace? {
        helper(spaces.first { $0.id == id || $0.containers.contains { $0.id == id } || $0.tabs.contains { $0.id == id } }
            ?? helpers.values.compactMap { $0.closingSpace(containing: id) }.first)
    }

    /// A quitting chat keeps its terminal binding after leaving the visible layout.
    func space(containingTab id: UUID) -> Space? {
        spaces.first { $0.tabs.contains { $0.id == id } }
            ?? helpers.values.compactMap { $0.closingSpace(containing: id) }.first
    }

    func newBackendSpace() {
        if let current, let helper = self.helper(current), !current.containers.isEmpty, let backend = current.backend {
            helper.create(backend, in: current)
        } else {
            newNativeSpace()
        }
    }

    var currentMachine: TerminalMachine { resolveMachine(using: machineForTab) }
    var owningMachine: TerminalMachine { resolveMachine(using: owningMachineForTab) }

    private func resolveMachine(using resolve: ((TerminalTab) -> TerminalMachine)?) -> TerminalMachine {
        guard let tab = activeTab else { return .local }
        if let resolve { return resolve(tab) }
        return tab.machine
    }

    var followsDetectedSSH: Bool {
        guard current?.structured == true else { return false }
        return currentMachine != .local && currentMachine != owningMachine
    }

    /// Where a new space on this Mac starts: the current tab's folder, as a new tab does, unless Settings names a folder
    /// for them. Without a tab whose shell is on this Mac, Home.
    var newSpaceDirectory: String {
        guard defaultDirectory == System.home.path, currentMachine == .local, let directory = activeTab?.directory,
              directory.hasPrefix("/") else { return defaultDirectory }
        return directory
    }

    func newNativeSpace() {
        // A host on a route: a new plain space there, as the host menu makes one.
        if currentMachine != .local, let context = activeSurfaceID.flatMap({ hosts.terminals[$0] }), routed(context) != nil {
            return newSpace(on: context.host, backend: .native)
        }
        let machine = currentMachine
        let tab = makeNativeTab(machine: machine, directory: machine == .local ? newSpaceDirectory : defaultDirectory)
        var space = Space(name: initialSpaceName(for: machine), tab: tab, usesDirectoryName: true)
        if let context = hosts.terminals[tab.id] { space.hostID = context.host }
        addSpace(space)
    }

    private func makeNativeTab(machine: TerminalMachine, directory: String) -> TerminalTab {
        // The launcher's cwd is local; the remote shell has not reported a directory yet.
        // An empty cwd lets Files use that helper's greeting home until OSC 7 arrives.
        var tab = TerminalTab(directory: machine == .local ? directory : "")
        tab.machine = machine; tab.launchCommand = machine.command()
        let context = machine == .local ? nil : activeSurfaceID.flatMap { hosts.terminals[$0] }
        if let context { hosts.seed(tab.id, from: context.host, generation: System.uuid()) }
        return tab
    }

    /// A new space on this Mac; its terminal starts `program` when given (a multiplexer's client,
    /// which the multiplexer then opens as its own space).
    func newLocalSpace(program: String? = nil) {
        var tab = TerminalTab(directory: newSpaceDirectory)
        tab.launchCommand = program
        addSpace(Space(name: nextSpaceName, tab: tab, usesDirectoryName: true))
    }

    func addSpace(_ space: Space) {
        updateLayout { next in next.spaces.append(space); next.selectedSpace = space.id }
        selectSpace(space.id)
    }

    /// Upstream starts a new SSH space with the default folder's name. Keep that as a label only:
    /// the remote shell has not reported a working directory yet.
    private func initialSpaceName(for machine: TerminalMachine) -> String {
        if machine != .local, let name = Space.directoryName(defaultDirectory) { return name }
        return nextSpaceName
    }

    var nextSpaceName: String {
        Self.nextSpaceName(in: spaces)
    }

    static func nextSpaceName(in spaces: [Space]) -> String {
        let used = Set(spaces.map(\.name))
        var number = 1
        while true {
            var value = number
            var suffix = ""
            while value > 0 {
                value -= 1
                suffix = String(UnicodeScalar(65 + value % 26)!) + suffix
                value /= 26
            }
            let name = "Space \(suffix)"
            if !used.contains(name) { return name }
            number += 1
        }
    }

    @discardableResult
    func reorderSpace(_ id: UUID, relativeTo target: UUID, after: Bool) -> Bool {
        guard id != target, let source = spaces.firstIndex(where: { $0.id == id }),
              let destinationSpace = spaces.first(where: { $0.id == target }),
              spaceOrder != .tree || spaces[source].hostID == destinationSpace.hostID else { return false }
        // The sidebar owns one order across all backends. Server snapshots
        // update these slots in place instead of grouping spaces by endpoint.
        updateLayout { next in
            let space = next.spaces.remove(at: source)
            let destination = next.spaces.firstIndex(where: { $0.id == target })!
            next.spaces.insert(space, at: destination + (after ? 1 : 0))
        }
        return true
    }

    func selectSpace(_ id: UUID, node: UInt64? = nil) {
        guard spaces.contains(where: { $0.id == id }) else { return }
        // Showing a space goes into it: vertical tabs' sidebar lists its tabs.
        if sidebarListsSpaces { sidebarListsSpaces = false }
        selectedSpace = id
        focusRequest = System.uuid()
        let container = current?.containers.first { $0.id == current?.activeWindow?.id }
        // A gone tab's window, or one still being made, has no node on the server to focus.
        if let target = node ?? container?.node ?? activeTab?.terminal, target != ContainerTab.goneNode { helper(current)?.focus(target) }
    }

    func selectTab(_ id: UUID) {
        guard let space = updateLayout({ $0.selectTab(id) }) else { return }
        selectSpace(space, node: activeTab?.terminal)
    }

    func selectSurface(_ id: UUID) {
        if activeSurfaceID == id { return }
        selectTab(id)
    }

    func newTab() {
        newTab(placement: current?.focusedPane)
    }

    private func newTab(placement: UUID?, splitting edge: PaneEdge? = nil) {
        let nativeSplit = edge.flatMap { edge in
            current.flatMap { space in space.activeTab.map { NativeSplitPlacement(space: space, original: $0, edge: edge) } }
        }
        if let current, let helper = self.helper(current), let node = current.node, !current.containers.isEmpty {
            helper.create(node, in: current, splitting: nativeSplit)
            return
        }
        guard let s = spaces.firstIndex(where: { $0.id == selectedSpace }),
              let p = spaces[s].panes.firstIndex(where: { $0.id == spaces[s].focusedPane }) else { newSpace(); return }
        let machine = currentMachine
        let directory = machine == .local ? activeTab?.directory ?? defaultDirectory : defaultDirectory
        let tab = makeNativeTab(machine: machine, directory: directory)
        updateLayout { next in
            next.spaces[s].panes[p].tabs.append(tab)
            if let edge {
                let host = hosts.terminals[tab.focusedSurfaceID]?.host ?? next.spaces[s].hostID
                if host == next.spaces[s].hostID,
                   tab.surfaceIDs.allSatisfy({ (hosts.terminals[$0]?.host ?? next.spaces[s].hostID) == host }) {
                    next.splitTab(tab.id, beside: next.spaces[s].panes[p].id, edge: edge)
                }
            } else { next.selectTab(tab.id) }
        }
        selectSpace(spaces[s].id)
    }

    /// A divider drag in any space.
    func resizeDivider(_ id: UUID, in spaceID: UUID, fraction: Double) {
        resizeSplit(id, in: spaceID, fraction: fraction)
    }

    func resizeSplit(_ id: UUID, in spaceID: UUID, fraction: Double) {
        guard fraction.isFinite, let index = spaces.firstIndex(where: { $0.id == spaceID }),
              fraction > 0, fraction < 1, spaces[index].layout.splitIDs.contains(id),
              abs((spaces[index].splitRatios[id] ?? -1) - fraction) > 0.0001 else { return }
        // A server's split moves at once on screen; its next topology confirms or corrects it.
        if helper(spaces[index])?.resize(id, fraction: fraction) == true {
            updateLayout { $0.spaces[index].splitFractions[id] = CGFloat(fraction) }
            return
        }
        updateLayout { $0.spaces[index].splitRatios[id] = fraction }
    }

    /// The panes Merge Panes joins: the innermost split around the focused pane (or window group).
    func splitToMerge() -> [UUID]? {
        guard let current else { return nil }
        if let presentation = current.presentation,
           let group = presentation.groups.first(where: {
               $0.windows.contains { $0 == current.selectedContainer }
           }) {
            return presentation.layout.splitPanes(containing: group.id)
        }
        return current.layout.splitPanes(containing: current.focusedPane)
    }

    /// ⌘D and ⇧⌘D always split, as in iTerm and Ghostty, up to four panes.
    func canSplitPane() -> Bool {
        guard canApplyLayout(.single), let current else { return false }
        if !current.containers.isEmpty { return (current.presentation?.groups.count ?? 1) < 4 }
        return current.panes.count < 4
    }

    /// A new tab, in the focused tab's folder, in a new pane beside the focused one.
    func splitPane(_ axis: SplitAxis) {
        guard canSplitPane(), current != nil, activeTab != nil else { return }
        newTab(placement: nil, splitting: axis == .columns ? .right : .bottom)
    }

    func canMergeSplit() -> Bool { canApplyLayout(.single) && splitToMerge() != nil }

    /// Joins the innermost split around the focused pane into one pane holding all its tabs, focus unchanged.
    func mergeSplit() {
        guard canMergeSplit(), let ids = splitToMerge(), let destination = ids.first,
              let s = spaces.firstIndex(where: { $0.id == selectedSpace }) else { return }
        if !spaces[s].containers.isEmpty, var presentation = spaces[s].presentation {
            let windows = ids.flatMap { id in presentation.groups.first { $0.id == id }?.windows ?? [] }
            guard let selected = spaces[s].selectedContainer,
                  let target = presentation.groups.firstIndex(where: { $0.id == destination }) else { return }
            presentation.groups[target].windows = windows
            presentation.groups[target].selected = selected
            presentation.groups.removeAll { ids.dropFirst().contains($0.id) }
            for id in ids.dropFirst() {
                if let layout = presentation.layout.removing(id) { presentation.layout = layout }
            }
            presentation.preset = presentation.groups.count == 1 ? .single : nil
            updateLayout { next in
                next.spaces[s].presentation = presentation
                next.spaces[s].splitRatios = next.spaces[s].splitRatios.filter { presentation.layout.splitIDs.contains($0.key) }
                next.spaces[s].selectedContainer = selected
            }
            selectSpace(spaces[s].id)
        } else {
            let tabs = ids.flatMap { id in spaces[s].panes.first { $0.id == id }?.tabs ?? [] }
            guard let selected = activeTab?.id,
                  let target = spaces[s].panes.firstIndex(where: { $0.id == destination }) else { return }
            for tab in tabs { supersedeHostPlacement(tab.id) }
            updateLayout { next in
                next.spaces[s].panes[target] = Pane(id: destination, tabs: tabs, selected: selected)
                next.spaces[s].panes.removeAll { ids.dropFirst().contains($0.id) }
                for id in ids.dropFirst() {
                    if let layout = next.spaces[s].layout.removing(id) { next.spaces[s].layout = layout }
                }
                next.spaces[s].preset = next.spaces[s].panes.count == 1 ? .single : nil
                let splitIDs = next.spaces[s].layout.splitIDs
                next.spaces[s].splitRatios = next.spaces[s].splitRatios.filter { splitIDs.contains($0.key) }
                next.selectTab(selected)
            }
            selectSpace(spaces[s].id)
        }
    }

    struct NativeSplitPlacement {
        let space: UUID
        let pane: UUID
        let originalTab: UUID
        let originalWindow: UUID?
        let edge: PaneEdge

        init(space: Space, original: TerminalTab, edge: PaneEdge) {
            self.space = space.id
            pane = space.focusedPane
            originalTab = original.id
            originalWindow = space.selectedContainer
            self.edge = edge
        }

        func apply(to layout: inout WorkspaceLayout, createdTab: UUID) -> Bool {
            guard layout.selectedSpace == space, createdTab != originalTab,
                  let s = layout.spaces.firstIndex(where: { $0.id == space }),
                  layout.spaces[s].tabs.contains(where: { $0.id == createdTab }) else { return false }
            let windows = layout.spaces[s].containers
            if let originalWindow,
               let created = windows.first(where: { $0.terminals.contains(where: { $0.id == createdTab }) }) {
                var presentation = layout.spaces[s].presentation
                    ?? TabPresentation(windows: windows.map(\.id), selected: created.id, preset: .single)
                presentation.select(originalWindow)
                guard presentation.move(created.id, beside: originalWindow, edge: edge) else { return false }
                layout.spaces[s].presentation = presentation
                layout.spaces[s].selectedContainer = created.id
                return true
            }
            guard let p = layout.spaces[s].panes.firstIndex(where: { $0.id == pane }) else { return false }
            layout.spaces[s].panes[p].selected = originalTab
            return layout.splitTab(createdTab, beside: pane, edge: edge) != nil
        }
    }

    func split(_ axis: SplitAxis) {
        guard let current else { return }
        if let selected = current.selectedContainer, !current.containers.isEmpty {
            let members = current.presentation?.groups.first { $0.windows.contains(selected) }?.windows ?? current.containers.map(\.id)
            if let other = members.first(where: { $0 != selected }) {
                _ = moveContainer(selected, beside: other, edge: axis == .columns ? .right : .bottom)
            }
            return
        }
        guard let pane = current.activePane,
              pane.tabs.count > 1 else { return }
        splitTab(pane.selected, beside: pane.id, edge: axis == .columns ? .right : .bottom)
    }

    /// Moves the space's tabs (a structured space's windows) into the preset's panes (`LayoutPreset.arrange`). The
    /// layout being left is remembered (`LayoutMemory`) and a layout chosen again gets its tabs and dividers back;
    /// choosing the layout already shown evens its dividers.
    @discardableResult
    func applyLayout(_ preset: LayoutPreset) -> Bool {
        guard let current, hasRoom(for: preset) else { return false }
        guard let s = spaces.firstIndex(where: { $0.id == selectedSpace }) else { return false }
        var memory = current.layoutMemory ?? LayoutMemory()
        let shown = current.containers.isEmpty ? current.preset : current.presentation?.preset ?? .single
        /// What the preset held when last left, after `leave`; none for the layout already shown.
        func recalled() -> LayoutMemory.Arrangement? { preset == shown ? nil : memory.presets[preset.rawValue] }
        func dividers(_ layout: PaneLayout) -> [UUID: Double] {
            layout.evenFractions.merging(recalled()?.dividers(of: layout) ?? [:]) { _, remembered in remembered }
        }
        if !current.containers.isEmpty {
            let windows = current.presentation?.orderedWindows ?? current.containers.map(\.id)
            guard windows.count >= preset.count, let selected = current.selectedContainer else { return false }
            var presentation = current.presentation ?? TabPresentation(windows: windows, selected: selected, preset: .single)
            let groups = presentation.groups.map { LayoutPreset.TabGroup(id: $0.id, tabs: $0.windows, selected: $0.selected) }
            let fractions = current.splitRatios.mapValues { CGFloat($0) }
            memory.leave(groups, preset: shown, layout: presentation.layout, fractions: fractions)
            let arranged = preset.arrange(groups, in: presentation.layout, fractions: fractions, selected: selected,
                                          remembered: recalled())
            // Merged groups append their windows; each strip keeps the server's order, as its ⌘ digits number them.
            let order = Dictionary(current.containers.enumerated().map { ($1.id, $0) }, uniquingKeysWith: { first, _ in first })
            presentation.groups = arranged.map { group in
                .init(id: group.id, windows: group.tabs.sorted { order[$0, default: .max] < order[$1, default: .max] },
                      selected: group.selected)
            }
            presentation.layout = preset.layout(arranged.map(\.id)); presentation.preset = preset
            memory.record(arranged)
            let ratios = dividers(presentation.layout)
            updateLayout { next in
                next.spaces[s].presentation = presentation
                next.spaces[s].splitRatios = ratios
                next.spaces[s].layoutMemory = memory
            }
            focusRequest = System.uuid()
            return true
        }
        let tabs = current.tabs
        guard tabs.count >= preset.count, let selected = activeTab?.id else { return false }
        let byID = Dictionary(tabs.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let groups = current.panes.map { LayoutPreset.TabGroup(id: $0.id, tabs: $0.tabs.map(\.id), selected: $0.selected) }
        memory.leave(groups, preset: shown, layout: current.layout, fractions: current.paneFractions)
        let arranged = preset.arrange(groups, in: current.layout, fractions: current.paneFractions, selected: selected,
                                      remembered: recalled())
        let panes = arranged.map { group in
            Pane(id: group.id, tabs: group.tabs.compactMap { byID[$0] }, selected: group.selected)
        }
        let layout = preset.layout(panes.map(\.id))
        memory.record(arranged)
        let ratios = dividers(layout)
        updateLayout { next in
            next.spaces[s].layout = layout
            next.spaces[s].panes = panes; next.spaces[s].preset = preset
            next.spaces[s].splitRatios = ratios
            next.spaces[s].layoutMemory = memory
            next.selectTab(selected)
        }
        selectSpace(spaces[s].id)
        return true
    }

    /// Why `applyLayout(preset)` would do nothing, for the note a layout key shows instead ("Grid needs 4 tabs. This
    /// space has 2."); nil when it applies.
    func layoutRefusal(_ preset: LayoutPreset) -> String? {
        guard let current else { return "Open a space first." }
        guard hasRoom(for: preset) else { return "\(preset.title) needs a larger window." }
        let count = current.containers.isEmpty ? current.tabs.count : current.containers.count
        guard count >= preset.count else {
            return "\(preset.title) needs \(preset.count) tabs. This space has \(count == 1 ? "1 tab" : "\(count) tabs")."
        }
        return nil
    }

    func canSplitTab(_ id: UUID, beside target: UUID) -> Bool {
        guard hostsAllowMove(id, to: target) else { return false }
        if let source = container(containing: id) {
            guard let destination = container(at: target),
                  let space = spaces.first(where: { $0.containers.contains { $0.id == source.id } }),
                  space.containers.contains(where: { $0.id == destination.id }), source.id != destination.id else { return false }
            var presentation = space.presentation
                ?? TabPresentation(windows: space.containers.map(\.id), selected: source.id, preset: .single)
            return presentation.move(source.id, beside: destination.id, edge: .right)
        }
        guard let destination = location(ofPane: target), let location = location(ofTab: id),
              destination.space == location.space else { return false }
        let space = spaces[location.space]
        let source = space.panes[location.pane]
        return (source.id != target || source.tabs.count > 1) &&
            (space.panes.count < 4 || (source.id != target && source.tabs.count == 1))
    }

    @discardableResult
    func splitTab(_ id: UUID, beside target: UUID, edge: PaneEdge) -> Bool {
        guard canSplitTab(id, beside: target) else { return false }
        supersedeHostPlacement(id)
        if let source = container(containing: id), let other = container(at: target) {
            return moveContainer(source.id, beside: other.id, edge: edge)
        }
        guard canSplitTab(id, beside: target) else { return false }
        let space = updateLayout { $0.splitTab(id, beside: target, edge: edge) }
        guard let space else { return false }
        selectSpace(space)
        return true
    }

    /// A programmatic close never asks (the user's Close Tab passes `.prompt`, as only user actions
    /// confirmed before): an external multiplexer's session keeps its work (detach), the app's own ends.
    func closeTab(_ id: UUID, policy: HelperWorkspace.Policy? = nil) {
        if isGone(id) { return removeGone([id]) }
        if let space = spaces.first(where: { $0.tabs.contains { $0.id == id } }),
           let terminal = space.tabs.first(where: { $0.id == id })?.terminal, let helper = self.helper(space) {
            helper.close(terminal, policy: policy ?? (space.backend.map(helper.external) == true ? .prompt : .terminate))
            return
        }
        guard let (s, p, _) = location(ofTab: id) else { return }
        let tab = spaces[s].tabs.first { $0.id == id }!
        let spaceID = spaces[s].id
        let collapsesPane = spaces[s].panes[p].tabs.count == 1
        updateLayout { next in
            _ = next.detachTab(id)
            if collapsesPane, let index = next.spaces.firstIndex(where: { $0.id == spaceID }), next.spaces[index].panes.count == 1 {
                next.spaces[index].preset = .single
            }
        }
        onCloseTabs(tab.surfaceIDs)
        focusRequest = System.uuid()
    }

    /// Same policy as `closeTab`: a programmatic close never asks.
    func closeSpace(_ id: UUID, policy: HelperWorkspace.Policy? = nil) {
        if helpers.values.contains(where: { $0.dismiss(id) }) { return }
        guard let s = spaces.firstIndex(where: { $0.id == id }) else { return }
        if spaces[s].backend != nil, spaces[s].containers.isEmpty {
            for tab in spaces[s].tabs { closeTab(tab.id, policy: policy) }
            return
        }
        if let node = spaces[s].node, let helper = self.helper(spaces[s]) {
            if policy == nil, spaces[s].backend.map(helper.external) == true {
                for container in spaces[s].containers { helper.close(container.node, policy: .prompt) }
                return
            }
            helper.close(node, policy: policy ?? (spaces[s].backend.map(helper.external) == true ? .detach : .terminate))
            return
        }
        detachSpace(id)
    }

    func detachSpace(_ id: UUID) {
        guard let s = spaces.firstIndex(where: { $0.id == id }) else { return }
        if spaces[s].node != nil, !spaces[s].containers.isEmpty, let helper = self.helper(spaces[s]) { helper.detachSpace(spaces[s]); return }
        let ids = spaces[s].tabs.flatMap(\.surfaceIDs)
        removeSpace(at: s)
        onCloseTabs(ids)
        focusRequest = System.uuid()
    }

    /// Forgetting a host clears everything it still presents: tabs left in other hosts' spaces and spaces
    /// a disconnected backend could not reconcile away. Only presentation goes; server work keeps running.
    func removeHostPresentation(_ host: HostID) {
        let onHost = { (tab: TerminalTab) in tab.surfaceIDs.contains { self.hosts.terminals[$0]?.host == host } }
        for space in spaces.filter({ space in
            space.hostID != host && space.backend.flatMap { helper(space)?.multiplexer(of: $0) } != "tmux"
        }) {
            if let helper = self.helper(space), !space.containers.isEmpty {
                for container in space.containers where container.terminals.contains(where: onHost) {
                    helper.close(container.node, policy: .detach)
                }
            } else {
                for tab in space.tabs where onHost(tab) { closeTab(tab.id, policy: .detach) }
            }
        }
        for space in spaces.filter({ $0.hostID == host }) {
            closeSpace(space.id, policy: .detach)
        }
    }

    private func removeSpace(at index: Int) {
        updateLayout { $0.removeSpace(at: index) }
    }

    func renameSpace(_ id: UUID, to name: String) {
        let name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let s = spaces.firstIndex(where: { $0.id == id }), !name.isEmpty else { return }
        if let helper = self.helper(spaces[s]) { helper.rename(id, name: name); return }
        updateLayout { $0.spaces[s].name = name }
    }

    /// The space menu's Mute and Unmute. The space carries it (`Space.muted`): across reconnects, and saved with it. A
    /// session of a multiplexer on this Mac is not saved with the spaces, so it is remembered by its server's own key.
    func setMuted(_ muted: Bool, space id: UUID) {
        guard let s = spaces.firstIndex(where: { $0.id == id }), spaces[s].muted != muted else { return }
        if spaces[s].remote == nil, let key = helper(spaces[s])?.sessionKey(spaces[s]) { mutedSessions.set(muted, key) }
        updateLayout { $0.spaces[s].muted = muted }
    }

    func updateTab(_ id: UUID, title: String? = nil, directory: String? = nil, customTitle: String? = nil) {
        if let helper = self.helper(containing: id), let customTitle {
            helper.rename(id, name: customTitle)
            return
        }
        guard let s = spaces.firstIndex(where: { $0.tabs.contains { $0.id == id } }) else { return }
        updateLayout { next in
            next.spaces[s].updateTabs { tab in
                guard tab.id == id else { return }
                if let title { tab.title = title }
                if let directory { tab.directory = directory }
                if let customTitle { tab.customTitle = customTitle.isEmpty ? nil : customTitle }
            }
        }
    }

    /// ⌘⇧[ / ⌘⇧] by default.
    func cycleSpace(_ delta: Int) {
        let order = presentationSpaces
        guard let index = order.firstIndex(where: { $0.id == selectedSpace }) else { return }
        selectSpace(order[(index + delta + order.count) % order.count].id)
    }

    func cyclePane(_ delta: Int) {
        guard let space = current, let index = space.layout.paneIDs.firstIndex(of: space.focusedPane) else { return }
        let ids = space.layout.paneIDs
        let target = ids[(index + delta + ids.count) % ids.count]
        if let pane = space.panes.first(where: { $0.id == target }) { selectTab(pane.selected) }
    }

    @discardableResult
    func moveTab(_ id: UUID, to paneID: UUID, relativeTo target: UUID? = nil, after: Bool = false) -> Bool {
        guard hostsAllowMove(id, to: paneID) else { return false }
        if let source = container(containing: id), let other = container(at: paneID) {
            var destination = other
            if let target {
                guard target != id, let container = container(containing: target) else { return false }
                let members = spaces.first { $0.containers.contains { $0.id == other.id } }?
                    .presentation?.groups.first { $0.windows.contains(other.id) }?.windows ?? [other.id]
                guard members.contains(container.id) else { return false }
                destination = container
            }
            let moved = moveContainer(source.id, beside: destination.id, edge: nil, after: after)
            if moved { supersedeHostPlacement(id) }
            return moved
        }
        guard let (destinationSpace, destinationPane) = location(ofPane: paneID),
              location(ofTab: id) != nil else { return false }
        let destination = spaces[destinationSpace].panes[destinationPane]
        if let target { guard target != id, destination.tabs.contains(where: { $0.id == target }) else { return false } }
        if let source = destination.tabs.firstIndex(where: { $0.id == id }) {
            guard let target else { return false }
            supersedeHostPlacement(id)
            updateLayout { next in
                let tab = next.spaces[destinationSpace].panes[destinationPane].tabs.remove(at: source)
                let index = next.spaces[destinationSpace].panes[destinationPane].tabs.firstIndex { $0.id == target }!
                next.spaces[destinationSpace].panes[destinationPane].tabs.insert(tab, at: index + (after ? 1 : 0))
            }
            return true
        }
        supersedeHostPlacement(id)
        let space: UUID? = updateLayout { next in
            guard let tab = next.detachTab(id), let (s, p) = next.location(ofPane: paneID) else { return nil }
            let index = target.flatMap { id in next.spaces[s].panes[p].tabs.firstIndex { $0.id == id } }
                .map { $0 + (after ? 1 : 0) } ?? next.spaces[s].panes[p].tabs.count
            next.spaces[s].panes[p].tabs.insert(tab, at: index)
            return next.selectTab(id)
        }
        guard let space else { return false }
        selectSpace(space)
        return true
    }

    func canMoveTab(_ id: UUID, to paneID: UUID) -> Bool {
        guard hostsAllowMove(id, to: paneID) else { return false }
        if let from = container(containing: id) {
            guard let to = container(at: paneID), from.id != to.id,
                  let source = spaces.first(where: { $0.containers.contains { $0.id == from.id } }),
                  let destination = spaces.first(where: { $0.containers.contains { $0.id == to.id } }),
                  source.backend == destination.backend, source.remote == destination.remote,
                  source.hostID == destination.hostID else { return false }
            if source.id != destination.id { return helper(source) != nil }
            var presentation = source.presentation
                ?? TabPresentation(windows: source.containers.map(\.id), selected: from.id, preset: .single)
            return presentation.move(from.id, beside: to.id, edge: nil)
        }
        return location(ofTab: id) != nil && location(ofPane: paneID) != nil
    }

    func moveTabToNewSpace(_ id: UUID) {
        if let container = container(containing: id) {
            moveWindowToNewSpace(container.id)
            return
        }
        guard spaces.contains(where: { $0.tabs.contains { $0.id == id } }) else { return }
        guard location(ofTab: id) != nil else { return }
        supersedeHostPlacement(id)
        let selected: UUID? = updateLayout { next in
            guard let tab = next.detachTab(id) else { return nil }
            var space = Space(name: Self.nextSpaceName(in: next.spaces), tab: tab, usesDirectoryName: true)
            space.hostID = hosts.terminals[id]?.host ?? .local
            next.spaces.append(space)
            return next.selectTab(id)
        }
        if let selected { selectSpace(selected) }
    }

    /// Repairs ownership and selection; only the caller decides whether to close the shell.
    func detachTab(_ id: UUID) -> TerminalTab? {
        updateLayout { $0.detachTab(id) }
    }
}

/// The muted sessions of this Mac's multiplexers, by their servers' keys (`HelperWorkspace.sessionKey`): their spaces
/// come back from the server with new ids at each launch.
@MainActor
final class MutedSessions {
    /// Ended servers' keys stay until newer ones push them out.
    static let limit = 200
    private static let name = "MutedSessions.v1"
    private let defaults: UserDefaults?
    private var keys: [String]

    init(defaults: UserDefaults? = .app) {
        self.defaults = defaults
        keys = defaults?.stringArray(forKey: Self.name) ?? []
    }

    func contains(_ key: String) -> Bool { keys.contains(key) }

    func set(_ muted: Bool, _ key: String) {
        keys.removeAll { $0 == key }
        if muted { keys = (keys + [key]).suffix(Self.limit) }
        defaults?.set(keys, forKey: Self.name)
    }
}

/// One tab's label changes, observed apart from the layout.
@MainActor @Observable
final class TabLabelRevisions {
    var title: UInt64 = 0
    var directory: UInt64 = 0
}

extension Space {
    /// Visits every tab where it's stored: the native arrangement, or each container's.
    mutating func updateTabs(_ update: (inout TerminalTab) -> Void) {
        func visit(_ arrangement: inout PaneArrangement) {
            for p in arrangement.panes.indices {
                for t in arrangement.panes[p].tabs.indices { update(&arrangement.panes[p].tabs[t]) }
            }
        }
        if containers.isEmpty { visit(&arrangement) }
        else { for c in containers.indices { visit(&containers[c].arrangement) } }
    }
}
