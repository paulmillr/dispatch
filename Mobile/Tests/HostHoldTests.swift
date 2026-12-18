import XCTest
@testable import DispatchMobile

/// A watch request's hold on a host while the app is in the background (docs/watch.md, Background): the host's own
/// session connects quietly, stays for `holdLength` after the last hold, and the foreground takes over.
@MainActor
final class HostHoldTests: RecordedCase {
    private let studio = ResilienceFixture.host("studio")

    func testAHoldConnectsInTheBackgroundAndExpires() async throws {
        let driver = ScriptedHostSessionDriver()
        let hosts = ResilienceFixture.sessions([studio], driver: driver, active: false)
        hosts.holdLength = .milliseconds(300)
        let session = try XCTUnwrap(hosts.session(studio.id))
        XCTAssertEqual(session.link, .disconnected)
        await hosts.hold(studio.id)
        XCTAssertEqual(session.link, .connected, "returns once connected")
        XCTAssertTrue(hosts.isHeld(studio.id))
        XCTAssertNotNil(session.route, "the app's own session: Chat sees its client")
        // Another request extends the hold without a second connection.
        await hosts.hold(studio.id)
        XCTAssertEqual(driver.runs(studio.id), 1)
        try await TestSupport.eventually { session.link == .disconnected }
        XCTAssertFalse(hosts.isHeld(studio.id))
    }

    /// Coming to the foreground clears every hold (the host stays, interactive); going back disconnects as before.
    func testTheForegroundTakesOverAHold() async throws {
        let hosts = ResilienceFixture.sessions([studio], active: false)
        hosts.holdLength = .milliseconds(200)
        let session = try XCTUnwrap(hosts.session(studio.id))
        await hosts.hold(studio.id)
        hosts.setActive(true)
        XCTAssertFalse(hosts.isHeld(studio.id))
        try await Task.sleep(for: .milliseconds(400))
        XCTAssertEqual(session.link, .connected, "no expiry in the foreground")
        await hosts.hold(studio.id)
        XCTAssertFalse(hosts.isHeld(studio.id), "the foreground's sessions need no hold")
        hosts.setActive(false)
        XCTAssertEqual(session.link, .disconnected)
    }

    /// A quiet attempt asks nothing: an unknown host key fails it with no sheet, and Spaces' sheet asks once the app is
    /// in the foreground.
    func testAHoldNeverAsksAboutAHostKey() async throws {
        let offer = HostKeyOffer(host: "studio.local", port: 22, algorithm: "ssh-ed25519", key: Data([1, 2, 3]), fingerprint: SSHKeyEncoding.fingerprint(Data([1, 2, 3])))
        let driver = ScriptedHostSessionDriver { host in [.hostKey(offer)] + ScriptedHostSessionDriver.connects(host) }
        let hosts = ResilienceFixture.sessions([studio], driver: driver, active: false)
        let session = try XCTUnwrap(hosts.session(studio.id))
        await hosts.hold(studio.id)
        XCTAssertEqual(session.link, .failed("The host key wasn't trusted."))
        XCTAssertTrue(hosts.trustRequests.isEmpty)
        XCTAssertEqual(hosts.quietRefusals[studio.id], .hostKey)
        let app = ResilienceFixture.composition(hosts)
        XCTAssertEqual(WatchSnapshotBuilder(composition: app).build().hosts.first?.blocked, .trustHostKey)

        // The refused run ends (its events finish) just after the failure; a later foreground starts a new one.
        try await Task.sleep(for: .milliseconds(100))
        hosts.setActive(true)
        XCTAssertNil(hosts.quietRefusals[studio.id])
        try await TestSupport.eventually { hosts.trustRequests.count == 1 }
    }

    /// In the foreground a host key sheet waits for the user: the hold returns at once (the watch is told to open the
    /// phone) instead of after its budget, and the sheet stays.
    func testAHoldReturnsWhileASheetAsks() async throws {
        let hosts = try await TestSupport.fixtureSessions([studio], trusted: false, active: true)
        hosts.holdBudget = .seconds(5)
        try await TestSupport.eventually { hosts.trustRequests.count == 1 }
        let started = ContinuousClock.now
        await hosts.hold(studio.id)
        XCTAssertLessThan(ContinuousClock.now - started, .seconds(2))
        XCTAssertEqual(hosts.trustRequests.count, 1)
        let app = ResilienceFixture.composition(hosts)
        XCTAssertEqual(WatchSnapshotBuilder(composition: app).build().hosts.first?.blocked, .trustHostKey)
    }

    /// A key behind Face ID fails a quiet attempt at once (no prompt is tried); the foreground reads it.
    func testAHoldNeverPromptsForFaceID() async throws {
        let vault = MemoryVault()
        let keys = KeyStore(url: nil, vault: vault, keyProtection: .biometry, secureEnclaveAvailable: false)
        let live = try await TestSupport.world().live
        let file = try await AppReplay.call("test.fixture.key", live.keyFile) { try Data(contentsOf: URL(fileURLWithPath: live.keyFile)) }
        let key = try await keys.importKey(file, label: "phone")
        vault.protect(KeyStore.privateAccount(key.id), .biometry)
        var record = studio
        record.auth = .key(key.id)
        (record.address, record.port, record.user) = (live.host, Int(live.port), live.user)
        let known = KnownHostStore(url: nil)
        let hostKey = try await TestSupport.fixtureHostKey()
        known.trust(host: record.address, port: record.port, algorithm: hostKey.algorithm, key: hostKey.key)
        let hosts = TestSupport.owned(HostSessions(store: HostStore(url: nil, hosts: [record]), keys: keys, knownHosts: known,
                                 driver: MobileHostSessionDriver(), active: false))
        let session = try XCTUnwrap(hosts.session(record.id))
        await hosts.hold(record.id)
        XCTAssertEqual(session.link, .failed(SecretVaultError.interactionNotAllowed.localizedDescription))
        XCTAssertEqual(hosts.quietRefusals[record.id], .faceID)
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(vault.prompts, 0)
        hosts.setActive(true)
        try await TestSupport.eventually { session.link == .connected }
        XCTAssertEqual(vault.prompts, 1)
        XCTAssertEqual(vault.protection(of: KeyStore.privateAccount(key.id)), .biometry, "an older key keeps its Face ID")
    }

    /// Locked, a password still reads (after first unlock) and its host logs in; a key behind Face ID (when unlocked
    /// only) refuses the quiet read, as in the background.
    func testALockedPhoneHoldsAPasswordHostButNotAFaceIDOne() async throws {
        let live = try await TestSupport.world().live
        struct Login: Codable { let port: UInt16, user: String, password: String, hostKey: String }
        let login: Login = try await AppReplay.call("test.fixture.password", AppReplay.Nothing()) {
            let path = try XCTUnwrap(ProcessInfo.processInfo.environment["DISPATCH_LIVE_FIXTURE"])
            struct Profile: Decodable { let password: Login }
            return try JSONDecoder().decode(Profile.self, from: Data(contentsOf: URL(fileURLWithPath: path))).password
        }
        let vault = MemoryVault()
        let keys = KeyStore(url: nil, vault: vault, keyProtection: .biometry, secureEnclaveAvailable: false)
        var password = studio, pi = ResilienceFixture.host("pi", order: 1)
        (password.address, password.port, password.user) = (live.host, Int(login.port), login.user)
        let key = try await keys.generateED25519(label: "phone")
        pi.auth = .key(key.id)
        (pi.address, pi.port, pi.user) = (live.host, Int(live.port), live.user)
        // As an older build stored it.
        vault.protect(KeyStore.privateAccount(key.id), .biometry)
        try keys.setPassword(login.password, for: password.id)
        vault.locked = true
        let known = KnownHostStore(url: nil)
        let words = login.hostKey.split(separator: " ")
        known.trust(host: live.host, port: Int(login.port), algorithm: String(words[0]),
                    key: try XCTUnwrap(Data(base64Encoded: String(words[1]))))
        let hosts = TestSupport.owned(HostSessions(store: HostStore(url: nil, hosts: [password, pi]), keys: keys, knownHosts: known,
                                 driver: MobileHostSessionDriver(), active: false))
        await hosts.hold(password.id)
        await hosts.hold(pi.id)
        XCTAssertEqual(hosts.session(password.id)?.link, .connected, "the password host logged in with its password")
        XCTAssertNil(hosts.quietRefusals[password.id])
        XCTAssertEqual(hosts.session(pi.id)?.link, .failed(SecretVaultError.interactionNotAllowed.localizedDescription))
        XCTAssertEqual(hosts.quietRefusals[pi.id], .faceID)
        let app = ResilienceFixture.composition(hosts)
        XCTAssertEqual(WatchSnapshotBuilder(composition: app, protectedDataAvailable: false).build().hosts.map(\.blocked),
                       [nil, .faceID])
    }
}
