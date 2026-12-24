#if DISPATCH_LINKED_HELPER || os(iOS)
import CDispatchHelper
import Foundation
import SSHEngine
import Synchronization

/// KeyLogins as the linked helper asks it: the app's memory of which keys logged in where (key-logins.json,
/// Mobile/Transport/Integration/KeyLogins.swift, upstream 0.1.10's KeyLogins).
public protocol HelperKeyLogins: AnyObject, Sendable {
  /// Whether `key` (its `SHA256:` fingerprint) goes direct first at host, port and user.
  func direct(host: String, port: Int, user: String, key: String) -> Bool
  /// How it fared there: helper/ssh engine.rs `Login`.
  func answered(host: String, port: Int, user: String, key: String, login: HelperKeyLogin)
}

/// helper/ssh engine.rs `Login`, same values.
public enum HelperKeyLogin: Int32, Sendable {
  case directLoggedIn = 0, directRefused, directWithdrawn, directUnanswered
  /// Asked first, then logged in.
  case loggedIn
  /// Asked first and logged in right after its direct attempt was refused on this connection.
  case loggedInAfterRefusal
}

/// The linked helper's SSH (helper/ssh `--features swift`, src/client/engine.rs; user 18 Nov: upstream 0.1.10's Swift
/// engine in place of russh): the C table `DispatchSshEngine` (CDispatchHelper dispatch_helper.h) over this package's
/// seam (Engine.swift) on the Swift engine (SwiftEngine.swift), answering through `dispatch_ssh_*`. The helper is the
/// connection layer (ssh.open, its questions to the app, UDP, terminals); this does SSH only.
public enum HelperSSHEngine {
  /// Registers the table (once: later calls only change `keyLogins`). Before the first `dispatch_helper_open`.
  public static func register(keyLogins: any HelperKeyLogins) {
    logins.withLock { $0 = keyLogins }
    _ = registered
  }

  private static let logins = Mutex<(any HelperKeyLogins)?>(nil)
  private static let backend = SwiftEngine(connector: SSHClient.connector())
  /// Connects in progress by connect token: `cancel_connect` cancels the task (the trust question is withdrawn).
  private static let connecting = Mutex<[UInt: Task<Void, Never>]>([:])

  private static let registered: Bool = {
    let table = UnsafeMutablePointer<DispatchSshEngine>.allocate(capacity: 1)
    table.initialize(to: DispatchSshEngine(
      context: nil,
      connect: { _, host, port, timeout, keepalive, count, token in HelperSSHEngine.start(text(host), port, timeout, keepalive, count, Token(token)) },
      cancel_connect: { _, token in _ = connecting.withLock { $0[UInt(bitPattern: token)] }?.cancel() },
      answer_host_key: { _, question, trust in take((@Sendable (Bool) -> Void).self, question)?(trust) },
      close: { _, session in borrow(Connected.self, session)?.session.close() },
      release: { _, session in take(Connected.self, session)?.session.close() },
      peer: { _, session, out, capacity in peer(borrow(Connected.self, session), out, capacity) },
      auth_password: { _, session, user, password, token in
        let done = login(Token(token))
        guard let session = borrow(Connected.self, session)?.session else { return done(.failure(.channelClosed)) }
        session.authenticate(user: text(user), password: secret(password), done: done)
      },
      auth_key: { _, session, user, key, direct, token in
        let done = login(Token(token))
        guard let session = borrow(Connected.self, session)?.session, let key = borrow((any EngineKey).self, key) else {
          return done(.failure(.channelClosed))
        }
        session.authenticate(user: text(user), key: key, direct: direct, done: done)
      },
      auth_signer: { _, session, user, blob, count, direct, token in
        let token = Token(token), done = login(token)
        guard let session = borrow(Connected.self, session)?.session else { return done(.failure(.channelClosed)) }
        let blob = blob.map { Data(bytes: $0, count: count) } ?? Data()
        session.authenticate(user: text(user), signer: blob, direct: direct, sign: { data, answer in
          let question = retain((@Sendable (Data?) -> Void).self, answer)
          data.withUnsafeBytes { dispatch_ssh_sign(token.raw, $0.bindMemory(to: UInt8.self).baseAddress, data.count, question) }
        }, done: done)
      },
      auth_keyboard_interactive: { _, session, user, token in
        let token = Token(token), done = login(token)
        guard let session = borrow(Connected.self, session)?.session else { return done(.failure(.channelClosed)) }
        session.authenticateKeyboardInteractiveSecrets(user: text(user), prompt: { challenge, answer in
          let question = retain((@Sendable ([SecretBytes]?) -> Void).self, answer)
          let texts: [UnsafePointer<CChar>?] = challenge.prompts.map { UnsafePointer(strdup($0.text)) }
          let echo = challenge.prompts.map(\.echo)
          dispatch_ssh_prompt(token.raw, challenge.name, challenge.instruction, texts, echo, texts.count, question)
          texts.forEach { free(UnsafeMutablePointer(mutating: $0)) }
        }, done: done)
      },
      answer_signature: { _, question, signature, count in
        take((@Sendable (Data?) -> Void).self, question)?(signature.map { Data(bytes: $0, count: count) })
      },
      answer_prompt: { _, question, answers, count in
        let answers = answers.map { answers in (0..<count).map { secret(answers[$0]) } }
        take((@Sendable ([SecretBytes]?) -> Void).self, question)?(answers)
      },
      exec: { _, session, command, token in
        let events = Channel(Token(token))
        guard let session = borrow(Connected.self, session)?.session else { return events.opened(.failure(.channelClosed)) }
        session.exec(text(command), events: events)
      },
      shell: { _, session, term, columns, rows, command, token in
        let events = Channel(Token(token))
        // Upstream 0.1.10's engine opens login shells only (Engine.swift `shell`, SSHShellOpener): a terminal with a
        // directory or command on an ordinary host (helper/bin plain.rs mux.create) is not served (ruling a).
        guard command.data == nil else {
          dispatch_ssh_opened(token, -1, -8, "The SSH engine opens login shells only: a terminal with a directory or command needs Dispatch's helper on the host.")
          return nil
        }
        guard let session = borrow(Connected.self, session)?.session else { events.opened(.failure(.channelClosed)); return nil }
        return retain((any EngineShell).self, session.shell(term: text(term), columns: columns, rows: rows, events: events))
      },
      resize: { _, shell, columns, rows in borrow((any EngineShell).self, shell)?.resize(columns: columns, rows: rows) },
      release_shell: { _, shell in _ = take((any EngineShell).self, shell) },
      parse_key: { _, file, count, passphrase, token in
        let contents = SecretBytes(copying: UnsafeRawBufferPointer(start: file, count: count))
        do {
          let key = try backend.parseKey(contents, passphrase: passphrase.data == nil ? nil : secret(passphrase))
          dispatch_ssh_key_parsed(token, 0, nil, key.algorithm, key.publicKey, key.fingerprint)
          return retain((any EngineKey).self, key)
        } catch {
          let error = error as? SSHTransportError ?? .invalidKey("\(error)")
          dispatch_ssh_key_parsed(token, code(error), words(error), nil, nil, nil)
          return nil
        }
      },
      release_key: { _, key in _ = take((any EngineKey).self, key) },
      direct_login: { _, host, port, user, key in
        logins.withLock { $0 }?.direct(host: text(host), port: Int(port), user: text(user), key: text(key)) ?? false
      },
      login_answered: { _, host, port, user, key, login in
        guard let login = HelperKeyLogin(rawValue: login) else { return }
        logins.withLock { $0 }?.answered(host: text(host), port: Int(port), user: text(user), key: text(key), login: login)
      }))
    return dispatch_helper_ssh_engine(table)
  }()

  /// A session the helper holds, with the host it was asked to reach (`peer`).
  private struct Connected: Sendable {
    let session: any EngineSession
    let host: String
  }

  private static func start(_ host: String, _ port: UInt16, _ timeout: UInt32, _ keepalive: UInt32, _ count: UInt32, _ token: Token) {
    let options = EngineConnectOptions(host: host, port: Int(port), timeout: .milliseconds(Int(timeout)),
                                       keepalive: .milliseconds(Int(keepalive)), keepaliveMax: Int(count))
    let key = UInt(bitPattern: token.raw)
    // Under the lock: the task's end, on another thread, removes the entry only after it is in.
    let events = Events(token, host: host, port: Int(port))
    connecting.withLock { tasks in
      tasks[key] = backend.connecting(options, events: events) { result in
        _ = connecting.withLock { $0.removeValue(forKey: key) }
        switch result {
        case .success(let session): dispatch_ssh_connected(token.raw, retain(Connected.self, Connected(session: session, host: host)), 0, nil)
        case .failure(let error):
          let error = events.explain(error)
          dispatch_ssh_connected(token.raw, nil, code(error), words(error))
        }
      }
    }
  }

  /// The server's address the connection reached (for a name, the one that connected: SSHSession.peerAddress, our
  /// local engine change), else the host when it was given as an address; none otherwise (helper/ssh: "the connection
  /// has no peer address").
  private static func peer(_ connected: Connected?, _ out: UnsafeMutablePointer<CChar>?, _ capacity: Int) -> Int {
    guard let connected, let out, capacity > 0 else { return 0 }
    let host = connected.session.peerAddress ?? connected.host
    var v4 = in_addr(), v6 = in6_addr()
    let bare = host.hasPrefix("[") && host.hasSuffix("]") ? String(host.dropFirst().dropLast()) : host
    guard inet_pton(AF_INET, bare, &v4) == 1 || inet_pton(AF_INET6, bare, &v6) == 1 else { return 0 }
    guard bare.utf8.count < capacity else { return 0 }
    return bare.withCString { strlcpy(out, $0, capacity) }
  }

  /// A login's `done`: `dispatch_ssh_auth_done` 0 logged in, 1 refused with the methods left, else the error's code.
  private static func login(_ token: Token) -> @Sendable (Result<EngineAuthOutcome, SSHTransportError>) -> Void {
    { result in
      switch result {
      case .success(.loggedIn): dispatch_ssh_auth_done(token.raw, 0, 0, false, nil)
      // The seam keeps no partial-success flag (SwiftEngineSession.outcome).
      case .success(.refused(let remaining)): dispatch_ssh_auth_done(token.raw, 1, remaining.rawValue, false, nil)
      case .failure(let error): dispatch_ssh_auth_done(token.raw, code(error), 0, false, words(error))
      }
    }
  }

  /// helper/ssh error.rs `Code` of an error.
  static func code(_ error: SSHTransportError) -> Int32 {
    switch error {
    case .connectFailed(let failure, _, _):
      switch failure {
      case .hostNotFound: -11
      case .refused: -12
      case .unreachable: -13
      case .noAnswer: -14
      }
    case .hostKeyRejected, .hostKeyMismatch: -3
    case .hostKeyChangedAtRekey: -15
    case .authenticationFailed: 1
    case .unsupportedAuthentication: -8
    case .invalidKey: -5
    case .cancelled: -7
    case .network, .bootstrap: -1
    case .protocolError, .outputLimit: -4
    // Final for the host, with its sentence (helper/ssh error.rs Incompatible): no retry reaches it.
    case .incompatibleServer: -16
    case .wrongPassphrase: -6
    case .timedOut: -2
    case .channelClosed: -9
    // A refused exec, pty-req or shell request: helper/ssh `Refused` with the engine's text.
    case .commandFailed: -10
    }
  }

  /// The words that go with `code`: a refusal's own text, else the error's description.
  static func words(_ error: SSHTransportError) -> String {
    if case .commandFailed(_, let stderr) = error { return stderr }
    return error.errorDescription ?? "\(error)"
  }

  /// A helper token (its `Arc`), passed back unchanged.
  private struct Token: @unchecked Sendable {
    let raw: UnsafeMutableRawPointer?
    init(_ raw: UnsafeMutableRawPointer?) { self.raw = raw }
  }

  /// A connect's session events: the host key question and the one end.
  private final class Events: EngineSessionEvents {
    let token: Token
    let host: String, port: Int
    /// The key the helper's answer refused, if it did.
    private let refused = Mutex<HostKeyInfo?>(nil)
    init(_ token: Token, host: String, port: Int) { (self.token, self.host, self.port) = (token, host, port) }
    func hostKey(_ key: EngineHostKey, answer: @escaping @Sendable (Bool) -> Void) {
      let info = HostKeyInfo(host: host, port: port, algorithm: key.algorithm, fingerprint: key.fingerprint, openSSH: key.openSSH)
      let decided: @Sendable (Bool) -> Void = { trust in
        if !trust { self.refused.withLock { $0 = info } }
        answer(trust)
      }
      dispatch_ssh_host_key(token.raw, key.algorithm, key.fingerprint, key.openSSH, retain((@Sendable (Bool) -> Void).self, decided))
    }
    /// A refused host key explains a failed connect better than the engine's error does (upstream 0.1.10
    /// SSHConnection.swift:255-266 `explain`: the engine says `protocolError("Unknown server key")`, SwiftEngineErrors.swift:23).
    func explain(_ error: SSHTransportError) -> SSHTransportError {
      guard let info = refused.withLock({ $0 }) else { return error }
      return .hostKeyRejected(info)
    }
    func disconnected(_ reason: SSHTransportError) { dispatch_ssh_disconnected(token.raw, code(reason), words(reason)) }
  }

  /// A channel's events: `opened` (a failure is the last call), stderr, then `exited` once.
  private final class Channel: EngineChannelEvents {
    let token: Token
    init(_ token: Token) { self.token = token }
    func opened(_ result: Result<Int32, SSHTransportError>) {
      switch result {
      case .success(let fd): dispatch_ssh_opened(token.raw, fd, 0, nil)
      case .failure(let error): dispatch_ssh_opened(token.raw, -1, code(error), words(error))
      }
    }
    func stderr(_ data: Data) {
      data.withUnsafeBytes { dispatch_ssh_stderr(token.raw, $0.bindMemory(to: UInt8.self).baseAddress, data.count) }
    }
    /// helper/ssh engine.rs: kind 0 status, 1 signal (its name), 2 lost, 3 refused (the engine's text).
    func exited(_ exit: EngineExit) {
      switch exit {
      case .status(let status): dispatch_ssh_exited(token.raw, 0, status, nil)
      case .signal(let name): dispatch_ssh_exited(token.raw, 1, 0, name)
      case .lost: dispatch_ssh_exited(token.raw, 2, 0, nil)
      case .refused(let words): dispatch_ssh_exited(token.raw, 3, 0, words)
      }
    }
  }

  // Engine handles: a retained box per handle, borrowed by each call, taken (released) by its last. Each names its
  // type: an existential passed to a generic parameter is opened (SE-0352), so `retain(shell)` would box the concrete
  // SwiftEngineShellControl that `borrow((any EngineShell).self, …)` then reads as an existential (no witness table:
  // the plain-host shells' first resize crashed the app).
  private final class Box<Value>: @unchecked Sendable {
    let value: Value
    init(_ value: Value) { self.value = value }
  }
  private static func retain<Value>(_: Value.Type, _ value: Value) -> UnsafeMutableRawPointer {
    Unmanaged.passRetained(Box<Value>(value)).toOpaque()
  }
  private static func borrow<Value>(_: Value.Type, _ handle: UnsafeMutableRawPointer?) -> Value? {
    handle.map { Unmanaged<Box<Value>>.fromOpaque($0).takeUnretainedValue().value }
  }
  private static func take<Value>(_: Value.Type, _ handle: UnsafeMutableRawPointer?) -> Value? {
    handle.map { Unmanaged<Box<Value>>.fromOpaque($0).takeRetainedValue().value }
  }
  private static func secret(_ value: DispatchSshBytes) -> SecretBytes {
    SecretBytes(copying: UnsafeRawBufferPointer(start: value.data, count: value.count))
  }

  private static func text(_ value: DispatchSshBytes) -> String {
    String(decoding: UnsafeBufferPointer(start: value.data, count: value.count), as: UTF8.self)
  }

  private static func text(_ value: UnsafePointer<CChar>?) -> String { value.map { String(cString: $0) } ?? "" }
}
#endif
