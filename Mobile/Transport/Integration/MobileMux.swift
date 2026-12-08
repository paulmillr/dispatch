import DispatchLink
import DispatchWire
import Foundation
import Synchronization

/// Opens the host's chosen external backend before following its tree, as upstream MultiplexerFollower does.
/// Default lookup only opens an existing server: connecting never starts Herdr. A missing server is retried every
/// two seconds, and changing the preference switches on the same connection.
enum MobileMux {
    static func follow(_ route: UInt64, preference: FollowPreference,
                       following: @escaping @Sendable (String?) -> Void,
                       topology: @escaping @Sendable (Mux.Tree) -> Void,
                       none: @escaping @Sendable () -> Void) async {
        let (catalogs, update) = AsyncStream<Api.MuxBackends>.makeStream(bufferingPolicy: .bufferingNewest(1))
        let latest = Mutex<Api.MuxBackends?>(nil)
        let object: AppHelper.Objects.Key
        do {
            object = try await Mux.backends(route: route) { heard in
                guard case .state(let value) = heard else { return update.finish() }
                latest.withLock { $0 = value }
                update.yield(value)
            }
        } catch { return none() }
        defer { Mux.close(object, route: route) }
        let changes = preference.changes()
        await withTaskGroup(of: Void.self) { group in
            group.addTask {
                for await _ in changes { if let value = latest.withLock({ $0 }) { update.yield(value) } }
            }
            group.addTask {
                while !Task.isCancelled {
                    try? await Task.sleep(for: .seconds(2))
                    guard !Task.isCancelled else { return }
                    if let value = latest.withLock({ $0 }) { update.yield(value) }
                }
            }
            // `gone`: backends whose tree said gone (an ended server). The catalog keeps listing them, a new server on
            // the same socket beside them: following one again showed no spaces.
            let restart = Mutex((generation: 0, ended: false, gone: Set<UInt16>()))
            var open: AppHelper.Objects.Key?, selected: UInt16?, reported: String?, initialized = false
            for await value in catalogs {
                let rows = value.multiplexers.filter(\.external).compactMap { kind in
                    HelperLink.row(kind, installed: kind.program != nil || kind.version != nil
                        || value.backends.contains { $0.kind == kind.kind })
                }
                let installed = MultiplexerChoice.ranked(rows).compactMap { row -> (kind: Api.MuxKind, name: String)? in
                    guard let kind = value.multiplexers.first(where: { UInt64($0.kind.rawValue) == row.mux }) else { return nil }
                    return (kind.kind, row.name)
                }
                let eligible = rows.map { HelperBackend(mux: $0.mux, key: "", label: $0.name, isDefault: nil) }
                let override = preference.override
                let preferred = MobileHostSessionDriver.choose(rows: rows, backends: eligible, override: override, herdrRunning: true)
                let wanted = installed.first { $0.name == override && $0.name == preferred?.name }.map { [$0] } ?? installed
                var backend: (id: UInt16, name: String)?
                for kind in wanted {
                    let gone = restart.withLock { $0.gone }
                    let existing = value.backends.filter { $0.kind == kind.kind && $0.target != nil && !gone.contains($0.id) }
                    if let known = existing.first(where: \.default) ?? existing.first {
                        backend = (known.id, kind.name)
                        break
                    }
                    // The helper resolves the default server and owns its discovery/control connection. No socket or
                    // process inspection lives in the app. Blank key must never create a server during connection.
                    if let found = try? await AppHelper.call(Api.Commands.MuxFind.self, .init(kind: kind.kind, key: ""), route: route) {
                        backend = (found.id, kind.name)
                        break
                    }
                }
                guard !Task.isCancelled else { break }
                let name = backend?.name ?? MobileHostSessionDriver.choose(rows: rows, backends: eligible,
                    override: override, herdrRunning: false)?.name
                guard !initialized || backend?.id != selected || name != reported || restart.withLock({ $0.ended }) else { continue }
                initialized = true
                let generation = restart.withLock { state in
                    state.generation += 1
                    state.ended = false
                    return state.generation
                }
                if let open { Mux.close(open, route: route) }
                open = nil
                selected = backend?.id
                reported = name
                following(name)
                guard let backend else { none(); continue }
                do {
                    open = try await Mux.tree(backend.id, route: route) { heard in
                        switch heard {
                        // A tree no view can take (`Mux.Tree.valid`) is dropped whole: the last good one stays.
                        case .state(let tree): let checked = Mux.Tree(tree, backend: backend.id); if checked.valid { topology(checked) }
                        case .gone:
                            restart.withLock { state in if state.generation == generation { state.ended = true; state.gone.insert(backend.id) } }
                            none()
                        case .lost:
                            // The route ended (its readers hear Lost): the spaces stay listed while it reconnects, and
                            // the next route's tree replaces them.
                            restart.withLock { state in if state.generation == generation { state.ended = true } }
                        }
                    }
                } catch {
                    restart.withLock { $0.ended = true }
                    none()
                }
            }
            if let open { Mux.close(open, route: route) }
            group.cancelAll()
        }
    }
}

typealias TabsMultiplexer = HelperMultiplexer

/// Value-only catalog policy. Discovery and I/O still belong to the typed helper.
enum HelperLink {
    static func row(_ value: Api.MuxMultiplexer, installed: Bool? = nil) -> TabsMultiplexer? {
        guard let name = value.kind.name else { return nil }
        return TabsMultiplexer(mux: UInt64(value.kind.rawValue), name: name, external: value.external,
                               program: value.program, installed: installed, version: value.version)
    }

    /// The multiplexers installed on the host, as the host session lists them (the helper's native one aside).
    static func installed(_ rows: [TabsMultiplexer]) -> [HelperMultiplexer] {
        rows.filter { $0.installed != false && $0.name != "native" }
            .map { HelperMultiplexer(mux: $0.mux, name: $0.name, external: $0.external, program: $0.program) }
    }

    /// Versions by name ("tmux": "3.7").
    static func versions(_ rows: [TabsMultiplexer]) -> [String: String] {
        Dictionary(rows.compactMap { row in row.version.map { (row.name, $0) } }, uniquingKeysWith: { first, _ in first })
    }
}

/// The host's multiplexer preference while a driver runs: host detail and Settings change it on a live connection, and
/// the follower picks the new choice without reconnecting (`HostSessionContext.preferences`).
final class FollowPreference: Sendable {
    private struct State {
        var value: HostRecord.MultiplexerPreference
        var waiters: [UUID: AsyncStream<Void>.Continuation] = [:]
    }
    private let state: Mutex<State>

    init(_ value: HostRecord.MultiplexerPreference) { state = Mutex(State(value: value)) }

    var value: HostRecord.MultiplexerPreference { state.withLock { $0.value } }

    /// "herdr" or "tmux" when the host names one, nil for Automatic.
    var override: String? {
        let value = value
        return value == .automatic ? nil : value.rawValue
    }

    func set(_ value: HostRecord.MultiplexerPreference) {
        let waiters = state.withLock { state -> [AsyncStream<Void>.Continuation] in
            guard state.value != value else { return [] }
            state.value = value
            return Array(state.waiters.values)
        }
        for waiter in waiters { waiter.yield() }
    }

    /// Yields once for each later change. Take it before reading `value`, so no change falls between the two.
    func changes() -> AsyncStream<Void> {
        let (stream, continuation) = AsyncStream<Void>.makeStream(bufferingPolicy: .bufferingNewest(1))
        let id = UUID()
        state.withLock { $0.waiters[id] = continuation }
        continuation.onTermination = { [weak self] _ in _ = self?.state.withLock { $0.waiters.removeValue(forKey: id) } }
        return stream
    }
}
