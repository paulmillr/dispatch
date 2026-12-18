import DispatchCore
import Foundation
import XCTest
@testable import DispatchApp

final class SSHProtocolV2Tests: RecordedCase {
    /// An actual pathname replacement must not satisfy a read guarded by its old inode.
    @MainActor
    func testFileReadRejectsMetadataIdentityMismatch() async throws {
        let root = URL(fileURLWithPath: System.environment("TMPDIR")!)
            .appendingPathComponent("r" + System.uuid().uuidString.prefix(8))
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: root) } }
        let file = root.appendingPathComponent("rollout")
        let bytes = Data(repeating: 0x61, count: 64)
        try bytes.write(to: file)
        // The file's identity is the OS's: observed, so replay sees the inode capture saw.
        struct Identity: Codable, Equatable { let inode: UInt64; let device: UInt64 }
        func identity() async throws -> Identity {
            try await System.observe("file.revision", file.path) {
                let attributes = try FileManager.default.attributesOfItem(atPath: file.path)
                return Identity(inode: try XCTUnwrap(attributes[.systemFileNumber] as? NSNumber).uint64Value,
                                device: try XCTUnwrap(attributes[.systemNumber] as? NSNumber).uint64Value)
            }
        }
        let source = HelperFilesSource(endpoint: .local, home: nil, hostLabel: nil)
        let original = try await source.read(file.path, offset: 0, length: 64, revision: nil)
        XCTAssertEqual(original.data, bytes)
        let got = try await identity()
        XCTAssertEqual(Identity(inode: original.revision.inode, device: original.revision.device), got)
        try bytes.write(to: file, options: .atomic)
        let got2 = try await identity()
        XCTAssertNotEqual(got2.inode, original.revision.inode)
        do {
            _ = try await source.read(file.path, offset: 0, length: 64, revision: original.revision)
            XCTFail("Substituted file metadata was accepted")
        } catch FilesSourceError.changed {}
    }
}
