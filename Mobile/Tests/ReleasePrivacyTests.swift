import DispatchCore
import XCTest
@testable import DispatchMobile

/// docs/security.md (Dispatch for iPhone): every file the app keeps is owner-only and out of device backups, so a
/// backup restored onto another phone brings no host, key, trusted host key, cache or activity along.
@MainActor
final class ReleasePrivacyTests: RecordedCase {
    private var directory: URL!

    override func setUpCase() async throws {
        directory = FileManager.default.temporaryDirectory.appendingPathComponent("privacy-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    }

    override func tearDownCase() async throws { try await AppReplay.retire {
        try? FileManager.default.removeItem(at: directory)
    } }

    private func assertPrivate(_ url: URL, file: StaticString = #filePath, line: UInt = #line) throws {
        let attributes = try FileManager.default.attributesOfItem(atPath: url.path)
        XCTAssertEqual((attributes[.posixPermissions] as? NSNumber)?.intValue, 0o600, url.lastPathComponent, file: file, line: line)
        if let protection = attributes[.protectionKey] as? FileProtectionType {
            // Class C: a watch request with the phone locked reads them (docs/security.md, Dispatch for iPhone).
            XCTAssertEqual(protection, .completeUntilFirstUserAuthentication, url.lastPathComponent, file: file, line: line)
        } else {
            // Simulator files live on the Mac filesystem, which accepts the attribute but does not report an iOS
            // protection class. A real device must expose the Class C value.
            #if !targetEnvironment(simulator)
            XCTFail("Missing NSFileProtectionCompleteUntilFirstUserAuthentication: \(url.lastPathComponent)", file: file, line: line)
            #endif
        }
        let values = try url.resourceValues(forKeys: [.isExcludedFromBackupKey])
        XCTAssertEqual(values.isExcludedFromBackup, true, url.lastPathComponent, file: file, line: line)
    }

    /// The cache database (tab activity, the launch cache, model menus) and its WAL sidecars.
    func testTabActivityIsPrivateAndOutOfBackups() throws {
        let url = directory.appendingPathComponent("cache.sqlite")
        let host = UUID(), now = Date(timeIntervalSince1970: Date().timeIntervalSince1970.rounded())
        let store = TabActivityStore(store: try SQLiteKeyValueStore(url: url, disposable: true))
        store.note(host: host, key: "%1", at: now)
        store.save()
        let files = try FileManager.default.contentsOfDirectory(atPath: directory.path)
        XCTAssertTrue(files.contains("cache.sqlite"), "\(files)")
        for name in files { try assertPrivate(directory.appendingPathComponent(name)) }
        XCTAssertEqual(TabActivityStore(store: try SQLiteKeyValueStore(url: url, disposable: true)).date(host: host, key: "%1"), now)
    }

    func testStoreDocumentsArePrivateAndOutOfBackups() throws {
        struct Document: Codable { var version = 1; var value = "x" }
        let url = directory.appendingPathComponent("hosts.json")
        try MobileFiles.write(Document(), to: url)
        try assertPrivate(url)
        XCTAssertEqual(MobileFiles.read(Document.self, from: url, version: 1)?.value, "x")
    }
}
