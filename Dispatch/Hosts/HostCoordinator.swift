import DispatchCore
import AppKit
import DispatchWire

/// Connection recipes and live process ownership stay outside presentation
/// metadata. Background discovery never depends on Chat being enabled.
@MainActor
final class HostCoordinator {
    struct Binding {
        let generation: UUID
        let shell: SSHShell
        let integrated: Bool
        var scope: HostIntegrationScope? = nil
        var identity: Api.SshProcess? = nil
    }

    private weak var runtime: TerminalRuntime?
    lazy var reconnect = SSHReconnectController(runtime: runtime!)
    private var bindings: [UUID: Binding] = [:]
    private struct PendingHost {
        let generation: UUID
        let destination: String
        let seed: HostID?
        let scope: HostIntegrationScope?
        var state: HostConnectionState
        let deadline: ContinuousClock.Instant
        var task: Task<Void, Never>?
    }
    private var pendingHosts: [UUID: PendingHost] = [:]
    private let identityGracePeriod: Duration

    init(runtime: TerminalRuntime, identityGracePeriod: Duration = .seconds(5)) {
        self.runtime = runtime
        self.identityGracePeriod = identityGracePeriod
    }

    func stop() {
        reconnect.stop()
        for pending in pendingHosts.values { pending.task?.cancel() }
        pendingHosts.removeAll()
        bindings.removeAll()
        runtime?.workspace?.hosts.clear()
        runtime?.workspace?.hostMoveMotion.connecting.removeAll()
        runtime?.workspace?.hostPlacements.removeAll()
    }

    var hasActiveSSHConnections: Bool {
        // A login a pane's helper only observed (not integrated) has no process of the app's to end: it never counted.
        !pendingHosts.isEmpty || reconnect.states.values.contains { $0.reconnecting }
    }

    var remoteSurfaces: Set<UUID> {
        Set(bindings.keys)
            .union(reconnect.recipes.values.flatMap(\.surfaces))
    }

    /// Called before dropping bindings, so ordinary SSH also relinquishes its
    /// verified process. Enhanced connections are retired by SSHCoordinator.
    func disconnectOrdinarySSH() {
        for (terminal, binding) in bindings.sorted(by: { $0.value.generation.uuidString < $1.value.generation.uuidString }) where !binding.integrated {
            runtime?.helpers.values.forEach { $0.disconnect(terminal, process: binding.identity) }
        }
    }

    func restore(_ recipe: SSHReconnectController.Recipe) {
        bindings[recipe.origin] = Binding(generation: recipe.connection.rawValue, shell: recipe.shell, integrated: true)
        runtime?.workspace?.hosts.associate(recipe.origin, context: .init(host: recipe.host, generation: recipe.connection.rawValue,
                                                                        state: .disconnected, authenticated: false))
        reconnect.retain(recipe)
    }

    func sessionRecipes() -> [SSHReconnectController.Recipe] {
        guard let workspace = runtime?.workspace else { return [] }
        var result = reconnect.recipes
        for (surface, context) in workspace.hosts.terminals where context.host != .local {
            let id = SSHConnectionID(context.generation)
            if result[id] != nil { result[id]?.surfaces.insert(surface); continue }
            guard let binding = bindings[surface] else { continue }
            result[id] = .init(connection: id, host: context.host, shell: binding.shell, scope: nil,
                               origin: surface, surfaces: [surface])
        }
        return Array(result.values)
    }

    func machine(for terminal: UUID) -> TerminalMachine? { bindings[terminal].map { .ssh($0.shell) } }
    /// Whether the SSH login in this terminal is one Dispatch launched (its helper comes over it), not a plain ssh
    /// typed in a shell; nil when the terminal runs no SSH login.
    func integrated(_ terminal: UUID) -> Bool? { bindings[terminal]?.integrated }

    private func generations(for host: HostID) -> Set<UUID> {
        guard host != .local, let workspace = runtime?.workspace else { return [] }
        return Set(workspace.hosts.terminals.values.filter { $0.host == host }.map(\.generation))
    }

    func canDisconnect(_ host: HostID) -> Bool {
        let generations = generations(for: host)
        return bindings.values.contains { generations.contains($0.generation) && !reconnect.contains($0.generation) }
            || generations.contains { reconnect.states[SSHConnectionID($0)]?.reconnecting == true }
            || runtime?.ssh.hasConnections(in: generations) == true
    }

    func canForget(_ host: HostID) -> Bool {
        guard host != .local, let workspace = runtime?.workspace,
              workspace.hosts.state(host) == .disconnected, !canDisconnect(host) else { return false }
        let spaces = workspace.spaces.filter { $0.hostID == host }
        let hasDetached = workspace.detached.contains { $0.host == host }
        return (!spaces.isEmpty || hasDetached)
            && spaces.allSatisfy { workspace.belongsToHost($0, host) }
    }

    /// Removing disconnected presentation never terminates server jobs.
    func forget(_ host: HostID) {
        guard canForget(host), let runtime, let workspace = runtime.workspace else { return }
        removePresentation(host, runtime: runtime, workspace: workspace)
        workspace.onForgetHost()
    }

    func canReset(_ host: HostID) -> Bool {
        guard host != .local, let workspace = runtime?.workspace else { return false }
        return workspace.spaces.filter { $0.hostID == host }.allSatisfy {
            workspace.belongsToHost($0, host)
        }
    }

    /// Drop only this host's client state. Native server sessions keep running.
    func reset(_ host: HostID) {
        guard canReset(host), let runtime, let workspace = runtime.workspace else { return }
        let generations = generations(for: host)
        let surfaces = Set(workspace.hosts.terminals.filter { $0.value.host == host }.map(\.key))
        disconnect(host)
        runtime.ssh.resetHost(host, generations: generations, surfaces: surfaces)
        removePresentation(host, runtime: runtime, workspace: workspace)
        runtime.close(Array(surfaces.subtracting(workspace.allSurfaceIDs)))
        for generation in generations { reconnect.forget(SSHConnectionID(generation)) }
        SSHStatisticsStore.shared.reset(host)
        HostBackendCache.shared.reset(host)
        workspace.hosts.forget(host)
        workspace.onForgetHost()
    }

    private func removePresentation(_ host: HostID, runtime: TerminalRuntime, workspace: Workspace) {
        let surfaces = workspace.hosts.terminals.filter { $0.value.host == host }.map(\.key)
        reconnect.cancel(hostID: host)
        for id in workspace.spaces.filter({ $0.hostID == host }).map(\.id) { workspace.detachSpace(id) }
        for entry in workspace.detached where entry.host == host { workspace.forgetDetached(entry.id) }
        workspace.removeHostPresentation(host)
        // Hidden launchers are not part of the space's visible tab list.
        runtime.close(surfaces.filter { !workspace.allSurfaceIDs.contains($0) })
        workspace.hosts.forget(host)
    }

    /// Snapshot live ownership, including retained native consumers. Labels and
    /// SSH aliases never authorize disconnecting another host's connections.
    func disconnect(_ host: HostID) {
        let generations = generations(for: host)
        guard !generations.isEmpty, let runtime else { return }
        reconnect.cancel(hostID: host)
        for (terminal, binding) in bindings.sorted(by: { $0.value.generation.uuidString < $1.value.generation.uuidString }) where !binding.integrated && generations.contains(binding.generation) {
            for helper in runtime.helpers.values { helper.disconnect(terminal, process: binding.identity) }
        }
        runtime.ssh.disconnect(generations: generations)
    }

    func began(_ request: SSHLaunchRequest, integrated: Bool = true) {
        guard let workspace = runtime?.workspace else { return }
        let seed = workspace.hosts.terminals[request.tabID]?.host
        if bindings[request.tabID]?.generation != request.connectionID.rawValue {
            // A typed login changes the directory's host. Retire the local pane's cwd;
            // only the remote shell's subsequent OSC 7 may replace its greeting home.
            workspace.updateLayout { next in
                if let s = next.spaces.firstIndex(where: { $0.tabs.first?.id == request.tabID }) { next.spaces[s].keepFolderName() }
            }
            workspace.updateTab(request.tabID, directory: "")
        }
        bindings[request.tabID] = Binding(generation: request.connectionID.rawValue, shell: request.shell,
                                          integrated: integrated)
        queueHost(request.tabID, generation: request.connectionID.rawValue, destination: request.shell.destination,
                  seed: seed, scope: request.presentationScope, state: .connecting)
    }

    func authenticated(_ request: SSHLaunchRequest, greeting: SSHGreeting) {
        reconnect.shellAuthenticated(request.tabID)
        guard let workspace = runtime?.workspace else { return }
        if bindings[request.tabID]?.generation == request.connectionID.rawValue {
            workspace.hostMoveMotion.connecting.remove(request.tabID)
        }
        presentPendingHost(request.tabID, generation: request.connectionID.rawValue)
        workspace.hosts.update(request.tabID, generation: request.connectionID.rawValue, destination: request.shell.destination,
                               namesUser: request.shell.namesUser, greeting: greeting, state: .connected)
        synchronize()
    }

    func failed(_ id: SSHConnectionID) {
        for (terminal, binding) in bindings where binding.generation == id.rawValue {
            runtime?.workspace?.hostMoveMotion.connecting.remove(terminal)
        }
        for terminal in pendingHosts.keys where pendingHosts[terminal]?.generation == id.rawValue {
            pendingHosts[terminal]?.state = .disconnected
        }
        runtime?.workspace?.hosts.setState(.disconnected, generation: id.rawValue)
    }

    func recovered(from old: UUID, request: SSHLaunchRequest) {
        guard let workspace = runtime?.workspace else { return }
        var hosts: Set<HostID> = []
        for (surface, context) in workspace.hosts.terminals where context.generation == old {
            workspace.hosts.associate(surface, context: .init(host: context.host, generation: request.connectionID.rawValue,
                                                            state: .connected, authenticated: true))
            workspace.hostPlacements[surface]?.generation = request.connectionID.rawValue
            hosts.insert(context.host)
        }
        // The reconnect keeps its host's record: one saved without an account learns it here.
        if let account = request.integrationScope?.account, hosts.count == 1, let host = hosts.first, host.rawValue.hasPrefix("ssh:") {
            workspace.hosts.learn(accounts: [host: account])
        }
        if bindings[request.tabID]?.generation == old {
            bindings[request.tabID] = Binding(generation: request.connectionID.rawValue, shell: request.shell, integrated: true)
        }
        synchronize()
    }

    func exited(_ request: SSHLaunchRequest) {
        ended(request.tabID, generation: request.connectionID.rawValue)
    }

    private func ended(_ terminal: UUID, generation: UUID) {
        guard bindings[terminal]?.generation == generation, let workspace = runtime?.workspace else { return }
        workspace.hostMoveMotion.connecting.remove(terminal)
        pendingHosts.removeValue(forKey: terminal)?.task?.cancel()
        bindings[terminal] = nil
        workspace.hosts.remove(terminal, generation: generation)
        workspace.restoreHostTerminal(terminal, generation: generation)
        synchronize()
    }

    func close(_ terminal: UUID) {
        reconnect.close(terminal)
        runtime?.workspace?.hostMoveMotion.connecting.remove(terminal)
        pendingHosts.removeValue(forKey: terminal)?.task?.cancel()
        bindings[terminal] = nil
        runtime?.workspace?.hosts.remove(terminal)
        runtime?.workspace?.hostPlacements[terminal] = nil
    }

    /// Routing is already live in bindings; only provisional host presentation waits.
    private func queueHost(_ terminal: UUID, generation: UUID, destination: String, seed: HostID? = nil,
                           scope: HostIntegrationScope?, state: HostConnectionState) {
        guard let workspace = runtime?.workspace else { return }
        pendingHosts.removeValue(forKey: terminal)?.task?.cancel()
        if state == .connecting { workspace.hostMoveMotion.connecting.insert(terminal) }
        else { workspace.hostMoveMotion.connecting.remove(terminal) }
        let deadline = ContinuousClock.now.advanced(by: identityGracePeriod)
        pendingHosts[terminal] = PendingHost(generation: generation, destination: destination, seed: seed,
                                             scope: scope, state: state, deadline: deadline)
        if let seed, workspace.hosts.record(seed).system != nil {
            // Keep a known icon while refreshing its identity, even if resolving
            // the new login scope would otherwise create a provisional record.
            workspace.hosts.seed(terminal, from: seed, generation: generation)
            workspace.hosts.setState(state, generation: generation)
        }
        pendingHosts[terminal]?.task = Task { [weak self, weak workspace] in
            do { try await System.sleep(for: ContinuousClock.now.duration(to: deadline), "pending") } catch { return }
            guard let self, let workspace, runtime?.workspace === workspace else { return }
            presentPendingHost(terminal, generation: generation)
            synchronize()
        }
    }

    private func presentPendingHost(_ terminal: UUID, generation: UUID) {
        guard let workspace = runtime?.workspace, bindings[terminal]?.generation == generation,
              let pending = pendingHosts[terminal], pending.generation == generation else { return }
        pendingHosts.removeValue(forKey: terminal)?.task?.cancel()
        workspace.hosts.begin(terminal, generation: generation, destination: pending.destination,
                              seed: pending.seed, state: pending.state, scope: pending.scope)
    }

    func synchronize() {
        guard let workspace = runtime?.workspace else { return }
        for terminal in bindings.keys {
            if let context = workspace.hosts.terminals[terminal] {
                runtime?.ssh.associatePermissions(terminal: terminal, host: context.host)
            }
            workspace.placeHostTerminal(terminal)
        }
        // Hidden control origins can acquire their host after their panes were imported.
        for space in workspace.spaces {
            if let backend = space.backend { workspace.helper(space)?.inherit(backend) }
        }
        workspace.regroupHosts()
    }

    /// A pane's SSH login as its helper tells it: connecting while a typed route authenticates, otherwise unverified.
    /// Its end (nil) ends that provisional binding. A login the app made (integrated) stays its own.
    /// Only this Mac's helper (route 0) tells a login run here: a host's values never make a binding, so never the
    /// command a new space runs (`machine(for:)`) or a saved recipe.
    func observed(_ terminal: UInt64, route: UInt64, ssh: Api.SshDestination?, process: Api.SshProcess? = nil, state: HostConnectionState = .unverified) {
        guard route == 0, let runtime, let tab = runtime.tab(of: terminal, route: route) else { return }
        let shell = ssh.map { SSHShell(destination: $0.destination, options: $0.options, executable: $0.executable) }
        let scope = ssh.flatMap { ssh in
            ssh.account.flatMap { account in
                ssh.configurationFingerprint.map { HostIntegrationScope(executable: ssh.executable, destination: ssh.destination, configurationFingerprint: $0, account: account) }
            }
        }
        if let old = bindings[tab] {
            guard !old.integrated, old.shell != shell || old.scope != scope || old.identity != process
                || (pendingHosts[tab]?.state != state && runtime.workspace?.hosts.terminals[tab]?.state != state) else { return }
            ended(tab, generation: old.generation)
        }
        guard let ssh, let shell else { return synchronize() }
        let next = System.uuid()
        if state != .connecting { reconnect.shellAuthenticated(tab) }
        bindings[tab] = Binding(generation: next, shell: shell, integrated: false, scope: scope, identity: process)
        queueHost(tab, generation: next, destination: ssh.destination, scope: scope, state: state)
        synchronize()
    }
}
