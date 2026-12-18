import DispatchCore
import DispatchWire
import Foundation
import Darwin

/// Only paths whose machine is known are eligible. A remote tab must never
/// accidentally display a branch from a similarly named directory on this Mac.
struct SpaceBranchSource: Sendable {
    struct Key: Hashable, Sendable {
        let directory: String
        let connection: SSHConnectionID?
    }
    let key: Key

    @MainActor static func firstTab(in space: Space, runtime: TerminalRuntime) -> Self? {
        space.tabs.first.flatMap { tab(in: space, $0, runtime: runtime) }
    }

    /// One of the space's tabs: its own branch, for a tabs-only sidebar row.
    @MainActor static func tab(in space: Space, _ tab: TerminalTab, runtime: TerminalRuntime) -> Self? {
        guard tab.directory.hasPrefix("/") else { return nil }
        // A remote backend's pane: its directory is on that link's host.
        if let remote = space.remote { return Self(key: Key(directory: tab.directory, connection: remote)) }
        let machine = runtime.hosts.machine(for: tab.id) ?? runtime.owningMachine(for: tab)
        let observedHost = runtime.workspace?.hosts.terminals[tab.id]?.host ?? space.hostID
        if machine == .local, observedHost == .local { return Self(key: Key(directory: tab.directory, connection: nil)) }
        // A plain SSH terminal's inherited local cwd is not authoritative remote directory metadata;
        // a helper pane on that host reads through its own SSH connection (or one matching its verified scope).
        guard tab.terminal != nil else { return nil }
        let eligible = runtime.ssh.helperConnections(granting: .git)
        let exact = runtime.ssh.connectionForOrigin(tab.id)
            ?? runtime.workspace?.hosts.terminals[tab.id].map { SSHConnectionID($0.generation) }
        if let exact, eligible.contains(exact) {
            return Self(key: Key(directory: tab.directory, connection: exact))
        }
        guard let scope = runtime.ssh.presentationScope(for: tab.id),
              let connection = eligible.first(where: { id in
                  runtime.ssh.links[id].map {
                      $0.scope.key == scope && HostID.authenticated($0.greeting.host, uid: $0.greeting.uid) == observedHost
                  } == true
              }) else { return nil }
        return Self(key: Key(directory: tab.directory, connection: connection))
    }
}

/// Bounded metadata reads, off the UI actor, without invoking git or scanning
/// working-tree contents. Shared positive/negative caching avoids polling the
/// same directory once per space; connection generations isolate remote caches.
actor SpaceBranchReader {
    static let shared = SpaceBranchReader()
    /// Timed by System.date(): whether a read reuses the cache decides whether the helper is asked, so a replay
    /// must decide it as the capture did (a slower run past 2 s on the wall clock asked again, unrecorded).
    /// An entry is stamped with the time its read was asked for, never with another reading after it: replay answers
    /// a time the app asks on its own with what capture saw just before the app's next request, so a second reading
    /// after the read took the next poll's time, and every later poll found the entry fresh and never asked again.
    private struct Cached { let time: Date; let branch: String? }
    private var cache: [SpaceBranchSource.Key: Cached] = [:]
    private var pending: [SpaceBranchSource.Key: Task<String?, Never>] = [:]
    /// At most 4 reads run. Spaces wait for a slot in arrival order, and a read that ends hands its slot to the first of
    /// them: whichever read ends first, a slot never sits idle while a space waits.
    private var free = 4
    private var waiting: [CheckedContinuation<Void, Never>] = []
    private let read: @Sendable (SpaceBranchSource) async -> String?

    init(read: @escaping @Sendable (SpaceBranchSource) async -> String? = { await SpaceBranchReader.helper($0) }) {
        self.read = read
    }

    /// `fresh`: something may have changed the branch since the last read (a command finished): neither the cache nor
    /// a read already under way answers.
    func branch(_ source: SpaceBranchSource, fresh: Bool = false) async -> String? {
        guard !Task.isCancelled else { return nil }
        if fresh, let task = pending[source.key] { _ = await task.value }
        let asked = System.date()
        if !fresh, let cached = recent(source.key, at: asked) { return cached.branch }
        if !fresh, let task = pending[source.key] { return await task.value }
        if free > 0 { free -= 1 } else {
            await withCheckedContinuation { waiting.append($0) }
            // Meanwhile another space read this directory, or this one was cancelled: the slot goes on to the next.
            // A fresh read takes no other read's answer: it waits for one under way, then reads itself.
            if Task.isCancelled || (!fresh && recent(source.key, at: System.date()) != nil) || pending[source.key] != nil {
                release()
                return await branch(source, fresh: fresh)
            }
        }
        let task = Task {
            let result = await read(source)
            if cache.count >= 128 { cache.removeAll(keepingCapacity: true) }
            cache[source.key] = Cached(time: asked, branch: result)
            pending[source.key] = nil
            release()
            return result
        }
        pending[source.key] = task
        return await task.value
    }

    /// The last branch read for this directory, however old (nil: never read; .some(nil): no branch there).
    func last(_ key: SpaceBranchSource.Key) -> String?? { cache[key].map(\.branch) }

    private func recent(_ key: SpaceBranchSource.Key, at now: Date) -> Cached? {
        cache[key].flatMap { now.timeIntervalSince($0.time) < 2 ? $0 : nil }
    }

    private func release() {
        if waiting.isEmpty { free += 1 } else { waiting.removeFirst().resume() }
    }

    /// The helper reads the branch on the directory's machine: its git part's branch key (from .git/HEAD).
    static func helper(_ source: SpaceBranchSource) async -> String? {
        try? await SSHTimeout.run(.seconds(3), "branch") {
            let files: FilesEndpoint = source.key.connection.map(FilesEndpoint.remote) ?? .local
            guard let route = files.route,
                  case .branch(let read)?? = try? await GitLink.read(route, root: source.key.directory, item: .branch) else { return nil }
            return read.branch
        }
    }
}

/// Finished commands, for the sidebar's branch reads: a row's wait between reads ends at once when one of its terminals
/// finishes a command (FilesCoordinator.shellPrompted), so a `git checkout` there shows without waiting for the poll.
@MainActor
final class SpaceBranchPrompts {
    static let shared = SpaceBranchPrompts()
    private struct Sleeper { let terminals: Set<UUID>; let nap: Task<Void, Never> }
    private var sleepers: [Int: Sleeper] = [:]
    private var woken: Set<Int> = []
    private var next = 0

    /// Waits `duration`, or until one of `terminals` finishes a command: true then.
    func nap(for terminals: Set<UUID>, _ duration: Duration) async throws -> Bool {
        let token = next, nap = Task { _ = try? await Task.sleep(for: duration) }
        next += 1
        sleepers[token] = Sleeper(terminals: terminals, nap: nap)
        defer { sleepers[token] = nil }
        await withTaskCancellationHandler { await nap.value } onCancel: { nap.cancel() }
        try Task.checkCancellation()
        return woken.remove(token) != nil
    }

    func prompted(_ terminal: UUID) {
        for (token, sleeper) in sleepers where sleeper.terminals.contains(terminal) {
            woken.insert(token)
            sleeper.nap.cancel()
        }
    }
}
