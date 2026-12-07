import Foundation

/// What the UI shows for one host (M1f status, M4c reconnecting banner).
public enum HostConnectionState: Sendable, Equatable {
  case disconnected
  /// First connection: TCP and key exchange (including the host key decision).
  case connecting
  case authenticating
  /// Installing or checking the helper and greeting it.
  case bootstrapping
  case connected
  /// The connection was lost at `since` (or the first connection failed then); `attempt` counts tries since then.
  /// Stays put through each attempt's phases, so the banner and its elapsed counter never flicker. `reason` is why
  /// the link is down: the latest attempt's failure, else why the connection was lost.
  case reconnecting(attempt: Int, since: Date, reason: String? = nil)
  /// Refused (host key, credentials, incompatible helper), or still down `giveUpAfter` after the loss (the reason says
  /// so): no automatic retry until `start` again.
  case failed(reason: String)
}
