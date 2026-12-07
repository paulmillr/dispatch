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
