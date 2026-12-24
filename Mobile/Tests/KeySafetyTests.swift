import DispatchWire
import Synchronization
import UniformTypeIdentifiers
import XCTest
@testable import DispatchMobile

/// What happens to key material when something fails or the app leaves the screen: replacements, removals, imports, the
/// requests a test run remembers, and the app switcher's picture.
@MainActor
final class KeySafetyTests: RecordedCase {
    private var directory: URL!

    override func setUpCase() async throws {
        directory = FileManager.default.temporaryDirectory.appendingPathComponent("KeySafetyTests-" + UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    }

    override func tearDownCase() async throws { try await AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }

    /// A vault that refuses what a test names, as a Keychain that fails does: nothing changes then.
    private final class RefusingVault: SecretVault {
        struct Refusals: Sendable {
            var set: @Sendable (String) -> Bool = { _ in false }
            var remove: @Sendable (String) -> Bool = { _ in false }
            var listing = false
        }
        static let error = SecretVaultError.keychain(errSecIO)
        let base = MemoryVault()
        private let refusals = Mutex(Refusals())
        func refuse(_ change: (inout Refusals) -> Void) { refusals.withLock { $0 = Refusals(); change(&$0) } }

        func set(_ secret: Data, for account: String, protection: KeyProtection) throws {
            if refusals.withLock({ $0.set(account) }) { throw Self.error }
            try base.set(secret, for: account, protection: protection)
        }
        func secret(for account: String, reason: String, interactive: Bool) throws -> Data? {
            try base.secret(for: account, reason: reason, interactive: interactive)
        }
        func remove(_ account: String) throws {
            if refusals.withLock({ $0.remove(account) }) { throw Self.error }
            try base.remove(account)
        }
        func removeAll() throws { try removeAll { _ in false } }
        func removeAll(keeping: (String) -> Bool) throws {
            var failed = false
            for account in base.accounts where !keeping(account) { do { try remove(account) } catch { failed = true } }
            if failed { throw Self.error }
        }
        func listing() throws -> [String: VaultClass] {
            if refusals.withLock({ $0.listing }) { throw Self.error }
            return try base.listing()
        }
        func authenticated(reason: String) async throws -> any SecretVault { try await base.authenticated(reason: reason) }
    }

    private func store(_ vault: any SecretVault, saved: Bool = false) -> KeyStore {
        KeyStore(url: saved ? directory.appendingPathComponent("keys.json") : nil, vault: vault, keyProtection: .none,
                 secureEnclaveAvailable: false)
    }

    private func expectStored(_ keys: KeyStore, _ id: UUID, file: String, passphrase: String, line: UInt = #line) async throws {
        guard case .openSSH(let stored, let words, _)? = try await keys.material(for: id) else { return XCTFail("no key", line: line) }
        XCTAssertEqual(stored.withUnsafeBytes { Data($0) }, Data(file.utf8), line: line)
        XCTAssertEqual(words?.withUnsafeBytes { Data($0) }, Data(passphrase.utf8), line: line)
    }

    // MARK: Replacing

    /// A key imported again: whichever write fails (the file, its passphrase, the key list), the file and passphrase that
    /// worked stay in use, and nothing of the new ones is left.
    func testAFailedReimportKeepsTheWorkingKey() async throws {
        let vault = RefusingVault(), keys = store(vault, saved: true)
        let file = KeyStoreTests.encryptedFile, rewritten = "  " + file + "\n"
        let key = try await keys.importKey(Data(file.utf8), label: "work", passphrase: "secret")
        let accounts = vault.base.accounts
        func reimport() async -> (any Error)? {
            do { _ = try await keys.importKey(Data(rewritten.utf8), label: nil, passphrase: "secret"); return nil } catch { return error }
        }
        for prefix in ["key:", "passphrase:"] {
            vault.refuse { $0.set = { $0.hasPrefix(prefix) } }
            let error = await reimport()
            XCTAssertEqual(error as? SecretVaultError, RefusingVault.error, prefix)
            XCTAssertEqual(vault.base.accounts, accounts, prefix)
            try await expectStored(keys, key.id, file: file, passphrase: "secret")
        }
        vault.refuse { _ in }
        // The list cannot be written: a folder stands where its file goes.
        let url = try XCTUnwrap(keys.url), aside = directory.appendingPathComponent("aside")
        try FileManager.default.moveItem(at: url, to: aside)
        try FileManager.default.createDirectory(at: url.appendingPathComponent("in the way"), withIntermediateDirectories: true)
        let unsaved = await reimport()
        XCTAssertNotNil(unsaved)
        XCTAssertEqual(vault.base.accounts, accounts)
        try await expectStored(keys, key.id, file: file, passphrase: "secret")
        try FileManager.default.removeItem(at: url)
        try FileManager.default.moveItem(at: aside, to: url)

        let works = await reimport()
        XCTAssertNil(works)
        XCTAssertEqual(vault.base.accounts.count, 2, "the old file and passphrase went: \(vault.base.accounts)")
        XCTAssertTrue(vault.base.accounts.isDisjoint(with: accounts))
        try await expectStored(keys, key.id, file: rewritten, passphrase: "secret")
        try await expectStored(store(vault, saved: true), key.id, file: rewritten, passphrase: "secret")
    }

    /// A new key whose passphrase cannot be stored leaves neither a record nor its file.
    func testAFailedImportLeavesNothing() async throws {
        let vault = RefusingVault(), keys = store(vault)
        vault.refuse { $0.set = { $0.hasPrefix("passphrase:") } }
        do {
            _ = try await keys.importKey(Data(KeyStoreTests.encryptedFile.utf8), label: "work", passphrase: "secret")
            XCTFail("imported without its passphrase")
        } catch { XCTAssertEqual(error as? SecretVaultError, RefusingVault.error) }
        XCTAssertTrue(keys.keys.isEmpty)
        XCTAssertTrue(vault.base.accounts.isEmpty)
        XCTAssertNil(keys.removalError)
    }

    // MARK: Removing

    /// What the Keychain does not let go is said in Spaces and still owed after a relaunch, whose Retry finishes it.
    func testARefusedRemovalIsReportedAndRetried() async throws {
        let vault = RefusingVault(), keys = store(vault, saved: true)
        let gone = try await keys.importKey(Data(KeyStoreTests.encryptedFile.utf8), label: "gone", passphrase: "secret")
        let kept = try await keys.generateED25519(label: "kept")
        let host = HostRecord(name: "studio", address: "studio.tail3f.ts.net", user: "alex", auth: .password)
        try keys.setPassword("old", for: host.id)
        vault.refuse { $0.remove = { _ in true } }
        XCTAssertFalse(keys.delete(gone.id))
        keys.removePassword(for: host.id)
        XCTAssertEqual(keys.keys.map(\.id), [kept.id], "no host can use it any more")
        let owed = Set([KeyStore.privateAccount(gone.id), KeyStore.passphraseAccount(gone.id),
                        KeyStore.movingPrefix + KeyStore.privateAccount(gone.id), KeyStore.passwordAccount(host.id)])
        XCTAssertEqual(keys.removals, owed)

        let relaunched = store(vault, saved: true)
        XCTAssertEqual(relaunched.removals, owed)
        let sessions = TestSupport.owned(HostSessions(store: HostStore(url: nil, hosts: [host]), keys: relaunched,
                                                     knownHosts: KnownHostStore(url: nil), driver: ScriptedHostSessionDriver(), active: false))
        XCTAssertNil(sessions.saveFailure, "nothing was tried yet")
        sessions.keys.retryRemovals()
        let notice = try XCTUnwrap(sessions.saveFailure)
        XCTAssertTrue(notice.hasPrefix("Some removed keys or passwords are still in the Keychain on this \(MobileDevice.name): "), notice)

        // A password given again is the host's, not the one that was to go.
        vault.refuse { _ in }
        try relaunched.setPassword("new", for: host.id)
        sessions.retrySave()
        XCTAssertNil(sessions.saveFailure)
        XCTAssertEqual(vault.base.accounts, [KeyStore.privateAccount(kept.id), KeyStore.passwordAccount(host.id)])
        let password = try await relaunched.password(for: host.id)
        XCTAssertEqual(password, "new")
        XCTAssertTrue(store(vault, saved: true).removals.isEmpty)
    }

    /// Remove all data on a Keychain that refuses says so; Retry removes the rest, also where it could not even be listed,
    /// and keeps a host added since.
    func testRemoveAllDataReportsWhatTheKeychainKept() async throws {
        for listed in [true, false] {
            let vault = RefusingVault(), keys = store(vault)
            let key = try await keys.generateED25519(label: "phone")
            let hosts = TestSupport.owned(HostSessions(store: HostStore(url: nil), keys: keys, knownHosts: KnownHostStore(url: nil),
                                                      driver: ScriptedHostSessionDriver(), active: false))
            let orphan = KeyStore.privateAccount(UUID())
            try vault.set(Data("orphan".utf8), for: orphan, protection: .none)
            let app = ResilienceFixture.composition(hosts)
            vault.refuse { $0.remove = { _ in true }; $0.listing = !listed }
            app.removeAllData()
            XCTAssertTrue(keys.keys.isEmpty)
            XCTAssertNotNil(hosts.saveFailure)
            if listed { XCTAssertEqual(keys.removals, [KeyStore.privateAccount(key.id), orphan]) }

            vault.refuse { _ in }
            let host = HostRecord(name: "studio", address: "studio.tail3f.ts.net", user: "alex", auth: .password)
            hosts.store.add(host)
            try keys.setPassword("new", for: host.id)
            XCTAssertNotNil(hosts.saveFailure, "the rest is still there")
            hosts.retrySave()
            XCTAssertNil(hosts.saveFailure)
            XCTAssertEqual(vault.base.accounts, [KeyStore.passwordAccount(host.id)], "listed: \(listed)")
        }
    }

    // MARK: Importing

    /// A file or a paste is refused past 64 KiB, and a file is read no further than that.
    func testAnImportIsBounded() async throws {
        func refusal(_ body: () async throws -> Data) async -> OpenSSHKeyError? {
            do { _ = try await body(); return nil } catch { return error as? OpenSSHKeyError }
        }
        let url = directory.appendingPathComponent("key")
        let most = Data(repeating: 0x41, count: KeyImport.limit)
        try most.write(to: url)
        let whole = try await KeyImport.read(url)
        XCTAssertEqual(whole, most)
        // 1 TB, sparse: reading all of it could not end well.
        let file = try FileHandle(forWritingTo: url)
        try file.truncate(atOffset: 1 << 40)
        try file.close()
        let long = await refusal { try await KeyImport.read(url) }
        XCTAssertEqual(long, .tooLarge)

        func paste(_ data: Data) -> NSItemProvider {
            let item = NSItemProvider()
            item.registerDataRepresentation(for: .utf8PlainText, visibility: .all) { $0(data, nil); return nil }
            return item
        }
        let pasted = try await KeyImport.read(paste(most))
        XCTAssertEqual(pasted, most)
        let longPaste = await refusal { try await KeyImport.read(paste(most + [0x41])) }
        XCTAssertEqual(longPaste, .tooLarge)
        let copied = try await KeyImport.read(NSItemProvider(object: KeyStoreTests.ecdsaFile as NSString))
        XCTAssertEqual(copied, Data(KeyStoreTests.ecdsaFile.utf8), "as a copied text gives it")
        let direct = await refusal { _ = try await store(MemoryVault()).importKey(most + [0x41], label: nil); return Data() }
        XCTAssertEqual(direct, .tooLarge)
    }

    // MARK: What is remembered and seen

    /// The requests a test run remembers (`AppHelper.asked`) name the key calls without what they carried.
    func testRememberedRequestsCarryNoKeyMaterial() async throws {
        let secret: [UInt8] = Array("fictional secret".utf8), words = "fictional passphrase"
        let materials: [Api.SshKeyMaterial] = [.openssh(.init(file: secret, passphrase: words)), .ed25519(.init(seed: secret)),
                                               .cryptoKitP256(.init(reference: secret, publicKey: "ecdsa-sha2-nistp256 AAAA phone")),
                                               .unknown(99, secret)]
        for material in materials {
            let open = Api.SshOpenParams(destination: "studio.local", transport: .swift(.init(port: 22, user: "alex", identity: secret,
                credentials: [.material(.init(key: material)), .keyboardInteractive(.init())])))
            for command: Api.Command in [.ssh(.key(.init(source: .material(.init(key: material)), comment: "phone"))), .ssh(.open(open))] {
                XCTAssertTrue(Data(command.encoded()).range(of: Data(secret)) != nil, "the test's own check")
                let kept = Data(command.withoutKeyMaterial.encoded())
                XCTAssertNil(kept.range(of: Data(secret)), "\(material)")
                XCTAssertNil(kept.range(of: Data(words.utf8)), "\(material)")
            }
            guard case .ssh(.open(let kept)) = Api.Command.ssh(.open(open)).withoutKeyMaterial, case .swift(let transport) = kept.transport else { return XCTFail() }
            XCTAssertEqual([kept.destination, transport.user], ["studio.local", "alex"])
            XCTAssertEqual(transport.credentials?.count, 2)
        }
        _ = try await store(MemoryVault()).importKey(Data(KeyStoreTests.encryptedFile.utf8), label: "work", passphrase: "secret")
        let sources = AppHelper.asked.withLock { $0 }.compactMap { asked -> Api.SshKeySource? in
            if case .ssh(.key(let params)) = asked.command { params.source } else { nil }
        }
        XCTAssertEqual(sources.first, .material(.init(key: .openssh(.init()))))
    }

    /// The app switcher's picture: covered while a screen with secrets shows, its own window above every sheet; not
    /// otherwise, and gone on the way back.
    func testTheAppSwitcherSeesNoSecretScreen() throws {
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        func post(_ name: Notification.Name) { NotificationCenter.default.post(name: name, object: scene) }
        let cover = PrivacyCover(), screen = UUID()
        cover.start()
        defer { cover.uncover(scene) }
        let before = scene.windows.count
        post(UIScene.didEnterBackgroundNotification)
        XCTAssertFalse(cover.covers(scene), "nothing secret shows")
        post(UIScene.willEnterForegroundNotification)
        cover.shows(screen)
        XCTAssertFalse(cover.covers(scene), "never in the foreground")
        post(UIScene.didEnterBackgroundNotification)
        XCTAssertTrue(cover.covers(scene), "up when the notification returns")
        let window = try XCTUnwrap(scene.windows.max { $0.windowLevel < $1.windowLevel })
        XCTAssertEqual(scene.windows.count, before + 1)
        XCTAssertFalse(window.isHidden)
        XCTAssertGreaterThan(window.windowLevel, .alert)
        XCTAssertEqual(window.frame, scene.effectiveGeometry.coordinateSpace.bounds)
        post(UIScene.willEnterForegroundNotification)
        XCTAssertFalse(cover.covers(scene))
        XCTAssertTrue(window.isHidden)
        cover.hides(screen)
        post(UIScene.didEnterBackgroundNotification)
        XCTAssertFalse(cover.covers(scene), "the screen went away")
    }
}
