import DispatchWire
import Foundation
#if canImport(CryptoKit)
import CryptoKit
#endif

private typealias Capability = Api.PermissionCapabilityNames

/// Agents a host login's consent covers, each with its hooks (remembered per scope; Grok has none to install, and its
/// answer is about Chat alone). Raw values match helper launch keys.
public enum HostHookAgent: String, Codable, CaseIterable, Sendable {
    case codex, claude, pi, agy, grok
}

/// High-level helper authorization profile shared across Mac and iOS.
public enum HostIntegrationProfile: String, Codable, CaseIterable, Sendable {
    case ordinary, statistics, full

    public var label: String {
        switch self {
        case .ordinary: "Ordinary SSH"
        case .statistics: "Stats only"
        case .full: "Full integration"
        }
    }

    public var shortLabel: String {
        switch self {
        case .ordinary: "no helper"
        case .statistics: "stats only"
        case .full: "all features"
        }
    }
}

/// Authorization identity independent of `HostRegistry` and reported machine identity.
/// Preserves the complete resolved configuration (including account) via length-framed SHA-256 hashing so
/// differing aliases, accounts, or executables never share a grant.
public struct HostIntegrationScope: Hashable, Codable, Sendable {
    public let executable: String
    public let destination: String
    public let configurationFingerprint: String
    public let account: String

    /// As a helper observed it (`ssh_destination`): its fingerprint of the same resolved configuration lines.
    public init(executable: String, destination: String, configurationFingerprint: String, account: String) {
        self.executable = executable
        self.destination = destination
        self.configurationFingerprint = configurationFingerprint
        self.account = account
    }

    public init?(executable: String, destination: String, configuration: String) {
        guard executable.hasPrefix("/"), !destination.isEmpty,
              configuration.utf8.count <= 1_048_576 else { return nil }
        // Normalize CRLF before splitting lines: in Swift, "\r\n" is a single grapheme cluster and won't split on "\n".
        // Preserve ordering and repeated options; IdentityFile/SendEnv order may affect authentication or the session.
        let normalized = configuration.replacingOccurrences(of: "\r\n", with: "\n")
        let lines = normalized.split(separator: "\n", omittingEmptySubsequences: true)
        let users = lines.compactMap { line -> String? in
            let fields = line.split(maxSplits: 1, whereSeparator: \.isWhitespace)
            return fields.count == 2 && fields[0].lowercased() == "user" ? String(fields[1]) : nil
        }
        guard users.count == 1, let account = users.first, !account.isEmpty else { return nil }
        self.executable = executable
        self.destination = destination
        self.account = account
        self.configurationFingerprint = HostScopeHash.sha256Hex(Data(normalized.utf8))
    }

    public var key: String {
        // Length framing prevents concatenation collisions between components.
        let bytes = [executable, destination, configurationFingerprint, account].reduce(into: Data()) { data, value in
            var count = UInt64(value.utf8.count).bigEndian
            withUnsafeBytes(of: &count) { data.append(contentsOf: $0) }
            data.append(contentsOf: value.utf8)
        }
        return HostScopeHash.sha256Hex(bytes)
    }
}

/// Independently selected helper features. Single canonical capability mapping shared by Mac and iOS.
public enum HostIntegrationFeature: String, Codable, CaseIterable, Sendable {
    /// `files` lists, reads and copies out; `filesWrite` adds writing into the account's files (the editor, copy in, drop, paste).
    case statistics, files, filesWrite, chat, hooks, git, tmux, udp

    public var title: String {
        switch self {
        case .statistics: "Stats"
        case .files: "Files"
        case .filesWrite: "Edit and copy in files"
        case .chat: "Chat transcripts"
        case .hooks: "Agent hooks"
        case .git: "Git metadata"
        case .tmux: "tmux control mode"
        case .udp: "UDP transport"
        }
    }

    public var detail: String {
        switch self {
        case .statistics: "cpu · mem · disk · processes"
        case .files: "list, read and copy out"
        case .filesWrite: "create or replace files on this host"
        case .chat: "sessions as chat"
        case .hooks: "attention · notifications"
        case .git: "branch · status"
        case .tmux: "sessions → tabs"
        case .udp: "opens a UDP port on the host"
        }
    }

    public var capabilities: Set<String> {
        switch self {
        case .statistics: [Capability.statsSample, Capability.statsPing, Capability.statsProcesses]
        case .files: [Capability.fileRead, Capability.fileText]
        case .filesWrite: [Capability.fileRead, Capability.fileText, Capability.fileWrite]
        case .git: [Capability.gitRead]
        case .chat: [Capability.agentInspect, Capability.agentVersion, Capability.agentSubmit, Capability.agentEvents, Capability.agentQueue, Capability.agentSide, Capability.backendRegister]
        case .hooks: [Capability.hooksConfigure, Capability.agentPi, Capability.agentPiConfigure, Capability.backendRegister]
        case .tmux: [Capability.tmuxPane, Capability.backendRegister]
        case .udp: [Capability.udp]
        }
    }

    /// Capabilities common to every non-ordinary helper session.
    public static let baseCapabilities: Set<String> = [
        Capability.hostIdentity, Capability.shellLifecycle, Capability.cancel, Capability.events, Capability.inputWindow,
    ]

    /// Capabilities the protocol still names for a multiplexer Dispatch no longer supports: never granted, and dropped
    /// from saved grants.
    static let retiredCapabilities: Set<String> = [Capability.herdrStart, Capability.herdrRpc, Capability.herdrTerminal]
    static let retiredFeature = "herdr"
}

/// Canonical capability grant for a remote helper session, shared across Mac and iOS.
/// Preserves the exact on-disk Codable schema (revision 3) and migration rules for stored grants.
public struct HostGrant: Codable, Equatable, Sendable {
    public static let currentRevision = 3
    public let profile: HostIntegrationProfile
    public let hooks: Bool
    public let revision: Int
    public let capabilities: Set<String>
    public private(set) var features: Set<HostIntegrationFeature>? = nil

    public init(profile: HostIntegrationProfile, hooks: Bool = false) {
        self.profile = profile
        self.hooks = hooks && profile == .full
        self.revision = Self.currentRevision
        self.capabilities = Self.capabilities(profile, hooks: self.hooks)
    }

    /// A profile's capabilities. UDP is none of them: the user turns it on per host (`HostIntegrationFeature.udp`).
    public static func capabilities(_ profile: HostIntegrationProfile, hooks: Bool) -> Set<String> {
        guard profile != .ordinary else { return [] }
        var values: Set<String> = HostIntegrationFeature.baseCapabilities.union(HostIntegrationFeature.statistics.capabilities)
        if profile == .full {
            values = Set(Capability.all).subtracting(HostIntegrationFeature.retiredCapabilities).subtracting([Capability.udp])
            if !hooks {
                let others = HostIntegrationFeature.allCases.filter { $0 != .hooks }
                    .reduce(into: Set<String>()) { $0.formUnion($1.capabilities) }
                values.subtract(HostIntegrationFeature.hooks.capabilities.subtracting(others))
            }
        }
        return values
    }

    /// Full iOS capability set (full profile + hooks + UDP), sorted canonically.
    public static let mobileAllCapabilities: [String] =
        capabilities(.full, hooks: true)
            .union([Capability.udp])
            .sorted()

    /// Whether a capability belongs to the Chat / hooks group (dropped when a host's Chat switch is off).
    public static func isChatCapability(_ capability: String) -> Bool {
        capability.hasPrefix("agent.") || capability == Capability.hooksConfigure
    }

    private static let mobileFileCapabilities: Set<String> = [Capability.fileRead, Capability.fileText, Capability.fileWrite, Capability.gitRead]

    /// Computes the sorted capability list for an iOS host's per-host switches.
    public static func mobileCapabilities(chat: Bool, files: Bool = true, udp: Bool = false) -> [String] {
        mobileAllCapabilities.filter {
            (chat || !isChatCapability($0))
                && (files || !mobileFileCapabilities.contains($0))
                && (udp || $0 != Capability.udp)
        }
    }

    /// Human-readable summary of granted capabilities for mobile UI.
    public static func mobileSummary(_ capabilities: Set<String>) -> String {
        guard !capabilities.isEmpty else { return "Restricted · SSH only" }
        let groups: [(String, String)] = [
            (Capability.statsSample, "Stats"),
            (Capability.tmuxPane, "tmux"),
            (Capability.agentInspect, "Chat"),
            (Capability.hooksConfigure, "Hooks"),
            (Capability.fileRead, "File reads"),
            (Capability.fileWrite, "File edits"),
            (Capability.gitRead, "Git"),
            (Capability.udp, "UDP"),
        ]
        return groups.compactMap { capabilities.contains($0.0) ? $0.1 : nil }.joined(separator: ", ")
    }

    /// Universal live-change security invariant shared by Mac and iOS:
    /// - Switching to or from plain SSH (empty capabilities) requires a fresh connection.
    /// - Live updates can never escalate beyond the authenticated login ceiling (`authorized`).
    /// - Changing the `udp` carrier requires a fresh authenticated route.
    public static func permitsLiveCapabilityChange(
        authorized: Set<String>,
        current: Set<String>,
        requested: Set<String>
    ) -> Bool {
        guard !current.isEmpty, !requested.isEmpty else { return false }
        guard requested.isSubset(of: authorized) else { return false }
        let udpAuthorized = authorized.contains(Capability.udp)
        return requested.contains(Capability.udp) == current.contains(Capability.udp)
            && requested.contains(Capability.udp) == udpAuthorized
    }

    public init(helperEnabled: Bool, features: Set<HostIntegrationFeature>) {
        let profile: HostIntegrationProfile = !helperEnabled ? .ordinary : features.isSubset(of: [.statistics, .udp]) ? .statistics : .full
        self.profile = profile
        self.hooks = helperEnabled && features.contains(.hooks)
        self.revision = Self.currentRevision
        self.features = helperEnabled ? features : []
        self.capabilities = Self.selectedCapabilities(profile: profile, features: helperEnabled ? features : [])
    }

    public var selectedFeatures: Set<HostIntegrationFeature> {
        if let features { return features }
        switch profile {
        case .ordinary: return []
        case .statistics: return [.statistics]
        case .full: return Set(HostIntegrationFeature.allCases).subtracting(hooks ? [.udp] : [.hooks, .udp])
        }
    }

    public var accessSummary: String {
        if profile == .ordinary { return "Restricted · SSH only" }
        return HostIntegrationFeature.allCases.filter {
            selectedFeatures.contains($0) && $0.capabilities.isSubset(of: capabilities)
        }.map(\.title).joined(separator: ", ")
    }

    public var shortLabel: String {
        if profile == .ordinary { return "no helper" }
        if selectedFeatures.subtracting([.udp]) == [.statistics] { return "stats only" }
        // UDP is the carrier, not a feature the helper has.
        if selectedFeatures.subtracting([.udp]) == Set(HostIntegrationFeature.allCases).subtracting([.udp]) { return "all features" }
        return "\(selectedFeatures.count) features"
    }

    private static func selectedCapabilities(profile: HostIntegrationProfile, features: Set<HostIntegrationFeature>) -> Set<String> {
        guard profile != .ordinary else { return [] }
        return features.reduce(into: HostIntegrationFeature.baseCapabilities) {
            $0.formUnion($1.capabilities)
        }
    }

    public var isCurrent: Bool {
        guard revision == Self.currentRevision, !hooks || profile == .full else { return false }
        if let features {
            return capabilities == Self.selectedCapabilities(profile: profile, features: features)
                && (profile != .ordinary || features.isEmpty)
                && hooks == features.contains(.hooks)
                && capabilities.isSubset(of: Self.capabilities(profile, hooks: hooks).union(features.contains(.udp) ? [Capability.udp] : []))
        }
        return Self.capabilities(profile, hooks: hooks) == capabilities
    }

    public init(from decoder: any Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        profile = try values.decode(HostIntegrationProfile.self, forKey: .profile)
        hooks = try values.decode(Bool.self, forKey: .hooks)
        let stored = try values.decode(Int.self, forKey: .revision)
        revision = (1...2).contains(stored) ? Self.currentRevision : stored
        // A saved grant with the retired feature is the same grant without it, so its host is not asked about again.
        let names = try values.decodeIfPresent(Set<String>.self, forKey: .features)
        var features = try names.map { names in
            Set(try names.subtracting([HostIntegrationFeature.retiredFeature]).map { name in
                guard let feature = HostIntegrationFeature(rawValue: name) else {
                    throw DecodingError.dataCorruptedError(forKey: .features, in: values, debugDescription: "Unknown feature \(name)")
                }
                return feature
            })
        }
        var capabilities = try values.decode(Set<String>.self, forKey: .capabilities).subtracting(HostIntegrationFeature.retiredCapabilities)
        if names?.contains(HostIntegrationFeature.retiredFeature) == true,
           features?.contains(where: { $0.capabilities.contains(Capability.backendRegister) }) == false {
            capabilities.remove(Capability.backendRegister)
        }
        // Files granted writing before copying in was its own feature: keep what the user allowed.
        if features?.contains(.files) == true, capabilities.contains(Capability.fileWrite) { features?.insert(.filesWrite) }
        // 0.1.11's grants (revision 1) had no UDP and gain none: UDP is the user's choice per host, never a default.
        if (1...2).contains(stored), var selected = features {
            // Old automatic grants were indistinguishable from manually choosing every feature.
            if selected == Set(HostIntegrationFeature.allCases), names?.contains(HostIntegrationFeature.retiredFeature) == true {
                selected.remove(.udp)
                capabilities.remove(Capability.udp)
            }
            if selected.isDisjoint(with: [.files, .filesWrite]) {
                capabilities.subtract([Capability.fileRead, Capability.fileText])
            }
            features = selected
        }
        self.features = features
        // A latency echo is part of the existing statistics profile. Preserve
        // remembered choices from before its addition without widening profiles.
        if revision == Self.currentRevision, profile != .ordinary, capabilities.contains(Capability.statsSample) {
            capabilities.insert(Capability.statsPing)
        }
        self.capabilities = capabilities
    }

    /// A live login can restore permissions it originally had. Changing the
    /// carrier or exceeding this ceiling still needs a fresh authenticated route.
    public func permitsLiveChange(to requested: Self, current: Self) -> Bool {
        current.profile != .ordinary
            && requested.profile != .ordinary
            && Self.permitsLiveCapabilityChange(authorized: capabilities, current: current.capabilities, requested: requested.capabilities)
            && requested.selectedFeatures.isSubset(of: selectedFeatures)
            && requested.selectedFeatures.contains(.udp) == current.selectedFeatures.contains(.udp)
            && requested.selectedFeatures.contains(.udp) == selectedFeatures.contains(.udp)
    }

    /// Withdrawals apply immediately, before the helper confirms a change.
    public func reduced(to requested: Self) -> Self {
        if features != nil || requested.features != nil {
            let selection = Self(helperEnabled: profile != .ordinary && requested.profile != .ordinary,
                                 features: selectedFeatures.intersection(requested.selectedFeatures))
            return Self(profile: selection.profile, hooks: selection.hooks, revision: revision,
                        capabilities: selection.capabilities.intersection(capabilities).intersection(requested.capabilities),
                        features: selection.features)
        }
        let profile: HostIntegrationProfile
        if self.profile == .ordinary || requested.profile == .ordinary { profile = .ordinary }
        else if self.profile == .statistics || requested.profile == .statistics { profile = .statistics }
        else { profile = .full }
        let hooks = hooks && requested.hooks && profile == .full
        return Self(profile: profile, hooks: hooks, revision: revision,
                    capabilities: capabilities.intersection(requested.capabilities)
                        .intersection(Self.capabilities(profile, hooks: hooks)))
    }

    private init(profile: HostIntegrationProfile, hooks: Bool, revision: Int, capabilities: Set<String>, features: Set<HostIntegrationFeature>? = nil) {
        self.profile = profile
        self.hooks = hooks
        self.revision = revision
        self.capabilities = capabilities
        self.features = features
    }
}

/// A consent sheet's answer: the helper grant plus the per-agent Chat hook decisions made in the same sheet.
public struct HostIntegrationSelection: Equatable, Sendable {
    public var grant: HostGrant
    /// Only agents the user decided; missing agents are asked when first seen.
    public var agents: [HostHookAgent: Bool]

    public init(grant: HostGrant, agents: [HostHookAgent: Bool] = [:]) {
        self.grant = grant
        self.agents = agents
    }
}

/// Editable draft of helper permissions used by consent sheets and settings editors.
public struct HostIntegrationDraft: Equatable, Sendable {
    public enum Choice: Hashable, Sendable {
        /// `filesWrite` belongs to `files`, and the agents' hooks to `chat`: they show under it and need it.
        case stats, files, filesWrite, chat, agent(HostHookAgent), udp
        public static let all: [Choice] = [.stats, .files, .filesWrite, .chat] + HostHookAgent.allCases.map { .agent($0) } + [.udp]

        public var title: String {
            switch self {
            case .stats: "Stats"
            case .files: "Files"
            case .filesWrite: "Edit and copy in files"
            case .chat: "Chat"
            case .udp: "UDP transport"
            case .agent(.codex): "Codex"
            case .agent(.claude): "Claude"
            case .agent(.pi): "Pi"
            case .agent(.agy): "Antigravity"
            case .agent(.grok): "Grok"
            }
        }

        public var detail: String {
            switch self {
            case .stats: "cpu · mem · disk · processes"
            case .files: "list, read and copy out as you"
            case .filesWrite: "create or replace files on this host"
            case .chat: "read and message agents"
            case .udp: "opens a UDP port on the host"
            case .agent(.grok): "chat · attention"
            case .agent: "chat hooks · attention"
            }
        }
    }

    /// What Stats leaves running on the host, said wherever the Mac offers it (docs/security.md, Stats recorder).
    public static let statsNote = "With Stats on, the host keeps recording its last 15 minutes of CPU, memory and disk use for up to 24 hours after you disconnect."

    public static let implied: Set<HostIntegrationFeature> = [.tmux]
    public private(set) var helper: Bool
    public private(set) var checked: Set<Choice>
    /// Older grants may lack implied features; keep them as saved until the
    /// user adds something, so opening an editor never shows phantom additions.
    private var implied: Set<HostIntegrationFeature>

    /// What a new host's sheet starts with: everything but UDP, which the user turns on per host.
    public static let defaultFeatures: Set<HostIntegrationFeature> = [.statistics, .files, .filesWrite, .chat, .hooks, .git, .tmux]

    public init(current: HostGrant?, agents: [HostHookAgent: Bool]) {
        let features = current?.selectedFeatures ?? Self.defaultFeatures
        checked = Set(Choice.all.filter { choice in
            switch choice {
            case .stats: features.contains(.statistics)
            case .files: features.contains(.files)
            case .filesWrite: features.contains(.files) && features.contains(.filesWrite)
            case .chat: features.contains(.chat)
            case .udp: features.contains(.udp)
            // Unanswered agents follow the grant's hook permission (on for new hosts).
            case .agent(let agent): (current?.hooks ?? true) && (agents[agent] ?? true)
            }
        })
        helper = current?.profile != .ordinary
        implied = current.map { $0.selectedFeatures.intersection(Self.implied) } ?? Self.implied
    }

    public var features: Set<HostIntegrationFeature> {
        var features = implied
        if checked.contains(.stats) { features.insert(.statistics) }
        if checked.contains(.files) { features.formUnion([.files, .git]) }
        if checked.contains(.files), checked.contains(.filesWrite) { features.insert(.filesWrite) }
        if checked.contains(.chat) { features.insert(.chat) }
        if checked.contains(.udp) { features.insert(.udp) }
        if HostHookAgent.allCases.contains(where: { checked.contains(.agent($0)) }) { features.insert(.hooks) }
        return features
    }

    public var grant: HostGrant { .init(helperEnabled: helper, features: features) }

    public var selection: HostIntegrationSelection {
        var agents: [HostHookAgent: Bool] = [:]
        if helper { for agent in HostHookAgent.allCases { agents[agent] = checked.contains(.agent(agent)) } }
        return .init(grant: grant, agents: agents)
    }

    public var isDefault: Bool { helper && checked == Set(Choice.all).subtracting([.udp]) && implied == Self.implied }

    /// Whether applying this selection needs an explicit restore or a new connection.
    public func needsReconnect(_ active: [HostGrant]) -> Bool {
        let draft = grant
        return helper && active.contains {
            $0.profile == .ordinary || !features.isSubset(of: $0.selectedFeatures) || !draft.capabilities.isSubset(of: $0.capabilities)
        }
    }

    public mutating func toggleHelper() {
        helper.toggle()
        if helper, implied.isEmpty { implied = Self.implied }
    }

    /// Writing needs reading: turning Files off turns copying in off, and turning copying in on turns Files on. Hooks
    /// tell of an agent's chat: Chat and the agents' hooks go the same way.
    public mutating func toggle(_ choice: Choice) {
        if checked.contains(choice) {
            checked.remove(choice)
            if choice == .files { checked.remove(.filesWrite) }
            if choice == .chat { for agent in HostHookAgent.allCases { checked.remove(.agent(agent)) } }
        } else {
            checked.insert(choice); implied = Self.implied
            if choice == .filesWrite { checked.insert(.files) }
            if case .agent = choice { checked.insert(.chat) }
        }
    }

    /// Files and copying in as one answer, as the consent sheet offers them; nil when the host only reads (Settings ›
    /// Hosts has them apart).
    public var fileAccess: Bool? { checked.contains(.filesWrite) ? true : checked.contains(.files) ? nil : false }

    /// Turns Files off, copying in with it, when both are on, else both on.
    public mutating func toggleFileAccess() { toggle(fileAccess == true ? .files : .filesWrite) }

    private static let agentChoices: [Choice] = [.chat] + HostHookAgent.allCases.map { .agent($0) }

    /// Chat and every agent's hooks as one answer, as the consent sheet offers them; nil when they differ (Settings ›
    /// Hosts has them apart).
    public var agentAccess: Bool? {
        let on = Self.agentChoices.filter(checked.contains).count
        return on == 0 ? false : on == Self.agentChoices.count ? true : nil
    }

    /// Turns Chat and every agent's hooks off when all are on, else all on.
    public mutating func toggleAgentAccess() {
        if agentAccess == true { return toggle(.chat) }
        for choice in Self.agentChoices where !checked.contains(choice) { toggle(choice) }
    }

    public mutating func useDefaults() { self = .init(current: nil, agents: [:]) }
}

/// Platform-portable SHA-256 hex digest (hardware-accelerated `CryptoKit` on Apple, RFC 6234 pure Swift on Linux).
enum HostScopeHash {
    static func sha256Hex(_ data: Data) -> String {
        #if canImport(CryptoKit)
        return SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
        #else
        return pureSHA256Hex(data)
        #endif
    }

    #if !canImport(CryptoKit)
    private static let k: [UInt32] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ]

    private static func rotr(_ x: UInt32, _ n: UInt32) -> UInt32 { (x >> n) | (x << (32 - n)) }

    private static func pureSHA256Hex(_ data: Data) -> String {
        var bytes = [UInt8](data)
        let bitLen = UInt64(bytes.count) &* 8
        bytes.append(0x80)
        while bytes.count % 64 != 56 { bytes.append(0) }
        var bigEndianLen = bitLen.bigEndian
        withUnsafeBytes(of: &bigEndianLen) { bytes.append(contentsOf: $0) }

        var h0: UInt32 = 0x6a09e667, h1: UInt32 = 0xbb67ae85, h2: UInt32 = 0x3c6ef372, h3: UInt32 = 0xa54ff53a
        var h4: UInt32 = 0x510e527f, h5: UInt32 = 0x9b05688c, h6: UInt32 = 0x1f83d9ab, h7: UInt32 = 0x5be0cd19

        var w = [UInt32](repeating: 0, count: 64)
        for chunkStart in stride(from: 0, to: bytes.count, by: 64) {
            for i in 0..<16 {
                let j = chunkStart + i * 4
                w[i] = (UInt32(bytes[j]) << 24) | (UInt32(bytes[j + 1]) << 16)
                    | (UInt32(bytes[j + 2]) << 8) | UInt32(bytes[j + 3])
            }
            for i in 16..<64 {
                let s0 = rotr(w[i - 15], 7) ^ rotr(w[i - 15], 18) ^ (w[i - 15] >> 3)
                let s1 = rotr(w[i - 2], 17) ^ rotr(w[i - 2], 19) ^ (w[i - 2] >> 10)
                w[i] = w[i - 16] &+ s0 &+ w[i - 7] &+ s1
            }
            var a = h0, b = h1, c = h2, d = h3, e = h4, f = h5, g = h6, h = h7
            for i in 0..<64 {
                let s1 = rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25)
                let ch = (e & f) ^ ((~e) & g)
                let temp1 = h &+ s1 &+ ch &+ k[i] &+ w[i]
                let s0 = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22)
                let maj = (a & b) ^ (a & c) ^ (b & c)
                let temp2 = s0 &+ maj
                h = g; g = f; f = e; e = d &+ temp1
                d = c; c = b; b = a; a = temp1 &+ temp2
            }
            h0 = h0 &+ a; h1 = h1 &+ b; h2 = h2 &+ c; h3 = h3 &+ d
            h4 = h4 &+ e; h5 = h5 &+ f; h6 = h6 &+ g; h7 = h7 &+ h
        }
        let words = [h0, h1, h2, h3, h4, h5, h6, h7]
        let hexChars: [UInt8] = Array("0123456789abcdef".utf8)
        var out = [UInt8]()
        out.reserveCapacity(64)
        for word in words {
            for shift in stride(from: 28, through: 0, by: -4) {
                out.append(hexChars[Int((word >> shift) & 0xF)])
            }
        }
        return String(decoding: out, as: UTF8.self)
    }
    #endif
}
