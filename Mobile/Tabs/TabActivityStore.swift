import DispatchCore
import Foundation

/// The last activity known in each terminal, per host and topology key, kept lightly on the device: the changes the
/// phone saw, by pane key (times an older build kept from `terminals.activity`, by tmux window key, are no longer read).
/// A small JSON file in Application Support, written a moment after a change, holding at most `limit` keys per host and
/// nothing older than `age`. It orders the Tabs list by activity (M2a) and gives rows their time, also before the host
/// connects. Losing it costs only those times.
@MainActor
final class TabActivityStore {
    /// `tab-activity.json` held the times the phone noticed changes, also those found after a reconnect (any time
    /// before), so most rows showed the last launch: it is dropped, and only times something happened go in this one.
    static let shared: TabActivityStore = {
        try? FileManager.default.removeItem(at: Home.support.appendingPathComponent("tab-activity.json"))
        let legacy = Home.support.appendingPathComponent("tab-activity-2.json")
        if let cache = AppLocalStores.shared?.cache {
            return TabActivityStore(store: cache, legacyURL: legacy)
        }
        return TabActivityStore(url: legacy)
    }()

    private let url: URL?
    private let store: SQLiteKeyValueStore?
    private var dates: [UUID: [String: Date]] = [:]
    private var pending: Task<Void, Never>?
    let limit: Int
    let age: TimeInterval

    /// `url` nil keeps everything in memory (tests, previews).
    init(url: URL?, limit: Int = 400, age: TimeInterval = 60 * 24 * 3600) {
        self.url = url
        self.store = nil
        self.limit = limit
        self.age = age
        if let url, let data = try? Data(contentsOf: url) {
            let decoder = JSONDecoder()
            decoder.dateDecodingStrategy = .secondsSince1970
            dates = (try? decoder.decode([UUID: [String: Date]].self, from: data)) ?? [:]
        }
    }

    init(store: SQLiteKeyValueStore, legacyURL: URL? = nil, limit: Int = 400, age: TimeInterval = 60 * 24 * 3600) {
        self.url = nil
        self.store = store
        self.limit = limit
        self.age = age
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .secondsSince1970
        let encoder = JSONEncoder()
        encoder.dateEncodingStrategy = .secondsSince1970
        if let legacyURL {
            _ = try? store.migrateLegacyFileIfNeeded(namespace: LocalStores.Namespace.tabActivity, legacyURL: legacyURL) { raw in
                let decoded = try decoder.decode([UUID: [String: Date]].self, from: raw)
                var out: [String: Data] = [:]
                for (host, entries) in decoded {
                    out[host.uuidString] = try encoder.encode(entries)
                }
                return out
            }
        }
        if let rows = try? store.loadAll(namespace: LocalStores.Namespace.tabActivity) {
            for (hostKey, data) in rows {
                guard let host = UUID(uuidString: hostKey),
                      let entries = try? decoder.decode([String: Date].self, from: data) else { continue }
                dates[host] = entries
            }
        }
    }

    func date(host: UUID, key: String) -> Date? { dates[host]?[key] }

    func note(host: UUID, key: String, at date: Date) {
        if let current = dates[host]?[key], current >= date { return }
        dates[host, default: [:]][key] = date
        if let entries = dates[host], entries.count > limit {
            let kept = entries.sorted { $0.value > $1.value }.prefix(limit)
            dates[host] = Dictionary(uniqueKeysWithValues: kept.map { ($0.key, $0.value) }) // unique-keys: the entries of a dictionary
        }
        schedule()
    }

    /// Forget a host (removed from the phone).
    func forget(host: UUID) {
        guard dates.removeValue(forKey: host) != nil else { return }
        schedule()
    }

    /// Settings' Remove all data: drops all remembered activity times and cancels any pending write.
    func removeAll() {
        pending?.cancel()
        pending = nil
        dates = [:]
        if let store { try? store.removeAll(namespace: LocalStores.Namespace.tabActivity) }
        if let url { try? FileManager.default.removeItem(at: url) }
    }

    private func schedule() {
        guard (url != nil || store != nil), pending == nil else { return }
        pending = Task { [weak self] in
            try? await Task.sleep(for: .seconds(2))
            self?.save()
        }
    }

    /// Writes now (also when the app leaves the foreground).
    func save() {
        pending?.cancel()
        pending = nil
        let cutoff = Date().addingTimeInterval(-age)
        dates = dates.compactMapValues { entries in
            let kept = entries.filter { $0.value >= cutoff }
            return kept.isEmpty ? nil : kept
        }
        let encoder = JSONEncoder()
        encoder.dateEncodingStrategy = .secondsSince1970
        if let store {
            var batch: [String: Data] = [:]
            for (host, entries) in dates {
                if let data = try? encoder.encode(entries) { batch[host.uuidString] = data }
            }
            try? store.replaceAll(batch, namespace: LocalStores.Namespace.tabActivity)
            return
        }
        guard let url, let data = try? encoder.encode(dates) else { return }
        // Like every file of the app: owner-only, atomic, out of device backups (docs/security.md).
        try? PrivateFile.write(data, to: url, excludedFromBackup: true)
    }
}
