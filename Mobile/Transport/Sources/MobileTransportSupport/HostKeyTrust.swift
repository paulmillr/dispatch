import Foundation
import MobileTransport

/// Decides whether to trust a host key.
public protocol HostKeyTrust: Sendable {
  func evaluate(_ key: HostKeyInfo) async -> HostKeyDecision
}

public enum HostKeyDecision: Sendable, Equatable {
  case trust
  /// Refused: the connection fails with `SSHTransportError.hostKeyRejected`.
  case reject
  /// Refused because a different key is remembered for this host.
  case mismatch(expected: String)
}

/// In-memory trust on first use: known keys must match; unknown ones go to `confirm`, and a yes is remembered.
public actor TrustOnFirstUse: HostKeyTrust {
  public private(set) var known: [String: String]
  private let confirm: @Sendable (HostKeyInfo) async -> Bool

  public init(known: [String: String] = [:], confirm: @escaping @Sendable (HostKeyInfo) async -> Bool) {
    self.known = known
    self.confirm = confirm
  }

  public func evaluate(_ key: HostKeyInfo) async -> HostKeyDecision {
    if let expected = known[key.hostPattern] {
      return expected == key.openSSH ? .trust : .mismatch(expected: expected)
    }
    guard await confirm(key) else { return .reject }
    // A concurrent first connection to the same host may have stored a key meanwhile.
    if let expected = known[key.hostPattern], expected != key.openSSH { return .mismatch(expected: expected) }
    known[key.hostPattern] = key.openSSH
    return .trust
  }

  public func forget(_ hostPattern: String) { known.removeValue(forKey: hostPattern) }
}
