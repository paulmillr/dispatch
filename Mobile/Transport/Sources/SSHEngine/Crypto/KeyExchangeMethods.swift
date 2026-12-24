import CryptoKit
import Foundation

/// The client side of every supported key exchange method (`KeyExchangeMethod`). Each sends one value in message 30
/// and reads the server's reply in 31, laid out the same way for all of them:
///
///     byte    31
///     string  K_S, the host key blob
///     string  the server's value (Q_S, or a hybrid's S_REPLY)
///     string  the signature over H
///
/// Ephemeral keys are made from the injected `RandomSource`'s bytes (`rawRepresentation`, `seedRepresentation`), so a
/// seeded source gives the same exchange every time. CryptoKit holds the private keys and wipes them when the method
/// object goes.
public enum KeyExchangeMethods {
  public static func make(_ algorithm: KeyExchangeAlgorithm, random: any RandomSource) -> any KeyExchangeMethod {
    ClientExchange(algorithm: algorithm, random: random)
  }
}

/// The reply's three fields, within `Limits`.
struct KeyExchangeReply {
  let hostKeyBlob: [UInt8]
  let serverValue: [UInt8]
  let signature: [UInt8]

  init(_ payload: [UInt8]) throws(SSHError) {
    do {
      (hostKeyBlob, serverValue, signature) = try WireReader.decode(payload) {
        (reader: inout WireReader) throws(WireError) -> ([UInt8], [UInt8], [UInt8]) in
        guard try reader.readMessageNumber() == .kexECDHReply else { throw .invalidValue }
        return (try reader.readString(limit: Limits.publicKeyBlobBytes),
                try reader.readString(limit: Limits.keyExchangeValueBytes),
                try reader.readString(limit: Limits.signatureBlobBytes))
      }
    } catch {
      throw .protocolViolation(.malformed(.kexECDHReply, error))
    }
  }

  /// The exchange's output: H over the transcript, K_S, both values and K (`encoded`, framed as it is hashed).
  func output(_ algorithm: KeyExchangeAlgorithm, transcript: KeyExchangeTranscript, clientValue: [UInt8],
              encoded: SecretBytes) -> KeyExchangeOutput {
    let hash = ExchangeHash.compute(algorithm.hash, transcript: transcript, hostKeyBlob: hostKeyBlob,
                                    clientValue: clientValue, serverValue: serverValue, encodedSharedSecret: encoded)
    return KeyExchangeOutput(hostKeyBlob: hostKeyBlob, signature: signature, exchangeHash: hash,
                             encodedSharedSecret: encoded, hash: algorithm.hash)
  }
}

/// Message 30 with the client's value as its one string.
func keyExchangeInit(_ value: [UInt8]) throws(SSHError) -> [UInt8] {
  var writer = WireWriter(.kexECDHInit, capacity: 5 + value.count)
  writer.writeString(value)
  do { return try writer.finish() } catch { throw .protocolViolation(.malformed(.kexECDHInit, error)) }
}

/// The method's life: `makeInit` once, then `receiveReply` at most once.
enum ExchangeStep {
  case fresh, initSent, done

  static let outOfOrder = SSHError.usage(.invalidArgument("a key exchange method used out of order"))
}

/// X25519 (RFC 8731) and the reply's shared secret check. K is the 32 output bytes read as a big-endian unsigned
/// number, encoded as an mpint; an all-zero output (a low-order point) is refused.
enum X25519 {
  static let keyBytes = 32

  static func privateKey(_ random: any RandomSource) throws(SSHError) -> Curve25519.KeyAgreement.PrivateKey {
    let seed = try random.secret(keyBytes)
    do { return try Curve25519.KeyAgreement.PrivateKey(rawRepresentation: seed) } catch {
      throw .unsupported("the X25519 key could not be made")
    }
  }

  /// The shared secret's 32 bytes in wiped memory, or the reply's problem.
  static func shared(_ privateKey: Curve25519.KeyAgreement.PrivateKey, server: ArraySlice<UInt8>) throws(SSHError) -> SecretBytes {
    guard server.count == keyBytes else { throw .protocolViolation(.keyExchange(.invalidServerValue)) }
    let secret: SharedSecret
    do {
      secret = try privateKey.sharedSecretFromKeyAgreement(with: try Curve25519.KeyAgreement.PublicKey(rawRepresentation: server))
    } catch {
      throw .protocolViolation(.keyExchange(.invalidSharedSecret))
    }
    let bytes = secret.withUnsafeBytes { SecretBytes(copying: $0) }
    guard bytes.count == keyBytes, !bytes.withUnsafeBytes({ ConstantTime.isZero($0) }) else {
      throw .protocolViolation(.keyExchange(.invalidSharedSecret))
    }
    return bytes
  }
}

/// Keep the agreement result at full width for RFC 10042, including any leading zero bytes.
private enum AgreementKey {
  case x25519(Curve25519.KeyAgreement.PrivateKey)
  case p256(P256.KeyAgreement.PrivateKey)
  case p384(P384.KeyAgreement.PrivateKey)
  case p521(P521.KeyAgreement.PrivateKey)

  static func generate(_ algorithm: KeyExchangeAlgorithm, random: any RandomSource) throws(SSHError) -> (Self, [UInt8]) {
    let curve: ECDSACurve
    switch algorithm {
    case .curve25519, .curve25519LibSSH, .mlkem768x25519:
      let key = try X25519.privateKey(random)
      return (.x25519(key), Array(key.publicKey.rawRepresentation))
    case .ecdhP256, .mlkem768P256: curve = .p256
    case .ecdhP384, .mlkem1024P384: curve = .p384
    case .ecdhP521: curve = .p521
    }
    // A scalar from random bytes; CryptoKit refuses 0 and values past the group order, so a refused draw is redrawn
    // (P-256 refuses about one in 2^32; P-521's top 7 bits are cleared first, leaving it below 2^521).
    for _ in 0..<16 {
      let scalar = try random.secret(curve.scalarBytes)
      let masked = curve == .p521
        ? scalar.withUnsafeBytes { raw in
          SecretBytes(count: raw.count) { (out: UnsafeMutableRawBufferPointer) in
            out.copyMemory(from: raw)
            out[0] &= 0x01
          }
        }
        : scalar
      do {
        switch curve {
        case .p256:
          let key = try P256.KeyAgreement.PrivateKey(rawRepresentation: masked)
          return (.p256(key), Array(key.publicKey.x963Representation))
        case .p384:
          let key = try P384.KeyAgreement.PrivateKey(rawRepresentation: masked)
          return (.p384(key), Array(key.publicKey.x963Representation))
        case .p521:
          let key = try P521.KeyAgreement.PrivateKey(rawRepresentation: masked)
          return (.p521(key), Array(key.publicKey.x963Representation))
        }
      } catch {
        continue
      }
    }
    throw .unsupported("the ECDH key could not be made")
  }

  func shared(server: ArraySlice<UInt8>, hybrid: Bool) throws(SSHError) -> SecretBytes {
    // RFC 10042 §2.3 permits compressed points. Standalone ECDH takes only uncompressed SEC1.
    func compressed(_ curve: ECDSACurve) throws -> Bool {
      if server.count == curve.pointBytes, server.first == 4 { return false }
      guard hybrid, server.count == curve.scalarBytes + 1, server.first == 2 || server.first == 3 else {
        throw SSHError.protocolViolation(.keyExchange(.invalidServerValue))
      }
      return true
    }
    let secret: SharedSecret
    let width: Int
    do {
      switch self {
      case .p256(let key):
        width = ECDSACurve.p256.scalarBytes
        let peer = try compressed(.p256) ? P256.KeyAgreement.PublicKey(compressedRepresentation: server)
          : P256.KeyAgreement.PublicKey(x963Representation: server)
        secret = try key.sharedSecretFromKeyAgreement(with: peer)
      case .p384(let key):
        width = ECDSACurve.p384.scalarBytes
        let peer = try compressed(.p384) ? P384.KeyAgreement.PublicKey(compressedRepresentation: server)
          : P384.KeyAgreement.PublicKey(x963Representation: server)
        secret = try key.sharedSecretFromKeyAgreement(with: peer)
      case .p521(let key):
        width = ECDSACurve.p521.scalarBytes
        _ = try compressed(.p521)
        secret = try key.sharedSecretFromKeyAgreement(with: P521.KeyAgreement.PublicKey(x963Representation: server))
      case .x25519(let key): return try X25519.shared(key, server: server)
      }
    } catch let error as SSHError {
      throw error
    } catch {
      throw .protocolViolation(.keyExchange(.invalidServerValue))
    }
    let bytes = secret.withUnsafeBytes { SecretBytes(copying: $0) }
    guard bytes.count == width else { throw .protocolViolation(.keyExchange(.invalidSharedSecret)) }
    return bytes
  }
}

/// RFC 5656, RFC 8731 and RFC 10042 share messages 30 and 31. Hybrids prepend the encapsulation
/// key to the client's point and the ciphertext to the server's point.
private final class ClientExchange: KeyExchangeMethod {
  let algorithm: KeyExchangeAlgorithm
  private let random: any RandomSource
  private var kemKey: (any KEMPrivateKey)?
  private var curveKey: AgreementKey?
  private var clientValue: [UInt8] = []
  private var step = ExchangeStep.fresh

  init(algorithm: KeyExchangeAlgorithm, random: any RandomSource) {
    self.algorithm = algorithm
    self.random = random
  }

  func makeInit() throws(SSHError) -> [UInt8] {
    guard step == .fresh else { throw ExchangeStep.outOfOrder }
    switch algorithm {
    case .mlkem768x25519, .mlkem768P256, .mlkem1024P384:
      let seed = try random.secret(64) // d ‖ z (FIPS 203 §7.1)
      do {
        if algorithm == .mlkem1024P384 {
          let key = try seed.withUnsafeBytes { try MLKEM1024.PrivateKey(seedRepresentation: $0, publicKey: nil) }
          kemKey = key
          clientValue = Array(key.publicKey.rawRepresentation)
        } else {
          let key = try seed.withUnsafeBytes { try MLKEM768.PrivateKey(seedRepresentation: $0, publicKey: nil) }
          kemKey = key
          clientValue = Array(key.publicKey.rawRepresentation)
        }
      } catch {
        throw .unsupported("the ML-KEM key could not be made")
      }
    case .curve25519, .curve25519LibSSH, .ecdhP256, .ecdhP384, .ecdhP521: break
    }
    let (key, point) = try AgreementKey.generate(algorithm, random: random)
    curveKey = key
    clientValue += point
    step = .initSent
    return try keyExchangeInit(clientValue)
  }

  func receiveReply(_ payload: [UInt8], transcript: KeyExchangeTranscript) throws(SSHError) -> KeyExchangeOutput {
    guard step == .initSent, let curveKey else { throw ExchangeStep.outOfOrder }
    step = .done
    self.curveKey = nil
    defer { kemKey = nil }
    let reply = try KeyExchangeReply(payload)
    let value = reply.serverValue
    let encoded: SecretBytes
    if let kemKey {
      let count = algorithm == .mlkem1024P384 ? 1568 : 1088
      // Validate the entire remainder as exactly one public key before decapsulating.
      let classical = try curveKey.shared(server: value.dropFirst(count), hybrid: true)
      let quantum: SymmetricKey
      do { quantum = try kemKey.decapsulate(Data(value.prefix(count))) } catch {
        throw .protocolViolation(.keyExchange(.invalidServerValue))
      }
      // RFC 10042 §2.4: SSH string HASH(K_PQ ‖ K_CL).
      var hasher = SSHHasher(algorithm.hash)
      quantum.withUnsafeBytes { hasher.update($0) }
      hasher.update(classical)
      let digest = SecretBytes(count: algorithm.hash.digestBytes) { hasher.finalize(into: $0) }
      encoded = digest.withUnsafeBytes { SecretBytes.string($0) }
    } else {
      let shared = try curveKey.shared(server: value[...], hybrid: false)
      encoded = shared.withUnsafeBytes { SecretBytes.mpint(magnitude: $0) }
    }
    return reply.output(algorithm, transcript: transcript, clientValue: clientValue, encoded: encoded)
  }
}
