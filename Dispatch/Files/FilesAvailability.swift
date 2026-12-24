import DispatchCore
import Foundation

/// Whether a tab can show files, and through what.
enum FilesAvailability {
    case loading
    case available(any FilesSource)
    /// The tab connected as plain SSH: no helper on that host.
    case plainSSH(host: String)
    /// The connection has a helper but the Files grant is off.
    case notGranted(host: String, scope: HostIntegrationScope?)
    /// The host's connection dropped; `since` is when the last live listing was taken.
    case offline(host: String, since: Date?)
    case unavailable(message: String)

    var source: (any FilesSource)? {
        if case .available(let source) = self { return source }
        return nil
    }

    var isAvailable: Bool { source != nil }
}
