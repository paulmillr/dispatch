import Foundation
import CryptoKit
import Observation
import DispatchWire

private typealias Capability = Api.PermissionCapabilityNames

enum SSHIntegrationProfile: String, Codable, CaseIterable, Sendable {
    case ordinary, statistics, full

    var label: String {
        switch self {
        case .ordinary: "Ordinary SSH"
        case .statistics: "Stats only"
        case .full: "Full integration"
        }
    }

    var shortLabel: String {
        switch self {
        case .ordinary: "no helper"
        case .statistics: "stats only"
        case .full: "all features"
        }
    }
}

/// Authorization identity is independent of HostRegistry and reported machine
/// identity. Preserve the complete resolved configuration, including account,
/// when hashing: differing aliases and executables never share a grant.
/// The launcher resolves forwarding definitions independently of the temporary
/// listener suppression used when Command-N clones a connection.
struct SSHIntegrationScope: Hashable, Codable, Sendable {
    let executable: String
    let destination: String
    let configurationFingerprint: String
    let account: String

    /// As a helper observed it (ssh_destination): its fingerprint of the same resolved configuration lines.
    init(executable: String, destination: String, configurationFingerprint: String, account: String) {
        (self.executable, self.destination, self.configurationFingerprint, self.account) = (executable, destination, configurationFingerprint, account)
    }

    init?(executable: String, destination: String, configuration: String) {
        guard executable.hasPrefix("/"), !destination.isEmpty,
              configuration.utf8.count <= 1_048_576 else { return nil }
        let lines = configuration.split(separator: "\n", omittingEmptySubsequences: true)
        let users = lines.compactMap { line -> String? in
            let fields = line.split(maxSplits: 1, whereSeparator: \.isWhitespace)
            return fields.count == 2 && fields[0].lowercased() == "user" ? String(fields[1]) : nil
        }
        guard users.count == 1, let account = users.first, !account.isEmpty else { return nil }
        self.executable = executable
        self.destination = destination
        self.account = account
        // Normalize line endings only. Preserve ordering and repeated options;
        // IdentityFile/SendEnv order may affect authentication or the session.
        let normalized = configuration.replacingOccurrences(of: "\r\n", with: "\n")
        configurationFingerprint = SHA256.hash(data: Data(normalized.utf8)).map { String(format: "%02x", $0) }.joined()
    }

    var key: String {
        // Length framing prevents concatenation collisions between components.
        let bytes = [executable, destination, configurationFingerprint, account].reduce(into: Data()) { data, value in
            var count = UInt64(value.utf8.count).bigEndian
            withUnsafeBytes(of: &count) { data.append(contentsOf: $0) }
            data.append(contentsOf: value.utf8)
        }
        return SHA256.hash(data: bytes).map { String(format: "%02x", $0) }.joined()
    }
}

/// Independently selected helper features. Shared transport methods remain internal.
enum SSHIntegrationFeature: String, Codable, CaseIterable, Sendable {
    /// `files` lists, reads and copies out; `filesWrite` adds writing into the account's files (copy in, drop, paste).
    case statistics, files, filesWrite, chat, hooks, git, tmux, herdr, udp

    var title: String {
        switch self {
        case .statistics: "Stats"
        case .files: "Files"
        case .filesWrite: "Copy files in"
        case .chat: "Chat transcripts"
        case .hooks: "Agent hooks"
        case .git: "Git metadata"
        case .tmux: "tmux control mode"
        case .herdr: "herdr socket"
        case .udp: "UDP transport"
        }
    }
    var detail: String {
        switch self {
        case .statistics: "cpu · mem · disk · processes"
        case .files: "list, read and copy out"
        case .filesWrite: "create or replace files on this host"
        case .chat: "sessions as chat"
        case .hooks: "attention · notifications"
        case .git: "branch · status"
        case .tmux: "sessions → tabs"
        case .herdr: "follow sessions"
        case .udp: "opens a UDP port on the host"
        }
    }
    var capabilities: Set<String> {
        switch self {
        case .statistics: [Capability.statsSample, Capability.statsPing, Capability.statsProcesses]
        case .files: [Capability.fileRead, Capability.fileText]
        case .filesWrite: [Capability.fileRead, Capability.fileText, Capability.fileWrite]
        case .git: [Capability.gitRead]
        case .chat: [Capability.agentInspect, Capability.agentVersion, Capability.agentSubmit, Capability.agentEvents, Capability.agentQueue, Capability.agentSide, Capability.backendRegister]
        case .hooks: [Capability.hooksConfigure, Capability.agentPi, Capability.agentPiConfigure, Capability.backendRegister]
        case .tmux: [Capability.tmuxPane, Capability.backendRegister]
        case .herdr: [Capability.herdrStart, Capability.herdrRpc, Capability.herdrTerminal, Capability.backendRegister]
        case .udp: [Capability.udp]
        }
    }
}

struct SSHIntegrationGrant: Codable, Equatable, Sendable {
    static let currentRevision = 3
    let profile: SSHIntegrationProfile
    let hooks: Bool
    let revision: Int
    let capabilities: Set<String>
    private(set) var features: Set<SSHIntegrationFeature>? = nil

    init(profile: SSHIntegrationProfile, hooks: Bool = false) {
        self.profile = profile
        self.hooks = hooks && profile == .full
        revision = Self.currentRevision
        capabilities = Self.capabilities(profile, hooks: self.hooks)
    }

    /// A profile's capabilities. UDP is none of them: the user turns it on per host (`SSHIntegrationFeature.udp`).
    static func capabilities(_ profile: SSHIntegrationProfile, hooks: Bool) -> Set<String> {
        guard profile != .ordinary else { return [] }
        var values: Set<String> = [Capability.hostIdentity, Capability.statsSample, Capability.statsPing, Capability.statsProcesses, Capability.shellLifecycle, Capability.cancel, Capability.events, Capability.inputWindow]
        if profile == .full {
            values = Set(Capability.all).subtracting([Capability.udp])
            if !hooks {
                let others = SSHIntegrationFeature.allCases.filter { $0 != .hooks }.reduce(into: Set<String>()) { $0.formUnion($1.capabilities) }
                values.subtract(SSHIntegrationFeature.hooks.capabilities.subtracting(others))
            }
        }
        return values
    }

    init(helperEnabled: Bool, features: Set<SSHIntegrationFeature>) {
        let profile: SSHIntegrationProfile = !helperEnabled ? .ordinary : features.isSubset(of: [.statistics, .udp]) ? .statistics : .full
        self.profile = profile
        self.hooks = helperEnabled && features.contains(.hooks)
        revision = Self.currentRevision
        self.features = helperEnabled ? features : []
        capabilities = Self.selectedCapabilities(profile: profile, features: helperEnabled ? features : [])
    }

    var selectedFeatures: Set<SSHIntegrationFeature> {
        if let features { return features }
        switch profile {
        case .ordinary: return []
        case .statistics: return [.statistics]
        case .full: return Set(SSHIntegrationFeature.allCases).subtracting(hooks ? [.udp] : [.hooks, .udp])
        }
    }

    var accessSummary: String {
        if profile == .ordinary { return "Restricted · SSH only" }
        return SSHIntegrationFeature.allCases.filter {
            selectedFeatures.contains($0) && $0.capabilities.isSubset(of: capabilities)
        }.map(\.title).joined(separator: ", ")
    }

    var shortLabel: String {
        if profile == .ordinary { return "no helper" }
        if selectedFeatures.subtracting([.udp]) == [.statistics] { return "stats only" }
        // UDP is the carrier, not a feature the helper has.
        if selectedFeatures.subtracting([.udp]) == Set(SSHIntegrationFeature.allCases).subtracting([.udp]) { return "all features" }
        return "\(selectedFeatures.count) features"
    }

    private static func selectedCapabilities(profile: SSHIntegrationProfile, features: Set<SSHIntegrationFeature>) -> Set<String> {
        guard profile != .ordinary else { return [] }
        return features.reduce(into: Set([Capability.hostIdentity, Capability.shellLifecycle, Capability.cancel, Capability.events, Capability.inputWindow])) {
            $0.formUnion($1.capabilities)
        }
    }

    var isCurrent: Bool {
        guard revision == Self.currentRevision, !hooks || profile == .full else { return false }
        if let features {
            return capabilities == Self.selectedCapabilities(profile: profile, features: features)
                && (profile != .ordinary || features.isEmpty)
                && hooks == features.contains(.hooks)
                && capabilities.isSubset(of: Self.capabilities(profile, hooks: hooks).union(features.contains(.udp) ? [Capability.udp] : []))
        }
        return Self.capabilities(profile, hooks: hooks) == capabilities
    }

    init(from decoder: any Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        profile = try values.decode(SSHIntegrationProfile.self, forKey: .profile)
        hooks = try values.decode(Bool.self, forKey: .hooks)
        let stored = try values.decode(Int.self, forKey: .revision)
        revision = (1...2).contains(stored) ? Self.currentRevision : stored
        var features = try values.decodeIfPresent(Set<SSHIntegrationFeature>.self, forKey: .features)
        var capabilities = try values.decode(Set<String>.self, forKey: .capabilities)
        // Files granted writing before copying in was its own feature: keep what the user allowed.
        if features?.contains(.files) == true, capabilities.contains(Capability.fileWrite) { features?.insert(.filesWrite) }
        // 0.1.11's grants (revision 1) had no UDP and gain none: UDP is the user's choice per host, never a default.
        if (1...2).contains(stored), var selected = features {
            // Old automatic grants were indistinguishable from manually choosing every feature.
            if selected == Set(SSHIntegrationFeature.allCases) {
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
    func permitsLiveChange(to requested: Self, current: Self) -> Bool {
        current.profile != .ordinary && requested.profile != .ordinary && requested.capabilities.isSubset(of: capabilities)
            && requested.selectedFeatures.isSubset(of: selectedFeatures)
            && requested.selectedFeatures.contains(.udp) == current.selectedFeatures.contains(.udp)
            && requested.selectedFeatures.contains(.udp) == selectedFeatures.contains(.udp)
    }

    /// Withdrawals apply immediately, before the helper confirms a change.
    func reduced(to requested: Self) -> Self {
        if features != nil || requested.features != nil {
            let selection = Self(helperEnabled: profile != .ordinary && requested.profile != .ordinary,
                                 features: selectedFeatures.intersection(requested.selectedFeatures))
            return Self(profile: selection.profile, hooks: selection.hooks, revision: revision,
                        capabilities: selection.capabilities.intersection(capabilities).intersection(requested.capabilities),
                        features: selection.features)
        }
        let profile: SSHIntegrationProfile
        if self.profile == .ordinary || requested.profile == .ordinary { profile = .ordinary }
        else if self.profile == .statistics || requested.profile == .statistics { profile = .statistics }
        else { profile = .full }
        let hooks = hooks && requested.hooks && profile == .full
        return Self(profile: profile, hooks: hooks, revision: revision,
                    capabilities: capabilities.intersection(requested.capabilities)
                        .intersection(Self.capabilities(profile, hooks: hooks)))
    }

    private init(profile: SSHIntegrationProfile, hooks: Bool, revision: Int, capabilities: Set<String>, features: Set<SSHIntegrationFeature>? = nil) {
        self.profile = profile
        self.hooks = hooks
        self.revision = revision
        self.capabilities = capabilities
        self.features = features
    }
}

/// A consent sheet's answer: the helper grant plus the per-agent Chat hook
/// decisions made in the same sheet, so connecting never asks again per agent.
struct SSHIntegrationSelection: Equatable, Sendable {
    var grant: SSHIntegrationGrant
    /// Only agents the user decided; missing agents are asked when first seen.
    var agents: [SSHHookAgent: Bool] = [:]
}

/// The helper choices the consent sheet and Settings both edit: the helper,
/// then stats, files and one Chat-hook answer per agent. Chat transcripts,
/// tmux and herdr come with the helper.
struct SSHIntegrationDraft: Equatable {
    enum Choice: Hashable {
        /// `filesWrite` belongs to `files`: it shows under it and needs it.
        case stats, files, filesWrite, udp, agent(SSHHookAgent)
        static let all: [Choice] = [.stats, .files, .filesWrite] + SSHHookAgent.allCases.map { .agent($0) } + [.udp]
        var title: String {
            switch self {
            case .stats: "Stats"
            case .files: "Files"
            case .filesWrite: "Copy files in"
            case .udp: "UDP transport"
            case .agent(.codex): "Codex"
            case .agent(.claude): "Claude"
            case .agent(.pi): "Pi"
            case .agent(.agy): "Antigravity"
            }
        }
        var detail: String {
            switch self {
            case .stats: "cpu · mem · disk · processes"
            case .files: "list, read and copy out as you"
            case .filesWrite: "create or replace files on this host"
            case .udp: "opens a UDP port on the host"
            case .agent: "chat hooks · attention"
            }
        }
    }
    static let implied: Set<SSHIntegrationFeature> = [.chat, .tmux, .herdr]
    private(set) var helper: Bool
    private(set) var checked: Set<Choice>
    /// Older grants may lack implied features; keep them as saved until the
    /// user adds something, so opening an editor never shows phantom additions.
    private var implied: Set<SSHIntegrationFeature>

    /// What a new host's sheet starts with: everything but UDP, which the user turns on per host.
    static let defaultFeatures: Set<SSHIntegrationFeature> = [.statistics, .files, .filesWrite, .chat, .hooks, .git, .tmux, .herdr]

    mutating func useRestricted() {
        helper = false
        checked = []
        implied = []
    }

    init(current: SSHIntegrationGrant?, agents: [SSHHookAgent: Bool]) {
        let features = current?.selectedFeatures ?? Self.defaultFeatures
        checked = Set(Choice.all.filter { choice in
            switch choice {
            case .stats: features.contains(.statistics)
            case .files: features.contains(.files)
            case .filesWrite: features.contains(.files) && features.contains(.filesWrite)
            case .udp: features.contains(.udp)
            // Unanswered agents follow the grant's hook permission (on for new hosts).
            case .agent(let agent): (current?.hooks ?? true) && (agents[agent] ?? true)
            }
        })
        helper = current?.profile != .ordinary
        implied = current.map { $0.selectedFeatures.intersection(Self.implied) } ?? Self.implied
    }

    var features: Set<SSHIntegrationFeature> {
        var features = implied
        if checked.contains(.stats) { features.insert(.statistics) }
        if checked.contains(.files) { features.formUnion([.files, .git]) }
        if checked.contains(.files), checked.contains(.filesWrite) { features.insert(.filesWrite) }
        if checked.contains(.udp) { features.insert(.udp) }
        if SSHHookAgent.allCases.contains(where: { checked.contains(.agent($0)) }) { features.insert(.hooks) }
        return features
    }
    var grant: SSHIntegrationGrant { .init(helperEnabled: helper, features: features) }
    var selection: SSHIntegrationSelection {
        var agents: [SSHHookAgent: Bool] = [:]
        if helper { for agent in SSHHookAgent.allCases { agents[agent] = checked.contains(.agent(agent)) } }
        return .init(grant: grant, agents: agents)
    }
    var isDefault: Bool { helper && checked == Set(Choice.all).subtracting([.udp]) && implied == Self.implied }

    /// Whether applying this selection needs an explicit restore or a new connection.
    func needsReconnect(_ active: [SSHIntegrationGrant]) -> Bool {
        let draft = grant
        return helper && active.contains {
            $0.profile == .ordinary || !features.isSubset(of: $0.selectedFeatures) || !draft.capabilities.isSubset(of: $0.capabilities)
        }
    }

    mutating func toggleHelper() {
        helper.toggle()
        if helper, implied.isEmpty { implied = Self.implied }
    }
    /// Writing needs reading: turning Files off turns copying in off, and turning copying in on turns Files on.
    mutating func toggle(_ choice: Choice) {
        if checked.contains(choice) {
            checked.remove(choice)
            if choice == .files { checked.remove(.filesWrite) }
        } else {
            checked.insert(choice); implied = Self.implied
            if choice == .filesWrite { checked.insert(.files) }
        }
    }
    mutating func useDefaults() { self = .init(current: nil, agents: [:]) }
}

@MainActor @Observable
final class SSHIntegrationPermissions {
    struct Entry: Codable, Sendable, Identifiable {
        let scope: SSHIntegrationScope
        var grant: SSHIntegrationGrant
        var hooks: [String: Bool]?
        /// The helper has no build for the host's platform (a login said so): logins go plain until a choice for it
        /// changes. Absent from older entries.
        var unsupported: Bool?
        var id: String { scope.key }
    }
    private(set) var entries: [String: Entry] = [:]
    @ObservationIgnored private let defaults: UserDefaults?
    private struct PendingChoice<Value: Sendable> {
        let id = System.uuid()
        let task: Task<Value?, Never>
        var waiters: Set<String> = []
    }
    @ObservationIgnored private var waiterCount = 0
    @ObservationIgnored private var pending: [String: PendingChoice<SSHIntegrationSelection>] = [:]
    @ObservationIgnored private var pendingHooks: [String: [SSHHookAgent: PendingChoice<Bool>]] = [:]
    @ObservationIgnored var onChange: ((SSHIntegrationScope, SSHIntegrationGrant) -> Void)?

    init(defaults: UserDefaults? = .app) {
        self.defaults = defaults
        if let bytes = defaults?.data(forKey: "SSHIntegrationPermissions.v2"), bytes.count <= 4_194_304,
           let records = try? JSONDecoder().decode([Entry].self, from: bytes) {
            for entry in records.prefix(4096) { entries[entry.scope.key] = entry }
        }
    }

    func remembered(_ scope: SSHIntegrationScope) -> SSHIntegrationGrant? {
        guard let entry = entries[scope.key], entry.scope == scope, entry.grant.isCurrent else { return nil }
        return entry.grant
    }

    func choose(_ scope: SSHIntegrationScope,
                present: @escaping @MainActor (SSHIntegrationScope) async -> SSHIntegrationSelection?) async -> SSHIntegrationGrant? {
        if let grant = remembered(scope) { return grant }
        let choice: PendingChoice<SSHIntegrationSelection>
        if let existing = pending[scope.key] { choice = existing }
        else {
            choice = PendingChoice(task: Task { @MainActor in await present(scope) })
            pending[scope.key] = choice
        }
        // A waiter that gives up (its login timed out: SSHCoordinator.consent) leaves; the last one closes the sheet,
        // whose answer could connect nothing. A counter, not an id: no recorded I/O.
        waiterCount += 1
        let waiter = "login \(waiterCount)"
        pending[scope.key]?.waiters.insert(waiter)
        let selection = await withTaskCancellationHandler {
            await choice.task.value
        } onCancel: {
            Task { @MainActor [weak self] in
                guard let self, pending[scope.key]?.id == choice.id else { return }
                pending[scope.key]?.waiters.remove(waiter)
                if pending[scope.key]?.waiters.isEmpty == true { pending.removeValue(forKey: scope.key)?.task.cancel() }
            }
        }
        guard !Task.isCancelled else { return nil }
        // Settings may have changed while the shared prompt was open. Only its
        // current generation may persist a result; every waiter uses the latest
        // remembered decision, never a superseded prompt's permission increase.
        if pending[scope.key]?.id == choice.id {
            pending[scope.key] = nil
            if let selection { save(selection, for: scope) }
        }
        // Cancellation aborts the login and saves no choice. Ordinary SSH is
        // an explicit, remembered decision from the separate Don't install action.
        return remembered(scope)
    }

    /// The helper can't run on `scope`'s host: its logins go plain without trying, until a choice for it is saved.
    func markUnsupported(_ scope: SSHIntegrationScope) {
        guard var entry = entries[scope.key], entry.scope == scope, entry.unsupported != true else { return }
        entry.unsupported = true
        entries[scope.key] = entry
        persist()
    }

    func unsupported(_ scope: SSHIntegrationScope) -> Bool {
        remembered(scope) != nil && entries[scope.key]?.unsupported == true
    }

    /// Forget the remembered choice and revoke live enhancement permissions.
    /// Ordinary terminals remain usable; the next login must ask again.
    func reset(_ scope: SSHIntegrationScope) {
        pending.removeValue(forKey: scope.key)?.task.cancel()
        cancelHooks(scope)
        if entries.removeValue(forKey: scope.key) != nil {
            SafetyHistory.shared.record(.host, .removed, scope: scope.key)
        }
        persist()
        onChange?(scope, .init(profile: .ordinary))
    }

    func cancelChoices() -> Task<Void, Never> {
        let choices = pending.values.map(\.task)
        let hooks = pendingHooks.values.flatMap { $0.values.map(\.task) }
        pending.removeAll()
        pendingHooks.removeAll()
        for task in choices { task.cancel() }
        for task in hooks { task.cancel() }
        return Task {
            for task in choices { _ = await task.value }
            for task in hooks { _ = await task.value }
        }
    }

    /// Clear all saved scopes, including disconnected hosts, and invalidate
    /// outstanding choices before publishing live permission reductions.
    func resetAll() {
        let scopes = entries.values.map(\.scope)
        _ = cancelChoices()
        entries.removeAll()
        persist()
        for scope in scopes {
            SafetyHistory.shared.record(.host, .removed, scope: scope.key)
            onChange?(scope, .init(profile: .ordinary))
        }
    }

    func save(_ grant: SSHIntegrationGrant, for scope: SSHIntegrationScope) {
        guard grant.isCurrent else { return }
        pending.removeValue(forKey: scope.key)?.task.cancel()
        if !grant.hooks { cancelHooks(scope) }
        entries[scope.key] = Entry(scope: scope, grant: grant, hooks: entries[scope.key]?.hooks)
        persist()
        SafetyHistory.shared.record(.host, .saved, scope: scope.key, capabilities: Array(grant.capabilities))
        onChange?(scope, grant)
    }

    func save(_ selection: SSHIntegrationSelection, for scope: SSHIntegrationScope) {
        save(selection.grant, for: scope)
        for (agent, enabled) in selection.agents.sorted(by: { $0.key.rawValue < $1.key.rawValue }) {
            saveHooks(enabled, for: scope, agent: agent)
        }
    }

    /// Per-agent answers for the consent sheet, including ones not yet asked.
    func agentHooks(_ scope: SSHIntegrationScope) -> [SSHHookAgent: Bool] {
        guard let entry = entries[scope.key] else { return [:] }
        return Dictionary(uniqueKeysWithValues: SSHHookAgent.allCases.compactMap { agent in // unique-keys: an enum's cases
            entry.hooks?[agent.rawValue].map { (agent, $0) }
        })
    }

    func hooks(_ scope: SSHIntegrationScope, agent: SSHHookAgent) -> Bool? {
        guard remembered(scope)?.hooks == true else { return nil }
        return entries[scope.key]?.hooks?[agent.rawValue]
    }

    func chooseHooks(_ scope: SSHIntegrationScope, agent: SSHHookAgent,
                     present: @escaping @MainActor () async -> Bool?) async -> Bool? {
        guard !Task.isCancelled, remembered(scope)?.hooks == true else { return nil }
        if let answer = hooks(scope, agent: agent) { return answer }
        let choice: PendingChoice<Bool>
        if let existing = pendingHooks[scope.key]?[agent] { choice = existing }
        else {
            choice = PendingChoice(task: Task { @MainActor in await present() })
            pendingHooks[scope.key, default: [:]][agent] = choice
        }
        let waiter = System.uuid().uuidString
        pendingHooks[scope.key]?[agent]?.waiters.insert(waiter)
        let answer = await withTaskCancellationHandler {
            await choice.task.value
        } onCancel: {
            Task { @MainActor [weak self] in
                guard let self, pendingHooks[scope.key]?[agent]?.id == choice.id else { return }
                pendingHooks[scope.key]?[agent]?.waiters.remove(waiter)
                if pendingHooks[scope.key]?[agent]?.waiters.isEmpty == true {
                    pendingHooks[scope.key]?.removeValue(forKey: agent)?.task.cancel()
                }
            }
        }
        guard !Task.isCancelled else { return nil }
        if pendingHooks[scope.key]?[agent]?.id == choice.id {
            pendingHooks[scope.key]?[agent] = nil
            if let answer { saveHooks(answer, for: scope, agent: agent) }
        }
        return hooks(scope, agent: agent)
    }

    func saveHooks(_ enabled: Bool, for scope: SSHIntegrationScope, agent: SSHHookAgent) {
        pendingHooks[scope.key]?.removeValue(forKey: agent)?.task.cancel()
        guard remembered(scope)?.hooks == true, var entry = entries[scope.key] else { return }
        if entry.hooks == nil { entry.hooks = [:] }
        SafetyHistory.shared.record(.hook, enabled ? .allow : .deny, scope: scope.key, capabilities: [agent.rawValue])
        entry.hooks?[agent.rawValue] = enabled
        entries[scope.key] = entry
        persist()
    }

    private func cancelHooks(_ scope: SSHIntegrationScope) {
        for choice in pendingHooks.removeValue(forKey: scope.key)?.values ?? [:].values { choice.task.cancel() }
    }

    private func persist() {
        guard !entries.isEmpty else { defaults?.removeObject(forKey: "SSHIntegrationPermissions.v2"); return }
        if let bytes = try? JSONEncoder().encode(Array(entries.values)) {
            defaults?.set(bytes, forKey: "SSHIntegrationPermissions.v2")
        }
    }
}
