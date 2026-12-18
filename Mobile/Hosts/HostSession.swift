import DispatchWire
import Foundation
import Observation

/// A step after a connection is ready (see `HostSession.postConnect`).
typealias HostPostConnectStep = @MainActor (HostSession, UInt64) async -> Void

/// A host's connection state (docs/ios.md, Areas and seams).
enum HostLink: Equatable, Sendable {
    case disconnected, connecting, authenticating, bootstrapping, connected
    /// Down since `since` (or never up), retrying; `reason`: the latest attempt's failure, else why it was lost.
    case reconnecting(attempt: Int, since: Date, reason: String? = nil)
    case failed(String)

    var isConnected: Bool { self == .connected }
    /// On its way to connected.
    var isPending: Bool {
        switch self {
        case .connecting, .authenticating, .bootstrapping, .reconnecting: true
        default: false
        }
    }
}

/// The one object the UI observes per host (docs/ios.md, Areas and seams): its link, and while connected the host's
/// route, its identity, the multiplexers and the latest tree. Other areas take the route and tree from here and never
/// see SSH.
@MainActor @Observable
final class HostSession: Identifiable {
    /// How the current connection reaches the host: through its helper, or plain SSH (docs/ios.md) with the reason the
    /// helper could not start (nil: the host's Helper switch is off).
    enum Mode: Equatable {
        case helper
        case plain(reason: String?)
    }

    /// The saved record; `HostSessions` updates it in place when an edit keeps the connection (a rename, the
    /// multiplexer preference, the last connection time).
    private(set) var host: HostRecord
    nonisolated var id: UUID { hostID }
    private(set) var link: HostLink = .disconnected {
        didSet {
            if link == .connected { droppedAt = nil } else if oldValue == .connected { droppedAt = System.date() }
        }
    }
    /// When the last connection ended (the link left `.connected`); nil while connected and before this run's first
    /// connection. The watch's "Offline since" (docs/watch.md).
    private(set) var droppedAt: Date?
    /// The current connection's mode; nil until connected and again once the connection ends (each connection decides
    /// anew).
    private(set) var mode: Mode?
    /// Opens shells on the current connection while it is plain; nil otherwise.
    private(set) var shellOpener: (any ShellOpener)?
    /// The shell tabs the phone made on this host (plain SSH): live while their connection is, then ended cards.
    let shells: ShellSessions
    /// The host's CPU, memory, disk and processes from its helper (docs/ios.md, Host stats): sampled while a helper
    /// connection is up and the app is in the foreground, kept (stale) after.
    let stats = HostStatistics()
    /// The user disconnected this host (Disconnect in its stats): nothing connects it again (the foreground, a network
    /// change, pull to refresh, an edit, a watch request, a relaunch) until `connectByUser()`. Read from the record
    /// (`HostRecord.parked`) once; `parkChanged` saves each change.
    private(set) var parked: Bool
    /// The host's route on the app's helper (ssh.open's); non-nil only while connected.
    private(set) var route: UInt64?
    /// The grant used when opening this route, before live edits.
    @ObservationIgnored private(set) var loginCapabilities: Set<String> = []
    /// The last grant sent at login or acknowledged by the helper. Display only on a live helper route.
    var routeCapabilities: Set<String> = []
    @ObservationIgnored var grantChange: Task<Void, Never>?
    /// The host's identity and account (ssh.open's); kept while offline for the host's labels.
    private(set) var machine: Api.SshHost?
    /// The multiplexers installed on the host, with their versions.
    private(set) var multiplexers: [Api.MuxMultiplexer] = []
    /// The multiplexer the driver follows (its tree is `topology`), when it chose one.
    private(set) var following: String?
    /// The latest tree; kept while reconnecting so Host detail keeps its spaces.
    private(set) var topology: Mux.Tree?
    /// Whether `topology` came from the current connection's helper. False for the launch cache's snapshot and, after a
    /// reconnect, for the previous helper's until the first live one arrives: node ids are per helper connection, so
    /// nothing that sends them (terminal presences, tab commands, chat) may use a snapshot that is not live, and its
    /// rows show as stale. The route stays usable for what needs no node id (mux.backends, mux.open).
    private(set) var topologyIsLive = false
    /// The helper's own latest snapshot while `topology` keeps bindings it has not reported yet (`carryingBindings`).
    private var reported: Mux.Tree?
    /// Ends the window after `ready` in which snapshots keep the last bindings (`bindingGrace`).
    private var bindingGraceTask: Task<Void, Never>?
    /// How long a new connection's snapshots keep an agent binding the last snapshot showed for the same terminal: a
    /// new helper reports its first snapshots before its agent discovery has looked at the panes (some 75 ms on the
    /// fixture), and the tab, its Agents row and an open thread would turn into a plain terminal and back.
    var bindingGrace: Duration = .seconds(2)
    /// The followed multiplexer changed on this connection and has not answered yet (a snapshot, or no server): the host's
    /// spaces are not known, though no snapshot is kept (Spaces offers no New space row meanwhile).
    private(set) var switchingMultiplexer = false
    private(set) var latency: Duration?
    /// When the host's helper last answered (a ready, a snapshot, a ping), on this connection or an earlier one; at
    /// launch the cache's (`restore`). What Spaces and Agents show as each host's last update; nil: never heard from.
    private(set) var updated: Date?
    /// Set when the server's key differs from the trusted one: a hard stop until the user removes it and retries.
    private(set) var hostKeyMismatch: HostKeyOffer?
    /// This iPhone has no usable network (`NetworkPathWatcher`, through `HostSessions.networkPath`).
    var networkUnavailable = false {
        didSet { if networkUnavailable != oldValue { changed?(self) } }
    }
    /// How long this host's helper may hold the notifications nothing waits for (upstream aa2ec15 `notify.pace`; ours
    /// `chat.pace`, helper/bin/src/pacing.rs): chat list rows whose busy and attention did not change, and the listing and
    /// records of chats marked background (`ChatLink.markBackground`). They then reach the phone with whatever it gets
    /// or sends next, or after this long, so its radio wakes for a batch. nil (the default) sends everything at once.
    /// Applied to the current connection when it changes and to each new one once ready (a helper starts unpaced). At
    /// most 600 s, at least 1 ms. No policy sets it yet (upstream: "No policy sets it yet"; main ruling A).
    var notificationPace: Duration? {
        didSet { if notificationPace != oldValue { applyPace() } }
    }
    /// The latest `chat.pace` request; each waits for the one before, so the helper gets them in order.
    @ObservationIgnored private var paceTask: Task<Void, Never>?

    /// Why the host is not connected while it is on its way, for the screens: this iPhone's own network first, else
    /// what the transport reported (the latest attempt's failure, or why the link dropped). A refusal (`.failed`)
    /// is the status itself.
    var problem: String? {
        guard link.isPending else { return nil }
        if networkUnavailable { return "This \(MobileDevice.name) is offline. Dispatch reconnects when the network is back." }
        if case .reconnecting(_, _, let reason?) = link { return reason }
        return nil
    }

    @ObservationIgnored private let hostID: UUID
    @ObservationIgnored private let driver: any HostSessionDriver
    @ObservationIgnored private let context: (HostSession) -> HostSessionContext
    @ObservationIgnored private var task: Task<Void, Never>?
    @ObservationIgnored private var producer: Task<Void, Never>?
    @ObservationIgnored private var closing: Task<Void, Never>?
    @ObservationIgnored private var retry: AsyncStream<Void>.Continuation?
    /// The running driver's multiplexer preference (`HostSessionContext.preferences`).
    @ObservationIgnored private var preference: AsyncStream<HostRecord.MultiplexerPreference>.Continuation?
    /// Called on the main actor with each opened connection's host (HostSessions saves the OS and the connection time).
    @ObservationIgnored var opened: ((HostSession, Api.SshHost?) -> Void)?
    /// Called on the main actor when a connection comes up plain (no helper): HostSessions saves the connection time.
    @ObservationIgnored var plainConnected: ((HostSession) -> Void)?
    /// Runs after each connection is ready, in order, with that connection's route (`HostSessions.postConnect`:
    /// enabling Pi with chat.setup on every connection, docs/ios.md, Helper contract). Cancelled when the
    /// connection goes away; the link is already `.connected` while it runs.
    @ObservationIgnored var postConnect: [HostPostConnectStep] = []
    @ObservationIgnored private var postConnectTask: Task<Void, Never>?
    /// Called on the main actor when a connection's route goes away (a drop, a reconnect, disconnect): what used it
    /// stops (`TerminalPresences.stopAll(host:)`) and reattaches after the next `.ready`.
    @ObservationIgnored var routeEnded: ((HostSession) -> Void)?
    /// Whether this session's driver pushes `HostSessionEvent.chatList` over a persistent `.list` subscription.
    var pushesChatList: Bool { driver.pushesChatList }
    /// The latest pushed chat list on the current route; cleared on disconnect or route change.
    private(set) var latestChatList: Api.ChatList?
    /// The host's pushed chat list (`HostSessionEvent.chatList`): delivered directly to Agents without re-fetching.
    @ObservationIgnored var chatList: ((HostSession, Api.ChatList) -> Void)?
    /// Called on the main actor when `parked` changed (HostSessions saves it with the host).
    @ObservationIgnored var parkChanged: ((HostSession) -> Void)?
    /// Called on the main actor after anything the areas read changed (`HostSessions.changed`).
    @ObservationIgnored var changed: ((HostSession) -> Void)?
    /// Asked before each connection: a reason none may start now (the trusted host keys are unreadable); the link then
    /// fails with it and nothing is sent.
    @ObservationIgnored var refusal: (() -> String?)?

    /// `context` makes the driver's context for each run (host keys, secrets).
    init(host: HostRecord, driver: any HostSessionDriver, context: @escaping (HostSession) -> HostSessionContext) {
        self.host = host
        hostID = host.id
        parked = host.parked
        self.driver = driver
        self.context = context
        shells = ShellSessions(host: host.id)
        shells.opener = { [weak self] in self?.shellOpener }
        shells.changed = { [weak self] in
            guard let self else { return }
            self.changed?(self)
        }
    }

    deinit {
        task?.cancel()
        producer?.cancel()
        grantChange?.cancel()
        postConnectTask?.cancel()
    }

    func connect() {
        guard task == nil, !parked else { return }
        if let reason = refusal?() {
            if link != .failed(reason) { link = .failed(reason) }
            changed?(self)
            return
        }
        hostKeyMismatch = nil
        // At once, not with the driver's first event: no frame shows a host offline after it was asked to connect.
        if !link.isPending { link = .connecting }
        defer { changed?(self) }
        let (retries, continuation) = AsyncStream<Void>.makeStream(bufferingPolicy: .bufferingNewest(1))
        retry = continuation
        let (preferences, preferring) = AsyncStream<HostRecord.MultiplexerPreference>.makeStream(bufferingPolicy: .bufferingNewest(1))
        preference = preferring
        let base = context(self)
        loginCapabilities = Set(base.capabilities)
        routeCapabilities = loginCapabilities
        var context = HostSessionContext(capabilities: base.capabilities, verifyHostKey: base.verifyHostKey, key: base.key,
                                         password: base.password, retries: retries, keyboardInteractive: base.keyboardInteractive,
                                         keyAvailable: base.keyAvailable, preferences: preferences)
        context.currentCapabilities = { [weak self] in
            guard let self else { return [] }
            let selected = self.context(self).capabilities
            self.loginCapabilities = Set(selected)
            self.routeCapabilities = self.loginCapabilities
            return selected
        }
        let run: HostSessionRun
        do { run = try driver.run(host, context: context) } catch {
            disconnect()
            link = .failed(error.localizedDescription)
            return
        }
        producer = run.task
        task = Task { [weak self] in
            for await event in run.events {
                guard let self, !Task.isCancelled else { return }
                self.apply(event)
            }
            guard let self, !Task.isCancelled else { return }
            self.ended()
        }
    }

    @discardableResult
    func disconnect() -> Task<Void, Never> {
        if task == nil, producer == nil, postConnectTask == nil, let closing { return closing }
        let consumer = task, producer = producer, postConnect = postConnectTask, previous = closing
        consumer?.cancel()
        producer?.cancel()
        task = nil
        self.producer = nil
        retry?.finish()
        retry = nil
        preference?.finish()
        preference = nil
        if link != .disconnected { link = .disconnected }
        drop()
        changed?(self)
        let closing = Task {
            await previous?.value
            await producer?.value
            await consumer?.value
            await postConnect?.value
        }
        self.closing = closing
        return closing
    }

    /// Network change, foregrounding: a waiting reconnect tries at once, a connected session checks that its link
    /// still answers (the driver reconnects when it does not), a failed or idle session connects again, except after
    /// a host key mismatch: that hard stop waits for the user (Remove and retry, an edit), never re-handshaking by
    /// itself.
    func retryNow() {
        guard !parked else { return }
        if task != nil {
            switch link {
            case .reconnecting, .connected: retry?.yield()
            default: break
            }
            return
        }
        guard hostKeyMismatch == nil else { return }
        connect()
    }

    /// Disconnect in the host's stats (also while connecting or reconnecting: it stops the retries): the connection
    /// ends and stays down until `connectByUser()` (Connect), whatever else would reconnect it, a relaunch included.
    func park() {
        if !parked {
            parked = true
            parkChanged?(self)
        }
        disconnect()
    }

    /// Every user-initiated Connect or Reconnect (the stats, host detail, the multiplexer hint, a watch's Connect):
    /// lifts `park()` and connects (or retries now), as `retryNow()` does.
    func connectByUser() {
        unpark()
        retryNow()
    }

    /// Lifts `park()` without connecting (an action that starts its own run: Remove and retry).
    func unpark() {
        if parked {
            parked = false
            parkChanged?(self)
        }
    }

    /// The last-known state from the device's cache (`HostCache`, at launch): the lists show it at once and the live
    /// data replaces it as it arrives. Ignored once the session has heard from its helper.
    func restore(machine: Api.SshHost?, multiplexers: [Api.MuxMultiplexer], following: String?, topology: Mux.Tree?,
                 updated: Date? = nil) {
        guard route == nil, mode == nil, self.machine == nil, self.topology == nil else { return }
        if self.updated == nil { self.updated = updated }
        self.machine = machine
        self.multiplexers = multiplexers.filter { $0.kind != .native }
        // Without the helper (the switch is off) the host has no spaces from a server: the cache's are an earlier helper's.
        self.following = host.helper ? following : nil
        self.topology = host.helper ? topology : nil
        changed?(self)
    }

    /// Records a host key mismatch (the session ends with a failure right after).
    func reportMismatch(_ offer: HostKeyOffer) { hostKeyMismatch = offer }

    /// A saved edit that kept the connection (`HostRecord.sameConnection`).
    /// A new multiplexer preference goes to the running driver, which follows it on the same connection.
    func update(_ record: HostRecord) {
        guard record.id == hostID, record != host else { return }
        let preferenceChanged = record.multiplexer != host.multiplexer
        let helperOff = host.helper && !record.helper
        host = record
        if helperOff {
            // Plain SSH from now on: the spaces kept from a helper are not the host's any more.
            if topology != nil { topology = nil }
            reported = nil
            if topologyIsLive { topologyIsLive = false }
            if switchingMultiplexer { switchingMultiplexer = false }
        }
        if preferenceChanged { preference?.yield(record.multiplexer) }
        changed?(self)
    }

    private func apply(_ event: HostSessionEvent) {
        var quiet = false
        defer { if !quiet { changed?(self) } }
        switch event {
        case .link(let next):
            // `.connected` only arrives with `.ready`: a route, the host and the multiplexers in the same update.
            guard next != .connected, next != link else { return }
            link = next
            if route != nil || mode != nil { drop() }
        case .ready(let route, let machine, let backends, let topology):
            latestChatList = nil
            if let previous = self.route, previous != route {
                routeEnded?(self)
            }
            // A plain connection before this one (no link change between them): its shells are gone with it.
            if shellOpener != nil { shells.connectionEnded() }
            self.route = route
            mode = .helper
            shellOpener = nil
            stats.attach(route)
            updated = System.date()
            self.machine = machine
            multiplexers = backends.multiplexers.filter { $0.kind != .native }
            startBindingGrace()
            if let topology { take(topology) }
            // Without a first snapshot the one kept is the cache's or the last helper's: stale until a live one comes.
            if topologyIsLive != (topology != nil) { topologyIsLive = topology != nil }
            if switchingMultiplexer { switchingMultiplexer = false }
            // A new helper starts unpaced.
            paceTask = nil
            if notificationPace != nil { applyPace() }
            link = .connected
            opened?(self, machine)
            configureHelper(route)
        case .plain(let reason, let shells):
            latestChatList = nil
            if route != nil {
                route = nil
                routeEnded?(self)
            }
            detach()
            // Another plain connection's shells (no link change between them) died with it.
            if shellOpener != nil { self.shells.connectionEnded() }
            mode = .plain(reason: reason)
            shellOpener = shells
            stats.attach(nil)
            // No helper on this connection: a kept snapshot (the cache's, an earlier helper's) is not the host's spaces.
            if topology != nil { topology = nil }
            reported = nil
            if topologyIsLive { topologyIsLive = false }
            if switchingMultiplexer { switchingMultiplexer = false }
            if latency != nil { latency = nil }
            link = .connected
            plainConnected?(self)
        case .topology(let snapshot):
            // A snapshot still in flight when the link dropped is not this (absent) connection's.
            guard route != nil else { return }
            // When the live snapshot is repeated, neither `updated` nor the areas hear of it.
            if topologyIsLive, !switchingMultiplexer, snapshot == (reported ?? topology) {
                quiet = true
                return
            }
            updated = System.date()
            take(snapshot)
            if !topologyIsLive { topologyIsLive = true }
            if switchingMultiplexer { switchingMultiplexer = false }
        case .noBackend:
            guard route != nil else { return }
            updated = System.date()
            // No server: the kept snapshot's spaces are not there any more (or never were on this connection).
            if topology != nil { topology = nil }
            reported = nil
            if !topologyIsLive { topologyIsLive = true }
            if switchingMultiplexer { switchingMultiplexer = false }
        case .following(let name):
            guard following != name else { return }
            // Another multiplexer's spaces (the preference changed): the old one's snapshot is not this host's spaces any
            // more. A first choice (nil before) keeps the snapshot it had, cached or from the last connection.
            if following != nil, name != nil {
                topology = nil
                reported = nil
                if route != nil { switchingMultiplexer = true }
            }
            following = name
        case .latency(let value):
            guard link == .connected, mode == .helper else { return }
            if value != nil { updated = System.date() }
            latency = value
        case .chatList(let list):
            guard link == .connected, mode == .helper else { return }
            updated = System.date()
            latestChatList = list
            chatList?(self, list)
        }
    }

    private func ended() {
        task = nil
        retry?.finish()
        retry = nil
        preference?.finish()
        preference = nil
        if case .failed = link {} else { link = .disconnected }
        drop()
        changed?(self)
    }

    func configureHelper(_ route: UInt64) {
        guard self.route == route else { return }
        detach()
        if !postConnect.isEmpty, let admitted = try? AppReplay.request() {
            let steps = postConnect
            postConnectTask = Task { [weak self] in
                defer { AppReplay.complete(admitted) }
                for step in steps {
                    guard let self, !Task.isCancelled, self.route == route else { return }
                    await step(self, route)
                }
            }
        }
    }

    private func detach() {
        guard let task = postConnectTask else { return }
        task.cancel()
        postConnectTask = nil
        let previous = closing
        closing = Task {
            await previous?.value
            await task.value
        }
    }

    /// A live snapshot: within `bindingGrace` of `ready`, with the bindings the kept snapshot showed.
    private func take(_ snapshot: Mux.Tree) {
        let next = bindingGraceTask == nil ? snapshot : Self.carryingBindings(snapshot, from: topology)
        reported = next == snapshot ? nil : snapshot
        if topology != next { topology = next }
    }

    private func startBindingGrace() {
        bindingGraceTask?.cancel()
        reported = nil
        let grace = bindingGrace
        bindingGraceTask = Task { [weak self] in
            try? await Task.sleep(for: grace)
            guard let self, !Task.isCancelled else { return }
            self.endBindingGrace()
        }
    }

    /// The grace is over (or the connection ended): the helper's own snapshot stands, without what was kept.
    private func endBindingGrace() {
        bindingGraceTask?.cancel()
        bindingGraceTask = nil
        guard let reported else { return }
        self.reported = nil
        if route != nil, topology != reported {
            topology = reported
            changed?(self)
        }
    }

    /// `snapshot` with the agent bindings `previous` showed on terminals it reports without one (same topology key, not
    /// detached).
    static func carryingBindings(_ snapshot: Mux.Tree, from previous: Mux.Tree?) -> Mux.Tree {
        let bound = Dictionary((previous?.order ?? []).compactMap { node -> (String, Api.MuxPane)? in
            guard node.kind == .pane, let pane = previous?.panes[node.id], pane.chat != nil else { return nil }
            return (node.key, pane)
        }, uniquingKeysWith: { first, _ in first })
        guard !bound.isEmpty else { return snapshot }
        var carried = false
        func window(_ source: Api.MuxWindow) -> Api.MuxWindow {
            var window = source
            window.panes = source.panes.map { source in
                guard source.chat == nil, !source.detached, let key = snapshot.nodes[UInt64(source.id)]?.key,
                      let binding = bound[key] else { return source }
                var pane = source
                pane.chat = binding.chat
                if pane.agent == nil { pane.agent = binding.agent }
                carried = true
                return pane
            }
            return window
        }
        var tree = snapshot.tree
        tree.sessions = tree.sessions.map { source in
            var session = source
            session.windows = source.windows.map(window)
            return session
        }
        tree.detached = tree.detached.map(window)
        guard carried else { return snapshot }
        return Mux.Tree(tree, backend: UInt16(snapshot.backend))
    }

    /// Sends `notificationPace` to the current helper, after any earlier pace request of this connection.
    private func applyPace() {
        guard let route else { return }
        let milliseconds = notificationPace.map { pace -> UInt64 in
            let (seconds, attoseconds) = pace.components
            let total = min(max(0, seconds), 1_000_000) * 1000 + max(0, attoseconds) / 1_000_000_000_000_000
            return UInt64(min(max(total, 1), 600_000))
        } ?? 0
        let previous = paceTask
        paceTask = Task {
            await previous?.value
            // A failure (the connection went) leaves nothing to undo: the next helper starts unpaced.
            try? await AppHelper.call(Api.Commands.ChatPace.self, .init(ms: milliseconds), route: route)
        }
    }

    /// What exists only while connected.
    private func drop() {
        grantChange?.cancel()
        grantChange = nil
        paceTask = nil
        detach()
        bindingGraceTask?.cancel()
        bindingGraceTask = nil
        reported = nil
        if route != nil {
            route = nil
            latestChatList = nil
            routeEnded?(self)
        }
        if latency != nil { latency = nil }
        if topologyIsLive { topologyIsLive = false }
        if switchingMultiplexer { switchingMultiplexer = false }
        if mode != nil { mode = nil }
        if shellOpener != nil { shellOpener = nil }
        stats.attach(nil)
        // The shells were channels of this connection: they ended with it and stay as cards.
        shells.connectionEnded()
    }
}

extension HostSession {
    /// The current connection is plain SSH (no helper).
    var isPlain: Bool {
        if case .plain = mode { true } else { false }
    }

    /// The multiplexer whose sessions are this host's spaces: the one the driver follows, else the host's preference
    /// when installed, else herdr, else tmux (plan 3.2).
    var activeMultiplexer: Api.MuxMultiplexer? {
        let installed = multiplexers
        if let following, let chosen = installed.first(where: { $0.name == following }) { return chosen }
        if host.multiplexer != .automatic, let chosen = installed.first(where: { $0.name == host.multiplexer.rawValue }) {
            return chosen
        }
        return installed.first { $0.name == "herdr" } ?? installed.first { $0.name == "tmux" }
    }

    /// The multiplexer the host's spaces come from (Spaces' tmux or herdr mark): the followed one, whose snapshot the
    /// spaces are (live, cached or kept over a reconnect). Nil before one is followed, and while a switch has not
    /// answered: the spaces are unknown then, and the mark never names the one they are leaving.
    /// Nil for a plain SSH host (`plainSSH`: by choice or on this connection), connected or not.
    var spacesMultiplexer: String? { switchingMultiplexer || plainSSH ? nil : following }

    /// "herdr 0.9.3", "tmux 3.7", "tmux", or "none" (M1f); nil before the host has been reached.
    /// Nil in plain mode too: no helper reports the multiplexers.
    var multiplexerLine: String? {
        guard machine != nil, !plainSSH else { return nil }
        guard let active = activeMultiplexer else { return "none" }
        return [active.name, active.version].compactMap { $0 }.joined(separator: " ")
    }
}
