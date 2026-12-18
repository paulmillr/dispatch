import Foundation
#if canImport(SQLite3)
import SQLite3
#elseif canImport(CSQLite)
import CSQLite
#endif

/// Errors raised by `SQLiteDatabase`.
public enum SQLiteError: Error, Equatable, Sendable, LocalizedError {
    case openFailed(code: Int32, message: String)
    case prepareFailed(code: Int32, message: String, sql: String)
    case stepFailed(code: Int32, message: String)
    case busy(message: String)
    case corrupt(message: String)
    case unsupportedSchema(found: Int32, supported: Int32)
    case invalidPath(String)

    public var errorDescription: String? {
        switch self {
        case .openFailed(let code, let message): "SQLite open failed (\(code)): \(message)"
        case .prepareFailed(let code, let message, _): "SQLite prepare failed (\(code)): \(message)"
        case .stepFailed(let code, let message): "SQLite step failed (\(code)): \(message)"
        case .busy(let message): "SQLite busy: \(message)"
        case .corrupt(let message): "SQLite database corrupt: \(message)"
        case .unsupportedSchema(let found, let supported): "SQLite schema version \(found) is newer than supported \(supported)"
        case .invalidPath(let path): "Invalid SQLite path: \(path)"
        }
    }
}

/// Typed SQLite parameter / column value.
public enum SQLiteValue: Equatable, Sendable {
    case null
    case integer(Int64)
    case real(Double)
    case text(String)
    case blob(Data)

    public var int64: Int64? {
        if case .integer(let v) = self { return v }
        return nil
    }
    public var double: Double? {
        switch self {
        case .real(let v): return v
        case .integer(let v): return Double(v)
        default: return nil
        }
    }
    public var string: String? {
        if case .text(let v) = self { return v }
        return nil
    }
    public var data: Data? {
        if case .blob(let v) = self { return v }
        return nil
    }
}

/// A versioned schema migration applied inside an immediate transaction.
public struct SQLiteMigration: Sendable {
    public let toVersion: Int32
    public let statements: [String]

    public init(toVersion: Int32, statements: [String]) {
        self.toVersion = toVersion
        self.statements = statements
    }
}

/// Configuration for `SQLiteDatabase`.
public struct SQLiteConfiguration: Sendable {
    public let schemaVersion: Int32
    /// Disposable cache databases automatically delete and rebuild themselves on corruption or schema mismatch.
    /// Durable databases move unreadable files aside (preserving user data) and fail closed.
    public let disposable: Bool
    public let excludedFromBackup: Bool
    /// On iOS, `true` uses class B (`completeUnlessOpen`); `false` uses class C (`completeUntilFirstUserAuthentication`).
    public let unreadableWhileLocked: Bool
    public let busyTimeoutMs: Int32
    public let migrations: [SQLiteMigration]

    public init(schemaVersion: Int32, disposable: Bool, excludedFromBackup: Bool = true,
                unreadableWhileLocked: Bool = false, busyTimeoutMs: Int32 = 5_000,
                migrations: [SQLiteMigration]) {
        self.schemaVersion = schemaVersion
        self.disposable = disposable
        self.excludedFromBackup = excludedFromBackup
        self.unreadableWhileLocked = unreadableWhileLocked
        self.busyTimeoutMs = busyTimeoutMs
        self.migrations = migrations
    }
}

private let sqliteTransient = unsafeBitCast(-1, to: sqlite3_destructor_type.self)

/// Zero-dependency, thread-safe SQLite3/WAL wrapper built directly on system `libsqlite3`.
///
/// - File-backed databases use `WAL` mode, `synchronous = NORMAL`, `foreign_keys = ON`, `secure_delete = ON`,
///   owner-only `0600` permissions, and Apple backup-exclusion + file-protection attributes.
/// - Call `checkpointAndClose()` when entering the background on iOS to flush WAL and release file locks cleanly
///   (preventing `0xdead10cc` termination); the next read or write transparently reopens the connection.
/// - Call `wipe()` on Reset / Remove all data to close the handle and remove `.sqlite`, `-wal`, and `-shm`.
public final class SQLiteDatabase: @unchecked Sendable {
    public enum Location: Equatable, Sendable {
        case file(URL)
        case memory

        public var url: URL? {
            if case .file(let url) = self { return url }
            return nil
        }
    }

    public let location: Location
    public let configuration: SQLiteConfiguration
    private let lock = NSRecursiveLock()
    private var handle: OpaquePointer?
    private var transactionDepth = 0
    private var savepointCounter = 0
    private var hardenedSidecars = false

    public init(location: Location, configuration: SQLiteConfiguration) throws {
        self.location = location
        self.configuration = configuration
        try lock.withLock {
            try openLocked()
        }
    }

    public convenience init(url: URL, configuration: SQLiteConfiguration) throws {
        try self.init(location: .file(url), configuration: configuration)
    }

    deinit {
        lock.withLock {
            closeLocked(checkpoint: false)
        }
    }

    /// Whether the underlying SQLite handle is currently open.
    public var isOpen: Bool {
        lock.withLock { handle != nil }
    }

    /// Executes a statement with optional bound parameters.
    public func execute(_ sql: String, bindings: [SQLiteValue] = []) throws {
        try lock.withLock {
            let db = try ensureOpenLocked()
            try executeLocked(db, sql: sql, bindings: bindings)
            hardenSidecarsIfNeededLocked()
        }
    }

    /// Runs a query and returns all rows as arrays of `SQLiteValue`.
    public func query(_ sql: String, bindings: [SQLiteValue] = []) throws -> [[SQLiteValue]] {
        try lock.withLock {
            let db = try ensureOpenLocked()
            return try queryLocked(db, sql: sql, bindings: bindings)
        }
    }

    /// Runs `body` atomically inside an immediate transaction (or a nested savepoint if already in a transaction).
    @discardableResult
    public func inTransaction<T>(_ body: () throws -> T) throws -> T {
        try lock.withLock {
            let db = try ensureOpenLocked()
            return try inTransactionLocked(db, body)
        }
    }

    /// Flushes WAL (`PRAGMA wal_checkpoint(TRUNCATE)`) and closes the handle.
    /// Safe to call on iOS background transitions; the next operation reopens transparently.
    public func checkpointAndClose() {
        lock.withLock {
            closeLocked(checkpoint: true)
        }
    }

    /// Closes the handle and removes the database file along with its `-wal` and `-shm` sidecars.
    public func wipe(removingUnreadable: Bool = true) {
        lock.withLock {
            closeLocked(checkpoint: false)
            hardenedSidecars = false
            guard case .file(let url) = location else { return }
            Self.removeDatabaseFiles(at: url, removingUnreadable: removingUnreadable)
        }
    }

    /// Returns the paths of the main file and WAL/SHM sidecars for a file-backed database.
    public static func sidecarURLs(for url: URL) -> [URL] {
        [
            url,
            URL(fileURLWithPath: url.path + "-wal"),
            URL(fileURLWithPath: url.path + "-shm"),
        ]
    }

    // MARK: - Internal locked implementation

    private func ensureOpenLocked() throws -> OpaquePointer {
        if let handle { return handle }
        try openLocked()
        guard let handle else { throw SQLiteError.openFailed(code: SQLITE_CANTOPEN, message: "Database did not open") }
        return handle
    }

    private func openLocked() throws {
        if handle != nil { return }
        switch location {
        case .memory:
            try openAndInitializeLocked(path: ":memory:", fileURL: nil)
        case .file(let url):
            let directory = url.deletingLastPathComponent()
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            do {
                try openAndInitializeLocked(path: url.path, fileURL: url)
            } catch let error as SQLiteError where Self.isRecoverableFormatError(error) {
                closeLocked(checkpoint: false)
                if configuration.disposable {
                    Self.removeDatabaseFiles(at: url, removingUnreadable: false)
                    try openAndInitializeLocked(path: url.path, fileURL: url)
                } else {
                    Self.moveAsideDatabaseFiles(at: url)
                    throw error
                }
            }
        }
    }

    private static func isRecoverableFormatError(_ error: SQLiteError) -> Bool {
        switch error {
        case .corrupt, .unsupportedSchema: return true
        case .openFailed(let code, _), .prepareFailed(let code, _, _), .stepFailed(let code, _):
            return code == SQLITE_CORRUPT || code == SQLITE_NOTADB
        default: return false
        }
    }

    private func openAndInitializeLocked(path: String, fileURL: URL?) throws {
        var raw: OpaquePointer?
        let flags = SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_FULLMUTEX
        let rc = sqlite3_open_v2(path, &raw, flags, nil)
        guard rc == SQLITE_OK, let db = raw else {
            let message = raw.flatMap { sqlite3_errmsg($0).map(String.init(cString:)) } ?? "sqlite3_open_v2 failed"
            if let raw { sqlite3_close_v2(raw) }
            if rc == SQLITE_CORRUPT || rc == SQLITE_NOTADB { throw SQLiteError.corrupt(message: message) }
            throw SQLiteError.openFailed(code: rc, message: message)
        }
        handle = db
        sqlite3_busy_timeout(db, configuration.busyTimeoutMs)
        do {
            try executeLocked(db, sql: "PRAGMA foreign_keys = ON;", bindings: [])
            try executeLocked(db, sql: "PRAGMA secure_delete = ON;", bindings: [])
            try executeLocked(db, sql: "PRAGMA temp_store = MEMORY;", bindings: [])
            if fileURL != nil {
                _ = try queryLocked(db, sql: "PRAGMA journal_mode = WAL;", bindings: [])
                try executeLocked(db, sql: "PRAGMA synchronous = NORMAL;", bindings: [])
            }
            try migrateLocked(db)
            if let fileURL {
                Self.hardenFiles(at: fileURL, configuration: configuration)
            }
        } catch {
            closeLocked(checkpoint: false)
            throw error
        }
    }

    private func migrateLocked(_ db: OpaquePointer) throws {
        let rows = try queryLocked(db, sql: "PRAGMA user_version;", bindings: [])
        let current = Int32(rows.first?.first?.int64 ?? 0)
        if current > configuration.schemaVersion {
            throw SQLiteError.unsupportedSchema(found: current, supported: configuration.schemaVersion)
        }
        guard current < configuration.schemaVersion else { return }
        let pending = configuration.migrations
            .filter { $0.toVersion > current && $0.toVersion <= configuration.schemaVersion }
            .sorted { $0.toVersion < $1.toVersion }
        for migration in pending {
            try inTransactionLocked(db) {
                for statement in migration.statements {
                    try executeLocked(db, sql: statement, bindings: [])
                }
                try executeLocked(db, sql: "PRAGMA user_version = \(migration.toVersion);", bindings: [])
            }
        }
        if pending.last?.toVersion != configuration.schemaVersion {
            try executeLocked(db, sql: "PRAGMA user_version = \(configuration.schemaVersion);", bindings: [])
        }
    }

    private func inTransactionLocked<T>(_ db: OpaquePointer, _ body: () throws -> T) throws -> T {
        if transactionDepth == 0 {
            try executeLocked(db, sql: "BEGIN IMMEDIATE;", bindings: [])
            transactionDepth = 1
            do {
                let result = try body()
                try executeLocked(db, sql: "COMMIT;", bindings: [])
                transactionDepth = 0
                return result
            } catch {
                _ = try? executeLocked(db, sql: "ROLLBACK;", bindings: [])
                transactionDepth = 0
                throw error
            }
        } else {
            savepointCounter &+= 1
            let name = "sp_\(savepointCounter)"
            try executeLocked(db, sql: "SAVEPOINT \(name);", bindings: [])
            transactionDepth += 1
            do {
                let result = try body()
                try executeLocked(db, sql: "RELEASE SAVEPOINT \(name);", bindings: [])
                transactionDepth -= 1
                return result
            } catch {
                _ = try? executeLocked(db, sql: "ROLLBACK TO SAVEPOINT \(name);", bindings: [])
                _ = try? executeLocked(db, sql: "RELEASE SAVEPOINT \(name);", bindings: [])
                transactionDepth -= 1
                throw error
            }
        }
    }

    private func closeLocked(checkpoint: Bool) {
        guard let db = handle else { return }
        if checkpoint, case .file = location {
            _ = sqlite3_wal_checkpoint_v2(db, nil, SQLITE_CHECKPOINT_TRUNCATE, nil, nil)
        }
        sqlite3_close_v2(db)
        handle = nil
        transactionDepth = 0
        hardenedSidecars = false
    }

    private func hardenSidecarsIfNeededLocked() {
        guard !hardenedSidecars, case .file(let url) = location else { return }
        let wal = URL(fileURLWithPath: url.path + "-wal")
        if FileManager.default.fileExists(atPath: wal.path) {
            Self.hardenFiles(at: url, configuration: configuration)
            hardenedSidecars = true
        }
    }

    private func prepareLocked(_ db: OpaquePointer, sql: String, bindings: [SQLiteValue]) throws -> OpaquePointer {
        var stmt: OpaquePointer?
        let rc = sqlite3_prepare_v2(db, sql, -1, &stmt, nil)
        guard rc == SQLITE_OK, let stmt else {
            let message = Self.lastError(db)
            if rc == SQLITE_CORRUPT || rc == SQLITE_NOTADB { throw SQLiteError.corrupt(message: message) }
            if rc == SQLITE_BUSY || rc == SQLITE_LOCKED { throw SQLiteError.busy(message: message) }
            throw SQLiteError.prepareFailed(code: rc, message: message, sql: sql)
        }
        for (index, value) in bindings.enumerated() {
            let slot = Int32(index + 1)
            let bindRC: Int32
            switch value {
            case .null:
                bindRC = sqlite3_bind_null(stmt, slot)
            case .integer(let v):
                bindRC = sqlite3_bind_int64(stmt, slot, v)
            case .real(let v):
                bindRC = sqlite3_bind_double(stmt, slot, v)
            case .text(let v):
                bindRC = v.withCString { sqlite3_bind_text(stmt, slot, $0, -1, sqliteTransient) }
            case .blob(let data):
                if data.isEmpty {
                    bindRC = sqlite3_bind_blob(stmt, slot, "", 0, sqliteTransient)
                } else {
                    bindRC = data.withUnsafeBytes { raw in
                        sqlite3_bind_blob(stmt, slot, raw.baseAddress, Int32(raw.count), sqliteTransient)
                    }
                }
            }
            if bindRC != SQLITE_OK {
                sqlite3_finalize(stmt)
                throw SQLiteError.stepFailed(code: bindRC, message: Self.lastError(db))
            }
        }
        return stmt
    }

    private func executeLocked(_ db: OpaquePointer, sql: String, bindings: [SQLiteValue]) throws {
        let stmt = try prepareLocked(db, sql: sql, bindings: bindings)
        defer { sqlite3_finalize(stmt) }
        while true {
            let rc = sqlite3_step(stmt)
            if rc == SQLITE_DONE { return }
            if rc == SQLITE_ROW { continue }
            let message = Self.lastError(db)
            if rc == SQLITE_CORRUPT || rc == SQLITE_NOTADB { throw SQLiteError.corrupt(message: message) }
            if rc == SQLITE_BUSY || rc == SQLITE_LOCKED { throw SQLiteError.busy(message: message) }
            throw SQLiteError.stepFailed(code: rc, message: message)
        }
    }

    private func queryLocked(_ db: OpaquePointer, sql: String, bindings: [SQLiteValue]) throws -> [[SQLiteValue]] {
        let stmt = try prepareLocked(db, sql: sql, bindings: bindings)
        defer { sqlite3_finalize(stmt) }
        let columns = sqlite3_column_count(stmt)
        var rows: [[SQLiteValue]] = []
        while true {
            let rc = sqlite3_step(stmt)
            if rc == SQLITE_DONE { break }
            if rc != SQLITE_ROW {
                let message = Self.lastError(db)
                if rc == SQLITE_CORRUPT || rc == SQLITE_NOTADB { throw SQLiteError.corrupt(message: message) }
                if rc == SQLITE_BUSY || rc == SQLITE_LOCKED { throw SQLiteError.busy(message: message) }
                throw SQLiteError.stepFailed(code: rc, message: message)
            }
            var row: [SQLiteValue] = []
            row.reserveCapacity(Int(columns))
            for col in 0..<columns {
                switch sqlite3_column_type(stmt, col) {
                case SQLITE_NULL:
                    row.append(.null)
                case SQLITE_INTEGER:
                    row.append(.integer(sqlite3_column_int64(stmt, col)))
                case SQLITE_FLOAT:
                    row.append(.real(sqlite3_column_double(stmt, col)))
                case SQLITE_TEXT:
                    let text = sqlite3_column_text(stmt, col).map { String(cString: $0) } ?? ""
                    row.append(.text(text))
                case SQLITE_BLOB:
                    let count = Int(sqlite3_column_bytes(stmt, col))
                    if count == 0 {
                        row.append(.blob(Data()))
                    } else if let ptr = sqlite3_column_blob(stmt, col) {
                        row.append(.blob(Data(bytes: ptr, count: count)))
                    } else {
                        row.append(.blob(Data()))
                    }
                default:
                    row.append(.null)
                }
            }
            rows.append(row)
        }
        return rows
    }

    private static func lastError(_ db: OpaquePointer) -> String {
        sqlite3_errmsg(db).map(String.init(cString:)) ?? "Unknown SQLite error"
    }

    private static func hardenFiles(at url: URL, configuration: SQLiteConfiguration) {
        let manager = FileManager.default
        for sidecar in sidecarURLs(for: url) where manager.fileExists(atPath: sidecar.path) {
            try? manager.setAttributes([.posixPermissions: 0o600], ofItemAtPath: sidecar.path)
            #if os(iOS)
            let protection: FileProtectionType = configuration.unreadableWhileLocked
                ? .completeUnlessOpen
                : .completeUntilFirstUserAuthentication
            try? manager.setAttributes([.protectionKey: protection], ofItemAtPath: sidecar.path)
            #endif
            #if canImport(Darwin)
            if configuration.excludedFromBackup {
                var target = sidecar
                var values = URLResourceValues()
                values.isExcludedFromBackup = true
                try? target.setResourceValues(values)
            }
            #endif
        }
    }

    public static func removeDatabaseFiles(at url: URL, removingUnreadable: Bool) {
        let manager = FileManager.default
        let sidecars = sidecarURLs(for: url)
        for sidecar in sidecars {
            try? manager.removeItem(at: sidecar)
        }
        guard removingUnreadable else { return }
        let directory = url.deletingLastPathComponent()
        let prefixes = sidecars.map { $0.lastPathComponent + ".unreadable-" }
        for name in (try? manager.contentsOfDirectory(atPath: directory.path)) ?? []
            where prefixes.contains(where: { name.hasPrefix($0) }) {
            try? manager.removeItem(at: directory.appendingPathComponent(name))
        }
    }

    private static func moveAsideDatabaseFiles(at url: URL) {
        let manager = FileManager.default
        let stamp = "\(Int(Date().timeIntervalSince1970))-\(UUID().uuidString.prefix(8).lowercased())"
        for sidecar in sidecarURLs(for: url) where manager.fileExists(atPath: sidecar.path) {
            let aside = sidecar.deletingLastPathComponent()
                .appendingPathComponent(sidecar.lastPathComponent + ".unreadable-" + stamp)
            try? manager.moveItem(at: sidecar, to: aside)
        }
    }
}
