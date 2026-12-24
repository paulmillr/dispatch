import DispatchCore
import DispatchWire
import Foundation

/// A host key the server offered, for trust on first use (plan 3.6).
struct HostKeyOffer: Equatable, Sendable {
    let host: String
    let port: Int
    /// "ssh-ed25519", "ecdsa-sha2-nistp256", "rsa-sha2-512", ...
    let algorithm: String
    /// The SSH wire public key blob.
    let key: Data
    let fingerprint: String
}

/// What a driver reports while it connects and keeps a host connected. `HostSession` applies them in order on the
/// main actor.
enum HostSessionEvent: Sendable {
    /// connecting, authenticating, bootstrapping, reconnecting, failed. `.connected` comes with `.ready`.
    case link(HostLinkState)
    /// The host is open (ssh.open gave its route) and the session is usable: the link becomes `.connected` in the same
    /// update. `machine` is the host's identity and account; `backends` its multiplexers (with their versions) and the
    /// backends it runs. Pass the first tree here when it is already known, so no row shows a connected host without
    /// its counts.
    case ready(route: UInt64, machine: Api.SshHost?, backends: Api.MuxBackends, topology: Mux.Tree?)
    /// The connection is up without a helper (plain SSH, docs/ios.md): the link becomes `.connected` in the same update,
    /// with no machine, backends or tree; `shells` opens shells on it (panes of its ordinary route). `reason` is nil
    /// when the host's Helper switch is off, else why the helper could not start (the bootstrap error's text). Each
    /// connection decides again: a later one may be `.ready`.
    case plain(reason: String?, shells: any ShellOpener)
    /// The followed backend's tree, whole, each time it changes.
    case topology(Mux.Tree)
    /// The followed multiplexer has no server on this connection (none chosen, herdr not running, or tmux's open
    /// failed): the host has no spaces now, so a snapshot kept from the cache or an earlier connection goes.
    case noBackend
    /// The multiplexer whose topology the session follows ("tmux", "herdr"): where the host's spaces are, and where
    /// New space makes one.
    case following(String?)
    /// A `ssh.rtt` round trip (`nil` when the helper clears its estimate).
    case latency(Duration?)
    /// The host's chat list, pushed whenever an agent on the host changes (`chat.open` of `.list`).
    case chatList(Api.ChatList)
}

/// A keyboard-interactive login round (RFC 4256: PAM passwords, one-time codes): the server's name, instruction and
/// prompts; the user answers each prompt or cancels. Not in the mockup: a plain sheet (`HostLoginPromptSheet`).
struct HostLoginChallenge: Equatable, Sendable {
    struct Prompt: Equatable, Sendable {
        let text: String
        /// The answer may be shown while typed (a code), else it is hidden (a password).
        let echo: Bool
    }
    let name: String
    let instruction: String
    let prompts: [Prompt]
}

/// What a session lends its driver.
struct HostSessionContext: Sendable {
    /// The grant the host's helper gets (permission.ask's answer, HelperGrant).
    var capabilities = HelperGrant.capabilities(chat: true)
    /// Re-read switches before each automatic login. An edit can outlive the connection it was sent to.
    var currentCapabilities: (@MainActor @Sendable () -> [String])? = nil
    /// Asks the known-hosts store, and the user on first use. False: abort the connection (the session shows why).
    let verifyHostKey: @Sendable (HostKeyOffer) async -> Bool
    /// The host's key (Face ID prompts on a device), or nil for password hosts.
    let key: @Sendable () async throws -> KeyMaterial?
    let password: @Sendable () async throws -> String?
    /// Yields on `HostSession.retryNow()` (a network change, foregrounding): while the driver waits between reconnect
    /// attempts it tries again at once; while connected it checks that the link still answers (a change of network
    /// can leave it dead without a word) and reconnects when it does not.
    let retries: AsyncStream<Void>
    /// Asks the user a keyboard-interactive round; nil cancels the login.
    var keyboardInteractive: @Sendable (HostLoginChallenge) async -> [String]? = { _ in nil }
    /// Whether the host's key is still on the phone: a driver that keeps the key it read for its reconnects asks before
    /// each one, so a deleted key is never used again.
    var keyAvailable: @Sendable () async -> Bool = { true }
    /// The host's multiplexer preference each time it changes while the run lasts (Edit host, Settings): the driver
    /// follows the new choice on the live connection, without reconnecting.
    var preferences: AsyncStream<HostRecord.MultiplexerPreference> = AsyncStream { $0.finish() }
    /// One driver run, shared only by its automatic reconnects.
    var client: UUID? = nil
}

/// Connects one host and keeps it connected (`MobileHostSessionDriver` in Mobile/Transport/Integration implements it through the linked helper; tests and previews use
/// `ScriptedHostSessionDriver`). `run` returns the events of one connection's life, through reconnects; the stream
/// finishes when the driver gives up (after a final `.link(.failed(...))`), and cancelling the consumer
/// (`HostSession.disconnect()`) closes the connection. Never terminates anything on the host.
struct HostSessionRun: Sendable {
    let events: AsyncStream<HostSessionEvent>
    let task: Task<Void, Never>
}

protocol HostSessionDriver: Sendable {
    /// Whether this driver pushes `HostSessionEvent.chatList` over a persistent route-level `.list` subscription.
    var pushesChatList: Bool { get }
    func run(_ host: HostRecord, context: HostSessionContext) throws -> HostSessionRun
}

extension HostSessionDriver {
    var pushesChatList: Bool { false }
}
