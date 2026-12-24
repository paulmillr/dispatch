import DispatchCore
import XCTest
@testable import DispatchApp

/// The `--ssh-launch` upgrade shim's own ssh: found on the user's PATH past Dispatch's shims, or named explicitly.
@MainActor
final class SSHLauncherTests: RecordedCase {
    func testExecutableLookupHonorsPATHAndSkipsCurrentAndRetiredShims() throws {
        let root = URL(fileURLWithPath: "/tmp/executable-lookup-\(System.uuid())")
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: root) } }
        let folders = ["current/bin", "retired/bin", "user/bin", "last/bin"]
        let wrapper = ShellCommandWrapper.ssh
        for folder in folders {
            try FileManager.default.createDirectory(at: root.appendingPathComponent(folder), withIntermediateDirectories: true)
            let path = root.appendingPathComponent(folder + "/" + wrapper.name)
            // A shim (this run's or one a persistent shell kept) runs the launcher; the others are the user's programs.
            let shim = folder.hasPrefix("current") || folder.hasPrefix("retired")
            try (shim ? "#!/bin/sh\nexec /tmp/Dispatch " + wrapper.arguments.joined(separator: " ") + " \"$@\"\n" : "#!/bin/sh\nexit 0\n")
                .write(to: path, atomically: true, encoding: .utf8)
            try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: path.path)
        }
        let environment = ["DISPATCH_HERDR_DIRECTORY": root.appendingPathComponent("current").path,
                           "PATH": folders.map { root.appendingPathComponent($0).path }.joined(separator: ":")]
        XCTAssertEqual(wrapper.executable(in: environment), root.appendingPathComponent("user/bin/" + wrapper.name).path)
        XCTAssertNil(wrapper.executable(in: ["PATH": root.appendingPathComponent("retired/bin").path]))
    }

    func testSSHLauncherUsesPATHAndRetainsExplicitExecutable() async throws {
        let root = URL(fileURLWithPath: "/tmp/ssh-path-\(System.uuid())")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: root) } }
        let ssh = root.appendingPathComponent("ssh"), override = root.appendingPathComponent("other-ssh")
        try "#!/bin/sh\nprintf '%s\\000' \"$@\"\n".write(to: ssh, atomically: true, encoding: .utf8)
        try "#!/bin/sh\nprintf override\n".write(to: override, atomically: true, encoding: .utf8)
        for file in [ssh, override] { try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: file.path) }
        var environment = System.inherited
        environment.removeValue(forKey: "DISPATCH_SSH_EXECUTABLE")
        environment["PATH"] = root.path + ":/usr/bin:/bin"
        let executable = System.executable.path
        let arguments = ["-V", "two words", "$HOME", ""]
        let output = try await command(executable, ["--ssh-launch"] + arguments, environment)
        XCTAssertEqual(output, arguments.joined(separator: "\0") + "\0")
        environment["DISPATCH_SSH_EXECUTABLE"] = override.path
        let explicit = try await command(executable, ["--ssh-launch", "-V"], environment)
        XCTAssertEqual(explicit, "override")
    }

    private func command(_ executable: String, _ arguments: [String], _ environment: [String: String]) async throws -> String {
        try await Task.detached {
            let process = Process(), pipe = Pipe()
            process.executableURL = URL(fileURLWithPath: executable); process.arguments = arguments; process.environment = environment
            process.standardInput = FileHandle.nullDevice; process.standardOutput = pipe; process.standardError = pipe
            let exit = try TestSupport.live(process), text = String(decoding: exit.output, as: UTF8.self)
            guard exit.status == 0 else { throw HerdrFailure(text) }
            return text
        }.value
    }
}
