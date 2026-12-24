import DispatchWire
import Foundation
import MobileTransport
import os
import UIKit

extension HostSessions {
    /// The app's hosts: the saved stores in the app container and the Keychain, connected at once (the app starts
    /// in the foreground). `DISPATCH_MOBILE_SCRIPTED=1` (Debug) shows scripted demo hosts in memory instead, for
    /// screenshots and UI tests; nothing is read or written.
    static func app(environment: [String: String] = ProcessInfo.processInfo.environment) -> HostSessions {
        #if DEBUG
        // The simulator demo (`./build.sh --ios --demo`): demo hosts behind an in-process helper, nothing saved.
        if DemoScenario.enabled { return DemoScenario.sessions() }
        if let scripted = environment["DISPATCH_MOBILE_SCRIPTED"], scripted != "0" {
            return demo(empty: scripted == "empty", studio: scripted == "empty" ? .trust : DemoStudio(rawValue: scripted) ?? .connects)
        }
        #endif
        #if DEBUG
        // Live UI tests against a fixture sshd (docs/ios.md, Testing): nothing saved, no Face ID.
        if environment["DISPATCH_MOBILE_STORE"] == "memory" {
            let sessions = HostSessions(store: HostStore(url: nil), knownHosts: KnownHostStore(url: nil),
                                        keys: KeyStore(url: nil, vault: MemoryVault(), keyProtection: .none), keyLogins: KeyLogins())
            sessions.testHooks(environment)
            return sessions
        }
        #endif
        let sessions = HostSessions(store: HostStore(), knownHosts: KnownHostStore(), keys: KeyStore(keyProtection: Self.keyProtection))
        sessions.lingerLength = appLinger
        sessions.backgroundTime = { expired in WatchBridge.applicationBackgroundTask("Hosts linger", expired: expired) }
        #if DEBUG
        sessions.testHooks(environment)
        #endif
        migrateProtection(sessions.keys)
        return sessions
    }

    /// How long the app's connected hosts stay connected in the background (`lingerLength`): inside the some 30 s of
    /// background time iOS gives an app that asks.
    static let appLinger: Duration = .seconds(25)

    /// Older builds kept passwords and passphrases `WhenUnlockedThisDeviceOnly` and the app's files class A, so nothing
    /// could log in with the phone locked: moves both to after first unlock (`MobileFiles.reclassify`,
    /// `KeyStore.migrateSecrets`; neither touches a key behind Face ID). Now if the phone is unlocked, else at its next
    /// unlock: a launch for a watch request or background refresh can come while it is locked.
    private static func migrateProtection(_ keys: KeyStore) {
        Task { @MainActor in
            if !UIApplication.shared.isProtectedDataAvailable {
                for await _ in NotificationCenter.default.notifications(named: UIApplication.protectedDataDidBecomeAvailableNotification) {
                    break
                }
            }
            let files = await Task.detached(priority: .utility) { MobileFiles.reclassify() }.value
            if files > 0 {
                Logger(subsystem: "yachts.dispatch.mobile", category: "Keys").notice("Files: \(files) moved to class C")
            }
            keys.retryRemovals()
            await keys.migrateSecrets()
        }
    }

    /// The app's sessions over SSH, connecting in the foreground. A launch in the background (the app refresh task)
    /// connects nothing until the app comes to the foreground: the refresh has its own sessions.
    /// The linked helper's SSH (the Swift engine, HelperSSHEngine) is registered here, before any host connects, with
    /// this `keyLogins`: by default the app's one (key-logins.json), which the refresh task's sessions share.
    convenience init(store: HostStore, knownHosts: KnownHostStore, keys: KeyStore, keyLogins: KeyLogins = .app) {
        HelperSSHEngine.register(keyLogins: keyLogins)
        self.init(store: store, keys: keys, knownHosts: knownHosts, driver: MobileHostSessionDriver(), keyLogins: keyLogins,
                  active: UIApplication.shared.applicationState != .background)
    }

    /// Face ID guards private keys on a device; the simulator has no enrolled face, so its keys are plain Keychain
    /// items (the device checks in docs/ios.md cover biometry).
    static var keyProtection: KeyProtection {
        #if targetEnvironment(simulator)
        .none
        #else
        .biometry
        #endif
    }

    #if DEBUG
    /// Debug hooks for live runs against fixture hosts:
    /// `DISPATCH_MOBILE_AUTHORIZE_KEYS` (a path) appends every new key's
    /// `authorized_keys` line to that file (the fixture sshd's).
    private func testHooks(_ environment: [String: String]) {
        if let path = environment["DISPATCH_MOBILE_AUTHORIZE_KEYS"] {
            keys.added = { key in
                guard let handle = FileHandle(forWritingAtPath: path) else { return }
                defer { try? handle.close() }
                _ = try? handle.seekToEnd()
                try? handle.write(contentsOf: Data((key.publicKey + "\n").utf8))
            }
        }
    }
    #endif

    /// How the demo's "studio" (and any host added in the demo) connects: as the mockups show it, asking about its
    /// host key, offering a key that differs from the trusted one, or without tmux or herdr.
    enum DemoStudio: String { case connects, trust, mismatch, nomux }

    /// The mockups' hosts over the scripted driver: two Macs with agents, a third Mac, and an offline Linux VPS.
    static func demo(empty: Bool = false, studio: DemoStudio = .connects) -> HostSessions {
        let studioKey = Data(base64Encoded: "AAAAC3NzaC1lZDI1NTE5AAAAIAUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUF")!
        let now = Date()
        let hosts = empty ? [] : [
            HostRecord(name: "ai", address: "ai.tail3f.ts.net", user: "alex", auth: .password, order: 0,
                       lastConnected: now.addingTimeInterval(-600), tintSeed: "demo-ai", system: .mac, osLabel: "macOS 26.1"),
            HostRecord(name: "mba2", address: "mba2.tail3f.ts.net", user: "alex", auth: .password, order: 1,
                       lastConnected: now, tintSeed: "demo-mba2", system: .mac, osLabel: "macOS 26.1"),
            HostRecord(name: "studio", address: "studio.tail3f.ts.net", user: "alex", auth: .password, order: 2,
                       lastConnected: now.addingTimeInterval(-1800), tintSeed: "demo-studio", system: .mac, osLabel: "macOS 26.1"),
            HostRecord(name: "vps", address: "vps.example.net", user: "root", auth: .password, order: 3,
                       lastConnected: now.addingTimeInterval(-5 * 86_400), tintSeed: "demo-vps",
                       system: HostSystem(os: "Linux", distribution: "debian", name: "Debian GNU/Linux 13 (trixie)"), osLabel: "Debian 13"),
        ]
        let driver = ScriptedHostSessionDriver(silent: true) { host in
            switch host.name {
            case "vps": return [.event(.link(.connecting)), .sleep(.milliseconds(100)), .event(.link(.failed("Connection timed out")))]
            case "ai":
                return [.event(.link(.connecting)), .sleep(.milliseconds(85)), .event(.following("herdr")),
                        .ready(machine: HostFixture.machine(identity: "demo-ai", hostname: "ai"),
                               backends: HostFixture.backends(["herdr", "tmux"], versions: ["herdr": "0.9.3", "tmux": "3.7"]),
                               topology: HostFixture.topology([.init(name: "dispatch", cwd: "/Users/alex/src/dispatch", tabs: 2, agents: 2),
                                                               .init(name: "notes", cwd: "/Users/alex/notes", tabs: 1, agents: 0)])),
                        .event(.latency(.milliseconds(24))), .hold]
            case "mba2":
                return [.event(.link(.connecting)), .sleep(.milliseconds(95)), .event(.following("tmux")),
                        .ready(machine: HostFixture.machine(identity: "demo-mba2", hostname: "mba2"),
                               backends: HostFixture.backends(["tmux"], versions: ["tmux": "3.7"]),
                               topology: HostFixture.topology([.init(name: "web", cwd: "/Users/alex/src/web", tabs: 3, agents: 1),
                                                               .init(name: "infra", cwd: "/Users/alex/src/infra", tabs: 2, agents: 1)])),
                        .event(.latency(.milliseconds(41))), .hold]
            default:
                let offer = HostKeyOffer(host: host.address, port: host.port, algorithm: "ssh-ed25519", key: studioKey, fingerprint: "SHA256:JRp7tI7Meq1UAkL99HeWdwYGfeoqeGzeDjapVjNvKkA")
                switch studio {
                case .connects: return ScriptedHostSessionDriver.connects(host, latency: .milliseconds(38))
                case .trust, .mismatch:
                    return [.event(.link(.connecting)), .hostKey(offer)] + ScriptedHostSessionDriver.connects(host, latency: .milliseconds(38))
                case .nomux:
                    return [.ready(machine: HostFixture.machine(), backends: Api.MuxBackends(), topology: nil),
                            .event(.latency(.milliseconds(38))), .hold]
                }
            }
        }
        let knownHosts = KnownHostStore(url: nil)
        if studio == .mismatch {
            knownHosts.trust(host: "studio.tail3f.ts.net", port: 22, algorithm: "ssh-ed25519",
                             key: Data(base64Encoded: "AAAAC3NzaC1lZDI1NTE5AAAAIAYGBgYGBgYGBgYGBgYGBgYGBgYGBgYGBgYGBgYGBgYG")!, fingerprint: "SHA256:NFcLH9/wH3EK7sALDPE/VAZ2QF7R6V+zAL2UWC6DAqQ",
                             at: now.addingTimeInterval(-90 * 86_400))
        }
        let keys = KeyStore(url: nil, vault: MemoryVault(), keyProtection: .none, secureEnclaveAvailable: false)
        if !empty {
            keys.pending = { [weak keys] in
                guard let keys else { return }
                _ = try await keys.importKey(Data(demoKey.utf8), label: "id_ed25519")
                _ = try await keys.generateED25519(label: "studio")
            }
        }
        return HostSessions(store: HostStore(url: nil, hosts: hosts), keys: keys, knownHosts: knownHosts,
                            driver: driver, active: true)
    }

    /// A throwaway key for the demo list (never used to log in anywhere).
    private static let demoKey = """
    -----BEGIN OPENSSH PRIVATE KEY-----
    b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW
    QyNTUxOQAAACAj+Gf1IL3tFrgavF5xeU+nqdBgNYbTsASg2hBXL+UqHwAAAJhu0vrYbtL6
    2AAAAAtzc2gtZWQyNTUxOQAAACAj+Gf1IL3tFrgavF5xeU+nqdBgNYbTsASg2hBXL+UqHw
    AAAEBo03pLWHLr7Q0NakzhHyJt5ZtxIkmC3GfCPHwrtco+uiP4Z/Ugve0WuBq8XnF5T6ep
    0GA1htOwBKDaEFcv5SofAAAAD3ZlY3RvckBkaXNwYXRjaAECAwQFBg==
    -----END OPENSSH PRIVATE KEY-----
    """
}
