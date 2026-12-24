import DispatchCore
import Foundation
import DispatchWire

/// The grant the phone runs the helper with (docs/ios.md, Helper contract): the Mac's full profile with hooks on
/// (`HostGrant.capabilities(.full, hooks: true)`) without general file writes (`file.write`). Two per-host switches narrow it: Chat off drops hooks and the agent capabilities, Files & git off removes general reads and Git.
/// Without the helper (the Helper switch, docs/ios.md Plain SSH)
/// nothing runs at all. The New host sheet states what this grant lets it do (`disclosures`); the driver answers the
/// helper's ssh.open with it. UDP changes only the carrier, never the granted features.
enum HelperGrant {
    /// Everything, UDP included, with Chat and Files on. Derived from `HostGrant` in `DispatchCore`.
    static let capabilities: [String] = HostGrant.mobileAllCapabilities

    /// The capabilities Chat brings: hooks and the agents'. Off, the helper neither installs hooks nor reads or drives
    /// agents; tmux, herdr, files and stats stay.
    static func chatCapability(_ capability: String) -> Bool { HostGrant.isChatCapability(capability) }

    /// The grant with Chat off for a host (Settings), Files & git on.
    static let chatOffCapabilities = capabilities(chat: false, files: true)

    static func selected(_ host: HostRecord) -> [String] {
        host.helper ? capabilities(chat: host.chat, files: host.files, udp: host.udp) : []
    }

    static func summary(_ capabilities: Set<String>) -> String {
        HostGrant.mobileSummary(capabilities)
    }

    /// The grant for a host's switches.
    static func capabilities(chat: Bool, files: Bool = true, udp: Bool = false) -> [String] {
        HostGrant.mobileCapabilities(chat: chat, files: files, udp: udp)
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

    static let statement = "Dispatch installs its helper in ~/.dispatch on the host and runs it over this connection, as your user. It reads your tmux and herdr sessions, your coding agents’ transcripts and files your account can read when Files is on, your repositories’ git status, diffs and history (read only), the host’s CPU, memory and processes, and which machine it is; it goes on recording the last 15 minutes of CPU, memory and disk use there for a day after you disconnect; it adds hooks to Claude Code, Codex, Pi and Antigravity so you can answer them here, and opens terminals and types into them when you ask. It uses UDP when enabled and available, otherwise SSH. "
}
