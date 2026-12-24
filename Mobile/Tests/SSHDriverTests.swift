import DispatchCore
import enum MobileTransport.SSHTransportError
import DispatchWire
import Foundation
import Synchronization
import XCTest
@testable import DispatchMobile

@MainActor
final class SSHDriverTests: RecordedCase {
    private let multiplexers: [Api.MuxMultiplexer] = [
        .init(kind: .tmux, version: "3.7", external: true, program: "tmux"),
        .init(kind: .native, external: false),
        .init(kind: .herdr, version: "0.9.3", external: true, program: "herdr"),
    ]

    private let backends: [Api.MuxBackend] = [
        .init(id: 0, kind: .tmux, name: "tmux", default: true),
        .init(id: 1, kind: .native, name: "native", default: true),
        .init(id: 2, kind: .herdr, name: "herdr", default: true),
    ]

    /// Connecting never starts a server: herdr is followed while it runs (or when the host asks for it), else tmux,
    /// whose open just fails without one.
    func testTheFollowedMultiplexerNeverStartsAServer() {
        let all = Api.MuxBackends(multiplexers: multiplexers, backends: backends)
        XCTAssertEqual(MobileHostSessionDriver.choose(all, override: nil, herdrRunning: true)?.name, "herdr")
        XCTAssertEqual(MobileHostSessionDriver.choose(all, override: nil, herdrRunning: false)?.name, "tmux")
        XCTAssertEqual(MobileHostSessionDriver.choose(all, override: "tmux", herdrRunning: true)?.name, "tmux")
        XCTAssertEqual(MobileHostSessionDriver.choose(all, override: "herdr", herdrRunning: false)?.name, "herdr")
        let herdrOnly = Api.MuxBackends(multiplexers: multiplexers.filter { $0.kind != .tmux }, backends: backends)
        XCTAssertEqual(MobileHostSessionDriver.choose(herdrOnly, override: nil, herdrRunning: false)?.name, "herdr",
                       "the only multiplexer is named (New space starts it); the driver opens it once it runs")
        var notInstalled = multiplexers
        notInstalled[0] = .init(kind: .tmux, external: true)
        let withoutTmux = Api.MuxBackends(multiplexers: notInstalled, backends: backends.filter { $0.kind != .tmux })
        XCTAssertEqual(MobileHostSessionDriver.choose(withoutTmux, override: nil, herdrRunning: false)?.name, "herdr")
    }

    /// A server no catalog announces is looked for ever less often, so an idle host's link goes quiet; any change looks
    /// again soon, in place of the wait it finds, and a stopped follower never does.
    func testAMissingServerIsLookedForEverLessOften() async throws {
        let asleep = Mutex<[(delay: Duration, wake: AsyncStream<Void>.Continuation)]>([])
        let looks = Mutex(0)
        let lookups = MuxLookups(sleep: { delay in
            let (woken, wake) = AsyncStream<Void>.makeStream()
            asleep.withLock { $0.append((delay, wake)) }
            for await _ in woken { return }
            throw CancellationError()
        }, look: { looks.withLock { $0 += 1 } })
        func delays() -> [Duration] { asleep.withLock { $0.map(\.delay) } }
        func wakes(_ index: Int) { asleep.withLock { $0[index].wake }.yield() }

        for (index, seconds) in [2, 4, 8, 16, 30, 30].enumerated() {
            lookups.later()
            lookups.later()
            try await TestSupport.eventually { delays().count == index + 1 }
            XCTAssertEqual(delays().last, .seconds(seconds), "wait \(index + 1), once however often it is asked for")
            wakes(index)
            try await TestSupport.eventually { looks.withLock { $0 } == index + 1 }
        }
        lookups.later()
        try await TestSupport.eventually { delays().count == 7 }
        lookups.soon()
        try await TestSupport.eventually { delays().count == 8 }
        XCTAssertEqual(delays().last, .seconds(2), "a change looks again soon")
        wakes(6)
        wakes(7)
        try await TestSupport.eventually { looks.withLock { $0 } == 7 }
        lookups.later()
        try await TestSupport.eventually { delays().count == 9 }
        XCTAssertEqual(delays().last, .seconds(4))
        lookups.stop()
        lookups.soon()
        lookups.later()
        wakes(8)
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(looks.withLock { $0 }, 7, "the replaced wait and the stopped one look at nothing")
        XCTAssertEqual(delays().count, 9)
    }

    func testADeletedKeyIsNeverUsedAgain() async throws {
        let vault = MemoryVault()
        let keys = KeyStore(url: nil, vault: vault, keyProtection: .none, secureEnclaveAvailable: false)
        let key = try await keys.generateED25519(label: "phone")
        vault.protect(KeyStore.privateAccount(key.id), .biometry)
        let host = HostRecord(name: "studio", address: "studio.local", user: "alex", auth: .key(key.id))
        let driver = ContextRecorder()
        let sessions = TestSupport.owned(HostSessions(store: HostStore(url: nil, hosts: [host]), keys: keys,
                                                     knownHosts: KnownHostStore(url: nil), driver: driver))
        sessions.ordered[0].connect()
        let context = try XCTUnwrap(driver.context)
        let cache = KeyCache()
        func publicKey(_ material: KeyMaterial?) async throws -> String {
            guard case .ed25519(let seed)? = material else { throw HostRefusal("Expected the generated ED25519 key") }
            return try await AppHelper.call(Api.Commands.SshKey.self,
                .init(source: .material(.init(key: .ed25519(.init(seed: seed.withUnsafeBytes { Array($0) })))))).publicLine
        }
        let first = try await publicKey(cache.key(context))
        XCTAssertTrue(key.publicKey.hasPrefix(first + " "), first)
        let again = try await publicKey(cache.key(context))
        XCTAssertEqual(again, first)
        XCTAssertEqual(vault.prompts, 2, "Reconnect authenticates the protected key again")
        keys.delete(key.id)
        do {
            _ = try await cache.key(context)
            XCTFail("A deleted key logged in again")
        } catch let refusal as HostRefusal {
            XCTAssertEqual(refusal.message, KeyCache.missing)
        }
    }
}

extension SSHDriverTests {
    func testLinksAsSpacesStates() {
        XCTAssertEqual(SpacesHostState(.connected), .connected)
        for link: HostLinkState in [.connecting, .authenticating, .bootstrapping, .reconnecting(attempt: 1, since: Date())] {
            XCTAssertEqual(SpacesHostState(link), .connecting, "\(link)")
        }
        XCTAssertEqual(SpacesHostState(.disconnected), .offline)
        XCTAssertEqual(SpacesHostState(.failed("x")), .offline)
    }
}

/// Records the context a session lends its driver; connects nothing.
private final class ContextRecorder: HostSessionDriver, @unchecked Sendable {
    private let lock = NSLock()
    private var recorded: HostSessionContext?
    var context: HostSessionContext? { lock.withLock { recorded } }
    func run(_ host: HostRecord, context: HostSessionContext) -> HostSessionRun {
        lock.withLock { recorded = context }
        return HostSessionRun(events: AsyncStream { _ in }, task: Task {})
    }
}


extension SSHDriverTests {
    func testAHostWithoutTheHelperIsPlainWithoutABootstrap() async throws {
        var record = ResilienceFixture.host("studio")
        record.helper = false
        let fixture = try await TestSupport.fixtureSessions([record])
        let host = fixture.ordered[0].host
        guard case .key(let key) = host.auth else { return XCTFail("The fixture needs its key") }
        let material = try await fixture.keys.material(for: key)
        let context = HostSessionContext(verifyHostKey: { _ in true }, key: { material }, password: { nil },
                                         retries: AsyncStream { $0.finish() })
        let opened = Recorder<AppHelper.Host>()
        let driver = MobileHostSessionDriver(open: { host, context in
            let value = try await MobileHostSessionDriver.login(host, context: context)
            opened.append(value)
            return value
        })
        let start = AppHelper.asked.withLock { $0.count }
        let run = try driver.run(host, context: context)
        let events = Recorder<HostSessionEvent>()
        let reading = Task { for await event in run.events { events.append(event) } }
        defer { run.task.cancel(); reading.cancel() }
        try await TestSupport.eventually {
            events.values.contains { if case .plain = $0 { true } else { false } }
        }
        let event = try XCTUnwrap(events.values.first { if case .plain = $0 { true } else { false } })
        guard case .plain(let reason, let shells) = event else { return XCTFail("Expected plain SSH") }
        XCTAssertNil(reason)
        let requests: [Api.SshOpenParams] = AppHelper.asked.withLock { Array($0.dropFirst(start)) }.compactMap {
            if case .ssh(.open(let params)) = $0.command { return params }
            return nil
        }
        XCTAssertEqual(requests.count, 1)
        XCTAssertTrue(try XCTUnwrap(requests.first).plain, "no helper bootstrap")
        XCTAssertNil(try XCTUnwrap(opened.values.first).host, "no remote helper")
        XCTAssertFalse(events.values.contains { if case .link(.bootstrapping) = $0 { true } else { false } })
        let opener = try XCTUnwrap(shells as? RouteShellOpener)
        XCTAssertEqual(opener.route, try XCTUnwrap(opened.values.first).route, "the login's shells")
        let pane = try await opener.open()
        XCTAssertGreaterThan(pane, 0, "kept: shells open on it")
        await opener.close(pane)
        run.task.cancel()
        await run.task.value
        await reading.value
    }
}


extension SSHDriverTests {
    /// The upstream retry contract, using a real plain SSH connection and the fixture sshd's actual loss/restart.
    func testARetryChecksAPlainLink() async throws {
        var record = ResilienceFixture.host("studio")
        record.helper = false
        let fixture = try await TestSupport.fixtureSessions([record])
        let host = fixture.ordered[0].host
        guard case .key(let key) = host.auth else { return XCTFail("The fixture needs its key") }
        let material = try await fixture.keys.material(for: key)
        let (retries, retry) = AsyncStream<Void>.makeStream()
        let context = HostSessionContext(verifyHostKey: { _ in true }, key: { material }, password: { nil }, retries: retries)
        let logins = Recorder<AppHelper.Host>()
        let driver = MobileHostSessionDriver(open: { host, context in
            let opened = try await MobileHostSessionDriver.login(host, context: context)
            logins.append(opened)
            return opened
        })
        let events = Recorder<HostSessionEvent>()
        let run = try driver.run(host, context: context)
        let reading = Task { for await event in run.events { events.append(event) } }
        addTeardownBlock {
            run.task.cancel(); reading.cancel()
            await run.task.value; await reading.value
            try await TestSupport.ask("start-sshd")
        }
        let plains = { events.values.filter { if case .plain(reason: nil, shells: _) = $0 { true } else { false } }.count }
        try await TestSupport.eventually { plains() == 1 }
        let first = try XCTUnwrap(logins.values.first)
        let start = AppHelper.asked.withLock { $0.count }
        retry.yield()
        try await TestSupport.eventually {
            AppHelper.asked.withLock { $0.dropFirst(start).filter {
                if $0.route == first.route, case .ssh(.host) = $0.command { true } else { false }
            }.count } == 1
        }
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(logins.values.count, 1, "it answered: kept")
        XCTAssertFalse(events.values.contains { if case .link(.reconnecting) = $0 { true } else { false } })

        try await TestSupport.ask("stop-sshd")
        retry.yield()
        try await TestSupport.eventually {
            events.values.contains { if case .link(.reconnecting) = $0 { true } else { false } }
        }
        let ended = try? await AppHelper.call(Api.Commands.SshHost.self, .init(), route: first.route)
        XCTAssertNil(ended, "the silent connection is closed")
        try await TestSupport.ask("start-sshd")
        retry.yield()
        try await TestSupport.eventually { plains() == 2 }
        XCTAssertEqual(logins.values.count, 2, "a new connection, plain again")
        XCTAssertNotEqual(try XCTUnwrap(logins.values.last).route, first.route)
        _ = try await AppHelper.call(Api.Commands.SshHost.self, .init(), route: try XCTUnwrap(logins.values.last).route)
    }
}


extension SSHDriverTests {
    func testLoginFailuresStayRefusalsAndALossReconnects() async throws {
        let fixture = try await TestSupport.fixtureSessions([ResilienceFixture.host("studio")])
        let host = fixture.ordered[0].host
        guard case .key(let key) = host.auth else { return XCTFail("The fixture needs its key") }
        let material = try await fixture.keys.material(for: key)
        addTeardownBlock {
            try await TestSupport.ask("authorize", text: "allow")
            try await TestSupport.ask("start-sshd")
        }
        // The old scripted transport's authentication/host-key errors are now the real helper's refusals.
        for (trust, reason) in [(false, "The host key was not trusted."), (true, "SSH authentication refused")] {
            try await TestSupport.ask("authorize", text: trust ? "deny" : "allow")
            let context = HostSessionContext(verifyHostKey: { _ in trust }, key: { material }, password: { nil },
                                             retries: AsyncStream { $0.finish() })
            let events = Recorder<HostSessionEvent>()
            let run = try MobileHostSessionDriver().run(host, context: context)
            let reading = Task { for await event in run.events { events.append(event) } }
            defer { run.task.cancel(); reading.cancel() }
            try await TestSupport.eventually {
                events.values.contains { if case .link(.failed) = $0 { true } else { false } }
            }
            let expected = HostConnectionPolicy.describe(HelperFailure(code: "refused", message: reason))
            XCTAssertTrue(events.values.contains { if case .link(.failed(let why)) = $0 { why == expected } else { false } })
            XCTAssertFalse(events.values.contains { if case .plain = $0 { true } else { false } })
            XCTAssertFalse(events.values.contains { if case .link(.reconnecting) = $0 { true } else { false } })
            run.task.cancel(); await run.task.value
            reading.cancel(); await reading.value
        }

        try await TestSupport.ask("authorize", text: "allow")
        try await TestSupport.ask("stop-sshd")
        let context = HostSessionContext(verifyHostKey: { _ in true }, key: { material }, password: { nil },
                                         retries: AsyncStream { $0.finish() })
        let events = Recorder<HostSessionEvent>()
        let run = try MobileHostSessionDriver().run(host, context: context)
        let reading = Task { for await event in run.events { events.append(event) } }
        addTeardownBlock {
            run.task.cancel(); reading.cancel()
            await run.task.value; await reading.value
        }
        try await TestSupport.eventually {
            events.values.contains { if case .link(.reconnecting) = $0 { true } else { false } }
        }
        XCTAssertFalse(events.values.contains { if case .plain = $0 { true } else { false } })
        XCTAssertFalse(events.values.contains { if case .link(.failed) = $0 { true } else { false } })
    }
}


extension SSHDriverTests {
    /// The old echo probe now uses ssh.host on a real helper route; an ended carrier must answer as lost promptly.
    func testTheLivenessProbe() async throws {
        let fixture = try await TestSupport.fixtureSessions([ResilienceFixture.host("studio")])
        let host = fixture.ordered[0].host
        guard case .key(let key) = host.auth else { return XCTFail("The fixture needs its key") }
        let material = try await fixture.keys.material(for: key)
        let (retries, retry) = AsyncStream<Void>.makeStream()
        // Opt out of UDP for this carrier-loss check: the independent UDP connection may correctly survive SSH ending.
        let context = HostSessionContext(capabilities: HelperGrant.capabilities.filter { $0 != Api.PermissionCapabilityNames.udp },
                                         verifyHostKey: { _ in true }, key: { material }, password: { nil }, retries: retries)
        let logins = Recorder<AppHelper.Host>()
        let driver = MobileHostSessionDriver(open: { host, context in
            let opened = try await MobileHostSessionDriver.login(host, context: context)
            logins.append(opened)
            return opened
        })
        let events = Recorder<HostSessionEvent>()
        let run = try driver.run(host, context: context)
        let reading = Task { for await event in run.events { events.append(event) } }
        addTeardownBlock {
            run.task.cancel(); reading.cancel()
            await run.task.value; await reading.value
            try await TestSupport.ask("start-sshd")
        }
        try await TestSupport.eventually(timeout: .seconds(30)) {
            events.values.contains { if case .ready = $0 { true } else { false } }
        }
        let opened = try XCTUnwrap(logins.values.first)
        let alive = (try? await AppHelper.call(Api.Commands.SshHost.self, .init(), route: opened.route)) != nil
        XCTAssertTrue(alive)
        let start = AppHelper.asked.withLock { $0.count }
        retry.yield()
        try await TestSupport.eventually {
            AppHelper.asked.withLock { $0.dropFirst(start).contains {
                if $0.route == opened.route, case .ssh(.host) = $0.command { true } else { false }
            } }
        }
        XCTAssertEqual(logins.values.count, 1, "the live helper answers without reconnecting")

        try await TestSupport.ask("stop-sshd")
        try await TestSupport.eventually {
            events.values.contains { if case .link(.reconnecting) = $0 { true } else { false } }
        }
        let started = ContinuousClock.now
        let dead = (try? await AppHelper.call(Api.Commands.SshHost.self, .init(), route: opened.route)) != nil
        XCTAssertFalse(dead)
        XCTAssertLessThan(ContinuousClock.now - started, .seconds(2))
    }
}


extension SSHDriverTests {
    /// A real exec refusal still leaves ordinary SSH alive; a retry keeps that same connection.
    func testARefusedProbeKeepsAPlainLink() async throws {
        try await TestSupport.ask("bootstrap-fault", text: "refuse")
        addTeardownBlock { try await TestSupport.ask("bootstrap-fault") }
        let fixture = try await TestSupport.fixtureSessions([ResilienceFixture.host("studio")])
        let host = fixture.ordered[0].host
        guard case .key(let key) = host.auth else { return XCTFail("The fixture needs its key") }
        let material = try await fixture.keys.material(for: key)
        let (retries, retry) = AsyncStream<Void>.makeStream()
        let context = HostSessionContext(verifyHostKey: { _ in true }, key: { material }, password: { nil }, retries: retries)
        let logins = Recorder<AppHelper.Host>()
        let driver = MobileHostSessionDriver(open: { host, context in
            let opened = try await MobileHostSessionDriver.login(host, context: context)
            logins.append(opened)
            return opened
        })
        let events = Recorder<HostSessionEvent>()
        let run = try driver.run(host, context: context)
        let reading = Task { for await event in run.events { events.append(event) } }
        addTeardownBlock { run.task.cancel(); reading.cancel(); await run.task.value; await reading.value }
        try await TestSupport.eventually(timeout: .seconds(30)) {
            events.values.contains { if case .plain = $0 { true } else { false } }
        }
        let event = try XCTUnwrap(events.values.first { if case .plain = $0 { true } else { false } })
        guard case .plain(let why, _) = event else { return XCTFail("Expected ordinary SSH") }
        XCTAssertEqual(why, "the host refused commands: Some(Status(1)): exec request refused")
        let opened = try XCTUnwrap(logins.values.first)
        let start = AppHelper.asked.withLock { $0.count }
        retry.yield()
        try await TestSupport.eventually {
            AppHelper.asked.withLock { $0.dropFirst(start).filter {
                if $0.route == opened.route, case .ssh(.host) = $0.command { true } else { false }
            }.count } == 1
        }
        let answer = try? await AppHelper.call(Api.Commands.SshHost.self, .init(), route: opened.route)
        XCTAssertNotNil(answer, "a refusal is an answer: kept")
        XCTAssertEqual(logins.values.count, 1)
        XCTAssertFalse(events.values.contains { if case .link(.reconnecting) = $0 { true } else { false } })
    }

    /// The upstream lost-helper/probe cases use a real command held by the private sshd, then a real disconnect.
    func testAChannelEndingWithTheConnectionIsNotAHelperFailure() async throws {
        addTeardownBlock { try await TestSupport.ask("bootstrap-fault") }
        let fixture = try await TestSupport.fixtureSessions([ResilienceFixture.host("studio")])
        let host = fixture.ordered[0].host
        guard case .key(let key) = host.auth else { return XCTFail("The fixture needs its key") }
        let material = try await fixture.keys.material(for: key)
        let context = HostSessionContext(verifyHostKey: { _ in true }, key: { material }, password: { nil },
                                         retries: AsyncStream { $0.finish() })
        for held in ["hold-helper", "hold-probe"] {
            try await TestSupport.ask("bootstrap-fault", text: held)
            let events = Recorder<HostSessionEvent>()
            let run = try MobileHostSessionDriver().run(host, context: context)
            let reading = Task { for await event in run.events { events.append(event) } }
            do {
                // The fixture waits for the actual exec request before dropping its SSH connection.
                try await TestSupport.ask("bootstrap-fault", text: "drop")
                try await TestSupport.eventually(timeout: .seconds(30)) {
                    events.values.contains { if case .link(.reconnecting) = $0 { true } else { false } }
                }
                XCTAssertFalse(events.values.contains { if case .plain = $0 { true } else { false } },
                               "no plain notice for a connection that went: \(held)")
            } catch {
                run.task.cancel(); reading.cancel(); await run.task.value; await reading.value
                throw error
            }
            run.task.cancel(); reading.cancel(); await run.task.value; await reading.value
            try await TestSupport.ask("bootstrap-fault")
        }
        try await TestSupport.ask("bootstrap-fault", text: "helper-exit")
        let logins = Recorder<AppHelper.Host>()
        let driver = MobileHostSessionDriver(open: { host, context in
            let opened = try await MobileHostSessionDriver.login(host, context: context)
            logins.append(opened)
            return opened
        })
        let events = Recorder<HostSessionEvent>()
        let run = try driver.run(host, context: context)
        let reading = Task { for await event in run.events { events.append(event) } }
        addTeardownBlock { run.task.cancel(); reading.cancel(); await run.task.value; await reading.value }
        try await TestSupport.eventually(timeout: .seconds(30)) {
            events.values.contains { if case .plain = $0 { true } else { false } }
        }
        let event = try XCTUnwrap(events.values.first { if case .plain = $0 { true } else { false } })
        guard case .plain(let reason, _) = event else { return XCTFail("Expected ordinary SSH") }
        XCTAssertEqual(reason, "the helper stopped before it answered (exit status 1): dispatch-helper: cannot open the socket folder")
        let opened = try XCTUnwrap(logins.values.first)
        let answer = try? await AppHelper.call(Api.Commands.SshHost.self, .init(), route: opened.route)
        XCTAssertNotNil(answer, "the connection answered: the helper's failure")
        XCTAssertEqual(logins.values.count, 1, "kept the same real connection")
        XCTAssertFalse(events.values.contains { if case .link(.reconnecting) = $0 { true } else { false } })
    }
}


extension SSHDriverTests {
    /// The upstream phone hello opts in to both tmux policies, and to trees without `busy`; assert on the real shared-layer request.
    func testMuxRequestsThePhonesTopologyAndSizingPolicies() async throws {
        let host = try await TestSupport.open()
        let start = AppHelper.asked.withLock { $0.count }
        let object = try await Mux.backends(route: host.route) { _ in }
        defer { Mux.close(object, route: host.route) }
        let requests: [Api.MuxOpenParams] = AppHelper.asked.withLock { Array($0.dropFirst(start)) }.compactMap {
            if case .mux(.open(let params)) = $0.command { return params }
            return nil
        }
        let request = try XCTUnwrap(requests.first { $0.object == object.id })
        XCTAssertEqual(request.features, ["sizes.steady", "topology.bound", "busy.omitted"])
    }

    // MARK: Ready (upstream ReadyGate, restored in MobileHostSessionDriver: `.ready` waits for the first topology)

    /// `.ready` waits for the followed multiplexer's first topology and later ones are held until it went out.
    func testReadyWaitsForTheFirstTopologyAndPassesLaterOnes() async {
        let first = HostFixture.topology(), second = HostFixture.topology([.init(name: "x", cwd: "/x", tabs: 1, agents: 0)])
        let gate = ReadyGate()
        let offering = Task.detached {
            try? await Task.sleep(for: .milliseconds(50))
            XCTAssertFalse(gate.offer(first))
            XCTAssertFalse(gate.offer(second), "held until .ready went out")
        }
        let got = await gate.first(timeout: .seconds(5))
        XCTAssertEqual(got, first)
        // Both offers made before the gate opens (the first resumes the waiter before the second arrives).
        await offering.value
        XCTAssertEqual(gate.open(), .topology(second))
        XCTAssertTrue(gate.offer(first), "open: the caller yields it")

        let empty = ReadyGate()
        let none = await empty.first(timeout: .milliseconds(30))
        XCTAssertNil(none, "no topology yet: ready without one")
        XCTAssertNil(empty.open())
    }

    /// A first topology that arrives after the wait expired but before the gate opens is not lost: `.ready` went out
    /// without it, so opening hands it over.
    func testATopologyArrivingJustAfterTheWaitIsNotLost() async {
        let topology = HostFixture.topology()
        let gate = ReadyGate()
        let none = await gate.first(timeout: .milliseconds(10))
        XCTAssertNil(none)
        XCTAssertFalse(gate.offer(topology), "still closed")
        XCTAssertEqual(gate.open(), .topology(topology))
        XCTAssertNil(gate.open())
    }

    /// A disconnect cancels the drive loop while it waits for the first topology: the wait ends at once, so the link
    /// does not outlive `disconnect()` by the rest of the 2 s.
    func testCancellingTheWaitForTheFirstTopologyEndsItAtOnce() async {
        let gate = ReadyGate()
        let started = ContinuousClock.now
        let waiting = Task { await gate.first(timeout: .seconds(30)) }
        try? await Task.sleep(for: .milliseconds(20))
        waiting.cancel()
        let first = await waiting.value
        XCTAssertNil(first)
        XCTAssertLessThan(ContinuousClock.now - started, .seconds(1))
        let already = Task { await gate.first(timeout: .seconds(30)) }
        already.cancel()
        let again = await already.value
        XCTAssertNil(again, "an expired gate answers at once")
    }

    /// The helper saying it has no backend (no tmux server) ends the wait at once: `.ready` goes out without a topology
    /// and `.noBackend` right after it, so the host's kept spaces go; once open, the caller yields it itself.
    func testNoBackendEndsTheWaitAndFollowsReady() async {
        let gate = ReadyGate()
        let started = ContinuousClock.now
        let telling = Task.detached {
            try? await Task.sleep(for: .milliseconds(20))
            XCTAssertFalse(gate.none())
        }
        let first = await gate.first(timeout: .seconds(5))
        XCTAssertNil(first)
        XCTAssertLessThan(ContinuousClock.now - started, .seconds(2), "no wait for the timeout")
        await telling.value
        XCTAssertEqual(gate.open(), ReadyGate.Pending.noBackend)
        XCTAssertTrue(gate.none(), "open: the caller yields .noBackend")

        let later = ReadyGate()
        XCTAssertFalse(later.offer(HostFixture.topology()))
        XCTAssertFalse(later.none(), "the server went away before ready went out")
        let kept = await later.first(timeout: .seconds(5))
        XCTAssertEqual(kept, HostFixture.topology())
        XCTAssertEqual(later.open(), ReadyGate.Pending.noBackend, "the kept first snapshot is followed by its end")
    }

}

extension SSHDriverTests {
    /// Upstream aa2ec15 HostSessionTests testNotificationPaceGoesToEveryConnectionThatAcceptsIt, on the live fixture
    /// (what the app asked is AppHelper.asked): `notificationPace` reaches the connected host's helper (`chat.pace` on its
    /// route) when it changes, once per change and in order, at most 600 s; a new connection gets it once ready, as the
    /// last one had it; a helper starts unpaced, so nothing goes while it is nil. No policy sets it (main ruling A).
    /// Ours: every helper of protocol v1 knows chat.pace (upstream's older helper case has none).
    func testNotificationPaceGoesToEveryConnectionInOrder() async throws {
        let record = ResilienceFixture.host("studio")
        let fixture = try await TestSupport.fixtureSessions([record])
        let session = try XCTUnwrap(fixture.session(record.id))
        let start = AppHelper.asked.withLock { $0.count }
        session.connectByUser()
        try await TestSupport.eventually { session.link == .connected }
        let first = try XCTUnwrap(session.route)
        let paces = { (route: UInt64) in AppHelper.asked.withLock { Array($0.dropFirst(start)) }.compactMap { ask -> UInt64? in
            guard case .chat(.pace(let pace)) = ask.command, ask.route == route, !ask.refused else { return nil }
            return pace.ms
        } }
        XCTAssertEqual(paces(first), [], "a helper starts unpaced: nothing to send")
        session.notificationPace = .seconds(15)
        session.notificationPace = nil
        session.notificationPace = .milliseconds(2_500)
        session.notificationPace = .milliseconds(2_500)
        session.notificationPace = .seconds(3_600)
        try await TestSupport.eventually(diagnostic: "\(paces(first))") { paces(first).count == 4 }
        XCTAssertEqual(paces(first), [15_000, 0, 2_500, 600_000], "in order, once per change, at most what the helper takes")
        session.park()
        session.connectByUser()
        try await TestSupport.eventually { session.link == .connected && session.route != nil && session.route != first }
        let next = try XCTUnwrap(session.route)
        try await TestSupport.eventually(diagnostic: "\(paces(next))") { paces(next).count == 1 }
        XCTAssertEqual(paces(next), [600_000], "the new helper is paced as the last one was")
    }
}

extension SSHDriverTests {
    /// What the driver yielded, comparable.
    enum Seen: Equatable, Sendable {
        case link(HostLinkState)
        case ready
        case plain(String?)
        case other
    }

    private func host(helper: Bool = true) -> HostRecord {
        HostRecord(name: "studio", address: "studio.local", user: "alex", auth: .password, helper: helper)
    }

    private func refusalContext(retries: AsyncStream<Void>) -> HostSessionContext {
        HostSessionContext(verifyHostKey: { _ in true }, key: { nil }, password: { nil }, retries: retries)
    }

    /// The old scripted login shape, at the typed driver's ssh.open injection point. No legacy transport is started.
    private func run(_ host: HostRecord,
                     login: @escaping @Sendable (HostRecord, HostSessionContext, Void, Void, Void, Void) async throws -> AppHelper.Host)
        -> (events: Recorder<Seen>, unused: Void, task: Task<Void, Never>) {
        let driver = MobileHostSessionDriver(open: { host, context in try await login(host, context, (), (), (), ()) })
        let events = Recorder<Seen>()
        let task = Task {
            do {
                let session = try driver.run(host, context: refusalContext(retries: AsyncStream { $0.finish() }))
                defer { session.task.cancel() }
                for await event in session.events {
                    switch event {
                    case .link(let link): events.append(.link(link))
                    case .ready: events.append(.ready)
                    case .plain(let reason, _): events.append(.plain(reason))
                    default: events.append(.other)
                    }
                }
            } catch { XCTFail("The typed driver failed to start: \(error)") }
        }
        return (events, (), task)
    }

    private func plain(_ events: Recorder<Seen>) -> String?? {
        for case .plain(let reason) in events.values { return .some(reason) }
        return nil
    }

    private func reconnected(_ events: Recorder<Seen>) -> Bool {
        events.values.contains { if case .link(.reconnecting) = $0 { true } else { false } }
    }

    private func failed(_ events: Recorder<Seen>) -> Bool {
        events.values.contains { if case .link(.failed) = $0 { true } else { false } }
    }

    /// A server that offers nothing the engine accepts (too old for a safe connection, or no algorithm in common) fails
    /// every connection the same way: a final failure showing its sentence, never retried. Other protocol errors retry.
    func testAnIncompatibleServerIsFinal() async throws {
        XCTAssertFalse(HostConnectionPolicy.refused(SSHTransportError.protocolError("packet: integrity")))
        let refusal = SSHTransportError.incompatibleServer(
            "The server's SSH is too old for a safe connection (it offers chacha20-poly1305@openssh.com without strict "
                + "key exchange); update the SSH server.")
        XCTAssertTrue(HostConnectionPolicy.refused(refusal))
        let (events, _, task) = run(host(), login: { _, _, _, _, _, _ in throw refusal })
        defer { task.cancel() }
        try await TestSupport.eventually(diagnostic: "\(events.values)") { failed(events) }
        XCTAssertTrue(events.values.contains(.link(.failed(try XCTUnwrap(refusal.errorDescription)))), "\(events.values)")
        XCTAssertFalse(reconnected(events))
        XCTAssertNil(plain(events))
    }
}
