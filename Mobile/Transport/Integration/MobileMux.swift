import DispatchCore
import DispatchLink
import DispatchWire
import Foundation
import Synchronization

/// Opens the host's tmux backend before following its tree, as upstream MultiplexerFollower does.
/// The lookup only opens an existing server: connecting never starts one. A missing server is looked for again ever less
/// often (`MuxLookups`).
enum MobileMux {
    static func follow(_ route: UInt64,
                       following: @escaping @Sendable (String?) -> Void,
                       topology: @escaping @Sendable (Mux.Tree) -> Void,
                       none: @escaping @Sendable () -> Void) async {
        let (catalogs, update) = AsyncStream<Api.MuxBackends>.makeStream(bufferingPolicy: .bufferingNewest(1))
        let latest = Mutex<Api.MuxBackends?>(nil)
        let lookups = MuxLookups { if let value = latest.withLock({ $0 }) { update.yield(value) } }
        defer { lookups.stop() }
        let object: AppHelper.Objects.Key
        do {
            object = try await Mux.backends(route: route) { heard in
                guard case .state(let value) = heard else { return update.finish() }
                let changed = latest.withLock { latest in defer { latest = value }; return latest != value }
                if changed { lookups.soon() }
                update.yield(value)
            }
        } catch { return none() }
        defer { Mux.close(object, route: route) }
        // `gone`: backends whose tree said gone (an ended server). The catalog keeps listing them, a new server on
        // the same socket beside them: following one again showed no spaces.
        let restart = Mutex((generation: 0, ended: false, gone: Set<UInt16>()))
        var open: AppHelper.Objects.Key?, selected: UInt16?, reported: String?, initialized = false
        for await value in catalogs {
            defer { lookups.later() }
            let kind = MultiplexerChoice.installed(value)
            var backend: UInt16?
            if let kind {
                let gone = restart.withLock { $0.gone }
                let existing = value.backends.filter { $0.kind == kind.kind && $0.target != nil && !gone.contains($0.id) }
                backend = (existing.first(where: \.default) ?? existing.first)?.id
                // The helper resolves the default server and owns its discovery/control connection. No socket or
                // process inspection lives in the app. Blank key must never create a server during connection.
                if backend == nil {
                    backend = try? await AppHelper.call(Api.Commands.MuxFind.self, .init(kind: kind.kind, key: ""), route: route).id
                }
            }
            guard !Task.isCancelled else { break }
            let name = kind?.name
            guard !initialized || backend != selected || name != reported || restart.withLock({ $0.ended }) else { continue }
            initialized = true
            let generation = restart.withLock { state in
                state.generation += 1
                state.ended = false
                return state.generation
            }
            if let open { Mux.close(open, route: route) }
            open = nil
            selected = backend
            reported = name
            following(name)
            guard let backend else { none(); continue }
            do {
                open = try await Mux.tree(backend, route: route) { heard in
                    switch heard {
                    // A tree no view can take (`Mux.Tree.valid`) is dropped whole: the last good one stays.
                    case .state(let tree): let checked = Mux.Tree(tree, backend: backend); if checked.valid { topology(checked) }
                    case .gone:
                        restart.withLock { state in if state.generation == generation { state.ended = true; state.gone.insert(backend) } }
                        lookups.soon()
                        none()
                    case .lost:
                        // The route ended (its readers hear Lost): the spaces stay listed while it reconnects, and
                        // the next route's tree replaces them.
                        restart.withLock { state in if state.generation == generation { state.ended = true } }
                        lookups.soon()
                    }
                }
            } catch {
                restart.withLock { $0.ended = true }
                lookups.soon()
                none()
            }
        }
        if let open { Mux.close(open, route: route) }
    }
}

/// When the follower looks again for a server no catalog announces (tmux started outside the app): 2 s after something
/// changed, then twice as long each time, at most 30 s. Each look is a round trip on a link that is otherwise quiet but
/// for its keepalive, and one every 2 s never let a phone's radio rest.
final class MuxLookups: Sendable {
    static let backoff = ReconnectBackoff(base: .seconds(2), cap: .seconds(30))
    private struct State {
        var attempt = 0
        /// Counts waits: one that was replaced or stopped looks no more.
        var ticket = 0
        var waiting: Task<Void, Never>?
        var stopped = false
    }
    private let state = Mutex(State())
    private let look: @Sendable () -> Void
    private let sleep: @Sendable (Duration) async throws -> Void

    init(sleep: @escaping @Sendable (Duration) async throws -> Void = { try await Task.sleep(for: $0) }, look: @escaping @Sendable () -> Void) {
        self.sleep = sleep
        self.look = look
    }

    /// Something changed (the catalog, a followed server's end): the next look comes soon again.
    func soon() {
        state.withLock { state in
            state.waiting?.cancel()
            state.attempt = 0
            wait(&state)
        }
    }

    /// Looked: the next one is later than the last, unless one is already on its way.
    func later() { state.withLock { if $0.waiting == nil { wait(&$0) } } }

    func stop() {
        state.withLock { state in
            state.stopped = true
            state.ticket += 1
            state.waiting?.cancel()
            state.waiting = nil
        }
    }

    private func wait(_ state: inout State) {
        guard !state.stopped else { return }
        state.attempt += 1
        state.ticket += 1
        let (delay, ticket) = (Self.backoff.delay(attempt: state.attempt), state.ticket)
        state.waiting = Task { [weak self, sleep] in
            guard (try? await sleep(delay)) != nil, let self else { return }
            let due = self.state.withLock { state in
                guard state.ticket == ticket else { return false }
                state.waiting = nil
                return true
            }
            if due { self.look() }
        }
    }
}
