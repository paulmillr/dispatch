import Foundation
import XCTest
@testable import DispatchApp

/// Relative SSH configuration paths (`SSHShell.directory`). Loopback cases are in `SSHConfigurationIntegrationTests`.
@MainActor
final class SSHConfigurationTests: RecordedCase {
    private func folder(_ files: [String: String]) async throws -> URL {
        let path = try await TestSupport.fixture("ssh.configuration.folder", input: files.keys.sorted()) { () -> String in
            let directory = System.temporary.appendingPathComponent("ssh-config-" + System.uuid().uuidString.prefix(8))
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
            for (name, text) in files { try Data(text.utf8).write(to: directory.appendingPathComponent(name)) }
            return directory.path
        }
        let directory = URL(fileURLWithPath: path)
        addTeardownBlock { if !AppReplay.replaying { try? FileManager.default.removeItem(at: directory) } }
        return directory
    }

    func testRelativeConfigurationPathsResolveFromTheFolderSSHWasTypedIn() async throws {
        let directory = try await folder(["config": "Host fixture\n  HostName fixture.example.invalid\n  User sam\n  IdentityFile ../key\n"])
        let shell = SSHShell(destination: "fixture", options: ["-F", "./config"], directory: directory.path)
        let homeless = SSHShell(destination: "fixture", options: ["-F", "./config"])

        XCTAssertNil(SSHShell(destination: "fixture", directory: "relative/folder").directory, "Only an absolute folder is kept")
        let sshDirectory = await TerminalMachine.ssh(shell).sshDirectory
        XCTAssertEqual(sshDirectory, directory.path)
        XCTAssertTrue(shell.command().contains(ShellQuoting.quote("DISPATCH_SSH_DIRECTORY=" + directory.path)), shell.command())
        XCTAssertFalse(homeless.command().contains("DISPATCH_SSH_DIRECTORY"), "A clone without a folder runs as before")
        // Saved connections from before the folder decode; new ones keep it.
        let old = try JSONDecoder().decode(SSHShell.self, from: Data(#"{"executable":"/usr/bin/ssh","options":["-p","2222"],"destination":"sam@fixture"}"#.utf8))
        XCTAssertEqual(old, SSHShell(destination: "sam@fixture", options: ["-p", "2222"]))
        XCTAssertNil(old.directory)
        XCTAssertEqual(try JSONDecoder().decode(SSHShell.self, from: JSONEncoder().encode(shell)), shell)
    }
}
