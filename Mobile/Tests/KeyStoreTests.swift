import CryptoKit
import DispatchWire
import XCTest
@testable import DispatchMobile

/// Key encodings against OpenSSH's own output: the vectors below were made with `ssh-keygen` (OpenSSH 10) and its
/// `ssh-keygen -l` fingerprints, plus RFC 8032's first Ed25519 test vector.
@MainActor
final class KeyStoreTests: RecordedCase {
    private func thrown<T>(_ operation: @MainActor () async throws -> T) async -> Error? {
        do { _ = try await operation(); return nil }
        catch { return error }
    }

    static let ed25519File = """
    -----BEGIN OPENSSH PRIVATE KEY-----
    b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW
    QyNTUxOQAAACAj+Gf1IL3tFrgavF5xeU+nqdBgNYbTsASg2hBXL+UqHwAAAJhu0vrYbtL6
    2AAAAAtzc2gtZWQyNTUxOQAAACAj+Gf1IL3tFrgavF5xeU+nqdBgNYbTsASg2hBXL+UqHw
    AAAEBo03pLWHLr7Q0NakzhHyJt5ZtxIkmC3GfCPHwrtco+uiP4Z/Ugve0WuBq8XnF5T6ep
    0GA1htOwBKDaEFcv5SofAAAAD3ZlY3RvckBkaXNwYXRjaAECAwQFBg==
    -----END OPENSSH PRIVATE KEY-----
    """
    static let ed25519Public = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAICP4Z/Ugve0WuBq8XnF5T6ep0GA1htOwBKDaEFcv5Sof vector@dispatch"
    static let ed25519Fingerprint = "SHA256:Fiiqmo23qQblDYq0AXfrYrqyjfHSB5vxJVpKj/stiYc"

    /// Passphrase "secret", aes256-ctr with bcrypt.
    static let encryptedFile = """
    -----BEGIN OPENSSH PRIVATE KEY-----
    b3BlbnNzaC1rZXktdjEAAAAACmFlczI1Ni1jdHIAAAAGYmNyeXB0AAAAGAAAABB+NVZ6P5
    +4v1UxWacpUTlSAAAAGAAAAAEAAAAzAAAAC3NzaC1lZDI1NTE5AAAAIJKT1Y1vehTH5xWg
    gf8pR3L7Lv0wxybgWLDOw0o60M/cAAAAkNR2N6AnR1tWkN2EOFgHshEXRtGHGleWCiqgcT
    PzP7u/VQG9hpq9lWCEfbKOrcYcQMWRbWnt1osOC1ILp9Fz8EcZMvBy8wDRPvDWIqyd3AzU
    SvQ2epGvKZrUNcHf9qZ48Sz36xdQLTCmhTo8Ikp922/ZphbB6WQ0TS7fyy5HqKN9QeF9zM
    qws3YZ+OefY/vGsQ==
    -----END OPENSSH PRIVATE KEY-----
    """
    static let encryptedFingerprint = "SHA256:L36MZZrFRHqSAdAeDc0OgIy00UonFSkBHu6+YiV8JA8"

    static let ecdsaFile = """
    -----BEGIN OPENSSH PRIVATE KEY-----
    b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAaAAAABNlY2RzYS
    1zaGEyLW5pc3RwMjU2AAAACG5pc3RwMjU2AAAAQQRrWxS7vE3owJb6QFz3kuUF+FBkB77k
    QPgZK6XSM6ut96nz0xiSxs6RqR50U2WCHE0t9WN2x+WJHnyTf8Ice9OuAAAAoC4tCg0uLQ
    oNAAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBGtbFLu8TejAlvpA
    XPeS5QX4UGQHvuRA+BkrpdIzq633qfPTGJLGzpGpHnRTZYIcTS31Y3bH5YkefJN/whx706
    4AAAAhAJkHxyI/cUv8mOVK8D/cjuG2horY0l/TGeWbtYnoWpe4AAAABHAyNTYBAgM=
    -----END OPENSSH PRIVATE KEY-----
    """
    static let ecdsaFingerprint = "SHA256:qnWiqCp0vAWwJMWPcR2oBXswozb+OQRwZCDUAw3Hk2A"

    static let rsaPublic = "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABgQDLSQwXoi1c3Ro9y3nHT0uJeocx/3XzLdO4BAGK/TGI1xhcUg9RdYoDr1j74mkJbP4Rue4FQ4T7eN1XY03W2hEvn9+aXprmuVofbiXcgr4/Dt9snD+1SI15jliAs1sWWomr3kUf+mFU+X0Q7v4/eIxBINkOCmrURvMMaa+8EBNY8duFz7mnMBV+JS6KQh5+fbOrPr/R+s8M9VzfD/8CyhcRO2q//OB25yGR4yPeTOwqG89tsLVTvlNmGTdZYBw9AlqeecyA/A5/McqZtSYiyrG8JCyfvt9abLNYvFpoM4qmo+TDmCBP89PIxl+8TIqujv18pkjYIXijbt63/tOPLKxDmub+R/lFAOctBBJqk+h7erSJ1mYzG06YP4RfzUGbylQMoQxHX4o5OMuH85cd4R9anHMsr5mfTf3xRVS2CdLH+WVXGk6ZRI1o1XMHlQlGF/URTSvzi9FCuZSiwo83bXVjmib3Uv4gYi4pIr58YjOYfpSqUpDjN8Ea6SxFp9SKbCE= rsa"
    static let rsaFingerprint = "SHA256:+dBD/IitJqniva8qv6VtwU11GIYsTZJgIFsPF6LOOIo"

    static let p256Public = "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBCgIZmoThJemKLs+SRh00p48kOju0R22mx21rxmrTMFSGtDn4/Gz3iKeRngRwDSKwJS3kzUsAzcaP2ccPPK2t+Q= p256"
    static let p256Fingerprint = "SHA256:RqjWAH3Y3E86PO87vHF3JAzt3VVuP6QphVDYJsjRSWE"

    private func hex(_ text: String) -> Data {
        Data(stride(from: 0, to: text.count, by: 2).map {
            UInt8(text[text.index(text.startIndex, offsetBy: $0)..<text.index(text.startIndex, offsetBy: $0 + 2)], radix: 16)!
        })
    }

    private func store(_ vault: MemoryVault = MemoryVault()) -> KeyStore {
        KeyStore(url: nil, vault: vault, keyProtection: .none, secureEnclaveAvailable: false)
    }

    func testFingerprintsMatchSSHKeygen() async throws {
        for (line, fingerprint, type) in [(Self.ed25519Public, Self.ed25519Fingerprint, "ED25519"),
                                          (Self.rsaPublic, Self.rsaFingerprint, "RSA 3072"),
                                          (Self.p256Public, Self.p256Fingerprint, "ECDSA P-256")] {
            let info = try await AppHelper.call(Api.Commands.SshKey.self, .init(source: .publicLine(.init(line: line))))
            XCTAssertEqual(info.fingerprint, fingerprint)
            XCTAssertFalse(info.fingerprint.hasSuffix("="), "OpenSSH drops the base64 padding")
            XCTAssertEqual(info.typeLabel, type)
        }
        let invalid = try? await AppHelper.call(Api.Commands.SshKey.self,
                                                .init(source: .publicLine(.init(line: "ssh-rsa " + Self.ed25519Public.split(separator: " ")[1]))))
        XCTAssertNil(invalid, "The named algorithm must be the blob's")
    }

    /// RFC 8032 7.1 test 1: the seed derives the public key, and the blob is OpenSSH's `ssh-ed25519` form.
    func testEd25519EncodingFromTheRFCVector() async throws {
        let key = try Curve25519.Signing.PrivateKey(rawRepresentation: hex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60"))
        XCTAssertEqual(key.publicKey.rawRepresentation, hex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"))
        let info = try await AppHelper.call(Api.Commands.SshKey.self,
                                           .init(source: .material(.init(key: .ed25519(.init(seed: Array(key.rawRepresentation))))), comment: "phone"))
        let blob = Data(info.publicKey)
        XCTAssertEqual(blob, hex("0000000b7373682d65643235353139" + "00000020" + "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"))
        let line = info.publicLine
        XCTAssertEqual(line, "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAINdamAGCsQq31Uv+08lkBzoO4XLz2qYjJa8CGmj3B1Ea phone")
    }

    /// The P-256 blob a Secure Enclave key is presented with: re-encoding OpenSSH's key gives OpenSSH's bytes.
    func testP256EncodingMatchesOpenSSH() async throws {
        let parsed = try await AppHelper.call(Api.Commands.SshKey.self, .init(source: .publicLine(.init(line: Self.p256Public))))
        let blob = Data(parsed.publicKey)
        let point = blob.suffix(65)
        let key = try P256.Signing.PublicKey(x963Representation: point)
        let info = try await AppHelper.call(Api.Commands.SshKey.self, .init(source: .p256Point(.init(point: Array(key.x963Representation)))))
        XCTAssertEqual(Data(info.publicKey), blob)
    }

    func testCompositeOpenSSHImportKeepsBothPublicKeys() async throws {
        let seed = Data(repeating: 7, count: 32)
        let scalar = Data(repeating: 5, count: 48)
        let ml = try MLDSA87.PrivateKey(seedRepresentation: seed, publicKey: nil)
        let ec = try P384.Signing.PrivateKey(rawRepresentation: scalar)
        let name = SSHKeyEncoding.string("ssh-mldsa87-p384")
        let blob = name + SSHKeyEncoding.string(ml.publicKey.rawRepresentation + SSHKeyEncoding.string(ec.publicKey.x963Representation))
        let secret = seed + SSHKeyEncoding.string(scalar)
        var section = Data(repeating: 3, count: 8) + blob + SSHKeyEncoding.string(secret) + SSHKeyEncoding.string("example")
        var pad: UInt8 = 1
        while !section.count.isMultiple(of: 8) { section.append(pad); pad += 1 }
        var body = Data("openssh-key-v1\0".utf8) + SSHKeyEncoding.string("none") + SSHKeyEncoding.string("none")
        body += SSHKeyEncoding.string("") + Data([0, 0, 0, 1]) + SSHKeyEncoding.string(blob) + SSHKeyEncoding.string(section)
        let file = Data("-----BEGIN OPENSSH PRIVATE KEY-----\n\(body.base64EncodedString())\n-----END OPENSSH PRIVATE KEY-----\n".utf8)
        let keys = store()
        let record = try await keys.importKey(file, label: nil)
        XCTAssertEqual(record.kind, .imported("ssh-mldsa87-p384"))
        XCTAssertEqual(record.blob, blob)
        XCTAssertEqual(record.fingerprint, SSHKeyEncoding.fingerprint(blob))
        let hydrated = try await record.hydrated()
        XCTAssertEqual(hydrated.blob, blob)
    }

    func testEncryptedCompositeImportKeepsThePrivateCommentOutOfPublicMetadata() async throws {
        // Throwaway ssh-keygen -t mldsa87-p384 -a 2 -C protected@example.invalid -N example
        let file = try Data(contentsOf: System.checkout.appendingPathComponent("test/fixtures/ssh-composite-encrypted.txt"))
        let keys = store()
        let missing = await thrown { try await keys.importKey(file, label: nil) }
        XCTAssertEqual(missing as? OpenSSHKeyError, .passphraseRequired)
        let record = try await keys.importKey(file, label: nil, passphrase: "example")
        XCTAssertEqual(record.fingerprint, "SHA256:eo5ZG6vfoSiJuXG/neLyUq0fNqlntZvpA9D188E5UoU")
        XCTAssertEqual(record.label, "id_mldsa87_p384")
        XCTAssertFalse(record.publicKey.contains("protected@example.invalid"))
        let wrong = await thrown { try await keys.importKey(file, label: nil, passphrase: "wrong") }
        XCTAssertEqual(wrong as? OpenSSHKeyError, .wrongPassphrase)
        guard case .openSSH(_, let password, _)? = try await keys.material(for: record.id) else { return XCTFail() }
        XCTAssertEqual(password?.withUnsafeBytes { Data($0) }, Data("example".utf8))
    }

    func testMLDSASeedImportAndPublicKeyInspection() async throws {
        for (oid, algorithm) in [("12", "ssh-mldsa-65"), ("13", "ssh-mldsa-87")] {
            // RFC 9881 PKCS#8 seed, a different throwaway key under each parameter set.
            let der = hex("3034020100300b06096086480165030403" + oid + "04228020" + String(repeating: "0c", count: 32))
            let file = Data("-----BEGIN PRIVATE KEY-----\n\(der.base64EncodedString())\n-----END PRIVATE KEY-----\n".utf8)
            let keys = store()
            let withBOM = Data([0xef, 0xbb, 0xbf]) + file
            let record = try await keys.importKey(file, label: "Example")
            let reimported = try await keys.importKey(withBOM, label: nil)
            XCTAssertEqual(record, reimported)
            XCTAssertEqual(record.kind, .imported(algorithm))
            XCTAssertEqual(record.typeLabel, KeyRecord.typeLabel(record.kind))
            let info = try await AppHelper.call(Api.Commands.SshKey.self, .init(source: .publicLine(.init(line: record.publicKey))))
            XCTAssertEqual(info.fingerprint, record.fingerprint)
            XCTAssertEqual(info.fingerprint, SSHKeyEncoding.fingerprint(Data(info.publicKey)))
        }
    }

    func testBuiltInParserReadsAnUnencryptedEd25519File() async throws {
        let parsed = try await BuiltInOpenSSHKeyParser().parse(Data(Self.ed25519File.utf8), passphrase: nil)
        XCTAssertEqual(parsed.algorithm, "ssh-ed25519")
        XCTAssertEqual(parsed.comment, "vector@dispatch")
        XCTAssertEqual(SSHKeyEncoding.fingerprint(parsed.publicKeyBlob), Self.ed25519Fingerprint)
        let seed = try XCTUnwrap(parsed.ed25519Seed)
        let key = try Curve25519.Signing.PrivateKey(rawRepresentation: seed)
        XCTAssertEqual(SSHKeyEncoding.ed25519Blob(key.publicKey), parsed.publicKeyBlob)
        // Pasted text with CRLF and indentation reads the same.
        let pasted = "  " + Self.ed25519File.replacingOccurrences(of: "\n", with: "\r\n  ") + "\r\n"
        let reread = try await BuiltInOpenSSHKeyParser().parse(Data(pasted.utf8), passphrase: nil)
        XCTAssertEqual(reread, parsed)
    }

    func testEmbeddedNULInPassphraseReachesTheKeyParser() async {
        let parser = BuiltInOpenSSHKeyParser()
        // Removing the NUL would turn this into the fixture's correct passphrase.
        let error = await thrown { try await parser.parse(Data(Self.encryptedFile.utf8), passphrase: "sec\0ret") }
        XCTAssertEqual(error as? OpenSSHKeyError, .wrongPassphrase)
    }

    func testBuiltInParserAsksForAPassphraseAndReadsOtherKeysPublicHalf() async throws {
        let parser = BuiltInOpenSSHKeyParser()
        let missing = await thrown { try await parser.parse(Data(Self.encryptedFile.utf8), passphrase: nil) }
        XCTAssertEqual(missing as? OpenSSHKeyError, .passphraseRequired)
        let encrypted = try await parser.parse(Data(Self.encryptedFile.utf8), passphrase: "secret")
        XCTAssertTrue(encrypted.encrypted)
        // The app's engine checks the passphrase at import, as 0.1.11 did; a wrong one is refused there.
        XCTAssertTrue(encrypted.passphraseVerified)
        let wrong = await thrown { try await parser.parse(Data(Self.encryptedFile.utf8), passphrase: "secert") }
        XCTAssertEqual(wrong as? OpenSSHKeyError, .wrongPassphrase)
        XCTAssertNil(encrypted.ed25519Seed)
        XCTAssertEqual(SSHKeyEncoding.fingerprint(encrypted.publicKeyBlob), Self.encryptedFingerprint)

        let ecdsa = try await parser.parse(Data(Self.ecdsaFile.utf8), passphrase: nil)
        XCTAssertEqual(ecdsa.algorithm, "ecdsa-sha2-nistp256")
        XCTAssertNil(ecdsa.ed25519Seed)
        XCTAssertEqual(SSHKeyEncoding.fingerprint(ecdsa.publicKeyBlob), Self.ecdsaFingerprint)
    }

    func testBuiltInParserRefusesOtherFiles() async {
        let parser = BuiltInOpenSSHKeyParser()
        let publicOnly = await thrown { try await parser.parse(Data(Self.ed25519Public.utf8), passphrase: nil) }
        XCTAssertEqual(publicOnly as? OpenSSHKeyError, .notOpenSSH)
        // Format-specific recovery advice for unsupported files.
        for pem in ["-----BEGIN RSA PRIVATE KEY-----\nAAAA\n-----END RSA PRIVATE KEY-----",
                    "-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----"] {
            let refused = await thrown { try await parser.parse(Data(pem.utf8), passphrase: nil) }
            XCTAssertEqual((refused as? OpenSSHKeyError)?.errorDescription,
                           "Import an OpenSSH private key or an unencrypted PKCS#8 ML-DSA-65 or ML-DSA-87 seed. For older SSH keys, run “ssh-keygen -p -f <file>” to save in OpenSSH format.")
        }
        let ppk = "\u{FEFF}PuTTY-User-Key-File-3: ssh-ed25519\nEncryption: none\nComment: sam@ppk.example\n"
        let putty = await thrown { try await parser.parse(Data(ppk.utf8), passphrase: nil) }
        XCTAssertEqual((putty as? OpenSSHKeyError)?.errorDescription,
                       "PuTTY key files (.ppk) can’t be imported: in PuTTYgen, choose Conversions › Export OpenSSH key and import that file.")
        var damaged = Self.ed25519File
        damaged.replace("AAAAD3ZlY3Rvck", with: "AAAAD3ZlY3RvcL")
        let failure = await thrown { try await parser.parse(Data(damaged.utf8), passphrase: nil) }
        XCTAssertNotNil(failure)
    }

    func testGeneratedEd25519KeyKeepsItsSeedInTheVault() async throws {
        let vault = MemoryVault()
        let keys = store(vault)
        let record = try await keys.generateED25519(label: "iphone")
        XCTAssertEqual(record.kind, .ed25519)
        XCTAssertTrue(record.publicKey.hasPrefix("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI"))
        XCTAssertTrue(record.publicKey.hasSuffix(" iphone"))
        XCTAssertEqual(record.fingerprint, SSHKeyEncoding.fingerprint(try XCTUnwrap(record.blob)))
        XCTAssertEqual(record.typeLabel, "ED25519")
        XCTAssertEqual(vault.protection(of: KeyStore.privateAccount(record.id)), KeyProtection.none)
        guard case .ed25519(let seed)? = try await keys.material(for: record.id) else { return XCTFail("No key") }
        let key = try Curve25519.Signing.PrivateKey(rawRepresentation: seed)
        XCTAssertEqual(SSHKeyEncoding.ed25519Blob(key.publicKey), record.blob)
        let signature = try key.signature(for: Data("challenge".utf8))
        XCTAssertTrue(key.publicKey.isValidSignature(signature, for: Data("challenge".utf8)))

        keys.delete(record.id)
        XCTAssertTrue(keys.keys.isEmpty)
        XCTAssertTrue(vault.accounts.isEmpty)
    }

    /// Software keys are stored after first unlock, never behind Face ID, whatever the store's protection (which is the
    /// Secure Enclave's alone).
    func testPrivateKeysUseTheInjectedProtection() async throws {
        let vault = MemoryVault()
        let keys = KeyStore(url: nil, vault: vault, keyProtection: .biometry, secureEnclaveAvailable: false)
        let record = try await keys.generateED25519(label: "phone")
        XCTAssertEqual(vault.protection(of: KeyStore.privateAccount(record.id)), KeyProtection.none)
        try keys.setPassword("hunter2", for: UUID())
        XCTAssertEqual(vault.accounts.filter { $0.hasPrefix("password:") }.compactMap(vault.protection), [KeyProtection.none],
                       "Passwords are not behind Face ID")
        let unavailable = await thrown { try await keys.generateSecureEnclaveP256(label: "se") }
        XCTAssertNotNil(unavailable, "No enclave: no enclave key")
    }

    func testImportKeepsEd25519SeedsAndOtherFilesWithTheirPassphrase() async throws {
        let vault = MemoryVault()
        let keys = store(vault)
        let ed25519 = try await keys.importKey(Data(Self.ed25519File.utf8), label: nil)
        XCTAssertEqual(ed25519.label, "vector@dispatch")
        XCTAssertEqual(ed25519.kind, .ed25519)
        XCTAssertEqual(ed25519.fingerprint, Self.ed25519Fingerprint)
        XCTAssertEqual(ed25519.publicKey, Self.ed25519Public)
        let duplicate = try await keys.importKey(Data(Self.ed25519File.utf8), label: "again")
        XCTAssertEqual(duplicate, ed25519, "The same key twice is one key")

        let missing = await thrown { try await keys.importKey(Data(Self.encryptedFile.utf8), label: "work") }
        XCTAssertEqual(missing as? OpenSSHKeyError, .passphraseRequired)
        let encrypted = try await keys.importKey(Data(Self.encryptedFile.utf8), label: "work", passphrase: "secret")
        XCTAssertEqual(encrypted.kind, .imported("ssh-ed25519"))
        XCTAssertEqual(encrypted.fingerprint, Self.encryptedFingerprint)
        guard case .openSSH(let file, let passphrase, _)? = try await keys.material(for: encrypted.id) else { return XCTFail() }
        XCTAssertEqual(file.withUnsafeBytes { Data($0) }, Data(Self.encryptedFile.utf8))
        XCTAssertEqual(passphrase?.withUnsafeBytes { Data($0) }, Data("secret".utf8), "bytes, never a String")
        // The driver wipes both once the engine has parsed the key.
        file.wipe()
        passphrase?.wipe()
        XCTAssertTrue(file.withUnsafeBytes { Data($0) }.allSatisfy { $0 == 0 })
        XCTAssertEqual(file.withUnsafeBytes { Data($0) }.count, Self.encryptedFile.utf8.count)
        XCTAssertEqual(passphrase?.withUnsafeBytes { Data($0) }, Data(count: 6))

        let ecdsa = try await keys.importKey(Data(Self.ecdsaFile.utf8), label: "")
        XCTAssertEqual(ecdsa.label, "id_ecdsa")
        XCTAssertEqual(ecdsa.typeLabel, "ECDSA P-256")
        XCTAssertEqual(keys.keys.map(\.id), [ed25519.id, encrypted.id, ecdsa.id])
    }

    /// Importing a key already here keeps its record (its hosts keep it); a key imported as a file takes the new file and
    /// passphrase, so a file rewritten as an error asked (`ssh-keygen -p`) works once imported again.
    func testImportingAKeyAgainReplacesItsFile() async throws {
        let vault = MemoryVault()
        let keys = store(vault)
        let encrypted = try await keys.importKey(Data(Self.encryptedFile.utf8), label: "work", passphrase: "secret")
        vault.protect(KeyStore.privateAccount(encrypted.id), .biometry)
        let rewritten = "  " + Self.encryptedFile + "\n"  // as a rewrite with other rounds would be: another file, the same key
        let again = try await keys.importKey(Data(rewritten.utf8), label: "other", passphrase: "secret")
        XCTAssertEqual(again, encrypted)
        XCTAssertEqual(vault.protection(of: KeyStore.privateAccount(again.secrets)), .biometry)
        XCTAssertEqual(keys.keys.map(\.label), ["work"])
        guard case .openSSH(let file, let passphrase, _)? = try await keys.material(for: encrypted.id) else { return XCTFail() }
        XCTAssertEqual(file.withUnsafeBytes { Data($0) }, Data(rewritten.utf8))
        XCTAssertEqual(passphrase?.withUnsafeBytes { Data($0) }, Data("secret".utf8))
        // A mistyped passphrase never replaces the working file and passphrase.
        let mistyped = await thrown { try await keys.importKey(Data(Self.encryptedFile.utf8), label: nil, passphrase: "secert") }
        XCTAssertEqual(mistyped as? OpenSSHKeyError, .wrongPassphrase)
        guard case .openSSH(let kept, let keptPassphrase, _)? = try await keys.material(for: encrypted.id) else { return XCTFail() }
        XCTAssertEqual(kept.withUnsafeBytes { Data($0) }, Data(rewritten.utf8))
        XCTAssertEqual(keptPassphrase?.withUnsafeBytes { Data($0) }, Data("secret".utf8))
        let plain = try await keys.importKey(Data(Self.ecdsaFile.utf8), label: "laptop")
        try vault.set(Data("old".utf8), for: KeyStore.passphraseAccount(plain.id), protection: .none)
        let plainAgain = try await keys.importKey(Data(Self.ecdsaFile.utf8), label: nil)
        XCTAssertEqual(plainAgain, plain)
        XCTAssertNil(try vault.secret(for: KeyStore.passphraseAccount(plain.id), reason: ""), "a plain file has no passphrase")
    }

    /// A parser held until `open()` (upstream 0.1.10 KeyStoreTests.GatedParser, on our async parsing seam): it notes
    /// whether its parse started on the main thread, then answers `result`.
    final class GatedParser: OpenSSHPrivateKeyParsing, @unchecked Sendable {
        let result: Result<ParsedOpenSSHKey, OpenSSHKeyError>
        private let lock = NSLock()
        private var startedOnMain: Bool?
        private var opened = false
        private var waiting: [CheckedContinuation<Void, Never>] = []

        init(_ result: Result<ParsedOpenSSHKey, OpenSSHKeyError>) { self.result = result }

        /// nil until the parse started; then whether it ran on the main thread.
        var started: Bool? { lock.withLock { startedOnMain } }

        func open() {
            let resumed = lock.withLock { () -> [CheckedContinuation<Void, Never>] in
                opened = true
                defer { waiting = [] }
                return waiting
            }
            resumed.forEach { $0.resume() }
        }

        func parse(_ file: Data, passphrase: String?) async throws -> ParsedOpenSSHKey {
            // Thread.isMainThread is unavailable in an async context; this is the same question.
            let onMain = pthread_main_np() != 0
            await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
                let now = lock.withLock { () -> Bool in
                    startedOnMain = onMain
                    if opened { return true }
                    waiting.append(continuation)
                    return false
                }
                if now { continuation.resume() }
            }
            return try result.get()
        }
    }

    /// What the helper's parser reports for the encrypted file (passphrase "secret").
    private func encryptedParsed() async throws -> ParsedOpenSSHKey {
        try await BuiltInOpenSSHKeyParser().parse(Data(Self.encryptedFile.utf8), passphrase: "secret")
    }

    /// The parse (bcrypt rounds for an encrypted file) runs off the main thread, and nothing is stored before it ends
    /// (upstream 0.1.10 fadb9ce; ours imports through `importKey`, the helper's parser behind it).
    func testImportDoesNotBlockTheMainActor() async throws {
        let vault = MemoryVault()
        let parser = GatedParser(.success(try await encryptedParsed()))
        let keys = KeyStore(url: nil, vault: vault, keyProtection: .none, parser: parser, secureEnclaveAvailable: false)
        let file = Data(Self.encryptedFile.utf8)
        let importing = Task { try await keys.importKey(file, label: "work", passphrase: "secret") }
        try await TestSupport.eventually(diagnostic: "the parse never started") { parser.started != nil }
        XCTAssertEqual(parser.started, false, "the parse ran on the main thread")
        for _ in 0..<20 { await Task.yield() }
        XCTAssertTrue(keys.keys.isEmpty, "stored before the parse ended")
        parser.open()
        let record = try await importing.value
        XCTAssertEqual(record.kind, .imported("ssh-ed25519"))
        XCTAssertEqual(record.fingerprint, Self.encryptedFingerprint)
        XCTAssertEqual(keys.keys, [record])
        XCTAssertEqual(try vault.secret(for: KeyStore.privateAccount(record.id), reason: ""), file)
        XCTAssertEqual(try vault.secret(for: KeyStore.passphraseAccount(record.id), reason: ""), Data("secret".utf8))
    }

    /// Import key dismissed while the file is parsed: the import ends cancelled and stores nothing (upstream 0.1.10
    /// fadb9ce).
    func testAnImportAbandonedWhileParsingStoresNothing() async throws {
        let vault = MemoryVault()
        let parser = GatedParser(.success(try await encryptedParsed()))
        let keys = KeyStore(url: nil, vault: vault, keyProtection: .none, parser: parser, secureEnclaveAvailable: false)
        let importing = Task { try await keys.importKey(Data(Self.encryptedFile.utf8), label: nil, passphrase: "secret") }
        try await TestSupport.eventually(diagnostic: "the parse never started") { parser.started != nil }
        importing.cancel()
        parser.open()
        do {
            _ = try await importing.value
            XCTFail("an abandoned import stored its key")
        } catch {
            XCTAssertTrue(error is CancellationError, "\(error)")
        }
        XCTAssertTrue(keys.keys.isEmpty)
        XCTAssertEqual(vault.accounts, [])
    }

    /// The parser's errors reach the caller as they are, with their text, and what an import stores is the same as
    /// before (upstream 0.1.10 fadb9ce).
    func testImportOffMainKeepsErrorsAndTheStoredResult() async throws {
        for expected in [OpenSSHKeyError.wrongPassphrase, .unsupported("RSA keys under 2048 bits aren't supported.")] {
            let parser = GatedParser(.failure(expected))
            parser.open()
            let keys = KeyStore(url: nil, vault: MemoryVault(), keyProtection: .none, parser: parser, secureEnclaveAvailable: false)
            do {
                _ = try await keys.importKey(Data("fictional".utf8), label: nil, passphrase: "fictional")
                XCTFail("imported")
            } catch {
                XCTAssertEqual(error as? OpenSSHKeyError, expected)
                XCTAssertEqual(error.localizedDescription, expected.errorDescription)
            }
        }
        let vault = MemoryVault()
        let keys = store(vault)
        let missing = await thrown { try await keys.importKey(Data(Self.encryptedFile.utf8), label: "work") }
        XCTAssertEqual(missing as? OpenSSHKeyError, .passphraseRequired)
        let encrypted = try await keys.importKey(Data(Self.encryptedFile.utf8), label: "work", passphrase: "secret")
        XCTAssertEqual(encrypted.kind, .imported("ssh-ed25519"))
        XCTAssertEqual(encrypted.fingerprint, Self.encryptedFingerprint)
        vault.protect(KeyStore.privateAccount(encrypted.id), .biometry)
        let rewritten = "  " + Self.encryptedFile + "\n"
        let again = try await keys.importKey(Data(rewritten.utf8), label: "other", passphrase: "secret")
        XCTAssertEqual(again, encrypted)
        XCTAssertEqual(vault.protection(of: KeyStore.privateAccount(again.secrets)), .biometry)
        XCTAssertEqual(try vault.secret(for: KeyStore.privateAccount(again.secrets), reason: ""), Data(rewritten.utf8))
        XCTAssertEqual(try vault.secret(for: KeyStore.passphraseAccount(again.secrets), reason: ""), Data("secret".utf8))
        let ed25519 = try await keys.importKey(Data(Self.ed25519File.utf8), label: nil)
        XCTAssertEqual(ed25519.kind, .ed25519)
        XCTAssertEqual(ed25519.label, "vector@dispatch")
        XCTAssertEqual(keys.keys.map(\.id), [encrypted.id, ed25519.id])
    }

    func testSecretBytesOwnOneBufferAndWipeIt() {
        for size in [0, 6, 32, 256] {
            let source = Data(repeating: 0x2a, count: size)
            let secret = SecretBytes(copying: source)
            let address = secret.withUnsafeBytes { bytes in
                XCTAssertEqual(Data(bytes), source)
                return UInt(bitPattern: bytes.baseAddress)
            }
            secret.wipe()
            secret.withUnsafeBytes { bytes in
                XCTAssertEqual(UInt(bitPattern: bytes.baseAddress), address)
                XCTAssertEqual(Data(bytes), Data(count: size))
            }
            XCTAssertEqual(source, Data(repeating: 0x2a, count: size))
        }
    }

    func testKeyRecordsRoundTrip() async throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent("KeyStoreTests-" + UUID().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let url = directory.appendingPathComponent("keys.json")
        let vault = MemoryVault()
        let keys = KeyStore(url: url, vault: vault, keyProtection: .none, secureEnclaveAvailable: false)
        try await keys.generateED25519(label: "one")
        try await keys.importKey(Data(Self.ecdsaFile.utf8), label: "two")
        keys.rename(keys.keys[0].id, to: "uno")
        XCTAssertEqual(KeyStore(url: url, vault: vault, keyProtection: .none, secureEnclaveAvailable: false).keys, keys.keys)
        let text = try String(contentsOf: url, encoding: .utf8)
        XCTAssertFalse(text.contains("PRIVATE"), "Key records never hold private keys")
    }

    /// Records 0.1.11 saved have no metadata; one the helper cannot read (0.1.11 could save an empty public
    /// line) neither traps a key screen nor keeps the others from hydrating.
    func testRecordsFromAnOlderVersionShowWithoutHydrationAndOneUnreadableBlocksNone() async throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent("KeyStoreTests-" + UUID().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let url = directory.appendingPathComponent("keys.json")
        let vault = MemoryVault()
        let saved = KeyStore(url: url, vault: vault, keyProtection: .none, secureEnclaveAvailable: false)
        try await saved.importKey(Data(Self.ecdsaFile.utf8), label: "readable")
        try await saved.generateED25519(label: "unreadable")
        // As 0.1.11 wrote them: no metadata, and the second with an empty public line.
        var document = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        var keys = try XCTUnwrap(document["keys"] as? [[String: Any]])
        for index in keys.indices { keys[index].removeValue(forKey: "detail") }
        keys[1]["publicKey"] = ""
        document["keys"] = keys
        try JSONSerialization.data(withJSONObject: document).write(to: url)

        let loaded = KeyStore(url: url, vault: vault, keyProtection: .none, secureEnclaveAvailable: false)
        XCTAssertEqual(loaded.keys.map(\.typeLabel), ["ECDSA P-256", "ED25519"], "an unhydrated record's label")
        try await loaded.hydrate()
        XCTAssertNotNil(loaded.keys[0].blob, "a readable record hydrates beside an unreadable one")
        XCTAssertNil(loaded.keys[1].blob)
        XCTAssertEqual(loaded.keys.map(\.typeLabel), ["ECDSA P-256", "ED25519"])
    }

    /// The real Keychain on the simulator, without biometry: set, read, replace, remove.
    func testKeychainVaultRoundTrip() throws {
        let vault = KeychainVault(service: "yachts.dispatch.mobile.tests." + UUID().uuidString)
        defer { AppReplay.retire { try? vault.remove("password:test") } }
        XCTAssertNil(try vault.secret(for: "password:test", reason: "test"))
        try vault.set(Data("one".utf8), for: "password:test", protection: .none)
        try vault.set(Data("two".utf8), for: "password:test", protection: .none)
        XCTAssertEqual(try vault.secret(for: "password:test", reason: "test"), Data("two".utf8))
        try vault.remove("password:test")
        XCTAssertNil(try vault.secret(for: "password:test", reason: "test"))
    }

    /// Where the simulator offers a Secure Enclave, its key is presented as `ecdsa-sha2-nistp256` and signs; never
    /// unattended (its handle reads after first unlock, but the enclave would ask Face ID).
    func testSecureEnclaveKeyWhenAvailable() async throws {
        try XCTSkipUnless(SecureEnclave.isAvailable, "No Secure Enclave on this simulator")
        let keys = KeyStore(url: nil, vault: MemoryVault(), keyProtection: .none)
        let record = try await keys.generateSecureEnclaveP256(label: "enclave")
        XCTAssertEqual(record.typeLabel, "ECDSA P-256")
        XCTAssertTrue(record.publicKey.hasPrefix("ecdsa-sha2-nistp256 "))
        guard case .secureEnclaveP256(let reference, _)? = try await keys.material(for: record.id) else { return XCTFail() }
        let key = try SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: reference.withUnsafeBytes { Data($0) })
        XCTAssertEqual(SSHKeyEncoding.p256Blob(key.publicKey), record.blob)
        do {
            _ = try await keys.material(for: record.id, interactive: false)
            XCTFail("an enclave key is never used unattended")
        } catch {
            XCTAssertEqual(error as? SecretVaultError, .interactionNotAllowed)
        }
    }

    // MARK: Keychain classes

    private static func service() -> String { "yachts.dispatch.mobile.tests." + UUID().uuidString }

    /// The item's `kSecAttrAccessible`, read from its attributes.
    private static func accessible(_ service: String, _ account: String) -> String? {
        let query: [String: Any] = [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service,
                                    kSecAttrAccount as String: account, kSecReturnAttributes as String: true,
                                    kSecMatchLimit as String: kSecMatchLimitOne]
        var result: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &result) == errSecSuccess else { return nil }
        return (result as? [String: Any])?[kSecAttrAccessible as String] as? String
    }

    /// An item as builds before after-first-unlock stored every secret without Face ID.
    private static func addWhenUnlocked(_ service: String, _ account: String) -> OSStatus {
        let control = SecAccessControlCreateWithFlags(nil, kSecAttrAccessibleWhenUnlockedThisDeviceOnly, [], nil)
        let item: [String: Any] = [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service,
                                   kSecAttrAccount as String: account, kSecAttrSynchronizable as String: false,
                                   kSecValueData as String: Data(account.utf8), kSecAttrAccessControl as String: control as Any]
        return SecItemAdd(item as CFDictionary, nil)
    }

    private static let whenUnlocked = kSecAttrAccessibleWhenUnlockedThisDeviceOnly as String
    private static let afterFirstUnlock = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly as String

    /// Passwords and passphrases read after the first unlock (a watch request with the phone locked logs in); keys
    /// behind Face ID only while unlocked.
    func testKeychainClassPerProtection() throws {
        XCTAssertEqual(KeyProtection.none.accessible as String, Self.afterFirstUnlock)
        XCTAssertEqual(KeyProtection.biometry.accessible as String, Self.whenUnlocked)
        let service = Self.service(), vault = KeychainVault(service: service)
        defer { AppReplay.retire { try? vault.removeAll() } }
        try vault.set(Data("pw".utf8), for: "password:test", protection: .none)
        XCTAssertEqual(Self.accessible(service, "password:test"), Self.afterFirstUnlock)
        XCTAssertEqual(try vault.secret(for: "password:test", reason: "test", interactive: false), Data("pw".utf8))
    }

    /// The launch's move to after first unlock: only the named when-unlocked items, their secrets kept, once.
    func testKeychainMigrationMovesOnlyTheNamedItems() throws {
        let service = Self.service(), vault = KeychainVault(service: service)
        defer { AppReplay.retire { try? vault.removeAll() } }
        for account in ["password:a", "passphrase:b", "key:c"] {
            XCTAssertEqual(Self.addWhenUnlocked(service, account), errSecSuccess)
        }
        try vault.set(Data("d".utf8), for: "password:d", protection: .none)
        let notKeys: (String) -> Bool = { !$0.hasPrefix("key:") }
        XCTAssertEqual(try vault.migrate(moving: notKeys), KeychainVault.Migration(moved: 2, failed: 0))
        XCTAssertEqual(Self.accessible(service, "password:a"), Self.afterFirstUnlock)
        XCTAssertEqual(Self.accessible(service, "passphrase:b"), Self.afterFirstUnlock)
        XCTAssertEqual(Self.accessible(service, "key:c"), Self.whenUnlocked, "not named: untouched")
        XCTAssertEqual(Self.accessible(service, "password:d"), Self.afterFirstUnlock)
        XCTAssertEqual(try vault.secret(for: "password:a", reason: "test", interactive: false), Data("password:a".utf8))
        XCTAssertEqual(try vault.secret(for: "key:c", reason: "test", interactive: false), Data("key:c".utf8))
        XCTAssertEqual(try vault.migrate(moving: notKeys), KeychainVault.Migration(), "a second run moves nothing")
    }

    /// `KeyStore` names passwords, passphrases and Secure Enclave handles, and keys only where they are not behind
    /// Face ID: a key stored with `biometry` is never touched.
    func testKeyStoreMigratesNoKeyBehindFaceID() async throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent("KeyStoreTests-" + UUID().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let url = directory.appendingPathComponent("keys.json")
        let record = try await KeyStore(url: url, vault: MemoryVault(), keyProtection: .biometry, secureEnclaveAvailable: false)
            .generateED25519(label: "phone")
        let host = UUID()
        let service = Self.service(), vault = KeychainVault(service: service)
        defer { AppReplay.retire { try? vault.removeAll() } }
        let password = KeyStore.passwordAccount(host), passphrase = KeyStore.passphraseAccount(record.id)
        let key = KeyStore.privateAccount(record.id)
        for account in [password, passphrase, key] { XCTAssertEqual(Self.addWhenUnlocked(service, account), errSecSuccess) }

        let device = KeyStore(url: url, vault: vault, keyProtection: .biometry, secureEnclaveAvailable: false)
        let moved = await device.migrateSecrets()
        XCTAssertEqual(moved, KeychainVault.Migration(moved: 2, failed: 0))
        XCTAssertEqual(Self.accessible(service, password), Self.afterFirstUnlock)
        XCTAssertEqual(Self.accessible(service, passphrase), Self.afterFirstUnlock)
        XCTAssertEqual(Self.accessible(service, key), Self.whenUnlocked)

        // The simulator's keys have no Face ID: they move too.
        let simulator = KeyStore(url: url, vault: vault, keyProtection: .none, secureEnclaveAvailable: false)
        let rest = await simulator.migrateSecrets()
        XCTAssertEqual(rest, KeychainVault.Migration(moved: 1, failed: 0))
        XCTAssertEqual(Self.accessible(service, key), Self.afterFirstUnlock)
        let none = await KeyStore(url: nil, vault: MemoryVault(), keyProtection: .none).migrateSecrets()
        XCTAssertNil(none, "no Keychain, nothing to move")
    }
}

// Independent reference oracle retained only in tests; product SSH encoding lives in helper/ssh.

/// The SSH wire forms of public keys (RFC 4253 6.6, RFC 5656 3.1, RFC 8709) and OpenSSH's presentation of them.
enum SSHKeyEncoding {
    /// A length-prefixed SSH `string`.
    static func string(_ bytes: some Collection<UInt8>) -> Data {
        var data = Data()
        withUnsafeBytes(of: UInt32(bytes.count).bigEndian) { data.append(contentsOf: $0) }
        data.append(contentsOf: bytes)
        return data
    }

    static func string(_ text: String) -> Data { string(Array(text.utf8)) }

    static func ed25519Blob(_ key: Curve25519.Signing.PublicKey) -> Data {
        string("ssh-ed25519") + string(Array(key.rawRepresentation))
    }

    /// `ecdsa-sha2-nistp256`: the curve name, then the uncompressed point.
    static func p256Blob(_ key: P256.Signing.PublicKey) -> Data {
        string("ecdsa-sha2-nistp256") + string("nistp256") + string(Array(key.x963Representation))
    }

    /// OpenSSH's `SHA256:` fingerprint: the digest of the blob in base64 without padding (`ssh-keygen -l`).
    static func fingerprint(_ blob: Data) -> String {
        "SHA256:" + Data(SHA256.hash(data: blob)).base64EncodedString().replacingOccurrences(of: "=", with: "")
    }

}

/// Connecting must preserve the protection of every saved key.
extension KeyStoreTests {
    func testFaceIDKeysKeepProtectionAcrossLogins() async throws {
        let vault = MemoryVault()
        let keys = KeyStore(url: nil, vault: vault, keyProtection: .biometry, secureEnclaveAvailable: false)
        let first = try await keys.generateED25519(label: "one")
        let second = try await keys.importKey(Data(Self.ecdsaFile.utf8), label: "two")
        try keys.setPassword("hunter2", for: UUID())
        let firstAccount = KeyStore.privateAccount(first.id), secondAccount = KeyStore.privateAccount(second.id)
        let seed = try XCTUnwrap(vault.secret(for: firstAccount, reason: "", interactive: false))
        // As older builds stored them.
        vault.protect(firstAccount, .biometry)
        vault.protect(secondAccount, .biometry)

        // In the background nothing moves and nothing prompts: the key behind Face ID refuses.
        do {
            _ = try await keys.material(for: first.id, interactive: false)
            XCTFail("read without Face ID")
        } catch { XCTAssertEqual(error as? SecretVaultError, .interactionNotAllowed) }
        XCTAssertEqual(vault.prompts, 0)

        guard case .ed25519(let key)? = try await keys.material(for: first.id) else { return XCTFail("no key") }
        XCTAssertEqual(key.withUnsafeBytes { Data($0) }, seed)
        XCTAssertEqual(vault.prompts, 1)
        XCTAssertEqual(vault.protection(of: firstAccount), .biometry)
        XCTAssertEqual(vault.protection(of: secondAccount), .biometry)
        _ = try await keys.material(for: second.id)
        XCTAssertEqual(vault.prompts, 2)
        do {
            _ = try await keys.material(for: first.id, interactive: false)
            XCTFail("background login read a protected key")
        } catch { XCTAssertEqual(error as? SecretVaultError, .interactionNotAllowed) }
    }

    /// A move cut short after the copy was written and the key removed: the next run puts the key back from its copy.
    func testACutShortMoveLosesNoKey() async throws {
        let vault = MemoryVault()
        let keys = KeyStore(url: nil, vault: vault, keyProtection: .biometry, secureEnclaveAvailable: false)
        let record = try await keys.generateED25519(label: "one")
        let account = KeyStore.privateAccount(record.id)
        let seed = try XCTUnwrap(vault.secret(for: account, reason: "", interactive: false))
        try vault.set(seed, for: KeyStore.movingPrefix + account, protection: .none)
        try vault.remove(account)
        guard case .ed25519(let key)? = try await keys.material(for: record.id) else { return XCTFail("lost") }
        XCTAssertEqual(key.withUnsafeBytes { Data($0) }, seed)
        XCTAssertEqual(vault.accounts, [account])
        XCTAssertEqual(vault.prompts, 1)
        XCTAssertEqual(vault.protection(of: account), .biometry)
    }

    /// Dismissing the one prompt fails that connect as a dismissed Face ID did; the key stays where it was.
    func testADismissedLoginKeepsTheKeyBehindFaceID() async throws {
        final class Refusing: SecretVault, @unchecked Sendable {
            let base = MemoryVault()
            func set(_ secret: Data, for account: String, protection: KeyProtection) throws {
                try base.set(secret, for: account, protection: protection)
            }
            func secret(for account: String, reason: String, interactive: Bool) throws -> Data? {
                try base.secret(for: account, reason: reason, interactive: interactive)
            }
            func remove(_ account: String) throws { try base.remove(account) }
            func removeAll() throws { try base.removeAll() }
            func removeAll(keeping: (String) -> Bool) throws { try base.removeAll(keeping: keeping) }
            func listing() throws -> [String: VaultClass] { try base.listing() }
            func authenticated(reason: String) async throws -> any SecretVault { throw SecretVaultError.canceled }
        }
        let vault = Refusing()
        let keys = KeyStore(url: nil, vault: vault, keyProtection: .biometry, secureEnclaveAvailable: false)
        let record = try await keys.generateED25519(label: "one")
        vault.base.protect(KeyStore.privateAccount(record.id), .biometry)
        do {
            _ = try await keys.material(for: record.id)
            XCTFail("read though Face ID was dismissed")
        } catch { XCTAssertEqual(error as? SecretVaultError, .canceled) }
        XCTAssertEqual(vault.base.protection(of: KeyStore.privateAccount(record.id)), .biometry)
    }
}

/// Key protection under concurrent connects, failed prompts and leftover copies.
extension KeyStoreTests {
    /// Two simultaneous logins each authenticate their own key.
    func testHostsConnectingTogetherAuthenticateSeparately() async throws {
        let vault = MemoryVault()
        let keys = KeyStore(url: nil, vault: vault, keyProtection: .biometry, secureEnclaveAvailable: false)
        let first = try await keys.generateED25519(label: "one"), second = try await keys.generateED25519(label: "two")
        vault.protect(KeyStore.privateAccount(first.id), .biometry)
        vault.protect(KeyStore.privateAccount(second.id), .biometry)
        async let a = keys.material(for: first.id)
        async let b = keys.material(for: second.id)
        let (one, two) = try await (a, b)
        XCTAssertNotNil(one)
        XCTAssertNotNil(two)
        XCTAssertEqual(vault.prompts, 2)
    }

    /// Face ID that cannot succeed (locked out, not enrolled) ends that connect with its reason: no second prompt for
    /// the key's own read.
    func testFaceIDThatCannotSucceedAsksOnce() async throws {
        final class LockedOut: SecretVault, @unchecked Sendable {
            let base = MemoryVault()
            func set(_ secret: Data, for account: String, protection: KeyProtection) throws {
                try base.set(secret, for: account, protection: protection)
            }
            func secret(for account: String, reason: String, interactive: Bool) throws -> Data? {
                try base.secret(for: account, reason: reason, interactive: interactive)
            }
            func remove(_ account: String) throws { try base.remove(account) }
            func removeAll() throws { try base.removeAll() }
            func removeAll(keeping: (String) -> Bool) throws { try base.removeAll(keeping: keeping) }
            func listing() throws -> [String: VaultClass] { try base.listing() }
            func authenticated(reason: String) async throws -> any SecretVault {
                throw SecretVaultError.faceID("Biometry is locked out.")
            }
        }
        let vault = LockedOut()
        let keys = KeyStore(url: nil, vault: vault, keyProtection: .biometry, secureEnclaveAvailable: false)
        let record = try await keys.generateED25519(label: "one")
        vault.base.protect(KeyStore.privateAccount(record.id), .biometry)
        do {
            _ = try await keys.material(for: record.id)
            XCTFail("read though Face ID is locked out")
        } catch { XCTAssertEqual(error as? SecretVaultError, .faceID("Biometry is locked out.")) }
        XCTAssertEqual(vault.base.prompts, 0, "the key's own read did not prompt again")
        XCTAssertTrue(SecretVaultError.canceled.endsTheAttempt)
        XCTAssertFalse(SecretVaultError.interactionNotAllowed.endsTheAttempt)
    }

    /// A deleted key's copy goes with it, and a copy of no key is dropped at the next move rather than brought back.
    func testCopiesOfDeletedKeysNeverComeBack() async throws {
        let vault = MemoryVault()
        let keys = KeyStore(url: nil, vault: vault, keyProtection: .biometry, secureEnclaveAvailable: false)
        let gone = try await keys.generateED25519(label: "gone"), kept = try await keys.generateED25519(label: "kept")
        let goneAccount = KeyStore.privateAccount(gone.id)
        try vault.set(Data("seed".utf8), for: KeyStore.movingPrefix + goneAccount, protection: .none)
        keys.delete(gone.id)
        XCTAssertFalse(vault.accounts.contains { $0.contains(gone.id.uuidString) }, "\(vault.accounts)")

        let orphan = KeyStore.privateAccount(UUID())
        try vault.set(Data("seed".utf8), for: KeyStore.movingPrefix + orphan, protection: .none)
        _ = try await keys.material(for: kept.id)
        XCTAssertEqual(vault.accounts, [KeyStore.privateAccount(kept.id)], "the orphan copy dropped, nothing restored")
    }
}
