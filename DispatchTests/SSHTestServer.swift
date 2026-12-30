import DispatchCore
import Foundation
import Darwin
import XCTest
@testable import DispatchApp

struct SSHLinuxTestProfile: Decodable {
    /// Profiles the running case loaded: its remote helper captures are collected from those hosts.
    nonisolated(unsafe) static var used: Set<URL> = []

    /// The machine's profile (the checkout's, else a test VM's), read through System: replay has the recorded one.
    static func url(hostOnly: Bool = false) async -> URL {
        let name = hostOnly ? "host-linux-ssh.json" : "linux-ssh.json"
        let local = System.checkout.appendingPathComponent("build/" + name)
        let url = await System.exists(local) ? local : URL(fileURLWithPath: "/Users/admin/dispatch-tests/" + name)
        used.insert(url)
        return url
    }
    static func load(hostOnly: Bool = false) async throws -> Self {
        try JSONDecoder().decode(Self.self, from: await System.read(url(hostOnly: hostOnly)))
    }

    let destination: String
    let options: [String]
    let claude: String?
    let codex: String?
    let pi: String?
    let supportedTmux: String?
    let distribution: String?
    let label: String?
    var codexPath: String { codex ?? "/usr/local/bin/codex" }
    var supportedTmuxPath: String { supportedTmux ?? "/opt/dispatch-test-tools/tmux/bin/tmux" }
}

/// A private loopback SSH daemon with disposable keys.
@MainActor
final class SSHTestServer {
    let root: URL
    let port: UInt16
    let daemon: Process
    let options: [String]
    let destination = System.machine.name + "@127.0.0.1"
    /// Keys sshd also takes when it takes passwords (`init(passwords:)`).
    var authorizedKeys: URL { root.appendingPathComponent("authorized_keys") }
    /// Where agents of this server's sessions keep their configuration (and the remote helper installs its
    /// integrations): inside the sessions' HOME, never the account's own (as the local helper's test home); a test's
    /// helper writes nowhere outside its HOME and the run's root (helper process.rs `contained`).
    var agents: URL { root.appendingPathComponent("home/.agents") }
    private let transportOnly: Bool
    /// Started through sudo only when DISPATCH_UNPRIVILEGED_SSHD=0 (needs passwordless sudo).
    /// test/xcode.py and the VM runner default to 1: a user-owned sshd.
    private let privileged: Bool
    private static var permissionsByRoot: [String: Set<HostIntegrationScope>] = [:]
    /// A live capture owns its fixture until the existing post-case collector has verified these bytes.
    static var captureSources: [URL: (directory: URL, target: URL, stopped: Bool)] = [:]

    /// `accepting`: variables sshd takes from a client's `SendEnv` (`AcceptEnv`); none by default. `passwords`: sshd also
    /// takes the account's password (through PAM) and the keys in `authorizedKeys`, which a test can empty to make a later
    /// login fall back to the password.
    /// `ownTmux`: its sessions' default tmux server is this fixture's (`defaultTmux`), never the account's.
    var defaultTmux: String { root.path + "/tmux/tmux-\(getuid())/default" }
    /// The tests' host grant: every feature and UDP, which a user turns on per host (a profile grant has no UDP), so
    /// the tests' logins take the carrier they took before UDP became a choice.
    static let everything = HostGrant(helperEnabled: true, features: Set(HostIntegrationFeature.allCases))

    init(grant: HostGrant = SSHTestServer.everything, transportOnly: Bool = false, accepting: [String] = [],
         passwords: Bool = false, systemPathOnly: Bool = false, ownTmux: Bool = false) async throws {
        self.transportOnly = transportOnly
        privileged = !transportOnly && System.environment("DISPATCH_UNPRIVILEGED_SSHD") != "1"
        struct Created: Codable { let root: URL; let port: UInt16; let options: [String] }
        let daemon = Process()
        self.daemon = daemon
        let privileged = self.privileged
        // Loopback sessions and retained local servers share this run's private helper
        // registry. Never make test hook senders fall back to the real account registry.
        let environment = ["DISPATCH_TEST_ROOT"].compactMap { name in
            System.environment(name).map { name + "=" + $0 }
        }
        let pattern = AppReplay.capture
        var input = ["privileged": String(privileged), "tools": TestSupport.tools, "environment": environment.joined(separator: "\n")]
        if !accepting.isEmpty { input["accept"] = accepting.joined(separator: " ") }
        if passwords { input["passwords"] = "true" }
        if systemPathOnly { input["systemPathOnly"] = "true" }
        if ownTmux { input["ownTmux"] = "true" }
        let created = try await AppReplay.call("fixture.ssh.start", input) {
            let root = URL(fileURLWithPath: "/tmp/hs-\(System.uuid().uuidString.prefix(8))")
            try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false,
                                                   attributes: [.posixPermissions: 0o700])
            let home = root.appendingPathComponent("home")
            try FileManager.default.createDirectory(at: home, withIntermediateDirectories: false,
                                                   attributes: [.posixPermissions: 0o700])
            if let pattern {
                // The fixture owns an empty source too when bootstrap fails before a helper can record.
                try FileManager.default.createDirectory(at: home.appendingPathComponent(TestSupport.captureDirectory(pattern)),
                                                       withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
            }
            if ownTmux {
                try FileManager.default.createDirectory(at: root.appendingPathComponent("tmux/tmux-\(getuid())"), withIntermediateDirectories: true,
                                                       attributes: [.posixPermissions: 0o700])
            }
            // These are the real session's startup files, before its prompt/title reach a terminal capture.
            // Upstream 2dc162c9 writes no .zshenv: this line only keeps the machine's own name out of the session (prompts, captures).
            try "HOST=hostname\n".write(to: home.appendingPathComponent(".zshenv"), atomically: true, encoding: .utf8)
            try "PROMPT='fixture%# '\nRPROMPT=''\nprintf '\\033]2;fixture\\007'\n".write(
                to: home.appendingPathComponent(".zshrc"), atomically: true, encoding: .utf8)
            try "PS1='fixture$ '\nexport PS1\nprintf '\\033]2;fixture\\007'\n".write(
                to: home.appendingPathComponent(".shrc"), atomically: true, encoding: .utf8)
            // Host and login key: the repo's public test key (test/keys/make.py), the same on every run, so a capture
            // and its replay see the same host and login key.
            let key = root.appendingPathComponent("key").path
            try TestSupport.testKey(to: key)
            let port = try Self.availablePort()
            let config = root.appendingPathComponent("sshd_config")
            let path = systemPathOnly ? "PATH=/usr/bin:/bin:/usr/sbin:/sbin"
                : "PATH=" + System.temporary.deletingLastPathComponent().appendingPathComponent("tools").path + ":" + TestSupport.tools + ":/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
            let homes = [("CODEX_HOME", "codex"), ("CLAUDE_CONFIG_DIR", "claude"), ("PI_CODING_AGENT_DIR", "pi")].map { name, directory in
                name + "=" + home.appendingPathComponent(".agents/" + directory).path
            }
            for directory in ["codex", "claude", "pi"] {
                try FileManager.default.createDirectory(at: home.appendingPathComponent(".agents/" + directory), withIntermediateDirectories: true,
                                                       attributes: [.posixPermissions: 0o700])
            }
            try ("""
            ListenAddress 127.0.0.1
            Port \(port)
            HostKey \(key)
            AuthorizedKeysFile \(key).pub\(passwords ? " " + root.path + "/authorized_keys" : "")
            PidFile \(root.path)/pid
            StrictModes no
            UsePAM \(passwords ? "yes" : "no")
            PasswordAuthentication \(passwords ? "yes" : "no")
            KbdInteractiveAuthentication no
            PubkeyAuthentication yes
            SetEnv \(([path, "TZ=UTC", "LANG=en_US.UTF-8", "LC_ALL=en_US.UTF-8", "DISPATCH_TESTING=1", "HOME=" + home.path, "ZDOTDIR=" + home.path, "ENV=" + home.appendingPathComponent(".shrc").path, "HOST=hostname", "PS1=fixture%#"] + (ownTmux ? ["TMUX_TMPDIR=" + root.path + "/tmux"] : []) + homes + environment).map(ShellQuoting.quote).joined(separator: " "))
            LogLevel ERROR
            """ + (accepting.isEmpty ? "" : "\nAcceptEnv " + accepting.joined(separator: " ") + "\n")).write(to: config, atomically: true, encoding: .utf8)
            let knownHosts = root.appendingPathComponent("known_hosts")
            let publicKey = try String(contentsOfFile: key + ".pub", encoding: .utf8)
            try ("[127.0.0.1]:\(port) " + publicKey).write(to: knownHosts, atomically: true, encoding: .utf8)
            let options = ["-F", "/dev/null", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes", "-o", "UserKnownHostsFile=\(knownHosts.path)",
                       "-o", "LogLevel=ERROR", "-o", "IdentitiesOnly=yes", "-i", key, "-p", String(port)]
            // Production requires an SSH session backed by a privileged monitor.
            // The dedicated test VM provides sudo; no authentication bypass is
            // compiled into the app's packaged helper for this fixture.
            // Raw SSH/tmux transport tests need no privileged helper integration
            // and can run as the current user on a physical developer Mac.
            daemon.executableURL = URL(fileURLWithPath: privileged ? "/usr/bin/sudo" : "/usr/sbin/sshd")
            daemon.arguments = (privileged ? ["-n", "/usr/sbin/sshd"] : []) + ["-D", "-e", "-f", config.path]
            daemon.standardInput = FileHandle.nullDevice; daemon.standardOutput = FileHandle.nullDevice; daemon.standardError = FileHandle.nullDevice
            try TestSupport.start(daemon)
            return Created(root: root, port: port, options: options)
        }
        self.root = created.root
        self.port = created.port
        self.options = created.options
        let root = created.root
        if let pattern {
            Self.captureSources[root] = (
                root.appendingPathComponent("home").appendingPathComponent(TestSupport.captureDirectory(pattern)),
                URL(fileURLWithPath: pattern).deletingLastPathComponent().appendingPathComponent("127.0.0.1"), false)
        }
        Self.permissionsByRoot[root.path] = []
        do {
            _ = try await AppReplay.call("fixture.ssh.ready", root) {
                try await TestSupport.eventually(diagnostic: "Test SSH server unavailable; DISPATCH_UNPRIVILEGED_SSHD=0 requires passwordless sudo") {
                    Self.acceptingConnections(port: self.port)
                }
                return true
            }
            if !transportOnly { try await authorize(grant) }
        }
        catch { await stop(); throw error }
    }

    /// Test permission is explicit and bound to this daemon's complete resolved
    /// configuration, including its ephemeral key/known-hosts files and port.
    /// Production's ordinary-SSH default and consent presenter remain untouched.
    @discardableResult
    func authorize(_ grant: HostGrant = SSHTestServer.everything,
                   arguments: [String]? = nil, directory: String? = nil) async throws -> HostIntegrationScope {
        try await Self.authorize(arguments: arguments ?? options + [destination], grant: grant, directory: directory)
    }

    @discardableResult
    static func authorize(arguments: [String], executable: String = "/usr/bin/ssh",
                          grant: HostGrant = SSHTestServer.everything, directory: String? = nil) async throws -> HostIntegrationScope {
        let invocation = try XCTUnwrap(SSHInvocation.parse(arguments, isTerminal: true), "The test must use an enhanced SSH invocation")
        // Resolve the real configuration live. Record its consent identity, not private endpoint/configuration text.
        struct Resolution: Codable { let scope: HostIntegrationScope; let roots: [String] }
        let resolved = try await System.observe("fixture.ssh.scope", [executable] + arguments) {
            let result = try await SSHCommand.run(executable: executable,
                arguments: ["-G", "-o", "ClearAllForwardings=no"] + invocation.options + ["--", invocation.destination] + (invocation.command.map { [$0] } ?? []), directory: directory)
            XCTAssertEqual(result.status, 0)
            let configuration = String(decoding: result.output, as: UTF8.self)
            let scope = try XCTUnwrap(HostIntegrationScope(executable: executable, destination: invocation.destination, configuration: configuration))
            return Resolution(scope: scope, roots: Array(permissionsByRoot.keys).filter { configuration.contains($0 + "/") })
        }
        let scope = resolved.scope
        SSHTestCommand.logins[invocation.destination] = (executable, invocation.options, directory)
        // Static authorization is also used for aliases and altered options.
        // Track only configurations referring to a live fixture's private files.
        for root in resolved.roots {
            permissionsByRoot[root, default: []].insert(scope)
        }
        TerminalRuntime.shared.ssh.permissions.save(grant, for: scope)
        // These fixtures preauthorize integration; consent tests exercise the actual prompts. Pi is left off, so a
        // connection installs its extension only in the tests about it, which save their own answer. So is Antigravity:
        // it reads no config-home variable, so on this server its hooks file is the account's own ~/.gemini.
        if grant.hooks {
            for agent in HostHookAgent.allCases {
                TerminalRuntime.shared.ssh.permissions.saveHooks(agent != .pi && agent != .agy, for: scope, agent: agent)
            }
        }
        return scope
    }

    /// Ends this daemon's sessions as a lost network does: no shell exits, the client's connection just goes. Its session
    /// processes (sshd's children, sshd's pid from its PidFile) are killed; sshd keeps listening for a reconnect. A sudo
    /// sshd's (the test VM's) through `sudo -n`, as `stop` signals it.
    func cut() async throws {
        let cut = try await AppReplay.call("fixture.ssh.cut", root) { [privileged, root] in
            let sshd = try String(contentsOf: root.appendingPathComponent("pid"), encoding: .utf8).trimmingCharacters(in: .whitespacesAndNewlines)
            // Each connection's sshd-session (its privileged half) and its network child: both, else the child holds on.
            let children = Process(); children.executableURL = URL(fileURLWithPath: "/usr/bin/pgrep"); children.arguments = ["-P", sshd]
            let sessions = String(decoding: try TestSupport.live(children).output, as: UTF8.self).split(separator: "\n").joined(separator: ",")
            guard !sessions.isEmpty else { return false }
            for parents in [sessions, sshd] {
                let kill = Process()
                kill.executableURL = URL(fileURLWithPath: privileged ? "/usr/bin/sudo" : "/usr/bin/pkill")
                kill.arguments = (privileged ? ["-n", "/usr/bin/pkill"] : []) + ["-KILL", "-P", parents]
                kill.standardOutput = FileHandle.nullDevice; kill.standardError = FileHandle.nullDevice
                // 1: none left (a privileged half ends by itself once its network child is gone).
                guard try [0, 1].contains(TestSupport.live(kill).status) else { return false }
            }
            return true
        }
        guard cut else { throw ShownFailure("No session of the test SSH daemon to cut") }
    }

    /// A network loss of a UDP session: its host's UDP helper (this fixture's account, `dispatch-helper udp` under its home)
    /// stopped for `duration`, then let go on; nothing of it ends.
    func silenceUDP(for duration: Duration) async throws {
        let pattern = root.path + "/home/.dispatch/bin/versions/.*/dispatch-helper udp"
        let signal = { (name: String) throws -> Bool in
            let kill = Process(); kill.executableURL = URL(fileURLWithPath: "/usr/bin/pkill")
            kill.arguments = ["-" + name, "-f", pattern]
            kill.standardOutput = FileHandle.nullDevice; kill.standardError = FileHandle.nullDevice
            return try TestSupport.live(kill).status == 0
        }
        let stopped = try await AppReplay.call("fixture.udp.stop", root) { try signal("STOP") }
        try await Task.sleep(for: duration)
        let resumed = try await AppReplay.call("fixture.udp.continue", root) { try signal("CONT") }
        guard stopped, resumed else { throw ShownFailure("No UDP helper of the test SSH daemon to silence") }
    }

    /// Stops (`STOP`) or lets go on (`CONT`) the helpers this server's logins run now: over ssh (a grant without UDP) each
    /// login has its own, so a later login works while the earlier ones' links only fall silent; nothing of them ends.
    func signalHelpers(_ name: String) async throws {
        let pattern = root.path + "/home/.dispatch/bin/versions/.*/dispatch-helper"
        let found = try await AppReplay.call("fixture.helpers.\(name)", root) {
            let kill = Process(); kill.executableURL = URL(fileURLWithPath: "/usr/bin/pkill")
            kill.arguments = ["-" + name, "-f", pattern]
            kill.standardOutput = FileHandle.nullDevice; kill.standardError = FileHandle.nullDevice
            return try TestSupport.live(kill).status == 0
        }
        guard found else { throw ShownFailure("No helper of the test SSH daemon to signal") }
    }

    func stop() async {
        do {
            _ = try await AppReplay.call("fixture.ssh.stop", root) {
                if daemon.isRunning {
                    if !privileged {
                        daemon.terminate()
                    } else {
                        // Signal only the sudo/sshd process this fixture created. Sudo
                        // forwards termination to its owned daemon and waits for it.
                        let stop = Process(); stop.executableURL = URL(fileURLWithPath: "/usr/bin/sudo")
                        stop.arguments = ["-n", "/bin/kill", "-TERM", String(daemon.processIdentifier)]
                        stop.standardOutput = FileHandle.nullDevice; stop.standardError = FileHandle.nullDevice
                        guard try TestSupport.live(stop).status == 0 || !daemon.isRunning else { throw ShownFailure("Cannot stop test SSH daemon") }
                    }
                }
                daemon.wait()
                // What its sessions left running outlives sshd: a host helper's UDP server waits a day for its client
                // (udp.rs IDLE), an OpenSSH master persists. Each names this fixture's root; none may reach the next case.
                let leftovers = Process(); leftovers.executableURL = URL(fileURLWithPath: "/usr/bin/pkill")
                leftovers.arguments = ["-TERM", "-f", root.path]
                leftovers.standardOutput = FileHandle.nullDevice; leftovers.standardError = FileHandle.nullDevice
                _ = try? TestSupport.live(leftovers)
                if Self.captureSources[root] != nil { Self.captureSources[root]?.stopped = true }
                else { try? FileManager.default.removeItem(at: root) }
                return true
            }
        } catch { AppReplay.fail(error); XCTFail("Cannot stop test SSH daemon: " + error.localizedDescription) }
        let scopes = Self.permissionsByRoot.removeValue(forKey: root.path) ?? []
        let ssh = TerminalRuntime.shared.ssh
        for scope in scopes { ssh.permissions.reset(scope) }
        for task in ssh.reductions(for: scopes) { await task.value }
    }

    private static func availablePort() throws -> UInt16 {
        let fd = socket(AF_INET, SOCK_STREAM, 0)
        guard fd >= 0 else { throw POSIXError(.EIO) }
        defer { Darwin.close(fd) }
        var address = sockaddr_in()
        address.sin_len = UInt8(MemoryLayout<sockaddr_in>.size); address.sin_family = sa_family_t(AF_INET)
        address.sin_addr.s_addr = inet_addr("127.0.0.1")
        return try withUnsafeMutablePointer(to: &address) { pointer in
            try pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) { address in
                var length = socklen_t(MemoryLayout<sockaddr_in>.size)
                guard Darwin.bind(fd, address, length) == 0, getsockname(fd, address, &length) == 0 else { throw POSIXError(.EIO) }
                return UInt16(bigEndian: pointer.pointee.sin_port)
            }
        }
    }

    private static func acceptingConnections(port: UInt16) -> Bool {
        let fd = socket(AF_INET, SOCK_STREAM, 0)
        guard fd >= 0 else { return false }; defer { Darwin.close(fd) }
        var address = sockaddr_in()
        address.sin_len = UInt8(MemoryLayout<sockaddr_in>.size); address.sin_family = sa_family_t(AF_INET)
        address.sin_addr.s_addr = inet_addr("127.0.0.1"); address.sin_port = port.bigEndian
        return withUnsafePointer(to: &address) { pointer in
            pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) { Darwin.connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) == 0 }
        }
    }
}

/// The app's helper bundle as the SSH bootstrap uploads it (resources/helper/<platform> plus its
/// protocol-version), copied for fixtures that alter the cache or count uploads.
enum SSHHelperTestResources {
    static func prepare(under directory: URL) throws -> URL {
        let source = System.resources.appendingPathComponent("helper")
        let resources = directory.appendingPathComponent("helper-resources")
        // Replay answers the server's stop from its recording, which leaves the root and this copy for the next replay.
        try? FileManager.default.removeItem(at: resources)
        try FileManager.default.createDirectory(at: resources, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        try FileManager.default.copyItem(at: source, to: resources.appendingPathComponent("helper"))
        // helper/darwin-arm64 links to ../dispatch-helper, the one bundled macOS helper.
        try FileManager.default.copyItem(at: System.resources.appendingPathComponent("dispatch-helper"),
                                         to: resources.appendingPathComponent("dispatch-helper"))
        return resources
    }
}
