import DispatchWire
import Foundation

/// A key on this phone (M8a's Key file list). The private half is in the Keychain under `KeyStore`; this record is
/// what the list shows and what `keys.json` keeps.
struct KeyRecord: Identifiable, Equatable, Codable, Sendable {
    enum Kind: Equatable, Codable, Sendable {
        /// Made on the phone with CryptoKit; the seed is in the Keychain behind Face ID.
        case ed25519
        /// Made in the Secure Enclave and presented as `ecdsa-sha2-nistp256`; it never leaves the chip.
        case secureEnclaveP256
        /// An imported OpenSSH key file, by its algorithm ("ssh-ed25519", "ssh-rsa", ...).
        case imported(String)
    }

    let id: UUID
    var label: String
    let kind: Kind
    /// The `authorized_keys` line.
    let publicKey: String
    /// `SHA256:<base64 without padding>`, as `ssh-keygen -l` prints it.
    let fingerprint: String
    let created: Date
    /// The id its Keychain items are under once its file was imported again (`KeyStore.importKey`); nil: `id`.
    var stored: UUID?
    var secrets: UUID { stored ?? id }

    private struct Detail: Equatable, Codable, Sendable {
        let blob: Data
        let label: String
    }
    private var detail: Detail?

    init(id: UUID = UUID(), label: String, kind: Kind, info: Api.SshKeyInfo, created: Date = Date()) {
        self.id = id
        self.label = label
        self.kind = kind
        publicKey = info.publicLine
        fingerprint = info.fingerprint
        self.created = created
        detail = Detail(blob: Data(info.publicKey), label: info.typeLabel)
    }

    /// Older records keep their public line; resolve display metadata before presenting the key UI.
    func hydrated() async throws -> Self {
        guard detail == nil else { return self }
        let info = try await AppHelper.call(Api.Commands.SshKey.self, .init(source: .publicLine(.init(line: publicKey))))
        var record = self
        record.detail = Detail(blob: Data(info.publicKey), label: info.typeLabel)
        return record
    }

    static func == (a: Self, b: Self) -> Bool {
        a.id == b.id && a.label == b.label && a.kind == b.kind && a.publicKey == b.publicKey && a.fingerprint == b.fingerprint && a.created == b.created
    }

    var blob: Data? { detail?.blob }

    /// The helper's label once the record was hydrated; before that (a record 0.1.11 saved, one the helper could not
    /// read) its kind's, so no screen depends on hydration.
    var typeLabel: String { detail?.label ?? Self.typeLabel(kind) }

    static func typeLabel(_ kind: Kind) -> String {
        switch kind {
        case .ed25519: "ED25519"
        case .secureEnclaveP256: "ECDSA P-256"
        case .imported(let algorithm):
            switch algorithm {
            case "ssh-ed25519": "ED25519"
            case "ssh-rsa": "RSA"
            case "ssh-mldsa-65": "ML-DSA-65"
            case "ssh-mldsa-87": "ML-DSA-87"
            case "ssh-mldsa87-p384": "ML-DSA-87 + ECDSA P-384"
            case "ecdsa-sha2-nistp256": "ECDSA P-256"
            case "ecdsa-sha2-nistp384": "ECDSA P-384"
            case "ecdsa-sha2-nistp521": "ECDSA P-521"
            case "sk-ssh-ed25519@openssh.com": "ED25519-SK"
            case "sk-ecdsa-sha2-nistp256@openssh.com": "ECDSA-SK"
            default: algorithm.isEmpty ? "Key" : algorithm
            }
        }
    }

    var isSecureEnclave: Bool { kind == .secureEnclaveP256 }
}
