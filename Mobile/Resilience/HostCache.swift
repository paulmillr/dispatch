import DispatchCore
import DispatchWire
import Foundation

/// The last-known state of one host, as the lists need it at launch before any host answers (plan 3.8, "instant
/// launch from cache"): the host's identity and account, the multiplexers and the one followed, the latest tree,
/// Agents' rows (state, a preview no longer than the list shows, time), and a plain SSH host's shell
/// tabs (number, title, creation; never a screen). Nothing else of a transcript is kept, and no secret: what the lists
/// already show.
struct HostCacheEntry: Codable, Equatable, Sendable {
    /// One row of Agents (M3a) as the list last showed it.
    struct Conversation: Codable, Equatable, Sendable {
        var busy: Bool
        var subagents: Int
        var attention: String?
        var preview: String?
        var finished: Bool
        var lastActivity: Date?
        var waiting: Bool
        var title: String?

        /// Longest preview kept: two lines of the list, with room to spare.
        static let previewLimit = 280

        init(from decoder: any Decoder) throws {
            let values = try decoder.container(keyedBy: CodingKeys.self)
            busy = values.lenient(Bool.self, forKey: .busy, default: false)
            subagents = values.lenient(Int.self, forKey: .subagents, default: 0)
            attention = values.lenient(String.self, forKey: .attention)
            preview = values.lenient(String.self, forKey: .preview)
            finished = values.lenient(Bool.self, forKey: .finished, default: false)
            lastActivity = values.lenient(Date.self, forKey: .lastActivity)
            waiting = values.lenient(Bool.self, forKey: .waiting, default: false)
            title = values.lenient(String.self, forKey: .title)
        }

        init(_ summary: ChatConversationSummary) {
            busy = summary.busy
            subagents = summary.subagents
            attention = summary.attention
            preview = summary.preview.map { $0.count > Self.previewLimit ? String($0.prefix(Self.previewLimit)) : $0 }
            finished = summary.finished
            lastActivity = summary.lastActivity
            waiting = summary.waiting
            title = summary.title
        }

        var summary: ChatConversationSummary {
            ChatConversationSummary(busy: busy, subagents: subagents, attention: attention, preview: preview,
                                    finished: finished, lastActivity: lastActivity, waiting: waiting,
                                    title: title)
        }
    }

    /// The helper's values as their wire bytes (`machine`, `multiplexers`, `topology` read them).
    var host: Data?
    var backends: Data?
    var tree: Data?
    /// The tree's backend.
    var backend: UInt16?
    var following: String?
    /// By topology key.
    var conversations: [String: Conversation] = [:]
    /// When the live data was last written here.
    var saved: Date
    /// When the host's helper last answered (`HostSession.updated`, or a background refresh that reached it): the
    /// host's last update after a relaunch. Nil in older caches, whose `saved` stands in.
    var heard: Date?
    /// The plain SSH shell tabs the phone made on the host (`ShellSessions`), in order: listed after a relaunch as ended
    /// cards without a screen.
    var shells: [ShellTabEntry] = []

    init(saved: Date) { self.saved = saved }

    /// Every field on its own: a missing or unreadable one takes its default and the rest of the entry stays.
    init(from decoder: any Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        host = values.lenient(Data.self, forKey: .host)
        backends = values.lenient(Data.self, forKey: .backends)
        tree = values.lenient(Data.self, forKey: .tree)
        backend = values.lenient(UInt16.self, forKey: .backend)
        following = values.lenient(String.self, forKey: .following)
        conversations = values.lenientDictionary(Conversation.self, forKey: .conversations)
        saved = values.lenient(Date.self, forKey: .saved, default: .distantPast)
        heard = values.lenient(Date.self, forKey: .heard)
        shells = values.lenientArray(ShellTabEntry.self, forKey: .shells)
    }

    var machine: Api.SshHost? {
        get { host.flatMap { Api.SshHost.decode(Array($0)) } }
        set { host = newValue.map { Data($0.encoded()) } }
    }
    var multiplexers: [Api.MuxMultiplexer] {
        get { backends.flatMap { Api.MuxBackends.decode(Array($0)) }?.multiplexers ?? [] }
        set { backends = Data(Api.MuxBackends(multiplexers: newValue).encoded()) }
    }
    var topology: Mux.Tree? {
        get { backend.flatMap { backend in tree.flatMap { Api.MuxTree.decode(Array($0)) }.map { Mux.Tree($0, backend: backend) } }.flatMap { $0.valid ? $0 : nil } }
        set { (tree, backend) = (newValue.map { Data($0.tree.encoded()) }, newValue.map { UInt16($0.backend) }) }
    }
}

/// Every host's `HostCacheEntry`, in `host-cache.json` in Application Support through `PrivateFile` (owner-only,
/// atomic, out of backups). Read once, synchronously, when the app starts, so the first frame is populated; written a
/// moment after live data changes (coalesced) and at once when the app goes to the background.
@MainActor
final class HostCache {
    private struct Document: Codable {
        var version = 1
        /// By host id.
        var hosts: [String: HostCacheEntry]

        init(hosts: [String: HostCacheEntry]) { self.hosts = hosts }

        /// An entry this build cannot read is left out; the other hosts' stay.
        init(from decoder: any Decoder) throws {
            let values = try decoder.container(keyedBy: CodingKeys.self)
            version = values.lenient(Int.self, forKey: .version, default: 1)
            hosts = values.lenientDictionary(HostCacheEntry.self, forKey: .hosts)
        }
    }

    static var file: URL { Home.support.appendingPathComponent("host-cache.json") }

    private(set) var entries: [UUID: HostCacheEntry]
    let url: URL?
    private let store: SQLiteKeyValueStore?
    private var dirty: Set<UUID> = []
    private var removed: Set<UUID> = []
    private let now: () -> Date
    private let delay: Duration
    private var pending: Task<Void, Never>?

    /// `url` nil keeps the cache in memory (tests, previews, Debug runs that save nothing).
    init(url: URL? = HostCache.file, now: @escaping () -> Date = Date.init, delay: Duration = .milliseconds(500)) {
        self.url = url
        self.store = nil
        self.now = now
        self.delay = delay
        let saved = url.flatMap { MobileFiles.read(Document.self, from: $0, version: 1, keep: false)?.hosts } ?? [:]
        entries = Dictionary(saved.compactMap { key, entry in UUID(uuidString: key).map { ($0, entry) } },
                             uniquingKeysWith: { first, _ in first })
    }

    /// SQLite/WAL cache store (one row per host UUID, with one-time migration from legacy `host-cache.json`).
    init(store: SQLiteKeyValueStore, legacyURL: URL? = HostCache.file,
         now: @escaping () -> Date = Date.init, delay: Duration = .milliseconds(500)) {
        self.url = nil
        self.store = store
        self.now = now
        self.delay = delay
        let encoder = JSONEncoder()
        let decoder = JSONDecoder()
        if let legacyURL {
            _ = try? store.migrateLegacyFileIfNeeded(namespace: LocalStores.Namespace.hostCache, legacyURL: legacyURL) { raw in
                let document = try decoder.decode(Document.self, from: raw)
                var out: [String: Data] = [:]
                for (key, entry) in document.hosts {
                    out[key] = try encoder.encode(entry)
                }
                return out
            }
        }
        var loaded: [UUID: HostCacheEntry] = [:]
        if let rows = try? store.loadAll(namespace: LocalStores.Namespace.hostCache) {
            for (key, data) in rows {
                guard let id = UUID(uuidString: key),
                      let entry = try? decoder.decode(HostCacheEntry.self, from: data) else { continue }
                loaded[id] = entry
            }
        }
        entries = loaded
    }

    func entry(_ host: UUID) -> HostCacheEntry? { entries[host] }

    /// A connected session's live state (its host, multiplexers and tree).
    func record(_ session: HostSession) {
        guard session.link.isConnected else { return }
        if session.isPlain {
            // No helper on this connection: the kept spaces are not the host's any more; the rest stays for its labels.
            guard var entry = entries[session.id], entry.topology != nil else { return }
            entry.topology = nil
            write(entry, for: session.id)
            return
        }
        guard session.updated != nil else { return }
        var entry = entries[session.id] ?? HostCacheEntry(saved: now())
        entry.machine = session.machine
        entry.multiplexers = session.multiplexers
        entry.following = session.following
        // Only this connection's snapshot replaces the kept one; a live "no spaces" (no server) clears it.
        if session.topologyIsLive { entry.topology = session.topology }
        if let updated = session.updated { entry.heard = updated }
        write(entry, for: session.id)
    }

    /// When the host's helper last answered (`HostSession.updated`), kept for its label after a relaunch: written as
    /// the link changes (a drop, going to the background), not on every ping.
    func record(heard: Date?, host: UUID) {
        guard let heard, var entry = entries[host], entry.heard.map({ $0 < heard }) ?? true else { return }
        entry.heard = heard
        write(entry, for: host)
    }

    /// The last update a relaunch shows for `host`: when it last answered, else when its live data was last saved.
    func updated(_ host: UUID) -> Date? {
        guard let entry = entries[host] else { return nil }
        // An entry without multiplexers (a plain host's shell tabs alone) was never a helper's answer.
        return entry.heard ?? (entry.saved == .distantPast || entry.backends == nil ? nil : entry.saved)
    }

    /// A host's shell tabs (`ShellSessions.entries`), connected or not: a tab made or closed, a program's new title.
    /// A host without an entry gets one only for tabs.
    func record(shells: [ShellTabEntry], host: UUID) {
        guard var entry = entries[host] ?? (shells.isEmpty ? nil : HostCacheEntry(saved: now())), entry.shells != shells else { return }
        entry.shells = shells
        write(entry, for: host)
    }

    /// Agents' live rows for a connected host: `rows` by topology key; rows of nodes no longer in `present` go.
    func record(conversations rows: [String: ChatConversationSummary], present: Set<String>, host: UUID) {
        guard var entry = entries[host] else { return }
        var conversations = entry.conversations.filter { present.contains($0.key) }
        for (key, summary) in rows { conversations[key] = HostCacheEntry.Conversation(summary) }
        guard conversations != entry.conversations else { return }
        entry.conversations = conversations
        write(entry, for: host)
    }

    /// Replaces a host's entry (the background refresh's results).
    func replace(_ entry: HostCacheEntry, for host: UUID) { write(entry, for: host) }

    func remove(host: UUID) {
        guard entries.removeValue(forKey: host) != nil else { return }
        dirty.remove(host)
        removed.insert(host)
        schedule()
    }

    /// Remove all data: the entries and the file.
    func removeAll() {
        pending?.cancel()
        pending = nil
        entries = [:]
        dirty = []
        removed = []
        if let store { try? store.removeAll(namespace: LocalStores.Namespace.hostCache) }
        if let url { try? FileManager.default.removeItem(at: url) }
    }

    /// Writes now (the app is going to the background, or a background refresh ends).
    func flush() {
        pending?.cancel()
        pending = nil
        save()
    }

    private func write(_ entry: HostCacheEntry, for host: UUID) {
        var entry = entry
        if let previous = entries[host] {
            entry.saved = previous.saved
            guard entry != previous else { return }
        }
        entry.saved = now()
        entries[host] = entry
        dirty.insert(host)
        removed.remove(host)
        schedule()
    }

    private func schedule() {
        guard (url != nil || store != nil), pending == nil else { return }
        let delay = delay
        pending = Task { [weak self] in
            try? await Task.sleep(for: delay)
            guard let self, !Task.isCancelled else { return }
            self.pending = nil
            self.save()
        }
    }

    private func save() {
        if let store {
            let changed = dirty
            let gone = removed
            guard !changed.isEmpty || !gone.isEmpty else { return }
            let encoder = JSONEncoder()
            do {
                try store.database.inTransaction {
                    for id in gone {
                        try store.remove(namespace: LocalStores.Namespace.hostCache, key: id.uuidString)
                    }
                    for id in changed {
                        if let entry = entries[id], let data = try? encoder.encode(entry) {
                            try store.save(data, namespace: LocalStores.Namespace.hostCache, key: id.uuidString, updatedAt: entry.saved)
                        }
                    }
                }
                dirty.subtract(changed)
                removed.subtract(gone)
            } catch {
                // Keep dirty/removed sets intact so the next flush retries.
            }
            return
        }
        guard let url else { return }
        let hosts = Dictionary(uniqueKeysWithValues: entries.map { ($0.key.uuidString, $0.value) }) // unique-keys: a dictionary keyed by UUID, its uuidString
        try? MobileFiles.write(Document(hosts: hosts), to: url)
    }
}
