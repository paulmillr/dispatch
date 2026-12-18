import DispatchCore
import Foundation
import XCTest

final class StorageTests: XCTestCase {
    private func makeTempDir() throws -> URL {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("dispatch-sqlite-test-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        addTeardownBlock { try? FileManager.default.removeItem(at: dir) }
        return dir
    }

    func testWALModePermissionsAndRoundTrip() throws {
        let dir = try makeTempDir()
        let stores = try LocalStores(directory: dir)

        let modeRows = try stores.durable.database.query("PRAGMA journal_mode;")
        XCTAssertEqual(modeRows.first?.first?.string?.lowercased(), "wal")

        let secRows = try stores.durable.database.query("PRAGMA secure_delete;")
        XCTAssertEqual(secRows.first?.first?.int64, 1)

        try stores.durable.save(Data("hello".utf8), namespace: LocalStores.Namespace.drafts, key: "k1")
        XCTAssertEqual(try stores.durable.load(namespace: LocalStores.Namespace.drafts, key: "k1"), Data("hello".utf8))

        let dbURL = dir.appendingPathComponent("durable.sqlite")
        let attrs = try FileManager.default.attributesOfItem(atPath: dbURL.path)
        XCTAssertEqual((attrs[.posixPermissions] as? NSNumber)?.intValue, 0o600)
    }

    func testCheckpointAndCloseReopensTransparently() async throws {
        let dir = try makeTempDir()
        let stores = try LocalStores(directory: dir)
        try await stores.durableWriter.save(Data("persisted".utf8), namespace: LocalStores.Namespace.outbox, key: "item-1")

        await stores.prepareForBackground()
        XCTAssertFalse(stores.durable.database.isOpen)
        XCTAssertFalse(stores.cache.database.isOpen)

        // Next read transparently reopens the database and returns the committed data.
        let loaded = try stores.durable.load(namespace: LocalStores.Namespace.outbox, key: "item-1")
        XCTAssertEqual(loaded, Data("persisted".utf8))
        XCTAssertTrue(stores.durable.database.isOpen)
    }

    func testWipeRemovesDatabaseAndWalShmSidecars() throws {
        let dir = try makeTempDir()
        let stores = try LocalStores(directory: dir)
        try stores.durable.save(Data("a".utf8), namespace: LocalStores.Namespace.drafts, key: "a")
        try stores.cache.save(Data("b".utf8), namespace: LocalStores.Namespace.hostCache, key: "b")

        stores.wipeAll()

        for base in ["durable.sqlite", "cache.sqlite"] {
            for suffix in ["", "-wal", "-shm"] {
                XCTAssertFalse(FileManager.default.fileExists(atPath: dir.appendingPathComponent(base + suffix).path))
            }
        }
    }

    func testDisposableCacheRebuildsOnCorruptionWhileDurableFailsClosedAndMovesAside() throws {
        let dir = try makeTempDir()
        let garbage = Data("not a valid sqlite database file at all!!!!".utf8)

        let cacheURL = dir.appendingPathComponent("cache.sqlite")
        try garbage.write(to: cacheURL)
        let cache = try SQLiteKeyValueStore(url: cacheURL, disposable: true)
        try cache.save(Data("ok".utf8), namespace: "ns", key: "k")
        XCTAssertEqual(try cache.load(namespace: "ns", key: "k"), Data("ok".utf8))

        let durableURL = dir.appendingPathComponent("durable.sqlite")
        try garbage.write(to: durableURL)
        XCTAssertThrowsError(try SQLiteKeyValueStore(url: durableURL, disposable: false))
        // Original corrupt durable file must be moved aside, never silently overwritten.
        let files = try FileManager.default.contentsOfDirectory(atPath: dir.path)
        XCTAssertTrue(files.contains { $0.hasPrefix("durable.sqlite.unreadable-") })
    }

    func testUnsupportedNewerSchemaFailsClosedOnDurableAndRebuildsOnCache() throws {
        let dir = try makeTempDir()
        let futureConfig = SQLiteConfiguration(schemaVersion: 99, disposable: false, migrations: [])

        let durableURL = dir.appendingPathComponent("durable.sqlite")
        let futureDurable = try SQLiteDatabase(url: durableURL, configuration: futureConfig)
        futureDurable.checkpointAndClose()
        XCTAssertThrowsError(try SQLiteKeyValueStore(url: durableURL, disposable: false)) { error in
            XCTAssertEqual(error as? SQLiteError, .unsupportedSchema(found: 99, supported: 1))
        }

        let cacheURL = dir.appendingPathComponent("cache.sqlite")
        let futureCache = try SQLiteDatabase(url: cacheURL, configuration: futureConfig)
        futureCache.checkpointAndClose()
        let rebuilt = try SQLiteKeyValueStore(url: cacheURL, disposable: true)
        try rebuilt.save(Data("fresh".utf8), namespace: "ns", key: "k")
        XCTAssertEqual(try rebuilt.load(namespace: "ns", key: "k"), Data("fresh".utf8))
    }

    func testPruningByAgeCountAndBytes() throws {
        let store = try SQLiteKeyValueStore.inMemory(disposable: true)
        let base = Date(timeIntervalSince1970: 1_700_000_000)
        for i in 0..<5 {
            try store.save(Data(repeating: UInt8(i), count: 100), namespace: "c", key: "k\(i)",
                           updatedAt: base.addingTimeInterval(Double(i * 100)))
        }

        try store.prune(namespace: "c", olderThan: base.addingTimeInterval(150))
        XCTAssertEqual(try store.count(namespace: "c"), 3) // k2, k3, k4

        try store.prune(namespace: "c", keepingNewest: 2)
        XCTAssertEqual(Set(try store.loadAll(namespace: "c").keys), ["k3", "k4"])

        try store.prune(namespace: "c", maxBytes: 150)
        XCTAssertEqual(Set(try store.loadAll(namespace: "c").keys), ["k4"])
    }

    func testLegacyJSONMigrationRunsOnceAndDeletesOldFile() throws {
        let dir = try makeTempDir()
        let legacyURL = dir.appendingPathComponent("legacy.json")
        try JSONEncoder().encode(["a": "one", "b": "two"]).write(to: legacyURL)

        let store = try SQLiteKeyValueStore(url: dir.appendingPathComponent("durable.sqlite"), disposable: false)
        let migrated = try store.migrateLegacyFileIfNeeded(namespace: "items", legacyURL: legacyURL) { raw in
            let dict = try JSONDecoder().decode([String: String].self, from: raw)
            return dict.mapValues { Data($0.utf8) }
        }
        XCTAssertTrue(migrated)
        XCTAssertFalse(FileManager.default.fileExists(atPath: legacyURL.path))
        XCTAssertEqual(try store.load(namespace: "items", key: "a"), Data("one".utf8))
        XCTAssertEqual(try store.load(namespace: "items", key: "b"), Data("two".utf8))

        // Second call is a no-op even if a legacy file reappears.
        try JSONEncoder().encode(["a": "stale"]).write(to: legacyURL)
        let second = try store.migrateLegacyFileIfNeeded(namespace: "items", legacyURL: legacyURL) { _ in [:] }
        XCTAssertFalse(second)
        XCTAssertEqual(try store.load(namespace: "items", key: "a"), Data("one".utf8))
    }

    func testConcurrentAsyncWritesThroughWriter() async throws {
        let dir = try makeTempDir()
        let stores = try LocalStores(directory: dir)

        try await withThrowingTaskGroup(of: Void.self) { group in
            for i in 0..<50 {
                group.addTask {
                    try await stores.cacheWriter.save(Data("val-\(i)".utf8), namespace: LocalStores.Namespace.tabActivity, key: "k-\(i)")
                }
            }
            try await group.waitForAll()
        }

        let all = try stores.cache.loadAll(namespace: LocalStores.Namespace.tabActivity)
        XCTAssertEqual(all.count, 50)
        XCTAssertEqual(all["k-49"], Data("val-49".utf8))
    }

    func testNestedTransactionsAndRollback() throws {
        let store = try SQLiteKeyValueStore.inMemory(disposable: false)
        struct Boom: Error {}
        try store.database.inTransaction {
            try store.save(Data("outer".utf8), namespace: "t", key: "outer")
            try? store.database.inTransaction {
                try store.save(Data("inner".utf8), namespace: "t", key: "inner")
                throw Boom()
            }
        }
        XCTAssertEqual(try store.load(namespace: "t", key: "outer"), Data("outer".utf8))
        XCTAssertNil(try store.load(namespace: "t", key: "inner"))
    }

    func testWipeFilesRemovesUnreadableSidecars() throws {
        let dir = try makeTempDir()
        let durable = dir.appendingPathComponent("durable.sqlite")
        let future = try SQLiteDatabase(url: durable, configuration: SQLiteConfiguration(schemaVersion: 99, disposable: false, migrations: []))
        try future.execute("CREATE TABLE probe (x INTEGER); INSERT INTO probe VALUES (1);")
        future.checkpointAndClose()
        XCTAssertThrowsError(try LocalStores(directory: dir))
        // Also simulate moved-aside -wal/-shm sidecars from an interrupted process.
        try Data("wal".utf8).write(to: dir.appendingPathComponent("durable.sqlite-wal.unreadable-123"))
        try Data("shm".utf8).write(to: dir.appendingPathComponent("durable.sqlite-shm.unreadable-123"))

        let moved = try FileManager.default.contentsOfDirectory(atPath: dir.path)
        XCTAssertTrue(moved.contains(where: { $0.hasPrefix("durable.sqlite.unreadable-") }), "moved=\(moved)")
        XCTAssertTrue(moved.contains("durable.sqlite-wal.unreadable-123"))
        XCTAssertTrue(moved.contains("durable.sqlite-shm.unreadable-123"))

        LocalStores.wipeFiles(in: dir)
        let remaining = try FileManager.default.contentsOfDirectory(atPath: dir.path)
        XCTAssertEqual(remaining, [])
    }
}
