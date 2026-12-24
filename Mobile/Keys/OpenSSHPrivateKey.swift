import DispatchCore
import DispatchWire
import Foundation
import UniformTypeIdentifiers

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
    /// Past `KeyImport.limit`: no key is that long.
    case tooLarge
    case unsupported(String)

    var errorDescription: String? {
        switch self {
        case .notOpenSSH: "Choose an OpenSSH private key or an unencrypted PKCS#8 ML-DSA seed."
        case .malformed: "This key file is damaged."
        case .passphraseRequired: "This key is protected by a passphrase."
        case .wrongPassphrase: "The passphrase is incorrect."
        case .tooLarge: "This is too large to be a private key."
        case .unsupported(let what): what
        }
    }
}

/// A private key's bytes on their way in (Import key), never more than `limit` of them.
enum KeyImport {
    /// Key files are a few kilobytes; anything larger is not one.
    static let limit = 64 * 1024

    /// The file's bytes, read off the main actor and no further than the limit, however long the file is.
    static func read(_ url: URL) async throws -> Data {
        try await Task.detached(priority: .userInitiated) {
            let scoped = url.startAccessingSecurityScopedResource()
            defer { if scoped { url.stopAccessingSecurityScopedResource() } }
            let file = try FileHandle(forReadingFrom: url)
            defer { try? file.close() }
            var data = Data()
            while data.count <= limit, let more = try file.read(upToCount: limit + 1 - data.count), !more.isEmpty { data.append(more) }
            return try checked(data)
        }.value
    }

    /// The text of a paste (`PasteButton`'s item), in memory only: a file representation would write the key to disk.
    @MainActor static func read(_ item: NSItemProvider) async throws -> Data {
        let data: Data = try await withCheckedThrowingContinuation { continuation in
            _ = item.loadDataRepresentation(for: .utf8PlainText) { data, error in
                continuation.resume(with: data.map(Result.success) ?? .failure(error ?? OpenSSHKeyError.notOpenSSH))
            }
        }
        return try checked(data)
    }

    static func checked(_ data: Data) throws -> Data {
        guard data.count <= limit else { throw OpenSSHKeyError.tooLarge }
        return data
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
