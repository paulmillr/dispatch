import DispatchWire
import Foundation
import Synchronization

/// A driver that plays a script: link changes, a host key to verify, a ready host with fixture identity, multiplexers
/// and tree, latency, pauses. For previews, tests and the scripted demo (`DISPATCH_MOBILE_SCRIPTED=1`). The scripted
/// app has a silent helper peer: calls wait until the connection ends.
final class ScriptedHostSessionDriver: HostSessionDriver {
    enum Step: Sendable {
        case event(HostSessionEvent)
        /// Offers the key through `verifyHostKey`; a refusal ends the run with `.failed`.
        case hostKey(HostKeyOffer)
        /// `.ready` on a scripted route with these fixtures; `route` names one (the demo's, `DemoScenario.route`) instead.
        case ready(machine: Api.SshHost, backends: Api.MuxBackends, topology: Mux.Tree?, route: UInt64? = nil)
        /// `.plain` (connected without a helper) with this opener: a fresh `ScriptedShellOpener` unless one is given, so a
        /// test can keep it and read which shells its code opened and closed.
        case plain(reason: String?, shells: any ShellOpener = ScriptedShellOpener())
        case sleep(Duration)
        /// Waits for `HostSession.retryNow()`.
        case awaitRetry
        /// Stays connected until cancelled; the default end of a script.
        case hold
    }

    private let script: @Sendable (HostRecord) -> [Step]
    private let silent: Bool
    private let state = Mutex<(runs: [UUID: Int], refused: [UUID: Int])>(([:], [:]))

    init(silent: Bool = false, script: @escaping @Sendable (HostRecord) -> [Step] = { ScriptedHostSessionDriver.connects($0) }) {
        self.silent = silent
        self.script = script
    }

    /// How many times each host was run, and how many runs ended on a refused host key.
    func runs(_ host: UUID) -> Int { state.withLock { $0.runs[host] ?? 0 } }
    func refusals(_ host: UUID) -> Int { state.withLock { $0.refused[host] ?? 0 } }

    func run(_ host: HostRecord, context: HostSessionContext) throws -> HostSessionRun {
        state.withLock { $0.runs[host.id, default: 0] += 1 }
        let steps = script(host)
        let (stream, continuation) = AsyncStream<HostSessionEvent>.makeStream()
        let task = Task {
            #if DEBUG
            var peers: [UInt64] = []
            defer { for route in peers { AppHelper.closeScriptedRoute(route) } }
            #endif
            var retries = context.retries.makeAsyncIterator()
            var latency: Duration?
            for step in steps {
                if Task.isCancelled { break }
                switch step {
                case .event(let event):
                    if case .latency(let value) = event { latency = value }
                    continuation.yield(event)
                case .hostKey(let offer):
                    guard await context.verifyHostKey(offer) else {
                        self.state.withLock { $0.refused[host.id, default: 0] += 1 }
                        continuation.yield(.link(.failed("The host key wasn't trusted.")))
                        continuation.finish()
                        return
                    }
                case .ready(let machine, let backends, let topology, let named):
                    var route = named ?? UInt64(self.state.withLock { $0.runs[host.id] ?? 0 })
                    #if DEBUG
                    if named == nil, self.silent {
                        route = AppHelper.openScriptedRoute()
                        peers.append(route)
                    }
                    #endif
                    continuation.yield(.ready(route: route, machine: machine, backends: backends, topology: topology))
                case .plain(let reason, let shells):
                    continuation.yield(.plain(reason: reason, shells: shells))
                case .sleep(let duration):
                    try? await Task.sleep(for: duration)
                case .awaitRetry:
                    _ = await retries.next()
                case .hold:
                    // A retry while held answers as the SSH driver's link check does: with a round trip.
                    while !Task.isCancelled, await retries.next() != nil {
                        if let latency { continuation.yield(.latency(latency)) }
                    }
                    while !Task.isCancelled { try? await Task.sleep(for: .seconds(3600)) }
                }
            }
            continuation.finish()
        }
        continuation.onTermination = { _ in task.cancel() }
        return HostSessionRun(events: stream, task: task)
    }

    /// Connecting, authenticating, starting the helper, then ready as a Mac with tmux and two spaces. Timed as the
    /// helper spike measured over loopback ssh: about 90 ms to ready (71 to 113), a
    /// 0.16 ms ping; pass a network's latency for hosts elsewhere.
    @Sendable static func connects(_ host: HostRecord) -> [Step] { connects(host, latency: .microseconds(160)) }

    static func connects(_ host: HostRecord, latency: Duration) -> [Step] {
        [.event(.link(.connecting)), .sleep(.milliseconds(30)), .event(.link(.authenticating)), .sleep(.milliseconds(25)),
         .event(.link(.bootstrapping)), .sleep(.milliseconds(35)),
         // As the SSH driver's follower names its choice while the first topology is awaited.
         .event(.following("tmux")),
         // Each record its own machine (its tint seed), as distinct hosts are; the same seed is the same machine.
         .ready(machine: HostFixture.machine(identity: host.tintSeed), backends: HostFixture.backends(["tmux"], versions: ["tmux": "3.7"]),
                topology: HostFixture.topology()),
         .event(.latency(latency)), .hold]
    }
}

/// Helper values for the scripted driver.
enum HostFixture {
    /// The opened host's identity and account.
    static func machine(identity: String = "00000000-0000-0000-0000-000000000001", hostname: String = "studio",
                        os: String = "Darwin", distribution: String? = nil, osName: String? = nil,
                        label: String? = "macOS 26.1", version: String? = "26.1", home: String = "/Users/alex") -> Api.SshHost {
        Api.SshHost(identity: .init(host: identity, boot: "00000000-0000-0000-0000-000000000002", hostname: hostname, os: os,
                                    distribution: distribution, osName: osName, osVersion: version, osLabel: label),
                    account: .init(uid: 501, home: home))
    }

    /// These multiplexers (`versions` gives the installed ones' versions by name: "tmux": "3.7"), each with one external
    /// backend (the first is the tree's, id `backend`).
    static func backends(_ names: [String], versions: [String: String] = [:]) -> Api.MuxBackends {
        let kinds = names.map(Self.kind)
        return Api.MuxBackends(
            multiplexers: kinds.map { Api.MuxMultiplexer(kind: $0, version: versions[$0.name ?? ""], external: $0 != .native) },
            backends: kinds.enumerated().map { index, kind in
                Api.MuxBackend(id: backend + UInt16(index), kind: kind, name: kind.name ?? "", external: kind != .native, default: index == 0)
            })
    }

    static func kind(_ name: String) -> Api.MuxKind { name == "herdr" ? .herdr : name == "tmux" ? .tmux : .native }

    /// The fixture tree's backend.
    static let backend: UInt16 = 1

    struct Space {
        var name: String
        var cwd: String
        var tabs: Int
        var agents: Int
    }

    /// A tree with these spaces: each a session with `tabs` windows of one pane, the first `agents` of them with a
    /// chat bound.
    static func topology(_ spaces: [Space] = [Space(name: "docs", cwd: "/Users/alex/src/docs", tabs: 2, agents: 1),
                                              Space(name: "billing", cwd: "/Users/alex/src/api", tabs: 1, agents: 1)]
    ) -> Mux.Tree {
        var next = backend + 2
        func id() -> UInt16 { defer { next += 1 }; return next }
        let sessions = spaces.map { space in
            let session = id()
            let windows = (0..<space.tabs).map { index in
                let window = id(), pane = id()
                let agent = index < space.agents
                return Api.MuxWindow(id: window, name: "zsh", active: pane,
                                     layout: Api.MuxLayout(cols: 80, rows: 24, cell: .pane(.init(id: pane))),
                                     panes: [Api.MuxPane(id: pane, title: "terminal", directory: Array(space.cwd.utf8), cols: 80, rows: 24,
                                                         agent: agent ? Api.MuxAgent(state: .working, app: "claude") : nil,
                                                         chat: agent ? UInt32(pane) : nil, target: "%\(pane)")],
                                     target: "@\(window)")
            }
            return Api.MuxSession(id: session, name: space.name, active: windows.first?.id, windows: windows, target: "$\(session)")
        }
        return Mux.Tree(Api.MuxTree(active: sessions.first?.id, sessions: sessions), backend: backend)
    }
}

/// Opens shells for plain SSH tests and previews (`HostSessionEvent.plain`): each open is the next pane number on a
/// route (as the driver's scripted routes, it names no host on the linked helper: the shells' commands fail), kept
/// with each close, so a test reaches the shells its code opened and closed; `failure` makes the next opens throw.
final class ScriptedShellOpener: ShellOpener, @unchecked Sendable {
    let route: UInt64
    private let state = Mutex<(opened: [UInt16], closed: [UInt16], failure: (any Error)?)>(([], [], nil))

    init(route: UInt64 = 1) { self.route = route }

    /// Every shell's pane opened, in order; the ones closed.
    var opened: [UInt16] { state.withLock { $0.opened } }
    var closed: [UInt16] { state.withLock { $0.closed } }

    /// What the next opens throw; nil opens again.
    func fail(_ error: (any Error)?) { state.withLock { $0.failure = error } }

    func open() async throws -> UInt16 {
        try state.withLock { state in
            if let failure = state.failure { throw failure }
            let pane = UInt16(state.opened.count + 1)
            state.opened.append(pane)
            return pane
        }
    }

    func close(_ pane: UInt16) async { state.withLock { $0.closed.append(pane) } }
}
