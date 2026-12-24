import Foundation

/// Keychain bytes in one allocation. Reads borrow the buffer under the same lock as explicit wipes.
final class SecretBytes: @unchecked Sendable, ContiguousBytes {
    private let storage: UnsafeMutableRawBufferPointer
    private let lock = NSLock()

    init(copying data: Data) {
        storage = .allocate(byteCount: data.count, alignment: 16)
        data.withUnsafeBytes { storage.copyMemory(from: $0) }
    }

    /// The pointer must not escape the callback.
    func withUnsafeBytes<R>(_ body: (UnsafeRawBufferPointer) throws -> R) rethrows -> R {
        try lock.withLock { try body(UnsafeRawBufferPointer(storage)) }
    }

    func wipe() {
        lock.withLock {
            guard let base = storage.baseAddress, storage.count > 0 else { return }
            _ = memset_s(base, storage.count, 0, storage.count)
        }
    }

    deinit {
        wipe()
        storage.deallocate()
    }
}
