import DispatchWire
import Observation
import XCTest
@testable import DispatchMobile

@MainActor
final class HostSessionTests: RecordedCase {

    private typealias Step = ScriptedHostSessionDriver.Step

    private let key = SSHKeyEncoding.string("ssh-ed25519") + SSHKeyEncoding.string(Array(repeating: UInt8(1), count: 32))
    private let otherKey = SSHKeyEncoding.string("ssh-ed25519") + SSHKeyEncoding.string(Array(repeating: UInt8(2), count: 32))

    private func host(_ name: String = "studio", auth: HostRecord.Auth = .password) -> HostRecord {
        HostRecord(name: name, address: name + ".local", user: "alex", auth: auth)
    }

    private func registry(_ driver: ScriptedHostSessionDriver, hosts: [HostRecord] = [], active: Bool = false) -> HostSessions {
        TestSupport.owned(HostSessions(store: HostStore(url: nil, hosts: hosts),
                     keys: KeyStore(url: nil, vault: MemoryVault(), keyProtection: .none, secureEnclaveAvailable: false),
                     knownHosts: KnownHostStore(url: nil), driver: driver, active: active))
    }

    /// Every value `read` gives as it changes, observed as SwiftUI would.
    @MainActor private final class Recorder<Value> {
        private(set) var seen: [Value] = []
        private let read: @MainActor () -> Value
        init(_ read: @escaping @MainActor () -> Value) {
            self.read = read
            track()
        }
        private func track() {
            seen.append(withObservationTracking { read() } onChange: { [weak self] in
                Task { @MainActor in self?.track() }
            })
        }
    }

    private func steps(_ steps: [Step]) -> ScriptedHostSessionDriver { ScriptedHostSessionDriver { _ in steps } }

    func testConnectRunsThroughTheLinkStatesToConnected() async throws {
        let driver = ScriptedHostSessionDriver()
        let session = registry(driver, hosts: [host()]).ordered[0]
        let links = Recorder { session.link }
        XCTAssertEqual(session.link, .disconnected)
        session.connect()
        try await TestSupport.eventually { session.latency != nil }
        XCTAssertEqual(links.seen.first, .disconnected)
        XCTAssertEqual(links.seen.last, .connected)
        XCTAssertNotNil(session.route)
        XCTAssertEqual(session.machine?.identity?.osLabel, "macOS 26.1")
        XCTAssertEqual(session.multiplexers.map(\.name), ["tmux"])
        XCTAssertEqual(session.multiplexerLine, "tmux 3.7")
        XCTAssertEqual(session.latency, .microseconds(160), "The spike's loopback ping")
        XCTAssertEqual(session.topology?.tree.sessions.map(\.name), ["docs", "billing"])

        session.disconnect()
        XCTAssertEqual(session.link, .disconnected)
        XCTAssertNil(session.route, "The client exists only while connected")
        XCTAssertNil(session.latency)
        XCTAssertNotNil(session.topology, "The last topology stays for the host's labels")
    }

    /// The client, hello and multiplexers arrive with `.connected` in one update: no observer sees a connected
    /// session without its client.
    func testConnectedNeverShowsWithoutItsClient() async throws {
        let session = try await TestSupport.fixtureSessions([host()]).ordered[0]
        let states = Recorder { (link: session.link, client: session.route != nil) }
        session.connect()
        try await TestSupport.eventually { session.link == .connected }
        XCTAssertFalse(states.seen.contains { $0.link == .connected && !$0.client })
        XCTAssertTrue(states.seen.contains { $0.link == .connected && $0.client })
    }

    func testReconnectDropsTheClientAndRetryNowWakesTheDriver() async throws {
        let ready = Step.ready(machine: HostFixture.machine(), backends: HostFixture.backends(["herdr", "tmux"], versions: ["herdr": "0.9.3"]), topology: nil)
        let since = Date()
        let driver = steps([.event(.link(.connecting)), ready,
                            .event(.link(.reconnecting(attempt: 1, since: since))), .awaitRetry,
                            .event(.link(.connecting)), ready, .hold])
        let session = registry(driver, hosts: [host()]).ordered[0]
        session.connect()
        try await TestSupport.eventually { session.link == .reconnecting(attempt: 1, since: since) }
        XCTAssertNil(session.route)
        XCTAssertEqual(session.multiplexerLine, "herdr 0.9.3", "herdr is preferred when both are installed")
        session.retryNow()
        try await TestSupport.eventually { session.link == .connected }
        XCTAssertNotNil(session.route)
        XCTAssertEqual(driver.runs(session.id), 1, "Retry wakes the same run rather than starting another")
    }

    /// A host without the helper (plain SSH): connected in one update with a shell opener and nothing of a helper (no
    /// client, multiplexer line, latency or spaces).
    func testAPlainConnectionIsConnectedWithShellsOnly() async throws {
        var record = host()
        record.helper = false
        let session = try await TestSupport.fixtureSessions([record]).ordered[0]
        let states = Recorder { (link: session.link, opener: session.shellOpener != nil, mode: session.mode) }
        XCTAssertNil(session.mode)
        session.connect()
        try await TestSupport.eventually { session.link == .connected }
        XCTAssertEqual(session.mode, .plain(reason: nil))
        XCTAssertTrue(session.isPlain)
        XCTAssertTrue(session.link.isConnected)
        XCTAssertNil(session.route)
        XCTAssertNil(session.machine)
        XCTAssertNil(session.multiplexerLine)
        XCTAssertNil(session.topology)
        XCTAssertFalse(states.seen.contains { $0.link == .connected && (!$0.opener || $0.mode == nil) },
                       "the mode and opener come with .connected in one update")
        try await Task.sleep(for: .milliseconds(30))
        XCTAssertNil(session.latency, "no helper to ping")

        let pane = try await XCTUnwrap(session.shellOpener).open()
        let opener = try XCTUnwrap(session.shellOpener as? RouteShellOpener)
        let tree = try await Mux.backends(route: opener.route)
        XCTAssertTrue(tree.backends.contains { $0.id == opener.backend && $0.kind == .native })
        await opener.close(pane)

        await session.disconnect().value
        XCTAssertNil(session.mode)
        XCTAssertNil(session.shellOpener)
    }

    /// A helper that could not start leaves the connection plain with its reason. Each connection decides again: the
    /// mode goes with the link and the next connection sets it, a helper one when the host was fixed meanwhile.
    func testEachConnectionDecidesItsMode() async throws {
        let reason = "SSH integration requires Linux on ARM64 or x86-64, or macOS on Apple silicon."
        let ready = Step.ready(machine: HostFixture.machine(), backends: HostFixture.backends(["tmux"], versions: ["tmux": "3.7"]), topology: HostFixture.topology())
        let driver = steps([.plain(reason: reason), .awaitRetry,
                            .event(.link(.reconnecting(attempt: 0, since: Date()))), .awaitRetry,
                            ready, .awaitRetry,
                            .event(.link(.reconnecting(attempt: 0, since: Date()))), .awaitRetry,
                            .plain(reason: nil), .hold])
        let session = registry(driver, hosts: [host()]).ordered[0]
        let cache = HostCache(url: nil)
        session.connect()
        try await TestSupport.eventually { session.link == .connected }
        XCTAssertEqual(session.mode, .plain(reason: reason))
        XCTAssertNotNil(session.shellOpener)

        session.retryNow()
        try await TestSupport.eventually { session.link.isPending }
        XCTAssertNil(session.mode, "no connection, no mode")
        XCTAssertNil(session.shellOpener)
        XCTAssertFalse(session.link.isConnected)

        session.retryNow()
        try await TestSupport.eventually { session.link == .connected }
        XCTAssertEqual(session.mode, .helper)
        XCTAssertNotNil(session.route)
        XCTAssertNil(session.shellOpener)
        XCTAssertEqual(session.multiplexerLine, "tmux 3.7")
        cache.record(session)
        XCTAssertNotNil(cache.entry(session.id)?.topology)

        session.retryNow()
        try await TestSupport.eventually { session.link.isPending }
        XCTAssertNil(session.mode)
        session.retryNow()
        try await TestSupport.eventually { session.mode == .plain(reason: nil) }
        XCTAssertEqual(session.link, .connected)
        XCTAssertNil(session.route)
        XCTAssertNil(session.topology, "the last helper's spaces are not there without one")
        XCTAssertNil(session.multiplexerLine, "the kept hello names no multiplexer now")
        XCTAssertNotNil(session.machine, "kept for the host's labels")
        cache.record(session)
        XCTAssertNil(cache.entry(session.id)?.topology, "nor are they kept for the next launch")
        XCTAssertNotNil(cache.entry(session.id)?.machine)
        XCTAssertEqual(driver.runs(session.id), 1, "one run: the decisions are per connection")
    }

    /// The Helper switch: off on a connection that is already plain keeps it (its shells live on); on, or off while on the
    /// helper, starts a new run that decides again.
    func testTheHelperSwitchReconnectsUnlessAlreadyPlain() async throws {
        addTeardownBlock { try await TestSupport.ask("platform") }
        try await TestSupport.ask("platform", text: "Unknown")
        let start = AppHelper.asked.withLock { $0.count }
        func opens() -> Int {
            AppHelper.asked.withLock { Array($0.dropFirst(start)) }.filter {
                if case .ssh(.open) = $0.command { return true }
                return false
            }.count
        }
        let sessions = try await TestSupport.fixtureSessions([host()], active: true)
        let session = sessions.ordered[0]
        try await TestSupport.eventually { session.mode == .plain(reason: "the helper runs on Linux or macOS on ARM64 or x86-64") }
        let opener = try XCTUnwrap(session.shellOpener)
        sessions.setHelper(false, host: session.id)
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(opens(), 1, "no reconnect")
        XCTAssertEqual(session.link, .connected)
        XCTAssertEqual(session.shellOpener?.route, opener.route)
        XCTAssertFalse(session.host.helper)
        sessions.setHelper(true, host: session.id)
        try await TestSupport.eventually { opens() == 2 }
        try await TestSupport.eventually { session.mode == .plain(reason: "the helper runs on Linux or macOS on ARM64 or x86-64") }
        session.disconnect()
        try await TestSupport.ask("platform")

        let before = opens()
        let other = try await TestSupport.fixtureSessions([host("ai")], active: true)
        let onHelper = other.ordered[0]
        try await TestSupport.eventually { onHelper.mode == .helper }
        other.setHelper(false, host: onHelper.id)
        try await TestSupport.eventually { onHelper.mode == .plain(reason: nil) }
        XCTAssertEqual(opens() - before, 2, "off while on the helper: a new run, plain")
        XCTAssertNil(onHelper.topology)
    }

    /// A plain connection records its connection time, as a helper's hello does.
    func testAPlainConnectionSavesTheConnectionTime() async throws {
        var record = host()
        record.helper = false
        let sessions = try await TestSupport.fixtureSessions([record], active: true)
        let session = sessions.ordered[0]
        XCTAssertNil(sessions.store.record(session.id)?.lastConnected)
        try await TestSupport.eventually { session.isPlain }
        XCTAssertNotNil(sessions.store.record(session.id)?.lastConnected)
        XCTAssertNotNil(session.host.lastConnected)
    }

    /// The launch cache's spaces go when the host connects plain, as with no backend; a restore after that is ignored.
    func testAPlainConnectionClearsTheRestoredSpaces() async throws {
        addTeardownBlock { try await TestSupport.ask("platform") }
        try await TestSupport.ask("platform", text: "Unknown")
        let session = try await TestSupport.fixtureSessions([host()]).ordered[0]
        session.restore(machine: HostFixture.machine(), multiplexers: HostFixture.backends(["tmux"], versions: ["tmux": "3.7"]).multiplexers,
                        following: "tmux", topology: HostFixture.topology())
        XCTAssertEqual(session.spacesMultiplexer, "tmux")
        XCTAssertEqual(session.multiplexerLine, "tmux 3.7")
        session.connect()
        try await TestSupport.eventually { session.link == .connected }
        XCTAssertNil(session.topology)
        XCTAssertFalse(session.topologyIsLive)
        XCTAssertNil(session.spacesMultiplexer)
        XCTAssertNil(session.multiplexerLine)
        session.restore(machine: HostFixture.machine(), multiplexers: Api.MuxBackends().multiplexers, following: "tmux", topology: HostFixture.topology())
        XCTAssertNil(session.topology, "a plain connection takes no cached spaces")
    }

    func testFailureEndsTheRunAndRetryStartsAnother() async throws {
        let sessions = try await TestSupport.fixtureSessions([host()], trusted: false)
        let session = sessions.ordered[0]
        let links = Recorder { session.link }
        session.connect()
        try await TestSupport.eventually { sessions.trustRequest != nil }
        sessions.resolve(try XCTUnwrap(sessions.trustRequest), trust: false)
        try await TestSupport.eventually { session.link == .failed("The host key was not trusted.") }
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(session.link, .failed("The host key was not trusted."), "A failure stays until the user or a retry acts")
        session.retryNow()
        try await TestSupport.eventually { sessions.trustRequest != nil }
        sessions.resolve(try XCTUnwrap(sessions.trustRequest), trust: false)
        try await TestSupport.eventually { links.seen.filter { if case .failed = $0 { true } else { false } }.count == 2 }
    }

    func testMultiplexerPreference() async throws {
        let driver = steps([.ready(machine: HostFixture.machine(), backends: HostFixture.backends(["native", "herdr", "tmux"], versions: ["tmux": "3.7"]), topology: nil), .hold])
        var record = host()
        record.multiplexer = .tmux
        let sessions = registry(driver, hosts: [record])
        let session = sessions.ordered[0]
        session.connect()
        try await TestSupport.eventually { session.link == .connected }
        XCTAssertEqual(session.multiplexers.map(\.name), ["herdr", "tmux"], "native is never a space source")
        XCTAssertEqual(session.multiplexerLine, "tmux 3.7")
        record.multiplexer = .automatic
        sessions.update(record)
        XCTAssertTrue(sessions.ordered[0] === session, "A preference change keeps the connection")
        XCTAssertEqual(session.multiplexerLine, "herdr")
    }

    func testNoMultiplexerSaysNone() async throws {
        let session = try await withoutMultiplexer()

        XCTAssertNil(session.multiplexerLine, "Unknown before the host was reached")
        session.connect()
        try await TestSupport.eventually { session.link == .connected }
        XCTAssertEqual(session.multiplexerLine, "none")
    }

    func testCancelledTrustFailsTheConnection() async throws {
        let sessions = try await TestSupport.fixtureSessions([host()], trusted: false)
        let (live, hostKey) = (try await TestSupport.world().live, try await TestSupport.fixtureHostKey())
        let session = sessions.ordered[0]
        session.connect()
        try await TestSupport.eventually { sessions.trustRequest != nil }
        sessions.resolve(try XCTUnwrap(sessions.trustRequest), trust: false)
        try await TestSupport.eventually { if case .failed = session.link { true } else { false } }
        XCTAssertEqual(session.link, .failed("The host key was not trusted."))
        XCTAssertEqual(sessions.knownHosts.verify(host: live.host, port: Int(live.port), algorithm: hostKey.algorithm, key: hostKey.key), .unknown)
        XCTAssertTrue(sessions.trustRequests.isEmpty)
    }

    func testDisconnectWithdrawsAnOpenQuestion() async throws {
        let sessions = try await TestSupport.fixtureSessions([host()], trusted: false)
        let session = sessions.ordered[0]
        session.connect()
        try await TestSupport.eventually { sessions.trustRequest != nil }
        await session.disconnect().value
        try await TestSupport.eventually { sessions.trustRequests.isEmpty }
    }

    /// The SSH transport asks about the host key and login from tasks that a disconnect does not cancel (the engine's
    /// callbacks): the question still goes when its run ends, and the next run's question replaces it instead of
    /// stacking a second sheet. A changed key shows one sheet however often the network retries.
    func testQuestionsEndWithTheirRunWhateverTheDriversTasks() async throws {
        let offer = HostKeyOffer(host: "studio.local", port: 22, algorithm: "ssh-ed25519", key: key, fingerprint: SSHKeyEncoding.fingerprint(key))
        let driver = DetachedQuestionDriver(offer: offer)
        let sessions = TestSupport.owned(HostSessions(store: HostStore(url: nil, hosts: [host()]),
                                    keys: KeyStore(url: nil, vault: MemoryVault(), keyProtection: .none, secureEnclaveAvailable: false),
                                    knownHosts: KnownHostStore(url: nil), driver: driver, active: false))
        let session = sessions.ordered[0]
        session.connect()
        try await TestSupport.eventually { sessions.trustRequests.count == 1 }
        driver.askLogin()
        try await TestSupport.eventually { sessions.trustRequests.count == 1 && sessions.loginPrompts.count == 1 }
        session.disconnect()
        try await TestSupport.eventually { sessions.trustRequests.isEmpty && sessions.loginPrompts.isEmpty }
        try await TestSupport.eventually { driver.answers.count == 2 }
        XCTAssertEqual(Set(driver.answers), ["trust: false", "login: nil"], "The old run's questions were answered as withdrawn")

        // A new run while an old run's question is still up (no disconnect in between): one sheet, the new one.
        session.connect()
        try await TestSupport.eventually { sessions.trustRequests.count == 1 }
        let first = try XCTUnwrap(sessions.trustRequest)
        driver.askAgain()
        try await TestSupport.eventually { sessions.trustRequest?.id != first.id }
        XCTAssertEqual(sessions.trustRequests.count, 1)

        // A changed key fails each retry the same way: still one sheet.
        sessions.knownHosts.trust(host: "studio.local", port: 22, algorithm: "ssh-ed25519", key: otherKey, fingerprint: SSHKeyEncoding.fingerprint(otherKey))
        sessions.resolve(try XCTUnwrap(sessions.trustRequest), trust: false)
        for _ in 0..<3 { driver.askAgain() }
        try await TestSupport.eventually { driver.answers.filter { $0 == "trust: false" }.count >= 6 }
        XCTAssertEqual(sessions.trustRequests.count, 1)
        guard case .mismatch = sessions.trustRequest?.kind else { return XCTFail("\(String(describing: sessions.trustRequest))") }
    }

    /// Asks from detached tasks, as the transport's engine callbacks do; the stream ends only on cancellation.
    private final class DetachedQuestionDriver: HostSessionDriver, @unchecked Sendable {
        let offer: HostKeyOffer
        private let lock = NSLock()
        private var context: HostSessionContext?
        private var recorded: [String] = []
        var answers: [String] { lock.withLock { recorded } }
        init(offer: HostKeyOffer) { self.offer = offer }

        func run(_ host: HostRecord, context: HostSessionContext) -> HostSessionRun {
            lock.withLock { self.context = context }
            askAgain()
            let (stream, continuation) = AsyncStream<HostSessionEvent>.makeStream()
            continuation.yield(.link(.connecting))
            return HostSessionRun(events: stream, task: Task {})
        }

        func askAgain() {
            guard let context = lock.withLock({ self.context }) else { return }
            let offer = offer
            Task.detached { [self] in
                let trusted = await context.verifyHostKey(offer)
                self.lock.withLock { self.recorded.append("trust: \(trusted)") }
            }
        }

        func askLogin() {
            guard let context = lock.withLock({ self.context }) else { return }
            Task.detached { [self] in
                let answers = await context.keyboardInteractive(HostLoginChallenge(name: "", instruction: "", prompts: [.init(text: "Code:", echo: false)]))
                self.lock.withLock { self.recorded.append("login: \(answers.map { "\($0)" } ?? "nil")") }
            }
        }
    }

    /// Two connections to one address and port (two host entries) ask about their keys at the same time; trusting the
    /// first makes the second, different key a mismatch rather than a second first use that would replace it.
    func testTrustingASecondKeyForTheSameAddressIsAMismatch() async throws {
        let first = HostRecord(name: "studio", address: "studio.local", user: "alex", auth: .password)
        let second = HostRecord(name: "studio-root", address: "Studio.local", user: "root", auth: .password)
        let offers = [first.id: HostKeyOffer(host: "studio.local", port: 22, algorithm: "ssh-ed25519", key: key, fingerprint: SSHKeyEncoding.fingerprint(key)),
                      second.id: HostKeyOffer(host: "Studio.local", port: 22, algorithm: "ssh-ed25519", key: otherKey, fingerprint: SSHKeyEncoding.fingerprint(otherKey))]
        let driver = ScriptedHostSessionDriver { host in
            [.hostKey(offers[host.id]!), .ready(machine: HostFixture.machine(), backends: Api.MuxBackends(), topology: nil), .hold]
        }
        let sessions = registry(driver, hosts: [first, second])
        for session in sessions.ordered { session.connect() }
        try await TestSupport.eventually { sessions.trustRequests.count == 2 }
        let requests = sessions.trustRequests
        XCTAssertTrue(requests.allSatisfy { $0.kind == .unknown })
        let firstRequest = try XCTUnwrap(requests.first { $0.hostID == first.id })
        let secondRequest = try XCTUnwrap(requests.first { $0.hostID == second.id })

        sessions.resolve(firstRequest, trust: true)
        try await TestSupport.eventually { sessions.session(first.id)?.link == .connected }
        sessions.resolve(secondRequest, trust: true)

        XCTAssertEqual(sessions.knownHosts.entry(host: "studio.local", port: 22)?.key, key, "The first trusted key stays")
        let secondSession = try XCTUnwrap(sessions.session(second.id))
        try await TestSupport.eventually { if case .failed = secondSession.link { true } else { false } }
        XCTAssertEqual(secondSession.hostKeyMismatch, offers[second.id])
        guard case .mismatch(let trusted)? = sessions.trustRequest?.kind else { return XCTFail("\(String(describing: sessions.trustRequest))") }
        XCTAssertEqual(trusted.key, key)
    }

    func testForegroundConnectsAllAndBackgroundDisconnects() async throws {
        let sessions = try await TestSupport.fixtureSessions([host("a"), host("b")])
        XCTAssertTrue(sessions.ordered.allSatisfy { $0.link == .disconnected })
        sessions.scenePhaseChanged(.active)
        try await TestSupport.eventually { sessions.ordered.allSatisfy { $0.link == .connected } }
        sessions.scenePhaseChanged(.background)
        XCTAssertTrue(sessions.ordered.allSatisfy { $0.link == .disconnected && $0.route == nil })
        sessions.scenePhaseChanged(.inactive)
        XCTAssertTrue(sessions.ordered.allSatisfy { $0.link != .disconnected }, "Coming back connects at once")
        try await TestSupport.eventually { sessions.ordered.allSatisfy { $0.link == .connected } }
    }

    /// An active registry connects in its initializer, so the first frame shows hosts connecting, not offline.
    func testActiveRegistryStartsConnecting() async throws {
        let sessions = try await TestSupport.fixtureSessions([host()], active: true)
        XCTAssertTrue(sessions.active)
        XCTAssertNotNil(sessions.ordered.first)
    }

    // On the live fixture's host, through the app's own driver (TestSupport.fixtureSessions).

    func testUnknownHostKeyAsksAndTrustIsRemembered() async throws {
        let sessions = try await TestSupport.fixtureSessions([host()], trusted: false)
        let hostKey = try await TestSupport.fixtureHostKey()
        let session = sessions.ordered[0]
        session.connect()
        try await TestSupport.eventually { sessions.trustRequest != nil }
        let request = try XCTUnwrap(sessions.trustRequest)
        XCTAssertEqual(request.kind, .unknown)
        XCTAssertEqual(request.hostName, "studio")
        XCTAssertEqual(request.offer.fingerprint, SSHKeyEncoding.fingerprint(hostKey.key))
        XCTAssertEqual(session.link, .connecting, "Nothing proceeds while the question is open")
        sessions.resolve(request, trust: true)
        try await TestSupport.eventually { session.link == .connected }
        XCTAssertEqual(sessions.knownHosts.verify(host: session.host.address, port: session.host.port, algorithm: hostKey.algorithm, key: hostKey.key), .match)

        // The next connection matches without asking.
        session.disconnect()
        session.connect()
        try await TestSupport.eventually { session.link == .connected }
        XCTAssertTrue(sessions.trustRequests.isEmpty)
    }

    func testMismatchIsAHardStopUntilRemoveAndRetry() async throws {
        let sessions = try await TestSupport.fixtureSessions([host()], trusted: false)
        let (session, live, hostKey) = (sessions.ordered[0], try await TestSupport.world().live, try await TestSupport.fixtureHostKey())
        let offer = HostKeyOffer(host: live.host, port: Int(live.port), algorithm: hostKey.algorithm, key: hostKey.key,
                                 fingerprint: SSHKeyEncoding.fingerprint(hostKey.key))
        sessions.knownHosts.trust(host: live.host, port: Int(live.port), algorithm: hostKey.algorithm, key: otherKey,
                                  fingerprint: SSHKeyEncoding.fingerprint(otherKey))
        session.connect()
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "\(session.link)") { if case .failed = session.link { true } else { false } }
        XCTAssertEqual(session.hostKeyMismatch, offer)
        let request = try XCTUnwrap(sessions.trustRequest)
        guard case .mismatch(let trusted) = request.kind else { return XCTFail("\(request.kind)") }
        XCTAssertEqual(trusted.key, otherKey)

        // Trust is not an answer to a mismatch.
        sessions.resolve(request, trust: true)
        XCTAssertEqual(sessions.knownHosts.entry(host: live.host, port: Int(live.port))?.key, otherKey)

        // No new handshake until the user acts: not on a network change, not on foregrounding.
        session.retryNow()
        sessions.setActive(true)
        sessions.networkChanged()
        XCTAssertTrue({ if case .failed = session.link { true } else { false } }(), "the changed key is not asked for again by itself: \(session.link)")
        XCTAssertEqual(session.hostKeyMismatch, offer)

        session.connect()
        try await TestSupport.eventually(timeout: .seconds(20)) { sessions.trustRequest != nil }
        sessions.removeAndRetry(try XCTUnwrap(sessions.trustRequest))
        XCTAssertNil(session.hostKeyMismatch)
        try await TestSupport.eventually(timeout: .seconds(20)) { sessions.trustRequest?.kind == .unknown }
        sessions.resolve(try XCTUnwrap(sessions.trustRequest), trust: true)
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "\(session.link)") { session.link == .connected }
        XCTAssertEqual(sessions.knownHosts.entry(host: live.host, port: Int(live.port))?.key, hostKey.key)
    }

    func testHelloSavesTheOSAndConnectionTime() async throws {
        let sessions = try await TestSupport.fixtureSessions([host()])
        let session = sessions.ordered[0]
        session.connect()
        try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "\(session.link)") { session.link == .connected }
        let saved = try XCTUnwrap(sessions.store.hosts.first)
        // What hello said of this Mac: the helper names its system, the label is the one it gave.
        XCTAssertEqual(saved.system, HostSystem(os: "Darwin", distribution: nil, name: nil))
        XCTAssertEqual(saved.osLabel, try XCTUnwrap(session.machine?.identity?.osLabel))
        XCTAssertNotNil(saved.lastConnected)
        XCTAssertEqual(session.host, saved)
    }

    func testAddingAVerifiedProbeKeepsItsConnection() async throws {
        let sessions = try await TestSupport.fixtureSessions([], active: true)
        let live = try await TestSupport.world().live
        var record = host()
        record.address = live.host
        record.port = Int(live.port)
        record.user = live.user
        record.auth = .key(try XCTUnwrap(sessions.keys.keys.first).id)
        let start = AppHelper.asked.withLock { $0.count }
        let probe = sessions.probe(record)
        probe.connect()
        try await TestSupport.eventually { probe.link == .connected }
        sessions.add(record, probe: probe)
        XCTAssertTrue(sessions.session(record.id) === probe)
        XCTAssertEqual(probe.link, .connected)
        XCTAssertEqual(AppHelper.asked.withLock { Array($0.dropFirst(start)) }.filter {
            if case .ssh(.open) = $0.command { return true }
            return false
        }.count, 1)
    }










































    /// Line three's OS: the helper's label, else the os-release name, else macOS with its version.
    func testOSLabel() {
        let label = HostFixture.machine(label: "macOS 26.1").identity!
        XCTAssertEqual(HostRecord.osLabel(label), "macOS 26.1")
        let linux = HostFixture.machine(os: "Linux", distribution: "ubuntu", osName: "Ubuntu 24.04.1 LTS", label: nil).identity!
        XCTAssertEqual(HostRecord.osLabel(linux), "Ubuntu 24.04.1 LTS")
        XCTAssertEqual(HostRecord.osLabel(HostFixture.machine(label: nil).identity!), "macOS 26.1", "Version without a label")
        XCTAssertEqual(HostRecord.osLabel(HostFixture.machine(label: nil, version: nil).identity!), "macOS")
    }

    /// A connection that reports no backend (no tmux server) clears the kept spaces instead of keeping them forever; a
    /// snapshot that arrives after the link dropped does not count as live.
    func testNoBackendClearsTheKeptSpaces() async throws {
        let ready = Step.ready(machine: HostFixture.machine(), backends: HostFixture.backends(["tmux"]), topology: nil)
        let driver = steps([ready, .awaitRetry, .event(.noBackend),
                            .awaitRetry, .event(.link(.reconnecting(attempt: 1, since: Date()))), .event(.topology(HostFixture.topology())),
                            .hold])
        let session = registry(driver, hosts: [host()]).ordered[0]
        session.restore(machine: HostFixture.machine(), multiplexers: Api.MuxBackends().multiplexers, following: "tmux", topology: HostFixture.topology())
        session.connect()
        try await TestSupport.eventually { session.link == .connected }
        XCTAssertNotNil(session.topology)
        session.retryNow()
        try await TestSupport.eventually { session.topology == nil }
        XCTAssertTrue(session.topologyIsLive, "known now: this connection has no spaces")
        session.retryNow()
        try await TestSupport.eventually { if case .reconnecting = session.link { true } else { false } }
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertNil(session.topology, "a snapshot after the drop belongs to no connection")
        XCTAssertFalse(session.topologyIsLive)
    }

    /// After a reconnect the previous helper's snapshot stays for the rows but is stale next to the new connection until
    /// that connection's first live one (node ids are per helper); the launch cache's never is live (upstream
    /// testAKeptTopologyIsStaleUntilTheConnectionsFirstLiveOne).
    /// A plain host's shell tabs end with their connection and stay as cards; nothing reopens an ended shell, and New tab
    /// goes on numbering (upstream testShellTabsEndWithTheirConnection, real shells over the fixture's sshd).
    func testShellTabsEndWithTheirConnection() async throws {
        var pi = host("pi")
        pi.helper = false
        pi.udp = false
        let hosts = try await TestSupport.fixtureSessions([pi])
        let session = try XCTUnwrap(hosts.session(pi.id))
        let presences = TerminalPresences()
        session.shells.presences = presences
        let before = try await session.shells.newTab()
        XCTAssertNil(before, "no shell before a plain connection")
        session.connect()
        try await TestSupport.eventually { session.link == .connected }
        let start = AppHelper.asked.withLock { $0.count }
        func creates() -> Int { AppHelper.asked.withLock { $0.dropFirst(start).filter { if case .mux(.create) = $0.command { true } else { false } }.count } }
        let exited = try await XCTUnwrapAsync(try await session.shells.newTab())
        let live = try await XCTUnwrapAsync(try await session.shells.newTab())
        XCTAssertEqual(creates(), 2)
        let presence = try XCTUnwrap(presences.presence(session.shells.presenceKey(exited.id)))
        let feed = try XCTUnwrap(presence.feed as? MobilePaneFeed)
        try await TestSupport.eventually { presence.current }
        feed.send(Data("exit 0\n".utf8))
        try await TestSupport.eventually(timeout: .seconds(10)) { session.shells.tab(exited.id)?.state == .ended(0) }

        // The connection ends (the host's sshd goes away), then comes back.
        addTeardownBlock { try await TestSupport.ask("start-sshd") }
        try await TestSupport.ask("stop-sshd")
        try await TestSupport.eventually(timeout: .seconds(10), diagnostic: "link \(session.link)") { session.link.isPending }
        XCTAssertEqual(session.shells.tabs.map(\.state), [.ended(0), .ended(nil)])
        XCTAssertEqual(session.shells.tabs.map(\.id), [exited.id, live.id], "the cards stay")
        try await TestSupport.ask("start-sshd")
        session.retryNow()
        try await TestSupport.eventually(timeout: .seconds(30)) { session.link == .connected }
        XCTAssertEqual(session.shells.tabs.map(\.state), [.ended(0), .ended(nil)])
        // The ended card's segment shows again: its use starts nothing.
        let key = session.shells.presenceKey(live.id)
        presences.retain(key)
        try await TestSupport.eventually { presences.presence(key)?.ended != nil }
        presences.release(key)
        XCTAssertEqual(creates(), 2, "nothing reopens an ended shell")

        let next = try await XCTUnwrapAsync(try await session.shells.newTab())
        XCTAssertEqual(next.number, 3)
        XCTAssertEqual(creates(), 3)
        session.disconnect()
        XCTAssertEqual(session.shells.tab(next.id)?.state, .ended(nil))
    }

    func testAKeptTopologyIsStaleUntilTheConnectionsFirstLiveOne() async throws {
        let first = HostFixture.topology(), second = HostFixture.topology([.init(name: "web", cwd: "/w", tabs: 1, agents: 0)])
        let ready = { (topology: Mux.Tree?) in Step.ready(machine: HostFixture.machine(), backends: HostFixture.backends(["tmux"]), topology: topology) }
        let driver = steps([ready(first), .awaitRetry, .event(.link(.reconnecting(attempt: 1, since: Date()))), .awaitRetry,
                            ready(nil), .awaitRetry, .event(.topology(second)), .hold])
        let session = registry(driver, hosts: [host()]).ordered[0]
        session.connect()
        try await TestSupport.eventually { session.link == .connected }
        XCTAssertTrue(session.topologyIsLive, "ready with this connection's first topology")
        session.retryNow()
        try await TestSupport.eventually { if case .reconnecting = session.link { true } else { false } }
        XCTAssertFalse(session.topologyIsLive)
        XCTAssertEqual(session.topology, first, "kept for the rows while reconnecting")
        session.retryNow()
        try await TestSupport.eventually { session.link == .connected }
        XCTAssertNotNil(session.route, "the route is there for New space and open")
        XCTAssertEqual(session.topology, first)
        XCTAssertFalse(session.topologyIsLive, "the previous helper's snapshot next to the new connection is stale")
        session.retryNow()
        try await TestSupport.eventually { session.topology == second }
        XCTAssertTrue(session.topologyIsLive)

        let cached = registry(steps([ready(nil), .hold]), hosts: [host()]).ordered[0]
        cached.restore(machine: HostFixture.machine(), multiplexers: [], following: "tmux", topology: first)
        XCTAssertFalse(cached.topologyIsLive, "the launch cache's snapshot is never live")
        cached.connect()
        try await TestSupport.eventually { cached.link == .connected }
        XCTAssertFalse(cached.topologyIsLive)
    }

    /// A switch of the followed multiplexer drops the old one's snapshot and leaves the host's spaces unknown until the
    /// new one answers, with a snapshot or with no server (Spaces offers New space only once they are known to be none).
    func testAMultiplexerSwitchIsUnknownUntilItAnswers() async throws {
        let ready = Step.ready(machine: HostFixture.machine(), backends: HostFixture.backends(["herdr", "tmux"]),
                               topology: HostFixture.topology())
        let driver = steps([.event(.following("tmux")), ready, .awaitRetry, .event(.following("herdr")), .awaitRetry,
                            .event(.noBackend), .awaitRetry, .event(.following("tmux")), .awaitRetry,
                            .event(.topology(HostFixture.topology())), .hold])
        let session = registry(driver, hosts: [host()]).ordered[0]
        // Spaces' tmux or herdr mark, as each change is observed: never the multiplexer the spaces are leaving.
        let marks = Recorder { session.spacesMultiplexer }
        session.connect()
        try await TestSupport.eventually { session.link == .connected }
        XCTAssertFalse(session.switchingMultiplexer)
        XCTAssertEqual(TabsHost(session).multiplexer, "tmux")
        session.retryNow()
        try await TestSupport.eventually { session.following == "herdr" }
        XCTAssertNil(session.topology)
        XCTAssertTrue(session.switchingMultiplexer)
        XCTAssertFalse(TabsHost(session).live, "Spaces does not know the host's spaces yet")
        XCTAssertNil(TabsHost(session).multiplexer, "nor where they come from")
        session.retryNow()
        try await TestSupport.eventually { !session.switchingMultiplexer }
        XCTAssertTrue(TabsHost(session).live, "known now: herdr has no server")
        XCTAssertEqual(TabsHost(session).multiplexer, "herdr")
        session.retryNow()
        try await TestSupport.eventually { session.following == "tmux" }
        XCTAssertTrue(session.switchingMultiplexer)
        session.retryNow()
        try await TestSupport.eventually { session.topology != nil }
        XCTAssertFalse(session.switchingMultiplexer)
        XCTAssertEqual(session.spacesMultiplexer, "tmux")
        let seen = marks.seen.reduce(into: [String?]()) { seen, mark in if seen.last != .some(mark) { seen.append(mark) } }
        XCTAssertEqual(seen, [nil, "tmux", nil, "herdr", nil, "tmux"])
    }

    /// The mark comes from the launch cache's followed multiplexer at once (with its cached spaces), and a host that
    /// follows none shows none.
    func testTheSpacesMarkStartsFromTheCache() {
        let session = registry(steps([.hold]), hosts: [host()]).ordered[0]
        XCTAssertNil(session.spacesMultiplexer)
        session.restore(machine: HostFixture.machine(), multiplexers: HostFixture.backends(["herdr", "tmux"]).multiplexers,
                        following: "herdr", topology: HostFixture.topology())
        XCTAssertEqual(session.spacesMultiplexer, "herdr")
        XCTAssertEqual(TabsHost(session).multiplexer, "herdr")
    }

    /// Unreadable trusted host keys refuse every connection with a clear state, without running the driver, until the
    /// user resets (or the file reads again); a write failure of the trusted keys reaches Spaces' save notice.
    func testUnreadableKnownHostsRefuseToConnectUntilReset() async throws {
        let start = AppHelper.asked.withLock { $0.count }
        func opens() -> Int {
            AppHelper.asked.withLock { Array($0.dropFirst(start)) }.filter {
                if case .ssh(.open) = $0.command { return true }
                return false
            }.count
        }
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("known-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: folder) } }
        let url = folder.appendingPathComponent("known_hosts.json")
        try Data("not json".utf8).write(to: url)
        let fixture = try await TestSupport.fixtureSessions([host()])
        let record = fixture.store.hosts[0]
        let sessions = TestSupport.owned(HostSessions(store: HostStore(url: nil, hosts: [record]),
                                    keys: fixture.keys, knownHosts: KnownHostStore(url: url),
                                    driver: MobileHostSessionDriver(), active: true))
        let session = sessions.ordered[0]
        let actions: SpacesHostActions = sessions
        XCTAssertEqual(session.link, .failed(KnownHostStore.unreadableLink))
        XCTAssertTrue(actions.knownHostsUnreadable)
        session.retryNow()
        sessions.networkChanged()
        XCTAssertEqual(opens(), 0, "nothing is sent to any host")
        XCTAssertEqual(sessions.backgroundSession(host()).refusal?(), KnownHostStore.unreadableLink, "background refresh too")

        actions.retryKnownHosts()
        XCTAssertTrue(actions.knownHostsUnreadable, "still unreadable")
        actions.resetKnownHosts()
        XCTAssertFalse(actions.knownHostsUnreadable)
        try await TestSupport.eventually { sessions.trustRequest != nil }
        sessions.resolve(try XCTUnwrap(sessions.trustRequest), trust: true)
        try await TestSupport.eventually { session.link == .connected }
        XCTAssertEqual(opens(), 1)
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: folder.path).filter { $0.contains(".unreadable-") }.count, 1)

        // A failed write of a newly trusted key: kept in memory, named in Spaces' notice, retried.
        try FileManager.default.removeItem(at: folder)
        try Data().write(to: folder)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: folder) } }
        sessions.knownHosts.trust(host: "studio.local", port: 22, algorithm: "ssh-ed25519", key: key, fingerprint: SSHKeyEncoding.fingerprint(key))
        XCTAssertEqual(sessions.knownHosts.verify(host: "studio.local", port: 22, algorithm: "ssh-ed25519", key: key), .match)
        XCTAssertTrue(actions.saveFailure?.hasPrefix("Trusted host keys aren't saved on this \(MobileDevice.name): ") == true)
        try FileManager.default.removeItem(at: folder)
        actions.retrySave()
        XCTAssertNil(actions.saveFailure)
    }

    /// The helper's grant is the spike's plus `git.read` (Files & git), and the New host sheet discloses every capability in it.
    func testHelperGrantMatchesTheSpikeAndTheStatement() {
        XCTAssertEqual(HelperGrant.capabilities.joined(separator: ","), "agent.events,agent.inspect,agent.pi,agent.pi.configure,agent.queue,agent.side,agent.submit,agent.version,backend.register,cancel,events,file.read,file.text,git.read,herdr.rpc,herdr.start,herdr.terminal,hooks.configure,host.identity,input.window,shell.lifecycle,stats.ping,stats.processes,stats.sample,tmux.pane,udp")
        for capability in HelperGrant.capabilities {
            let disclosure = HelperGrant.disclosures.first { capability.hasPrefix($0.prefix) }
            XCTAssertNotNil(disclosure, "\(capability) is not disclosed")
            if let disclosure { XCTAssertTrue(HelperGrant.statement.contains(disclosure.phrase), disclosure.phrase) }
        }
    }
}

extension HostSessionTests {
    func testConnectionEditsReconnectAndRemovalForgets() async throws {
        let sessions = try await TestSupport.fixtureSessions([host("studio")], active: true)
        let first = sessions.store.hosts[0]
        var second = host("studio")
        (second.address, second.port, second.user, second.auth) = (first.address, first.port, first.user, first.auth)
        let alternate = try await AppReplay.call("test.fixture.alternatePort", AppReplay.Nothing()) {
            struct Profile: Decodable { let alternatePort: Int }
            let path = try XCTUnwrap(ProcessInfo.processInfo.environment["DISPATCH_LIVE_FIXTURE"])
            return try JSONDecoder().decode(Profile.self, from: Data(contentsOf: URL(fileURLWithPath: path))).alternatePort
        }
        let hostKey = try await TestSupport.fixtureHostKey()
        sessions.knownHosts.trust(host: first.address, port: alternate, algorithm: hostKey.algorithm, key: hostKey.key)
        try sessions.keys.setPassword("pw", for: first.id)
        let session = try XCTUnwrap(sessions.session(first.id))
        try await TestSupport.eventually { session.link == .connected }

        var renamed = first
        renamed.name = "Studio"
        sessions.update(renamed)
        XCTAssertTrue(sessions.session(first.id) === session)
        XCTAssertEqual(session.host.name, "Studio")
        XCTAssertEqual(session.link, .connected)

        var moved = renamed
        moved.port = alternate
        sessions.update(moved)
        let replacement = try XCTUnwrap(sessions.session(first.id))
        XCTAssertFalse(replacement === session)
        XCTAssertEqual(session.link, .disconnected)
        try await TestSupport.eventually { replacement.link == .connected }

        // Another host at the same address keeps the shared host key; the last one forgets it.
        sessions.add(second)
        var secondMoved = second
        secondMoved.port = alternate
        sessions.update(secondMoved)
        sessions.knownHosts.trust(host: first.address, port: alternate, algorithm: hostKey.algorithm, key: hostKey.key)
        sessions.remove(first.id)
        XCTAssertNil(sessions.session(first.id))
        XCTAssertEqual(replacement.link, .disconnected)
        let password = try await sessions.keys.password(for: first.id)
        XCTAssertNil(password)
        XCTAssertNotNil(sessions.knownHosts.entry(host: first.address, port: alternate))
        sessions.remove(second.id)
        XCTAssertNil(sessions.knownHosts.entry(host: first.address, port: alternate))
        XCTAssertNotNil(sessions.knownHosts.entry(host: first.address, port: first.port), "Only the removed host's own key")
    }

}

extension HostSessionTests {
    func testPostConnectStepsRunOnEveryConnection() async throws {
        var record = host()
        // This case interrupts SSH; a UDP route intentionally survives the SSH session ending.
        record.udp = false
        let sessions = try await TestSupport.fixtureSessions([record])
        var calls: [(link: HostLink, route: UInt64)] = []
        sessions.postConnect = [{ session, route in calls.append((session.link, route)) }]
        let session = sessions.ordered[0]
        session.connect()
        try await TestSupport.eventually { calls.count == 1 }
        addTeardownBlock { try await TestSupport.ask("start-sshd") }
        try await TestSupport.ask("stop-sshd")
        try await TestSupport.eventually { if case .reconnecting = session.link { true } else { false } }
        try await TestSupport.ask("start-sshd")
        session.retryNow()
        try await TestSupport.eventually { calls.count == 2 }
        XCTAssertEqual(calls.map(\.link), [.connected, .connected])
        XCTAssertNotEqual(calls[0].route, calls[1].route, "Each connection's own route")
    }
}

extension HostSessionTests {
    /// Disconnect is saved with the host: a relaunch (a new registry over the saved hosts) leaves it off, an edit made
    /// from a record read before it does not lift it, and Connect lifts and saves that.
    func testDisconnectSurvivesARelaunchUntilConnect() async throws {
        let sessions = try await TestSupport.fixtureSessions([host()], active: true)
        let stale = sessions.store.hosts[0]
        let session = sessions.ordered[0]
        try await TestSupport.eventually { session.link.isConnected }
        session.park()
        XCTAssertEqual(session.link, .disconnected)
        XCTAssertEqual(sessions.store.record(stale.id)?.parked, true)

        var renamed = stale
        renamed.name = "studio2"
        sessions.update(renamed)
        XCTAssertEqual(sessions.store.record(stale.id)?.parked, true, "the edit's record predates Disconnect")
        XCTAssertTrue(session.parked)

        let relaunched = try await TestSupport.fixtureSessions(sessions.store.hosts, active: true)
        let again = relaunched.ordered[0]
        XCTAssertTrue(again.parked)
        XCTAssertTrue(relaunched.isParked(stale.id))
        relaunched.networkChanged()
        relaunched.setActive(true)
        XCTAssertEqual(again.link, .disconnected)

        again.connectByUser()
        try await TestSupport.eventually { again.link.isConnected }
        XCTAssertEqual(relaunched.store.record(stale.id)?.parked, false)
    }

    /// Disconnect while reconnecting stops the retries.
    func testDisconnectWhileReconnectingStopsTheRun() async throws {
        addTeardownBlock { try await TestSupport.ask("start-sshd") }
        try await TestSupport.ask("stop-sshd")
        var record = host()
        record.udp = false
        let sessions = try await TestSupport.fixtureSessions([record], active: true)
        let session = sessions.ordered[0]
        try await TestSupport.eventually { if case .reconnecting = session.link { true } else { false } }
        XCTAssertNotNil(session.problem)
        session.park()
        XCTAssertEqual(session.link, .disconnected)
        session.retryNow()
        XCTAssertEqual(session.link, .disconnected, "a network change leaves it alone")
    }
}

/// A new helper reports its first snapshots before its agent discovery has run: the bindings the last snapshot showed
/// stay a moment, and the helper's own answer stands after that.
extension HostSessionTests {
    /// `HostFixture.topology()` as a helper whose discovery has not run reports it: no terminal bound.
    private func unbound() throws -> Mux.Tree {
        var tree = HostFixture.topology().tree
        tree.sessions = tree.sessions.map { source in
            var session = source
            session.windows = source.windows.map { source in
                var window = source
                window.panes = source.panes.map { source in
                    var pane = source
                    pane.chat = nil
                    pane.agent = nil
                    return pane
                }
                return window
            }
            return session
        }
        return Mux.Tree(tree, backend: HostFixture.backend)
    }

    private func bound(_ topology: Mux.Tree?) -> [String] {
        guard let topology else { return [] }
        return topology.order.filter { topology.panes[$0.id]?.chat != nil }.map(\.key)
    }

    func testAReconnectKeepsTheBindingsUntilDiscoveryReportsThem() async throws {
        let live = try unbound()
        let full = HostFixture.topology()
        XCTAssertEqual(bound(full).count, 2)
        let session = registry(steps([
            .ready(machine: HostFixture.machine(), backends: HostFixture.backends(["tmux"]), topology: live),
            .sleep(.milliseconds(100)), .event(.topology(full)), .hold,
        ]), hosts: [host()]).ordered[0]
        session.restore(machine: HostFixture.machine(), multiplexers: HostFixture.backends(["tmux"]).multiplexers,
                        following: "tmux", topology: full)
        let seen = Recorder { self.bound(session.topology) }
        session.connect()
        try await TestSupport.eventually { session.link == .connected }
        XCTAssertTrue(session.topologyIsLive)
        XCTAssertEqual(bound(session.topology), bound(full), "the cached bindings, not a plain terminal")
        try await Task.sleep(for: .milliseconds(300))
        XCTAssertEqual(session.topology, full)
        XCTAssertTrue(seen.seen.allSatisfy { $0 == bound(full) }, "never unbound: \(seen.seen)")
    }

    func testABindingDiscoveryDoesNotReportGoesAfterTheGrace() async throws {
        let live = try unbound()
        let session = registry(steps([
            .ready(machine: HostFixture.machine(), backends: HostFixture.backends(["tmux"]), topology: live),
            .hold,
        ]), hosts: [host()]).ordered[0]
        session.bindingGrace = .milliseconds(200)
        session.restore(machine: HostFixture.machine(), multiplexers: HostFixture.backends(["tmux"]).multiplexers,
                        following: "tmux", topology: HostFixture.topology())
        session.connect()
        try await TestSupport.eventually { session.link == .connected }
        XCTAssertEqual(bound(session.topology).count, 2)
        try await TestSupport.eventually { session.topology == live }
        XCTAssertTrue(session.topologyIsLive)
    }
}

/// Leaving the foreground, connected hosts stay a moment under background time (`HostSessions.lingerLength`): a quick
/// switch to another app and back reconnects nothing.
extension HostSessionTests {
    @MainActor private final class BackgroundTime {
        private(set) var begun = 0
        private(set) var ended = 0
        private(set) var expire: (@MainActor () -> Void)?
        func begin(_ expired: @escaping @MainActor () -> Void) -> @MainActor () -> Void {
            begun += 1
            expire = expired
            return { [weak self] in self?.ended += 1 }
        }
    }

    private func lingering(_ length: Duration, hosts: [HostRecord]) async throws -> (HostSessions, BackgroundTime) {
        let sessions = try await TestSupport.fixtureSessions(hosts, active: true)
        let time = BackgroundTime()
        sessions.lingerLength = length
        sessions.backgroundTime = { time.begin($0) }
        return (sessions, time)
    }

    func testAQuickSwitchKeepsConnectedHostsConnected() async throws {
        let start = AppHelper.asked.withLock { $0.count }
        let (sessions, time) = try await lingering(.seconds(30), hosts: [host()])
        let session = sessions.ordered[0]
        try await TestSupport.eventually { session.link == .connected }
        sessions.scenePhaseChanged(.background)
        XCTAssertFalse(sessions.active)
        XCTAssertEqual(time.begun, 1)
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertEqual(session.link, .connected, "still connected in the background")
        sessions.scenePhaseChanged(.inactive)
        sessions.scenePhaseChanged(.active)
        XCTAssertEqual(time.ended, 1, "the background time goes back")
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertEqual(session.link, .connected)
        XCTAssertEqual(AppHelper.asked.withLock { Array($0.dropFirst(start)) }.filter {
            if case .ssh(.open) = $0.command { return true }
            return false
        }.count, 1, "nothing reconnected")
    }

    func testTheLingerEndsWithEveryHostDisconnected() async throws {
        let (sessions, time) = try await lingering(.milliseconds(200), hosts: [host()])
        let session = sessions.ordered[0]
        try await TestSupport.eventually { session.link == .connected }
        sessions.scenePhaseChanged(.background)
        try await TestSupport.eventually { session.link == .disconnected }
        XCTAssertEqual(time.ended, 1)
    }

    func testExpiredBackgroundTimeDisconnectsAtOnce() async throws {
        let (sessions, time) = try await lingering(.seconds(30), hosts: [host()])
        let session = sessions.ordered[0]
        try await TestSupport.eventually { session.link == .connected }
        sessions.scenePhaseChanged(.background)
        time.expire?()
        try await TestSupport.eventually { session.link == .disconnected }
        XCTAssertEqual(time.ended, 1)
    }

    /// A host still on its way disconnects at once: no host key or login question may wait in the background.
    func testAHostOnItsWayDoesNotLinger() async throws {
        let (sessions, _) = try await lingering(.seconds(30), hosts: [host()])
        try await TestSupport.eventually { sessions.ordered[0].link == .connected }
        let first = sessions.store.hosts[0]
        let port = try await AppReplay.call("test.fixture.alternatePort", AppReplay.Nothing()) {
            struct Profile: Decodable { let alternatePort: Int }
            let path = try XCTUnwrap(ProcessInfo.processInfo.environment["DISPATCH_LIVE_FIXTURE"])
            return try JSONDecoder().decode(Profile.self, from: Data(contentsOf: URL(fileURLWithPath: path))).alternatePort
        }
        var slow = host("slow")
        (slow.address, slow.port, slow.user, slow.auth) = (first.address, port, first.user, first.auth)
        sessions.add(slow)
        let (connected, connecting) = (sessions.ordered[0], sessions.ordered[1])
        try await TestSupport.eventually { connected.link == .connected && connecting.link == .connecting }
        sessions.scenePhaseChanged(.background)
        try await TestSupport.eventually { connecting.link == .disconnected }
        XCTAssertEqual(connected.link, .connected)
    }

    /// Without linger (zero, the default outside the app) the background disconnects at once, as before.
    func testNoLingerDisconnectsAtOnce() async throws {
        let (sessions, time) = try await lingering(.zero, hosts: [host()])
        let session = sessions.ordered[0]
        try await TestSupport.eventually { session.link == .connected }
        sessions.scenePhaseChanged(.background)
        try await TestSupport.eventually { session.link == .disconnected }
        XCTAssertEqual(time.begun, 0)
    }
}

extension HostSessionTests {
    private func withoutMultiplexer() async throws -> HostSession {
        let bin = URL(fileURLWithPath: try await TestSupport.work()).deletingLastPathComponent().appendingPathComponent(".local/bin")
        let program = bin.appendingPathComponent("tmux"), held = bin.appendingPathComponent("tmux-held")
        addTeardownBlock { try await AppReplay.retire {
            if FileManager.default.fileExists(atPath: held.path) { try FileManager.default.moveItem(at: held, to: program) }
        } }
        _ = try await AppReplay.call("test.fixture.no-multiplexer", program.path) {
            _ = try FileManager.default.destinationOfSymbolicLink(atPath: program.path)
            try FileManager.default.moveItem(at: program, to: held)
            return AppReplay.Nothing()
        }
        return try await TestSupport.fixtureSessions([host()]).ordered[0]
    }
}

extension HostSessionTests {
    /// A live topology equal to the one shown changes nothing: neither `updated` nor the areas hear of it (helpers since
    /// the topology dedupe send none; older ones repeated it). A different one does.
    func testARepeatedTopologyChangesNothing() async throws {
        let first = HostFixture.topology(), second = HostFixture.topology([.init(name: "web", cwd: "/w", tabs: 1, agents: 0)])
        let ready = Step.ready(hello: HostFixture.hello(), multiplexers: HostFixture.multiplexers(["tmux"]), versions: [:],
                               topology: first)
        let driver = steps([ready, .awaitRetry, .event(.topology(first)), .awaitRetry, .event(.topology(second)), .hold])
        let session = registry(driver, hosts: [host()]).ordered[0]
        session.connect()
        try await TestSupport.eventually { session.link == .connected }
        let updated = Recorder { session.updated }
        var changes = 0
        session.changed = { _ in changes += 1 }
        session.retryNow()
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(changes, 0, "the same snapshot again")
        XCTAssertEqual(updated.seen.count, 1, "updated was not set: \(updated.seen)")
        session.retryNow()
        try await TestSupport.eventually { session.topology == second }
        XCTAssertGreaterThan(changes, 0, "a different snapshot is told")
        try await TestSupport.eventually { updated.seen.count == 2 }
    }
}

// Translate the stock topology test's host setup to the typed scripted driver.
private extension HostFixture {
    static func hello() -> Api.SshHost { machine() }
    static func multiplexers(_ names: [String]) -> [String] { names }
}

private extension ScriptedHostSessionDriver.Step {
    static func ready(hello: Api.SshHost, multiplexers: [String], versions: [String: String],
                      topology: Mux.Tree) -> Self {
        .ready(machine: hello, backends: HostFixture.backends(multiplexers, versions: versions), topology: topology)
    }
}
