import Foundation

/// Opens shells on a connected plain host (`HostSessionEvent.plain`, `HostSession.shellOpener`): the host's route is an
/// ordinary SSH one (its Helper switch off: nothing runs on the host), which the app's helper serves itself, each shell a
/// pane of it, drawn and typed into as every helper pane (`MobilePaneFeed`). Nothing on the host keeps a shell: closing
/// its tab ends it. Valid for that connection only: after it drops, opening fails and the next connection lends a new
/// opener.
protocol ShellOpener: Sendable {
    /// The host's route; its shells are its panes.
    var route: UInt64 { get }
    /// A new shell: its pane.
    func open() async throws -> UInt16
    /// Ends the shell in `pane`.
    func close(_ pane: UInt16) async
}
