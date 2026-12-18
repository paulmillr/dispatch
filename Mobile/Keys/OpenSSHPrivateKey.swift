import DispatchCore
import DispatchWire
import Foundation

/// What a parser learned from a private key file.
struct ParsedOpenSSHKey: Equatable, Sendable {
    let info: Api.SshKeyInfo
    var algorithm: String { info.algorithm }
    var publicKeyBlob: Data { Data(info.publicKey) }
    var comment: String { info.comment }
    var encrypted: Bool { info.encrypted }
    var ed25519Seed: Data? { info.ed25519Seed.map(Data.init) }
    var passphraseVerified: Bool { info.passphraseVerified }
}

enum OpenSSHKeyError: Error, LocalizedError, Equatable {
    case notOpenSSH
    case malformed
    /// Encrypted: ask for the passphrase and parse again.
    case passphraseRequired
    case wrongPassphrase
    case unsupported(String)

    var errorDescription: String? {
        switch self {
        case .notOpenSSH: "This isn't an OpenSSH private key. Keys start with “-----BEGIN OPENSSH PRIVATE KEY-----”."
        case .malformed: "This key file is damaged."
        case .passphraseRequired: "This key is protected by a passphrase."
        case .wrongPassphrase: "The passphrase is incorrect."
        case .unsupported(let what): what
        }
    }
}

/// Import-key metadata through the shared helper; private parsing stays in helper/ssh.
protocol OpenSSHPrivateKeyParsing: Sendable {
    /// Throws `OpenSSHKeyError.passphraseRequired` for an encrypted file when `passphrase` is nil.
    func parse(_ file: Data, passphrase: String?) async throws -> ParsedOpenSSHKey
}

/// SSH metadata is computed by the same helper that authenticates the connection.
struct BuiltInOpenSSHKeyParser: OpenSSHPrivateKeyParsing {
    func parse(_ file: Data, passphrase: String?) async throws -> ParsedOpenSSHKey {
        do {
            let info = try await AppHelper.call(Api.Commands.SshKey.self, .init(source: .material(.init(key: .openssh(.init(file: Array(file), passphrase: passphrase))))))
            return ParsedOpenSSHKey(info: info)
        } catch let error as HelperFailure {
            switch error.code {
            case "passphrase_required": throw OpenSSHKeyError.passphraseRequired
            case "passphrase_incorrect": throw OpenSSHKeyError.wrongPassphrase
            case "not_openssh": throw OpenSSHKeyError.notOpenSSH
            case "unsupported_key": throw OpenSSHKeyError.unsupported(error.message)
            default: throw OpenSSHKeyError.malformed
            }
        }
    }
}
