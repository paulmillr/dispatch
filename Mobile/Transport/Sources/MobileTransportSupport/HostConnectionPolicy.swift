import Foundation
import MobileTransport

/// The reconnect policy's verdicts on the engine's errors, used by the transport test suite.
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
