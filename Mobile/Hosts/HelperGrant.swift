import Foundation
import DispatchWire

/// The grant the phone runs the helper with (docs/ios.md, Helper contract): the Mac's full profile with hooks on
/// (`SSHIntegrationGrant.capabilities(.full, hooks: true)`) less file writes (`file.write`: the phone never changes a
/// file). Two per-host switches narrow it: Chat off drops hooks and the agent capabilities, Files & git off drops
/// `git.read` (read-only `files.git` and `files.branch`). Without the helper (the Helper switch, docs/ios.md Plain SSH)
/// nothing runs at all. The New host sheet states what this grant lets it do (`disclosures`); the driver answers the
/// helper's ssh.open with it. UDP changes only the carrier, never the granted features.
enum HelperGrant {
    /// Everything, UDP included, with Chat and Files on. A new host's grant is `capabilities(chat:files:udp:)`, whose UDP
    /// is off until the user turns it on for the host.
    private typealias Names = Api.PermissionCapabilityNames
    static let capabilities = [
        Names.agentEvents, Names.agentInspect, Names.agentPi, Names.agentPiConfigure, Names.agentQueue, Names.agentSide,
        Names.agentSubmit, Names.agentVersion, Names.backendRegister, Names.cancel, Names.events, Names.fileRead,
        Names.fileText, Names.gitRead, Names.herdrRpc, Names.herdrStart, Names.herdrTerminal, Names.hooksConfigure,
        Names.hostIdentity, Names.inputWindow, Names.shellLifecycle, Names.statsPing, Names.statsProcesses,
        Names.statsSample, Names.tmuxPane, Names.udp,
    ]

    /// The capabilities Chat brings: hooks and the agents'. Off, the helper neither installs hooks nor reads or drives
    /// agents; tmux, herdr, files and stats stay.
    static func chatCapability(_ capability: String) -> Bool { capability.hasPrefix("agent.") || capability == Api.PermissionCapabilityNames.hooksConfigure }

    /// The capability Files & git brings: git's read-only commands in the tab's folder (`files.git`, `files.branch`).
    static let gitCapability = Api.PermissionCapabilityNames.gitRead

    /// The grant with Chat off for a host (Settings), Files & git on.
    static let chatOffCapabilities = capabilities(chat: false, files: true)

    /// The grant for a host's switches.
    static func capabilities(chat: Bool, files: Bool = true, udp: Bool = false) -> [String] {
        capabilities.filter { (chat || !chatCapability($0)) && (files || $0 != gitCapability) && (udp || $0 != Api.PermissionCapabilityNames.udp) }
    }

    /// Which words of the New host statement disclose each capability, by prefix. Tests keep the statement and the
    /// grant in step: a capability added here without a disclosure fails them.
    static let disclosures: [(prefix: String, phrase: String)] = [
        ("agent.", "coding agents"),
        ("hooks.", "adds hooks"),
        ("file.", "files"),
        ("git.", "git status, diffs and history"),
        ("stats.", "CPU, memory and processes"),
        ("tmux.", "tmux"),
        ("herdr.", "herdr"),
        ("input.", "types into them"),
        ("shell.", "opens terminals"),
        ("backend.", "opens terminals"),
        (Api.PermissionCapabilityNames.hostIdentity, "which machine"),
        ("events", "coding agents"),
        ("cancel", "coding agents"),
        ("udp", "UDP"),
    ]

    static let statement = "Dispatch installs its helper in ~/.dispatch on the host and runs it over this connection, as your user. It reads your tmux and herdr sessions, your coding agents’ transcripts and the files they show, your repositories’ git status, diffs and history (read only), the host’s CPU, memory and processes, and which machine it is; it adds hooks to Claude Code, Codex and Pi so you can answer them here, and opens terminals and types into them when you ask. It uses UDP when enabled and available, otherwise SSH. "
}
