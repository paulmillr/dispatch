import CryptoKit
import Foundation
import Security

// draft-ietf-sshm-composite-sigs-01 §4.2.2.2. SSH has an empty composite context.
// The ML-DSA component itself takes the label as its FIPS 204 context.
enum CompositeSignature {
  static let label = Array("COMPSIG-MLDSA87-ECDSA-P384-SHA512".utf8)

  static let mlSignatureBytes = 4627

  /// Bound the suffix before copying it, including when a signer supplies the bytes directly.
  static func classicalSignature(_ signature: [UInt8]) -> [UInt8]? {
    guard signature.count > mlSignatureBytes,
          signature.count <= mlSignatureBytes + 2 * (4 + 1 + ECDSACurve.p384.scalarBytes)
    else { return nil }
    return try? ECDSASignature.raw(fromInner: Array(signature.dropFirst(mlSignatureBytes)), curve: .p384)
  }

  static func representative(_ data: [UInt8]) -> [UInt8] {
    Array("CompositeAlgorithmSignatures2025".utf8) + label + [0] + Array(SHA512.hash(data: data))
  }
}

/// The production `HostKeySignatureVerifier`: Ed25519, ECDSA and ML-DSA through CryptoKit, RSA (rsa-sha2-512/256,
/// RSASSA-PKCS1-v1_5, RFC 8332) through Security. Pure and stateless. Everything that is not a valid signature by
/// `key` over `data` under `algorithm` is `ProtocolViolation.keyExchange(.invalidSignature)`, never a trap: a blob
/// that does not decode, another algorithm name in the blob (`ssh-rsa`, SHA-1, included), a key of another type or
/// curve, a key outside its bounds (`Limits.rsaMinimumBits...rsaMaximumBits` and the exponent bound, re-checked
/// here for keys built by hand; a point CryptoKit refuses as off its curve), a signature of the wrong size.
///
/// Sizes: Ed25519's signature is 64 bytes; ECDSA's is mpint r, mpint s, each non-zero and within the curve's scalar
/// size (`ECDSASignature.raw`), and CryptoKit refuses values at or above the order. RSA's is at most the modulus'
/// size; a shorter one is left-padded with zeros, as OpenSSH does (RFC 8332 says equal; some signers drop leading
/// zero bytes).
public struct SSHSignatureVerifier: HostKeySignatureVerifier, Sendable {
  public init() {}

  public func verify(signatureBlob: [UInt8], over data: [UInt8], key: PublicKeyBlob,
                     algorithm: SignatureAlgorithm) throws(SSHError) {
    guard Self.isValid(signatureBlob: signatureBlob, over: data, key: key, algorithm: algorithm) else {
      throw .protocolViolation(.keyExchange(.invalidSignature))
    }
  }

  /// Whether `signatureBlob` is a valid `algorithm` signature over `data` by `key`.
  public static func isValid(signatureBlob: [UInt8], over data: [UInt8], key: PublicKeyBlob,
                             algorithm: SignatureAlgorithm) -> Bool {
    guard algorithm.keyType == key.keyType, let blob = try? SignatureBlob(decoding: signatureBlob),
      blob.algorithm == algorithm.rawValue
    else { return false }
    let signature = blob.signature
    switch key {
    case .mldsa65(let raw):
      guard raw.count == 1952, signature.count == 3309,
        let key = try? MLDSA65.PublicKey(rawRepresentation: raw) else { return false }
      return key.isValidSignature(signature, for: data)
    case .mldsa87(let raw):
      guard raw.count == 2592, signature.count == 4627,
        let key = try? MLDSA87.PublicKey(rawRepresentation: raw) else { return false }
      return key.isValidSignature(signature, for: data)
    case .mldsa87P384(let raw, let point):
      guard raw.count == 2592,
        let ml = try? MLDSA87.PublicKey(rawRepresentation: raw),
        let ec = try? P384.Signing.PublicKey(x963Representation: point),
        let rs = CompositeSignature.classicalSignature(signature),
        let classical = try? P384.Signing.ECDSASignature(rawRepresentation: rs)
      else { return false }
      let message = CompositeSignature.representative(data)
      return ec.isValidSignature(classical, for: message)
        && ml.isValidSignature(signature.prefix(CompositeSignature.mlSignatureBytes), for: message, context: CompositeSignature.label)

    case .ed25519(let raw):
      guard signature.count == 64, let publicKey = try? Curve25519.Signing.PublicKey(rawRepresentation: raw) else {
        return false
      }
      return publicKey.isValidSignature(signature, for: data)

    case .ecdsa(let curve, let point):
      guard let raw = try? ECDSASignature.raw(fromInner: signature, curve: curve) else { return false }
      switch curve {
      case .p256:
        guard let publicKey = try? P256.Signing.PublicKey(x963Representation: point),
          let signature = try? P256.Signing.ECDSASignature(rawRepresentation: raw)
        else { return false }
        return publicKey.isValidSignature(signature, for: data)
      case .p384:
        guard let publicKey = try? P384.Signing.PublicKey(x963Representation: point),
          let signature = try? P384.Signing.ECDSASignature(rawRepresentation: raw)
        else { return false }
        return publicKey.isValidSignature(signature, for: data)
      case .p521:
        guard let publicKey = try? P521.Signing.PublicKey(x963Representation: point),
          let signature = try? P521.Signing.ECDSASignature(rawRepresentation: raw)
        else { return false }
        return publicKey.isValidSignature(signature, for: data)
      }

    case .rsa(let exponent, let modulus):
      guard (try? PublicKeyBlob.checkRSA(exponent: exponent, modulus: modulus)) != nil,
        !signature.isEmpty, signature.count <= modulus.count,
        let secAlgorithm = RSAKeys.secAlgorithm(algorithm),
        let publicKey = RSAKeys.publicKey(exponent: exponent, modulus: modulus)
      else { return false }
      let padded = [UInt8](repeating: 0, count: modulus.count - signature.count) + signature
      return SecKeyVerifySignature(publicKey, secAlgorithm, Data(data) as CFData, Data(padded) as CFData, nil)
    }
  }
}
