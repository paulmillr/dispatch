import DispatchWire
import Foundation

extension Mux.Tree {
    /// The tree without agents: what Spaces and Agents see of a host with Chat off (its agents are terminals only).
    /// Every other field stays as the helper sent it.
    func withoutAgents() -> Mux.Tree {
        guard panes.values.contains(where: { $0.chat != nil || $0.agent != nil }) else { return self }
        var tree = self.tree
        func strip(_ window: inout Api.MuxWindow) {
            for p in window.panes.indices { (window.panes[p].chat, window.panes[p].agent) = (nil, nil) }
        }
        for s in tree.sessions.indices { for w in tree.sessions[s].windows.indices { strip(&tree.sessions[s].windows[w]) } }
        for w in tree.detached.indices { strip(&tree.detached[w]) }
        return Mux.Tree(tree, backend: UInt16(backend))
    }
}

/// What the areas see of each host's topology: as the helper sent it, without agents for a host with Chat off, and none
/// for a plain SSH host (`HostSession.plainSSH`: its spaces are never a server's, and Agents has nothing of it, even a
/// cached snapshot from when it had its helper). The stripped snapshot is kept per host, so a sync that changes nothing
/// costs nothing.
@MainActor
final class HostTopologies {
    private var stripped: [UUID: (source: Mux.Tree, result: Mux.Tree)] = [:]

    func topology(_ session: HostSession) -> Mux.Tree? {
        guard !session.plainSSH, let topology = session.topology else {
            stripped[session.id] = nil
            return nil
        }
        guard !session.host.chat else {
            stripped[session.id] = nil
            return topology
        }
        if let cached = stripped[session.id], cached.source == topology { return cached.result }
        let result = topology.withoutAgents()
        stripped[session.id] = (topology, result)
        return result
    }

    func forget(_ host: UUID) { stripped[host] = nil }
}
