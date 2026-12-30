import DispatchCore
import AppKit
import Network
import Observation

/// A prompt ssh asks a host's login (relayed by the helper's askpass), answered in the reconnect strip.
struct SSHAskpassRequest: Sendable, Equatable {
    let id: UUID
    /// ssh's prompt, as it gives it (`dev@host's password:`, a key's passphrase, a host key question).
    let prompt: String
    /// `SSH_ASKPASS_PROMPT`: `confirm` (yes or no), `none` (a notice, as a security key's touch); nil asks for text.
    var hint: String? = nil

    enum Kind: Sendable, Equatable { case secret, confirm, notice }
    /// A question OpenSSH asks as text but answers yes or no (an unknown host key's `(yes/no/[fingerprint])`) is a
    /// confirmation too: its answer is the word.
    var kind: Kind {
        switch hint {
        case "confirm": .confirm
        case "none": .notice
        default: prompt.lowercased().contains("(yes/no") ? .confirm : .secret
        }
    }
}

/// Why an automatic reconnect stopped short. An unreachable host, and a login whose later steps did not finish in time
/// (`interrupted`: a slow link), are tried again by themselves; a refusal (a password or passphrase, a changed host key,
/// a closed login tab) waits for Reconnect.
enum SSHAutomaticFailure: LocalizedError {
    case unreachable(String)
    case refused(String)
    case interrupted(String)
    var errorDescription: String? {
        switch self { case .unreachable(let message), .refused(let message), .interrupted(let message): message }
    }

    /// Whether automatic reconnect tries again after an attempt failed with `error`.
    static func retries(after error: Error) -> Bool {
        switch error as? SSHAutomaticFailure {
        case .unreachable?, .interrupted?: true
        case .refused?, nil: false
        }
    }

    /// Whether a recovery step after the login failed in a way another attempt may pass: a step or the whole setup ran
    /// out of time, or the replacement shell or its spaces not ready in time (`SSHRecoveryIncomplete`). Never a
    /// cancellation, a permanent setup failure, a changed host, grant or launcher. The helper's setup says its upload
    /// stalled (25 s, helper/bin/src/bootstrap.rs UPLOAD_STALL) or its answer timed out in these words, after its own retry.
    static func transient(_ error: Error) -> Bool {
        if error is CancellationError { return false }
        if error is SSHRecoveryIncomplete { return true }
        if let failure = error as? SSHSetupFailure { return failure.reason == SSHSetupFailure.timedOut }
        if let failure = error as? ShownFailure {
            return [SSHTimeout.message, SSHCommand.timedOut, SSHCommand.stalled(25)].contains(failure.message)
        }
        return false
    }
}

/// A replacement shell, or the spaces it restores, not ready in time: on a slow link another attempt may pass.
struct SSHRecoveryIncomplete: LocalizedError {
    let message: String
    init(_ message: String) { self.message = message }
    var errorDescription: String? { message }
}

/// One retained connection owns its consumers, even when another login to the
/// same physical host is healthy. Recipes never retain a master or credential.
@MainActor @Observable
final class SSHReconnectController {
    struct Recipe {
        let connection: SSHConnectionID
        let host: HostID
        let shell: SSHShell
        let scope: HostIntegrationScope?
        var accountUID: UInt32? = nil
        var boot: String? = nil
        let origin: UUID
        var launcher: AgentProcess?
        var surfaces: Set<UUID>
        var restored = false
        var backends: [HelperWorkspace.Detached] = []

        /// Whether a helper's report is this recipe's login. A connection saved without its account, when a host was a
        /// machine, can only be held to the machine.
        func isLogin(machine: String, uid: UInt32) -> Bool {
            guard let accountUID else { return host == .authenticated(machine, uid: uid) || host == .authenticated(machine) }
            return accountUID == uid && host == .authenticated(machine, uid: uid)
        }

        /// Whether a helper's boot ID is the one this connection was made in (docs/security.md, Reconnect): a host
        /// that restarted since has none of the sessions a reconnect reattaches. A recipe saved without one passes.
        func sameBoot(_ boot: String?) -> Bool {
            guard let saved = self.boot, !saved.isEmpty else { return true }
            return boot == saved
        }

        /// The host a restore reached is this recipe's: its login (machine and account) and its boot, refused with
        /// a reconnect's words otherwise.
        func verify(machine: String, uid: UInt32, boot: String?) throws {
            guard isLogin(machine: machine, uid: uid) else { throw ShownFailure("The authenticated host or account changed. Open a new connection.") }
            guard sameBoot(boot) else { throw ShownFailure("The host restarted since this connection was made. Open a new connection.") }
        }
    }
    struct State: Equatable {
        var reconnecting = false
        var error: String?
        var attempted = false
        var connected = false
        var disconnectedAt: Date?
        var attempts = 0
        /// When automatic reconnect tries this connection again.
        var retryAt: Date?
        /// The tab's terminal no longer exists on its server (closed there while the app was away): the reconnect
        /// kept the tab, read-only, with what it showed (`TerminalTab.gone`).
        var gone = false
        /// What the attempt is doing now, for the strip (checking the configuration, logging in, restoring spaces).
        var step: String?
    }
    /// A prompt ssh asks a host's login through the helper's askpass, answered in the strip.
    struct Prompt: Equatable {
        let request: SSHAskpassRequest
        /// The same question again after an answer: ssh refused it (a wrong password).
        var retry = false
        var kind: SSHAskpassRequest.Kind { request.kind }
        var text: String { request.prompt }
    }
    /// One line of a host's reconnect log: a step of the attempt (with its time), ssh's own output, or a problem.
    struct LogLine: Equatable, Identifiable {
        enum Kind: Equatable { case step, output, prompt, problem }
        let id: Int
        let time: Date?
        let text: String
        let kind: Kind
    }
    /// What ssh asks each host's login now.
    private(set) var prompts: [HostID: Prompt] = [:]
    /// Where the answer to a question the helper relayed goes (`ask(_:prompt:hint:)`), by its request.
    @ObservationIgnored private var replies: [UUID: (String?) -> Void] = [:]
    /// Each host's reconnect log, newest last (at most `logLimit` lines), kept until its connections recover.
    private(set) var logs: [HostID: [LogLine]] = [:]
    static let logLimit = 400
    /// Surfaces whose strip shows its host's log.
    var logShown: Set<UUID> = []
    /// Where each host's current attempt was asked from: its prompt takes the keyboard there.
    private(set) var sources: [HostID: UUID] = [:]
    /// The prompt last answered for a host, to tell ssh asking it again.
    @ObservationIgnored private var answered: [HostID: String] = [:]
    @ObservationIgnored private var logCount = 0
    private(set) var states: [SSHConnectionID: State] = [:]
    private(set) var completed: [UUID: UUID] = [:]
    @ObservationIgnored private(set) var recipes: [SSHConnectionID: Recipe] = [:]
    @ObservationIgnored private var replacements: [SSHConnectionID: SSHConnectionID] = [:]
    @ObservationIgnored private weak var runtime: TerminalRuntime?
    @ObservationIgnored private var operations: [HostID: Task<Void, Never>] = [:]
    @ObservationIgnored private var epochs: [HostID: UUID] = [:]
    @ObservationIgnored private var loginBusy = false
    @ObservationIgnored private var launchingShells: [UUID: Recipe] = [:]
    /// Restored output a launching shell replays, kept until it logs in so a retry shows it again.
    @ObservationIgnored private var launchingHistory: [UUID: String] = [:]
    // Injectable attempt boundary exercises coalescing and late completion.
    @ObservationIgnored var attempt: (@MainActor (Recipe) async throws -> Void)?
    /// Settings' automatic reconnect. Turning it off cancels pending retries; on resumes them.
    @ObservationIgnored var automatic = false {
        didSet {
            guard automatic != oldValue else { return }
            if automatic {
                watch()
                for host in Set(recipes.values.filter { losses.contains($0.connection) }.map(\.host)) { schedule(host, after: .seconds(1)) }
            } else {
                unwatch()
                for host in Array(retries.keys) { retries.removeValue(forKey: host)?.cancel() }
                for id in Array(states.keys) where states[id]?.retryAt != nil { states[id]?.retryAt = nil }
            }
        }
    }
    /// Connections lost while Dispatch ran, not explicitly disconnected or restored at launch:
    /// the only ones reconnected automatically, until you reconnect, cancel or close them yourself.
    @ObservationIgnored private var losses: Set<SSHConnectionID> = []
    @ObservationIgnored private var retries: [HostID: Task<Void, Never>] = [:]
    /// Unreachable attempts, or drops soon after the last, in a row: they space retries out.
    @ObservationIgnored private var failures: [HostID: Int] = [:]
    @ObservationIgnored private var dropped: [HostID: Date] = [:]
    @ObservationIgnored private var network: NWPathMonitor?
    /// Whether the network monitor reported the path it started on: that first report is no change.
    @ObservationIgnored private var reported = false
    @ObservationIgnored private var wake: (any NSObjectProtocol)?

    init(runtime: TerminalRuntime) { self.runtime = runtime }
    func state(for surface: UUID) -> State? {
        guard launchingShells[surface] == nil, let context = runtime?.workspace?.hosts.terminals[surface] else { return nil }
        let generation = SSHConnectionID(context.generation)
        let id = recipes[generation] == nil ? replacements[generation] ?? generation : generation
        guard let recipe = recipes[id], recipe.host == context.host, recipe.surfaces.contains(surface) else { return nil }
        return states[id]
    }
    func presentationState(for surface: UUID) -> State? {
        if let state = state(for: surface) { return state }
        if runtime?.workspace?.isGone(surface) == true { return State(gone: true) }
        // A restored shell logging in again in its own tab: the strip carries what its ssh asks.
        if launchingShells[surface] != nil { return State(reconnecting: true, attempted: true, step: "logging in") }
        return completed[surface] == nil ? nil : State(connected: true)
    }
    /// The tab shows the reconnect bar (`SSHReconnectOverlay`): its own state, gone, logging in again or just
    /// connected, or another host's login asking here. What else would say the connection is down (chat's status line)
    /// waits while it does.
    func showsBar(for surface: UUID) -> Bool {
        presentationState(for: surface) != nil || orphan(for: surface) != nil
    }
    func retain(_ recipe: Recipe) {
        for surface in recipe.surfaces { completed[surface] = nil }
        recipes[recipe.connection] = recipe
        if states[recipe.connection] == nil {
            states[recipe.connection] = State(disconnectedAt: Date())
            log(recipe.host, recipe.restored ? "saved connection, offline until you reconnect" : "disconnected", kind: .step)
        }
        for surface in recipe.surfaces { runtime?.views[surface]?.updateFocus() }
    }
    /// `recipe` as it was before an attempt that failed, with its bar as the attempt (or one asked since) has it.
    func retain(_ recipe: Recipe, state: State?) {
        if let state { states[recipe.connection] = state }
        retain(recipe)
    }
    func launchingRestoredShell(_ surface: UUID, recipe: Recipe) {
        launchingShells[surface] = .init(connection: SSHConnectionID(), host: recipe.host, shell: recipe.shell,
            scope: recipe.scope, origin: surface, surfaces: [surface], restored: true)
        launchingHistory[surface] = runtime?.restoredHistory[surface]
    }
    /// A restored tab's shell logging in again (`launchingRestoredShell`): its ssh asks through the strip.
    func launchingRestored(_ surface: UUID) -> Bool { launchingShells[surface] != nil }
    func shellAuthenticated(_ surface: UUID) { launchingShells[surface] = nil; launchingHistory[surface] = nil }
    func restoredShellExited(_ surface: UUID) -> Bool {
        guard let recipe = launchingShells.removeValue(forKey: surface), let runtime,
              runtime.workspace?.allSurfaceIDs.contains(surface) == true else { return false }
        let history = launchingHistory.removeValue(forKey: surface)
        runtime.close([surface])
        if let history { runtime.restoredHistory[surface] = history }
        runtime.hosts.restore(recipe)
        states[recipe.connection]?.error = "SSH did not connect. Retry to log in again."
        states[recipe.connection]?.attempted = true
        runtime.workspace?.focusRequest = System.uuid()
        return true
    }
    func awaitingRestore(_ surface: UUID) -> Bool {
        launchingShells[surface] == nil && recipes.values.contains {
            $0.restored && $0.surfaces.contains(surface)
                && (surface != $0.origin || runtime?.workspace?.hosts.terminals[surface]?.generation == $0.connection.rawValue)
        }
    }
    func contains(_ generation: UUID) -> Bool { recipes[SSHConnectionID(generation)] != nil }
    func shellStarting(_ id: SSHConnectionID, replacing previous: SSHConnectionID) {
        replacements[id] = previous
        guard states[id] != nil else { return }
        if let previous = states[previous] { states[id] = previous }
        states[id]?.reconnecting = true
        states[id]?.attempted = true
    }
    func shellFailed(_ id: SSHConnectionID, error: Error) {
        guard states[id] != nil else { return }
        states[id]?.reconnecting = false
        states[id]?.error = error is CancellationError ? nil : error.localizedDescription
    }
    /// An automatic attempt never prompts and covers only lost connections; your own takes over from it.
    func reconnect(hostID: HostID, sourceSurfaceID: UUID, scope: HostIntegrationScope? = nil, automatic: Bool = false) {
        guard operations[hostID] == nil,
              runtime?.workspace?.hosts.terminals[sourceSurfaceID]?.host == hostID else { return }
        var ids = recipes.values.filter { $0.host == hostID && (scope == nil || $0.scope == scope) }.map(\.connection)
        if automatic { ids = ids.filter(losses.contains) } else { stopRetrying(hostID) }
        guard !ids.isEmpty else { return }
        if !automatic { sources[hostID] = sourceSurfaceID }
        log(hostID, automatic ? "reconnecting automatically" : "reconnecting", kind: .step)
        let epoch = System.uuid(); epochs[hostID] = epoch
        for id in ids {
            var state = states[id] ?? State(disconnectedAt: Date())
            state.reconnecting = true; state.attempted = true; state.attempts += 1; state.retryAt = nil
            states[id] = state
        }
        operations[hostID] = Task { [weak self] in
            guard let self else { return }
            var unreachable = false
            defer {
                if epochs[hostID] == epoch { operations[hostID] = nil; epochs[hostID] = nil; endLogin(hostID) }
                // Every connection of the host recovered: its log has nothing left to explain.
                if !recipes.values.contains(where: { $0.host == hostID }) { clearLog(hostID) }
            }
            // Serialize login sheets across hosts, as well as within one host.
            while loginBusy {
                do { try await Task.sleep(for: .milliseconds(50)) } catch { return }
            }
            guard !Task.isCancelled else { return }
            loginBusy = true
            defer { loginBusy = false }
            for id in ids {
                guard !Task.isCancelled, epochs[hostID] == epoch, let recipe = recipes[id],
                      !recipe.surfaces.isDisjoint(with: runtime?.workspace?.allSurfaceIDs ?? []) else { continue }
                runtime?.workspace?.hostMoveMotion.connecting.formUnion(recipe.surfaces)
                defer { runtime?.workspace?.hostMoveMotion.connecting.subtract(recipe.surfaces) }
                do {
                    if let attempt { try await attempt(recipe) }
                    else { try await runtime?.ssh.recover(recipe, automatic: automatic) }
                    guard !Task.isCancelled, epochs[hostID] == epoch,
                          !recipe.surfaces.isDisjoint(with: runtime?.workspace?.allSurfaceIDs ?? []),
                          recipes[id] != nil || recipe.surfaces.contains(where: {
                              guard let context = runtime?.workspace?.hosts.terminals[$0] else { return false }
                              return context.generation != id.rawValue && context.state == .connected
                          }) else { continue }
                    recipes[id] = nil; states[id] = nil; losses.remove(id)
                    let token = System.uuid()
                    for surface in recipe.surfaces {
                        completed[surface] = token
                        runtime?.views[surface]?.updateFocus()
                    }
                    Task { [weak self] in
                        try? await Task.sleep(for: .milliseconds(600))
                        guard let self else { return }
                        for surface in recipe.surfaces where self.completed[surface] == token { self.completed[surface] = nil }
                    }
                } catch {
                    guard epochs[hostID] == epoch else { continue }
                    let retry = automatic && SSHAutomaticFailure.retries(after: error)
                    guard recipes[id] != nil else {
                        // The replacement had started (its login worked) and then failed: it is the lost connection now.
                        let successors = replacements.filter { $0.value == id && recipes[$0.key] != nil }.map(\.key)
                        losses.remove(id)
                        if retry, !successors.isEmpty { losses.formUnion(successors); unreachable = true }
                        continue
                    }
                    var state = states[id] ?? State()
                    state.reconnecting = false; state.step = nil
                    state.error = error is CancellationError ? nil : error.localizedDescription
                    log(hostID, error is CancellationError ? "cancelled" : error.localizedDescription, kind: error is CancellationError ? .step : .problem)
                    states[id] = state
                    if retry { unreachable = true } else { losses.remove(id) }
                }
                runtime?.workspace?.hostMoveMotion.connecting.subtract(recipe.surfaces)
            }
            guard automatic, unreachable, epochs[hostID] == epoch else { return }
            schedule(hostID, after: backoff(hostID))
        }
    }
    /// A transport loss (not an explicit disconnect): with automatic reconnect on, its host logs back in by itself.
    /// A loss during an attempt belongs to that attempt; one soon after the last backs off.
    func lost(_ id: SSHConnectionID) {
        guard let host = recipes[id]?.host, operations[host] == nil, losses.insert(id).inserted, retries[host] == nil else { return }
        let recent = dropped[host].map { Date().timeIntervalSince($0) < 60 } == true
        dropped[host] = Date()
        if recent { schedule(host, after: backoff(host)) }
        else { failures[host] = nil; schedule(host, after: .seconds(1)) }
    }
    /// `ReconnectBackoff.hostReconnect` (2, 4, 8… seconds apart, at most a minute); waking or a network change tries sooner.
    private func backoff(_ host: HostID) -> Duration {
        let count = (failures[host] ?? 0) + 1
        failures[host] = count
        return ReconnectBackoff.hostReconnect.delay(attempt: count)
    }
    /// The Mac woke or its network changed: pending retries run now rather than after their backoff.
    func retryNow() {
        for host in Array(retries.keys) {
            failures[host] = nil
            schedule(host, after: .zero)
        }
    }
    private func schedule(_ host: HostID, after delay: Duration) {
        retries.removeValue(forKey: host)?.cancel()
        let ids = recipes.values.filter { $0.host == host && losses.contains($0.connection) }.map(\.connection)
        guard automatic, !ids.isEmpty else { return }
        let at = Date().addingTimeInterval(TimeInterval(delay.components.seconds))
        for id in ids { states[id]?.retryAt = at }
        retries[host] = Task { [weak self] in
            do { try await System.sleep(for: delay, "retry") } catch { return }
            guard let self, automatic else { return }
            retries[host] = nil
            // A login sheet or earlier attempt still running settles first; yours ends the retries.
            guard operations[host] == nil else { return schedule(host, after: .seconds(1)) }
            let surface = recipes.values.filter { $0.host == host && losses.contains($0.connection) }.flatMap(\.surfaces)
                .first { runtime?.workspace?.hosts.terminals[$0]?.host == host }
            if let surface { reconnect(hostID: host, sourceSurfaceID: surface, automatic: true) }
        }
    }
    private func stopRetrying(_ host: HostID) {
        retries.removeValue(forKey: host)?.cancel()
        failures[host] = nil
        for recipe in recipes.values where recipe.host == host {
            losses.remove(recipe.connection)
            if states[recipe.connection]?.retryAt != nil { states[recipe.connection]?.retryAt = nil }
        }
    }
    private func watch() {
        let network = NWPathMonitor()
        reported = false
        network.pathUpdateHandler = { [weak self] path in
            let satisfied = path.status == .satisfied
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    guard let self else { return }
                    if satisfied, self.reported { self.retryNow() }
                    self.reported = true
                }
            }
        }
        network.start(queue: .global(qos: .utility))
        self.network = network
        wake = NSWorkspace.shared.notificationCenter.addObserver(forName: NSWorkspace.didWakeNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.retryNow() }
        }
    }
    private func unwatch() {
        network?.cancel(); network = nil
        if let wake { NSWorkspace.shared.notificationCenter.removeObserver(wake) }
        wake = nil
    }
    func cancel(hostID: HostID) {
        stopRetrying(hostID)
        epochs[hostID] = nil
        if operations.removeValue(forKey: hostID).map({ $0.cancel() }) != nil { log(hostID, "cancelled", kind: .step) }
        endLogin(hostID)
        for recipe in recipes.values where recipe.host == hostID {
            var state = states[recipe.connection] ?? State()
            state.reconnecting = false; state.attempted = true; state.error = nil; state.step = nil
            states[recipe.connection] = state
            runtime?.workspace?.hostMoveMotion.connecting.subtract(recipe.surfaces)
        }
    }
    func close(_ surface: UUID) {
        launchingShells[surface] = nil; launchingHistory[surface] = nil
        completed[surface] = nil
        let affectedHosts = Set(recipes.values.filter { $0.surfaces.contains(surface) }.map(\.host))
        for id in Array(recipes.keys) {
            recipes[id]?.surfaces.remove(surface)
            if recipes[id]?.origin == surface { recipes[id]?.launcher = nil }
            if recipes[id]?.surfaces.isEmpty == true { recipes[id] = nil; states[id] = nil }
        }
        replacements = replacements.filter { recipes[$0.key] != nil || recipes[$0.value] != nil }
        losses.formIntersection(recipes.keys)
        for host in affectedHosts where !recipes.values.contains(where: { $0.host == host }) { cancel(hostID: host) }
    }
    func forget(_ id: SSHConnectionID) {
        let surfaces = recipes.removeValue(forKey: id)?.surfaces ?? []
        states[id] = nil; losses.remove(id)
        replacements = replacements.filter { $0.key != id && $0.value != id }
        guard !surfaces.isEmpty else { return }
        runtime?.workspace?.updateLayout { next in
            @MainActor func ready(_ arrangement: inout PaneArrangement) {
                for pane in arrangement.panes.indices {
                    for tab in arrangement.panes[pane].tabs.indices {
                        let value = arrangement.panes[pane].tabs[tab]
                        if surfaces.contains(value.id), value.terminal != nil, !awaitingRestore(value.id) {
                            arrangement.panes[pane].tabs[tab].isConnecting = false
                        }
                    }
                }
            }
            for space in next.spaces.indices {
                if next.spaces[space].containers.isEmpty { ready(&next.spaces[space].arrangement) }
                else { for container in next.spaces[space].containers.indices { ready(&next.spaces[space].containers[container].arrangement) } }
            }
        }
    }
    func stop() {
        for host in Array(operations.keys) { cancel(hostID: host) }
        automatic = false
        losses.removeAll(); failures.removeAll(); dropped.removeAll()
        recipes.removeAll(); replacements.removeAll(); states.removeAll(); completed.removeAll(); launchingShells.removeAll(); launchingHistory.removeAll()
        logs.removeAll(); logShown.removeAll(); sources.removeAll(); answered.removeAll()
    }

    // MARK: Login: prompts and log

    /// A question the helper relays for `host`'s Reconnect (the ssh of its authentication terminal asks through the
    /// helper's askpass: ssh.keyboard_interactive), in the strip; nil: refused, cancelled, or the login ended.
    func ask(_ host: HostID, prompt: String, hint: String?) async -> String? {
        let request = SSHAskpassRequest(id: System.uuid(), prompt: prompt, hint: hint)
        return await withTaskCancellationHandler {
            await withCheckedContinuation { (done: CheckedContinuation<String?, Never>) in
                replies[request.id] = { done.resume(returning: $0) }
                show(request, host: host)
            }
        } onCancel: {
            Task { @MainActor [weak self] in
                guard let self else { return }
                if prompts[host]?.request.id == request.id { prompts[host] = nil }
                replies.removeValue(forKey: request.id)?(nil)
            }
        }
    }

    /// The answer to `request`: to the helper that relayed it.
    private func reply(_ request: SSHAskpassRequest, _ answer: String?) {
        replies.removeValue(forKey: request.id)?(answer)
    }

    private func show(_ request: SSHAskpassRequest, host: HostID) {
        if let previous = prompts[host], previous.request.id != request.id { reply(previous.request, nil) }
        // ssh asking again after an answer: the same question (a password), or a key's own retry wording.
        let retry = request.kind == .secret && answered[host] != nil
            && (answered[host] == request.prompt || request.prompt.lowercased().hasPrefix("bad passphrase"))
        prompts[host] = Prompt(request: request, retry: retry)
        log(host, request.prompt, kind: .prompt)
    }

    /// The strip's answer to `host`'s prompt; nil refuses it (No to a confirmation that takes no word).
    func answer(_ host: HostID, _ value: String?) {
        guard let prompt = prompts.removeValue(forKey: host) else { return }
        reply(prompt.request, value)
        answered[host] = value == nil ? nil : prompt.text
    }

    /// Yes or No to a confirmation: the word for a question ssh reads as text (a host key's), nothing for No to one it
    /// asks as a permission (`SSH_ASKPASS_PROMPT=confirm`, which reads any answer but yes as no).
    func confirm(_ host: HostID, _ yes: Bool) {
        guard let prompt = prompts[host] else { return }
        answer(host, yes ? "yes" : prompt.request.hint == "confirm" ? nil : "no")
    }

    /// Shows or hides the log under `surface`'s strip.
    func toggleLog(_ surface: UUID) {
        if logShown.remove(surface) == nil { logShown.insert(surface) }
    }

    /// What the attempt does now: on the strip of each of the host's connections, and in its log.
    func step(_ host: HostID, _ text: String) {
        for id in states.keys where recipes[id]?.host == host && states[id]?.reconnecting == true { states[id]?.step = text }
        log(host, text, kind: .step)
    }

    func log(_ host: HostID, _ text: String, kind: LogLine.Kind) {
        let text = String(text.prefix(4096))
        guard kind != .output || !text.trimmingCharacters(in: .whitespaces).isEmpty else { return }
        logCount += 1
        var lines = logs[host] ?? []
        lines.append(LogLine(id: logCount, time: kind == .output ? nil : Date(), text: text, kind: kind))
        if lines.count > Self.logLimit { lines.removeFirst(lines.count - Self.logLimit) }
        logs[host] = lines
    }

    private func clearLog(_ host: HostID) {
        logs[host] = nil; answered[host] = nil
        let surfaces = runtime?.workspace?.hosts.terminals.filter { $0.value.host == host }.map(\.key) ?? []
        logShown.subtract(surfaces)
    }

    /// A host with a login asking while no tab of it is open (its spaces restored from the Detached list): the active
    /// tab's strip carries the prompt, named for that host.
    func orphan(for surface: UUID) -> HostID? {
        guard let workspace = runtime?.workspace, workspace.activeSurfaceID == surface else { return nil }
        let open = workspace.allSurfaceIDs
        return prompts.keys.sorted { $0.rawValue < $1.rawValue }.first { host in
            !workspace.hosts.terminals.contains { $0.value.host == host && open.contains($0.key) }
        }
    }

    /// An attempt ended: a prompt still open is refused (its ssh has gone or goes now).
    private func endLogin(_ host: HostID) {
        if let prompt = prompts.removeValue(forKey: host) { reply(prompt.request, nil) }
        sources[host] = nil
        answered[host] = nil
    }
}
