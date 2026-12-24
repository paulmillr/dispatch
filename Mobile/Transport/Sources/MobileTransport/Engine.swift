import Foundation
import class SSHEngine.SecretBytes

// The seam between MobileTransport's callers (`HelperSSHEngine`, and the test-support wrappers in
// `MobileTransportSupport`) and the Swift SSH engine (`SwiftEngine.swift` over `Sources/SSHEngine`).

/// The key a server presented, as the trust-on-first-use sheet shows it.
public struct HostKeyInfo: Sendable, Hashable {
  /// Where the key was seen: `host:port` as the user typed them.
  public let host: String
  public let port: Int
  /// Key format name, such as `ssh-ed25519` or `ecdsa-sha2-nistp256`.
  public let algorithm: String
  /// `SHA256:` plus unpadded base64 of the key blob, as `ssh-keygen -lf` prints it.
  public let fingerprint: String
  /// The OpenSSH public key line (`algorithm base64`), what a known-hosts store keeps.
  public let openSSH: String

  package init(host: String, port: Int, algorithm: String, fingerprint: String, openSSH: String) {
    self.host = host
    self.port = port
    self.algorithm = algorithm
    self.fingerprint = fingerprint
    self.openSSH = openSSH
  }

  /// Lookup key of a known-hosts store: OpenSSH's `[host]:port` form (bare host on port 22).
  public var hostPattern: String { port == 22 ? host : "[\(host)]:\(port)" }
}

public struct KeyboardInteractiveChallenge: Sendable {
  public struct Prompt: Sendable {
    public let text: String
    public let echo: Bool

    package init(text: String, echo: Bool) {
      self.text = text
      self.echo = echo
    }
  }
  public let name: String
  public let instruction: String
  public let prompts: [Prompt]

  package init(name: String, instruction: String, prompts: [Prompt]) {
    self.name = name
    self.instruction = instruction
    self.prompts = prompts
  }
}

// MARK: - The engine

/// An SSH client engine: connections and key files.
package protocol EngineBackend: Sendable {
  func connect(
    _ options: EngineConnectOptions, events: any EngineSessionEvents,
    connected: @escaping @Sendable (Result<any EngineSession, SSHTransportError>) -> Void)

  /// Parses a private key file, synchronously on the caller's thread. `passphrase` is NUL-terminated, or nil for none,
  /// and valid only during the call: the engine wipes any copy it makes (the caller wipes its own).
  func parseKey(_ file: Data, passphrase: UnsafePointer<CChar>?) throws -> any EngineKey
}

/// What `EngineBackend.connect` is given.
package struct EngineConnectOptions: Sendable {
  /// A name or an address, as the user typed it.
  package let host: String
  package let port: Int
  /// The handshake's deadline, without the host key question.
  package let timeout: Duration
  /// Silence after which a keepalive goes (zero: none).
  package let keepalive: Duration
  /// Unanswered keepalives before the connection counts as dead (zero: never).
  package let keepaliveMax: Int

  package init(host: String, port: Int, timeout: Duration, keepalive: Duration, keepaliveMax: Int) {
    self.host = host
    self.port = port
    self.timeout = timeout
    self.keepalive = keepalive
    self.keepaliveMax = keepaliveMax
  }
}

/// The server's host key as the trust question shows it.
package struct EngineHostKey: Sendable {
  /// The key's type name: `ssh-ed25519`, `ecdsa-sha2-nistp256` (384, 521), `ssh-rsa` for any RSA key.
  package let algorithm: String
  /// `SHA256:` and the unpadded base64 of the key's SHA-256 over its wire blob, as `ssh-keygen -lf` prints it.
  package let fingerprint: String
  /// `<type> <base64 of the wire blob>`: one space, no comment.
  package let openSSH: String

  package init(algorithm: String, fingerprint: String, openSSH: String) {
    self.algorithm = algorithm
    self.fingerprint = fingerprint
    self.openSSH = openSSH
  }
}

/// What a session tells its owner.
package protocol EngineSessionEvents: AnyObject, Sendable {
  /// Trust this key? Asked as `EngineBackend.connect` says; `answer` comes later, exactly once.
  func hostKey(_ key: EngineHostKey, answer: @escaping @Sendable (Bool) -> Void)

  /// The connection ended: exactly once per session that connected, the last call for these events.
  func disconnected(_ reason: SSHTransportError)
}

// MARK: - A connection

/// One connected session.
package protocol EngineSession: AnyObject, Sendable {
  /// The address reached (default nil): see the extension below.
  var peerAddress: String? { get }

  /// Disconnects (SSH_MSG_DISCONNECT, by application) and returns at once; `disconnected(.channelClosed)` follows.
  func close()

  func authenticate(user: String, password: SecretBytes, done: @escaping @Sendable (Result<EngineAuthOutcome, SSHTransportError>) -> Void)

  func authenticate(user: String, key: any EngineKey, direct: Bool,
                    done: @escaping @Sendable (Result<EngineAuthOutcome, SSHTransportError>) -> Void)

  func authenticateKeyboardInteractiveSecrets(
    user: String, prompt: @escaping @Sendable (KeyboardInteractiveChallenge, @escaping @Sendable ([SecretBytes]?) -> Void) -> Void,
    done: @escaping @Sendable (Result<EngineAuthOutcome, SSHTransportError>) -> Void)

  func authenticate(user: String, signer publicKeyBlob: Data, direct: Bool,
                    sign: @escaping @Sendable (Data, @escaping @Sendable (Data?) -> Void) -> Void,
                    done: @escaping @Sendable (Result<EngineAuthOutcome, SSHTransportError>) -> Void)

  func exec(_ command: String, events: any EngineChannelEvents)

  func shell(term: String, columns: UInt32, rows: UInt32, events: any EngineChannelEvents) -> any EngineShell
}

extension EngineSession {
  // Convenience for callers that already have text. The linked helper supplies secret buffers directly.
  package func authenticate(user: String, password: String,
                            done: @escaping @Sendable (Result<EngineAuthOutcome, SSHTransportError>) -> Void) {
    authenticate(user: user, password: SecretBytes(utf8: password), done: done)
  }

  package func authenticateKeyboardInteractive(
    user: String, prompt: @escaping @Sendable (KeyboardInteractiveChallenge, @escaping @Sendable ([String]?) -> Void) -> Void,
    done: @escaping @Sendable (Result<EngineAuthOutcome, SSHTransportError>) -> Void
  ) {
    authenticateKeyboardInteractiveSecrets(user: user, prompt: { challenge, answer in
      prompt(challenge) { replies in answer(replies?.map { SecretBytes(utf8: $0) }) }
    }, done: done)
  }

  /// The address the connection reached, as text (the linked helper's UDP); nil when unknown.
  package var peerAddress: String? { nil }
}

/// How a login ended, short of an error (`EngineSession`).
package enum EngineAuthOutcome: Sendable, Equatable {
  case loggedIn
  /// The server's USERAUTH_FAILURE, a partial success too: the methods it still allows.
  case refused(remaining: EngineMethods)
}

/// Authentication methods a server allows.
package struct EngineMethods: OptionSet, Sendable, Hashable {
  package let rawValue: UInt32
  package init(rawValue: UInt32) { self.rawValue = rawValue }
  package static let password = EngineMethods(rawValue: 1)
  package static let publicKey = EngineMethods(rawValue: 2)
  package static let keyboardInteractive = EngineMethods(rawValue: 4)
  package static let hostbased = EngineMethods(rawValue: 8)

  /// RFC 4252's names, in this order (`SSHTransportError.authenticationFailed(methods:)`).
  package var names: [String] {
    [(Self.publicKey, "publickey"), (.password, "password"), (.keyboardInteractive, "keyboard-interactive"),
     (.hostbased, "hostbased")]
      .filter { contains($0.0) }.map(\.1)
  }
}

/// What a channel tells its owner.
package protocol EngineChannelEvents: AnyObject, Sendable {
  /// The caller's end of the socketpair, or why the channel did not open (then the last call).
  func opened(_ result: Result<Int32, SSHTransportError>)
  /// A chunk of the command's stderr, valid as given (exec only).
  func stderr(_ data: Data)
  /// How the channel ended; the last call.
  func exited(_ exit: EngineExit)
}

/// How a channel ended.
package enum EngineExit: Sendable, Equatable {
  /// exit-status, as the server sent it.
  case status(UInt32)
  /// exit-signal: the signal's name without `SIG`.
  case signal(String)
  /// The channel or connection went away without a status.
  case lost
  /// The server refused the exec request: the engine's message.
  case refused(String)
}

/// A shell's control side. Releasing it never closes the channel: the socket decides the channel's lifetime.
package protocol EngineShell: AnyObject, Sendable {
  func resize(columns: UInt32, rows: UInt32)
}

/// A key file the engine parsed (`EngineBackend.parseKey`), usable for logins on that engine's connections.
package protocol EngineKey: AnyObject, Sendable {
  /// The key's type name: `ssh-ed25519`, `ecdsa-sha2-nistp256` (384, 521), `ssh-rsa`.
  var algorithm: String { get }
  /// The OpenSSH public key line, `<type> <base64 of the wire blob>`, followed by a space and the file's comment when
  /// it has one.
  var publicKey: String { get }
  /// `SHA256:` and the unpadded base64 of the blob's SHA-256, as `ssh-keygen -lf` prints it.
  var fingerprint: String { get }
}

// MARK: - Shared helpers

package enum Engine {
  /// Overwrites `count` bytes at `pointer` with zeros in a way the optimizer keeps (`memset_s`): for copies of
  /// secrets (keyboard-interactive answers, passphrases) before their memory is freed.
  package static func wipe(_ pointer: UnsafeMutableRawPointer?, count: Int) {
    guard let pointer, count > 0 else { return }
    _ = memset_s(pointer, count, 0, count)
  }
}

/// A value set once, from any thread: the first `set` wins and later ones do nothing; every wait, before or after,
/// gets that value.
package final class Once<Value: Sendable>: @unchecked Sendable {
  private let lock = NSLock()
  private var stored: Value?
  private var waiters: [CheckedContinuation<Value, Never>] = []

  package init() {}

  package func set(_ value: Value) {
    let waiters = lock.withLock { () -> [CheckedContinuation<Value, Never>] in
      guard stored == nil else { return [] }
      stored = value
      defer { self.waiters = [] }
      return self.waiters
    }
    waiters.forEach { $0.resume(returning: value) }
  }

  /// The value, once set.
  package var current: Value? { lock.withLock { stored } }

  package var value: Value {
    get async {
      await withCheckedContinuation { continuation in
        let ready = lock.withLock { () -> Value? in
          if stored == nil { waiters.append(continuation) }
          return stored
        }
        if let ready { continuation.resume(returning: ready) }
      }
    }
  }
}
