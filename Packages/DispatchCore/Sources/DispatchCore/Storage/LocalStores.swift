import Foundation

/// A namespaced key-value blob store backed by a `SQLiteDatabase` in WAL mode.
///
/// Supports synchronous indexed reads (for instant cold launch) and transactional batch/single writes,
/// plus timestamped LRU/TTL pruning for cache namespaces.
public final class SQLiteKeyValueStore: Sendable {
    public static let schemaVersion: Int32 = 1

    public static func configuration(disposable: Bool, unreadableWhileLocked: Bool = false) -> SQLiteConfiguration {
        SQLiteConfiguration(
            schemaVersion: schemaVersion,
            disposable: disposable,
            excludedFromBackup: true,
            unreadableWhileLocked: unreadableWhileLocked,
            migrations: [
                SQLiteMigration(toVersion: 1, statements: [
                    """
                    CREATE TABLE IF NOT EXISTS kv (
                        namespace TEXT NOT NULL,
                        key TEXT NOT NULL,
                        value BLOB NOT NULL,
                        updated_at REAL NOT NULL,
                        PRIMARY KEY (namespace, key)
                    );
                    """,
                    "CREATE INDEX IF NOT EXISTS idx_kv_ns_updated ON kv(namespace, updated_at);",
                ]),
            ]
        )
    }

    public let database: SQLiteDatabase

    public init(database: SQLiteDatabase) {
        self.database = database
    }

    public convenience init(url: URL, disposable: Bool, unreadableWhileLocked: Bool = false) throws {
        let db = try SQLiteDatabase(url: url, configuration: Self.configuration(disposable: disposable, unreadableWhileLocked: unreadableWhileLocked))
        self.init(database: db)
    }

    public static func inMemory(disposable: Bool) throws -> SQLiteKeyValueStore {
        let db = try SQLiteDatabase(location: .memory, configuration: configuration(disposable: disposable))
        return SQLiteKeyValueStore(database: db)
    }

    // MARK: - Synchronous CRUD

    public func load(namespace: String, key: String) throws -> Data? {
        let rows = try database.query(
            "SELECT value FROM kv WHERE namespace = ? AND key = ? LIMIT 1;",
            bindings: [.text(namespace), .text(key)]
        )
        return rows.first?.first?.data
    }

    public func loadAll(namespace: String) throws -> [String: Data] {
        let rows = try database.query(
            "SELECT key, value FROM kv WHERE namespace = ?;",
            bindings: [.text(namespace)]
        )
        var result: [String: Data] = [:]
        result.reserveCapacity(rows.count)
        for row in rows where row.count >= 2 {
            if let key = row[0].string, let data = row[1].data {
                result[key] = data
            }
        }
        return result
    }

    public func loadAllWithTimestamps(namespace: String) throws -> [(key: String, value: Data, updatedAt: Date)] {
        let rows = try database.query(
            "SELECT key, value, updated_at FROM kv WHERE namespace = ? ORDER BY updated_at DESC;",
            bindings: [.text(namespace)]
        )
        return rows.compactMap { row in
            guard row.count >= 3, let key = row[0].string, let data = row[1].data, let ts = row[2].double else { return nil }
            return (key, data, Date(timeIntervalSince1970: ts))
        }
    }

    public func count(namespace: String) throws -> Int {
        let rows = try database.query(
            "SELECT COUNT(*) FROM kv WHERE namespace = ?;",
            bindings: [.text(namespace)]
        )
        return Int(rows.first?.first?.int64 ?? 0)
    }

    public func save(_ data: Data, namespace: String, key: String, updatedAt: Date = Date()) throws {
        try database.execute(
            """
            INSERT INTO kv (namespace, key, value, updated_at)
            VALUES (?, ?, ?, ?)
            ON CONFLICT(namespace, key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at;
            """,
            bindings: [.text(namespace), .text(key), .blob(data), .real(updatedAt.timeIntervalSince1970)]
        )
    }

    public func saveBatch(_ entries: [String: Data], namespace: String, updatedAt: Date = Date()) throws {
        guard !entries.isEmpty else { return }
        let ts = updatedAt.timeIntervalSince1970
        try database.inTransaction {
            for (key, data) in entries {
                try database.execute(
                    """
                    INSERT INTO kv (namespace, key, value, updated_at)
                    VALUES (?, ?, ?, ?)
                    ON CONFLICT(namespace, key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at;
                    """,
                    bindings: [.text(namespace), .text(key), .blob(data), .real(ts)]
                )
            }
        }
    }

    /// Atomically replaces every key in `namespace` with `entries`.
    public func replaceAll(_ entries: [String: Data], namespace: String, updatedAt: Date = Date()) throws {
        let ts = updatedAt.timeIntervalSince1970
        try database.inTransaction {
            try database.execute("DELETE FROM kv WHERE namespace = ?;", bindings: [.text(namespace)])
            for (key, data) in entries {
                try database.execute(
                    "INSERT INTO kv (namespace, key, value, updated_at) VALUES (?, ?, ?, ?);",
                    bindings: [.text(namespace), .text(key), .blob(data), .real(ts)]
                )
            }
        }
    }

    public func remove(namespace: String, key: String) throws {
        try database.execute(
            "DELETE FROM kv WHERE namespace = ? AND key = ?;",
            bindings: [.text(namespace), .text(key)]
        )
    }

    public func removeAll(namespace: String) throws {
        try database.execute(
            "DELETE FROM kv WHERE namespace = ?;",
            bindings: [.text(namespace)]
        )
    }

    /// Removes entries in `namespace` whose `updated_at` is older than `cutoff`.
    public func prune(namespace: String, olderThan cutoff: Date) throws {
        try database.execute(
            "DELETE FROM kv WHERE namespace = ? AND updated_at < ?;",
            bindings: [.text(namespace), .real(cutoff.timeIntervalSince1970)]
        )
    }

    /// Keeps at most `limit` newest entries in `namespace`, deleting older ones.
    public func prune(namespace: String, keepingNewest limit: Int) throws {
        guard limit >= 0 else { return }
        try database.execute(
            """
            DELETE FROM kv WHERE namespace = ? AND key NOT IN (
                SELECT key FROM kv WHERE namespace = ? ORDER BY updated_at DESC LIMIT ?
            );
            """,
            bindings: [.text(namespace), .text(namespace), .integer(Int64(limit))]
        )
    }

    /// Evicts oldest entries in `namespace` until total blob bytes are at or below `maxBytes`.
    public func prune(namespace: String, maxBytes: Int) throws {
        guard maxBytes >= 0 else { return }
        try database.inTransaction {
            let rows = try database.query(
                "SELECT key, LENGTH(value) FROM kv WHERE namespace = ? ORDER BY updated_at DESC;",
                bindings: [.text(namespace)]
            )
            var running = 0
            var toDelete: [String] = []
            for row in rows where row.count >= 2 {
                guard let key = row[0].string, let size = row[1].int64 else { continue }
                if running + Int(size) <= maxBytes {
                    running += Int(size)
                } else {
                    toDelete.append(key)
                }
            }
            for key in toDelete {
                try database.execute(
                    "DELETE FROM kv WHERE namespace = ? AND key = ?;",
                    bindings: [.text(namespace), .text(key)]
                )
            }
        }
    }

    // MARK: - Codable convenience

    public func loadJSON<T: Decodable>(_ type: T.Type, namespace: String, key: String, decoder: JSONDecoder = JSONDecoder()) throws -> T? {
        guard let data = try load(namespace: namespace, key: key) else { return nil }
        return try decoder.decode(type, from: data)
    }

    public func saveJSON<T: Encodable>(_ value: T, namespace: String, key: String, updatedAt: Date = Date(), encoder: JSONEncoder = JSONEncoder()) throws {
        let data = try encoder.encode(value)
        try save(data, namespace: namespace, key: key, updatedAt: updatedAt)
    }

    /// One-time migration from a legacy single-file JSON store into `namespace`:
    /// runs only when `namespace` currently has zero rows and `legacyURL` exists.
    /// Removes the legacy file once the SQLite transaction commits.
    @discardableResult
    public func migrateLegacyFileIfNeeded(namespace: String, legacyURL: URL,
                                          extract: (Data) throws -> [String: Data]) throws -> Bool {
        guard try count(namespace: namespace) == 0,
              FileManager.default.fileExists(atPath: legacyURL.path) else { return false }
        let raw = try Data(contentsOf: legacyURL)
        let entries = try extract(raw)
        if !entries.isEmpty {
            try replaceAll(entries, namespace: namespace)
        }
        try? FileManager.default.removeItem(at: legacyURL)
        return true
    }

    public func checkpointAndClose() {
        database.checkpointAndClose()
    }

    public func wipe(removingUnreadable: Bool = true) {
        database.wipe(removingUnreadable: removingUnreadable)
    }
}

/// Serialized off-main-actor writer for `SQLiteKeyValueStore` so UI updates never block on disk commits.
public actor SQLiteStoreWriter {
    private let store: SQLiteKeyValueStore

    public init(store: SQLiteKeyValueStore) {
        self.store = store
    }

    public func save(_ data: Data, namespace: String, key: String, updatedAt: Date = Date()) throws {
        try store.save(data, namespace: namespace, key: key, updatedAt: updatedAt)
    }

    public func saveBatch(_ entries: [String: Data], namespace: String, updatedAt: Date = Date()) throws {
        try store.saveBatch(entries, namespace: namespace, updatedAt: updatedAt)
    }

    public func replaceAll(_ entries: [String: Data], namespace: String, updatedAt: Date = Date()) throws {
        try store.replaceAll(entries, namespace: namespace, updatedAt: updatedAt)
    }

    public func remove(namespace: String, key: String) throws {
        try store.remove(namespace: namespace, key: key)
    }

    public func removeAll(namespace: String) throws {
        try store.removeAll(namespace: namespace)
    }

    public func prune(namespace: String, olderThan cutoff: Date) throws {
        try store.prune(namespace: namespace, olderThan: cutoff)
    }

    public func prune(namespace: String, keepingNewest limit: Int) throws {
        try store.prune(namespace: namespace, keepingNewest: limit)
    }

    public func checkpointAndClose() {
        store.checkpointAndClose()
    }

    public func wipe(removingUnreadable: Bool = true) {
        store.wipe(removingUnreadable: removingUnreadable)
    }
}

/// Unified two-database local storage for both Mac and iOS:
///
/// - `durable` (`durable.sqlite`): user-owned state (drafts, outbox, hosts, grants, safety history). Fails closed
///   and moves unreadable files aside so user data is never silently overwritten.
/// - `cache` (`cache.sqlite`): disposable launch/offline cache (last-known topologies, model menus, tab activity,
///   saved chats, key logins). Automatically deletes and rebuilds on corruption or schema bump.
///
/// SSH private keys and secrets never live here — they stay in the Keychain.
public final class LocalStores: Sendable {
    public enum Namespace {
        public static let drafts = "drafts"
        public static let outbox = "outbox"
        public static let hostCache = "host_cache"
        public static let chatModels = "chat_models"
        public static let tabActivity = "tab_activity"
        public static let keyLogins = "key_logins"
        public static let savedChats = "saved_chats"
        public static let terminalHistory = "terminal_history"
    }

    public let durable: SQLiteKeyValueStore
    public let cache: SQLiteKeyValueStore
    public let durableWriter: SQLiteStoreWriter
    public let cacheWriter: SQLiteStoreWriter

    public init(directory: URL) throws {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let durable = try SQLiteKeyValueStore(url: directory.appendingPathComponent("durable.sqlite"), disposable: false)
        let cache = try SQLiteKeyValueStore(url: directory.appendingPathComponent("cache.sqlite"), disposable: true)
        self.durable = durable
        self.cache = cache
        self.durableWriter = SQLiteStoreWriter(store: durable)
        self.cacheWriter = SQLiteStoreWriter(store: cache)
    }

    public static func inMemory() throws -> LocalStores {
        let durable = try SQLiteKeyValueStore.inMemory(disposable: false)
        let cache = try SQLiteKeyValueStore.inMemory(disposable: true)
        return LocalStores(durable: durable, cache: cache)
    }

    private init(durable: SQLiteKeyValueStore, cache: SQLiteKeyValueStore) {
        self.durable = durable
        self.cache = cache
        self.durableWriter = SQLiteStoreWriter(store: durable)
        self.cacheWriter = SQLiteStoreWriter(store: cache)
    }

    /// Flushes WAL and closes both handles before iOS background suspension (prevents `0xdead10cc`).
    public func prepareForBackground() async {
        await durableWriter.checkpointAndClose()
        await cacheWriter.checkpointAndClose()
    }

    /// Synchronous variant for termination / quit hooks.
    public func checkpointAndCloseSync() {
        durable.checkpointAndClose()
        cache.checkpointAndClose()
    }

    /// Removes both databases and all `-wal`/`-shm`/`.unreadable-*` sidecars (Reset / Remove all data).
    public func wipeAll() {
        durable.wipe(removingUnreadable: true)
        cache.wipe(removingUnreadable: true)
    }

    /// Removes any SQLite database files, WAL/SHM sidecars, and moved-aside unreadable copies under `directory`,
    /// even when no `LocalStores` instance was opened during this process lifetime.
    public static func wipeFiles(in directory: URL) {
        for name in ["durable.sqlite", "cache.sqlite"] {
            SQLiteDatabase.removeDatabaseFiles(at: directory.appendingPathComponent(name), removingUnreadable: true)
        }
    }
}
