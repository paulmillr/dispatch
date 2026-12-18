import CryptoKit
import DispatchWire
import Foundation
import Observation
import os

/// Stored material passed unchanged to the helper; the app never parses or signs it.
enum KeyMaterial: @unchecked Sendable {
    case ed25519(SecretBytes)
    case secureEnclaveP256(reference: SecretBytes, publicKey: String)
    /// An imported file the built-in parser could not read the private half of (RSA, ECDSA, encrypted files): the
    /// transport's parser loads it. Both are wiped when the material goes (`SecretBytes`). `publicKey`: its record's
    /// `authorized_keys` line (the file's public half).
    case openSSH(file: SecretBytes, passphrase: SecretBytes?, publicKey: String)
}

/// The keys and login secrets on this phone (plan 3.6). Key records are in `keys.json`; every secret is in the
/// Keychain (`SecretVault`), `AfterFirstUnlockThisDeviceOnly` and never synced: software private keys (ED25519 and
/// imported files), their passphrases, passwords and Secure Enclave handles, so connecting, reconnecting, a watch
/// request or background refresh can log in while the phone is locked. Older software keys retain
/// their original biometric controls. Secure Enclave keys authenticate at each signature.
@MainActor @Observable
final class KeyStore {
    private struct Document: Codable {
        var version = 1
        var keys: [KeyRecord]
    }

    private(set) var keys: [KeyRecord]
    /// The last save's failure, if it failed: the keys stay in memory (their secrets are in the Keychain already) and
    /// Spaces says so with a retry.
    private(set) var saveError: String?
    /// Keys made, imported or renamed since the last save that reached the disk.
    private(set) var unsaved: Set<UUID> = []
    var metadataError: String?
    @ObservationIgnored var pending: (@MainActor () async throws -> Void)?
    @ObservationIgnored private var hydration: Task<Void, Error>?
    @ObservationIgnored let url: URL?
    @ObservationIgnored let vault: any SecretVault
    /// New Secure Enclave signatures ask Face ID; software keys are stored without it.
    @ObservationIgnored let keyProtection: KeyProtection
    @ObservationIgnored let parser: any OpenSSHPrivateKeyParsing
    /// The simulator and some devices have none; New key then offers ED25519 only.
    @ObservationIgnored let secureEnclaveAvailable: Bool

    /// `keyProtection` is `.none` in tests: biometry can't be exercised on a simulator (docs/ios.md lists the
    /// device checks). The parser calls the same typed helper interface used for authentication.
    init(url: URL? = MobileFiles.keys, vault: any SecretVault = KeychainVault(), keyProtection: KeyProtection = .biometry,
         parser: any OpenSSHPrivateKeyParsing = BuiltInOpenSSHKeyParser(),
         secureEnclaveAvailable: Bool = SecureEnclave.isAvailable) {
        self.url = url
        self.vault = vault
        self.keyProtection = keyProtection
        self.parser = parser
        self.secureEnclaveAvailable = secureEnclaveAvailable
        keys = url.flatMap { MobileFiles.read(Document.self, from: $0, version: 1)?.keys } ?? []
    }

    func key(_ id: UUID) -> KeyRecord? { keys.first { $0.id == id } }

    /// A new ED25519 key; its seed goes to the Keychain after first unlock, so it signs without a prompt.
    @discardableResult
    func generateED25519(label: String) async throws -> KeyRecord {
        let key = try Curve25519.Signing.PrivateKey(rawRepresentation: System.seed())
        let info = try await AppHelper.call(Api.Commands.SshKey.self, .init(source: .material(.init(key: .ed25519(.init(seed: Array(key.rawRepresentation))))), comment: label))
        let record = KeyRecord(label: label, kind: .ed25519, info: info)
        try vault.set(key.rawRepresentation, for: Self.privateAccount(record.id), protection: .none)
        return add(record)
    }

    /// A new P-256 key in the Secure Enclave, used with Face ID; the Keychain keeps the enclave's handle to it.
    @discardableResult
    func generateSecureEnclaveP256(label: String) async throws -> KeyRecord {
        guard secureEnclaveAvailable else { throw OpenSSHKeyError.unsupported("This \(MobileDevice.name) has no Secure Enclave available.") }
        var error: Unmanaged<CFError>?
        var flags: SecAccessControlCreateFlags = [.privateKeyUsage]
        if keyProtection == .biometry { flags.insert(.biometryCurrentSet) }
        guard let control = SecAccessControlCreateWithFlags(nil, kSecAttrAccessibleWhenUnlockedThisDeviceOnly, flags, &error) else {
            throw error.map { $0.takeRetainedValue() as Error } ?? SecretVaultError.keychain(errSecParam)
        }
        let key = try SecureEnclave.P256.Signing.PrivateKey(accessControl: control)
        let info = try await AppHelper.call(Api.Commands.SshKey.self, .init(source: .p256Point(.init(point: Array(key.publicKey.x963Representation))), comment: label))
        let record = KeyRecord(label: label, kind: .secureEnclaveP256, info: info)
        // The handle is useless off this device's enclave, which enforces Face ID itself.
        try vault.set(key.dataRepresentation, for: Self.privateAccount(record.id), protection: .none)
        return add(record)
    }

    /// Imports an OpenSSH private key file. Throws `OpenSSHKeyError.passphraseRequired` for an encrypted file without
    /// `passphrase`; ask for it and call again. A key already here stays the same record (its hosts keep it); when it
    /// was imported as a file, this file and passphrase replace the stored ones, so a file rewritten as an error asked
    /// (`ssh-keygen -p`: other rounds, cipher or format) takes effect by importing it again. The helper parses
    /// it (off the main actor); cancelled meanwhile (Import key dismissed), nothing is stored.
    @discardableResult
    func importKey(_ file: Data, label: String?, passphrase: String? = nil) async throws -> KeyRecord {
        let parsed = try await parser.parse(file, passphrase: passphrase)
        // Abandoned while the helper parsed (Import key's sheet went away): nothing is stored.
        try Task.checkCancellation()
        if let existing = keys.first(where: { $0.fingerprint == parsed.info.fingerprint }) {
            guard case .imported = existing.kind else { return existing }
            // A file and passphrase that work replace the stored ones only with a passphrase the engine checked (the
            // helper refuses a wrong one, `passphrase_incorrect`): a mistyped re-import never overwrites a working key.
            guard !parsed.encrypted || parsed.passphraseVerified else { throw OpenSSHKeyError.wrongPassphrase }
            let account = Self.privateAccount(existing.id)
            let listing = try vault.listing()
            let protected = listing[account] == .whenUnlocked || listing[Self.movingPrefix + account] != nil
            try vault.set(file, for: account, protection: protected ? .biometry : .none)
            if parsed.encrypted, let passphrase {
                try vault.set(Data(passphrase.utf8), for: Self.passphraseAccount(existing.id), protection: .none)
            } else {
                try? vault.remove(Self.passphraseAccount(existing.id))
            }
            return existing
        }
        let label = [label, parsed.comment].compactMap { $0?.trimmingCharacters(in: .whitespacesAndNewlines) }
            .first { !$0.isEmpty } ?? Self.defaultLabel(parsed.algorithm)
        let info = try await AppHelper.call(Api.Commands.SshKey.self, .init(source: .publicBlob(.init(data: Array(parsed.publicKeyBlob))), comment: label))
        let record: KeyRecord
        if let seed = parsed.ed25519Seed {
            record = KeyRecord(label: label, kind: .ed25519, info: info)
            try vault.set(seed, for: Self.privateAccount(record.id), protection: .none)
        } else {
            record = KeyRecord(label: label, kind: .imported(parsed.algorithm), info: info)
            try vault.set(file, for: Self.privateAccount(record.id), protection: .none)
            if parsed.encrypted, let passphrase {
                try vault.set(Data(passphrase.utf8), for: Self.passphraseAccount(record.id), protection: .none)
            }
        }
        return add(record)
    }

    /// Existing sheet actions await metadata before presentation; no partial key rows or startup UI are added.
    func prepare(_ present: @escaping @MainActor () -> Void) {
        do {
            let admitted = try AppReplay.request()
            Task { @MainActor in
                defer { AppReplay.complete(admitted) }
                do { try await hydrate(); present() }
                catch { metadataError = error.localizedDescription }
            }
        } catch { metadataError = error.localizedDescription }
    }

    /// Resolve old stored public lines before presenting any key list; app launch and local persistence stay direct.
    func hydrate() async throws {
        if let hydration { return try await hydration.value }
        let admitted = try AppReplay.request()
        let task = Task { @MainActor in
            defer { AppReplay.complete(admitted) }
            try await pending?()
            pending = nil
            // Each record on its own: one the helper cannot read (0.1.11 could save an empty public line) keeps its
            // kind's label (`KeyRecord.typeLabel`) and blocks no other.
            for key in keys {
                guard var record = try? await key.hydrated() else { continue }
                // A key may have been removed or renamed while the helper answered.
                if let current = keys.firstIndex(where: { $0.id == key.id }) {
                    record.label = keys[current].label
                    keys[current] = record
                }
            }
        }
        hydration = task
        defer { hydration = nil }
        try await task.value
    }

    func rename(_ id: UUID, to label: String) {
        guard let index = keys.firstIndex(where: { $0.id == id }), !label.isEmpty, keys[index].label != label else { return }
        keys[index].label = label
        save(changed: [id])
    }

    /// Removes the key and its secrets. Hosts that used it ask for another key at their next connection.
    func delete(_ id: UUID) {
        try? vault.remove(Self.privateAccount(id))
        try? vault.remove(Self.passphraseAccount(id))
        // A copy left by a move out of Face ID that was cut short: it would bring the key back at the next move.
        try? vault.remove(Self.movingPrefix + Self.privateAccount(id))
        guard keys.contains(where: { $0.id == id }) else { return }
        keys.removeAll { $0.id == id }
        unsaved.remove(id)
        save()
    }

    /// Authenticate only the requested key. A background connection cannot prompt.
    func material(for id: UUID, interactive: Bool = true) async throws -> KeyMaterial? {
        guard let record = key(id) else { return nil }
        let vault = vault, label = record.label
        let reason = "Unlock the key “\(label)” to connect."
        let account = Self.privateAccount(id)
        let reader: any SecretVault
        if interactive, record.kind != .secureEnclaveP256 {
            try await recoverCopies()
            let protected = try await Task.detached { try vault.listing()[account] == .whenUnlocked }.value
            reader = protected ? try await vault.authenticated(reason: reason) : vault
        } else {
            reader = vault
        }
        return try await Task.detached {
            // The Keychain's buffer is copied into one the app wipes, and released here.
            guard let secret = try reader.secret(for: account, reason: reason, interactive: interactive)
                .map(SecretBytes.init(copying:)) else {
                return nil
            }
            switch record.kind {
            case .ed25519:
                return .ed25519(secret)
            case .secureEnclaveP256:
                // The handle reads unattended, but the enclave would ask Face ID at the first signature, where no
                // prompt can show: refuse now, as a key behind Face ID does.
                guard interactive else { throw SecretVaultError.interactionNotAllowed }
                return .secureEnclaveP256(reference: secret, publicKey: record.publicKey)
            case .imported:
                // The passphrase stays bytes (never a String) until the engine has parsed the file.
                let passphrase = try vault.secret(for: Self.passphraseAccount(id), reason: reason, interactive: interactive)
                    .map(SecretBytes.init(copying:))
                return .openSSH(file: secret, passphrase: passphrase, publicKey: record.publicKey)
            }
        }.value
    }

    func setPassword(_ password: String, for host: UUID) throws {
        try vault.set(Data(password.utf8), for: Self.passwordAccount(host), protection: .none)
    }

    func password(for host: UUID, interactive: Bool = true) async throws -> String? {
        let vault = vault
        return try await Task.detached {
            try vault.secret(for: Self.passwordAccount(host), reason: "Log in", interactive: interactive)
                .flatMap { String(data: $0, encoding: .utf8) }
        }.value
    }

    func removePassword(for host: UUID) { try? vault.remove(Self.passwordAccount(host)) }

    /// Moves the secrets older builds kept `WhenUnlockedThisDeviceOnly` without Face ID (passwords, passphrases, Secure
    /// Enclave handles, and keys where `keyProtection` is `.none`) to `KeyProtection.none`'s after-first-unlock class.
    /// Accounts are chosen by what this store wrote, never by reading an item's access control (which has no public
    /// reader): a key behind Face ID is never named, so never touched. Nothing records that it ran: listing the
    /// service's few items' attributes is cheap and a second run moves nothing. Nil without the Keychain (tests'
    /// `MemoryVault`) or when listing failed (the phone locked: the next launch tries again).
    @discardableResult
    func migrateSecrets() async -> KeychainVault.Migration? {
        guard let vault = vault as? KeychainVault else { return nil }
        let plain = Set(keys.filter { $0.kind == .secureEnclaveP256 || keyProtection == .none }.map { Self.privateAccount($0.id) })
        return await Task.detached(priority: .utility) {
            do {
                let migration = try vault.migrate { account in
                    account.hasPrefix(Self.passwordPrefix) || account.hasPrefix(Self.passphrasePrefix) || plain.contains(account)
                }
                if migration != KeychainVault.Migration() {
                    Self.log.notice("Keychain: \(migration.moved) moved to after first unlock, \(migration.failed) failed")
                }
                return migration
            } catch {
                Self.log.error("Keychain: listing for the move to after first unlock failed: \(error.localizedDescription)")
                return nil
            }
        }.value
    }

    /// Older versions could leave a temporary copy while changing protection. Recover a missing
    /// original behind Face ID before deleting its copy. Never rewrite a surviving original.
    @ObservationIgnored private var recovery: Task<Void, Error>?

    private func recoverCopies() async throws {
        if let recovery { return try await recovery.value }
        let vault = vault
        let software = Set(keys.filter { !$0.isSecureEnclave }.map { Self.privateAccount($0.id) })
        let task = Task.detached {
            let listing = try vault.listing()
            for account in listing.keys where account.hasPrefix(Self.movingPrefix) {
                let original = String(account.dropFirst(Self.movingPrefix.count))
                if software.contains(original), listing[original] == nil {
                    guard let copy = try vault.secret(for: account, reason: "", interactive: false) else { continue }
                    try vault.set(copy, for: original, protection: .biometry)
                }
                try vault.remove(account)
            }
        }
        recovery = task
        do { try await task.value }
        catch { recovery = nil; throw error }
    }

    private nonisolated static let log = Logger(subsystem: "yachts.dispatch.mobile", category: "Keys")
    /// Temporary account prefix used by older builds.
    nonisolated static let movingPrefix = "moving:"
    private nonisolated static let passwordPrefix = "password:"
    private nonisolated static let passphrasePrefix = "passphrase:"

    nonisolated static func privateAccount(_ id: UUID) -> String { "key:" + id.uuidString }
    nonisolated static func passphraseAccount(_ id: UUID) -> String { passphrasePrefix + id.uuidString }
    nonisolated static func passwordAccount(_ host: UUID) -> String { passwordPrefix + host.uuidString }

    nonisolated static func defaultLabel(_ algorithm: String) -> String {
        switch algorithm {
        case "ssh-ed25519": "id_ed25519"
        case "ssh-rsa": "id_rsa"
        case "ssh-mldsa-65": "id_mldsa65"
        case "ssh-mldsa-87": "id_mldsa87"
        case "ssh-mldsa87-p384": "id_mldsa87_p384"
        case let other where other.hasPrefix("ecdsa-"): "id_ecdsa"
        default: "key"
        }
    }

    private func add(_ record: KeyRecord) -> KeyRecord {
        keys.append(record)
        save(changed: [record.id])
        added?(record)
        return record
    }

    /// Called with every key made or imported (Debug test runs authorize new keys on a fixture host with it).
    @ObservationIgnored var added: ((KeyRecord) -> Void)?

    /// Writes the list again after a failed save (the notice's Retry).
    func retrySave() { save() }

    private func save(changed: Set<UUID> = []) {
        guard let url else { return }
        do {
            try MobileFiles.write(Document(keys: keys), to: url)
            if saveError != nil { saveError = nil }
            if !unsaved.isEmpty { unsaved = [] }
        } catch {
            saveError = error.localizedDescription
            unsaved.formUnion(changed)
        }
    }
}
