import AppKit
import DispatchWire
import Observation
import os

/// Agents whose hooks a login's consent covers (remembered per scope). The raw values are the helper's launch keys.
enum SSHHookAgent: String, Codable, CaseIterable, Sendable {
    case codex, claude, pi, agy
}

@MainActor @Observable
final class SSHCoordinator {
    let permissions = SSHIntegrationPermissions()
    @ObservationIgnored var presentIntegrationConsent: @MainActor (SSHIntegrationScope, NSWindow?) async -> SSHIntegrationSelection? = {
        await SSHIntegrationConsent.present($0, window: $1)
    }
    /// Auto-confirm uploads (Settings › Features › Remote helper) answers the consent sheet with this.
    static let fullFeatures = SSHIntegrationSelection(
        grant: .init(helperEnabled: true, features: SSHIntegrationDraft.defaultFeatures),
        agents: [.codex: true, .claude: true, .pi: true, .agy: true])

    /// First choice for a login: automatic with Auto-confirm uploads, otherwise the sheet.
    private func newHostSelection(_ scope: SSHIntegrationScope, window: NSWindow?) async -> SSHIntegrationSelection? {
        if TerminalRuntime.shared.preferences.autoGrantNewHosts { return Self.fullFeatures }
        return await presentIntegrationConsent(scope, window)
    }
    @ObservationIgnored private var scopeHosts: [HostID: Set<String>] = [:]
    @ObservationIgnored private var terminalScopes: [UUID: String] = [:]
    @ObservationIgnored private var connections: [SSHConnectionID: SSHConnectionState] = [:]
    /// An authenticated connection: its launch, grant, host and remote shell.
    struct Link {
        let launch: SSHLaunchRequest
        /// The helper owns this connection across its chosen transport.
        let control: AppHelper.Host
        let grant: SSHIntegrationGrant
        let scope: SSHIntegrationScope
        let greeting: SSHGreeting
        let shellPID: UInt64?
    }
    var links: [SSHConnectionID: Link] {
        connections.compactMapValues { state in
            guard let grant = state.granted, !grant.selectedFeatures.isEmpty, let greeting = state.greeting, let control = state.host,
                  let scope = state.request.integrationScope else { return nil }
            return Link(launch: state.request, control: control, grant: grant, scope: scope,
                        greeting: greeting, shellPID: state.shell.map { UInt64($0.pid) })
        }
    }
    func grant(_ id: SSHConnectionID) -> SSHIntegrationGrant? { connections[id]?.granted }
    private var requests: [SSHConnectionID: SSHLaunchRequest] {
        connections.compactMapValues { $0.isFinishing ? nil : $0.request }
    }
    private func activeRequest(_ id: SSHConnectionID) -> SSHLaunchRequest? {
        guard let state = connections[id], !state.isFinishing else { return nil }
        return state.request
    }
    private var hostTints: [UUID: (connection: SSHConnectionID, tint: HostTint)] = [:]

    func tint(for tab: TerminalTab) -> HostTint? {
        if let hosts = TerminalRuntime.shared.workspace?.hosts, let context = hosts.terminals[tab.focusedSurfaceID] {
            var tint = hosts.record(context.host).tint
            tint?.offline = context.state == .disconnected || TerminalRuntime.shared.hosts.reconnect.state(for: tab.focusedSurfaceID) != nil
            return tint
        }
        return hostTints[tab.id]?.tint
    }

    /// What a glass strip of `tabs` leads with while any of them is remote: the active tab's host, or the Mac when
    /// that tab is local. Nil while every tab is local.
    func stripHost(active: TerminalTab?, among tabs: [TerminalTab]) -> StripHost? {
        guard tabs.contains(where: { tint(for: $0) != nil }) else { return nil }
        guard let active, let tint = tint(for: active) else { return StripHost(record: .local, tint: nil) }
        var record: HostRecord?
        var connecting = false
        if let hosts = TerminalRuntime.shared.workspace?.hosts, let context = hosts.terminals[active.focusedSurfaceID] {
            record = hosts.record(context.host)
            connecting = context.state == .connecting
                || TerminalRuntime.shared.hosts.reconnect.state(for: active.focusedSurfaceID)?.reconnecting == true
        }
        return StripHost(record: record, tint: tint, connecting: connecting)
    }

    private struct Write<Value: Encodable>: Encodable { let path: String; let value: Value }
    /// `recording`: what a capture journal keeps instead of `value` (secrets masked); the file gets `value`.
    @discardableResult
    private func publish<Value: Encodable>(_ value: Value, recording: Value? = nil, to file: URL) -> Task<Void, Never>? {
        guard let data = try? JSONEncoder().encode(value) else { return nil }
        let input = Write(path: file.path, value: recording ?? value)
        do {
            let admitted = try AppReplay.request()
            return Task {
                defer { AppReplay.complete(admitted) }
                do { _ = try await AppReplay.call("host.reply", input) { try data.write(to: file, options: .atomic); return true } }
                catch { AppReplay.fail(error) }
            }
        } catch { AppReplay.fail(error); return nil }
    }

    @discardableResult
    func consent(_ request: SSHConsentRequest, reply: URL) -> Task<Void, Never>? {
        guard !TerminalRuntime.shared.isResettingSSH else {
            return publish(SSHConsentResponse(grant: nil), to: reply)
        }
        guard TerminalRuntime.shared.preferences.enableHostDetection else {
            return publish(SSHConsentResponse(grant: .init(profile: .ordinary)), to: reply)
        }
        // A login here found no helper for the host's platform: plain SSH, without trying (and saying so) again. The
        // saved choice stays; changing it in Settings › Hosts tries again.
        if permissions.unsupported(request.scope) {
            return publish(SSHConsentResponse(grant: .init(profile: .ordinary)), to: reply)
        }
        return work { [weak self] in
            guard let self else { return }
            let runtime = TerminalRuntime.shared
            let window = runtime.views[request.tabID]?.window ?? runtime.workspace?.activeSurfaceID.flatMap { runtime.views[$0]?.window }
            let permissions = permissions
            let choosing = Task { @MainActor in
                await permissions.choose(request.scope) { [weak self] scope in
                    await self?.newHostSelection(scope, window: window)
                }
            }
            // The login stops waiting after SSHLauncherCommand.consentTimeout and says so on its terminal; this one stops then too,
            // so a sheet no login waits for closes instead of taking a choice that would connect nothing.
            let deadline = Task { @MainActor in
                do { try await Task.sleep(for: SSHLauncherCommand.consentTimeout + .seconds(1)) } catch { return }
                choosing.cancel()
            }
            let grant = await choosing.value
            deadline.cancel()
            guard HostProcessWatcher.alive(request.origin), !Task.isCancelled else { return }
            if grant != nil { terminalScopes[request.tabID] = request.scope.key }
            await publish(SSHConsentResponse(grant: grant), to: reply)?.value
        }
    }

    /// Why `host` shows no stats, for its popover: what its logins allow, or that it isn't connected.
    func statisticsUnavailable(host: HostID) -> String {
        let entries = integrationEntries(for: host)
        if entries.contains(where: { permissions.unsupported($0.scope) }) {
            return "The Dispatch helper doesn’t run on this host’s platform, so it connects with plain SSH."
        }
        if !entries.isEmpty, entries.allSatisfy({ $0.grant.profile == .ordinary }) { return "This host connects with plain SSH, without the helper that reads stats." }
        if !entries.isEmpty, !entries.contains(where: { $0.grant.selectedFeatures.contains(.statistics) }) { return "Stats is off for this host." }
        if TerminalRuntime.shared.workspace?.hosts.state(host) != .connected { return "The host isn’t connected." }
        return "The helper hasn’t sent stats yet."
    }

    /// consent() for the new helper's permission.ask, asked before it installs or enables anything on a host: the same
    /// choice (none while resetting, ordinary without host detection, else the remembered one or the new-host policy,
    /// one sheet for simultaneous logins of a scope). The question names no tab: the sheet goes to the active window.
    func consent(_ ask: Api.PermissionRequest) async -> Api.PermissionDecision {
        guard enter() else { return .init(capabilities: nil) }
        defer { leave() }
        let runtime = TerminalRuntime.shared
        guard !runtime.isResettingSSH else { return .init(capabilities: nil) }
        guard runtime.preferences.enableHostDetection else { return .init(capabilities: []) }
        guard let scope = Self.scope(ask.scope) else { return .init(capabilities: nil) }
        consented[Self.login(scope.executable, scope.destination, scope.account)] = scope
        // A login found no helper for the host's platform: plain SSH, without trying (and saying so) again.
        if permissions.unsupported(scope) { return .init(capabilities: []) }
        let window = runtime.workspace?.activeSurfaceID.flatMap { runtime.views[$0]?.window }
        let grant = await permissions.choose(scope) { [weak self] scope in
            await self?.newHostSelection(scope, window: window)
        }
        return .init(capabilities: grant?.capabilities.sorted())
    }
    /// A pane's login ended without a helper because its host's platform has none (the helper's reason, ssh.ended):
    /// remembered, so the next login there goes plain without trying (consent), as the app's own logins are.
    /// A pane's login as its ssh.connecting names it, before any tree shows the pane's ssh: its end can come first.
    func connecting(route: UInt64, scope: Api.SshDestination) { connectingLogins[route] = (AppHelper.objects.epoch, scope) }
    /// By the helper's epoch, as `typing`: route numbers start over with each helper, so an earlier helper's login (a case
    /// before this one) must not name this one's.
    private var connectingLogins: [UInt64: (epoch: UInt64, scope: Api.SshDestination)] = [:]
    func ended(route: UInt64, why: String) {
        let epoch = AppHelper.objects.epoch
        let named = connectingLogins.removeValue(forKey: route).flatMap { $0.epoch == epoch ? $0.scope : nil }
        let pane = typing[route].flatMap { $0.epoch == epoch ? $0.pane?.2 : nil }
        guard why == SSHSetupFailure.unsupportedPlatform, let login = pane ?? named,
              let scope = consented[Self.login(login.executable, login.destination, login.account)] ?? Self.scope(login) else { return }
        permissions.markUnsupported(scope)
    }

    /// The scope consent last decided for a login (its ssh, destination and account). A pane's ssh as its tree shows it
    /// carries the helper's fingerprint of the host's lines only (ssh/login.rs), consent's the whole configuration's
    /// (permission.rs): the remembered choice is consent's.
    private var consented: [String: SSHIntegrationScope] = [:]
    private static func login(_ executable: String, _ destination: String, _ account: String?) -> String {
        [executable, destination, account ?? ""].joined(separator: "\u{0}")
    }

    /// A consent scope as the helper resolved it (ssh_destination with its account and whole-configuration fingerprint).
    private static func scope(_ scope: Api.SshDestination) -> SSHIntegrationScope? {
        guard let account = scope.account, let fingerprint = scope.configurationFingerprint else { return nil }
        return SSHIntegrationScope(executable: scope.executable, destination: scope.destination, configurationFingerprint: fingerprint, account: account)
    }

    /// UI restoration only. This value never authorizes helper access.
    func presentationScope(for terminal: UUID) -> String? { terminalScopes[terminal] }

    func integrationEntries(for host: HostID) -> [SSHIntegrationPermissions.Entry] {
        // Consent records a typed login's scope; a connection that asked none (restored at launch, reconnected) is
        // found through its terminals' connection, and an offline one through the recipe kept to reconnect it.
        var keys = scopeHosts[host] ?? []
        for (tab, context) in TerminalRuntime.shared.workspace?.hosts.terminals ?? [:] where context.host == host {
            if let key = terminalScopes[tab] { keys.insert(key) }
            if let scope = connections[SSHConnectionID(context.generation)]?.request.integrationScope { keys.insert(scope.key) }
        }
        for recipe in TerminalRuntime.shared.hosts.reconnect.recipes.values where recipe.host == host {
            if let scope = recipe.scope { keys.insert(scope.key) }
        }
        return keys.compactMap { permissions.entries[$0] }.sorted {
            ($0.scope.account, $0.scope.destination, $0.scope.key) < ($1.scope.account, $1.scope.destination, $1.scope.key)
        }
    }

    func associatePermissions(terminal: UUID, host: HostID) {
        guard let key = terminalScopes[terminal] else { return }
        scopeHosts[host, default: []].insert(key)
    }

    func resetIntegration(for host: HostID) {
        for entry in integrationEntries(for: host) { permissions.reset(entry.scope) }
    }

    func integrationConnectionState(_ scope: SSHIntegrationScope) -> SSHIntegrationConsent.ConnectionState {
        let active = links.values.filter { $0.scope == scope }
            .sorted { $0.launch.connectionID.rawValue.uuidString < $1.launch.connectionID.rawValue.uuidString }
        return .init(grants: active.map(\.grant), requirements: [])
    }

    func editIntegration(_ scope: SSHIntegrationScope) {
        work { [weak self] in
            guard let self else { return }
            var reconnectRequested = false
            let state = integrationConnectionState(scope)
            let selection = await SSHIntegrationConsent.present(scope, current: permissions.remembered(scope),
                agents: permissions.agentHooks(scope),
                status: state.status, reconnect: { reconnectRequested = true },
                reconnectRequirements: state.requirements, activeGrants: state.grants,
                connectionState: { [weak self] in self?.integrationConnectionState(scope) ?? .init() })
            guard let selection else { return }
            // Connections can start or end while the settings sheet is open.
            // Apply the reconnect request to the current scope's sessions, not
            // just those present when editing began.
            if reconnectRequested { retainIntegration(scope) }
            permissions.save(selection, for: scope)
            if reconnectRequested { reconnectIntegrationRetained(scope) }
        }
    }

    /// Reconnect a login's live sessions so its saved helper choice takes
    /// effect, as after Save & reconnect.
    func reconnectIntegration(_ scope: SSHIntegrationScope) {
        retainIntegration(scope)
        reconnectIntegrationRetained(scope)
    }

    private func retainIntegration(_ scope: SSHIntegrationScope) {
        for link in links.values.filter({ $0.scope == scope }) { retain(link.launch.connectionID) }
    }

    private func reconnectIntegrationRetained(_ scope: SSHIntegrationScope) {
        guard permissions.remembered(scope).map({ $0.profile != .ordinary }) == true else { return }
        let controller = TerminalRuntime.shared.hosts.reconnect
        let recipes = controller.recipes.values.filter { $0.scope == scope }
        for host in Set(recipes.map(\.host)) {
            if let recipe = recipes.first(where: { $0.host == host }), let surface = recipe.surfaces.first {
                controller.reconnect(hostID: host, sourceSurfaceID: surface, scope: scope)
            }
        }
    }

    func statisticsConnection(for tabID: UUID?) -> SSHConnectionID? {
        guard let tabID else { return nil }
        return links.values.first { $0.launch.tabID == tabID && $0.grant.selectedFeatures.contains(.statistics) }?.launch.connectionID
    }

    /// Withdraw feature authority while keeping the authenticated login shell alive.
    private func permissionsChanged(_ scope: SSHIntegrationScope, _ grant: SSHIntegrationGrant) {
        for (id, link) in links where link.scope == scope {
            let reduced = link.grant.reduced(to: grant)
            guard reduced != link.grant else { continue }
            guard let state = connections[id] else { continue }
            state.granted = reduced
            let runtime = TerminalRuntime.shared
            let surfaces = runtime.helpers[.remote(id)]?.reduce(to: Set(reduced.selectedFeatures.map(\.rawValue))) ?? []
            if !surfaces.isEmpty { retain(id, surfaces: surfaces) }
            if !reduced.selectedFeatures.contains(.chat) {
                runtime.chat.helperExited(.remote(id), status: Self.integrationDisabled, disabled: true)
            }
            if !reduced.selectedFeatures.contains(.statistics) { SSHStatisticsStore.shared.remove(id) }
            // permission.set (spec "Small things"): the whole set on the host's route.
            if let host = state.host {
                let previous = state.reduction
                operations += 1
                state.reduction = Task { [weak state] in
                    defer { leave() }
                    await previous?.value
                    guard let state, !Task.isCancelled, connections[id] === state, state.host?.route == host.route else { return }
                    do {
                        let applied = try await SSHTimeout.run(SSHLinkTimeout.reply(for: id, floor: 5), "permissions") {
                            try await AppHelper.call(Api.Commands.PermissionSet.self, .init(capabilities: reduced.capabilities.sorted()), route: host.route)
                        }
                        if reduced.profile == .ordinary || Set(applied.capabilities) != reduced.capabilities, state.host?.route == host.route { helperDisconnected(id, shellAvailable: true) }
                    } catch {
                        if state.host?.route == host.route { helperDisconnected(id, shellAvailable: true) }
                    }
                }
            }
        }
        for (id, request) in requests where request.integrationScope == scope && connections[id]?.host == nil
            && request.integrationGrant.map({ $0.reduced(to: grant) != $0 }) == true {
            guard let state = connections[id] else { continue }
            let launch = state.launchTask
            launch?.cancel()
            let previous = state.reduction
            operations += 1
            state.reduction = Task {
                defer { leave() }
                _ = try? await request.command(SSHBootstrap.publish(sessionID: request.sessionID, relativePath: nil,
                                                                      reason: "integration permission changed"))
                await previous?.value
                await launch?.value
            }
        }
    }

    func start() throws {
        stopping = false
        permissions.onChange = { [weak self] scope, grant in self?.permissionsChanged(scope, grant) }
    }

    func connectionForOrigin(_ tab: UUID) -> SSHConnectionID? {
        requests.values.first { $0.tabID == tab && connections[$0.connectionID]?.originClosed != true }?.connectionID
    }

    /// Connections whose remote helper runs with this feature granted.
    func helperConnections(granting feature: SSHIntegrationFeature) -> [SSHConnectionID] {
        connections.values.filter { $0.host != nil && $0.granted?.selectedFeatures.contains(feature) == true }.map(\.id)
    }

    /// The remote helper and its login terminal behind an SSH tab.
    func helper(for tab: UUID) -> (connection: SSHConnectionID, terminal: UInt64)? {
        // The login terminal: a typed host's (ssh_opened.terminal).
        guard let id = connectionForOrigin(tab), let state = connections[id],
              let login = state.host.flatMap({ logins[$0.route] }), login.epoch == AppHelper.objects.epoch else { return nil }
        return (id, login.terminal)
    }

    func machine(for tab: UUID) -> TerminalMachine? {
        requests.values.first(where: { $0.tabID == tab && connections[$0.connectionID]?.originClosed != true }).map { .ssh($0.shell) }
    }

    func helperInstalled(_ id: SSHConnectionID) -> Bool { connections[id]?.helperInstalled == true }

    /// Whether programs in this terminal can run over a connection that has had the helper: SSH
    /// started in it, or a space of that link's remote backends.
    func helperBacked(_ tab: UUID) -> Bool {
        if let id = connectionForOrigin(tab), helperInstalled(id) { return true }
        let space = TerminalRuntime.shared.workspace?.spaces.first { $0.tabs.contains { $0.id == tab } }
        return space?.remote.map(helperInstalled) == true
    }

    /// `prepare`: checks the opened host (its identity and account) before its workspace connects; a reconnect commits there.
    func launch(_ request: SSHLaunchRequest, recovering: Bool = false, startShell: Bool = true,
                prepare: (@MainActor (Api.SshHost) throws -> Void)? = nil) {
        guard !stopping, !TerminalRuntime.shared.isResettingSSH else { return }
        guard connections[request.connectionID] == nil else { return }
        let state = SSHConnectionState(request: request)
        connections[request.connectionID] = state
        if !recovering { TerminalRuntime.shared.hosts.began(request) }
        state.launchTask = Task { [weak self, weak state] in
            defer {
                if let self, let state, connections[request.connectionID] === state { state.launchTask = nil }
            }
            do {
                guard let self, let state, connections[request.connectionID] === state,
                      let scope = request.integrationScope, let requested = request.integrationGrant,
                      let remembered = permissions.remembered(scope) else { throw HerdrFailure("SSH integration permission is missing.") }
                let grant = requested.reduced(to: remembered)
                // The foreground SSH command already contains its selected
                // login profile. If consent changed during authentication, use
                // its ordinary fallback instead of launching a differently
                // authorized broker beside that original login command.
                guard grant == requested, grant.isCurrent, grant.profile != .ordinary else {
                    throw HerdrFailure("SSH integration permission changed during authentication.")
                }
                try await startHelper(request, state: state, grant: grant, recovering: recovering, startShell: startShell, prepare: prepare)
            } catch {
                state?.launchFailure = error
                guard let self, let state, connections[request.connectionID] === state else { return }
                if connections[request.connectionID]?.host != nil { helperDisconnected(request.connectionID) }
                guard activeRequest(request.connectionID) != nil, !Task.isCancelled else { return }
                TerminalRuntime.shared.hosts.failed(request.connectionID)
                // Release a remote login waiting for bootstrap. It falls back
                // to the requested shell/command without repeating login, saying why.
                let reason = SSHSetupFailure.reason(error)
                SSHSetupLog.shared.fellBack(reason)
                if reason == SSHSetupFailure.unsupportedPlatform, let scope = request.integrationScope { permissions.markUnsupported(scope) }
                let release = SSHBootstrap.publish(sessionID: request.sessionID, relativePath: nil, reason: reason)
                _ = try? await request.command(release)
            }
        }
    }

    /// The app's own master (SSHLaunch's, a recovery's): only that one waits for the app's decisions, is exited here and
    /// has its folder removed. A typed host's master is its `dispatch-helper ssh`'s (ssh.opened's), a host the local
    /// helper opened has none.
    private func own(_ request: SSHLaunchRequest) -> Bool {
        request.master != nil && !AppHelper.routes.withLock({ $0.keys.contains(request.connectionID) }) && connections[request.connectionID]?.pid == nil
    }

    private func decision(_ request: SSHLaunchRequest, _ value: SSHResumeDecision) {
        // A typed host (its pane's own ssh owns the connection) has no launcher waiting for it.
        guard own(request), let master = request.master else { return }
        let directory = URL(fileURLWithPath: master.controlPath).deletingLastPathComponent().deletingLastPathComponent()
        let file = directory.appendingPathComponent(request.connectionID.rawValue.uuidString + ".sshresume")
        publish(value, recording: value.recorded, to: file)
    }

    func channelClosed(_ id: SSHConnectionID, notice: SSHCloseNotice) {
        guard let request = activeRequest(id), request.credential == notice.credential else { return }
        // Closing the launching tab ends only its shell channel. Native herdr views still use the helper's
        // own channel through the persistent master; its loss is reported separately when that channel ends.
        if connections[id]?.originClosed == true, TerminalRuntime.shared.helpers[.remote(id)] != nil, consumed(id) { return }
        work { [weak self] in
            guard let self else { return }
            var status = connections[id]?.normalExit
            if status == nil, connections[id]?.intentionalDisconnect != true {
                status = notice.remoteExitStatus
            }
            guard activeRequest(id)?.credential == request.credential else { return }
            // Ordinary bootstrap fallback has OpenSSH's normal status, but no
            // authenticated shell receipt. Only a known managed shell may wait.
            if let status {
                connections[id]?.normalExit = status
                decision(request, .init(credential: notice.credential, exitStatus: status))
                if !consumed(id) { TerminalRuntime.shared.hosts.reconnect.forget(id) }
                closed(id, credential: notice.credential)
            } else if notice.recoverable, connections[id]?.helperInstalled == true {
                // 0.1.9 SSHCoordinator.swift:385-397: a managed shell's transport loss waits for recovery.
                // The host-set helperInstalled replaces persistent helperPath (even after host goes nil):
                // SSH and its pty belong to the helper (mosh.md:510-525).
                if notice.recoverable { decision(request, .init(credential: notice.credential, waiting: true)) }
                retain(id)
                helperDisconnected(id, recoverable: true)
                // Only a confirmed transport loss: no exit status or receipt, and not Disconnect or a replacement.
                if connections[id]?.intentionalDisconnect != true { TerminalRuntime.shared.hosts.reconnect.lost(id) }
                if !notice.recoverable {
                    decision(request, .init(credential: notice.credential, exitStatus: notice.status))
                    connections[id]?.originClosed = true
                }
            } else {
                decision(request, .init(credential: notice.credential, exitStatus: notice.status))
                closed(id, credential: notice.credential)
            }
        }
    }

    private func retain(_ id: SSHConnectionID, surfaces requestedSurfaces: Set<UUID>? = nil) {
        guard connections[id]?.normalExit == nil || consumed(id), let request = activeRequest(id), let scope = request.integrationScope,
              let workspace = TerminalRuntime.shared.workspace else { return }
        TerminalRuntime.shared.hosts.synchronize()
        let previous = TerminalRuntime.shared.hosts.reconnect.recipes[id]
        // The old launcher can report its exit after replacement authentication
        // starts. Its facts must not replace the consumers' current restore intent.
        if let previous, previous.restored, previous.origin != request.tabID { return }
        let requested = requestedSurfaces.map { $0.union(previous?.surfaces ?? []) }
        let surfaces = Set(workspace.hosts.terminals.filter { $0.value.generation == id.rawValue }.map(\.key))
            .intersection(workspace.allSurfaceIDs).intersection(requested ?? workspace.allSurfaceIDs)
        guard !surfaces.isEmpty, let host = surfaces.first.flatMap({ workspace.hosts.terminals[$0]?.host }) else { return }
        TerminalRuntime.shared.hosts.reconnect.retain(.init(connection: id, host: host, shell: request.shell, scope: scope,
            accountUID: connections[id]?.greeting?.uid ?? previous?.accountUID,
            boot: connections[id]?.greeting?.boot ?? previous?.boot, origin: request.tabID, launcher: connections[id]?.originClosed == true ? nil : request.origin,
            surfaces: surfaces, backends: previous?.backends ?? []))
    }

    func closed(_ id: SSHConnectionID, credential: String) {
        guard let request = activeRequest(id), request.credential == credential else { return }
        connections[id]?.originClosed = true
        (TerminalRuntime.shared.helpers[.remote(id)] ?? connections[id]?.workspace)?.unobserve(request.tabID)
        TerminalRuntime.shared.hosts.exited(request)
        if hostTints[request.tabID]?.connection == id { hostTints[request.tabID] = nil }
        diagnostic("SSH origin closed: connection=\(id), retained=\(consumed(id))")
        if !consumed(id) { finish(id) }
    }
    private func consumed(_ id: SSHConnectionID) -> Bool {
        let runtime = TerminalRuntime.shared
        if let pending = runtime.hosts.reconnect.recipes[id], pending.restored,
           pending.origin != connections[id]?.request.tabID,
           !pending.surfaces.isDisjoint(with: runtime.workspace?.allSurfaceIDs ?? []) { return true }
        let helper = runtime.helpers[.remote(id)] ?? connections[id]?.workspace
        return runtime.workspace?.spaces.contains { space in
            space.remote == id && space.backend.map { helper?.external($0) == true } == true
        } == true
    }
    private func finish(_ id: SSHConnectionID) {
        guard let state = connections[id], state.beginFinishing() else { return }
        let request = state.request
        TerminalRuntime.shared.hosts.reconnect.forget(id)
        if hostTints[request.tabID]?.connection == id { hostTints[request.tabID] = nil }
        state.retireOrigin()
        let owned = own(request)
        helperDisconnected(id)
        let pending = state.cleanupTask
        state.cleanupTask = Task { [weak self, state] in
            defer {
                state.cleanupTask = nil
                if self?.connections[id] === state { self?.connections[id] = nil }
            }
            await pending?.value
            if let retained = state.retained {
                do { try await AppHelper.shared.close(retained); state.retained = nil }
                catch { state.cleanupFailure = error; AppReplay.fail(error) }
            }
            // A typed host's master is its pane's ssh's: helperDisconnected closed its route (ssh.close), which ends it.
            guard owned else { return }
            await request.finish()
        }
    }
    /// The local helper opens the host (ssh.open): it installs and starts the host's helper over this master and gives
    /// its route, identity and account.
    private func startHelper(_ request: SSHLaunchRequest, state: SSHConnectionState, grant: SSHIntegrationGrant,
                              recovering: Bool, startShell: Bool, prepare: (@MainActor (Api.SshHost) throws -> Void)?) async throws {
        let master = try request.master.get()
        var params = master.helper
        params.client = request.connectionID.rawValue.uuidString
        let opened = try await AppHelper.shared.open(params)
        // The login waits for its bootstrap; the host's helper runs beside it now (no login wrapper), so it goes on plain.
        if startShell {
            let release = SSHBootstrap.publish(sessionID: request.sessionID, relativePath: nil, reason: "the helper runs beside this shell")
            _ = try? await request.command(release)
        }
        let close = {
            await Task {
                do { try await AppHelper.shared.close(opened) }
                catch { AppReplay.fail(error) }
            }.value
        }
        guard !Task.isCancelled, connections[request.connectionID] === state,
              request.integrationScope.flatMap(permissions.remembered).map({ grant.reduced(to: $0) == grant }) == true,
              let identity = opened.host?.identity, let account = opened.host?.account else {
            await close()
            throw SSHSetupFailure.fallback(opened.host?.identity == nil ? opened.reason : nil)
        }
        let greeting = SSHGreeting(version: 4, host: identity.host, boot: identity.boot, uid: account.uid, home: account.home,
                                   capabilities: [], hostname: identity.hostname, os: identity.os,
                                   distribution: identity.distribution, osName: identity.osName, profile: grant.profile)
        do {
            try greeting.validate()
            if let host = opened.host { try prepare?(host) }
        } catch {
            await close()
            throw error
        }
        let runtime = TerminalRuntime.shared
        let restored: SSHReconnectController.Recipe?
        do { restored = try runtime.hosts.reconnect.recipes.values.first { $0.restored && $0.origin == request.tabID }.map { try adopt($0, request: request, greeting: greeting) } }
        catch { await close(); throw error }
        // The host's workspace, chat, files and stats call its route.
        AppHelper.routes.withLock { $0[request.connectionID] = opened.route }
        state.host = opened
        state.authorized = grant
        state.granted = grant
        state.greeting = greeting
        if let scope = request.integrationScope, grant.selectedFeatures.contains(.statistics) {
            _ = SSHStatisticsStore.shared.register(RouteStatisticsProvider(id: request.connectionID, scope: scope, greeting: greeting, route: opened.route),
                                                   grant: grant, hostID: .authenticated(greeting.host, uid: greeting.uid))
        }
        TerminalRuntime.shared.connect(request.connectionID, tab: request.tabID,
                                       granted: Set(grant.selectedFeatures.map(\.rawValue)), host: .authenticated(greeting.host, uid: greeting.uid),
                                       previous: state.workspace ?? restored.flatMap { runtime.helpers[.remote($0.connection)] },
                                       retained: restored?.backends ?? [])
        state.workspace = nil
        if !recovering { TerminalRuntime.shared.hosts.authenticated(request, greeting: greeting) }
        hostTints[request.tabID] = (request.connectionID, HostTint(hostID: greeting.hostID))
        Task { [weak self] in
            for await _ in opened.ended {}
            guard let self, !stopping, connections[request.connectionID]?.host?.route == opened.route else { return }
            helperDisconnected(request.connectionID)
        }
        // A grant with hooks installs the agents' integrations on the host (0.1.9 SSHCoordinator.startHelper).
        if grant.selectedFeatures.contains(.hooks) { runtime.chat.installHelperIntegrations(on: request.connectionID) }
    }

    /// A login that recovers `recipe` (in its origin tab: restore's authentication shell, a restored tab's shell started
    /// again, a typed login run again there), checked against the host it reached: the recipe's surfaces and spaces move
    /// to this connection, and its detached backends come with it (connect's `retained`). startHelper's and typed hosts'.
    private func adopt(_ recipe: SSHReconnectController.Recipe, request: SSHLaunchRequest, greeting: SSHGreeting, restoring: Set<UUID> = []) throws -> SSHReconnectController.Recipe {
        let runtime = TerminalRuntime.shared
        var recipe = recipe
        if recipe.backends.isEmpty {
            recipe.backends = (runtime.helpers[.remote(recipe.connection)] ?? connections[recipe.connection]?.workspace)?.retained ?? []
        }
        if !recipe.surfaces.contains(recipe.origin) {
            // A temporary authentication shell does not keep dismissed consumers alive.
            let surfaces = recipe.surfaces.intersection(runtime.workspace?.allSurfaceIDs ?? [])
            guard !surfaces.isEmpty || !restoring.isEmpty else { throw CancellationError() }
            recipe.backends = recipe.backends.compactMap { entry in
                var entry = entry
                entry.presentation.removeAll { !restoring.contains($0.id) && $0.tabs.flatMap(\.surfaceIDs).allSatisfy { !surfaces.contains($0) } }
                return entry.presentation.isEmpty ? nil : entry
            }
        }
        guard recipe.isLogin(machine: greeting.host, uid: greeting.uid) else {
            throw HerdrFailure("The authenticated host or account changed. Open a new connection.")
        }
        guard recipe.sameBoot(greeting.boot) else { throw Self.restarted }
        runtime.hosts.reconnect.retain(.init(connection: request.connectionID, host: recipe.host,
            shell: recipe.shell, scope: recipe.scope, accountUID: recipe.accountUID, boot: recipe.boot,
            origin: recipe.origin, launcher: request.origin, surfaces: recipe.surfaces, backends: recipe.backends))
        runtime.hosts.reconnect.shellStarting(request.connectionID, replacing: recipe.connection)
        runtime.hosts.recovered(from: recipe.connection.rawValue, request: request)
        if let workspace = runtime.workspace {
            for index in workspace.spaces.indices where workspace.spaces[index].remote == recipe.connection {
                workspace.spaces[index].remote = request.connectionID
            }
        }
        return recipe
    }

    /// Hosts typed in panes (`dispatch-helper ssh`, spec "helper interfaces"): ssh.opened gives the host, the tree the
    /// pane it runs in (mux_pane.route, on the tree's own route); with both, that pane's tab is the host's, as startHelper
    /// makes an opened host its tab's. to delete: SSHLaunch's login wrapper and `links`, which the pane's ssh bypasses.
    private var typing: [UInt64: (epoch: UInt64, host: (AppHelper.Host, Api.SshOpened)?, pane: (UInt64, UInt64, Api.SshDestination)?)] = [:]
    /// Typed hosts whose grant is being chosen (the consent sheet can be open).
    private var choosing: [UInt64: UInt64] = [:]
    private var choices: [UInt64: Task<Void, Never>] = [:]
    private var stopping = false
    private var shutdown: Task<Void, Never>?
    private var operations = 0
    private var operationWaiters: [CheckedContinuation<Void, Never>] = []
    private var workers: [UUID: Task<Void, Never>] = [:]

    private func enter() -> Bool {
        guard !stopping else { return false }
        operations += 1
        return true
    }

    @discardableResult
    private func work(_ body: @escaping @MainActor () async -> Void) -> Task<Void, Never>? {
        guard enter() else { return nil }
        let id = UUID()
        let task = Task {
            defer { workers[id] = nil; leave() }
            await body()
        }
        workers[id] = task
        return task
    }

    private func leave() {
        operations -= 1
        if operations == 0 {
            let waiters = operationWaiters
            operationWaiters.removeAll()
            for waiter in waiters { waiter.resume() }
        }
    }

    /// A confirmed local tree no longer attributes this pane to its previously authenticated typed route.
    func originEnded(_ terminal: UInt64, route: UInt64, epoch: UInt64, previous: Api.MuxSsh, current: Api.MuxSsh?) {
        guard !stopping, epoch == AppHelper.objects.epoch else { return }
        guard let (id, state) = connections.first(where: { _, state in
            guard let source = state.source, source.epoch == epoch, source.route == route, source.pane == terminal,
                  source.owner == state.request.origin, !state.originClosed, !state.isFinishing else { return false }
            let owns = { (process: Api.SshProcess?) in
                guard let process else { return false }
                return UInt64(process.pid) == UInt64(source.owner.pid) && process.executable == source.owner.executable
                    && process.seconds == source.owner.startedSeconds && process.microseconds == source.owner.startedMicroseconds
            }
            // Its route can end first (helperDisconnected forgets its host): the source above names the pane then.
            let attached = previous.route.map { listed in state.host.map { $0.epoch == epoch && $0.route == listed } ?? true }
                ?? owns(previous.process)
            guard attached else { return false }
            // A pane naming no login (an offline one is not listed) ends it only when its process did.
            guard let current else { return !HostProcessWatcher.alive(source.owner) }
            return current.route != nil || current.destination != previous.destination || !owns(current.process)
        }) else { return }
        closed(id, credential: state.request.credential)
    }

    /// Typed hosts' login terminals (ssh_opened.terminal: the host pane the launcher made, told once made).
    private var logins: [UInt64: (epoch: UInt64, terminal: UInt64)] = [:]

    func typed(_ route: UInt64, host: (AppHelper.Host, Api.SshOpened)? = nil, pane: (UInt64, UInt64, Api.SshDestination)? = nil) {
        guard !stopping else { return }
        let epoch = AppHelper.objects.epoch
        guard host == nil || host?.0.epoch == epoch else { return }
        if let (owner, notice) = host,
           let id = AppHelper.routes.withLock({ $0.first { $0.value == route }?.key }),
           let state = connections[id], state.host?.epoch == owner.epoch, state.host?.route == owner.route {
            state.pid = UInt64(notice.pid)
            if let shell = notice.shell { state.shell = shell }
        }
        if let notice = host?.1, let terminal = notice.terminal { logins[route] = (epoch, UInt64(terminal)); self.login(route, transport: notice.transport) }
        // Every tree tells a running wrapped login again: one already made its tab's host (or being granted) is done.
        guard !AppHelper.routes.withLock({ $0.values.contains(route) }) else { return }
        var entry = typing[route].flatMap { $0.epoch == epoch ? $0 : nil } ?? (epoch: epoch, host: nil, pane: nil)
        if let host { entry.host = host }
        if let pane { entry.pane = pane }
        typing[route] = entry
        guard choosing[route] != epoch else { return }
        let runtime = TerminalRuntime.shared
        // The pane must be this Mac's (its own helper's tree, route 0): a host's tree names routes in its own numbering
        // and options of its own choosing, which never become a login run here.
        guard let (terminal, link, login) = entry.pane, link == 0, let tab = runtime.tab(of: terminal, route: link) else { return }
        guard entry.host != nil else {
            // A bare destination advertises the launcher so its helper can ask for consent.
            // Keep the terminal local until it reports the resolved login during authentication.
            if login.configurationFingerprint != nil {
                runtime.hosts.observed(terminal, route: link, ssh: login, state: .connecting)
            }
            return
        }
        choosing[route] = epoch
        choices[route] = Task { [weak self] in
            guard let self else { return }
            defer {
                if choosing[route] == epoch { choosing[route] = nil; choices[route] = nil }
                if typing[route]?.epoch == epoch { typing[route] = nil }
            }
            guard !Task.isCancelled, !stopping, AppHelper.objects.epoch == epoch,
                  !AppHelper.routes.withLock({ $0.values.contains(route) }),
                  let (opened, notice) = typing[route]?.host,
                  let identity = opened.host?.identity, let account = opened.host?.account else { return }
            let destination = notice.destination
            let scope = notice.scope.flatMap(Self.scope)
            // Its grant as consent() chose it: none while resetting; ordinary without host detection; else the
            // remembered choice for its scope (none: reset since, the login ends as a cancel did).
            guard !runtime.isResettingSSH else { return }
            var grant: SSHIntegrationGrant? = .init(profile: .ordinary)
            if runtime.preferences.enableHostDetection {
                grant = scope.flatMap(permissions.remembered)
                if let scope, grant != nil { terminalScopes[tab] = scope.key }
            }
            // Cancelled: the login ends, as consent's cancel aborted it (ssh.close ends the pane's host, so its ssh).
            guard let grant else { try? await AppHelper.shared.close(opened); return }
            // Ordinary: the tab's unverified login, as the process probe showed one.
            guard grant.profile != .ordinary else { return runtime.hosts.observed(terminal, route: link, ssh: login) }
            let id = SSHConnectionID()
            let greeting = SSHGreeting(version: 4, host: identity.host, boot: identity.boot, uid: account.uid, home: account.home,
                                       capabilities: [], hostname: identity.hostname, os: identity.os,
                                       distribution: identity.distribution, osName: identity.osName, profile: grant.profile)
            // A connection as the app's own login makes one (startHelper), so the hosts, chat and files views find it as
            // any other (`links`): its tab, the ssh typed (with its options: a new shell on this host and the tests'
            // own commands log in as it did), its login scope (the helper's, from ssh -G), the pane's ssh.
            let origin = notice.launcher.flatMap { process -> AgentProcess? in
                guard let pid = pid_t(exactly: process.pid) else { return nil }
                return AgentProcess(executable: process.executable, pid: pid, startedSeconds: process.seconds, startedMicroseconds: process.microseconds)
            }
            // The launcher's ssh as this Mac's own helper saw it in the pane (route 0 above: never a host's tree). The
            // consent scope names the executable too but no options (its fingerprint covers them), and the helper checks
            // the command against that scope before it runs (permission/ssh.rs).
            let executable = login.executable
            var request = SSHLaunchRequest(tabID: tab, token: "", connectionID: id, credential: "",
                                           // Its master: the pane's `dispatch-helper ssh`'s, reachable here only for a pane of this Mac.
                                           master: notice.master.map { SSHMaster(executable: executable, controlPath: $0, destination: destination) },
                                           shell: SSHShell(destination: destination, options: login.options, executable: executable,
                                                           directory: origin?.directory))
            request.integrationScope = scope
            request.origin = origin
            // A restored recipe's origin tab runs its shell again under a new generation (resumeRestoredShells), so it is
            // found by its origin, as startHelper finds it; a live one by the generation the tab still shows.
            let pending = runtime.hosts.reconnect.recipes.values.first { $0.restored && $0.origin == tab }
                ?? runtime.workspace?.hosts.terminals[tab].flatMap { context in
                runtime.hosts.reconnect.recipes[SSHConnectionID(context.generation)]
            }.flatMap { recipe -> SSHReconnectController.Recipe? in
                guard recipe.origin == tab, !recipe.restored else { return nil }
                guard let origin = request.origin, recipe.launcher == origin,
                      let previous = connections[recipe.connection],
                      previous.request.origin == origin, let source = previous.source,
                      source.epoch == epoch, source.route == link, source.pane == terminal, source.owner == origin else { return nil }
                return recipe
            }
            if let pending, !pending.restored {
                guard let previous = connections[pending.connection], !previous.isFinishing, !previous.originClosed,
                      runtime.hosts.reconnect.states[pending.connection]?.reconnecting == true else { return }
            }
            guard pending.map({ $0.isLogin(machine: greeting.host, uid: greeting.uid) && $0.sameBoot(greeting.boot) }) ?? true else { return }
            let recovered = pending.flatMap { try? adopt($0, request: request, greeting: greeting) }
            let state = SSHConnectionState(request: request, source: request.origin.map { (epoch, link, terminal, $0) })
            state.authorized = grant
            (state.host, state.granted, state.greeting, state.pid, state.shell) = (opened, grant, greeting, UInt64(notice.pid), notice.shell)
            connections[id] = state
            AppHelper.routes.withLock { $0[id] = route }
            // As startHelper: a grant with statistics samples the host over its route (helperDisconnected removes it).
            if let scope, grant.selectedFeatures.contains(.statistics) {
                _ = SSHStatisticsStore.shared.register(RouteStatisticsProvider(id: id, scope: scope, greeting: greeting, route: opened.route),
                                                       grant: grant, hostID: .authenticated(greeting.host, uid: greeting.uid))
            }
            // A typed login in a recipe's origin tab (its login run again there, as recover() does) recovers it. One for
            // another host or account is a new login of its own: its recipe stays, and its recovery fails as it would.
            runtime.connect(id, tab: tab, granted: Set(grant.selectedFeatures.map(\.rawValue)), host: .authenticated(greeting.host, uid: greeting.uid),
                            previous: recovered.flatMap { runtime.helpers[.remote($0.connection)] }, retained: recovered?.backends ?? [])
            self.login(route, transport: notice.transport)
            // As startHelper: the tab's binding first (began), so authenticated finds this generation and fills the record.
            runtime.hosts.began(request)
            runtime.hosts.authenticated(request, greeting: greeting)
            hostTints[tab] = (id, HostTint(hostID: greeting.hostID))
            if grant.selectedFeatures.contains(.hooks) { runtime.chat.installHelperIntegrations(on: id) }
            Task { [weak self] in
                for await _ in opened.ended {}
                guard let self, !stopping else { return }
                if logins[route]?.epoch == opened.epoch { logins[route] = nil }
                guard connections[id]?.host?.route == route else { return }
                routeLost(id)
            }
        }
    }

    /// A typed host's login terminal, once both it and the host's tab are known: observed there, so clients started in it
    /// (tmux -CC, herdr) open in the tab's place, as the old helper's login terminal (info.terminal) had them.
    private func login(_ route: UInt64, transport: Api.HostTransport? = nil) {
        guard let login = logins[route], login.epoch == AppHelper.objects.epoch,
              let (id, state) = connections.first(where: { $0.value.host?.route == route }),
              let helper = TerminalRuntime.shared.helpers[.remote(id)] else { return }
        if let transport { helper.transport = transport }
        guard !helper.observes(state.request.tabID) else { return }
        let host = state.host
        let origin = state.request.origin
        let credential = state.request.credential
        helper.observe(login.terminal, tab: state.request.tabID) { [weak self, weak state, weak helper] in
            guard let self, let state, let helper, self.connections[id] === state,
                  state.host?.epoch == host?.epoch, state.host?.route == host?.route, host?.epoch == AppHelper.objects.epoch,
                  state.request.origin == origin, self.logins[route]?.terminal == login.terminal,
                  self.logins[route]?.epoch == login.epoch,
                  TerminalRuntime.shared.helpers[.remote(id)] === helper else { return }
            self.closed(id, credential: credential)
        }
        // Its chat is that pane's on the host (helper(for:)).
        TerminalRuntime.shared.chat.helperChanged(state.request.tabID)
    }

    private static let integrationDisabled = "Chat integration is disabled for this SSH configuration. This transcript is read-only."

    /// A typed login's route that ended while its connection still held it (not Disconnect, not a replacement: those let it go
    /// first) went with its transport (its master or network lost): the connection stays offline for a reconnect, by itself
    /// when automatic reconnect is on (0.1.9 SSHCoordinator.swift:380-390: a transport loss retains and is `lost`;
    /// mosh.md:366-367).
    private func routeLost(_ id: SSHConnectionID) {
        helperDisconnected(id, recoverable: true)
        if connections[id]?.intentionalDisconnect != true { TerminalRuntime.shared.hosts.reconnect.lost(id) }
    }

    private func helperDisconnected(_ id: SSHConnectionID, shellAvailable: Bool = false, recoverable: Bool = false) {
        let disabled = connections[id]?.granted?.selectedFeatures.contains(.chat) == false
        // Its detached work can be restored through it, also what a detach the server confirmed records after this.
        if let state = connections[id], let helper = TerminalRuntime.shared.helpers[.remote(id)], let greeting = state.greeting {
            helper.recovery = .init(connection: id, host: .authenticated(greeting.host, uid: greeting.uid), shell: state.request.shell,
                scope: state.request.integrationScope, accountUID: greeting.uid, boot: greeting.boot,
                origin: state.request.tabID, surfaces: [], restored: true, backends: helper.detachedRoutes)
        }
        if let state = connections[id], let host = state.host {
            // Feature withdrawal leaves the physical route owned until its shell ends; its ended observer still needs it.
            if !shellAvailable {
                state.host = nil
                AppHelper.routes.withLock { $0[id] = nil }
            }
            let chats = TerminalRuntime.shared.chat.helperExited(.remote(id), status: disabled
                ? Self.integrationDisabled : "SSH disconnected. Reconnect from the terminal to continue.", disabled: disabled)
            let disconnected = TerminalRuntime.shared.disconnect(id)
            if let workspace = disconnected?.workspace { connections[id]?.workspace = workspace }
            if !shellAvailable {
                let pending = state.cleanupTask
                state.cleanupTask = Task {
                    await pending?.value
                    await chats.value
                    await disconnected?.stopped.value
                    // The route goes first, then its pane calls drain (the route's end answers those still waiting, lost):
                    // a launcher that does not run (stopped) never answers them, and a reconnect waits on this cleanup.
                    // Upstream's disconnect awaited neither.
                    do {
                        // Only a living launcher can take its carrier back; an exited origin has none to detach to, and
                        // one that ended meanwhile (its shell exited as its route went) is closed instead.
                        if recoverable, state.source != nil, !state.isFinishing, !state.originClosed,
                           let retained = try? await AppHelper.shared.detach(host) {
                            state.retained = retained
                        } else { try await AppHelper.shared.close(host) }
                    } catch { state.cleanupFailure = error; AppReplay.fail(error) }
                    await PaneBackend.drain(route: host.route, epoch: host.epoch)
                }
            }
        }
        if !shellAvailable {
            retain(id)
            TerminalRuntime.shared.hosts.failed(id)
        }

        SSHStatisticsStore.shared.remove(id)
        if connections[id]?.originClosed == true {
            let retained = consumed(id)
            diagnostic("SSH helper disconnected after origin exit: connection=\(id), consumers=\(retained)")
            if !retained { finish(id) }
        }
    }

    func closeTab(_ tab: UUID) {
        for request in Array(requests.values) where request.tabID == tab && connections[request.connectionID]?.originClosed != true {
            decision(request, .init(credential: request.credential, exitStatus: 130))
            closed(request.connectionID, credential: request.credential)
        }
        for id in Array(connections.keys) where connections[id]?.originClosed == true && !consumed(id) {
            diagnostic("SSH consumers released: connection=\(id), terminal=\(tab)")
            finish(id)
        }
        // A login hidden as its ssh-only route's carrier (HelperWorkspace.carry) ends with the last view it carried.
        for (id, state) in connections where state.originClosed != true && !consumed(id) {
            guard let helper = TerminalRuntime.shared.helpers[.remote(id)], helper.retains(state.request.tabID) else { continue }
            helper.release(carrier: state.request.tabID)
        }
    }

    func savedConnections() -> [HostSessionStore.Connection] {
        let runtime = TerminalRuntime.shared
        guard let workspace = runtime.workspace else { return [] }
        var recipes = runtime.hosts.reconnect.recipes
        for (id, request) in requests {
            let surfaces = Set(workspace.hosts.terminals.filter { $0.value.generation == id.rawValue }.map(\.key))
                .intersection(workspace.allSurfaceIDs)
            guard let host = surfaces.first.flatMap({ workspace.hosts.terminals[$0]?.host }) else { continue }
            // Typed steps: as one expression, slower machines' type checkers gave up on it.
            let previous = recipes[id], helper = runtime.helpers[.remote(id)] ?? connections[id]?.workspace
            let backends: [HelperWorkspace.Detached] = helper?.retained ?? previous?.backends ?? []
            let accountUID: UInt32? = connections[id]?.greeting?.uid ?? previous?.accountUID
            let boot: String? = connections[id]?.greeting?.boot ?? previous?.boot
            recipes[id] = SSHReconnectController.Recipe(connection: id, host: host, shell: request.shell,
                scope: request.integrationScope, accountUID: accountUID, boot: boot,
                origin: request.tabID, surfaces: surfaces, backends: backends)
        }
        return recipes.values.map(HostSessionStore.Connection.init)
    }

    private func resumeRestoredShells(_ recipe: SSHReconnectController.Recipe) {
        let runtime = TerminalRuntime.shared
        guard let workspace = runtime.workspace else { return }
        // The login's own space its connection's helper hosted (the ssh-only route's carrier): that helper ended with the
        // connection, so the space is this Mac's again and its login starts anew, not left without a terminal.
        workspace.updateLayout { next in
            for index in next.spaces.indices where next.spaces[index].remote == recipe.connection
                && next.spaces[index].tabs.contains(where: { $0.id == recipe.origin }) {
                next.spaces[index].remote = nil; next.spaces[index].backend = nil; next.spaces[index].node = nil
                next.spaces[index].updateTabs { tab in
                    guard tab.id == recipe.origin else { return }
                    tab.terminal = nil; tab.isConnecting = false
                }
            }
        }
        for tab in workspace.spaces.filter({ $0.remote == nil }).flatMap(\.tabs)
            where (recipe.surfaces.contains(tab.id) || tab.id == recipe.origin) && (recipe.backends.isEmpty || tab.id == recipe.origin) {
            runtime.hosts.reconnect.launchingRestoredShell(tab.id, recipe: recipe)
            workspace.hosts.associate(tab.id, context: .init(host: recipe.host, generation: System.uuid(), state: .connecting, authenticated: false))
            workspace.helper(containing: tab.id)?.prepare(tab)
            runtime.views[tab.id]?.resumeRestoredSession()
        }
        workspace.focusRequest = System.uuid()
    }

    /// SSH execution and configuration resolution stay in the local helper, as detached restoration does.
    private func open(_ shell: SSHShell, client: SSHConnectionID, expected: SSHIntegrationScope? = nil) async throws -> AppHelper.Host {
        try await AppHelper.shared.open(.init(destination: shell.destination,
            transport: .openssh(.init(command: [shell.executable] + shell.options)),
            payload: AppHelper.payload, scope: expected.map { .init(executable: $0.executable, destination: $0.destination,
                account: $0.account, configurationFingerprint: $0.configurationFingerprint) },
            client: client.rawValue.uuidString))
    }

    /// The route, feature observers and workspace share one connection owner, for new logins and restored work.
    private func connect(_ state: SSHConnectionState, opened: AppHelper.Host, grant: SSHIntegrationGrant,
                         greeting: SSHGreeting, previous: HelperWorkspace? = nil, retained: [HelperWorkspace.Detached] = []) {
        let runtime = TerminalRuntime.shared, request = state.request, id = request.connectionID
        state.authorized = grant
        (state.host, state.granted, state.greeting) = (opened, grant, greeting)
        connections[id] = state
        AppHelper.routes.withLock { $0[id] = opened.route }
        if let scope = request.integrationScope, grant.selectedFeatures.contains(.statistics) {
            _ = SSHStatisticsStore.shared.register(RouteStatisticsProvider(id: id, scope: scope, greeting: greeting, route: opened.route),
                grant: grant, hostID: .authenticated(greeting.host, uid: greeting.uid))
        }
        runtime.connect(id, tab: request.tabID, granted: Set(grant.selectedFeatures.map(\.rawValue)), host: .authenticated(greeting.host, uid: greeting.uid),
            previous: previous, retained: retained)
        if grant.selectedFeatures.contains(.hooks) { runtime.chat.installHelperIntegrations(on: id) }
        Task { [weak self] in
            for await _ in opened.ended {}
            guard let self, !stopping, connections[id] === state,
                  state.host?.route == opened.route, state.host?.epoch == opened.epoch else { return }
            if logins[opened.route]?.epoch == opened.epoch { logins[opened.route] = nil }
            helperDisconnected(id)
        }
    }

    /// A separate space owns a new helper connection and a real login on that route.
    func newSpace(_ tab: UUID, from source: SSHConnectionID, command: String?) -> SSHConnectionID? {
        let runtime = TerminalRuntime.shared
        guard !stopping, let workspace = runtime.workspace,
              let previous = connections[source], let parent = previous.host, parent.epoch == AppHelper.objects.epoch,
              let scope = previous.request.integrationScope, let grant = permissions.remembered(scope),
              grant == previous.granted, let greeted = previous.greeting else { return nil }
        let id = SSHConnectionID()
        var request = SSHLaunchRequest(tabID: tab, token: "", connectionID: id, credential: "", master: nil, shell: previous.request.shell)
        request.integrationScope = scope
        let state = SSHConnectionState(request: request)
        connections[id] = state
        runtime.hosts.began(request)
        let current = {
            !self.stopping && runtime.stopping == nil && runtime.workspace === workspace
                && self.connections[id] === state && !state.isFinishing
                && self.connections[source] === previous && !previous.isFinishing && previous.host?.route == parent.route
                && previous.host?.epoch == parent.epoch && AppHelper.objects.epoch == parent.epoch
                && self.permissions.remembered(scope) == grant
                && workspace.spaces.contains { $0.remote == id && $0.tabs.contains { $0.id == tab } }
        }
        state.launchTask = work { [weak self] in
            guard let self else { return }
            defer { state.launchTask = nil }
            do {
                guard current() else { throw CancellationError() }
                let opened = try await open(request.shell, client: id, expected: scope)
                guard !Task.isCancelled, current(), opened.epoch == parent.epoch else {
                    await Task { try? await AppHelper.shared.close(opened) }.value
                    throw CancellationError()
                }
                state.host = opened
                guard let identity = opened.host?.identity, let account = opened.host?.account,
                      identity.host == greeted.host, identity.boot == greeted.boot, account.uid == greeted.uid else {
                    throw CancellationError()
                }
                let greeting = SSHGreeting(version: 4, host: identity.host, boot: identity.boot, uid: account.uid, home: account.home,
                    capabilities: [], hostname: identity.hostname, os: identity.os, distribution: identity.distribution,
                    osName: identity.osName, profile: grant.profile)
                try greeting.validate()
                let created = try await Mux.send(Api.Commands.MuxCreate.self,
                    .init(parent: 0, command: command, wait: command != nil, login: true), route: opened.route)
                try Task.checkCancellation()
                guard current() else { throw CancellationError() }
                let process = try await Mux.send(Api.Commands.MuxProcess.self, .init(pane: created.pane), route: opened.route)
                try Task.checkCancellation()
                guard current(), let process = process.process else { throw CancellationError() }
                connect(state, opened: opened, grant: grant, greeting: greeting)
                logins[opened.route] = (opened.epoch, UInt64(created.pane))
                workspace.updateLayout { next in
                    if let (s, p, t) = next.location(ofTab: tab) {
                        next.spaces[s].remote = id
                        next.spaces[s].panes[p].tabs[t].terminal = UInt64(created.pane)
                        next.spaces[s].panes[p].tabs[t].isConnecting = false
                    }
                }
                guard let ready = workspace.liveTab(tab) else { throw CancellationError() }
                _ = runtime.view(for: ready)
                state.shell = process
                login(opened.route)
                runtime.hosts.authenticated(request, greeting: greeting)
                hostTints[tab] = (id, HostTint(hostID: greeting.hostID))
            } catch {
                state.launchFailure = error
                if connections[id] === state, state.host != nil { helperDisconnected(id) }
                await state.cleanupTask?.value
                guard connections[id] === state else { return }
                if !stopping, runtime.stopping == nil, runtime.workspace === workspace, workspace.spaces.contains(where: { $0.remote == id && $0.tabs.contains { $0.id == tab } }) {
                    workspace.updateLayout { next in
                        if let (s, p, t) = next.location(ofTab: tab), next.spaces[s].remote == id {
                            next.spaces[s].panes[p].tabs[t].isConnecting = false
                        }
                    }
                    if !(error is CancellationError) { runtime.hosts.failed(id) }
                }
            }
        }
        return id
    }

    /// Detached server work keeps a recipe, not a connection. The local helper opens the host again itself (ssh.open, spec
    /// "helper interfaces": no login tab; the connection is the helper's and outlives every pane, as the old app master
    /// did), the new connection takes the recipe and its detached backends over (`adopt`), and the restore is done once
    /// they are back (`settle`); a failure leaves them with the recipe as before. Every restore (old
    /// TmuxCoordinator.restoreDetached).
    func restore(_ saved: SSHReconnectController.Recipe, entries: [HelperWorkspace.Detached]) async throws {
        guard enter() else { throw CancellationError() }
        defer { leave() }
        let runtime = TerminalRuntime.shared
        guard runtime.preferences.enableHostDetection else { throw Self.helperOff }
        guard let workspace = runtime.workspace else { throw CancellationError() }
        // What the entries may name: what the workspace holding them keeps while Dispatch runs; after a relaunch no
        // workspace holds them, and the saved recipe they came with is their authority, as upstream's restore took them
        // (2dc162c9 SSHCoordinator.swift restore).
        let owner = runtime.helpers[.remote(saved.connection)] ?? connections[saved.connection]?.workspace
        guard let scope = saved.scope, let grant = permissions.remembered(scope), grant.profile != .ordinary,
              owner.map({ $0.host == saved.host }) ?? true, !entries.isEmpty else { throw CancellationError() }
        let retained = {
            let current = runtime.helpers[.remote(saved.connection)] ?? self.connections[saved.connection]?.workspace
            let held = owner.map { $0.retained + $0.detachedRoutes } ?? saved.backends
            return !self.stopping && runtime.stopping == nil && runtime.workspace === workspace && current === owner
                && self.permissions.remembered(scope) == grant
                && entries.allSatisfy { entry in
                    guard let name = UInt16(exactly: entry.route.mux).flatMap({ Api.MuxKind(rawValue: $0).name }),
                          grant.selectedFeatures.contains(where: { $0.rawValue == name }) else { return false }
                    return held.contains { saved in
                        saved.route == entry.route && saved.nodes == entry.nodes && !entry.presentation.isEmpty
                            && entry.presentation.allSatisfy { saved.presentation.contains($0) }
                    }
                }
        }
        guard retained() else { throw CancellationError() }
        let selected = Set(entries.flatMap(\.presentation).map(\.id))
        var previous = runtime.hosts.reconnect.recipes[saved.connection]
        previous?.backends = entries
        let shell = saved.shell
        let id = SSHConnectionID(try AppReplay.identity(kind: "ssh.connection", value: UUID()))
        // Its consent: the helper asks (permission.ask) with the scope it resolves, and consent() answers the remembered grant.
        runtime.hosts.reconnect.step(saved.host, "logging in: ssh " + shell.destination)
        // The scope the grant was given for, as a reconnect's open names it: the helper refuses another.
        let opened = try await open(shell, client: id, expected: scope)
        do {
            try Task.checkCancellation()
            guard retained() else { throw CancellationError() }
            var request = SSHLaunchRequest(tabID: System.uuid(), token: "", connectionID: id, credential: "",
                                           master: nil, shell: shell)
            request.integrationScope = saved.scope
            let recipe = SSHReconnectController.Recipe(connection: saved.connection, host: saved.host, shell: shell, scope: saved.scope,
                accountUID: saved.accountUID, boot: saved.boot, origin: request.tabID,
                surfaces: previous?.surfaces ?? Set(entries.flatMap(\.presentation).flatMap { $0.tabs.flatMap(\.surfaceIDs) }), restored: true, backends: entries)
            guard let identity = opened.host?.identity, let account = opened.host?.account else {
                throw SSHSetupFailure.fallback(opened.host?.identity == nil ? opened.reason : nil)
            }
            // The same host, account and boot as the saved recipe's, as a reconnect checks (`recover`).
            try saved.verify(machine: identity.host, uid: account.uid, boot: identity.boot)
            let greeting = SSHGreeting(version: 4, host: identity.host, boot: identity.boot, uid: account.uid, home: account.home,
                                       capabilities: [], hostname: identity.hostname, os: identity.os,
                                       distribution: identity.distribution, osName: identity.osName, profile: grant.profile)
            runtime.hosts.reconnect.retain(recipe)
            let adopted = try adopt(recipe, request: request, greeting: greeting, restoring: selected)
            let state = SSHConnectionState(request: request)
            connect(state, opened: opened, grant: grant, greeting: greeting,
                previous: runtime.helpers[.remote(saved.connection)] ?? connections[saved.connection]?.workspace, retained: adopted.backends)
            runtime.hosts.reconnect.step(saved.host, "restoring spaces")
            try await settle(adopted, restoring: selected)
        } catch {
            // Not restored: the host goes, and its surfaces and spaces stay the recipe's, disconnected, for another try.
            // Once the integration work its connect queued (the agents' hooks there, `installHelperIntegrations`) has
            // run: that work names the host by its route, which goes with it, so the route's end would otherwise cut it
            // off at whichever install it had reached by then.
            if connections[id] != nil { await runtime.chat.integrationChanges?.value }
            if connections[id] != nil { finish(id) } else { await Task { try? await AppHelper.shared.close(opened) }.value }
            runtime.hosts.reconnect.forget(saved.connection)
            if var previous {
                previous.surfaces.formIntersection(workspace.allSurfaceIDs)
                for surface in previous.surfaces {
                    guard let context = workspace.hosts.terminals[surface], context.generation == id.rawValue else { continue }
                    workspace.hosts.associate(surface, context: .init(host: context.host,
                        generation: previous.connection.rawValue, state: .disconnected, authenticated: false))
                    workspace.hostPlacements[surface]?.generation = previous.connection.rawValue
                }
                for index in workspace.spaces.indices where workspace.spaces[index].remote == id {
                    workspace.spaces[index].remote = previous.connection
                }
                if !previous.surfaces.isEmpty { runtime.hosts.reconnect.retain(previous) }
            }
            diagnostic("SSH consumer restore settled: connection=\(saved.connection), completed=false, retained=\(previous?.surfaces.count ?? 0)")
            throw error
        }
        runtime.hosts.reconnect.forget(saved.connection)
        // Restored: the recipe adopt kept for the new connection (to retry a failed attempt) goes too.
        runtime.hosts.reconnect.forget(id)
        diagnostic("SSH consumer restore settled: connection=\(saved.connection), completed=true, retained=\(previous?.surfaces.count ?? 0)")
        // A restored SSH tab's saved view (Files, chat) loads over the connection that is back now (019).
        // The selection stays where the user is (019).
        runtime.files.restoreViews(present: (previous?.surfaces ?? []).intersection(workspace.allTabIDs))
    }

    /// Until a restored recipe's retained spaces are back on a connection of their own (at most 30 s), or why not.
    private func settle(_ recipe: SSHReconnectController.Recipe, restoring: Set<UUID> = []) async throws {
        let runtime = TerminalRuntime.shared
        let deadline = ContinuousClock.now.advanced(by: SSHLinkTimeout.restore(for: recipe.host))
        for _ in 0... {
            let consumers = runtime.hosts.reconnect.recipes[recipe.connection]?.surfaces ?? []
            let saved = Set(recipe.backends.flatMap(\.presentation).filter { space in
                restoring.contains(space.id) || recipe.surfaces.contains(recipe.origin) || space.tabs.flatMap(\.surfaceIDs).contains(where: consumers.contains)
            }.map(\.id))
            if !recipe.surfaces.contains(recipe.origin), saved.isEmpty { throw CancellationError() }
            let retained = saved
            if retained.isEmpty { return }
            try Task.checkCancellation()
            guard !stopping else { throw CancellationError() }
            if let state = connections.values.first(where: { $0.request.tabID == recipe.origin }) {
                if let failure = state.launchFailure { throw failure }
                if let failure = runtime.helpers[.remote(state.id)]?.failure { throw HerdrFailure(failure) }
            }
            let restored = Set(runtime.workspace?.spaces.compactMap { space -> UUID? in
                guard retained.contains(space.id), let connection = space.remote,
                      connection != recipe.connection, let helper = runtime.helpers[.remote(connection)] else { return nil }
                if helper.failure != nil { return nil }
                return space.backend.flatMap { helper.multiplexer(of: $0) } != nil
                    && !helper.isRestoring(space.id) ? space.id : nil
            } ?? [])
            if retained.isSubset(of: restored) { return }
            guard ContinuousClock.now < deadline else {
                throw SSHRecoveryIncomplete("The SSH shell reconnected, but its retained terminal spaces did not restore.")
            }
            try await Task.sleep(for: .milliseconds(20))
        }
    }

    /// A Reconnect's question in its host's strip (SSHReconnectController.ask).
    private static func asked(_ host: HostID, prompt: String, hint: String?) async -> String? {
        await TerminalRuntime.shared.hosts.reconnect.ask(host, prompt: prompt, hint: hint)
    }

    /// An automatic attempt shows nothing: no consent sheet, no login prompt, keys and the agent only.
    /// A reconnect with Settings' Remote helper off: it starts no helper (docs/security.md, Consent).
    static let helperOff = HerdrFailure("The remote helper is off in Settings. Open a new connection to use plain SSH.")
    /// A reconnect that found the host restarted since (another boot ID): its sessions are gone.
    static let restarted = HerdrFailure("The host restarted since this connection was made. Open a new connection.")

    func recover(_ recipe: SSHReconnectController.Recipe, automatic: Bool = false) async throws {
        guard enter() else { throw CancellationError() }
        defer { leave() }
        let runtime = TerminalRuntime.shared
        let spaces = Set(runtime.workspace?.spaces.filter {
            $0.structured && $0.tabs.flatMap(\.surfaceIDs).contains(where: recipe.surfaces.contains)
        }.map(\.id) ?? [])
        let old = activeRequest(recipe.connection)
        guard old != nil || recipe.restored else { throw HerdrFailure("The original connection is no longer available.") }
        // A replacement goes through the login still running in its origin tab. One that ended (its ssh lost the master:
        // the pane is a local shell again, which its tree may tell before its process is gone, so asked when first
        // needed, then kept) or whose tab closed has none: the host's helper logs in again itself (restore).
        var alive: Bool?
        let launched = { () -> Bool in
            if let alive { return alive }
            let value = self.connections[recipe.connection]?.originClosed != true && HostProcessWatcher.alive(recipe.launcher)
            alive = value
            return value
        }
        // Without its launcher, recovery logs in again (a new tab, the helper's own login), which an automatic attempt
        // never does: it shows nothing and keeps the launcher's policy (BatchMode, its refusal classes).
        if automatic, recipe.restored || !launched() {
            throw SSHAutomaticFailure.refused("Its SSH login tab is closed. Reconnect to log in again.")
        }
        // A saved connection may outlive its launching tab: it logs in without one (`restore`) instead of waiting for an
        // absent origin to restart itself.
        if recipe.restored, runtime.workspace?.allSurfaceIDs.contains(recipe.origin) != true, !recipe.backends.isEmpty {
            try await restore(recipe, entries: recipe.backends)
            return
        }
        // A restored tab's shell starts again by itself; its spaces' backends reattach when the host's helper is back.
        if recipe.restored {
            if recipe.backends.isEmpty { runtime.hosts.reconnect.forget(recipe.connection) }
            resumeRestoredShells(recipe)
            // The origin's login adopts the recipe under its own connection (a recipe adopt kept to retry it, which
            // state(for:) shows from then on): it ends with this attempt, as the master path's does.
            let attempt = { runtime.workspace?.hosts.terminals[recipe.origin].map { SSHConnectionID($0.generation) } }
            do { try await settle(recipe) } catch {
                if let id = attempt(), id != recipe.connection { runtime.hosts.reconnect.shellFailed(id, error: error) }
                throw error
            }
            if let id = attempt() { runtime.hosts.reconnect.forget(id) }
            runtime.hosts.reconnect.forget(recipe.connection)
            diagnostic("SSH restored consumers ready: connection=\(recipe.connection), surfaces=\(recipe.surfaces.count)")
            for surface in recipe.surfaces { runtime.views[surface]?.resumeRestoredSession() }
            // A restored SSH tab's saved view (Files, chat) loads over the connection that is back now (019).
            runtime.files.restoreViews(present: recipe.surfaces.intersection(runtime.workspace?.allTabIDs ?? []))
            return
        }
        // Remote helper off (Settings › Features): nothing below starts a helper. A restored tab's own ssh (above) asks
        // consent, which answers plain SSH then.
        guard runtime.preferences.enableHostDetection else { throw Self.helperOff }
        // A retained workspace can be rebound on the existing authenticated route
        // after an explicit restoration within its original grant.
        if let old, !own(old), !recipe.restored, let state = connections[recipe.connection], let host = state.host {
            await state.reduction?.value
            try Task.checkCancellation()
            guard connections[recipe.connection] === state, state.host?.route == host.route else { throw CancellationError() }
            if !automatic, let scope = recipe.scope, scope == old.integrationScope,
               let grant = permissions.remembered(scope), let current = state.granted,
               state.authorized?.permitsLiveChange(to: grant, current: current) == true, let greeting = state.greeting {
                let applied: Api.PermissionGrant
                do {
                    applied = try await SSHTimeout.run(SSHLinkTimeout.reply(for: recipe.connection, floor: 5), "permissions") {
                        try await AppHelper.call(Api.Commands.PermissionSet.self, .init(capabilities: grant.capabilities.sorted()), route: host.route)
                    }
                } catch {
                    // The host may have applied the grant even when its reply was lost.
                    if connections[recipe.connection] === state, state.host?.route == host.route {
                        helperDisconnected(recipe.connection, recoverable: true)
                    }
                    throw error
                }
                guard connections[recipe.connection] === state, state.host?.route == host.route else { throw CancellationError() }
                guard permissions.remembered(scope) == grant, !Task.isCancelled else {
                    helperDisconnected(recipe.connection, recoverable: true)
                    throw CancellationError()
                }
                // A takeover can have lowered the ceiling since login. Fall back to
                // the normal authentication path when the host applied less.
                if Set(applied.capabilities) == grant.capabilities {
                    state.granted = grant
                    if grant.selectedFeatures.contains(.statistics) {
                        _ = SSHStatisticsStore.shared.register(RouteStatisticsProvider(id: recipe.connection, scope: scope, greeting: greeting, route: host.route),
                                                               grant: grant, hostID: .authenticated(greeting.host, uid: greeting.uid))
                    }
                    runtime.connect(recipe.connection, tab: old.tabID, granted: Set(grant.selectedFeatures.map(\.rawValue)),
                                    host: .authenticated(greeting.host, uid: greeting.uid), previous: runtime.disconnect(recipe.connection)?.workspace)
                    login(host.route)
                    if grant.selectedFeatures.contains(.hooks) { runtime.chat.installHelperIntegrations(on: recipe.connection) }
                    try await rebound(spaces, on: recipe.connection, host: recipe.host)
                    runtime.hosts.reconnect.forget(recipe.connection)
                    return
                }
            }
            helperDisconnected(recipe.connection, recoverable: true)
        }
        // The helper owns the original broker and authenticates its replacement in a real Native pane.
        replacement: if launched(), let old, !own(old), !recipe.restored, let pane = runtime.views[recipe.origin]?.surface {
            guard let state = connections[recipe.connection], let cleanup = state.cleanupTask,
                  let launcher = recipe.launcher, state.request.origin == launcher,
                  let source = state.source, source.owner == launcher, source.route == 0,
                  let scope = recipe.scope, state.request.integrationScope == scope else { throw CancellationError() }
            let epoch = source.epoch
            let surface = ObjectIdentifier(pane)
            await cleanup.value
            try Task.checkCancellation()
            if let error = state.cleanupFailure { throw error }
            // Its origin tab closed while the old connection was cleaned up: no login runs there any more, so the
            // recovery logs in again as one without its launcher does (below), instead of ending without a word.
            if state.originClosed || runtime.views[recipe.origin] == nil { alive = false; break replacement }
            guard connections[recipe.connection] === state, !state.isFinishing,
                  AppHelper.objects.epoch == epoch, runtime.views[recipe.origin]?.surface === pane else { throw CancellationError() }
            let window = runtime.views[recipe.origin]?.window
            let grant = automatic ? permissions.remembered(scope)
                : await permissions.choose(scope, present: { [weak self] in await self?.newHostSelection($0, window: window) })
            guard let grant, grant.profile != .ordinary else { throw CancellationError() }
            try Task.checkCancellation()
            guard connections[recipe.connection] === state, !state.isFinishing, !state.originClosed,
                  AppHelper.objects.epoch == epoch, runtime.views[recipe.origin]?.surface === pane,
                  permissions.remembered(scope) == grant else { throw CancellationError() }
            state.launchFailure = nil
            let active = OSAllocatedUnfairLock(initialState: true)
            defer {
                active.withLock { $0 = false }
            }
            // Its ssh asks through the helper (askpass, ssh.keyboard_interactive): in the strip, as 0.1.9 c4b785bfd's
            // login does, never in a sheet; an automatic attempt asks nothing.
            let host = recipe.host
            let login = AppHelper.Login(question: { command in
                guard !automatic, case .ssh(.keyboardInteractive(let ask)) = command, ask.prompts.count == 1 else { return .unsupported }
                let answer = await Self.asked(host, prompt: ask.prompts[0].text, hint: ask.name.isEmpty ? nil : ask.name)
                return .ok(Api.SshKeyboardInteractiveResult(answers: answer.map { [$0] }).encoded())
            }, state: { [weak self, weak state] notice in
                guard active.withLock({ $0 }), let self, let state else { return }
                guard self.connections[recipe.connection] === state, !state.isFinishing, !state.originClosed,
                      state.source?.epoch == epoch, state.source?.owner == launcher,
                      state.request.origin == launcher, AppHelper.objects.epoch == epoch,
                      runtime.views[recipe.origin]?.surface.map(ObjectIdentifier.init) == surface,
                      self.permissions.remembered(scope) == grant else {
                    runtime.hosts.reconnect.cancel(hostID: recipe.host)
                    return
                }
                guard notice.terminal != nil else {
                    active.withLock { $0 = false }
                    return
                }
            })
            let policy = automatic ? ["-o", "BatchMode=yes", "-o", "ConnectTimeout=10"] : []
            let opened: AppHelper.Host
            do {
                opened = try await AppHelper.shared.open(.init(destination: recipe.shell.destination,
                transport: .openssh(.init(command: [recipe.shell.executable] + policy + recipe.shell.options)),
                payload: AppHelper.payload, permission: .init(capabilities: grant.capabilities.sorted()),
                scope: .init(executable: scope.executable, destination: scope.destination,
                             account: scope.account, configurationFingerprint: scope.configurationFingerprint),
                client: recipe.connection.rawValue.uuidString,
                launcher: .init(pid: UInt32(launcher.pid), executable: launcher.executable,
                                seconds: launcher.startedSeconds, microseconds: launcher.startedMicroseconds)), login: login)
            } catch {
                if let failure = state.launchFailure { throw failure }
                // The automatic login's class, as the helper read OpenSSH's stderr (upstream authenticateSilently): a
                // refusal waits for Reconnect, a host not reached is tried again.
                if automatic, let failure = error as? HelperFailure {
                    if failure.code == "refused" { throw SSHAutomaticFailure.refused(failure.message) }
                    if failure.code == "unreachable" { throw SSHAutomaticFailure.unreachable(failure.message) }
                }
                // The replacement's setup failed on the host (the helper's words, as `SSHSetupFailure.fallback` reads them):
                // upstream's launchFailure, which automatic reconnect tries again when a slow link did not finish in time.
                let setup = (error as? HelperFailure).map { SSHSetupFailure.fallback($0.message) } ?? error
                if automatic, SSHAutomaticFailure.transient(setup) { throw SSHAutomaticFailure.interrupted(setup.localizedDescription) }
                throw error
            }
            active.withLock { $0 = false }
            do {
                try Task.checkCancellation()
                guard connections[recipe.connection] === state, !state.isFinishing,
                      !state.originClosed, opened.epoch == epoch, AppHelper.objects.epoch == epoch,
                      permissions.remembered(scope) == grant else { throw CancellationError() }
                guard let machine = opened.host?.identity?.host, let uid = opened.host?.account?.uid,
                      recipe.isLogin(machine: machine, uid: uid) else {
                    throw HerdrFailure("The authenticated host or account changed. Open a new connection.")
                }
                guard recipe.sameBoot(opened.host?.identity?.boot) else { throw Self.restarted }
                let deadline = ContinuousClock.now.advanced(by: SSHLinkTimeout.restore(for: recipe.host))
                for _ in 0... {
                    try Task.checkCancellation()
                    guard connections[recipe.connection] === state, !state.isFinishing, !state.originClosed,
                          opened.epoch == epoch, AppHelper.objects.epoch == epoch else { throw CancellationError() }
                    guard permissions.remembered(scope) == grant else {
                        throw HerdrFailure("The replacement SSH shell did not start. Retry to reconnect.")
                    }
                    let context = runtime.workspace?.hosts.terminals[recipe.origin]
                    if let context, context.generation != recipe.connection.rawValue, context.state == .connected,
                       context.host == recipe.host,
                       let replacement = connections[SSHConnectionID(context.generation)],
                       replacement.host?.epoch == opened.epoch, replacement.host?.route == opened.route,
                       replacement.shell != nil {
                        try await rebound(spaces, on: SSHConnectionID(context.generation), host: recipe.host)
                        // Up and rebound: the attempt adopt kept a recipe for (to retry a failed shell) is over.
                        runtime.hosts.reconnect.forget(SSHConnectionID(context.generation))
                        break
                    }
                    try Task.checkCancellation()
                    guard ContinuousClock.now < deadline else { throw SSHRecoveryIncomplete("The SSH login did not connect again.") }
                    try await Task.sleep(for: .milliseconds(20))
                }
            } catch {
                if let id = AppHelper.routes.withLock({ $0.first { $0.value == opened.route }?.key }),
                   id != recipe.connection, let replacement = connections[id],
                   replacement.host?.epoch == opened.epoch, replacement.host?.route == opened.route {
                    disconnect(generations: [id.rawValue])
                    runtime.hosts.reconnect.shellFailed(id, error: HerdrFailure("The replacement SSH shell did not start. " + error.localizedDescription))
                } else if connections[recipe.connection] === state, !state.isFinishing, !state.originClosed,
                          AppHelper.objects.epoch == epoch {
                    // `opened` is a Reconnect through the retained login (its launcher's carrier, `state.retained`): its
                    // detach ends that Reconnect's route and leaves the login retained where it was. Closing the retained
                    // route here would retire the broker this login is (the launcher ends), not release an old route.
                    let detached = try await AppHelper.shared.detach(opened)
                    if state.retained == nil { state.retained = detached }
                } else { try? await AppHelper.shared.close(opened) }
                // The login worked (`opened`); a later step a slow link did not finish in time is tried again, as above.
                if automatic, SSHAutomaticFailure.transient(error) { throw SSHAutomaticFailure.interrupted(error.localizedDescription) }
                throw error
            }
            finish(recipe.connection)
            return
        }
        if !launched() {
            let helper = runtime.helpers[.remote(recipe.connection)] ?? connections[recipe.connection]?.workspace
            let entries = recipe.backends.isEmpty ? helper?.retained ?? [] : recipe.backends
            guard !entries.isEmpty else { throw HerdrFailure("The retained terminal spaces are no longer available.") }
            diagnostic("SSH consumer restore starting: connection=\(recipe.connection), backends=\(entries.count), surfaces=\(recipe.surfaces.count)")
            try await restore(recipe, entries: entries)
            finish(recipe.connection)
            return
        }
        let controller = runtime.hosts.reconnect
        controller.step(recipe.host, "checking the SSH configuration")
        let (configuration, scope) = try await Self.verifyReconnect(recipe.shell, scope: recipe.scope, automatic: automatic)
        let window = recipe.surfaces.compactMap { runtime.views[$0]?.window }.first
            ?? runtime.workspace?.activeSurfaceID.flatMap { runtime.views[$0]?.window }
            ?? NSApp.windows.first { $0.isVisible && $0.canBecomeMain && $0.sheetParent == nil }
        let grant = automatic ? permissions.remembered(scope)
            : await permissions.choose(scope, present: { [weak self] in await self?.newHostSelection($0, window: window) })
        guard let grant, grant.profile != .ordinary else { throw CancellationError() }
        try Task.checkCancellation()
        // The helper can fail while the old master is still alive. Retire only
        // this recipe's private master so its launcher can consume the resume.
        if let old {
            connections[recipe.connection]?.intentionalDisconnect = true
            await old.master?.exit().value
        }
        try Task.checkCancellation()
        let id = SSHConnectionID(try AppReplay.identity(kind: "ssh.connection", value: UUID()))
        let folder = runtime.herdrLaunch.directory.appendingPathComponent("s-" + id.rawValue.uuidString.prefix(12))
        _ = try await AppReplay.call("ssh.folder", folder.path) {
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
            return true
        }
        // Channels over the new master send the session environment the login's terminal had (the launcher resumes there).
        let master = SSHMaster(executable: recipe.shell.executable, controlPath: folder.appendingPathComponent("master").path,
                               destination: recipe.shell.destination, environment: old?.master?.environment)
        var committed = false
        var replacement: SSHConnectionState?
        defer {
            if !committed {
                if let replacement {
                    if connections[id] === replacement { finish(id) }
                } else {
                    // Authentication failed before an owner could be installed.
                    operations += 1
                    Task {
                        defer { leave() }
                        await master.exit().value
                        try? FileManager.default.removeItem(at: folder)
                    }
                }
            }
        }
        controller.step(recipe.host, (automatic ? "logging in with keys: ssh " : "logging in: ssh ") + recipe.shell.destination)
        if automatic { try await SSHReconnectLogin.authenticateSilently(shell: recipe.shell, master: master, configuration: configuration) }
        else { try await SSHReconnectLogin.authenticate(shell: recipe.shell, master: master, host: recipe.host, configuration: configuration) }
        try Task.checkCancellation()
        controller.step(recipe.host, "logged in; starting the Dispatch helper")
        let request = SSHLaunchRequest(tabID: recipe.origin, token: old?.token ?? "", connectionID: id, credential: System.uuid().uuidString,
            master: master, shell: recipe.shell, integrationScope: scope, integrationGrant: grant, origin: recipe.launcher)
        launch(request, recovering: true) { [self] host in
            try Task.checkCancellation()
            guard let identity = host.identity, let account = host.account,
                  recipe.isLogin(machine: identity.host, uid: account.uid),
                  !recipe.surfaces.isDisjoint(with: runtime.workspace?.allSurfaceIDs ?? []),
                  runtime.hosts.reconnect.contains(recipe.connection.rawValue) else {
                throw HerdrFailure("The authenticated host changed or the retained tabs were closed.")
            }
            guard recipe.sameBoot(identity.boot) else { throw Self.restarted }
            guard activeRequest(recipe.connection) != nil, permissions.remembered(scope) == grant else { throw CancellationError() }
            guard let old, HostProcessWatcher.alive(recipe.launcher) else { throw HerdrFailure("The original SSH launcher closed during authentication.") }
            connections[id]?.workspace = connections[recipe.connection]?.workspace
            runtime.hosts.recovered(from: recipe.connection.rawValue, request: request)
            runtime.hosts.reconnect.retain(.init(connection: id, host: recipe.host, shell: recipe.shell, scope: scope,
                accountUID: account.uid, boot: identity.boot, origin: recipe.origin, launcher: recipe.launcher, surfaces: recipe.surfaces))
            runtime.hosts.reconnect.shellStarting(id, replacing: recipe.connection)
            decision(old, .init(credential: old.credential, launch: request))
            // The launcher owns this generation even if its new shell fails to start.
            finish(recipe.connection)
            committed = true
        }
        replacement = connections[id]
        do {
            await connections[id]?.launchTask?.value
            if let error = connections[id]?.launchFailure { throw error }
            try Task.checkCancellation()
            guard committed, let state = connections[id], state.granted == grant,
                  state.host != nil, let greeting = state.greeting,
                  recipe.isLogin(machine: greeting.host, uid: greeting.uid),
                  permissions.remembered(scope) == grant else {
                throw SSHRecoveryIncomplete("The replacement SSH shell did not start. Retry to reconnect.")
            }
            guard recipe.sameBoot(greeting.boot) else { throw Self.restarted }
            // Authentication does not make retained renderers writable: their original
            // spaces must be published and rebound by the replacement helper first.
            if !spaces.isEmpty { runtime.hosts.reconnect.step(recipe.host, "restoring spaces") }
            try await rebound(spaces, on: id, host: recipe.host)
            diagnostic("SSH reconnect ready: connection=\(id), restored=\(spaces)")
            runtime.hosts.reconnect.forget(id)
        } catch {
            if committed {
                disconnect(generations: [id.rawValue])
                let failure = HerdrFailure("The replacement SSH shell did not start. " + error.localizedDescription)
                runtime.hosts.reconnect.shellFailed(id, error: failure)
            }
            // The login worked; a slow link that did not finish a later step in time is tried again (`SSHReconnectController`).
            if automatic, SSHAutomaticFailure.transient(error) { throw SSHAutomaticFailure.interrupted(error.localizedDescription) }
            throw error
        }
    }

    /// The configuration check a reconnect makes before anything logs in: the connection's `ssh -G` must still be the
    /// approved one (`scope`), and the reconnect's own login (`-f -N`,
    /// as `SSHReconnectLogin` runs it: `automatic`, silently) must resolve to that same connection (`SSHResolvedConnection`):
    /// `Match sessiontype none` or a Match on the command can send a master without a session elsewhere. Neither connects.
    /// Returns the configuration (it decides the master's keepalive) and its scope.
    nonisolated static func verifyReconnect(_ shell: SSHShell, scope expected: SSHIntegrationScope?, automatic: Bool) async throws
        -> (configuration: String, scope: SSHIntegrationScope) {
        let invocation = SSHInvocation(options: shell.options, destination: shell.destination, command: nil, forcedTTY: false)
        let directory = await shell.workingDirectory
        let configuration = await Task.detached {
            SSHLauncherCommand.resolvedConfiguration(invocation, executable: shell.executable, directory: directory)
        }.value
        guard let configuration, let scope = SSHIntegrationScope(executable: shell.executable, destination: shell.destination, configuration: configuration), scope == expected else {
            throw HerdrFailure("The SSH account or configuration changed. Open a new connection for the changed identity.")
        }
        // The control path takes no part in resolving (it is no Match criterion); the real one is not made yet.
        let probe = SSHMaster(executable: shell.executable, controlPath: "none", destination: shell.destination)
        let login = automatic ? SSHReconnectLogin.silentArguments(shell: shell, master: probe, configuration: configuration)
            : SSHReconnectLogin.interactiveArguments(shell: shell, master: probe, configuration: configuration)
        let actual = await Task.detached {
            SSHLauncherCommand.resolvedConfiguration(arguments: ["-G", "-o", "ClearAllForwardings=no"] + login,
                                                     executable: shell.executable, directory: directory)
        }.value
        guard let actual else { throw HerdrFailure("The SSH configuration could not be read for the reconnect. Open a new connection.") }
        let differences = SSHResolvedConnection.differences(approved: configuration, actual: actual,
            ignoring: automatic ? SSHResolvedConnection.silentReconnect : SSHResolvedConnection.reconnect)
        guard differences.isEmpty else {
            let reason = SSHResolvedConnection.reason(differences)
            throw HerdrFailure("Dispatch cannot reconnect this connection: " + reason + ". Open a new connection.")
        }
        return (configuration, scope)
    }

    /// Until `spaces` are published and rebound on connection `id`'s helper (019's latency-scaled bound), or why not.
    private func rebound(_ spaces: Set<UUID>, on id: SSHConnectionID, host: HostID) async throws {
        let runtime = TerminalRuntime.shared
        let deadline = ContinuousClock.now.advanced(by: SSHLinkTimeout.restore(for: host))
        for _ in 0... {
            try Task.checkCancellation()
            let helper = runtime.helpers[.remote(id)]
            let restored = Set(runtime.workspace?.spaces.filter { space in
                space.remote == id && space.backend.flatMap { helper?.multiplexer(of: $0) } != nil
                    && helper?.isRestoring(space.id) == false
            }.map(\.id) ?? [])
            if spaces.isSubset(of: restored) { return }
            if let failure = helper?.failure { throw HerdrFailure(failure) }
            guard ContinuousClock.now < deadline else {
                throw SSHRecoveryIncomplete("The SSH shell reconnected, but its retained terminal spaces did not restore.")
            }
            try await Task.sleep(for: .milliseconds(20))
        }
    }

    func hasConnections(in generations: Set<UUID>) -> Bool {
        requests.keys.contains { generations.contains($0.rawValue) && !TerminalRuntime.shared.hosts.reconnect.contains($0.rawValue) }
    }

    var hasActiveConnections: Bool {
        requests.keys.contains { !TerminalRuntime.shared.hosts.reconnect.contains($0.rawValue) }
    }

    var originSurfaces: Set<UUID> { Set(requests.values.map(\.tabID)) }

    /// Whether `id` ends by the user's Disconnect (not a lost transport or a replacement).
    func disconnectedOnPurpose(_ id: SSHConnectionID) -> Bool { connections[id]?.intentionalDisconnect == true }

    func disconnect(generations: Set<UUID>) {
        for id in Array(requests.keys) where generations.contains(id.rawValue) {
            connections[id]?.intentionalDisconnect = true
            TerminalRuntime.shared.helpers[.remote(id)]?.cancelRestores()
            connections[id]?.launchTask?.cancel()
            retain(id)
            helperDisconnected(id, recoverable: true)
            // A typed host's route closed in helperDisconnected, which ends its master (finish).
            if let request = activeRequest(id), own(request) {
                let pending = connections[id]?.cleanupTask
                connections[id]?.cleanupTask = Task {
                    await pending?.value
                    await request.master?.exit().value
                }
            }
        }
    }
    @discardableResult
    func reset(pending: [SSHLaunchRequest] = []) -> Task<Void, Never> {
        // Release launchers waiting for recovery back to their local shell.
        for request in requests.values {
            decision(request, .init(credential: request.credential, exitStatus: 130))
        }
        // A ready mailbox request can race with reset before bootstrap owns it.
        // The connecting announcement carries the same private path/credential.
        let unowned = pending.filter { connections[$0.connectionID] == nil }
        for request in unowned { decision(request, .init(credential: request.credential, exitStatus: 130)) }
        let cleanup = stop()
        scopeHosts.removeAll(); terminalScopes.removeAll()
        permissions.resetAll()
        operations += 1
        let pending = Task {
            defer { leave() }
            for request in unowned {
                await request.finish()
            }
        }
        return Task {
            await pending.value
            await cleanup.value
        }
    }

    func resetHost(_ host: HostID, generations: Set<UUID>, surfaces: Set<UUID>, pending: [SSHLaunchRequest]) {
        let entries = integrationEntries(for: host)
        let unowned = pending.filter { connections[$0.connectionID] == nil }
        for id in Array(requests.keys) where generations.contains(id.rawValue) {
            if let request = activeRequest(id) { decision(request, .init(credential: request.credential, exitStatus: 130)) }
            finish(id)
        }
        for request in unowned {
            decision(request, .init(credential: request.credential, exitStatus: 130))
            operations += 1
            Task {
                defer { leave() }
                await request.finish()
            }
        }
        for entry in entries { permissions.reset(entry.scope) }
        scopeHosts[host] = nil
        for surface in surfaces { terminalScopes[surface] = nil }
    }

    /// The permission changes already started, optionally only for these scopes.
    func reductions(for scopes: Set<SSHIntegrationScope>? = nil) -> [Task<Void, Never>] {
        connections.values.filter { state in
            guard let scopes else { return true }
            return state.request.integrationScope.map { scopes.contains($0) } ?? false
        }.compactMap(\.reduction)
    }

    @discardableResult
    func stop() -> Task<Void, Never> {
        if let shutdown { return shutdown }
        stopping = true
        logins.removeAll()
        let prompts = permissions.cancelChoices()
        for task in workers.values { task.cancel() }
        let chosen = Array(choices.values)
        let launched = connections.values.compactMap(\.launchTask)
        let reductions = reductions()
        for task in launched { task.cancel() }
        let task = Task {
            await prompts.value
            for task in chosen { await task.value }
            for task in launched { await task.value }
            for task in reductions { await task.value }
            while operations != 0 { await withCheckedContinuation { operationWaiters.append($0) } }
            for id in Array(requests.keys) { finish(id) }
            for state in connections.values { state.intentionalDisconnect = false }
            hostTints.removeAll()
            // Quitting: which logins asked consent is this run's knowledge, as after a relaunch (`integrationEntries`).
            scopeHosts.removeAll(); terminalScopes.removeAll()
            // Include cleanup started by an earlier close as well as this stop.
            let pending = connections.values.compactMap(\.cleanupTask)
            for cleanup in pending { await cleanup.value }
            while operations != 0 { await withCheckedContinuation { operationWaiters.append($0) } }
            shutdown = nil
        }
        shutdown = task
        return task
    }
}
