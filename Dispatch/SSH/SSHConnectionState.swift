import Foundation
import DispatchWire

/// One authenticated connection generation owns its work and origin binding; a reused
/// terminal UUID cannot acquire an older connection's helper.
@MainActor
final class SSHConnectionState {
    let request: SSHLaunchRequest
    /// The immutable local origin of a typed route; a retained route may outlive its foreground renderer.
    let source: (epoch: UInt64, route: UInt64, pane: UInt64, owner: AgentProcess)?
    var id: SSHConnectionID { request.connectionID }
    /// The host the local helper opened (ssh.open: its route).
    var host: AppHelper.Host? { didSet { if host != nil { helperInstalled = true } } }
    /// A host typed in a pane: its `dispatch-helper ssh` process there (ssh.opened's pid).
    var retained: AppHelper.Host?
    var pid: UInt64?
    /// The remote login child, as the owning helper reports it.
    var shell: Api.SshProcess?
    /// Stays set after the helper disconnects: the shell it authorized keeps running.
    private(set) var helperInstalled = false
    /// The grant authenticated for this route, before live edits.
    var authorized: SSHIntegrationGrant?
    /// The features currently enabled on the route.
    var granted: SSHIntegrationGrant?
    var greeting: SSHGreeting?
    var launchTask: Task<Void, Never>?
    var reduction: Task<Void, Never>?
    var launchFailure: Error?
    var workspace: HelperWorkspace?
    var cleanupTask: Task<Void, Never>?
    var cleanupFailure: Error?
    var originClosed = false
    var intentionalDisconnect = false
    var normalExit: Int32?
    private(set) var isFinishing = false

    init(request: SSHLaunchRequest, source: (epoch: UInt64, route: UInt64, pane: UInt64, owner: AgentProcess)? = nil) { self.request = request; self.source = source }

    /// Remove active routing before any teardown can reenter the coordinator.
    /// The owner remains until its asynchronous private-master cleanup finishes.
    func beginFinishing() -> Bool {
        guard !isFinishing else { return false }
        isFinishing = true
        return true
    }

    func retireOrigin() {
        normalExit = nil; intentionalDisconnect = false
        originClosed = false
        launchTask?.cancel(); launchTask = nil
        reduction?.cancel(); reduction = nil
    }
}
