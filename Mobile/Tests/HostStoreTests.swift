import XCTest
@testable import DispatchMobile

@MainActor
final class HostStoreTests: RecordedCase {
    private var directory: URL!

    override func setUpCase() async throws {
        directory = FileManager.default.temporaryDirectory.appendingPathComponent("HostStoreTests-" + UUID().uuidString)
    }

    override func tearDownCase() async throws { try await AppReplay.retire {
        try? FileManager.default.removeItem(at: directory)
    } }

    private func host(_ name: String, auth: HostRecord.Auth = .password) -> HostRecord {
        HostRecord(name: name, address: name + ".tail3f.ts.net", user: "alex", auth: auth)
    }

    /// A host saved without a name takes its address's; only a second user there says who it is.
    func testASecondLoginSavedWithoutANameSaysItsUser() {
        func name(_ user: String, _ others: [HostRecord], port: Int = 22) -> String {
            HostRecord.automaticName(address: "studio.tail3f.ts.net", port: port, user: user, among: others)
        }
        XCTAssertEqual(name("admin", []), "studio")
        XCTAssertEqual(name("admin", [host("studio")]), "admin@studio")
        XCTAssertEqual(name("alex", [host("studio")]), "studio", "The same login is no other user")
        XCTAssertEqual(name("admin", [host("studio")], port: 2222), "studio", "Another port can be another machine")
        XCTAssertEqual(name("admin", [host("ai")]), "studio")
    }

    /// A host with No color draws gray, on the phone and the watch, also once the list is read again; others keep theirs.
    func testAHostWithNoColorDrawsGray() throws {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let url = directory.appendingPathComponent("hosts.json")
        var plain = host("studio"), colored = host("ai")
        plain.color = .uncolored; plain.colorPicked = true
        colored.color = .red; colored.colorPicked = true
        let store = HostStore(url: url)
        store.add(plain); store.add(colored)
        for hosts in [store.hosts, HostStore(url: url).hosts] {
            XCTAssertEqual(hosts.map(\.color), [.uncolored, .red])
            let drawn = try hosts.map { try XCTUnwrap(WatchTint.components(WatchSnapshotBuilder.tint($0.tint))) }
            XCTAssertEqual(drawn[0].red, drawn[0].green, accuracy: 0.005)
            XCTAssertEqual(drawn[0].green, drawn[0].blue, accuracy: 0.005)
            XCTAssertGreaterThan(drawn[1].red - drawn[1].blue, 0.2)
            var red: CGFloat = 0, green: CGFloat = 0, blue: CGFloat = 0
            UIColor(hosts[0].tint.color).getRed(&red, green: &green, blue: &blue, alpha: nil)
            XCTAssertEqual(red, green, accuracy: 0.005)
            XCTAssertEqual(green, blue, accuracy: 0.005)
        }
    }

    /// A hosts file this build cannot read is moved aside, never written over by the next save (Remove all data deletes
    /// it); a multiplexer preference this build does not know reads as Automatic instead of making the file unreadable.
    func testAnUnreadableFileIsKeptAsideAndAnUnknownPreferenceIsAutomatic() throws {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let url = directory.appendingPathComponent("hosts.json")
        let broken = Data(#"{"version":1,"hosts":[{"id":"not a host"}]}"#.utf8)
        try broken.write(to: url)
        let store = HostStore(url: url)
        XCTAssertTrue(store.hosts.isEmpty)
        store.add(host("studio"))
        XCTAssertEqual(HostStore(url: url).hosts.map(\.name), ["studio"])
        let aside = try FileManager.default.contentsOfDirectory(atPath: directory.path).filter { $0.hasPrefix("hosts.json.unreadable-") }
        XCTAssertEqual(aside.count, 1)
        XCTAssertEqual(try Data(contentsOf: directory.appendingPathComponent(aside[0])), broken, "The user's file is kept as it was")
        MobileFiles.removeUnreadable(in: directory)
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: directory.path), ["hosts.json"])

        var object = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(host("ai"))) as? [String: Any])
        object["multiplexer"] = "zellij"
        let decoded = try JSONDecoder().decode(HostRecord.self, from: JSONSerialization.data(withJSONObject: object))
        XCTAssertEqual(decoded.name, "ai")
    }

    /// Hosts survive a relaunch whole, in order, from an owner-only file.
    /// A failed save keeps the edit in memory, flagged unsaved, and Spaces' notice names it with a retry; the retry
    /// that reaches the disk clears it. Keys fail the same way.
    func testAFailedSaveIsShownAndRetried() async throws {
        // A file where the store's folder should be: every write fails until it goes.
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let blocked = directory.appendingPathComponent("support")
        try Data().write(to: blocked)
        let store = HostStore(url: blocked.appendingPathComponent("hosts.json"))
        let keys = KeyStore(url: blocked.appendingPathComponent("keys.json"), vault: MemoryVault(), keyProtection: .none,
                            secureEnclaveAvailable: false)
        let sessions = TestSupport.owned(HostSessions(store: store, keys: keys, knownHosts: KnownHostStore(url: nil),
                                    driver: ScriptedHostSessionDriver()))
        let actions: SpacesHostActions = sessions
        XCTAssertNil(actions.saveFailure)

        let studio = host("studio")
        store.add(studio)
        XCTAssertEqual(store.hosts.map(\.name), ["studio"], "kept in memory")
        XCTAssertEqual(store.unsaved, [studio.id])
        XCTAssertNotNil(store.saveError)
        let key = try await keys.generateED25519(label: "phone")
        XCTAssertEqual(keys.unsaved, [key.id])
        let notice = try XCTUnwrap(actions.saveFailure)
        XCTAssertTrue(notice.hasPrefix("studio isn't saved on this \(MobileDevice.name): "), notice)
        XCTAssertTrue(notice.contains("\nThe key “phone” isn't saved on this \(MobileDevice.name): "), notice)

        actions.retrySave()
        XCTAssertNotNil(actions.saveFailure, "still blocked")
        try FileManager.default.removeItem(at: blocked)
        actions.retrySave()
        XCTAssertNil(actions.saveFailure)
        XCTAssertTrue(store.unsaved.isEmpty)
        XCTAssertTrue(keys.unsaved.isEmpty)
        XCTAssertEqual(HostStore(url: store.url).hosts.map(\.name), ["studio"])
        XCTAssertEqual(KeyStore(url: keys.url, vault: MemoryVault(), keyProtection: .none, secureEnclaveAvailable: false)
            .keys.map(\.label), ["phone"])
    }

    func testHostsRoundTripThroughThePrivateFile() throws {
        let url = directory.appendingPathComponent("hosts.json")
        let store = HostStore(url: url)
        var studio = host("studio", auth: .key(UUID()))
        studio.port = 2222
        studio.lastConnected = Date(timeIntervalSince1970: 1_800_000_000)
        studio.system = HostSystem(os: "Linux", distribution: "ubuntu", name: "Ubuntu 24.04.1 LTS")
        studio.osLabel = "Ubuntu 24.04"
        studio.parked = true
        store.add(studio)
        store.add(host("ai"))
        XCTAssertEqual(store.hosts.map(\.order), [0, 1])

        let reloaded = HostStore(url: url)
        XCTAssertEqual(reloaded.hosts, store.hosts)
        XCTAssertEqual(reloaded.hosts.first?.port, 2222)
        XCTAssertEqual(reloaded.hosts.first?.tintSeed, studio.id.uuidString)
        let permissions = try FileManager.default.attributesOfItem(atPath: url.path)[.posixPermissions] as? Int
        XCTAssertEqual(permissions, 0o600)
        XCTAssertEqual(try url.resourceValues(forKeys: [.isExcludedFromBackupKey]).isExcludedFromBackup, true)
    }

    /// The multiplexer older builds saved per host is ignored, one Dispatch no longer supports included: the record reads
    /// as any other and stops carrying it once saved.
    func testARecordWithASavedMultiplexerStillLoads() throws {
        func record(_ multiplexer: String) -> String {
            #"{"id":"6F1C0D7E-2B7A-4E1B-9C55-8A1D2E3F4A5B","name":"studio","address":"studio.local","port":2222,"#
                + #""user":"alex","auth":{"password":{}},"multiplexer":"\#(multiplexer)","helper":true,"chat":true,"files":true,"#
                + #""order":0,"tintSeed":"6F1C0D7E-2B7A-4E1B-9C55-8A1D2E3F4A5B"}"#
        }
        let automatic = try JSONDecoder().decode(HostRecord.self, from: Data(record("auto").utf8))
        XCTAssertEqual(automatic.port, 2222)
        for name in ["herdr", "tmux"] {
            XCTAssertEqual(try JSONDecoder().decode(HostRecord.self, from: Data(record(name).utf8)), automatic, name)
        }
        let saved = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(automatic)) as? [String: Any])
        XCTAssertNil(saved["multiplexer"])
    }

    /// A record saved before the Helper switch existed reads with the helper on and its Chat as saved; without the helper
    /// Chat always reads off, from a file, the initializer or a later edit, and turning the helper off turns Chat off.
    func testARecordSavedBeforeTheHelperSwitchKeepsTheHelper() throws {
        let old = #"{"id":"6F1C0D7E-2B7A-4E1B-9C55-8A1D2E3F4A5B","name":"studio","address":"studio.local","port":22,"#
            + #""user":"alex","auth":{"password":{}},"multiplexer":"tmux","chat":false,"order":0,"#
            + #""tintSeed":"6F1C0D7E-2B7A-4E1B-9C55-8A1D2E3F4A5B"}"#
        let decoded = try JSONDecoder().decode(HostRecord.self, from: Data(old.utf8))
        XCTAssertTrue(decoded.helper)
        XCTAssertFalse(decoded.chat, "kept as saved")
        var chatOn = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(old.utf8)) as? [String: Any])
        chatOn["chat"] = true
        let on = try JSONDecoder().decode(HostRecord.self, from: JSONSerialization.data(withJSONObject: chatOn))
        XCTAssertTrue(on.helper)
        XCTAssertTrue(on.chat)

        var plain = chatOn
        plain["helper"] = false
        let decodedPlain = try JSONDecoder().decode(HostRecord.self, from: JSONSerialization.data(withJSONObject: plain))
        XCTAssertFalse(decodedPlain.helper)
        XCTAssertFalse(decodedPlain.chat, "no Chat without the helper, whatever the file says")
        let saved = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(decodedPlain)) as? [String: Any])
        XCTAssertEqual(saved["helper"] as? Bool, false)
        XCTAssertEqual(saved["chat"] as? Bool, false)

        XCTAssertFalse(HostRecord(name: "ai", address: "ai.local", user: "alex", auth: .password, helper: false, chat: true).chat)
        var edited = on
        edited.helper = false
        XCTAssertFalse(edited.chat, "turning the helper off turns Chat off")
        edited.chat = true
        XCTAssertFalse(edited.chat, "and keeps it off")
        edited.helper = true
        XCTAssertFalse(edited.chat, "turning the helper on leaves Chat to the user")
        edited.chat = true
        XCTAssertTrue(edited.chat)
    }

    func testUpdateRemoveAndReorder() {
        let store = HostStore(url: directory.appendingPathComponent("hosts.json"))
        let a = host("a"), b = host("b"), c = host("c")
        [a, b, c].forEach(store.add)
        store.move(fromOffsets: [2], toOffset: 0)
        XCTAssertEqual(store.hosts.map(\.name), ["c", "a", "b"])
        XCTAssertEqual(store.hosts.map(\.order), [0, 1, 2])
        store.move(fromOffsets: [0], toOffset: 3)
        XCTAssertEqual(store.hosts.map(\.name), ["a", "b", "c"])

        var renamed = b
        renamed.name = "bee"
        renamed.order = 99
        store.update(renamed)
        XCTAssertEqual(store.hosts.map(\.name), ["a", "bee", "c"], "An update keeps the host's place")
        store.remove(a.id)
        XCTAssertEqual(store.hosts.map(\.name), ["bee", "c"])
        XCTAssertEqual(store.hosts.map(\.order), [0, 1])
        XCTAssertEqual(HostStore(url: store.url).hosts.map(\.name), ["bee", "c"])
    }

    /// A file from another version, or a damaged one, starts empty rather than failing.
    func testUnreadableFileStartsEmpty() throws {
        let url = directory.appendingPathComponent("hosts.json")
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        try Data(#"{"version": 2, "hosts": []}"#.utf8).write(to: url)
        XCTAssertEqual(HostStore(url: url).hosts, [])
        try Data("not json".utf8).write(to: url)
        XCTAssertEqual(HostStore(url: url).hosts, [])
    }

    func testKnownHostsVerifyMatchUnknownAndMismatch() {
        let url = directory.appendingPathComponent("known_hosts.json")
        let store = KnownHostStore(url: url)
        let key = SSHKeyEncoding.string("ssh-ed25519") + SSHKeyEncoding.string(Array(repeating: UInt8(7), count: 32))
        let other = SSHKeyEncoding.string("ssh-ed25519") + SSHKeyEncoding.string(Array(repeating: UInt8(8), count: 32))
        XCTAssertEqual(store.verify(host: "Studio.local", port: 22, algorithm: "ssh-ed25519", key: key), .unknown)

        let seen = Date(timeIntervalSince1970: 1_800_000_000)
        store.trust(host: "Studio.local", port: 22, algorithm: "ssh-ed25519", key: key, fingerprint: SSHKeyEncoding.fingerprint(key), at: seen)
        XCTAssertEqual(store.verify(host: "studio.local", port: 22, algorithm: "ssh-ed25519", key: key), .match,
                       "Host names compare without case")
        XCTAssertEqual(store.verify(host: "studio.local", port: 2222, algorithm: "ssh-ed25519", key: key), .unknown,
                       "Another port is another host")
        let trusted = KnownHostStore.Entry(algorithm: "ssh-ed25519", key: key, firstSeen: seen, fingerprint: SSHKeyEncoding.fingerprint(key))
        XCTAssertEqual(store.verify(host: "studio.local", port: 22, algorithm: "ssh-ed25519", key: other), .mismatch(trusted))
        XCTAssertEqual(store.verify(host: "studio.local", port: 22, algorithm: "ecdsa-sha2-nistp256", key: key),
                       .mismatch(trusted), "Another algorithm is a mismatch, not a new key")

        let reloaded = KnownHostStore(url: url)
        XCTAssertEqual(reloaded.verify(host: "studio.local", port: 22, algorithm: "ssh-ed25519", key: key), .match)
        XCTAssertEqual(reloaded.entry(host: "studio.local", port: 22)?.firstSeen, seen)
        reloaded.forget(host: "STUDIO.local", port: 22)
        XCTAssertEqual(KnownHostStore(url: url).verify(host: "studio.local", port: 22, algorithm: "ssh-ed25519", key: key),
                       .unknown)
    }

    /// An unreadable or other-version `known_hosts.json` fails closed: nothing is trusted, asked about or written, and the
    /// file stays where it is until the user chooses Retry (read again) or Reset (set it aside, start empty).
    /// An entry saved before fingerprints were (0.1.11's) shows its key's SHA-256 without hydration, never traps.
    func testAKnownHostSavedWithoutItsFingerprintShowsOne() throws {
        let key = Data((0..<51).map { UInt8($0) })
        let entry = KnownHostStore.Entry(algorithm: "ssh-ed25519", key: key, firstSeen: Date(timeIntervalSince1970: 1_800_000_000))
        XCTAssertEqual(entry.fingerprint, SSHKeyEncoding.fingerprint(key))
    }

    func testUnreadableKnownHostsFailClosedUntilRetryOrReset() throws {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let url = directory.appendingPathComponent("known_hosts.json")
        let other = Data(#"{"version":2,"hosts":{}}"#.utf8)
        try other.write(to: url)
        let key = Data([1, 2, 3])
        let store = KnownHostStore(url: url)
        XCTAssertTrue(store.unreadable)
        XCTAssertEqual(store.verify(host: "studio", port: 22, algorithm: "ssh-ed25519", key: key), .unavailable,
                       "not unknown: an empty list would ask about every host as on first use")
        store.trust(host: "studio", port: 22, algorithm: "ssh-ed25519", key: key, fingerprint: SSHKeyEncoding.fingerprint(key))
        store.forget(host: "studio", port: 22)
        XCTAssertEqual(try Data(contentsOf: url), other, "never written over")
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: directory.path), ["known_hosts.json"],
                       "not moved aside silently")

        XCTAssertFalse(store.retryRead(), "still unreadable")
        try FileManager.default.removeItem(at: url)
        let readable = KnownHostStore(url: url)
        readable.trust(host: "studio", port: 22, algorithm: "ssh-ed25519", key: key, fingerprint: SSHKeyEncoding.fingerprint(key))
        XCTAssertTrue(store.retryRead(), "Retry reads it once it is readable")
        XCTAssertEqual(store.verify(host: "studio", port: 22, algorithm: "ssh-ed25519", key: key), .match)

        try other.write(to: url)
        let damaged = KnownHostStore(url: url)
        damaged.reset()
        XCTAssertFalse(damaged.unreadable)
        XCTAssertEqual(damaged.verify(host: "studio", port: 22, algorithm: "ssh-ed25519", key: key), .unknown)
        let aside = try FileManager.default.contentsOfDirectory(atPath: directory.path).filter { $0.hasPrefix("known_hosts.json.unreadable-") }
        XCTAssertEqual(aside.count, 1, "Reset keeps the file aside")
        XCTAssertFalse(FileManager.default.fileExists(atPath: url.path))
    }

    func testKnownHostNamesFollowOpenSSH() {
        XCTAssertEqual(KnownHostStore.key(host: "Studio", port: 22), "studio")
        XCTAssertEqual(KnownHostStore.key(host: "studio", port: 2222), "[studio]:2222")
        XCTAssertEqual(KnownHostStore.key(host: "fd00::1", port: 22), "[fd00::1]:22")
    }

    /// A new host takes the colour the fewest hosts show (HostRegistry.assignColors), its hash breaking ties, and keeps
    /// it; a host saved before colours were kept shows its hash's.
    func testANewHostTakesTheLeastUsedColour() {
        let store = HostStore(url: nil)
        var colours: [HostColor] = []
        for index in 0..<HostColor.allCases.count {
            store.add(HostRecord(name: "h\(index)", address: "h\(index)", user: "sam", auth: .password, tintSeed: "machine-\(index % 2)"))
            colours.append(store.hosts.last!.color!)
        }
        XCTAssertEqual(Set(colours).count, HostColor.allCases.count, "Eight hosts, eight colours, though two machines' hashes")
        var edited = store.hosts[0]
        edited.name = "renamed"
        store.update(edited)
        XCTAssertEqual(store.hosts[0].color, colours[0], "An edit keeps the colour")
        XCTAssertEqual(HostStore.freeColor(seed: 3, among: []), HostColor.allCases[3])
    }
}
