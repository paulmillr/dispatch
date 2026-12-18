import Foundation
import MobileTransport

/// Where to connect and as whom.
public struct SSHEndpoint: Sendable, Hashable {
  public var host: String
  public var port: Int
  public var username: String

  public init(host: String, port: Int = 22, username: String) {
    self.host = host
    self.port = port
    self.username = username
  }
}

/// One way to log in. Offered in order; each method the server allows is tried once.
public enum SSHCredential: Sendable {
  case key(SSHKey)
  case directKey(SSHKey, answered: @Sendable (DirectKeyAnswer) -> Void)
  case password(String)
  /// RFC 4256 (PAM passwords, one-time codes): the handler answers each round's prompts, or nil to cancel.
  case keyboardInteractive(@Sendable (KeyboardInteractiveChallenge) async -> [String]?)
}

/// How a `.directKey` attempt ended.
public enum DirectKeyAnswer: Sendable, Equatable {
  /// The server took the request: logged in.
  case loggedIn
  /// The server answered no (a partial success too); the login goes on with the next credential.
  case refused
  /// Nothing learnt about the server: the signer declined, or the login was cancelled.
  case withdrawn
  /// No answer: the connection ended first, or none came in time.
  case unanswered
}

extension SSHCredential {
  var method: EngineMethods {
    switch self {
    case .key, .directKey: .publicKey
    case .password: .password
    case .keyboardInteractive: .keyboardInteractive
    }
  }
}
