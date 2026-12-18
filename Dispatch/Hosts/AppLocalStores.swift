import DispatchCore
import Foundation

/// Process-level access to the unified two-database SQLite/WAL stores (`durable.sqlite` and `cache.sqlite`)
/// inside `Home.support`. Both Mac and iOS apps share this entry point; tests can construct isolated
/// `LocalStores(directory:)` or `LocalStores.inMemory()` instances directly.
enum AppLocalStores {
    private final class Holder: @unchecked Sendable {
        let lock = NSLock()
        var directory: URL?
        var stores: LocalStores?
        var loadError: Error?
        var attempted = false
    }

    private static let holder = Holder()

    /// Lazily opens `durable.sqlite` and `cache.sqlite` under `Home.support`.
    /// Returns nil if opening `durable.sqlite` failed closed (for example, after moving a corrupt file aside).
    static var shared: LocalStores? {
        let support = Home.support
        return holder.lock.withLock {
            if !holder.attempted || holder.directory != support {
                holder.stores?.checkpointAndCloseSync()
                holder.stores = nil
                holder.loadError = nil
                holder.directory = support
                holder.attempted = true
                do {
                    holder.stores = try LocalStores(directory: support)
                } catch {
                    holder.loadError = error
                }
            }
            return holder.stores
        }
    }

    static var openError: Error? {
        holder.lock.withLock { holder.loadError }
    }

    /// Flushes WAL and closes open handles (iOS background transition, Mac termination).
    static func checkpointAndClose() {
        holder.lock.withLock {
            holder.stores?.checkpointAndCloseSync()
        }
    }

    /// Wipes both SQLite databases and their `-wal`/`-shm`/`.unreadable-*` sidecars (Reset / Remove all data).
    static func wipeAll() {
        let support = Home.support
        holder.lock.withLock {
            holder.stores?.wipeAll()
            holder.stores = nil
            holder.directory = nil
            holder.loadError = nil
            holder.attempted = false
        }
        // Also remove any files (including moved-aside `.unreadable-*` sidecars) if the databases were never opened.
        LocalStores.wipeFiles(in: support)
    }
}
