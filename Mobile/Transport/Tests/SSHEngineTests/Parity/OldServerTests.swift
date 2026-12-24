import Foundation
import MobileTransport
import MobileTransportSupport
import XCTest
@testable import SSHEngine

/// Without strict key exchange, refuse negotiated modes that require it before asking for trust.
final class OldServerTests: XCTestCase {
  private func oldServer(ciphers: [CipherAlgorithm], macs: [MACAlgorithm]) throws -> ParityServer {
    try ParityServer.start(self, clean: false) {
      $0.strict = false
      $0.ciphers = ciphers.map(\.rawValue)
      $0.macs = macs.map(\.rawValue)
    }
  }

  func testLegacyCTRWithOnlyPlainMACStillLogsIn() async throws {
    let server = try oldServer(ciphers: [.aes128CTR, .aes256CTR], macs: [.hmacSHA256])
    let connection = try await server.loggedIn()
    let echo = try await connection.run("echo")
    XCTAssertEqual(echo.text, "hello")
    await connection.close()
  }

  func testModesRequiringStrictExchangeAreRefusedInPlainWords() async throws {
    let cases: [([CipherAlgorithm], [MACAlgorithm], String)] = [
      ([.chacha20Poly1305, .aes128CTR, .aes256CTR], [.hmacSHA256], "chacha20-poly1305@openssh.com"),
      ([.chacha20Poly1305], [.hmacSHA256], "chacha20-poly1305@openssh.com"),
      ([.aes128CTR], [.hmacSHA256ETM], "aes128-ctr with hmac-sha2-256-etm@openssh.com"),
    ]
    for (ciphers, macs, mode) in cases {
      let server = try oldServer(ciphers: ciphers, macs: macs)
      do {
        let connection = try await server.loggedIn()
        await connection.close()
        XCTFail("\(mode): connected")
      } catch {
        let sentence = "The server's SSH is too old for a safe connection (it offers \(mode) without strict key "
          + "exchange); update the SSH server."
        XCTAssertEqual(error as? SSHTransportError, .incompatibleServer(sentence), mode)
        XCTAssertEqual((error as? SSHTransportError)?.errorDescription, sentence)
        XCTAssertTrue(HostConnectionPolicy.refused(error), "\(mode): retried")
      }
      XCTAssertEqual(server.trust.asked.value, [], "\(mode): refused before the host key question")
    }
  }

  /// No common algorithm in a category: final refusal with one sentence.
  func testNoCommonAlgorithmIsTheSameFinalRefusalOnBothEngines() async throws {
    let cases: [((inout ScriptedServer.Configuration) -> Void, String)] = [
      ({ $0.ciphers = ["fictional-cipher@example.invalid"] }, "cipher"),
      ({ $0.keyExchange = ["fictional-kex@example.invalid"] }, "key exchange"),
    ]
    for (configure, category) in cases {
      let server = try ParityServer.start(self, clean: false, transport: configure)
      do {
        let connection = try await server.loggedIn()
        await connection.close()
        XCTFail("\(category): connected")
      } catch {
        let sentence = "The server offers no \(category) algorithm this app accepts; update the SSH server or enable a "
          + "current \(category) algorithm on it."
        XCTAssertEqual(error as? SSHTransportError, .incompatibleServer(sentence), category)
        XCTAssertTrue(HostConnectionPolicy.refused(error), "\(category): retried")
      }
    }
  }
}
