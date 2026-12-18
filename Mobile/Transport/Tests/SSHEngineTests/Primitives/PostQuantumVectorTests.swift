import CryptoKit
import Foundation
import XCTest
@testable import SSHEngine

/// Independent SSH wire fixtures from Noble and Wycheproof. See Vectors/README.md for the conversions.
final class PostQuantumVectorTests: XCTestCase {
  private struct Vectors: Decodable {
    struct KeyGeneration: Decodable {
      let parameterSet: String
      let tcId: Int
      let seed, publicKeySHA256: Data
    }

    struct Exchange: Decodable {
      let source, algorithm: String
      let random, initSHA256, reply, encodedSecret, exchangeHash: Data
    }

    struct Signature: Decodable {
      let source, algorithm: String
      let valid: Bool
      let pkcs8: Data?
      let publicBlob, message, signatureBlob: Data
    }

    let keyGeneration: [KeyGeneration]
    let exchanges: [Exchange]
    let signatures: [Signature]
  }

  private func vectors() throws -> Vectors {
    try VectorFiles.decode("ssh-pq-vectors.json",
                           sha256: "1a089b83c0dffa44475a9de03b12008ea152e953761eaf7e362ef71f5b97b4fb")
  }

  /// ML-KEM seed d ‖ z followed by the raw classical private key.
  private final class EphemeralKeys: RandomSource {
    var bytes: Data
    init(_ bytes: Data) { self.bytes = bytes }

    func fill(_ buffer: UnsafeMutableRawBufferPointer) throws(SSHError) {
      guard buffer.count <= bytes.count else { throw .unsupported("exhausted test vector") }
      bytes.copyBytes(to: buffer.bindMemory(to: UInt8.self), count: buffer.count)
      bytes.removeFirst(buffer.count)
    }
  }

  func testNISTKeyGeneration() throws {
    let cases = try vectors().keyGeneration
    XCTAssertEqual(cases.count, 100)
    for t in cases {
      let raw: [UInt8]
      switch t.parameterSet {
      case "ML-KEM-768", "ML-KEM-1024":
        let large = t.parameterSet == "ML-KEM-1024"
        let random = EphemeralKeys(t.seed + Data(repeating: 9, count: large ? 48 : 32))
        let method = KeyExchangeMethods.make(large ? .mlkem1024P384 : .mlkem768P256, random: random)
        let client = KeyExchangeTests.value(try method.makeInit())
        raw = Array(client.dropLast(large ? 97 : 65))
      case "ML-DSA-65", "ML-DSA-87":
        let large = t.parameterSet == "ML-DSA-87"
        let oid: [UInt8] = [0x60, 0x86, 0x48, 1, 0x65, 3, 4, 3, large ? 19 : 18]
        let der = TestDER.pkcs8(algorithm: oid, privateKey: TestDER.tlv(0x80, Array(t.seed)))
        let key = try KeyFile.parse(KeyArmor.secret(der, label: "PRIVATE KEY"))
        raw = Array(key.publicKeyBlob.suffix(large ? 2592 : 1952))
      default:
        return XCTFail("Unknown ACVP parameter set \(t.parameterSet)")
      }
      XCTAssertEqual(Data(SHA256.hash(data: raw)), t.publicKeySHA256, "\(t.parameterSet) tcId \(t.tcId)")
    }
  }

  func testHybridKeyExchanges() throws {
    let cases = try vectors().exchanges
    XCTAssertEqual(cases.count, 32)
    for t in cases {
      let algorithm = try XCTUnwrap(KeyExchangeAlgorithm(rawValue: t.algorithm), t.source)
      let random = EphemeralKeys(t.random)
      let method = KeyExchangeMethods.make(algorithm, random: random)
      let request = try method.makeInit()
      XCTAssertTrue(random.bytes.isEmpty, t.source)
      XCTAssertEqual(Data(SHA256.hash(data: request)), t.initSHA256, t.source)
      let output = try method.receiveReply(KeyExchangeTests.reply(Array(t.reply)), transcript: KeyExchangeTests.transcript)
      XCTAssertEqual(output.encodedSharedSecret.withUnsafeBytes { Data($0) }, t.encodedSecret, t.source)
      XCTAssertEqual(Data(output.exchangeHash), t.exchangeHash, t.source)
    }
  }

  func testExternalSignersReproduceTheSSHBlobs() async throws {
    let cases = try vectors().signatures.filter { $0.valid }
    XCTAssertEqual(cases.count, 3)
    for t in cases {
      let algorithm = try XCTUnwrap(SignatureAlgorithm(rawValue: t.algorithm))
      let raw = try SignatureBlob(decoding: Array(t.signatureBlob)).signature
      let signer = try ExternalSignerKey(publicKeyBlob: Array(t.publicBlob)) { _ in raw }
      let blob = try await signer.sign(Array(t.message), algorithm: algorithm)
      XCTAssertEqual(Data(blob), t.signatureBlob, t.source)
    }
  }

  func testStandaloneAndCompositeSignatures() throws {
    let cases = try vectors().signatures
    XCTAssertEqual(cases.count, 9)
    for t in cases {
      let algorithm = try XCTUnwrap(SignatureAlgorithm(rawValue: t.algorithm), t.source)
      let key = try PublicKeyBlob(decoding: Array(t.publicBlob))
      if let der = t.pkcs8 {
        let imported = try KeyFile.parse(KeyArmor.secret(Array(der), label: "PRIVATE KEY"))
        XCTAssertEqual(Data(imported.publicKeyBlob), t.publicBlob, t.source)
      }
      func valid(_ message: [UInt8]) -> Bool {
        SSHSignatureVerifier.isValid(signatureBlob: Array(t.signatureBlob), over: message, key: key, algorithm: algorithm)
      }
      XCTAssertEqual(valid(Array(t.message)), t.valid, t.source)
      if t.valid { XCTAssertFalse(valid(Array(t.message) + [0]), t.source) }
    }
  }
}
