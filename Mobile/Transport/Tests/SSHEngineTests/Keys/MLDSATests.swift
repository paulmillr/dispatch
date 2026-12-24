import CryptoKit
import Foundation
import XCTest
@testable import SSHEngine

final class MLDSATests: XCTestCase {
  private let message = Array("fictional SSH authentication request".utf8)

  private func standalone(_ algorithm: SignatureAlgorithm, count: Int = 32, publicKey: [UInt8]? = nil) -> SecretBytes {
    let oid: [UInt8] = [0x60, 0x86, 0x48, 1, 0x65, 3, 4, 3, algorithm == .mldsa65 ? 18 : 19]
    let seed = TestDER.tlv(0x80, [UInt8](repeating: 12, count: count))
    return KeyArmor.secret(TestDER.pkcs8(algorithm: oid, privateKey: seed, publicKey: publicKey), label: "PRIVATE KEY")
  }

  func testStandaloneKeys() throws {
    for algorithm in [SignatureAlgorithm.mldsa65, .mldsa87] {
      let key = try KeyFile.parse(standalone(algorithm))
      XCTAssertEqual(key.algorithms, [algorithm])
      let raw = Array(key.publicKeyBlob.suffix(algorithm == .mldsa65 ? 1952 : 2592))
      XCTAssertEqual(key.publicKeyBlob, Raw.string(algorithm.rawValue) + Raw.string(raw))
      XCTAssertEqual(try KeyFile.parse(standalone(algorithm, publicKey: raw)).publicKey, key.publicKey)
      XCTAssertThrowsError(try KeyFile.parse(standalone(algorithm, publicKey: raw + [0])))
      XCTAssertThrowsError(try KeyFile.parse(standalone(algorithm, count: 31)))
      XCTAssertThrowsError(try PublicKeyBlob(decoding: Raw.string(algorithm.rawValue) + Raw.string(raw + [0])))
      checkSigns(key)
      let host = try HostKey(algorithm: algorithm, blob: key.publicKeyBlob)
      let harness = AuthHarness.accepted(.publicKey(key, direct: false))
      harness.server(ServerAuth.pkOK(algorithm.rawValue, host.blob))
      let (question, request, negotiated) = try XCTUnwrap(harness.signRequest())
      XCTAssertEqual(negotiated, algorithm)
      let signed = try key.signature(for: request, algorithm: negotiated)
      try SSHSignatureVerifier().verify(signatureBlob: signed, over: request, key: host.key, algorithm: negotiated)
      harness.auth.signed(question, signature: signed)
      harness.drain()
      let fields = ClientAuth.signedFields("phone", algorithm.rawValue, host.blob)
      XCTAssertEqual(harness.sent.last, fields + Raw.string(signed))
      harness.server(ServerAuth.success)
      XCTAssertEqual(harness.take(), [.outcome(.success)])
      let signature = try key.signature(for: message, algorithm: algorithm)
      XCTAssertEqual(try SignatureBlob(decoding: signature).signature.count, algorithm == .mldsa65 ? 3309 : 4627)
      XCTAssertFalse(SSHSignatureVerifier.isValid(signatureBlob: signature, over: message + [1],
                                                  key: key.publicKey, algorithm: algorithm))
      XCTAssertThrowsError(try key.signature(for: message, algorithm: .mldsa87P384))
    }
  }

  func testCompositeRequiresBothKeysAndBothSignatures() throws {
    let seed = [UInt8](repeating: 7, count: 32)
    let ml = try MLDSA87.PrivateKey(seedRepresentation: seed, publicKey: nil)
    let ec = P384.Signing.PrivateKey()
    let point = Array(ec.publicKey.x963Representation)
    let pub = Array(ml.publicKey.rawRepresentation) + Raw.string(point)
    let name = Raw.string("ssh-mldsa87-p384")
    let blob = name + Raw.string(pub)
    let scalar = mpint(Array(ec.rawRepresentation))
    func file(_ privateBytes: [UInt8]) -> SecretBytes {
      OpenSSHParts(publicBlob: blob, section: OpenSSHParts.section(blob + Raw.string(privateBytes))).file
    }
    let key = try KeyFile.parse(file(seed + scalar))
    XCTAssertEqual(key.publicKeyBlob, blob)
    XCTAssertThrowsError(try KeyFile.parse(file([UInt8](repeating: 8, count: 32) + scalar)))
    XCTAssertThrowsError(try KeyFile.parse(file(seed + mpint([1]))))
    XCTAssertThrowsError(try KeyFile.parse(file(seed + scalar + [0])))
    XCTAssertThrowsError(try PublicKeyBlob(decoding: name + Raw.string(pub + [0])))
    XCTAssertThrowsError(try PublicKeyBlob(decoding: name + Raw.string(Array(pub.dropLast()))))
    let signature = try key.signature(for: message, algorithm: .mldsa87P384)
    let inner = try SignatureBlob(decoding: signature).signature
    func valid(_ bytes: [UInt8]) -> Bool {
      SSHSignatureVerifier.isValid(signatureBlob: name + Raw.string(bytes), over: message,
                                   key: key.publicKey, algorithm: .mldsa87P384)
    }
    XCTAssertTrue(valid(inner))
    XCTAssertGreaterThan(signature.count, 4096)
    XCTAssertLessThanOrEqual(signature.count, Limits.signatureBlobBytes)
    for position in [0, inner.count - 1] {
      var altered = inner
      altered[position] ^= 1
      XCTAssertFalse(valid(altered))
    }
    XCTAssertFalse(valid(Array(inner.prefix(4627))))
    XCTAssertFalse(valid(inner + [0]))
    XCTAssertFalse(valid(Array(try ml.signature(for: message)) + inner.dropFirst(4627)))
  }

  #if os(macOS)
  func testStandaloneSignaturesAgainstOpenSSL() throws {
    guard let openssl = ProcessInfo.processInfo.environment["SSHENGINE_OPENSSL"] else {
      throw XCTSkip("Set SSHENGINE_OPENSSL to an OpenSSL 3.5+ executable")
    }
    let tool = try KeyTool()
    defer { tool.remove() }
    try tool.write("message", bytes: message)
    for algorithm in [SignatureAlgorithm.mldsa65, .mldsa87] {
      let file = standalone(algorithm)
      let key = try KeyFile.parse(file)
      try tool.write("key", bytes: file.withUnsafeBytes { Array($0) })
      let signature = try SignatureBlob(decoding: key.signature(for: message, algorithm: algorithm))
      try tool.write("ours", bytes: signature.signature)
      let args = ["pkeyutl", "-rawin", "-inkey", "key", "-in", "message"]
      try tool.run(openssl, args + ["-verify", "-sigfile", "ours"])
      try tool.run(openssl, args + ["-sign", "-out", "theirs"])
      let theirs = Raw.string(algorithm.rawValue) + Raw.string(try tool.bytes("theirs"))
      XCTAssertTrue(SSHSignatureVerifier.isValid(signatureBlob: theirs, over: message, key: key.publicKey, algorithm: algorithm))
    }
  }

  func testPortableOpenSSHCompositeHostAndLogin() async throws {
    guard let portable = ProcessInfo.processInfo.environment["SSHENGINE_PORTABLE"] else {
      throw XCTSkip("Set SSHENGINE_PORTABLE to an OpenSSH build with ssh-mldsa87-p384")
    }
    let tool = try KeyTool()
    defer { tool.remove() }
    let keygen = portable + "/ssh-keygen"
    try tool.run(keygen, ["-q", "-t", "mldsa87-p384", "-N", "", "-C", "test@example.invalid", "-f", "user"])
    let plain = try KeyFile.parse(tool.secret("user"))
    XCTAssertEqual(plain.authorizedKeysLine, try tool.publicLine("user"))
    try tool.run(keygen, ["-q", "-p", "-P", "", "-N", KeyTool.passphrase, "-a", "2", "-f", "user"])
    let encrypted = try tool.secret("user")
    XCTAssertEqual(parseError(encrypted), .wrongPassphrase)
    XCTAssertEqual(parseError(encrypted, passphrase: KeyTool.wrongPassphrase), .wrongPassphrase)
    let key = try KeyFile.parse(encrypted, passphrase: secret(KeyTool.passphrase))
    XCTAssertEqual(key.publicKey, plain.publicKey)
    let server = try LiveSSHD(.init(authorizedKeys: [key.authorizedKeysLine], commands: .shell,
                                   extra: ["PubkeyAcceptedAlgorithms ssh-mldsa87-p384"], portable: portable))
    defer { server.stop() }
    var algorithms = AlgorithmPolicy.Preferences.standard
    algorithms.hostKey = [.mldsa87P384]
    algorithms.keyExchange = [.mlkem768P256]
    let options = ConnectOptions(host: "127.0.0.1", port: UInt16(server.port), algorithms: algorithms)
    for direct in [false, true] {
      let session = try await SSHClient.connector().connect(options) { host in
        host.algorithm == .mldsa87P384 && host.blob == server.hostKeyBlobs["ssh-mldsa87-p384"]
      }
      let outcome = try await session.authenticate(user: NSUserName(), with: .publicKey(key, direct: direct))
      XCTAssertEqual(outcome, .success, server.log)
      await session.close()
    }
  }
  #endif
}
