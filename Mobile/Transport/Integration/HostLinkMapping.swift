import DispatchCore
import Foundation

extension SpacesHostState {
    /// Connected; on its way (connecting, logging in, starting the helper, reconnecting), which Spaces lists with the
    /// others; or offline (disconnected, failed), which Spaces lists in its OFFLINE group, header rows only.
    init(_ link: HostLinkState) {
        switch link {
        case .connected: self = .connected
        case .connecting, .authenticating, .bootstrapping, .reconnecting: self = .connecting
        case .disconnected, .failed: self = .offline
        }
    }
}
