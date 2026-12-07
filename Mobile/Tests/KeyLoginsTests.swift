import Foundation
import MobileTransport
import XCTest
@testable import DispatchMobile

/// Upstream 0.1.10 SSHDriverTests testKeyLoginsRememberAKeyForTheRunOnly (1243), testSavedKeyLoginsOutliveTheRun
/// (1310) and testKeyLoginsFollowTheSavedHosts (1379), on our API: the linked helper plans the logins (helper/ssh
/// transport.rs; its outcomes per attempt: keys.test.rs a_direct_logins_outcome_is_what_key_logins_hears) and asks
/// `direct` and tells `answered` through HelperSSHEngine. Upstream's `kinds(...) == ["direct", "key"]` is `direct(...)`
/// true here, `["key"]` false. Upstream's `loggedIn(plan, credential: 1 or nil)` (another credential logged in) tells
/// KeyLogins nothing here: the helper reports only the key's own attempts.
@MainActor
final class KeyLoginsTests: XCTestCase {
    private struct Endpoint { let host: String, port: Int, user: String }
    private let key = "SHA256:key", other = "SHA256:other"
    private let studio = Endpoint(host: "studio.local", port: 22, user: "alex")

    private func direct(_ logins: KeyLogins, _ key: String, _ at: Endpoint) -> Bool {
        logins.direct(host: at.host, port: at.port, user: at.user, key: key)
    }

    private func tell(_ logins: KeyLogins, _ key: String, _ at: Endpoint, _ login: HelperKeyLogin...) {
        for login in login { logins.answered(host: at.host, port: at.port, user: at.user, key: key, login: login) }
    }

    func testKeyLoginsRememberAKeyForTheRunOnly() {
        let logins = KeyLogins()
        XCTAssertFalse(direct(logins, key, studio), "the first connection asks first")
        tell(logins, key, studio, .loggedIn)
        XCTAssertTrue(direct(logins, key, studio))
        for (key, endpoint) in [(other, studio), (key, Endpoint(host: "studio.local", port: 2222, user: "alex")),
                                (key, Endpoint(host: "studio.local", port: 22, user: "sam")),
                                (key, Endpoint(host: "192.0.2.1", port: 22, user: "alex"))] {
            XCTAssertFalse(direct(logins, key, endpoint), "\(endpoint) \(key)")
        }

        // Logged in direct: kept. The signer declined, or the login was cancelled: nothing learnt, kept.
        tell(logins, key, studio, .directLoggedIn)
        XCTAssertTrue(direct(logins, key, studio))
        tell(logins, key, studio, .directWithdrawn)
        XCTAssertTrue(direct(logins, key, studio))

        // Refused direct and the login failed: forgotten, asked again.
        tell(logins, key, studio, .directRefused)
        XCTAssertFalse(direct(logins, key, studio))
        tell(logins, key, studio, .loggedIn)
        XCTAssertTrue(direct(logins, key, studio), "logged in asked: direct again")

        // Refused direct, then accepted asked on the same connection: never direct there again this run.
        tell(logins, key, studio, .directRefused, .loggedInAfterRefusal)
        XCTAssertFalse(direct(logins, key, studio))
        tell(logins, key, studio, .loggedIn)
        XCTAssertFalse(direct(logins, key, studio), "a server that takes only queried keys")

        // Unanswered: the next connection asks first, logs in, and the key is still never sent direct there again this
        // run. Another endpoint is not affected.
        let buildHost = Endpoint(host: "build.example", port: 22, user: "alex")
        tell(logins, key, buildHost, .loggedIn)
        XCTAssertTrue(direct(logins, key, buildHost))
        tell(logins, key, buildHost, .directUnanswered)
        XCTAssertFalse(direct(logins, key, buildHost))
        tell(logins, key, buildHost, .loggedIn)
        XCTAssertFalse(direct(logins, key, buildHost), "a server that cannot take a request before its accept")
        let nas = Endpoint(host: "nas.local", port: 22, user: "alex")
        tell(logins, key, nas, .loggedIn)
        XCTAssertTrue(direct(logins, key, nas))

        XCTAssertFalse(direct(KeyLogins(), key, nas), "another memory")
    }

    func testSavedKeyLoginsOutliveTheRun() throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("key-logins-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: folder) }
        let url = folder.appendingPathComponent("key-logins.json")
        let buildHost = Endpoint(host: "build.example", port: 2222, user: "sam")
        let launched = { (key: String, endpoint: Endpoint) in self.direct(KeyLogins(url: url), key, endpoint) }
        struct Saved: Decodable, Equatable {
            struct Login: Decodable, Equatable { let host: String, port: Int, user: String, key: String }
            let version: Int
            let logins: [Login]
        }
        let saved = { try JSONDecoder().decode(Saved.self, from: Data(contentsOf: url)).logins }

        var logins = KeyLogins(url: url)
        XCTAssertFalse(direct(logins, key, studio), "no file yet")
        XCTAssertFalse(FileManager.default.fileExists(atPath: url.path), "nothing learnt, nothing written")
        tell(logins, key, studio, .loggedIn)
        tell(logins, other, buildHost, .loggedIn)
        XCTAssertEqual(try saved(), [.init(host: "build.example", port: 2222, user: "sam", key: other),
                                     .init(host: "studio.local", port: 22, user: "alex", key: key)])
        XCTAssertEqual(try FileManager.default.attributesOfItem(atPath: url.path)[.posixPermissions] as? Int, 0o600)
        XCTAssertTrue(launched(key, studio), "the first connection after a launch")
        XCTAssertTrue(launched(other, buildHost))
        XCTAssertFalse(launched(other, studio), "another key")
        XCTAssertFalse(launched(key, Endpoint(host: "studio.local", port: 22, user: "sam")), "another user")

        // A direct login, a withdrawn one: the file is as it was. A refused one: forgotten in the next run too.
        logins = KeyLogins(url: url)
        tell(logins, key, studio, .directLoggedIn)
        tell(logins, key, studio, .directWithdrawn)
        XCTAssertTrue(launched(key, studio))
        tell(logins, key, studio, .directRefused)
        XCTAssertFalse(launched(key, studio))
        XCTAssertEqual(try saved().map(\.host), ["build.example"])

        // Unanswered: forgotten, and barred for that run only. The next run asks first, logs in and goes direct again.
        tell(logins, other, buildHost, .directUnanswered, .loggedIn)
        XCTAssertFalse(direct(logins, other, buildHost), "barred this run")
        XCTAssertEqual(try saved(), [])
        logins = KeyLogins(url: url)
        XCTAssertFalse(direct(logins, other, buildHost))
        tell(logins, other, buildHost, .loggedIn)
        XCTAssertTrue(launched(other, buildHost), "not barred in the next run")

        // Another key logs in at the endpoint: it takes the first one's place.
        tell(logins, key, buildHost, .loggedIn)
        XCTAssertEqual(try saved(), [.init(host: "build.example", port: 2222, user: "sam", key: key)])
        XCTAssertFalse(launched(other, buildHost))

        // A damaged file is an empty memory, left where it is until the next login writes over it.
        try Data("not json".utf8).write(to: url)
        logins = KeyLogins(url: url)
        XCTAssertFalse(direct(logins, key, buildHost))
        XCTAssertEqual(try Data(contentsOf: url), Data("not json".utf8))
        tell(logins, key, studio, .loggedIn)
        XCTAssertEqual(try saved().map(\.host), ["studio.local"])

        // Remove all data: the memory and the file.
        logins.removeAll()
        XCTAssertFalse(direct(logins, key, studio))
        XCTAssertFalse(FileManager.default.fileExists(atPath: url.path))
    }

    func testKeyLoginsFollowTheSavedHosts() throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("key-logins-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: folder) }
        let url = folder.appendingPathComponent("key-logins.json")
        let host = { (name: String) in HostRecord(name: name, address: name + ".local", user: "alex", auth: .key(UUID())) }
        let at = { (record: HostRecord) in Endpoint(host: record.address, port: record.port, user: record.user) }
        var studio = host("studio")
        let buildHost = host("build"), twin = host("build"), nas = host("nas")
        let before = KeyLogins(url: url)
        for record in [studio, buildHost, nas] { tell(before, key, at(record), .loggedIn) }

        let logins = KeyLogins(url: url)
        let sessions = TestSupport.owned(HostSessions(store: HostStore(url: nil, hosts: [studio, buildHost, twin]),
                                    keys: KeyStore(url: nil, vault: MemoryVault(), keyProtection: .none, secureEnclaveAvailable: false),
                                    knownHosts: KnownHostStore(url: nil), driver: ScriptedHostSessionDriver(), keyLogins: logins))
        XCTAssertFalse(direct(logins, key, at(nas)), "no saved host: dropped at launch")
        XCTAssertFalse(direct(KeyLogins(url: url), key, at(nas)), "in the file too")
        XCTAssertTrue(direct(logins, key, at(studio)))

        sessions.remove(buildHost.id)
        XCTAssertTrue(direct(logins, key, at(buildHost)), "another host has that address, port and user")
        sessions.remove(twin.id)
        XCTAssertFalse(direct(logins, key, at(buildHost)))

        var renamed = studio
        renamed.name = "desk"
        sessions.update(renamed)
        XCTAssertTrue(direct(logins, key, at(studio)), "not an edit of where it connects")
        let old = studio
        studio.port = 2222
        sessions.update(studio)
        XCTAssertFalse(direct(logins, key, at(old)), "the port changed")
        XCTAssertFalse(direct(KeyLogins(url: url), key, at(old)))
    }
}
