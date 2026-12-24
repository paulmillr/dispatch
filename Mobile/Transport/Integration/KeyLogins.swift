import Foundation
import MobileTransport
import Synchronization

/// Which keys logged in where (upstream 0.1.10 Mobile/Transport/Integration/HostLogin.swift `KeyLogins`, docs/ios.md
/// Connection), asked by the linked helper (helper/ssh transport.rs through `HelperSSHEngine`). A key that logged in at an
/// endpoint (address, port and user as the host names them) goes direct there first on the next connection (one round
/// trip instead of three), then as usual. A direct attempt the server refuses forgets it, so the next connection asks
/// first again; one whose signer declined or that was cancelled changes nothing. A key is never sent direct to an
/// endpoint again this run (`barred`) once a direct attempt there went unanswered (the connection ended first, or no
/// answer came in time), or was refused while the same key, asked first, then logged in on that connection.
///
/// With a `url` what is remembered is saved there (`key-logins.json`: address, port, user and the key's fingerprint,
/// one key per endpoint), so the first connection after a launch goes direct too. What is barred never is: a connection
/// lost during one login must not cost every later launch its direct login, so each run finds out again. The file only
/// saves round trips: one that is missing or cannot be read is an empty memory, and a failed save is not reported (the
/// next change writes all of it again).
final class KeyLogins: HelperKeyLogins {
    fileprivate struct Site: Hashable, Sendable {
        let host: String
        let port: Int
        let user: String
        /// The public key's fingerprint (`SSHKey.fingerprint`, `SHA256:`).
        let key: String
        var endpoint: Endpoint { Endpoint(host: host, port: port, user: user) }
    }

    fileprivate struct Endpoint: Hashable, Sendable {
        let host: String
        let port: Int
        let user: String
    }

    private struct Document: Codable {
        struct Login: Codable {
            let host: String
            let port: Int
            let user: String
            let key: String
        }

        var version = 1
        var logins: [Login]
    }

    private typealias State = (remembered: Set<Site>, barred: Set<Site>)

    /// The app's, saved (key-logins.json): every app `HostSessions` shares it (HostSessions+App).
    static let app = KeyLogins(url: MobileFiles.keyLogins)

    private let url: URL?
    private let state: Mutex<State>

    /// `url` nil remembers for the run only (tests, previews, a store kept in memory).
    init(url: URL? = nil) {
        self.url = url
        let saved = url.flatMap { MobileFiles.read(Document.self, from: $0, version: 1, keep: false)?.logins } ?? []
        state = Mutex((Set(saved.map { Site(host: $0.host, port: $0.port, user: $0.user, key: $0.key) }), []))
    }

    func direct(host: String, port: Int, user: String, key: String) -> Bool {
        let site = Site(host: host, port: port, user: user, key: key)
        return state.withLock { $0.remembered.contains(site) && !$0.barred.contains(site) }
    }

    func answered(host: String, port: Int, user: String, key: String, login: HelperKeyLogin) {
        let site = Site(host: host, port: port, user: user, key: key)
        change { state in
            switch login {
            case .directLoggedIn, .directWithdrawn: break
            case .directRefused: state.remembered.remove(site)
            case .directUnanswered:
                state.remembered.remove(site)
                state.barred.insert(site)
            // Asked first right after its own direct attempt was refused: barred for the run.
            case .loggedInAfterRefusal:
                state.barred.insert(site)
                state.remembered.remove(site)
            // Remembered, in place of any other key remembered at that endpoint.
            case .loggedIn:
                guard !state.barred.contains(site), !state.remembered.contains(site) else { return }
                state.remembered = state.remembered.filter { $0.endpoint != site.endpoint }
                state.remembered.insert(site)
            }
        }
    }

    /// The saved hosts are `hosts`: forgets every endpoint none of them names (a removed host, an edited address, port
    /// or user, a host tried in Add host and never saved).
    func keep(_ hosts: [HostRecord]) {
        let endpoints = Set(hosts.map { Endpoint(host: $0.address, port: $0.port, user: $0.user) })
        change { state in
            state.remembered = state.remembered.filter { endpoints.contains($0.endpoint) }
            state.barred = state.barred.filter { endpoints.contains($0.endpoint) }
        }
    }

    /// Forgets everything and removes the file (Settings' Remove all data).
    func removeAll() {
        state.withLock { state in
            state = ([], [])
            if let url { try? FileManager.default.removeItem(at: url) }
        }
    }

    /// Changes the memory and saves what is remembered when that changed, under the lock: saves land in order.
    private func change(_ body: (inout State) -> Void) {
        state.withLock { state in
            let before = state.remembered
            body(&state)
            guard let url, state.remembered != before else { return }
            let logins = state.remembered
                .map { Document.Login(host: $0.host, port: $0.port, user: $0.user, key: $0.key) }
                .sorted { ($0.host, $0.port, $0.user, $0.key) < ($1.host, $1.port, $1.user, $1.key) }
            try? MobileFiles.write(Document(logins: logins), to: url)
        }
    }
}
