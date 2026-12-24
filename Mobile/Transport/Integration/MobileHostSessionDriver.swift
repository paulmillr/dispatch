import DispatchCore
import DispatchWire
import Foundation
import Synchronization

/// The hosts part opens the route (ssh.open over the helper's in-process ssh); the app answers what the login asks.
struct MobileHostSessionDriver: HostSessionDriver {
    private final class ReceivedFlag: Sendable { let value = Atomic(false) }
    var pushesChatList: Bool { true }
    var open: @Sendable (HostRecord, HostSessionContext) async throws -> AppHelper.Host = MobileHostSessionDriver.login
    /// The host's stored key material goes to the shared helper, which owns parsing, hardware access and signing.
    /// Trust, password and keyboard-interactive questions keep the existing Hosts sheets.
    static func login(_ host: HostRecord, context: HostSessionContext) async throws -> AppHelper.Host {
        guard case .key = host.auth else {
            return try await open(host, context: context, credential: .password(.init()))
        }
        let read: KeyMaterial?
        do { read = try await context.key() }
        catch { throw HostRefusal(error.localizedDescription) }
        guard let material = read else { throw HostRefusal(KeyCache.missing) }

        let source: SecretBytes
        switch material {
        case .ed25519(let seed): source = seed
        case .secureEnclaveP256(let reference, _): source = reference
        case .openSSH(let stored, _, _): source = stored
        }
        var bytes = source.withUnsafeBytes { Array($0) }
        // The credential and request live inside the call below. Wipe the attempt's array after both go.
        defer {
            bytes.withUnsafeMutableBytes { buffer in
                guard let base = buffer.baseAddress, buffer.count > 0 else { return }
                _ = memset_s(base, buffer.count, 0, buffer.count)
            }
            if case .openSSH(let stored, let phrase, _) = material { stored.wipe(); phrase?.wipe() }
        }
        return try await open(host, context: context, credential: credential(material, bytes: bytes))
    }

    private static func credential(_ material: KeyMaterial, bytes: [UInt8]) -> Api.SshCredential {
        let key: Api.SshKeyMaterial
        switch material {
        case .ed25519: key = .ed25519(.init(seed: bytes))
        case .secureEnclaveP256(_, let line): key = .cryptoKitP256(.init(reference: bytes, publicKey: line))
        case .openSSH(_, let phrase, _):
            let passphrase = phrase.flatMap { $0.withUnsafeBytes { String(bytes: $0, encoding: .utf8) } }
            key = .openssh(.init(file: bytes, passphrase: passphrase))
        }
        return .material(.init(key: key))
    }

    private static func open(_ host: HostRecord, context: HostSessionContext, credential: Api.SshCredential) async throws -> AppHelper.Host {
        var credentials = [credential]
        credentials.append(.keyboardInteractive(.init()))
        let transport = Api.SshTransportSwift(port: UInt16(clamping: host.port), user: host.user, credentials: credentials)
        // The Helper switch off explicitly selects ordinary SSH; its empty grant separately authorizes no features.
        let permission = Api.PermissionDecision(capabilities: host.helper ? context.capabilities : [])
        let params = Api.SshOpenParams(destination: host.address, transport: .swift(transport), payload: AppHelper.payload, permission: permission, client: (context.client ?? System.uuid(for: "ssh.client")).uuidString, plain: !host.helper)
        return try await AppHelper.shared.open(params, login: .init(question: { command in
            do {
                switch command {
                case .ssh(.trust(let ask)):
                    let info = try await AppHelper.call(Api.Commands.SshKey.self, .init(source: .publicLine(.init(line: ask.publicKey))))
                    let offer = HostKeyOffer(host: ask.host, port: Int(ask.port), algorithm: ask.algorithm,
                                             key: Data(info.publicKey), fingerprint: info.fingerprint)
                    guard await context.verifyHostKey(offer) else { return .ok(Api.SshTrustDecision.reject(.init()).encoded()) }
                    return .ok(Api.SshTrustDecision.trust(.init()).encoded())
                case .ssh(.password):
                    let password = try await context.password()
                    return .ok(Api.SshPasswordResult(password: password).encoded())
                case .ssh(.keyboardInteractive(let ask)):
                    let challenge = HostLoginChallenge(name: ask.name, instruction: ask.instruction,
                                                       prompts: ask.prompts.map { .init(text: $0.text, echo: $0.echo) })
                    let answers = await context.keyboardInteractive(challenge)
                    return .ok(Api.SshKeyboardInteractiveResult(answers: answers).encoded())
                default: return .unsupported
                }
            } catch {
                // Face ID declined, the Keychain unreadable: the login fails with why.
                return .error(error.localizedDescription)
            }
        }))
    }

    /// Upstream's follower policy: the host's named multiplexer, then running Herdr or tmux, then the only
    /// choice available. This picks a name; lookup and opening are the typed helper's work.
    static func choose(_ value: Api.MuxBackends, override: String?, herdrRunning: Bool) -> Api.MuxMultiplexer? {
        let installed = value.multiplexers.filter { kind in
            kind.external && (kind.program != nil || kind.version != nil || value.backends.contains { $0.kind == kind.kind })
        }
        let ranked = MultiplexerChoice.ranked(installed)
        let name = override ?? (herdrRunning ? "herdr" : "tmux")
        return ranked.first { $0.name == name } ?? ranked.first
    }

    /// How long a connected link may take to answer after a network change before it counts as lost (upstream
    /// SSHHostSessionDriver.probeTimeout).
    static let probe: Duration = .seconds(3)
    /// How long `.ready` waits for the first topology (upstream SSHHostSessionDriver.firstTopology).
    static let firstTopology: Duration = .seconds(2)

    /// The host kept connected by the reconnect policy (`HostConnection`, upstream's): each connection is an ssh.open,
    /// its loss (the route's end) reconnects, a refusal ends the run. Once connected, the automatic reconnects ask the
    /// user nothing (as the Mac's BatchMode): a host that needs a keyboard-interactive answer fails them, and Connect asks
    /// again. Every connection reads the key again, respecting its current protection.
    func run(_ host: HostRecord, context: HostSessionContext) throws -> HostSessionRun {
        let (events, more) = AsyncStream<HostSessionEvent>.makeStream()
        let (open, keys, once, client) = (open, KeyCache(), ConnectedOnce(), System.uuid(for: "ssh.client"))
        let connection = HostConnection<OpenedHost> { _ in
            // Reconnects answer no keyboard-interactive round.
            let none: @Sendable (HostLoginChallenge) async -> [String]? = { @Sendable _ in nil }
            let asked = await once.value ? none : context.keyboardInteractive
            let capabilities = await context.currentCapabilities?() ?? context.capabilities
            let attempt = HostSessionContext(capabilities: capabilities, verifyHostKey: context.verifyHostKey, key: { try await keys.key(context) },
                                             password: context.password, retries: AsyncStream { $0.finish() },
                                             keyboardInteractive: asked, keyAvailable: context.keyAvailable, client: client)
            return OpenedHost(host: try await open(host, attempt))
        }
        let admitted = try AppReplay.request()
        let task = Task {
            defer { AppReplay.complete(admitted) }
            let preference = FollowPreference(host.multiplexer)
            let preferring = Task { for await value in context.preferences { preference.set(value) } }
            // retryNow (a network change, foregrounding): a waiting reconnect tries at once; a connected link that does not
            // answer within `probe` (a change of network can leave it dead until the keepalive gives up) is closed and
            // reconnects.
            let retrying = Task {
                for await _ in context.retries {
                    let state: HostLinkState = await connection.state
                    guard state == .connected, let session = await connection.session else { await connection.retryNow(); continue }
                    if await !Self.alive(session.host.route) { await session.close() }
                }
            }
            let states = await connection.states()
            await connection.start()
            var live: Task<Void, Never>?
            for await state in states {
                live?.cancel()
                await live?.value
                live = nil
                if state == .disconnected { continue }
                guard state == .connected else {
                    more.yield(.link(state))
                    if case .failed = state { break }
                    continue
                }
                guard let session = await connection.session else { continue }
                await once.set()
                live = Task { await Self.serve(session, host: host, preference: preference, events: more) }
            }
            // The live session's cleanup (its multiplexer follow's close) runs on the open connection, as on each state
            // change above: it ends before the connection does.
            live?.cancel()
            retrying.cancel()
            preferring.cancel()
            await live?.value
            await connection.cancel()
            await retrying.value
            await preferring.value
            await AppHelper.shared.retire(client: client.uuidString)
            more.finish()
        }
        more.onTermination = { _ in task.cancel() }
        return HostSessionRun(events: events, task: task)
    }

    /// One connection while it lasts: its shells for a route with no helper there (the native backend's panes; with the
    /// Helper switch on, the route says why no helper starts there: upstream's plain fallback), else the host ready and
    /// its multiplexer followed. A route that answers nothing usable is closed: the policy reconnects.
    private static func serve(_ session: OpenedHost, host: HostRecord, preference: FollowPreference, events: AsyncStream<HostSessionEvent>.Continuation) async {
        let opened = session.host
        do {
            let backends = try await Mux.backends(route: opened.route)
            try Task.checkCancellation()
            guard opened.host != nil else {
                guard let native = backends.backends.first(where: { $0.kind == .native }) else { throw HostRefusal("The host's shells are not served.") }
                events.yield(.plain(reason: host.helper ? opened.reason : nil, shells: RouteShellOpener(route: opened.route, backend: native.id)))
                return
            }
            // `.ready` waits for the followed multiplexer's first topology (upstream ReadyGate), so no row shows a
            // connected host without its spaces and a background refresh reads its agents.
            let gate = ReadyGate()
            await withTaskGroup(of: Void.self) { group in
                group.addTask {
                    await MobileMux.follow(opened.route, preference: preference, following: { events.yield(.following($0)) },
                                           topology: { if gate.offer($0) { events.yield(.topology($0)) } },
                                           none: { if gate.none() { events.yield(.noBackend) } })
                }
                let first = await gate.first(timeout: Self.firstTopology)
                guard !Task.isCancelled else { return group.cancelAll() }
                events.yield(.ready(route: opened.route, machine: opened.host, backends: backends, topology: first))
                switch gate.open() {
                case .topology(let later): events.yield(.topology(later))
                case .noBackend: events.yield(.noBackend)
                case nil: break
                }
                // The host's latency (upstream's .latency): the round trip its helper pushes (ssh.rtt), while connected.
                group.addTask {
                    for await ms in Stats.trips(route: opened.route) {
                        events.yield(.latency(ms.map { .milliseconds(Int($0)) }))
                    }
                }
                // The host's chat list, pushed on every change over the route's shared `.list` subscription. Apart from
                // the group: a host whose list cannot be followed still serves, and retries with backoff while connected.
                let pushes = Task {
                    // 1, 2, 4… seconds (at most 30) after lists that ended without one.
                    var failures = 0
                    while !Task.isCancelled {
                        let received = ReceivedFlag()
                        await MobileParts.lists(opened.route) { list in
                            received.value.store(true, ordering: .relaxed)
                            events.yield(.chatList(list))
                        }
                        guard !Task.isCancelled else { break }
                        failures = received.value.load(ordering: .relaxed) ? 1 : failures + 1
                        do { try await Task.sleep(for: ReconnectBackoff().delay(attempt: failures)) } catch { break }
                    }
                }
                defer { pushes.cancel() }
                await group.next()
                group.cancelAll()
            }
        } catch is CancellationError {} catch {
            await session.close()
        }
    }

    /// Whether the route answers (ssh.host) within `probe`.
    private static func alive(_ route: UInt64) async -> Bool {
        await withTaskGroup(of: Bool.self) { group in
            group.addTask { (try? await AppHelper.call(Api.Commands.SshHost.self, .init(), route: route)) != nil }
            group.addTask { try? await Task.sleep(for: probe); return false }
            let answered = await group.next() ?? false
            group.cancelAll()
            return answered
        }
    }
}

/// A host the helper opened, as the reconnect policy watches it: lost when its route ends (ssh.ended's why), closed
/// with ssh.close.
final class OpenedHost: ConnectionSession {
    let host: AppHelper.Host
    private let why = Mutex<AppHelper.Ending?>(nil)

    init(host: AppHelper.Host) { self.host = host }

    func closed() async {
        for await ending in host.ended { self.why.withLock { $0 = ending }; return }
    }

    func close() async { try? await AppHelper.shared.close(host) }

    var lossReason: String? { why.withLock { $0?.why } }
    var lossRefused: Bool { why.withLock { $0?.refused ?? false } }
}

/// Whether the run connected once (its reconnects are automatic: they ask the user nothing).
private actor ConnectedOnce {
    private(set) var value = false
    func set() { value = true }
}

/// Retain only the hardware reference. Software material belongs to a single login attempt.
actor KeyCache {
    private var reference: KeyMaterial?
    static var missing: String { "This host's key is no longer on this \(MobileDevice.name). Choose another in Edit." }

    func key(_ context: HostSessionContext) async throws -> KeyMaterial? {
        guard await context.keyAvailable() else {
            reference = nil
            throw HostRefusal(Self.missing)
        }
        if let reference { return reference }
        let read = try await context.key()
        if case .secureEnclaveP256? = read { reference = read }
        return read
    }
}

/// A plain host's shells: panes the app's helper makes on its route (mux.create in its native backend), ended with mux.kill.
struct RouteShellOpener: ShellOpener {
    let route: UInt64
    let backend: UInt16

    func open() async throws -> UInt16 {
        try await AppHelper.call(Api.Commands.MuxCreate.self, .init(parent: backend), route: route).pane
    }

    func close(_ pane: UInt16) async {
        _ = try? await AppHelper.call(Api.Commands.MuxKill.self, .init(node: pane), route: route)
    }
}

/// A failure only the user can fix; its text is the host's failed line.
struct HostRefusal: Error, LocalizedError, Equatable {
    let message: String
    init(_ message: String) { self.message = message }
    var errorDescription: String? { message }
}

/// Holds back topologies until `.ready` went out with the first one; afterwards the caller yields them itself. The
/// helper saying it has no backend (`none`) ends the wait early: `.ready` goes out without a topology and opening the
/// gate hands over the `.noBackend` to send after it (upstream's, for the helper's typed tree).
final class ReadyGate: Sendable {
    /// What arrived while the gate was closed and did not go out with `.ready`.
    enum Pending: Equatable, Sendable {
        case topology(Mux.Tree)
        case noBackend
    }
    private struct State {
        var open = false
        /// The wait is over (`.ready` has or will have its answer): a later arrival is pending.
        var resolved = false
        var first: Mux.Tree?
        var pending: Pending?
        var waiter: CheckedContinuation<Mux.Tree?, Never>?
    }
    private let state = Mutex(State())

    /// A topology arrived; true when the gate is open and the caller should yield it.
    func offer(_ topology: Mux.Tree) -> Bool {
        let (yield, waiter) = state.withLock { state -> (Bool, CheckedContinuation<Mux.Tree?, Never>?) in
            if state.open { return (true, nil) }
            if state.first == nil, !state.resolved {
                state.first = topology
                guard let waiter = state.waiter else { return (false, nil) }
                state.waiter = nil
                state.resolved = true
                return (false, waiter)
            }
            state.pending = .topology(topology)
            return (false, nil)
        }
        waiter?.resume(returning: topology)
        return yield
    }

    /// The followed multiplexer has no server; true when the gate is open and the caller should yield `.noBackend`.
    func none() -> Bool {
        let (yield, waiter) = state.withLock { state -> (Bool, CheckedContinuation<Mux.Tree?, Never>?) in
            if state.open { return (true, nil) }
            state.pending = .noBackend
            guard state.first == nil, !state.resolved else { return (false, nil) }
            state.resolved = true
            defer { state.waiter = nil }
            return (false, state.waiter)
        }
        waiter?.resume(returning: nil)
        return yield
    }

    /// The first topology, or nil after `timeout`, once the helper said it has no backend, or at once when the
    /// waiting task is cancelled (a disconnect must not keep the link for the rest of the wait).
    func first(timeout: Duration) async -> Mux.Tree? {
        let timer = Task { [weak self] in
            try? await Task.sleep(for: timeout)
            self?.expire()
        }
        defer { timer.cancel() }
        return await withTaskCancellationHandler {
            await withCheckedContinuation { continuation in
                let ready = state.withLock { state -> Mux.Tree?? in
                    if let first = state.first, !state.resolved { state.resolved = true; return .some(first) }
                    if state.resolved { return .some(nil) }
                    state.waiter = continuation
                    return nil
                }
                if let ready { continuation.resume(returning: ready) }
            }
        } onCancel: {
            expire()
        }
    }

    /// The wait is over without a first topology: the waiter (if any) gets nil.
    private func expire() {
        let waiter = state.withLock { state -> CheckedContinuation<Mux.Tree?, Never>? in
            state.resolved = true
            defer { state.waiter = nil }
            return state.waiter
        }
        waiter?.resume(returning: nil)
    }

    /// Opens the gate; returns what arrived while it was closed and did not go out with `.ready`: a later topology,
    /// the first when it came just after the wait expired, or the helper's report that it has no backend.
    func open() -> Pending? {
        state.withLock { state in
            state.open = true
            defer { state.pending = nil }
            return state.pending
        }
    }
}
