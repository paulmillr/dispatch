import DispatchCore
import Foundation
import Observation
import DispatchWire

typealias SSHIntegrationProfile = HostIntegrationProfile
typealias SSHIntegrationScope = HostIntegrationScope
typealias SSHIntegrationFeature = HostIntegrationFeature
typealias SSHIntegrationGrant = HostGrant
typealias SSHIntegrationSelection = HostIntegrationSelection
typealias SSHIntegrationDraft = HostIntegrationDraft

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
