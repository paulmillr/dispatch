import Foundation

/// The reconnect policy's verdicts on the engine's errors, as upstream 0.1.10 has them
/// (Sources/MobileTransport/HostConnection.swift:239). Our reconnect loop is the app's (Integration/HostConnection.swift,
/// over the helper's ssh.open, whose refusals the helper decides: helper/ssh transport.rs `login`); this one says which
/// engine errors are final, what the package's tests check the engine against.
public enum HostConnectionPolicy: Sendable {
  /// SSH refusals and bootstrap failures need the user; everything else (network) is retried.
  public static func refused(_ error: any Error) -> Bool {
    guard let error = error as? SSHTransportError else { return false }
    switch error {
    case .hostKeyRejected, .hostKeyMismatch, .hostKeyChangedAtRekey, .authenticationFailed, .unsupportedAuthentication, .invalidKey,
      .wrongPassphrase, .bootstrap, .cancelled, .incompatibleServer:
      return true
    case .timedOut, .channelClosed, .commandFailed, .outputLimit, .network, .connectFailed, .protocolError:
      return false
    }
  }

  /// Why retries ended for a host still unreachable `interval` after it went.
  public static func gaveUp(after interval: TimeInterval, _ failure: String) -> String {
    let minutes = max(1, Int((interval / 60).rounded()))
    return "Stopped reconnecting after \(minutes) minute\(minutes == 1 ? "" : "s"): \(failure)"
  }

  public static func describe(_ error: any Error) -> String {
    (error as? any LocalizedError)?.errorDescription ?? (error as NSError).localizedDescription
  }
}
