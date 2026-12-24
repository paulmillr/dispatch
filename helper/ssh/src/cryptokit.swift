import CryptoKit
import Foundation
import LocalAuthentication

private final class HardwareKey {
    let value: SecureEnclave.P256.Signing.PrivateKey
    init(_ data: Data) throws { value = try .init(dataRepresentation: data) }
}

typealias Receive = @convention(c) (UnsafeMutableRawPointer?, UnsafePointer<UInt8>?, Int, Int32) -> Void

private func result(_ context: UnsafeMutableRawPointer?, _ receive: Receive, _ body: () throws -> Data) {
    do {
        let data = try body()
        data.withUnsafeBytes { receive(context, $0.bindMemory(to: UInt8.self).baseAddress, $0.count, 0) }
    } catch {
        let error = error as NSError
        let cancelled = error.domain == LAError.errorDomain && [LAError.Code.userCancel.rawValue, LAError.Code.appCancel.rawValue, LAError.Code.systemCancel.rawValue].contains(error.code)
        receive(context, nil, 0, cancelled ? -7 : 1)
    }
}

@_cdecl("dispatch_ssh_key_open")
func open(_ reference: UnsafePointer<UInt8>, _ count: Int) -> UnsafeMutableRawPointer? {
    do { return Unmanaged.passRetained(try HardwareKey(Data(bytes: reference, count: count))).toOpaque() }
    catch { return nil }
}

@_cdecl("dispatch_ssh_key_public")
func publicKey(_ handle: UnsafeMutableRawPointer, _ context: UnsafeMutableRawPointer?, _ receive: Receive) {
    let key = Unmanaged<HardwareKey>.fromOpaque(handle).takeUnretainedValue()
    result(context, receive) { key.value.publicKey.x963Representation }
}

@_cdecl("dispatch_ssh_key_sign")
func sign(_ handle: UnsafeMutableRawPointer, _ data: UnsafePointer<UInt8>, _ count: Int, _ context: UnsafeMutableRawPointer?, _ receive: Receive) {
    let key = Unmanaged<HardwareKey>.fromOpaque(handle).takeUnretainedValue()
    result(context, receive) { try key.value.signature(for: Data(bytes: data, count: count)).rawRepresentation }
}

@_cdecl("dispatch_ssh_key_free")
func free(_ handle: UnsafeMutableRawPointer) { Unmanaged<HardwareKey>.fromOpaque(handle).release() }

/// The public key (32 bytes, written to `key`) of an Ed25519 seed (32 bytes): what key inspection shows for a key the
/// app made, and the public half of the file the engine reads at each login. 1: written; 0: CryptoKit refused the seed.
@_cdecl("dispatch_ssh_ed25519_public")
func ed25519Public(_ seed: UnsafePointer<UInt8>, _ key: UnsafeMutablePointer<UInt8>) -> Int32 {
    guard let signing = try? Curve25519.Signing.PrivateKey(rawRepresentation: UnsafeRawBufferPointer(start: seed, count: 32)) else { return 0 }
    let bytes = signing.publicKey.rawRepresentation
    guard bytes.count == 32 else { return 0 }
    bytes.copyBytes(to: key, count: 32)
    return 1
}
